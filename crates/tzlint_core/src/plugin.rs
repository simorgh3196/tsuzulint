//! The plugin rule seam: a format-neutral trait the core dispatches alongside native [`Rule`]s
//! without depending on any WebAssembly runtime.
//!
//! `tzlint_core` stays `wasm32`-clean and free of `wasmtime` / `tzlint_plugin_host`. Embedders
//! (today the native CLI and LSP) compile `.wasm` plugins behind the [`Host`](crate::Host) I/O
//! boundary and adapt them to [`PluginRule`]. The core then hands each plugin the already-archived
//! AST (and optional morphology archive) **once per document or cell**, so plugins never force a
//! re-serialization and never cross the host/guest boundary per node.

use tzlint_pdk::{Diagnostic, RuleMeta};

/// Maximum size, in bytes, of a plugin `.wasm` module read through [`Host::read_bytes`].
///
/// Bounded so a corrupt or hostile plugin path cannot exhaust memory; matches the practical
/// ceiling for a compiled lint rule while leaving ample headroom for realistic modules.
///
/// [`Host::read_bytes`]: crate::Host::read_bytes
pub const MAX_PLUGIN_BYTES: usize = 32 * 1024 * 1024;

/// A compiled lint rule (or multi-rule pack) that executes outside the core's native
/// [`Rule`](tzlint_pdk::Rule) walk.
///
/// The adapter owns the runtime-specific state (for the native host, a compiled `CompiledPlugin`),
/// while the core owns scheduling, ordering, autofix, and caching. `metas()` supplies the same
/// [`RuleMeta`]s the native engine uses for language applicability and morphology requirements;
/// one plugin unit can carry `1..=N` rules and is invoked once per document/cell.
pub trait PluginRule: Send + Sync {
    /// Static metadata for every active rule executed by this plugin unit (1 for a single-rule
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

    /// Content fingerprint of the compiled plugin, folded into the cache key.
    fn fingerprint(&self) -> &[u8] {
        &[]
    }
}
