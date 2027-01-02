//! Rule metadata the engine uses to schedule a rule.

use alloc::vec::Vec;

use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;

use crate::{RuleId, Severity};

/// What a rule needs from the engine before it can run, beyond visiting its [`NodeKind`]s.
///
/// This is **additive and defaults to "nothing"** ([`Requirements::default`]): an existing rule
/// declares no requirements and is scheduled exactly as before. A rule that reads morphological
/// tokens opts in via [`RuleMeta::with_morphology`], which lets the engine provision the right
/// dictionary and skip the rule (rather than feed it an empty table) when morphology is
/// unavailable for the document.
///
/// The fields are **private and only ever set together**, so an inconsistent state — a pinned
/// language without a morphology requirement — is unrepresentable: the engine can trust that
/// [`lang`](Self::lang) is `Some` exactly when [`needs_morphology`](Self::needs_morphology) is
/// `true`. The shape is kept open for a future language-agnostic morphology rule
/// (morphology required, no pinned language); that would be added through a new builder, never by
/// constructing this struct directly.
///
/// An **optional** morphology requirement ([`RuleMeta::with_optional_morphology`]) is recorded
/// separately in [`optional_lang`](Self::optional_lang): the rule runs with or without a table,
/// but uses tokens when a matching dictionary is available. It never implies
/// [`needs_morphology`](Self::needs_morphology), so required-only invariants and gates stay intact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Requirements {
    /// Whether the rule reads the morphology table for the nodes it visits.
    morphology: bool,
    /// The dictionary language the morphology backend must provision for this rule, if pinned.
    /// Set together with `morphology`, so it is `Some` only when `morphology` is `true`.
    lang: Option<Lang>,
    /// The dictionary language this rule can optionally use, if a provider is available. Does
    /// not make the rule inactive when morphology is absent.
    optional_lang: Option<Lang>,
}

impl Requirements {
    /// Whether the rule reads the morphology table for the nodes it visits.
    #[must_use]
    pub fn needs_morphology(&self) -> bool {
        self.morphology
    }

    /// The dictionary language the morphology backend must provision for this rule. `Some` only
    /// when [`needs_morphology`](Self::needs_morphology) is `true`; the two are set together.
    #[must_use]
    pub fn lang(&self) -> Option<Lang> {
        self.lang
    }

    /// The dictionary language this rule can optionally use, if a provider is available.
    #[must_use]
    pub fn optional_lang(&self) -> Option<Lang> {
        self.optional_lang
    }

    /// Whether the rule uses morphology at all — either required or optional.
    #[must_use]
    pub fn uses_morphology(&self) -> bool {
        self.morphology || self.optional_lang.is_some()
    }

    /// The language whose morphology this rule uses (required preferred, then optional).
    #[must_use]
    pub fn morphology_lang(&self) -> Option<Lang> {
        self.lang.or(self.optional_lang)
    }
}

/// Which document languages a rule applies to — independent of whether it needs morphology.
///
/// Defaults to [`Applicability::Neutral`]: a rule with no language tag runs on every document,
/// including one whose language is unset. A rule scoped to a [`Languages`](Applicability::Languages)
/// set runs only when the document's language is in that set, and **never** when the language is
/// unset — so a language-specific rule never fires on untagged text.
///
/// This descriptor is consumed by the engine's language scoping; it changes no scheduling on its
/// own and is purely additive to the PDK metadata — it touches neither the AST nor the wire format.
/// A morphology rule pinned via [`RuleMeta::with_morphology`] is implicitly scoped to its
/// dictionary language (the builder records it here too), so it is the single source of truth
/// [`applies_to`](RuleMeta::applies_to) reads.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Applicability {
    /// Runs on any document language, including when the language is unset. The default.
    #[default]
    Neutral,
    /// Runs only when the document language is one of these. Non-empty by construction — built one
    /// language at a time via [`RuleMeta::for_language`] (or pinned by `with_morphology`).
    Languages(Vec<Lang>),
}

/// Static metadata describing a rule: its id, the [`NodeKind`]s it wants to visit, its default
/// severity, and what it [`requires`](RuleMeta::requires) to run.
///
/// The engine applies the `node_kinds` filter itself (a rule is invoked only at matching
/// nodes), so a rule cannot silently observe nothing because it forgot to filter. A
/// cross-node (document-level) rule self-traverses via `NodeRef`: it either registers for
/// [`NodeKind::ROOT`] and walks the subtree from its [`check`](crate::Rule::check), or
/// registers for no kind and walks from [`finish`](crate::Rule::finish) via
/// [`Context::ast`](crate::Context::ast).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleMeta {
    pub id: RuleId,
    pub node_kinds: Vec<NodeKind>,
    pub default_severity: Severity,
    /// Capabilities the rule needs before it runs. Defaults to [`Requirements::default`]
    /// (nothing) — see [`with_morphology`](RuleMeta::with_morphology) to opt in. Private so the
    /// pair stays consistent; read it via [`requires`](RuleMeta::requires).
    requires: Requirements,
    /// Which document languages this rule applies to. Defaults to [`Applicability::Neutral`]
    /// (every document). Private so the engine reads it only through
    /// [`applies_to`](RuleMeta::applies_to); set it with [`for_language`](RuleMeta::for_language).
    applicability: Applicability,
    /// Whether this rule is active when configuration does not explicitly mention it. Defaults to
    /// `true`; opt-in rules mark themselves with [`default_off`](RuleMeta::default_off) or
    /// [`with_default_enabled`](RuleMeta::with_default_enabled).
    default_enabled: bool,
}

impl RuleMeta {
    /// Build metadata for a rule. It requires nothing beyond visiting its `node_kinds`; opt into
    /// extra capabilities with the builder methods (e.g. [`with_morphology`](Self::with_morphology)).
    pub fn new(
        id: impl Into<RuleId>,
        default_severity: Severity,
        node_kinds: impl Into<Vec<NodeKind>>,
    ) -> Self {
        RuleMeta {
            id: id.into(),
            default_severity,
            node_kinds: node_kinds.into(),
            requires: Requirements::default(),
            applicability: Applicability::Neutral,
            default_enabled: true,
        }
    }

    /// Mark this rule as disabled by default (opt-in until explicitly enabled in configuration).
    #[must_use]
    pub fn default_off(mut self) -> Self {
        self.default_enabled = false;
        self
    }

    /// Set whether this rule is enabled by default when configuration does not mention it.
    #[must_use]
    pub fn with_default_enabled(mut self, enabled: bool) -> Self {
        self.default_enabled = enabled;
        self
    }

    /// Declare that this rule reads the morphology table, pinned to dictionary language `lang`.
    ///
    /// The engine uses this to provision `lang`'s dictionary and to skip the rule when
    /// morphology is unavailable, instead of running it against an empty table. A morphology rule
    /// can only run where its dictionary is provisioned, so it is inherently scoped to `lang`:
    /// this also records that [`Applicability`], making it the single source of truth
    /// [`applies_to`](Self::applies_to) reads — no separate [`for_language`](Self::for_language)
    /// call is needed.
    #[must_use]
    pub fn with_morphology(mut self, lang: Lang) -> Self {
        self.requires = Requirements {
            morphology: true,
            lang: Some(lang),
            optional_lang: None,
        };
        self.applicability = Applicability::Languages(Vec::from([lang]));
        self
    }

    /// Declare that this rule can **optionally** use morphology pinned to `lang`.
    ///
    /// Unlike [`with_morphology`](Self::with_morphology), the rule is never skipped when
    /// morphology is absent; the engine attaches a table when one is available so the rule can
    /// refine its diagnostics, and otherwise the rule degrades gracefully. The rule is scoped to
    /// `lang` through [`for_language`](Self::for_language), just like any other language rule.
    ///
    /// **ABI v1 note:** the native engine, in-process `PluginRule` dispatch, and guest runner
    /// (`tzlint_pdk::guest`) all honor optional morphology via [`uses_morphology`](Self::uses_morphology).
    /// Frozen `PluginMetaV1` wire metadata (`rule_meta_to_wire`) currently only encodes *required*
    /// morphology in `requires_interfaces`, so out-of-process `.wasm` plugins that rely on
    /// morphology over Plugin ABI v1 should declare [`with_morphology`](Self::with_morphology).
    #[must_use]
    pub fn with_optional_morphology(mut self, lang: Lang) -> Self {
        self.requires.optional_lang = Some(lang);
        self.for_language(lang)
    }

    /// Scope this rule to documents written in `lang` (e.g. a JA-only typography rule).
    ///
    /// Additive: a rule with no such tag stays [`Applicability::Neutral`] and runs on every
    /// document. Call more than once to widen the set (idempotent per language). A morphology
    /// rule pinned via [`with_morphology`](Self::with_morphology) is already scoped to its
    /// dictionary language, so it needs no separate `for_language` tag.
    #[must_use]
    pub fn for_language(mut self, lang: Lang) -> Self {
        self.applicability = match self.applicability {
            Applicability::Neutral => Applicability::Languages(Vec::from([lang])),
            Applicability::Languages(mut langs) => {
                if !langs.contains(&lang) {
                    langs.push(lang);
                }
                Applicability::Languages(langs)
            }
        };
        self
    }

    /// Whether this rule wants to visit `kind`.
    pub fn visits(&self, kind: NodeKind) -> bool {
        self.node_kinds.contains(&kind)
    }

    /// The capabilities this rule needs before it runs (see [`with_morphology`](Self::with_morphology)).
    #[must_use]
    pub fn requires(&self) -> Requirements {
        self.requires
    }

    /// Whether this rule reads the morphology table (see [`with_morphology`](Self::with_morphology)).
    #[must_use]
    pub fn needs_morphology(&self) -> bool {
        self.requires.needs_morphology()
    }

    /// The dictionary language this rule's morphology requirement is pinned to, if any.
    #[must_use]
    pub fn required_lang(&self) -> Option<Lang> {
        self.requires.lang()
    }

    /// The dictionary language this rule can optionally use, if any.
    #[must_use]
    pub fn optional_morphology_lang(&self) -> Option<Lang> {
        self.requires.optional_lang()
    }

    /// Whether the rule uses morphology at all — either required or optional.
    #[must_use]
    pub fn uses_morphology(&self) -> bool {
        self.requires.uses_morphology()
    }

    /// The language whose morphology this rule uses (required preferred, then optional).
    #[must_use]
    pub fn morphology_lang(&self) -> Option<Lang> {
        self.requires.morphology_lang()
    }

    /// This rule's language [`Applicability`] (see [`for_language`](Self::for_language)).
    #[must_use]
    pub fn applicability(&self) -> &Applicability {
        &self.applicability
    }

    /// Whether this rule is enabled by default when configuration does not mention it.
    #[must_use]
    pub fn is_default_enabled(&self) -> bool {
        self.default_enabled
    }

    /// Whether this rule applies to a document whose language is `doc_lang` (`None` = unset).
    ///
    /// [`Neutral`](Applicability::Neutral) always applies — on any language and when the language
    /// is unset. A [`Languages`](Applicability::Languages) set applies only when `doc_lang` is one
    /// of its languages, and never when the language is unset. The engine consumes this for
    /// language scoping; on its own it changes no scheduling.
    #[must_use]
    pub fn applies_to(&self, doc_lang: Option<Lang>) -> bool {
        match &self.applicability {
            Applicability::Neutral => true,
            Applicability::Languages(langs) => doc_lang.is_some_and(|l| langs.contains(&l)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use tzlint_ast::morphology::Lang;

    #[test]
    fn visits_only_registered_kinds() {
        let meta = RuleMeta::new(
            "sentence-length",
            Severity::Warning,
            vec![NodeKind::PARAGRAPH, NodeKind::HEADING],
        );
        assert!(meta.visits(NodeKind::PARAGRAPH));
        assert!(meta.visits(NodeKind::HEADING));
        assert!(!meta.visits(NodeKind::TEXT));
        assert_eq!(meta.default_severity, Severity::Warning);
        assert_eq!(meta.id.as_str(), "sentence-length");
    }

    #[test]
    fn new_meta_requires_no_morphology_by_default() {
        let meta = RuleMeta::new("plain", Severity::Warning, vec![NodeKind::TEXT]);
        assert!(!meta.needs_morphology());
        assert_eq!(meta.required_lang(), None);
        assert_eq!(meta.requires(), Requirements::default());
    }

    #[test]
    fn requires_exposes_the_capability_bundle_through_accessors() {
        let plain = RuleMeta::new("plain", Severity::Warning, vec![NodeKind::TEXT]);
        let bundle = plain.requires();
        assert!(!bundle.needs_morphology());
        assert_eq!(bundle.lang(), None);

        let morph = RuleMeta::new("no-doubled-joshi", Severity::Warning, vec![NodeKind::TEXT])
            .with_morphology(Lang::JA);
        let bundle = morph.requires();
        assert!(bundle.needs_morphology());
        assert_eq!(bundle.lang(), Some(Lang::JA));
    }

    #[test]
    fn with_morphology_records_the_requirement_and_language() {
        let meta = RuleMeta::new("no-doubled-joshi", Severity::Warning, vec![NodeKind::TEXT])
            .with_morphology(Lang::JA);
        assert!(meta.needs_morphology());
        assert_eq!(meta.required_lang(), Some(Lang::JA));
    }

    #[test]
    fn with_morphology_leaves_the_other_metadata_intact() {
        let meta = RuleMeta::new("no-doubled-joshi", Severity::Error, vec![NodeKind::TEXT])
            .with_morphology(Lang::JA);
        assert_eq!(meta.id.as_str(), "no-doubled-joshi");
        assert_eq!(meta.default_severity, Severity::Error);
        assert!(meta.visits(NodeKind::TEXT));
    }

    #[test]
    fn applicability_defaults_to_neutral_and_runs_everywhere() {
        let meta = RuleMeta::new("no-nfd", Severity::Warning, vec![NodeKind::TEXT]);
        assert_eq!(meta.applicability(), &Applicability::Neutral);
        // Neutral runs on any language *and* when the language is unset.
        assert!(meta.applies_to(None));
        assert!(meta.applies_to(Some(Lang::JA)));
        assert!(meta.applies_to(Some(Lang::KO)));
    }

    #[test]
    fn for_language_scopes_to_that_language_and_never_to_unset() {
        let meta = RuleMeta::new(
            "sentence-length",
            Severity::Warning,
            vec![NodeKind::PARAGRAPH],
        )
        .for_language(Lang::JA);
        assert_eq!(
            meta.applicability(),
            &Applicability::Languages(vec![Lang::JA])
        );
        assert!(meta.applies_to(Some(Lang::JA)));
        assert!(!meta.applies_to(Some(Lang::KO)));
        // A language-scoped rule never fires on untagged (unset-language) text.
        assert!(!meta.applies_to(None));
    }

    #[test]
    fn for_language_chains_into_a_set_without_duplicates() {
        let meta = RuleMeta::new("hypothetical", Severity::Warning, vec![NodeKind::TEXT])
            .for_language(Lang::JA)
            .for_language(Lang::KO)
            .for_language(Lang::JA); // idempotent
        assert_eq!(
            meta.applicability(),
            &Applicability::Languages(vec![Lang::JA, Lang::KO])
        );
        assert!(meta.applies_to(Some(Lang::JA)));
        assert!(meta.applies_to(Some(Lang::KO)));
        assert!(!meta.applies_to(Some(Lang::ZH)));
        assert!(!meta.applies_to(None));
    }

    #[test]
    fn with_morphology_implies_language_applicability() {
        // A morphology rule pinned to a dictionary language is inherently scoped to it — the
        // single source of truth `applies_to` reads, no separate `for_language` needed.
        let meta = RuleMeta::new(
            "no-doubled-joshi",
            Severity::Warning,
            vec![NodeKind::PARAGRAPH],
        )
        .with_morphology(Lang::JA);
        assert_eq!(
            meta.applicability(),
            &Applicability::Languages(vec![Lang::JA])
        );
        assert!(meta.applies_to(Some(Lang::JA)));
        assert!(!meta.applies_to(Some(Lang::KO)));
        assert!(!meta.applies_to(None));
    }

    #[test]
    fn with_optional_morphology_is_additive_and_scopes_applicability() {
        let meta = RuleMeta::new("max-ten", Severity::Warning, vec![NodeKind::PARAGRAPH])
            .with_optional_morphology(Lang::JA);
        assert!(!meta.needs_morphology());
        assert_eq!(meta.required_lang(), None);
        assert_eq!(meta.optional_morphology_lang(), Some(Lang::JA));
        assert!(meta.uses_morphology());
        assert_eq!(meta.morphology_lang(), Some(Lang::JA));
        assert_eq!(meta.requires().optional_lang(), Some(Lang::JA));
        assert!(meta.requires().uses_morphology());
        assert_eq!(meta.requires().morphology_lang(), Some(Lang::JA));

        // Scoped to the optional dictionary language, never to other or unset languages.
        assert_eq!(
            meta.applicability(),
            &Applicability::Languages(vec![Lang::JA])
        );
        assert!(meta.applies_to(Some(Lang::JA)));
        assert!(!meta.applies_to(Some(Lang::KO)));
        assert!(!meta.applies_to(None));
    }

    #[test]
    fn default_enabled_defaults_to_true_and_can_opt_out() {
        let on = RuleMeta::new("default-on", Severity::Warning, vec![NodeKind::TEXT]);
        assert!(on.is_default_enabled());

        let off = RuleMeta::new("opt-in", Severity::Warning, vec![NodeKind::TEXT]).default_off();
        assert!(!off.is_default_enabled());

        let toggled = off.with_default_enabled(true);
        assert!(toggled.is_default_enabled());
    }
}
