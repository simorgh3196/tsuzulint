//! Loading [`prh`](https://github.com/prh/prh) `.prh.yml` dictionaries and extended TsuzuLint
//! terminology dictionaries configured on the `prh` rule (alias `ja-prh`), folding their terms into that rule's
//! options before linting. Also provides migration and verification helpers for `tzlint prh`.
//!
//! The rule itself stays pure (no I/O): the CLI owns the [`Host`], so it is the CLI that reads the
//! dictionary files named in `rules.prh.options.dictionaries`, parses them (legacy prh YAML or
//! the extended term dictionary in YAML / JSONC), follows their `imports`, and appends the
//! resulting terms to the rule's `options.terms` (the same shape an inline term takes). A
//! dictionary that cannot be read or parsed is reported on stderr and skipped — best-effort prh
//! migration, never a hard failure. Uncompilable regex patterns are reported as warnings rather
//! than silently skipped.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use tzlint_core::io::MAX_CONFIG;
use tzlint_core::{
    Config, Host, PrhDictionary, PrhIgnoreRule, PrhImport, PrhPattern, RuleSetting, TermDictionary,
    TermEntry, YamlDictionaryKind, detect_yaml_dictionary_kind, is_json_term_dictionary,
    parse_pattern_rules, parse_prh, parse_prh_pattern_str, parse_proofdict, parse_term_dictionary,
    prh_rule_to_term_entry, prh_to_term_dictionary,
};
use tzlint_pdk::RuleId;
use tzlint_rules::rules::prh::validate_term_options;

/// The rule whose `dictionaries` option this module resolves.
const PRH_ID: &str = "prh";

/// Bound on `imports` recursion so a deep or pathological include chain cannot run away (a cycle is
/// already stopped by the visited set; this also caps a very long linear chain).
const MAX_IMPORT_DEPTH: usize = 16;

/// The result of migrating a prh dictionary to the extended terminology format.
pub struct Migrated {
    /// The converted extended dictionary.
    pub dictionary: TermDictionary,
    /// Human-readable notes for features that could not be represented losslessly.
    pub warnings: Vec<String>,
}

/// Resolve the `prh` rule's `dictionaries` option in place.
///
/// Each entry is a path to a `.prh.yml` file or an extended terminology dictionary (YAML or
/// JSONC), relative paths resolved against `base_dir` (the directory of the config file). Every
/// file is read through `host`, parsed, and its `imports` followed; the accumulated terms are
/// appended to the rule's `options.terms`, after any inline terms. A no-op when `prh` is
/// disabled. Uncompilable regex patterns in the effective term list are reported on stderr.
pub fn apply_prh_dictionaries(
    config: &mut Config,
    host: &dyn Host,
    base_dir: &Path,
    stderr: &mut dyn Write,
) {
    // Resolve the canonical id or its `ja-prh` alias, with the canonical spelling winning
    // when both are present (matching `canonicalize_rule_settings`).
    let canonical_id = RuleId::from(PRH_ID);
    let id = if config.rules.contains_key(&canonical_id) {
        canonical_id
    } else {
        match config
            .rules
            .keys()
            .find(|key| tzlint_rules::resolve_rule_id(key.as_str()) == PRH_ID)
        {
            Some(key) => key.clone(),
            None => return,
        }
    };
    let (severity, mut options) = match config.rules.get(&id) {
        Some(RuleSetting::On { severity, options }) => (*severity, options.clone()),
        // Off, or absent (the rule then runs with default — empty — options, so no dictionaries).
        _ => return,
    };

    let dict_paths: Vec<String> = options
        .get("dictionaries")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let mut loaded = false;
    if !dict_paths.is_empty() {
        let (terms, _) = load_terms_from_paths(&dict_paths, host, base_dir, stderr);
        if !terms.is_empty() {
            append_terms(&mut options, terms);
            loaded = true;
        }
    }
    report_invalid_regexes(&options, stderr);
    if loaded {
        config
            .rules
            .insert(id, RuleSetting::On { severity, options });
    }
}

/// Load and merge the terms of one or more dictionary paths (following imports). Returns the
/// accumulated terms and whether any read/parse/import-depth error occurred (noted on stderr).
pub fn load_terms_from_paths(
    dict_paths: &[String],
    host: &dyn Host,
    base_dir: &Path,
    stderr: &mut dyn Write,
) -> (Vec<Value>, bool) {
    let mut visited = BTreeSet::new();
    let mut terms: Vec<Value> = Vec::new();
    let mut had_error = false;
    for rel in dict_paths {
        let path = normalize(&base_dir.join(rel));
        load_into(
            &path,
            host,
            &mut visited,
            0,
            true,
            &[],
            stderr,
            &mut terms,
            &mut had_error,
        );
    }
    (terms, had_error)
}

/// Read, parse, and recursively `import` the dictionary at `path`, appending each term to
/// `terms`. Errors are noted on `stderr` and skipped. The `visited` set (keyed by the normalized
/// path) stops cycles and avoids loading a diamond-included file twice.
///
/// `follow_imports` is false when an import declared `disableImports`; `ignore_rules` filters the
/// rules declared directly by this file (an import's `ignoreRules`).
#[allow(clippy::too_many_arguments)]
fn load_into(
    path: &Path,
    host: &dyn Host,
    visited: &mut BTreeSet<PathBuf>,
    depth: usize,
    follow_imports: bool,
    ignore_rules: &[PrhIgnoreRule],
    stderr: &mut dyn Write,
    terms: &mut Vec<Value>,
    had_error: &mut bool,
) {
    if depth > MAX_IMPORT_DEPTH {
        let _ = writeln!(
            stderr,
            "note: prh: prh import depth limit reached at {}",
            path.display()
        );
        *had_error = true;
        return;
    }
    if !visited.insert(path.to_path_buf()) {
        return; // already loaded (a cycle, or a diamond include)
    }
    let text = match host.read_to_string(path, MAX_CONFIG) {
        Ok(text) => text,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "note: prh: could not read prh dictionary {}: {e}",
                path.display()
            );
            *had_error = true;
            return;
        }
    };
    let dict = match parse_dictionary(path, &text) {
        Ok(dict) => dict,
        Err(e) => {
            let _ = writeln!(stderr, "note: prh: {}: {e}", path.display());
            *had_error = true;
            return;
        }
    };
    if follow_imports {
        // Imports are resolved relative to *this* file's directory.
        let parent = path.parent().unwrap_or(Path::new(""));
        for import in &dict.imports {
            load_into(
                &normalize(&parent.join(&import.path)),
                host,
                visited,
                depth + 1,
                !import.disable_imports,
                &import.ignore_rules,
                stderr,
                terms,
                had_error,
            );
        }
    }
    for entry in dict.terms {
        if !entry_matches_ignore(&entry, ignore_rules) {
            terms.push(entry);
        }
    }
}

/// A dictionary parsed into the common shape used by the loader: its `imports` and normalized
/// term entries (the same JSON shape as `prh`'s inline `options.terms`).
struct LoadedDictionary {
    imports: Vec<PrhImport>,
    terms: Vec<Value>,
}

/// Parse one dictionary file, auto-detecting its format from its extension/name and parsed YAML
/// structure.
///
/// - `.json` / `.jsonc` → extended terminology dictionary when it has `terms` (or other extended
///   fields), otherwise Proofdict, otherwise extended terminology dictionary fallback.
/// - `*.prh.yml` / `*.prh.yaml` → legacy prh dictionary.
/// - YAML → classified structurally by [`detect_yaml_dictionary_kind`].
fn parse_dictionary(path: &Path, text: &str) -> Result<LoadedDictionary, String> {
    let ext = path
        .extension()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase);
    if matches!(ext.as_deref(), Some("json" | "jsonc")) {
        return parse_json_dictionary(text);
    }
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let explicit_prh = name.ends_with(".prh.yml") || name.ends_with(".prh.yaml");
    if explicit_prh {
        let dict = parse_prh(text).map_err(|e| e.to_string())?;
        return prh_dictionary_to_loaded(dict);
    }
    match detect_yaml_dictionary_kind(text) {
        YamlDictionaryKind::TermDictionary => {
            let dict = parse_term_dictionary(text, false).map_err(|e| e.to_string())?;
            term_dictionary_to_loaded(dict)
        }
        YamlDictionaryKind::Prh => {
            let dict = parse_prh(text).map_err(|e| e.to_string())?;
            prh_dictionary_to_loaded(dict)
        }
        YamlDictionaryKind::Proofdict => {
            let dict = parse_proofdict(text, false).map_err(|e| e.to_string())?;
            term_dictionary_to_loaded(dict)
        }
        YamlDictionaryKind::PatternRules => {
            let dict = parse_pattern_rules(text).map_err(|e| e.to_string())?;
            term_dictionary_to_loaded(dict)
        }
    }
}

/// Parse a JSON/JSONC dictionary: inspect top-level keys first so extended terminology
/// dictionaries commit to [`parse_term_dictionary`] and surface validation errors instead of
/// silently falling back to Proofdict (which ignores unknown keys like `terms`).
fn parse_json_dictionary(text: &str) -> Result<LoadedDictionary, String> {
    if is_json_term_dictionary(text) {
        let dict = parse_term_dictionary(text, true).map_err(|e| e.to_string())?;
        return term_dictionary_to_loaded(dict);
    }
    let dict = parse_proofdict(text, true).map_err(|e| e.to_string())?;
    term_dictionary_to_loaded(dict)
}

/// Convert an extended term dictionary into the loader's common shape.
fn term_dictionary_to_loaded(dict: TermDictionary) -> Result<LoadedDictionary, String> {
    let imports = dict
        .imports
        .into_iter()
        .map(|path| PrhImport {
            path,
            disable_imports: false,
            ignore_rules: Vec::new(),
        })
        .collect();
    let mut terms = Vec::with_capacity(dict.terms.len());
    for entry in &dict.terms {
        terms.push(term_entry_to_value(entry)?);
    }
    Ok(LoadedDictionary { imports, terms })
}

/// Convert a legacy prh dictionary into the loader's common shape.
fn prh_dictionary_to_loaded(dict: PrhDictionary) -> Result<LoadedDictionary, String> {
    let mut terms = Vec::with_capacity(dict.rules.len());
    for rule in &dict.rules {
        terms.push(term_entry_to_value(&prh_rule_to_term_entry(rule))?);
    }
    Ok(LoadedDictionary {
        imports: dict.imports,
        terms,
    })
}

/// Serialize one extended term entry to the JSON value shape `prh` consumes.
fn term_entry_to_value(entry: &TermEntry) -> Result<Value, String> {
    serde_json::to_value(entry).map_err(|e| e.to_string())
}

/// Whether a term entry is excluded by any of an import's `ignoreRules`.
fn entry_matches_ignore(entry: &Value, ignore_rules: &[PrhIgnoreRule]) -> bool {
    ignore_rules
        .iter()
        .any(|ignore| matches_one_ignore(entry, ignore))
}

/// Whether a term entry matches one `ignoreRules` entry (an AND across its supplied `expected`
/// and `pattern` fields; an entry with neither matches nothing).
fn matches_one_ignore(entry: &Value, ignore: &PrhIgnoreRule) -> bool {
    let mut has_criterion = false;
    if let Some(expected) = &ignore.expected {
        has_criterion = true;
        if entry.get("expected").and_then(Value::as_str) != Some(expected.as_str()) {
            return false;
        }
    }
    if let Some(pattern) = &ignore.pattern {
        has_criterion = true;
        let Some(wanted) = parse_prh_pattern_str(pattern) else {
            return false;
        };
        if !entry_patterns(entry).contains(&wanted) {
            return false;
        }
    }
    has_criterion
}

/// Reconstruct the [`PrhPattern`] list of a normalized term entry, so an import's `ignoreRules`
/// pattern can be compared structurally (literal vs. regex with flags).
fn entry_patterns(entry: &Value) -> Vec<PrhPattern> {
    let mut out = Vec::new();
    if let Some(single) = entry.get("pattern").and_then(Value::as_str)
        && let Some(pattern) = parse_prh_pattern_str(single)
    {
        out.push(pattern);
    }
    if let Some(list) = entry.get("patterns").and_then(Value::as_array) {
        for raw in list.iter().filter_map(Value::as_str) {
            if let Some(pattern) = parse_prh_pattern_str(raw) {
                out.push(pattern);
            }
        }
    }
    if let Some(list) = entry.get("regexPatterns").and_then(Value::as_array) {
        for item in list {
            let Some(source) = item.get("source").and_then(Value::as_str) else {
                continue;
            };
            out.push(PrhPattern::Regex {
                source: source.to_string(),
                ignore_case: item
                    .get("ignoreCase")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                multiline: item
                    .get("multiline")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
        }
    }
    out
}

/// Report a warning for each regex pattern in the effective `prh` options that compiles on
/// neither engine, so a skipped rule is never silent.
fn report_invalid_regexes(options: &Value, stderr: &mut dyn Write) {
    for issue in validate_term_options(options) {
        let _ = writeln!(
            stderr,
            "warning: prh: term '{}' has an uncompilable regex pattern '{}'; the pattern is skipped",
            issue.expected, issue.pattern
        );
    }
}

/// Append `loaded` terms to `options.terms` (creating the array if needed), keeping any inline
/// terms first. `options` is the rule's options object (it is, since we read `dictionaries` from
/// it); a non-object is left untouched.
fn append_terms(options: &mut Value, loaded: Vec<Value>) {
    let Value::Object(obj) = options else { return };
    match obj.get_mut("terms") {
        Some(Value::Array(existing)) => existing.extend(loaded),
        _ => {
            obj.insert("terms".to_string(), Value::Array(loaded));
        }
    }
}

/// Parse a legacy prh dictionary and convert it into the extended terminology model.
///
/// Returns [`Migrated`] with warnings for import options (`disableImports` / `ignoreRules`) that
/// the extended model cannot express. Rejects input that is already in the extended format.
/// Proofdict and pattern-rules inputs are converted directly to the extended model.
pub fn migrate_prh_text(path: &Path, text: &str) -> Result<Migrated, String> {
    let ext = path
        .extension()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase);
    if matches!(ext.as_deref(), Some("json" | "jsonc")) {
        if is_json_term_dictionary(text) {
            return Err(already_extended_error());
        }
        let dictionary = parse_proofdict(text, true).map_err(|e| e.to_string())?;
        return Ok(Migrated {
            dictionary,
            warnings: Vec::new(),
        });
    }
    let detected = detect_yaml_dictionary_kind(text);
    if detected == YamlDictionaryKind::TermDictionary {
        return Err(already_extended_error());
    }
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let explicit_prh = name.ends_with(".prh.yml") || name.ends_with(".prh.yaml");
    let kind = if explicit_prh {
        YamlDictionaryKind::Prh
    } else {
        detected
    };
    match kind {
        YamlDictionaryKind::TermDictionary => Err(already_extended_error()),
        YamlDictionaryKind::Proofdict => {
            let dictionary = parse_proofdict(text, false).map_err(|e| e.to_string())?;
            Ok(Migrated {
                dictionary,
                warnings: Vec::new(),
            })
        }
        YamlDictionaryKind::PatternRules => {
            let dictionary = parse_pattern_rules(text).map_err(|e| e.to_string())?;
            Ok(Migrated {
                dictionary,
                warnings: Vec::new(),
            })
        }
        YamlDictionaryKind::Prh => {
            let dict = parse_prh(text).map_err(|e| e.to_string())?;
            let mut warnings = Vec::new();
            for import in &dict.imports {
                if import.disable_imports || !import.ignore_rules.is_empty() {
                    warnings.push(format!(
                        "import '{}' uses disableImports/ignoreRules, which the extended dictionary format cannot express; kept as a plain path",
                        import.path
                    ));
                }
            }
            let dictionary = prh_to_term_dictionary(&dict);
            Ok(Migrated {
                dictionary,
                warnings,
            })
        }
    }
}

fn already_extended_error() -> String {
    "input already uses the extended TsuzuLint dictionary format; expected a prh dictionary"
        .to_string()
}

/// Serialize an extended term dictionary as YAML or pretty JSON (with a trailing newline).
pub fn serialize_term_dictionary(dict: &TermDictionary, json: bool) -> Result<String, String> {
    if json {
        let mut out = serde_json::to_string_pretty(dict).map_err(|e| e.to_string())?;
        out.push('\n');
        Ok(out)
    } else {
        yaml_serde::to_string(dict).map_err(|e| e.to_string())
    }
}

/// Verify one or more dictionaries: resolve imports, check that every regex compiles on at least
/// one engine, and run every `specs` case. Returns formatted issue messages, the loaded term
/// count, and whether a read/parse error occurred (already noted on stderr).
pub fn verify_dictionaries(
    paths: &[PathBuf],
    host: &dyn Host,
    stderr: &mut dyn Write,
) -> (Vec<String>, usize, bool) {
    let dict_paths: Vec<String> = paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let (terms, had_error) = load_terms_from_paths(&dict_paths, host, Path::new(""), stderr);
    let options = json!({ "terms": terms });
    let mut messages = Vec::new();
    for issue in validate_term_options(&options) {
        messages.push(format!(
            "uncompilable regex pattern '{}' in term '{}'",
            issue.pattern, issue.expected
        ));
    }
    for failure in tzlint_rules::rules::prh::verify_term_specs(&options) {
        messages.push(format!(
            "spec failed for term '{}': {:?} -> got {:?}, want {:?}",
            failure.expected, failure.from, failure.got, failure.want
        ));
    }
    (messages, terms.len(), had_error)
}

/// Lexically normalize a path — collapse `.` and resolve `..` components — so paths reached by
/// different spellings (`a/./b`, `a/../a/b`) compare equal in the `visited` cycle guard and read
/// the same file.
///
/// A `..` cancels a preceding normal segment, but a leading (or stacked) `..` on a *relative* path
/// is kept: it cannot be resolved without knowing the cwd, so `../shared/x.yml` must stay
/// `../shared/x.yml` — otherwise a dictionary or `imports` entry reached from a config given as
/// `--config ../cfg/.tzlintrc` would resolve to the wrong file (or fail to read). A `..`
/// directly under a root/prefix is dropped, since the root has no parent.
fn normalize(path: &Path) -> PathBuf {
    let mut out: Vec<Component> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            // `.copied()` releases the borrow on `out` so the `out.pop()` arm can mutate it.
            Component::ParentDir => match out.last().copied() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(Component::ParentDir),
            },
            other => out.push(other),
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use tzlint_core::{DirEntry, IoError};

    /// A minimal in-memory [`Host`]: only registered paths exist; only reads are exercised here.
    struct MapHost {
        files: BTreeMap<PathBuf, String>,
    }

    impl MapHost {
        fn new(files: &[(&str, &str)]) -> Self {
            MapHost {
                files: files
                    .iter()
                    .map(|(p, c)| (PathBuf::from(p), c.to_string()))
                    .collect(),
            }
        }
    }

    impl Host for MapHost {
        fn read_to_string(&self, path: &Path, _limit: usize) -> Result<String, IoError> {
            self.files.get(path).cloned().ok_or(IoError::NotFound)
        }
        fn write_atomic(&self, _path: &Path, _contents: &[u8]) -> Result<(), IoError> {
            Err(IoError::Other("read-only test host".to_string()))
        }
        fn exists(&self, path: &Path) -> bool {
            self.files.contains_key(path)
        }
        fn list_dir(&self, _dir: &Path) -> Result<Vec<DirEntry>, IoError> {
            Ok(Vec::new())
        }
    }

    /// A config with `prh` enabled and the given options.
    fn config_with_options(options: Value) -> Config {
        let mut rules = BTreeMap::new();
        rules.insert(
            RuleId::from(PRH_ID),
            RuleSetting::On {
                severity: None,
                options,
            },
        );
        Config {
            rules,
            ..Default::default()
        }
    }

    /// The `terms` array folded into the `prh` options after resolution.
    fn resolved_terms(config: &Config) -> Vec<Value> {
        let RuleSetting::On { options, .. } = config.rules.get(&RuleId::from(PRH_ID)).unwrap()
        else {
            panic!("prh missing");
        };
        options
            .get("terms")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    fn run(config: &mut Config, host: &dyn Host) -> String {
        let mut stderr = Vec::new();
        apply_prh_dictionaries(config, host, Path::new("/work"), &mut stderr);
        String::from_utf8(stderr).unwrap()
    }

    #[test]
    fn loads_literal_and_regex_terms_from_a_dictionary() {
        let host = MapHost::new(&[(
            "/work/web.prh.yml",
            "rules:\n  - expected: JavaScript\n    patterns: [Javascript]\n  \
             - expected: （$1）\n    pattern: /\\(([^)]+)\\)/\n",
        )]);
        let mut config = config_with_options(json!({ "dictionaries": ["web.prh.yml"] }));
        assert!(run(&mut config, &host).is_empty());
        let terms = resolved_terms(&config);
        assert_eq!(terms.len(), 2, "{terms:?}");
        assert_eq!(terms[0]["expected"], json!("JavaScript"));
        assert_eq!(terms[0]["patterns"], json!(["Javascript"]));
        assert_eq!(terms[1]["expected"], json!("（$1）"));
        assert_eq!(
            terms[1]["regexPatterns"][0]["source"],
            json!("\\(([^)]+)\\)")
        );
    }

    #[test]
    fn loads_terms_from_the_ja_prh_alias_key() {
        let host = MapHost::new(&[(
            "/work/web.prh.yml",
            "rules:\n  - expected: JavaScript\n    patterns: [Javascript]\n",
        )]);
        let mut rules = BTreeMap::new();
        rules.insert(
            RuleId::from("ja-prh"),
            RuleSetting::On {
                severity: None,
                options: json!({ "dictionaries": ["web.prh.yml"] }),
            },
        );
        let mut config = Config {
            rules,
            ..Default::default()
        };
        assert!(run(&mut config, &host).is_empty());
        // The alias key is updated in place; the canonical key is not synthesized.
        let RuleSetting::On { options, .. } = config
            .rules
            .get(&RuleId::from("ja-prh"))
            .expect("ja-prh alias remains")
        else {
            panic!("ja-prh alias missing");
        };
        let terms = options["terms"].as_array().expect("terms array");
        assert_eq!(terms.len(), 1, "{terms:?}");
        assert_eq!(terms[0]["expected"], json!("JavaScript"));
        assert!(!config.rules.contains_key(&RuleId::from(PRH_ID)));
    }

    #[test]
    fn canonical_prh_wins_over_the_ja_prh_alias() {
        let host = MapHost::new(&[
            (
                "/work/canonical.prh.yml",
                "rules:\n  - expected: Canonical\n    pattern: canon\n",
            ),
            (
                "/work/alias.prh.yml",
                "rules:\n  - expected: Alias\n    pattern: alias\n",
            ),
        ]);
        let mut rules = BTreeMap::new();
        rules.insert(
            RuleId::from("ja-prh"),
            RuleSetting::On {
                severity: None,
                options: json!({ "dictionaries": ["alias.prh.yml"] }),
            },
        );
        rules.insert(
            RuleId::from(PRH_ID),
            RuleSetting::On {
                severity: None,
                options: json!({ "dictionaries": ["canonical.prh.yml"] }),
            },
        );
        let mut config = Config {
            rules,
            ..Default::default()
        };
        assert!(run(&mut config, &host).is_empty());
        let RuleSetting::On { options, .. } = config
            .rules
            .get(&RuleId::from(PRH_ID))
            .expect("canonical key remains")
        else {
            panic!("canonical key missing");
        };
        let terms = options["terms"].as_array().expect("terms array");
        assert_eq!(terms.len(), 1, "{terms:?}");
        assert_eq!(terms[0]["expected"], json!("Canonical"));
        // The alias entry is left untouched.
        let RuleSetting::On { options, .. } = config
            .rules
            .get(&RuleId::from("ja-prh"))
            .expect("alias key remains")
        else {
            panic!("alias key missing");
        };
        assert!(options.get("terms").is_none(), "{options}");
    }

    #[test]
    fn inline_terms_are_kept_before_loaded_ones() {
        let host = MapHost::new(&[(
            "/work/d.prh.yml",
            "rules:\n  - expected: B\n    pattern: b\n",
        )]);
        let mut config = config_with_options(json!({
            "terms": [{ "expected": "A", "patterns": ["a"] }],
            "dictionaries": ["d.prh.yml"],
        }));
        run(&mut config, &host);
        let terms = resolved_terms(&config);
        assert_eq!(terms.len(), 2);
        assert_eq!(terms[0]["expected"], json!("A")); // inline first
        assert_eq!(terms[1]["expected"], json!("B")); // loaded after
    }

    #[test]
    fn follows_imports_relative_to_the_importing_file() {
        let host = MapHost::new(&[
            (
                "/work/main.prh.yml",
                "imports:\n  - ./sub/base.prh.yml\nrules:\n  - expected: Main\n    pattern: main\n",
            ),
            (
                "/work/sub/base.prh.yml",
                "rules:\n  - expected: Base\n    pattern: base\n",
            ),
        ]);
        let mut config = config_with_options(json!({ "dictionaries": ["main.prh.yml"] }));
        run(&mut config, &host);
        let expecteds: Vec<String> = resolved_terms(&config)
            .iter()
            .filter_map(|t| t["expected"].as_str().map(str::to_string))
            .collect();
        // Imported terms load before the importing file's own.
        assert_eq!(expecteds, vec!["Base".to_string(), "Main".to_string()]);
    }

    #[test]
    fn a_cyclic_import_terminates() {
        let host = MapHost::new(&[
            (
                "/work/a.prh.yml",
                "imports:\n  - ./b.prh.yml\nrules:\n  - expected: A\n    pattern: a\n",
            ),
            (
                "/work/b.prh.yml",
                "imports:\n  - ./a.prh.yml\nrules:\n  - expected: B\n    pattern: b\n",
            ),
        ]);
        let mut config = config_with_options(json!({ "dictionaries": ["a.prh.yml"] }));
        run(&mut config, &host); // must not loop forever
        // Each file loads exactly once.
        assert_eq!(resolved_terms(&config).len(), 2);
    }

    #[test]
    fn a_missing_dictionary_is_noted_and_skipped() {
        let host = MapHost::new(&[]);
        let mut config = config_with_options(json!({ "dictionaries": ["nope.prh.yml"] }));
        let notes = run(&mut config, &host);
        assert!(notes.contains("note: prh:"), "{notes}");
        assert!(notes.contains("could not read"), "{notes}");
        assert!(resolved_terms(&config).is_empty());
    }

    #[test]
    fn a_malformed_dictionary_is_noted_and_skipped() {
        // A dictionary that does not parse is reported with its path and skipped, never fatal.
        let host = MapHost::new(&[("/work/broken.prh.yml", "rules: [unterminated\n")]);
        let mut config = config_with_options(json!({ "dictionaries": ["broken.prh.yml"] }));
        let notes = run(&mut config, &host);
        assert!(notes.contains("broken.prh.yml"), "{notes}");
        assert!(resolved_terms(&config).is_empty());
    }

    #[test]
    fn a_relative_config_dir_keeps_parent_segments_when_resolving() {
        // Regression: with `--config ../cfg/.tzlintrc.json` the dictionary base dir is relative and
        // begins with `..`. The dictionary must resolve under that `../cfg`, not a `..`-stripped
        // `cfg` — `normalize` keeps a leading `..` it cannot cancel.
        let host = MapHost::new(&[(
            "../cfg/web.prh.yml",
            "rules:\n  - expected: JavaScript\n    pattern: Javascript\n",
        )]);
        let mut config = config_with_options(json!({ "dictionaries": ["web.prh.yml"] }));
        let mut stderr = Vec::new();
        apply_prh_dictionaries(&mut config, &host, Path::new("../cfg"), &mut stderr);
        assert!(String::from_utf8(stderr).unwrap().is_empty());
        let terms = resolved_terms(&config);
        assert_eq!(terms.len(), 1, "{terms:?}");
        assert_eq!(terms[0]["expected"], json!("JavaScript"));
    }

    #[test]
    fn no_dictionaries_option_is_a_no_op() {
        let host = MapHost::new(&[]);
        let mut config =
            config_with_options(json!({ "terms": [{ "expected": "A", "patterns": ["a"] }] }));
        run(&mut config, &host);
        // Untouched: just the inline term.
        assert_eq!(resolved_terms(&config).len(), 1);
    }

    #[test]
    fn disabled_prh_is_left_alone() {
        let host = MapHost::new(&[(
            "/work/d.prh.yml",
            "rules:\n  - expected: B\n    pattern: b\n",
        )]);
        let mut config = Config::default();
        config.rules.insert(RuleId::from(PRH_ID), RuleSetting::Off);
        run(&mut config, &host);
        assert!(matches!(
            config.rules.get(&RuleId::from(PRH_ID)),
            Some(RuleSetting::Off)
        ));
    }

    #[test]
    fn normalize_collapses_dot_and_parent_components() {
        assert_eq!(
            normalize(Path::new("/work/./sub/../a.yml")),
            PathBuf::from("/work/a.yml")
        );
    }

    #[test]
    fn normalize_keeps_leading_parent_components_on_relative_paths() {
        // A leading `..` has nothing to cancel and cannot be resolved lexically, so it is kept —
        // a relative `--config ../cfg/.tzlintrc.json` must still reach `../shared/web.prh.yml`.
        assert_eq!(
            normalize(Path::new("../shared/web.prh.yml")),
            PathBuf::from("../shared/web.prh.yml")
        );
        // Stacked leading `..` are all kept (the naive `PathBuf::pop()` form drops all but one).
        assert_eq!(
            normalize(Path::new("../../a/b/../c.yml")),
            PathBuf::from("../../a/c.yml")
        );
        // An interior `..` still cancels the segment before it before the leading ones remain.
        assert_eq!(
            normalize(Path::new("../a/../b.yml")),
            PathBuf::from("../b.yml")
        );
    }

    #[test]
    fn normalize_drops_parent_components_at_the_root() {
        // The root has no parent, so `..` directly under it is a no-op rather than an escape.
        assert_eq!(normalize(Path::new("/../a.yml")), PathBuf::from("/a.yml"));
    }

    #[test]
    fn loads_extended_yaml_and_jsonc_dictionaries() {
        let host = MapHost::new(&[
            (
                "/work/terms.yml",
                "version: 1\nterms:\n  - expected: JavaScript\n    patterns: [Javascript]\n    allow: [\"Javascript\"]\n    autofix: false\n",
            ),
            (
                "/work/terms.jsonc",
                "{\n  // comment\n  \"terms\": [{ \"expected\": \"TypeScript\", \"patterns\": [\"Typescript\",], }],\n}\n",
            ),
        ]);
        let mut config = config_with_options(json!({
            "dictionaries": ["terms.yml", "terms.jsonc"],
        }));
        let notes = run(&mut config, &host);
        assert!(notes.is_empty(), "{notes}");
        let terms = resolved_terms(&config);
        assert_eq!(terms.len(), 2, "{terms:?}");
        assert_eq!(terms[0]["expected"], json!("JavaScript"));
        assert_eq!(terms[0]["allow"], json!(["Javascript"]));
        assert_eq!(terms[0]["autofix"], json!(false));
        assert_eq!(terms[1]["expected"], json!("TypeScript"));
    }

    #[test]
    fn prh_import_disable_imports_and_ignore_rules_are_honored() {
        let host = MapHost::new(&[
            (
                "/work/main.prh.yml",
                "imports:\n  - path: ./child.prh.yml\n    disableImports: true\n    ignoreRules:\n      - expected: Ignored\n      - pattern: /drop/\nrules:\n  - expected: Main\n    pattern: main\n",
            ),
            (
                "/work/child.prh.yml",
                "imports:\n  - ./grandchild.prh.yml\nrules:\n  - expected: Ignored\n    pattern: ignored\n  - expected: Dropped\n    pattern: /drop/\n  - expected: Kept\n    pattern: kept\n",
            ),
            (
                "/work/grandchild.prh.yml",
                "rules:\n  - expected: Grandchild\n    pattern: grand\n",
            ),
        ]);
        let mut config = config_with_options(json!({ "dictionaries": ["main.prh.yml"] }));
        run(&mut config, &host);
        let terms = resolved_terms(&config);
        let expected: Vec<&str> = terms
            .iter()
            .filter_map(|t| t["expected"].as_str())
            .collect();
        // child's own rules load (minus the ignored ones), but disableImports stops grandchild.
        assert_eq!(expected, vec!["Kept", "Main"]);
    }

    #[test]
    fn uncompilable_regex_is_warned_not_silent() {
        let host = MapHost::new(&[(
            "/work/bad.yml",
            "terms:\n  - expected: X\n    patterns: [\"/([unclosed/\"]\n",
        )]);
        let mut config = config_with_options(json!({ "dictionaries": ["bad.yml"] }));
        let notes = run(&mut config, &host);
        assert!(notes.contains("warning: prh:"), "{notes}");
        assert!(
            notes.contains("uncompilable regex pattern") && notes.contains("([unclosed"),
            "{notes}"
        );
    }

    #[test]
    fn migrate_converts_prh_and_warns_about_import_options() {
        let text = "version: 1\nimports:\n  - path: ./base.yml\n    disableImports: true\nrules:\n  - expected: JavaScript\n    pattern: Javascript\n";
        let migrated = migrate_prh_text(Path::new("web.prh.yml"), text).expect("migrates");
        assert_eq!(migrated.dictionary.terms.len(), 1);
        assert_eq!(migrated.dictionary.terms[0].expected, "JavaScript");
        assert_eq!(migrated.dictionary.imports, vec!["./base.yml"]);
        assert_eq!(migrated.warnings.len(), 1, "{:?}", migrated.warnings);
        let yaml = serialize_term_dictionary(&migrated.dictionary, false).expect("yaml");
        assert!(yaml.contains("expected: JavaScript"), "{yaml}");
        // Default-valued fields are omitted from migrated output.
        assert!(!yaml.contains("autofix"), "{yaml}");
        let json = serialize_term_dictionary(&migrated.dictionary, true).expect("json");
        let value: Value = serde_json::from_str(&json).expect("valid json");
        assert_eq!(value["terms"][0]["expected"], json!("JavaScript"));
        assert!(value["terms"][0].get("autofix").is_none(), "{json}");
    }

    #[test]
    fn verify_reports_spec_failures_and_invalid_regexes() {
        let host = MapHost::new(&[(
            "bad.prh.yml",
            "rules:\n  - expected: JavaScript\n    patterns: [Javascript]\n    specs:\n      - from: Javascript\n        to: JavaScript\n      - from: Javascript\n        to: Nope\n  - expected: Broken\n    pattern: /([unclosed/\n",
        )]);
        let mut stderr = Vec::new();
        let (messages, terms, had_error) =
            verify_dictionaries(&[PathBuf::from("bad.prh.yml")], &host, &mut stderr);
        assert!(!had_error, "{}", String::from_utf8_lossy(&stderr));
        assert_eq!(terms, 2);
        assert!(
            messages.iter().any(|m| m.contains("spec failed")),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m.contains("uncompilable regex pattern")),
            "{messages:?}"
        );
    }

    #[test]
    fn parse_dictionary_detects_pattern_rules_and_proofdict_yaml() {
        let pattern_rules = parse_dictionary(
            Path::new("/work/dict/pattern-rules.yml"),
            "patterns:\n  - pattern: \"ログイン・通知用メールアドレス\"\n    message: \"半角中点を使う\"\n  - pattern: /ECMASCRIPT\\d+/i\n    message: \"大文字 ECMAScript\"\n",
        )
        .expect("parses pattern-rules");
        assert_eq!(pattern_rules.terms.len(), 2);
        assert_eq!(pattern_rules.terms[0]["expected"], json!(""));
        assert_eq!(pattern_rules.terms[0]["autofix"], json!(false));
        assert_eq!(
            pattern_rules.terms[0]["patterns"],
            json!(["ログイン・通知用メールアドレス"])
        );
        assert_eq!(pattern_rules.terms[0]["message"], json!("半角中点を使う"));
        assert_eq!(
            pattern_rules.terms[1]["regexPatterns"][0]["source"],
            json!("ECMASCRIPT\\d+"),
        );
        assert_eq!(pattern_rules.terms[1]["autofix"], json!(false));

        let proofdict_sequence = parse_dictionary(
            Path::new("/work/dict/proofdict.yml"),
            "- id: webkit\n  expected: WebKit\n  patterns: [webkit]\n  allows: [\"{{COMBINATION_WORD}}\"]\n  description: Use WebKit\n- patterns: [TODO]\n  description: prohibited\n",
        )
        .expect("parses sequence");
        assert_eq!(proofdict_sequence.terms.len(), 2);
        assert_eq!(proofdict_sequence.terms[0]["expected"], json!("WebKit"));
        assert_eq!(proofdict_sequence.terms[0]["message"], json!("Use WebKit"));
        assert_eq!(
            proofdict_sequence.terms[0]["allow"],
            json!(["{{COMBINATION_WORD}}"])
        );
        assert_eq!(proofdict_sequence.terms[1]["expected"], json!(""));
        assert_eq!(proofdict_sequence.terms[1]["autofix"], json!(false));

        let multidoc = parse_dictionary(
            Path::new("/work/dict/proofdict-multidoc.yml"),
            "---\nid: one\npatterns:\n  - foo\nexpected: Foo\ndescription: first\n---\nid: two\npatterns:\n  - bar\n",
        )
        .expect("parses multidoc");
        assert_eq!(multidoc.terms.len(), 2);
        assert!(multidoc.terms[0].get("autofix").is_none());
        assert_eq!(multidoc.terms[0]["expected"], json!("Foo"));
        assert_eq!(multidoc.terms[1]["expected"], json!(""));
        assert_eq!(multidoc.terms[1]["autofix"], json!(false));

        let wrapped_rules = parse_dictionary(
            Path::new("/work/dict/proofdict-rules.yml"),
            "rules:\n  - id: one\n    patterns: [foo]\n    expected: Foo\n    description: first\n",
        )
        .expect("parses rules wrapper");
        assert_eq!(wrapped_rules.terms.len(), 1);
        assert_eq!(wrapped_rules.terms[0]["expected"], json!("Foo"));
        assert_eq!(wrapped_rules.terms[0]["message"], json!("first"));

        let scalar_prh = parse_dictionary(
            Path::new("/work/dict/legacy.prh.yml"),
            "rules:\n  - expected: 全角\n    patterns: ぜんかく\n",
        )
        .expect("parses scalar patterns");
        assert_eq!(scalar_prh.terms.len(), 1);
        assert_eq!(scalar_prh.terms[0]["patterns"], json!(["ぜんかく"]));
    }

    #[test]
    fn parse_dictionary_detects_json_extended_and_proofdict() {
        let extended = parse_dictionary(
            Path::new("/work/terms.jsonc"),
            "{\n  // comment\n  \"terms\": [{ \"expected\": \"JavaScript\", \"patterns\": [\"Javascript\",], }],\n}\n",
        )
        .expect("parses extended jsonc");
        assert_eq!(extended.terms.len(), 1);
        assert_eq!(extended.terms[0]["expected"], json!("JavaScript"));

        let rules = parse_dictionary(
            Path::new("/work/proofdict.json"),
            "{\n  // comment\n  \"rules\": [\n    { \"id\": \"webkit\", \"expected\": \"WebKit\", \"patterns\": [\"webkit\"], \"allows\": [\"{{COMBINATION_WORD}}\"], \"description\": \"Use WebKit\", },\n    { \"patterns\": [\"TODO\"], \"description\": \"prohibited\", },\n  ],\n}\n",
        )
        .expect("parses proofdict jsonc");
        assert_eq!(rules.terms.len(), 2);
        assert_eq!(rules.terms[0]["expected"], json!("WebKit"));
        assert_eq!(rules.terms[0]["allow"], json!(["{{COMBINATION_WORD}}"]));
        assert_eq!(rules.terms[1]["expected"], json!(""));
        assert_eq!(rules.terms[1]["autofix"], json!(false));

        let array = parse_dictionary(
            Path::new("/work/proofdict-array.json"),
            "[{\"expected\":\"Foo\",\"patterns\":[\"foo\"]}]\n",
        )
        .expect("parses array");
        assert_eq!(array.terms.len(), 1);
        assert_eq!(array.terms[0]["expected"], json!("Foo"));

        let single = parse_dictionary(
            Path::new("/work/proofdict-single.json"),
            "{\"expected\":\"Bar\",\"pattern\":\"bar\"}\n",
        )
        .expect("parses single");
        assert_eq!(single.terms.len(), 1);
        assert_eq!(single.terms[0]["expected"], json!("Bar"));
    }

    #[test]
    fn migrate_handles_proofdict_and_pattern_rules_and_rejects_extended() {
        let proofdict = migrate_prh_text(
            Path::new("/work/proofdict.yml"),
            "id: webkit\nexpected: WebKit\npatterns: [webkit]\ndescription: Use WebKit\n",
        )
        .expect("migrates proofdict");
        assert_eq!(proofdict.dictionary.terms.len(), 1);
        assert_eq!(proofdict.dictionary.terms[0].expected, "WebKit");
        assert_eq!(
            proofdict.dictionary.terms[0].message.as_deref(),
            Some("Use WebKit")
        );
        assert!(proofdict.warnings.is_empty());

        let pattern_rules = migrate_prh_text(
            Path::new("/work/pattern-rules.yml"),
            "patterns:\n  - pattern: TODO\n    message: remove TODO\n",
        )
        .expect("migrates pattern-rules");
        assert_eq!(pattern_rules.dictionary.terms.len(), 1);
        assert_eq!(pattern_rules.dictionary.terms[0].expected, "");
        assert!(!pattern_rules.dictionary.terms[0].autofix);
        assert_eq!(
            pattern_rules.dictionary.terms[0].message.as_deref(),
            Some("remove TODO")
        );

        let json_proofdict = migrate_prh_text(
            Path::new("/work/proofdict.json"),
            "{\"rules\":[{\"patterns\":[\"TODO\"],\"description\":\"prohibited\"}]}\n",
        )
        .expect("migrates json proofdict");
        assert_eq!(json_proofdict.dictionary.terms.len(), 1);
        assert!(!json_proofdict.dictionary.terms[0].autofix);

        assert!(
            migrate_prh_text(
                Path::new("/work/terms.yml"),
                "terms:\n  - expected: A\n    patterns: [a]\n"
            )
            .is_err()
        );
        assert!(
            migrate_prh_text(
                Path::new("/work/terms.json"),
                "{\"terms\":[{\"expected\":\"A\",\"patterns\":[\"a\"]}]}\n"
            )
            .is_err()
        );
    }

    #[test]
    fn verify_proofdict_specs_with_allows_pass() {
        let host = MapHost::new(&[(
            "/work/proofdict.yml",
            "id: webkit\nexpected: WebKit\npatterns: [webkit]\nallows:\n  - \"{{COMBINATION_WORD}}\"\n  - /node-webkit/\ndescription: Use WebKit\nspecs:\n  - from: node-webkit と webkit\n    to: node-webkit と WebKit\n",
        )]);
        let mut stderr = Vec::new();
        let (messages, terms, had_error) =
            verify_dictionaries(&[PathBuf::from("/work/proofdict.yml")], &host, &mut stderr);
        assert!(!had_error, "{}", String::from_utf8_lossy(&stderr));
        assert_eq!(terms, 1);
        assert!(messages.is_empty(), "{messages:?}");
    }

    #[test]
    fn import_only_prh_with_document_separator_loads_child_rules() {
        let host = MapHost::new(&[
            ("/work/dict.yml", "---\nversion: 1\nimports: [base.yml]\n"),
            (
                "/work/base.yml",
                "rules:\n  - expected: WebKit\n    pattern: webkit\n",
            ),
        ]);
        let mut stderr = Vec::new();
        let (terms, had_error) = load_terms_from_paths(
            &["dict.yml".to_string()],
            &host,
            Path::new("/work"),
            &mut stderr,
        );
        assert!(!had_error, "{}", String::from_utf8_lossy(&stderr));
        assert_eq!(terms.len(), 1);
        assert_eq!(terms[0]["expected"], "WebKit");
    }

    #[test]
    fn proofdict_defaults_word_boundary_and_omits_blank_description() {
        let loaded = parse_dictionary(
            Path::new("/work/proofdict.yml"),
            "- expected: WebKit\n  patterns: [webkit]\n  description: ''\n",
        )
        .expect("parses proofdict");
        assert_eq!(loaded.terms.len(), 1);
        assert_eq!(loaded.terms[0]["wordBoundary"], json!(true));
        assert!(loaded.terms[0].get("message").is_none());
    }

    #[test]
    fn prh_block_scalar_containing_description_keeps_word_boundary() {
        let host = MapHost::new(&[(
            "/work/dict.yml",
            "rules:\n  - expected: Foo\n    pattern: foo\n    options:\n      wordBoundary: true\n    prh: |\n      description: use Foo\n",
        )]);
        let mut stderr = Vec::new();
        let (terms, had_error) = load_terms_from_paths(
            &["dict.yml".to_string()],
            &host,
            Path::new("/work"),
            &mut stderr,
        );
        assert!(!had_error, "{}", String::from_utf8_lossy(&stderr));
        assert_eq!(terms.len(), 1);
        assert_eq!(terms[0]["wordBoundary"], true);
    }

    #[test]
    fn yaml_rules_without_expected_or_metadata_load_as_diagnostic_only() {
        let host = MapHost::new(&[("/work/dict.yml", "rules:\n  - patterns: [TODO]\n")]);
        let mut stderr = Vec::new();
        let (terms, had_error) = load_terms_from_paths(
            &["dict.yml".to_string()],
            &host,
            Path::new("/work"),
            &mut stderr,
        );
        assert!(!had_error, "{}", String::from_utf8_lossy(&stderr));
        assert_eq!(terms.len(), 1);
        assert_eq!(terms[0]["autofix"], false);
    }

    #[test]
    fn invalid_extended_json_dictionary_preserves_parse_error_without_proofdict_fallback() {
        let bad_json = r#"{
            "terms": [
                { "expected": "JavaScript", "patterns": ["Javascript"] },
                { "patterns": ["TODO"], "autofix": true }
            ]
        }"#;
        let host = MapHost::new(&[("/work/terms.json", bad_json)]);
        let mut stderr = Vec::new();
        let (terms, had_error) = load_terms_from_paths(
            &["terms.json".to_string()],
            &host,
            Path::new("/work"),
            &mut stderr,
        );
        assert!(had_error, "validation error must not be swallowed");
        assert!(terms.is_empty());
        let note = String::from_utf8_lossy(&stderr);
        assert!(note.contains("expected"), "{note}");

        let err = migrate_prh_text(Path::new("/work/terms.json"), bad_json)
            .err()
            .expect("already extended JSON should be rejected");
        assert!(err.contains("already uses the extended"), "{err}");
    }
}
