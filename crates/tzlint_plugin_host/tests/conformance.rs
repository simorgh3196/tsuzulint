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
    ABI_VERSION, AST_CORE_MAJOR, AST_CORE_MINOR, ActiveRuleConfig, AlignedVec, IFACE_AST_CORE,
    IFACE_LINT_RESPONSE, IFACE_RUN_CONFIG, InterfaceDirView, InterfaceDirectoryBuilder,
    InterfaceRequirement, LINT_RESPONSE_MAJOR, PluginMetaV1, RUN_CONFIG_MAJOR, RunConfigV1,
    WireApplicability, WireRuleMeta, WireSeverity, encode_meta_directory, pack_ptr_len,
    to_archive_run_config, unpack_ptr_len,
};
use tzlint_ast::{NodeKind, Span};
use tzlint_core::{
    PluginRule, PluginRuleConfig, ProcessorConfig, RegionRules, Registry, apply_fixes, fix,
    lint_document, parse,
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
const TRIPLE_BANG_RULE_ID: &str = "conformance/no-triple-bang";
const TRIPLE_BANG_DESCRIPTION: &str = "Reports `!!!` occurrences with a `!` replacement.";
const TRIPLE_BANG_MESSAGE: &str = "triple exclamation mark `!!!`; use `!`";
const TRIPLE_BANG_PATTERN: &str = "!!!";
const TRIPLE_BANG_REPLACEMENT: &str = "!";

/// Canonical Markdown document for metadata, diagnostics, and golden wire vectors.
const DOCUMENT: &str = "# Heading\n\nFirst FIXME and second FIXME.\n";

/// Multi-byte UTF-8 document for native-vs-plugin dispatch parity.
const PARITY_DOCUMENT: &str = "# 見出し\n\n日本語の FIXME と二つ目の FIXME です。\n";
const PARITY_FIXED: &str = "# 見出し\n\n日本語の FIXED と二つ目の FIXED です。\n";
const MULTI_RULE_PARITY_DOCUMENT: &str =
    "# 見出し\n\n日本語の FIXME と !!! と二つ目の FIXME です。\n";
const MULTI_RULE_PARITY_FIXED: &str = "# 見出し\n\n日本語の FIXED と ! と二つ目の FIXED です。\n";

const FORBIDDEN: &str = "FIXME";
const REPLACEMENT: &str = "FIXED";

fn archived_document(source: &str) -> AlignedVec {
    let ast = parse(source).expect("fixture Markdown must parse");
    tzlint_ast::to_archive(&ast).expect("fixture AST must archive")
}

fn forbidden_word_config(options_json: Option<&str>) -> ActiveRuleConfig {
    ActiveRuleConfig {
        rule_id: String::from(RULE_ID),
        severity: WireSeverity::Warning,
        options_json: options_json.map(String::from),
    }
}

fn active_forbidden_word() -> Vec<ActiveRuleConfig> {
    vec![forbidden_word_config(None)]
}

fn triple_bang_config() -> ActiveRuleConfig {
    ActiveRuleConfig {
        rule_id: String::from(TRIPLE_BANG_RULE_ID),
        severity: WireSeverity::Warning,
        options_json: None,
    }
}

fn ast_only_request(source: &str) -> AlignedVec {
    let archive = archived_document(source);
    let mut builder = InterfaceDirectoryBuilder::new();
    builder
        .add(
            IFACE_AST_CORE,
            AST_CORE_MAJOR,
            AST_CORE_MINOR,
            archive.as_slice(),
        )
        .expect("ast-core interface must be addable");
    builder
        .finish_aligned()
        .expect("ast-only request directory must build")
}

fn canonical_request(source: &str) -> AlignedVec {
    let archive = archived_document(source);
    let config = RunConfigV1 {
        active_rules: active_forbidden_word(),
    };
    let config_bytes = to_archive_run_config(&config).expect("run config must archive");
    let mut builder = InterfaceDirectoryBuilder::new();
    builder
        .add(
            IFACE_AST_CORE,
            AST_CORE_MAJOR,
            AST_CORE_MINOR,
            archive.as_slice(),
        )
        .expect("ast-core interface must be addable");
    builder
        .add(
            IFACE_RUN_CONFIG,
            RUN_CONFIG_MAJOR,
            0,
            config_bytes.as_slice(),
        )
        .expect("run-config interface must be addable");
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

struct NativeNoTripleBang {
    meta: RuleMeta,
}

impl NativeNoTripleBang {
    fn new() -> Self {
        Self {
            meta: RuleMeta::new(TRIPLE_BANG_RULE_ID, Severity::Warning, vec![NodeKind::TEXT]),
        }
    }
}

impl Rule for NativeNoTripleBang {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let node_span = node.span();
        for (offset, matched) in node.text().match_indices(TRIPLE_BANG_PATTERN) {
            let start = node_span.start + u32::try_from(offset).unwrap();
            let end = start + u32::try_from(matched.len()).unwrap();
            let span = Span::new(start, end);
            cx.report_with_fixes(
                span,
                TRIPLE_BANG_MESSAGE,
                [Fix::replace(span, TRIPLE_BANG_REPLACEMENT)],
            );
        }
    }
}

struct ConformancePluginRule {
    plugin: CompiledPlugin,
    metas: Vec<RuleMeta>,
    active_rules: Vec<ActiveRuleConfig>,
}

impl ConformancePluginRule {
    fn new(plugin: &CompiledPlugin) -> Self {
        Self::with_active(plugin, active_forbidden_word())
    }

    fn with_active(plugin: &CompiledPlugin, active_rules: Vec<ActiveRuleConfig>) -> Self {
        let metadata = plugin.metadata();
        let metas = active_rules
            .iter()
            .map(|config| {
                metadata
                    .rule(&config.rule_id)
                    .expect("conformance pack must declare every active rule")
                    .to_rule_meta()
            })
            .collect();
        Self {
            plugin: plugin.clone(),
            metas,
            active_rules,
        }
    }
}

impl PluginRule for ConformancePluginRule {
    fn metas(&self) -> &[RuleMeta] {
        &self.metas
    }

    fn lint_archive(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
    ) -> Result<Vec<Diagnostic>, String> {
        self.plugin
            .lint(ast_archive, morphology_archive, &self.active_rules)
            .map_err(|error| error.to_string())
    }

    fn lint_archive_with_config(
        &self,
        ast_archive: &[u8],
        morphology_archive: Option<&[u8]>,
        active: &[PluginRuleConfig],
    ) -> Result<Vec<Diagnostic>, String> {
        let wire_active: Vec<ActiveRuleConfig> = active
            .iter()
            .map(|config| ActiveRuleConfig {
                rule_id: config.rule_id.as_str().to_owned(),
                severity: match config.severity {
                    Severity::Error => WireSeverity::Error,
                    Severity::Warning => WireSeverity::Warning,
                    Severity::Info => WireSeverity::Info,
                    Severity::Hint => WireSeverity::Hint,
                },
                options_json: config.options_json.clone(),
            })
            .collect();
        self.plugin
            .lint(ast_archive, morphology_archive, &wire_active)
            .map_err(|error| error.to_string())
    }
}

#[test]
fn version_and_metadata_conformance() {
    let plugin = CompiledPlugin::from_bytes(CONFORMANCE_WASM).unwrap();
    let metadata = plugin.metadata();

    assert_eq!(metadata.plugin_version, "0.1.0");
    assert_eq!(metadata.rules.len(), 2);
    let rule = metadata.rule(RULE_ID).unwrap();
    assert_eq!(rule.rule_id.as_str(), RULE_ID);
    assert_eq!(rule.description, RULE_DESCRIPTION);
    assert_eq!(rule.default_severity, Severity::Warning);
    assert!(rule.default_enabled);
    assert_eq!(rule.node_kinds, vec![NodeKind::TEXT]);
    assert_eq!(rule.applicability, Applicability::Neutral);
    assert!(!rule.needs_morphology());
    assert_eq!(
        rule.requires_interfaces,
        vec![InterfaceRequirement {
            name: String::from(IFACE_AST_CORE),
            major: AST_CORE_MAJOR,
            minor: AST_CORE_MINOR,
        }]
    );

    let triple = metadata.rule(TRIPLE_BANG_RULE_ID).unwrap();
    assert_eq!(triple.description, TRIPLE_BANG_DESCRIPTION);
    assert_eq!(triple.default_severity, Severity::Warning);
    assert!(!triple.default_enabled);
    assert_eq!(triple.node_kinds, vec![NodeKind::TEXT]);
    assert_eq!(triple.applicability, Applicability::Neutral);
    assert_eq!(
        triple.requires_interfaces,
        vec![InterfaceRequirement {
            name: String::from(IFACE_AST_CORE),
            major: AST_CORE_MAJOR,
            minor: AST_CORE_MINOR,
        }]
    );
    assert_eq!(metadata.rules.first().unwrap().rule_id.as_str(), RULE_ID);
    assert_eq!(
        metadata.rules.get(1).unwrap().rule_id.as_str(),
        TRIPLE_BANG_RULE_ID
    );
}

#[test]
fn lint_round_trip_and_autofix_convergence() {
    let plugin = CompiledPlugin::from_bytes(CONFORMANCE_WASM).unwrap();
    let archive = archived_document(DOCUMENT);
    let diagnostics = plugin
        .lint(archive.as_slice(), None, &active_forbidden_word())
        .unwrap();
    assert_eq!(diagnostics, expected_diagnostics());

    let pass = apply_fixes(DOCUMENT, &diagnostics);
    assert_eq!((pass.applied, pass.deferred), (2, 0));
    assert_eq!(pass.output, "# Heading\n\nFirst FIXED and second FIXED.\n");

    let fixed_archive = archived_document(&pass.output);
    let relint = plugin
        .lint(fixed_archive.as_slice(), None, &active_forbidden_word())
        .unwrap();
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
fn multi_rule_pack_dispatch_parity_single_pass() {
    let plugin = CompiledPlugin::from_bytes(CONFORMANCE_WASM).unwrap();
    let registry = Registry::with_builtins();
    let config = ProcessorConfig::default();

    let native_rules = RegionRules::base_only(vec![
        Box::new(NativeNoForbiddenWord::new()),
        Box::new(NativeNoTripleBang::new()),
    ]);
    let pack = ConformancePluginRule::with_active(
        &plugin,
        vec![forbidden_word_config(None), triple_bang_config()],
    );
    assert_eq!(pack.metas().len(), 2);
    assert_eq!(pack.metas().first().unwrap().id.as_str(), RULE_ID);
    assert_eq!(
        pack.metas().get(1).unwrap().id.as_str(),
        TRIPLE_BANG_RULE_ID
    );
    let plugin_rules = RegionRules::base_only(Vec::new()).with_plugins(vec![Arc::new(pack)]);

    let native_diagnostics = lint_document(
        Some("md"),
        MULTI_RULE_PARITY_DOCUMENT,
        &registry,
        &config,
        &native_rules,
        None,
    )
    .unwrap();
    let plugin_diagnostics = lint_document(
        Some("md"),
        MULTI_RULE_PARITY_DOCUMENT,
        &registry,
        &config,
        &plugin_rules,
        None,
    )
    .unwrap();

    assert_eq!(plugin_diagnostics, native_diagnostics);
    assert_eq!(native_diagnostics.len(), 3);
    assert_eq!(
        native_diagnostics
            .iter()
            .map(|diagnostic| diagnostic.rule_id.as_str())
            .collect::<Vec<_>>(),
        vec![RULE_ID, TRIPLE_BANG_RULE_ID, RULE_ID]
    );

    let native_fixed = fix(
        Some("md"),
        MULTI_RULE_PARITY_DOCUMENT,
        &registry,
        &config,
        &native_rules,
        None,
    );
    let plugin_fixed = fix(
        Some("md"),
        MULTI_RULE_PARITY_DOCUMENT,
        &registry,
        &config,
        &plugin_rules,
        None,
    );
    assert_eq!(plugin_fixed, native_fixed);
    assert_eq!(native_fixed, MULTI_RULE_PARITY_FIXED);
}

#[test]
fn repeated_pooled_worker_lints_are_deterministic() {
    let plugin = CompiledPlugin::from_bytes(CONFORMANCE_WASM).unwrap();
    let archive = archived_document(PARITY_DOCUMENT);
    let expected = plugin
        .lint(archive.as_slice(), None, &active_forbidden_word())
        .unwrap();
    assert_eq!(expected.len(), 2);

    let mut worker = PluginWorker::new(Arc::new(plugin));
    for iteration in 0..10 {
        let diagnostics = worker
            .lint(archive.as_slice(), None, &active_forbidden_word())
            .unwrap();
        assert_eq!(diagnostics, expected, "pooled lint diverged at {iteration}");
    }
}

#[test]
fn multi_rule_pack_options_and_opt_in_rule_behavior() {
    let plugin = CompiledPlugin::from_bytes(CONFORMANCE_WASM).unwrap();

    // Options override the forbidden word (default `FIXME` -> configured `TODO`).
    let todo_document = "# Heading\n\nFirst TODO and second TODO.\n";
    let todo_archive = archived_document(todo_document);
    let options = Some(r#"{"word":"TODO"}"#);
    let diagnostics = plugin
        .lint(
            todo_archive.as_slice(),
            None,
            &[forbidden_word_config(options)],
        )
        .unwrap();
    assert_eq!(diagnostics.len(), 2);
    assert_eq!(diagnostics.first().unwrap().span, Span::new(17, 21));
    assert_eq!(diagnostics.get(1).unwrap().span, Span::new(33, 37));
    for diagnostic in &diagnostics {
        assert_eq!(diagnostic.rule_id.as_str(), RULE_ID);
        assert_eq!(diagnostic.severity, Severity::Warning);
        assert_eq!(diagnostic.message, "forbidden word `TODO`; use `FIXED`");
        assert_eq!(
            diagnostic.fixes,
            vec![Fix::replace(diagnostic.span, "FIXED")]
        );
    }
    let pass = apply_fixes(todo_document, &diagnostics);
    assert_eq!(pass.output, "# Heading\n\nFirst FIXED and second FIXED.\n");

    // Malformed options are rejected by the guest factory and surfaced as an error.
    let error = plugin
        .lint(
            todo_archive.as_slice(),
            None,
            &[forbidden_word_config(Some("not-json"))],
        )
        .unwrap_err();
    match error {
        PluginHostError::PluginReportedError(message) => {
            assert!(message.contains("malformed rule options"), "{message}");
        }
        other => panic!("expected PluginReportedError, got {other:?}"),
    }

    // The pack's second rule is disabled by default in metadata and is not run unless it
    // appears in the active-rule configuration.
    let mixed_document = "# Heading\n\nFIXME and !!!\n";
    let mixed_archive = archived_document(mixed_document);
    let diagnostics = plugin
        .lint(mixed_archive.as_slice(), None, &active_forbidden_word())
        .unwrap();
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics.first().unwrap().rule_id.as_str(), RULE_ID);

    // Opting in to the triple-bang rule via `CompiledPlugin::lint`.
    let diagnostics = plugin
        .lint(mixed_archive.as_slice(), None, &[triple_bang_config()])
        .unwrap();
    assert_eq!(diagnostics.len(), 1);
    let diagnostic = diagnostics.first().unwrap();
    assert_eq!(diagnostic.rule_id.as_str(), TRIPLE_BANG_RULE_ID);
    assert_eq!(diagnostic.severity, Severity::Warning);
    assert_eq!(diagnostic.span, Span::new(21, 24));
    assert_eq!(diagnostic.message, "triple exclamation mark `!!!`; use `!`");
    assert_eq!(diagnostic.fixes, vec![Fix::replace(diagnostic.span, "!")]);

    // Activating both rules runs both in a single guest pass and sorts diagnostics by span.
    let diagnostics = plugin
        .lint(
            mixed_archive.as_slice(),
            None,
            &[forbidden_word_config(None), triple_bang_config()],
        )
        .unwrap();
    assert_eq!(diagnostics.len(), 2);
    assert_eq!(
        diagnostics
            .iter()
            .map(|diagnostic| diagnostic.rule_id.as_str())
            .collect::<Vec<_>>(),
        vec![RULE_ID, TRIPLE_BANG_RULE_ID]
    );
    assert_eq!(diagnostics.first().unwrap().span, Span::new(11, 16));
    assert_eq!(diagnostics.get(1).unwrap().span, Span::new(21, 24));
}

#[test]
fn guest_without_run_config_runs_only_default_enabled_rules() {
    let request = ast_only_request("# Heading\n\nFIXME and !!!\n");
    let mut guest = RawGuest::new(CONFORMANCE_WASM);
    let response_bytes = guest.lint_request(request.as_slice());
    let response_view = InterfaceDirView::parse(&response_bytes).unwrap();
    let response = response_view.lint_response_checked().unwrap();
    assert!(response.error.as_ref().is_none());
    assert_eq!(response.diagnostics.len(), 1);
    assert_eq!(
        response.diagnostics.first().unwrap().rule_id.as_ref(),
        RULE_ID
    );
}

#[test]
fn corrupted_response_archive_is_a_boundary_error() {
    let plugin = CompiledPlugin::from_bytes(&corrupted_response_module()).unwrap();
    let archive = archived_document(DOCUMENT);
    let error = plugin
        .lint(archive.as_slice(), None, &active_forbidden_word())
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
                .lint(archive.as_slice(), None, &active_forbidden_word())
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
    let meta_view = InterfaceDirView::parse(&meta_bytes).unwrap();
    let metadata = meta_view.plugin_meta_checked().unwrap();
    assert_eq!(metadata.plugin_version.as_ref(), "0.1.0");
    assert_eq!(metadata.rules.len(), 2);
    let first_rule = metadata.rules.first().unwrap();
    assert_eq!(first_rule.rule_id.as_ref(), RULE_ID);
    assert_eq!(first_rule.description.as_ref(), RULE_DESCRIPTION);
    assert!(matches!(
        first_rule.default_severity,
        ArchivedWireSeverity::Warning
    ));
    assert!(first_rule.default_enabled);
    let second_rule = metadata.rules.get(1).unwrap();
    assert_eq!(second_rule.rule_id.as_ref(), TRIPLE_BANG_RULE_ID);
    assert!(!second_rule.default_enabled);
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
    let response_view = InterfaceDirView::parse(&response_bytes).unwrap();
    let response = response_view.lint_response_checked().unwrap();
    assert!(response.error.as_ref().is_none());
    assert_eq!(response.diagnostics.len(), 2);
}

/// Golden request-directory wire image for [`DOCUMENT`] (interface directory + archived AST).
/// Regenerate only on a deliberate ABI change.
#[rustfmt::skip]
const EXPECTED_REQUEST: &[u8] = &[
    84, 90, 76, 68, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0,
    97, 115, 116, 45, 99, 111, 114, 101, 0, 0, 0, 0, 0, 0, 0, 0,
    1, 0, 0, 0, 80, 0, 0, 0, 184, 0, 0, 0, 0, 0, 0, 0,
    114, 117, 110, 45, 99, 111, 110, 102, 105, 103, 0, 0, 0, 0, 0, 0,
    1, 0, 0, 0, 16, 1, 0, 0, 64, 0, 0, 0, 0, 0, 0, 0,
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
    204, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    99, 111, 110, 102, 111, 114, 109, 97, 110, 99, 101, 47, 110, 111, 45, 102,
    111, 114, 98, 105, 100, 100, 101, 110, 45, 119, 111, 114, 100, 0, 0, 0,
    157, 0, 0, 0, 224, 255, 255, 255, 1, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 232, 255, 255, 255, 1, 0, 0, 0,
];

/// Golden `LintResponseV1` wire image produced by the checked-in guest for [`DOCUMENT`].
/// Regenerate only after rebuilding the checked-in fixture following a deliberate ABI change.
#[rustfmt::skip]
const EXPECTED_RESPONSE: &[u8] = &[
    84, 90, 76, 68, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0,
    108, 105, 110, 116, 45, 114, 101, 115, 112, 111, 110, 115, 101, 0, 0, 0,
    1, 0, 0, 0, 48, 0, 0, 0, 252, 0, 0, 0, 0, 0, 0, 0,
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

    fn lint_request(&mut self, request: &[u8]) -> Vec<u8> {
        let dir_len = u32::try_from(request.len()).unwrap();
        let dir_ptr = self.alloc.call(&mut self.store, dir_len).unwrap();
        assert_ne!(dir_ptr, 0);
        assert_eq!(dir_ptr % 16, 0);
        self.memory
            .write(&mut self.store, dir_ptr as usize, request)
            .unwrap();
        let packed_response = self.lint.call(&mut self.store, (dir_ptr, dir_len)).unwrap();
        self.free.call(&mut self.store, (dir_ptr, dir_len)).unwrap();
        let (response_ptr, response_len) = unpack_ptr_len(packed_response);
        let response_bytes = self.read_guest(response_ptr, response_len);
        self.free
            .call(&mut self.store, (response_ptr, response_len))
            .unwrap();
        response_bytes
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
        plugin_version: String::from("0.1.0"),
        rules: vec![WireRuleMeta {
            rule_id: String::from(RULE_ID),
            description: String::from("corrupted response fixture"),
            default_severity: WireSeverity::Warning,
            default_enabled: true,
            requires_interfaces: vec![InterfaceRequirement {
                name: String::from(IFACE_AST_CORE),
                major: AST_CORE_MAJOR,
                minor: AST_CORE_MINOR,
            }],
            node_kinds: vec![NodeKind::TEXT],
            applicability: WireApplicability::Universal,
        }],
    };
    let meta_bytes = encode_meta_directory(&meta).unwrap();
    let meta_len = u32::try_from(meta_bytes.len()).unwrap();
    let meta_packed = pack_ptr_len(16, meta_len);
    let mut response_builder = InterfaceDirectoryBuilder::new();
    response_builder
        .add(IFACE_LINT_RESPONSE, LINT_RESPONSE_MAJOR, 0, &[0xFF; 16])
        .unwrap();
    let corrupt_response = response_builder.finish_aligned().unwrap();
    let response_len = u32::try_from(corrupt_response.len()).unwrap();
    let response_packed = pack_ptr_len(512, response_len);
    format!(
        "(module\n\
         \x20 (memory (export \"memory\") 1)\n\
         \x20 (data (i32.const 16) \"{}\")\n\
         \x20 (data (i32.const 512) \"{}\")\n\
         \x20 (func (export \"tzlint_abi_version\") (result i32) i32.const {ABI_VERSION})\n\
         \x20 (func (export \"tzlint_meta\") (result i64) i64.const 0x{meta_packed:016x})\n\
         \x20 (func (export \"tzlint_alloc\") (param i32) (result i32) i32.const 1024)\n\
         \x20 (func (export \"tzlint_free\") (param i32 i32))\n\
         \x20 (func (export \"tzlint_lint\") (param i32 i32) (result i64) i64.const 0x{response_packed:016x})\n\
         )",
        wat_data(meta_bytes.as_slice()),
        wat_data(corrupt_response.as_slice()),
    )
    .into_bytes()
}
