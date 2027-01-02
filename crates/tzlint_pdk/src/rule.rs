//! The [`Rule`] trait and the per-rule [`Context`] the engine drives.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use tzlint_ast::morphology::{ArchivedMorphologyV1, ArchivedToken};
use tzlint_ast::{ArchivedAst, NodeId, NodeKind, Span};

use crate::{Diagnostic, Fix, NodeRef, RuleId, RuleMeta, Severity};

/// Shared, read-only document index precomputed once per `Engine::lint` call and attached to
/// every rule's [`Context`].
///
/// It holds the document pre-order, the line-start table, and the per-line code-block bitmap,
/// so document-level rules can borrow these shared structures instead of re-walking the tree or
/// rescanning the source text in every rule.
pub struct DocIndex {
    preorder: Vec<NodeId>,
    line_starts: Vec<usize>,
    code_lines: Vec<bool>,
}

impl DocIndex {
    /// Build the shared index from the document's pre-order node ids.
    #[must_use]
    pub fn build(ast: &ArchivedAst, preorder: Vec<NodeId>) -> Self {
        let text = ast.text();
        let mut line_starts = Vec::new();
        line_starts.push(0usize);
        for (index, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                line_starts.push(index + 1);
            }
        }
        let mut code_lines = vec![false; line_starts.len()];
        for &id in &preorder {
            let Some(node) = ast.node(id) else {
                continue;
            };
            if node.kind() != NodeKind::CODE {
                continue;
            }
            let span = node.span();
            let start = line_index(&line_starts, span.start as usize);
            let end = line_index(&line_starts, span.end.saturating_sub(1) as usize);
            let hi = end.min(code_lines.len().saturating_sub(1));
            for line in start..=hi {
                if let Some(slot) = code_lines.get_mut(line) {
                    *slot = true;
                }
            }
        }
        DocIndex {
            preorder,
            line_starts,
            code_lines,
        }
    }

    /// The document's nodes in pre-order (document order).
    #[must_use]
    pub fn preorder(&self) -> &[NodeId] {
        &self.preorder
    }

    /// Byte offsets of the start of each line (always begins with `0`).
    #[must_use]
    pub fn line_starts(&self) -> &[usize] {
        &self.line_starts
    }

    /// Per-line flag: `true` when the line is covered by a `CODE` node.
    #[must_use]
    pub fn code_lines(&self) -> &[bool] {
        &self.code_lines
    }
}

/// The 0-based line containing byte `offset` in a line-start table.
fn line_index(line_starts: &[usize], offset: usize) -> usize {
    match line_starts.binary_search(&offset) {
        Ok(line) => line,
        Err(insert) => insert.saturating_sub(1),
    }
}

/// Per-rule, per-file scratch the engine hands to a rule during the single walk.
///
/// It is **rule-scoped** and persists across that rule's [`Rule::check`] calls, so a
/// cross-node rule can accumulate state and emit from [`Rule::finish`]. Reported
/// diagnostics are tagged with the rule's id and effective severity automatically.
/// Accumulation lives here (not in `&self`) because rule instances are shared across
/// worker threads.
pub struct Context<'ast> {
    ast: &'ast ArchivedAst,
    morphology: Option<&'ast ArchivedMorphologyV1>,
    doc_index: Option<&'ast DocIndex>,
    rule_options_json: Option<&'ast str>,
    message_language: Option<&'ast str>,
    rule_id: RuleId,
    severity: Severity,
    diagnostics: Vec<Diagnostic>,
}

impl<'ast> Context<'ast> {
    /// Create a context for `rule_id` reporting at `severity` over `ast`. The engine builds
    /// one of these per rule. Morphology is absent by default; the engine attaches it with
    /// [`with_morphology`](Self::with_morphology) for the rules that ask for it.
    pub fn new(ast: &'ast ArchivedAst, rule_id: RuleId, severity: Severity) -> Self {
        Context {
            ast,
            morphology: None,
            doc_index: None,
            rule_options_json: None,
            message_language: None,
            rule_id,
            severity,
            diagnostics: Vec::new(),
        }
    }

    /// Attach the morphology table for this document (consumed builder-style by the engine).
    ///
    /// Only rules that declare [`RuleMeta::with_morphology`](crate::RuleMeta::with_morphology)
    /// get a context with morphology attached; everyone else sees [`morphology`](Self::morphology)
    /// as `None` and [`tokens_of`](Self::tokens_of) as empty.
    #[must_use]
    pub fn with_morphology(mut self, morphology: &'ast ArchivedMorphologyV1) -> Self {
        self.morphology = Some(morphology);
        self
    }

    /// Attach the shared, precomputed document index for this file (consumed builder-style by the
    /// engine). Rules that did not receive one see [`doc_index`](Self::doc_index) as `None` and
    /// must fall back to scanning the AST themselves.
    #[must_use]
    pub fn with_doc_index(mut self, index: &'ast DocIndex) -> Self {
        self.doc_index = Some(index);
        self
    }

    /// Attach the configured rule-options JSON text for this rule (consumed builder-style by the
    /// guest runner). Rules that did not receive options see
    /// [`rule_options_json`](Self::rule_options_json) as `None`.
    #[must_use]
    pub fn with_rule_options_json(mut self, options_json: &'ast str) -> Self {
        self.rule_options_json = Some(options_json);
        self
    }

    /// The configured rule-options JSON text for this rule, when the host supplied options.
    pub fn rule_options_json(&self) -> Option<&'ast str> {
        self.rule_options_json
    }

    /// Attach the resolved diagnostic message-language tag for this lint pass (consumed
    /// builder-style by the guest runner). Rules that did not receive a tag see
    /// [`message_language`](Self::message_language) as `None`.
    #[must_use]
    pub fn with_message_language(mut self, message_language: Option<&'ast str>) -> Self {
        self.message_language = message_language;
        self
    }

    /// The resolved BCP-47 diagnostic message-language tag (e.g. `"ja"`, `"en"`), when the
    /// host supplied a `locale` interface in the request directory.
    pub fn message_language(&self) -> Option<&'ast str> {
        self.message_language
    }

    /// Whether diagnostics should be written in English rather than Japanese.
    ///
    /// Returns `true` when a message-language tag is present and its primary subtag (the part
    /// before `-` or `_`, matched ASCII case-insensitively) is not `"ja"`. Returns `false`
    /// when no tag was supplied (backwards-compatible Japanese default) or when the primary
    /// subtag is `"ja"`.
    #[must_use]
    pub fn prefers_english_messages(&self) -> bool {
        match self.message_language {
            Some(tag) => {
                let primary = tag.split(['-', '_']).next().unwrap_or(tag);
                !primary.eq_ignore_ascii_case("ja")
            }
            None => false,
        }
    }

    /// The shared document index for this file, when the engine attached one.
    pub fn doc_index(&self) -> Option<&'ast DocIndex> {
        self.doc_index
    }

    /// The archive, for a cross-node rule that self-traverses via [`NodeRef`].
    pub fn ast(&self) -> &'ast ArchivedAst {
        self.ast
    }

    /// The morphology table for this document, if one was attached (see
    /// [`with_morphology`](Self::with_morphology)). `None` means morphology is unavailable —
    /// a rule that needs it should declare so in its [`RuleMeta`](crate::RuleMeta) and the
    /// engine will not run it against an absent table.
    pub fn morphology(&self) -> Option<&'ast ArchivedMorphologyV1> {
        self.morphology
    }

    /// The morphological tokens for `node`, in order. Empty when no morphology table is
    /// attached or when the node has no tokens — never panics, so a rule can call it
    /// unconditionally.
    pub fn tokens_of(&self, node: NodeId) -> impl Iterator<Item = &'ast ArchivedToken> {
        self.morphology
            .into_iter()
            .flat_map(move |m| m.tokens_of(node))
    }

    /// Report a problem at `span`. The rule id and severity are filled in automatically.
    pub fn report(&mut self, span: Span, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic::new(
            self.rule_id.clone(),
            self.severity,
            span,
            message,
        ));
    }

    /// Report a problem at `span` carrying suggested [`Fix`]es.
    pub fn report_with_fixes(
        &mut self,
        span: Span,
        message: impl Into<String>,
        fixes: impl IntoIterator<Item = Fix>,
    ) {
        let mut diagnostic = Diagnostic::new(self.rule_id.clone(), self.severity, span, message);
        diagnostic.fixes.extend(fixes);
        self.diagnostics.push(diagnostic);
    }

    /// Consume the accumulated diagnostics (the engine calls this after the walk).
    pub fn into_diagnostics(self) -> Vec<Diagnostic> {
        self.diagnostics
    }
}

/// A lint rule. Native rules — and, later, plugin shims — implement this.
///
/// During the engine's **single traversal**, [`check`](Rule::check) is invoked once per
/// node whose kind is in [`RuleMeta::node_kinds`]. [`finish`](Rule::finish) runs once after
/// the walk, for cross-node rules that accumulate in the [`Context`]. `&self` is immutable
/// (rule instances are shared across workers); all per-file state lives in the `Context`.
///
/// The `Send + Sync` bound expresses that sharing: rule instances are `Arc`-shared across
/// the (future) rayon workers that lint files in parallel.
pub trait Rule: Send + Sync {
    /// Static metadata: id, the node kinds to visit, and default severity.
    fn meta(&self) -> &RuleMeta;

    /// Inspect one matching node, reporting problems via `cx`.
    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>);

    /// Optional finalize after the walk (for cross-node / document-level rules). Default:
    /// no-op.
    fn finish<'ast>(&self, _cx: &mut Context<'ast>) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::morphology::{MorphologyProvider, WhitespaceProvider};
    use alloc::vec;
    use tzlint_ast::morphology::{Lang, access_morphology, to_archive_morphology};
    use tzlint_ast::{Ast, Node, NodeId, NodeKind, OptionNodeId};

    /// A one-node archive ("hello world" under a single ROOT) to hang a context on.
    fn sample_ast() -> Ast {
        Ast {
            nodes: vec![Node {
                kind: NodeKind::ROOT,
                span: Span::new(0, 11),
                parent: NodeId(0),
                first_child: OptionNodeId::NONE,
                next_sibling: OptionNodeId::NONE,
            }],
            text: alloc::string::String::from("hello world"),
            root: NodeId(0),
        }
    }

    #[test]
    fn context_without_morphology_has_none_and_no_tokens() {
        let bytes = tzlint_ast::to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();

        let cx = Context::new(ast, "r".into(), Severity::Warning);
        assert!(cx.morphology().is_none());
        assert!(cx.doc_index().is_none());
        assert!(cx.rule_options_json().is_none());
        assert_eq!(cx.tokens_of(NodeId(0)).count(), 0);
    }

    #[test]
    fn context_with_rule_options_json_exposes_the_configured_text() {
        let bytes = tzlint_ast::to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();
        let cx = Context::new(ast, "r".into(), Severity::Warning)
            .with_rule_options_json(r#"{"word":"TODO"}"#);
        assert_eq!(cx.rule_options_json(), Some(r#"{"word":"TODO"}"#));
    }

    #[test]
    fn context_with_doc_index_exposes_precomputed_tables() {
        let bytes = tzlint_ast::to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();
        let index = DocIndex::build(ast, vec![NodeId(0)]);
        assert_eq!(index.preorder(), &[NodeId(0)]);
        assert_eq!(index.line_starts(), &[0]);
        assert_eq!(index.code_lines(), &[false]);

        let cx = Context::new(ast, "r".into(), Severity::Warning).with_doc_index(&index);
        assert!(cx.doc_index().is_some());
        assert_eq!(
            cx.doc_index().map(DocIndex::line_starts),
            Some(&[0usize][..])
        );
    }

    #[test]
    fn context_message_language_defaults_to_japanese_and_selects_english_otherwise() {
        let bytes = tzlint_ast::to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();

        let default = Context::new(ast, "r".into(), Severity::Warning);
        assert_eq!(default.message_language(), None);
        assert!(!default.prefers_english_messages());

        for (tag, english) in [
            ("ja", false),
            ("JA", false),
            ("ja-JP", false),
            ("ja_JP", false),
            ("en", true),
            ("en-US", true),
            ("ko", true),
            ("ko-KR", true),
            ("zh-Hans", true),
        ] {
            let cx =
                Context::new(ast, "r".into(), Severity::Warning).with_message_language(Some(tag));
            assert_eq!(cx.message_language(), Some(tag));
            assert_eq!(cx.prefers_english_messages(), english, "tag={tag}");
        }
    }

    #[test]
    fn context_with_morphology_exposes_table_and_per_node_tokens() {
        let bytes = tzlint_ast::to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();

        // Two whitespace-separated tokens ("hello", "world"), both keyed to NodeId(0).
        let morph = WhitespaceProvider::new(Lang::JA)
            .analyze("hello world", 0, NodeId(0))
            .unwrap();
        let mbytes = to_archive_morphology(&morph).unwrap();
        let archived_morph = access_morphology(&mbytes).unwrap();

        let cx = Context::new(ast, "r".into(), Severity::Warning).with_morphology(archived_morph);
        assert!(cx.morphology().is_some());
        assert_eq!(cx.tokens_of(NodeId(0)).count(), 2);
        // A node with no tokens in the table reads back as empty, not a panic.
        assert_eq!(cx.tokens_of(NodeId(1)).count(), 0);
    }

    #[test]
    fn tokens_of_filters_to_the_requested_node_in_a_multi_node_table() {
        use tzlint_ast::morphology::{MorphologyBuilder, Tagset, TokenAttrs};

        let bytes = tzlint_ast::to_archive(&sample_ast()).unwrap();
        let ast = tzlint_ast::access(&bytes).unwrap();

        // Hand-build a table holding tokens for two distinct nodes: 2 for NodeId(0), 3 for
        // NodeId(2). `tokens_of` must return only the requested node's tokens, in order.
        let mut builder = MorphologyBuilder::new();
        for (start, end) in [(0u32, 2u32), (2, 4)] {
            builder.push_token(
                TokenAttrs {
                    node: NodeId(0),
                    surface: Span::new(start, end),
                    lang: Lang::JA,
                    tagset: Tagset::NONE,
                    flags: 0,
                },
                None,
                None,
                &[],
            );
        }
        for (start, end) in [(4u32, 5u32), (5, 6), (6, 7)] {
            builder.push_token(
                TokenAttrs {
                    node: NodeId(2),
                    surface: Span::new(start, end),
                    lang: Lang::JA,
                    tagset: Tagset::NONE,
                    flags: 0,
                },
                None,
                None,
                &[],
            );
        }
        let morph = builder.finish();
        let mbytes = to_archive_morphology(&morph).unwrap();
        let archived_morph = access_morphology(&mbytes).unwrap();

        let cx = Context::new(ast, "r".into(), Severity::Warning).with_morphology(archived_morph);
        assert_eq!(cx.tokens_of(NodeId(0)).count(), 2);
        assert_eq!(cx.tokens_of(NodeId(2)).count(), 3);
        assert_eq!(cx.tokens_of(NodeId(1)).count(), 0); // a node with no tokens

        // The filter returns exactly NodeId(0)'s surfaces, in push order (content check).
        let spans: Vec<_> = cx.tokens_of(NodeId(0)).map(|t| t.surface()).collect();
        assert_eq!(spans, vec![Span::new(0, 2), Span::new(2, 4)]);
    }
}
