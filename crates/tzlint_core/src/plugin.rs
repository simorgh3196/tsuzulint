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

/// A compiled lint rule that executes outside the core's native [`Rule`](tzlint_pdk::Rule) walk.
///
/// The adapter owns the runtime-specific state (for the native host, a compiled `CompiledPlugin`),
/// while the core owns scheduling, ordering, autofix, and caching. `meta()` supplies the same
/// [`RuleMeta`] the native engine uses for language applicability and morphology requirements.
pub trait PluginRule: Send + Sync {
    /// Static metadata: id, default severity, node kinds, applicability, and requirements.
    fn meta(&self) -> &RuleMeta;

    /// Run one lint pass over the already-archived AST and optional archived morphology table.
    ///
    /// The core calls this at most once per linted document/cell and skips it when the plugin
    /// requires morphology and no morphology archive is available. Returned diagnostics share the
    /// same absolute spans as native diagnostics and may carry fixes.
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

    /// Content fingerprint of the compiled plugin, folded into the cache key so changing the
    /// plugin invalidates cached diagnostics. Empty means "no version contribution".
    fn fingerprint(&self) -> &[u8] {
        &[]
    }
}
