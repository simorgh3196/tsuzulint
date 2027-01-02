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
//! - M3f pre-links the module once through [`wasmtime::InstancePre`] and runs instances on
//!   Wasmtime's pooling allocator by default, reusing warm slots while still giving every lint
//!   pass a fresh store (fresh fuel, epoch deadline, and zeroed/reset guest state).
//! - [`CompiledPlugin`] is `Send + Sync`; rayon workers share it through an `Arc` and create a
//!   per-worker [`PluginWorker`] that reuses host-side response scratch buffers.
//!
//! This crate is native-only: it is never a dependency of the `wasm32`-clean crates.

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tzlint_abi::wire::{ArchivedWireApplicability, ArchivedWireDiagnostic, ArchivedWireSeverity};
use tzlint_abi::{
    AST_CORE_MAJOR, AST_CORE_MINOR, AlignedVec, BoundaryError, DIR_PAYLOAD_ALIGN, DirError,
    EXPORT_ABI_VERSION, EXPORT_ALLOC, EXPORT_FREE, EXPORT_LINT, EXPORT_META, IFACE_AST_CORE,
    IFACE_MORPHOLOGY, IFACE_RUN_CONFIG, InterfaceDirView, InterfaceDirectoryBuilder,
    InterfaceRequirement, LOCALE_MAJOR, LOCALE_MINOR, MORPHOLOGY_MAJOR, MORPHOLOGY_MINOR,
    RUN_CONFIG_MAJOR, RUN_CONFIG_MINOR, RunConfigV1, read_untrusted_ast, to_archive_locale,
    to_archive_run_config, unpack_ptr_len,
};

pub use tzlint_abi::{ActiveRuleConfig, IFACE_LOCALE, LocaleV1, WireSeverity};
use tzlint_ast::morphology::Lang;
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Applicability, Diagnostic, Fix, RuleId, RuleMeta, Severity};
use wasmtime::{
    Config, Engine, Instance, InstanceAllocationStrategy, InstancePre, Linker, Memory, Module,
    PoolingAllocationConfig, Store, StoreLimits, StoreLimitsBuilder, Trap, TypedFunc,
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
/// Default number of concurrent instances supported by the pooling allocator.
pub const DEFAULT_POOL_INSTANCES: u32 = 32;

const WASM_PAGE_BYTES: u64 = 64 * 1024;
const POOL_MEMORY_GUARD_BYTES: u64 = 64 * 1024;
/// Interval at which the shared epoch ticker advances the engine epoch for timeout stores.
const EPOCH_TICK: Duration = Duration::from_millis(10);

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

/// Instance allocator strategy used by a [`CompiledPlugin`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllocatorMode {
    /// Wasmtime's pooling allocator: preallocated slots are reused across instantiations with
    /// deterministic state reset. This is the default for [`CompiledPlugin::from_bytes`].
    Pooling,
    /// Wasmtime's on-demand allocator: each instantiation maps and unmaps its own resources.
    OnDemand,
}

/// Pooling-allocator sizing knobs used when compiling a plugin with [`AllocatorMode::Pooling`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolConfig {
    /// Maximum number of concurrent pooled instances (slots) supported by the plugin's engine.
    ///
    /// A value of zero is treated as one.
    pub max_instances: u32,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            max_instances: DEFAULT_POOL_INSTANCES,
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
    /// The plugin requires an unknown interface, an unsupported major version, or an
    /// incompatible metadata combination.
    IncompatibleInterface {
        /// Interface name declared by the plugin.
        name: String,
        /// Major version declared by the plugin.
        major: u16,
        /// Minor version declared by the plugin.
        minor: u16,
        /// Why the declared requirement is incompatible with the host.
        reason: &'static str,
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
    /// The plugin returned a diagnostic whose rule id or span violates the host contract.
    InvalidDiagnostic(String),
    /// The plugin metadata is structurally invalid (empty pack, duplicate rule id, ...).
    InvalidMetadata(String),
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
            Self::IncompatibleInterface {
                name,
                major,
                minor,
                reason,
            } => write!(
                f,
                "plugin interface '{name}' version {major}.{minor} is incompatible: {reason}"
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
            Self::InvalidDiagnostic(message) => {
                write!(f, "plugin returned an invalid diagnostic: {message}")
            }
            Self::InvalidMetadata(message) => {
                write!(f, "plugin metadata is invalid: {message}")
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
            | Self::InvalidDiagnostic(_)
            | Self::InvalidMetadata(_)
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

/// Owned, validated metadata for one rule inside a plugin pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRuleMetadata {
    /// Stable rule identifier.
    pub rule_id: RuleId,
    /// Human-readable rule description.
    pub description: String,
    /// Severity used when configuration does not override it.
    pub default_severity: Severity,
    /// Whether this rule is enabled when no explicit run configuration is supplied.
    pub default_enabled: bool,
    /// Interfaces this rule declared it requires (validated against the host's supported set).
    pub requires_interfaces: Vec<InterfaceRequirement>,
    /// AST node kinds this rule consumes or emits.
    pub node_kinds: Vec<NodeKind>,
    /// Language applicability.
    pub applicability: Applicability,
}

impl PluginRuleMetadata {
    /// Convert this wire metadata into the PDK [`RuleMeta`] the engine schedules with.
    ///
    /// Language applicability is replayed through [`RuleMeta::for_language`]. When the rule
    /// requires the `morphology` interface and declares at least one language, the first language
    /// pins the morphology requirement via [`RuleMeta::with_morphology`] and any remaining
    /// languages are added with [`RuleMeta::for_language`].
    #[must_use]
    pub fn to_rule_meta(&self) -> RuleMeta {
        let mut meta = RuleMeta::new(
            self.rule_id.clone(),
            self.default_severity,
            self.node_kinds.clone(),
        )
        .with_default_enabled(self.default_enabled);
        let languages: &[Lang] = match &self.applicability {
            Applicability::Neutral => &[],
            Applicability::Languages(languages) => languages.as_slice(),
        };
        let requires_morphology = self.needs_morphology();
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

    /// Whether this rule declared a requirement on the `morphology` interface.
    #[must_use]
    pub fn needs_morphology(&self) -> bool {
        self.requires_interfaces
            .iter()
            .any(|requirement| requirement.name == IFACE_MORPHOLOGY)
    }
}

/// Owned, validated plugin metadata decoded from the guest's `tzlint_meta` directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginMetadata {
    /// Plugin version string.
    pub plugin_version: String,
    /// Rules provided by this plugin pack.
    pub rules: Vec<PluginRuleMetadata>,
}

impl PluginMetadata {
    /// Look up one rule by its stable id.
    #[must_use]
    pub fn rule(&self, id: &str) -> Option<&PluginRuleMetadata> {
        self.rules.iter().find(|rule| rule.rule_id.as_str() == id)
    }
}

/// A compiled, metadata-validated plugin module ready to run lint passes.
///
/// The engine, compiled [`Module`], pre-linked [`InstancePre`], and metadata are shared behind an
/// `Arc`; `CompiledPlugin` is `Send + Sync`, so rayon workers can share one plugin without
/// locking. Each [`lint`](Self::lint) call instantiates a fresh [`Store`] and guest from the
/// pre-linked module, reusing a warm pooling-allocator slot with deterministic state reset. For
/// repeated calls on a worker, create a [`PluginWorker`] to reuse host scratch buffers too.
#[derive(Clone)]
pub struct CompiledPlugin {
    inner: Arc<CompiledPluginInner>,
}

struct CompiledPluginInner {
    engine: Engine,
    module: Arc<Module>,
    instance_pre: Arc<InstancePre<HostState>>,
    metadata: PluginMetadata,
    limits: SandboxLimits,
    allocator_mode: AllocatorMode,
    pool: PoolConfig,
    epoch_ticker: Arc<EpochTicker>,
    pool_semaphore: Option<Arc<PoolSemaphore>>,
}

impl CompiledPlugin {
    /// Compile and validate a WebAssembly plugin from its bytes (or WAT text in builds with the
    /// `wat` feature, as used by tests).
    ///
    /// Compiles the module, pre-links it against an empty linker (`InstancePre`), instantiates it
    /// once to verify the six required exports and the ABI version, reads and checked-decodes the
    /// plugin metadata, and validates its declared interface requirements. Uses
    /// [`AllocatorMode::Pooling`] by default, falling back to [`AllocatorMode::OnDemand`] only if
    /// the host OS cannot reserve the pooling allocator's address space.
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
    /// This constructor prefers [`AllocatorMode::Pooling`] and transparently falls back to
    /// [`AllocatorMode::OnDemand`] if pooling engine setup is unavailable on the host.
    ///
    /// # Errors
    ///
    /// Same errors as [`from_bytes`](Self::from_bytes), classified against `limits`.
    pub fn from_bytes_with_limits(
        wasm_bytes: &[u8],
        limits: SandboxLimits,
    ) -> Result<Self, PluginHostError> {
        let pool = PoolConfig::default();
        match build_engine(limits, AllocatorMode::Pooling, pool) {
            Ok(engine) => {
                Self::from_engine(engine, wasm_bytes, limits, AllocatorMode::Pooling, pool)
            }
            Err(_) => {
                let engine = build_engine(limits, AllocatorMode::OnDemand, pool)?;
                Self::from_engine(engine, wasm_bytes, limits, AllocatorMode::OnDemand, pool)
            }
        }
    }

    /// Compile and validate a WebAssembly plugin with an explicit allocator mode.
    ///
    /// Unlike [`from_bytes_with_limits`](Self::from_bytes_with_limits), this constructor does not
    /// fall back to on-demand allocation when pooling engine setup fails; the failure is returned
    /// as [`PluginHostError::Compile`]. Uses [`PoolConfig::default`] for the pool sizing.
    ///
    /// # Errors
    ///
    /// Same errors as [`from_bytes`](Self::from_bytes), classified against `limits`.
    pub fn from_bytes_with_config(
        wasm_bytes: &[u8],
        limits: SandboxLimits,
        allocator_mode: AllocatorMode,
    ) -> Result<Self, PluginHostError> {
        Self::from_bytes_with_pool_config(wasm_bytes, limits, allocator_mode, PoolConfig::default())
    }

    /// Compile and validate a WebAssembly plugin with an explicit allocator mode and pool sizing.
    ///
    /// # Errors
    ///
    /// Same errors as [`from_bytes`](Self::from_bytes), classified against `limits`.
    pub fn from_bytes_with_pool_config(
        wasm_bytes: &[u8],
        limits: SandboxLimits,
        allocator_mode: AllocatorMode,
        pool: PoolConfig,
    ) -> Result<Self, PluginHostError> {
        let engine = build_engine(limits, allocator_mode, pool)?;
        Self::from_engine(engine, wasm_bytes, limits, allocator_mode, pool)
    }

    fn from_engine(
        engine: Engine,
        wasm_bytes: &[u8],
        limits: SandboxLimits,
        allocator_mode: AllocatorMode,
        pool: PoolConfig,
    ) -> Result<Self, PluginHostError> {
        let module =
            Module::new(&engine, wasm_bytes).map_err(|error| map_compile_error(error, &limits))?;
        let module = Arc::new(module);
        let linker: Linker<HostState> = Linker::new(&engine);
        let instance_pre = Arc::new(
            linker
                .instantiate_pre(&module)
                .map_err(|error| map_instantiate_error(error, &limits))?,
        );
        let epoch_ticker = EpochTicker::new(engine.clone());
        let pool_semaphore = match allocator_mode {
            AllocatorMode::Pooling => Some(PoolSemaphore::new(pool.max_instances.max(1))),
            AllocatorMode::OnDemand => None,
        };
        let metadata = load_metadata(
            &engine,
            &instance_pre,
            limits,
            &epoch_ticker,
            pool_semaphore.as_ref(),
        )?;
        Ok(Self {
            inner: Arc::new(CompiledPluginInner {
                engine,
                module,
                instance_pre,
                metadata,
                limits,
                allocator_mode,
                pool,
                epoch_ticker,
                pool_semaphore,
            }),
        })
    }

    /// The sandbox limits this compiled plugin applies to every guest store.
    #[must_use]
    pub fn limits(&self) -> SandboxLimits {
        self.inner.limits
    }

    /// The allocator mode actually used by this plugin's engine.
    #[must_use]
    pub fn allocator_mode(&self) -> AllocatorMode {
        self.inner.allocator_mode
    }

    /// The pooling-allocator sizing configuration requested for this plugin.
    #[must_use]
    pub fn pool_config(&self) -> PoolConfig {
        self.inner.pool
    }

    /// The validated metadata decoded from the plugin's `tzlint_meta` export.
    #[must_use]
    pub fn metadata(&self) -> &PluginMetadata {
        &self.inner.metadata
    }

    /// The compiled WebAssembly module, shared for inspection.
    #[must_use]
    pub fn module(&self) -> &Arc<Module> {
        &self.inner.module
    }

    /// Create a reusable per-worker handle that shares this plugin and reuses host scratch
    /// buffers across lint calls.
    #[must_use]
    pub fn new_worker(&self) -> PluginWorker {
        PluginWorker {
            plugin: self.clone(),
            response_buffer: AlignedVec::new(),
        }
    }

    /// Run one lint pass over `ast_archive` for the given active rule configurations.
    ///
    /// Builds the interface directory (including the serialized `run-config` and, when at
    /// least one active rule needs morphology, the optional morphology archive), instantiates
    /// a fresh guest from the pre-linked module through the pooling allocator, hands the
    /// directory over through the guest allocator, and decodes the checked symmetric
    /// `lint-response` directory. On success the response bytes are copied out before the
    /// guest buffers are freed best-effort; a trapping lint call drops the store without
    /// re-entering the guest. Returned diagnostics are validated against the active rule ids
    /// and host AST spans, their severity is forced to the configured active-rule severity,
    /// and they are sorted stably by [`Diagnostic::sort_key`].
    ///
    /// # Errors
    ///
    /// Returns [`PluginHostError::Dir`] if the request directory cannot be built,
    /// [`PluginHostError::Instantiate`] / [`PluginHostError::MissingExport`] if the fresh instance
    /// cannot be prepared, [`PluginHostError::GuestAllocFailed`] /
    /// [`PluginHostError::InvalidGuestSlice`] / [`PluginHostError::PayloadTooLarge`] for invalid
    /// guest buffers, [`PluginHostError::GuestTrap`] for a trapping guest call,
    /// [`PluginHostError::Boundary`] for malformed output,
    /// [`PluginHostError::PluginReportedError`] when the guest returns a structured error,
    /// [`PluginHostError::InvalidDiagnostic`] when a diagnostic has a spoofed rule id or an
    /// invalid span, and the sandbox faults [`PluginHostError::FuelExhausted`],
    /// [`PluginHostError::Timeout`], and [`PluginHostError::MemoryLimitExceeded`] when a limit
    /// is hit.
    pub fn lint(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active_rules: &[ActiveRuleConfig],
    ) -> Result<Vec<Diagnostic>, PluginHostError> {
        self.lint_with_locale(ast_archive, morphology_archive, active_rules, None)
    }

    /// Run one lint pass over `ast_archive` with an explicit resolved diagnostic
    /// `message_language` (e.g. `"ja"`, `"en"`).
    ///
    /// When `message_language` is `Some` and non-blank, the request directory carries an
    /// additive `locale` interface ([`LocaleV1`]) so guests can localize their messages.
    /// Passing `None` omits the interface, matching [`lint`](Self::lint) and older plugins.
    ///
    /// # Errors
    ///
    /// Same errors as [`lint`](Self::lint).
    pub fn lint_with_locale(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active_rules: &[ActiveRuleConfig],
        message_language: Option<&str>,
    ) -> Result<Vec<Diagnostic>, PluginHostError> {
        let mut response_buffer = AlignedVec::new();
        self.lint_with_scratch(
            &mut response_buffer,
            ast_archive,
            morphology_archive,
            active_rules,
            message_language,
        )
    }

    fn lint_with_scratch(
        &self,
        response_buffer: &mut AlignedVec,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active_rules: &[ActiveRuleConfig],
        message_language: Option<&str>,
    ) -> Result<Vec<Diagnostic>, PluginHostError> {
        if active_rules.is_empty() {
            return Ok(Vec::new());
        }
        let inner = &self.inner;
        let mut active_by_id: HashMap<&str, &ActiveRuleConfig> =
            HashMap::with_capacity(active_rules.len());
        for config in active_rules {
            if inner.metadata.rule(config.rule_id.as_str()).is_none() {
                return Err(PluginHostError::InvalidDiagnostic(format!(
                    "active rule '{}' is not declared by plugin",
                    config.rule_id
                )));
            }
            if active_by_id
                .insert(config.rule_id.as_str(), config)
                .is_some()
            {
                return Err(PluginHostError::InvalidDiagnostic(format!(
                    "duplicate active rule '{}' in run configuration",
                    config.rule_id
                )));
            }
        }
        let include_morphology = morphology_archive.is_some()
            && active_rules.iter().any(|config| {
                inner
                    .metadata
                    .rule(config.rule_id.as_str())
                    .is_some_and(PluginRuleMetadata::needs_morphology)
            });
        let directory = build_request_directory(
            ast_archive,
            morphology_archive,
            active_rules,
            include_morphology,
            message_language,
        )?;
        let directory_len =
            u32::try_from(directory.len()).map_err(|_| PluginHostError::PayloadTooLarge {
                kind: "request",
                len: directory.len(),
                max: u32::MAX as usize,
            })?;
        // Hold a pooling slot until the store is dropped; the permit is declared before the
        // store so reverse drop order drops the store first.
        let _pool_permit = inner
            .pool_semaphore
            .as_ref()
            .map(|semaphore| semaphore.acquire());
        let mut store = create_store(&inner.engine, inner.limits)?;
        let _epoch_guard = inner.acquire_epoch_guard(&mut store)?;
        let instance = inner
            .instance_pre
            .instantiate(&mut store)
            .map_err(|error| map_instantiate_error(error, &inner.limits))?;
        let exports = GuestExports::resolve(&instance, &mut store)?;

        let directory_ptr = exports
            .alloc
            .call(&mut store, directory_len)
            .map_err(|error| map_guest_error(error, &inner.limits))?;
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
        let packed_response = match lint_result {
            Ok(packed) => packed,
            Err(error) => {
                // Do not re-enter a potentially trapped or corrupted guest; the store is
                // dropped immediately after this error is returned.
                return Err(map_guest_error(error, &inner.limits));
            }
        };

        let (response_ptr, response_len) = unpack_ptr_len(packed_response);
        // Validate and copy the response out of linear memory before calling `tzlint_free`.
        // On read failure, drop the store immediately without passing an unvalidated slice
        // back into guest code.
        read_guest_buffer_into(
            &store,
            &exports.memory,
            response_ptr,
            response_len,
            "response",
            inner.limits.max_response_bytes,
            response_buffer,
        )?;
        free_guest_buffer(
            &exports.free,
            &mut store,
            response_ptr,
            response_len,
            &inner.limits,
        )?;
        free_guest_buffer(
            &exports.free,
            &mut store,
            directory_ptr,
            directory_len,
            &inner.limits,
        )?;

        let response_view = InterfaceDirView::parse(response_buffer.as_slice())?;
        let response = response_view.lint_response_checked()?;
        if let Some(error) = response.error.as_ref() {
            return Err(PluginHostError::PluginReportedError(
                error.as_str().to_owned(),
            ));
        }
        let mut diagnostics = Vec::with_capacity(response.diagnostics.len());
        if !response.diagnostics.is_empty() {
            let ast = read_untrusted_ast(ast_archive)?;
            let text = ast.text();
            for diagnostic in response.diagnostics.iter() {
                let rule_id = diagnostic.rule_id.as_str();
                let config = active_by_id.get(rule_id).copied().ok_or_else(|| {
                    PluginHostError::InvalidDiagnostic(format!(
                        "diagnostic rule_id '{rule_id}' is not active for this call"
                    ))
                })?;
                validate_diagnostic(diagnostic, rule_id, text)?;
                let mut decoded = decode_diagnostic(diagnostic);
                decoded.severity = decode_wire_severity(config.severity);
                diagnostics.push(decoded);
            }
        }
        diagnostics.sort_by(|left, right| left.sort_key().cmp(&right.sort_key()));
        Ok(diagnostics)
    }
}

/// A reusable per-worker handle to a [`CompiledPlugin`].
///
/// Holds a cheap clone of the shared compiled plugin plus a reusable host-side response scratch
/// buffer. Every [`lint`](Self::lint) call still instantiates fresh guest state from the
/// pre-linked pooling path, so guest state never leaks between files even on traps, while host
/// scratch allocations are amortized.
pub struct PluginWorker {
    plugin: CompiledPlugin,
    response_buffer: AlignedVec,
}

impl CompiledPluginInner {
    fn acquire_epoch_guard(
        &self,
        store: &mut Store<HostState>,
    ) -> Result<Option<EpochGuard>, PluginHostError> {
        acquire_epoch_guard(&self.epoch_ticker, self.limits.timeout, store)
    }
}

impl PluginWorker {
    /// Create a worker sharing `plugin`.
    #[must_use]
    pub fn new(plugin: Arc<CompiledPlugin>) -> Self {
        Self {
            plugin: (*plugin).clone(),
            response_buffer: AlignedVec::new(),
        }
    }

    /// The shared compiled plugin backing this worker.
    #[must_use]
    pub fn plugin(&self) -> &CompiledPlugin {
        &self.plugin
    }

    /// Run one lint pass using this worker's reusable host scratch buffer.
    ///
    /// Guest state is always fresh (a new store/instance is instantiated from the pre-linked
    /// module), so the worker can be reused after successful calls or guest faults without
    /// leaking state.
    ///
    /// # Errors
    ///
    /// Same errors as [`CompiledPlugin::lint`].
    pub fn lint(
        &mut self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active_rules: &[ActiveRuleConfig],
    ) -> Result<Vec<Diagnostic>, PluginHostError> {
        self.lint_with_locale(ast_archive, morphology_archive, active_rules, None)
    }

    /// Run one lint pass using this worker's reusable host scratch buffer with an explicit
    /// resolved diagnostic `message_language`.
    ///
    /// # Errors
    ///
    /// Same errors as [`CompiledPlugin::lint_with_locale`].
    pub fn lint_with_locale(
        &mut self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active_rules: &[ActiveRuleConfig],
        message_language: Option<&str>,
    ) -> Result<Vec<Diagnostic>, PluginHostError> {
        self.plugin.lint_with_scratch(
            &mut self.response_buffer,
            ast_archive,
            morphology_archive,
            active_rules,
            message_language,
        )
    }
}

fn build_engine(
    limits: SandboxLimits,
    allocator_mode: AllocatorMode,
    pool: PoolConfig,
) -> Result<Engine, PluginHostError> {
    let mut config = Config::new();
    config.consume_fuel(true);
    config.epoch_interruption(true);
    // Disable the page-rounded copy-on-write memory image so active data segments are
    // initialized exactly rather than charged against fuel at the host page size (16 KiB on
    // macOS vs 4 KiB on Linux). This keeps small fuel budgets deterministic across hosts, and
    // makes pooled memory reset via an explicit memset instead of page-rounded COW remapping.
    config.memory_init_cow(false);

    if allocator_mode == AllocatorMode::Pooling {
        let max_instances = pool.max_instances.max(1);
        let reservation_pages = limits
            .max_memory_bytes
            .div_ceil(WASM_PAGE_BYTES as usize)
            .max(1);
        let reservation = u64::try_from(reservation_pages)
            .ok()
            .and_then(|pages| pages.checked_mul(WASM_PAGE_BYTES))
            .ok_or_else(|| {
                PluginHostError::Compile(String::from(
                    "memory limit is too large for a pooling reservation",
                ))
            })?;
        // Keep the reservation tight and the guard small so the pool behaves reliably across
        // Linux, macOS, and Windows without reserving huge address-space slabs.
        config.memory_reservation(reservation);
        config.memory_guard_size(POOL_MEMORY_GUARD_BYTES);

        let mut pooling = PoolingAllocationConfig::new();
        pooling
            .total_core_instances(max_instances)
            .total_memories(max_instances)
            .total_tables(max_instances)
            .max_memories_per_module(1)
            .max_tables_per_module(1)
            .max_memory_size(limits.max_memory_bytes)
            .table_elements(limits.max_table_elements)
            .max_unused_warm_slots(max_instances);
        config.allocation_strategy(InstanceAllocationStrategy::Pooling(pooling));
    }

    Engine::new(&config).map_err(|error| PluginHostError::Compile(error.to_string()))
}

fn build_request_directory(
    ast_archive: &[u8],
    morphology_archive: Option<&[u8]>,
    active_rules: &[ActiveRuleConfig],
    include_morphology: bool,
    message_language: Option<&str>,
) -> Result<AlignedVec, PluginHostError> {
    let mut builder = InterfaceDirectoryBuilder::new();
    builder.add(IFACE_AST_CORE, AST_CORE_MAJOR, AST_CORE_MINOR, ast_archive)?;
    if include_morphology && let Some(morphology) = morphology_archive {
        builder.add(
            IFACE_MORPHOLOGY,
            MORPHOLOGY_MAJOR,
            MORPHOLOGY_MINOR,
            morphology,
        )?;
    }
    let run_config = RunConfigV1 {
        active_rules: active_rules.to_vec(),
    };
    let config_bytes = to_archive_run_config(&run_config)
        .map_err(|error| PluginHostError::Boundary(BoundaryError::Abi(error)))?;
    builder.add(
        IFACE_RUN_CONFIG,
        RUN_CONFIG_MAJOR,
        RUN_CONFIG_MINOR,
        config_bytes.as_slice(),
    )?;
    if let Some(tag) = message_language
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
    {
        let locale = LocaleV1 {
            message_language: String::from(tag),
        };
        let locale_bytes = to_archive_locale(&locale)
            .map_err(|error| PluginHostError::Boundary(BoundaryError::Abi(error)))?;
        builder.add(
            IFACE_LOCALE,
            LOCALE_MAJOR,
            LOCALE_MINOR,
            locale_bytes.as_slice(),
        )?;
    }
    Ok(builder.finish_aligned()?)
}

fn load_metadata(
    engine: &Engine,
    instance_pre: &InstancePre<HostState>,
    limits: SandboxLimits,
    epoch_ticker: &Arc<EpochTicker>,
    pool_semaphore: Option<&Arc<PoolSemaphore>>,
) -> Result<PluginMetadata, PluginHostError> {
    let _pool_permit = pool_semaphore.map(|semaphore| semaphore.acquire());
    let mut store = create_store(engine, limits)?;
    let _epoch_guard = acquire_epoch_guard(epoch_ticker, limits.timeout, &mut store)?;
    let instance = instance_pre
        .instantiate(&mut store)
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
    free_guest_buffer(&exports.free, &mut store, meta_ptr, meta_len, &limits)?;

    let view = InterfaceDirView::parse(meta_bytes.as_slice())?;
    let archived = view.plugin_meta_checked()?;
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

fn map_compile_error(error: wasmtime::Error, limits: &SandboxLimits) -> PluginHostError {
    let message = format!("{error:#}");
    if message.contains("exceeds memory limits")
        || message.contains("memory has a minimum byte size")
        || message.contains("module memory does not fit in pooling allocator requirements")
    {
        return PluginHostError::MemoryLimitExceeded {
            limit: limits.max_memory_bytes,
        };
    }
    PluginHostError::Compile(error.to_string())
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

fn acquire_epoch_guard(
    ticker: &Arc<EpochTicker>,
    timeout: Option<Duration>,
    store: &mut Store<HostState>,
) -> Result<Option<EpochGuard>, PluginHostError> {
    let Some(timeout) = timeout else {
        store.set_epoch_deadline(u64::MAX);
        return Ok(None);
    };
    let guard = ticker.acquire()?;
    store.set_epoch_deadline(epoch_deadline(timeout));
    Ok(Some(guard))
}

/// Convert a wall-clock timeout into per-store epoch deadline ticks.
fn epoch_deadline(timeout: Duration) -> u64 {
    let tick_nanos = EPOCH_TICK.as_nanos();
    let ticks = timeout
        .as_nanos()
        .div_ceil(tick_nanos)
        .max(1)
        .saturating_add(1);
    u64::try_from(ticks).unwrap_or(u64::MAX)
}

struct TickerState {
    active: usize,
    generation: u64,
    handle: Option<JoinHandle<()>>,
}

/// Shared per-engine epoch ticker: one background thread advances the engine epoch every
/// [`EPOCH_TICK`] while at least one timed store is active, and exits when the last guard drops.
struct EpochTicker {
    engine: Engine,
    state: Mutex<TickerState>,
    wake: Condvar,
}

impl EpochTicker {
    fn new(engine: Engine) -> Arc<Self> {
        Arc::new(Self {
            engine,
            state: Mutex::new(TickerState {
                active: 0,
                generation: 0,
                handle: None,
            }),
            wake: Condvar::new(),
        })
    }

    fn acquire(self: &Arc<Self>) -> Result<EpochGuard, PluginHostError> {
        let mut state = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.active = state.active.saturating_add(1);
        if state.active == 1 {
            state.generation = state.generation.wrapping_add(1);
            let generation = state.generation;
            let weak = Arc::downgrade(self);
            let engine = self.engine.clone();
            match thread::Builder::new()
                .name(String::from("tzlint-epoch-ticker"))
                .spawn(move || run_epoch_ticker(weak, engine, generation))
            {
                Ok(handle) => state.handle = Some(handle),
                Err(error) => {
                    state.active = state.active.saturating_sub(1);
                    return Err(PluginHostError::Instantiate(format!(
                        "failed to spawn epoch ticker thread: {error}"
                    )));
                }
            }
        }
        Ok(EpochGuard {
            ticker: Arc::clone(self),
        })
    }
}

impl Drop for EpochTicker {
    fn drop(&mut self) {
        let handle = {
            let mut state = match self.state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            state.active = 0;
            self.wake.notify_all();
            state.handle.take()
        };
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

/// RAII guard for one active timed store; dropping it decrements the shared active count and
/// joins the ticker thread once the last guard exits.
struct EpochGuard {
    ticker: Arc<EpochTicker>,
}

impl Drop for EpochGuard {
    fn drop(&mut self) {
        let handle = {
            let mut state = match self.ticker.state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            state.active = state.active.saturating_sub(1);
            if state.active == 0 {
                self.ticker.wake.notify_all();
                state.handle.take()
            } else {
                None
            }
        };
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

fn run_epoch_ticker(ticker: Weak<EpochTicker>, engine: Engine, generation: u64) {
    loop {
        let Some(ticker) = ticker.upgrade() else {
            return;
        };
        let mut state = match ticker.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if state.generation != generation || state.active == 0 {
            return;
        }
        let (next_state, wait) = match ticker.wake.wait_timeout(state, EPOCH_TICK) {
            Ok(pair) => pair,
            Err(poisoned) => poisoned.into_inner(),
        };
        state = next_state;
        if state.generation != generation || state.active == 0 {
            return;
        }
        if !wait.timed_out() {
            continue;
        }
        // Increment while holding `state` so a stale tick cannot fire after the next
        // generation acquires the lock and configures a fresh store deadline.
        engine.increment_epoch();
        drop(state);
        drop(ticker);
    }
}

/// Counting semaphore bounding concurrent pooled instantiations to the pool's slot count.
struct PoolSemaphore {
    available: Mutex<u32>,
    wake: Condvar,
}

impl PoolSemaphore {
    fn new(permits: u32) -> Arc<Self> {
        Arc::new(Self {
            available: Mutex::new(permits.max(1)),
            wake: Condvar::new(),
        })
    }

    fn acquire(self: &Arc<Self>) -> PoolPermit {
        let mut available = match self.available.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        while *available == 0 {
            available = match self.wake.wait(available) {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
        *available = available.saturating_sub(1);
        PoolPermit {
            semaphore: Arc::clone(self),
        }
    }
}

/// RAII permit for one pooled instantiation slot.
struct PoolPermit {
    semaphore: Arc<PoolSemaphore>,
}

impl Drop for PoolPermit {
    fn drop(&mut self) {
        let mut available = match self.semaphore.available.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *available = available.saturating_add(1);
        self.semaphore.wake.notify_one();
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

/// Call `tzlint_free` on a validated guest buffer, propagating sandbox resource-limit traps
/// (`FuelExhausted`, `Timeout`, `MemoryLimitExceeded`) while remaining best-effort for other
/// errors because the store is dropped immediately afterwards.
fn free_guest_buffer(
    free: &TypedFunc<(u32, u32), ()>,
    store: &mut Store<HostState>,
    ptr: u32,
    len: u32,
    limits: &SandboxLimits,
) -> Result<(), PluginHostError> {
    match free.call(store, (ptr, len)) {
        Ok(()) => Ok(()),
        Err(error) => match map_guest_error(error, limits) {
            err @ (PluginHostError::FuelExhausted { .. }
            | PluginHostError::Timeout { .. }
            | PluginHostError::MemoryLimitExceeded { .. }) => Err(err),
            _ => Ok(()),
        },
    }
}

fn read_guest_buffer(
    store: &Store<HostState>,
    memory: &Memory,
    ptr: u32,
    len: u32,
    kind: &'static str,
    max: usize,
) -> Result<AlignedVec, PluginHostError> {
    let mut bytes = AlignedVec::new();
    read_guest_buffer_into(store, memory, ptr, len, kind, max, &mut bytes)?;
    Ok(bytes)
}

fn read_guest_buffer_into(
    store: &Store<HostState>,
    memory: &Memory,
    ptr: u32,
    len: u32,
    kind: &'static str,
    max: usize,
    bytes: &mut AlignedVec,
) -> Result<(), PluginHostError> {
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
    bytes.clear();
    bytes.resize(len_usize, 0);
    memory
        .read(store, start, bytes.as_mut_slice())
        .map_err(|_| PluginHostError::InvalidGuestSlice {
            ptr,
            len,
            memory_len,
        })?;
    Ok(())
}

fn decode_metadata(
    archived: &tzlint_abi::ArchivedPluginMetaV1,
) -> Result<PluginMetadata, PluginHostError> {
    if archived.rules.is_empty() {
        return Err(PluginHostError::InvalidMetadata(
            "plugin metadata declares no rules".to_owned(),
        ));
    }
    let mut seen_ids: HashSet<String> = HashSet::with_capacity(archived.rules.len());
    let mut rules = Vec::with_capacity(archived.rules.len());
    for rule in archived.rules.iter() {
        let rule_id_str = rule.rule_id.as_str();
        if rule_id_str.trim().is_empty() {
            return Err(PluginHostError::InvalidMetadata(
                "plugin metadata rule_id is empty or whitespace".to_owned(),
            ));
        }
        if rule_id_str
            .chars()
            .any(|ch| matches!(ch, '\u{00}'..='\u{1f}' | '\u{7f}'..='\u{9f}'))
        {
            return Err(PluginHostError::InvalidMetadata(
                "plugin metadata rule_id contains control characters".to_owned(),
            ));
        }
        if !seen_ids.insert(rule_id_str.to_owned()) {
            return Err(PluginHostError::InvalidMetadata(format!(
                "duplicate rule_id '{rule_id_str}' in plugin pack"
            )));
        }
        let requires_interfaces: Vec<InterfaceRequirement> = rule
            .requires_interfaces
            .iter()
            .map(|requirement| InterfaceRequirement {
                name: requirement.name.as_str().to_owned(),
                major: requirement.major.to_native(),
                minor: requirement.minor.to_native(),
            })
            .collect();
        for requirement in &requires_interfaces {
            let (supported_major, supported_minor) = match requirement.name.as_str() {
                IFACE_AST_CORE => (AST_CORE_MAJOR, AST_CORE_MINOR),
                IFACE_MORPHOLOGY => (MORPHOLOGY_MAJOR, MORPHOLOGY_MINOR),
                IFACE_RUN_CONFIG => (RUN_CONFIG_MAJOR, RUN_CONFIG_MINOR),
                IFACE_LOCALE => (LOCALE_MAJOR, LOCALE_MINOR),
                _ => {
                    return Err(PluginHostError::IncompatibleInterface {
                        name: requirement.name.clone(),
                        major: requirement.major,
                        minor: requirement.minor,
                        reason: "unknown interface",
                    });
                }
            };
            if requirement.major != supported_major {
                return Err(PluginHostError::IncompatibleInterface {
                    name: requirement.name.clone(),
                    major: requirement.major,
                    minor: requirement.minor,
                    reason: "unsupported major version",
                });
            }
            if requirement.minor > supported_minor {
                return Err(PluginHostError::IncompatibleInterface {
                    name: requirement.name.clone(),
                    major: requirement.major,
                    minor: requirement.minor,
                    reason: "unsupported minor version",
                });
            }
        }

        let applicability = match &rule.applicability {
            ArchivedWireApplicability::Universal => Applicability::Neutral,
            ArchivedWireApplicability::Languages(languages) => {
                Applicability::Languages(languages.iter().map(|language| language.get()).collect())
            }
        };
        let has_declared_languages = match &applicability {
            Applicability::Neutral => false,
            Applicability::Languages(languages) => !languages.is_empty(),
        };
        if !has_declared_languages
            && let Some(morphology) = requires_interfaces
                .iter()
                .find(|requirement| requirement.name == IFACE_MORPHOLOGY)
        {
            return Err(PluginHostError::IncompatibleInterface {
                name: morphology.name.clone(),
                major: morphology.major,
                minor: morphology.minor,
                reason: "morphology requires explicit non-empty language applicability",
            });
        }

        let node_kinds = rule.node_kinds.iter().map(|kind| kind.get()).collect();
        let default_severity = decode_severity(&rule.default_severity);
        rules.push(PluginRuleMetadata {
            rule_id: RuleId::new(rule_id_str),
            description: rule.description.as_str().to_owned(),
            default_severity,
            default_enabled: rule.default_enabled,
            requires_interfaces,
            node_kinds,
            applicability,
        });
    }
    Ok(PluginMetadata {
        plugin_version: archived.plugin_version.as_str().to_owned(),
        rules,
    })
}

fn validate_diagnostic(
    archived: &ArchivedWireDiagnostic,
    expected_rule_id: &str,
    text: &str,
) -> Result<(), PluginHostError> {
    let rule_id = archived.rule_id.as_str();
    if rule_id.is_empty() || rule_id != expected_rule_id {
        return Err(PluginHostError::InvalidDiagnostic(format!(
            "diagnostic rule_id '{rule_id}' does not match plugin rule_id '{expected_rule_id}'"
        )));
    }
    validate_span(archived.span.get(), text, expected_rule_id, "span")?;
    for fix in archived.fixes.iter() {
        validate_span(fix.span.get(), text, expected_rule_id, "fix span")?;
    }
    Ok(())
}

fn validate_span(
    span: Span,
    text: &str,
    expected_rule_id: &str,
    kind: &str,
) -> Result<(), PluginHostError> {
    let start = span.start as usize;
    let end = span.end as usize;
    if start > end {
        return Err(PluginHostError::InvalidDiagnostic(format!(
            "diagnostic {kind} {start}..{end} for rule '{expected_rule_id}' is inverted"
        )));
    }
    if end > text.len() {
        return Err(PluginHostError::InvalidDiagnostic(format!(
            "diagnostic {kind} {start}..{end} for rule '{expected_rule_id}' exceeds text length {}",
            text.len()
        )));
    }
    if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
        return Err(PluginHostError::InvalidDiagnostic(format!(
            "diagnostic {kind} {start}..{end} for rule '{expected_rule_id}' is not on UTF-8 boundaries"
        )));
    }
    Ok(())
}

fn decode_diagnostic(archived: &ArchivedWireDiagnostic) -> Diagnostic {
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

fn decode_wire_severity(severity: WireSeverity) -> Severity {
    match severity {
        WireSeverity::Error => Severity::Error,
        WireSeverity::Warning => Severity::Warning,
        WireSeverity::Info => Severity::Info,
        WireSeverity::Hint => Severity::Hint,
    }
}

#[cfg(test)]
mod tests;
