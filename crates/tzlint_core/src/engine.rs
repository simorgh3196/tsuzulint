//! The single-traversal, multi-visitor lint engine.

use tzlint_ast::morphology::ArchivedMorphologyV1;
use tzlint_ast::{ArchivedAst, NodeId};
use tzlint_pdk::{Context, Diagnostic, DocIndex, NodeRef, Rule};

const KIND_COUNT: usize = tzlint_ast::NodeKind::COUNT as usize;
const _: () = assert!(KIND_COUNT <= u64::BITS as usize);

/// Reusable scratch buffers for repeated [`EnginePlan::lint_into`] calls (for example, once per
/// CSV cell). The buffers are `'static` (`NodeId`/`bool`), so they can be cleared and reused
/// across different ASTs without re-allocating.
#[derive(Default)]
pub struct EngineScratch {
    visited: Vec<bool>,
    stack: Vec<NodeId>,
}

/// A pre-indexed rule dispatch plan, built once and reused across many documents.
///
/// Building the plan hoists each rule's metadata and pre-computes the node-kind dispatch tables
/// once. [`Engine::lint`] builds a plan for a single document; region-based processors (CSV/TSV)
/// build one per region and reuse it for every cell, avoiding a per-cell rebuild of metadata and
/// dispatch tables.
pub struct EnginePlan<'a> {
    rules: &'a [&'a dyn Rule],
    metas: Vec<&'a tzlint_pdk::RuleMeta>,
    has_morph_rules: bool,
    by_kind: [Vec<usize>; KIND_COUNT],
    other_kind_rules: Vec<usize>,
    kind_mask: u64,
}

impl<'a> EnginePlan<'a> {
    /// Build a reusable plan from `rules`.
    ///
    /// Rules are pre-indexed by the node kinds they visit so each visited node dispatches only to
    /// its registered rules instead of scanning every rule. Unknown open-enum kinds
    /// (`>= NodeKind::COUNT`) go into `other_kind_rules` to preserve forward compatibility.
    #[must_use]
    pub fn new(rules: &'a [&'a dyn Rule]) -> Self {
        let metas: Vec<&'a tzlint_pdk::RuleMeta> = rules.iter().map(|rule| rule.meta()).collect();
        let has_morph_rules = metas.iter().any(|meta| meta.needs_morphology());

        let mut by_kind: [Vec<usize>; KIND_COUNT] = core::array::from_fn(|_| Vec::new());
        let mut other_kind_rules: Vec<usize> = Vec::new();
        let mut kind_mask: u64 = 0;
        for (index, meta) in metas.iter().enumerate() {
            for &kind in &meta.node_kinds {
                let raw = kind.as_u32() as usize;
                if let Some(bucket) = by_kind.get_mut(raw) {
                    if !bucket.contains(&index) {
                        bucket.push(index);
                    }
                    kind_mask |= 1u64 << raw;
                } else if !other_kind_rules.contains(&index) {
                    other_kind_rules.push(index);
                }
            }
        }

        Self {
            rules,
            metas,
            has_morph_rules,
            by_kind,
            other_kind_rules,
            kind_mask,
        }
    }

    /// The rules this plan was built from.
    #[must_use]
    pub fn rules(&self) -> &'a [&'a dyn Rule] {
        self.rules
    }

    /// A rule that needs morphology runs only when a table is available; otherwise it is
    /// inactive and contributes nothing. This gates both `check` and `finish` for the rule, so a
    /// skipped rule never observes the document at all. This is a boolean presence gate: matching
    /// a rule's `required_lang()` against the table's languages is intentionally deferred to the
    /// M2h provider registry (which provisions only the languages enabled rules need), so
    /// `required_lang()` is not consulted here yet.
    fn is_active(&self, index: usize, has_morphology: bool) -> bool {
        has_morphology
            || !self.has_morph_rules
            || self
                .metas
                .get(index)
                .is_some_and(|meta| !meta.needs_morphology())
    }

    /// Lint an archived AST with this plan, returning diagnostics in the stable total order
    /// `(span.start, span.end, rule_id, message)` — independent of traversal/scheduling.
    #[must_use]
    pub fn lint(
        &self,
        ast: &ArchivedAst,
        morphology: Option<&ArchivedMorphologyV1>,
    ) -> Vec<Diagnostic> {
        let mut scratch = EngineScratch::default();
        let mut diagnostics = Vec::new();
        self.lint_into(ast, morphology, &mut scratch, &mut diagnostics);
        diagnostics
    }

    /// Lint `ast`, appending diagnostics into `out` in the stable total order for this document.
    ///
    /// `scratch` reuses the walk's visited bitmap and node stack across calls. `out` is not
    /// cleared; the diagnostics appended by this call are sorted before returning.
    pub fn lint_into(
        &self,
        ast: &ArchivedAst,
        morphology: Option<&ArchivedMorphologyV1>,
        scratch: &mut EngineScratch,
        out: &mut Vec<Diagnostic>,
    ) {
        // Single left-to-right pre-order walk, collecting the document order once. A `visited`
        // bitmap makes it cycle-safe and bounds total work to the node count, so a malformed
        // archive — whose links `access` validates as bytes but not as a graph — can neither
        // loop nor OOM here. The collected order also feeds the shared [`DocIndex`].
        let mut preorder: Vec<NodeId> = Vec::with_capacity(ast.len());
        if let Some(root) = NodeRef::root(ast) {
            scratch.visited.clear();
            scratch.visited.resize(ast.len(), false);
            if let Some(slot) = scratch.visited.get_mut(root.id().0 as usize) {
                *slot = true;
            }
            scratch.stack.clear();
            scratch.stack.push(root.id());
            while let Some(id) = scratch.stack.pop() {
                preorder.push(id);
                let Some(node) = NodeRef::at(ast, id) else {
                    continue;
                };
                let start = scratch.stack.len();
                for child in node.children() {
                    let child_id = child.id();
                    if let Some(slot) = scratch.visited.get_mut(child_id.0 as usize)
                        && !*slot
                    {
                        *slot = true;
                        scratch.stack.push(child_id);
                    }
                }
                // Reverse just the newly pushed siblings so the LIFO stack pops them
                // left-to-right (true pre-order traversal).
                if let Some(tail) = scratch.stack.get_mut(start..) {
                    tail.reverse();
                }
            }
        }
        let doc_index = DocIndex::build(ast, preorder);

        // One context per rule. Morphology is attached only to the rules that asked for it
        // (capability-scoped): a rule that did not declare it never sees the table. Every rule
        // also receives the shared document index for zero-copy line/order lookups.
        let has_morphology = morphology.is_some();
        let mut contexts: Vec<Context> = self
            .metas
            .iter()
            .map(|meta| {
                let cx = Context::new(ast, meta.id.clone(), meta.default_severity)
                    .with_doc_index(&doc_index);
                match morphology {
                    Some(table) if meta.uses_morphology() => cx.with_morphology(table),
                    _ => cx,
                }
            })
            .collect();

        for &id in doc_index.preorder() {
            let Some(node) = NodeRef::at(ast, id) else {
                continue;
            };
            let kind = node.kind();
            let raw = kind.as_u32() as usize;
            if raw < KIND_COUNT {
                if self.kind_mask & (1u64 << raw) != 0
                    && let Some(bucket) = self.by_kind.get(raw)
                {
                    for &index in bucket {
                        if !self.is_active(index, has_morphology) {
                            continue;
                        }
                        if let (Some(rule), Some(cx)) =
                            (self.rules.get(index).copied(), contexts.get_mut(index))
                        {
                            rule.check(node, cx);
                        }
                    }
                }
            } else {
                for &index in &self.other_kind_rules {
                    if !self.is_active(index, has_morphology) {
                        continue;
                    }
                    if self.metas.get(index).is_some_and(|meta| meta.visits(kind))
                        && let (Some(rule), Some(cx)) =
                            (self.rules.get(index).copied(), contexts.get_mut(index))
                    {
                        rule.check(node, cx);
                    }
                }
            }
        }

        // Cross-node finalize, then aggregate and sort into the stable total order. A skipped
        // (inactive) rule's `finish` is skipped too, so it stays entirely dormant.
        for (index, cx) in contexts.iter_mut().enumerate() {
            if self.is_active(index, has_morphology)
                && let Some(rule) = self.rules.get(index).copied()
            {
                rule.finish(cx);
            }
        }
        let before = out.len();
        for cx in contexts {
            out.extend(cx.into_diagnostics());
        }
        if let Some(added) = out.get_mut(before..) {
            added.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
        }
    }
}

/// The lint engine. Stateless (config/rule-registry land later); the one dispatch
/// entry point for CLI, LSP, native, and (future) plugin rules.
pub struct Engine;

impl Engine {
    /// Lint an archived AST with `rules`, returning diagnostics in the stable total order
    /// `(span.start, span.end, rule_id, message)` — independent of traversal/scheduling.
    ///
    /// Native rules share **one** pre-order traversal: the AST is walked once and, at each
    /// node, only the rules whose [`node_kinds`](tzlint_pdk::RuleMeta) include that node's
    /// kind are invoked. Each rule keeps its own [`Context`] across the walk; every rule's
    /// `finish` runs once afterwards. The walk is iterative, so even a deeply nested tree
    /// cannot overflow the stack here.
    ///
    /// `morphology` is the document's token table, when one is available. A rule that declares
    /// [`with_morphology`](tzlint_pdk::RuleMeta::with_morphology) reads it through its
    /// [`Context`]; the table is attached only to those rules' contexts (others never see it).
    /// When `morphology` is `None`, a rule that requires it is **skipped entirely** — neither its
    /// `check` nor its `finish` runs — rather than being fed an empty table and reporting nothing
    /// (or worse, spurious) findings. Rules that need no morphology are unaffected either way.
    #[must_use]
    pub fn lint<'a>(
        ast: &ArchivedAst,
        morphology: Option<&ArchivedMorphologyV1>,
        rules: &'a [&'a dyn Rule],
    ) -> Vec<Diagnostic> {
        EnginePlan::new(rules).lint(ast, morphology)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;
    use tzlint_ast::morphology::{Lang, access_morphology, to_archive_morphology};
    use tzlint_ast::{Ast, Node, NodeId, NodeKind, OptionNodeId, Span};
    use tzlint_pdk::{RuleMeta, Severity};

    /// Reports `message` at every node of `kind`.
    struct FlagKind {
        meta: RuleMeta,
        message: &'static str,
    }
    impl FlagKind {
        fn new(id: &str, kind: NodeKind, message: &'static str) -> Self {
            FlagKind {
                meta: RuleMeta::new(id, Severity::Warning, vec![kind]),
                message,
            }
        }
    }
    impl Rule for FlagKind {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }
        fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
            cx.report(node.span(), self.message);
        }
    }

    /// A document-level rule: registers for `ROOT` (its `check` is a no-op — the work is
    /// cross-node), then in `finish` walks the whole tree from `cx.ast()` (the
    /// subtree-self-traversal pattern) and reports the count once. State lives in locals,
    /// never in `&self`.
    struct CountNodes {
        meta: RuleMeta,
    }
    impl Rule for CountNodes {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }
        fn check<'ast>(&self, _node: NodeRef<'ast>, _cx: &mut Context<'ast>) {}
        fn finish<'ast>(&self, cx: &mut Context<'ast>) {
            let mut count = 0u32;
            let mut stack: Vec<NodeRef> = NodeRef::root(cx.ast()).into_iter().collect();
            while let Some(node) = stack.pop() {
                count += 1;
                stack.extend(node.children());
            }
            cx.report(Span::new(0, 0), format!("{count} nodes"));
        }
    }

    /// A morphology-reading rule: declares [`with_morphology`](RuleMeta::with_morphology) and, at
    /// each visited node, reports how many tokens the table holds for it. The engine skips it
    /// entirely when no morphology table is available, rather than feeding it an empty one.
    struct MorphPeek {
        meta: RuleMeta,
    }
    impl MorphPeek {
        fn new(id: &str) -> Self {
            MorphPeek {
                meta: RuleMeta::new(id, Severity::Warning, vec![NodeKind::ROOT])
                    .with_morphology(Lang::JA),
            }
        }
    }
    impl Rule for MorphPeek {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }
        fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
            let n = cx.tokens_of(node.id()).count();
            cx.report(node.span(), format!("{n} tokens"));
        }
    }

    /// A morphology-requiring rule whose work is in `finish` (so it tests that a skipped rule's
    /// `finish` is skipped too, not just its `check`).
    struct MorphFinish {
        meta: RuleMeta,
    }
    impl MorphFinish {
        fn new(id: &str) -> Self {
            MorphFinish {
                meta: RuleMeta::new(id, Severity::Warning, vec![NodeKind::ROOT])
                    .with_morphology(Lang::JA),
            }
        }
    }
    impl Rule for MorphFinish {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }
        fn check<'ast>(&self, _node: NodeRef<'ast>, _cx: &mut Context<'ast>) {}
        fn finish<'ast>(&self, cx: &mut Context<'ast>) {
            cx.report(Span::new(0, 0), "finished");
        }
    }

    /// An optional-morphology rule: declares [`with_optional_morphology`](RuleMeta::with_optional_morphology)
    /// and reports how many tokens it observes, while always running (even without a table).
    struct OptionalMorphPeek {
        meta: RuleMeta,
    }
    impl OptionalMorphPeek {
        fn new(id: &str) -> Self {
            OptionalMorphPeek {
                meta: RuleMeta::new(id, Severity::Warning, vec![NodeKind::ROOT])
                    .with_optional_morphology(Lang::JA),
            }
        }
    }
    impl Rule for OptionalMorphPeek {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }
        fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
            cx.report(
                node.span(),
                format!(
                    "optional morph={} tokens={}",
                    cx.morphology().is_some(),
                    cx.tokens_of(node.id()).count()
                ),
            );
        }
    }

    /// A rule that does NOT declare morphology but still *reads* its context, reporting what it
    /// observes. It pins the capability-scoping invariant: even when a table is passed to the
    /// engine, a non-declaring rule must see `morphology() == None` and no tokens.
    struct PlainObserver {
        meta: RuleMeta,
    }
    impl PlainObserver {
        fn new(id: &str) -> Self {
            PlainObserver {
                meta: RuleMeta::new(id, Severity::Warning, vec![NodeKind::ROOT]),
            }
        }
    }
    impl Rule for PlainObserver {
        fn meta(&self) -> &RuleMeta {
            &self.meta
        }
        fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
            cx.report(
                node.span(),
                format!(
                    "observed morph={} tokens={}",
                    cx.morphology().is_some(),
                    cx.tokens_of(node.id()).count()
                ),
            );
        }
    }

    fn archive(src: &str) -> tzlint_ast::AlignedVec {
        tzlint_ast::to_archive(&parse(src).unwrap()).unwrap()
    }

    /// An archived morphology table holding `count` tokens, all keyed to the root (`NodeId(0)`).
    fn morphology_on_root(count: u32) -> tzlint_ast::AlignedVec {
        use tzlint_ast::morphology::{MorphologyBuilder, Tagset, TokenAttrs};
        let mut builder = MorphologyBuilder::new();
        for i in 0..count {
            builder.push_token(
                TokenAttrs {
                    node: NodeId(0),
                    surface: Span::new(i, i + 1),
                    lang: Lang::JA,
                    tagset: Tagset::NONE,
                    flags: 0,
                },
                None,
                None,
                &[],
            );
        }
        to_archive_morphology(&builder.finish()).unwrap()
    }

    #[test]
    fn dispatches_only_to_registered_kinds() {
        // "# H\n\nbody" → Root, Heading, Text("H"), Paragraph, Text("body").
        let bytes = archive("# H\n\nbody");
        let ast = tzlint_ast::access(&bytes).unwrap();

        let text_rule = FlagKind::new("flag-text", NodeKind::TEXT, "text");
        let heading_rule = FlagKind::new("flag-heading", NodeKind::HEADING, "heading");
        let diags = Engine::lint(ast, None, &[&text_rule, &heading_rule]);

        // 2 Text nodes + 1 Heading = 3 diagnostics.
        assert_eq!(diags.len(), 3);
        assert_eq!(diags.iter().filter(|d| d.message == "text").count(), 2);
        assert_eq!(diags.iter().filter(|d| d.message == "heading").count(), 1);
    }

    #[test]
    fn output_is_in_stable_sorted_order() {
        let bytes = archive("# H\n\nbody");
        let ast = tzlint_ast::access(&bytes).unwrap();
        // Two rules over the same kind produce diagnostics at the same spans; sorting must
        // be deterministic by (start, end, rule_id, message).
        let a = FlagKind::new("a-rule", NodeKind::TEXT, "msg");
        let b = FlagKind::new("b-rule", NodeKind::TEXT, "msg");
        let diags = Engine::lint(ast, None, &[&b, &a]); // pass b first on purpose
        let keys: Vec<_> = diags
            .iter()
            .map(|d| (d.span.start, d.rule_id.as_str()))
            .collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted, "diagnostics must come out sorted");
    }

    #[test]
    fn finish_emits_a_document_level_diagnostic() {
        let bytes = archive("# H\n\nbody");
        let ast = tzlint_ast::access(&bytes).unwrap();
        let counter = CountNodes {
            meta: RuleMeta::new("count", Severity::Info, vec![NodeKind::ROOT]),
        };
        let diags = Engine::lint(ast, None, &[&counter]);
        // check() is a no-op called once at the root; finish() walks the whole tree:
        // Root + Heading + Text + Paragraph + Text = 5.
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].message, "5 nodes");
    }

    #[test]
    fn no_rules_yields_no_diagnostics() {
        let bytes = archive("text");
        let ast = tzlint_ast::access(&bytes).unwrap();
        assert!(Engine::lint(ast, None, &[]).is_empty());
    }

    #[test]
    fn lint_on_a_rootless_archive_is_safe() {
        // A degenerate archive whose root index has no node: the walk is skipped, no panic.
        let bytes = tzlint_ast::to_archive(&Ast {
            nodes: vec![],
            text: String::new(),
            root: NodeId(0),
        })
        .unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();
        let rule = FlagKind::new("flag-text", NodeKind::TEXT, "text");
        assert!(Engine::lint(ast, None, &[&rule]).is_empty());
    }

    #[test]
    fn visits_sibling_paragraphs_in_left_to_right_preorder() {
        use std::sync::Mutex;

        struct RecordParagraphs {
            meta: RuleMeta,
            seen: Mutex<Vec<u32>>,
        }
        impl Rule for RecordParagraphs {
            fn meta(&self) -> &RuleMeta {
                &self.meta
            }
            fn check<'ast>(&self, node: NodeRef<'ast>, _cx: &mut Context<'ast>) {
                if let Ok(mut seen) = self.seen.lock() {
                    seen.push(node.span().start);
                }
            }
        }

        let bytes = archive("first\n\nsecond");
        let ast = tzlint_ast::access(&bytes).unwrap();
        let rule = RecordParagraphs {
            meta: RuleMeta::new("record-para", Severity::Warning, vec![NodeKind::PARAGRAPH]),
            seen: Mutex::new(Vec::new()),
        };
        let diags = Engine::lint(ast, None, &[&rule]);
        assert!(diags.is_empty());
        let seen = rule.seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "two sibling paragraphs visited");
        assert!(
            seen[0] < seen[1],
            "left paragraph visited before right: {seen:?}"
        );
    }

    #[test]
    fn unknown_open_enum_node_kind_still_dispatches() {
        let unknown = NodeKind::from_u32(999);
        let ast = Ast {
            nodes: vec![Node {
                kind: unknown,
                span: Span::new(0, 1),
                parent: NodeId(0),
                first_child: OptionNodeId::NONE,
                next_sibling: OptionNodeId::NONE,
            }],
            text: "x".into(),
            root: NodeId(0),
        };
        let bytes = tzlint_ast::to_archive(&ast).unwrap();
        let archived = tzlint_ast::access(&bytes).unwrap();
        let rule = FlagKind::new("unknown-kind", unknown, "unknown");
        let diags = Engine::lint(archived, None, &[&rule]);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].message, "unknown");
    }

    #[test]
    fn threads_the_morphology_table_into_a_requesting_rule() {
        let bytes = archive("word");
        let ast = tzlint_ast::access(&bytes).unwrap();
        let mbytes = morphology_on_root(2); // 2 tokens keyed to the root
        let morph = access_morphology(&mbytes).unwrap();

        let rule = MorphPeek::new("peek");
        let diags = Engine::lint(ast, Some(morph), &[&rule]);
        // The rule visited the root, read the table through its context, and saw both tokens.
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].message, "2 tokens");
    }

    #[test]
    fn skips_a_morphology_rule_when_no_table_is_available() {
        let bytes = archive("word");
        let ast = tzlint_ast::access(&bytes).unwrap();

        let morph_rule = MorphPeek::new("peek"); // needs morphology
        let plain = FlagKind::new("flag-text", NodeKind::TEXT, "text"); // does not
        let diags = Engine::lint(ast, None, &[&morph_rule, &plain]);

        // The morphology rule is skipped entirely (no "N tokens" diagnostic, nothing under its id),
        // while the plain rule runs exactly as before.
        assert!(diags.iter().all(|d| d.rule_id.as_str() != "peek"));
        assert!(diags.iter().any(|d| d.rule_id.as_str() == "flag-text"));
    }

    #[test]
    fn a_skipped_morphology_rule_does_not_run_its_finish() {
        let bytes = archive("word");
        let ast = tzlint_ast::access(&bytes).unwrap();
        let rule = MorphFinish::new("mf");

        // Absent table → the rule is inactive, so even its `finish` must not emit.
        assert!(Engine::lint(ast, None, &[&rule]).is_empty());

        // Present table (even an empty one) → the rule is active and `finish` runs.
        let mbytes = morphology_on_root(0);
        let morph = access_morphology(&mbytes).unwrap();
        let diags = Engine::lint(ast, Some(morph), &[&rule]);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].message, "finished");
    }

    #[test]
    fn a_non_morphology_rule_runs_whether_or_not_a_table_is_present() {
        let bytes = archive("# H\n\nbody");
        let ast = tzlint_ast::access(&bytes).unwrap();
        let rule = FlagKind::new("flag-text", NodeKind::TEXT, "text");

        let without = Engine::lint(ast, None, &[&rule]);
        let mbytes = morphology_on_root(3);
        let morph = access_morphology(&mbytes).unwrap();
        let with = Engine::lint(ast, Some(morph), &[&rule]);

        // A rule that never declared morphology is unaffected by the table's presence.
        assert_eq!(without.len(), 2);
        assert_eq!(with.len(), without.len());
        assert!(with.iter().all(|d| d.message == "text"));
    }

    #[test]
    fn optional_morphology_rule_runs_without_a_table_and_observes_none() {
        let bytes = archive("word");
        let ast = tzlint_ast::access(&bytes).unwrap();
        let rule = OptionalMorphPeek::new("opt");

        let diags = Engine::lint(ast, None, &[&rule]);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].message, "optional morph=false tokens=0");
    }

    #[test]
    fn optional_morphology_rule_sees_the_table_when_present() {
        let bytes = archive("word");
        let ast = tzlint_ast::access(&bytes).unwrap();
        let mbytes = morphology_on_root(2);
        let morph = access_morphology(&mbytes).unwrap();
        let rule = OptionalMorphPeek::new("opt");

        let diags = Engine::lint(ast, Some(morph), &[&rule]);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].message, "optional morph=true tokens=2");
    }

    #[test]
    fn optional_morphology_does_not_leak_to_unrelated_surface_rules() {
        let bytes = archive("word");
        let ast = tzlint_ast::access(&bytes).unwrap();
        let mbytes = morphology_on_root(2);
        let morph = access_morphology(&mbytes).unwrap();
        let optional = OptionalMorphPeek::new("opt");
        let plain = PlainObserver::new("plain");

        let diags = Engine::lint(ast, Some(morph), &[&optional, &plain]);
        let msg = |id: &str| {
            diags
                .iter()
                .find(|d| d.rule_id.as_str() == id)
                .map(|d| d.message.as_str())
        };
        assert_eq!(msg("opt"), Some("optional morph=true tokens=2"));
        assert_eq!(msg("plain"), Some("observed morph=false tokens=0"));
    }

    #[test]
    fn morphology_is_routed_per_rule_across_a_mixed_rule_set_with_a_present_table() {
        // The realistic shape: several rules in one walk with the table available — two distinct
        // morphology rules (check-based and finish-based) interleaved with non-declaring rules.
        // This pins, in a single call: (a) each morphology rule gets its own table-attached
        // context (index alignment across multiple active rules), and (b) capability-scoping —
        // a non-declaring rule must NOT see the table even though it was passed to the engine.
        let bytes = archive("word");
        let ast = tzlint_ast::access(&bytes).unwrap();
        let mbytes = morphology_on_root(2);
        let morph = access_morphology(&mbytes).unwrap();

        let peek = MorphPeek::new("peek"); // declares morphology, check-based
        let plain = PlainObserver::new("plain"); // declares nothing, but reads its context
        let finish = MorphFinish::new("mf"); // declares morphology, finish-based
        let diags = Engine::lint(ast, Some(morph), &[&peek, &plain, &finish]);

        let msg = |id: &str| {
            diags
                .iter()
                .find(|d| d.rule_id.as_str() == id)
                .map(|d| d.message.as_str())
        };
        // Both morphology rules ran and saw the attached table; the finish-based one fired too.
        assert_eq!(msg("peek"), Some("2 tokens"));
        assert_eq!(msg("mf"), Some("finished"));
        // The non-declaring rule ran but observed an empty (None) context — the table was NOT
        // attached to it. (If the engine's `if meta.needs_morphology()` scope guard were dropped,
        // this would read `morph=true tokens=2` and the assertion would fail.)
        assert_eq!(msg("plain"), Some("observed morph=false tokens=0"));
    }

    #[test]
    fn the_walk_is_cycle_safe_on_a_malformed_archive() {
        // A byte-valid but malformed archive whose child links form a cycle: node 2's first_child
        // points back to node 1, which the walk has already visited. `access` validates byte types
        // but not the link graph, so this is constructible. The engine's `visited` bitmap must
        // skip the revisit (engine.rs's already-visited guard) — terminating with no hang and
        // visiting each node exactly once (so the PARAGRAPH rule fires once, not twice).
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
                    first_child: OptionNodeId::some(NodeId(1)), // cycle back to node 1
                    next_sibling: OptionNodeId::NONE,
                },
            ],
            text: String::from("x"),
            root: NodeId(0),
        };
        let bytes = tzlint_ast::to_archive(&ast).unwrap();
        let archived = tzlint_ast::access(&bytes).unwrap();

        let rule = FlagKind::new("flag-para", NodeKind::PARAGRAPH, "para");
        let diags = Engine::lint(archived, None, &[&rule]);
        // Node 1 is reachable from both the root and (cyclically) from node 2, but the bitmap
        // visits it once → exactly one diagnostic, and the call returns (no infinite loop).
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].message, "para");
    }

    #[test]
    fn engine_plan_matches_engine_across_repeated_calls() {
        let bytes = archive("# H\n\nbody");
        let ast = tzlint_ast::access(&bytes).unwrap();
        let mbytes = morphology_on_root(3);
        let morph = access_morphology(&mbytes).unwrap();

        let text_rule = FlagKind::new("flag-text", NodeKind::TEXT, "text");
        let heading_rule = FlagKind::new("flag-heading", NodeKind::HEADING, "heading");
        let peek = MorphPeek::new("peek");
        let plain = PlainObserver::new("plain");
        let finish = MorphFinish::new("mf");
        let rules: Vec<&dyn Rule> = vec![&text_rule, &heading_rule, &peek, &plain, &finish];

        let plan = EnginePlan::new(&rules);
        let mut scratch = EngineScratch::default();
        for _ in 0..3 {
            for morphology in [None, Some(morph)] {
                let expected = Engine::lint(ast, morphology, &rules);
                assert_eq!(plan.lint(ast, morphology), expected);

                let mut out = Vec::new();
                plan.lint_into(ast, morphology, &mut scratch, &mut out);
                assert_eq!(out, expected);
            }
        }

        // Reuse the same plan and scratch on a differently sized document.
        let other_bytes = archive("second");
        let other_ast = tzlint_ast::access(&other_bytes).unwrap();
        let expected = Engine::lint(other_ast, None, &rules);
        let mut out = Vec::new();
        plan.lint_into(other_ast, None, &mut scratch, &mut out);
        assert_eq!(out, expected);
    }

    #[test]
    fn engine_plan_matches_engine_on_a_cyclic_archive() {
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
        let bytes = tzlint_ast::to_archive(&ast).unwrap();
        let archived = tzlint_ast::access(&bytes).unwrap();
        let rule = FlagKind::new("flag-para", NodeKind::PARAGRAPH, "para");
        let rules: Vec<&dyn Rule> = vec![&rule];
        let plan = EnginePlan::new(&rules);
        let mut scratch = EngineScratch::default();
        let expected = Engine::lint(archived, None, &rules);

        for _ in 0..2 {
            let mut out = Vec::new();
            plan.lint_into(archived, None, &mut scratch, &mut out);
            assert_eq!(out, expected);
            assert_eq!(out.len(), 1);
        }
    }

    #[test]
    fn engine_plan_matches_engine_on_unknown_open_enum_kind() {
        let unknown = NodeKind::from_u32(999);
        let ast = Ast {
            nodes: vec![Node {
                kind: unknown,
                span: Span::new(0, 1),
                parent: NodeId(0),
                first_child: OptionNodeId::NONE,
                next_sibling: OptionNodeId::NONE,
            }],
            text: String::from("x"),
            root: NodeId(0),
        };
        let bytes = tzlint_ast::to_archive(&ast).unwrap();
        let archived = tzlint_ast::access(&bytes).unwrap();
        let rule = FlagKind::new("unknown-kind", unknown, "unknown");
        let rules: Vec<&dyn Rule> = vec![&rule];
        let plan = EnginePlan::new(&rules);
        let mut scratch = EngineScratch::default();
        let expected = Engine::lint(archived, None, &rules);
        let mut out = Vec::new();
        plan.lint_into(archived, None, &mut scratch, &mut out);
        assert_eq!(out, expected);
        assert_eq!(out.len(), 1);
    }
}
