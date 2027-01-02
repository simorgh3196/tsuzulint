use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tzlint_abi::{
    AST_CORE_MAJOR, AST_CORE_MINOR, ActiveRuleConfig, IFACE_AST_CORE, IFACE_LINT_RESPONSE,
    IFACE_LOCALE, IFACE_MORPHOLOGY, IFACE_PLUGIN_META, IFACE_RUN_CONFIG, InterfaceDirView,
    InterfaceDirectoryBuilder, InterfaceRequirement, LINT_RESPONSE_MAJOR, LOCALE_MAJOR,
    LOCALE_MINOR, LintResponseV1, MORPHOLOGY_MAJOR, MORPHOLOGY_MINOR, PLUGIN_META_MAJOR,
    PluginMetaV1, RUN_CONFIG_MAJOR, WireApplicability, WireDiagnostic, WireFix, WireRuleMeta,
    WireSeverity, encode_meta_directory, encode_response_directory, pack_ptr_len,
};
use tzlint_ast::morphology::{Lang, MorphologyBuilder, to_archive_morphology};
use tzlint_ast::{Ast, Node, NodeId, NodeKind, OptionNodeId, Span};
use tzlint_pdk::{Applicability, Diagnostic, Fix, RuleId, Severity};

use crate::{
    AllocatorMode, CompiledPlugin, DEFAULT_MAX_FUEL, DEFAULT_MAX_MEMORY_BYTES,
    DEFAULT_MAX_TABLE_ELEMENTS, DEFAULT_TIMEOUT, EXPORT_ABI_VERSION, EXPORT_LINT, EXPORT_META,
    MAX_META_BYTES, MAX_RESPONSE_BYTES, PluginHostError, PluginWorker, PoolConfig, SandboxLimits,
};

const META_PTR: u32 = 1024;
const RESPONSE_PTR: u32 = 8192;
const HEAP_START: u32 = 16_384;
const MEMORY_PAGES: u32 = 1;
const MEMORY_BYTES: usize = MEMORY_PAGES as usize * 65_536;

#[derive(Clone, Copy)]
enum LintBehavior {
    Embedded,
    Packed { ptr: u32, len: u32 },
    Trap,
    InfiniteLoop,
    Spin { iterations: u32 },
    GrowBeforeReturn { pages: u32 },
}

#[derive(Clone, Copy)]
enum AllocBehavior {
    Bump,
    Return(u32),
}

#[derive(Clone, Copy)]
enum OptionFault {
    Trap,
    InfiniteLoop,
}

struct GuestSpec {
    abi_version: u32,
    meta_bytes: Vec<u8>,
    meta_packed: Option<u64>,
    meta_infinite_loop: bool,
    response_bytes: Vec<u8>,
    lint: LintBehavior,
    alloc: AllocBehavior,
    expected_entries: Option<u32>,
    memory_pages: u32,
    stateful_global: bool,
    option_fault: Option<OptionFault>,
}

impl GuestSpec {
    fn new(meta: &PluginMetaV1, response: &LintResponseV1) -> Self {
        Self {
            abi_version: tzlint_abi::ABI_VERSION,
            meta_bytes: encode_meta_directory(meta).unwrap().as_slice().to_vec(),
            meta_packed: None,
            meta_infinite_loop: false,
            response_bytes: encode_response_directory(response)
                .unwrap()
                .as_slice()
                .to_vec(),
            lint: LintBehavior::Embedded,
            alloc: AllocBehavior::Bump,
            expected_entries: None,
            memory_pages: MEMORY_PAGES,
            stateful_global: false,
            option_fault: None,
        }
    }
}

fn canonical_rule() -> WireRuleMeta {
    WireRuleMeta {
        rule_id: String::from("acme/no-foo"),
        description: String::from("No foo"),
        default_severity: WireSeverity::Warning,
        default_enabled: true,
        requires_interfaces: vec![
            InterfaceRequirement {
                name: String::from(IFACE_AST_CORE),
                major: AST_CORE_MAJOR,
                minor: AST_CORE_MINOR,
            },
            InterfaceRequirement {
                name: String::from(IFACE_MORPHOLOGY),
                major: MORPHOLOGY_MAJOR,
                minor: MORPHOLOGY_MINOR,
            },
        ],
        node_kinds: vec![NodeKind::TEXT, NodeKind::PARAGRAPH],
        applicability: WireApplicability::Languages(vec![Lang::JA]),
    }
}

fn canonical_meta() -> PluginMetaV1 {
    PluginMetaV1 {
        plugin_version: String::from("1.2.3"),
        rules: vec![canonical_rule()],
    }
}

fn active_rules_foo() -> Vec<ActiveRuleConfig> {
    vec![ActiveRuleConfig {
        rule_id: String::from("acme/no-foo"),
        severity: WireSeverity::Warning,
        options_json: None,
    }]
}

fn empty_morphology_archive() -> tzlint_abi::AlignedVec {
    let morphology = MorphologyBuilder::new().finish();
    to_archive_morphology(&morphology).unwrap()
}

fn canonical_response() -> LintResponseV1 {
    LintResponseV1 {
        diagnostics: vec![
            WireDiagnostic {
                rule_id: String::from("acme/no-foo"),
                severity: WireSeverity::Info,
                span: Span::new(8, 12),
                message: String::from("later"),
                fixes: Vec::new(),
            },
            WireDiagnostic {
                rule_id: String::from("acme/no-foo"),
                severity: WireSeverity::Warning,
                span: Span::new(2, 5),
                message: String::from("bad"),
                fixes: vec![
                    WireFix {
                        span: Span::new(2, 5),
                        replacement: String::from("ok"),
                    },
                    WireFix {
                        span: Span::new(2, 5),
                        replacement: String::from("fine"),
                    },
                ],
            },
            WireDiagnostic {
                rule_id: String::from("acme/no-foo"),
                severity: WireSeverity::Hint,
                span: Span::new(2, 5),
                message: String::from("bad"),
                fixes: Vec::new(),
            },
            WireDiagnostic {
                rule_id: String::from("acme/no-foo"),
                severity: WireSeverity::Error,
                span: Span::new(2, 5),
                message: String::from("bad"),
                fixes: vec![WireFix {
                    span: Span::new(2, 5),
                    replacement: String::from("duplicate"),
                }],
            },
        ],
        error: None,
    }
}

fn expected_diagnostics() -> Vec<Diagnostic> {
    vec![
        Diagnostic {
            rule_id: RuleId::new("acme/no-foo"),
            severity: Severity::Warning,
            message: String::from("bad"),
            span: Span::new(2, 5),
            fixes: vec![
                Fix {
                    span: Span::new(2, 5),
                    replacement: String::from("ok"),
                },
                Fix {
                    span: Span::new(2, 5),
                    replacement: String::from("fine"),
                },
            ],
        },
        Diagnostic {
            rule_id: RuleId::new("acme/no-foo"),
            severity: Severity::Warning,
            message: String::from("bad"),
            span: Span::new(2, 5),
            fixes: Vec::new(),
        },
        Diagnostic {
            rule_id: RuleId::new("acme/no-foo"),
            severity: Severity::Warning,
            message: String::from("bad"),
            span: Span::new(2, 5),
            fixes: vec![Fix {
                span: Span::new(2, 5),
                replacement: String::from("duplicate"),
            }],
        },
        Diagnostic {
            rule_id: RuleId::new("acme/no-foo"),
            severity: Severity::Warning,
            message: String::from("later"),
            span: Span::new(8, 12),
            fixes: Vec::new(),
        },
    ]
}

fn wat_data(bytes: &[u8]) -> String {
    let mut escaped = String::with_capacity(bytes.len() * 3);
    for byte in bytes {
        write!(&mut escaped, "\\{byte:02x}").unwrap();
    }
    escaped
}

fn build_wat(spec: &GuestSpec) -> String {
    let mut data_segments = String::new();
    if !spec.meta_bytes.is_empty() {
        writeln!(
            &mut data_segments,
            "  (data (i32.const {META_PTR}) \"{}\")",
            wat_data(&spec.meta_bytes)
        )
        .unwrap();
    }
    if !spec.response_bytes.is_empty() {
        writeln!(
            &mut data_segments,
            "  (data (i32.const {RESPONSE_PTR}) \"{}\")",
            wat_data(&spec.response_bytes)
        )
        .unwrap();
    }

    let meta_packed = spec.meta_packed.unwrap_or_else(|| {
        let len = u32::try_from(spec.meta_bytes.len()).unwrap();
        pack_ptr_len(META_PTR, len)
    });

    let alloc_body = match spec.alloc {
        AllocBehavior::Return(ptr) => format!("    i32.const {ptr}"),
        AllocBehavior::Bump => String::from(
            "    (local $ptr i32)\n\
             \x20   (if (result i32)\n\
             \x20     (i32.eqz (local.get $len))\n\
             \x20     (then (i32.const 0))\n\
             \x20     (else\n\
             \x20       (local.set $ptr (global.get $heap))\n\
             \x20       (global.set $heap\n\
             \x20         (i32.add (local.get $ptr)\n\
             \x20           (i32.and (i32.add (local.get $len) (i32.const 15)) (i32.const -16))))\n\
             \x20       (local.get $ptr)))",
        ),
    };

    let mut checks = String::from(
        "    (local.set $ok\n\
         \x20     (i32.and\n\
         \x20       (i32.ge_u (local.get $dir_len) (i32.const 16))\n\
         \x20       (i32.and\n\
         \x20         (i32.eq (i32.load offset=4 (local.get $dir_ptr)) (i32.const 1))\n\
         \x20         (i32.eq (i32.load (local.get $dir_ptr)) (i32.const 0x444c5a54)))))",
    );
    if let Some(entries) = spec.expected_entries {
        writeln!(
            &mut checks,
            "    (local.set $ok (i32.and (local.get $ok) (i32.eq (i32.load offset=8 (local.get $dir_ptr)) (i32.const {entries}))))"
        )
        .unwrap();
    }
    checks.push_str("    (if (i32.eqz (local.get $ok)) (then unreachable))");

    let stateful_global = if spec.stateful_global {
        String::from("  (global $calls (mut i32) (i32.const 0))\n")
    } else {
        String::new()
    };
    let state_reset_check = if spec.stateful_global {
        String::from(
            "    (global.set $calls (i32.add (global.get $calls) (i32.const 1)))\n\
             \x20   (if (i32.ne (global.get $calls) (i32.const 1)) (then unreachable))\n",
        )
    } else {
        String::new()
    };
    let option_fault = match spec.option_fault {
        None => String::new(),
        Some(OptionFault::Trap) => String::from(
            "    (if (i32.gt_u (i32.load offset=8 (local.get $dir_ptr)) (i32.const 2))\n\
             \x20     (then unreachable))\n",
        ),
        Some(OptionFault::InfiniteLoop) => String::from(
            "    (if (i32.gt_u (i32.load offset=8 (local.get $dir_ptr)) (i32.const 2))\n\
             \x20     (then (loop $spin (br $spin))))\n",
        ),
    };

    let meta_body = if spec.meta_infinite_loop {
        String::from("    (loop $spin\n      (br $spin))\n    i64.const 0")
    } else {
        format!("    i64.const 0x{meta_packed:016x}")
    };

    let embedded_len = u32::try_from(spec.response_bytes.len()).unwrap();
    let lint_tail = match spec.lint {
        LintBehavior::Trap => String::from("    unreachable"),
        LintBehavior::Embedded => {
            format!(
                "    i64.const 0x{:016x}",
                pack_ptr_len(RESPONSE_PTR, embedded_len)
            )
        }
        LintBehavior::Packed { ptr, len } => {
            format!("    i64.const 0x{:016x}", pack_ptr_len(ptr, len))
        }
        LintBehavior::InfiniteLoop => {
            String::from("    (loop $spin\n      (br $spin))\n    i64.const 0")
        }
        LintBehavior::Spin { iterations } => format!(
            "    (local.set $spin (i32.const {iterations}))\n\
             \x20   (block $done\n\
             \x20     (loop $tick\n\
             \x20       (br_if $done (i32.eqz (local.get $spin)))\n\
             \x20       (local.set $spin (i32.sub (local.get $spin) (i32.const 1)))\n\
             \x20       (br $tick)))\n\
             \x20   i64.const 0x{:016x}",
            pack_ptr_len(RESPONSE_PTR, embedded_len)
        ),
        LintBehavior::GrowBeforeReturn { pages } => format!(
            "    (if (i32.eq (memory.grow (i32.const {pages})) (i32.const -1))\n\
             \x20     (then unreachable))\n\
             \x20   i64.const 0x{:016x}",
            pack_ptr_len(RESPONSE_PTR, embedded_len)
        ),
    };

    let memory_pages = spec.memory_pages;
    format!(
        "(module\n\
         \x20 (memory (export \"memory\") {memory_pages})\n\
         \x20 (global $heap (mut i32) (i32.const {HEAP_START}))\n\
         {stateful_global}\
         {data_segments}\
         \x20 (func (export \"tzlint_abi_version\") (result i32)\n\
         \x20   i32.const {abi_version})\n\
         \x20 (func (export \"tzlint_meta\") (result i64)\n\
         {meta_body})\n\
         \x20 (func (export \"tzlint_alloc\") (param $len i32) (result i32)\n\
         {alloc_body})\n\
         \x20 (func (export \"tzlint_free\") (param i32 i32))\n\
         \x20 (func (export \"tzlint_lint\") (param $dir_ptr i32) (param $dir_len i32) (result i64)\n\
         \x20   (local $ok i32)\n\
         \x20   (local $spin i32)\n\
         {state_reset_check}\
         {checks}\n\
         {option_fault}\
         {lint_tail})\n\
         )\n",
        abi_version = spec.abi_version,
    )
}

fn sample_ast_with_text(text: &str) -> Ast {
    Ast {
        nodes: vec![
            Node {
                kind: NodeKind::ROOT,
                span: Span::new(0, 2),
                parent: NodeId(0),
                first_child: OptionNodeId::some(NodeId(1)),
                next_sibling: OptionNodeId::NONE,
            },
            Node {
                kind: NodeKind::PARAGRAPH,
                span: Span::new(0, 2),
                parent: NodeId(0),
                first_child: OptionNodeId::some(NodeId(2)),
                next_sibling: OptionNodeId::NONE,
            },
            Node {
                kind: NodeKind::TEXT,
                span: Span::new(0, 2),
                parent: NodeId(1),
                first_child: OptionNodeId::NONE,
                next_sibling: OptionNodeId::NONE,
            },
        ],
        text: String::from(text),
        root: NodeId(0),
    }
}

fn sample_ast() -> Ast {
    sample_ast_with_text("Hello, world!")
}

fn compiled(spec: &GuestSpec) -> Result<CompiledPlugin, PluginHostError> {
    let wat = build_wat(spec);
    CompiledPlugin::from_bytes(wat.as_bytes())
}

#[test]
fn happy_path_compiles_reads_metadata_and_lints() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.expected_entries = Some(3);
    let plugin = compiled(&spec).unwrap();

    let metadata = plugin.metadata();
    assert_eq!(metadata.plugin_version, "1.2.3");
    assert_eq!(metadata.rules.len(), 1);
    let rule_metadata = metadata.rule("acme/no-foo").unwrap();
    assert_eq!(rule_metadata.rule_id.as_str(), "acme/no-foo");
    assert_eq!(rule_metadata.description, "No foo");
    assert_eq!(rule_metadata.default_severity, Severity::Warning);
    assert!(rule_metadata.default_enabled);
    assert_eq!(
        rule_metadata.node_kinds,
        vec![NodeKind::TEXT, NodeKind::PARAGRAPH]
    );
    assert_eq!(
        rule_metadata.applicability,
        Applicability::Languages(vec![Lang::JA])
    );
    assert_eq!(rule_metadata.requires_interfaces.len(), 2);
    assert_eq!(
        rule_metadata.requires_interfaces.first().unwrap().name,
        IFACE_AST_CORE
    );
    assert_eq!(
        rule_metadata.requires_interfaces.get(1).unwrap().name,
        IFACE_MORPHOLOGY
    );
    assert!(rule_metadata.needs_morphology());
    assert!(metadata.rule("missing").is_none());

    let rule_meta = rule_metadata.to_rule_meta();
    assert!(rule_meta.needs_morphology());
    assert_eq!(rule_meta.required_lang(), Some(Lang::JA));
    assert_eq!(
        rule_meta.applicability(),
        &Applicability::Languages(vec![Lang::JA])
    );
    assert_eq!(rule_meta.id.as_str(), "acme/no-foo");
    assert_eq!(rule_meta.default_severity, Severity::Warning);

    assert!(Arc::strong_count(plugin.module()) >= 1);

    let ast = sample_ast();
    let ast_archive = tzlint_ast::to_archive(&ast).unwrap();
    let morphology = MorphologyBuilder::new().finish();
    let morphology_archive = to_archive_morphology(&morphology).unwrap();
    let active = vec![ActiveRuleConfig {
        rule_id: String::from("acme/no-foo"),
        severity: WireSeverity::Warning,
        options_json: Some(String::from(r#"{"limit":3}"#)),
    }];

    let diagnostics = plugin
        .lint(
            ast_archive.as_slice(),
            Some(morphology_archive.as_slice()),
            &active,
        )
        .unwrap();
    assert_eq!(diagnostics, expected_diagnostics());
}

#[test]
fn request_directory_omits_absent_optional_interfaces() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.expected_entries = Some(2);
    let plugin = compiled(&spec).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let diagnostics = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .unwrap();
    assert_eq!(diagnostics, expected_diagnostics());
}

#[test]
fn request_directory_attaches_locale_only_when_present() {
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let active = active_rules_foo();

    let without =
        crate::build_request_directory(ast_archive.as_slice(), None, &active, false, None).unwrap();
    let view = InterfaceDirView::parse(without.as_slice()).unwrap();
    assert_eq!(view.header().entry_count, 2);
    assert!(view.locale_checked().unwrap().is_none());

    let blank =
        crate::build_request_directory(ast_archive.as_slice(), None, &active, false, Some("   "))
            .unwrap();
    let view = InterfaceDirView::parse(blank.as_slice()).unwrap();
    assert_eq!(view.header().entry_count, 2);
    assert!(view.locale_checked().unwrap().is_none());

    for tag in ["ja", "en", "ko"] {
        let with =
            crate::build_request_directory(ast_archive.as_slice(), None, &active, false, Some(tag))
                .unwrap();
        let view = InterfaceDirView::parse(with.as_slice()).unwrap();
        assert_eq!(view.header().entry_count, 3);
        let locale = view.locale_checked().unwrap().unwrap();
        assert_eq!(locale.message_language.as_ref(), tag);
    }
}

#[test]
fn lint_with_locale_attaches_locale_interface_on_plugin_and_worker() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.expected_entries = Some(3);
    let plugin = compiled(&spec).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();

    let diagnostics = plugin
        .lint_with_locale(
            ast_archive.as_slice(),
            None,
            &active_rules_foo(),
            Some("en"),
        )
        .unwrap();
    assert_eq!(diagnostics, expected_diagnostics());

    let mut worker = plugin.new_worker();
    let diagnostics = worker
        .lint_with_locale(
            ast_archive.as_slice(),
            None,
            &active_rules_foo(),
            Some("ja"),
        )
        .unwrap();
    assert_eq!(diagnostics, expected_diagnostics());
}

#[test]
fn to_rule_meta_replays_language_scoping_and_morphology() {
    let base = canonical_meta();
    let rule_metadata = crate::PluginRuleMetadata {
        rule_id: RuleId::new("acme/scoped"),
        description: String::from("Scoped"),
        default_severity: Severity::Error,
        default_enabled: true,
        requires_interfaces: vec![
            InterfaceRequirement {
                name: String::from(IFACE_AST_CORE),
                major: AST_CORE_MAJOR,
                minor: 0,
            },
            InterfaceRequirement {
                name: String::from(IFACE_MORPHOLOGY),
                major: MORPHOLOGY_MAJOR,
                minor: 0,
            },
            InterfaceRequirement {
                name: String::from(IFACE_RUN_CONFIG),
                major: RUN_CONFIG_MAJOR,
                minor: 0,
            },
        ],
        node_kinds: base.rules.first().unwrap().node_kinds.clone(),
        applicability: Applicability::Languages(vec![Lang::JA, Lang::KO]),
    };
    let rule_meta = rule_metadata.to_rule_meta();
    assert!(rule_meta.is_default_enabled());
    assert!(rule_meta.needs_morphology());
    assert_eq!(rule_meta.required_lang(), Some(Lang::JA));
    assert_eq!(
        rule_meta.applicability(),
        &Applicability::Languages(vec![Lang::JA, Lang::KO])
    );
    assert!(rule_meta.applies_to(Some(Lang::JA)));
    assert!(rule_meta.applies_to(Some(Lang::KO)));
    assert!(!rule_meta.applies_to(None));

    let language_only = crate::PluginRuleMetadata {
        rule_id: RuleId::new("acme/lang"),
        description: String::from("Lang"),
        default_severity: Severity::Info,
        default_enabled: false,
        requires_interfaces: vec![InterfaceRequirement {
            name: String::from(IFACE_AST_CORE),
            major: AST_CORE_MAJOR,
            minor: 0,
        }],
        node_kinds: Vec::new(),
        applicability: Applicability::Languages(vec![Lang::ZH]),
    };
    assert!(!language_only.needs_morphology());
    let rule_meta = language_only.to_rule_meta();
    assert!(!rule_meta.is_default_enabled());
    assert!(!rule_meta.needs_morphology());
    assert_eq!(rule_meta.required_lang(), None);
    assert_eq!(
        rule_meta.applicability(),
        &Applicability::Languages(vec![Lang::ZH])
    );
}

#[test]
fn invalid_wasm_bytes_fail_to_compile() {
    let error = CompiledPlugin::from_bytes(b"not wasm").err().unwrap();
    assert!(
        matches!(error, PluginHostError::Compile(_)),
        "got {error:?}"
    );
}

#[test]
fn module_importing_wasi_fails_instantiation() {
    let wat = r#"
(module
  (import "wasi_snapshot_preview1" "proc_exit" (func (param i32)))
  (memory (export "memory") 1)
  (func (export "tzlint_abi_version") (result i32) i32.const 1)
  (func (export "tzlint_meta") (result i64) i64.const 0)
  (func (export "tzlint_alloc") (param i32) (result i32) i32.const 0)
  (func (export "tzlint_free") (param i32 i32))
  (func (export "tzlint_lint") (param i32 i32) (result i64) i64.const 0)
)
"#;
    let error = CompiledPlugin::from_bytes(wat.as_bytes()).err().unwrap();
    assert!(
        matches!(error, PluginHostError::Instantiate(_)),
        "got {error:?}"
    );
}

#[test]
fn missing_or_mistyped_exports_are_reported() {
    let missing_lint = r#"
(module
  (memory (export "memory") 1)
  (func (export "tzlint_abi_version") (result i32) i32.const 1)
  (func (export "tzlint_meta") (result i64) i64.const 0)
  (func (export "tzlint_alloc") (param i32) (result i32) i32.const 0)
  (func (export "tzlint_free") (param i32 i32))
)
"#;
    let error = CompiledPlugin::from_bytes(missing_lint.as_bytes())
        .err()
        .unwrap();
    match error {
        PluginHostError::MissingExport(name) => assert_eq!(name, EXPORT_LINT),
        other => panic!("expected MissingExport, got {other:?}"),
    }

    let mistyped_meta = r#"
(module
  (memory (export "memory") 1)
  (func (export "tzlint_abi_version") (result i32) i32.const 1)
  (func (export "tzlint_meta") (result i32) i32.const 0)
  (func (export "tzlint_alloc") (param i32) (result i32) i32.const 0)
  (func (export "tzlint_free") (param i32 i32))
  (func (export "tzlint_lint") (param i32 i32) (result i64) i64.const 0)
)
"#;
    let error = CompiledPlugin::from_bytes(mistyped_meta.as_bytes())
        .err()
        .unwrap();
    match error {
        PluginHostError::MissingExport(name) => assert_eq!(name, EXPORT_META),
        other => panic!("expected MissingExport, got {other:?}"),
    }

    let mistyped_version = r#"
(module
  (memory (export "memory") 1)
  (func (export "tzlint_abi_version") (result i64) i64.const 1)
  (func (export "tzlint_meta") (result i64) i64.const 0)
  (func (export "tzlint_alloc") (param i32) (result i32) i32.const 0)
  (func (export "tzlint_free") (param i32 i32))
  (func (export "tzlint_lint") (param i32 i32) (result i64) i64.const 0)
)
"#;
    let error = CompiledPlugin::from_bytes(mistyped_version.as_bytes())
        .err()
        .unwrap();
    match error {
        PluginHostError::MissingExport(name) => assert_eq!(name, EXPORT_ABI_VERSION),
        other => panic!("expected MissingExport, got {other:?}"),
    }
}

#[test]
fn wrong_abi_version_is_rejected() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.abi_version = 2;
    let error = compiled(&spec).err().unwrap();
    match error {
        PluginHostError::AbiVersionMismatch { expected, found } => {
            assert_eq!(expected, tzlint_abi::ABI_VERSION);
            assert_eq!(found, 2);
        }
        other => panic!("expected AbiVersionMismatch, got {other:?}"),
    }
}

#[test]
fn unknown_or_incompatible_interface_requirements_are_rejected() {
    let mut unknown = canonical_meta();
    unknown.rules.get_mut(0).unwrap().requires_interfaces = vec![InterfaceRequirement {
        name: String::from("future-interface"),
        major: 1,
        minor: 0,
    }];
    let error = compiled(&GuestSpec::new(&unknown, &canonical_response()))
        .err()
        .unwrap();
    match error {
        PluginHostError::IncompatibleInterface {
            name, major, minor, ..
        } => {
            assert_eq!(name, "future-interface");
            assert_eq!((major, minor), (1, 0));
        }
        other => panic!("expected IncompatibleInterface, got {other:?}"),
    }

    let mut wrong_major = canonical_meta();
    wrong_major.rules.get_mut(0).unwrap().requires_interfaces = vec![InterfaceRequirement {
        name: String::from(IFACE_MORPHOLOGY),
        major: MORPHOLOGY_MAJOR + 1,
        minor: 0,
    }];
    let error = compiled(&GuestSpec::new(&wrong_major, &canonical_response()))
        .err()
        .unwrap();
    match error {
        PluginHostError::IncompatibleInterface {
            name, major, minor, ..
        } => {
            assert_eq!(name, IFACE_MORPHOLOGY);
            assert_eq!((major, minor), (MORPHOLOGY_MAJOR + 1, 0));
        }
        other => panic!("expected IncompatibleInterface, got {other:?}"),
    }

    // A newer minor than the host supports is rejected with a distinct reason.
    for (name, major, minor) in [
        (IFACE_AST_CORE, AST_CORE_MAJOR, AST_CORE_MINOR + 1),
        (IFACE_MORPHOLOGY, MORPHOLOGY_MAJOR, MORPHOLOGY_MINOR + 1),
        (IFACE_RUN_CONFIG, RUN_CONFIG_MAJOR, 4),
    ] {
        let mut newer_minor = canonical_meta();
        let rule = newer_minor.rules.get_mut(0).unwrap();
        rule.requires_interfaces = vec![
            InterfaceRequirement {
                name: String::from(IFACE_AST_CORE),
                major: AST_CORE_MAJOR,
                minor: 0,
            },
            InterfaceRequirement {
                name: String::from(name),
                major,
                minor,
            },
        ];
        if name != IFACE_MORPHOLOGY {
            // Keep morphology scoped to a language so only the minor check triggers.
            rule.applicability = WireApplicability::Languages(vec![Lang::JA]);
        }
        let error = compiled(&GuestSpec::new(&newer_minor, &canonical_response()))
            .err()
            .unwrap();
        match error {
            PluginHostError::IncompatibleInterface {
                name: reported_name,
                major: reported_major,
                minor: reported_minor,
                reason,
            } => {
                assert_eq!(reported_name, name);
                assert_eq!((reported_major, reported_minor), (major, minor));
                assert_eq!(reason, "unsupported minor version");
            }
            other => panic!("expected IncompatibleInterface, got {other:?}"),
        }
    }

    // The exact supported major/minor pair is accepted.
    let mut at_minor = canonical_meta();
    at_minor.rules.get_mut(0).unwrap().requires_interfaces = vec![
        InterfaceRequirement {
            name: String::from(IFACE_AST_CORE),
            major: AST_CORE_MAJOR,
            minor: AST_CORE_MINOR,
        },
        InterfaceRequirement {
            name: String::from(IFACE_MORPHOLOGY),
            major: MORPHOLOGY_MAJOR,
            minor: MORPHOLOGY_MINOR,
        },
        InterfaceRequirement {
            name: String::from(IFACE_RUN_CONFIG),
            major: RUN_CONFIG_MAJOR,
            minor: 0,
        },
    ];
    assert!(compiled(&GuestSpec::new(&at_minor, &canonical_response())).is_ok());
}

#[test]
fn locale_interface_requirement_accepts_1_0_and_rejects_incompatible_versions() {
    let mut accepted = canonical_meta();
    accepted
        .rules
        .get_mut(0)
        .unwrap()
        .requires_interfaces
        .push(InterfaceRequirement {
            name: String::from(IFACE_LOCALE),
            major: LOCALE_MAJOR,
            minor: LOCALE_MINOR,
        });
    assert!(compiled(&GuestSpec::new(&accepted, &canonical_response())).is_ok());

    let mut wrong_major = canonical_meta();
    wrong_major.rules.get_mut(0).unwrap().requires_interfaces = vec![InterfaceRequirement {
        name: String::from(IFACE_LOCALE),
        major: 2,
        minor: 0,
    }];
    let error = compiled(&GuestSpec::new(&wrong_major, &canonical_response()))
        .err()
        .unwrap();
    match error {
        PluginHostError::IncompatibleInterface {
            name,
            major,
            minor,
            reason,
        } => {
            assert_eq!(name, IFACE_LOCALE);
            assert_eq!((major, minor), (2, 0));
            assert_eq!(reason, "unsupported major version");
        }
        other => panic!("expected IncompatibleInterface, got {other:?}"),
    }

    let mut wrong_minor = canonical_meta();
    wrong_minor.rules.get_mut(0).unwrap().requires_interfaces = vec![InterfaceRequirement {
        name: String::from(IFACE_LOCALE),
        major: LOCALE_MAJOR,
        minor: LOCALE_MINOR + 1,
    }];
    let error = compiled(&GuestSpec::new(&wrong_minor, &canonical_response()))
        .err()
        .unwrap();
    match error {
        PluginHostError::IncompatibleInterface {
            name,
            major,
            minor,
            reason,
        } => {
            assert_eq!(name, IFACE_LOCALE);
            assert_eq!((major, minor), (LOCALE_MAJOR, LOCALE_MINOR + 1));
            assert_eq!(reason, "unsupported minor version");
        }
        other => panic!("expected IncompatibleInterface, got {other:?}"),
    }
}

#[test]
fn corrupted_metadata_archive_is_a_boundary_error() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    let mut builder = InterfaceDirectoryBuilder::new();
    builder
        .add(IFACE_PLUGIN_META, PLUGIN_META_MAJOR, 0, &[0xFF; 16])
        .unwrap();
    spec.meta_bytes = builder.finish_aligned().unwrap().as_slice().to_vec();
    let error = compiled(&spec).err().unwrap();
    assert!(
        matches!(error, PluginHostError::Boundary(_)),
        "got {error:?}"
    );

    // A malformed outer TZLD directory is a directory error.
    let mut bad_dir = GuestSpec::new(&canonical_meta(), &canonical_response());
    bad_dir.meta_bytes = vec![0xFF; 16];
    let error = compiled(&bad_dir).err().unwrap();
    assert!(matches!(error, PluginHostError::Dir(_)), "got {error:?}");
}

#[test]
fn corrupted_response_archive_is_a_boundary_error() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    let mut builder = InterfaceDirectoryBuilder::new();
    builder
        .add(IFACE_LINT_RESPONSE, LINT_RESPONSE_MAJOR, 0, &[0xFF; 16])
        .unwrap();
    spec.response_bytes = builder.finish_aligned().unwrap().as_slice().to_vec();
    let plugin = compiled(&spec).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    assert!(
        matches!(error, PluginHostError::Boundary(_)),
        "got {error:?}"
    );
}

#[test]
fn plugin_reported_error_is_surfaced() {
    let response = LintResponseV1 {
        diagnostics: Vec::new(),
        error: Some(String::from("boom")),
    };
    let plugin = compiled(&GuestSpec::new(&canonical_meta(), &response)).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    match error {
        PluginHostError::PluginReportedError(message) => assert_eq!(message, "boom"),
        other => panic!("expected PluginReportedError, got {other:?}"),
    }
}

#[test]
fn guest_trap_in_lint_is_reported() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.lint = LintBehavior::Trap;
    let plugin = compiled(&spec).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    assert!(
        matches!(error, PluginHostError::GuestTrap(_)),
        "got {error:?}"
    );
}

#[test]
fn guest_alloc_failure_and_unaligned_alloc_are_rejected() {
    let mut null_alloc = GuestSpec::new(&canonical_meta(), &canonical_response());
    null_alloc.alloc = AllocBehavior::Return(0);
    let plugin = compiled(&null_alloc).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    match error {
        PluginHostError::GuestAllocFailed { requested } => assert!(requested > 0),
        other => panic!("expected GuestAllocFailed, got {other:?}"),
    }

    let mut unaligned = GuestSpec::new(&canonical_meta(), &canonical_response());
    unaligned.alloc = AllocBehavior::Return(HEAP_START + 1);
    let plugin = compiled(&unaligned).unwrap();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    match error {
        PluginHostError::InvalidGuestSlice {
            ptr,
            len,
            memory_len,
        } => {
            assert_eq!(ptr, HEAP_START + 1);
            assert!(len > 0);
            assert_eq!(memory_len, MEMORY_BYTES);
        }
        other => panic!("expected InvalidGuestSlice, got {other:?}"),
    }
}

#[test]
fn invalid_guest_response_slices_are_rejected() {
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();

    let mut out_of_bounds = GuestSpec::new(&canonical_meta(), &canonical_response());
    out_of_bounds.lint = LintBehavior::Packed {
        ptr: 0x0004_0000,
        len: 16,
    };
    let plugin = compiled(&out_of_bounds).unwrap();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    match error {
        PluginHostError::InvalidGuestSlice {
            ptr,
            len,
            memory_len,
        } => {
            assert_eq!(ptr, 0x0004_0000);
            assert_eq!(len, 16);
            assert_eq!(memory_len, MEMORY_BYTES);
        }
        other => panic!("expected InvalidGuestSlice, got {other:?}"),
    }

    let mut null_response = GuestSpec::new(&canonical_meta(), &canonical_response());
    null_response.lint = LintBehavior::Packed { ptr: 0, len: 0 };
    let plugin = compiled(&null_response).unwrap();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    assert!(
        matches!(error, PluginHostError::InvalidGuestSlice { .. }),
        "got {error:?}"
    );
}

#[test]
fn oversized_response_and_metadata_payloads_are_rejected() {
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let oversized_response = u32::try_from(MAX_RESPONSE_BYTES + 1).unwrap();
    let mut response_spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    response_spec.lint = LintBehavior::Packed {
        ptr: RESPONSE_PTR,
        len: oversized_response,
    };
    let plugin = compiled(&response_spec).unwrap();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    match error {
        PluginHostError::PayloadTooLarge { kind, len, max } => {
            assert_eq!(kind, "response");
            assert_eq!(len, MAX_RESPONSE_BYTES + 1);
            assert_eq!(max, MAX_RESPONSE_BYTES);
        }
        other => panic!("expected PayloadTooLarge, got {other:?}"),
    }

    let oversized_meta = u32::try_from(MAX_META_BYTES + 1).unwrap();
    let mut meta_spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    meta_spec.meta_bytes = Vec::new();
    meta_spec.meta_packed = Some(pack_ptr_len(META_PTR, oversized_meta));
    let error = compiled(&meta_spec).err().unwrap();
    match error {
        PluginHostError::PayloadTooLarge { kind, len, max } => {
            assert_eq!(kind, "metadata");
            assert_eq!(len, MAX_META_BYTES + 1);
            assert_eq!(max, MAX_META_BYTES);
        }
        other => panic!("expected PayloadTooLarge, got {other:?}"),
    }
}

#[test]
fn sandbox_limits_default_matches_contract() {
    assert_eq!(
        SandboxLimits::default(),
        SandboxLimits {
            max_fuel: DEFAULT_MAX_FUEL,
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
            max_table_elements: DEFAULT_MAX_TABLE_ELEMENTS,
            timeout: Some(DEFAULT_TIMEOUT),
            max_meta_bytes: MAX_META_BYTES,
            max_response_bytes: MAX_RESPONSE_BYTES,
        }
    );
    let plugin = compiled(&GuestSpec::new(&canonical_meta(), &canonical_response())).unwrap();
    assert_eq!(plugin.limits(), SandboxLimits::default());
}

#[test]
fn fuel_exhaustion_in_lint_is_reported() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.lint = LintBehavior::InfiniteLoop;
    let limits = SandboxLimits {
        max_fuel: 10_000,
        timeout: None,
        ..SandboxLimits::default()
    };
    let wat = build_wat(&spec);
    let plugin = CompiledPlugin::from_bytes_with_limits(wat.as_bytes(), limits).unwrap();
    assert_eq!(plugin.limits().max_fuel, 10_000);
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    match error {
        PluginHostError::FuelExhausted { limit } => assert_eq!(limit, 10_000),
        other => panic!("expected FuelExhausted, got {other:?}"),
    }
}

#[test]
fn fuel_exhaustion_during_metadata_load_is_reported() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.meta_infinite_loop = true;
    let limits = SandboxLimits {
        max_fuel: 10_000,
        timeout: None,
        ..SandboxLimits::default()
    };
    let wat = build_wat(&spec);
    let error = CompiledPlugin::from_bytes_with_limits(wat.as_bytes(), limits)
        .err()
        .unwrap();
    match error {
        PluginHostError::FuelExhausted { limit } => assert_eq!(limit, 10_000),
        other => panic!("expected FuelExhausted, got {other:?}"),
    }
}

#[test]
fn epoch_timeout_interrupts_infinite_lint_loop() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.lint = LintBehavior::InfiniteLoop;
    let timeout = Duration::from_millis(50);
    let limits = SandboxLimits {
        max_fuel: u64::MAX,
        timeout: Some(timeout),
        ..SandboxLimits::default()
    };
    let wat = build_wat(&spec);
    let plugin = CompiledPlugin::from_bytes_with_limits(wat.as_bytes(), limits).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let started = Instant::now();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    let elapsed = started.elapsed();
    match error {
        PluginHostError::Timeout { timeout: reported } => assert_eq!(reported, timeout),
        other => panic!("expected Timeout, got {other:?}"),
    }
    assert!(
        elapsed >= Duration::from_millis(30),
        "timeout fired too early: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "timeout took too long: {elapsed:?}"
    );
}

#[test]
fn initial_memory_limit_is_enforced() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.memory_pages = 32;
    let limits = SandboxLimits {
        max_memory_bytes: 64 * 1024,
        timeout: None,
        ..SandboxLimits::default()
    };
    let wat = build_wat(&spec);
    let error = CompiledPlugin::from_bytes_with_limits(wat.as_bytes(), limits)
        .err()
        .unwrap();
    match error {
        PluginHostError::MemoryLimitExceeded { limit } => assert_eq!(limit, 64 * 1024),
        other => panic!("expected MemoryLimitExceeded, got {other:?}"),
    }
}

#[test]
fn dynamic_memory_grow_is_capped() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.memory_pages = 1;
    spec.lint = LintBehavior::GrowBeforeReturn { pages: 100 };
    let limits = SandboxLimits {
        max_memory_bytes: 128 * 1024,
        timeout: None,
        ..SandboxLimits::default()
    };
    let wat = build_wat(&spec);
    let plugin = CompiledPlugin::from_bytes_with_limits(wat.as_bytes(), limits).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    assert!(
        matches!(error, PluginHostError::GuestTrap(_)),
        "expected capped memory.grow to trap via the guest's check, got {error:?}"
    );
}

fn wasi_import_wat(function: &str, signature: &str) -> String {
    format!(
        "(module\n\
         \x20 (import \"wasi_snapshot_preview1\" \"{function}\" {signature})\n\
         \x20 (memory (export \"memory\") 1)\n\
         \x20 (func (export \"tzlint_abi_version\") (result i32) i32.const 1)\n\
         \x20 (func (export \"tzlint_meta\") (result i64) i64.const 0)\n\
         \x20 (func (export \"tzlint_alloc\") (param i32) (result i32) i32.const 0)\n\
         \x20 (func (export \"tzlint_free\") (param i32 i32))\n\
         \x20 (func (export \"tzlint_lint\") (param i32 i32) (result i64) i64.const 0)\n\
         )\n"
    )
}

#[test]
fn wasi_imports_are_rejected_by_empty_linker() {
    let imports = [
        (
            "path_open",
            "(func (param i32 i32 i32 i32 i32 i64 i32 i32) (result i32))",
        ),
        ("environ_get", "(func (param i32 i32) (result i32))"),
        ("fd_write", "(func (param i32 i32 i32 i32) (result i32))"),
    ];
    for (function, signature) in imports {
        let wat = wasi_import_wat(function, signature);
        let error = CompiledPlugin::from_bytes(wat.as_bytes()).err().unwrap();
        assert!(
            matches!(error, PluginHostError::Instantiate(_)),
            "expected Instantiate for WASI import {function}, got {error:?}"
        );
    }
}

#[test]
fn deterministic_state_reset_across_repeated_calls() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.expected_entries = Some(2);
    spec.stateful_global = true;
    let wat = build_wat(&spec);
    let plugin = CompiledPlugin::from_bytes(wat.as_bytes()).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();

    for call in 0..10 {
        let diagnostics = plugin
            .lint(ast_archive.as_slice(), None, &active_rules_foo())
            .unwrap();
        assert_eq!(diagnostics, expected_diagnostics(), "plugin call {call}");
    }

    let mut worker = plugin.new_worker();
    for call in 0..10 {
        let diagnostics = worker
            .lint(ast_archive.as_slice(), None, &active_rules_foo())
            .unwrap();
        assert_eq!(diagnostics, expected_diagnostics(), "worker call {call}");
    }
}

#[test]
fn fault_recovery_after_guest_trap_and_fuel_exhaustion() {
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let morphology_archive = empty_morphology_archive();

    let mut trap_spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    trap_spec.stateful_global = true;
    trap_spec.option_fault = Some(OptionFault::Trap);
    let trap_wat = build_wat(&trap_spec);
    let trap_plugin = CompiledPlugin::from_bytes(trap_wat.as_bytes()).unwrap();
    let trap_error = trap_plugin
        .lint(
            ast_archive.as_slice(),
            Some(morphology_archive.as_slice()),
            &active_rules_foo(),
        )
        .err()
        .unwrap();
    assert!(
        matches!(trap_error, PluginHostError::GuestTrap(_)),
        "got {trap_error:?}"
    );
    let recovered = trap_plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .unwrap();
    assert_eq!(recovered, expected_diagnostics());

    let mut fuel_spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    fuel_spec.stateful_global = true;
    fuel_spec.option_fault = Some(OptionFault::InfiniteLoop);
    let fuel_wat = build_wat(&fuel_spec);
    let limits = SandboxLimits {
        max_fuel: 1_000_000,
        timeout: None,
        ..SandboxLimits::default()
    };
    let fuel_plugin = CompiledPlugin::from_bytes_with_limits(fuel_wat.as_bytes(), limits).unwrap();
    let mut worker = fuel_plugin.new_worker();
    let fuel_error = worker
        .lint(
            ast_archive.as_slice(),
            Some(morphology_archive.as_slice()),
            &active_rules_foo(),
        )
        .err()
        .unwrap();
    match fuel_error {
        PluginHostError::FuelExhausted { limit } => assert_eq!(limit, 1_000_000),
        other => panic!("expected FuelExhausted, got {other:?}"),
    }
    let recovered = worker
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .unwrap();
    assert_eq!(recovered, expected_diagnostics());

    let repeat_error = worker
        .lint(
            ast_archive.as_slice(),
            Some(morphology_archive.as_slice()),
            &active_rules_foo(),
        )
        .err()
        .unwrap();
    assert!(
        matches!(repeat_error, PluginHostError::FuelExhausted { .. }),
        "got {repeat_error:?}"
    );
    let recovered_again = worker
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .unwrap();
    assert_eq!(recovered_again, expected_diagnostics());
}

#[test]
fn compiled_plugin_is_send_sync_and_reused_concurrently() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<CompiledPlugin>();
    assert_send_sync::<PluginWorker>();

    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.expected_entries = Some(2);
    spec.stateful_global = true;
    let wat = build_wat(&spec);
    let plugin = Arc::new(CompiledPlugin::from_bytes(wat.as_bytes()).unwrap());
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let ast_bytes: Arc<Vec<u8>> = Arc::new(ast_archive.as_slice().to_vec());

    let mut handles = Vec::new();
    for _ in 0..4 {
        let plugin = Arc::clone(&plugin);
        let ast_bytes = Arc::clone(&ast_bytes);
        handles.push(std::thread::spawn(move || {
            let mut worker = PluginWorker::new(Arc::clone(&plugin));
            let mut outputs = Vec::new();
            for _ in 0..10 {
                outputs.push(
                    worker
                        .lint(ast_bytes.as_slice(), None, &active_rules_foo())
                        .unwrap(),
                );
            }
            outputs
        }));
    }

    let mut total = 0;
    for handle in handles {
        let outputs = handle.join().unwrap();
        for diagnostics in outputs {
            assert_eq!(diagnostics, expected_diagnostics());
            total += 1;
        }
    }
    assert_eq!(total, 40);
}

#[test]
fn pooling_and_on_demand_modes_have_identical_behavior() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.expected_entries = Some(2);
    spec.stateful_global = true;
    let wat = build_wat(&spec);
    let limits = SandboxLimits::default();

    let default_plugin = CompiledPlugin::from_bytes(wat.as_bytes()).unwrap();
    assert_eq!(default_plugin.allocator_mode(), AllocatorMode::Pooling);

    let pooling =
        CompiledPlugin::from_bytes_with_config(wat.as_bytes(), limits, AllocatorMode::Pooling)
            .unwrap();
    let on_demand =
        CompiledPlugin::from_bytes_with_config(wat.as_bytes(), limits, AllocatorMode::OnDemand)
            .unwrap();
    assert_eq!(pooling.allocator_mode(), AllocatorMode::Pooling);
    assert_eq!(on_demand.allocator_mode(), AllocatorMode::OnDemand);
    assert_eq!(pooling.limits(), on_demand.limits());
    assert_eq!(pooling.metadata(), on_demand.metadata());

    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let pooling_diagnostics = pooling
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .unwrap();
    let on_demand_diagnostics = on_demand
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .unwrap();
    assert_eq!(pooling_diagnostics, expected_diagnostics());
    assert_eq!(pooling_diagnostics, on_demand_diagnostics);
}

#[test]
fn morphology_requires_explicit_language_applicability() {
    let mut universal = canonical_meta();
    universal.rules.get_mut(0).unwrap().applicability = WireApplicability::Universal;
    let error = compiled(&GuestSpec::new(&universal, &canonical_response()))
        .err()
        .unwrap();
    match error {
        PluginHostError::IncompatibleInterface {
            name,
            major,
            minor,
            reason,
        } => {
            assert_eq!(name, IFACE_MORPHOLOGY);
            assert_eq!((major, minor), (MORPHOLOGY_MAJOR, 0));
            assert!(
                reason.contains("language"),
                "reason should mention language applicability: {reason}"
            );
        }
        other => panic!("expected IncompatibleInterface, got {other:?}"),
    }

    let mut empty_languages = canonical_meta();
    empty_languages.rules.get_mut(0).unwrap().applicability =
        WireApplicability::Languages(Vec::new());
    let error = compiled(&GuestSpec::new(&empty_languages, &canonical_response()))
        .err()
        .unwrap();
    assert!(
        matches!(error, PluginHostError::IncompatibleInterface { .. }),
        "got {error:?}"
    );
}

#[test]
fn invalid_diagnostic_rule_id_is_rejected() {
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();

    let mut spoofed = canonical_response();
    spoofed.diagnostics[0].rule_id = String::from("acme/spoofed");
    let plugin = compiled(&GuestSpec::new(&canonical_meta(), &spoofed)).unwrap();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    assert!(
        matches!(error, PluginHostError::InvalidDiagnostic(_)),
        "got {error:?}"
    );

    let mut empty = canonical_response();
    empty.diagnostics[0].rule_id = String::new();
    let plugin = compiled(&GuestSpec::new(&canonical_meta(), &empty)).unwrap();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    assert!(
        matches!(error, PluginHostError::InvalidDiagnostic(_)),
        "got {error:?}"
    );
}

fn single_diagnostic(span: Span, fixes: Vec<WireFix>) -> WireDiagnostic {
    WireDiagnostic {
        rule_id: String::from("acme/no-foo"),
        severity: WireSeverity::Warning,
        span,
        message: String::from("bad"),
        fixes,
    }
}

fn response_with(diagnostic: WireDiagnostic) -> LintResponseV1 {
    LintResponseV1 {
        diagnostics: vec![diagnostic],
        error: None,
    }
}

#[test]
fn invalid_diagnostic_and_fix_spans_are_rejected() {
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let cases = [
        single_diagnostic(Span::new(5, 2), Vec::new()),
        single_diagnostic(Span::new(0, 100), Vec::new()),
        single_diagnostic(
            Span::new(2, 5),
            vec![WireFix {
                span: Span::new(3, 99),
                replacement: String::from("x"),
            }],
        ),
        single_diagnostic(
            Span::new(2, 5),
            vec![WireFix {
                span: Span::new(4, 1),
                replacement: String::from("x"),
            }],
        ),
    ];
    for diagnostic in cases {
        let response = response_with(diagnostic);
        let plugin = compiled(&GuestSpec::new(&canonical_meta(), &response)).unwrap();
        let error = plugin
            .lint(ast_archive.as_slice(), None, &active_rules_foo())
            .err()
            .unwrap();
        assert!(
            matches!(error, PluginHostError::InvalidDiagnostic(_)),
            "got {error:?}"
        );
    }

    let utf8_archive = tzlint_ast::to_archive(&sample_ast_with_text("あいう")).unwrap();
    let mid_char_cases = [
        single_diagnostic(Span::new(0, 2), Vec::new()),
        single_diagnostic(
            Span::new(0, 3),
            vec![WireFix {
                span: Span::new(1, 3),
                replacement: String::from("x"),
            }],
        ),
    ];
    for diagnostic in mid_char_cases {
        let response = response_with(diagnostic);
        let plugin = compiled(&GuestSpec::new(&canonical_meta(), &response)).unwrap();
        let error = plugin
            .lint(utf8_archive.as_slice(), None, &active_rules_foo())
            .err()
            .unwrap();
        assert!(
            matches!(error, PluginHostError::InvalidDiagnostic(_)),
            "got {error:?}"
        );
    }
}

#[test]
fn pooling_semaphore_serializes_concurrency_beyond_pool_slots() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.expected_entries = Some(2);
    spec.stateful_global = true;
    let wat = build_wat(&spec);
    let plugin = Arc::new(
        CompiledPlugin::from_bytes_with_pool_config(
            wat.as_bytes(),
            SandboxLimits::default(),
            AllocatorMode::Pooling,
            PoolConfig { max_instances: 2 },
        )
        .unwrap(),
    );
    assert_eq!(plugin.pool_config().max_instances, 2);

    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let ast_bytes: Arc<Vec<u8>> = Arc::new(ast_archive.as_slice().to_vec());
    let mut handles = Vec::new();
    for _ in 0..8 {
        let plugin = Arc::clone(&plugin);
        let ast_bytes = Arc::clone(&ast_bytes);
        handles.push(std::thread::spawn(move || {
            for _ in 0..5 {
                let diagnostics = plugin
                    .lint(ast_bytes.as_slice(), None, &active_rules_foo())
                    .unwrap();
                assert_eq!(diagnostics, expected_diagnostics());
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
}

#[test]
fn shared_epoch_ticker_isolates_timed_out_call_from_healthy_calls() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.option_fault = Some(OptionFault::InfiniteLoop);
    spec.lint = LintBehavior::Spin {
        iterations: 400_000,
    };
    let timeout = Duration::from_millis(80);
    let limits = SandboxLimits {
        max_fuel: u64::MAX,
        timeout: Some(timeout),
        ..SandboxLimits::default()
    };
    let wat = build_wat(&spec);
    let plugin = Arc::new(CompiledPlugin::from_bytes_with_limits(wat.as_bytes(), limits).unwrap());
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let ast_bytes: Arc<Vec<u8>> = Arc::new(ast_archive.as_slice().to_vec());
    let morphology_archive = Arc::new(empty_morphology_archive().as_slice().to_vec());
    let infinite_done = Arc::new(AtomicBool::new(false));

    let infinite_plugin = Arc::clone(&plugin);
    let infinite_ast = Arc::clone(&ast_bytes);
    let infinite_morphology = Arc::clone(&morphology_archive);
    let infinite_done_flag = Arc::clone(&infinite_done);
    let infinite_handle = std::thread::spawn(move || {
        let result = infinite_plugin.lint(
            infinite_ast.as_slice(),
            Some(infinite_morphology.as_slice()),
            &active_rules_foo(),
        );
        infinite_done_flag.store(true, Ordering::SeqCst);
        result
    });

    let mut healthy_handles = Vec::new();
    for delay_ms in [30u64, 60, 70, 75] {
        let plugin = Arc::clone(&plugin);
        let ast = Arc::clone(&ast_bytes);
        let done = Arc::clone(&infinite_done);
        healthy_handles.push(std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(delay_ms));
            let mut completed = 0usize;
            while !done.load(Ordering::SeqCst) || completed < 3 {
                let diagnostics = plugin
                    .lint(ast.as_slice(), None, &active_rules_foo())
                    .expect("healthy concurrent lint must not be interrupted");
                assert_eq!(diagnostics, expected_diagnostics());
                completed += 1;
            }
        }));
    }

    let infinite_result = infinite_handle.join().unwrap();
    match infinite_result {
        Err(PluginHostError::Timeout { timeout: reported }) => assert_eq!(reported, timeout),
        other => panic!("expected infinite call to time out, got {other:?}"),
    }
    for handle in healthy_handles {
        handle.join().unwrap();
    }
}

#[test]
fn sequential_timed_calls_reuse_shared_ticker_and_leave_no_thread() {
    let limits = SandboxLimits {
        timeout: Some(Duration::from_millis(100)),
        ..SandboxLimits::default()
    };
    let spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    let wat = build_wat(&spec);
    let plugin = CompiledPlugin::from_bytes_with_limits(wat.as_bytes(), limits).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    for _ in 0..10 {
        let diagnostics = plugin
            .lint(ast_archive.as_slice(), None, &active_rules_foo())
            .unwrap();
        assert_eq!(diagnostics, expected_diagnostics());
    }
    let state = plugin.inner.epoch_ticker.state.lock().unwrap();
    assert_eq!(state.active, 0);
    assert!(state.handle.is_none());
}

#[test]
fn metadata_rejects_invalid_rule_ids_and_empty_or_duplicate_packs() {
    let mut control = canonical_meta();
    control.rules.get_mut(0).unwrap().rule_id = String::from("acme/bad\x1b[31m");
    match compiled(&GuestSpec::new(&control, &canonical_response())).err() {
        Some(PluginHostError::InvalidMetadata(message)) => {
            assert!(message.contains("control characters"), "{message}");
        }
        other => panic!("expected InvalidMetadata, got {other:?}"),
    }

    let mut empty_id = canonical_meta();
    empty_id.rules.get_mut(0).unwrap().rule_id = String::from("   ");
    assert!(matches!(
        compiled(&GuestSpec::new(&empty_id, &canonical_response())).err(),
        Some(PluginHostError::InvalidMetadata(_))
    ));

    let empty_pack = PluginMetaV1 {
        plugin_version: String::from("1.0.0"),
        rules: Vec::new(),
    };
    assert!(matches!(
        compiled(&GuestSpec::new(&empty_pack, &canonical_response())).err(),
        Some(PluginHostError::InvalidMetadata(_))
    ));

    let mut duplicate = canonical_meta();
    duplicate.rules.push(canonical_rule());
    match compiled(&GuestSpec::new(&duplicate, &canonical_response())).err() {
        Some(PluginHostError::InvalidMetadata(message)) => {
            assert!(message.contains("duplicate"), "{message}");
        }
        other => panic!("expected InvalidMetadata, got {other:?}"),
    }
}

#[test]
fn multi_rule_pack_metadata_accepts_mixed_universal_and_morphology_rules() {
    let mut meta = canonical_meta();
    meta.rules.insert(
        0,
        WireRuleMeta {
            rule_id: String::from("acme/universal"),
            description: String::from("Universal"),
            default_severity: WireSeverity::Info,
            default_enabled: false,
            requires_interfaces: vec![InterfaceRequirement {
                name: String::from(IFACE_AST_CORE),
                major: AST_CORE_MAJOR,
                minor: AST_CORE_MINOR,
            }],
            node_kinds: vec![NodeKind::TEXT],
            applicability: WireApplicability::Universal,
        },
    );
    let plugin = compiled(&GuestSpec::new(&meta, &canonical_response())).unwrap();
    let metadata = plugin.metadata();
    assert_eq!(metadata.plugin_version, "1.2.3");
    assert_eq!(metadata.rules.len(), 2);
    let universal = metadata.rule("acme/universal").unwrap();
    assert!(!universal.default_enabled);
    assert!(!universal.needs_morphology());
    assert_eq!(universal.applicability, Applicability::Neutral);
    let scoped = metadata.rule("acme/no-foo").unwrap();
    assert!(scoped.default_enabled);
    assert!(scoped.needs_morphology());
    assert_eq!(
        scoped.applicability,
        Applicability::Languages(vec![Lang::JA])
    );
}

#[test]
fn disabled_in_pack_rule_diagnostic_is_rejected() {
    let mut meta = canonical_meta();
    meta.rules.push(WireRuleMeta {
        rule_id: String::from("acme/disabled"),
        description: String::from("Disabled"),
        default_severity: WireSeverity::Warning,
        default_enabled: false,
        requires_interfaces: vec![InterfaceRequirement {
            name: String::from(IFACE_AST_CORE),
            major: AST_CORE_MAJOR,
            minor: AST_CORE_MINOR,
        }],
        node_kinds: vec![NodeKind::TEXT],
        applicability: WireApplicability::Universal,
    });
    let mut response = canonical_response();
    response.diagnostics.get_mut(0).unwrap().rule_id = String::from("acme/disabled");
    let plugin = compiled(&GuestSpec::new(&meta, &response)).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    assert!(
        matches!(error, PluginHostError::InvalidDiagnostic(_)),
        "got {error:?}"
    );
}

#[test]
fn forward_compatible_extra_directory_entries_are_ignored() {
    let meta = canonical_meta();
    let response = canonical_response();
    let mut builder = InterfaceDirectoryBuilder::new();
    builder
        .add(
            IFACE_PLUGIN_META,
            PLUGIN_META_MAJOR,
            0,
            tzlint_abi::to_archive_meta(&meta).unwrap().as_slice(),
        )
        .unwrap()
        .add("future-meta", 9, 9, b"future-meta-payload")
        .unwrap();
    let meta_dir = builder.finish_aligned().unwrap();

    let mut builder = InterfaceDirectoryBuilder::new();
    builder
        .add(
            IFACE_LINT_RESPONSE,
            LINT_RESPONSE_MAJOR,
            0,
            tzlint_abi::to_archive_response(&response)
                .unwrap()
                .as_slice(),
        )
        .unwrap()
        .add("future-resp", 9, 9, b"future-resp-payload")
        .unwrap();
    let response_dir = builder.finish_aligned().unwrap();

    let mut spec = GuestSpec::new(&meta, &response);
    spec.meta_bytes = meta_dir.as_slice().to_vec();
    spec.response_bytes = response_dir.as_slice().to_vec();
    let plugin = compiled(&spec).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let diagnostics = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .unwrap();
    assert_eq!(diagnostics, expected_diagnostics());
}

#[test]
fn host_morphology_gate_omits_morphology_for_non_morphology_active_rules() {
    let mut meta = canonical_meta();
    let rule = meta.rules.get_mut(0).unwrap();
    rule.requires_interfaces = vec![InterfaceRequirement {
        name: String::from(IFACE_AST_CORE),
        major: AST_CORE_MAJOR,
        minor: AST_CORE_MINOR,
    }];
    rule.applicability = WireApplicability::Universal;
    let mut spec = GuestSpec::new(&meta, &canonical_response());
    // Must be exactly ast-core + run-config: no morphology interface even though a
    // morphology archive is passed and the guest would trap on a third entry.
    spec.expected_entries = Some(2);
    let plugin = compiled(&spec).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let morphology_archive = empty_morphology_archive();
    let diagnostics = plugin
        .lint(
            ast_archive.as_slice(),
            Some(morphology_archive.as_slice()),
            &active_rules_foo(),
        )
        .unwrap();
    assert_eq!(diagnostics, expected_diagnostics());
}

#[test]
fn empty_active_rules_and_unknown_active_rules_short_circuit() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.lint = LintBehavior::Trap;
    let plugin = compiled(&spec).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    // Empty active rules never instantiate the guest, so the trap never fires.
    let diagnostics = plugin.lint(ast_archive.as_slice(), None, &[]).unwrap();
    assert!(diagnostics.is_empty());

    // An active rule id not present in the pack fails before calling the guest as well.
    let unknown = vec![ActiveRuleConfig {
        rule_id: String::from("acme/unknown"),
        severity: WireSeverity::Error,
        options_json: None,
    }];
    let error = plugin
        .lint(ast_archive.as_slice(), None, &unknown)
        .err()
        .unwrap();
    assert!(
        matches!(error, PluginHostError::InvalidDiagnostic(_)),
        "got {error:?}"
    );
}

#[test]
fn active_rule_severity_overrides_guest_diagnostic_severity() {
    let plugin = compiled(&GuestSpec::new(&canonical_meta(), &canonical_response())).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let active = vec![ActiveRuleConfig {
        rule_id: String::from("acme/no-foo"),
        severity: WireSeverity::Error,
        options_json: None,
    }];
    let diagnostics = plugin.lint(ast_archive.as_slice(), None, &active).unwrap();
    assert_eq!(diagnostics.len(), 4);
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| diagnostic.severity == Severity::Error)
    );
}

#[test]
fn duplicate_active_rules_are_rejected_before_guest_call() {
    let mut spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    spec.lint = LintBehavior::Trap;
    let plugin = compiled(&spec).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let duplicate = vec![
        ActiveRuleConfig {
            rule_id: String::from("acme/no-foo"),
            severity: WireSeverity::Warning,
            options_json: None,
        },
        ActiveRuleConfig {
            rule_id: String::from("acme/no-foo"),
            severity: WireSeverity::Error,
            options_json: None,
        },
    ];
    let error = plugin
        .lint(ast_archive.as_slice(), None, &duplicate)
        .err()
        .unwrap();
    assert!(
        matches!(error, PluginHostError::InvalidDiagnostic(ref msg) if msg.contains("duplicate")),
        "got {error:?}"
    );
}

#[test]
fn fuel_exhaustion_in_tzlint_free_is_propagated() {
    let spec = GuestSpec::new(&canonical_meta(), &canonical_response());
    let wat_meta = build_wat(&spec).replace(
        "(func (export \"tzlint_free\") (param i32 i32))",
        "(func (export \"tzlint_free\") (param i32 i32) (loop $spin (br $spin)))",
    );
    let limits = SandboxLimits {
        max_fuel: 50_000,
        ..SandboxLimits::default()
    };
    let error = CompiledPlugin::from_bytes_with_limits(wat_meta.as_bytes(), limits)
        .err()
        .unwrap();
    assert!(
        matches!(error, PluginHostError::FuelExhausted { .. }),
        "expected FuelExhausted from tzlint_free during metadata load, got {error:?}"
    );

    // Also verify `tzlint_free` spinning only during `lint` (after returning a valid response
    // buffer at RESPONSE_PTR) propagates `FuelExhausted` instead of succeeding.
    let wat_lint = build_wat(&spec).replace(
        "(func (export \"tzlint_free\") (param i32 i32))",
        &format!(
            "(func (export \"tzlint_free\") (param $ptr i32) (param $len i32) (if (i32.eq (local.get $ptr) (i32.const {RESPONSE_PTR})) (then (loop $spin (br $spin)))))"
        ),
    );
    let plugin = CompiledPlugin::from_bytes_with_limits(wat_lint.as_bytes(), limits).unwrap();
    let ast_archive = tzlint_ast::to_archive(&sample_ast()).unwrap();
    let lint_error = plugin
        .lint(ast_archive.as_slice(), None, &active_rules_foo())
        .err()
        .unwrap();
    assert!(
        matches!(lint_error, PluginHostError::FuelExhausted { .. }),
        "expected FuelExhausted from tzlint_free during lint, got {lint_error:?}"
    );
}
