//! Presets: named base rule sets a user config layers over.

use std::collections::BTreeMap;

use tzlint_pdk::RuleId;

use super::{Config, RuleSetting};

/// A built-in preset: a base set of rule settings the user config overrides by id.
///
/// The concrete rule sets reference `tzlint_rules` ids as strings (no crate dependency); the
/// resolution machinery ([`resolve`]) layers a preset under the user config, and the CLI selects
/// a preset via the config's `extends` key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// A small, broadly-applicable base for Japanese prose.
    JaBasic,
    /// The stricter Japanese technical-writing rule set.
    JaTechnicalWriting,
    /// The opt-in Japanese spacing rules (the seven spacing rules that are off by default).
    JaSpacing,
}

impl Preset {
    /// The preset's stable string id (as used in config/CLI).
    pub fn id(self) -> &'static str {
        match self {
            Preset::JaBasic => "ja-basic",
            Preset::JaTechnicalWriting => "ja-technical-writing",
            Preset::JaSpacing => "ja-spacing",
        }
    }

    /// Parse a preset id, or `None` if unrecognized.
    pub fn from_id(id: &str) -> Option<Preset> {
        match id {
            "ja-basic" => Some(Preset::JaBasic),
            "ja-technical-writing" => Some(Preset::JaTechnicalWriting),
            "ja-spacing" => Some(Preset::JaSpacing),
            _ => None,
        }
    }

    /// The document language this preset implies, layered under (and overridden by) the user's own
    /// `language`. The `ja-*` presets imply `"ja"` so their Japanese rules run out of the box; a
    /// future language-neutral preset would return `None`.
    pub fn language(self) -> Option<&'static str> {
        match self {
            Preset::JaBasic | Preset::JaTechnicalWriting | Preset::JaSpacing => Some("ja"),
        }
    }

    /// The rule settings this preset contributes as a base layer.
    ///
    /// Rule ids are referenced as strings (no dependency on `tzlint_rules`); they MUST match the
    /// ids in `tzlint_rules::RULE_IDS` verbatim. The morphology-backed style rules (`no-doubled-joshi`
    /// and the `no-mix-dearu-desumasu` family) are part of `ja-technical-writing`; each is a no-op
    /// until a dictionary is provisioned (the engine skips it), so enabling them without a configured
    /// `morphology` source is harmless. The options set here are routed into the constructed rule
    /// instances (via `tzlint_rules::build_rule`) when a config selects this preset through `extends`.
    fn rules(self) -> BTreeMap<RuleId, RuleSetting> {
        match self {
            Preset::JaBasic => ja_basic(),
            Preset::JaTechnicalWriting => ja_technical_writing(),
            Preset::JaSpacing => ja_spacing(),
        }
    }
}

/// Enable a rule with the given options and no severity override.
fn on(options: serde_json::Value) -> RuleSetting {
    RuleSetting::On {
        severity: None,
        options,
    }
}

/// The `ja-basic` preset: a small, broadly-applicable base.
fn ja_basic() -> BTreeMap<RuleId, RuleSetting> {
    use serde_json::Value;
    [
        ("no-hankaku-kana", on(Value::Null)),
        ("no-mixed-zenkaku-hankaku-alphabet", on(Value::Null)),
        ("no-nfd", on(Value::Null)),
        ("no-zero-width-spaces", on(Value::Null)),
        ("ja-no-mixed-period", on(Value::Null)),
    ]
    .into_iter()
    .map(|(id, setting)| (RuleId::from(id), setting))
    .collect()
}

/// The `ja-technical-writing` preset: stricter, with thresholds.
///
/// This mirrors the full 23-rule `textlint-rule-preset-ja-technical-writing` composition (its
/// `rulesConfig` defaults are copied verbatim — `max-comma` 3, `max-ten` 3, `max-kanji-continuous-len`
/// 6, `sentence-length` 100, the rest enabled), plus one tsuzulint-original surface rule that has no
/// upstream counterpart: `no-mixed-zenkaku-hankaku-alphabet`. The morphology-backed rules are no-ops
/// until a dictionary is provisioned (the engine skips morphology rules when there is no tokenizer),
/// so enabling them here is safe even when `morphology` is unconfigured.
fn ja_technical_writing() -> BTreeMap<RuleId, RuleSetting> {
    use serde_json::{Value, json};
    [
        // Surface rules with thresholds (upstream `rulesConfig` values).
        ("sentence-length", on(json!({ "max": 100 }))),
        ("max-comma", on(json!({ "max": 3 }))),
        ("max-ten", on(json!({ "max": 3 }))),
        ("max-kanji-continuous-len", on(json!({ "max": 6 }))),
        // Surface rules, enabled with defaults.
        ("arabic-kanji-numbers", on(Value::Null)),
        ("ja-no-mixed-period", on(Value::Null)),
        ("no-nfd", on(Value::Null)),
        ("no-invalid-control-character", on(Value::Null)),
        ("no-zero-width-spaces", on(Value::Null)),
        ("no-exclamation-question-mark", on(Value::Null)),
        ("no-hankaku-kana", on(Value::Null)),
        ("ja-no-weak-phrase", on(Value::Null)),
        ("ja-no-abusage", on(Value::Null)),
        ("ja-no-redundant-expression", on(Value::Null)),
        ("ja-unnatural-alphabet", on(Value::Null)),
        ("no-unmatched-pair", on(Value::Null)),
        // tsuzulint-original surface rule (no upstream-preset counterpart).
        ("no-mixed-zenkaku-hankaku-alphabet", on(Value::Null)),
        // Morphology-backed style rules (a no-op until a dictionary is provisioned).
        ("no-mix-dearu-desumasu", on(Value::Null)),
        ("no-doubled-conjunction", on(Value::Null)),
        ("no-doubled-conjunctive-particle-ga", on(Value::Null)),
        ("no-double-negative-ja", on(Value::Null)),
        ("no-dropping-the-ra", on(Value::Null)),
        ("no-doubled-joshi", on(Value::Null)),
        ("ja-no-successive-word", on(Value::Null)),
    ]
    .into_iter()
    .map(|(id, setting)| (RuleId::from(id), setting))
    .collect()
}

/// The `ja-spacing` preset: the seven opt-in Japanese spacing rules, all off by default.
fn ja_spacing() -> BTreeMap<RuleId, RuleSetting> {
    use serde_json::Value;
    [
        "ja-space-between-half-and-full-width",
        "ja-space-around-code",
        "ja-space-around-link",
        "ja-space-after-exclamation",
        "ja-space-after-question",
        "ja-no-space-between-full-width",
        "ja-no-space-around-parentheses",
    ]
    .into_iter()
    .map(|id| (RuleId::from(id), on(Value::Null)))
    .collect()
}

/// Resolve a `user` config over an optional `preset` base.
///
/// The preset's rules form the base layer; the user's rules override by id (user wins on a
/// collision). `language` comes from the user config, falling back to the preset's implied
/// language (a `ja-*` preset implies `"ja"`, so its Japanese rules run without the user writing
/// `language: ja`); `message_language` is the user's alone.
pub fn resolve(preset: Option<Preset>, user: Config) -> Config {
    let base = preset.map(Preset::rules).unwrap_or_default();
    Config {
        language: user
            .language
            .or_else(|| preset.and_then(Preset::language).map(str::to_string)),
        message_language: user.message_language,
        default_rules: user.default_rules,
        rules: merge(base, user.rules),
        // Formats are not preset-layered; layering preserves the user's resolved formats.
        formats: user.formats,
        // Morphology is likewise the user's own setting; presets never supply one.
        morphology: user.morphology,
        // Plugins are likewise the user's own setting; presets never supply them.
        plugins: user.plugins,
        // Diagnostic filters are likewise the user's own setting; presets never supply them.
        filters: user.filters,
    }
}

/// Overlay `user` rules onto `base` rules; on a shared id, `user` wins.
fn merge(
    mut base: BTreeMap<RuleId, RuleSetting>,
    user: BTreeMap<RuleId, RuleSetting>,
) -> BTreeMap<RuleId, RuleSetting> {
    base.extend(user);
    base
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn on() -> RuleSetting {
        RuleSetting::On {
            severity: None,
            options: Value::Null,
        }
    }

    #[test]
    fn preset_id_roundtrips() {
        for p in [
            Preset::JaBasic,
            Preset::JaTechnicalWriting,
            Preset::JaSpacing,
        ] {
            assert_eq!(Preset::from_id(p.id()), Some(p));
        }
        assert_eq!(Preset::from_id("nope"), None);
    }

    #[test]
    fn merge_user_overrides_base_by_id() {
        let mut base = BTreeMap::new();
        base.insert(RuleId::from("shared"), RuleSetting::Off);
        base.insert(RuleId::from("base-only"), on());
        let mut user = BTreeMap::new();
        user.insert(RuleId::from("shared"), on()); // user re-enables a base-disabled rule
        user.insert(RuleId::from("user-only"), RuleSetting::Off);

        let merged = merge(base, user);
        assert_eq!(merged.get(&RuleId::from("shared")), Some(&on()));
        assert_eq!(merged.get(&RuleId::from("base-only")), Some(&on()));
        assert_eq!(
            merged.get(&RuleId::from("user-only")),
            Some(&RuleSetting::Off)
        );
        assert_eq!(merged.len(), 3);
    }

    #[test]
    fn resolve_layers_preset_under_user() {
        let user = Config {
            language: Some("ja".into()),
            message_language: Some("en".into()),
            rules: {
                let mut m = BTreeMap::new();
                m.insert(RuleId::from("no-hankaku-kana"), RuleSetting::Off); // override a preset rule
                m.insert(RuleId::from("custom-rule"), on()); // user-only
                m
            },
            ..Default::default()
        };
        let resolved = resolve(Some(Preset::JaBasic), user.clone());
        // Languages come from the user.
        assert_eq!(resolved.language.as_deref(), Some("ja"));
        assert_eq!(resolved.message_language.as_deref(), Some("en"));
        // The user override wins on a shared id.
        assert_eq!(
            resolved.rules.get(&RuleId::from("no-hankaku-kana")),
            Some(&RuleSetting::Off)
        );
        // The preset's other rule is present as the base layer; the user-only rule is kept.
        assert!(
            resolved
                .rules
                .contains_key(&RuleId::from("no-mixed-zenkaku-hankaku-alphabet"))
        );
        assert!(resolved.rules.contains_key(&RuleId::from("custom-rule")));
        // No preset → identity.
        assert_eq!(resolve(None, user.clone()), user);
    }

    #[test]
    fn a_ja_preset_implies_language_ja_unless_the_user_sets_it() {
        // A `ja-*` preset implies `language: ja`, so its JA rules fire out of the box without the
        // user having to write `language: ja`.
        let resolved = resolve(Some(Preset::JaTechnicalWriting), Config::default());
        assert_eq!(resolved.language.as_deref(), Some("ja"));

        // The user's own language wins over the preset's implied one.
        let user = Config {
            language: Some("ko".into()),
            ..Default::default()
        };
        let resolved = resolve(Some(Preset::JaTechnicalWriting), user);
        assert_eq!(resolved.language.as_deref(), Some("ko"));

        // No preset ⇒ language is whatever the user had (here, unset).
        assert_eq!(resolve(None, Config::default()).language, None);
    }

    #[test]
    fn presets_are_populated_with_kebab_ids() {
        for preset in [
            Preset::JaBasic,
            Preset::JaTechnicalWriting,
            Preset::JaSpacing,
        ] {
            let rules = preset.rules();
            assert!(!rules.is_empty(), "{} should have rules", preset.id());
            for id in rules.keys() {
                assert!(
                    id.as_str()
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                    "non-kebab rule id: {}",
                    id.as_str()
                );
            }
        }
        // ja-technical-writing carries thresholds (sentence-length); ja-basic does not.
        assert!(
            Preset::JaTechnicalWriting
                .rules()
                .contains_key(&RuleId::from("sentence-length"))
        );
        assert!(
            !Preset::JaBasic
                .rules()
                .contains_key(&RuleId::from("sentence-length"))
        );
    }

    #[test]
    fn ja_technical_writing_enables_the_morphology_flagship_rule() {
        // `no-doubled-joshi` is the morphology-backed flagship of the technical-writing preset. It
        // is a no-op until a dictionary is provisioned (engine skips it), so enabling it in the
        // preset is safe even when morphology is unconfigured.
        assert!(
            Preset::JaTechnicalWriting
                .rules()
                .contains_key(&RuleId::from("no-doubled-joshi")),
            "ja-technical-writing should enable no-doubled-joshi"
        );
        // It is intentionally NOT in the lighter ja-basic preset.
        assert!(
            !Preset::JaBasic
                .rules()
                .contains_key(&RuleId::from("no-doubled-joshi"))
        );
    }

    #[test]
    fn ja_technical_writing_bundles_the_morphology_style_rules() {
        // The Japanese morphology *style* rules mirror textlint's preset-ja-technical-writing
        // composition: they ship enabled in the technical-writing preset (a no-op until a
        // dictionary is provisioned, exactly like no-doubled-joshi), and are absent from the
        // lighter ja-basic base.
        let style_rules = [
            "no-mix-dearu-desumasu",
            "no-doubled-conjunctive-particle-ga",
            "ja-no-redundant-expression",
            "no-dropping-the-ra",
            "no-double-negative-ja",
            // R9 morphology-backed parity rules.
            "no-doubled-conjunction",
            "ja-no-successive-word",
        ];
        let technical = Preset::JaTechnicalWriting.rules();
        let basic = Preset::JaBasic.rules();
        for id in style_rules {
            assert!(
                technical.contains_key(&RuleId::from(id)),
                "ja-technical-writing should bundle {id}"
            );
            assert!(
                !basic.contains_key(&RuleId::from(id)),
                "ja-basic should not bundle the style rule {id}"
            );
        }
    }

    #[test]
    fn ja_technical_writing_has_full_upstream_preset_parity() {
        // `ja-technical-writing` mirrors the full 23-rule `textlint-rule-preset-ja-technical-writing`
        // composition. This pins the complete upstream rule set (ids + the threshold values from the
        // upstream `rulesConfig`), so a dropped or mis-defaulted parity rule fails loudly.
        let technical = Preset::JaTechnicalWriting.rules();

        // Every rule of the upstream preset, with its upstream-default options where applicable.
        let upstream: &[(&str, Value)] = &[
            ("sentence-length", json!({ "max": 100 })),
            ("max-comma", json!({ "max": 3 })),
            ("max-ten", json!({ "max": 3 })),
            ("max-kanji-continuous-len", json!({ "max": 6 })),
            ("no-mix-dearu-desumasu", Value::Null),
            ("ja-no-mixed-period", Value::Null),
            ("arabic-kanji-numbers", Value::Null),
            ("no-doubled-conjunction", Value::Null),
            ("no-doubled-conjunctive-particle-ga", Value::Null),
            ("no-double-negative-ja", Value::Null),
            ("no-doubled-joshi", Value::Null),
            ("no-dropping-the-ra", Value::Null),
            ("no-nfd", Value::Null),
            ("no-invalid-control-character", Value::Null),
            ("no-zero-width-spaces", Value::Null),
            ("no-exclamation-question-mark", Value::Null),
            ("no-hankaku-kana", Value::Null),
            ("ja-no-weak-phrase", Value::Null),
            ("ja-no-successive-word", Value::Null),
            ("ja-no-abusage", Value::Null),
            ("ja-no-redundant-expression", Value::Null),
            ("ja-unnatural-alphabet", Value::Null),
            ("no-unmatched-pair", Value::Null),
        ];
        assert_eq!(upstream.len(), 23, "upstream preset has 23 rules");

        for (id, want_options) in upstream {
            match technical.get(&RuleId::from(*id)) {
                Some(RuleSetting::On { options, .. }) => assert_eq!(
                    options, want_options,
                    "ja-technical-writing rule {id} should carry the upstream default options"
                ),
                other => panic!("ja-technical-writing should enable {id}, got {other:?}"),
            }
        }
    }

    #[test]
    fn prh_is_not_bundled_in_a_preset() {
        // `prh` is configured per project (its term list is supplied via `options.terms`), so it
        // is intentionally not part of any built-in preset — it is a no-op without terms. Neither
        // the canonical id nor the `ja-prh` alias should appear.
        for preset in [
            Preset::JaBasic,
            Preset::JaTechnicalWriting,
            Preset::JaSpacing,
        ] {
            for id in ["prh", "ja-prh"] {
                assert!(
                    !preset.rules().contains_key(&RuleId::from(id)),
                    "{} should not bundle {id}",
                    preset.id()
                );
            }
        }
    }

    #[test]
    fn ja_spacing_enables_all_seven_opt_in_spacing_rules() {
        let spacing = Preset::JaSpacing.rules();
        let expected = [
            "ja-space-between-half-and-full-width",
            "ja-space-around-code",
            "ja-space-around-link",
            "ja-space-after-exclamation",
            "ja-space-after-question",
            "ja-no-space-between-full-width",
            "ja-no-space-around-parentheses",
        ];
        assert_eq!(spacing.len(), expected.len());
        for id in expected {
            assert_eq!(
                spacing.get(&RuleId::from(id)),
                Some(&on()),
                "ja-spacing should enable {id} with null options"
            );
        }
        assert_eq!(Preset::JaSpacing.language(), Some("ja"));
    }

    #[test]
    fn resolve_preserves_the_users_default_rules_mode() {
        let user = Config {
            default_rules: false,
            ..Default::default()
        };
        assert!(!resolve(Some(Preset::JaSpacing), user).default_rules);
        assert!(resolve(Some(Preset::JaBasic), Config::default()).default_rules);
    }
}

#[cfg(test)]
mod filter_preset_tests {
    use super::*;
    use crate::config::FilterConfig;
    use tzlint_ast::NodeKind;

    #[test]
    fn resolve_preserves_user_filters() {
        let filters = FilterConfig {
            comments: false,
            node_types: vec![NodeKind::CODE],
            allowlist: vec!["foo".into()],
        };
        let user = Config {
            filters: filters.clone(),
            ..Default::default()
        };
        assert_eq!(resolve(Some(Preset::JaBasic), user).filters, filters);
    }
}
