//! Loading compiled WebAssembly lint plugins through the [`Host`] boundary and adapting them to
//! [`tzlint_core::PluginRule`].
//!
//! This is the only place the native CLI links `tzlint_plugin_host`; every `wasm32`-clean crate
//! stays free of `wasmtime`. Plugin bytes are read exclusively through `Host::read_bytes` with
//! [`MAX_PLUGIN_BYTES`], verified against an optional BLAKE3 pin, then compiled once and shared
//! behind an `Arc` across plans/workers.
//!
//! A configured `.wasm` module is a **plugin pack** carrying `1..=N` rules. For any rule-settings
//! map (the base config or a CSV/TSV column overlay), all active rules of one pack are resolved
//! into a single [`WasmPluginPack`] adapter, so the core invokes the guest **once** per
//! document/cell for the whole pack. A pack with zero active rules is skipped completely.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tzlint_ast::morphology::Lang;
use tzlint_core::{
    Config, Host, MAX_PLUGIN_BYTES, PluginRule, PluginRuleConfig, RuleSetting,
    is_plugin_rule_active,
};
use tzlint_pdk::{Diagnostic, RuleId, RuleMeta, Severity};
use tzlint_plugin_host::{ActiveRuleConfig, CompiledPlugin, WireSeverity};

/// Lowercase hex encoding of a digest / fingerprint.
pub fn hex_digest(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// The wire severity corresponding to a PDK [`Severity`].
fn to_wire_severity(severity: Severity) -> WireSeverity {
    match severity {
        Severity::Error => WireSeverity::Error,
        Severity::Warning => WireSeverity::Warning,
        Severity::Info => WireSeverity::Info,
        Severity::Hint => WireSeverity::Hint,
    }
}

/// A compiled multi-rule plugin pack resolved to the rules active for one dispatch context.
///
/// Carries the effective [`RuleMeta`]s (including any configured severity overrides), the
/// serialized per-rule run configuration passed as the `run-config` interface, and the BLAKE3
/// content hash of the `.wasm` module (the cache-invalidation fingerprint).
pub struct WasmPluginPack {
    plugin: Arc<CompiledPlugin>,
    metas: Vec<RuleMeta>,
    active_configs: Vec<ActiveRuleConfig>,
    message_language: Option<String>,
    blake3_hash: [u8; 32],
}

fn wire_active_configs(active: &[PluginRuleConfig]) -> Vec<ActiveRuleConfig> {
    active
        .iter()
        .map(|config| ActiveRuleConfig {
            rule_id: config.rule_id.as_str().to_owned(),
            severity: to_wire_severity(config.severity),
            options_json: config.options_json.clone(),
        })
        .collect()
}

impl PluginRule for WasmPluginPack {
    fn metas(&self) -> &[RuleMeta] {
        &self.metas
    }

    fn lint_archive(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
    ) -> Result<Vec<Diagnostic>, String> {
        self.plugin
            .lint_with_locale(
                ast_archive,
                morphology_archive,
                &self.active_configs,
                self.message_language.as_deref(),
            )
            .map_err(|error| error.to_string())
    }

    fn lint_archive_with_config(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active: &[PluginRuleConfig],
    ) -> Result<Vec<Diagnostic>, String> {
        let wire_active = wire_active_configs(active);
        self.plugin
            .lint_with_locale(
                ast_archive,
                morphology_archive,
                &wire_active,
                self.message_language.as_deref(),
            )
            .map_err(|error| error.to_string())
    }

    fn lint_archive_with_options(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active: &[PluginRuleConfig],
        message_language: Option<&str>,
    ) -> Result<Vec<Diagnostic>, String> {
        let wire_active = wire_active_configs(active);
        let effective = message_language.or(self.message_language.as_deref());
        self.plugin
            .lint_with_locale(ast_archive, morphology_archive, &wire_active, effective)
            .map_err(|error| error.to_string())
    }

    fn fingerprint(&self) -> &[u8] {
        self.blake3_hash.as_slice()
    }
}

/// One validated rule declared by a compiled plugin pack.
#[derive(Debug, Clone)]
pub(crate) struct PluginRuleEntrySource {
    /// Static rule metadata (original default severity / languages / node kinds).
    pub(crate) rule_meta: RuleMeta,
    /// Whether the rule runs when configuration does not explicitly mention it.
    pub(crate) default_enabled: bool,
    /// Human-readable description from plugin metadata (untrusted).
    pub(crate) description: String,
    /// Plugin version string from plugin metadata (untrusted), shared across every rule in
    /// the pack via `Arc<str>` so large packs cannot amplify version-string allocations.
    pub(crate) plugin_version: Arc<str>,
}

/// A compiled plugin source shared by the base and per-column adapters.
struct PluginSource {
    compiled: Arc<CompiledPlugin>,
    blake3_hash: [u8; 32],
    rules: Vec<PluginRuleEntrySource>,
}

impl PluginSource {
    /// Resolve all active rules of this pack into one adapter for `(rules, lang)`, or `None` when
    /// zero rules are active (so WASM is never invoked for an inactive pack).
    fn resolve_pack(
        &self,
        rules: &BTreeMap<RuleId, RuleSetting>,
        lang: Option<Lang>,
        message_language: Option<&str>,
    ) -> Result<Option<WasmPluginPack>, String> {
        let mut metas = Vec::new();
        let mut active_configs = Vec::new();
        for rule in &self.rules {
            let setting = rules.get(&rule.rule_meta.id);
            if !is_rule_active(rule, setting, lang) {
                continue;
            }
            let severity_override = match setting {
                Some(RuleSetting::On { severity, .. }) => *severity,
                _ => None,
            };
            let options_json = match setting {
                Some(RuleSetting::On { options, .. }) if !options.is_null() => {
                    Some(serde_json::to_string(options).map_err(|error| {
                        format!("plugin '{}' options: {error}", rule.rule_meta.id.as_str())
                    })?)
                }
                _ => None,
            };
            let effective_severity = severity_override.unwrap_or(rule.rule_meta.default_severity);
            let mut meta = rule.rule_meta.clone();
            meta.default_severity = effective_severity;
            active_configs.push(ActiveRuleConfig {
                rule_id: meta.id.as_str().to_string(),
                severity: to_wire_severity(effective_severity),
                options_json,
            });
            metas.push(meta);
        }
        if metas.is_empty() {
            return Ok(None);
        }
        Ok(Some(WasmPluginPack {
            plugin: Arc::clone(&self.compiled),
            metas,
            active_configs,
            message_language: message_language.map(str::to_owned),
            blake3_hash: self.blake3_hash,
        }))
    }
}

/// Rule activation under explicit `(setting, language)`:
/// - `Off` disables,
/// - `On` enables even opt-in (`default_enabled == false`) rules when language-applicable,
/// - absent uses the rule's metadata default + language applicability.
fn is_rule_active(
    rule: &PluginRuleEntrySource,
    setting: Option<&RuleSetting>,
    lang: Option<Lang>,
) -> bool {
    is_plugin_rule_active(&rule.rule_meta, setting, lang)
}

/// The detailed load result: every compiled/validated configured plugin plus every discovered
/// rule id, so unknown-rule warnings do not flag configured plugin rules.
pub(crate) struct LoadedPlugins {
    /// Every compiled/validated configured plugin, including top-level-disabled rules that a
    /// column overlay can re-enable.
    sources: Vec<PluginSource>,
    pub(crate) known_ids: Vec<String>,
}

impl LoadedPlugins {
    /// Iterate every rule declared by every configured plugin pack.
    pub(crate) fn rule_entries(&self) -> impl Iterator<Item = &PluginRuleEntrySource> {
        self.sources.iter().flat_map(|source| source.rules.iter())
    }

    /// Whether any configured plugin rule is active under `rules` for `lang`.
    pub(crate) fn has_active(
        &self,
        rules: &BTreeMap<RuleId, RuleSetting>,
        lang: Option<Lang>,
    ) -> bool {
        self.sources.iter().any(|source| {
            source
                .rules
                .iter()
                .any(|rule| is_rule_active(rule, rules.get(&rule.rule_meta.id), lang))
        })
    }

    /// Resolve active plugin adapters for a rule-settings map (e.g. a base map or a column
    /// overlay merged over it). One adapter per plugin pack with at least one active rule;
    /// reuses the shared compiled plugin without recompiling WASM.
    pub(crate) fn rules_for_settings(
        &self,
        rules: &BTreeMap<RuleId, RuleSetting>,
        lang: Option<Lang>,
    ) -> Result<Vec<Arc<dyn PluginRule>>, String> {
        self.rules_for_settings_with_locale(rules, lang, None)
    }

    /// Resolve active plugin adapters while attaching the resolved diagnostic
    /// `message_language` so each pack forwards it across the plugin boundary.
    pub(crate) fn rules_for_settings_with_locale(
        &self,
        rules: &BTreeMap<RuleId, RuleSetting>,
        lang: Option<Lang>,
        message_language: Option<&str>,
    ) -> Result<Vec<Arc<dyn PluginRule>>, String> {
        let mut out = Vec::new();
        for source in &self.sources {
            if let Some(pack) = source.resolve_pack(rules, lang, message_language)? {
                out.push(Arc::new(pack) as Arc<dyn PluginRule>);
            }
        }
        Ok(out)
    }

    /// `(plugin rule id, BLAKE3 hex)` pairs for every rule of every configured plugin pack, for
    /// the cache key.
    pub(crate) fn plugin_versions(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for source in &self.sources {
            let digest = hex_digest(&source.blake3_hash);
            for rule in &source.rules {
                out.push((rule.rule_meta.id.as_str().to_string(), digest.clone()));
            }
        }
        out
    }
}

/// Resolve a plugin path relative to the config's base directory (or absolute as written).
fn resolve_path(base_dir: &Path, raw: &str) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base_dir.join(path)
    }
}

/// Load every configured plugin, returning all plugins active under `config`'s base rule map.
///
/// Reads each `.wasm` through `host.read_bytes` (bounded by [`MAX_PLUGIN_BYTES`]), verifies an
/// optional BLAKE3 pin, compiles it, and validates every declared rule id (non-empty, unique
/// within and across packs, and not colliding with a built-in rule id).
///
/// # Errors
///
/// Returns a descriptive error on read failure, pin mismatch, compile failure, empty rule id,
/// duplicate plugin rule id, or collision with a built-in rule id.
#[allow(dead_code)]
pub fn load_plugins(
    host: &dyn Host,
    base_dir: &Path,
    config: &Config,
) -> Result<Vec<Arc<dyn PluginRule>>, String> {
    let loaded = load_plugins_detailed(host, base_dir, config)?;
    loaded.rules_for_settings(&config.rules, config.document_lang())
}

/// Detailed variant of [`load_plugins`] that also exposes metadata for every discovered rule.
pub(crate) fn load_plugins_detailed(
    host: &dyn Host,
    base_dir: &Path,
    config: &Config,
) -> Result<LoadedPlugins, String> {
    let mut sources = Vec::new();
    let mut known_ids = Vec::new();
    if config.plugins.is_empty() {
        return Ok(LoadedPlugins { sources, known_ids });
    }

    let mut seen_ids: HashSet<String> = HashSet::new();

    for entry in &config.plugins {
        let resolved = resolve_path(base_dir, &entry.path);
        let wasm_bytes = host
            .read_bytes(&resolved, MAX_PLUGIN_BYTES)
            .map_err(|error| format!("plugin '{}': {error}", entry.path))?;
        let hash = *blake3::hash(&wasm_bytes).as_bytes();
        if let Some(expected) = entry.pin
            && expected != hash
        {
            return Err(format!(
                "plugin '{}': BLAKE3 pin mismatch (expected {}, got {})",
                entry.path,
                hex_digest(expected.as_slice()),
                hex_digest(hash.as_slice())
            ));
        }

        let compiled = CompiledPlugin::from_bytes(&wasm_bytes)
            .map_err(|error| format!("plugin '{}': {error}", entry.path))?;
        let metadata = compiled.metadata();
        let plugin_version: Arc<str> = Arc::from(metadata.plugin_version.as_str());
        let mut rules = Vec::with_capacity(metadata.rules.len());
        for rule_metadata in &metadata.rules {
            let rule_id = &rule_metadata.rule_id;
            if rule_id.as_str().trim().is_empty() {
                return Err(format!("plugin '{}' has an empty rule id", entry.path));
            }
            let canonical = tzlint_rules::resolve_rule_id(rule_id.as_str());
            if tzlint_rules::RULE_IDS.contains(&canonical) {
                return Err(format!(
                    "plugin '{}' declares rule id `{rule_id}`, which collides with a built-in rule",
                    entry.path
                ));
            }
            if !seen_ids.insert(rule_id.as_str().to_string()) {
                return Err(format!(
                    "plugin '{}' declares duplicate plugin rule id `{rule_id}`",
                    entry.path
                ));
            }
            known_ids.push(rule_id.as_str().to_string());
            rules.push(PluginRuleEntrySource {
                rule_meta: rule_metadata.to_rule_meta(),
                default_enabled: rule_metadata.default_enabled,
                description: rule_metadata.description.clone(),
                plugin_version: Arc::clone(&plugin_version),
            });
        }
        sources.push(PluginSource {
            compiled: Arc::new(compiled),
            blake3_hash: hash,
            rules,
        });
    }

    Ok(LoadedPlugins { sources, known_ids })
}
