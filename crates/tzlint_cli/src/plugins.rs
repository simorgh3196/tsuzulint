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
    plugin: CompiledPlugin,
    meta: RuleMeta,
    options_json: Option<String>,
    blake3_hash: [u8; 32],
    severity_override: Option<Severity>,
}

impl WasmPluginRule {
    /// Wrap a compiled plugin with its resolved metadata and optional configuration overrides.
    #[must_use]
    pub fn new(
        plugin: CompiledPlugin,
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

/// The detailed load result: active plugins to attach plus every plugin rule id discovered (even
/// ones disabled by `config.rules`), so unknown-rule warnings do not flag configured plugins.
pub(crate) struct LoadedPlugins {
    pub(crate) active: Vec<LoadedPlugin>,
    pub(crate) known_ids: Vec<String>,
}

impl LoadedPlugins {
    pub(crate) fn active_rules(&self) -> Vec<Arc<dyn PluginRule>> {
        self.active
            .iter()
            .map(|plugin| Arc::clone(&plugin.rule))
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
    let mut active = Vec::new();
    let mut known_ids = Vec::new();
    if config.plugins.is_empty() {
        return Ok(LoadedPlugins { active, known_ids });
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
        let mut meta = compiled.metadata().to_rule_meta();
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

        let setting = config.rules.get(&rule_id);
        let severity_override = match setting {
            Some(RuleSetting::On { severity, .. }) => *severity,
            _ => None,
        };
        let options_json = match setting {
            Some(RuleSetting::On { options, .. }) if !options.is_null() => Some(
                serde_json::to_string(options)
                    .map_err(|error| format!("plugin '{}' options: {error}", entry.path))?,
            ),
            _ => None,
        };

        if matches!(setting, Some(RuleSetting::Off)) || !meta.applies_to(doc_lang) {
            continue;
        }
        if let Some(severity) = severity_override {
            meta.default_severity = severity;
        }
        let rule: Arc<dyn PluginRule> = Arc::new(WasmPluginRule::new(
            compiled,
            meta,
            options_json,
            hash,
            severity_override,
        ));
        active.push(LoadedPlugin {
            rule_id,
            blake3_hash: hash,
            rule,
        });
    }

    Ok(LoadedPlugins { active, known_ids })
}
