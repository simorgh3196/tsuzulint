//! End-to-end plugin ABI conformance and golden-vector suite (M3h).
//!
//! Loads the checked-in first-party `wasm32` guest fixture and verifies metadata, the raw
//! alloc/free and `tzlint_lint` calling convention, native-vs-plugin dispatch parity through
//! `tzlint_core::lint_document`/`fix`, pooled determinism, typed sandbox/boundary failures, and
//! the frozen request/response wire images.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fmt::Write as _;
use std::sync::Arc;

use tzlint_abi::wire::ArchivedWireSeverity;
use tzlint_abi::{
    ABI_VERSION, AST_CORE_MAJOR, AlignedVec, IFACE_AST_CORE, InterfaceDirectoryBuilder,
    InterfaceRequirement, PluginMetaV1, WireApplicability, WireSeverity, pack_ptr_len,
    read_untrusted_meta, read_untrusted_response, to_archive_meta, unpack_ptr_len,
};
use tzlint_ast::{NodeKind, Span};
use tzlint_core::{
    PluginRule, ProcessorConfig, RegionRules, Registry, apply_fixes, fix, lint_document, parse,
};
use tzlint_pdk::{
    Applicability, Context, Diagnostic, Fix, NodeRef, Rule, RuleId, RuleMeta, Severity,
};
use tzlint_plugin_host::{CompiledPlugin, PluginHostError, PluginWorker, SandboxLimits};
use wasmtime::{Engine, Linker, Memory, Module, Store, TypedFunc};

const CONFORMANCE_WASM: &[u8] = include_bytes!("fixtures/conformance_plugin.wasm");

const RULE_ID: &str = "conformance/no-forbidden-word";
const RULE_DESCRIPTION: &str = "Reports `FIXME` occurrences with a `FIXED` replacement.";
const MESSAGE: &str = "forbidden word `FIXME`; use `FIXED`";

/// Canonical Markdown document for metadata, diagnostics, and golden wire vectors.
const DOCUMENT: &str = "# Heading\n\nFirst FIXME and second FIXME.\n";

/// Multi-byte UTF-8 document for native-vs-plugin dispatch parity.
const PARITY_DOCUMENT: &str = "# 見出し\n\n日本語の FIXME と二つ目の FIXME です。\n";
const PARITY_FIXED: &str = "# 見出し\n\n日本語の FIXED と二つ目の FIXED です。\n";

const FORBIDDEN: &str = "FIXME";
const REPLACEMENT: &str = "FIXED";

fn archived_document(source: &str) -> AlignedVec {
    let ast = parse(source).expect("fixture Markdown must parse");
    tzlint_ast::to_archive(&ast).expect("fixture AST must archive")
}

fn canonical_request(source: &str) -> AlignedVec {
    let archive = archived_document(source);
    let mut builder = InterfaceDirectoryBuilder::new();
    builder
        .add(IFACE_AST_CORE, AST_CORE_MAJOR, 0, archive.as_slice())
        .expect("ast-core interface must be addable");
    builder
        .finish_aligned()
        .expect("canonical request directory must build")
}

fn expected_diagnostics() -> Vec<Diagnostic> {
    [
        (17u32, 22u32),
        // "First FIXME and second FIXME.\n" — second occurrence starts at byte 34.
        (34u32, 39u32),
    ]
    .into_iter()
    .map(|(start, end)| {
        let span = Span::new(start, end);
        Diagnostic {
            rule_id: RuleId::new(RULE_ID),
            severity: Severity::Warning,
            message: String::from(MESSAGE),
            span,
            fixes: vec![Fix {
                span,
                replacement: String::from(REPLACEMENT),
            }],
        }
    })
    .collect()
}

struct NativeNoForbiddenWord {
    meta: RuleMeta,
}

impl NativeNoForbiddenWord {
    fn new() -> Self {
        Self {
            meta: RuleMeta::new(RULE_ID, Severity::Warning, vec![NodeKind::TEXT]),
        }
    }
}

impl Rule for NativeNoForbiddenWord {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let node_span = node.span();
        for (offset, matched) in node.text().match_indices(FORBIDDEN) {
            let start = node_span.start + u32::try_from(offset).unwrap();
            let end = start + u32::try_from(matched.len()).unwrap();
            let span = Span::new(start, end);
            cx.report_with_fixes(span, MESSAGE, [Fix::replace(span, REPLACEMENT)]);
        }
    }
}

struct ConformancePluginRule {
    plugin: CompiledPlugin,
    meta: RuleMeta,
}

impl ConformancePluginRule {
    fn new(plugin: &CompiledPlugin) -> Self {
        Self {
            plugin: plugin.clone(),
            meta: plugin.metadata().to_rule_meta(),
        }
    }
}

impl PluginRule for ConformancePluginRule {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn lint_archive(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
    ) -> Result<Vec<Diagnostic>, String> {
        self.plugin
            .lint(ast_archive, morphology_archive, None)
            .map_err(|error| error.to_string())
    }
}

#[test]
fn version_and_metadata_conformance() {
    let plugin = CompiledPlugin::from_bytes(CONFORMANCE_WASM).unwrap();
    let metadata = plugin.metadata();

    assert_eq!(metadata.rule_id.as_str(), RULE_ID);
    assert_eq!(metadata.description, RULE_DESCRIPTION);
    assert_eq!(metadata.default_severity, Severity::Warning);
    assert_eq!(metadata.node_kinds, vec![NodeKind::TEXT]);
    assert_eq!(metadata.plugin_version, "0.1.0");
    assert_eq!(metadata.applicability, Applicability::Neutral);
    assert_eq!(
        metadata.requires_interfaces,
        vec![InterfaceRequirement {
            name: String::from(IFACE_AST_CORE),
            major: AST_CORE_MAJOR,
            minor: 0,
        }]
    );
}

#[test]
fn lint_round_trip_and_autofix_convergence() {
    let plugin = CompiledPlugin::from_bytes(CONFORMANCE_WASM).unwrap();
    let archive = archived_document(DOCUMENT);
    let diagnostics = plugin.lint(archive.as_slice(), None, None).unwrap();
    assert_eq!(diagnostics, expected_diagnostics());

    let pass = apply_fixes(DOCUMENT, &diagnostics);
    assert_eq!((pass.applied, pass.deferred), (2, 0));
    assert_eq!(pass.output, "# Heading\n\nFirst FIXED and second FIXED.\n");

    let fixed_archive = archived_document(&pass.output);
    let relint = plugin.lint(fixed_archive.as_slice(), None, None).unwrap();
    assert!(relint.is_empty(), "autofix must converge: {relint:?}");
}

#[test]
fn native_vs_plugin_dispatch_parity_with_utf8_spans() {
    let plugin = CompiledPlugin::from_bytes(CONFORMANCE_WASM).unwrap();
    let registry = Registry::with_builtins();
    let config = ProcessorConfig::default();

    let native_rules = RegionRules::base_only(vec![Box::new(NativeNoForbiddenWord::new())]);
    let plugin_rules = RegionRules::base_only(Vec::new())
        .with_plugins(vec![Arc::new(ConformancePluginRule::new(&plugin))]);

    let native_diagnostics = lint_document(
        Some("md"),
        PARITY_DOCUMENT,
        &registry,
        &config,
        &native_rules,
        None,
    )
    .unwrap();
    let plugin_diagnostics = lint_document(
        Some("md"),
        PARITY_DOCUMENT,
        &registry,
        &config,
        &plugin_rules,
        None,
    )
    .unwrap();

    assert_eq!(plugin_diagnostics, native_diagnostics);
    assert_eq!(native_diagnostics.len(), 2);
    for diagnostic in &native_diagnostics {
        let span = diagnostic.span;
        let start = span.start as usize;
        let end = span.end as usize;
        assert_eq!(&PARITY_DOCUMENT[start..end], FORBIDDEN);
        assert!(
            !PARITY_DOCUMENT[..start].is_ascii(),
            "span {span:?} must follow multi-byte Japanese text"
        );
        assert_eq!(diagnostic.rule_id.as_str(), RULE_ID);
        assert_eq!(diagnostic.severity, Severity::Warning);
        assert_eq!(diagnostic.message, MESSAGE);
        assert_eq!(diagnostic.fixes, vec![Fix::replace(span, REPLACEMENT)]);
    }

    let native_fixed = fix(
        Some("md"),
        PARITY_DOCUMENT,
        &registry,
        &config,
        &native_rules,
        None,
    );
    let plugin_fixed = fix(
        Some("md"),
        PARITY_DOCUMENT,
        &registry,
        &config,
        &plugin_rules,
        None,
    );
    assert_eq!(plugin_fixed, native_fixed);
    assert_eq!(native_fixed, PARITY_FIXED);
}

#[test]
fn repeated_pooled_worker_lints_are_deterministic() {
    let plugin = CompiledPlugin::from_bytes(CONFORMANCE_WASM).unwrap();
    let archive = archived_document(PARITY_DOCUMENT);
    let expected = plugin.lint(archive.as_slice(), None, None).unwrap();
    assert_eq!(expected.len(), 2);

    let mut worker = PluginWorker::new(Arc::new(plugin));
    for iteration in 0..10 {
        let diagnostics = worker.lint(archive.as_slice(), None, None).unwrap();
        assert_eq!(diagnostics, expected, "pooled lint diverged at {iteration}");
    }
}

#[test]
fn corrupted_response_archive_is_a_boundary_error() {
    let plugin = CompiledPlugin::from_bytes(&corrupted_response_module()).unwrap();
    let archive = archived_document(DOCUMENT);
    let error = plugin
        .lint(archive.as_slice(), None, None)
        .expect_err("corrupted response must be rejected");
    assert!(
        matches!(error, PluginHostError::Boundary(_)),
        "expected Boundary, got {error:?}"
    );
}

#[test]
fn insufficient_fuel_is_a_recoverable_fuel_exhausted_error() {
    let limits = SandboxLimits {
        max_fuel: 100,
        ..SandboxLimits::default()
    };
    let error = match CompiledPlugin::from_bytes_with_limits(CONFORMANCE_WASM, limits) {
        Err(error) => error,
        Ok(plugin) => {
            let archive = archived_document(DOCUMENT);
            plugin
                .lint(archive.as_slice(), None, None)
                .expect_err("a 100-fuel sandbox must not complete the lint pass")
        }
    };
    match error {
        PluginHostError::FuelExhausted { limit } => assert_eq!(limit, 100),
        other => panic!("expected FuelExhausted, got {other:?}"),
    }
}

#[test]
fn raw_alloc_free_calling_convention_and_golden_wire_vectors() {
    let request = canonical_request(DOCUMENT);
    assert_eq!(
        request.as_slice(),
        EXPECTED_REQUEST,
        "canonical request wire image changed — actual ({} bytes) = {:?}",
        request.len(),
        request.as_slice()
    );

    let mut guest = RawGuest::new(CONFORMANCE_WASM);
    assert_eq!(
        guest.abi_version.call(&mut guest.store, ()).unwrap(),
        ABI_VERSION
    );

    let packed_meta = guest.meta.call(&mut guest.store, ()).unwrap();
    let (meta_ptr, meta_len) = unpack_ptr_len(packed_meta);
    let meta_bytes = guest.read_guest(meta_ptr, meta_len);
    let metadata = read_untrusted_meta(&meta_bytes).unwrap();
    assert_eq!(metadata.rule_id.as_ref(), RULE_ID);
    assert!(matches!(
        metadata.default_severity,
        ArchivedWireSeverity::Warning
    ));
    assert_eq!(metadata.plugin_version.as_ref(), "0.1.0");
    guest
        .free
        .call(&mut guest.store, (meta_ptr, meta_len))
        .unwrap();

    assert_eq!(guest.alloc.call(&mut guest.store, 0).unwrap(), 0);
    let first = guest.alloc.call(&mut guest.store, 16).unwrap();
    let second = guest.alloc.call(&mut guest.store, 32).unwrap();
    assert_ne!(first, 0);
    assert_ne!(second, 0);
    assert_ne!(first, second);
    assert_eq!(first % 16, 0);
    assert_eq!(second % 16, 0);
    guest.free.call(&mut guest.store, (first, 16)).unwrap();
    guest.free.call(&mut guest.store, (second, 32)).unwrap();

    let dir_len = u32::try_from(request.len()).unwrap();
    let dir_ptr = guest.alloc.call(&mut guest.store, dir_len).unwrap();
    assert_ne!(dir_ptr, 0);
    assert_eq!(dir_ptr % 16, 0);
    guest
        .memory
        .write(&mut guest.store, dir_ptr as usize, request.as_slice())
        .unwrap();
    let packed_response = guest
        .lint
        .call(&mut guest.store, (dir_ptr, dir_len))
        .unwrap();
    guest
        .free
        .call(&mut guest.store, (dir_ptr, dir_len))
        .unwrap();

    let (response_ptr, response_len) = unpack_ptr_len(packed_response);
    let response_bytes = guest.read_guest(response_ptr, response_len);
    guest
        .free
        .call(&mut guest.store, (response_ptr, response_len))
        .unwrap();
    assert_eq!(
        response_bytes.as_slice(),
        EXPECTED_RESPONSE,
        "canonical LintResponseV1 wire image changed — actual ({} bytes) = {:?}",
        response_bytes.len(),
        response_bytes.as_slice()
    );
    let response = read_untrusted_response(&response_bytes).unwrap();
    assert!(response.error.as_ref().is_none());
    assert_eq!(response.diagnostics.len(), 2);
}

/// Golden request-directory wire image for [`DOCUMENT`] (interface directory + archived AST).
/// Regenerate only on a deliberate ABI change.
#[rustfmt::skip]
const EXPECTED_REQUEST: &[u8] = &[
    84, 90, 76, 68, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0,
    97, 115, 116, 45, 99, 111, 114, 101, 0, 0, 0, 0, 0, 0, 0, 0,
    1, 0, 0, 0, 48, 0, 0, 0, 184, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 41, 0, 0, 0, 0, 0, 0, 0,
    1, 0, 0, 0, 255, 255, 255, 255, 2, 0, 0, 0, 0, 0, 0, 0,
    9, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0,
    17, 0, 0, 0, 2, 0, 0, 0, 9, 0, 0, 0, 1, 0, 0, 0,
    255, 255, 255, 255, 255, 255, 255, 255, 1, 0, 0, 0, 11, 0, 0, 0,
    40, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 255, 255, 255, 255,
    17, 0, 0, 0, 11, 0, 0, 0, 40, 0, 0, 0, 3, 0, 0, 0,
    255, 255, 255, 255, 255, 255, 255, 255, 35, 32, 72, 101, 97, 100, 105, 110,
    103, 10, 10, 70, 105, 114, 115, 116, 32, 70, 73, 88, 77, 69, 32, 97,
    110, 100, 32, 115, 101, 99, 111, 110, 100, 32, 70, 73, 88, 77, 69, 46,
    10, 0, 0, 0, 92, 255, 255, 255, 5, 0, 0, 0, 169, 0, 0, 0,
    204, 255, 255, 255, 0, 0, 0, 0,
];

/// Golden `LintResponseV1` wire image produced by the checked-in guest for [`DOCUMENT`].
/// Regenerate only after rebuilding the checked-in fixture following a deliberate ABI change.
#[rustfmt::skip]
const EXPECTED_RESPONSE: &[u8] = &[
    99, 111, 110, 102, 111, 114, 109, 97, 110, 99, 101, 47, 110, 111, 45, 102,
    111, 114, 98, 105, 100, 100, 101, 110, 45, 119, 111, 114, 100, 102, 111, 114,
    98, 105, 100, 100, 101, 110, 32, 119, 111, 114, 100, 32, 96, 70, 73, 88,
    77, 69, 96, 59, 32, 117, 115, 101, 32, 96, 70, 73, 88, 69, 68, 96,
    17, 0, 0, 0, 22, 0, 0, 0, 70, 73, 88, 69, 68, 255, 255, 255,
    99, 111, 110, 102, 111, 114, 109, 97, 110, 99, 101, 47, 110, 111, 45, 102,
    111, 114, 98, 105, 100, 100, 101, 110, 45, 119, 111, 114, 100, 102, 111, 114,
    98, 105, 100, 100, 101, 110, 32, 119, 111, 114, 100, 32, 96, 70, 73, 88,
    77, 69, 96, 59, 32, 117, 115, 101, 32, 96, 70, 73, 88, 69, 68, 96,
    34, 0, 0, 0, 39, 0, 0, 0, 70, 73, 88, 69, 68, 255, 255, 255,
    157, 0, 0, 0, 96, 255, 255, 255, 1, 0, 0, 0, 17, 0, 0, 0,
    22, 0, 0, 0, 163, 0, 0, 0, 105, 255, 255, 255, 132, 255, 255, 255,
    1, 0, 0, 0, 157, 0, 0, 0, 140, 255, 255, 255, 1, 0, 0, 0,
    34, 0, 0, 0, 39, 0, 0, 0, 163, 0, 0, 0, 149, 255, 255, 255,
    176, 255, 255, 255, 1, 0, 0, 0, 184, 255, 255, 255, 2, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

struct RawGuest {
    store: Store<()>,
    memory: Memory,
    abi_version: TypedFunc<(), u32>,
    meta: TypedFunc<(), u64>,
    alloc: TypedFunc<u32, u32>,
    free: TypedFunc<(u32, u32), ()>,
    lint: TypedFunc<(u32, u32), u64>,
}

impl RawGuest {
    fn new(wasm_bytes: &[u8]) -> Self {
        let engine = Engine::default();
        let module = Module::new(&engine, wasm_bytes).unwrap();
        let mut store = Store::new(&engine, ());
        let linker = Linker::new(&engine);
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let memory = instance.get_memory(&mut store, "memory").unwrap();
        let abi_version = instance
            .get_typed_func::<(), u32>(&mut store, "tzlint_abi_version")
            .unwrap();
        let meta = instance
            .get_typed_func::<(), u64>(&mut store, "tzlint_meta")
            .unwrap();
        let alloc = instance
            .get_typed_func::<u32, u32>(&mut store, "tzlint_alloc")
            .unwrap();
        let free = instance
            .get_typed_func::<(u32, u32), ()>(&mut store, "tzlint_free")
            .unwrap();
        let lint = instance
            .get_typed_func::<(u32, u32), u64>(&mut store, "tzlint_lint")
            .unwrap();
        Self {
            store,
            memory,
            abi_version,
            meta,
            alloc,
            free,
            lint,
        }
    }

    fn read_guest(&self, ptr: u32, len: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; len as usize];
        self.memory
            .read(&self.store, ptr as usize, &mut bytes)
            .unwrap();
        bytes
    }
}

fn wat_data(bytes: &[u8]) -> String {
    let mut escaped = String::with_capacity(bytes.len() * 3);
    for byte in bytes {
        write!(&mut escaped, "\\{byte:02x}").unwrap();
    }
    escaped
}

fn corrupted_response_module() -> Vec<u8> {
    let meta = PluginMetaV1 {
        rule_id: String::from(RULE_ID),
        description: String::from("corrupted response fixture"),
        default_severity: WireSeverity::Warning,
        requires_interfaces: vec![InterfaceRequirement {
            name: String::from(IFACE_AST_CORE),
            major: AST_CORE_MAJOR,
            minor: 0,
        }],
        node_kinds: vec![NodeKind::TEXT],
        applicability: WireApplicability::Universal,
        plugin_version: String::from("0.1.0"),
    };
    let meta_bytes = to_archive_meta(&meta).unwrap();
    let meta_len = u32::try_from(meta_bytes.len()).unwrap();
    let meta_packed = pack_ptr_len(16, meta_len);
    let response_packed = pack_ptr_len(512, 16);
    format!(
        "(module\n\
         \x20 (memory (export \"memory\") 1)\n\
         \x20 (data (i32.const 16) \"{}\")\n\
         \x20 (data (i32.const 512) \"{corrupt}\")\n\
         \x20 (func (export \"tzlint_abi_version\") (result i32) i32.const {ABI_VERSION})\n\
         \x20 (func (export \"tzlint_meta\") (result i64) i64.const 0x{meta_packed:016x})\n\
         \x20 (func (export \"tzlint_alloc\") (param i32) (result i32) i32.const 1024)\n\
         \x20 (func (export \"tzlint_free\") (param i32 i32))\n\
         \x20 (func (export \"tzlint_lint\") (param i32 i32) (result i64) i64.const 0x{response_packed:016x})\n\
         )",
        wat_data(meta_bytes.as_slice()),
        corrupt = wat_data(&[0xFF; 16]),
    )
    .into_bytes()
}
