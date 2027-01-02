//! WebAssembly bindings for TsuzuLint.
//!
//! The default artifact bundles the morphology backend (the language-neutral Japanese morphology
//! engine, enabled via this crate's default feature that forwards to the `tzlint` facade's
//! `morphology` feature), so morphology rules
//! (e.g. `no-doubled-joshi`) fire with the same analysis as the native CLI once a dictionary is
//! registered. The embedder loads a hash-pinned, compressed dictionary from JS via
//! `registerDictionary`; until one is registered, morphology-dependent rules stay inert.
//!
//! `--no-default-features` still produces a tokenizer-free build for embedders whose languages
//! need no morphological analysis (`register_dictionary` is omitted from that build).
//!
//! The pure-Rust [`tzlint::Linter`] core lives in the `tzlint` facade crate and is unit-tested on
//! native there; this crate is the JS-facing wrapper plus pure helpers that are unit-tested on
//! native and exported through `#[wasm_bindgen]` on `wasm32`. The dictionary fetch and its caching
//! (IndexedDB/OPFS) live on the JS side — wasm only verifies the pin and decompresses the bytes it
//! is handed (reusing the same container/pin pipeline as the CLI).
//!
//! In addition to the dictionary loader, the crate exposes:
//! - [`parse_dictionary_json`] / `parseDictionary` for parsing an in-memory dictionary string
//!   without filesystem I/O,
//! - [`lint_detailed_json`] / `lintDetailed` for diagnostics carrying 1-based UTF-16 line/column
//!   positions and fixes,
//! - [`CallbackPlugin`] / `registerPlugin` for running a browser or Node `.wasm` plugin through a
//!   JS callback, using the same checked `tzlint_abi` boundary as the native host.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use serde::Serialize;
use tzlint_abi::wire::{ArchivedWireApplicability, ArchivedWireSeverity};
use tzlint_abi::{
    AST_CORE_MAJOR, AST_CORE_MINOR, ActiveRuleConfig, AlignedVec, ArchivedWireRuleMeta,
    IFACE_AST_CORE, IFACE_LOCALE, IFACE_MORPHOLOGY, IFACE_RUN_CONFIG, InterfaceDirView,
    InterfaceDirectoryBuilder, LOCALE_MAJOR, LOCALE_MINOR, LocaleV1, MORPHOLOGY_MAJOR,
    MORPHOLOGY_MINOR, RUN_CONFIG_MAJOR, RUN_CONFIG_MINOR, RunConfigV1, WireSeverity,
    read_untrusted_ast, to_archive_locale, to_archive_run_config,
};
use tzlint_ast::Span;
use tzlint_core::{
    PluginRule, PluginRuleConfig, TermEntry, YamlDictionaryKind, detect_yaml_dictionary_kind,
    is_json_term_dictionary, parse_pattern_rules, parse_prh, parse_proofdict,
    parse_term_dictionary, prh_to_term_dictionary,
};
use tzlint_pdk::{Diagnostic, Fix, RuleId, RuleMeta, Severity};

pub use tzlint::Linter;

/// Maximum accepted plugin metadata directory size (1 MiB), mirroring the native host's guard.
const MAX_PLUGIN_META_BYTES: usize = 1024 * 1024;
/// Maximum accepted plugin response size (16 MiB), mirroring the native host's guard.
const MAX_PLUGIN_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// The plugin ABI version this build speaks.
#[must_use]
pub fn abi_version() -> u32 {
    tzlint_abi::ABI_VERSION
}

/// The built-in default morphology dictionary download URL for `lang`, if one exists.
///
/// Browser/Node embedders use this with
/// [`default_dictionary_pin`] to fetch and cache the dictionary, then pass the verified bytes to
/// `registerDictionary(lang, compressedBytes, pinHex)`.
pub fn default_dictionary_url(lang: &str) -> Option<String> {
    tzlint::default_dictionary(lang).map(|dict| dict.url.to_string())
}

/// The BLAKE3 pin (64 lowercase hex characters) for the built-in default dictionary of `lang`, if
/// one exists.
pub fn default_dictionary_pin(lang: &str) -> Option<String> {
    tzlint::default_dictionary(lang).map(|dict| dict.pin_hex.to_string())
}

/// Serialized shape returned by [`parse_dictionary_json`]: the parsed terms and their imports.
#[derive(Serialize)]
struct DictionaryJson<'a> {
    terms: &'a [TermEntry],
    imports: &'a [String],
}

/// Parse an in-memory terminology dictionary string without filesystem I/O, auto-detecting its
/// format from `filename` and the parsed YAML/JSON structure (matching the CLI loader).
///
/// - `.json` / `.jsonc` (case-insensitive) parse as the extended term dictionary when the text
///   declares it (preserving validation errors), otherwise as Proofdict.
/// - `*.prh.yml` / `*.prh.yaml` (case-insensitive) parse as legacy `prh` dictionaries.
/// - Everything else is classified as YAML via [`detect_yaml_dictionary_kind`]: extended term
///   dictionary, legacy `prh`, Proofdict, or SmartHR `pattern-rules`.
///
/// Returns a JSON object `{ "terms": [...], "imports": [...] }` whose `terms` array is directly
/// usable as the `prh`/`ja-prh` rule's `options.terms`.
///
/// # Errors
///
/// Returns the parser's message when the text is malformed or fails dictionary validation.
pub fn parse_dictionary_json(text: &str, filename: &str) -> Result<String, String> {
    let path = Path::new(filename);
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    let dictionary = if matches!(extension.as_deref(), Some("json" | "jsonc")) {
        if is_json_term_dictionary(text) {
            parse_term_dictionary(text, true).map_err(|error| error.to_string())?
        } else {
            parse_proofdict(text, true).map_err(|error| error.to_string())?
        }
    } else {
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if name.ends_with(".prh.yml") || name.ends_with(".prh.yaml") {
            let prh = parse_prh(text).map_err(|error| error.to_string())?;
            prh_to_term_dictionary(&prh)
        } else {
            match detect_yaml_dictionary_kind(text) {
                YamlDictionaryKind::TermDictionary => {
                    parse_term_dictionary(text, false).map_err(|error| error.to_string())?
                }
                YamlDictionaryKind::Prh => {
                    let prh = parse_prh(text).map_err(|error| error.to_string())?;
                    prh_to_term_dictionary(&prh)
                }
                YamlDictionaryKind::Proofdict => {
                    parse_proofdict(text, false).map_err(|error| error.to_string())?
                }
                YamlDictionaryKind::PatternRules => {
                    parse_pattern_rules(text).map_err(|error| error.to_string())?
                }
            }
        }
    };
    let payload = DictionaryJson {
        terms: &dictionary.terms,
        imports: &dictionary.imports,
    };
    serde_json::to_string(&payload).map_err(|error| error.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DetailedFix {
    start: u32,
    end: u32,
    replacement: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DetailedDiagnostic {
    rule_id: String,
    severity: &'static str,
    message: String,
    start: u32,
    end: u32,
    line: u32,
    column: u32,
    end_line: u32,
    end_column: u32,
    fixes: Vec<DetailedFix>,
}

fn severity_str(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
        Severity::Hint => "hint",
    }
}

/// Line index using the same newline set as editors: `\n`, `\r\n`, and lone `\r`.
///
/// Tracks each line's content end (excluding its terminator) so offsets landing inside a line
/// terminator clamp to the end of that line's content, matching LSP position mapping.
struct Utf16LineIndex {
    line_starts: Vec<usize>,
    line_ends: Vec<usize>,
}

impl Utf16LineIndex {
    fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut line_starts = Vec::new();
        let mut line_ends = Vec::new();
        line_starts.push(0usize);
        let mut index = 0usize;
        while let Some(&byte) = bytes.get(index) {
            match byte {
                b'\r' => {
                    line_ends.push(index);
                    let next = bytes.get(index.saturating_add(1)).copied();
                    let step = if next == Some(b'\n') { 2 } else { 1 };
                    index = index.saturating_add(step);
                    line_starts.push(index);
                }
                b'\n' => {
                    line_ends.push(index);
                    index = index.saturating_add(1);
                    line_starts.push(index);
                }
                _ => index = index.saturating_add(1),
            }
        }
        line_ends.push(bytes.len());
        Self {
            line_starts,
            line_ends,
        }
    }

    /// Floor `offset` to a UTF-8 char boundary, then clamp it to its line's content end.
    fn clamp_offset(&self, text: &str, offset: u32) -> usize {
        let mut end = (offset as usize).min(text.len());
        while end > 0 && !text.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        let line_idx = self
            .line_starts
            .partition_point(|&start| start <= end)
            .saturating_sub(1);
        let line_end = self
            .line_ends
            .get(line_idx)
            .copied()
            .unwrap_or(text.len())
            .min(text.len());
        end.min(line_end)
    }

    fn line_number(line_idx: usize) -> u32 {
        u32::try_from(line_idx.saturating_add(1)).unwrap_or(u32::MAX)
    }

    /// Map an absolute byte offset to a 1-based `(line, UTF-16 column)`.
    ///
    /// Out-of-range offsets clamp to the end of the text, offsets inside a multibyte UTF-8
    /// character floor to its start, and offsets inside a line terminator clamp to that line's
    /// content end. Never panics.
    #[cfg(test)]
    fn position(&self, text: &str, offset: u32) -> (u32, u32) {
        let end = self.clamp_offset(text, offset);
        let line_idx = self
            .line_starts
            .partition_point(|&start| start <= end)
            .saturating_sub(1);
        let line_start = self
            .line_starts
            .get(line_idx)
            .copied()
            .unwrap_or(0)
            .min(end);
        let units = text
            .get(line_start..end)
            .map_or(0usize, |slice| slice.encode_utf16().count());
        let line = Self::line_number(line_idx);
        let column = u32::try_from(units).unwrap_or(u32::MAX).saturating_add(1);
        (line, column)
    }

    /// Batch-map absolute byte offsets to 1-based `(line, UTF-16 column)` in
    /// `O(text.len() + D log D)` time and `O(D)` memory.
    ///
    /// Every offset is clamped to a UTF-8 boundary and its line's content end first, sorted by
    /// byte offset, then resolved in a single sweep over each line, accumulating UTF-16 code
    /// units once instead of rescanning from the line start per query.
    fn positions(&self, text: &str, offsets: &[u32]) -> Vec<(u32, u32)> {
        if offsets.is_empty() {
            return Vec::new();
        }
        let mut queries: Vec<(usize, usize)> = offsets
            .iter()
            .enumerate()
            .map(|(slot, &offset)| (self.clamp_offset(text, offset), slot))
            .collect();
        queries.sort_unstable_by_key(|&(byte, slot)| (byte, slot));
        let mut result = vec![(1u32, 1u32); offsets.len()];
        let mut qi = 0usize;
        for (line_idx, &line_start) in self.line_starts.iter().enumerate() {
            let line_end = self
                .line_ends
                .get(line_idx)
                .copied()
                .unwrap_or(text.len())
                .min(text.len());
            let mut byte_pos = line_start;
            let mut units = 0usize;
            while let Some(&(target, slot)) = queries.get(qi) {
                if target > line_end {
                    break;
                }
                if target > byte_pos {
                    if let Some(slice) = text.get(byte_pos..target) {
                        units = units.saturating_add(slice.encode_utf16().count());
                    }
                    byte_pos = target;
                }
                let line = Self::line_number(line_idx);
                let column = u32::try_from(units).unwrap_or(u32::MAX).saturating_add(1);
                if let Some(entry) = result.get_mut(slot) {
                    *entry = (line, column);
                }
                qi = qi.saturating_add(1);
            }
            if qi == queries.len() {
                break;
            }
        }
        result
    }
}

/// Lint `text` and return a JSON array of detailed diagnostics.
///
/// Each entry has `{ ruleId, severity, message, start, end, line, column, endLine, endColumn,
/// fixes }` where `start`/`end` are absolute byte offsets and the 1-based `line`/`column` fields
/// count columns in UTF-16 code units (emoji and other astral characters count as 2), matching
/// JS editors and `<textarea>` indexing.
///
/// # Errors
///
/// Returns the linter error message textually when linting fails, or when JSON serialization
/// fails.
pub fn lint_detailed_json(linter: &Linter, text: &str) -> Result<String, String> {
    let diagnostics = linter.lint_text(text).map_err(|error| error.to_string())?;
    let index = Utf16LineIndex::new(text);
    let mut offsets = Vec::with_capacity(diagnostics.len().saturating_mul(2));
    for diagnostic in &diagnostics {
        offsets.push(diagnostic.span.start);
        offsets.push(diagnostic.span.end);
    }
    let positions = index.positions(text, &offsets);
    let detailed: Vec<DetailedDiagnostic> = diagnostics
        .into_iter()
        .enumerate()
        .map(|(i, diagnostic)| {
            let start_slot = i.saturating_mul(2);
            let (line, column) = positions.get(start_slot).copied().unwrap_or((1, 1));
            let (end_line, end_column) = positions
                .get(start_slot.saturating_add(1))
                .copied()
                .unwrap_or((1, 1));
            DetailedDiagnostic {
                rule_id: diagnostic.rule_id.as_str().to_owned(),
                severity: severity_str(diagnostic.severity),
                message: diagnostic.message,
                start: diagnostic.span.start,
                end: diagnostic.span.end,
                line,
                column,
                end_line,
                end_column,
                fixes: diagnostic
                    .fixes
                    .into_iter()
                    .map(|fix| DetailedFix {
                        start: fix.span.start,
                        end: fix.span.end,
                        replacement: fix.replacement,
                    })
                    .collect(),
            }
        })
        .collect();
    serde_json::to_string(&detailed).map_err(|error| error.to_string())
}

/// A [`PluginRule`] implemented by a JavaScript callback.
///
/// This is the browser/Node counterpart of the native host's `CompiledPlugin`: it validates the
/// plugin's archived metadata once on registration, then for each lint pass builds the same
/// symmetric `"TZLD"` request directory (AST, optional morphology, run config, optional locale),
/// invokes `invoke` with those bytes, and checked-decodes the `"TZLD"` lint response.
///
/// All untrusted bytes — the metadata directory and every response — are read only through
/// checked `tzlint_abi` readers; malformed input becomes an `Err`, never a panic.
pub struct CallbackPlugin<F>
where
    F: Fn(&[u8]) -> Result<Vec<u8>, String> + Send + Sync,
{
    metas: Vec<RuleMeta>,
    invoke: F,
    fingerprint: [u8; 32],
}

impl<F> CallbackPlugin<F>
where
    F: Fn(&[u8]) -> Result<Vec<u8>, String> + Send + Sync,
{
    /// Build a plugin from its archived metadata directory bytes and a JS/embedder callback.
    ///
    /// Validates the metadata directory with checked `tzlint_abi` readers, validates every rule's
    /// required interfaces (`major == supported_major && minor <= supported_minor`, matching the
    /// native host), rejects oversized metadata, empty rule lists, and duplicate rule IDs, and
    /// computes a 32-byte BLAKE3 fingerprint over `meta_dir_bytes`.
    ///
    /// # Errors
    ///
    /// Returns a message describing malformed metadata, invalid interface requirements, or a
    /// structurally invalid rule pack.
    pub fn from_meta_bytes(meta_dir_bytes: &[u8], invoke: F) -> Result<Self, String> {
        if meta_dir_bytes.len() > MAX_PLUGIN_META_BYTES {
            return Err(format!(
                "plugin metadata of {} bytes exceeds the {} byte limit",
                meta_dir_bytes.len(),
                MAX_PLUGIN_META_BYTES
            ));
        }
        let mut aligned: AlignedVec = AlignedVec::new();
        aligned.extend_from_slice(meta_dir_bytes);
        let view = InterfaceDirView::parse(aligned.as_slice())
            .map_err(|error| format!("plugin metadata directory is invalid: {error}"))?;
        let archived = view
            .plugin_meta_checked()
            .map_err(|error| format!("plugin metadata is invalid: {error}"))?;
        if archived.rules.is_empty() {
            return Err(String::from("plugin metadata declares no rules"));
        }
        let mut seen_ids: HashSet<String> = HashSet::with_capacity(archived.rules.len());
        let mut metas = Vec::with_capacity(archived.rules.len());
        for rule in archived.rules.iter() {
            let rule_id = rule.rule_id.as_str();
            if rule_id.trim().is_empty() {
                return Err(String::from(
                    "plugin metadata rule id is empty or whitespace",
                ));
            }
            if rule_id
                .chars()
                .any(|ch| matches!(ch, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}'))
            {
                return Err(String::from(
                    "plugin metadata rule id contains control characters",
                ));
            }
            if !seen_ids.insert(rule_id.to_owned()) {
                return Err(format!("duplicate rule id '{rule_id}' in plugin metadata"));
            }
            metas.push(decode_rule_meta(rule)?);
        }
        let fingerprint = *blake3::hash(meta_dir_bytes).as_bytes();
        Ok(Self {
            metas,
            invoke,
            fingerprint,
        })
    }

    fn invoke_lint(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active: &[PluginRuleConfig],
        message_language: Option<&str>,
    ) -> Result<Vec<Diagnostic>, String> {
        if active.is_empty() {
            return Ok(Vec::new());
        }
        let mut active_by_id: HashMap<&str, &PluginRuleConfig> =
            HashMap::with_capacity(active.len());
        for config in active {
            let rule_id = config.rule_id.as_str();
            if !self.metas.iter().any(|meta| meta.id.as_str() == rule_id) {
                return Err(format!("active rule '{rule_id}' is not declared by plugin"));
            }
            if active_by_id.insert(rule_id, config).is_some() {
                return Err(format!(
                    "duplicate active rule '{rule_id}' in run configuration"
                ));
            }
        }
        let include_morphology = morphology_archive.is_some()
            && active.iter().any(|config| {
                self.metas
                    .iter()
                    .any(|meta| meta.id == config.rule_id && meta.needs_morphology())
            });
        let mut builder = InterfaceDirectoryBuilder::new();
        builder
            .add(IFACE_AST_CORE, AST_CORE_MAJOR, AST_CORE_MINOR, ast_archive)
            .map_err(|error| format!("failed to build plugin request directory: {error}"))?;
        if include_morphology && let Some(morphology) = morphology_archive {
            builder
                .add(
                    IFACE_MORPHOLOGY,
                    MORPHOLOGY_MAJOR,
                    MORPHOLOGY_MINOR,
                    morphology,
                )
                .map_err(|error| format!("failed to build plugin request directory: {error}"))?;
        }
        let run_config = RunConfigV1 {
            active_rules: active
                .iter()
                .map(|config| ActiveRuleConfig {
                    rule_id: config.rule_id.as_str().to_owned(),
                    severity: severity_to_wire(config.severity),
                    options_json: config.options_json.clone(),
                })
                .collect(),
        };
        let run_config_bytes = to_archive_run_config(&run_config)
            .map_err(|error| format!("failed to archive plugin run config: {error}"))?;
        builder
            .add(
                IFACE_RUN_CONFIG,
                RUN_CONFIG_MAJOR,
                RUN_CONFIG_MINOR,
                run_config_bytes.as_slice(),
            )
            .map_err(|error| format!("failed to build plugin request directory: {error}"))?;
        if let Some(tag) = message_language
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
        {
            let locale = LocaleV1 {
                message_language: tag.to_owned(),
            };
            let locale_bytes = to_archive_locale(&locale)
                .map_err(|error| format!("failed to archive plugin locale: {error}"))?;
            builder
                .add(
                    IFACE_LOCALE,
                    LOCALE_MAJOR,
                    LOCALE_MINOR,
                    locale_bytes.as_slice(),
                )
                .map_err(|error| format!("failed to build plugin request directory: {error}"))?;
        }
        let request = builder
            .finish_aligned()
            .map_err(|error| format!("failed to finish plugin request directory: {error}"))?;
        let response_bytes = (self.invoke)(request.as_slice())?;
        if response_bytes.len() > MAX_PLUGIN_RESPONSE_BYTES {
            return Err(format!(
                "plugin response of {} bytes exceeds the {} byte limit",
                response_bytes.len(),
                MAX_PLUGIN_RESPONSE_BYTES
            ));
        }
        let mut aligned_response: AlignedVec = AlignedVec::new();
        aligned_response.extend_from_slice(&response_bytes);
        let response_view = InterfaceDirView::parse(aligned_response.as_slice())
            .map_err(|error| format!("plugin response directory is invalid: {error}"))?;
        let response = response_view
            .lint_response_checked()
            .map_err(|error| format!("plugin response is invalid: {error}"))?;
        if let Some(error) = response.error.as_ref() {
            return Err(error.as_str().to_owned());
        }
        let mut diagnostics = Vec::with_capacity(response.diagnostics.len());
        if !response.diagnostics.is_empty() {
            let ast = read_untrusted_ast(ast_archive)
                .map_err(|error| format!("invalid AST archive for plugin validation: {error}"))?;
            let text = ast.text();
            for diagnostic in response.diagnostics.iter() {
                let rule_id = diagnostic.rule_id.as_str();
                let config = active_by_id.get(rule_id).copied().ok_or_else(|| {
                    format!("diagnostic rule_id '{rule_id}' is not active for this call")
                })?;
                let span = diagnostic.span.get();
                validate_plugin_span(span, text, rule_id, "span")?;
                let mut fixes = Vec::with_capacity(diagnostic.fixes.len());
                for fix in diagnostic.fixes.iter() {
                    let fix_span = fix.span.get();
                    validate_plugin_span(fix_span, text, rule_id, "fix span")?;
                    fixes.push(Fix {
                        span: fix_span,
                        replacement: fix.replacement.as_str().to_owned(),
                    });
                }
                diagnostics.push(Diagnostic {
                    rule_id: config.rule_id.clone(),
                    severity: config.severity,
                    message: diagnostic.message.as_str().to_owned(),
                    span,
                    fixes,
                });
            }
        }
        diagnostics.sort_by(|left, right| left.sort_key().cmp(&right.sort_key()));
        Ok(diagnostics)
    }
}

fn validate_plugin_span(span: Span, text: &str, rule_id: &str, kind: &str) -> Result<(), String> {
    let start = span.start as usize;
    let end = span.end as usize;
    if start > end {
        return Err(format!(
            "plugin rule '{rule_id}' returned an inverted diagnostic {kind} {start}..{end}"
        ));
    }
    if end > text.len() {
        return Err(format!(
            "plugin rule '{rule_id}' returned a diagnostic {kind} {start}..{end} exceeding text length {}",
            text.len()
        ));
    }
    if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
        return Err(format!(
            "plugin rule '{rule_id}' returned a diagnostic {kind} {start}..{end} not on UTF-8 boundaries"
        ));
    }
    Ok(())
}

fn decode_rule_meta(rule: &ArchivedWireRuleMeta) -> Result<RuleMeta, String> {
    let rule_id = rule.rule_id.as_str();
    let mut requires_morphology = false;
    for requirement in rule.requires_interfaces.iter() {
        let name = requirement.name.as_str();
        let major = requirement.major.to_native();
        let minor = requirement.minor.to_native();
        let (supported_major, supported_minor) = match name {
            IFACE_AST_CORE => (AST_CORE_MAJOR, AST_CORE_MINOR),
            IFACE_MORPHOLOGY => {
                requires_morphology = true;
                (MORPHOLOGY_MAJOR, MORPHOLOGY_MINOR)
            }
            IFACE_RUN_CONFIG => (RUN_CONFIG_MAJOR, RUN_CONFIG_MINOR),
            IFACE_LOCALE => (LOCALE_MAJOR, LOCALE_MINOR),
            _ => {
                return Err(format!(
                    "plugin rule '{rule_id}' requires unknown interface '{name}'"
                ));
            }
        };
        if major != supported_major || minor > supported_minor {
            return Err(format!(
                "plugin rule '{rule_id}' requires interface '{name}' version {major}.{minor}, \
                 incompatible with supported version {supported_major}.{supported_minor}"
            ));
        }
    }
    let mut languages = Vec::new();
    match &rule.applicability {
        ArchivedWireApplicability::Universal => {}
        ArchivedWireApplicability::Languages(entries) => {
            for language in entries.iter() {
                languages.push(language.get());
            }
        }
    }
    let mut meta = RuleMeta::new(
        RuleId::new(rule_id.to_owned()),
        severity_from_archived(&rule.default_severity),
        rule.node_kinds
            .iter()
            .map(|kind| kind.get())
            .collect::<Vec<_>>(),
    )
    .with_default_enabled(rule.default_enabled);
    if requires_morphology {
        let Some((&first, rest)) = languages.split_first() else {
            return Err(format!(
                "plugin rule '{rule_id}' requires morphology without a declared language"
            ));
        };
        meta = meta.with_morphology(first);
        for &language in rest {
            meta = meta.for_language(language);
        }
    } else {
        for &language in &languages {
            meta = meta.for_language(language);
        }
    }
    Ok(meta)
}

fn severity_from_archived(severity: &ArchivedWireSeverity) -> Severity {
    match severity {
        ArchivedWireSeverity::Error => Severity::Error,
        ArchivedWireSeverity::Warning => Severity::Warning,
        ArchivedWireSeverity::Info => Severity::Info,
        ArchivedWireSeverity::Hint => Severity::Hint,
    }
}

fn severity_to_wire(severity: Severity) -> WireSeverity {
    match severity {
        Severity::Error => WireSeverity::Error,
        Severity::Warning => WireSeverity::Warning,
        Severity::Info => WireSeverity::Info,
        Severity::Hint => WireSeverity::Hint,
    }
}

impl<F> PluginRule for CallbackPlugin<F>
where
    F: Fn(&[u8]) -> Result<Vec<u8>, String> + Send + Sync,
{
    fn metas(&self) -> &[RuleMeta] {
        &self.metas
    }

    fn lint_archive(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
    ) -> Result<Vec<Diagnostic>, String> {
        let active: Vec<PluginRuleConfig> = self
            .metas
            .iter()
            .map(|meta| PluginRuleConfig {
                rule_id: meta.id.clone(),
                severity: meta.default_severity,
                options_json: None,
            })
            .collect();
        self.invoke_lint(ast_archive, morphology_archive, &active, None)
    }

    fn lint_archive_with_config(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active: &[PluginRuleConfig],
    ) -> Result<Vec<Diagnostic>, String> {
        self.invoke_lint(ast_archive, morphology_archive, active, None)
    }

    fn lint_archive_with_options(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active: &[PluginRuleConfig],
        message_language: Option<&str>,
    ) -> Result<Vec<Diagnostic>, String> {
        self.invoke_lint(ast_archive, morphology_archive, active, message_language)
    }

    fn fingerprint(&self) -> &[u8] {
        self.fingerprint.as_slice()
    }
}

/// Build a callback-backed [`CallbackPlugin`] from archived metadata and register it on
/// `linter`, rejecting empty/duplicate rule ids and collisions with built-in rules.
///
/// Shared by the `wasm32` JS bindings and native tests so both enforce the same registration
/// validation.
///
/// # Errors
///
/// Returns a message when metadata is invalid or the plugin's rule ids collide with a built-in
/// rule or an already-registered plugin rule.
pub fn register_callback_plugin<F>(
    linter: &mut Linter,
    meta_dir_bytes: &[u8],
    invoke: F,
) -> Result<(), String>
where
    F: Fn(&[u8]) -> Result<Vec<u8>, String> + Send + Sync + 'static,
{
    let plugin = CallbackPlugin::from_meta_bytes(meta_dir_bytes, invoke)?;
    linter.try_register_plugin(Arc::new(plugin))
}

#[cfg(target_arch = "wasm32")]
mod bindings {
    use wasm_bindgen::JsCast;
    use wasm_bindgen::prelude::*;

    use super::{Linter, MAX_PLUGIN_RESPONSE_BYTES, lint_detailed_json, register_callback_plugin};

    /// Thin single-threaded wrapper carrying a JS callback inside a `Send + Sync` plugin.
    #[cfg(not(target_feature = "atomics"))]
    struct SendSyncJsFn(js_sys::Function);

    // SAFETY: wasm32 without the `atomics` target feature is strictly single-threaded, so a
    // `js_sys::Function` handle can never be accessed concurrently from multiple threads. The
    // `Send`/`Sync` bounds exist only because `tzlint_core::PluginRule` requires them.
    #[cfg(not(target_feature = "atomics"))]
    #[allow(unsafe_code)]
    unsafe impl Send for SendSyncJsFn {}

    // SAFETY: same single-threaded wasm32 guarantee as the `Send` impl above.
    #[cfg(not(target_feature = "atomics"))]
    #[allow(unsafe_code)]
    unsafe impl Sync for SendSyncJsFn {}

    /// The JS-facing linter handle.
    #[wasm_bindgen]
    pub struct TsuzuLint {
        inner: Linter,
    }

    #[wasm_bindgen]
    impl TsuzuLint {
        /// Construct a linter from a JSON config string (empty ⇒ the default config).
        #[wasm_bindgen(constructor)]
        pub fn new(config_json: &str) -> Result<TsuzuLint, JsError> {
            console_error_panic_hook::set_once();
            let inner =
                Linter::from_config_json(config_json).map_err(|e| JsError::new(&e.to_string()))?;
            Ok(TsuzuLint { inner })
        }

        /// Lint a Markdown document; returns a JSON array of diagnostics
        /// (`[{ ruleId, severity, message, start, end }]`).
        pub fn lint(&self, text: &str) -> Result<String, JsError> {
            self.inner
                .lint_to_json(text)
                .map_err(|e| JsError::new(&e.to_string()))
        }

        /// Lint a Markdown document; returns a JSON array of detailed diagnostics with 1-based
        /// UTF-16 line/column positions and fixes.
        #[wasm_bindgen(js_name = lintDetailed)]
        pub fn lint_detailed(&self, text: &str) -> Result<String, JsError> {
            lint_detailed_json(&self.inner, text).map_err(|e| JsError::new(&e))
        }

        /// Apply all configured autofixes to a Markdown document, returning the fixed text.
        pub fn fix(&self, text: &str) -> Result<String, JsError> {
            self.inner
                .fix_text(text)
                .map_err(|e| JsError::new(&e.to_string()))
        }

        /// Register a hash-pinned, compressed Japanese dictionary so morphology rules fire (the
        /// default build; absent under `--no-default-features`). `compressed` is the `.dict.zst`
        /// bytes; `pin_hex` is the 64-char BLAKE3 pin over them.
        #[cfg(feature = "morphology")]
        #[wasm_bindgen(js_name = registerDictionary)]
        pub fn register_dictionary(
            &mut self,
            lang: &str,
            compressed: &[u8],
            pin_hex: &str,
        ) -> Result<(), JsError> {
            self.inner
                .register_dictionary(lang, compressed, pin_hex)
                .map_err(|e| JsError::new(&e.to_string()))
        }

        /// Register a dynamic `.wasm` plugin whose metadata directory is supplied as bytes and
        /// whose lint pass is executed by the JS callback `invoke(requestBytes) -> responseBytes`.
        #[cfg(not(target_feature = "atomics"))]
        #[wasm_bindgen(js_name = registerPlugin)]
        pub fn register_plugin(
            &mut self,
            meta_dir_bytes: &[u8],
            invoke: js_sys::Function,
        ) -> Result<(), JsError> {
            let wrapped = SendSyncJsFn(invoke);
            let callback = move |request: &[u8]| -> Result<Vec<u8>, String> {
                let argument: JsValue = js_sys::Uint8Array::from(request).into();
                let result = wrapped
                    .0
                    .call1(&JsValue::NULL, &argument)
                    .map_err(|error| {
                        let message = error.as_string().unwrap_or_else(|| format!("{error:?}"));
                        format!("plugin callback threw: {message}")
                    })?;
                let array = result
                    .dyn_into::<js_sys::Uint8Array>()
                    .map_err(|_| String::from("plugin callback must return a Uint8Array"))?;
                let length = array.length() as usize;
                if length > MAX_PLUGIN_RESPONSE_BYTES {
                    return Err(format!(
                        "plugin response of {length} bytes exceeds the {MAX_PLUGIN_RESPONSE_BYTES} byte limit"
                    ));
                }
                Ok(array.to_vec())
            };
            register_callback_plugin(&mut self.inner, meta_dir_bytes, callback)
                .map_err(|error| JsError::new(&error))
        }
    }

    /// The plugin ABI version this build speaks.
    #[wasm_bindgen(js_name = abiVersion)]
    pub fn abi_version() -> u32 {
        super::abi_version()
    }

    /// Parse an in-memory terminology dictionary string and return
    /// `{ "terms": [...], "imports": [...] }` as JSON.
    #[wasm_bindgen(js_name = parseDictionary)]
    pub fn parse_dictionary(text: &str, filename: &str) -> Result<String, JsError> {
        super::parse_dictionary_json(text, filename).map_err(|error| JsError::new(&error))
    }

    /// The built-in default dictionary download URL for `lang`, if one exists.
    #[wasm_bindgen(js_name = defaultDictionaryUrl)]
    pub fn default_dictionary_url(lang: &str) -> Option<String> {
        super::default_dictionary_url(lang)
    }

    /// The BLAKE3 pin for the built-in default dictionary of `lang`, if one exists.
    #[wasm_bindgen(js_name = defaultDictionaryPin)]
    pub fn default_dictionary_pin(lang: &str) -> Option<String> {
        super::default_dictionary_pin(lang)
    }

    #[cfg(test)]
    mod tests {
        use wasm_bindgen_test::wasm_bindgen_test;

        use super::{TsuzuLint, default_dictionary_pin, default_dictionary_url};

        #[wasm_bindgen_test]
        fn new_then_lint_returns_diagnostics_json() {
            let linter = TsuzuLint::new(r#"{ "language": "ja" }"#).ok().unwrap();
            let json = linter.lint("# 見出し\n\nﾊﾛｰ\n").ok().unwrap();
            assert!(json.contains("no-hankaku-kana"), "{json}");
            assert!(json.contains("\"start\""), "{json}");
        }

        #[wasm_bindgen_test]
        fn a_disabled_rule_does_not_fire() {
            let linter =
                TsuzuLint::new(r#"{ "language": "ja", "rules": { "no-hankaku-kana": false } }"#)
                    .ok()
                    .unwrap();
            assert_eq!(linter.lint("# 見出し\n\nﾊﾛｰ\n").ok().unwrap(), "[]");
        }

        #[wasm_bindgen_test]
        fn an_invalid_config_surfaces_an_error() {
            assert!(TsuzuLint::new("{ not json").is_err());
        }

        #[wasm_bindgen_test]
        fn default_dictionary_metadata_is_exported_for_ja_only() {
            assert_eq!(
                default_dictionary_url("ja"),
                Some(tzlint::DEFAULT_JA_DICT.url.to_string())
            );
            assert_eq!(
                default_dictionary_pin("ja"),
                Some(tzlint::DEFAULT_JA_DICT.pin_hex.to_string())
            );
            assert_eq!(default_dictionary_url("xx"), None);
            assert_eq!(default_dictionary_pin("xx"), None);
        }

        #[cfg(feature = "morphology")]
        #[wasm_bindgen_test]
        fn register_dictionary_surfaces_errors_without_panicking() {
            let mut linter = TsuzuLint::new("").ok().unwrap();
            assert!(
                linter
                    .register_dictionary("ko", b"x", &"0".repeat(64))
                    .is_err()
            );
            assert!(linter.register_dictionary("ja", b"x", "abc").is_err());
            assert!(
                linter
                    .register_dictionary("ja", b"not a real dictionary", &"0".repeat(64))
                    .is_err()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::Value;
    use tzlint_abi::wire::ArchivedWireSeverity;
    use tzlint_abi::{
        AST_CORE_MAJOR, AST_CORE_MINOR, IFACE_AST_CORE, IFACE_LOCALE, IFACE_MORPHOLOGY,
        IFACE_RUN_CONFIG, InterfaceDirView, InterfaceRequirement, LOCALE_MAJOR, LOCALE_MINOR,
        LintResponseV1, MORPHOLOGY_MAJOR, MORPHOLOGY_MINOR, PluginMetaV1, RUN_CONFIG_MAJOR,
        RUN_CONFIG_MINOR, WireApplicability, WireDiagnostic, WireFix, WireRuleMeta, WireSeverity,
        encode_meta_directory, encode_response_directory,
    };
    use tzlint_ast::morphology::{Lang, MorphologyBuilder, to_archive_morphology};
    use tzlint_ast::{NodeKind, Span};
    use tzlint_core::{PluginRule, PluginRuleConfig, parse};
    use tzlint_pdk::Severity;

    use super::{
        CallbackPlugin, Linter, MAX_PLUGIN_META_BYTES, abi_version, default_dictionary_pin,
        default_dictionary_url, lint_detailed_json, parse_dictionary_json,
        register_callback_plugin,
    };

    fn wire_rule(
        id: &str,
        severity: WireSeverity,
        applicability: WireApplicability,
    ) -> WireRuleMeta {
        WireRuleMeta {
            rule_id: id.to_owned(),
            description: format!("test rule {id}"),
            default_severity: severity,
            default_enabled: true,
            requires_interfaces: vec![InterfaceRequirement {
                name: IFACE_AST_CORE.to_owned(),
                major: AST_CORE_MAJOR,
                minor: AST_CORE_MINOR,
            }],
            node_kinds: vec![NodeKind::ROOT, NodeKind::PARAGRAPH, NodeKind::TEXT],
            applicability,
        }
    }

    fn meta_bytes_for(rules: Vec<WireRuleMeta>) -> Vec<u8> {
        let meta = PluginMetaV1 {
            plugin_version: "0.1.0".to_owned(),
            rules,
        };
        encode_meta_directory(&meta).unwrap().as_slice().to_vec()
    }

    fn empty_response() -> Result<Vec<u8>, String> {
        encode_response_directory(&LintResponseV1 {
            diagnostics: Vec::new(),
            error: None,
        })
        .map(|aligned| aligned.as_slice().to_vec())
        .map_err(|error| error.to_string())
    }

    fn response_from_diagnostics(diagnostics: Vec<WireDiagnostic>) -> Result<Vec<u8>, String> {
        encode_response_directory(&LintResponseV1 {
            diagnostics,
            error: None,
        })
        .map(|aligned| aligned.as_slice().to_vec())
        .map_err(|error| error.to_string())
    }

    fn foo_diagnostics(text: &str, rule_id: &str, replacement: &str) -> Vec<WireDiagnostic> {
        text.match_indices("foo")
            .filter_map(|(offset, matched)| {
                let start = u32::try_from(offset).ok()?;
                let len = u32::try_from(matched.len()).ok()?;
                let end = start.checked_add(len)?;
                let span = Span::new(start, end);
                Some(WireDiagnostic {
                    rule_id: rule_id.to_owned(),
                    severity: WireSeverity::Warning,
                    span,
                    message: String::from("found foo"),
                    fixes: vec![WireFix {
                        span,
                        replacement: replacement.to_owned(),
                    }],
                })
            })
            .collect()
    }

    fn linter_with_terms(parsed: &Value) -> Linter {
        let config = serde_json::json!({
            "default-rules": false,
            "language": "ja",
            "rules": {
                "prh": {
                    "options": {
                        "terms": parsed.get("terms").cloned().unwrap_or(Value::Null)
                    }
                }
            }
        });
        Linter::from_config_json(&config.to_string()).unwrap()
    }

    #[test]
    fn abi_version_matches_the_abi_crate() {
        assert_eq!(abi_version(), tzlint_abi::ABI_VERSION);
    }

    #[test]
    fn default_dictionary_metadata_for_ja_and_unknown_languages() {
        assert_eq!(
            default_dictionary_url("ja"),
            Some(tzlint::DEFAULT_JA_DICT.url.to_string())
        );
        assert_eq!(
            default_dictionary_pin("ja"),
            Some(tzlint::DEFAULT_JA_DICT.pin_hex.to_string())
        );
        assert_eq!(
            default_dictionary_url("ja-JP"),
            Some(tzlint::DEFAULT_JA_DICT.url.to_string())
        );
        assert_eq!(default_dictionary_url("xx"), None);
        assert_eq!(default_dictionary_pin("xx"), None);
    }

    #[test]
    fn parse_dictionary_json_handles_legacy_prh_and_feeds_linter() {
        let json = parse_dictionary_json(
            "imports:\n  - ./base.yml\nrules:\n  - expected: JavaScript\n    pattern: Javascript\n",
            "web.prh.yml",
        )
        .unwrap();
        let value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["terms"][0]["expected"], "JavaScript");
        assert_eq!(value["terms"][0]["patterns"][0], "Javascript");
        assert_eq!(value["imports"][0], "./base.yml");

        let linter = linter_with_terms(&value);
        let diagnostics = linter.lint_text("Javascriptを使う。\n").unwrap();
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.rule_id.as_str() == "prh"),
            "{diagnostics:?}"
        );
        assert_eq!(
            linter.fix_text("Javascriptを使う。\n").unwrap(),
            "JavaScriptを使う。\n"
        );
    }

    #[test]
    fn parse_dictionary_json_handles_proofdict_yaml_and_json() {
        let yaml = parse_dictionary_json(
            "- expected: JavaScript\n  patterns: [Javascript]\n  description: Use JavaScript\n",
            "terms.yml",
        )
        .unwrap();
        let yaml_value: Value = serde_json::from_str(&yaml).unwrap();
        assert_eq!(yaml_value["terms"][0]["expected"], "JavaScript");
        assert_eq!(yaml_value["terms"][0]["patterns"][0], "Javascript");
        assert_eq!(yaml_value["terms"][0]["message"], "Use JavaScript");
        assert_eq!(yaml_value["terms"][0]["wordBoundary"], true);
        assert_eq!(
            linter_with_terms(&yaml_value)
                .fix_text("Use Javascript.\n")
                .unwrap(),
            "Use JavaScript.\n"
        );

        let json = parse_dictionary_json(
            r#"{"rules": [{"expected": "WebKit", "patterns": ["webkit"]}]}"#,
            "terms.json",
        )
        .unwrap();
        let json_value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(json_value["terms"][0]["expected"], "WebKit");
        assert_eq!(
            linter_with_terms(&json_value)
                .fix_text("Use webkit.\n")
                .unwrap(),
            "Use WebKit.\n"
        );
    }

    #[test]
    fn parse_dictionary_json_handles_pattern_rules() {
        let json = parse_dictionary_json(
            "patterns:\n  - pattern: \"ログイン・通知\"\n    message: \"半角中点を使う\"\n  - pattern: /ECMASCRIPT\\d+/i\n    message: \"大文字は避ける\"\n",
            "pattern-rules.yml",
        )
        .unwrap();
        let value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["terms"][0]["expected"], "");
        assert_eq!(value["terms"][0]["patterns"][0], "ログイン・通知");
        assert_eq!(value["terms"][0]["message"], "半角中点を使う");
        assert_eq!(value["terms"][0]["autofix"], false);
        assert_eq!(value["imports"], serde_json::json!([]));

        let linter = linter_with_terms(&value);
        let diagnostics = linter.lint_text("ログイン・通知\n").unwrap();
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].rule_id.as_str(), "prh");
        assert_eq!(diagnostics[0].message, "半角中点を使う");
        assert_eq!(
            linter.fix_text("ログイン・通知\n").unwrap(),
            "ログイン・通知\n"
        );
    }

    #[test]
    fn parse_dictionary_json_handles_extended_json_and_preserves_validation_errors() {
        let json = parse_dictionary_json(
            "{\n  // a comment\n  \"terms\": [{\"expected\": \"JavaScript\", \"patterns\": [\"Javascript\"],}],\n}\n",
            "terms.jsonc",
        )
        .unwrap();
        let value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["terms"][0]["expected"], "JavaScript");
        assert_eq!(
            linter_with_terms(&value).fix_text("Javascript\n").unwrap(),
            "JavaScript\n"
        );

        let error = parse_dictionary_json(
            r#"{"terms": [{"patterns": ["TODO"], "autofix": true}]}"#,
            "bad.json",
        )
        .unwrap_err();
        assert!(error.contains("expected"), "{error}");
    }

    fn assert_detailed(
        text: &str,
        expected_start: u32,
        expected_end: u32,
        expected_line: u32,
        expected_column: u32,
        expected_end_line: u32,
        expected_end_column: u32,
    ) {
        let config = serde_json::json!({
            "default-rules": false,
            "language": "ja",
            "rules": {
                "prh": {
                    "options": {
                        "terms": [{"expected": "JavaScript", "patterns": ["Javascript"]}]
                    }
                }
            }
        });
        let linter = Linter::from_config_json(&config.to_string()).unwrap();
        let json = lint_detailed_json(&linter, text).unwrap();
        let diagnostics: Value = serde_json::from_str(&json).unwrap();
        let entries = diagnostics.as_array().unwrap();
        assert_eq!(entries.len(), 1, "{json}");
        let entry = &entries[0];
        assert_eq!(entry["ruleId"], "prh");
        assert_eq!(entry["severity"], "warning");
        assert_eq!(entry["start"], expected_start);
        assert_eq!(entry["end"], expected_end);
        assert_eq!(entry["line"], expected_line);
        assert_eq!(entry["column"], expected_column);
        assert_eq!(entry["endLine"], expected_end_line);
        assert_eq!(entry["endColumn"], expected_end_column);
        assert_eq!(entry["fixes"][0]["start"], expected_start);
        assert_eq!(entry["fixes"][0]["end"], expected_end);
        assert_eq!(entry["fixes"][0]["replacement"], "JavaScript");
    }

    #[test]
    fn lint_detailed_json_reports_utf16_positions_and_fixes() {
        // ASCII: "Use Javascript here.\n" — match at bytes 4..14.
        assert_detailed("Use Javascript here.\n", 4, 14, 1, 5, 1, 15);
        // Japanese: three chars (9 bytes, 3 UTF-16 units) before the match.
        assert_detailed("これはJavascriptです。\n", 9, 19, 1, 4, 1, 14);
        // CRLF: the second line begins after "\r\n" (7 bytes), match at bytes 13..23.
        assert_detailed("line1\r\nline2 Javascript\r\n", 13, 23, 2, 7, 2, 17);
        // Lone CR: same line accounting as CRLF.
        assert_detailed("line1\rline2 Javascript\r", 12, 22, 2, 7, 2, 17);
        // Emoji: four UTF-8 bytes but two UTF-16 code units before the space.
        assert_detailed("😀 Javascript\n", 5, 15, 1, 4, 1, 14);
    }

    #[test]
    fn lint_detailed_json_clamps_out_of_range_and_mid_char_offsets() {
        let index = super::Utf16LineIndex::new("😀\n");
        assert_eq!(index.position("😀\n", 0), (1, 1));
        // Inside the emoji (byte 2) floors to its start.
        assert_eq!(index.position("😀\n", 2), (1, 1));
        // Past the end clamps to the end of the text (line 2, column 1).
        assert_eq!(index.position("😀\n", 99), (2, 1));
    }

    #[test]
    fn utf16_line_index_clamps_crlf_offsets_to_line_content_end() {
        let index = super::Utf16LineIndex::new("a\r\nb");
        assert_eq!(index.position("a\r\nb", 2), (1, 2));
        assert_eq!(index.positions("a\r\nb", &[0, 2]), vec![(1, 1), (1, 2)]);
        // Batch and single-offset paths agree on every boundary and out-of-range offset.
        let text = "a\r\nb\n\r😀c";
        let index = super::Utf16LineIndex::new(text);
        let offsets: Vec<u32> = (0..=(text.len() as u32 + 2)).collect();
        for &offset in &offsets {
            assert_eq!(
                index.position(text, offset),
                index.positions(text, &[offset])[0]
            );
        }
        let empty = super::Utf16LineIndex::new("");
        assert_eq!(empty.position("", 0), (1, 1));
        assert_eq!(empty.position("", 99), (1, 1));
    }

    #[test]
    fn lint_detailed_json_clamps_crlf_offset_from_callback_plugin() {
        let meta = meta_bytes_for(vec![wire_rule(
            "acme/crlf",
            WireSeverity::Warning,
            WireApplicability::Universal,
        )]);
        let response = response_from_diagnostics(vec![WireDiagnostic {
            rule_id: String::from("acme/crlf"),
            severity: WireSeverity::Warning,
            span: Span::new(0, 2),
            message: String::from("crlf"),
            fixes: Vec::new(),
        }]);
        let mut linter = Linter::from_config_json(
            r#"{ "default-rules": false, "language": "ja", "rules": { "acme/crlf": true } }"#,
        )
        .unwrap();
        register_callback_plugin(&mut linter, &meta, move |_| response.clone()).unwrap();
        let json = lint_detailed_json(&linter, "a\r\nb").unwrap();
        let entries: Value = serde_json::from_str(&json).unwrap();
        let entry = &entries.as_array().unwrap()[0];
        assert_eq!(entry["start"], 0);
        assert_eq!(entry["end"], 2);
        assert_eq!(entry["line"], 1);
        assert_eq!(entry["column"], 1);
        assert_eq!(entry["endLine"], 1);
        assert_eq!(entry["endColumn"], 2);
    }

    #[test]
    fn lint_detailed_json_reports_exact_utf16_columns_for_astral_long_line() {
        let text = "😀 foo ".repeat(500);
        let meta = meta_bytes_for(vec![wire_rule(
            "acme/astral",
            WireSeverity::Warning,
            WireApplicability::Universal,
        )]);
        let mut linter = Linter::from_config_json(
            r#"{ "default-rules": false, "language": "ja", "rules": { "acme/astral": true } }"#,
        )
        .unwrap();
        register_callback_plugin(&mut linter, &meta, |request| {
            let view = InterfaceDirView::parse(request).map_err(|error| error.to_string())?;
            let ast = view.ast_core_checked().map_err(|error| error.to_string())?;
            let diagnostics = ast
                .text()
                .match_indices("foo")
                .filter_map(|(offset, matched)| {
                    let start = u32::try_from(offset).ok()?;
                    let len = u32::try_from(matched.len()).ok()?;
                    let end = start.checked_add(len)?;
                    Some(WireDiagnostic {
                        rule_id: String::from("acme/astral"),
                        severity: WireSeverity::Warning,
                        span: Span::new(start, end),
                        message: String::from("found foo"),
                        fixes: Vec::new(),
                    })
                })
                .collect();
            response_from_diagnostics(diagnostics)
        })
        .unwrap();
        let json = lint_detailed_json(&linter, &text).unwrap();
        let entries: Value = serde_json::from_str(&json).unwrap();
        let entries = entries.as_array().unwrap();
        assert_eq!(entries.len(), 500);
        for (k, entry) in entries.iter().enumerate() {
            let expected_column = 4 + 7 * u32::try_from(k).unwrap();
            assert_eq!(entry["line"], 1, "entry {k}");
            assert_eq!(entry["column"], expected_column, "entry {k}");
            assert_eq!(entry["endLine"], 1, "entry {k}");
            assert_eq!(entry["endColumn"], expected_column + 3, "entry {k}");
        }
    }

    #[test]
    fn register_callback_plugin_rejects_duplicates_and_builtin_collisions() {
        let meta = meta_bytes_for(vec![wire_rule(
            "acme/unique",
            WireSeverity::Warning,
            WireApplicability::Universal,
        )]);
        let mut linter = Linter::default();
        register_callback_plugin(&mut linter, &meta, |_| empty_response()).unwrap();
        assert!(register_callback_plugin(&mut linter, &meta, |_| empty_response()).is_err());

        let mut fresh = Linter::default();
        register_callback_plugin(&mut fresh, &meta, |_| empty_response()).unwrap();
        assert!(register_callback_plugin(&mut fresh, &meta, |_| empty_response()).is_err());

        for id in ["prh", "no-hankaku-kana", "ja-prh", "MD001"] {
            let mut linter = Linter::default();
            let collision = meta_bytes_for(vec![wire_rule(
                id,
                WireSeverity::Warning,
                WireApplicability::Universal,
            )]);
            let error = register_callback_plugin(&mut linter, &collision, |_| empty_response())
                .unwrap_err();
            assert!(error.contains("built-in"), "id={id}: {error}");
        }

        let blank = meta_bytes_for(vec![wire_rule(
            "   ",
            WireSeverity::Warning,
            WireApplicability::Universal,
        )]);
        assert!(
            register_callback_plugin(&mut Linter::default(), &blank, |_| empty_response()).is_err()
        );
    }

    fn foo_plugin(
        meta: &[u8],
        rule_id: &'static str,
    ) -> CallbackPlugin<impl Fn(&[u8]) -> Result<Vec<u8>, String> + Send + Sync + use<>> {
        let rule_id = rule_id.to_owned();
        CallbackPlugin::from_meta_bytes(meta, move |request| {
            let view = InterfaceDirView::parse(request).map_err(|error| error.to_string())?;
            let ast = view.ast_core_checked().map_err(|error| error.to_string())?;
            response_from_diagnostics(foo_diagnostics(ast.text(), &rule_id, "bar"))
        })
        .unwrap()
    }

    #[test]
    fn callback_plugin_lints_fixes_and_respects_filters() {
        let meta = meta_bytes_for(vec![wire_rule(
            "acme/fix",
            WireSeverity::Warning,
            WireApplicability::Universal,
        )]);
        let plugin = foo_plugin(&meta, "acme/fix");
        let mut linter = Linter::from_config_json(
            r#"{ "default-rules": false, "language": "ja", "rules": { "acme/fix": true } }"#,
        )
        .unwrap();
        linter.register_plugin(Arc::new(plugin));

        let diagnostics = linter.lint_text("foo\n").unwrap();
        let plugin_diagnostics: Vec<_> = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.rule_id.as_str() == "acme/fix")
            .collect();
        assert_eq!(plugin_diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(plugin_diagnostics[0].span, Span::new(0, 3));
        assert_eq!(plugin_diagnostics[0].fixes.len(), 1);
        assert_eq!(plugin_diagnostics[0].fixes[0].replacement, "bar");
        assert_eq!(linter.fix_text("foo\n").unwrap(), "bar\n");

        let source = "<!-- tzlint-disable-next-line acme/fix -->\nfoo\n\nfoo\n";
        let diagnostics = linter.lint_text(source).unwrap();
        let plugin_diagnostics: Vec<_> = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.rule_id.as_str() == "acme/fix")
            .collect();
        assert_eq!(plugin_diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(
            &source[plugin_diagnostics[0].span.start as usize
                ..plugin_diagnostics[0].span.end as usize],
            "foo"
        );
        assert_eq!(
            linter.fix_text(source).unwrap(),
            "<!-- tzlint-disable-next-line acme/fix -->\nfoo\n\nbar\n"
        );
    }

    #[test]
    fn callback_plugin_forwards_run_config_options_and_severity() {
        let mut opt_in = wire_rule(
            "acme/opt-in",
            WireSeverity::Warning,
            WireApplicability::Universal,
        );
        opt_in.default_enabled = false;
        let meta = meta_bytes_for(vec![
            wire_rule(
                "acme/on",
                WireSeverity::Warning,
                WireApplicability::Universal,
            ),
            opt_in,
            wire_rule(
                "acme/off-bombs",
                WireSeverity::Warning,
                WireApplicability::Universal,
            ),
        ]);
        let seen = Arc::new(Mutex::new(
            Vec::<Vec<(String, String, Option<String>)>>::new(),
        ));
        let seen_in_guest = Arc::clone(&seen);
        let plugin = CallbackPlugin::from_meta_bytes(&meta, move |request| {
            let view = InterfaceDirView::parse(request).map_err(|error| error.to_string())?;
            let run_config = view
                .run_config_checked()
                .map_err(|error| error.to_string())?
                .ok_or_else(|| String::from("missing run-config"))?;
            let snapshot: Vec<(String, String, Option<String>)> = run_config
                .active_rules
                .iter()
                .map(|config| {
                    let severity = match config.severity {
                        ArchivedWireSeverity::Error => "error",
                        ArchivedWireSeverity::Warning => "warning",
                        ArchivedWireSeverity::Info => "info",
                        ArchivedWireSeverity::Hint => "hint",
                    };
                    (
                        config.rule_id.as_str().to_owned(),
                        severity.to_owned(),
                        config
                            .options_json
                            .as_ref()
                            .map(|value| value.as_str().to_owned()),
                    )
                })
                .collect();
            seen_in_guest.lock().unwrap().push(snapshot);
            let ast = view.ast_core_checked().map_err(|error| error.to_string())?;
            let text = ast.text();
            let Some(start) = text.find("foo") else {
                return empty_response();
            };
            let start = u32::try_from(start).map_err(|error| error.to_string())?;
            let end = start.saturating_add(3);
            let span = Span::new(start, end);
            response_from_diagnostics(vec![WireDiagnostic {
                rule_id: String::from("acme/on"),
                severity: WireSeverity::Info,
                span,
                message: String::from("found foo"),
                fixes: vec![WireFix {
                    span,
                    replacement: String::from("bar"),
                }],
            }])
        })
        .unwrap();
        let mut linter = Linter::from_config_json(
            r#"{
                "default-rules": false,
                "language": "ja",
                "rules": {
                    "acme/on": { "severity": "error", "options": { "word": "TODO" } },
                    "acme/off-bombs": false
                }
            }"#,
        )
        .unwrap();
        linter.register_plugin(Arc::new(plugin));
        let diagnostics = linter.lint_text("foo\n").unwrap();
        let plugin_diagnostics: Vec<_> = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.rule_id.as_str().starts_with("acme/"))
            .collect();
        assert_eq!(plugin_diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(plugin_diagnostics[0].rule_id.as_str(), "acme/on");
        assert_eq!(plugin_diagnostics[0].severity, Severity::Error);
        assert_eq!(plugin_diagnostics[0].message, "found foo");
        assert_eq!(linter.fix_text("foo\n").unwrap(), "bar\n");

        let snapshots = seen.lock().unwrap();
        assert!(!snapshots.is_empty());
        let expected = vec![(
            String::from("acme/on"),
            String::from("error"),
            Some(String::from(r#"{"word":"TODO"}"#)),
        )];
        for snapshot in snapshots.iter() {
            assert_eq!(snapshot, &expected);
        }
    }

    #[test]
    fn callback_plugin_receives_resolved_locale() {
        let meta = meta_bytes_for(vec![wire_rule(
            "acme/locale",
            WireSeverity::Warning,
            WireApplicability::Universal,
        )]);
        let seen = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let seen_in_guest = Arc::clone(&seen);
        let plugin = CallbackPlugin::from_meta_bytes(&meta, move |request| {
            let view = InterfaceDirView::parse(request).map_err(|error| error.to_string())?;
            let tag = view
                .locale_checked()
                .map_err(|error| error.to_string())?
                .map(|locale| locale.message_language.as_str().to_owned());
            seen_in_guest.lock().unwrap().push(tag);
            let ast = view.ast_core_checked().map_err(|error| error.to_string())?;
            let text = ast.text();
            let diagnostics = match text.find("foo") {
                Some(offset) => {
                    let start = u32::try_from(offset).map_err(|error| error.to_string())?;
                    vec![WireDiagnostic {
                        rule_id: String::from("acme/locale"),
                        severity: WireSeverity::Warning,
                        span: Span::new(start, start.saturating_add(3)),
                        message: String::from("locale"),
                        fixes: Vec::new(),
                    }]
                }
                None => Vec::new(),
            };
            response_from_diagnostics(diagnostics)
        })
        .unwrap();
        let plugin = Arc::new(plugin);
        for (config, expected) in [
            (
                r#"{ "default-rules": false, "message-language": "en", "rules": { "acme/locale": true } }"#,
                "en",
            ),
            (
                r#"{ "default-rules": false, "language": "ko", "rules": { "acme/locale": true } }"#,
                "en",
            ),
            (
                r#"{ "default-rules": false, "language": "ja", "rules": { "acme/locale": true } }"#,
                "ja",
            ),
        ] {
            let mut linter = Linter::from_config_json(config).unwrap();
            linter.register_plugin(Arc::clone(&plugin) as Arc<dyn PluginRule>);
            let diagnostics = linter.lint_text("foo\n").unwrap();
            assert!(
                diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.rule_id.as_str() == "acme/locale"),
                "{diagnostics:?}"
            );
            let snapshots = seen.lock().unwrap();
            assert_eq!(
                snapshots.last().map(Option::as_deref),
                Some(Some(expected)),
                "config={config}"
            );
        }
    }

    #[test]
    fn callback_plugin_includes_morphology_only_when_an_active_rule_requires_it() {
        let mut morph_rule = wire_rule(
            "acme/morph",
            WireSeverity::Warning,
            WireApplicability::Languages(vec![Lang::JA]),
        );
        morph_rule.requires_interfaces.push(InterfaceRequirement {
            name: IFACE_MORPHOLOGY.to_owned(),
            major: MORPHOLOGY_MAJOR,
            minor: MORPHOLOGY_MINOR,
        });
        let plain_rule = wire_rule(
            "acme/plain",
            WireSeverity::Warning,
            WireApplicability::Universal,
        );
        let meta = meta_bytes_for(vec![morph_rule, plain_rule]);
        let seen = Arc::new(Mutex::new(Vec::<bool>::new()));
        let seen_in_guest = Arc::clone(&seen);
        let plugin = CallbackPlugin::from_meta_bytes(&meta, move |request| {
            let view = InterfaceDirView::parse(request).map_err(|error| error.to_string())?;
            seen_in_guest
                .lock()
                .unwrap()
                .push(view.find(IFACE_MORPHOLOGY).is_some());
            empty_response()
        })
        .unwrap();
        let ast = parse("foo\n").unwrap();
        let ast_bytes = tzlint_ast::to_archive(&ast).unwrap();
        let morphology = MorphologyBuilder::new().finish();
        let morphology_bytes = to_archive_morphology(&morphology).unwrap();
        let active = vec![
            PluginRuleConfig {
                rule_id: "acme/morph".into(),
                severity: Severity::Warning,
                options_json: None,
            },
            PluginRuleConfig {
                rule_id: "acme/plain".into(),
                severity: Severity::Warning,
                options_json: None,
            },
        ];
        plugin
            .lint_archive_with_config(
                ast_bytes.as_slice(),
                Some(morphology_bytes.as_slice()),
                &active,
            )
            .unwrap();
        plugin
            .lint_archive_with_config(
                ast_bytes.as_slice(),
                Some(morphology_bytes.as_slice()),
                active.get(1..).unwrap(),
            )
            .unwrap();
        plugin
            .lint_archive_with_config(ast_bytes.as_slice(), None, &active)
            .unwrap();
        assert_eq!(*seen.lock().unwrap(), vec![true, false, false]);
    }

    #[test]
    fn callback_plugin_fingerprint_is_blake3_of_metadata_bytes() {
        let meta = meta_bytes_for(vec![wire_rule(
            "acme/fix",
            WireSeverity::Warning,
            WireApplicability::Universal,
        )]);
        let plugin = foo_plugin(&meta, "acme/fix");
        let fingerprint = plugin.fingerprint();
        assert_eq!(fingerprint.len(), 32);
        assert_eq!(fingerprint, blake3::hash(&meta).as_bytes().as_slice());
    }

    #[test]
    fn callback_plugin_rejects_invalid_metadata_and_interfaces() {
        // Malformed/truncated metadata directories fail cleanly.
        assert!(
            CallbackPlugin::from_meta_bytes(b"not a TZLD directory", |_| empty_response()).is_err()
        );
        let valid = meta_bytes_for(vec![wire_rule(
            "acme/fix",
            WireSeverity::Warning,
            WireApplicability::Universal,
        )]);
        assert!(
            CallbackPlugin::from_meta_bytes(&valid[..valid.len() / 2], |_| empty_response())
                .is_err()
        );

        // Empty rule list and duplicate rule ids are rejected.
        let empty = encode_meta_directory(&PluginMetaV1 {
            plugin_version: String::from("0.1.0"),
            rules: Vec::new(),
        })
        .unwrap();
        assert!(CallbackPlugin::from_meta_bytes(empty.as_slice(), |_| empty_response()).is_err());
        let duplicate = meta_bytes_for(vec![
            wire_rule(
                "acme/dup",
                WireSeverity::Warning,
                WireApplicability::Universal,
            ),
            wire_rule(
                "acme/dup",
                WireSeverity::Warning,
                WireApplicability::Universal,
            ),
        ]);
        assert!(CallbackPlugin::from_meta_bytes(&duplicate, |_| empty_response()).is_err());

        // Unknown required interface.
        let mut unknown = wire_rule(
            "acme/unknown",
            WireSeverity::Warning,
            WireApplicability::Universal,
        );
        unknown.requires_interfaces.push(InterfaceRequirement {
            name: String::from("future-interface"),
            major: 1,
            minor: 0,
        });
        assert!(
            CallbackPlugin::from_meta_bytes(&meta_bytes_for(vec![unknown]), |_| empty_response())
                .is_err()
        );

        // Incompatible major or unsupported newer minor versions are rejected (matching native host).
        for (name, major, minor) in [
            (IFACE_AST_CORE, AST_CORE_MAJOR + 1, 0),
            (IFACE_MORPHOLOGY, MORPHOLOGY_MAJOR + 1, 0),
            (IFACE_RUN_CONFIG, RUN_CONFIG_MAJOR + 1, 0),
            (IFACE_LOCALE, LOCALE_MAJOR + 1, 0),
            (IFACE_AST_CORE, AST_CORE_MAJOR, AST_CORE_MINOR + 1),
            (IFACE_MORPHOLOGY, MORPHOLOGY_MAJOR, MORPHOLOGY_MINOR + 1),
            (IFACE_RUN_CONFIG, RUN_CONFIG_MAJOR, RUN_CONFIG_MINOR + 1),
            (IFACE_LOCALE, LOCALE_MAJOR, LOCALE_MINOR + 1),
        ] {
            let mut bad = wire_rule(
                "acme/bad-version",
                WireSeverity::Warning,
                WireApplicability::Languages(vec![Lang::JA]),
            );
            bad.requires_interfaces = vec![InterfaceRequirement {
                name: name.to_owned(),
                major,
                minor,
            }];
            assert!(
                CallbackPlugin::from_meta_bytes(&meta_bytes_for(vec![bad]), |_| empty_response())
                    .is_err(),
                "interface {name} {major}.{minor} should be rejected"
            );
        }

        // Exact supported versions for all four known interfaces are accepted.
        let mut supported = wire_rule(
            "acme/supported",
            WireSeverity::Warning,
            WireApplicability::Languages(vec![Lang::JA]),
        );
        supported.requires_interfaces = vec![
            InterfaceRequirement {
                name: IFACE_AST_CORE.to_owned(),
                major: AST_CORE_MAJOR,
                minor: AST_CORE_MINOR,
            },
            InterfaceRequirement {
                name: IFACE_MORPHOLOGY.to_owned(),
                major: MORPHOLOGY_MAJOR,
                minor: MORPHOLOGY_MINOR,
            },
            InterfaceRequirement {
                name: IFACE_RUN_CONFIG.to_owned(),
                major: RUN_CONFIG_MAJOR,
                minor: RUN_CONFIG_MINOR,
            },
            InterfaceRequirement {
                name: IFACE_LOCALE.to_owned(),
                major: LOCALE_MAJOR,
                minor: LOCALE_MINOR,
            },
        ];
        assert!(
            CallbackPlugin::from_meta_bytes(&meta_bytes_for(vec![supported]), |_| empty_response())
                .is_ok()
        );

        // Oversized metadata is rejected before parsing.
        let oversized = vec![0u8; MAX_PLUGIN_META_BYTES + 1];
        assert!(CallbackPlugin::from_meta_bytes(&oversized, |_| empty_response()).is_err());
    }

    #[test]
    fn callback_plugin_rejects_malformed_responses_invalid_spans_and_inactive_rules() {
        let meta = meta_bytes_for(vec![wire_rule(
            "acme/fix",
            WireSeverity::Warning,
            WireApplicability::Universal,
        )]);
        let ast = parse("foo\n").unwrap();
        let ast_bytes = tzlint_ast::to_archive(&ast).unwrap();

        let malformed =
            CallbackPlugin::from_meta_bytes(&meta, |_: &[u8]| Ok(b"not a TZLD response".to_vec()))
                .unwrap();
        assert!(malformed.lint_archive(ast_bytes.as_slice(), None).is_err());

        let truncated = CallbackPlugin::from_meta_bytes(&meta, |_: &[u8]| {
            let mut response = encode_response_directory(&LintResponseV1 {
                diagnostics: Vec::new(),
                error: None,
            })
            .unwrap()
            .as_slice()
            .to_vec();
            response.truncate(response.len() / 2);
            Ok(response)
        })
        .unwrap();
        assert!(truncated.lint_archive(ast_bytes.as_slice(), None).is_err());

        let reported = CallbackPlugin::from_meta_bytes(&meta, |_: &[u8]| {
            encode_response_directory(&LintResponseV1 {
                diagnostics: Vec::new(),
                error: Some(String::from("plugin boom")),
            })
            .map(|aligned| aligned.as_slice().to_vec())
            .map_err(|error| error.to_string())
        })
        .unwrap();
        let error = reported
            .lint_archive(ast_bytes.as_slice(), None)
            .unwrap_err();
        assert!(error.contains("plugin boom"), "{error}");

        let inverted = CallbackPlugin::from_meta_bytes(&meta, |_: &[u8]| {
            response_from_diagnostics(vec![WireDiagnostic {
                rule_id: String::from("acme/fix"),
                severity: WireSeverity::Warning,
                span: Span::new(3, 1),
                message: String::from("inverted"),
                fixes: Vec::new(),
            }])
        })
        .unwrap();
        assert!(inverted.lint_archive(ast_bytes.as_slice(), None).is_err());

        let inverted_fix = CallbackPlugin::from_meta_bytes(&meta, |_: &[u8]| {
            response_from_diagnostics(vec![WireDiagnostic {
                rule_id: String::from("acme/fix"),
                severity: WireSeverity::Warning,
                span: Span::new(0, 3),
                message: String::from("inverted fix"),
                fixes: vec![WireFix {
                    span: Span::new(2, 1),
                    replacement: String::from("x"),
                }],
            }])
        })
        .unwrap();
        assert!(
            inverted_fix
                .lint_archive(ast_bytes.as_slice(), None)
                .is_err()
        );

        // Out-of-bounds span is rejected.
        let out_of_bounds = CallbackPlugin::from_meta_bytes(&meta, |_: &[u8]| {
            response_from_diagnostics(vec![WireDiagnostic {
                rule_id: String::from("acme/fix"),
                severity: WireSeverity::Warning,
                span: Span::new(0, 999),
                message: String::from("oob"),
                fixes: Vec::new(),
            }])
        })
        .unwrap();
        assert!(
            out_of_bounds
                .lint_archive(ast_bytes.as_slice(), None)
                .is_err()
        );

        // Non-UTF-8 boundary span is rejected.
        let ja_ast = parse("あ\n").unwrap();
        let ja_ast_bytes = tzlint_ast::to_archive(&ja_ast).unwrap();
        let mid_utf8 = CallbackPlugin::from_meta_bytes(&meta, |_: &[u8]| {
            response_from_diagnostics(vec![WireDiagnostic {
                rule_id: String::from("acme/fix"),
                severity: WireSeverity::Warning,
                span: Span::new(0, 1),
                message: String::from("mid-utf8"),
                fixes: Vec::new(),
            }])
        })
        .unwrap();
        assert!(
            mid_utf8
                .lint_archive(ja_ast_bytes.as_slice(), None)
                .is_err()
        );

        // Diagnostic for an inactive or undeclared rule_id is rejected (matching native host).
        let unexpected_rule = CallbackPlugin::from_meta_bytes(&meta, |_: &[u8]| {
            response_from_diagnostics(vec![WireDiagnostic {
                rule_id: String::from("acme/other"),
                severity: WireSeverity::Warning,
                span: Span::new(0, 3),
                message: String::from("wrong rule"),
                fixes: Vec::new(),
            }])
        })
        .unwrap();
        assert!(
            unexpected_rule
                .lint_archive(ast_bytes.as_slice(), None)
                .is_err()
        );

        // Through the public linter surface, a malformed response becomes an error, not a panic.
        let broken_plugin =
            CallbackPlugin::from_meta_bytes(&meta, |_: &[u8]| Ok(b"not a TZLD response".to_vec()))
                .unwrap();
        let mut linter = Linter::from_config_json(
            r#"{ "default-rules": false, "rules": { "acme/fix": true } }"#,
        )
        .unwrap();
        linter.register_plugin(Arc::new(broken_plugin));
        assert!(linter.lint_text("foo\n").is_err());
    }
}
