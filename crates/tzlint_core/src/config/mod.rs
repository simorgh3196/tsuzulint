//! Multi-format configuration: discovery, parsing, strict validation, and preset resolution.
//!
//! A TsuzuLint config selects a document [`language`](Config::language), a
//! [`message_language`](Config::message_language) (the diagnostic locale, independent of the
//! document language), and a per-rule [`rules`](Config::rules) map. Three concerns live here:
//!
//! - **Discovery** ([`discover`]) walks upward from a start directory. The first directory
//!   that holds any candidate file wins; within it the highest-priority candidate is loaded
//!   and any co-located lower-priority candidates are reported as [`warnings`](DiscoveredConfig::warnings)
//!   (they are ignored, not merged). Presence is probed through the [`Host`](crate::io::Host)
//!   boundary, so discovery works on native and `wasm32` alike.
//! - **Parsing** ([`Config::parse`]) is strict: unknown keys are an error
//!   (`deny_unknown_fields`). Formats, highest priority first:
//!   `.tzlintrc.jsonc` → `.tzlintrc.json` → `.tzlintrc.yaml` → `.tzlintrc.yml` → `.tzlintrc`
//!   (the extensionless file is parsed as JSONC).
//! - **Presets** ([`Preset`], [`resolve`]) provide a base rule set that the user config
//!   overrides by id. A config selects them with `extends` (a preset id or a list of them);
//!   they are layered under the file's own `rules`, and an unknown id is a clear error.

mod discover;
mod format;
mod format_config;
mod model;
mod preset;
mod schema;

use std::collections::BTreeMap;
use std::fmt;

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{MessageLocale, RuleId};

pub use discover::{DiscoveredConfig, ShadowedCandidate, discover};
pub use format::ConfigFormat;
pub(crate) use format::{reject_yaml_anchors, strip_jsonc};
pub use format_config::{ColumnConfig, FormatConfig};
pub use model::RuleSetting;
pub use preset::{Preset, resolve};
pub use schema::CONFIG_SCHEMA;

use crate::io::IoError;

/// A resolved configuration: the document/message languages and the per-rule settings map.
///
/// Build one with [`Config::parse`] (from a single file's text), [`discover`] (walk-up
/// discovery), or [`resolve`] (layer a user config over a preset). [`Config::default`] has no
/// language pins and no rule overrides, with `default_rules: true` so built-in default-on rules
/// run automatically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The document language (e.g. `"ja"`), or `None` to let the embedder decide.
    pub language: Option<String>,
    /// The diagnostic-message locale, independent of [`language`](Config::language).
    pub message_language: Option<String>,
    /// Whether built-in default-on rules run automatically. `true` (the default) keeps the
    /// opt-out model (a `rules` entry turns a rule off); `false` selects the opt-in model where
    /// only rules enabled via `extends` or `rules` run.
    pub default_rules: bool,
    /// Per-rule settings, keyed by [`RuleId`]. Absent ids fall back to a rule's own defaults
    /// (when `default_rules` is `true`) or stay off (when it is `false`).
    pub rules: BTreeMap<RuleId, RuleSetting>,
    /// Per-format settings (e.g. `formats.csv`), keyed by format id. Empty by default.
    pub formats: BTreeMap<String, FormatConfig>,
    /// Morphology-dictionary provisioning mode. The default ([`MorphologySetting::Auto`]) uses the
    /// built-in default dictionary when an active rule needs its language; `Disabled` silently skips
    /// morphology rules, and `Custom` provisions an explicitly configured dictionary (see
    /// [`MorphologyConfig`]).
    pub morphology: MorphologySetting,
    /// Configured WebAssembly lint plugins (`.wasm` modules). Empty by default, keeping the
    /// document cache key byte-identical to a plugin-free run.
    pub plugins: Vec<PluginConfig>,
    /// Diagnostic filtering: inline comment directives, AST node-kind suppression, and an
    /// allowlist of literal or `/source/flags` regex spans. Defaults keep comment filtering on
    /// with no node-type or allowlist suppressions.
    pub filters: FilterConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            language: None,
            message_language: None,
            default_rules: true,
            rules: BTreeMap::new(),
            formats: BTreeMap::new(),
            morphology: MorphologySetting::Auto,
            plugins: Vec::new(),
            filters: FilterConfig::default(),
        }
    }
}

/// The AST node kind alias accepted by [`FilterConfig::node_types`].
pub type FilterNodeType = NodeKind;

/// Diagnostic filtering settings (the config `filters` section).
///
/// ```jsonc
/// {
///   "filters": {
///     "comments": true,
///     "node-types": ["blockquote", "code", "link"],
///     "allowlist": ["固有表現", "/https?:\\/\\/\\S+/"]
///   }
/// }
/// ```
///
/// `comments` controls inline HTML comment directives (`tzlint-disable` / `textlint-disable`
/// and their `-line` / `-next-line` variants). `node_types` suppresses diagnostics contained in
/// an AST node of the given kind. `allowlist` suppresses diagnostics overlapping a literal
/// substring or a `/source/flags` regular expression match in the document text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterConfig {
    /// Whether inline HTML comment directives suppress diagnostics. Default: `true`.
    pub comments: bool,
    /// AST node kinds whose spans suppress diagnostics (e.g. `blockquote`, `code`, `link`).
    pub node_types: Vec<NodeKind>,
    /// Literal strings or `/source/flags` regexes whose matched spans suppress diagnostics.
    pub allowlist: Vec<String>,
}

impl Default for FilterConfig {
    fn default() -> Self {
        Self {
            comments: true,
            node_types: Vec::new(),
            allowlist: Vec::new(),
        }
    }
}

impl FilterConfig {
    /// Whether this is the default filter configuration (comments enabled, no node-type or
    /// allowlist entries). Used to keep the cache fingerprint byte-identical when no filters are
    /// configured.
    #[must_use]
    pub fn is_default(&self) -> bool {
        self.comments && self.node_types.is_empty() && self.allowlist.is_empty()
    }
}

/// One configured plugin entry: a path to a compiled `.wasm` module and an optional BLAKE3 pin
/// over its bytes.
///
/// Relative paths resolve against the config file's directory (or the working directory when no
/// config file is used), matching the other config-relative resource paths. A present `pin` is
/// validated as 64 hex characters and enforced against the module's BLAKE3 digest before loading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginConfig {
    /// Path to the plugin `.wasm` file (relative to the config's base directory, or absolute).
    pub path: String,
    /// Optional 32-byte BLAKE3 pin over the `.wasm` bytes.
    pub pin: Option<[u8; 32]>,
}

/// How morphology dictionaries are provisioned for a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum MorphologySetting {
    /// Default: use the built-in default dictionary when an active rule needs its language.
    #[default]
    Auto,
    /// Explicitly disable automatic morphology dictionary provisioning (skip morphology rules
    /// silently).
    Disabled,
    /// Explicitly configured dictionary source and pin (provisioning failure is a hard error).
    Custom(MorphologyConfig),
}

impl MorphologySetting {
    /// The explicitly configured dictionary, if the setting is [`Custom`](Self::Custom).
    #[must_use]
    pub fn custom(&self) -> Option<&MorphologyConfig> {
        match self {
            MorphologySetting::Custom(config) => Some(config),
            MorphologySetting::Auto | MorphologySetting::Disabled => None,
        }
    }

    /// Whether morphology provisioning is explicitly disabled.
    #[must_use]
    pub fn is_disabled(&self) -> bool {
        matches!(self, MorphologySetting::Disabled)
    }
}

/// A resolved morphology-dictionary source (the validated form of the config `morphology` block).
///
/// The CLI provisions the compressed container from [`source`](MorphologyConfig::source), verifies
/// it against [`pin`](MorphologyConfig::pin), decompresses it in memory, and registers a provider
/// for [`lang`](MorphologyConfig::lang).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MorphologyConfig {
    /// Where the compressed dictionary container is obtained from.
    pub source: DictSource,
    /// The BLAKE3 pin over the **compressed** container — the value `provision_dictionary` verifies
    /// and the dictionary's cache identity ([`DictId`](crate::DictId)).
    pub pin: [u8; 32],
    /// The language the dictionary serves (currently only `"ja"`).
    pub lang: String,
}

/// Where a dictionary container is obtained: a local file or an https URL. Exactly one is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DictSource {
    /// A local path to the compressed `.dict.zst` container (resolved relative to the working dir).
    Path(String),
    /// An https URL to fetch the container from on a cache miss (SSRF-guarded, then pinned).
    Url(String),
}

impl Config {
    /// Parse a config from `text` in the given [`ConfigFormat`].
    ///
    /// Strict: unknown top-level keys, malformed values, or an `extends` naming an unknown
    /// preset are errors. Rule-specific `options` are preserved verbatim as JSON values.
    pub fn parse(text: &str, format: ConfigFormat) -> Result<Self, ConfigError> {
        format::parse(text, format)
    }

    /// The document [`Lang`] this config's [`language`](Config::language) tag resolves to, or
    /// `None` when the tag is unset or unrecognized.
    ///
    /// The primary subtag is matched case-insensitively (`"ja"`, `"JA"`, `"ja-JP"` all map to
    /// [`Lang::JA`]), so an editor- or BCP-47-style tag works. An unknown language is treated as
    /// unset rather than an error: rule scoping then runs only the language-neutral rules, which is
    /// the predictable behavior for untagged text.
    #[must_use]
    pub fn document_lang(&self) -> Option<Lang> {
        let tag = self.language.as_deref()?;
        let primary = tag.split(['-', '_']).next().unwrap_or(tag);
        match primary.to_ascii_lowercase().as_str() {
            "ja" => Some(Lang::JA),
            "ko" => Some(Lang::KO),
            "zh" => Some(Lang::ZH),
            _ => None,
        }
    }

    /// Whether diagnostics should be emitted in English rather than Japanese.
    ///
    /// An explicit non-blank [`message_language`](Config::message_language) wins (surrounding
    /// whitespace is trimmed): only a primary subtag of `ja` (case-insensitively) selects
    /// Japanese, every other tag selects English. When no message language is set or it is blank,
    /// a non-blank document [`language`](Config::language) whose primary subtag is not `ja` (for
    /// example `en`, `ko`, or `zh-Hans`) selects English; `ja` or an unset/blank document
    /// language keeps Japanese for backwards compatibility.
    #[must_use]
    pub fn prefers_english_messages(&self) -> bool {
        let tag = non_blank_tag(self.message_language.as_deref())
            .or_else(|| non_blank_tag(self.language.as_deref()));
        match tag {
            Some(tag) => {
                let primary = tag.split(['-', '_']).next().unwrap_or(tag);
                !primary.eq_ignore_ascii_case("ja")
            }
            None => false,
        }
    }

    /// The resolved diagnostic message-language tag, trimmed of surrounding whitespace.
    ///
    /// An explicit non-empty [`message_language`](Config::message_language) is returned as-is.
    /// Otherwise this resolves to `"en"` when [`prefers_english_messages`](Self::prefers_english_messages)
    /// selects English and `"ja"` for the backwards-compatible Japanese default.
    #[must_use]
    pub fn resolved_message_language(&self) -> &str {
        if let Some(tag) = non_blank_tag(self.message_language.as_deref()) {
            return tag;
        }
        match MessageLocale::from_config(self) {
            MessageLocale::En => "en",
            MessageLocale::Ja => "ja",
        }
    }
}

impl tzlint_pdk::MessageLocalePreference for Config {
    fn prefers_english_messages(&self) -> bool {
        Config::prefers_english_messages(self)
    }
}

/// Trim a language tag and treat empty/whitespace-only tags as unset.
fn non_blank_tag(tag: Option<&str>) -> Option<&str> {
    tag.map(str::trim).filter(|tag| !tag.is_empty())
}

/// A configuration failure: an I/O error, a parse/validation error, or an unknown preset id.
#[derive(Debug)]
pub enum ConfigError {
    /// Reading a discovered config file failed.
    Io(IoError),
    /// The file did not parse or violated the schema (unknown key, bad value, …).
    Parse {
        /// The format the text was parsed as.
        format: ConfigFormat,
        /// A human-readable reason from the underlying deserializer.
        message: String,
    },
    /// `extends` referenced a preset id that is not a known [`Preset`].
    UnknownPreset(String),
    /// A `formats` key that is not a known input format (only `csv`/`tsv` support columns).
    UnknownFormat(String),
    /// A column was selected by name under a format with `header: false`.
    ColumnNameWithoutHeader {
        /// The format id (`csv`/`tsv`) whose column was selected by name.
        format: String,
        /// The header name that cannot be resolved without a header row.
        name: String,
    },
    /// A format's `delimiter` override is not an ASCII character. The delimited scanner is
    /// byte-oriented, so a multi-byte delimiter cannot be represented; reject it at parse time.
    NonAsciiDelimiter {
        /// The format id (`csv`/`tsv`) whose delimiter override is non-ASCII.
        format: String,
        /// The offending delimiter character.
        delimiter: char,
    },
    /// A format's `delimiter` override collides with CSV/TSV structure characters (quote,
    /// newline, carriage return, or NUL) and cannot delimit fields safely.
    InvalidDelimiter {
        /// The format id (`csv`/`tsv`) whose delimiter override is invalid.
        format: String,
        /// The offending delimiter character.
        delimiter: char,
    },
    /// The `morphology` section did not set exactly one of `path` / `url`.
    MorphologySource,
    /// The `morphology.pin` is not 64 hexadecimal characters.
    InvalidDictPin(String),
    /// The `morphology.lang` names a language with no supported backend (only `ja` today).
    UnsupportedMorphologyLang(String),
    /// A `plugins` entry has an empty or whitespace-only `path`.
    EmptyPluginPath,
    /// A `plugins` entry's `pin` is not 64 hexadecimal characters.
    InvalidPluginPin(String),
    /// A `filters.node-types` entry is not a recognized AST node kind name.
    UnknownFilterNodeType(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Io(e) => write!(f, "config I/O error: {e}"),
            ConfigError::Parse { format, message } => {
                write!(f, "failed to parse {format} config: {message}")
            }
            ConfigError::UnknownPreset(id) => {
                write!(f, "`extends` references unknown preset `{id}`")
            }
            ConfigError::UnknownFormat(format) => {
                write!(
                    f,
                    "unknown input format '{format}' (only csv/tsv support columns)"
                )
            }
            ConfigError::ColumnNameWithoutHeader { format, name } => {
                write!(
                    f,
                    "column '{name}' in format '{format}' is selected by name but header is false"
                )
            }
            ConfigError::NonAsciiDelimiter { format, delimiter } => {
                write!(
                    f,
                    "delimiter '{delimiter}' in format '{format}' is not ASCII (only single-byte delimiters are supported)"
                )
            }
            ConfigError::InvalidDelimiter { format, delimiter } => {
                write!(
                    f,
                    "delimiter {delimiter:?} in format '{format}' is not allowed (cannot be a quote, newline, carriage return, or NUL)"
                )
            }
            ConfigError::MorphologySource => {
                write!(f, "`morphology` requires exactly one of `path` or `url`")
            }
            ConfigError::InvalidDictPin(pin) => {
                write!(
                    f,
                    "`morphology.pin` must be 64 hexadecimal characters: `{pin}`"
                )
            }
            ConfigError::UnsupportedMorphologyLang(lang) => {
                write!(
                    f,
                    "unsupported `morphology.lang` `{lang}` (only `ja` is supported)"
                )
            }
            ConfigError::EmptyPluginPath => {
                write!(f, "`plugins` path must not be empty")
            }
            ConfigError::InvalidPluginPin(pin) => {
                write!(
                    f,
                    "`plugins.pin` must be 64 hexadecimal characters: `{pin}`"
                )
            }
            ConfigError::UnknownFilterNodeType(name) => {
                write!(f, "unknown `filters.node-types` entry `{name}`")
            }
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<IoError> for ConfigError {
    fn from(error: IoError) -> Self {
        ConfigError::Io(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display_messages() {
        assert_eq!(
            ConfigError::Io(IoError::NotFound).to_string(),
            "config I/O error: file not found"
        );
        assert_eq!(
            ConfigError::Parse {
                format: ConfigFormat::Json,
                message: "boom".into(),
            }
            .to_string(),
            "failed to parse JSON config: boom"
        );
        assert_eq!(
            ConfigError::UnknownPreset("nope".into()).to_string(),
            "`extends` references unknown preset `nope`"
        );
        assert_eq!(
            ConfigError::NonAsciiDelimiter {
                format: "csv".into(),
                delimiter: '；',
            }
            .to_string(),
            "delimiter '；' in format 'csv' is not ASCII (only single-byte delimiters are supported)"
        );
        assert_eq!(
            ConfigError::UnknownFormat("xml".into()).to_string(),
            "unknown input format 'xml' (only csv/tsv support columns)"
        );
        assert_eq!(
            ConfigError::ColumnNameWithoutHeader {
                format: "csv".into(),
                name: "body".into(),
            }
            .to_string(),
            "column 'body' in format 'csv' is selected by name but header is false"
        );
    }

    #[test]
    fn error_source_chains_io_only() {
        use std::error::Error;
        assert!(ConfigError::Io(IoError::NotFound).source().is_some());
        assert!(ConfigError::UnknownPreset("nope".into()).source().is_none());
    }

    #[test]
    fn default_config_is_empty() {
        let c = Config::default();
        assert!(c.language.is_none());
        assert!(c.message_language.is_none());
        assert!(
            c.default_rules,
            "default config must keep built-in defaults on"
        );
        assert!(c.rules.is_empty());
    }

    #[test]
    fn config_parse_delegates_to_format() {
        let c = Config::parse(r#"{ "language": "ja" }"#, ConfigFormat::Json).unwrap();
        assert_eq!(c.language.as_deref(), Some("ja"));
        assert!(matches!(
            Config::parse("{ not json", ConfigFormat::Json),
            Err(ConfigError::Parse { .. })
        ));
    }

    #[test]
    fn document_lang_maps_known_tags_and_leaves_the_rest_unset() {
        use tzlint_ast::morphology::Lang;
        let lang = |tag: Option<&str>| {
            Config {
                language: tag.map(str::to_string),
                ..Default::default()
            }
            .document_lang()
        };
        // Unset stays unset (⇒ neutral-only scoping downstream).
        assert_eq!(lang(None), None);
        // Known primary subtags map to their `Lang`, case- and region-insensitively.
        assert_eq!(lang(Some("ja")), Some(Lang::JA));
        assert_eq!(lang(Some("JA")), Some(Lang::JA));
        assert_eq!(lang(Some("ja-JP")), Some(Lang::JA));
        assert_eq!(lang(Some("ko")), Some(Lang::KO));
        assert_eq!(lang(Some("zh-Hans")), Some(Lang::ZH));
        // An unrecognized tag is treated as unset, not an error.
        assert_eq!(lang(Some("en")), None);
        assert_eq!(lang(Some("")), None);
    }

    #[test]
    fn prefers_english_messages_honors_message_language_first() {
        let config = |language: Option<&str>, message_language: Option<&str>| Config {
            language: language.map(str::to_string),
            message_language: message_language.map(str::to_string),
            ..Default::default()
        };
        // Explicit message language: `ja` (case/region-insensitive) selects Japanese, anything
        // else selects English, regardless of the document language.
        assert!(!config(Some("en"), Some("ja")).prefers_english_messages());
        assert!(!config(Some("ja"), Some("JA")).prefers_english_messages());
        assert!(!config(Some("ja"), Some("ja-JP")).prefers_english_messages());
        assert!(config(Some("ja"), Some("en")).prefers_english_messages());
        assert!(config(Some("ja"), Some("en-US")).prefers_english_messages());
        assert!(config(Some("ja"), Some("ko")).prefers_english_messages());
    }

    #[test]
    fn resolved_message_language_uses_explicit_tag_or_english_ja_fallback() {
        let config = |language: Option<&str>, message_language: Option<&str>| Config {
            language: language.map(str::to_string),
            message_language: message_language.map(str::to_string),
            ..Default::default()
        };

        // Explicit non-empty message language wins, trimmed of surrounding whitespace.
        assert_eq!(
            config(Some("ja"), Some("en")).resolved_message_language(),
            "en"
        );
        assert_eq!(
            config(Some("en"), Some("ja")).resolved_message_language(),
            "ja"
        );
        assert_eq!(
            config(Some("ja"), Some(" ja-JP ")).resolved_message_language(),
            "ja-JP"
        );

        // Blank message language falls through to the same fallback the rules use.
        assert_eq!(config(None, Some("   ")).resolved_message_language(), "ja");
        assert_eq!(
            config(Some("en"), Some("   ")).resolved_message_language(),
            "en"
        );
        assert_eq!(
            config(Some("en"), Some("")).resolved_message_language(),
            "en"
        );

        // No explicit message language: default Japanese, or English for non-JA documents.
        assert_eq!(config(None, None).resolved_message_language(), "ja");
        assert_eq!(config(Some("ja"), None).resolved_message_language(), "ja");
        assert_eq!(
            config(Some("ja-JP"), None).resolved_message_language(),
            "ja"
        );
        assert_eq!(config(Some("en"), None).resolved_message_language(), "en");
        assert_eq!(config(Some("ko"), None).resolved_message_language(), "en");
        assert_eq!(
            config(Some("zh-Hans"), None).resolved_message_language(),
            "en"
        );
    }

    #[test]
    fn prefers_english_messages_falls_back_to_document_language() {
        let config = |language: Option<&str>| Config {
            language: language.map(str::to_string),
            ..Default::default()
        };
        // Unset document language keeps the historical Japanese messages.
        assert!(!config(None).prefers_english_messages());
        assert!(!config(Some("ja")).prefers_english_messages());
        assert!(!config(Some("JA")).prefers_english_messages());
        assert!(!config(Some("ja-JP")).prefers_english_messages());
        assert!(!config(Some("ja_JP")).prefers_english_messages());
        // Non-Japanese document languages default to English messages.
        assert!(config(Some("en")).prefers_english_messages());
        assert!(config(Some("ko")).prefers_english_messages());
        assert!(config(Some("ko-KR")).prefers_english_messages());
        assert!(config(Some("zh")).prefers_english_messages());
        assert!(config(Some("zh-Hans")).prefers_english_messages());
    }

    #[test]
    fn message_language_normalization_agrees_across_entry_points() {
        let config = |language: Option<&str>, message_language: Option<&str>| Config {
            language: language.map(str::to_string),
            message_language: message_language.map(str::to_string),
            ..Default::default()
        };
        let cases = [
            (
                Some("en"),
                Some(" ja-JP "),
                false,
                "ja-JP",
                MessageLocale::Ja,
            ),
            (
                Some("ja"),
                Some(" en-US "),
                true,
                "en-US",
                MessageLocale::En,
            ),
            (Some("en"), Some("   "), true, "en", MessageLocale::En),
            (Some("ja"), Some("   "), false, "ja", MessageLocale::Ja),
            (Some("   "), Some("   "), false, "ja", MessageLocale::Ja),
            (Some(" en-US "), None, true, "en", MessageLocale::En),
            (Some(" ja-JP "), None, false, "ja", MessageLocale::Ja),
        ];
        for (language, message_language, wants_english, resolved, locale) in cases {
            let cfg = config(language, message_language);
            assert_eq!(
                cfg.prefers_english_messages(),
                wants_english,
                "prefers_english_messages({language:?}, {message_language:?})"
            );
            assert_eq!(
                cfg.resolved_message_language(),
                resolved,
                "resolved_message_language({language:?}, {message_language:?})"
            );
            assert_eq!(
                MessageLocale::from_config(&cfg),
                locale,
                "MessageLocale::from_config({language:?}, {message_language:?})"
            );
            assert_eq!(
                cfg.prefers_english_messages(),
                MessageLocale::from_config(&cfg) == MessageLocale::En,
                "entry points disagree for ({language:?}, {message_language:?})"
            );
        }
    }
}

#[cfg(test)]
mod format_config_tests {
    use super::*;

    #[test]
    fn config_default_has_no_formats() {
        let c = Config::default();
        assert!(c.formats.is_empty());
    }
}
