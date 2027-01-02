//! `tzlint_core` — parser, lint engine, config, cache, and centralized I/O.
//!
//! Compiles for native and `wasm32`. Houses:
//! - the markdown-rs parser + mdast → index-AST transform,
//! - the format-neutral `processor` seam (`Processor`/`Registry`/`lint_document`) that selects a
//!   parser by file extension (defaulting to Markdown) — `lint_document` is the single
//!   document-level dispatch entry point,
//! - the single-traversal multi-visitor `Engine::lint`, the AST-level executor `lint_document`
//!   runs over each already-parsed region,
//! - multi-format config loading (+ presets), the document-level cache,
//! - the position mapper, and the centralized boundary `io` module (`Host::read_to_string`
//!   with a size cap, `Host::write_atomic`), behind a `Host` provider abstraction so
//!   embedders inject their environment (native fs / Node / browser).
//!
//! Landed so far: the [`parse`] function + [`LineIndex`] position mapper (M1b), the
//! single-traversal [`Engine`] + autofix [`fix`]/[`apply_fixes`] (M1c-2), the centralized
//! [`io`] boundary ([`Host`] + size limits + atomic writes, M1d-1), the multi-format
//! [`config`] loader (discovery + presets + strict validation, M1d-2), the published
//! [`CONFIG_SCHEMA`] (M1d-3), and the in-memory document [`cache`] (M1e; persistence is
//! deferred to M1g behind a `Host`-backed seam).

pub mod cache;
pub mod config;
pub mod coords;
pub mod dict;
pub mod engine;
pub mod filter;
pub mod fix;
pub mod io;
pub mod morphology;
pub mod net;
pub mod parse;
pub mod plugin;
pub mod position;
pub mod prh;
pub mod processor;

pub use cache::{
    CacheError, CacheKey, CacheKeyInput, DocumentCache, cache_key_with_fingerprint,
    config_fingerprint, document_cache_key, lint_cached,
};
pub use config::{
    CONFIG_SCHEMA, ColumnConfig, Config, ConfigError, ConfigFormat, DictSource, DiscoveredConfig,
    FilterConfig, FilterNodeType, FormatConfig, MorphologyConfig, MorphologySetting, PluginConfig,
    Preset, RuleSetting, ShadowedCandidate, discover, resolve,
};
pub use coords::{FileOffset, LocalSpan};
pub use dict::container::{ContainerError, DictContainer, Member};
pub use dict::{
    DEFAULT_JA_DICT, DefaultDict, DictError, decompress_dictionary, default_dictionary,
    provision_dictionary, provision_dictionary_from_url,
};
pub use engine::{Engine, EnginePlan, EngineScratch};
pub use filter::{
    CompiledFilterConfig, apply_filters, apply_filters_with_resolver, invalid_allowlist_patterns,
};
pub use fix::{FixPass, MAX_FIX_PASSES, apply_fixes, fix, try_fix};
pub use io::{DirEntry, EntryKind, Host, IoError};
pub use morphology::{DictId, MorphologyRegistry};
pub use net::{UrlPolicyError, is_blocked_ip, validate_dictionary_url};
pub use parse::{ParseError, parse};
pub use plugin::{
    MAX_PLUGIN_BYTES, PluginRule, PluginRuleConfig, is_plugin_rule_active, resolve_plugins,
    resolve_plugins_with_locale,
};
pub use position::LineIndex;
pub use prh::{
    PrhDictionary, PrhError, PrhIgnoreRule, PrhImport, PrhPattern, PrhRule, PrhSpec,
    TermDictionary, TermEntry, TermRegexPattern, YamlDictionaryKind, detect_yaml_dictionary_kind,
    is_json_term_dictionary, parse_pattern_rules, parse_prh, parse_prh_pattern_str,
    parse_proofdict, parse_term_dictionary, prh_rule_to_term_entry, prh_to_term_dictionary,
};
pub use processor::{
    ColumnSelector, ColumnTarget, DelimitedConfig, DelimitedProcessor, ParseMode, Parsed,
    Processor, ProcessorConfig, Region, RegionRules, RegionTag, Registry, lint_document,
};

#[cfg(test)]
mod tests {
    use crate::{ProcessorConfig, RegionRules, Registry, lint_document};

    #[test]
    fn processor_seam_is_reexported_at_crate_root() {
        let reg = Registry::with_builtins();
        let diags = lint_document(
            Some("md"),
            "x\n",
            &reg,
            &ProcessorConfig::default(),
            &RegionRules::base_only(vec![]),
            None,
        )
        .unwrap();
        assert!(diags.is_empty());
    }
}
