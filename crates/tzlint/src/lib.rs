//! `tzlint` — the embeddable Rust facade for TsuzuLint.
//!
//! [`Linter`] is the small stable embedding surface: build it from a JSON config (or take the
//! default), then lint Markdown text in memory. It resolves the built-in rule set from the config
//! through [`resolve_rules`] — the single source used by the CLI and the WebAssembly bindings —
//! and scopes it to the config's document language, so the library, CLI, and wasm entry points
//! report identical diagnostics for identical input. Enable the `morphology` feature to bundle
//! the Japanese morphology backend and register a dictionary with
//! [`Linter::register_dictionary`].

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::Arc;

use serde_json::Value;
use tzlint_core::{
    ConfigError, ConfigFormat, MorphologyRegistry, ParseError, ProcessorConfig, RegionRules,
    Registry, RuleSetting, lint_document, resolve_plugins_with_locale,
};
#[cfg(feature = "morphology")]
use tzlint_pdk::MorphologyError;
use tzlint_pdk::{Rule, RuleId, Severity};
use tzlint_rules::{RULE_IDS, build_rule_with_locale, is_default_off};

pub use tzlint_core::{
    Config, DEFAULT_JA_DICT, DefaultDict, PluginRule, PluginRuleConfig, default_dictionary,
};
pub use tzlint_pdk::Diagnostic;
pub use tzlint_rules::MessageLocale;

/// Why building or running a [`Linter`] failed.
#[derive(Debug)]
pub enum Error {
    /// The config JSON did not parse or failed validation.
    Config(ConfigError),
    /// The document could not be processed.
    Lint(ParseError),
    /// Serializing diagnostics to JSON failed.
    Json(serde_json::Error),
    /// [`Linter::register_dictionary`] was given a language with no backend.
    #[cfg(feature = "morphology")]
    UnsupportedLanguage(String),
    /// [`Linter::register_dictionary`] was given a malformed dictionary pin.
    #[cfg(feature = "morphology")]
    InvalidPin(String),
    /// The dictionary blob failed pin verification or decompression.
    #[cfg(feature = "morphology")]
    Dictionary(tzlint_core::DictError),
    /// The morphology backend rejected the decompressed dictionary.
    #[cfg(feature = "morphology")]
    Morphology(MorphologyError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Config(e) => write!(f, "{e}"),
            Error::Lint(e) => write!(f, "{e}"),
            Error::Json(e) => write!(f, "failed to serialize diagnostics: {e}"),
            #[cfg(feature = "morphology")]
            Error::UnsupportedLanguage(lang) => {
                write!(f, "unsupported morphology language '{lang}' (only 'ja')")
            }
            #[cfg(feature = "morphology")]
            Error::InvalidPin(message) => write!(f, "{message}"),
            #[cfg(feature = "morphology")]
            Error::Dictionary(e) => write!(f, "{e}"),
            #[cfg(feature = "morphology")]
            Error::Morphology(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Config(e) => Some(e),
            Error::Lint(e) => Some(e),
            Error::Json(e) => Some(e),
            #[cfg(feature = "morphology")]
            Error::Dictionary(e) => Some(e),
            #[cfg(feature = "morphology")]
            Error::Morphology(_) | Error::UnsupportedLanguage(_) | Error::InvalidPin(_) => None,
        }
    }
}

impl From<ConfigError> for Error {
    fn from(error: ConfigError) -> Self {
        Error::Config(error)
    }
}

impl From<ParseError> for Error {
    fn from(error: ParseError) -> Self {
        Error::Lint(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Error::Json(error)
    }
}

#[cfg(feature = "morphology")]
impl From<tzlint_core::DictError> for Error {
    fn from(error: tzlint_core::DictError) -> Self {
        Error::Dictionary(error)
    }
}

#[cfg(feature = "morphology")]
impl From<MorphologyError> for Error {
    fn from(error: MorphologyError) -> Self {
        Error::Morphology(error)
    }
}

/// Canonicalize a rule-settings map's keys to canonical rule ids (aliases such as `MD001`
/// become `heading-increment`); unknown ids pass through unchanged. When one layer spells
/// the same rule both ways, the canonical spelling wins within that layer.
fn canonicalize_rule_settings(
    rules: &BTreeMap<RuleId, RuleSetting>,
) -> BTreeMap<RuleId, RuleSetting> {
    let mut out = BTreeMap::new();
    for canonical_only in [false, true] {
        for (key, setting) in rules {
            let canonical = tzlint_rules::resolve_rule_id(key.as_str());
            if (canonical == key.as_str()) == canonical_only {
                out.insert(RuleId::from(canonical), setting.clone());
            }
        }
    }
    out
}

/// Layer `overlay` over `base` (overlay wins), canonicalizing each layer's keys first so
/// the same rule spelled by alias in one layer and canonical id in the other still
/// resolves by layer precedence rather than map iteration order. This is the one merge the
/// CLI column overlays and the facade resolver share.
#[must_use]
pub fn merge_rule_settings(
    base: &BTreeMap<RuleId, RuleSetting>,
    overlay: &BTreeMap<RuleId, RuleSetting>,
) -> BTreeMap<RuleId, RuleSetting> {
    let mut merged = canonicalize_rule_settings(base);
    for (key, setting) in canonicalize_rule_settings(overlay) {
        merged.insert(key, setting);
    }
    merged
}

/// The diagnostic locale selected by `config`: English when
/// [`Config::prefers_english_messages`] says so, Japanese otherwise.
#[must_use]
pub fn message_locale_for(config: &Config) -> MessageLocale {
    MessageLocale::from_config(config)
}

/// Build the boxed rule set for an explicit rule-settings map in opt-out mode (the default):
/// every built-in default-on rule is on unless turned off, and each rule uses its configured
/// options/severity. Rule ids and their markdownlint aliases (`MD001`, …) resolve to the
/// canonical id.
#[must_use]
pub fn resolve_rules_from_map(rules: &BTreeMap<RuleId, RuleSetting>) -> Vec<Box<dyn Rule>> {
    resolve_rules_from_map_with_default(rules, true)
}

/// Build the boxed rule set for an explicit rule-settings map under the given `default_rules`
/// activation mode, using Japanese diagnostics (the backwards-compatible default).
///
/// When `default_rules` is `true`, every built-in default-on rule is on unless a setting turns
/// it off. When `false` (opt-in mode), only rules present as [`RuleSetting::On`] are constructed;
/// absent rules stay off. Rule ids and their markdownlint aliases (`MD001`, …) resolve to the
/// canonical id.
#[must_use]
pub fn resolve_rules_from_map_with_default(
    rules: &BTreeMap<RuleId, RuleSetting>,
    default_rules: bool,
) -> Vec<Box<dyn Rule>> {
    resolve_rules_from_map_with_locale(rules, default_rules, MessageLocale::Ja)
}

/// Build the boxed rule set for an explicit rule-settings map under the given `default_rules`
/// activation mode, using `locale` for localizable diagnostic messages.
///
/// When `default_rules` is `true`, every built-in default-on rule is on unless a setting turns
/// it off. When `false` (opt-in mode), only rules present as [`RuleSetting::On`] are constructed;
/// absent rules stay off. Rule ids and their markdownlint aliases (`MD001`, …) resolve to the
/// canonical id.
#[must_use]
pub fn resolve_rules_from_map_with_locale(
    rules: &BTreeMap<RuleId, RuleSetting>,
    default_rules: bool,
    locale: MessageLocale,
) -> Vec<Box<dyn Rule>> {
    let canonical = canonicalize_rule_settings(rules);
    RULE_IDS
        .iter()
        .filter_map(|id| {
            let key = RuleId::from(*id);
            let setting = canonical.get(&key);
            match setting {
                Some(RuleSetting::Off) => None,
                Some(RuleSetting::On { severity, options }) => {
                    build_rule_with_locale(id, options, *severity, locale)
                }
                None => {
                    if !default_rules || is_default_off(id) {
                        None
                    } else {
                        build_rule_with_locale(id, &Value::Null, None, locale)
                    }
                }
            }
        })
        .collect()
}

/// Build the boxed rule set to run for `config` (in [`RULE_IDS`] order): every built-in rule
/// except those a `config.rules` entry turns off when `default_rules` is `true`, or only the
/// rules enabled through `config.rules`/presets when `default_rules` is `false`. Each is
/// constructed with its configured options, severity, and diagnostic locale. This is the
/// unscoped set; callers that lint a document scope it to the document language (see
/// [`Linter`]).
#[must_use]
pub fn resolve_rules(config: &Config) -> Vec<Box<dyn Rule>> {
    resolve_rules_from_map_with_locale(
        &config.rules,
        config.default_rules,
        message_locale_for(config),
    )
}

/// The embeddable linter: a resolved [`Config`] plus the built-in rule/processor registries,
/// registered plugins (and, in the `morphology` build, an injected morphology registry).
pub struct Linter {
    config: Config,
    registry: Registry,
    plugins: Vec<Arc<dyn PluginRule>>,
    #[cfg(feature = "morphology")]
    morphology: MorphologyRegistry,
}

impl Default for Linter {
    fn default() -> Self {
        Linter {
            config: Config::default(),
            registry: Registry::with_builtins(),
            plugins: Vec::new(),
            #[cfg(feature = "morphology")]
            morphology: MorphologyRegistry::new(),
        }
    }
}

impl Linter {
    /// Build a linter with the default config: every built-in rule on, no document language
    /// pinned (so only language-neutral rules run until the config sets one).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a linter from a JSON config string. An empty or whitespace-only string is the
    /// default config.
    ///
    /// # Errors
    ///
    /// [`Error::Config`] when the JSON does not parse or fails validation.
    pub fn from_config_json(config_json: &str) -> Result<Self, Error> {
        let config = if config_json.trim().is_empty() {
            Config::default()
        } else {
            Config::parse(config_json, ConfigFormat::Json)?
        };
        Ok(Linter {
            config,
            registry: Registry::with_builtins(),
            plugins: Vec::new(),
            #[cfg(feature = "morphology")]
            morphology: MorphologyRegistry::new(),
        })
    }

    /// Register a compiled [`PluginRule`] (single-rule or multi-rule pack) to run alongside
    /// built-in rules during [`lint_text`](Self::lint_text), [`lint_to_json`](Self::lint_to_json),
    /// and [`fix_text`](Self::fix_text).
    ///
    /// Rules in the pack honor [`RuleMeta::is_default_enabled`](tzlint_pdk::RuleMeta::is_default_enabled),
    /// `config.rules` enable/disable settings, language applicability, `severity` overrides, and
    /// `options` via [`PluginRule::lint_archive_with_config`]. Adapters that override
    /// `lint_archive_with_config` execute only active rules with runtime options; adapters that
    /// rely on the default fallback post-filter diagnostics and apply severity overrides (with
    /// pre-baked options).
    ///
    /// This backwards-compatible method does not validate rule IDs. Use
    /// [`try_register_plugin`](Self::try_register_plugin) to reject empty IDs, duplicate IDs, and
    /// collisions with built-in rules.
    pub fn register_plugin(&mut self, plugin: Arc<dyn PluginRule>) {
        self.plugins.push(plugin);
    }

    /// Register a compiled [`PluginRule`] after validating every rule ID it declares.
    ///
    /// Mirrors the CLI plugin loader: rejects empty/whitespace-only rule IDs, any ID whose
    /// canonical resolution (including built-in aliases such as `ja-prh` and `MD001`) matches a
    /// built-in rule, and duplicate IDs either within the incoming plugin or colliding with an
    /// already-registered plugin.
    ///
    /// # Errors
    ///
    /// Returns a message describing the first invalid or colliding rule ID. No state changes on
    /// error.
    pub fn try_register_plugin(&mut self, plugin: Arc<dyn PluginRule>) -> Result<(), String> {
        let mut seen: HashSet<String> = HashSet::new();
        for existing in &self.plugins {
            for meta in existing.metas() {
                seen.insert(meta.id.as_str().to_owned());
            }
        }
        for meta in plugin.metas() {
            let id = meta.id.as_str();
            if id.trim().is_empty() {
                return Err(String::from("plugin has an empty rule id"));
            }
            let canonical = tzlint_rules::resolve_rule_id(id);
            if RULE_IDS.contains(&canonical) {
                return Err(format!(
                    "plugin rule id `{id}` collides with a built-in rule"
                ));
            }
            if !seen.insert(id.to_owned()) {
                return Err(format!("duplicate plugin rule id `{id}`"));
            }
        }
        self.plugins.push(plugin);
        Ok(())
    }

    /// Lint a Markdown document, returning its diagnostics in the engine's stable order.
    ///
    /// Rules are scoped to `config.document_lang()`: a language-scoped rule runs only when the
    /// config pins a matching language, exactly as through the CLI.
    ///
    /// # Errors
    ///
    /// [`Error::Lint`] when the document cannot be processed.
    pub fn lint_text(&self, text: &str) -> Result<Vec<Diagnostic>, Error> {
        lint_document(
            Some("md"),
            text,
            &self.registry,
            &ProcessorConfig::default(),
            &self.region_rules(),
            self.morphology_ref(),
        )
        .map_err(Error::from)
    }

    /// Lint a Markdown document, returning the diagnostics as a JSON array string.
    ///
    /// # Errors
    ///
    /// [`Error::Lint`] or [`Error::Json`] on failure.
    pub fn lint_to_json(&self, text: &str) -> Result<String, Error> {
        Ok(diagnostics_to_json(&self.lint_text(text)?)?)
    }

    /// Lint a Markdown document and apply its autofixes to a fixpoint, returning the fixed
    /// text. A document that cannot be processed is returned unchanged.
    ///
    /// # Errors
    ///
    /// Never fails today (the core fix engine leaves an unprocessable document unchanged);
    /// the `Result` keeps the signature aligned with the other entry points.
    pub fn fix_text(&self, text: &str) -> Result<String, Error> {
        Ok(tzlint_core::fix(
            Some("md"),
            text,
            &self.registry,
            &ProcessorConfig::default(),
            &self.region_rules(),
            self.morphology_ref(),
        ))
    }

    fn region_rules(&self) -> RegionRules {
        let lang = self.config.document_lang();
        let rules: Vec<Box<dyn Rule>> = resolve_rules(&self.config)
            .into_iter()
            .filter(|rule| rule.meta().applies_to(lang))
            .collect();
        let plugins = resolve_plugins_with_locale(
            &self.config.rules,
            lang,
            &self.plugins,
            Some(self.config.resolved_message_language()),
        );
        RegionRules::base_only(rules)
            .with_plugins(plugins)
            .with_filters(self.config.filters.clone())
            .with_rule_id_resolver(tzlint_rules::resolve_rule_id)
    }

    #[cfg(feature = "morphology")]
    fn morphology_ref(&self) -> Option<&MorphologyRegistry> {
        Some(&self.morphology)
    }

    #[cfg(not(feature = "morphology"))]
    #[allow(clippy::unused_self)]
    fn morphology_ref(&self) -> Option<&MorphologyRegistry> {
        None
    }

    /// Register a Japanese dictionary from its hash-pinned, **compressed** container bytes (handed
    /// in by the host, which owns fetching and caching), so morphology-dependent rules fire.
    /// Available in the `morphology` build only.
    ///
    /// The bytes are verified against `pin_hex` and decompressed before being bridged into a
    /// provider — a wrong pin, malformed pin, or undecodable dictionary is an error, never a panic.
    ///
    /// # Errors
    ///
    /// An unsupported language, a malformed/mismatched pin, or an undecodable dictionary.
    #[cfg(feature = "morphology")]
    pub fn register_dictionary(
        &mut self,
        lang: &str,
        compressed: &[u8],
        pin_hex: &str,
    ) -> Result<(), Error> {
        use tzlint_core::DictId;
        if default_dictionary(lang).is_none() {
            return Err(Error::UnsupportedLanguage(lang.to_string()));
        }
        let pin = decode_pin(pin_hex)?;
        let bytes = tzlint_core::decompress_dictionary(compressed, &pin)?;
        let provider = tzlint_morphology_native::LinderaProvider::from_dictionary_bytes(&bytes)?;
        self.morphology
            .insert(Box::new(provider), DictId::from_pin(pin));
        Ok(())
    }
}

#[derive(serde::Serialize)]
struct DiagnosticJson<'a> {
    #[serde(rename = "ruleId")]
    rule_id: &'a str,
    severity: &'static str,
    message: &'a str,
    start: u32,
    end: u32,
}

struct DiagnosticsWrapper<'a>(&'a [Diagnostic]);

impl serde::Serialize for DiagnosticsWrapper<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.collect_seq(self.0.iter().map(|d| DiagnosticJson {
            rule_id: d.rule_id.as_str(),
            severity: severity_str(d.severity),
            message: d.message.as_str(),
            start: d.span.start,
            end: d.span.end,
        }))
    }
}

fn diagnostics_to_json(diagnostics: &[Diagnostic]) -> Result<String, serde_json::Error> {
    serde_json::to_string(&DiagnosticsWrapper(diagnostics))
}

fn severity_str(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
        Severity::Hint => "hint",
    }
}

#[cfg(feature = "morphology")]
fn decode_pin(hex: &str) -> Result<[u8; 32], Error> {
    if hex.len() != 64 {
        return Err(Error::InvalidPin(
            "dictionary pin must be 64 hexadecimal characters".to_string(),
        ));
    }
    blake3::Hash::from_hex(hex)
        .map(|hash| *hash.as_bytes())
        .map_err(|_| Error::InvalidPin("dictionary pin has a non-hex character".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule_ids(linter: &Linter, text: &str) -> Vec<String> {
        linter
            .lint_text(text)
            .unwrap()
            .iter()
            .map(|d| d.rule_id.as_str().to_string())
            .collect()
    }

    #[test]
    fn default_config_lints_a_known_bad_sample() {
        // No language pinned: language-neutral rules still run, so a document with no H1 fires.
        let ids = rule_ids(&Linter::new(), "本文だけの文です。\n");
        assert!(ids.iter().any(|id| id == "first-line-h1"), "{ids:?}");
    }

    #[test]
    fn ja_config_lints_halfwidth_kana() {
        // `no-hankaku-kana` is JA-scoped, so the config pins the language it applies to.
        let linter = Linter::from_config_json(r#"{ "language": "ja" }"#).unwrap();
        let ids = rule_ids(&linter, "ﾊﾛｰ\n");
        assert!(ids.iter().any(|id| id == "no-hankaku-kana"), "{ids:?}");
    }

    #[test]
    fn an_unset_language_scopes_out_ja_only_rules() {
        let ids = rule_ids(&Linter::new(), "ﾊﾛｰ\n");
        assert!(
            !ids.iter().any(|id| id == "no-hankaku-kana"),
            "a JA-only rule must not fire on untagged text: {ids:?}"
        );
    }

    #[test]
    fn a_blank_config_is_the_default() {
        let linter = Linter::from_config_json("   ").unwrap();
        assert!(rule_ids(&linter, "本文だけの文です。\n").contains(&"first-line-h1".to_string()));
    }

    #[test]
    fn disabling_a_rule_via_config_json_removes_it() {
        let linter = Linter::from_config_json(
            r#"{ "language": "ja", "rules": { "no-hankaku-kana": false } }"#,
        )
        .unwrap();
        assert_eq!(linter.lint_to_json("# 見出し\n\nﾊﾛｰ\n").unwrap(), "[]");
    }

    #[test]
    fn an_invalid_config_json_is_an_error() {
        match Linter::from_config_json("{ not json") {
            Err(Error::Config(_)) => {}
            Err(other) => panic!("expected a config error, got {other}"),
            Ok(_) => panic!("expected a config error, got a linter"),
        }
    }

    #[test]
    fn clean_text_yields_no_diagnostics() {
        let linter = Linter::from_config_json(r#"{ "language": "ja" }"#).unwrap();
        assert!(linter.lint_text("# 見出し\n\n本文。\n").unwrap().is_empty());
    }

    #[test]
    fn options_and_severity_override_are_applied() {
        let linter = Linter::from_config_json(
            r#"{ "language": "ja", "rules": { "max-ten": { "severity": "error", "options": { "max": 0 } } } }"#,
        )
        .unwrap();
        let diags = linter.lint_text("あれ、これ、それ。\n").unwrap();
        assert!(
            diags
                .iter()
                .any(|d| d.rule_id.as_str() == "max-ten" && d.severity == Severity::Error),
            "{diags:?}"
        );
        let json = linter.lint_to_json("あれ、これ、それ。\n").unwrap();
        assert!(json.contains("\"severity\":\"error\""), "{json}");
    }

    #[test]
    fn fix_text_applies_autofixes() {
        let linter = Linter::from_config_json(
            r#"{ "language": "ja", "rules": { "ja-prh": { "options": { "terms": [{ "expected": "JavaScript", "pattern": "Javascript" }] } } } }"#,
        )
        .unwrap();
        let fixed = linter.fix_text("# 見出し\n\nJavascriptを使う。\n").unwrap();
        assert_eq!(fixed, "# 見出し\n\nJavaScriptを使う。\n");
    }

    #[test]
    fn severity_renders_every_variant() {
        assert_eq!(severity_str(Severity::Error), "error");
        assert_eq!(severity_str(Severity::Warning), "warning");
        assert_eq!(severity_str(Severity::Info), "info");
        assert_eq!(severity_str(Severity::Hint), "hint");
    }

    fn settings(entries: &[(&str, RuleSetting)]) -> BTreeMap<RuleId, RuleSetting> {
        entries
            .iter()
            .map(|(id, s)| (RuleId::from(*id), s.clone()))
            .collect()
    }

    fn resolved_ids(rules: &BTreeMap<RuleId, RuleSetting>) -> Vec<String> {
        resolve_rules_from_map(rules)
            .iter()
            .map(|r| r.meta().id.as_str().to_string())
            .collect()
    }

    #[test]
    fn overlay_wins_across_alias_spellings() {
        // Base off by alias, overlay on by canonical id (and the reverse): the overlay
        // layer must win either way.
        let merged = merge_rule_settings(
            &settings(&[("MD001", RuleSetting::Off)]),
            &settings(&[(
                "heading-increment",
                RuleSetting::On {
                    severity: None,
                    options: Value::Null,
                },
            )]),
        );
        assert!(
            resolved_ids(&merged)
                .iter()
                .any(|id| id == "heading-increment")
        );
        let merged = merge_rule_settings(
            &settings(&[("heading-increment", RuleSetting::Off)]),
            &settings(&[(
                "MD001",
                RuleSetting::On {
                    severity: None,
                    options: Value::Null,
                },
            )]),
        );
        assert!(
            resolved_ids(&merged)
                .iter()
                .any(|id| id == "heading-increment")
        );
        // And an overlay disabling by alias beats a base enabling by canonical id.
        let merged = merge_rule_settings(
            &settings(&[(
                "heading-increment",
                RuleSetting::On {
                    severity: None,
                    options: Value::Null,
                },
            )]),
            &settings(&[("MD001", RuleSetting::Off)]),
        );
        assert!(
            !resolved_ids(&merged)
                .iter()
                .any(|id| id == "heading-increment")
        );
    }

    #[test]
    fn same_layer_canonical_spelling_wins_over_alias() {
        let rules = settings(&[
            ("MD009", RuleSetting::Off),
            (
                "no-trailing-spaces",
                RuleSetting::On {
                    severity: None,
                    options: Value::Null,
                },
            ),
        ]);
        assert!(
            resolved_ids(&rules)
                .iter()
                .any(|id| id == "no-trailing-spaces")
        );
    }

    #[test]
    fn default_rules_false_runs_no_builtins_with_empty_rules() {
        let config = Config::parse(r#"{"default-rules":false}"#, ConfigFormat::Json).unwrap();
        assert!(resolve_rules(&config).is_empty());
        let linter = Linter::from_config_json(r#"{"default-rules":false}"#).unwrap();
        assert!(
            rule_ids(&linter, "本文だけの文です。\n").is_empty(),
            "opt-in mode with no enabled rules must run nothing"
        );
    }

    #[test]
    fn default_rules_false_runs_only_explicitly_enabled_rules() {
        for rule_key in ["prh", "ja-prh"] {
            let json = format!(
                r#"{{
                    "default-rules": false,
                    "language": "ja",
                    "rules": {{
                        "{rule_key}": {{
                            "options": {{
                                "terms": [{{ "expected": "JavaScript", "pattern": "Javascript" }}]
                            }}
                        }}
                    }}
                }}"#
            );
            let config = Config::parse(&json, ConfigFormat::Json).unwrap();
            let ids: Vec<String> = resolve_rules(&config)
                .iter()
                .map(|r| r.meta().id.as_str().to_string())
                .collect();
            assert_eq!(ids, vec!["prh"], "rule_key={rule_key}");
            let linter = Linter::from_config_json(&json).unwrap();
            let diagnostics = linter.lint_text("Javascriptを使う。\n").unwrap();
            assert_eq!(
                diagnostics
                    .iter()
                    .map(|d| d.rule_id.as_str())
                    .collect::<Vec<_>>(),
                vec!["prh"],
                "only the explicitly enabled rule should run (rule_key={rule_key})"
            );
        }
    }

    #[test]
    fn default_rules_false_with_selected_presets_runs_only_their_rules() {
        let technical = Config::parse(
            r#"{"default-rules":false,"extends":"ja-technical-writing"}"#,
            ConfigFormat::Json,
        )
        .unwrap();
        let technical_ids: BTreeMap<String, ()> = resolve_rules(&technical)
            .iter()
            .map(|r| (r.meta().id.as_str().to_string(), ()))
            .collect();
        assert_eq!(technical_ids.len(), 24, "ja-technical-writing has 24 rules");

        let combined = Config::parse(
            r#"{"default-rules":false,"extends":["ja-technical-writing","ja-spacing"]}"#,
            ConfigFormat::Json,
        )
        .unwrap();
        let combined_ids: BTreeMap<String, ()> = resolve_rules(&combined)
            .iter()
            .map(|r| (r.meta().id.as_str().to_string(), ()))
            .collect();
        assert_eq!(combined_ids.len(), 31, "24 technical + 7 spacing rules");
        for id in [
            "sentence-length",
            "ja-space-between-half-and-full-width",
            "ja-space-around-code",
            "ja-space-around-link",
            "ja-space-after-exclamation",
            "ja-space-after-question",
            "ja-no-space-between-full-width",
            "ja-no-space-around-parentheses",
        ] {
            assert!(combined_ids.contains_key(id), "missing {id}");
        }
    }

    #[test]
    fn resolve_rules_honours_an_md_alias_disable() {
        // Disabling via the markdownlint alias removes the canonical rule (shared resolver).
        let config =
            Config::parse(r#"{ "rules": { "MD009": false } }"#, ConfigFormat::Json).unwrap();
        let ids: Vec<String> = resolve_rules(&config)
            .iter()
            .map(|r| r.meta().id.as_str().to_string())
            .collect();
        assert!(!ids.iter().any(|id| id == "no-trailing-spaces"), "{ids:?}");
    }

    use tzlint_pdk::RuleMeta;

    struct MockPlugin {
        metas: Vec<RuleMeta>,
        diagnostics: Vec<Diagnostic>,
    }

    impl PluginRule for MockPlugin {
        fn metas(&self) -> &[RuleMeta] {
            &self.metas
        }

        fn lint_archive(
            &self,
            _ast_archive: &[u8],
            _morphology_archive: Option<&[u8]>,
        ) -> Result<Vec<Diagnostic>, String> {
            Ok(self.diagnostics.clone())
        }
    }

    #[test]
    fn linter_forwards_resolved_message_language_to_plugins() {
        struct LocaleRecordingPlugin {
            meta: RuleMeta,
            seen: std::sync::Mutex<Vec<Option<String>>>,
        }
        impl PluginRule for LocaleRecordingPlugin {
            fn metas(&self) -> &[RuleMeta] {
                std::slice::from_ref(&self.meta)
            }
            fn lint_archive(
                &self,
                _ast_archive: &[u8],
                _morphology_archive: Option<&[u8]>,
            ) -> Result<Vec<Diagnostic>, String> {
                Err(String::from(
                    "lint_archive fallback must not be called when lint_archive_with_options is overridden",
                ))
            }
            fn lint_archive_with_options(
                &self,
                _ast_archive: &[u8],
                _morphology_archive: Option<&[u8]>,
                active: &[PluginRuleConfig],
                message_language: Option<&str>,
            ) -> Result<Vec<Diagnostic>, String> {
                self.seen
                    .lock()
                    .unwrap()
                    .push(message_language.map(str::to_owned));
                let span = tzlint_core::parse("x\n")
                    .unwrap()
                    .nodes
                    .first()
                    .unwrap()
                    .span;
                Ok(active
                    .iter()
                    .map(|cfg| Diagnostic::new(cfg.rule_id.clone(), cfg.severity, span, "locale"))
                    .collect())
            }
        }

        for (config_json, expected) in [
            (r#"{ "message-language": "en" }"#, "en"),
            (r#"{ "language": "ko" }"#, "en"),
            (r#"{ "language": "ja" }"#, "ja"),
            (r#"{}"#, "ja"),
        ] {
            let plugin = Arc::new(LocaleRecordingPlugin {
                meta: RuleMeta::new("acme/locale", Severity::Warning, Vec::new()),
                seen: std::sync::Mutex::new(Vec::new()),
            });
            let mut linter = Linter::from_config_json(config_json).unwrap();
            linter.register_plugin(Arc::clone(&plugin) as Arc<dyn PluginRule>);
            let diags = linter.lint_text("x\n").unwrap();
            assert!(
                diags.iter().any(|d| d.rule_id.as_str() == "acme/locale"),
                "config={config_json}: {diags:?}"
            );
            let seen = plugin.seen.lock().unwrap().clone();
            assert_eq!(
                seen,
                vec![Some(String::from(expected))],
                "config={config_json}"
            );
        }
    }

    #[test]
    fn register_plugin_runs_single_rule_diagnostics_autofix_and_config() {
        let span = tzlint_core::parse("foo")
            .unwrap()
            .nodes
            .first()
            .unwrap()
            .span;
        let plugin = MockPlugin {
            metas: vec![RuleMeta::new("acme/fix", Severity::Warning, Vec::new())],
            diagnostics: vec![
                Diagnostic::new("acme/fix", Severity::Warning, span, "replace foo")
                    .with_fix(tzlint_pdk::Fix::replace(span, "bar")),
            ],
        };

        let mut linter = Linter::from_config_json(r#"{ "rules": { "acme/fix": true } }"#).unwrap();
        linter.register_plugin(Arc::new(plugin));
        let diags = linter.lint_text("foo\n").unwrap();
        assert!(
            diags.iter().any(|d| d.rule_id.as_str() == "acme/fix"),
            "plugin diagnostic missing: {diags:?}"
        );
        let json = linter.lint_to_json("foo\n").unwrap();
        assert!(json.contains("\"ruleId\":\"acme/fix\""), "{json}");
        assert_eq!(linter.fix_text("foo\n").unwrap(), "bar\n");

        let off_plugin = MockPlugin {
            metas: vec![RuleMeta::new("acme/fix", Severity::Warning, Vec::new())],
            diagnostics: vec![Diagnostic::new(
                "acme/fix",
                Severity::Warning,
                span,
                "replace foo",
            )],
        };
        let mut off_linter =
            Linter::from_config_json(r#"{ "rules": { "acme/fix": false } }"#).unwrap();
        off_linter.register_plugin(Arc::new(off_plugin));
        let off_diags = off_linter.lint_text("foo\n").unwrap();
        assert!(
            !off_diags.iter().any(|d| d.rule_id.as_str() == "acme/fix"),
            "disabled plugin rule must not run: {off_diags:?}"
        );

        let severity_plugin = MockPlugin {
            metas: vec![RuleMeta::new("acme/fix", Severity::Warning, Vec::new())],
            diagnostics: vec![Diagnostic::new(
                "acme/fix",
                Severity::Warning,
                span,
                "replace foo",
            )],
        };
        let mut severity_linter =
            Linter::from_config_json(r#"{ "rules": { "acme/fix": { "severity": "error" } } }"#)
                .unwrap();
        severity_linter.register_plugin(Arc::new(severity_plugin));
        let severity_diags = severity_linter.lint_text("foo\n").unwrap();
        assert!(
            severity_diags
                .iter()
                .any(|d| d.rule_id.as_str() == "acme/fix" && d.severity == Severity::Error),
            "severity override not applied: {severity_diags:?}"
        );
    }

    #[test]
    fn register_plugin_dispatches_multi_rule_pack_with_config_and_fix() {
        let span = tzlint_core::parse("foo")
            .unwrap()
            .nodes
            .first()
            .unwrap()
            .span;
        let plugin = MockPlugin {
            metas: vec![
                RuleMeta::new("acme/keep", Severity::Warning, Vec::new()),
                RuleMeta::new("acme/off", Severity::Warning, Vec::new()),
                RuleMeta::new("acme/err", Severity::Warning, Vec::new()),
            ],
            diagnostics: vec![
                Diagnostic::new("acme/keep", Severity::Warning, span, "keep")
                    .with_fix(tzlint_pdk::Fix::replace(span, "bar")),
                Diagnostic::new("acme/off", Severity::Warning, span, "off"),
                Diagnostic::new("acme/err", Severity::Warning, span, "err"),
            ],
        };
        let mut linter = Linter::from_config_json(
            r#"{
                "rules": {
                    "acme/off": false,
                    "acme/err": { "severity": "error" }
                }
            }"#,
        )
        .unwrap();
        linter.register_plugin(Arc::new(plugin));
        let diags = linter.lint_text("foo\n").unwrap();
        let plugin_diags: Vec<_> = diags
            .iter()
            .filter(|d| d.rule_id.as_str().starts_with("acme/"))
            .map(|d| (d.rule_id.as_str(), d.severity))
            .collect();
        assert_eq!(
            plugin_diags,
            vec![
                ("acme/err", Severity::Error),
                ("acme/keep", Severity::Warning),
            ]
        );
        assert_eq!(linter.fix_text("foo\n").unwrap(), "bar\n");
    }

    #[test]
    fn register_plugin_scopes_single_and_multi_rule_packs_by_language() {
        let span = tzlint_core::parse("foo")
            .unwrap()
            .nodes
            .first()
            .unwrap()
            .span;
        let ja = Config::parse(r#"{ "language": "ja" }"#, ConfigFormat::Json)
            .unwrap()
            .document_lang()
            .unwrap();
        let single = MockPlugin {
            metas: vec![
                RuleMeta::new("acme/ja-single", Severity::Warning, Vec::new()).for_language(ja),
            ],
            diagnostics: vec![Diagnostic::new(
                "acme/ja-single",
                Severity::Warning,
                span,
                "ja-single",
            )],
        };
        let multi = MockPlugin {
            metas: vec![
                RuleMeta::new("acme/neutral", Severity::Warning, Vec::new()),
                RuleMeta::new("acme/ja-multi", Severity::Warning, Vec::new()).for_language(ja),
            ],
            diagnostics: vec![
                Diagnostic::new("acme/neutral", Severity::Warning, span, "neutral"),
                Diagnostic::new("acme/ja-multi", Severity::Warning, span, "ja-multi"),
            ],
        };

        let mut untagged = Linter::new();
        untagged.register_plugin(Arc::new(MockPlugin {
            metas: single.metas.clone(),
            diagnostics: single.diagnostics.clone(),
        }));
        untagged.register_plugin(Arc::new(MockPlugin {
            metas: multi.metas.clone(),
            diagnostics: multi.diagnostics.clone(),
        }));
        let untagged_ids: Vec<String> = untagged
            .lint_text("foo\n")
            .unwrap()
            .iter()
            .map(|d| d.rule_id.as_str().to_string())
            .collect();
        assert!(!untagged_ids.iter().any(|id| id == "acme/ja-single"));
        assert!(!untagged_ids.iter().any(|id| id == "acme/ja-multi"));
        assert!(untagged_ids.iter().any(|id| id == "acme/neutral"));

        let mut tagged = Linter::from_config_json(r#"{ "language": "ja" }"#).unwrap();
        tagged.register_plugin(Arc::new(single));
        tagged.register_plugin(Arc::new(multi));
        let tagged_ids: Vec<String> = tagged
            .lint_text("foo\n")
            .unwrap()
            .iter()
            .map(|d| d.rule_id.as_str().to_string())
            .collect();
        assert!(tagged_ids.iter().any(|id| id == "acme/ja-single"));
        assert!(tagged_ids.iter().any(|id| id == "acme/ja-multi"));
        assert!(tagged_ids.iter().any(|id| id == "acme/neutral"));
    }

    #[test]
    fn register_plugin_honors_default_off_skips_disabled_execution_and_propagates_options() {
        struct ConfigAwarePack {
            metas: Vec<RuleMeta>,
            span: tzlint_pdk::Fix,
        }

        impl PluginRule for ConfigAwarePack {
            fn metas(&self) -> &[RuleMeta] {
                &self.metas
            }

            fn lint_archive(
                &self,
                _ast_archive: &[u8],
                _morphology_archive: Option<&[u8]>,
            ) -> Result<Vec<Diagnostic>, String> {
                Err(String::from(
                    "lint_archive fallback must not be called when lint_archive_with_config is overridden",
                ))
            }

            fn lint_archive_with_config(
                &self,
                _ast_archive: &[u8],
                _morphology_archive: Option<&[u8]>,
                active: &[PluginRuleConfig],
            ) -> Result<Vec<Diagnostic>, String> {
                let mut out = Vec::new();
                for cfg in active {
                    if cfg.rule_id.as_str() == "acme/off-bombs" {
                        return Err(String::from("disabled rule must never execute"));
                    }
                    let msg = match &cfg.options_json {
                        Some(json) => format!("opts={json}"),
                        None => String::from("default"),
                    };
                    out.push(Diagnostic::new(
                        cfg.rule_id.clone(),
                        cfg.severity,
                        self.span.span,
                        msg,
                    ));
                }
                Ok(out)
            }
        }

        let span = tzlint_core::parse("foo")
            .unwrap()
            .nodes
            .first()
            .unwrap()
            .span;
        let pack = Arc::new(ConfigAwarePack {
            metas: vec![
                RuleMeta::new("acme/on", Severity::Warning, Vec::new()),
                RuleMeta::new("acme/opt-in", Severity::Warning, Vec::new()).default_off(),
                RuleMeta::new("acme/off-bombs", Severity::Warning, Vec::new()),
            ],
            span: tzlint_pdk::Fix::replace(span, "bar"),
        });

        // Default config: `acme/on` runs, `acme/opt-in` does NOT run, `acme/off-bombs` is disabled
        // and must never execute.
        let mut linter = Linter::from_config_json(
            r#"{
                "rules": {
                    "acme/on": { "severity": "error", "options": { "word": "TODO" } },
                    "acme/off-bombs": false
                }
            }"#,
        )
        .unwrap();
        linter.register_plugin(Arc::clone(&pack) as Arc<dyn PluginRule>);
        let diags = linter.lint_text("foo\n").unwrap();
        let plugin_diags: Vec<_> = diags
            .iter()
            .filter(|d| d.rule_id.as_str().starts_with("acme/"))
            .collect();
        assert_eq!(plugin_diags.len(), 1);
        assert_eq!(plugin_diags[0].rule_id.as_str(), "acme/on");
        assert_eq!(plugin_diags[0].severity, Severity::Error);
        assert_eq!(plugin_diags[0].message, r#"opts={"word":"TODO"}"#);

        // Explicitly enabling `acme/opt-in` turns it on while keeping `acme/off-bombs` skipped.
        let mut opt_in_linter = Linter::from_config_json(
            r#"{
                "rules": {
                    "acme/opt-in": { "options": { "replacement": "!!" } },
                    "acme/off-bombs": false
                }
            }"#,
        )
        .unwrap();
        opt_in_linter.register_plugin(pack as Arc<dyn PluginRule>);
        let opt_in_diags: Vec<_> = opt_in_linter
            .lint_text("foo\n")
            .unwrap()
            .into_iter()
            .filter(|d| d.rule_id.as_str().starts_with("acme/"))
            .collect();
        assert_eq!(opt_in_diags.len(), 2);
        assert!(opt_in_diags.iter().any(|d| {
            d.rule_id.as_str() == "acme/opt-in" && d.message == r#"opts={"replacement":"!!"}"#
        }));
    }

    #[cfg(feature = "morphology")]
    #[test]
    fn register_dictionary_rejects_bad_lang_and_pin() {
        let mut linter = Linter::from_config_json("").unwrap();
        assert!(
            linter
                .register_dictionary("ko", b"x", &"0".repeat(64))
                .is_err()
        );
        assert!(linter.register_dictionary("ja", b"x", "abc").is_err());
        let bad = format!("g{}", "0".repeat(63));
        assert!(linter.register_dictionary("ja", b"x", &bad).is_err());
        let err = linter
            .register_dictionary("ja", b"not a real dictionary", &"0".repeat(64))
            .unwrap_err();
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn facade_applies_filters_to_lint_and_fix() {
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
        let linter = Linter::from_config_json(config_json).unwrap();
        let line = "これは ダメです。";
        let source = format!(
            "# 見出し\n\n{line}\n\n> {line}\n\n<!-- tzlint-disable-next-line ja-no-space-between-full-width -->\n{line}\n\nSKIP{line}\n\n{line}\n"
        );
        let diagnostics = linter.lint_text(&source).unwrap();
        assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
        assert!(
            diagnostics
                .iter()
                .all(|d| d.rule_id.as_str() == "ja-no-space-between-full-width")
        );

        let fixed = linter.fix_text(&source).unwrap();
        let expected = format!(
            "# 見出し\n\nこれはダメです。\n\n> {line}\n\n<!-- tzlint-disable-next-line ja-no-space-between-full-width -->\n{line}\n\nSKIP{line}\n\nこれはダメです。\n"
        );
        assert_eq!(fixed, expected);

        // Disabling comment filtering lets the disable-next-line diagnostic and fix through.
        let unfiltered = Linter::from_config_json(
            &config_json.replace("\"comments\": true", "\"comments\": false"),
        )
        .unwrap();
        assert_eq!(unfiltered.lint_text(&source).unwrap().len(), 3);
    }

    #[test]
    fn facade_filtered_document_does_not_fix_suppressed_span() {
        let linter = Linter::from_config_json(
            r#"{
                "default-rules": false,
                "language": "ja",
                "rules": { "ja-no-space-between-full-width": true },
                "filters": { "comments": false, "allowlist": ["これは "] }
            }"#,
        )
        .unwrap();
        assert_eq!(linter.lint_text("これは ダメです。\n").unwrap(), vec![]);
        assert_eq!(
            linter.fix_text("これは ダメです。\n").unwrap(),
            "これは ダメです。\n"
        );
    }

    #[test]
    fn comment_directive_md_alias_suppresses_canonical_rule() {
        let linter = Linter::from_config_json(
            r#"{
                "default-rules": false,
                "rules": { "heading-increment": true }
            }"#,
        )
        .unwrap();
        let source = "# Top\n\n<!-- tzlint-disable-next-line MD001 -->\n### Skipped\n";
        assert!(linter.lint_text(source).unwrap().is_empty());
    }

    #[test]
    fn prh_comment_directives_suppress_diagnostics_via_alias_and_canonical_id() {
        let linter = Linter::from_config_json(
            r#"{
                "default-rules": false,
                "language": "ja",
                "rules": {
                    "prh": {
                        "options": {
                            "terms": [{ "expected": "JavaScript", "patterns": ["Javascript"] }]
                        }
                    }
                }
            }"#,
        )
        .unwrap();
        let alias_source = "<!-- tzlint-disable ja-prh -->\nJavascript\n";
        assert!(
            linter.lint_text(alias_source).unwrap().is_empty(),
            "tzlint-disable ja-prh should suppress prh diagnostics"
        );
        let canonical_source = "<!-- textlint-disable prh -->\nJavascript\n";
        assert!(
            linter.lint_text(canonical_source).unwrap().is_empty(),
            "textlint-disable prh should suppress prh diagnostics"
        );
        // Sanity check: without a directive, the rule still fires.
        let unsuppressed = linter.lint_text("Javascript\n").unwrap();
        assert_eq!(unsuppressed.len(), 1);
        assert_eq!(unsuppressed[0].rule_id.as_str(), "prh");
    }

    #[test]
    fn same_layer_canonical_prh_wins_over_ja_prh_alias() {
        let linter = Linter::from_config_json(
            r#"{
                "default-rules": false,
                "language": "ja",
                "rules": {
                    "ja-prh": {
                        "options": {
                            "terms": [{ "expected": "Alias", "patterns": ["word"] }]
                        }
                    },
                    "prh": {
                        "options": {
                            "terms": [{ "expected": "Canonical", "patterns": ["word"] }]
                        }
                    }
                }
            }"#,
        )
        .unwrap();
        assert_eq!(linter.fix_text("word\n").unwrap(), "Canonical\n");
    }

    #[test]
    fn ja_prh_alias_config_behaves_identically_to_canonical_prh() {
        let config_for = |rule_key: &str| {
            format!(
                r#"{{
                    "default-rules": false,
                    "language": "ja",
                    "rules": {{
                        "{rule_key}": {{
                            "options": {{
                                "terms": [{{ "expected": "JavaScript", "patterns": ["Javascript"] }}]
                            }}
                        }}
                    }}
                }}"#
            )
        };
        let source = "# 見出し\n\nJavascriptを使う。\n";
        let canonical = Linter::from_config_json(&config_for("prh")).unwrap();
        let alias = Linter::from_config_json(&config_for("ja-prh")).unwrap();
        let canonical_diags = canonical.lint_text(source).unwrap();
        let alias_diags = alias.lint_text(source).unwrap();
        assert_eq!(alias_diags, canonical_diags);
        assert_eq!(alias_diags.len(), 1);
        assert_eq!(alias_diags[0].rule_id.as_str(), "prh");
        assert_eq!(
            canonical.fix_text(source).unwrap(),
            alias.fix_text(source).unwrap()
        );
        assert_eq!(
            alias.fix_text(source).unwrap(),
            "# 見出し\n\nJavaScriptを使う。\n"
        );
    }

    #[test]
    fn prh_and_ja_prh_alias_are_language_neutral_with_english_messages() {
        for rule_key in ["prh", "ja-prh"] {
            for lang in ["ko", "zh", "en"] {
                let config_json = format!(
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
                );
                let linter = Linter::from_config_json(&config_json).unwrap();
                let diags = linter.lint_text("# Title\n\nUse Javascript.\n").unwrap();
                assert_eq!(diags.len(), 1, "rule_key={rule_key} lang={lang}: {diags:?}");
                assert_eq!(
                    diags[0].rule_id.as_str(),
                    "prh",
                    "rule_key={rule_key} lang={lang}"
                );
                assert_eq!(
                    diags[0].message, "Terminology: use \"JavaScript\" instead of \"Javascript\".",
                    "rule_key={rule_key} lang={lang}"
                );
            }
        }
    }

    #[test]
    fn chinese_text_does_not_trigger_max_kanji_continuous_len() {
        let linter = Linter::from_config_json(
            r#"{
                "language": "zh",
                "default-rules": false,
                "rules": { "max-kanji-continuous-len": true }
            }"#,
        )
        .unwrap();
        // Well over the default max of 5 consecutive Hanzi characters.
        let diags = linter
            .lint_text("这是一个很长的连续汉字测试句子。\n")
            .unwrap();
        assert!(diags.is_empty(), "{diags:?}");
    }

    #[test]
    fn message_language_en_localizes_neutral_rules_for_japanese_documents() {
        let linter = Linter::from_config_json(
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
                    "no-invalid-control-character": true,
                    "no-mixed-zenkaku-hankaku-alphabet": true
                }
            }"#,
        )
        .unwrap();
        let text = "# 見出し\n\nJavascript TODO! a\u{0000}b AＢC\n";
        let diags = linter.lint_text(text).unwrap();
        let messages: Vec<(&str, &str)> = diags
            .iter()
            .map(|d| (d.rule_id.as_str(), d.message.as_str()))
            .collect();
        assert!(
            messages.contains(&(
                "prh",
                "Terminology: use \"JavaScript\" instead of \"Javascript\"."
            )),
            "{messages:?}"
        );
        assert!(
            messages.contains(&("prh", "Prohibited expression: avoid using \"TODO\".")),
            "{messages:?}"
        );
        assert!(
            messages.contains(&(
                "no-exclamation-question-mark",
                "Avoid using \"!\" in technical writing."
            )),
            "{messages:?}"
        );
        assert!(
            messages.contains(&(
                "no-invalid-control-character",
                "Invalid control character U+0000 found."
            )),
            "{messages:?}"
        );
        assert!(
            messages.contains(&(
                "no-mixed-zenkaku-hankaku-alphabet",
                "Mixed half-width and full-width Latin letters; standardize on half-width Latin letters (the majority in this document)."
            )),
            "{messages:?}"
        );
    }

    #[test]
    fn message_locale_resolution_and_map_override() {
        let ja = Config::parse(r#"{ "language": "ja" }"#, ConfigFormat::Json).unwrap();
        assert_eq!(message_locale_for(&ja), MessageLocale::Ja);
        let en = Config::parse(
            r#"{ "language": "ja", "message-language": "en" }"#,
            ConfigFormat::Json,
        )
        .unwrap();
        assert_eq!(message_locale_for(&en), MessageLocale::En);
        let zh = Config::parse(r#"{ "language": "zh" }"#, ConfigFormat::Json).unwrap();
        assert_eq!(message_locale_for(&zh), MessageLocale::En);

        let rules = settings(&[(
            "prh",
            RuleSetting::On {
                severity: None,
                options: serde_json::json!({
                    "terms": [{ "expected": "JavaScript", "patterns": ["Javascript"] }]
                }),
            },
        )]);
        let built = resolve_rules_from_map_with_locale(&rules, false, MessageLocale::En);
        let struct_rule = built
            .iter()
            .find(|r| r.meta().id.as_str() == "prh")
            .expect("prh is constructed");
        // The rule was constructed (presence is proven); localized output is covered by lint tests.
        assert_eq!(struct_rule.meta().id.as_str(), "prh");
        let default_built = resolve_rules_from_map_with_default(&rules, false);
        assert!(default_built.iter().any(|r| r.meta().id.as_str() == "prh"));
    }

    #[cfg(feature = "morphology")]
    #[test]
    fn register_dictionary_accepts_bcp47_ja_variants() {
        let mut linter = Linter::default();
        for tag in ["ja", "JA", "ja-JP", "ja_JP"] {
            let err = linter
                .register_dictionary(tag, b"x", "not-a-hex-pin")
                .unwrap_err();
            assert!(
                matches!(err, Error::InvalidPin(_)),
                "tag {tag} should pass language normalization and fail on pin, got: {err:?}"
            );
        }
        let err = linter
            .register_dictionary("ko-KR", b"x", &"0".repeat(64))
            .unwrap_err();
        assert!(matches!(err, Error::UnsupportedLanguage(_)));
    }
    #[test]
    fn try_register_plugin_rejects_duplicates_and_builtin_collisions() {
        let plugin = |id: &str| -> Arc<dyn PluginRule> {
            Arc::new(MockPlugin {
                metas: vec![RuleMeta::new(id, Severity::Warning, Vec::new())],
                diagnostics: Vec::new(),
            })
        };

        let mut linter = Linter::new();
        linter.try_register_plugin(plugin("acme/unique")).unwrap();
        assert!(linter.try_register_plugin(plugin("acme/unique")).is_err());
        assert!(linter.try_register_plugin(plugin("acme/other")).is_ok());

        for id in ["prh", "no-hankaku-kana", "ja-prh", "MD001"] {
            let mut fresh = Linter::new();
            let error = fresh.try_register_plugin(plugin(id)).unwrap_err();
            assert!(error.contains("built-in"), "id={id}: {error}");
        }

        let mut blank = Linter::new();
        assert!(blank.try_register_plugin(plugin("   ")).is_err());

        let duplicate_in_plugin = Arc::new(MockPlugin {
            metas: vec![
                RuleMeta::new("acme/dup", Severity::Warning, Vec::new()),
                RuleMeta::new("acme/dup", Severity::Warning, Vec::new()),
            ],
            diagnostics: Vec::new(),
        });
        assert!(
            Linter::new()
                .try_register_plugin(duplicate_in_plugin)
                .is_err()
        );
    }
}
