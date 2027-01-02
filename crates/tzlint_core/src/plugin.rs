//! The plugin rule seam: a format-neutral trait the core dispatches alongside native [`Rule`]s
//! without depending on any WebAssembly runtime.
//!
//! `tzlint_core` stays `wasm32`-clean and free of `wasmtime` / `tzlint_plugin_host`. Embedders
//! (today the native CLI and LSP) compile `.wasm` plugins behind the [`Host`](crate::Host) I/O
//! boundary and adapt them to [`PluginRule`]. The core then hands each plugin the already-archived
//! AST (and optional morphology archive) **once per document or cell**, so plugins never force a
//! re-serialization and never cross the host/guest boundary per node.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Diagnostic, RuleId, RuleMeta, Severity};

use crate::config::RuleSetting;

/// Maximum size, in bytes, of a plugin `.wasm` module read through [`Host::read_bytes`].
///
/// Bounded so a corrupt or hostile plugin path cannot exhaust memory; matches the practical
/// ceiling for a compiled lint rule while leaving ample headroom for realistic modules.
///
/// [`Host::read_bytes`]: crate::Host::read_bytes
pub const MAX_PLUGIN_BYTES: usize = 32 * 1024 * 1024;

/// Per-rule runtime configuration passed to a [`PluginRule`] when narrowing a pack to one
/// dispatch context (base config or CSV/TSV column overlay).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRuleConfig {
    /// Stable identifier of the active rule.
    pub rule_id: RuleId,
    /// Effective severity after config and column overrides.
    pub severity: Severity,
    /// Optional serialized JSON options (`None` when omitted or JSON `null`).
    pub options_json: Option<String>,
}

/// A compiled lint rule (or multi-rule pack) that executes outside the core's native
/// [`Rule`](tzlint_pdk::Rule) walk.
///
/// The adapter owns the runtime-specific state (for the native host, a compiled `CompiledPlugin`),
/// while the core owns scheduling, ordering, autofix, and caching. `metas()` supplies the same
/// [`RuleMeta`]s the native engine uses for language applicability, default activation, and
/// morphology requirements; one plugin unit can carry `1..=N` rules and is invoked once per
/// document/cell.
pub trait PluginRule: Send + Sync {
    /// Static metadata for every rule exposed by this plugin unit (1 for a single-rule
    /// plugin, 1..=N for a multi-rule plugin pack).
    fn metas(&self) -> &[RuleMeta];

    /// Display name for error reporting (defaults to the first rule id, or `"plugin"`).
    fn name(&self) -> &str {
        self.metas()
            .first()
            .map(|meta| meta.id.as_str())
            .unwrap_or("plugin")
    }

    /// Run one lint pass over the already-archived AST and optional archived morphology table.
    ///
    /// Called at most once per linted document/cell for the whole pack. `morphology_archive` is
    /// `Some` only when at least one rule in [`metas`](Self::metas) requires morphology and a
    /// morphology table was built.
    ///
    /// # Errors
    ///
    /// Returns a human-readable message when the plugin runtime fails (trap, timeout, malformed
    /// output, plugin-reported error, …). The core surfaces it as a [`ParseError`](crate::ParseError).
    fn lint_archive(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
    ) -> Result<Vec<Diagnostic>, String>;

    /// Run one lint pass with an explicit active-rule configuration.
    ///
    /// Multi-rule plugin adapters (such as a WASM pack backed by `CompiledPlugin`) override
    /// this to forward `active` directly as `run-config`, so disabled rules are never
    /// constructed or executed inside the guest and per-rule `options_json` and `severity`
    /// overrides take effect natively.
    ///
    /// The default implementation delegates to [`lint_archive`](Self::lint_archive), retains
    /// only diagnostics whose `rule_id` is in `active`, and rewrites each diagnostic's
    /// `severity` to the configured value. Adapters that rely on this fallback cannot apply
    /// runtime `options_json` changes and must pre-bake options before registration.
    ///
    /// # Errors
    ///
    /// Same error contract as [`lint_archive`](Self::lint_archive).
    fn lint_archive_with_config(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active: &[PluginRuleConfig],
    ) -> Result<Vec<Diagnostic>, String> {
        if active.is_empty() {
            return Ok(Vec::new());
        }
        let active_by_id: HashMap<&RuleId, Severity> = active
            .iter()
            .map(|config| (&config.rule_id, config.severity))
            .collect();
        let mut diagnostics = self.lint_archive(ast_archive, morphology_archive)?;
        diagnostics.retain_mut(|diagnostic| {
            let Some(&severity) = active_by_id.get(&diagnostic.rule_id) else {
                return false;
            };
            diagnostic.severity = severity;
            true
        });
        Ok(diagnostics)
    }

    /// Run one lint pass with an explicit active-rule configuration and resolved diagnostic
    /// `message_language` (e.g. `"ja"`, `"en"`).
    ///
    /// Adapters that can forward a locale to the plugin runtime override this method. The
    /// default implementation ignores `message_language` and delegates to
    /// [`lint_archive_with_config`](Self::lint_archive_with_config), keeping existing adapters
    /// source-compatible.
    ///
    /// # Errors
    ///
    /// Same error contract as [`lint_archive`](Self::lint_archive).
    fn lint_archive_with_options(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active: &[PluginRuleConfig],
        message_language: Option<&str>,
    ) -> Result<Vec<Diagnostic>, String> {
        let _ = message_language;
        self.lint_archive_with_config(ast_archive, morphology_archive, active)
    }

    /// Content fingerprint of the compiled plugin, folded into the cache key.
    fn fingerprint(&self) -> &[u8] {
        &[]
    }
}

/// Whether a plugin rule is active under an explicit `(setting, lang)` pair:
/// - `Some(RuleSetting::Off)` disables the rule,
/// - `Some(RuleSetting::On { .. })` enables even opt-in (`default_enabled == false`) rules
///   when language-applicable,
/// - `None` uses `meta.is_default_enabled() && meta.applies_to(lang)`.
#[must_use]
pub fn is_plugin_rule_active(
    meta: &RuleMeta,
    setting: Option<&RuleSetting>,
    lang: Option<Lang>,
) -> bool {
    match setting {
        Some(RuleSetting::Off) => false,
        Some(RuleSetting::On { .. }) => meta.applies_to(lang),
        None => meta.is_default_enabled() && meta.applies_to(lang),
    }
}

/// Narrow `plugins` to the rules active under `(rules, lang)`, honoring `default_enabled`,
/// `Off`, language applicability, `severity`, and `options` through
/// [`PluginRule::lint_archive_with_config`].
///
/// Packs with zero active rules are omitted completely so they are never invoked and never
/// trigger morphology provisioning.
#[must_use]
pub fn resolve_plugins(
    rules: &BTreeMap<RuleId, RuleSetting>,
    lang: Option<Lang>,
    plugins: &[Arc<dyn PluginRule>],
) -> Vec<Arc<dyn PluginRule>> {
    resolve_plugins_with_locale(rules, lang, plugins, None)
}

/// Narrow `plugins` to the rules active under `(rules, lang)` like [`resolve_plugins`], while
/// attaching the resolved diagnostic `message_language` so adapters can forward it to the
/// plugin runtime via [`PluginRule::lint_archive_with_options`].
#[must_use]
pub fn resolve_plugins_with_locale(
    rules: &BTreeMap<RuleId, RuleSetting>,
    lang: Option<Lang>,
    plugins: &[Arc<dyn PluginRule>],
    message_language: Option<&str>,
) -> Vec<Arc<dyn PluginRule>> {
    let mut resolved: Vec<Arc<dyn PluginRule>> = Vec::new();
    for plugin in plugins {
        let mut active_metas = Vec::new();
        let mut active_configs = Vec::new();
        for meta in plugin.metas() {
            let setting = rules.get(&meta.id);
            if !is_plugin_rule_active(meta, setting, lang) {
                continue;
            }
            let (severity_override, options_json) = match setting {
                Some(RuleSetting::On { severity, options }) => {
                    let options_json = if options.is_null() {
                        None
                    } else {
                        serde_json::to_string(options).ok()
                    };
                    (*severity, options_json)
                }
                _ => (None, None),
            };
            let effective_severity = severity_override.unwrap_or(meta.default_severity);
            let mut exposed = meta.clone();
            exposed.default_severity = effective_severity;
            active_configs.push(PluginRuleConfig {
                rule_id: exposed.id.clone(),
                severity: effective_severity,
                options_json,
            });
            active_metas.push(exposed);
        }
        if active_metas.is_empty() {
            continue;
        }
        let active_ids: HashSet<RuleId> = active_metas.iter().map(|meta| meta.id.clone()).collect();
        resolved.push(Arc::new(ConfiguredPlugin {
            inner: Arc::clone(plugin),
            active_metas,
            active_ids,
            active_configs,
            message_language: message_language.map(str::to_owned),
        }));
    }
    resolved
}

struct ConfiguredPlugin {
    inner: Arc<dyn PluginRule>,
    active_metas: Vec<RuleMeta>,
    active_ids: HashSet<RuleId>,
    active_configs: Vec<PluginRuleConfig>,
    message_language: Option<String>,
}

impl PluginRule for ConfiguredPlugin {
    fn metas(&self) -> &[RuleMeta] {
        &self.active_metas
    }

    fn lint_archive(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
    ) -> Result<Vec<Diagnostic>, String> {
        self.inner.lint_archive_with_options(
            ast_archive,
            morphology_archive,
            &self.active_configs,
            self.message_language.as_deref(),
        )
    }

    fn lint_archive_with_config(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active: &[PluginRuleConfig],
    ) -> Result<Vec<Diagnostic>, String> {
        let narrowed: Vec<PluginRuleConfig> = active
            .iter()
            .filter(|cfg| self.active_ids.contains(&cfg.rule_id))
            .cloned()
            .collect();
        if narrowed.is_empty() {
            return Ok(Vec::new());
        }
        self.inner.lint_archive_with_options(
            ast_archive,
            morphology_archive,
            &narrowed,
            self.message_language.as_deref(),
        )
    }

    fn lint_archive_with_options(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active: &[PluginRuleConfig],
        message_language: Option<&str>,
    ) -> Result<Vec<Diagnostic>, String> {
        let narrowed: Vec<PluginRuleConfig> = active
            .iter()
            .filter(|cfg| self.active_ids.contains(&cfg.rule_id))
            .cloned()
            .collect();
        if narrowed.is_empty() {
            return Ok(Vec::new());
        }
        let effective = message_language.or(self.message_language.as_deref());
        self.inner
            .lint_archive_with_options(ast_archive, morphology_archive, &narrowed, effective)
    }

    fn fingerprint(&self) -> &[u8] {
        self.inner.fingerprint()
    }
}
