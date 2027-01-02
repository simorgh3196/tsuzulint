//! Resolving a [`Config`] to the set of [`Rule`]s the engine should run.
//!
//! Activation model: **every built-in default-on rule is on by default** (`default-rules: true`,
//! the default); a `config.rules` entry set to `false` (→ [`RuleSetting::Off`]) disables that
//! rule. With `default-rules: false` (opt-in mode), only rules enabled via `extends` or `rules`
//! run. So a bare `tzlint lint` runs the full default-on set, and a config narrows or opts into
//! rules.
//!
//! For an enabled rule, the config's per-rule `options` and optional severity override are
//! routed into construction through [`tzlint_rules::build_rule`] (which applies each rule's
//! `from_options` and wraps it for a severity override). A rule absent from `config.rules` runs
//! with default options and its default severity. Unknown rule ids in config are surfaced via
//! [`unknown_rule_ids`] so a typo'd setting is not silently ignored.
//!
//! The resolver itself (`resolve_rules`, `resolve_rules_from_map_with_locale`, and
//! `tzlint::resolve_rules_from_map`) lives in the `tzlint` facade, re-exported here: the
//! CLI-specific layering (language scoping, column overlays) is built on top of it in this
//! module, and library/wasm embedders share the same resolution.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::Value;
use tzlint_ast::morphology::Lang;
use tzlint_core::processor::{ColumnTarget, DelimitedConfig};
use tzlint_core::{Config, ProcessorConfig, RegionRules, RuleSetting};
use tzlint_pdk::{Rule, RuleId, Severity};
use tzlint_rules::{RULE_IDS, build_rule, is_default_off};

use crate::plugins::PluginRuleEntrySource;

pub use tzlint::{merge_rule_settings, resolve_rules, resolve_rules_from_map_with_locale};

/// Whether **any** rule runs anywhere under `config`: the base set, or any column overlay
/// (`formats.*.columns.*.rules`). A column overlay can re-enable a rule the base turned off, so a
/// check against the base alone (`resolve_rules`) is not enough to decide whether the run will
/// report nothing — the CLI uses this for that note.
#[must_use]
pub fn any_effective_rules(config: &Config) -> bool {
    if !resolve_rules(config).is_empty() {
        return true;
    }
    config.formats.values().any(|fmt| {
        fmt.columns.iter().any(|col| {
            // base ⊕ column overlay (column wins, aliases canonicalized per layer) — same
            // layering as `region_rules_for`.
            let merged = merge_rule_settings(&config.rules, &col.rules);
            !resolve_rules_from_map_with_locale(
                &merged,
                config.default_rules,
                tzlint::message_locale_for(config),
            )
            .is_empty()
        })
    })
}

/// Like [`any_effective_rules`], also counting loaded plugins active for this run in the base
/// set or any column overlay. A run with only plugin rules must not be mistaken for an
/// all-disabled pipeline.
#[must_use]
pub fn any_effective_rules_with_plugins(
    config: &Config,
    plugins: &crate::plugins::LoadedPlugins,
) -> bool {
    if any_effective_rules(config) {
        return true;
    }
    let lang = config.document_lang();
    if plugins.has_active(&config.rules, lang) {
        return true;
    }
    config.formats.values().any(|fmt| {
        fmt.columns.iter().any(|col| {
            let merged = merge_rule_settings(&config.rules, &col.rules);
            plugins.has_active(&merged, lang)
        })
    })
}

/// The [`ProcessorConfig`] for a file with extension `ext` under `config`: the matching
/// `formats.<ext>` section becomes the delimited extraction config, or empty for other formats.
#[must_use]
pub fn processor_config_for(config: &Config, ext: Option<&str>) -> ProcessorConfig {
    let Some(fmt) = ext.and_then(|e| config.formats.get(&e.to_ascii_lowercase())) else {
        return ProcessorConfig::default();
    };
    ProcessorConfig {
        delimited: Some(DelimitedConfig {
            // `delimiter` is guaranteed ASCII by config parsing (`ConfigError::NonAsciiDelimiter`),
            // so `c as u8` is lossless here; `0` means "use the processor default".
            delimiter: fmt.delimiter.map(|c| c as u8).unwrap_or(0),
            has_header: fmt.has_header,
            columns: fmt
                .columns
                .iter()
                .map(|c| ColumnTarget {
                    selector: c.selector.clone(),
                    parse_mode: c.parse_mode,
                })
                .collect(),
        }),
    }
}

/// Drop the rules that do not apply to the document language `lang` (R6 scoping).
///
/// A language-neutral rule always survives; a language-scoped rule survives only when `lang` is
/// one of its languages — and never when `lang` is `None` (an unset language runs only the neutral
/// rules). This is applied where the lint-time rule set is built (not in [`resolve_rules`] or
/// [`rule_infos`], so `rules list` still reports every configured rule regardless of language).
fn scope_to_language(rules: Vec<Box<dyn Rule>>, lang: Option<Lang>) -> Vec<Box<dyn Rule>> {
    rules
        .into_iter()
        .filter(|rule| rule.meta().applies_to(lang))
        .collect()
}

/// The [`RegionRules`] for a file with extension `ext` under `config`: a base set from
/// `config.rules`, plus one set per configured column (its overlay layered over the base). Both
/// are scoped to the document language ([`Config::document_lang`]): a JA-only rule does not run on
/// non-Japanese (or untagged) text.
#[cfg(test)]
#[must_use]
pub fn region_rules_for(config: &Config, ext: Option<&str>) -> RegionRules {
    let lang = config.document_lang();
    let mut rr = RegionRules::base_only(scope_to_language(resolve_rules(config), lang))
        .with_filters(config.filters.clone())
        .with_rule_id_resolver(tzlint_rules::resolve_rule_id);
    if let Some(fmt) = ext.and_then(|e| config.formats.get(&e.to_ascii_lowercase())) {
        for col in &fmt.columns {
            // base ⊕ column overlay (column wins, aliases canonicalized per layer).
            let merged = merge_rule_settings(&config.rules, &col.rules);
            let rules = scope_to_language(
                resolve_rules_from_map_with_locale(
                    &merged,
                    config.default_rules,
                    tzlint::message_locale_for(config),
                ),
                lang,
            );
            match &col.selector {
                tzlint_core::processor::ColumnSelector::Index(one_based) => {
                    rr.push_column(one_based.checked_sub(1), None, rules);
                }
                tzlint_core::processor::ColumnSelector::Name(name) => {
                    rr.push_column(None, Some(name.clone()), rules);
                }
            }
        }
    }
    rr
}

/// The [`RegionRules`] for a file with extension `ext` under `config`, including plugins
/// resolved against the base `config.rules` and each column's merged overlay (base ⊕ column).
///
/// Column plugin overlays honor `Off` (disables a base plugin for that column), `On` (re-enables
/// a base-disabled plugin for that column), and severity/options overrides. The shared compiled
/// plugins are re-wrapped per column without recompiling WASM.
///
/// # Errors
///
/// Returns an error if a plugin's configured options cannot be serialized.
pub fn region_rules_for_with_plugins(
    config: &Config,
    ext: Option<&str>,
    plugins: &crate::plugins::LoadedPlugins,
) -> Result<RegionRules, String> {
    let lang = config.document_lang();
    let message_language = config.resolved_message_language();
    let base_plugins =
        plugins.rules_for_settings_with_locale(&config.rules, lang, Some(message_language))?;
    let mut rr = RegionRules::base_only(scope_to_language(resolve_rules(config), lang))
        .with_plugins(base_plugins)
        .with_filters(config.filters.clone())
        .with_rule_id_resolver(tzlint_rules::resolve_rule_id);
    if let Some(fmt) = ext.and_then(|e| config.formats.get(&e.to_ascii_lowercase())) {
        for col in &fmt.columns {
            let merged = merge_rule_settings(&config.rules, &col.rules);
            let rules = scope_to_language(
                resolve_rules_from_map_with_locale(
                    &merged,
                    config.default_rules,
                    tzlint::message_locale_for(config),
                ),
                lang,
            );
            let column_plugins =
                plugins.rules_for_settings_with_locale(&merged, lang, Some(message_language))?;
            match &col.selector {
                tzlint_core::processor::ColumnSelector::Index(one_based) => {
                    rr.push_column_with_plugins(
                        one_based.checked_sub(1),
                        None,
                        rules,
                        column_plugins,
                    );
                }
                tzlint_core::processor::ColumnSelector::Name(name) => {
                    rr.push_column_with_plugins(None, Some(name.clone()), rules, column_plugins);
                }
            }
        }
    }
    Ok(rr)
}

/// The effective state of one rule (built-in or configured plugin) under a resolved [`Config`] —
/// what the `rules` subcommand reports. `severity` is the override when the config sets one (with
/// `severity_overridden` true), else the rule's default. `options` holds the config-supplied
/// options only when non-null.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleInfo {
    /// The rule id (built-in or plugin).
    pub id: Cow<'static, str>,
    /// Whether the rule runs under the current config (false when `config.rules` turns it off,
    /// or when `default-rules: false` and the built-in rule is absent from `config.rules`).
    pub enabled: bool,
    /// The effective severity: the config override if set, otherwise the rule's default.
    pub severity: Severity,
    /// Whether `severity` came from a config override rather than the rule default.
    pub severity_overridden: bool,
    /// The config-supplied options for this rule, if it set any (non-null).
    pub options: Option<Value>,
    /// Whether this rule comes from a configured WebAssembly plugin.
    pub is_plugin: bool,
    /// The plugin rule description, when `is_plugin`.
    pub description: Option<String>,
    /// The plugin version string, when `is_plugin` (shared across every rule in a pack).
    pub plugin_version: Option<Arc<str>>,
    /// Whether the rule runs when configuration does not explicitly mention it.
    pub default_enabled: bool,
    /// Whether the rule is disabled by an explicit `rules.<id>: false` entry.
    pub disabled_by_config: bool,
}

/// The effective [`RuleInfo`] for every built-in rule, in [`RULE_IDS`] order.
#[must_use]
pub fn rule_infos(config: &Config) -> Vec<RuleInfo> {
    RULE_IDS
        .iter()
        .map(|id| rule_info_for(config, id))
        .collect()
}

/// The [`RuleInfo`] for one rule id or alias (e.g. "MD001"), or `None` if it is not a built-in rule.
#[must_use]
pub fn rule_info(config: &Config, id: &str) -> Option<RuleInfo> {
    let canonical = tzlint_rules::resolve_rule_id(id);
    RULE_IDS
        .iter()
        .find(|known| **known == canonical)
        .map(|known| rule_info_for(config, known))
}

/// The effective [`RuleInfo`] for every rule declared by the configured plugin packs, including
/// disabled / opt-in defaults. Order follows config plugin declaration then pack metadata order.
#[must_use]
pub fn plugin_rule_infos(
    config: &Config,
    plugins: &crate::plugins::LoadedPlugins,
) -> Vec<RuleInfo> {
    plugins
        .rule_entries()
        .map(|entry| plugin_rule_info_for(config, entry))
        .collect()
}

/// The [`RuleInfo`] for one configured plugin rule id, or `None` if no loaded plugin declares it.
#[must_use]
pub fn plugin_rule_info(
    config: &Config,
    id: &str,
    plugins: &crate::plugins::LoadedPlugins,
) -> Option<RuleInfo> {
    plugins
        .rule_entries()
        .find(|entry| entry.rule_meta.id.as_str() == id)
        .map(|entry| plugin_rule_info_for(config, entry))
}

/// Compute the effective state of one configured plugin rule under `config`.
fn plugin_rule_info_for(config: &Config, entry: &PluginRuleEntrySource) -> RuleInfo {
    let setting = config.rules.get(&entry.rule_meta.id);
    let (enabled, disabled_by_config, override_severity, options) = match setting {
        Some(RuleSetting::Off) => (false, true, None, None),
        Some(RuleSetting::On { severity, options }) => (
            true,
            false,
            *severity,
            (!options.is_null()).then(|| options.clone()),
        ),
        None => (entry.default_enabled, false, None, None),
    };
    RuleInfo {
        id: Cow::Owned(entry.rule_meta.id.as_str().to_string()),
        enabled,
        severity: override_severity.unwrap_or(entry.rule_meta.default_severity),
        severity_overridden: override_severity.is_some(),
        options,
        is_plugin: true,
        description: Some(entry.description.clone()),
        plugin_version: Some(Arc::clone(&entry.plugin_version)),
        default_enabled: entry.default_enabled,
        disabled_by_config,
    }
}

/// Compute the effective state of `id` under `config`. `id` must be a built-in rule id (a
/// `&'static str` from [`RULE_IDS`]) so the resulting [`RuleInfo`] can borrow it.
fn rule_info_for(config: &Config, id: &'static str) -> RuleInfo {
    // Same precedence as the resolver (`canonicalize_rule_settings` in the facade): a
    // canonical-id entry beats an alias entry for the same rule within the same layer.
    let canonical_key = RuleId::from(id);
    let setting = config.rules.get(&canonical_key).or_else(|| {
        config.rules.iter().find_map(|(k, v)| {
            if k.as_str() != id && tzlint_rules::resolve_rule_id(k.as_str()) == id {
                Some(v)
            } else {
                None
            }
        })
    });
    let enabled = match setting {
        Some(RuleSetting::Off) => false,
        Some(RuleSetting::On { .. }) => true,
        None => config.default_rules && !is_default_off(id),
    };
    let (override_severity, options) = match setting {
        Some(RuleSetting::On { severity, options }) => {
            let options = (!options.is_null()).then(|| options.clone());
            (*severity, options)
        }
        _ => (None, None),
    };
    // The default severity comes from the constructed rule's meta; every RULE_IDS entry builds,
    // so the fallback is unreachable (avoids an unwrap in deny-unwrap code).
    let default_severity = build_rule(id, &Value::Null, None)
        .map_or(Severity::Warning, |rule| rule.meta().default_severity);
    RuleInfo {
        id: Cow::Borrowed(id),
        enabled,
        severity: override_severity.unwrap_or(default_severity),
        severity_overridden: override_severity.is_some(),
        options,
        is_plugin: false,
        description: None,
        plugin_version: None,
        default_enabled: !is_default_off(id),
        disabled_by_config: matches!(setting, Some(RuleSetting::Off)),
    }
}

/// The rule ids referenced in `config.rules` that are not built-in rules — most likely typos.
/// The CLI reports these so a misspelled setting is not silently ignored.
#[must_use]
pub fn unknown_rule_ids(config: &Config) -> Vec<String> {
    let known: BTreeSet<&str> = RULE_IDS.iter().copied().collect();
    config
        .rules
        .keys()
        .map(|id| id.as_str())
        .filter(|id| !known.contains(tzlint_rules::resolve_rule_id(id)))
        .map(str::to_string)
        .collect()
}

/// [`unknown_rule_ids`] excluding ids declared by configured plugins (active or disabled), so
/// configuring a plugin rule does not produce a spurious "unknown rule" note.
#[must_use]
pub fn unknown_rule_ids_excluding(config: &Config, known_plugin_ids: &[String]) -> Vec<String> {
    let known_plugins: BTreeSet<&str> = known_plugin_ids.iter().map(String::as_str).collect();
    unknown_rule_ids(config)
        .into_iter()
        .filter(|id| !known_plugins.contains(id.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use serde_json::Value;
    use tzlint_pdk::RuleId;

    fn config_with(rules: &[(&str, RuleSetting)]) -> Config {
        let mut map = BTreeMap::new();
        for (id, setting) in rules {
            map.insert(RuleId::from(*id), setting.clone());
        }
        Config {
            language: None,
            message_language: None,
            rules: map,
            ..Default::default()
        }
    }

    fn ids(rules: &[Box<dyn Rule>]) -> Vec<String> {
        rules
            .iter()
            .map(|r| r.meta().id.as_str().to_string())
            .collect()
    }

    #[test]
    fn default_config_runs_default_enabled_rules() {
        let rules = resolve_rules(&Config::default());
        let expected_count = RULE_IDS.len() - tzlint_rules::DEFAULT_OFF_RULE_IDS.len();
        assert_eq!(rules.len(), expected_count);
    }

    #[test]
    fn off_setting_disables_only_that_rule() {
        let target = RULE_IDS[0];
        let config = config_with(&[(target, RuleSetting::Off)]);
        let remaining = ids(&resolve_rules(&config));
        let expected_count = RULE_IDS.len() - tzlint_rules::DEFAULT_OFF_RULE_IDS.len() - 1;
        assert_eq!(remaining.len(), expected_count);
        assert!(
            !remaining.contains(&target.to_string()),
            "{target} should be disabled"
        );
    }

    #[test]
    fn default_rules_false_with_no_rules_runs_and_reports_nothing_enabled() {
        let config = Config {
            default_rules: false,
            ..Default::default()
        };
        assert!(resolve_rules(&config).is_empty());
        assert!(!any_effective_rules(&config));
        let infos = rule_infos(&config);
        assert!(infos.iter().all(|info| !info.enabled));
        assert!(!rule_info(&config, RULE_IDS[0]).unwrap().enabled);
    }

    #[test]
    fn default_rules_false_reports_and_runs_only_explicit_rules() {
        use tzlint_core::ConfigFormat;
        for rule_key in ["prh", "ja-prh"] {
            let config = Config::parse(
                &format!(r#"{{"default-rules":false,"rules":{{"{rule_key}":true}}}}"#),
                ConfigFormat::Json,
            )
            .unwrap();
            let ids: Vec<String> = resolve_rules(&config)
                .iter()
                .map(|r| r.meta().id.as_str().to_string())
                .collect();
            assert_eq!(ids, vec!["prh"], "rule_key={rule_key}");
            let infos = rule_infos(&config);
            let enabled: Vec<&str> = infos
                .iter()
                .filter(|info| info.enabled)
                .map(|info| info.id.as_ref())
                .collect();
            assert_eq!(enabled, vec!["prh"], "rule_key={rule_key}");
            assert!(any_effective_rules(&config), "rule_key={rule_key}");
        }
    }

    #[test]
    fn default_rules_false_with_presets_reports_only_preset_rules() {
        use tzlint_core::ConfigFormat;
        let technical = Config::parse(
            r#"{"default-rules":false,"extends":"ja-technical-writing"}"#,
            ConfigFormat::Json,
        )
        .unwrap();
        assert_eq!(resolve_rules(&technical).len(), 24);
        assert_eq!(
            rule_infos(&technical)
                .iter()
                .filter(|info| info.enabled)
                .count(),
            24
        );
        let combined = Config::parse(
            r#"{"default-rules":false,"extends":["ja-technical-writing","ja-spacing"]}"#,
            ConfigFormat::Json,
        )
        .unwrap();
        assert_eq!(resolve_rules(&combined).len(), 31);
        assert!(
            rule_info(&combined, "ja-space-around-code")
                .unwrap()
                .enabled
        );
        assert!(rule_info(&combined, "sentence-length").unwrap().enabled);
        assert!(!rule_info(&combined, "no-todo").unwrap().enabled);
    }

    #[test]
    fn on_setting_keeps_the_rule() {
        let target = RULE_IDS[0];
        let config = config_with(&[(
            target,
            RuleSetting::On {
                severity: None,
                options: Value::Null,
            },
        )]);
        assert!(ids(&resolve_rules(&config)).contains(&target.to_string()));
    }

    #[test]
    fn on_setting_applies_severity_override() {
        use tzlint_pdk::Severity;
        let target = "max-ten";
        let config = config_with(&[(
            target,
            RuleSetting::On {
                severity: Some(Severity::Error),
                options: Value::Null,
            },
        )]);
        let rules = resolve_rules(&config);
        let rule = rules
            .iter()
            .find(|r| r.meta().id.as_str() == target)
            .expect("max-ten should be enabled");
        assert_eq!(rule.meta().default_severity, Severity::Error);
    }

    #[test]
    fn unknown_rule_ids_are_reported() {
        let config = config_with(&[
            ("definitely-not-a-rule", RuleSetting::Off),
            (RULE_IDS[0], RuleSetting::Off),
        ]);
        assert_eq!(unknown_rule_ids(&config), vec!["definitely-not-a-rule"]);
    }

    #[test]
    fn known_rule_ids_are_not_reported() {
        let config = config_with(&[(RULE_IDS[0], RuleSetting::Off)]);
        assert!(unknown_rule_ids(&config).is_empty());
    }

    #[test]
    fn rule_infos_lists_all_in_order_enabled_by_default() {
        let infos = rule_infos(&Config::default());
        assert_eq!(infos.len(), RULE_IDS.len());
        assert_eq!(
            infos.iter().map(|i| i.id.as_ref()).collect::<Vec<_>>(),
            RULE_IDS
        );
        for info in &infos {
            assert_eq!(info.enabled, !is_default_off(info.id.as_ref()));
            assert!(!info.severity_overridden);
            assert!(info.options.is_none());
        }
    }

    #[test]
    fn rule_infos_marks_a_disabled_rule() {
        let target = RULE_IDS[0];
        let infos = rule_infos(&config_with(&[(target, RuleSetting::Off)]));
        let info = infos.iter().find(|i| i.id.as_ref() == target).unwrap();
        assert!(!info.enabled);
        let expected_enabled = RULE_IDS.len() - tzlint_rules::DEFAULT_OFF_RULE_IDS.len() - 1;
        assert_eq!(infos.iter().filter(|i| i.enabled).count(), expected_enabled);
    }

    #[test]
    fn rule_infos_applies_and_flags_a_severity_override() {
        let target = "max-ten";
        let infos = rule_infos(&config_with(&[(
            target,
            RuleSetting::On {
                severity: Some(Severity::Error),
                options: Value::Null,
            },
        )]));
        let info = infos.iter().find(|i| i.id.as_ref() == target).unwrap();
        assert!(info.enabled);
        assert_eq!(info.severity, Severity::Error);
        assert!(info.severity_overridden);
    }

    #[test]
    fn rule_info_captures_config_options_without_overriding_severity() {
        let target = "max-ten";
        let options = serde_json::json!({ "max": 0 });
        let config = config_with(&[(
            target,
            RuleSetting::On {
                severity: None,
                options: options.clone(),
            },
        )]);
        let info = rule_info(&config, target).unwrap();
        assert_eq!(info.options.as_ref(), Some(&options));
        assert!(!info.severity_overridden);
    }

    #[test]
    fn rule_info_canonical_spelling_wins_over_alias_in_same_layer() {
        use tzlint_pdk::Severity;
        let config = config_with(&[
            ("MD009", RuleSetting::Off),
            (
                "no-trailing-spaces",
                RuleSetting::On {
                    severity: Some(Severity::Error),
                    options: Value::Null,
                },
            ),
        ]);
        let info = rule_info(&config, "no-trailing-spaces").unwrap();
        assert!(info.enabled);
        assert!(info.severity_overridden);
        assert_eq!(info.severity, Severity::Error);
    }

    #[test]
    fn rule_info_accepts_md_alias() {
        let info = rule_info(&Config::default(), "MD001");
        assert!(info.is_some());
        assert_eq!(info.unwrap().id.as_ref(), "heading-increment");
    }

    #[test]
    fn rule_info_unknown_is_none() {
        assert!(rule_info(&Config::default(), "definitely-not-a-rule").is_none());
    }

    #[test]
    fn rule_info_default_severity_matches_the_built_rule() {
        // The reported default severity equals the constructed rule's meta severity, for every id.
        for id in RULE_IDS {
            let info = rule_info(&Config::default(), id).unwrap();
            let built = build_rule(id, &Value::Null, None).unwrap();
            assert_eq!(info.severity, built.meta().default_severity, "{id}");
            assert!(!info.severity_overridden, "{id}");
        }
    }
}

#[cfg(test)]
mod processing_builders {
    use super::*;
    use std::collections::BTreeMap;
    use tzlint_core::processor::{ColumnSelector, ParseMode};
    use tzlint_core::{ColumnConfig, Config, FormatConfig};
    use tzlint_pdk::RuleId;

    fn csv_config() -> Config {
        let mut formats = BTreeMap::new();
        formats.insert(
            "csv".into(),
            FormatConfig {
                has_header: true,
                delimiter: None,
                columns: vec![ColumnConfig {
                    selector: ColumnSelector::Name("body".into()),
                    parse_mode: ParseMode::PlainText,
                    rules: BTreeMap::new(),
                }],
            },
        );
        Config {
            formats,
            ..Default::default()
        }
    }

    #[test]
    fn processor_config_for_csv_extension() {
        let config = csv_config();
        let pcfg = processor_config_for(&config, Some("csv"));
        let d = pcfg.delimited.unwrap();
        assert!(d.has_header);
        assert_eq!(d.columns.len(), 1);
        assert_eq!(d.columns[0].selector, ColumnSelector::Name("body".into()));
        assert_eq!(d.columns[0].parse_mode, ParseMode::PlainText);
        // A markdown file → no delimited config.
        assert!(
            processor_config_for(&config, Some("md"))
                .delimited
                .is_none()
        );
    }

    #[test]
    fn region_rules_for_scopes_rules_by_document_language() {
        use tzlint_core::RegionTag;
        let names = |config: &Config| -> Vec<String> {
            region_rules_for(config, None)
                .for_tag(&RegionTag::whole())
                .iter()
                .map(|r| r.meta().id.as_str().to_string())
                .collect()
        };

        // Language unset ⇒ only language-neutral rules run; JA-only rules are scoped out.
        let unset = names(&Config::default());
        assert!(
            unset.contains(&"no-nfd".to_string()),
            "a neutral rule still runs"
        );
        assert!(
            !unset.contains(&"sentence-length".to_string()),
            "a JA-only rule is scoped out when the language is unset"
        );
        assert!(
            !unset.contains(&"no-doubled-joshi".to_string()),
            "a JA morphology rule is scoped out when the language is unset"
        );

        // language: ja ⇒ JA rules run alongside the neutral ones.
        let ja = names(&Config {
            language: Some("ja".into()),
            ..Default::default()
        });
        assert!(
            ja.contains(&"sentence-length".to_string()),
            "JA-only runs under ja"
        );
        assert!(
            ja.contains(&"no-nfd".to_string()),
            "neutral still runs under ja"
        );
    }

    #[test]
    fn facade_linter_matches_cli_resolver_path() {
        // Dispatch parity: the `tzlint` facade `Linter` and the CLI resolver path
        // (`region_rules_for` + `lint_document`) must report identical diagnostics for the
        // same config and text, including language scoping. This lives in the CLI crate
        // because the CLI is a binary crate whose resolver path is not importable from the
        // facade's own tests.
        use tzlint_core::{ConfigFormat, ProcessorConfig, Registry, lint_document};
        use tzlint_pdk::Diagnostic;

        fn normalised(diagnostics: &[Diagnostic]) -> Vec<(String, Severity, u32, u32, String)> {
            diagnostics
                .iter()
                .map(|d| {
                    (
                        d.rule_id.as_str().to_string(),
                        d.severity,
                        d.span.start,
                        d.span.end,
                        d.message.clone(),
                    )
                })
                .collect()
        }

        let text = "# 見出し\n\nﾊﾛｰ\n";
        for (config_json, expect_hankaku) in [(r#"{ "language": "ja" }"#, true), (r#"{}"#, false)] {
            let config = Config::parse(config_json, ConfigFormat::Json).unwrap();
            let registry = Registry::with_builtins();
            let cli_diags = lint_document(
                Some("md"),
                text,
                &registry,
                &ProcessorConfig::default(),
                &region_rules_for(&config, Some("md")),
                None,
            )
            .unwrap();
            let facade_diags = tzlint::Linter::from_config_json(config_json)
                .unwrap()
                .lint_text(text)
                .unwrap();
            assert_eq!(
                normalised(&facade_diags),
                normalised(&cli_diags),
                "facade and CLI paths diverged for config {config_json}"
            );
            let fired = facade_diags
                .iter()
                .any(|d| d.rule_id.as_str() == "no-hankaku-kana");
            assert_eq!(fired, expect_hankaku, "config {config_json}");
        }
    }

    #[test]
    fn region_rules_for_layers_column_overlay_over_base() {
        use tzlint_core::RegionTag;
        // Base disables no-todo; the body column re-enables it. The whole region uses the base
        // (no-todo absent), while the `body` column region runs no-todo.
        let mut formats = BTreeMap::new();
        let mut overlay = BTreeMap::new();
        overlay.insert(
            RuleId::from("no-todo"),
            RuleSetting::On {
                severity: None,
                options: Value::Null,
            },
        );
        formats.insert(
            "csv".into(),
            FormatConfig {
                has_header: true,
                delimiter: None,
                columns: vec![ColumnConfig {
                    selector: ColumnSelector::Name("body".into()),
                    parse_mode: ParseMode::PlainText,
                    rules: overlay,
                }],
            },
        );
        let mut base_rules = BTreeMap::new();
        base_rules.insert(RuleId::from("no-todo"), RuleSetting::Off);
        let config = Config {
            rules: base_rules,
            formats,
            ..Default::default()
        };

        let rr = region_rules_for(&config, Some("csv"));
        let has = |rules: &[&dyn Rule], id: &str| rules.iter().any(|r| r.meta().id.as_str() == id);
        // The whole-region (base) set has no-todo OFF.
        assert!(!has(&rr.for_tag(&RegionTag::whole()), "no-todo"));
        // The `body` column set has no-todo back ON (column overlay wins).
        assert!(has(
            &rr.for_tag(&RegionTag::column(1, Some("body".into()))),
            "no-todo"
        ));
        // A markdown file (no csv overlay) yields only the base set, never the column overlay.
        let md = region_rules_for(&config, Some("md"));
        assert!(!has(&md.for_tag(&RegionTag::whole()), "no-todo"));
    }

    fn overlay_config(base_id: &str, overlay_id: &str) -> Config {
        let mut formats = BTreeMap::new();
        let mut overlay = BTreeMap::new();
        overlay.insert(
            RuleId::from(overlay_id),
            RuleSetting::On {
                severity: None,
                options: Value::Null,
            },
        );
        formats.insert(
            "csv".into(),
            FormatConfig {
                has_header: true,
                delimiter: None,
                columns: vec![ColumnConfig {
                    selector: ColumnSelector::Name("body".into()),
                    parse_mode: ParseMode::PlainText,
                    rules: overlay,
                }],
            },
        );
        let mut base_rules = BTreeMap::new();
        base_rules.insert(RuleId::from(base_id), RuleSetting::Off);
        Config {
            rules: base_rules,
            formats,
            ..Default::default()
        }
    }

    #[test]
    fn column_overlay_wins_across_alias_spellings() {
        use tzlint_core::RegionTag;
        let has = |rules: &[&dyn Rule], id: &str| rules.iter().any(|r| r.meta().id.as_str() == id);
        // Base disables via alias, column re-enables via canonical id.
        let config = overlay_config("MD009", "no-trailing-spaces");
        let rr = region_rules_for(&config, Some("csv"));
        assert!(!has(&rr.for_tag(&RegionTag::whole()), "no-trailing-spaces"));
        assert!(has(
            &rr.for_tag(&RegionTag::column(1, Some("body".into()))),
            "no-trailing-spaces"
        ));
        // Base disables via canonical id, column re-enables via alias.
        let config = overlay_config("no-trailing-spaces", "MD009");
        let rr = region_rules_for(&config, Some("csv"));
        assert!(!has(&rr.for_tag(&RegionTag::whole()), "no-trailing-spaces"));
        assert!(has(
            &rr.for_tag(&RegionTag::column(1, Some("body".into()))),
            "no-trailing-spaces"
        ));
    }

    #[test]
    fn any_effective_rules_sees_alias_re_enabled_column_rule() {
        // Base disables everything, spelling this rule by its MD alias; the column overlay
        // re-enables it by canonical id. Pre-fix, the merged map keeps both keys and the
        // resolver's first match (the alias, sorted first) wins, hiding the re-enable.
        let mut base = all_base_off();
        base.remove(&RuleId::from("no-trailing-spaces"));
        base.insert(RuleId::from("MD009"), RuleSetting::Off);
        let mut overlay = BTreeMap::new();
        overlay.insert(
            RuleId::from("no-trailing-spaces"),
            RuleSetting::On {
                severity: None,
                options: Value::Null,
            },
        );
        let mut formats = BTreeMap::new();
        formats.insert(
            "csv".into(),
            FormatConfig {
                has_header: true,
                delimiter: None,
                columns: vec![ColumnConfig {
                    selector: ColumnSelector::Name("body".into()),
                    parse_mode: ParseMode::PlainText,
                    rules: overlay,
                }],
            },
        );
        let config = Config {
            rules: base,
            formats,
            ..Default::default()
        };
        assert!(any_effective_rules(&config));
    }

    /// A config that disables every built-in rule in the base set.
    fn all_base_off() -> BTreeMap<RuleId, RuleSetting> {
        RULE_IDS
            .iter()
            .map(|id| (RuleId::from(*id), RuleSetting::Off))
            .collect()
    }

    #[test]
    fn any_effective_rules_false_when_base_off_and_no_overlay() {
        let config = Config {
            rules: all_base_off(),
            ..Default::default()
        };
        assert!(!any_effective_rules(&config));
    }

    #[test]
    fn default_rules_false_column_overlay_runs_only_overlay_rules() {
        use tzlint_core::ConfigFormat;
        use tzlint_core::RegionTag;
        let has = |rules: &[&dyn Rule], id: &str| rules.iter().any(|r| r.meta().id.as_str() == id);
        // Opt-in base runs no built-ins, but the csv column overlay enables `no-todo`.
        let config = Config::parse(
            r#"{
                "default-rules": false,
                "formats": {
                    "csv": {
                        "header": true,
                        "columns": {
                            "body": {"parse-mode": "plain", "rules": {"no-todo": true}}
                        }
                    },
                    "tsv": {
                        "header": true,
                        "columns": {"body": {"parse-mode": "plain", "rules": {}}}
                    }
                }
            }"#,
            ConfigFormat::Json,
        )
        .unwrap();
        assert!(any_effective_rules(&config));
        let csv = region_rules_for(&config, Some("csv"));
        assert!(csv.for_tag(&RegionTag::whole()).is_empty());
        let column = csv.for_tag(&RegionTag::column(1, Some("body".into())));
        assert_eq!(column.len(), 1, "only the overlay rule should run");
        assert!(has(&column, "no-todo"));
        let tsv = region_rules_for(&config, Some("tsv"));
        assert!(tsv.for_tag(&RegionTag::whole()).is_empty());
        assert!(
            tsv.for_tag(&RegionTag::column(1, Some("body".into())))
                .is_empty()
        );
    }

    #[test]
    fn any_effective_rules_false_when_opt_in_without_rules_or_overlays() {
        let config = Config {
            default_rules: false,
            ..Default::default()
        };
        assert!(!any_effective_rules(&config));
    }

    #[test]
    fn any_effective_rules_true_when_a_column_overlay_re_enables_a_rule() {
        // Base disables everything, but the csv `body` column re-enables no-todo — so the run does
        // report something, and the "everything disabled" note must be suppressed.
        let mut overlay = BTreeMap::new();
        overlay.insert(
            RuleId::from("no-todo"),
            RuleSetting::On {
                severity: None,
                options: Value::Null,
            },
        );
        let mut formats = BTreeMap::new();
        formats.insert(
            "csv".into(),
            FormatConfig {
                has_header: true,
                delimiter: None,
                columns: vec![ColumnConfig {
                    selector: ColumnSelector::Name("body".into()),
                    parse_mode: ParseMode::PlainText,
                    rules: overlay,
                }],
            },
        );
        let config = Config {
            rules: all_base_off(),
            formats,
            ..Default::default()
        };
        assert!(any_effective_rules(&config));
    }
}
