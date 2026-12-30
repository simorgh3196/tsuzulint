//! Native-only synchronous plugin host for TsuzuLint (M3d).
//!
//! This crate is the host side of the shared-memory plugin ABI described in
//! `docs/design/abi-spec.md`: it compiles a WebAssembly plugin module with `wasmtime`, validates
//! its metadata through the checked rkyv boundary, and runs one lint pass per fresh instance over
//! a host-built [`tzlint_abi::InterfaceDirectoryBuilder`] directory. It performs **no** file or
//! network I/O; the caller supplies the `.wasm` bytes directly, keeping this crate a pure
//! in-memory boundary (file/path loading belongs behind `Host` in M3g).
//!
//! # Isolation posture (M3d + M3e)
//!
//! - Instantiation uses an **empty** [`wasmtime::Linker`]: no WASI, no host functions, no imports.
//!   A module that imports anything fails cleanly at instantiation.
//! - Every guest store runs under [`SandboxLimits`]: fuel consumption, epoch-based timeouts, and
//!   `StoreLimits` caps on memory bytes, table elements, instances, memories, and tables. Both
//!   module loading (`tzlint_abi_version` / `tzlint_meta`) and each lint pass get fresh stores
//!   with these limits so a hostile module cannot hang or exhaust the host during load.
//! - All plugin output (`tzlint_meta`, `tzlint_lint`) is read through the checked
//!   [`tzlint_abi::read_untrusted_meta`] / [`tzlint_abi::read_untrusted_response`] boundary and
//!   size-capped by the configured limits (defaulting to [`MAX_META_BYTES`],
//!   [`MAX_RESPONSE_BYTES`]).
//! - Guest pointers and lengths are validated against the exported linear memory before any
//!   read or write; guest allocation failures, traps, and sandbox limit hits become typed
//!   [`PluginHostError`] values.
//! - M3f adds instance pooling behind this crate's public API.
//!
//! This crate is native-only: it is never a dependency of the `wasm32`-clean crates.

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use std::fmt;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tzlint_abi::wire::{ArchivedWireApplicability, ArchivedWireSeverity};
use tzlint_abi::{
    AST_CORE_MAJOR, AlignedVec, BoundaryError, DIR_PAYLOAD_ALIGN, DirError, EXPORT_ABI_VERSION,
    EXPORT_ALLOC, EXPORT_FREE, EXPORT_LINT, EXPORT_META, IFACE_AST_CORE, IFACE_MORPHOLOGY,
    IFACE_RULE_OPTIONS, InterfaceDirectoryBuilder, InterfaceRequirement, MORPHOLOGY_MAJOR,
    RULE_OPTIONS_MAJOR, read_untrusted_meta, read_untrusted_response, unpack_ptr_len,
};
use tzlint_ast::NodeKind;
use tzlint_ast::morphology::Lang;
use tzlint_pdk::{Applicability, Diagnostic, Fix, RuleId, RuleMeta, Severity};
use wasmtime::{
    Config, Engine, Instance, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, Trap,
    TypedFunc,
};

/// Maximum accepted guest metadata payload size (1 MiB).
pub const MAX_META_BYTES: usize = 1024 * 1024;
/// Maximum accepted guest lint-response payload size (16 MiB).
pub const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Default fuel budget for one guest store (instantiation plus its calls).
pub const DEFAULT_MAX_FUEL: u64 = 50_000_000;
/// Default maximum guest linear-memory bytes.
pub const DEFAULT_MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;
/// Default maximum elements in one guest table.
pub const DEFAULT_MAX_TABLE_ELEMENTS: usize = 10_000;
/// Default wall-clock timeout for one guest store.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Resource limits applied to every guest store (both load and lint passes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxLimits {
    /// Maximum fuel the guest may consume in one store.
    pub max_fuel: u64,
    /// Maximum size in bytes of each guest linear memory.
    pub max_memory_bytes: usize,
    /// Maximum number of elements in each guest table.
    pub max_table_elements: usize,
    /// Wall-clock timeout for a guest store; `None` disables epoch interruption timeouts.
    pub timeout: Option<Duration>,
    /// Maximum accepted metadata payload size in bytes.
    pub max_meta_bytes: usize,
    /// Maximum accepted lint-response payload size in bytes.
    pub max_response_bytes: usize,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            max_fuel: DEFAULT_MAX_FUEL,
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
            max_table_elements: DEFAULT_MAX_TABLE_ELEMENTS,
            timeout: Some(DEFAULT_TIMEOUT),
            max_meta_bytes: MAX_META_BYTES,
            max_response_bytes: MAX_RESPONSE_BYTES,
        }
    }
}

/// Errors produced by compiling or running a plugin in the host.
#[derive(Debug)]
pub enum PluginHostError {
    /// The guest module could not be compiled or the engine could not be created.
    Compile(String),
    /// The compiled module could not be instantiated (e.g. it declares an import, since the
    /// host exposes an empty linker with no WASI or host functions).
    Instantiate(String),
    /// A required ABI export is missing or has an incompatible signature.
    MissingExport(&'static str),
    /// The plugin reports an ABI version different from [`tzlint_abi::ABI_VERSION`].
    AbiVersionMismatch {
        /// ABI version the host expects.
        expected: u32,
        /// ABI version reported by the plugin.
        found: u32,
    },
    /// The plugin requires an unknown interface or an unsupported major version.
    IncompatibleInterface {
        /// Interface name declared by the plugin.
        name: String,
        /// Major version declared by the plugin.
        major: u16,
        /// Minor version declared by the plugin.
        minor: u16,
    },
    /// A call into the guest trapped (e.g. `unreachable`, out-of-bounds access, or resource
    /// exhaustion).
    GuestTrap(String),
    /// The guest allocator returned a null pointer for a non-empty request.
    GuestAllocFailed {
        /// Number of bytes the host requested.
        requested: usize,
    },
    /// The guest returned a null pointer, out-of-bounds range, or unaligned buffer that cannot
    /// describe a valid guest linear-memory slice.
    InvalidGuestSlice {
        /// Guest pointer.
        ptr: u32,
        /// Guest length.
        len: u32,
        /// Current guest linear-memory size.
        memory_len: usize,
    },
    /// A guest payload exceeded the host size cap.
    PayloadTooLarge {
        /// Payload kind (`"metadata"`, `"response"`, or `"request"`).
        kind: &'static str,
        /// Payload length reported by the guest or produced by the host.
        len: usize,
        /// Maximum accepted length.
        max: usize,
    },
    /// The request interface directory could not be built.
    Dir(DirError),
    /// Checked decoding of plugin metadata or lint output failed.
    Boundary(BoundaryError),
    /// The plugin returned a structured lint response with a plugin-level error message.
    PluginReportedError(String),
    /// The guest exhausted its configured fuel budget.
    FuelExhausted {
        /// Configured fuel limit.
        limit: u64,
    },
    /// The guest exceeded its configured wall-clock timeout.
    Timeout {
        /// Configured timeout.
        timeout: Duration,
    },
    /// A guest memory request exceeded the configured memory limit.
    MemoryLimitExceeded {
        /// Configured maximum linear-memory size in bytes.
        limit: usize,
    },
}

impl fmt::Display for PluginHostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Compile(error) => write!(f, "failed to compile plugin module: {error}"),
            Self::Instantiate(error) => write!(f, "failed to instantiate plugin module: {error}"),
            Self::MissingExport(name) => {
                write!(f, "plugin is missing required export or signature '{name}'")
            }
            Self::AbiVersionMismatch { expected, found } => write!(
                f,
                "plugin ABI version mismatch: expected {expected}, found {found}"
            ),
            Self::IncompatibleInterface { name, major, minor } => write!(
                f,
                "plugin requires unsupported interface '{name}' version {major}.{minor}"
            ),
            Self::GuestTrap(error) => write!(f, "guest call trapped: {error}"),
            Self::GuestAllocFailed { requested } => write!(
                f,
                "guest allocator returned a null pointer for {requested} bytes"
            ),
            Self::InvalidGuestSlice {
                ptr,
                len,
                memory_len,
            } => write!(
                f,
                "guest slice ptr={ptr:#x} len={len} is not a valid aligned range in {memory_len} bytes of linear memory"
            ),
            Self::PayloadTooLarge { kind, len, max } => {
                write!(f, "guest {kind} payload of {len} bytes exceeds {max} bytes")
            }
            Self::Dir(error) => write!(f, "interface directory error: {error}"),
            Self::Boundary(error) => write!(f, "plugin boundary error: {error}"),
            Self::PluginReportedError(message) => {
                write!(f, "plugin reported error: {message}")
            }
            Self::FuelExhausted { limit } => {
                write!(f, "guest exhausted its fuel limit of {limit}")
            }
            Self::Timeout { timeout } => {
                write!(f, "guest exceeded the execution timeout of {timeout:?}")
            }
            Self::MemoryLimitExceeded { limit } => {
                write!(f, "guest memory request exceeds the limit of {limit} bytes")
            }
        }
    }
}

impl std::error::Error for PluginHostError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Dir(error) => Some(error),
            Self::Boundary(error) => Some(error),
            Self::Compile(_)
            | Self::Instantiate(_)
            | Self::MissingExport(_)
            | Self::AbiVersionMismatch { .. }
            | Self::IncompatibleInterface { .. }
            | Self::GuestTrap(_)
            | Self::GuestAllocFailed { .. }
            | Self::InvalidGuestSlice { .. }
            | Self::PayloadTooLarge { .. }
            | Self::PluginReportedError(_)
            | Self::FuelExhausted { .. }
            | Self::Timeout { .. }
            | Self::MemoryLimitExceeded { .. } => None,
        }
    }
}

impl From<DirError> for PluginHostError {
    fn from(value: DirError) -> Self {
        Self::Dir(value)
    }
}

impl From<BoundaryError> for PluginHostError {
    fn from(value: BoundaryError) -> Self {
        Self::Boundary(value)
    }
}

/// Owned, validated plugin metadata decoded from the guest's `tzlint_meta` archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginMetadata {
    /// Stable rule identifier.
    pub rule_id: RuleId,
    /// Human-readable rule description.
    pub description: String,
    /// Severity used when configuration does not override it.
    pub default_severity: Severity,
    /// Interfaces the plugin declared it requires (validated against the host's supported set).
    pub requires_interfaces: Vec<InterfaceRequirement>,
    /// AST node kinds the plugin consumes or emits.
    pub node_kinds: Vec<NodeKind>,
    /// Language applicability.
    pub applicability: Applicability,
    /// Plugin version string.
    pub plugin_version: String,
}

impl PluginMetadata {
    /// Convert this wire metadata into the PDK [`RuleMeta`] the engine schedules with.
    ///
    /// Language applicability is replayed through [`RuleMeta::for_language`]. When the plugin
    /// requires the `morphology` interface and declares at least one language, the first language
    /// pins the morphology requirement via [`RuleMeta::with_morphology`] and any remaining
    /// languages are added with [`RuleMeta::for_language`].
    #[must_use]
    pub fn to_rule_meta(&self) -> RuleMeta {
        let mut meta = RuleMeta::new(
            self.rule_id.clone(),
            self.default_severity,
            self.node_kinds.clone(),
        );
        let languages: &[Lang] = match &self.applicability {
            Applicability::Neutral => &[],
            Applicability::Languages(languages) => languages.as_slice(),
        };
        let requires_morphology = self
            .requires_interfaces
            .iter()
            .any(|requirement| requirement.name == IFACE_MORPHOLOGY);
        match (requires_morphology, languages.first()) {
            (true, Some(&first)) => {
                meta = meta.with_morphology(first);
                for &language in languages.iter().skip(1) {
                    meta = meta.for_language(language);
                }
            }
            _ => {
                for &language in languages {
                    meta = meta.for_language(language);
                }
            }
        }
        meta
    }
}

/// A compiled, metadata-validated plugin module ready to run lint passes.
///
/// The compiled [`Module`] is shared behind an `Arc`; each [`lint`](Self::lint) call instantiates
/// a fresh [`Store`] and [`Instance`] so no guest state leaks between files. M3f can replace the
/// per-call instantiation with a pool without changing this type's public API.
pub struct CompiledPlugin {
    engine: Engine,
    module: Arc<Module>,
    metadata: PluginMetadata,
    limits: SandboxLimits,
}

impl CompiledPlugin {
    /// Compile and validate a WebAssembly plugin from its bytes (or WAT text in builds with the
    /// `wat` feature, as used by tests).
    ///
    /// Compiles the module, instantiates it once against an empty linker to verify the six
    /// required exports and the ABI version, reads and checked-decodes the plugin metadata, and
    /// validates its declared interface requirements.
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError::Compile`] for invalid Wasm bytes,
    /// [`PluginHostError::Instantiate`] when the module cannot be instantiated against the empty
    /// linker, [`PluginHostError::MissingExport`] when a required export or its signature is
    /// absent, [`PluginHostError::AbiVersionMismatch`] for a wrong ABI version,
    /// [`PluginHostError::Boundary`] for invalid metadata bytes,
    /// [`PluginHostError::IncompatibleInterface`] for unknown or incompatible interface
    /// requirements, and sandbox faults ([`PluginHostError::FuelExhausted`],
    /// [`PluginHostError::Timeout`], [`PluginHostError::MemoryLimitExceeded`]) from loading the
    /// plugin metadata.
    pub fn from_bytes(wasm_bytes: &[u8]) -> Result<Self, PluginHostError> {
        Self::from_bytes_with_limits(wasm_bytes, SandboxLimits::default())
    }

    /// Compile and validate a WebAssembly plugin under explicit [`SandboxLimits`].
    ///
    /// The limits also apply to the initial metadata load (`tzlint_abi_version` and
    /// `tzlint_meta`), so a hostile plugin cannot hang or exhaust memory while being loaded.
    ///
    /// # Errors
    ///
    /// Same errors as [`from_bytes`](Self::from_bytes), classified against `limits`.
    pub fn from_bytes_with_limits(
        wasm_bytes: &[u8],
        limits: SandboxLimits,
    ) -> Result<Self, PluginHostError> {
        let mut config = Config::new();
        config.consume_fuel(true);
        config.epoch_interruption(true);
        // Disable the page-rounded copy-on-write memory image so active data segments are
        // initialized exactly rather than charged against fuel at the host page size (16 KiB on
        // macOS vs 4 KiB on Linux). This keeps small fuel budgets deterministic across hosts.
        config.memory_init_cow(false);
        let engine =
            Engine::new(&config).map_err(|error| PluginHostError::Compile(error.to_string()))?;
        let module = Module::new(&engine, wasm_bytes)
            .map_err(|error| PluginHostError::Compile(error.to_string()))?;
        let module = Arc::new(module);
        let metadata = load_metadata(&engine, &module, limits)?;
        Ok(Self {
            engine,
            module,
            metadata,
            limits,
        })
    }

    /// The sandbox limits this compiled plugin applies to every guest store.
    #[must_use]
    pub fn limits(&self) -> SandboxLimits {
        self.limits
    }

    /// The validated metadata decoded from the plugin's `tzlint_meta` export.
    #[must_use]
    pub fn metadata(&self) -> &PluginMetadata {
        &self.metadata
    }

    /// The compiled WebAssembly module, shared for inspection and future worker pooling.
    #[must_use]
    pub fn module(&self) -> &Arc<Module> {
        &self.module
    }

    /// Run one lint pass over `ast_archive` (plus optional morphology and rule-options payloads).
    ///
    /// Builds the interface directory, instantiates a fresh guest, hands the directory over
    /// through the guest allocator, and decodes the checked response. Guest buffers are freed
    /// best-effort even when the lint call fails. Returned diagnostics are sorted stably by
    /// [`Diagnostic::sort_key`].
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError::Dir`] if the request directory cannot be built,
    /// [`PluginHostError::Instantiate`] / [`PluginHostError::MissingExport`] if the fresh instance
    /// cannot be prepared, [`PluginHostError::GuestAllocFailed`] /
    /// [`PluginHostError::InvalidGuestSlice`] / [`PluginHostError::PayloadTooLarge`] for invalid
    /// guest buffers, [`PluginHostError::GuestTrap`] for a trapping guest call,
    /// [`PluginHostError::Boundary`] for malformed output, and
    /// [`PluginHostError::PluginReportedError`] when the guest returns a structured error, and
    /// the sandbox faults [`PluginHostError::FuelExhausted`], [`PluginHostError::Timeout`], and
    /// [`PluginHostError::MemoryLimitExceeded`] when a limit is hit.
    pub fn lint(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        rule_options_json: Option<&str>,
    ) -> Result<Vec<Diagnostic>, PluginHostError> {
        let directory =
            build_request_directory(ast_archive, morphology_archive, rule_options_json)?;
        let directory_len =
            u32::try_from(directory.len()).map_err(|_| PluginHostError::PayloadTooLarge {
                kind: "request",
                len: directory.len(),
                max: u32::MAX as usize,
            })?;

        let mut store = create_store(&self.engine, self.limits)?;
        let _watchdog = EpochWatchdog::new(&self.engine, self.limits.timeout)?;
        let linker: Linker<HostState> = Linker::new(&self.engine);
        let instance = linker
            .instantiate(&mut store, &self.module)
            .map_err(|error| map_instantiate_error(error, &self.limits))?;
        let exports = GuestExports::resolve(&instance, &mut store)?;

        let directory_ptr = exports
            .alloc
            .call(&mut store, directory_len)
            .map_err(|error| map_guest_error(error, &self.limits))?;
        validate_allocated_slice(&store, &exports.memory, directory_ptr, directory_len)?;
        exports
            .memory
            .write(&mut store, directory_ptr as usize, directory.as_slice())
            .map_err(|_| {
                let memory_len = exports.memory.data_size(&store);
                PluginHostError::InvalidGuestSlice {
                    ptr: directory_ptr,
                    len: directory_len,
                    memory_len,
                }
            })?;

        let lint_result = exports
            .lint
            .call(&mut store, (directory_ptr, directory_len));
        // Release the request buffer regardless of the lint outcome; a free failure must not mask
        // the real result.
        let _ = exports
            .free
            .call(&mut store, (directory_ptr, directory_len));
        let packed_response = lint_result.map_err(|error| map_guest_error(error, &self.limits))?;

        let (response_ptr, response_len) = unpack_ptr_len(packed_response);
        let response_bytes = read_guest_buffer(
            &store,
            &exports.memory,
            response_ptr,
            response_len,
            "response",
            self.limits.max_response_bytes,
        )?;
        // Release the response buffer once the host has copied it out of linear memory.
        let _ = exports.free.call(&mut store, (response_ptr, response_len));

        let response = read_untrusted_response(response_bytes.as_slice())?;
        if let Some(error) = response.error.as_ref() {
            return Err(PluginHostError::PluginReportedError(
                error.as_str().to_owned(),
            ));
        }
        let mut diagnostics: Vec<Diagnostic> =
            response.diagnostics.iter().map(decode_diagnostic).collect();
        diagnostics.sort_by(|left, right| left.sort_key().cmp(&right.sort_key()));
        Ok(diagnostics)
    }
}

fn build_request_directory(
    ast_archive: &[u8],
    morphology_archive: Option<&[u8]>,
    rule_options_json: Option<&str>,
) -> Result<AlignedVec, PluginHostError> {
    let mut builder = InterfaceDirectoryBuilder::new();
    builder.add(IFACE_AST_CORE, AST_CORE_MAJOR, 0, ast_archive)?;
    if let Some(morphology) = morphology_archive {
        builder.add(IFACE_MORPHOLOGY, MORPHOLOGY_MAJOR, 0, morphology)?;
    }
    if let Some(options) = rule_options_json {
        builder.add(
            IFACE_RULE_OPTIONS,
            RULE_OPTIONS_MAJOR,
            0,
            options.as_bytes(),
        )?;
    }
    Ok(builder.finish_aligned()?)
}

fn load_metadata(
    engine: &Engine,
    module: &Module,
    limits: SandboxLimits,
) -> Result<PluginMetadata, PluginHostError> {
    let mut store = create_store(engine, limits)?;
    let _watchdog = EpochWatchdog::new(engine, limits.timeout)?;
    let linker: Linker<HostState> = Linker::new(engine);
    let instance = linker
        .instantiate(&mut store, module)
        .map_err(|error| map_instantiate_error(error, &limits))?;
    let exports = GuestExports::resolve(&instance, &mut store)?;

    let abi_version = exports
        .abi_version
        .call(&mut store, ())
        .map_err(|error| map_guest_error(error, &limits))?;
    if abi_version != tzlint_abi::ABI_VERSION {
        return Err(PluginHostError::AbiVersionMismatch {
            expected: tzlint_abi::ABI_VERSION,
            found: abi_version,
        });
    }

    let packed_meta = exports
        .meta
        .call(&mut store, ())
        .map_err(|error| map_guest_error(error, &limits))?;
    let (meta_ptr, meta_len) = unpack_ptr_len(packed_meta);
    let meta_bytes = read_guest_buffer(
        &store,
        &exports.memory,
        meta_ptr,
        meta_len,
        "metadata",
        limits.max_meta_bytes,
    )?;
    let _ = exports.free.call(&mut store, (meta_ptr, meta_len));

    let archived = read_untrusted_meta(meta_bytes.as_slice())?;
    decode_metadata(archived)
}

/// Per-store host state carrying the wasmtime resource limiter.
struct HostState {
    limits: StoreLimits,
}

fn create_store(
    engine: &Engine,
    limits: SandboxLimits,
) -> Result<Store<HostState>, PluginHostError> {
    let store_limits = StoreLimitsBuilder::new()
        .memory_size(limits.max_memory_bytes)
        .table_elements(limits.max_table_elements)
        .instances(1)
        .memories(1)
        .tables(1)
        .build();
    let mut store = Store::new(
        engine,
        HostState {
            limits: store_limits,
        },
    );
    store.limiter(|state| &mut state.limits);
    store.set_fuel(limits.max_fuel).map_err(|error| {
        PluginHostError::Instantiate(format!("failed to configure guest fuel: {error}"))
    })?;
    store.set_epoch_deadline(1);
    Ok(store)
}

fn map_guest_error(error: wasmtime::Error, limits: &SandboxLimits) -> PluginHostError {
    if let Some(trap) = error.downcast_ref::<Trap>() {
        match trap {
            Trap::OutOfFuel => {
                return PluginHostError::FuelExhausted {
                    limit: limits.max_fuel,
                };
            }
            Trap::Interrupt => {
                return PluginHostError::Timeout {
                    timeout: limits.timeout.unwrap_or_default(),
                };
            }
            _ => {}
        }
    }
    PluginHostError::GuestTrap(error.to_string())
}

fn map_instantiate_error(error: wasmtime::Error, limits: &SandboxLimits) -> PluginHostError {
    if let Some(trap) = error.downcast_ref::<Trap>() {
        match trap {
            Trap::OutOfFuel => {
                return PluginHostError::FuelExhausted {
                    limit: limits.max_fuel,
                };
            }
            Trap::Interrupt => {
                return PluginHostError::Timeout {
                    timeout: limits.timeout.unwrap_or_default(),
                };
            }
            _ => {}
        }
    }
    if format!("{error:#}").contains("exceeds memory limits") {
        return PluginHostError::MemoryLimitExceeded {
            limit: limits.max_memory_bytes,
        };
    }
    PluginHostError::Instantiate(error.to_string())
}

struct WatchdogState {
    cancelled: Mutex<bool>,
    wake: Condvar,
}

/// RAII epoch watchdog: cancels and joins its helper thread on drop so no thread leaks.
struct EpochWatchdog {
    state: Option<Arc<WatchdogState>>,
    handle: Option<JoinHandle<()>>,
}

impl EpochWatchdog {
    fn new(engine: &Engine, timeout: Option<Duration>) -> Result<Self, PluginHostError> {
        let Some(timeout) = timeout else {
            return Ok(Self {
                state: None,
                handle: None,
            });
        };
        let state = Arc::new(WatchdogState {
            cancelled: Mutex::new(false),
            wake: Condvar::new(),
        });
        let worker_state = Arc::clone(&state);
        let engine = engine.clone();
        let handle = thread::Builder::new()
            .name(String::from("tzlint-epoch-watchdog"))
            .spawn(move || run_watchdog(&engine, &worker_state, timeout))
            .map_err(|error| {
                PluginHostError::Instantiate(format!(
                    "failed to spawn epoch watchdog thread: {error}"
                ))
            })?;
        Ok(Self {
            state: Some(state),
            handle: Some(handle),
        })
    }
}

impl Drop for EpochWatchdog {
    fn drop(&mut self) {
        let Some(state) = self.state.take() else {
            return;
        };
        {
            let mut cancelled = match state.cancelled.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            *cancelled = true;
            state.wake.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_watchdog(engine: &Engine, state: &WatchdogState, timeout: Duration) {
    let mut cancelled = match state.cancelled.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let mut timed_out = false;
    if !*cancelled {
        let started = Instant::now();
        loop {
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                timed_out = true;
                break;
            }
            let remaining = timeout.saturating_sub(elapsed);
            let (guard, wait) = match state.wake.wait_timeout(cancelled, remaining) {
                Ok(pair) => pair,
                Err(poisoned) => poisoned.into_inner(),
            };
            cancelled = guard;
            if *cancelled {
                break;
            }
            if wait.timed_out() {
                timed_out = true;
                break;
            }
        }
    }
    drop(cancelled);
    if timed_out {
        engine.increment_epoch();
    }
}

struct GuestExports {
    memory: Memory,
    abi_version: TypedFunc<(), u32>,
    meta: TypedFunc<(), u64>,
    alloc: TypedFunc<u32, u32>,
    free: TypedFunc<(u32, u32), ()>,
    lint: TypedFunc<(u32, u32), u64>,
}

impl GuestExports {
    fn resolve(instance: &Instance, store: &mut Store<HostState>) -> Result<Self, PluginHostError> {
        let memory = instance
            .get_memory(&mut *store, "memory")
            .ok_or(PluginHostError::MissingExport("memory"))?;
        let abi_version = instance
            .get_typed_func::<(), u32>(&mut *store, EXPORT_ABI_VERSION)
            .map_err(|_| PluginHostError::MissingExport(EXPORT_ABI_VERSION))?;
        let meta = instance
            .get_typed_func::<(), u64>(&mut *store, EXPORT_META)
            .map_err(|_| PluginHostError::MissingExport(EXPORT_META))?;
        let alloc = instance
            .get_typed_func::<u32, u32>(&mut *store, EXPORT_ALLOC)
            .map_err(|_| PluginHostError::MissingExport(EXPORT_ALLOC))?;
        let free = instance
            .get_typed_func::<(u32, u32), ()>(&mut *store, EXPORT_FREE)
            .map_err(|_| PluginHostError::MissingExport(EXPORT_FREE))?;
        let lint = instance
            .get_typed_func::<(u32, u32), u64>(&mut *store, EXPORT_LINT)
            .map_err(|_| PluginHostError::MissingExport(EXPORT_LINT))?;
        Ok(Self {
            memory,
            abi_version,
            meta,
            alloc,
            free,
            lint,
        })
    }
}

fn validate_allocated_slice(
    store: &Store<HostState>,
    memory: &Memory,
    ptr: u32,
    len: u32,
) -> Result<(), PluginHostError> {
    if ptr == 0 {
        return Err(PluginHostError::GuestAllocFailed {
            requested: len as usize,
        });
    }
    let memory_len = memory.data_size(store);
    let start = ptr as usize;
    if !start.is_multiple_of(DIR_PAYLOAD_ALIGN) {
        return Err(PluginHostError::InvalidGuestSlice {
            ptr,
            len,
            memory_len,
        });
    }
    let end = start
        .checked_add(len as usize)
        .ok_or(PluginHostError::InvalidGuestSlice {
            ptr,
            len,
            memory_len,
        })?;
    if end > memory_len {
        return Err(PluginHostError::InvalidGuestSlice {
            ptr,
            len,
            memory_len,
        });
    }
    Ok(())
}

fn read_guest_buffer(
    store: &Store<HostState>,
    memory: &Memory,
    ptr: u32,
    len: u32,
    kind: &'static str,
    max: usize,
) -> Result<AlignedVec, PluginHostError> {
    let len_usize = len as usize;
    if len_usize > max {
        return Err(PluginHostError::PayloadTooLarge {
            kind,
            len: len_usize,
            max,
        });
    }
    let memory_len = memory.data_size(store);
    if ptr == 0 || len == 0 {
        return Err(PluginHostError::InvalidGuestSlice {
            ptr,
            len,
            memory_len,
        });
    }
    let start = ptr as usize;
    let end = start
        .checked_add(len_usize)
        .ok_or(PluginHostError::InvalidGuestSlice {
            ptr,
            len,
            memory_len,
        })?;
    if end > memory_len {
        return Err(PluginHostError::InvalidGuestSlice {
            ptr,
            len,
            memory_len,
        });
    }
    let mut bytes = AlignedVec::with_capacity(len_usize);
    bytes.resize(len_usize, 0);
    memory
        .read(store, start, bytes.as_mut_slice())
        .map_err(|_| PluginHostError::InvalidGuestSlice {
            ptr,
            len,
            memory_len,
        })?;
    Ok(bytes)
}

fn decode_metadata(
    archived: &tzlint_abi::ArchivedPluginMetaV1,
) -> Result<PluginMetadata, PluginHostError> {
    let requires_interfaces: Vec<InterfaceRequirement> = archived
        .requires_interfaces
        .iter()
        .map(|requirement| InterfaceRequirement {
            name: requirement.name.as_str().to_owned(),
            major: requirement.major.to_native(),
            minor: requirement.minor.to_native(),
        })
        .collect();
    for requirement in &requires_interfaces {
        let supported_major = match requirement.name.as_str() {
            IFACE_AST_CORE => AST_CORE_MAJOR,
            IFACE_MORPHOLOGY => MORPHOLOGY_MAJOR,
            IFACE_RULE_OPTIONS => RULE_OPTIONS_MAJOR,
            _ => {
                return Err(PluginHostError::IncompatibleInterface {
                    name: requirement.name.clone(),
                    major: requirement.major,
                    minor: requirement.minor,
                });
            }
        };
        if requirement.major != supported_major {
            return Err(PluginHostError::IncompatibleInterface {
                name: requirement.name.clone(),
                major: requirement.major,
                minor: requirement.minor,
            });
        }
    }

    let applicability = match &archived.applicability {
        ArchivedWireApplicability::Universal => Applicability::Neutral,
        ArchivedWireApplicability::Languages(languages) => {
            Applicability::Languages(languages.iter().map(|language| language.get()).collect())
        }
    };
    let node_kinds = archived.node_kinds.iter().map(|kind| kind.get()).collect();
    let default_severity = decode_severity(&archived.default_severity);
    Ok(PluginMetadata {
        rule_id: RuleId::new(archived.rule_id.as_str()),
        description: archived.description.as_str().to_owned(),
        default_severity,
        requires_interfaces,
        node_kinds,
        applicability,
        plugin_version: archived.plugin_version.as_str().to_owned(),
    })
}

fn decode_diagnostic(archived: &tzlint_abi::wire::ArchivedWireDiagnostic) -> Diagnostic {
    let fixes = archived
        .fixes
        .iter()
        .map(|fix| Fix {
            span: fix.span.get(),
            replacement: fix.replacement.as_str().to_owned(),
        })
        .collect();
    Diagnostic {
        rule_id: RuleId::new(archived.rule_id.as_str()),
        severity: decode_severity(&archived.severity),
        message: archived.message.as_str().to_owned(),
        span: archived.span.get(),
        fixes,
    }
}

fn decode_severity(severity: &ArchivedWireSeverity) -> Severity {
    match severity {
        ArchivedWireSeverity::Error => Severity::Error,
        ArchivedWireSeverity::Warning => Severity::Warning,
        ArchivedWireSeverity::Info => Severity::Info,
        ArchivedWireSeverity::Hint => Severity::Hint,
    }
}

#[cfg(test)]
mod tests;
