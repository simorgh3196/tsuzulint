//! Guest-side calling-convention shims for the TsuzuLint plugin ABI.
//!
//! This module bridges the ergonomic PDK model ([`Rule`](crate::Rule),
//! [`Diagnostic`](crate::Diagnostic), [`RuleMeta`](crate::RuleMeta)) to the
//! shared-memory wire format defined by `tzlint_abi`: it converts metadata and diagnostics
//! to their archived wire envelopes, runs a single rule over a host-written AST with the
//! same pre-order traversal and morphology gating as the native engine, encodes lint
//! responses, and provides the 16-byte-aligned guest allocator plus the
//! [`export_plugin!`] macro that emits the five `tzlint_*` C ABI exports.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::alloc::Layout;

use tzlint_abi::{
    AST_CORE_MAJOR, AbiError, AlignedVec, IFACE_AST_CORE, IFACE_MORPHOLOGY, InterfaceDirView,
    InterfaceRequirement, LintResponseV1, MORPHOLOGY_MAJOR, PluginMetaV1, WireApplicability,
    WireDiagnostic, WireFix, WireSeverity,
};
use tzlint_ast::ArchivedAst;
use tzlint_ast::NodeId;
use tzlint_ast::morphology::ArchivedMorphologyV1;

use crate::{Applicability, Context, Diagnostic, DocIndex, NodeRef, Rule, RuleMeta, Severity};

/// Alignment in bytes of every buffer returned to the host.
///
/// Matches the interface-directory payload alignment so a directory allocated through
/// [`guest_alloc`] satisfies the alignment required by the archived AST it carries.
pub const GUEST_ALIGN: usize = tzlint_abi::DIR_PAYLOAD_ALIGN;

fn severity_to_wire(severity: Severity) -> WireSeverity {
    match severity {
        Severity::Error => WireSeverity::Error,
        Severity::Warning => WireSeverity::Warning,
        Severity::Info => WireSeverity::Info,
        Severity::Hint => WireSeverity::Hint,
    }
}

/// Convert PDK rule metadata into the archived plugin metadata wire payload.
///
/// Every rule requires `ast-core`; a rule that declares
/// [`needs_morphology`](RuleMeta::needs_morphology) additionally requires `morphology`.
#[must_use]
pub fn meta_to_wire(meta: &RuleMeta, description: &str, plugin_version: &str) -> PluginMetaV1 {
    let mut requires_interfaces = Vec::with_capacity(2);
    requires_interfaces.push(InterfaceRequirement {
        name: String::from(IFACE_AST_CORE),
        major: AST_CORE_MAJOR,
        minor: 0,
    });
    if meta.needs_morphology() {
        requires_interfaces.push(InterfaceRequirement {
            name: String::from(IFACE_MORPHOLOGY),
            major: MORPHOLOGY_MAJOR,
            minor: 0,
        });
    }

    let applicability = match meta.applicability() {
        Applicability::Neutral => WireApplicability::Universal,
        Applicability::Languages(langs) => WireApplicability::Languages(langs.clone()),
    };

    PluginMetaV1 {
        rule_id: String::from(meta.id.as_str()),
        description: String::from(description),
        default_severity: severity_to_wire(meta.default_severity),
        requires_interfaces,
        node_kinds: meta.node_kinds.clone(),
        applicability,
        plugin_version: String::from(plugin_version),
    }
}

/// Convert PDK diagnostics into a lint response with no plugin-level error.
#[must_use]
pub fn diagnostics_to_wire(diagnostics: Vec<Diagnostic>) -> LintResponseV1 {
    let diagnostics = diagnostics
        .into_iter()
        .map(|diagnostic| WireDiagnostic {
            rule_id: String::from(diagnostic.rule_id.as_str()),
            severity: severity_to_wire(diagnostic.severity),
            span: diagnostic.span,
            message: diagnostic.message,
            fixes: diagnostic
                .fixes
                .into_iter()
                .map(|fix| WireFix {
                    span: fix.span,
                    replacement: fix.replacement,
                })
                .collect(),
        })
        .collect();
    LintResponseV1 {
        diagnostics,
        error: None,
    }
}

/// Build a lint response that carries a plugin-level error message.
#[must_use]
pub fn error_response(message: impl Into<String>) -> LintResponseV1 {
    LintResponseV1 {
        diagnostics: Vec::new(),
        error: Some(message.into()),
    }
}

/// Run `rule` over a host-written archived AST with native-engine semantics.
///
/// The walk is a cycle-safe, left-to-right pre-order traversal from the root, filtered to
/// the node kinds in [`RuleMeta::node_kinds`]; [`Rule::finish`] runs once after the walk.
/// A rule that requires morphology is skipped entirely (neither `check` nor `finish` runs)
/// when `morphology` is `None`; when a table is present it is attached only to that rule's
/// [`Context`]. The returned diagnostics are sorted by [`Diagnostic::sort_key`] for a
/// stable total order.
#[must_use]
pub fn run_rule_on_ast<'ast>(
    rule: &dyn Rule,
    ast: &'ast ArchivedAst,
    morphology: Option<&'ast ArchivedMorphologyV1>,
) -> Vec<Diagnostic> {
    let meta = rule.meta();
    if meta.needs_morphology() && morphology.is_none() {
        return Vec::new();
    }

    let mut preorder: Vec<NodeId> = Vec::with_capacity(ast.len());
    if let Some(root) = NodeRef::root(ast) {
        let mut visited = vec![false; ast.len()];
        if let Some(slot) = visited.get_mut(root.id().0 as usize) {
            *slot = true;
        }
        let mut stack: Vec<NodeId> = Vec::new();
        stack.push(root.id());
        while let Some(id) = stack.pop() {
            preorder.push(id);
            let Some(node) = NodeRef::at(ast, id) else {
                continue;
            };
            let start = stack.len();
            for child in node.children() {
                let child_id = child.id();
                if let Some(slot) = visited.get_mut(child_id.0 as usize)
                    && !*slot
                {
                    *slot = true;
                    stack.push(child_id);
                }
            }
            // Reverse just the newly pushed siblings so the LIFO stack pops them
            // left-to-right (true pre-order traversal).
            if let Some(tail) = stack.get_mut(start..) {
                tail.reverse();
            }
        }
    }

    let doc_index = DocIndex::build(ast, preorder);
    let mut cx =
        Context::new(ast, meta.id.clone(), meta.default_severity).with_doc_index(&doc_index);
    if meta.needs_morphology()
        && let Some(table) = morphology
    {
        cx = cx.with_morphology(table);
    }

    for &id in doc_index.preorder() {
        let Some(node) = NodeRef::at(ast, id) else {
            continue;
        };
        if meta.visits(node.kind()) {
            rule.check(node, &mut cx);
        }
    }
    rule.finish(&mut cx);

    let mut diagnostics = cx.into_diagnostics();
    diagnostics.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    diagnostics
}

/// Encode a rule's metadata as an archived [`PluginMetaV1`] payload.
///
/// # Errors
///
/// Returns [`AbiError::Encode`] if rkyv fails to serialize the metadata.
pub fn handle_meta(
    rule: &dyn Rule,
    description: &str,
    plugin_version: &str,
) -> Result<AlignedVec, AbiError> {
    let meta = meta_to_wire(rule.meta(), description, plugin_version);
    tzlint_abi::to_archive_meta(&meta)
}

/// Parse the request interfaces a guest needs from a directory payload.
///
/// # Safety
///
/// `dir_bytes` must be a host-written interface directory whose `ast-core` payload is a
/// valid `AstCoreV1` archive that the host produced in-process for the current file. The
/// optional `morphology` payload is read through checked validation.
#[allow(unsafe_code)]
unsafe fn request_interfaces(
    dir_bytes: &[u8],
) -> Result<(&ArchivedAst, Option<&ArchivedMorphologyV1>), String> {
    let view = InterfaceDirView::parse(dir_bytes)
        .map_err(|error| format!("interface directory error: {error}"))?;
    // SAFETY: this function's safety contract requires `dir_bytes` to carry a host-written,
    // in-process `AstCoreV1` archive for the current file. This is the single unchecked
    // read on the guest side (see `docs/design/abi-spec.md`).
    let ast = unsafe { view.ast_core_host_unchecked() }
        .map_err(|error| format!("ast-core interface error: {error}"))?;
    let morphology = view
        .morphology_checked()
        .map_err(|error| format!("morphology interface error: {error}"))?;
    Ok((ast, morphology))
}

/// Lint a file described by a host-written interface directory.
///
/// Parses the directory, reads the host-written `ast-core` archive, reads the optional
/// `morphology` table with checked validation, runs `rule`, and encodes the response as an
/// archived [`LintResponseV1`]. Any directory or boundary failure is encoded as an error
/// response (`error: Some(..)`) instead of panicking or trapping; an empty buffer is
/// returned only if encoding that error response itself fails.
///
/// # Safety
///
/// `dir_bytes` must be the bytes of an interface directory produced by the host for the
/// current file, and its `ast-core` payload must be a valid `AstCoreV1` archive the host
/// produced in-process with `tzlint_ast::to_archive`. It must never be plugin output, a
/// cached archive, or any other untrusted bytes.
#[allow(unsafe_code)]
pub unsafe fn handle_lint_dir(rule: &dyn Rule, dir_bytes: &[u8]) -> AlignedVec {
    let response = match unsafe { request_interfaces(dir_bytes) } {
        Ok((ast, morphology)) => diagnostics_to_wire(run_rule_on_ast(rule, ast, morphology)),
        Err(message) => error_response(message),
    };
    tzlint_abi::to_archive_response(&response).unwrap_or_else(|_| AlignedVec::new())
}

/// Allocate a guest buffer of `len` bytes aligned to [`GUEST_ALIGN`].
///
/// Returns a null pointer when `len == 0`, when the layout is invalid, or when allocation
/// fails.
#[allow(unsafe_code)]
#[must_use]
pub fn guest_alloc(len: u32) -> *mut u8 {
    if len == 0 {
        return core::ptr::null_mut();
    }
    let Ok(layout) = Layout::from_size_align(len as usize, GUEST_ALIGN) else {
        return core::ptr::null_mut();
    };
    // SAFETY: `len` is nonzero so the layout has non-zero size, and `GUEST_ALIGN` is a
    // power-of-two alignment. The returned pointer is either null or valid for `len` bytes.
    unsafe { alloc::alloc::alloc(layout) }
}

/// Free a buffer previously returned by [`guest_alloc`].
///
/// A null pointer or zero length is a no-op.
///
/// # Safety
///
/// If `ptr` is non-null and `len` is non-zero, `ptr` must have been returned by
/// [`guest_alloc`] with the same `len` and must not have been freed already.
#[allow(unsafe_code)]
pub unsafe fn guest_free(ptr: *mut u8, len: u32) {
    if ptr.is_null() || len == 0 {
        return;
    }
    let Ok(layout) = Layout::from_size_align(len as usize, GUEST_ALIGN) else {
        return;
    };
    // SAFETY: the caller guarantees `ptr` is a live allocation from `guest_alloc(len)` with
    // the same layout, so deallocating with that layout is valid.
    unsafe { alloc::alloc::dealloc(ptr, layout) };
}

/// Copy `bytes` into a fresh guest-allocated buffer and return its packed `(ptr, len)`.
///
/// Returns `0` for empty input, lengths or pointers that do not fit the 32-bit wire fields
/// (always the case on 64-bit hosts), or allocation failure. The returned buffer is owned
/// by the caller and must be released with [`guest_free`] / the exported `tzlint_free`.
#[allow(unsafe_code)]
#[must_use]
pub fn copy_to_guest_packed(bytes: &[u8]) -> u64 {
    if bytes.is_empty() {
        return 0;
    }
    let Ok(len) = u32::try_from(bytes.len()) else {
        return 0;
    };
    let ptr = guest_alloc(len);
    if ptr.is_null() {
        return 0;
    }
    let Ok(ptr_u32) = u32::try_from(ptr as usize) else {
        // SAFETY: `ptr` was just allocated by `guest_alloc(len)` and has not been freed.
        unsafe { guest_free(ptr, len) };
        return 0;
    };
    // SAFETY: `ptr` points to a fresh allocation of `bytes.len()` bytes and `bytes` cannot
    // overlap the new allocation.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    tzlint_abi::pack_ptr_len(ptr_u32, len)
}

/// Export the five `tzlint_*` C ABI entry points for a rule implementation.
///
/// The `rule` expression is evaluated on each ABI call; rule instances are stateless (all
/// per-file state lives in the PDK [`Context`]), so this is safe across repeated and
/// concurrent calls.
///
/// ```ignore
/// tzlint_pdk::export_plugin!(
///     rule = MyRule::new(),
///     description = "Short rule description",
///     version = "0.1.0",
/// );
/// ```
#[macro_export]
macro_rules! export_plugin {
    (
        rule = $rule:expr,
        description = $description:expr,
        version = $version:expr $(,)?
    ) => {
        /// Return the plugin ABI version.
        #[unsafe(no_mangle)]
        #[allow(unsafe_code)]
        pub extern "C" fn tzlint_abi_version() -> u32 {
            $crate::__abi::ABI_VERSION
        }

        /// Allocate a host-visible guest buffer of `len` bytes.
        #[unsafe(no_mangle)]
        #[allow(unsafe_code)]
        pub extern "C" fn tzlint_alloc(len: u32) -> u32 {
            let ptr = $crate::guest::guest_alloc(len);
            match u32::try_from(ptr as usize) {
                Ok(addr) => addr,
                Err(_) => {
                    // SAFETY: `ptr` was just allocated by `guest_alloc(len)` and has not
                    // been freed.
                    unsafe { $crate::guest::guest_free(ptr, len) };
                    0
                }
            }
        }

        /// Free a host-visible guest buffer allocated by `tzlint_alloc`.
        ///
        /// # Safety
        ///
        /// `ptr` and `len` must come from a previous `tzlint_alloc(len)` call and must not
        /// have been freed yet.
        #[unsafe(no_mangle)]
        #[allow(unsafe_code)]
        pub unsafe extern "C" fn tzlint_free(ptr: u32, len: u32) {
            // SAFETY: the caller guarantees `(ptr, len)` is a live allocation from
            // `tzlint_alloc(len)`; null or zero-length pairs are a no-op.
            unsafe { $crate::guest::guest_free(ptr as usize as *mut u8, len) };
        }

        /// Return the archived plugin metadata as a packed `(ptr, len)` guest buffer.
        #[unsafe(no_mangle)]
        #[allow(unsafe_code)]
        pub extern "C" fn tzlint_meta() -> u64 {
            let rule = $rule;
            let rule_ref: &dyn $crate::Rule = &rule;
            match $crate::guest::handle_meta(rule_ref, $description, $version) {
                Ok(bytes) => $crate::guest::copy_to_guest_packed(bytes.as_slice()),
                Err(_) => 0,
            }
        }

        /// Lint a file described by a host-written interface directory, returning a packed
        /// `(ptr, len)` guest buffer holding an archived lint response.
        ///
        /// # Safety
        ///
        /// `dir_ptr` and `dir_len` must describe a host-written interface directory whose
        /// `ast-core` payload is a valid `AstCoreV1` archive for the current file.
        #[unsafe(no_mangle)]
        #[allow(unsafe_code)]
        pub unsafe extern "C" fn tzlint_lint(dir_ptr: u32, dir_len: u32) -> u64 {
            let dir_bytes: &[u8] = if dir_ptr == 0 || dir_len == 0 {
                &[]
            } else {
                // SAFETY: the caller guarantees `dir_ptr`/`dir_len` describe a host-written
                // directory buffer valid for `dir_len` bytes for the duration of this call.
                unsafe {
                    core::slice::from_raw_parts(dir_ptr as usize as *const u8, dir_len as usize)
                }
            };
            let rule = $rule;
            let rule_ref: &dyn $crate::Rule = &rule;
            // SAFETY: the caller guarantees `dir_bytes` carries the host-written AST archive.
            let response = unsafe { $crate::guest::handle_lint_dir(rule_ref, dir_bytes) };
            $crate::guest::copy_to_guest_packed(response.as_slice())
        }
    };
}

#[cfg(test)]
mod tests {
    #![allow(unsafe_code)]

    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;
    use std::sync::Mutex;

    use tzlint_abi::wire::ArchivedWireSeverity;
    use tzlint_abi::{InterfaceDirectoryBuilder, read_untrusted_meta, read_untrusted_response};
    use tzlint_ast::morphology::{Lang, access_morphology, to_archive_morphology};
    use tzlint_ast::{Ast, Node, NodeId, NodeKind, OptionNodeId, Span, to_archive};

    use super::*;
    use crate::morphology::MorphologyProvider;
    use crate::{Fix, RuleMeta, Severity, WhitespaceProvider};

    const TEST_TEXT: &str = "# Hi\n\nbody";

    fn sample_ast() -> Ast {
        let nodes = vec![
            Node {
                kind: NodeKind::ROOT,
                span: Span::new(0, 10),
                parent: NodeId(0),
                first_child: OptionNodeId::some(NodeId(1)),
                next_sibling: OptionNodeId::NONE,
            },
            Node {
                kind: NodeKind::HEADING,
                span: Span::new(0, 4),
                parent: NodeId(0),
                first_child: OptionNodeId::some(NodeId(2)),
                next_sibling: OptionNodeId::some(NodeId(3)),
            },
            Node {
                kind: NodeKind::TEXT,
                span: Span::new(2, 4),
                parent: NodeId(1),
                first_child: OptionNodeId::NONE,
                next_sibling: OptionNodeId::NONE,
            },
            Node {
                kind: NodeKind::PARAGRAPH,
                span: Span::new(6, 10),
                parent: NodeId(0),
                first_child: OptionNodeId::some(NodeId(4)),
                next_sibling: OptionNodeId::NONE,
            },
            Node {
                kind: NodeKind::TEXT,
                span: Span::new(6, 10),
                parent: NodeId(3),
                first_child: OptionNodeId::NONE,
                next_sibling: OptionNodeId::NONE,
            },
        ];
        Ast {
            nodes,
            text: String::from(TEST_TEXT),
            root: NodeId(0),
        }
    }

    fn directory_with(entries: &[(&str, u16, u16, &[u8])]) -> AlignedVec {
        let mut builder = InterfaceDirectoryBuilder::new();
        for &(name, major, minor, payload) in entries {
            builder.add(name, major, minor, payload).unwrap();
        }
        builder.finish_aligned().unwrap()
    }

    struct RecordingRule {
        meta: RuleMeta,
        seen: Mutex<Vec<u32>>,
    }

    impl RecordingRule {
        fn new(node_kinds: Vec<NodeKind>) -> Self {
            Self {
                meta: RuleMeta::new("recording", Severity::Warning, node_kinds),
                seen: Mutex::new(Vec::new()),
            }
        }

        fn seen(&self) -> Vec<u32> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl Rule for RecordingRule {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }

        fn check<'ast>(&self, node: NodeRef<'ast>, _cx: &mut Context<'ast>) {
            self.seen.lock().unwrap().push(node.id().0);
        }

        fn finish<'ast>(&self, cx: &mut Context<'ast>) {
            cx.report(Span::new(0, 0), "finished");
        }
    }

    struct TextFixRule {
        meta: RuleMeta,
    }

    impl TextFixRule {
        fn new() -> Self {
            Self {
                meta: RuleMeta::new("text-fix", Severity::Error, vec![NodeKind::TEXT]),
            }
        }
    }

    impl Rule for TextFixRule {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }

        fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
            cx.report_with_fixes(node.span(), "fix me", [Fix::replace(node.span(), "ok")]);
        }
    }

    struct MorphRule {
        meta: RuleMeta,
    }

    impl MorphRule {
        fn new() -> Self {
            Self {
                meta: RuleMeta::new("morph", Severity::Warning, vec![NodeKind::ROOT])
                    .with_morphology(Lang::JA),
            }
        }
    }

    impl Rule for MorphRule {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }

        fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
            cx.report(
                node.span(),
                format!("{} tokens", cx.tokens_of(node.id()).count()),
            );
        }

        fn finish<'ast>(&self, cx: &mut Context<'ast>) {
            cx.report(Span::new(0, 0), "finished");
        }
    }

    struct UnsortedRule {
        meta: RuleMeta,
    }

    impl Rule for UnsortedRule {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }

        fn check<'ast>(&self, _node: NodeRef<'ast>, cx: &mut Context<'ast>) {
            cx.report(Span::new(5, 6), "b");
            cx.report(Span::new(1, 2), "a");
            cx.report(Span::new(1, 2), "a");
            cx.report(Span::new(0, 9), "z");
        }
    }

    #[test]
    fn meta_to_wire_maps_universal_language_and_morphology_rules() {
        let universal = RuleMeta::new("universal", Severity::Error, vec![NodeKind::TEXT]);
        let wire = meta_to_wire(&universal, "desc", "0.1.0");
        assert_eq!(wire.rule_id.as_str(), "universal");
        assert_eq!(wire.description.as_str(), "desc");
        assert_eq!(wire.plugin_version.as_str(), "0.1.0");
        assert_eq!(wire.default_severity, WireSeverity::Error);
        assert_eq!(wire.applicability, WireApplicability::Universal);
        assert_eq!(wire.node_kinds, vec![NodeKind::TEXT]);
        assert_eq!(
            wire.requires_interfaces,
            vec![InterfaceRequirement {
                name: String::from(IFACE_AST_CORE),
                major: AST_CORE_MAJOR,
                minor: 0,
            }]
        );

        let scoped = RuleMeta::new("scoped", Severity::Warning, vec![NodeKind::PARAGRAPH])
            .for_language(Lang::JA)
            .for_language(Lang::KO);
        let wire = meta_to_wire(&scoped, "scoped", "0.2.0");
        assert_eq!(
            wire.applicability,
            WireApplicability::Languages(vec![Lang::JA, Lang::KO])
        );
        assert_eq!(wire.requires_interfaces.len(), 1);

        let morph =
            RuleMeta::new("morph", Severity::Info, vec![NodeKind::TEXT]).with_morphology(Lang::JA);
        let wire = meta_to_wire(&morph, "morph", "0.3.0");
        assert_eq!(
            wire.applicability,
            WireApplicability::Languages(vec![Lang::JA])
        );
        assert_eq!(wire.default_severity, WireSeverity::Info);
        assert_eq!(
            wire.requires_interfaces,
            vec![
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
            ]
        );
    }

    #[test]
    fn run_rule_on_ast_visits_preorder_filters_kinds_and_runs_finish() {
        let bytes = to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();

        let all_kinds = RecordingRule::new(vec![
            NodeKind::ROOT,
            NodeKind::HEADING,
            NodeKind::TEXT,
            NodeKind::PARAGRAPH,
        ]);
        let diagnostics = run_rule_on_ast(&all_kinds, ast, None);
        assert_eq!(all_kinds.seen(), vec![0, 1, 2, 3, 4]);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].message, "finished");

        let text_only = RecordingRule::new(vec![NodeKind::TEXT]);
        let diagnostics = run_rule_on_ast(&text_only, ast, None);
        assert_eq!(text_only.seen(), vec![2, 4]);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].message, "finished");
    }

    #[test]
    fn run_rule_on_ast_gates_morphology_rules() {
        let bytes = to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();
        let rule = MorphRule::new();

        // Without a table the rule is fully dormant: no check, no finish.
        assert!(run_rule_on_ast(&rule, ast, None).is_empty());

        let table = WhitespaceProvider::new(Lang::JA)
            .analyze("hello world", 0, NodeId(0))
            .unwrap();
        let mbytes = to_archive_morphology(&table).unwrap();
        let morphology = access_morphology(&mbytes).unwrap();

        let diagnostics = run_rule_on_ast(&rule, ast, Some(morphology));
        assert_eq!(diagnostics.len(), 2);
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message == "2 tokens")
        );
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message == "finished")
        );
    }

    #[test]
    fn run_rule_on_ast_sorts_diagnostics_stably() {
        let bytes = to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();
        let rule = UnsortedRule {
            meta: RuleMeta::new("unsorted", Severity::Warning, vec![NodeKind::ROOT]),
        };
        let diagnostics = run_rule_on_ast(&rule, ast, None);
        let keys: Vec<_> = diagnostics
            .iter()
            .map(|diagnostic| diagnostic.sort_key())
            .collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
        assert_eq!(
            diagnostics
                .iter()
                .map(|diagnostic| diagnostic.message.as_str())
                .collect::<Vec<_>>(),
            vec!["z", "a", "a", "b"]
        );
    }

    #[test]
    fn run_rule_on_ast_is_cycle_safe_on_malformed_links() {
        let ast = Ast {
            nodes: vec![
                Node {
                    kind: NodeKind::ROOT,
                    span: Span::new(0, 1),
                    parent: NodeId(0),
                    first_child: OptionNodeId::some(NodeId(1)),
                    next_sibling: OptionNodeId::NONE,
                },
                Node {
                    kind: NodeKind::PARAGRAPH,
                    span: Span::new(0, 1),
                    parent: NodeId(0),
                    first_child: OptionNodeId::some(NodeId(2)),
                    next_sibling: OptionNodeId::NONE,
                },
                Node {
                    kind: NodeKind::TEXT,
                    span: Span::new(0, 1),
                    parent: NodeId(1),
                    first_child: OptionNodeId::some(NodeId(1)),
                    next_sibling: OptionNodeId::NONE,
                },
            ],
            text: String::from("x"),
            root: NodeId(0),
        };
        let bytes = to_archive(&ast).unwrap();
        let archived = tzlint_ast::access(&bytes).unwrap();
        let rule = RecordingRule::new(vec![NodeKind::PARAGRAPH]);
        let diagnostics = run_rule_on_ast(&rule, archived, None);
        assert_eq!(rule.seen(), vec![1]);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].message, "finished");
    }

    #[test]
    fn handle_meta_encodes_readable_metadata() {
        let rule = TextFixRule::new();
        let bytes = handle_meta(&rule, "Meta test rule", "0.2.0").unwrap();
        let archived = read_untrusted_meta(bytes.as_slice()).unwrap();
        assert_eq!(archived.rule_id.as_ref(), "text-fix");
        assert_eq!(archived.description.as_ref(), "Meta test rule");
        assert_eq!(archived.plugin_version.as_ref(), "0.2.0");
        assert!(matches!(
            archived.default_severity,
            ArchivedWireSeverity::Error
        ));
        assert_eq!(archived.node_kinds.len(), 1);
        assert_eq!(archived.requires_interfaces.len(), 1);
        assert_eq!(
            archived.requires_interfaces[0].name.as_ref(),
            IFACE_AST_CORE
        );
    }

    #[test]
    fn handle_lint_dir_round_trips_ast_diagnostics_and_fixes() {
        let ast_bytes = to_archive(&sample_ast()).unwrap();
        let dir = directory_with(&[(IFACE_AST_CORE, AST_CORE_MAJOR, 0, ast_bytes.as_slice())]);
        let rule = TextFixRule::new();

        let response_bytes = unsafe { handle_lint_dir(&rule, dir.as_slice()) };
        let response = read_untrusted_response(response_bytes.as_slice()).unwrap();

        assert!(response.error.as_ref().is_none());
        assert_eq!(response.diagnostics.len(), 2);
        let first = &response.diagnostics[0];
        assert_eq!(first.rule_id.as_ref(), "text-fix");
        assert_eq!(first.message.as_ref(), "fix me");
        assert_eq!(first.span.get(), Span::new(2, 4));
        assert!(matches!(first.severity, ArchivedWireSeverity::Error));
        assert_eq!(first.fixes.len(), 1);
        let fix = &first.fixes[0];
        assert_eq!(fix.span.get(), Span::new(2, 4));
        assert_eq!(fix.replacement.as_ref(), "ok");
    }

    #[test]
    fn handle_lint_dir_reads_optional_morphology_table() {
        let ast_bytes = to_archive(&sample_ast()).unwrap();
        let table = WhitespaceProvider::new(Lang::JA)
            .analyze("hello world", 0, NodeId(0))
            .unwrap();
        let morph_bytes = to_archive_morphology(&table).unwrap();
        let rule = MorphRule::new();

        let dir = directory_with(&[
            (IFACE_AST_CORE, AST_CORE_MAJOR, 0, ast_bytes.as_slice()),
            (
                IFACE_MORPHOLOGY,
                MORPHOLOGY_MAJOR,
                0,
                morph_bytes.as_slice(),
            ),
        ]);
        let response_bytes = unsafe { handle_lint_dir(&rule, dir.as_slice()) };
        let response = read_untrusted_response(response_bytes.as_slice()).unwrap();
        assert!(response.error.as_ref().is_none());
        assert_eq!(response.diagnostics.len(), 2);
        assert!(
            response
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.as_ref() == "2 tokens")
        );

        // Without the optional table, the morphology rule is skipped but the call succeeds.
        let only_ast = directory_with(&[(IFACE_AST_CORE, AST_CORE_MAJOR, 0, ast_bytes.as_slice())]);
        let response_bytes = unsafe { handle_lint_dir(&rule, only_ast.as_slice()) };
        let response = read_untrusted_response(response_bytes.as_slice()).unwrap();
        assert!(response.error.as_ref().is_none());
        assert!(response.diagnostics.is_empty());
    }

    #[test]
    fn handle_lint_dir_encodes_parse_and_boundary_errors() {
        let rule = TextFixRule::new();

        for bad_dir in [&[][..], &[0xFFu8; 32][..]] {
            let response_bytes = unsafe { handle_lint_dir(&rule, bad_dir) };
            let response = read_untrusted_response(response_bytes.as_slice()).unwrap();
            assert!(response.diagnostics.is_empty());
            assert!(response.error.as_ref().is_some());
        }

        // Valid directory but missing `ast-core`.
        let missing = directory_with(&[(IFACE_MORPHOLOGY, MORPHOLOGY_MAJOR, 0, b"")]);
        let response_bytes = unsafe { handle_lint_dir(&rule, missing.as_slice()) };
        let response = read_untrusted_response(response_bytes.as_slice()).unwrap();
        assert!(response.error.as_ref().is_some());

        // Valid ast-core but corrupted morphology is caught by checked validation.
        let ast_bytes = to_archive(&sample_ast()).unwrap();
        let corrupted_morph = directory_with(&[
            (IFACE_AST_CORE, AST_CORE_MAJOR, 0, ast_bytes.as_slice()),
            (IFACE_MORPHOLOGY, MORPHOLOGY_MAJOR, 0, &[0xFFu8; 8]),
        ]);
        let response_bytes = unsafe { handle_lint_dir(&rule, corrupted_morph.as_slice()) };
        let response = read_untrusted_response(response_bytes.as_slice()).unwrap();
        assert!(response.error.as_ref().is_some());
    }

    #[test]
    fn guest_alloc_and_free_round_trip_with_alignment() {
        assert!(guest_alloc(0).is_null());
        let len = 64u32;
        let ptr = guest_alloc(len);
        let Some(nn) = core::ptr::NonNull::new(ptr) else {
            panic!("guest_alloc({len}) returned null");
        };
        assert_eq!((nn.as_ptr() as usize) % GUEST_ALIGN, 0);
        assert_eq!(GUEST_ALIGN, tzlint_abi::DIR_PAYLOAD_ALIGN);
        unsafe {
            nn.write(0xAB);
            assert_eq!(nn.read(), 0xAB);
            guest_free(nn.as_ptr(), len);
            guest_free(core::ptr::null_mut(), 0);
            guest_free(core::ptr::null_mut(), 16);
        }

        assert_eq!(copy_to_guest_packed(&[]), 0);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(copy_to_guest_packed(&[1, 2, 3]), 0);
        #[cfg(target_pointer_width = "32")]
        {
            let packed = copy_to_guest_packed(&[1, 2, 3]);
            let (ptr, len) = tzlint_abi::unpack_ptr_len(packed);
            assert_eq!(len, 3);
            assert_ne!(ptr, 0);
            let slice = unsafe { core::slice::from_raw_parts(ptr as usize as *const u8, 3) };
            assert_eq!(slice, &[1, 2, 3]);
            unsafe { guest_free(ptr as usize as *mut u8, len) };
        }
    }

    mod macro_export {
        use super::{Context, NodeRef, Rule, RuleMeta, Severity};
        use tzlint_ast::NodeKind;

        struct MacroRule {
            meta: RuleMeta,
        }

        impl MacroRule {
            fn new() -> Self {
                Self {
                    meta: RuleMeta::new("macro-rule", Severity::Hint, vec![NodeKind::ROOT]),
                }
            }
        }

        impl Rule for MacroRule {
            fn meta(&self) -> &RuleMeta {
                &self.meta
            }

            fn check<'ast>(&self, _node: NodeRef<'ast>, _cx: &mut Context<'ast>) {}
        }

        crate::export_plugin!(
            rule = MacroRule::new(),
            description = "Macro compile test",
            version = "0.1.0",
        );

        #[test]
        fn exported_functions_are_callable() {
            assert_eq!(tzlint_abi_version(), crate::__abi::ABI_VERSION);
            let ptr = tzlint_alloc(16);
            unsafe {
                tzlint_free(ptr, 16);
                let _ = tzlint_lint(0, 0);
            }
            let _ = tzlint_meta();
        }
    }
}
