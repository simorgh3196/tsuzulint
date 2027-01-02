//! Command orchestration: resolve the config, run the pipeline over each file, and report.
//!
//! Every filesystem touch goes through the injected [`Host`], and the working directory is
//! passed in rather than read from the process, so the whole flow is unit-testable against an
//! in-memory host (see the tests) and reused unchanged by any embedder. Each command returns an
//! [`ExitStatus`]; [`run`] turns an unexpected error into a message on stderr and the `Error`
//! status.
//!
//! Output policy: writes to **stdout** are user-facing results, so their errors propagate (a
//! failed result write becomes `Error`). Writes to **stderr** (errors, notes) are best-effort
//! `let _ = writeln!(…)`: a failed stderr write must not abort the run or change the exit code,
//! which already signals the outcome.
//!
//! Inputs are expanded by [`expand`] (globs / directories / the `-` stdin sentinel). Stdin is
//! linted/fixed in memory under the label `<stdin>` and is never cached. `fix -` writes the fixed
//! document to **stdout** (a pass-through filter), so its progress/summary move to stderr to keep
//! stdout a pure artifact; file fixes keep their progress on stdout as before.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use tzlint_ast::morphology::Lang;
use tzlint_core::io::{MAX_CONFIG, MAX_DICT, MAX_FILE};
use tzlint_core::{
    CacheKey, Config, ConfigFormat, DEFAULT_JA_DICT, DefaultDict, DictId, DictSource,
    DocumentCache, Host, MorphologyRegistry, MorphologySetting, ProcessorConfig, RegionRules,
    Registry, cache_key_with_fingerprint, config_fingerprint, decompress_dictionary,
    default_dictionary, discover, lint_document, provision_dictionary,
    provision_dictionary_from_url,
};
use tzlint_morphology_native::LinderaProvider;
use tzlint_pdk::{Diagnostic, WhitespaceProvider};

use crate::cli::{
    Cli, Command, DictCommand, OutputFormat, PrhCommand, RuleListFormat, RulesCommand,
};
use crate::expand;
use crate::output::{self, FileReport};
use crate::prh_dict;
#[cfg(test)]
use crate::rules::region_rules_for;
use crate::rules::{
    any_effective_rules_with_plugins, plugin_rule_info, plugin_rule_infos, processor_config_for,
    region_rules_for_with_plugins, rule_info, rule_infos, unknown_rule_ids_excluding,
};

/// The path label used for diagnostics linted from standard input.
const STDIN_LABEL: &str = "<stdin>";

/// Version folded into cache keys for every built-in rule, so a release that changes built-in
/// rule behavior invalidates persisted `.tzlintcache` entries.
const BUILTIN_RULE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Precomputed per-extension lint plan (processor config, resolved rules, and the morphology
/// cache fingerprint for those rules computed without provisioning a dictionary).
struct Plan {
    processor_config: ProcessorConfig,
    region_rules: RegionRules,
    morphology_fingerprint: Vec<u8>,
    /// `(plugin rule id, blake3 hex)` pairs for the cache key's rule versions.
    plugin_versions: Vec<(String, String)>,
}

type PlanMap = BTreeMap<Option<String>, Plan>;

/// A cache-missed file read and ready for linting.
struct Miss {
    idx: usize,
    path: PathBuf,
    ext: Option<String>,
    source: String,
}

fn normalized_ext(ext: Option<&str>) -> Option<String> {
    ext.map(|e| e.to_ascii_lowercase())
}

/// Compute a morphology fingerprint without loading/provisioning a dictionary. A dummy provider
/// with the same language and pin produces the exact same fingerprint
/// `MorphologyRegistry::fingerprint` computes for a real registry.
fn dummy_morphology_fingerprint(lang: Lang, pin: [u8; 32], rules: &RegionRules) -> Vec<u8> {
    let mut registry = MorphologyRegistry::new();
    registry.insert(
        Box::new(WhitespaceProvider::new(lang)),
        DictId::from_pin(pin),
    );
    registry.fingerprint(rules)
}

/// Compute the cache key's morphology fingerprint for `rules` from an explicitly configured pin,
/// without loading/provisioning the dictionary. `Auto` and `Disabled` yield an empty fingerprint
/// here; `Auto` lookups derive theirs per-run from the host's default-dictionary cache state.
fn morphology_fingerprint_for(config: &Config, rules: &RegionRules) -> Vec<u8> {
    let Some(morphology) = config.morphology.custom() else {
        return Vec::new();
    };
    let lang = match morphology.lang.as_str() {
        "ja" => Lang::JA,
        _ => return Vec::new(),
    };
    dummy_morphology_fingerprint(lang, morphology.pin, rules)
}

/// The environment variable that disables automatic default-dictionary provisioning when set to
/// `"1"` or `"true"` (case-insensitive).
const NO_DEFAULT_DICT_ENV: &str = "TZLINT_NO_DEFAULT_DICT";

/// Whether a raw environment value disables default-dictionary auto-provisioning.
fn value_disables_default_dict(value: &str) -> bool {
    value.eq_ignore_ascii_case("1") || value.eq_ignore_ascii_case("true")
}

/// Whether the CLI flag or `TZLINT_NO_DEFAULT_DICT` disables automatic default-dictionary use.
fn default_dictionary_disabled(cli: &Cli) -> bool {
    cli.no_default_dictionary
        || std::env::var_os(NO_DEFAULT_DICT_ENV)
            .and_then(|value| value.to_str().map(value_disables_default_dict))
            .unwrap_or(false)
}

/// The built-in default dictionary required by the active rules in `plans`, if any. Today only
/// Japanese ships a built-in default.
fn auto_default_for_plans(plans: &PlanMap) -> Option<&'static DefaultDict> {
    let needs_ja = plans
        .values()
        .any(|plan| plan.region_rules.morphology_langs().contains(&Lang::JA));
    if !needs_ja {
        return None;
    }
    Some(&DEFAULT_JA_DICT)
}

/// The cache directory for the default dictionary: the host's user-level shared cache when
/// available, otherwise the project-local `.tzlint/dict` fallback.
fn default_cache_dir(host: &dyn Host, cwd: &Path) -> PathBuf {
    host.default_dict_cache_dir()
        .unwrap_or_else(|| cwd.join(".tzlint").join("dict"))
}

/// The hash-addressed cache file path for a built-in default dictionary.
fn default_cache_path(cache_dir: &Path, default: &DefaultDict) -> PathBuf {
    cache_dir.join(format!("{}.dict", default.pin_hex))
}

/// Per-run cache-lookup state for `MorphologySetting::Auto`.
struct AutoDefaultLookup {
    default: &'static DefaultDict,
    cached: bool,
    fetch_supported: bool,
}

/// The morphology fingerprint to use when *looking up* a cached result for `plan`.
/// `None` forces a cache miss so an offline-fallback entry cached under the empty fingerprint
/// cannot suppress a provisioning attempt when the host can fetch the default dictionary.
fn lookup_morphology_fingerprint(
    config: &Config,
    plan: &Plan,
    auto: Option<&AutoDefaultLookup>,
) -> Option<Vec<u8>> {
    match &config.morphology {
        MorphologySetting::Custom(_) | MorphologySetting::Disabled => {
            Some(plan.morphology_fingerprint.clone())
        }
        MorphologySetting::Auto => match auto {
            None => Some(Vec::new()),
            Some(auto) => {
                let needs_ja = plan.region_rules.morphology_langs().contains(&Lang::JA);
                if !needs_ja {
                    return Some(Vec::new());
                }
                if auto.cached {
                    Some(
                        auto.default
                            .pin()
                            .map(|pin| {
                                dummy_morphology_fingerprint(Lang::JA, pin, &plan.region_rules)
                            })
                            .unwrap_or_default(),
                    )
                } else if auto.fetch_supported {
                    None
                } else {
                    Some(Vec::new())
                }
            }
        },
    }
}

/// Build the document cache key for one source from a precomputed config fingerprint and the
/// effective morphology fingerprint.
fn document_cache_key_for(
    config_fp: &[u8; 32],
    source: &str,
    ext: Option<&str>,
    plan: &Plan,
    morphology_fingerprint: &[u8],
    registry: &Registry,
) -> CacheKey {
    let processor = registry
        .for_ext(ext)
        .extensions()
        .first()
        .copied()
        .unwrap_or("");
    let mut rule_versions: Vec<(&str, &str)> = plan
        .region_rules
        .rule_ids()
        .into_iter()
        .map(|id| (id, BUILTIN_RULE_VERSION))
        .collect();
    rule_versions.extend(
        plan.plugin_versions
            .iter()
            .map(|(id, version)| (id.as_str(), version.as_str())),
    );
    cache_key_with_fingerprint(
        source,
        processor,
        config_fp,
        &rule_versions,
        morphology_fingerprint,
    )
}

/// Emit the standard warning when automatic default-dictionary provisioning is unavailable.
fn warn_default_dict_unavailable(stderr: &mut dyn Write, reason: impl std::fmt::Display) {
    let reason_text = reason.to_string();
    let reason = output::sanitize_terminal_text(&reason_text);
    let _ = writeln!(
        stderr,
        "warning: default morphology dictionary unavailable ({reason}); morphology rules skipped. Configure 'morphology', pre-fetch with 'tzlint dict fetch', or silence with 'morphology: false' / --no-default-dictionary."
    );
}

/// Build the morphology registry from provisioned dictionary bytes, mapping backend failures into
/// a human-readable message.
fn registry_from_dictionary_bytes(
    bytes: &[u8],
    pin: [u8; 32],
) -> Result<MorphologyRegistry, String> {
    let provider = LinderaProvider::from_dictionary_bytes(bytes)
        .map_err(|e| format!("morphology dictionary: {e}"))?;
    let mut registry = MorphologyRegistry::new();
    registry.insert(Box::new(provider), DictId::from_pin(pin));
    Ok(registry)
}

/// Build the lint plan for one normalized extension (`None` = stdin/Markdown).
fn plan_for(
    config: &Config,
    ext: Option<&str>,
    plugins: &crate::plugins::LoadedPlugins,
) -> Result<Plan, String> {
    let pcfg = processor_config_for(config, ext);
    let rr = region_rules_for_with_plugins(config, ext, plugins)?;
    let morphology_fingerprint = morphology_fingerprint_for(config, &rr);
    let plugin_versions = plugins.plugin_versions();
    Ok(Plan {
        processor_config: pcfg,
        region_rules: rr,
        morphology_fingerprint,
        plugin_versions,
    })
}

/// Precompute one [`Plan`] per distinct normalized extension in the run (plus `None` for stdin).
fn build_plans(
    config: &Config,
    inputs: &expand::Inputs,
    plugins: &crate::plugins::LoadedPlugins,
) -> Result<PlanMap, String> {
    let mut plans = PlanMap::new();
    let mut exts: Vec<Option<String>> = Vec::new();
    if inputs.stdin {
        exts.push(None);
    }
    for path in &inputs.files {
        exts.push(normalized_ext(extension_of(path)));
    }
    for ext in exts {
        if plans.contains_key(&ext) {
            continue;
        }
        let plan = plan_for(config, ext.as_deref(), plugins)?;
        plans.insert(ext, plan);
    }
    Ok(plans)
}

/// Lint one source using a precomputed plan.
fn lint_with_plan(
    registry: &Registry,
    plan: &Plan,
    morphology: Option<&MorphologyRegistry>,
    ext: Option<&str>,
    source: &str,
) -> Result<Vec<Diagnostic>, String> {
    lint_document(
        ext,
        source,
        registry,
        &plan.processor_config,
        &plan.region_rules,
        morphology,
    )
    .map_err(|e| e.to_string())
}

/// The three standard streams, bundled so the orchestration threads I/O as one value (and stays
/// under the argument-count lint). `stdin` feeds the `-` source; `stdout` carries results, so its
/// write errors propagate; `stderr` carries notes/errors and is best-effort.
pub struct Streams<'a> {
    /// Standard input — the source for the `-` argument.
    pub stdin: &'a mut dyn Read,
    /// Standard output — user-facing results (lint output, the fixed stdin document).
    pub stdout: &'a mut dyn Write,
    /// Standard error — notes, warnings, and errors.
    pub stderr: &'a mut dyn Write,
}

/// The process exit status, mapped to a code by [`ExitStatus::code`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitStatus {
    /// No diagnostics and no errors.
    Clean,
    /// Linting completed but reported one or more diagnostics.
    Findings,
    /// An operational error occurred (bad config, unreadable file, write failure, …).
    Error,
}

impl ExitStatus {
    /// The conventional process exit code. `Error` (2) takes precedence over `Findings` (1)
    /// over `Clean` (0).
    #[must_use]
    pub fn code(self) -> u8 {
        match self {
            ExitStatus::Clean => 0,
            ExitStatus::Findings => 1,
            ExitStatus::Error => 2,
        }
    }
}

/// The starter config used when init writes a new file with no `--lang`. Minimal but valid: an
/// empty rule map (so nothing is overridden) and the document language. Plain `.json` (strict),
/// so no comments. Kept byte-for-byte stable for backwards compatibility.
const STARTER_CONFIG: &str = "{\n  \"language\": \"ja\",\n  \"rules\": {}\n}\n";

/// The starter config written for `init --lang none`: no document language, empty rule map.
const STARTER_CONFIG_NO_LANGUAGE: &str = "{\n  \"rules\": {}\n}\n";

/// Dispatch the parsed [`Cli`] to its subcommand, writing output to `stdout`/`stderr`.
///
/// A subcommand's unexpected error is rendered as `error: …` on stderr and becomes
/// [`ExitStatus::Error`]; per-file problems are reported inline and do not abort the run.
pub fn run(cli: &Cli, host: &dyn Host, cwd: &Path, streams: &mut Streams) -> ExitStatus {
    let result = match &cli.command {
        Command::Lint { paths, format } => lint(cli, host, cwd, paths, *format, streams),
        Command::Fix { paths, dry_run } => fix(cli, host, cwd, paths, *dry_run, streams),
        Command::Init { force, lang } => init(
            host,
            cwd,
            *force,
            lang.as_deref(),
            streams.stdout,
            streams.stderr,
        ),
        Command::Rules { command } => rules_cmd(cli, host, cwd, command, streams),
        Command::Prh { command } => prh_cmd(host, command, streams),
        Command::Lsp => lsp(cli, host, cwd, streams),
        Command::Dict { command } => dict_cmd(cli, host, cwd, command, streams),
    };
    match result {
        Ok(status) => status,
        Err(message) => {
            // stderr is best-effort (see the module's output policy); the `Error` status below
            // is the authoritative signal regardless of whether this message lands.
            let _ = writeln!(
                streams.stderr,
                "error: {}",
                output::sanitize_terminal_text(&message)
            );
            ExitStatus::Error
        }
    }
}

/// Build the per-run morphology registry from `config.morphology`, or `None` when no dictionary is
/// needed.
///
/// - `Disabled` returns `None` silently.
/// - `Custom` keeps strict provisioning semantics: a failure aborts the run.
/// - `Auto` uses the built-in default dictionary when an active rule needs a supported language
///   and auto-provisioning is not disabled by `--no-default-dictionary` / `TZLINT_NO_DEFAULT_DICT`.
///   When `allow_default_network_fetch` is `false` (used by `tzlint lsp` so slow networks never
///   stall editor startup past initialization timeouts), `Auto` loads only an already-cached
///   verified dictionary and skips network fetch with a stderr note.
///   Automatic fetch failures warn on stderr and skip morphology so surface rules still run.
fn build_morphology_registry(
    host: &dyn Host,
    cwd: &Path,
    cli: &Cli,
    config: &Config,
    plans: &PlanMap,
    allow_default_network_fetch: bool,
    stderr: &mut dyn Write,
) -> Result<Option<MorphologyRegistry>, String> {
    let morphology = match &config.morphology {
        MorphologySetting::Disabled => return Ok(None),
        MorphologySetting::Custom(morphology) => morphology,
        MorphologySetting::Auto => {
            if default_dictionary_disabled(cli) {
                return Ok(None);
            }
            let Some(default) = auto_default_for_plans(plans) else {
                return Ok(None);
            };
            let Some(pin) = default.pin() else {
                warn_default_dict_unavailable(stderr, "invalid pinned hash");
                return Ok(None);
            };
            let cache_dir = default_cache_dir(host, cwd);
            let bytes = if allow_default_network_fetch && host.supports_default_dict_fetch() {
                match provision_dictionary_from_url(host, &cache_dir, default.url, &pin) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        warn_default_dict_unavailable(stderr, error);
                        return Ok(None);
                    }
                }
            } else {
                // Network-free hosts (and `tzlint lsp` startup, which must respond to `initialize`
                // without waiting on a slow network fetch) still consume a pre-cached default
                // dictionary immediately when present.
                let cache_path = default_cache_path(&cache_dir, default);
                let Ok(compressed) = host.read_bytes(&cache_path, MAX_DICT) else {
                    if !allow_default_network_fetch && host.supports_default_dict_fetch() {
                        let _ = writeln!(
                            stderr,
                            "note: default morphology dictionary is not cached yet; run `tzlint dict fetch` to enable morphology rules in LSP"
                        );
                    }
                    return Ok(None);
                };
                match decompress_dictionary(&compressed, &pin) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        if !allow_default_network_fetch && host.supports_default_dict_fetch() {
                            let _ = writeln!(
                                stderr,
                                "note: cached default morphology dictionary is corrupt or invalid ({}); re-run `tzlint dict fetch` to repair it",
                                output::sanitize_terminal_text(&error.to_string())
                            );
                        }
                        return Ok(None);
                    }
                }
            };
            return match registry_from_dictionary_bytes(&bytes, pin) {
                Ok(registry) => Ok(Some(registry)),
                Err(error) => {
                    warn_default_dict_unavailable(stderr, error);
                    Ok(None)
                }
            };
        }
    };

    // Custom: the dictionary serves exactly one language — `morphology.lang`, which the config
    // layer has already constrained to the supported set ("ja" today).
    let dict_lang = match morphology.lang.as_str() {
        "ja" => Lang::JA,
        // Unreachable: config validation rejects any other language before we reach here. Skip
        // provisioning rather than panic if that invariant ever changes upstream.
        _ => return Ok(None),
    };
    // Provision only when a rule active for an input *in this run* needs that language.
    let needs_dict = plans
        .values()
        .any(|plan| plan.region_rules.morphology_langs().contains(&dict_lang));
    if !needs_dict {
        return Ok(None);
    }

    let cache_dir = cwd.join(".tzlint").join("dict");
    let bytes = match &morphology.source {
        DictSource::Path(path) => {
            provision_dictionary(host, &cache_dir, &cwd.join(path), &morphology.pin)
        }
        DictSource::Url(url) => {
            provision_dictionary_from_url(host, &cache_dir, url, &morphology.pin)
        }
    }
    .map_err(|e| format!("morphology dictionary: {e}"))?;

    registry_from_dictionary_bytes(&bytes, morphology.pin).map(Some)
}

/// `dict`: provision, verify, and cache a morphology dictionary explicitly.
fn dict_cmd(
    cli: &Cli,
    host: &dyn Host,
    cwd: &Path,
    command: &DictCommand,
    streams: &mut Streams,
) -> Result<ExitStatus, String> {
    let stdout: &mut dyn Write = &mut *streams.stdout;
    let stderr: &mut dyn Write = &mut *streams.stderr;
    match command {
        DictCommand::Fetch { lang } => {
            let (config, _base_dir) = load_config(cli, host, cwd, stderr)?;
            let (cache_dir, pin, bytes) = match &config.morphology {
                MorphologySetting::Custom(morphology) => {
                    if let Some(requested) = lang.as_deref() {
                        let req_primary = requested
                            .split(['-', '_'])
                            .next()
                            .unwrap_or(requested)
                            .to_ascii_lowercase();
                        let cfg_primary = morphology
                            .lang
                            .split(['-', '_'])
                            .next()
                            .unwrap_or(&morphology.lang)
                            .to_ascii_lowercase();
                        if req_primary != cfg_primary {
                            return Err(format!(
                                "configured morphology dictionary is for '{}', not '{}'",
                                morphology.lang, requested
                            ));
                        }
                    }
                    let cache_dir = cwd.join(".tzlint").join("dict");
                    let bytes = match &morphology.source {
                        DictSource::Path(path) => {
                            provision_dictionary(host, &cache_dir, &cwd.join(path), &morphology.pin)
                        }
                        DictSource::Url(url) => {
                            provision_dictionary_from_url(host, &cache_dir, url, &morphology.pin)
                        }
                    }
                    .map_err(|e| format!("morphology dictionary: {e}"))?;
                    (cache_dir, morphology.pin, bytes)
                }
                MorphologySetting::Disabled => {
                    let Some(requested) = lang.as_deref() else {
                        return Err(
                            "morphology is disabled in the config (`morphology: false`); pass `--lang <lang>` to fetch a dictionary explicitly".to_string()
                        );
                    };
                    let default = default_dictionary(requested).ok_or_else(|| {
                        format!("no default dictionary for language '{requested}'")
                    })?;
                    fetch_default_dictionary(host, cwd, default)?
                }
                MorphologySetting::Auto => {
                    let requested = lang.as_deref().unwrap_or("ja");
                    let default = default_dictionary(requested).ok_or_else(|| {
                        format!("no default dictionary for language '{requested}'")
                    })?;
                    fetch_default_dictionary(host, cwd, default)?
                }
            };
            // Verify the decompressed bytes actually load as a morphology dictionary container.
            let _ = registry_from_dictionary_bytes(&bytes, pin)?;
            let pin_hex = blake3::Hash::from(pin).to_hex().to_string();
            let cache_path = cache_dir.join(format!("{pin_hex}.dict"));
            writeln!(stdout, "cache: {}", cache_path.display()).map_err(|e| e.to_string())?;
            writeln!(stdout, "pin: {pin_hex}").map_err(|e| e.to_string())?;
            Ok(ExitStatus::Clean)
        }
    }
}

/// Provision a built-in default dictionary into the shared cache directory.
fn fetch_default_dictionary(
    host: &dyn Host,
    cwd: &Path,
    default: &DefaultDict,
) -> Result<(PathBuf, [u8; 32], Vec<u8>), String> {
    let pin = default
        .pin()
        .ok_or_else(|| "default dictionary has an invalid pinned hash".to_string())?;
    let cache_dir = default_cache_dir(host, cwd);
    let bytes = provision_dictionary_from_url(host, &cache_dir, default.url, &pin)
        .map_err(|e| format!("morphology dictionary: {e}"))?;
    Ok((cache_dir, pin, bytes))
}

/// `lint`: read, lint, and render each file; exit `Findings` if any diagnostics, `Error` if any
/// file could not be read or linted.
fn lint(
    cli: &Cli,
    host: &dyn Host,
    cwd: &Path,
    paths: &[PathBuf],
    format: OutputFormat,
    streams: &mut Streams,
) -> Result<ExitStatus, String> {
    // Reborrow the three streams as locals (disjoint fields, so all three coexist) — the body then
    // reads exactly as it did when they were separate parameters.
    let stdin: &mut dyn Read = &mut *streams.stdin;
    let stdout: &mut dyn Write = &mut *streams.stdout;
    let stderr: &mut dyn Write = &mut *streams.stderr;
    let (mut config, base_dir) = load_config(cli, host, cwd, stderr)?;
    warn_invalid_allowlist_patterns(&config, stderr);
    prh_dict::apply_prh_dictionaries(&mut config, host, &base_dir, stderr);
    let loaded_plugins = crate::plugins::load_plugins_detailed(host, &base_dir, &config)?;
    note_if_no_rules(&config, &loaded_plugins, stderr);
    note_unknown_rules(&config, &loaded_plugins.known_ids, stderr);
    // One processor registry for the whole run, shared by every file and the stdin source.
    let registry = Registry::with_builtins();

    // Resolve the PATH arguments into concrete files (globs / directories expanded, sorted and
    // de-duplicated) plus an optional stdin source; surface any discovery notes on stderr.
    let dir_exts = discovery_extensions(&config);
    let inputs = expand::expand(host, cwd, paths, &dir_exts);
    note_expansion(&inputs.notes, stderr);

    // Precompute one plan per distinct extension (plus `None` for stdin) and fingerprint the
    // config once for the whole run.
    let plans = build_plans(&config, &inputs, &loaded_plugins)?;
    let config_fp = config_fingerprint(&config).ok();
    // For `Auto`, decide up front whether the default dictionary is already cached so warm cache
    // lookups use the pinned morphology fingerprint and skip dictionary provisioning.
    let auto_lookup = if matches!(&config.morphology, MorphologySetting::Auto)
        && !default_dictionary_disabled(cli)
    {
        auto_default_for_plans(&plans).map(|default| {
            let cache_dir = default_cache_dir(host, cwd);
            AutoDefaultLookup {
                default,
                cached: host.exists(&default_cache_path(&cache_dir, default)),
                fetch_supported: host.supports_default_dict_fetch(),
            }
        })
    } else {
        None
    };

    // Persistent cache: load the on-disk file (best-effort) so a repeat run on unchanged content
    // skips parse+lint, and write it back afterwards. `--no-cache` skips both ends. (stdin is
    // never cached — it has no stable path key — so it always takes the direct path below.)
    let cache_path = cwd.join(".tzlintcache");
    let mut cache = (!cli.no_cache).then(|| DocumentCache::load(host, &cache_path));
    let mut outcomes: Vec<Option<Result<FileReport, (PathBuf, String)>>> =
        (0..inputs.files.len()).map(|_| None).collect();

    // Read stdin up front (preserving error ordering) but defer linting until morphology has been
    // provisioned lazily below.
    let stdin_source: Option<Result<String, String>> = if inputs.stdin {
        Some(read_stdin(stdin))
    } else {
        None
    };

    // Read each file and check the persistent cache; only misses need parsing/linting.
    let mut misses: Vec<Miss> = Vec::new();
    for (idx, path) in inputs.files.iter().enumerate() {
        note_unconfigured_format(&config, path, stderr);
        let source = match host.read_to_string(path, MAX_FILE) {
            Ok(source) => source,
            Err(e) => {
                if let Some(slot) = outcomes.get_mut(idx) {
                    *slot = Some(Err((path.clone(), e.to_string())));
                }
                continue;
            }
        };
        let ext = normalized_ext(extension_of(path));
        let Some(plan) = plans.get(&ext) else {
            if let Some(slot) = outcomes.get_mut(idx) {
                *slot = Some(Err((path.clone(), "missing lint plan".to_string())));
            }
            continue;
        };
        let lookup = lookup_morphology_fingerprint(&config, plan, auto_lookup.as_ref());
        if let (Some(lookup_fp), Some(cache), Some(fp)) =
            (lookup.as_ref(), cache.as_mut(), config_fp.as_ref())
        {
            let key =
                document_cache_key_for(fp, &source, ext.as_deref(), plan, lookup_fp, &registry);
            if let Some(diagnostics) = cache.get(&key) {
                if let Some(slot) = outcomes.get_mut(idx) {
                    *slot = Some(Ok(FileReport {
                        path: path.clone(),
                        source,
                        diagnostics,
                    }));
                }
                continue;
            }
        }
        misses.push(Miss {
            idx,
            path: path.clone(),
            ext,
            source,
        });
    }

    // Provision morphology lazily: only when there is actual lint work (stdin or a cache miss).
    // A fully warm cache skips decompressing and loading the dictionary entirely.
    let morphology = if inputs.stdin || !misses.is_empty() {
        build_morphology_registry(host, cwd, cli, &config, &plans, true, stderr)?
    } else {
        None
    };

    let stdin_result = stdin_source.map(|result| match result {
        Ok(source) => match plans.get(&None) {
            Some(plan) => lint_with_plan(&registry, plan, morphology.as_ref(), None, &source)
                .map(|diagnostics| FileReport {
                    path: PathBuf::from(STDIN_LABEL),
                    source,
                    diagnostics,
                })
                .map_err(|message| (PathBuf::from(STDIN_LABEL), message)),
            None => Err((
                PathBuf::from(STDIN_LABEL),
                "missing lint plan for stdin".to_string(),
            )),
        },
        Err(message) => Err((PathBuf::from(STDIN_LABEL), message)),
    });

    // Lint cache misses: sequentially or across worker threads when there are multiple files.
    let jobs = cli
        .jobs
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
        })
        .max(1);
    if !misses.is_empty() {
        let results: Vec<(usize, Result<Vec<Diagnostic>, String>)> =
            if jobs == 1 || misses.len() <= 1 {
                misses
                    .iter()
                    .enumerate()
                    .map(|(i, miss)| {
                        let result = match plans.get(&miss.ext) {
                            Some(plan) => lint_with_plan(
                                &registry,
                                plan,
                                morphology.as_ref(),
                                miss.ext.as_deref(),
                                &miss.source,
                            ),
                            None => Err("missing lint plan".to_string()),
                        };
                        (i, result)
                    })
                    .collect()
            } else {
                let workers = jobs.min(misses.len());
                let chunk_size = misses.len().div_ceil(workers);
                let plans_ref = &plans;
                let registry_ref = &registry;
                let morphology_ref = morphology.as_ref();
                std::thread::scope(|scope| {
                    let mut handles = Vec::new();
                    for (chunk_idx, chunk) in misses.chunks(chunk_size).enumerate() {
                        let base = chunk_idx * chunk_size;
                        handles.push(scope.spawn(move || {
                            chunk
                                .iter()
                                .enumerate()
                                .map(|(offset, miss)| {
                                    let result = match plans_ref.get(&miss.ext) {
                                        Some(plan) => lint_document(
                                            miss.ext.as_deref(),
                                            &miss.source,
                                            registry_ref,
                                            &plan.processor_config,
                                            &plan.region_rules,
                                            morphology_ref,
                                        )
                                        .map_err(|e| e.to_string()),
                                        None => Err("missing lint plan".to_string()),
                                    };
                                    (base + offset, result)
                                })
                                .collect::<Vec<_>>()
                        }));
                    }
                    let mut collected = Vec::new();
                    let mut join_failed = false;
                    for handle in handles {
                        match handle.join() {
                            Ok(part) => collected.extend(part),
                            Err(_) => join_failed = true,
                        }
                    }
                    if join_failed {
                        for i in 0..misses.len() {
                            if !collected.iter().any(|(idx, _)| *idx == i) {
                                collected.push((i, Err("lint worker thread failed".to_string())));
                            }
                        }
                    }
                    collected
                })
            };
        for (miss_i, result) in results {
            let Some(miss) = misses.get(miss_i) else {
                continue;
            };
            match result {
                Ok(diagnostics) => {
                    // Write-time key uses the ACTUAL provisioned morphology fingerprint, so an
                    // offline `Auto` fallback is cached under the empty fingerprint and can never
                    // masquerade as a pinned-dictionary result.
                    if let (Some(cache), Some(fp)) = (cache.as_mut(), config_fp.as_ref())
                        && let Some(plan) = plans.get(&miss.ext)
                    {
                        let morphology_fingerprint = morphology
                            .as_ref()
                            .map(|registry| registry.fingerprint(&plan.region_rules))
                            .unwrap_or_default();
                        let key = document_cache_key_for(
                            fp,
                            &miss.source,
                            miss.ext.as_deref(),
                            plan,
                            &morphology_fingerprint,
                            &registry,
                        );
                        cache.insert(key, diagnostics.clone());
                    }
                    if let Some(slot) = outcomes.get_mut(miss.idx) {
                        *slot = Some(Ok(FileReport {
                            path: miss.path.clone(),
                            source: miss.source.clone(),
                            diagnostics,
                        }));
                    }
                }
                Err(message) => {
                    if let Some(slot) = outcomes.get_mut(miss.idx) {
                        *slot = Some(Err((miss.path.clone(), message)));
                    }
                }
            }
        }
    }

    let mut reports = Vec::with_capacity(inputs.files.len() + usize::from(inputs.stdin));
    let mut had_error = false;
    // stdin is reported first so the work order is fixed and the summary count is stable.
    if let Some(result) = stdin_result {
        match result {
            Ok(report) => reports.push(report),
            Err((path, message)) => {
                let _ = writeln!(
                    stderr,
                    "error: {}: {}",
                    path.display(),
                    output::sanitize_terminal_text(&message)
                );
                had_error = true;
            }
        }
    }
    for result in outcomes.into_iter().flatten() {
        match result {
            Ok(report) => reports.push(report),
            Err((path, message)) => {
                let _ = writeln!(
                    stderr,
                    "error: {}: {}",
                    path.display(),
                    output::sanitize_terminal_text(&message)
                );
                had_error = true;
            }
        }
    }

    // Only persist when files produced new cache entries: stdin-only runs and warm-cache runs must
    // not create or rewrite `.tzlintcache`.
    if !inputs.files.is_empty()
        && let Some(cache) = &cache
        && cache.is_dirty()
        && let Err(e) = cache.save(host, &cache_path)
    {
        let _ = writeln!(
            stderr,
            "warning: could not write {}: {e}",
            cache_path.display()
        );
    }

    match format {
        OutputFormat::Text => output::render_text(stdout, &reports).map_err(|e| e.to_string())?,
        OutputFormat::Json => output::render_json(stdout, &reports).map_err(|e| e.to_string())?,
        OutputFormat::Sarif => {
            output::render_sarif(stdout, &reports).map_err(|e| e.to_string())?;
        }
    }

    let has_findings = reports.iter().any(|report| !report.diagnostics.is_empty());
    Ok(lint_exit_status(had_error, has_findings))
}

/// Combine the per-file outcome flags into the lint exit status, with `Error` taking precedence
/// over `Findings` over `Clean`.
fn lint_exit_status(had_error: bool, has_findings: bool) -> ExitStatus {
    if had_error {
        ExitStatus::Error
    } else if has_findings {
        ExitStatus::Findings
    } else {
        ExitStatus::Clean
    }
}

/// The extension of `path` (dot-less, as-is), or `None`. Case is preserved here; [`Registry::for_ext`]
/// lowercases when matching.
fn extension_of(path: &Path) -> Option<&str> {
    path.extension().and_then(|e| e.to_str())
}

/// Extensions discovered when walking a directory: Markdown always, plus any configured
/// delimited formats (so data CSVs are not linted unless the user opted in).
fn discovery_extensions(config: &Config) -> Vec<String> {
    let mut exts = vec!["md".to_string(), "markdown".to_string()];
    for fmt in config.formats.keys() {
        exts.push(fmt.clone()); // "csv" / "tsv"
    }
    exts
}

/// `fix`: lint-and-fix each file to a fixpoint; write changed files in place (or just report
/// them under `--dry-run`).
fn fix(
    cli: &Cli,
    host: &dyn Host,
    cwd: &Path,
    paths: &[PathBuf],
    dry_run: bool,
    streams: &mut Streams,
) -> Result<ExitStatus, String> {
    // Reborrow the three streams as locals (disjoint fields, so all three coexist).
    let stdin: &mut dyn Read = &mut *streams.stdin;
    let stdout: &mut dyn Write = &mut *streams.stdout;
    let stderr: &mut dyn Write = &mut *streams.stderr;
    let (mut config, base_dir) = load_config(cli, host, cwd, stderr)?;
    warn_invalid_allowlist_patterns(&config, stderr);
    prh_dict::apply_prh_dictionaries(&mut config, host, &base_dir, stderr);
    let loaded_plugins = crate::plugins::load_plugins_detailed(host, &base_dir, &config)?;
    note_if_no_rules(&config, &loaded_plugins, stderr);
    note_unknown_rules(&config, &loaded_plugins.known_ids, stderr);
    let registry = Registry::with_builtins();

    let dir_exts = discovery_extensions(&config);
    let inputs = expand::expand(host, cwd, paths, &dir_exts);
    note_expansion(&inputs.notes, stderr);

    // Precompute one plan per distinct extension (plus `None` for stdin).
    let plans = build_plans(&config, &inputs, &loaded_plugins)?;

    // One morphology registry for the whole fix run, provisioned once — but only when needed by the
    // run's actual inputs. `Custom` provisioning failures abort before any file is touched; `Auto`
    // failures warn and fall back to surface rules only.
    let morphology = build_morphology_registry(host, cwd, cli, &config, &plans, true, stderr)?;

    // When stdin is a target, stdout carries the fixed stdin document (a pass-through filter), so
    // ALL progress/summary moves to stderr to keep stdout pure data. Without stdin, progress and
    // the summary stay on stdout exactly as before.
    let progress_to_stderr = inputs.stdin;
    let mut changed = 0usize;
    let mut had_error = false;

    // stdin first: fix the buffer and write the result to stdout (even when unchanged, so
    // `cat x.md | tzlint fix -` is a safe pass-through). `--dry-run` emits no document.
    if inputs.stdin {
        match read_stdin(stdin) {
            Ok(source) => {
                let plan = plans
                    .get(&None)
                    .ok_or_else(|| "missing lint plan for stdin".to_string())?;
                match tzlint_core::try_fix(
                    None,
                    &source,
                    &registry,
                    &plan.processor_config,
                    &plan.region_rules,
                    morphology.as_ref(),
                ) {
                    Ok(fixed) => {
                        let did_change = fixed != source;
                        if dry_run {
                            if did_change {
                                let _ = writeln!(stderr, "would fix {STDIN_LABEL}");
                            }
                        } else {
                            write!(stdout, "{fixed}").map_err(|e| e.to_string())?;
                            let _ = writeln!(
                                stderr,
                                "{} {STDIN_LABEL}",
                                if did_change {
                                    "fixed"
                                } else {
                                    "no changes for"
                                }
                            );
                        }
                        if did_change {
                            changed += 1;
                        }
                    }
                    Err(e) => {
                        let _ = writeln!(
                            stderr,
                            "error: {STDIN_LABEL}: {}",
                            output::sanitize_terminal_text(&e.to_string())
                        );
                        had_error = true;
                    }
                }
            }
            Err(message) => {
                let _ = writeln!(
                    stderr,
                    "error: {STDIN_LABEL}: {}",
                    output::sanitize_terminal_text(&message)
                );
                had_error = true;
            }
        }
    }

    for path in &inputs.files {
        // Mirror `lint`: a known delimited file with no columns configured fixes nothing, so note
        // why up front (otherwise `tzlint fix data.csv` silently makes no changes).
        note_unconfigured_format(&config, path, stderr);
        let source = match host.read_to_string(path, MAX_FILE) {
            Ok(source) => source,
            Err(e) => {
                let _ = writeln!(
                    stderr,
                    "error: {}: {}",
                    path.display(),
                    output::sanitize_terminal_text(&e.to_string())
                );
                had_error = true;
                continue;
            }
        };
        let ext = normalized_ext(extension_of(path));
        let plan = plans
            .get(&ext)
            .ok_or_else(|| format!("missing lint plan for {}", path.display()))?;
        let fixed = match tzlint_core::try_fix(
            ext.as_deref(),
            &source,
            &registry,
            &plan.processor_config,
            &plan.region_rules,
            morphology.as_ref(),
        ) {
            Ok(fixed) => fixed,
            Err(e) => {
                let _ = writeln!(
                    stderr,
                    "error: {}: {}",
                    path.display(),
                    output::sanitize_terminal_text(&e.to_string())
                );
                had_error = true;
                continue;
            }
        };
        if fixed == source {
            continue;
        }
        if dry_run {
            emit_progress(
                progress_to_stderr,
                stdout,
                stderr,
                &format!("would fix {}", path.display()),
            )?;
        } else if let Err(e) = host.write_atomic(path, fixed.as_bytes()) {
            let _ = writeln!(stderr, "error: {}: {e}", path.display());
            had_error = true;
            continue;
        } else {
            emit_progress(
                progress_to_stderr,
                stdout,
                stderr,
                &format!("fixed {}", path.display()),
            )?;
        }
        changed += 1;
    }

    let verb = if dry_run {
        "would be changed"
    } else {
        "changed"
    };
    emit_progress(
        progress_to_stderr,
        stdout,
        stderr,
        &format!("{changed} file(s) {verb}"),
    )?;
    Ok(if had_error {
        ExitStatus::Error
    } else {
        ExitStatus::Clean
    })
}

/// Write a progress/summary line to stdout, or to stderr (best-effort) when stdout is reserved
/// for a fixed stdin document. stdout errors propagate (a failed result write becomes `Error`).
fn emit_progress(
    to_stderr: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    message: &str,
) -> Result<(), String> {
    if to_stderr {
        let _ = writeln!(stderr, "{message}");
        Ok(())
    } else {
        writeln!(stdout, "{message}").map_err(|e| e.to_string())
    }
}

/// Read standard input into a UTF-8 string, capped at [`MAX_FILE`] bytes (mirroring
/// [`Host::read_to_string`]) so a runaway pipe cannot exhaust memory.
fn read_stdin(stdin: &mut dyn Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    // Read one past the cap so "exactly at the limit" is distinguishable from "over it".
    stdin
        .take((MAX_FILE as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_FILE {
        return Err(format!("input exceeds the {MAX_FILE}-byte limit"));
    }
    String::from_utf8(bytes).map_err(|e| format!("invalid UTF-8: {e}"))
}

/// Surface each input-expansion note (unreadable subdirectory, depth / file caps, an invalid
/// glob) as a best-effort `warning:` on stderr.
fn note_expansion(notes: &[String], stderr: &mut dyn Write) {
    for note in notes {
        let _ = writeln!(stderr, "warning: {}", output::sanitize_terminal_text(note));
    }
}

/// `init`: write the starter config to `.tzlintrc.json` in the working directory, refusing to
/// clobber an existing file unless `force`. Without `--lang` the historical Japanese starter is
/// written verbatim; `--lang none` omits the language field; any other value becomes the
/// `language` tag (rejecting an empty/whitespace-only value).
fn init(
    host: &dyn Host,
    cwd: &Path,
    force: bool,
    lang: Option<&str>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<ExitStatus, String> {
    let path = cwd.join(".tzlintrc.json");
    // Best-effort guard: there is a small TOCTOU window between this check and the write (the
    // `Host` write does not expose create-new semantics yet). Acceptable for `init`.
    if host.exists(&path) && !force {
        let _ = writeln!(
            stderr,
            "error: {} already exists (use --force to overwrite)",
            path.display()
        );
        return Ok(ExitStatus::Error);
    }
    let contents = match lang {
        None => STARTER_CONFIG.to_string(),
        Some(raw) if raw.eq_ignore_ascii_case("none") => STARTER_CONFIG_NO_LANGUAGE.to_string(),
        Some(raw) => {
            let tag = raw.trim();
            if tag.is_empty() {
                return Err(
                    "`--lang` must not be empty (use `--lang none` to omit the language)"
                        .to_string(),
                );
            }
            let mut rendered = serde_json::to_string_pretty(&serde_json::json!({
                "language": tag,
                "rules": {}
            }))
            .map_err(|e| e.to_string())?;
            rendered.push('\n');
            rendered
        }
    };
    host.write_atomic(&path, contents.as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    writeln!(stdout, "created {}", path.display()).map_err(|e| e.to_string())?;
    Ok(ExitStatus::Clean)
}

/// `rules`: report the built-in rule set under the resolved config — the full list or one rule's
/// details. Reads the same config as `lint`/`fix` (so it answers "what runs for this project?")
/// and warns about unknown config rule ids. A clean run exits `Clean`; an unknown `explain` id
/// exits `Error`.
fn rules_cmd(
    cli: &Cli,
    host: &dyn Host,
    cwd: &Path,
    command: &RulesCommand,
    streams: &mut Streams,
) -> Result<ExitStatus, String> {
    let stdout: &mut dyn Write = &mut *streams.stdout;
    let stderr: &mut dyn Write = &mut *streams.stderr;
    // `rules` reports the configured rule set; prh dictionaries affect lint/fix output, not the
    // listing, so they are not loaded here (avoids I/O for a query command).
    let (config, base_dir) = load_config(cli, host, cwd, stderr)?;
    let loaded_plugins = crate::plugins::load_plugins_detailed(host, &base_dir, &config)?;
    note_unknown_rules(&config, &loaded_plugins.known_ids, stderr);
    match command {
        RulesCommand::List { format } => {
            let mut infos = rule_infos(&config);
            infos.extend(plugin_rule_infos(&config, &loaded_plugins));
            match format {
                RuleListFormat::Text => {
                    output::render_rule_list_text(stdout, &infos).map_err(|e| e.to_string())?;
                }
                RuleListFormat::Json => {
                    output::render_rule_list_json(stdout, &infos).map_err(|e| e.to_string())?;
                }
            }
            Ok(ExitStatus::Clean)
        }
        RulesCommand::Explain { id } => {
            let info =
                rule_info(&config, id).or_else(|| plugin_rule_info(&config, id, &loaded_plugins));
            match info {
                Some(info) => {
                    output::render_rule_explain(stdout, &info).map_err(|e| e.to_string())?;
                    Ok(ExitStatus::Clean)
                }
                None => {
                    // Not a built-in or configured plugin rule (likely a typo). Name it and exit
                    // `Error` rather than printing a misleading "all defaults" block.
                    let _ = writeln!(
                        stderr,
                        "error: unknown rule '{}'",
                        output::sanitize_terminal_text(id)
                    );
                    Ok(ExitStatus::Error)
                }
            }
        }
    }
}

/// `prh`: migrate a legacy prh dictionary to the extended terminology format, or verify
/// dictionaries (regex compilation and `specs` cases).
fn prh_cmd(
    host: &dyn Host,
    command: &PrhCommand,
    streams: &mut Streams,
) -> Result<ExitStatus, String> {
    let stdout: &mut dyn Write = &mut *streams.stdout;
    let stderr: &mut dyn Write = &mut *streams.stderr;
    match command {
        PrhCommand::Migrate {
            input,
            output,
            json,
            force,
        } => {
            let text = host
                .read_to_string(input, MAX_CONFIG)
                .map_err(|e| format!("{}: {e}", input.display()))?;
            let migrated = prh_dict::migrate_prh_text(input, &text)?;
            for warning in &migrated.warnings {
                let _ = writeln!(stderr, "note: {}", output::sanitize_terminal_text(warning));
            }
            let as_json = *json
                || output
                    .as_ref()
                    .and_then(|path| extension_of(path))
                    .is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("json") || ext.eq_ignore_ascii_case("jsonc")
                    });
            let serialized = prh_dict::serialize_term_dictionary(&migrated.dictionary, as_json)?;
            match output {
                Some(path) => {
                    if host.exists(path) && !force {
                        return Err(format!(
                            "{} already exists (use --force to overwrite)",
                            path.display()
                        ));
                    }
                    host.write_atomic(path, serialized.as_bytes())
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                    writeln!(
                        stdout,
                        "migrated {} term(s) to {}",
                        migrated.dictionary.terms.len(),
                        path.display()
                    )
                    .map_err(|e| e.to_string())?;
                }
                None => {
                    stdout
                        .write_all(serialized.as_bytes())
                        .map_err(|e| e.to_string())?;
                }
            }
            Ok(ExitStatus::Clean)
        }
        PrhCommand::Verify { paths } => {
            let (messages, term_count, had_error) =
                prh_dict::verify_dictionaries(paths, host, stderr);
            for message in &messages {
                let _ = writeln!(stdout, "{message}");
            }
            writeln!(
                stdout,
                "verified {} term(s): {} issue(s)",
                term_count,
                messages.len()
            )
            .map_err(|e| e.to_string())?;
            Ok(if had_error {
                ExitStatus::Error
            } else if messages.is_empty() {
                ExitStatus::Clean
            } else {
                ExitStatus::Findings
            })
        }
    }
}

/// `lsp`: run the Language Server Protocol server over stdio, sharing config loading,
/// `prh` dictionary folding, and morphology provisioning with the lint/fix commands.
fn lsp(
    cli: &Cli,
    host: &dyn Host,
    cwd: &Path,
    streams: &mut Streams,
) -> Result<ExitStatus, String> {
    let stdin: &mut dyn Read = &mut *streams.stdin;
    let stdout: &mut dyn Write = &mut *streams.stdout;
    let stderr: &mut dyn Write = &mut *streams.stderr;
    let (mut config, base_dir) = load_config(cli, host, cwd, stderr)?;
    warn_invalid_allowlist_patterns(&config, stderr);
    prh_dict::apply_prh_dictionaries(&mut config, host, &base_dir, stderr);
    let loaded_plugins = crate::plugins::load_plugins_detailed(host, &base_dir, &config)?;
    note_if_no_rules(&config, &loaded_plugins, stderr);
    note_unknown_rules(&config, &loaded_plugins.known_ids, stderr);
    // The server may receive Markdown, CSV, or TSV documents, so build a plan for each format
    // and provision morphology if any of them needs a dictionary (same gate as lint/fix).
    let mut plans = PlanMap::new();
    plans.insert(None, plan_for(&config, None, &loaded_plugins)?);
    plans.insert(
        Some("csv".to_string()),
        plan_for(&config, Some("csv"), &loaded_plugins)?,
    );
    plans.insert(
        Some("tsv".to_string()),
        plan_for(&config, Some("tsv"), &loaded_plugins)?,
    );
    // Do not block LSP initialization on a synchronous default-dictionary network fetch: an
    // already-cached dictionary loads immediately, while a cold cache falls back to surface rules
    // with a stderr note so editor clients never hit startup timeouts.
    let morphology = build_morphology_registry(host, cwd, cli, &config, &plans, false, stderr)?;
    let md_rules = plans
        .remove(&None)
        .map(|plan| plan.region_rules)
        .unwrap_or_else(|| RegionRules::base_only(Vec::new()));
    let csv_rules = plans
        .remove(&Some("csv".to_string()))
        .map(|plan| plan.region_rules)
        .unwrap_or_else(|| RegionRules::base_only(Vec::new()));
    let tsv_rules = plans
        .remove(&Some("tsv".to_string()))
        .map(|plan| plan.region_rules)
        .unwrap_or_else(|| RegionRules::base_only(Vec::new()));
    let server = tzlint_lsp::LspServer::new_with_region_rules(
        config, morphology, md_rules, csv_rules, tsv_rules,
    );
    let code = tzlint_lsp::run_streams(server, stdin, stdout);
    Ok(if code == 0 {
        ExitStatus::Clean
    } else {
        ExitStatus::Findings
    })
}

/// Resolve the configuration: read `--config` if given (format inferred from its name, JSONC
/// otherwise), else walk up from the working directory via [`discover`], else the default.
/// Load the resolved [`Config`] and the **base directory** for resolving config-relative resources
/// (currently `prh`'s `dictionaries` paths): the directory of the config file when one is used,
/// otherwise `cwd`.
fn load_config(
    cli: &Cli,
    host: &dyn Host,
    cwd: &Path,
    stderr: &mut dyn Write,
) -> Result<(Config, PathBuf), String> {
    if let Some(path) = &cli.config {
        // Infer the format from the name and fail loudly on an unrecognized one, rather than
        // silently assuming JSONC and surfacing a confusing parse error downstream.
        let format = ConfigFormat::from_path(path).ok_or_else(|| {
            format!(
                "{}: unrecognized config format (expected .json, .jsonc, .yaml, .yml, or .tzlintrc)",
                path.display()
            )
        })?;
        let text = host
            .read_to_string(path, MAX_CONFIG)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let config =
            Config::parse(&text, format).map_err(|e| format!("{}: {e}", path.display()))?;
        if cli.verbose {
            let _ = writeln!(stderr, "note: using config {}", path.display());
        }
        return Ok((config, config_base_dir(path, cwd)));
    }

    match discover(host, cwd) {
        Ok(Some(found)) => {
            if cli.verbose {
                let _ = writeln!(stderr, "note: using config {}", found.path.display());
                for warning in &found.warnings {
                    let _ = writeln!(
                        stderr,
                        "note: {}",
                        output::sanitize_terminal_text(&warning.to_string())
                    );
                }
            }
            let base = config_base_dir(&found.path, cwd);
            Ok((found.config, base))
        }
        Ok(None) => {
            if cli.verbose {
                let _ = writeln!(stderr, "note: no config file found; using defaults");
            }
            Ok((Config::default(), cwd.to_path_buf()))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// The directory config-relative resource paths resolve against: the config file's parent, or
/// `cwd` when the path has no parent (a bare `.tzlintrc` in the working directory).
fn config_base_dir(config_path: &Path, cwd: &Path) -> PathBuf {
    match config_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => cwd.to_path_buf(),
    }
}

/// Print a one-line note to stderr when the resolved rule set is empty (every built-in rule was
/// turned off by config), so an empty result is not mistaken for "your text is clean".
fn note_if_no_rules(
    config: &Config,
    loaded_plugins: &crate::plugins::LoadedPlugins,
    stderr: &mut dyn Write,
) {
    // A column overlay (`formats.*.columns.*.rules`) can re-enable a rule the base disabled, so
    // check the effective set across base AND overlays — not just the base.
    if !any_effective_rules_with_plugins(config, loaded_plugins) {
        let _ = writeln!(
            stderr,
            "note: every built-in rule is disabled by config; the pipeline runs but reports nothing"
        );
    }
}

/// Emit a best-effort stderr warning for each allowlist regex that compiles on neither engine,
/// so an ignored allowlist entry is never silent (mirrors `prh`'s regex warning).
fn warn_invalid_allowlist_patterns(config: &Config, stderr: &mut dyn Write) {
    for pattern in tzlint_core::invalid_allowlist_patterns(&config.filters.allowlist) {
        let _ = writeln!(
            stderr,
            "warning: filters.allowlist: pattern '{}' is not a valid regex; entry ignored",
            output::sanitize_terminal_text(pattern)
        );
    }
}

/// Print a stderr note for each `config.rules` id that is not a built-in rule or a configured
/// plugin rule id (likely a typo), so a misspelled setting is not silently ignored. Shared by
/// `lint`, `fix`, and `lsp`.
fn note_unknown_rules(config: &Config, known_plugin_ids: &[String], stderr: &mut dyn Write) {
    for id in unknown_rule_ids_excluding(config, known_plugin_ids) {
        let _ = writeln!(
            stderr,
            "note: config references unknown rule '{}' (ignored)",
            output::sanitize_terminal_text(&id)
        );
    }
}

/// Note (best-effort, on stderr) when `path` is a known delimited format (csv/tsv) but the config
/// has no columns configured for it — so a `.csv`/`.tsv` that lints nothing is not mistaken for a
/// clean file. Explicitly-named files reach the linter even without config (opt-in columns), so
/// this is the most common point of confusion.
fn note_unconfigured_format(config: &Config, path: &Path, stderr: &mut dyn Write) {
    let known = ["csv", "tsv"];
    if let Some(ext) = extension_of(path) {
        let ext = ext.to_ascii_lowercase();
        let configured = config
            .formats
            .get(&ext)
            .is_some_and(|f| !f.columns.is_empty());
        if known.contains(&ext.as_str()) && !configured {
            let _ = writeln!(
                stderr,
                "note: no columns configured for '{ext}'; nothing to lint"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    use tzlint_core::{DirEntry, EntryKind, IoError};

    use crate::cli::Command;

    /// An in-memory [`Host`]: only registered paths exist; writes are recorded so tests can
    /// assert on them. [`MockHost::put`] also synthesizes the directory listing for every ancestor
    /// of the file, so `list_dir` (and thus glob / directory expansion) works hermetically.
    struct MockHost {
        files: RefCell<HashMap<PathBuf, String>>,
        bytes: RefCell<HashMap<PathBuf, Vec<u8>>>,
        dirs: RefCell<HashMap<PathBuf, Vec<DirEntry>>>,
        writes: RefCell<usize>,
        fetch_supported: std::cell::Cell<bool>,
        fetch_response: RefCell<Option<Result<Vec<u8>, String>>>,
        fetches: RefCell<Vec<String>>,
        dict_cache_dir: Option<PathBuf>,
    }

    impl MockHost {
        fn new() -> Self {
            MockHost {
                files: RefCell::new(HashMap::new()),
                bytes: RefCell::new(HashMap::new()),
                dirs: RefCell::new(HashMap::new()),
                writes: RefCell::new(0),
                fetch_supported: std::cell::Cell::new(false),
                fetch_response: RefCell::new(None),
                fetches: RefCell::new(Vec::new()),
                dict_cache_dir: None,
            }
        }

        fn enable_default_fetch(&self, response: Result<Vec<u8>, String>) {
            self.fetch_supported.set(true);
            *self.fetch_response.borrow_mut() = Some(response);
        }

        fn fetched_urls(&self) -> Vec<String> {
            self.fetches.borrow().clone()
        }
        fn with(path: &str, contents: &str) -> Self {
            let host = MockHost::new();
            host.put(path, contents);
            host
        }
        fn put(&self, path: &str, contents: &str) {
            let leaf = PathBuf::from(path);
            self.files
                .borrow_mut()
                .insert(leaf.clone(), contents.to_string());
            self.bytes
                .borrow_mut()
                .insert(leaf.clone(), contents.as_bytes().to_vec());
            self.register_dir_entries(&leaf);
        }
        fn put_bytes(&self, path: &str, contents: &[u8]) {
            let leaf = PathBuf::from(path);
            self.bytes
                .borrow_mut()
                .insert(leaf.clone(), contents.to_vec());
            if let Ok(text) = std::str::from_utf8(contents) {
                self.files
                    .borrow_mut()
                    .insert(leaf.clone(), text.to_string());
            }
            self.register_dir_entries(&leaf);
        }
        /// Register each (parent -> child) hop of `leaf` in the `dirs` index so the file is
        /// discoverable via `list_dir`. Shared by `put` and `write_atomic` so a file written
        /// through either path is visible to a later walk — matching `NativeHost`, where any
        /// created file shows up in `read_dir`.
        fn register_dir_entries(&self, leaf: &Path) {
            let mut dirs = self.dirs.borrow_mut();
            let mut child = leaf.to_path_buf();
            while let Some(parent) = child.parent() {
                if parent.as_os_str().is_empty() {
                    break;
                }
                if let Some(name) = child.file_name() {
                    let name = name.to_string_lossy().into_owned();
                    let kind = if child == leaf {
                        EntryKind::File
                    } else {
                        EntryKind::Dir
                    };
                    let children = dirs.entry(parent.to_path_buf()).or_default();
                    if !children.iter().any(|e| e.name == name) {
                        children.push(DirEntry { name, kind });
                    }
                }
                child = parent.to_path_buf();
            }
        }
        fn read(&self, path: &str) -> Option<String> {
            self.files.borrow().get(&PathBuf::from(path)).cloned()
        }
    }

    impl Host for MockHost {
        fn read_to_string(&self, path: &Path, limit: usize) -> Result<String, IoError> {
            match self.files.borrow().get(path) {
                Some(content) if content.len() > limit => Err(IoError::TooLarge { limit }),
                Some(content) => Ok(content.clone()),
                None => Err(IoError::NotFound),
            }
        }
        fn write_atomic(&self, path: &Path, contents: &[u8]) -> Result<(), IoError> {
            *self.writes.borrow_mut() += 1;
            if let Ok(text) = std::str::from_utf8(contents) {
                self.files
                    .borrow_mut()
                    .insert(path.to_path_buf(), text.to_string());
            }
            self.bytes
                .borrow_mut()
                .insert(path.to_path_buf(), contents.to_vec());
            // Keep the `dirs` index consistent with a write, so a written file is discoverable by
            // a later `list_dir` — as it would be under `NativeHost`.
            self.register_dir_entries(path);
            Ok(())
        }
        fn read_bytes(&self, path: &Path, limit: usize) -> Result<Vec<u8>, IoError> {
            match self.bytes.borrow().get(path) {
                Some(content) if content.len() > limit => Err(IoError::TooLarge { limit }),
                Some(content) => Ok(content.clone()),
                None => Err(IoError::NotFound),
            }
        }
        fn exists(&self, path: &Path) -> bool {
            self.files.borrow().contains_key(path) || self.bytes.borrow().contains_key(path)
        }
        fn list_dir(&self, dir: &Path) -> Result<Vec<DirEntry>, IoError> {
            self.dirs
                .borrow()
                .get(dir)
                .cloned()
                .ok_or(IoError::NotFound)
        }
        fn fetch(&self, url: &str, limit: usize) -> Result<Vec<u8>, IoError> {
            self.fetches.borrow_mut().push(url.to_string());
            match self.fetch_response.borrow().clone() {
                Some(Ok(bytes)) if bytes.len() > limit => Err(IoError::TooLarge { limit }),
                Some(Ok(bytes)) => Ok(bytes),
                Some(Err(message)) => Err(IoError::Other(message)),
                None => Err(IoError::Other("network fetch unavailable".to_string())),
            }
        }
        fn create_dir_all(&self, _dir: &Path) -> Result<(), IoError> {
            Ok(())
        }
        fn supports_default_dict_fetch(&self) -> bool {
            self.fetch_supported.get()
        }
        fn default_dict_cache_dir(&self) -> Option<PathBuf> {
            self.dict_cache_dir.clone()
        }
    }

    fn cli(command: Command) -> Cli {
        Cli {
            command,
            config: None,
            verbose: false,
            no_cache: false,
            jobs: None,
            no_default_dictionary: false,
        }
    }

    fn dict_fetch_cli(lang: Option<&str>) -> Cli {
        cli(Command::Dict {
            command: DictCommand::Fetch {
                lang: lang.map(str::to_string),
            },
        })
    }

    fn lint_cli(path: &str, format: OutputFormat) -> Cli {
        cli(Command::Lint {
            paths: vec![PathBuf::from(path)],
            format,
        })
    }

    /// A [`MockHost`] holding `path` plus a discovered `{ "language": "ja" }` config at the test
    /// cwd, so JA-only rules are in scope. (R6 runs only the language-neutral rules when the
    /// document language is unset, so a test that exercises a JA rule must declare the language.)
    fn ja_host(path: &str, contents: &str) -> MockHost {
        let host = MockHost::with(path, contents);
        host.put("/work/.tzlintrc.json", "{ \"language\": \"ja\" }");
        host
    }

    fn rules_list_cli(format: RuleListFormat) -> Cli {
        cli(Command::Rules {
            command: RulesCommand::List { format },
        })
    }

    fn rules_explain_cli(id: &str) -> Cli {
        cli(Command::Rules {
            command: RulesCommand::Explain { id: id.to_string() },
        })
    }

    /// A fixed, absolute working directory for hermetic discovery/init tests (the orchestration
    /// never touches the real process cwd — it is injected).
    const TEST_CWD: &str = "/work";

    fn run_capture(cli: &Cli, host: &dyn Host) -> (ExitStatus, String, String) {
        run_capture_stdin(cli, host, b"")
    }

    /// Like [`run_capture`] but feeds `stdin` to the command (for `-` tests).
    fn run_capture_stdin(cli: &Cli, host: &dyn Host, stdin: &[u8]) -> (ExitStatus, String, String) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut input = std::io::Cursor::new(stdin.to_vec());
        let status = {
            let mut streams = Streams {
                stdin: &mut input,
                stdout: &mut out,
                stderr: &mut err,
            };
            run(cli, host, Path::new(TEST_CWD), &mut streams)
        };
        (
            status,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn exit_status_codes() {
        assert_eq!(ExitStatus::Clean.code(), 0);
        assert_eq!(ExitStatus::Findings.code(), 1);
        assert_eq!(ExitStatus::Error.code(), 2);
    }

    /// Where `init` writes under the injected [`TEST_CWD`].
    const TEST_CONFIG_PATH: &str = "/work/.tzlintrc.json";

    #[test]
    fn init_writes_a_valid_starter_config() {
        let host = MockHost::new();
        let (status, out, _err) = run_capture(
            &cli(Command::Init {
                force: false,
                lang: None,
            }),
            &host,
        );
        assert_eq!(status, ExitStatus::Clean);
        // Build the expected path the same way the code does, so the separator matches the
        // platform (`\` on Windows) — the message echoes `path.display()`.
        let expected = Path::new(TEST_CWD).join(".tzlintrc.json");
        assert!(
            out.contains(&format!("created {}", expected.display())),
            "{out}"
        );
        let written = host.read(TEST_CONFIG_PATH).unwrap();
        // Default output is byte-for-byte the historical starter config.
        assert_eq!(written, "{\n  \"language\": \"ja\",\n  \"rules\": {}\n}\n");
        let config = Config::parse(&written, ConfigFormat::Json).unwrap();
        assert_eq!(config.language.as_deref(), Some("ja"));
    }

    #[test]
    fn init_lang_writes_the_requested_language() {
        for lang in ["ko", "zh", "en"] {
            let host = MockHost::new();
            let (status, _out, err) = run_capture(
                &cli(Command::Init {
                    force: false,
                    lang: Some(lang.to_string()),
                }),
                &host,
            );
            assert_eq!(status, ExitStatus::Clean, "lang={lang} err={err}");
            let written = host.read(TEST_CONFIG_PATH).unwrap();
            let expected = format!("{{\n  \"language\": \"{lang}\",\n  \"rules\": {{}}\n}}\n");
            assert_eq!(written, expected, "lang={lang}");
            let config = Config::parse(&written, ConfigFormat::Json).unwrap();
            assert_eq!(config.language.as_deref(), Some(lang));
        }
    }

    #[test]
    fn init_lang_none_omits_the_language_field() {
        let host = MockHost::new();
        let (status, _out, err) = run_capture(
            &cli(Command::Init {
                force: false,
                lang: Some("none".to_string()),
            }),
            &host,
        );
        assert_eq!(status, ExitStatus::Clean, "err={err}");
        let written = host.read(TEST_CONFIG_PATH).unwrap();
        assert_eq!(written, "{\n  \"rules\": {}\n}\n");
        let config = Config::parse(&written, ConfigFormat::Json).unwrap();
        assert_eq!(config.language, None);
    }

    #[test]
    fn init_empty_lang_is_an_error() {
        for raw in ["", "   "] {
            let host = MockHost::new();
            let (status, _out, err) = run_capture(
                &cli(Command::Init {
                    force: false,
                    lang: Some(raw.to_string()),
                }),
                &host,
            );
            assert_eq!(status, ExitStatus::Error, "raw={raw:?}");
            assert!(err.contains("--lang"), "{err}");
            assert!(!host.exists(Path::new(TEST_CONFIG_PATH)), "must not write");
        }
    }

    #[test]
    fn rules_explain_accepts_canonical_prh_and_ja_prh_alias() {
        for id in ["prh", "ja-prh"] {
            let host = MockHost::new();
            let (status, out, err) = run_capture(&rules_explain_cli(id), &host);
            assert_eq!(status, ExitStatus::Clean, "id={id} err={err}");
            assert!(out.contains("rule:     prh"), "id={id} out={out}");
            assert!(!out.contains("rule:     ja-prh"), "id={id} out={out}");
        }
    }

    #[test]
    fn init_refuses_to_clobber_without_force() {
        let host = MockHost::with(TEST_CONFIG_PATH, "{ \"language\": \"en\" }");
        let (status, _out, err) = run_capture(
            &cli(Command::Init {
                force: false,
                lang: None,
            }),
            &host,
        );
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("already exists"), "{err}");
        // The existing file is untouched.
        assert_eq!(
            host.read(TEST_CONFIG_PATH).as_deref(),
            Some("{ \"language\": \"en\" }")
        );
    }

    #[test]
    fn init_force_overwrites() {
        let host = MockHost::with(TEST_CONFIG_PATH, "{ \"language\": \"en\" }");
        let (status, _out, _err) = run_capture(
            &cli(Command::Init {
                force: true,
                lang: None,
            }),
            &host,
        );
        assert_eq!(status, ExitStatus::Clean);
        assert!(host.read(TEST_CONFIG_PATH).unwrap().contains("\"ja\""));
    }

    #[test]
    fn lint_clean_file_exits_clean() {
        // A well-formed markdown document (H1 first line, blank line around the heading, single
        // trailing newline) satisfies the default-on markdownlint rules → no diagnostics → Clean.
        let host = MockHost::with("a.md", "# 見出し\n\n本文。\n");
        let (status, out, _err) = run_capture(&lint_cli("a.md", OutputFormat::Text), &host);
        assert_eq!(status, ExitStatus::Clean);
        assert!(out.contains("1 file(s) checked, 0 issue(s) found"), "{out}");
    }

    #[test]
    fn lint_missing_file_exits_error() {
        let host = MockHost::new();
        let (status, _out, err) = run_capture(&lint_cli("nope.md", OutputFormat::Text), &host);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("nope.md"), "{err}");
    }

    #[test]
    fn lint_json_output_is_an_array() {
        let host = MockHost::with("a.md", "# 見出し\n\n本文。\n");
        let (status, out, _err) = run_capture(&lint_cli("a.md", OutputFormat::Json), &host);
        assert_eq!(status, ExitStatus::Clean);
        let value: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(value.is_array());
        assert_eq!(value[0]["path"], "a.md");
        assert_eq!(value[0]["diagnostics"], serde_json::json!([]));
    }

    #[test]
    fn lint_sarif_output_is_a_valid_log_with_results() {
        // `--format sarif` emits a SARIF 2.1.0 log; the half-width kana triggers `no-hankaku-kana`,
        // which surfaces as one result referencing that rule.
        // The doc is otherwise markdown-clean, so `no-hankaku-kana` is the only result.
        let host = ja_host("a.md", "# 見出し\n\nﾊﾛｰ\n");
        let (status, out, _err) = run_capture(&lint_cli("a.md", OutputFormat::Sarif), &host);
        assert_eq!(status, ExitStatus::Findings);
        let value: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["version"], "2.1.0");
        assert_eq!(value["runs"][0]["tool"]["driver"]["name"], "tzlint");
        let result = &value["runs"][0]["results"][0];
        assert_eq!(result["ruleId"], "no-hankaku-kana");
        assert_eq!(
            result["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
            "a.md"
        );
    }

    #[test]
    fn lint_sarif_clean_file_has_no_results() {
        // A clean file still produces a well-formed (empty-results) SARIF log and exits `Clean`.
        let host = MockHost::with("a.md", "# 見出し\n\n本文。\n");
        let (status, out, _err) = run_capture(&lint_cli("a.md", OutputFormat::Sarif), &host);
        assert_eq!(status, ExitStatus::Clean);
        let value: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["runs"][0]["results"], serde_json::json!([]));
    }

    #[test]
    fn no_cache_path_matches_cached_path_with_diagnostics() {
        // Both code paths (cached vs. direct bridge) must produce identical output, including when
        // rules emit diagnostics — half-width kana triggers `no-hankaku-kana` under the default
        // (all-on) rule set.
        let host = ja_host("a.md", "ﾊﾛｰ\n");
        let (_s1, cached_out, _e1) = run_capture(&lint_cli("a.md", OutputFormat::Json), &host);
        let mut direct = lint_cli("a.md", OutputFormat::Json);
        direct.no_cache = true;
        let (_s2, direct_out, _e2) = run_capture(&direct, &host);
        assert_eq!(cached_out, direct_out);
        assert!(
            cached_out.contains("no-hankaku-kana"),
            "expected a diagnostic in the output: {cached_out}"
        );
    }

    #[test]
    fn explicit_config_is_loaded_and_noted_when_verbose() {
        let host = MockHost::new();
        host.put("custom.json", "{ \"language\": \"ja\" }");
        host.put("a.md", "# x\n");
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("custom.json"));
        c.verbose = true;
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean);
        assert!(err.contains("using config custom.json"), "{err}");
    }

    #[test]
    fn bad_explicit_config_exits_error() {
        let host = MockHost::with("bad.json", "{ not json");
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("bad.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("bad.json"), "{err}");
    }

    #[test]
    fn fix_makes_no_change_when_there_are_no_fixes() {
        // The built-in rules run, but none produces an autofix for this input, so the file is
        // left untouched and the write branch (`fixed != source`) is not taken.
        let host = MockHost::with("a.md", "本文。\n");
        let (status, out, _err) = run_capture(
            &cli(Command::Fix {
                paths: vec![PathBuf::from("a.md")],
                dry_run: false,
            }),
            &host,
        );
        assert_eq!(status, ExitStatus::Clean);
        assert_eq!(host.read("a.md").as_deref(), Some("本文。\n"));
        assert!(out.contains("0 file(s) changed"), "{out}");
    }

    #[test]
    fn lint_reports_a_violation_and_exits_findings() {
        // Half-width kana triggers `no-hankaku-kana` under the default (all-on) rule set, so the
        // command path reaches `Findings` and renders a real diagnostic.
        let host = ja_host("a.md", "ﾊﾛｰ\n");
        let (status, out, _err) = run_capture(&lint_cli("a.md", OutputFormat::Text), &host);
        assert_eq!(status, ExitStatus::Findings);
        assert!(out.contains("no-hankaku-kana"), "{out}");
        assert!(out.contains("1 file(s) checked,"), "{out}");
    }

    #[test]
    fn config_off_disables_a_rule_end_to_end() {
        // Turning the rule off in config makes the same input clean — exercises the full
        // config -> resolve_rules -> engine path.
        let host = MockHost::new();
        host.put("a.md", "# 見出し\n\nﾊﾛｰ\n");
        host.put("off.json", "{ \"rules\": { \"no-hankaku-kana\": false } }");
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("off.json"));
        let (status, out, _err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean);
        assert!(out.contains("0 issue(s) found"), "{out}");
    }

    #[test]
    fn config_options_take_effect_end_to_end() {
        // A config that sets `max-ten` to `max: 0` flags a single `、`, proving per-rule options
        // flow config -> resolve_rules -> build_rule -> engine.
        let host = MockHost::new();
        host.put("a.md", "これは、テストです。\n");
        host.put(
            "strict.json",
            "{ \"language\": \"ja\", \"rules\": { \"max-ten\": { \"options\": { \"max\": 0 } } } }",
        );
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("strict.json"));
        let (status, out, _err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Findings);
        assert!(out.contains("max-ten"), "{out}");
    }

    #[test]
    fn extends_known_preset_loads_and_unknown_errors() {
        // A config that extends a known preset loads cleanly; an unknown preset id is a fatal
        // config error surfaced by the CLI.
        let host = MockHost::new();
        host.put("a.md", "# 見出し\n\nふつうの文。\n");
        host.put("good.json", "{ \"extends\": \"ja-technical-writing\" }");
        host.put("bad.json", "{ \"extends\": \"no-such-preset\" }");

        let mut good = lint_cli("a.md", OutputFormat::Text);
        good.config = Some(PathBuf::from("good.json"));
        assert_eq!(run_capture(&good, &host).0, ExitStatus::Clean);

        let mut bad = lint_cli("a.md", OutputFormat::Text);
        bad.config = Some(PathBuf::from("bad.json"));
        let (status, _out, err) = run_capture(&bad, &host);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("unknown preset"), "{err}");
    }

    #[test]
    fn prh_and_ja_prh_alias_load_terms_from_a_configured_prh_dictionary() {
        // End-to-end: a `.prh.yml` named in the `dictionaries` option is read (relative to the
        // config dir), its terms folded in, and a 表記ゆれ in the document is flagged at lint time.
        // The canonical `prh` key and the backwards-compatible `ja-prh` alias behave identically.
        for rule_key in ["prh", "ja-prh"] {
            let host = MockHost::with("a.md", "Javascript は楽しい。\n");
            host.put(
                "/work/.tzlintrc.json",
                &format!(
                    "{{ \"language\": \"ja\", \
                       \"rules\": {{ \"{rule_key}\": {{ \"options\": {{ \"dictionaries\": [\"web.prh.yml\"] }} }} }} }}"
                ),
            );
            host.put(
                "/work/web.prh.yml",
                "rules:\n  - expected: JavaScript\n    patterns: [Javascript]\n",
            );

            let (status, out, err) = run_capture(&lint_cli("a.md", OutputFormat::Text), &host);
            assert_eq!(
                status,
                ExitStatus::Findings,
                "rule_key={rule_key} out=<{out}> err=<{err}>"
            );
            assert!(out.contains("prh"), "rule_key={rule_key} {out}");
            assert!(!out.contains("ja-prh"), "rule_key={rule_key} {out}");
            // The dictionary term was loaded and matched: the message names the expected spelling.
            assert!(out.contains("JavaScript"), "rule_key={rule_key} {out}");
        }
    }

    #[test]
    fn prh_and_ja_prh_alias_are_language_neutral_with_english_messages() {
        for rule_key in ["prh", "ja-prh"] {
            for lang in ["ko", "zh", "en"] {
                let host = MockHost::new();
                host.put("a.md", "# Title\n\nUse Javascript.\n");
                host.put(
                    "c.json",
                    &format!(
                        r#"{{
                            "language": "{lang}",
                            "default-rules": false,
                            "rules": {{
                                "{rule_key}": {{
                                    "options": {{
                                        "terms": [{{ "expected": "JavaScript", "patterns": ["Javascript"] }}]
                                    }}
                                }}
                            }}
                        }}"#
                    ),
                );
                let mut lint = lint_cli("a.md", OutputFormat::Json);
                lint.config = Some(PathBuf::from("c.json"));
                let (status, out, err) = run_capture(&lint, &host);
                assert_eq!(
                    status,
                    ExitStatus::Findings,
                    "rule_key={rule_key} lang={lang} err={err}"
                );
                let files: serde_json::Value = serde_json::from_str(&out).unwrap();
                let diagnostics = files[0]["diagnostics"].as_array().unwrap();
                assert_eq!(
                    diagnostics.len(),
                    1,
                    "rule_key={rule_key} lang={lang}: {out}"
                );
                assert_eq!(diagnostics[0]["rule_id"], "prh");
                assert_eq!(
                    diagnostics[0]["message"],
                    "Terminology: use \"JavaScript\" instead of \"Javascript\".",
                    "rule_key={rule_key} lang={lang}"
                );
            }
        }
    }

    #[test]
    fn chinese_document_does_not_run_max_kanji_continuous_len() {
        let host = MockHost::new();
        host.put("a.md", "这是一个很长的连续汉字测试句子。\n");
        host.put(
            "c.json",
            r#"{
                "language": "zh",
                "default-rules": false,
                "rules": { "max-kanji-continuous-len": true }
            }"#,
        );
        let mut lint = lint_cli("a.md", OutputFormat::Json);
        lint.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&lint, &host);
        assert_eq!(status, ExitStatus::Clean, "out={out} err={err}");
        let files: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(files[0]["diagnostics"], serde_json::json!([]));
    }

    #[test]
    fn message_language_en_localizes_rules_under_ja_config() {
        let host = MockHost::new();
        host.put("a.md", "# 見出し\n\nJavascript! AＢC\n");
        host.put(
            "c.json",
            r#"{
                "language": "ja",
                "message-language": "en",
                "default-rules": false,
                "rules": {
                    "prh": {
                        "options": {
                            "terms": [
                                { "expected": "JavaScript", "patterns": ["Javascript"] },
                                { "patterns": ["TODO"], "autofix": false }
                            ]
                        }
                    },
                    "no-exclamation-question-mark": true,
                    "no-mixed-zenkaku-hankaku-alphabet": true
                }
            }"#,
        );
        let mut lint = lint_cli("a.md", OutputFormat::Json);
        lint.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&lint, &host);
        assert_eq!(status, ExitStatus::Findings, "err={err}");
        let files: serde_json::Value = serde_json::from_str(&out).unwrap();
        let diagnostics = files[0]["diagnostics"].as_array().unwrap();
        assert!(
            diagnostics.iter().any(|d| d["rule_id"] == "prh"
                && d["message"] == "Terminology: use \"JavaScript\" instead of \"Javascript\"."),
            "{out}"
        );
        assert!(
            diagnostics
                .iter()
                .any(|d| d["rule_id"] == "no-exclamation-question-mark"
                    && d["message"] == "Avoid using \"!\" in technical writing."),
            "{out}"
        );
        assert!(
            diagnostics.iter().any(|d| d["rule_id"] == "no-mixed-zenkaku-hankaku-alphabet"
                && d["message"] == "Mixed half-width and full-width Latin letters; standardize on half-width Latin letters (the majority in this document)."),
            "{out}"
        );
    }

    #[test]
    fn unknown_config_rule_id_is_noted() {
        // A misspelled rule id in config is reported (not silently ignored).
        let host = MockHost::new();
        host.put("a.md", "x\n");
        host.put("c.json", "{ \"rules\": { \"no-such-rule\": false } }");
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (_status, _out, err) = run_capture(&c, &host);
        assert!(err.contains("unknown rule 'no-such-rule'"), "{err}");
    }

    #[test]
    fn unknown_config_rule_id_is_noted_in_fix() {
        // The same unknown-rule-id warning applies to `fix`, not just `lint`.
        let host = MockHost::new();
        host.put("a.md", "本文。\n");
        host.put("c.json", "{ \"rules\": { \"no-such-rule\": false } }");
        let mut c = cli(Command::Fix {
            paths: vec![PathBuf::from("a.md")],
            dry_run: false,
        });
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean);
        assert!(err.contains("unknown rule 'no-such-rule'"), "{err}");
    }

    #[test]
    fn note_when_every_rule_is_disabled() {
        // Disabling all built-in rules yields an empty rule set, so even an input that would
        // otherwise trigger a rule (half-width kana) is clean — and the "all disabled" note fires.
        use tzlint_rules::RULE_IDS;
        let host = MockHost::new();
        host.put("a.md", "ﾊﾛｰ\n");
        let entries: Vec<String> = RULE_IDS
            .iter()
            .map(|id| format!("\"{id}\": false"))
            .collect();
        host.put(
            "off.json",
            &format!("{{ \"rules\": {{ {} }} }}", entries.join(", ")),
        );
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("off.json"));
        let (status, out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean);
        assert!(
            err.contains("every built-in rule is disabled by config"),
            "{err}"
        );
        assert!(out.contains("0 issue(s) found"), "{out}");
    }

    #[test]
    fn lint_exit_status_precedence() {
        // Error > Findings > Clean. (The pure-function form covers every combination; the
        // command path reaching `Findings` is covered by `lint_reports_a_violation_*`.)
        assert_eq!(lint_exit_status(false, false), ExitStatus::Clean);
        assert_eq!(lint_exit_status(false, true), ExitStatus::Findings);
        assert_eq!(lint_exit_status(true, false), ExitStatus::Error);
        assert_eq!(lint_exit_status(true, true), ExitStatus::Error);
    }

    #[test]
    fn unrecognized_explicit_config_format_errors() {
        // An explicit --config with an unknown extension fails loudly rather than being
        // mis-parsed as JSONC.
        let host = MockHost::with("config.toml", "x = 1\n");
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("config.toml"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("unrecognized config format"), "{err}");
    }

    #[test]
    fn verbose_notes_discovered_config() {
        // With no explicit --config, discovery walks up from the injected cwd and finds the
        // registered file; verbose mode reports it.
        let host = MockHost::new();
        host.put(TEST_CONFIG_PATH, "{ \"language\": \"ja\" }");
        host.put("a.md", "# x\n");
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.verbose = true;
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean);
        // The discovered path echoes `path.display()`, so build the expectation with the same
        // join to match the platform separator (`\` on Windows).
        let expected = Path::new(TEST_CWD).join(".tzlintrc.json");
        assert!(
            err.contains(&format!("using config {}", expected.display())),
            "{err}"
        );
    }

    #[test]
    fn fix_reports_error_for_unreadable_file_among_others() {
        // One readable (no-op) file and one missing file: the read error makes the run `Error`,
        // and the missing path is named on stderr; nothing is changed (no rules).
        let host = MockHost::with("ok.md", "本文。\n");
        let (status, out, err) = run_capture(
            &cli(Command::Fix {
                paths: vec![PathBuf::from("ok.md"), PathBuf::from("missing.md")],
                dry_run: false,
            }),
            &host,
        );
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("missing.md"), "{err}");
        assert!(out.contains("0 file(s) changed"), "{out}");
    }

    #[test]
    fn lint_writes_cache_file_and_no_cache_skips_it() {
        // A normal lint writes the persistent cache under the (injected) cwd.
        let host = MockHost::with("a.md", "ﾊﾛｰ\n");
        run_capture(&lint_cli("a.md", OutputFormat::Text), &host);
        assert!(
            host.read("/work/.tzlintcache").is_some(),
            "expected a cache file to be written"
        );

        // `--no-cache` neither reads nor writes it.
        let host2 = MockHost::with("a.md", "ﾊﾛｰ\n");
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.no_cache = true;
        run_capture(&c, &host2);
        assert!(
            host2.read("/work/.tzlintcache").is_none(),
            "--no-cache should not write a cache file"
        );
    }

    #[test]
    fn cache_persists_across_runs() {
        // Run twice against the same host: the second run loads the cache file the first wrote and
        // hits, producing identical output to the fresh lint.
        let host = ja_host("a.md", "ﾊﾛｰ\n");
        let (status1, out1, _e1) = run_capture(&lint_cli("a.md", OutputFormat::Json), &host);
        assert!(host.read("/work/.tzlintcache").is_some());
        let (status2, out2, _e2) = run_capture(&lint_cli("a.md", OutputFormat::Json), &host);
        assert_eq!(status1, status2);
        assert_eq!(out1, out2);
        assert!(out2.contains("no-hankaku-kana"), "{out2}");
    }

    #[test]
    fn cache_save_failure_warns_without_failing_the_run() {
        // A host that serves reads but fails every write: the cache save fails, which must only
        // warn (to stderr) — the run still reports its findings, not an error.
        struct ReadOkWriteFailHost {
            source: String,
        }
        impl Host for ReadOkWriteFailHost {
            fn read_to_string(&self, path: &Path, _limit: usize) -> Result<String, IoError> {
                if path.ends_with("a.md") {
                    Ok(self.source.clone())
                } else {
                    Err(IoError::NotFound) // no existing cache file
                }
            }
            fn write_atomic(&self, _: &Path, _: &[u8]) -> Result<(), IoError> {
                Err(IoError::Other("disk full".into()))
            }
            fn exists(&self, _: &Path) -> bool {
                false
            }
        }
        let host = ReadOkWriteFailHost {
            // `no-todo` is language-neutral, so it fires without a configured language (R6) — this
            // test is about the cache-write warning, not language scoping.
            source: "TODO fix\n".to_string(),
        };
        let (status, _out, err) = run_capture(&lint_cli("a.md", OutputFormat::Text), &host);
        assert_eq!(status, ExitStatus::Findings); // cache write failure did NOT become an error
        assert!(err.contains("could not write"), "{err}");
    }

    // --- input expansion: globs, directories, stdin (M1g follow-up) ---

    #[test]
    fn lint_expands_a_glob_to_matching_files() {
        // `*.md` anchors at the (injected) cwd and matches only top-level Markdown; the `.txt` is
        // excluded, and two clean files are checked.
        let host = MockHost::new();
        host.put("/work/a.md", "# 見出し A\n\n本文。\n");
        host.put("/work/b.md", "# 見出し B\n\n別の文。\n");
        host.put("/work/note.txt", "ignored\n");
        let (status, out, _err) = run_capture(&lint_cli("*.md", OutputFormat::Text), &host);
        assert_eq!(status, ExitStatus::Clean);
        assert!(out.contains("2 file(s) checked"), "{out}");
    }

    #[test]
    fn lint_directory_arg_lints_markdown_recursively() {
        // A directory argument recurses for `.md`/`.markdown`; other extensions are skipped.
        let host = MockHost::new();
        host.put("docs/a.md", "# 見出し A\n\n本文。\n");
        host.put("docs/sub/b.markdown", "# 見出し B\n\n別。\n");
        host.put("docs/c.txt", "ignored\n");
        let (status, out, _err) = run_capture(&lint_cli("docs", OutputFormat::Text), &host);
        assert_eq!(status, ExitStatus::Clean);
        assert!(out.contains("2 file(s) checked"), "{out}");
    }

    #[test]
    fn lint_invalid_glob_warns_and_matches_nothing() {
        // A malformed glob is reported (not silently ignored) and contributes no files.
        let host = MockHost::new();
        let (status, out, err) = run_capture(&lint_cli("[bad", OutputFormat::Text), &host);
        assert_eq!(status, ExitStatus::Clean);
        assert!(err.contains("invalid glob pattern"), "{err}");
        assert!(out.contains("0 file(s) checked"), "{out}");
    }

    #[test]
    fn lint_reads_stdin_under_the_stdin_label() {
        // `-` reads stdin; the diagnostic is labeled `<stdin>` and counted like a file.
        let host = MockHost::new();
        host.put("/work/.tzlintrc.json", "{ \"language\": \"ja\" }"); // JA rules in scope (R6)
        let (status, out, _err) = run_capture_stdin(
            &lint_cli("-", OutputFormat::Text),
            &host,
            "ﾊﾛｰ\n".as_bytes(),
        );
        assert_eq!(status, ExitStatus::Findings);
        assert!(out.contains("<stdin>:"), "{out}");
        assert!(out.contains("no-hankaku-kana"), "{out}");
        assert!(out.contains("1 file(s) checked"), "{out}");
    }

    #[test]
    fn lint_lints_stdin_and_a_file_together() {
        // `-` may be combined with file paths; stdin is reported first, then the file.
        let host = ja_host("a.md", "本文。\n");
        let c = cli(Command::Lint {
            paths: vec![PathBuf::from("-"), PathBuf::from("a.md")],
            format: OutputFormat::Text,
        });
        let (status, out, _err) = run_capture_stdin(&c, &host, "ﾊﾛｰ\n".as_bytes());
        assert_eq!(status, ExitStatus::Findings);
        assert!(out.contains("<stdin>"), "{out}");
        assert!(out.contains("2 file(s) checked"), "{out}");
    }

    #[test]
    fn stdin_and_file_yield_identical_diagnostics() {
        // Dispatch parity: the same content linted from stdin and from a file produces identical
        // diagnostics (only the `path` label differs).
        let content = "ﾊﾛｰ\n";
        let stdin_host = MockHost::new();
        let (_s1, stdin_out, _e1) = run_capture_stdin(
            &lint_cli("-", OutputFormat::Json),
            &stdin_host,
            content.as_bytes(),
        );
        let file_host = MockHost::with("x.md", content);
        let (_s2, file_out, _e2) = run_capture(&lint_cli("x.md", OutputFormat::Json), &file_host);

        let stdin_json: serde_json::Value = serde_json::from_str(&stdin_out).unwrap();
        let file_json: serde_json::Value = serde_json::from_str(&file_out).unwrap();
        assert_eq!(stdin_json[0]["diagnostics"], file_json[0]["diagnostics"]);
        assert_eq!(stdin_json[0]["path"], "<stdin>");
        assert_eq!(file_json[0]["path"], "x.md");
    }

    #[test]
    fn fix_stdin_passes_the_document_through_stdout() {
        // No built-in rule autofixes, so the document is unchanged — but `fix -` still echoes it
        // to stdout (a safe pass-through filter); the progress/summary moves to stderr so stdout
        // stays pure data, and nothing is written to the host.
        let host = MockHost::new();
        let c = cli(Command::Fix {
            paths: vec![PathBuf::from("-")],
            dry_run: false,
        });
        let (status, out, err) = run_capture_stdin(&c, &host, "本文。\n".as_bytes());
        assert_eq!(status, ExitStatus::Clean);
        assert_eq!(
            out, "本文。\n",
            "stdout must be exactly the document, no summary"
        );
        assert!(err.contains("<stdin>"), "{err}");
        assert!(host.read("-").is_none(), "stdin must never be written back");
    }

    #[test]
    fn fix_dry_run_stdin_emits_no_document() {
        // `--dry-run` produces no changed artifact, so stdout stays empty for a stdin target.
        let host = MockHost::new();
        let c = cli(Command::Fix {
            paths: vec![PathBuf::from("-")],
            dry_run: true,
        });
        let (status, out, _err) = run_capture_stdin(&c, &host, "本文。\n".as_bytes());
        assert_eq!(status, ExitStatus::Clean);
        assert!(
            out.is_empty(),
            "dry-run stdin must not emit the document: {out:?}"
        );
    }

    #[test]
    fn emit_progress_routes_between_stdout_and_stderr() {
        // The data/metadata split that keeps `fix -`'s stdout pure.
        let (mut out, mut err) = (Vec::new(), Vec::new());
        emit_progress(false, &mut out, &mut err, "to-stdout").unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "to-stdout\n");
        assert!(err.is_empty());

        let (mut out, mut err) = (Vec::new(), Vec::new());
        emit_progress(true, &mut out, &mut err, "to-stderr").unwrap();
        assert!(out.is_empty());
        assert_eq!(String::from_utf8(err).unwrap(), "to-stderr\n");
    }

    #[test]
    fn read_stdin_reads_and_validates_utf8() {
        assert_eq!(
            read_stdin(&mut std::io::Cursor::new(b"hi".to_vec())).unwrap(),
            "hi"
        );
        let err = read_stdin(&mut std::io::Cursor::new(vec![0xff, 0xfe])).unwrap_err();
        assert!(err.contains("invalid UTF-8"), "{err}");
    }

    #[test]
    fn lint_stdin_read_error_exits_error() {
        // Non-UTF-8 on stdin fails the read; `lint -` reports it under `<stdin>` and exits `Error`
        // (rather than panicking or silently skipping the input).
        let host = MockHost::new();
        let (status, _out, err) =
            run_capture_stdin(&lint_cli("-", OutputFormat::Text), &host, &[0xff, 0xfe]);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("error: <stdin>"), "{err}");
        assert!(err.contains("invalid UTF-8"), "{err}");
    }

    // --- `rules` subcommand (M1g follow-up) ---

    #[test]
    fn rules_list_text_defaults_to_all_enabled() {
        use tzlint_rules::{DEFAULT_OFF_RULE_IDS, RULE_IDS};
        let host = MockHost::new();
        let (status, out, _err) = run_capture(&rules_list_cli(RuleListFormat::Text), &host);
        assert_eq!(status, ExitStatus::Clean);
        let expected_enabled = RULE_IDS.len() - DEFAULT_OFF_RULE_IDS.len();
        assert!(
            out.contains(&format!(
                "{} built-in rule(s), {} enabled",
                RULE_IDS.len(),
                expected_enabled
            )),
            "{out}"
        );
        assert!(
            out.lines()
                .any(|l| l.contains("no-hankaku-kana") && l.contains("on")),
            "{out}"
        );
    }

    #[test]
    fn default_rules_false_lint_and_rules_list_run_no_builtins() {
        let host = MockHost::new();
        host.put("a.md", "本文だけの文です。\n");
        host.put("c.json", r#"{"default-rules":false}"#);

        let mut lint = lint_cli("a.md", OutputFormat::Json);
        lint.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&lint, &host);
        assert_eq!(status, ExitStatus::Clean, "err={err}");
        let files: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(
            files[0]["diagnostics"].as_array().unwrap().is_empty(),
            "{out}"
        );
        assert!(
            err.contains("every built-in rule is disabled by config"),
            "{err}"
        );

        let mut rules = rules_list_cli(RuleListFormat::Json);
        rules.config = Some(PathBuf::from("c.json"));
        let (status, out, _err) = run_capture(&rules, &host);
        assert_eq!(status, ExitStatus::Clean);
        let value: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(
            value
                .as_array()
                .unwrap()
                .iter()
                .all(|info| info["enabled"] == false),
            "{out}"
        );

        let mut explain = rules_explain_cli("max-ten");
        explain.config = Some(PathBuf::from("c.json"));
        let (status, out, _err) = run_capture(&explain, &host);
        assert_eq!(status, ExitStatus::Clean);
        assert!(out.contains("disabled"), "{out}");
    }

    #[test]
    fn default_rules_false_runs_only_explicit_rule_without_markdownlint_noise() {
        let host = MockHost::new();
        host.put("a.md", "Javascriptを使う。\n");
        host.put(
            "c.json",
            r#"{
                "default-rules": false,
                "language": "ja",
                "rules": {
                    "ja-prh": {
                        "options": {
                            "terms": [{ "expected": "JavaScript", "pattern": "Javascript" }]
                        }
                    }
                }
            }"#,
        );
        let mut lint = lint_cli("a.md", OutputFormat::Json);
        lint.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&lint, &host);
        assert_eq!(status, ExitStatus::Findings, "err={err}");
        let files: serde_json::Value = serde_json::from_str(&out).unwrap();
        let diagnostics = files[0]["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1, "{out}");
        assert_eq!(diagnostics[0]["rule_id"], "prh");
        assert!(!out.contains("first-line-h1"), "{out}");
        assert!(!out.contains("single-trailing-newline"), "{out}");
    }

    #[test]
    fn rules_list_reflects_a_config_disable() {
        // `rules list` honors the resolved config: a rule turned off shows as disabled.
        let host = MockHost::new();
        host.put("off.json", "{ \"rules\": { \"no-hankaku-kana\": false } }");
        let mut c = rules_list_cli(RuleListFormat::Text);
        c.config = Some(PathBuf::from("off.json"));
        let (status, out, _err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean);
        assert!(
            out.lines()
                .any(|l| l.contains("no-hankaku-kana") && l.contains("off")),
            "{out}"
        );
    }

    #[test]
    fn rules_list_suppresses_unknown_rule_note_for_configured_plugin() {
        let wasm = make_plugin_wasm("acme/test", "no foo", "bar");
        let host = MockHost::new();
        host.put(
            "c.json",
            r#"{"plugins":["rule.wasm"],"rules":{"acme/test": true}}"#,
        );
        host.put_bytes("/work/rule.wasm", &wasm);
        let mut c = rules_list_cli(RuleListFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean, "{err}");
        assert!(!err.contains("unknown rule"), "{err}");
    }

    #[test]
    fn rules_list_json_is_an_array_of_rule_objects() {
        let host = MockHost::new();
        let (status, out, _err) = run_capture(&rules_list_cli(RuleListFormat::Json), &host);
        assert_eq!(status, ExitStatus::Clean);
        let value: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(value.is_array());
        assert_eq!(value[0]["id"], "sentence-length");
        assert_eq!(value[0]["enabled"], true);
    }

    #[test]
    fn rules_explain_known_rule_shows_details() {
        let host = MockHost::new();
        let (status, out, _err) = run_capture(&rules_explain_cli("max-ten"), &host);
        assert_eq!(status, ExitStatus::Clean);
        assert!(out.contains("rule:     max-ten"), "{out}");
        assert!(out.contains("status:   enabled"), "{out}");
        assert!(out.contains("severity:"), "{out}");
    }

    #[test]
    fn rules_explain_unknown_rule_exits_error() {
        let host = MockHost::new();
        let (status, _out, err) = run_capture(&rules_explain_cli("no-such-rule"), &host);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("unknown rule 'no-such-rule'"), "{err}");
    }

    #[test]
    fn rules_explain_reflects_config_options() {
        // `explain` surfaces the config-supplied options for a rule.
        let host = MockHost::new();
        host.put(
            "strict.json",
            "{ \"rules\": { \"max-ten\": { \"options\": { \"max\": 0 } } } }",
        );
        let mut c = rules_explain_cli("max-ten");
        c.config = Some(PathBuf::from("strict.json"));
        let (status, out, _err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean);
        assert!(out.contains("\"max\":0"), "{out}");
        assert!(out.contains("from config"), "{out}");
    }

    #[test]
    fn lint_routes_through_processor_seam_unchanged_for_markdown() {
        // Same half-width-kana input as `lint_reports_a_violation_*`: routing through the
        // processor seam must still produce the `no-hankaku-kana` diagnostic identically.
        let host = ja_host("a.md", "ﾊﾛｰ\n");
        let (status, out, _err) = run_capture(&lint_cli("a.md", OutputFormat::Text), &host);
        assert_eq!(status, ExitStatus::Findings);
        assert!(out.contains("no-hankaku-kana"), "{out}");
    }

    #[test]
    fn changing_column_config_invalidates_cache() {
        // Run once with body→no-todo on; then a config that turns it off must NOT reuse the
        // cached (findings) result. The body cell carries a real marker ("TODO " has the trailing
        // space the default `no-todo` pattern requires).
        let host = MockHost::new();
        host.put("data.csv", "id,body\n1,TODO fix\n");
        // The row text is arbitrary data, so the default-on markdownlint rules that fire on it
        // (`first-line-h1`, `single-trailing-newline`) are disabled to keep the findings purely
        // about the column rule under test.
        const BASE_OFF: &str = "\"no-hankaku-kana\": false, \"first-line-h1\": false, \"single-trailing-newline\": false";
        host.put(
            "on.json",
            &format!(
                r#"{{ "rules": {{ {BASE_OFF} }}, "formats": {{ "csv": {{ "header": true, "columns": {{ "body": {{ "parse-mode": "plain", "rules": {{ "no-todo": true }} }} }} }} }} }}"#
            ),
        );
        host.put(
            "off.json",
            &format!(
                r#"{{ "rules": {{ {BASE_OFF} }}, "formats": {{ "csv": {{ "header": true, "columns": {{ "body": {{ "parse-mode": "plain", "rules": {{ "no-todo": false }} }} }} }} }} }}"#
            ),
        );

        let mut on = lint_cli("data.csv", OutputFormat::Text);
        on.config = Some(PathBuf::from("on.json"));
        let (s_on, out_on, _e) = run_capture(&on, &host);
        assert_eq!(s_on, ExitStatus::Findings, "{out_on}");

        let mut off = lint_cli("data.csv", OutputFormat::Text);
        off.config = Some(PathBuf::from("off.json"));
        let (s_off, out_off, _e) = run_capture(&off, &host);
        assert_eq!(
            s_off,
            ExitStatus::Clean,
            "cache must invalidate on column-rule change: {out_off}"
        );
    }

    #[test]
    fn notes_when_csv_has_no_columns_configured() {
        // A .csv argument with no formats config → a note that nothing was linted.
        let host = MockHost::with("data.csv", "id,body\n1,x\n");
        let (_status, _out, err) = run_capture(&lint_cli("data.csv", OutputFormat::Text), &host);
        assert!(err.contains("no columns configured for 'csv'"), "{err}");
    }

    #[test]
    fn directory_walk_includes_csv_only_when_configured() {
        // Without csv config, a directory walk skips .csv; with it, the .csv is linted.
        let host = MockHost::new();
        host.put("docs/a.md", "# 見出し A\n\n本文。\n");
        host.put("docs/data.csv", "id,body\n1,x\n");
        // No config → csv skipped, only the .md is checked.
        let (s1, out1, _e1) = run_capture(&lint_cli("docs", OutputFormat::Text), &host);
        assert_eq!(s1, ExitStatus::Clean);
        assert!(out1.contains("1 file(s) checked"), "{out1}");

        // With csv config → both files are checked. The row text is arbitrary data, so the
        // default-on markdownlint rules that fire on it are disabled.
        host.put(
            "c.json",
            r#"{ "rules": { "first-line-h1": false, "single-trailing-newline": false }, "formats": { "csv": { "header": true, "columns": { "body": {} } } } }"#,
        );
        let mut c = lint_cli("docs", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (s2, out2, _e2) = run_capture(&c, &host);
        assert_eq!(s2, ExitStatus::Clean);
        assert!(out2.contains("2 file(s) checked"), "{out2}");
    }

    #[test]
    fn explicitly_named_csv_is_linted_without_config_gate() {
        // A literal .csv path is always a target (even with no formats config); it just yields
        // no diagnostics (opt-in columns).
        let host = MockHost::with("data.csv", "id,body\n1,x\n");
        let (status, out, _err) = run_capture(&lint_cli("data.csv", OutputFormat::Text), &host);
        assert_eq!(status, ExitStatus::Clean);
        assert!(out.contains("1 file(s) checked"), "{out}");
    }

    #[test]
    fn lint_csv_with_per_column_rule_reports_in_the_right_cell() {
        // Config lints only the `body` column; `no-todo` is on. The TODO in the `body` cell is
        // flagged; the TODO in the un-linted `note` column is not.
        let host = MockHost::new();
        host.put("data.csv", "id,body,note\n1,TODO fix,TODO ignore\n");
        host.put(
            "c.json",
            r#"{ "rules": { "no-hankaku-kana": false, "first-line-h1": false, "single-trailing-newline": false }, "formats": { "csv": { "header": true, "columns": { "body": { "parse-mode": "plain", "rules": { "no-todo": true } } } } } }"#,
        );
        let mut c = lint_cli("data.csv", OutputFormat::Json);
        c.config = Some(PathBuf::from("c.json"));
        let (status, out, _err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Findings);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let diags = &v[0]["diagnostics"];
        assert_eq!(
            diags.as_array().unwrap().len(),
            1,
            "only the body TODO: {out}"
        );
        assert!(out.contains("no-todo"), "{out}");
    }

    #[test]
    fn lint_csv_column_targeted_by_name_and_index_reports_each_cell_once() {
        // Regression: when one physical column is targeted by BOTH a header name and a 1-based
        // index, its cells must be linted exactly once (not twice). Here `body` (column 0 by name)
        // and `1` (column 0 by index) resolve to the same column; the single TODO must yield ONE
        // diagnostic, not two.
        let host = MockHost::new();
        host.put("data.csv", "body,x\nTODO fix,9\n");
        host.put(
            "c.json",
            r#"{ "rules": { "no-hankaku-kana": false, "first-line-h1": false, "single-trailing-newline": false }, "formats": { "csv": { "header": true, "columns": { "body": { "parse-mode": "plain", "rules": { "no-todo": true } }, "1": { "parse-mode": "plain", "rules": { "no-todo": true } } } } } }"#,
        );
        let mut c = lint_cli("data.csv", OutputFormat::Json);
        c.config = Some(PathBuf::from("c.json"));
        let (status, out, _err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Findings);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let diags = v[0]["diagnostics"].as_array().unwrap();
        assert_eq!(
            diags.len(),
            1,
            "the cell must be linted once, not doubled: {out}"
        );
        assert_eq!(diags[0]["rule_id"], "no-todo", "{out}");
    }

    #[test]
    fn lint_csv_index_selected_column_reports_in_the_right_cell() {
        // A column selected by 1-based INDEX (not name) is linted, and the diagnostic lands inside
        // that cell. Column "2" → 0-based 1 → the `body` cell "TODO fix" (bytes 10..18 of the
        // source); the `id` column is untouched.
        let source = "id,body\n1,TODO fix\n";
        let host = MockHost::new();
        host.put("data.csv", source);
        host.put(
            "c.json",
            r#"{ "rules": { "no-hankaku-kana": false, "first-line-h1": false, "single-trailing-newline": false }, "formats": { "csv": { "header": true, "columns": { "2": { "parse-mode": "plain", "rules": { "no-todo": true } } } } } }"#,
        );
        let mut c = lint_cli("data.csv", OutputFormat::Json);
        c.config = Some(PathBuf::from("c.json"));
        let (status, out, _err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Findings);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let diags = v[0]["diagnostics"].as_array().unwrap();
        assert_eq!(diags.len(), 1, "{out}");
        assert_eq!(diags[0]["rule_id"], "no-todo", "{out}");
        // The diagnostic must fall inside the body cell ("TODO fix" begins at byte 10).
        let start = diags[0]["span"]["start"].as_u64().unwrap();
        let end = diags[0]["span"]["end"].as_u64().unwrap();
        let cell_start = source.find("TODO fix").unwrap() as u64;
        assert!(
            start >= cell_start && end <= (cell_start + "TODO fix".len() as u64),
            "diagnostic span {start}..{end} should be inside the body cell at {cell_start}: {out}"
        );
    }

    #[test]
    fn lint_tsv_column_is_linted_end_to_end() {
        // A `.tsv` file with a `formats.tsv` config: the tab-delimited `body` column is linted.
        let host = MockHost::new();
        host.put("data.tsv", "id\tbody\n1\tTODO fix\n");
        host.put(
            "c.json",
            r#"{ "rules": { "no-hankaku-kana": false, "first-line-h1": false, "single-trailing-newline": false }, "formats": { "tsv": { "header": true, "columns": { "body": { "parse-mode": "plain", "rules": { "no-todo": true } } } } } }"#,
        );
        let mut c = lint_cli("data.tsv", OutputFormat::Json);
        c.config = Some(PathBuf::from("c.json"));
        let (status, out, _err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Findings, "{out}");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let diags = v[0]["diagnostics"].as_array().unwrap();
        assert_eq!(diags.len(), 1, "the tsv body TODO: {out}");
        assert_eq!(diags[0]["rule_id"], "no-todo", "{out}");
    }

    #[test]
    fn fix_stdin_read_error_exits_error() {
        // The same failed-read handling for `fix -`: error on stderr, `Error` exit, no document on
        // stdout.
        let host = MockHost::new();
        let c = cli(Command::Fix {
            paths: vec![PathBuf::from("-")],
            dry_run: false,
        });
        let (status, out, err) = run_capture_stdin(&c, &host, &[0xff, 0xfe]);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("error: <stdin>"), "{err}");
        assert!(out.is_empty(), "no document should be emitted: {out:?}");
    }

    // --- morphology wiring (M2j) ---

    /// A 64-hex pin (all zeros) for the morphology gate tests; the dictionary is never actually
    /// provisioned here (the in-memory host cannot read it), so the bytes behind the pin don't
    /// matter — these tests exercise the gate and its error surfacing, not a real dictionary.
    const PIN64: &str = "0000000000000000000000000000000000000000000000000000000000000000";

    #[test]
    fn morphology_provision_failure_aborts_the_run() {
        // A configured dictionary that cannot be provisioned (the in-memory host has no such file)
        // fails the whole run loudly — a misconfigured dictionary must not be silently skipped. The
        // default rule set leaves no-doubled-joshi enabled, so the JA gate is active and provisions.
        let host = MockHost::new();
        host.put("a.md", "私は彼は来た。\n");
        host.put(
            "c.json",
            &format!(
                r#"{{ "language": "ja", "morphology": {{ "path": "ja.dict.zst", "pin": "{PIN64}" }} }}"#
            ),
        );
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("morphology dictionary"), "{err}");
    }

    #[test]
    fn morphology_is_not_provisioned_when_no_ja_rule_is_active() {
        // The same unprovisionable dictionary, but no-doubled-joshi (the only JA-requiring rule) is
        // disabled — so the gate never provisions, the run succeeds, and the dictionary is never
        // touched (proving the gate avoids work, and keeps the pre-morphology cache key).
        let host = MockHost::new();
        host.put("a.md", "# 見出し\n\nふつうの文。\n");
        host.put(
            "c.json",
            &format!(
                r#"{{ "morphology": {{ "path": "ja.dict.zst", "pin": "{PIN64}" }}, "rules": {{ "no-doubled-joshi": false }} }}"#
            ),
        );
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, _err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean);
    }

    #[test]
    fn morphology_is_provisioned_for_a_column_overlay_ja_rule() {
        // The gate must consider per-format column overlays, not just the base rule set:
        // no-doubled-joshi is disabled in the base but RE-ENABLED under a csv column, so a dictionary
        // IS needed and the gate provisions it (failing loudly here since it is unprovisionable).
        // Without the overlay check this run would be a silent false-clean over the csv column.
        let host = MockHost::new();
        host.put("a.csv", "私は彼は来た。\n");
        host.put(
            "c.json",
            &format!(
                r#"{{ "language": "ja", "morphology": {{ "path": "ja.dict.zst", "pin": "{PIN64}" }}, "rules": {{ "no-doubled-joshi": false }}, "formats": {{ "csv": {{ "columns": {{ "1": {{ "rules": {{ "no-doubled-joshi": true }} }} }} }} }} }}"#
            ),
        );
        let mut c = lint_cli("a.csv", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("morphology dictionary"), "{err}");
    }

    #[test]
    fn morphology_is_not_provisioned_when_the_ja_format_is_absent_from_the_run() {
        // The mirror of the overlay test: no-doubled-joshi is enabled ONLY under a csv column, but
        // this run lints just markdown — no csv input — so no JA rule can fire. The gate keys on the
        // run's actual inputs, NOT `config.formats`, so it must neither provision nor fatally fail on
        // the unprovisionable dictionary. (Under the old `config.formats`-based gate this aborted.)
        let host = MockHost::new();
        host.put("a.md", "# 見出し\n\nふつうの文。\n");
        host.put(
            "c.json",
            &format!(
                r#"{{ "morphology": {{ "path": "ja.dict.zst", "pin": "{PIN64}" }}, "rules": {{ "no-doubled-joshi": false }}, "formats": {{ "csv": {{ "columns": {{ "1": {{ "rules": {{ "no-doubled-joshi": true }} }} }} }} }} }}"#
            ),
        );
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, _err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean);
    }

    #[test]
    fn lint_stdin_only_does_not_create_cache_file() {
        let host = MockHost::new();
        let c = lint_cli("-", OutputFormat::Text);
        let (status, _out, _err) = run_capture_stdin(&c, &host, "# 見出し\n\n本文。\n".as_bytes());
        assert_eq!(status, ExitStatus::Clean);
        assert!(host.read("/work/.tzlintcache").is_none());
    }

    #[test]
    fn warm_cache_run_does_not_rewrite_cache_file() {
        let host = MockHost::with("a.md", "ﾊﾛｰ\n");
        let (s1, _out1, _e1) = run_capture(&lint_cli("a.md", OutputFormat::Text), &host);
        assert!(host.read("/work/.tzlintcache").is_some());
        let writes_after_first = *host.writes.borrow();
        let (s2, _out2, _e2) = run_capture(&lint_cli("a.md", OutputFormat::Text), &host);
        assert_eq!(s1, s2);
        assert_eq!(
            *host.writes.borrow(),
            writes_after_first,
            "a warm-cache run must not rewrite .tzlintcache"
        );
    }

    #[test]
    fn warm_cache_hit_skips_morphology_provisioning() {
        // Seed a valid cache entry for a morphology-configured run whose dictionary cannot be
        // provisioned. The warm hit must skip the dictionary entirely (lazy provisioning).
        let host = MockHost::new();
        let source = "私は彼は来た。\n";
        host.put("a.md", source);
        let config_json = format!(
            r#"{{ "language": "ja", "morphology": {{ "path": "ja.dict.zst", "pin": "{PIN64}" }} }}"#
        );
        host.put("c.json", &config_json);

        let config = Config::parse(&config_json, ConfigFormat::Json).unwrap();
        let rr = crate::rules::region_rules_for(&config, Some("md"));
        let fp = config_fingerprint(&config).unwrap();
        let rule_versions: Vec<(&str, &str)> = rr
            .rule_ids()
            .into_iter()
            .map(|id| (id, BUILTIN_RULE_VERSION))
            .collect();
        let mut reg = MorphologyRegistry::new();
        reg.insert(
            Box::new(WhitespaceProvider::new(Lang::JA)),
            DictId::from_pin([0u8; 32]),
        );
        let morph_fp = reg.fingerprint(&rr);
        let key = cache_key_with_fingerprint(source, "md", &fp, &rule_versions, &morph_fp);
        let mut cache = DocumentCache::new();
        cache.insert(key, Vec::new());
        cache.save(&host, Path::new("/work/.tzlintcache")).unwrap();

        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean, "err=<{err}>");
    }

    /// A valid zstd blob decompressing to plain text (NOT a dictionary container), used to verify
    /// that `dict fetch` rejects non-dictionary payloads even when the BLAKE3 pin matches.
    const NOT_A_DICT_ZST_FIXTURE: &[u8] = &[
        0x28, 0xb5, 0x2f, 0xfd, 0x04, 0x58, 0x21, 0x02, 0x00, 0x74, 0x73, 0x75, 0x7a, 0x75, 0x6c,
        0x69, 0x6e, 0x74, 0x20, 0x6d, 0x6f, 0x72, 0x70, 0x68, 0x6f, 0x6c, 0x6f, 0x67, 0x79, 0x20,
        0x64, 0x69, 0x63, 0x74, 0x69, 0x6f, 0x6e, 0x61, 0x72, 0x79, 0x20, 0x66, 0x69, 0x78, 0x74,
        0x75, 0x72, 0x65, 0x20, 0xe2, 0x80, 0x94, 0x20, 0xe5, 0xbd, 0xa2, 0xe6, 0x85, 0x8b, 0xe7,
        0xb4, 0xa0, 0xe8, 0xbe, 0x9e, 0xe6, 0x9b, 0xb8, 0xe3, 0x83, 0x86, 0xe3, 0x82, 0xb9, 0xe3,
        0x83, 0x88, 0x85, 0x9e, 0x8c, 0x61,
    ];

    /// A minimal valid zstd-compressed lindera dictionary container (`TZDICTC2` built from a
    /// single-entry dummy dictionary) that loads cleanly through
    /// `LinderaProvider::from_dictionary_bytes`.
    const DICT_ZST_FIXTURE: &[u8] = &[
        0x28, 0xB5, 0x2F, 0xFD, 0xA4, 0x52, 0x04, 0x04, 0x00, 0xBC, 0x0C, 0x00, 0xB6, 0xD0, 0x3A,
        0x2A, 0x90, 0x4D, 0x07, 0x8F, 0xFA, 0xFC, 0xFF, 0x7F, 0x74, 0xDD, 0xED, 0x4B, 0xF0, 0xC9,
        0x96, 0x64, 0xD8, 0x52, 0x4E, 0x0D, 0x22, 0x48, 0x26, 0x6D, 0x24, 0x12, 0x05, 0x50, 0xF1,
        0x41, 0x04, 0x28, 0xC0, 0x57, 0x72, 0xD0, 0xC5, 0xF4, 0x2C, 0xD0, 0x4F, 0x52, 0x32, 0x00,
        0x2E, 0x00, 0x2D, 0x00, 0x8E, 0x83, 0xE4, 0x9A, 0x34, 0xDA, 0xFA, 0xA3, 0xBE, 0xBE, 0x55,
        0x0A, 0xAF, 0xC3, 0xC1, 0x70, 0xEA, 0xB0, 0x2E, 0xAA, 0x14, 0xE2, 0x0E, 0x38, 0x03, 0x24,
        0xF0, 0x40, 0xC0, 0xE1, 0x01, 0x27, 0x98, 0x05, 0x18, 0x73, 0x60, 0xC5, 0xCC, 0x19, 0x17,
        0x38, 0x80, 0x4D, 0xB2, 0x89, 0x85, 0x92, 0xC9, 0x02, 0x11, 0xAC, 0xF1, 0x62, 0xDF, 0xD2,
        0xDF, 0x79, 0xE1, 0x4B, 0x46, 0x43, 0x71, 0x2D, 0xD5, 0xFA, 0x55, 0x4A, 0xEA, 0x88, 0xA2,
        0x92, 0x61, 0x3E, 0x33, 0x3E, 0xAA, 0xCD, 0xBF, 0xB2, 0x73, 0xF8, 0xEF, 0x37, 0x9F, 0x17,
        0x63, 0xF1, 0x58, 0x40, 0x2E, 0xAF, 0xFF, 0x66, 0x94, 0x89, 0xAF, 0x39, 0xAC, 0x9D, 0xC6,
        0x9E, 0x7C, 0x7B, 0x90, 0x66, 0xDB, 0x54, 0xFD, 0x6A, 0xF1, 0x55, 0xDA, 0x71, 0xC6, 0xE6,
        0xA2, 0xC8, 0xBE, 0x95, 0x0E, 0x47, 0x56, 0xEB, 0x97, 0x9E, 0x58, 0x7A, 0x09, 0x11, 0x9D,
        0xF4, 0x51, 0x3F, 0xF9, 0x11, 0x82, 0x3E, 0xB1, 0x46, 0x02, 0xCC, 0x82, 0x40, 0x8B, 0x99,
        0x01, 0x2D, 0x06, 0x30, 0xA3, 0x0C, 0x5D, 0xDF, 0x76, 0xA8, 0xCD, 0x15, 0xB5, 0xD9, 0x4D,
        0x5A, 0xFD, 0xEB, 0x5B, 0xF7, 0x3C, 0x67, 0xBA, 0xED, 0x9F, 0x2E, 0xE4, 0xC0, 0x1A, 0x2D,
        0xA3, 0xDF, 0x7F, 0x6D, 0x29, 0x17, 0xF2, 0x2D, 0x71, 0x05, 0x4B, 0xA8, 0x01, 0x51, 0x01,
        0x73, 0x2A, 0x30, 0x12, 0xC3, 0x1E, 0x63, 0x70, 0x44, 0x24, 0x19, 0x71, 0x76, 0x03, 0x02,
        0x73, 0x20, 0x43, 0xC6, 0x58, 0x23, 0x90, 0x02, 0x8A, 0xA3, 0x89, 0x77, 0x72, 0x13, 0x16,
        0x96, 0x9F, 0x1D, 0xBF, 0x36, 0xA0, 0x10, 0x17, 0x9E, 0x0C, 0xA3, 0x79, 0xB7, 0x1C, 0x57,
        0x01, 0x5C, 0x48, 0xDA, 0xD2, 0x21, 0x98, 0xA2, 0x76, 0x30, 0xED, 0x51, 0x9E, 0xD8, 0x83,
        0xAE, 0x18, 0x67, 0xF5, 0xB4, 0x34, 0xC9, 0xEC, 0x1F, 0xDC, 0xB9, 0xC1, 0x6A, 0x5B, 0xE9,
        0x42, 0x01, 0xEF, 0xBB, 0xC4, 0xC0, 0x9A, 0x01, 0x5E, 0x8A, 0xE3, 0x7D, 0x71, 0xD5, 0xED,
        0x45, 0xF3, 0xF8, 0xA7, 0xED, 0x57, 0xA3, 0x4E, 0x29, 0xE2, 0x0F, 0xED, 0x98, 0xF5, 0xC5,
        0x93, 0xC3, 0x74, 0x03, 0xD0, 0xE3, 0xB3, 0x03, 0x08, 0x7A, 0x3E, 0x49, 0xF0, 0x20, 0xFD,
        0xFC, 0xF0, 0x04, 0xA4, 0xCA, 0x3C, 0x33, 0x9A, 0x72, 0xF4, 0x38, 0x4D, 0x9C, 0xA4, 0xEC,
        0xE8, 0xC0, 0xF9, 0xA7, 0x02, 0x58, 0xD7, 0x28, 0xCF, 0x6C, 0x83, 0x07, 0x6F, 0x73, 0xA2,
        0x65, 0x3C, 0x08, 0x0F, 0xC7, 0x37, 0x6C, 0x1D, 0xC0, 0x0E, 0x49, 0x2E, 0x9B, 0xAB, 0x02,
        0x00, 0x10, 0xFF, 0x05, 0x04, 0x00, 0x64, 0x04, 0x00, 0x04, 0x03, 0xFF, 0xFF, 0xFF, 0x7F,
        0x03, 0x00, 0x01, 0x80, 0x02, 0x00, 0x00, 0x18, 0xFC, 0x26, 0xE5, 0x90, 0x8D, 0xE8, 0xA9,
        0x9E, 0x00, 0xE5, 0x9B, 0xBA, 0xE6, 0x9C, 0x89, 0xE4, 0xB8, 0x80, 0xE8, 0x88, 0xAC, 0x00,
        0x2A, 0xFF, 0xFF, 0x01, 0x44, 0x45, 0x46, 0x41, 0x55, 0x4C, 0x54, 0xFF, 0xFC, 0xFF, 0xFF,
        0xFF, 0xE0, 0xDC, 0xFF, 0xFF, 0x02, 0x00, 0x1B, 0xC4, 0xCC, 0xC8, 0xFF, 0xFF, 0xFF, 0x1F,
        0x00, 0x00, 0x00, 0x1A, 0xB0, 0x90, 0x9A, 0x98, 0x82, 0xC2, 0xCD, 0x20, 0x3B, 0x10, 0x9F,
        0x65, 0x17, 0x40, 0x8A, 0x5D, 0x12, 0xA0, 0x3F, 0xB8, 0xB4, 0xEB, 0x9C, 0x20, 0x18, 0xF2,
        0x3C, 0x97, 0x35, 0x78, 0x20, 0x0A, 0x37, 0x20, 0xA0, 0xB5, 0x09, 0x98, 0x35, 0x40, 0x99,
        0xC8, 0x88, 0x43, 0x78, 0x60, 0x6E, 0x2F, 0xE8, 0x90, 0x2D, 0xD0, 0xCB, 0xEA, 0xDE, 0x40,
        0x2A, 0xBD, 0x3D,
    ];

    #[test]
    fn env_value_disables_default_dict_only_for_one_or_true() {
        for on in ["1", "true", "TRUE", "True"] {
            assert!(value_disables_default_dict(on), "{on}");
        }
        for off in ["0", "false", "FALSE", "", "yes"] {
            assert!(!value_disables_default_dict(off), "{off}");
        }
    }

    #[test]
    fn morphology_false_skips_morphology_silently_without_fetching() {
        let host = MockHost::new();
        host.put("a.md", "# 見出し\n\nふつうの文。\n");
        host.put("c.json", r#"{ "language": "ja", "morphology": false }"#);
        host.enable_default_fetch(Err("must not be called".to_string()));
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean, "err=<{err}>");
        assert!(host.fetched_urls().is_empty());
        assert!(
            !err.contains("warning: default morphology dictionary"),
            "{err}"
        );
    }

    #[test]
    fn auto_fetch_failure_warns_and_continues_with_surface_rules() {
        let host = MockHost::new();
        host.put("a.md", "# 見出し\n\nﾊﾛｰ\n");
        host.put("c.json", r#"{ "language": "ja" }"#);
        host.enable_default_fetch(Err("offline".to_string()));
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Findings, "err=<{err}>");
        assert!(out.contains("no-hankaku-kana"), "{out}");
        assert_eq!(
            host.fetched_urls(),
            vec![DEFAULT_JA_DICT.url.to_string()],
            "auto mode must fetch the built-in default URL"
        );
        assert!(
            err.contains(
                "warning: default morphology dictionary unavailable (offline); morphology rules skipped. Configure 'morphology', pre-fetch with 'tzlint dict fetch', or silence with 'morphology: false' / --no-default-dictionary."
            ),
            "{err}"
        );
    }

    #[test]
    fn no_default_dictionary_flag_skips_fetch_silently() {
        let host = MockHost::new();
        host.put("a.md", "# 見出し\n\nふつうの文。\n");
        host.put("c.json", r#"{ "language": "ja" }"#);
        host.enable_default_fetch(Err("offline".to_string()));
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        c.no_default_dictionary = true;
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean, "err=<{err}>");
        assert!(host.fetched_urls().is_empty());
        assert!(
            !err.contains("warning: default morphology dictionary"),
            "{err}"
        );
    }

    #[test]
    fn auto_without_a_required_default_language_touches_no_disk_or_network() {
        let host = MockHost::new();
        host.put("a.md", "# 見出し\n\nふつうの文。\n");
        host.put("c.json", r#"{ "rules": { "no-doubled-joshi": false } }"#);
        host.enable_default_fetch(Err("offline".to_string()));
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean, "err=<{err}>");
        assert!(host.fetched_urls().is_empty());
        assert!(
            !err.contains("warning: default morphology dictionary"),
            "{err}"
        );
    }

    #[test]
    fn auto_offline_fallback_caches_empty_fingerprint_and_never_poisons_pinned_lookup() {
        const SOURCE: &str = "# 見出し\n\nふつうの文。\n";
        let host = MockHost::new();
        host.put("a.md", SOURCE);
        host.put("c.json", r#"{ "language": "ja" }"#);
        host.enable_default_fetch(Err("offline".to_string()));
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));

        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean, "err=<{err}>");
        assert_eq!(host.fetched_urls(), vec![DEFAULT_JA_DICT.url.to_string()]);

        let config = Config::parse(r#"{ "language": "ja" }"#, ConfigFormat::Json).unwrap();
        let rr = crate::rules::region_rules_for(&config, Some("md"));
        let fp = config_fingerprint(&config).unwrap();
        let rule_versions: Vec<(&str, &str)> = rr
            .rule_ids()
            .into_iter()
            .map(|id| (id, BUILTIN_RULE_VERSION))
            .collect();
        let pin = DEFAULT_JA_DICT.pin().unwrap();
        let mut reg = MorphologyRegistry::new();
        reg.insert(
            Box::new(WhitespaceProvider::new(Lang::JA)),
            DictId::from_pin(pin),
        );
        let pinned_fp = reg.fingerprint(&rr);
        let empty_key = cache_key_with_fingerprint(SOURCE, "md", &fp, &rule_versions, &[]);
        let pinned_key = cache_key_with_fingerprint(SOURCE, "md", &fp, &rule_versions, &pinned_fp);
        let cache_text = host.read("/work/.tzlintcache").expect("cache written");
        assert!(
            cache_text.contains(&empty_key.to_hex()),
            "offline fallback must cache under the empty morphology fingerprint"
        );
        assert!(
            !cache_text.contains(&pinned_key.to_hex()),
            "offline fallback must not poison the pinned morphology key"
        );

        // With a default-dict cache file now present, lookup switches to the pinned key. The
        // offline entry must not satisfy it: a fresh fetch attempt proves isolation.
        let default_cache_file = format!("/work/.tzlint/dict/{}.dict", DEFAULT_JA_DICT.pin_hex);
        host.put_bytes(&default_cache_file, b"not-the-pinned-blob");
        host.fetches.borrow_mut().clear();
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean, "err=<{err}>");
        assert_eq!(
            host.fetched_urls(),
            vec![DEFAULT_JA_DICT.url.to_string()],
            "pinned lookup must not reuse the empty-fingerprint offline entry"
        );
        assert!(
            err.contains("warning: default morphology dictionary unavailable"),
            "{err}"
        );
    }

    #[test]
    fn auto_warm_pinned_cache_hit_skips_default_dictionary_fetch() {
        const SOURCE: &str = "# 見出し\n\nふつうの文。\n";
        let host = MockHost::new();
        host.put("a.md", SOURCE);
        host.put("c.json", r#"{ "language": "ja" }"#);
        let default_cache_file = format!("/work/.tzlint/dict/{}.dict", DEFAULT_JA_DICT.pin_hex);
        host.put_bytes(&default_cache_file, b"cached-default-blob");
        host.enable_default_fetch(Err("offline".to_string()));

        let config = Config::parse(r#"{ "language": "ja" }"#, ConfigFormat::Json).unwrap();
        let rr = crate::rules::region_rules_for(&config, Some("md"));
        let fp = config_fingerprint(&config).unwrap();
        let rule_versions: Vec<(&str, &str)> = rr
            .rule_ids()
            .into_iter()
            .map(|id| (id, BUILTIN_RULE_VERSION))
            .collect();
        let pin = DEFAULT_JA_DICT.pin().unwrap();
        let mut reg = MorphologyRegistry::new();
        reg.insert(
            Box::new(WhitespaceProvider::new(Lang::JA)),
            DictId::from_pin(pin),
        );
        let pinned_fp = reg.fingerprint(&rr);
        let key = cache_key_with_fingerprint(SOURCE, "md", &fp, &rule_versions, &pinned_fp);
        let mut cache = DocumentCache::new();
        cache.insert(key, Vec::new());
        cache.save(&host, Path::new("/work/.tzlintcache")).unwrap();

        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean, "err=<{err}>");
        assert!(host.fetched_urls().is_empty());
        assert!(
            !err.contains("warning: default morphology dictionary"),
            "{err}"
        );
    }

    #[test]
    fn auto_non_fetch_host_skips_silently_when_default_dict_is_absent() {
        let host = MockHost::new();
        host.put("a.md", "# 見出し\n\nふつうの文。\n");
        host.put("c.json", r#"{ "language": "ja" }"#);
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean, "err=<{err}>");
        assert!(host.fetched_urls().is_empty());
        assert!(
            !err.contains("warning: default morphology dictionary"),
            "{err}"
        );
    }

    #[test]
    fn dict_fetch_custom_path_succeeds_and_prints_cache_path_and_pin() {
        let host = MockHost::new();
        host.put_bytes("/work/ja.dict.zst", DICT_ZST_FIXTURE);
        let pin = blake3::hash(DICT_ZST_FIXTURE).to_hex().to_string();
        host.put(
            "c.json",
            &format!(r#"{{ "morphology": {{ "path": "ja.dict.zst", "pin": "{pin}" }} }}"#),
        );
        let mut c = dict_fetch_cli(None);
        c.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Clean, "err=<{err}>");
        let expected_path = Path::new("/work")
            .join(".tzlint")
            .join("dict")
            .join(format!("{pin}.dict"));
        let expected_str = expected_path.display().to_string();
        assert!(out.contains(&expected_str), "{out}");
        assert!(out.contains(&pin), "{out}");
        assert!(host.bytes.borrow().contains_key(&expected_path));
    }

    #[test]
    fn dict_fetch_custom_path_rejects_mismatched_lang_flag() {
        let host = MockHost::new();
        host.put_bytes("/work/ja.dict.zst", DICT_ZST_FIXTURE);
        let pin = blake3::hash(DICT_ZST_FIXTURE).to_hex().to_string();
        host.put(
            "c.json",
            &format!(r#"{{ "morphology": {{ "path": "ja.dict.zst", "pin": "{pin}" }} }}"#),
        );
        let mut c = dict_fetch_cli(Some("en"));
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Error);
        assert_eq!(status.code(), 2);
        assert!(err.contains("for 'ja', not 'en'"), "{err}");
    }

    #[test]
    fn dict_fetch_rejects_non_dictionary_zstd_payload() {
        let host = MockHost::new();
        host.put_bytes("/work/not-a-dict.zst", NOT_A_DICT_ZST_FIXTURE);
        let pin = blake3::hash(NOT_A_DICT_ZST_FIXTURE).to_hex().to_string();
        host.put(
            "c.json",
            &format!(r#"{{ "morphology": {{ "path": "not-a-dict.zst", "pin": "{pin}" }} }}"#),
        );
        let mut c = dict_fetch_cli(None);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Error);
        assert_eq!(status.code(), 2);
        assert!(err.contains("morphology dictionary"), "{err}");
    }

    #[test]
    fn lsp_auto_mode_does_not_fetch_default_dictionary_synchronously_on_cold_cache() {
        let host = MockHost::new();
        host.put("c.json", r#"{ "language": "ja" }"#);
        host.enable_default_fetch(Err("slow network".to_string()));
        let c = Cli {
            command: Command::Lsp,
            config: Some(PathBuf::from("c.json")),
            verbose: false,
            no_cache: false,
            no_default_dictionary: false,
            jobs: None,
        };
        let input = lsp_parity_input();
        let mut stdin = std::io::Cursor::new(input);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut streams = Streams {
            stdin: &mut stdin,
            stdout: &mut stdout,
            stderr: &mut stderr,
        };
        let status = run(&c, &host, Path::new("/work"), &mut streams);
        assert_eq!(status, ExitStatus::Clean);
        assert!(
            host.fetched_urls().is_empty(),
            "LSP startup must not block on synchronous network fetch"
        );
        let err = String::from_utf8(stderr).unwrap();
        assert!(err.contains("tzlint dict fetch"), "{err}");
    }

    #[test]
    fn lsp_notes_corrupt_cached_default_dictionary_without_fetching() {
        let host = MockHost::new();
        host.put("c.json", r#"{ "language": "ja" }"#);
        host.enable_default_fetch(Err("slow network".to_string()));
        let default_cache_file = format!("/work/.tzlint/dict/{}.dict", DEFAULT_JA_DICT.pin_hex);
        host.put_bytes(&default_cache_file, b"corrupt-cached-blob");
        let mut c = cli(Command::Lsp);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture_stdin(&c, &host, &lsp_parity_input());
        assert_eq!(status, ExitStatus::Clean, "err=<{err}>");
        assert!(host.fetched_urls().is_empty());
        assert!(
            err.contains("note: cached default morphology dictionary is corrupt or invalid"),
            "{err}"
        );
        assert!(err.contains("tzlint dict fetch"), "{err}");
    }

    #[test]
    fn invalid_allowlist_regex_warns_on_stderr_for_lint_fix_and_lsp() {
        let host = MockHost::new();
        host.put("a.md", "# 見出し\n\n本文。\n");
        host.put(
            "c.json",
            r#"{ "filters": { "allowlist": ["/[unclosed/", "/foo/"] } }"#,
        );
        for command in [
            Command::Lint {
                paths: vec![PathBuf::from("a.md")],
                format: OutputFormat::Text,
            },
            Command::Fix {
                paths: vec![PathBuf::from("a.md")],
                dry_run: true,
            },
        ] {
            let mut c = cli(command);
            c.config = Some(PathBuf::from("c.json"));
            let (status, _out, err) = run_capture(&c, &host);
            assert_eq!(status, ExitStatus::Clean, "err=<{err}>");
            assert!(err.contains("warning: filters.allowlist"), "{err}");
            assert!(err.contains("/[unclosed/"), "{err}");
            assert!(!err.contains("/foo/"), "{err}");
        }

        let mut lsp_cli = cli(Command::Lsp);
        lsp_cli.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture_stdin(&lsp_cli, &host, &lsp_parity_input());
        assert_eq!(status, ExitStatus::Clean, "err=<{err}>");
        assert!(err.contains("warning: filters.allowlist"), "{err}");
        assert!(err.contains("/[unclosed/"), "{err}");
        assert!(!err.contains("/foo/"), "{err}");
    }

    #[test]
    fn dict_fetch_failure_exits_error_code_2() {
        let host = MockHost::new();
        host.put(
            "c.json",
            &format!(r#"{{ "morphology": {{ "path": "missing.zst", "pin": "{PIN64}" }} }}"#),
        );
        let mut c = dict_fetch_cli(None);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Error);
        assert_eq!(status.code(), 2);
        assert!(err.contains("morphology dictionary"), "{err}");
    }

    #[test]
    fn dict_fetch_default_attempts_builtin_url_and_fails_loudly_offline() {
        let host = MockHost::new();
        host.put("c.json", r#"{ "language": "ja" }"#);
        host.enable_default_fetch(Err("offline".to_string()));
        let mut c = dict_fetch_cli(None);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Error);
        assert_eq!(host.fetched_urls(), vec![DEFAULT_JA_DICT.url.to_string()]);
        assert!(err.contains("morphology dictionary"), "{err}");
    }

    #[test]
    fn dict_fetch_disabled_config_errors_without_lang_and_explicit_lang_overrides() {
        let host = MockHost::new();
        host.put("c.json", r#"{ "morphology": false }"#);
        host.enable_default_fetch(Err("offline".to_string()));
        let mut c = dict_fetch_cli(None);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("disabled"), "{err}");
        assert!(host.fetched_urls().is_empty());

        let mut c = dict_fetch_cli(Some("ja"));
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, _err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Error);
        assert_eq!(host.fetched_urls(), vec![DEFAULT_JA_DICT.url.to_string()]);
    }

    #[test]
    fn dict_fetch_ignores_no_default_dictionary_flag() {
        let host = MockHost::new();
        host.put("c.json", r#"{ "language": "ja" }"#);
        host.enable_default_fetch(Err("offline".to_string()));
        let mut c = dict_fetch_cli(Some("ja"));
        c.config = Some(PathBuf::from("c.json"));
        c.no_default_dictionary = true;
        let (status, _out, _err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Error);
        assert_eq!(host.fetched_urls(), vec![DEFAULT_JA_DICT.url.to_string()]);
    }

    #[test]
    fn cache_key_changes_when_builtin_rule_version_changes() {
        assert!(!BUILTIN_RULE_VERSION.is_empty());
        let config = Config::default();
        let fp = config_fingerprint(&config).unwrap();
        let a = cache_key_with_fingerprint("doc", "md", &fp, &[("r", "1.0.0")], &[]);
        let b = cache_key_with_fingerprint("doc", "md", &fp, &[("r", "1.0.1")], &[]);
        assert_ne!(a, b);
    }

    #[test]
    fn fix_surfaces_parse_error_for_a_file() {
        let deep = format!("{}x\n", "> ".repeat(1001));
        let host = MockHost::with("a.md", &deep);
        let (status, _out, err) = run_capture(
            &cli(Command::Fix {
                paths: vec![PathBuf::from("a.md")],
                dry_run: false,
            }),
            &host,
        );
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("parse error"), "{err}");
    }

    #[test]
    fn fix_surfaces_parse_error_for_stdin() {
        let deep = format!("{}x\n", "> ".repeat(1001));
        let host = MockHost::new();
        let c = cli(Command::Fix {
            paths: vec![PathBuf::from("-")],
            dry_run: false,
        });
        let (status, out, err) = run_capture_stdin(&c, &host, deep.as_bytes());
        assert_eq!(status, ExitStatus::Error);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("parse error"), "{err}");
    }

    #[test]
    fn parallel_lint_matches_single_threaded_results() {
        let host = ja_host("b.md", "ﾊﾛｰ\n");
        host.put("a.md", "# 見出し\n\n本文。\n");
        host.put("c.md", "# 見出し\n\nﾊﾛｰ\n");
        let paths = vec![
            PathBuf::from("a.md"),
            PathBuf::from("b.md"),
            PathBuf::from("c.md"),
        ];
        let mut sequential = cli(Command::Lint {
            paths: paths.clone(),
            format: OutputFormat::Json,
        });
        sequential.no_cache = true;
        sequential.jobs = Some(1);
        let (s1, out1, _e1) = run_capture(&sequential, &host);
        let mut parallel = cli(Command::Lint {
            paths,
            format: OutputFormat::Json,
        });
        parallel.no_cache = true;
        parallel.jobs = Some(4);
        let (s2, out2, _e2) = run_capture(&parallel, &host);
        assert_eq!(s1, s2);
        assert_eq!(out1, out2);
    }

    #[test]
    fn morphology_url_source_provision_failure_aborts_the_run() {
        // The `url` source takes the fetch path (the URL passes the SSRF guard, then the in-memory
        // host has no network), so provisioning fails and the run aborts — the same loud-failure
        // contract as the local-path source, exercising the `DictSource::Url` branch.
        let host = MockHost::new();
        host.put("a.md", "私は彼は来た。\n");
        host.put(
            "c.json",
            &format!(
                r#"{{ "language": "ja", "morphology": {{ "url": "https://dict.example.com/ja.dict.zst", "pin": "{PIN64}" }} }}"#
            ),
        );
        let mut c = lint_cli("a.md", OutputFormat::Text);
        c.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&c, &host);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("morphology dictionary"), "{err}");
    }

    #[test]
    fn prh_migrate_writes_yaml_to_stdout_and_json_to_a_file() {
        let host = MockHost::with(
            "web.prh.yml",
            "version: 1\nrules:\n  - expected: JavaScript\n    pattern: Javascript\n",
        );
        let (status, out, err) = run_capture(
            &cli(Command::Prh {
                command: PrhCommand::Migrate {
                    input: PathBuf::from("web.prh.yml"),
                    output: None,
                    json: false,
                    force: false,
                },
            }),
            &host,
        );
        assert_eq!(status, ExitStatus::Clean, "err=<{err}>");
        assert!(out.contains("expected: JavaScript"), "{out}");
        assert!(err.is_empty(), "{err}");

        let (status, _out, _err) = run_capture(
            &cli(Command::Prh {
                command: PrhCommand::Migrate {
                    input: PathBuf::from("web.prh.yml"),
                    output: Some(PathBuf::from("terms.jsonc")),
                    json: false,
                    force: false,
                },
            }),
            &host,
        );
        assert_eq!(status, ExitStatus::Clean);
        let written = host.read("terms.jsonc").expect("written");
        let value: serde_json::Value = serde_json::from_str(&written).expect("valid json");
        assert_eq!(value["terms"][0]["expected"], "JavaScript");
    }

    #[test]
    fn prh_migrate_refuses_to_overwrite_without_force() {
        let host = MockHost::with(
            "web.prh.yml",
            "rules:\n  - expected: JavaScript\n    pattern: Javascript\n",
        );
        host.put("out.yml", "existing\n");
        let (status, _out, err) = run_capture(
            &cli(Command::Prh {
                command: PrhCommand::Migrate {
                    input: PathBuf::from("web.prh.yml"),
                    output: Some(PathBuf::from("out.yml")),
                    json: false,
                    force: false,
                },
            }),
            &host,
        );
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(host.read("out.yml").as_deref(), Some("existing\n"));
    }

    #[test]
    fn prh_verify_distinguishes_clean_findings_and_missing_files() {
        let host = MockHost::with(
            "good.prh.yml",
            "rules:\n  - expected: JavaScript\n    pattern: /(Javascript)/i\n    specs:\n      - from: javascript\n        to: JavaScript\n",
        );
        let verify = |paths: Vec<PathBuf>| {
            run_capture(
                &cli(Command::Prh {
                    command: PrhCommand::Verify { paths },
                }),
                &host,
            )
        };
        let (status, out, _err) = verify(vec![PathBuf::from("good.prh.yml")]);
        assert_eq!(status, ExitStatus::Clean, "{out}");
        assert!(out.contains("0 issue(s)"), "{out}");

        let (status, _out, err) = verify(vec![PathBuf::from("missing.prh.yml")]);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("could not read"), "{err}");

        host.put(
            "bad.yml",
            "terms:\n  - expected: JavaScript\n    patterns: [Javascript]\n    specs:\n      - from: Javascript\n        to: Nope\n",
        );
        let (status, out, _err) = verify(vec![PathBuf::from("bad.yml")]);
        assert_eq!(status, ExitStatus::Findings, "{out}");
        assert!(out.contains("spec failed"), "{out}");
    }

    // --- CLI/LSP dispatch parity (M5i) ---

    type ParityDiagnostic = (String, u8, (u32, u32, u32, u32), String);

    fn lsp_message(
        server: &mut tzlint_lsp::LspServer,
        message: serde_json::Value,
    ) -> Vec<serde_json::Value> {
        server
            .handle_message(&message.to_string())
            .into_iter()
            .map(|body| serde_json::from_str(&body).unwrap())
            .collect()
    }

    fn severity_code_str(severity: &str) -> u8 {
        match severity {
            "error" => 1,
            "warning" => 2,
            "info" => 3,
            "hint" => 4,
            other => panic!("unexpected severity {other}"),
        }
    }

    /// Normalize CLI `--format json` diagnostics to `(rule_id, severity, range, message)` using
    /// the UTF-16 columns and converting the CLI's 1-based positions to 0-based LSP positions.
    fn cli_diagnostics_for_parity(json_out: &str) -> Vec<ParityDiagnostic> {
        let value: serde_json::Value = serde_json::from_str(json_out).unwrap();
        value[0]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| {
                let start = &d["position"]["start"];
                let end = &d["position"]["end"];
                let range = (
                    (start["line"].as_u64().unwrap() - 1) as u32,
                    (start["utf16Column"].as_u64().unwrap() - 1) as u32,
                    (end["line"].as_u64().unwrap() - 1) as u32,
                    (end["utf16Column"].as_u64().unwrap() - 1) as u32,
                );
                (
                    d["rule_id"].as_str().unwrap().to_string(),
                    severity_code_str(d["severity"].as_str().unwrap()),
                    range,
                    d["message"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    fn lsp_diagnostics_for_parity(published: &serde_json::Value) -> Vec<ParityDiagnostic> {
        published["params"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| {
                let start = &d["range"]["start"];
                let end = &d["range"]["end"];
                (
                    d["code"].as_str().unwrap().to_string(),
                    d["severity"].as_u64().unwrap() as u8,
                    (
                        start["line"].as_u64().unwrap() as u32,
                        start["character"].as_u64().unwrap() as u32,
                        end["line"].as_u64().unwrap() as u32,
                        end["character"].as_u64().unwrap() as u32,
                    ),
                    d["message"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    fn lsp_open_and_publish(
        server: &mut tzlint_lsp::LspServer,
        uri: &str,
        text: &str,
    ) -> serde_json::Value {
        let out = lsp_message(
            server,
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {"textDocument": {"uri": uri, "text": text}}
            }),
        );
        out.into_iter().next().unwrap()
    }

    /// Convert a 0-based UTF-16 LSP position in `text` to a byte offset (test helper).
    fn utf16_position_to_byte(text: &str, line: u32, character: u32) -> usize {
        let mut line_start = 0usize;
        for _ in 0..line {
            let rest = &text[line_start..];
            let Some(newline) = rest.find('\n') else {
                return text.len();
            };
            line_start += newline + 1;
        }
        let line_text = text[line_start..].split('\n').next().unwrap_or("");
        let mut units = 0u32;
        let mut offset = 0usize;
        for ch in line_text.chars() {
            if units >= character {
                break;
            }
            units += ch.len_utf16() as u32;
            offset += ch.len_utf8();
        }
        line_start + offset
    }

    /// Apply the edits of a single-URI code action to `text` (test helper; edits are sorted in
    /// descending start order so multiple non-overlapping edits compose).
    fn apply_code_action_edits(text: &str, edits: &[serde_json::Value]) -> String {
        let mut spans: Vec<(usize, usize, String)> = edits
            .iter()
            .map(|edit| {
                let start = &edit["range"]["start"];
                let end = &edit["range"]["end"];
                let start_byte = utf16_position_to_byte(
                    text,
                    start["line"].as_u64().unwrap() as u32,
                    start["character"].as_u64().unwrap() as u32,
                );
                let end_byte = utf16_position_to_byte(
                    text,
                    end["line"].as_u64().unwrap() as u32,
                    end["character"].as_u64().unwrap() as u32,
                );
                (
                    start_byte,
                    end_byte,
                    edit["newText"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        spans.sort_by_key(|a| std::cmp::Reverse(a.0));
        let mut out = text.to_string();
        for (start, end, new_text) in spans {
            out.replace_range(start..end, &new_text);
        }
        out
    }

    fn fix_all_result(server: &mut tzlint_lsp::LspServer, uri: &str, text: &str) -> String {
        let out = lsp_message(
            server,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 42,
                "method": "textDocument/codeAction",
                "params": {
                    "textDocument": {"uri": uri},
                    "range": {
                        "start": {"line": 0, "character": 0},
                        "end": {"line": 999, "character": 0}
                    }
                }
            }),
        );
        let actions = out[0]["result"].as_array().unwrap();
        let fix_all = actions
            .iter()
            .find(|a| a["kind"] == "source.fixAll.tzlint")
            .expect("source.fixAll.tzlint action");
        let edits = fix_all["edit"]["changes"][uri].as_array().unwrap();
        apply_code_action_edits(text, edits)
    }

    /// The checked-in first-party two-rule conformance pack (`default_enabled` rule plus an
    /// opt-in `default_enabled = false` rule and JSON `word` options).
    const CONFORMANCE_WASM: &[u8] =
        include_bytes!("../../tzlint_plugin_host/tests/fixtures/conformance_plugin.wasm");

    fn wat_data(bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        let mut escaped = String::with_capacity(bytes.len() * 3);
        for byte in bytes {
            let _ = write!(&mut escaped, "\\{byte:02x}");
        }
        escaped
    }

    /// Author a minimal real `.wasm` plugin that emits one diagnostic on bytes 0..3 with a fix.
    fn make_plugin_wasm(rule_id: &str, message: &str, replacement: &str) -> Vec<u8> {
        use tzlint_abi::{
            ABI_VERSION, AST_CORE_MAJOR, IFACE_AST_CORE, InterfaceRequirement, LintResponseV1,
            PluginMetaV1, WireApplicability, WireDiagnostic, WireFix, WireRuleMeta, WireSeverity,
            encode_meta_directory, encode_response_directory, pack_ptr_len,
        };
        let meta = PluginMetaV1 {
            plugin_version: "1.0.0".to_string(),
            rules: vec![WireRuleMeta {
                rule_id: rule_id.to_string(),
                description: "Test plugin".to_string(),
                default_severity: WireSeverity::Warning,
                default_enabled: true,
                requires_interfaces: vec![InterfaceRequirement {
                    name: IFACE_AST_CORE.to_string(),
                    major: AST_CORE_MAJOR,
                    minor: 0,
                }],
                node_kinds: vec![tzlint_ast::NodeKind::TEXT],
                applicability: WireApplicability::Universal,
            }],
        };
        let response = LintResponseV1 {
            diagnostics: vec![WireDiagnostic {
                rule_id: rule_id.to_string(),
                severity: WireSeverity::Warning,
                span: tzlint_ast::Span::new(0, 3),
                message: message.to_string(),
                fixes: vec![WireFix {
                    span: tzlint_ast::Span::new(0, 3),
                    replacement: replacement.to_string(),
                }],
            }],
            error: None,
        };
        let meta_bytes = encode_meta_directory(&meta).expect("encode meta directory");
        let response_bytes =
            encode_response_directory(&response).expect("encode response directory");
        let meta_packed = pack_ptr_len(
            1024,
            u32::try_from(meta_bytes.len()).expect("meta directory length fits u32"),
        );
        let response_packed = pack_ptr_len(
            8192,
            u32::try_from(response_bytes.len()).expect("response directory length fits u32"),
        );
        let wat = format!(
            r#"(module
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 16384))
  (data (i32.const 1024) "{meta}")
  (data (i32.const 8192) "{response}")
  (func (export "tzlint_abi_version") (result i32)
    i32.const {abi})
  (func (export "tzlint_meta") (result i64)
    i64.const 0x{meta_packed:016x})
  (func (export "tzlint_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (if (result i32)
      (i32.eqz (local.get $len))
      (then (i32.const 0))
      (else
        (local.set $ptr (global.get $heap))
        (global.set $heap
          (i32.add (local.get $ptr)
            (i32.and (i32.add (local.get $len) (i32.const 15)) (i32.const -16))))
        (local.get $ptr))))
  (func (export "tzlint_free") (param i32 i32))
  (func (export "tzlint_lint") (param $dir_ptr i32) (param $dir_len i32) (result i64)
    i64.const 0x{response_packed:016x}))
"#,
            meta = wat_data(meta_bytes.as_slice()),
            response = wat_data(response_bytes.as_slice()),
            abi = ABI_VERSION,
        );
        wat::parse_str(&wat).expect("compile WAT fixture")
    }

    /// Author a minimal real `.wasm` plugin that asserts the host attached a `locale`
    /// interface whose resolved `message_language` tag is `expected_locale` (two ASCII
    /// bytes), then emits one diagnostic. The plugin declares the optional `locale`
    /// interface requirement so host metadata validation covers acceptance as well.
    fn make_locale_asserting_plugin_wasm(
        rule_id: &str,
        message: &str,
        expected_locale: &str,
    ) -> Vec<u8> {
        use tzlint_abi::{
            ABI_VERSION, AST_CORE_MAJOR, IFACE_AST_CORE, IFACE_LOCALE, InterfaceRequirement,
            LOCALE_MAJOR, LOCALE_MINOR, LintResponseV1, PluginMetaV1, WireApplicability,
            WireDiagnostic, WireRuleMeta, WireSeverity, encode_meta_directory,
            encode_response_directory, pack_ptr_len,
        };
        let expected_bytes = expected_locale.as_bytes();
        assert_eq!(expected_bytes.len(), 2, "test locale tag must be two bytes");
        let expected_word = u32::from_le_bytes([expected_bytes[0], expected_bytes[1], 0xFF, 0xFF]);
        let meta = PluginMetaV1 {
            plugin_version: "1.0.0".to_string(),
            rules: vec![WireRuleMeta {
                rule_id: rule_id.to_string(),
                description: "Locale-asserting test plugin".to_string(),
                default_severity: WireSeverity::Warning,
                default_enabled: true,
                requires_interfaces: vec![
                    InterfaceRequirement {
                        name: IFACE_AST_CORE.to_string(),
                        major: AST_CORE_MAJOR,
                        minor: 0,
                    },
                    InterfaceRequirement {
                        name: IFACE_LOCALE.to_string(),
                        major: LOCALE_MAJOR,
                        minor: LOCALE_MINOR,
                    },
                ],
                node_kinds: vec![tzlint_ast::NodeKind::TEXT],
                applicability: WireApplicability::Universal,
            }],
        };
        let response = LintResponseV1 {
            diagnostics: vec![WireDiagnostic {
                rule_id: rule_id.to_string(),
                severity: WireSeverity::Warning,
                span: tzlint_ast::Span::new(0, 3),
                message: message.to_string(),
                fixes: Vec::new(),
            }],
            error: None,
        };
        let meta_bytes = encode_meta_directory(&meta).expect("encode meta directory");
        let response_bytes =
            encode_response_directory(&response).expect("encode response directory");
        let meta_packed = pack_ptr_len(
            1024,
            u32::try_from(meta_bytes.len()).expect("meta directory length fits u32"),
        );
        let response_packed = pack_ptr_len(
            8192,
            u32::try_from(response_bytes.len()).expect("response directory length fits u32"),
        );
        let wat = format!(
            r#"(module
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 16384))
  (data (i32.const 1024) "{meta}")
  (data (i32.const 8192) "{response}")
  (func (export "tzlint_abi_version") (result i32)
    i32.const {abi})
  (func (export "tzlint_meta") (result i64)
    i64.const 0x{meta_packed:016x})
  (func (export "tzlint_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (if (result i32)
      (i32.eqz (local.get $len))
      (then (i32.const 0))
      (else
        (local.set $ptr (global.get $heap))
        (global.set $heap
          (i32.add (local.get $ptr)
            (i32.and (i32.add (local.get $len) (i32.const 15)) (i32.const -16))))
        (local.get $ptr))))
  (func (export "tzlint_free") (param i32 i32))
  (func (export "tzlint_lint") (param $dir_ptr i32) (param $dir_len i32) (result i64)
    (local $entry2 i32)
    (local $off i32)
    ;; Directory must carry ast-core, run-config, and locale (entry count 3).
    (if (i32.ne (i32.load offset=8 (local.get $dir_ptr)) (i32.const 3))
      (then unreachable))
    (local.set $entry2 (i32.add (local.get $dir_ptr) (i32.const 80)))
    ;; Entry 2 name is "locale".
    (if (i32.ne (i32.load (local.get $entry2)) (i32.const 0x61636f6c))
      (then unreachable))
    (if (i32.ne (i32.load offset=4 (local.get $entry2)) (i32.const 0x0000656c))
      (then unreachable))
    ;; Version 1.0 is packed into one i32 load as 1.
    (if (i32.ne (i32.load offset=16 (local.get $entry2)) (i32.const 1))
      (then unreachable))
    ;; Archived LocaleV1 is 8 bytes; match the inline message_language word.
    (if (i32.ne (i32.load offset=24 (local.get $entry2)) (i32.const 8))
      (then unreachable))
    (local.set $off (i32.load offset=20 (local.get $entry2)))
    (if (i32.ne
          (i32.load (i32.add (local.get $dir_ptr) (local.get $off)))
          (i32.const 0x{expected_word:08x}))
      (then unreachable))
    i64.const 0x{response_packed:016x}))
"#,
            meta = wat_data(meta_bytes.as_slice()),
            response = wat_data(response_bytes.as_slice()),
            abi = ABI_VERSION,
        );
        wat::parse_str(&wat).expect("compile WAT fixture")
    }

    fn all_builtins_off_rules() -> String {
        tzlint_rules::RULE_IDS
            .iter()
            .map(|id| format!("\"{id}\": false"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn plugin_config(pin: Option<&str>, extra_rules: &str) -> String {
        let plugin = match pin {
            Some(pin) => format!(r#"{{"path":"rule.wasm","pin":"{pin}"}}"#),
            None => "\"rule.wasm\"".to_string(),
        };
        let mut rules = all_builtins_off_rules();
        if !extra_rules.is_empty() {
            rules.push_str(", ");
            rules.push_str(extra_rules);
        }
        format!(r#"{{"plugins":[{plugin}],"rules":{{{rules}}}}}"#)
    }

    fn lsp_frames(output: &[u8]) -> Vec<serde_json::Value> {
        let mut frames = Vec::new();
        let mut pos = 0usize;
        while let Some((body, next)) = tzlint_lsp::parse_next_frame(output, pos).expect("frame") {
            frames.push(serde_json::from_str(&body).expect("json frame"));
            pos = next;
        }
        frames
    }

    fn lsp_parity_input() -> Vec<u8> {
        let mut input = Vec::new();
        for message in [
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "initialize",
                "params": {
                    "capabilities": {
                        "textDocument": {
                            "codeAction": {
                                "codeActionLiteralSupport": {
                                    "codeActionKind": {"valueSet": ["quickfix", "source.fixAll"]}
                                }
                            }
                        }
                    }
                }
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {"textDocument": {"uri": "file:///tmp/a.md", "text": "foo\n"}}
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 42,
                "method": "textDocument/codeAction",
                "params": {
                    "textDocument": {"uri": "file:///tmp/a.md"},
                    "range": {
                        "start": {"line": 0, "character": 0},
                        "end": {"line": 9, "character": 0}
                    }
                }
            }),
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "shutdown"}),
            serde_json::json!({"jsonrpc": "2.0", "method": "exit"}),
        ] {
            input.extend_from_slice(&tzlint_lsp::encode_frame(&message.to_string()));
        }
        input
    }

    #[test]
    fn plugin_lint_fix_lsp_dispatch_parity() {
        let wasm = make_plugin_wasm("acme/test", "no foo", "bar");
        let pin = crate::plugins::hex_digest(blake3::hash(&wasm).as_bytes());
        let source = "foo\n";
        let host = MockHost::new();
        host.put("a.md", source);
        host.put("c.json", &plugin_config(Some(&pin), ""));
        host.put_bytes("/work/rule.wasm", &wasm);

        // CLI lint: plugin runs through the shared dispatch with built-ins disabled.
        let mut lint_cli = lint_cli("a.md", OutputFormat::Json);
        lint_cli.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&lint_cli, &host);
        assert_eq!(status, ExitStatus::Findings, "err={err}");
        assert!(!err.contains("unknown rule"), "{err}");
        let cli_diags = cli_diagnostics_for_parity(&out);
        assert!(
            cli_diags
                .iter()
                .any(|(id, _, _, message)| id == "acme/test" && message == "no foo"),
            "{cli_diags:?}"
        );

        // CLI fix applies the plugin's fix.
        let mut fix_cli = cli(Command::Fix {
            paths: vec![PathBuf::from("a.md")],
            dry_run: false,
        });
        fix_cli.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&fix_cli, &host);
        assert_eq!(status, ExitStatus::Clean, "err={err}");
        assert_eq!(host.read("a.md").as_deref(), Some("bar\n"));

        // CLI lsp: publishDiagnostics and source.fixAll.tzlint match the CLI exactly.
        let mut lsp_cli = cli(Command::Lsp);
        lsp_cli.config = Some(PathBuf::from("c.json"));
        let (status, lsp_out, err) = run_capture_stdin(&lsp_cli, &host, &lsp_parity_input());
        assert_eq!(status, ExitStatus::Clean, "err={err}");
        let frames = lsp_frames(lsp_out.as_bytes());
        let published = frames
            .iter()
            .find(|frame| frame["method"] == "textDocument/publishDiagnostics")
            .expect("publishDiagnostics");
        let lsp_diags = lsp_diagnostics_for_parity(published);
        assert_eq!(lsp_diags, cli_diags, "CLI/LSP plugin diagnostics diverged");
        let action_response = frames
            .iter()
            .find(|frame| frame["id"] == serde_json::json!(42))
            .expect("codeAction response");
        let actions = action_response["result"].as_array().expect("actions array");
        let fix_all = actions
            .iter()
            .find(|action| action["kind"] == "source.fixAll.tzlint")
            .expect("source.fixAll.tzlint action");
        let edits = fix_all["edit"]["changes"]["file:///tmp/a.md"]
            .as_array()
            .expect("edits array");
        assert_eq!(apply_code_action_edits(source, edits), "bar\n");
    }

    #[test]
    fn plugin_receives_resolved_message_language_for_base_and_csv_column() {
        for (extra, expected) in [
            (r#""message-language": "en","#, "en"),
            (r#""language": "ko","#, "en"),
            (r#""language": "ja","#, "ja"),
            (r#""language": "en","#, "en"),
            ("", "ja"),
        ] {
            let wasm = make_locale_asserting_plugin_wasm("acme/locale", "locale ok", expected);
            let base_off = all_builtins_off_rules();
            let config_json = format!(
                r#"{{
                    "plugins": ["rule.wasm"],
                    {extra}
                    "rules": {{ {base_off}, "acme/locale": true }},
                    "formats": {{
                        "csv": {{
                            "header": true,
                            "columns": {{
                                "body": {{
                                    "parse-mode": "plain",
                                    "rules": {{ "acme/locale": true }}
                                }}
                            }}
                        }}
                    }}
                }}"#
            );
            let host = MockHost::new();
            host.put("a.md", "foo\n");
            host.put("data.csv", "id,body\n1,foo\n");
            host.put("c.json", &config_json);
            host.put_bytes("/work/rule.wasm", &wasm);

            for path in ["a.md", "data.csv"] {
                let mut lint = lint_cli(path, OutputFormat::Json);
                lint.config = Some(PathBuf::from("c.json"));
                let (status, out, err) = run_capture(&lint, &host);
                assert_eq!(
                    status,
                    ExitStatus::Findings,
                    "extra={extra} path={path} err={err} out={out}"
                );
                assert!(
                    out.contains("acme/locale"),
                    "extra={extra} path={path} out={out}"
                );
            }
        }
    }

    #[test]
    fn plugin_rules_off_disables_plugin_without_unknown_note() {
        let wasm = make_plugin_wasm("acme/test", "no foo", "bar");
        let host = MockHost::new();
        host.put("a.md", "foo\n");
        host.put("c.json", &plugin_config(None, r#""acme/test": false"#));
        host.put_bytes("/work/rule.wasm", &wasm);

        let mut lint_cli = lint_cli("a.md", OutputFormat::Text);
        lint_cli.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&lint_cli, &host);
        assert_eq!(status, ExitStatus::Clean, "out={out} err={err}");
        assert!(out.contains("0 issue(s) found"), "{out}");
        assert!(!err.contains("unknown rule"), "{err}");
    }

    #[test]
    fn plugin_disabled_at_top_level_runs_when_enabled_in_csv_column() {
        let wasm = make_plugin_wasm("acme/test", "no foo", "bar");
        let host = MockHost::new();
        let base_off = all_builtins_off_rules();
        let config_json = format!(
            r#"{{
                "plugins": ["rule.wasm"],
                "rules": {{ {base_off}, "acme/test": false }},
                "formats": {{
                    "csv": {{
                        "header": true,
                        "columns": {{
                            "body": {{
                                "parse-mode": "plain",
                                "rules": {{ "acme/test": true }}
                            }}
                        }}
                    }}
                }}
            }}"#
        );
        let source = "id,body\n1,foo\n";
        let diagnostics = assert_plugin_csv_lsp_matches_cli(
            &host,
            &wasm,
            &config_json,
            "file:///tmp/data.csv",
            source,
        );
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].0, "acme/test");
        assert_eq!(diagnostics[0].1, 2, "diagnostic should be a warning");
    }

    #[test]
    fn plugin_column_overlay_options_and_reset_match_between_cli_and_lsp() {
        let host = MockHost::new();
        let base_off = all_builtins_off_rules();
        let config_json = format!(
            r#"{{
                "plugins": ["rule.wasm"],
                "rules": {{ {base_off}, "conformance/no-forbidden-word": {{ "options": {{ "word": "TODO" }} }} }},
                "formats": {{
                    "csv": {{
                        "header": true,
                        "columns": {{
                            "title": {{
                                "parse-mode": "plain",
                                "rules": {{ "conformance/no-forbidden-word": true }}
                            }},
                            "body": {{
                                "parse-mode": "plain",
                                "rules": {{ "conformance/no-forbidden-word": {{ "options": {{ "word": "TODO" }} }} }}
                            }}
                        }}
                    }}
                }}
            }}"#
        );
        // `title` resets options to the default `FIXME` (so `TODO` does not fire); `body`
        // keeps the custom `word: TODO` option and fires on the second cell.
        let source = "title,body\nTODO,TODO\n";
        let diagnostics = assert_plugin_csv_lsp_matches_cli(
            &host,
            CONFORMANCE_WASM,
            &config_json,
            "file:///tmp/data.csv",
            source,
        );
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].0, "conformance/no-forbidden-word");
        assert_eq!(diagnostics[0].1, 2, "diagnostic should be a warning");
        assert_eq!(diagnostics[0].2, (1, 5, 1, 9));
    }

    #[test]
    fn plugin_column_overlay_disables_and_overrides_severity() {
        let wasm = make_plugin_wasm("acme/test", "no foo", "bar");
        let host = MockHost::new();
        let base_off = all_builtins_off_rules();
        let config_json = format!(
            r#"{{
                "plugins": ["rule.wasm"],
                "rules": {{ {base_off}, "acme/test": true }},
                "formats": {{
                    "csv": {{
                        "header": true,
                        "columns": {{
                            "title": {{
                                "parse-mode": "plain",
                                "rules": {{ "acme/test": false }}
                            }},
                            "body": {{
                                "parse-mode": "plain",
                                "rules": {{ "acme/test": {{ "severity": "error" }} }}
                            }}
                        }}
                    }}
                }}
            }}"#
        );
        let source = "title,body\nfoo,foo\n";
        let diagnostics = assert_plugin_csv_lsp_matches_cli(
            &host,
            &wasm,
            &config_json,
            "file:///tmp/data.csv",
            source,
        );
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].0, "acme/test");
        assert_eq!(
            diagnostics[0].1, 1,
            "column severity override should be error"
        );
    }

    fn assert_plugin_csv_lsp_matches_cli(
        host: &MockHost,
        wasm: &[u8],
        config_json: &str,
        uri: &str,
        source: &str,
    ) -> Vec<ParityDiagnostic> {
        host.put("data.csv", source);
        host.put("c.json", config_json);
        host.put_bytes("/work/rule.wasm", wasm);

        let mut lint_cli = lint_cli("data.csv", OutputFormat::Json);
        lint_cli.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&lint_cli, host);
        assert_eq!(status, ExitStatus::Findings, "err={err} out={out}");
        let cli_diags = cli_diagnostics_for_parity(&out);

        let mut lsp_cli = cli(Command::Lsp);
        lsp_cli.config = Some(PathBuf::from("c.json"));
        let mut input = Vec::new();
        for message in [
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "initialize",
                "params": {}
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {"textDocument": {"uri": uri, "text": source}}
            }),
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "shutdown"}),
            serde_json::json!({"jsonrpc": "2.0", "method": "exit"}),
        ] {
            input.extend_from_slice(&tzlint_lsp::encode_frame(&message.to_string()));
        }
        let (status, lsp_out, err) = run_capture_stdin(&lsp_cli, host, &input);
        assert_eq!(status, ExitStatus::Clean, "err={err}");
        let frames = lsp_frames(lsp_out.as_bytes());
        let published = frames
            .iter()
            .find(|frame| frame["method"] == "textDocument/publishDiagnostics")
            .expect("publishDiagnostics");
        let lsp_diags = lsp_diagnostics_for_parity(published);
        assert_eq!(
            lsp_diags, cli_diags,
            "CLI/LSP column plugin diagnostics diverged"
        );
        cli_diags
    }

    #[test]
    fn plugin_severity_override_applies_to_diagnostics() {
        let wasm = make_plugin_wasm("acme/test", "no foo", "bar");
        let host = MockHost::new();
        host.put("a.md", "foo\n");
        host.put(
            "c.json",
            &plugin_config(None, r#""acme/test": { "severity": "error" }"#),
        );
        host.put_bytes("/work/rule.wasm", &wasm);

        let mut lint_cli = lint_cli("a.md", OutputFormat::Json);
        lint_cli.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&lint_cli, &host);
        assert_eq!(status, ExitStatus::Findings, "err={err}");
        let diagnostics = cli_diagnostics_for_parity(&out);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].0, "acme/test");
        assert_eq!(diagnostics[0].1, 1, "severity should be error (1)");
    }

    #[test]
    fn plugin_pin_mismatch_fails_loudly() {
        let wasm = make_plugin_wasm("acme/test", "no foo", "bar");
        let host = MockHost::new();
        host.put("a.md", "foo\n");
        host.put(
            "c.json",
            &plugin_config(
                Some("0000000000000000000000000000000000000000000000000000000000000000"),
                "",
            ),
        );
        host.put_bytes("/work/rule.wasm", &wasm);

        let mut lint_cli = lint_cli("a.md", OutputFormat::Text);
        lint_cli.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&lint_cli, &host);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("pin mismatch"), "{err}");
    }

    #[test]
    fn plugin_cache_invalidates_when_wasm_changes_at_same_path() {
        let wasm_v1 = make_plugin_wasm("acme/test", "first", "bar");
        let wasm_v2 = make_plugin_wasm("acme/test", "second", "baz");
        let host = MockHost::new();
        host.put("a.md", "foo\n");
        host.put("c.json", &plugin_config(None, ""));
        host.put_bytes("/work/rule.wasm", &wasm_v1);

        let mut lint_cli = lint_cli("a.md", OutputFormat::Text);
        lint_cli.config = Some(PathBuf::from("c.json"));
        let (status, out, _err) = run_capture(&lint_cli, &host);
        assert_eq!(status, ExitStatus::Findings);
        assert!(out.contains("first"), "{out}");

        host.put_bytes("/work/rule.wasm", &wasm_v2);
        let (status, out, _err) = run_capture(&lint_cli, &host);
        assert_eq!(status, ExitStatus::Findings);
        assert!(out.contains("second"), "stale plugin cache hit: {out}");
        assert!(!out.contains("first"), "{out}");
    }

    fn lsp_frames_for_source(
        host: &MockHost,
        config_path: &str,
        uri: &str,
        source: &str,
    ) -> Vec<serde_json::Value> {
        let mut lsp_cli = cli(Command::Lsp);
        lsp_cli.config = Some(PathBuf::from(config_path));
        let mut input = Vec::new();
        for message in [
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "initialize",
                "params": {
                    "capabilities": {
                        "textDocument": {
                            "codeAction": {
                                "codeActionLiteralSupport": {
                                    "codeActionKind": {"valueSet": ["quickfix", "source.fixAll"]}
                                }
                            }
                        }
                    }
                }
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {"textDocument": {"uri": uri, "text": source}}
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 42,
                "method": "textDocument/codeAction",
                "params": {
                    "textDocument": {"uri": uri},
                    "range": {
                        "start": {"line": 0, "character": 0},
                        "end": {"line": 999, "character": 0}
                    }
                }
            }),
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "shutdown"}),
            serde_json::json!({"jsonrpc": "2.0", "method": "exit"}),
        ] {
            input.extend_from_slice(&tzlint_lsp::encode_frame(&message.to_string()));
        }
        let (status, out, err) = run_capture_stdin(&lsp_cli, host, &input);
        assert_eq!(status, ExitStatus::Clean, "err={err}");
        lsp_frames(out.as_bytes())
    }

    fn lsp_published_diagnostics(frames: &[serde_json::Value]) -> Vec<ParityDiagnostic> {
        let published = frames
            .iter()
            .find(|frame| frame["method"] == "textDocument/publishDiagnostics")
            .expect("publishDiagnostics");
        lsp_diagnostics_for_parity(published)
    }

    #[test]
    fn conformance_pack_default_run_only_fires_default_enabled_rules() {
        let host = MockHost::new();
        let source = "# Heading\n\nFIXME and !!!\n";
        host.put("a.md", source);
        let config = format!(
            r#"{{"plugins":["rule.wasm"],"rules":{{{}}}}}"#,
            all_builtins_off_rules()
        );
        host.put("c.json", &config);
        host.put_bytes("/work/rule.wasm", CONFORMANCE_WASM);

        let mut lint = lint_cli("a.md", OutputFormat::Json);
        lint.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&lint, &host);
        assert_eq!(status, ExitStatus::Findings, "err={err}");
        let cli_diags = cli_diagnostics_for_parity(&out);
        assert_eq!(cli_diags.len(), 1, "{cli_diags:?}");
        assert_eq!(cli_diags[0].0, "conformance/no-forbidden-word");
        assert_eq!(cli_diags[0].1, 2, "default severity is warning");
        assert_eq!(cli_diags[0].2, (2, 0, 2, 5));
        assert_eq!(cli_diags[0].3, "forbidden word `FIXME`; use `FIXED`");
        assert!(
            !cli_diags
                .iter()
                .any(|diagnostic| diagnostic.0 == "conformance/no-triple-bang"),
            "opt-in rule must stay off by default: {cli_diags:?}"
        );

        let frames = lsp_frames_for_source(&host, "c.json", "file:///tmp/a.md", source);
        assert_eq!(
            lsp_published_diagnostics(&frames),
            cli_diags,
            "CLI/LSP default multi-rule pack diagnostics diverged"
        );
    }

    #[test]
    fn conformance_pack_multi_rule_options_severity_fix_and_lsp_parity() {
        let host = MockHost::new();
        let source = "# Heading\n\nTODO FIXME !!!\n";
        host.put("a.md", source);
        let config = format!(
            r#"{{
                "plugins": ["rule.wasm"],
                "rules": {{
                    {},
                    "conformance/no-forbidden-word": {{ "severity": "error", "options": {{ "word": "TODO" }} }},
                    "conformance/no-triple-bang": true
                }}
            }}"#,
            all_builtins_off_rules()
        );
        host.put("c.json", &config);
        host.put_bytes("/work/rule.wasm", CONFORMANCE_WASM);

        let mut lint = lint_cli("a.md", OutputFormat::Json);
        lint.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&lint, &host);
        assert_eq!(status, ExitStatus::Findings, "err={err}");
        let cli_diags = cli_diagnostics_for_parity(&out);
        let expected = vec![
            (
                "conformance/no-forbidden-word".to_string(),
                1,
                (2, 0, 2, 4),
                "forbidden word `TODO`; use `FIXED`".to_string(),
            ),
            (
                "conformance/no-triple-bang".to_string(),
                2,
                (2, 11, 2, 14),
                "triple exclamation mark `!!!`; use `!`".to_string(),
            ),
        ];
        assert_eq!(cli_diags, expected);

        let expected_fixed = "# Heading\n\nFIXED FIXME !\n";
        let mut fix_cli = cli(Command::Fix {
            paths: vec![PathBuf::from("a.md")],
            dry_run: false,
        });
        fix_cli.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&fix_cli, &host);
        assert_eq!(status, ExitStatus::Clean, "err={err}");
        assert_eq!(host.read("a.md").as_deref(), Some(expected_fixed));

        let frames = lsp_frames_for_source(&host, "c.json", "file:///tmp/a.md", source);
        assert_eq!(
            lsp_published_diagnostics(&frames),
            cli_diags,
            "CLI/LSP multi-rule pack diagnostics diverged"
        );
        let action_response = frames
            .iter()
            .find(|frame| frame["id"] == serde_json::json!(42))
            .expect("codeAction response");
        let actions = action_response["result"]
            .as_array()
            .expect("codeAction result array");
        let quickfix_titles: Vec<&str> = actions
            .iter()
            .filter(|action| action["kind"] == "quickfix")
            .filter_map(|action| action["title"].as_str())
            .collect();
        assert_eq!(
            quickfix_titles,
            vec![
                "Fix conformance/no-forbidden-word",
                "Fix conformance/no-triple-bang"
            ]
        );
        let mut combined_quickfix_edits = Vec::new();
        for action in actions.iter().filter(|action| action["kind"] == "quickfix") {
            combined_quickfix_edits.extend(
                action["edit"]["changes"]["file:///tmp/a.md"]
                    .as_array()
                    .expect("quickfix edits")
                    .iter()
                    .cloned(),
            );
        }
        assert_eq!(
            apply_code_action_edits(source, &combined_quickfix_edits),
            expected_fixed,
            "LSP quickfixes must match CLI fix"
        );
        let fix_all = actions
            .iter()
            .find(|action| action["kind"] == "source.fixAll.tzlint")
            .expect("source.fixAll.tzlint action");
        let fix_all_edits = fix_all["edit"]["changes"]["file:///tmp/a.md"]
            .as_array()
            .expect("fixAll edits");
        assert_eq!(
            apply_code_action_edits(source, fix_all_edits),
            expected_fixed
        );
    }

    #[test]
    fn conformance_pack_csv_column_overlays_match_cli_and_lsp() {
        let host = MockHost::new();
        let source = "title,body\n!!!,TODO FIXME\n";
        host.put("data.csv", source);
        let config = format!(
            r#"{{
                "plugins": ["rule.wasm"],
                "rules": {{
                    {},
                    "conformance/no-forbidden-word": false,
                    "conformance/no-triple-bang": false
                }},
                "formats": {{
                    "csv": {{
                        "header": true,
                        "columns": {{
                            "title": {{
                                "parse-mode": "plain",
                                "rules": {{ "conformance/no-triple-bang": true }}
                            }},
                            "body": {{
                                "parse-mode": "plain",
                                "rules": {{
                                    "conformance/no-forbidden-word": {{
                                        "severity": "error",
                                        "options": {{ "word": "TODO" }}
                                    }}
                                }}
                            }}
                        }}
                    }}
                }}
            }}"#,
            all_builtins_off_rules()
        );
        host.put("c.json", &config);
        host.put_bytes("/work/rule.wasm", CONFORMANCE_WASM);

        let mut lint = lint_cli("data.csv", OutputFormat::Json);
        lint.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&lint, &host);
        assert_eq!(status, ExitStatus::Findings, "err={err}");
        let cli_diags = cli_diagnostics_for_parity(&out);
        let expected = vec![
            (
                "conformance/no-triple-bang".to_string(),
                2,
                (1, 0, 1, 3),
                "triple exclamation mark `!!!`; use `!`".to_string(),
            ),
            (
                "conformance/no-forbidden-word".to_string(),
                1,
                (1, 4, 1, 8),
                "forbidden word `TODO`; use `FIXED`".to_string(),
            ),
        ];
        assert_eq!(cli_diags, expected);

        let expected_fixed = "title,body\n!,FIXED FIXME\n";
        let mut fix_cli = cli(Command::Fix {
            paths: vec![PathBuf::from("data.csv")],
            dry_run: false,
        });
        fix_cli.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&fix_cli, &host);
        assert_eq!(status, ExitStatus::Clean, "err={err}");
        assert_eq!(host.read("data.csv").as_deref(), Some(expected_fixed));

        let frames = lsp_frames_for_source(&host, "c.json", "file:///tmp/data.csv", source);
        assert_eq!(
            lsp_published_diagnostics(&frames),
            cli_diags,
            "CLI/LSP CSV column plugin diagnostics diverged"
        );
        let action_response = frames
            .iter()
            .find(|frame| frame["id"] == serde_json::json!(42))
            .expect("codeAction response");
        let actions = action_response["result"]
            .as_array()
            .expect("codeAction result array");
        let fix_all = actions
            .iter()
            .find(|action| action["kind"] == "source.fixAll.tzlint")
            .expect("source.fixAll.tzlint action");
        let edits = fix_all["edit"]["changes"]["file:///tmp/data.csv"]
            .as_array()
            .expect("fixAll edits");
        assert_eq!(apply_code_action_edits(source, edits), expected_fixed);
    }

    #[test]
    fn rules_list_includes_configured_plugin_rules_text_and_json() {
        let host = MockHost::new();
        let base_off = all_builtins_off_rules();
        host.put(
            "c.json",
            &format!(
                r#"{{
                    "plugins": ["rule.wasm"],
                    "rules": {{
                        {base_off},
                        "conformance/no-forbidden-word": {{ "severity": "error", "options": {{ "word": "TODO" }} }},
                        "conformance/no-triple-bang": false
                    }}
                }}"#
            ),
        );
        host.put_bytes("/work/rule.wasm", CONFORMANCE_WASM);

        let mut text_cli = rules_list_cli(RuleListFormat::Text);
        text_cli.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&text_cli, &host);
        assert_eq!(status, ExitStatus::Clean, "{err}");
        assert!(
            out.lines().any(|line| {
                line.contains("conformance/no-forbidden-word")
                    && line.contains("on")
                    && line.contains("error")
            }),
            "{out}"
        );
        assert!(
            out.lines().any(|line| {
                line.contains("conformance/no-triple-bang")
                    && line.contains("off")
                    && line.contains("warning")
            }),
            "{out}"
        );
        assert!(
            out.contains(&format!(
                "{} built-in rule(s), 2 plugin rule(s), 1 enabled",
                tzlint_rules::RULE_IDS.len()
            )),
            "{out}"
        );

        let mut json_cli = rules_list_cli(RuleListFormat::Json);
        json_cli.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&json_cli, &host);
        assert_eq!(status, ExitStatus::Clean, "{err}");
        let value: serde_json::Value = serde_json::from_str(&out).unwrap();
        let rules = value.as_array().unwrap();
        assert_eq!(rules.len(), tzlint_rules::RULE_IDS.len() + 2);
        let forbidden = rules
            .iter()
            .find(|rule| rule["id"] == "conformance/no-forbidden-word")
            .expect("plugin rule in JSON list");
        assert_eq!(forbidden["enabled"], true);
        assert_eq!(forbidden["severity"], "error");
        let triple = rules
            .iter()
            .find(|rule| rule["id"] == "conformance/no-triple-bang")
            .expect("opt-in plugin rule in JSON list");
        assert_eq!(triple["enabled"], false);
        assert_eq!(triple["severity"], "warning");
    }

    #[test]
    fn rules_explain_shows_plugin_metadata_status_severity_and_options() {
        let host = MockHost::new();
        let base_off = all_builtins_off_rules();
        host.put(
            "c.json",
            &format!(
                r#"{{
                    "plugins": ["rule.wasm"],
                    "rules": {{
                        {base_off},
                        "conformance/no-forbidden-word": {{ "severity": "error", "options": {{ "word": "TODO" }} }}
                    }}
                }}"#
            ),
        );
        host.put_bytes("/work/rule.wasm", CONFORMANCE_WASM);

        let mut explain_on = rules_explain_cli("conformance/no-forbidden-word");
        explain_on.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&explain_on, &host);
        assert_eq!(status, ExitStatus::Clean, "{err}");
        assert!(
            out.contains("rule:     conformance/no-forbidden-word"),
            "{out}"
        );
        assert!(out.contains("source:   plugin (v0.1.0)"), "{out}");
        assert!(
            out.contains("summary:  Reports `FIXME` occurrences with a `FIXED` replacement."),
            "{out}"
        );
        assert!(out.contains("status:   enabled"), "{out}");
        assert!(
            out.contains("severity: error (overridden by config)"),
            "{out}"
        );
        assert!(
            out.contains("options:  {\"word\":\"TODO\"} (from config)"),
            "{out}"
        );

        let mut explain_default_off = rules_explain_cli("conformance/no-triple-bang");
        explain_default_off.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&explain_default_off, &host);
        assert_eq!(status, ExitStatus::Clean, "{err}");
        assert!(
            out.contains("rule:     conformance/no-triple-bang"),
            "{out}"
        );
        assert!(out.contains("source:   plugin (v0.1.0)"), "{out}");
        assert!(
            out.contains("summary:  Reports `!!!` occurrences with a `!` replacement."),
            "{out}"
        );
        assert!(out.contains("status:   disabled (default off)"), "{out}");
        assert!(out.contains("severity: warning (default)"), "{out}");
        assert!(out.contains("options:  (defaults)"), "{out}");

        host.put(
            "c.json",
            &format!(
                r#"{{
                    "plugins": ["rule.wasm"],
                    "rules": {{ {base_off}, "conformance/no-triple-bang": false }}
                }}"#
            ),
        );
        let (status, out, err) = run_capture(&explain_default_off, &host);
        assert_eq!(status, ExitStatus::Clean, "{err}");
        assert!(out.contains("status:   disabled (by config)"), "{out}");
    }

    #[test]
    fn plugin_load_rejects_builtin_collision_and_duplicate_rule_ids() {
        let host = MockHost::new();
        host.put("a.md", "foo\n");
        let collision = make_plugin_wasm("max-ten", "no foo", "bar");
        host.put("c.json", &plugin_config(None, ""));
        host.put_bytes("/work/rule.wasm", &collision);
        let mut lint = lint_cli("a.md", OutputFormat::Text);
        lint.config = Some(PathBuf::from("c.json"));
        let (status, _out, err) = run_capture(&lint, &host);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("collides with a built-in rule"), "{err}");

        let plugin = make_plugin_wasm("acme/test", "no foo", "bar");
        host.put(
            "c.json",
            r#"{"plugins":["rule.wasm","rule.wasm"],"rules":{}}"#,
        );
        host.put_bytes("/work/rule.wasm", &plugin);
        let (status, _out, err) = run_capture(&lint, &host);
        assert_eq!(status, ExitStatus::Error);
        assert!(err.contains("duplicate plugin rule id"), "{err}");
    }

    fn assert_markdown_lsp_matches_cli() {
        let config_json =
            r#"{ "language": "ja", "rules": { "ja-no-space-between-full-width": true } }"#;
        let text = "# 見出し 😀\n\nこれは ダメです。ﾊﾛｰ\n";
        let host = MockHost::new();
        host.put("a.md", text);
        host.put("c.json", config_json);
        let mut cli = lint_cli("a.md", OutputFormat::Json);
        cli.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&cli, &host);
        assert_eq!(status, ExitStatus::Findings, "err={err}");
        let cli_diags = cli_diagnostics_for_parity(&out);
        assert!(
            !cli_diags.is_empty(),
            "fixture must produce diagnostics: {out}"
        );

        let config = Config::parse(config_json, ConfigFormat::Json).unwrap();
        let mut server = tzlint_lsp::LspServer::new(config.clone(), None);
        lsp_message(
            &mut server,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "initialize",
                "params": {
                    "capabilities": {
                        "textDocument": {
                            "codeAction": {
                                "codeActionLiteralSupport": {
                                    "codeActionKind": {
                                        "valueSet": ["quickfix", "source.fixAll"]
                                    }
                                }
                            }
                        }
                    }
                }
            }),
        );
        let published = lsp_open_and_publish(&mut server, "file:///tmp/a.md", text);
        let lsp_diags = lsp_diagnostics_for_parity(&published);
        assert_eq!(lsp_diags, cli_diags, "CLI/LSP diagnostics diverged");

        // source.fixAll.tzlint must match tzlint_core::fix with the same plan.
        let fixed_by_lsp = fix_all_result(&mut server, "file:///tmp/a.md", text);
        let expected = tzlint_core::fix(
            Some("md"),
            text,
            &Registry::with_builtins(),
            &processor_config_for(&config, Some("md")),
            &region_rules_for(&config, Some("md")),
            None,
        );
        assert_eq!(fixed_by_lsp, expected);
        assert_ne!(fixed_by_lsp, text, "fixture must be fixable");
    }

    fn assert_csv_lsp_matches_cli() {
        let config_json = r#"{ "language": "ja", "rules": { "no-hankaku-kana": false, "first-line-h1": false, "single-trailing-newline": false }, "formats": { "csv": { "header": true, "columns": { "body": { "parse-mode": "plain", "rules": { "no-todo": true, "ja-no-space-between-full-width": true } } } } } }"#;
        let text = "id,body\n1,TODO fix これは ダメ\n2,ok\n";
        let host = MockHost::new();
        host.put("data.csv", text);
        host.put("c.json", config_json);
        let mut cli = lint_cli("data.csv", OutputFormat::Json);
        cli.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&cli, &host);
        assert_eq!(status, ExitStatus::Findings, "err={err}");
        let cli_diags = cli_diagnostics_for_parity(&out);
        assert!(
            !cli_diags.is_empty(),
            "fixture must produce diagnostics: {out}"
        );

        let config = Config::parse(config_json, ConfigFormat::Json).unwrap();
        let mut server = tzlint_lsp::LspServer::new(config.clone(), None);
        lsp_message(
            &mut server,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "initialize",
                "params": {
                    "capabilities": {
                        "textDocument": {
                            "codeAction": {
                                "codeActionLiteralSupport": {
                                    "codeActionKind": {
                                        "valueSet": ["quickfix", "source.fixAll"]
                                    }
                                }
                            }
                        }
                    }
                }
            }),
        );
        let published = lsp_open_and_publish(&mut server, "file:///tmp/data.csv", text);
        let lsp_diags = lsp_diagnostics_for_parity(&published);
        assert_eq!(lsp_diags, cli_diags, "CLI/LSP CSV diagnostics diverged");

        let fixed_by_lsp = fix_all_result(&mut server, "file:///tmp/data.csv", text);
        let expected = tzlint_core::fix(
            Some("csv"),
            text,
            &Registry::with_builtins(),
            &processor_config_for(&config, Some("csv")),
            &region_rules_for(&config, Some("csv")),
            None,
        );
        assert_eq!(fixed_by_lsp, expected);
    }

    #[test]
    fn prh_alias_and_message_language_en_match_cli_and_lsp() {
        let config_json = r#"{
            "default-rules": false,
            "language": "ja",
            "message-language": "en",
            "rules": {
                "prh": {
                    "options": {
                        "terms": [{ "expected": "JavaScript", "patterns": ["Javascript"] }]
                    }
                },
                "no-exclamation-question-mark": true,
                "no-mixed-zenkaku-hankaku-alphabet": true
            }
        }"#;
        let text = "# 見出し\n\nJavascript! AＢC\n";
        let host = MockHost::new();
        host.put("a.md", text);
        host.put("c.json", config_json);
        let mut cli = lint_cli("a.md", OutputFormat::Json);
        cli.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&cli, &host);
        assert_eq!(status, ExitStatus::Findings, "err={err}");
        let cli_diags = cli_diagnostics_for_parity(&out);
        assert!(
            cli_diags.iter().any(|(id, .., message)| {
                id == "prh"
                    && message == "Terminology: use \"JavaScript\" instead of \"Javascript\"."
            }),
            "{cli_diags:?}"
        );

        let config = Config::parse(config_json, ConfigFormat::Json).unwrap();
        let mut server = tzlint_lsp::LspServer::new(config, None);
        lsp_message(
            &mut server,
            serde_json::json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}),
        );
        let published = lsp_open_and_publish(&mut server, "file:///tmp/a.md", text);
        let lsp_diags = lsp_diagnostics_for_parity(&published);
        assert_eq!(
            lsp_diags, cli_diags,
            "CLI/LSP prh+locale diagnostics diverged"
        );
    }

    #[test]
    fn prh_column_overlay_locale_matches_cli_and_lsp() {
        let config_json = r#"{
            "default-rules": false,
            "language": "en",
            "formats": {
                "csv": {
                    "header": true,
                    "columns": {
                        "body": {
                            "parse-mode": "plain",
                            "rules": {
                                "prh": {
                                    "options": {
                                        "terms": [{ "expected": "JavaScript", "patterns": ["Javascript"] }]
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }"#;
        let text = "id,body\n1,Use Javascript\n";
        let host = MockHost::new();
        host.put("data.csv", text);
        host.put("c.json", config_json);
        let mut cli = lint_cli("data.csv", OutputFormat::Json);
        cli.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&cli, &host);
        assert_eq!(status, ExitStatus::Findings, "err={err}");
        let cli_diags = cli_diagnostics_for_parity(&out);
        assert!(
            cli_diags.iter().any(|(id, .., message)| {
                id == "prh"
                    && message == "Terminology: use \"JavaScript\" instead of \"Javascript\"."
            }),
            "{cli_diags:?}"
        );

        let config = Config::parse(config_json, ConfigFormat::Json).unwrap();
        let mut server = tzlint_lsp::LspServer::new(config, None);
        lsp_message(
            &mut server,
            serde_json::json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}),
        );
        let published = lsp_open_and_publish(&mut server, "file:///tmp/data.csv", text);
        let lsp_diags = lsp_diagnostics_for_parity(&published);
        assert_eq!(lsp_diags, cli_diags, "CLI/LSP CSV overlay locale diverged");
    }

    #[test]
    fn lsp_matches_cli_diagnostics_and_fix_with_default_rules_false() {
        let config_json = r#"{
            "default-rules": false,
            "language": "ja",
            "rules": { "ja-no-space-between-full-width": true }
        }"#;
        let text = "これは ダメです。\n";
        let host = MockHost::new();
        host.put("a.md", text);
        host.put("c.json", config_json);
        let mut cli = lint_cli("a.md", OutputFormat::Json);
        cli.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&cli, &host);
        assert_eq!(status, ExitStatus::Findings, "err={err}");
        let cli_diags = cli_diagnostics_for_parity(&out);
        assert!(
            !cli_diags.is_empty(),
            "fixture must produce diagnostics: {out}"
        );
        assert!(
            cli_diags
                .iter()
                .all(|(id, ..)| id == "ja-no-space-between-full-width"),
            "opt-in mode must run only the enabled rule: {cli_diags:?}"
        );

        let config = Config::parse(config_json, ConfigFormat::Json).unwrap();
        let mut server = tzlint_lsp::LspServer::new(config.clone(), None);
        lsp_message(
            &mut server,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "initialize",
                "params": {
                    "capabilities": {
                        "textDocument": {
                            "codeAction": {
                                "codeActionLiteralSupport": {
                                    "codeActionKind": {
                                        "valueSet": ["quickfix", "source.fixAll"]
                                    }
                                }
                            }
                        }
                    }
                }
            }),
        );
        let published = lsp_open_and_publish(&mut server, "file:///tmp/a.md", text);
        let lsp_diags = lsp_diagnostics_for_parity(&published);
        assert_eq!(lsp_diags, cli_diags, "CLI/LSP opt-in diagnostics diverged");

        let fixed_by_lsp = fix_all_result(&mut server, "file:///tmp/a.md", text);
        let expected = tzlint_core::fix(
            Some("md"),
            text,
            &Registry::with_builtins(),
            &processor_config_for(&config, Some("md")),
            &region_rules_for(&config, Some("md")),
            None,
        );
        assert_eq!(fixed_by_lsp, expected);
    }

    #[test]
    fn lsp_matches_cli_diagnostics_and_fix_for_markdown_fixture() {
        assert_markdown_lsp_matches_cli();
    }

    #[test]
    fn lsp_matches_cli_diagnostics_and_fix_for_csv_fixture() {
        assert_csv_lsp_matches_cli();
    }

    #[test]
    fn lsp_command_runs_protocol_over_injected_streams() {
        // Drives `tzlint lsp` through the injected stdio streams: config discovery applies
        // (JA scoping makes `no-hankaku-kana` fire), the server emits a publishDiagnostics
        // notification, and a clean shutdown/exit exits Clean (0).
        let host = ja_host("a.md", "# 見出し\n\nﾊﾛｰ\n");
        let mut input = Vec::new();
        input.extend_from_slice(&tzlint_lsp::encode_frame(
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {}
            })
            .to_string(),
        ));
        input.extend_from_slice(&tzlint_lsp::encode_frame(
            &serde_json::json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": "file:///work/a.md",
                        "text": "# 見出し\n\nﾊﾛｰ\n"
                    }
                }
            })
            .to_string(),
        ));
        input.extend_from_slice(&tzlint_lsp::encode_frame(
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "shutdown"
            })
            .to_string(),
        ));
        input.extend_from_slice(&tzlint_lsp::encode_frame(
            &serde_json::json!({"jsonrpc": "2.0", "method": "exit"}).to_string(),
        ));
        let (status, out, _err) = run_capture_stdin(&cli(Command::Lsp), &host, &input);
        assert_eq!(status, ExitStatus::Clean);
        assert!(out.contains("textDocument/publishDiagnostics"), "{out}");
        assert!(out.contains("no-hankaku-kana"), "{out}");
    }

    #[test]
    fn cli_and_lsp_match_with_diagnostic_filters() {
        let config_json = r#"{
            "default-rules": false,
            "language": "ja",
            "rules": { "ja-no-space-between-full-width": true },
            "filters": {
                "comments": true,
                "node-types": ["blockquote"],
                "allowlist": ["SKIPこれは "]
            }
        }"#;
        let line = "これは ダメです。";
        let text = format!(
            "# 見出し\n\n{line}\n\n> {line}\n\n<!-- tzlint-disable-next-line ja-no-space-between-full-width -->\n{line}\n\nSKIP{line}\n\n{line}\n"
        );
        let host = MockHost::new();
        host.put("a.md", &text);
        host.put("c.json", config_json);
        let mut cli = lint_cli("a.md", OutputFormat::Json);
        cli.config = Some(PathBuf::from("c.json"));
        let (status, out, err) = run_capture(&cli, &host);
        assert_eq!(status, ExitStatus::Findings, "err={err}");
        let cli_diags = cli_diagnostics_for_parity(&out);
        assert_eq!(
            cli_diags.len(),
            2,
            "filters should suppress 3 diagnostics: {out}"
        );
        assert!(
            cli_diags
                .iter()
                .all(|(id, ..)| id == "ja-no-space-between-full-width")
        );

        let config = Config::parse(config_json, ConfigFormat::Json).unwrap();
        let mut server = tzlint_lsp::LspServer::new(config.clone(), None);
        lsp_message(
            &mut server,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "initialize",
                "params": {
                    "capabilities": {
                        "textDocument": {
                            "codeAction": {
                                "codeActionLiteralSupport": {
                                    "codeActionKind": {
                                        "valueSet": ["quickfix", "source.fixAll"]
                                    }
                                }
                            }
                        }
                    }
                }
            }),
        );
        let published = lsp_open_and_publish(&mut server, "file:///tmp/a.md", &text);
        let lsp_diags = lsp_diagnostics_for_parity(&published);
        assert_eq!(
            lsp_diags, cli_diags,
            "CLI/LSP filtered diagnostics diverged"
        );

        let fixed_by_lsp = fix_all_result(&mut server, "file:///tmp/a.md", &text);
        let expected = tzlint_core::fix(
            Some("md"),
            &text,
            &Registry::with_builtins(),
            &processor_config_for(&config, Some("md")),
            &region_rules_for(&config, Some("md")),
            None,
        );
        assert_eq!(fixed_by_lsp, expected);
        let expected_fixed = format!(
            "# 見出し\n\nこれはダメです。\n\n> {line}\n\n<!-- tzlint-disable-next-line ja-no-space-between-full-width -->\n{line}\n\nSKIP{line}\n\nこれはダメです。\n"
        );
        assert_eq!(fixed_by_lsp, expected_fixed);
    }
}
