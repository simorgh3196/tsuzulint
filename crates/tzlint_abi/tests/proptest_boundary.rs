//! Property-based tests for `tzlint_abi`'s checked boundary readers and archives.
//!
//! Each property fixes a 64-case budget so the suite stays fast in debug mode while still
//! covering arbitrary hostile bytes, valid round-trips, and mutated/truncated archives.

// Integration tests fail loudly on a broken invariant; `unwrap`/`expect` and direct slicing
// are allowed file-wide because helper functions live outside `#[test]` bodies.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use proptest::prelude::*;

use tzlint_abi::{
    ArchivedLintResponseV1, ArchivedPluginMetaV1, InterfaceDirView, InterfaceDirectoryBuilder,
    LintResponseV1, PluginMetaV1, WireApplicability, WireDiagnostic, WireFix, WireSeverity,
    read_untrusted_ast, read_untrusted_meta, read_untrusted_morphology, read_untrusted_response,
    to_archive_meta, to_archive_response,
};
use tzlint_ast::morphology::{Lang, MorphologyBuilder, to_archive_morphology};
use tzlint_ast::{Ast, Node, NodeId, NodeKind, OptionNodeId, Span, morphology::Tagset};

fn arb_string() -> impl Strategy<Value = String> {
    prop::collection::vec(any::<char>(), 0..=16)
        .prop_map(|chars| chars.into_iter().collect::<String>())
}

fn arb_severity() -> impl Strategy<Value = WireSeverity> {
    prop::sample::select(vec![
        WireSeverity::Error,
        WireSeverity::Warning,
        WireSeverity::Info,
        WireSeverity::Hint,
    ])
}

fn arb_span() -> impl Strategy<Value = Span> {
    (any::<u32>(), any::<u32>()).prop_map(|(start, end)| Span::new(start, end))
}

fn arb_lang() -> impl Strategy<Value = Lang> {
    prop::sample::select(vec![Lang::JA, Lang::KO, Lang::ZH])
}

fn arb_applicability() -> impl Strategy<Value = WireApplicability> {
    prop_oneof![
        Just(WireApplicability::Universal),
        prop::collection::vec(arb_lang(), 0..=4).prop_map(WireApplicability::Languages),
    ]
}

fn arb_requirement() -> impl Strategy<Value = tzlint_abi::InterfaceRequirement> {
    (arb_string(), any::<u16>(), any::<u16>())
        .prop_map(|(name, major, minor)| tzlint_abi::InterfaceRequirement { name, major, minor })
}

fn arb_meta() -> impl Strategy<Value = PluginMetaV1> {
    (
        arb_string(),
        arb_string(),
        arb_severity(),
        prop::collection::vec(arb_requirement(), 0..=4),
        prop::collection::vec(any::<u32>(), 0..=4)
            .prop_map(|values| values.into_iter().map(NodeKind::from_u32).collect()),
        arb_applicability(),
        arb_string(),
    )
        .prop_map(
            |(
                rule_id,
                description,
                default_severity,
                requires_interfaces,
                node_kinds,
                applicability,
                plugin_version,
            )| PluginMetaV1 {
                rule_id,
                description,
                default_severity,
                requires_interfaces,
                node_kinds,
                applicability,
                plugin_version,
            },
        )
}

fn arb_fix() -> impl Strategy<Value = WireFix> {
    (arb_span(), arb_string()).prop_map(|(span, replacement)| WireFix { span, replacement })
}

fn arb_diagnostic() -> impl Strategy<Value = WireDiagnostic> {
    (
        arb_string(),
        arb_severity(),
        arb_span(),
        arb_string(),
        prop::collection::vec(arb_fix(), 0..=3),
    )
        .prop_map(|(rule_id, severity, span, message, fixes)| WireDiagnostic {
            rule_id,
            severity,
            span,
            message,
            fixes,
        })
}

fn arb_response() -> impl Strategy<Value = LintResponseV1> {
    (
        prop::collection::vec(arb_diagnostic(), 0..=4),
        prop::option::of(arb_string()),
    )
        .prop_map(|(diagnostics, error)| LintResponseV1 { diagnostics, error })
}

fn severity_matches(
    expected: WireSeverity,
    archived: &tzlint_abi::wire::ArchivedWireSeverity,
) -> bool {
    matches!(
        (expected, archived),
        (
            WireSeverity::Error,
            tzlint_abi::wire::ArchivedWireSeverity::Error
        ) | (
            WireSeverity::Warning,
            tzlint_abi::wire::ArchivedWireSeverity::Warning
        ) | (
            WireSeverity::Info,
            tzlint_abi::wire::ArchivedWireSeverity::Info
        ) | (
            WireSeverity::Hint,
            tzlint_abi::wire::ArchivedWireSeverity::Hint
        )
    )
}

fn check_meta(expected: &PluginMetaV1, actual: &ArchivedPluginMetaV1) {
    assert_eq!(actual.rule_id.as_ref(), expected.rule_id.as_str());
    assert_eq!(actual.description.as_ref(), expected.description.as_str());
    assert!(severity_matches(
        expected.default_severity,
        &actual.default_severity
    ));
    assert_eq!(
        actual.requires_interfaces.len(),
        expected.requires_interfaces.len()
    );
    for (expected_req, actual_req) in expected
        .requires_interfaces
        .iter()
        .zip(actual.requires_interfaces.iter())
    {
        assert_eq!(actual_req.name.as_ref(), expected_req.name.as_str());
        assert_eq!(actual_req.major.to_native(), expected_req.major);
        assert_eq!(actual_req.minor.to_native(), expected_req.minor);
    }
    assert_eq!(actual.node_kinds.len(), expected.node_kinds.len());
    for (expected_kind, actual_kind) in expected.node_kinds.iter().zip(actual.node_kinds.iter()) {
        assert_eq!(actual_kind.get(), *expected_kind);
    }
    match (&expected.applicability, &actual.applicability) {
        (WireApplicability::Universal, tzlint_abi::wire::ArchivedWireApplicability::Universal) => {}
        (
            WireApplicability::Languages(expected_langs),
            tzlint_abi::wire::ArchivedWireApplicability::Languages(actual_langs),
        ) => {
            assert_eq!(actual_langs.len(), expected_langs.len());
            for (expected_lang, actual_lang) in expected_langs.iter().zip(actual_langs.iter()) {
                assert_eq!(actual_lang.get(), *expected_lang);
            }
        }
        _ => panic!("applicability variant mismatch"),
    }
    assert_eq!(
        actual.plugin_version.as_ref(),
        expected.plugin_version.as_str()
    );
}

fn check_response(expected: &LintResponseV1, actual: &ArchivedLintResponseV1) {
    assert_eq!(actual.diagnostics.len(), expected.diagnostics.len());
    for (expected_diag, actual_diag) in expected.diagnostics.iter().zip(actual.diagnostics.iter()) {
        assert_eq!(actual_diag.rule_id.as_ref(), expected_diag.rule_id.as_str());
        assert!(severity_matches(
            expected_diag.severity,
            &actual_diag.severity
        ));
        assert_eq!(actual_diag.span.get(), expected_diag.span);
        assert_eq!(actual_diag.message.as_ref(), expected_diag.message.as_str());
        assert_eq!(actual_diag.fixes.len(), expected_diag.fixes.len());
        for (expected_fix, actual_fix) in expected_diag.fixes.iter().zip(actual_diag.fixes.iter()) {
            assert_eq!(actual_fix.span.get(), expected_fix.span);
            assert_eq!(
                actual_fix.replacement.as_ref(),
                expected_fix.replacement.as_str()
            );
        }
    }
    match (&expected.error, actual.error.as_ref()) {
        (None, None) => {}
        (Some(expected_error), Some(actual_error)) => {
            assert_eq!(actual_error.as_ref(), expected_error.as_str());
        }
        _ => panic!("response error presence mismatch"),
    }
}

fn canonical_ast() -> Ast {
    let nodes = vec![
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
    ];
    Ast {
        nodes,
        text: String::from("Hi"),
        root: NodeId(0),
    }
}

fn canonical_meta() -> PluginMetaV1 {
    PluginMetaV1 {
        rule_id: String::from("no-foo"),
        description: String::from("No foo"),
        default_severity: WireSeverity::Warning,
        requires_interfaces: vec![tzlint_abi::InterfaceRequirement {
            name: String::from("ast-core"),
            major: 1,
            minor: 0,
        }],
        node_kinds: vec![NodeKind::TEXT],
        applicability: WireApplicability::Languages(vec![Lang::JA]),
        plugin_version: String::from("0.1.0"),
    }
}

fn canonical_response() -> LintResponseV1 {
    LintResponseV1 {
        diagnostics: vec![WireDiagnostic {
            rule_id: String::from("no-foo"),
            severity: WireSeverity::Error,
            span: Span::new(2, 5),
            message: String::from("bad"),
            fixes: vec![WireFix {
                span: Span::new(2, 5),
                replacement: String::from("ok"),
            }],
        }],
        error: Some(String::from("partial")),
    }
}

fn canonical_morphology_bytes() -> Vec<u8> {
    let mut builder = MorphologyBuilder::new();
    builder.push_token(
        tzlint_ast::morphology::TokenAttrs {
            node: NodeId(0),
            surface: Span::new(0, 2),
            lang: Lang::JA,
            tagset: Tagset::NONE,
            flags: 0,
        },
        None,
        None,
        &[],
    );
    to_archive_morphology(&builder.finish())
        .unwrap()
        .as_slice()
        .to_vec()
}

fn valid_dir_bytes() -> Vec<u8> {
    let ast = tzlint_ast::to_archive(&canonical_ast()).unwrap();
    let mut builder = InterfaceDirectoryBuilder::new();
    builder
        .add(tzlint_abi::IFACE_AST_CORE, 1, 0, ast.as_slice())
        .unwrap()
        .add(tzlint_abi::IFACE_MORPHOLOGY, 1, 0, b"morph")
        .unwrap()
        .add(tzlint_abi::IFACE_RULE_OPTIONS, 1, 0, br#"{"x":1}"#)
        .unwrap();
    builder.finish_aligned().unwrap().as_slice().to_vec()
}

fn flip_byte(bytes: &[u8], position: usize, mask: u8) -> Vec<u8> {
    let mut mutated = bytes.to_vec();
    if let Some(index) = position.checked_rem(mutated.len())
        && let Some(byte) = mutated.get_mut(index)
    {
        *byte ^= mask | 1;
    }
    mutated
}

fn truncate(bytes: &[u8], cut_hint: usize) -> Vec<u8> {
    let cut = cut_hint % (bytes.len() + 1);
    bytes.get(..cut).unwrap_or_default().to_vec()
}

fn exercise_dir(bytes: &[u8]) {
    if let Ok(view) = InterfaceDirView::parse(bytes) {
        let _ = view.ast_core_checked();
        let _ = view.morphology_checked();
        let _ = view.rule_options_json();
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..=2048)) {
        exercise_dir(&bytes);
        let _ = read_untrusted_meta(&bytes);
        let _ = read_untrusted_response(&bytes);
        let _ = read_untrusted_ast(&bytes);
        let _ = read_untrusted_morphology(&bytes);
    }

    #[test]
    fn valid_meta_roundtrips(meta in arb_meta()) {
        let bytes = to_archive_meta(&meta).unwrap();
        let archived = read_untrusted_meta(&bytes).unwrap();
        check_meta(&meta, archived);
    }

    #[test]
    fn valid_response_roundtrips(response in arb_response()) {
        let bytes = to_archive_response(&response).unwrap();
        let archived = read_untrusted_response(&bytes).unwrap();
        check_response(&response, archived);
    }

    #[test]
    fn bit_flips_and_truncations_never_panic(
        position in any::<usize>(),
        mask in any::<u8>(),
        cut_hint in any::<usize>(),
    ) {
        let dir = valid_dir_bytes();
        let meta = to_archive_meta(&canonical_meta()).unwrap();
        let response = to_archive_response(&canonical_response()).unwrap();
        let ast = tzlint_ast::to_archive(&canonical_ast()).unwrap();
        let morph = canonical_morphology_bytes();

        for mutated in [
            flip_byte(&dir, position, mask),
            truncate(&dir, cut_hint),
        ] {
            exercise_dir(&mutated);
        }
        for mutated in [
            flip_byte(meta.as_slice(), position, mask),
            truncate(meta.as_slice(), cut_hint),
        ] {
            let _ = read_untrusted_meta(&mutated);
        }
        for mutated in [
            flip_byte(response.as_slice(), position, mask),
            truncate(response.as_slice(), cut_hint),
        ] {
            let _ = read_untrusted_response(&mutated);
        }
        for mutated in [
            flip_byte(ast.as_slice(), position, mask),
            truncate(ast.as_slice(), cut_hint),
        ] {
            let _ = read_untrusted_ast(&mutated);
        }
        for mutated in [
            flip_byte(&morph, position, mask),
            truncate(&morph, cut_hint),
        ] {
            let _ = read_untrusted_morphology(&mutated);
        }
    }
}
