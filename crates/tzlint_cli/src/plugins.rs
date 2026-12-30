//! Loading compiled WebAssembly lint plugins through the [`Host`] boundary and adapting them to
//! [`tzlint_core::PluginRule`].
//!
//! This is the only place the native CLI links `tzlint_plugin_host`; every `wasm32`-clean crate
//! stays free of `wasmtime`. Plugin bytes are read exclusively through `Host::read_bytes` with
//! [`MAX_PLUGIN_BYTES`], verified against an optional BLAKE3 pin, then compiled once and shared
//! behind an `Arc` across plans/workers.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use std::collections::BTreeMap;

use tzlint_ast::morphology::Lang;
use tzlint_core::{Config, Host, MAX_PLUGIN_BYTES, PluginRule, RuleSetting};
use tzlint_pdk::{Diagnostic, RuleId, RuleMeta, Severity};
use tzlint_plugin_host::CompiledPlugin;

/// Lowercase hex encoding of a digest / fingerprint.
pub fn hex_digest(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// A compiled plugin adapted to the core's [`PluginRule`] seam.
///
/// Carries the resolved [`RuleMeta`] (including any configured severity override), the serialized
/// per-rule options JSON passed as the `rule-options` interface, and the BLAKE3 content hash of
/// the `.wasm` module (the cache-invalidation fingerprint).
pub struct WasmPluginRule {
    plugin: Arc<CompiledPlugin>,
    meta: RuleMeta,
    options_json: Option<String>,
    blake3_hash: [u8; 32],
    severity_override: Option<Severity>,
}

impl WasmPluginRule {
    /// Wrap an already-compiled shared plugin. Used for per-column adapters so column overlays
    /// re-wrap the same compiled module cheaply instead of recompiling WASM.
    fn from_shared(
        plugin: Arc<CompiledPlugin>,
        meta: RuleMeta,
        options_json: Option<String>,
        blake3_hash: [u8; 32],
        severity_override: Option<Severity>,
    ) -> Self {
        WasmPluginRule {
            plugin,
            meta,
            options_json,
            blake3_hash,
            severity_override,
        }
    }
}

impl PluginRule for WasmPluginRule {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn lint_archive(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
    ) -> Result<Vec<Diagnostic>, String> {
        let mut diagnostics = self
            .plugin
            .lint(
                ast_archive,
                morphology_archive,
                self.options_json.as_deref(),
            )
            .map_err(|error| error.to_string())?;
        if let Some(severity) = self.severity_override {
            for diagnostic in &mut diagnostics {
                diagnostic.severity = severity;
            }
        }
        Ok(diagnostics)
    }

    fn fingerprint(&self) -> &[u8] {
        self.blake3_hash.as_slice()
    }
}

/// One plugin successfully loaded and enabled under the current config.
#[allow(dead_code)]
pub struct LoadedPlugin {
    /// The plugin's rule id (as declared in its metadata).
    pub rule_id: RuleId,
    /// BLAKE3 digest of the `.wasm` bytes (used as the cache rule-version contribution).
    pub blake3_hash: [u8; 32],
    /// The plugin adapter ready to attach to a [`tzlint_core::RegionRules`].
    pub rule: Arc<dyn PluginRule>,
}

impl LoadedPlugin {
    /// The hex BLAKE3 digest for cache-key rule versions.
    #[must_use]
    #[allow(dead_code)]
    pub fn version_hex(&self) -> String {
        hex_digest(self.blake3_hash.as_slice())
    }
}

/// A compiled plugin source shared by the base and per-column adapters.
struct PluginSource {
    rule_id: RuleId,
    blake3_hash: [u8; 32],
    compiled: Arc<CompiledPlugin>,
    meta: RuleMeta,
}

impl PluginSource {
    fn is_active(&self, setting: Option<&RuleSetting>, lang: Option<Lang>) -> bool {
        !matches!(setting, Some(RuleSetting::Off)) && self.meta.applies_to(lang)
    }

    fn options_json_for(&self, setting: Option<&RuleSetting>) -> Result<Option<String>, String> {
        match setting {
            Some(RuleSetting::On { options, .. }) if !options.is_null() => {
                serde_json::to_string(options)
                    .map(Some)
                    .map_err(|error| format!("plugin '{}' options: {error}", self.rule_id))
            }
            _ => Ok(None),
        }
    }

    fn adapter_for(&self, setting: Option<&RuleSetting>) -> Result<Arc<dyn PluginRule>, String> {
        let severity_override = match setting {
            Some(RuleSetting::On { severity, .. }) => *severity,
            _ => None,
        };
        let options_json = self.options_json_for(setting)?;
        let mut meta = self.meta.clone();
        if let Some(severity) = severity_override {
            meta.default_severity = severity;
        }
        Ok(Arc::new(WasmPluginRule::from_shared(
            Arc::clone(&self.compiled),
            meta,
            options_json,
            self.blake3_hash,
            severity_override,
        )))
    }

    /// Adapter for [`LspServer::new_with_plugins`](tzlint_lsp::LspServer::new_with_plugins):
    /// `config.rules` options are pre-baked, but severity stays raw so the server can resolve
    /// base and per-column severity overrides (including clearing a base override in a column).
    fn lsp_adapter_for(
        &self,
        setting: Option<&RuleSetting>,
    ) -> Result<Arc<dyn PluginRule>, String> {
        let options_json = self.options_json_for(setting)?;
        Ok(Arc::new(WasmPluginRule::from_shared(
            Arc::clone(&self.compiled),
            self.meta.clone(),
            options_json,
            self.blake3_hash,
            None,
        )))
    }
}

/// The detailed load result: active plugins to attach plus every plugin rule id discovered (even
/// ones disabled by `config.rules`), so unknown-rule warnings do not flag configured plugins.
pub(crate) struct LoadedPlugins {
    /// Every compiled/validated configured plugin, including top-level-disabled ones that a
    /// column overlay can re-enable.
    sources: Vec<PluginSource>,
    /// Plugins active under the top-level `config.rules` (used for the base plan).
    pub(crate) active: Vec<LoadedPlugin>,
    pub(crate) known_ids: Vec<String>,
}

impl LoadedPlugins {
    /// Whether any configured plugin is active under `rules` for `lang`.
    pub(crate) fn has_active(
        &self,
        rules: &BTreeMap<RuleId, RuleSetting>,
        lang: Option<Lang>,
    ) -> bool {
        self.sources
            .iter()
            .any(|source| source.is_active(rules.get(&source.rule_id), lang))
    }

    /// Resolve active plugin adapters for a rule-settings map (e.g. a base map or a column
    /// overlay merged over it). Reuses the shared compiled plugin; no WASM recompilation.
    pub(crate) fn rules_for_settings(
        &self,
        rules: &BTreeMap<RuleId, RuleSetting>,
        lang: Option<Lang>,
    ) -> Result<Vec<Arc<dyn PluginRule>>, String> {
        let mut out = Vec::new();
        for source in &self.sources {
            let setting = rules.get(&source.rule_id);
            if source.is_active(setting, lang) {
                out.push(source.adapter_for(setting)?);
            }
        }
        Ok(out)
    }

    /// Adapters for every configured plugin (including top-level-disabled ones) for the LSP
    /// server, which applies base/column Off, On, applicability, and severity itself.
    pub(crate) fn lsp_rules(&self, config: &Config) -> Result<Vec<Arc<dyn PluginRule>>, String> {
        self.sources
            .iter()
            .map(|source| source.lsp_adapter_for(config.rules.get(&source.rule_id)))
            .collect()
    }

    /// `(plugin rule id, BLAKE3 hex)` pairs for every configured plugin, for the cache key.
    pub(crate) fn plugin_versions(&self) -> Vec<(String, String)> {
        self.sources
            .iter()
            .map(|source| {
                (
                    source.rule_id.as_str().to_string(),
                    hex_digest(&source.blake3_hash),
                )
            })
            .collect()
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

/// Load every configured plugin that is enabled and applicable under `config`.
///
/// Reads each `.wasm` through `host.read_bytes` (bounded by [`MAX_PLUGIN_BYTES`]), verifies an
/// optional BLAKE3 pin, compiles it, and checks for duplicate / built-in-colliding rule ids.
/// Disabled (`rules.<id>: false`) or language-inapplicable plugins are loaded for their metadata
/// (so their ids are known) but not included in the returned active list.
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
) -> Result<Vec<LoadedPlugin>, String> {
    Ok(load_plugins_detailed(host, base_dir, config)?.active)
}

/// Detailed variant of [`load_plugins`] that also returns every discovered plugin rule id.
pub(crate) fn load_plugins_detailed(
    host: &dyn Host,
    base_dir: &Path,
    config: &Config,
) -> Result<LoadedPlugins, String> {
    let mut sources = Vec::new();
    let mut active = Vec::new();
    let mut known_ids = Vec::new();
    if config.plugins.is_empty() {
        return Ok(LoadedPlugins {
            sources,
            active,
            known_ids,
        });
    }

    let mut seen_ids: HashSet<String> = HashSet::new();
    let doc_lang = config.document_lang();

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
        let meta = compiled.metadata().to_rule_meta();
        let rule_id = meta.id.clone();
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

        let source = PluginSource {
            rule_id,
            blake3_hash: hash,
            compiled: Arc::new(compiled),
            meta,
        };
        let setting = config.rules.get(&source.rule_id);
        if source.is_active(setting, doc_lang) {
            let rule = source.adapter_for(setting)?;
            active.push(LoadedPlugin {
                rule_id: source.rule_id.clone(),
                blake3_hash: hash,
                rule,
            });
        }
        sources.push(source);
    }

    Ok(LoadedPlugins {
        sources,
        active,
        known_ids,
    })
}
