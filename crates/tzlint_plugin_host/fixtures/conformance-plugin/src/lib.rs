//! First-party `wasm32` conformance guest for the TsuzuLint plugin ABI.
//!
//! Implements a deterministic rule, `conformance/no-forbidden-word`, that reports every exact
//! occurrence of `FIXME` inside a `TEXT` node with an absolute byte span and a `FIXED`
//! replacement. The compiled module is checked in at
//! `crates/tzlint_plugin_host/tests/fixtures/conformance_plugin.wasm` and drives the
//! end-to-end ABI and golden-vector suite.

use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, Fix, NodeRef, Rule, RuleMeta, Severity};

const RULE_ID: &str = "conformance/no-forbidden-word";
const NEEDLE: &str = "FIXME";
const REPLACEMENT: &str = "FIXED";
const MESSAGE: &str = "forbidden word `FIXME`; use `FIXED`";

struct NoForbiddenWord {
    meta: RuleMeta,
}

impl NoForbiddenWord {
    fn new() -> Self {
        Self {
            meta: RuleMeta::new(RULE_ID, Severity::Warning, [NodeKind::TEXT]),
        }
    }
}

impl Rule for NoForbiddenWord {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let node_span = node.span();
        for (offset, matched) in node.text().match_indices(NEEDLE) {
            let (Ok(offset), Ok(len)) = (u32::try_from(offset), u32::try_from(matched.len()))
            else {
                continue;
            };
            let Some(start) = node_span.start.checked_add(offset) else {
                continue;
            };
            let Some(end) = start.checked_add(len) else {
                continue;
            };
            let span = Span::new(start, end);
            cx.report_with_fixes(span, MESSAGE, [Fix::replace(span, REPLACEMENT)]);
        }
    }
}

tzlint_pdk::export_plugin!(
    rule = NoForbiddenWord::new(),
    description = "Reports `FIXME` occurrences with a `FIXED` replacement.",
    version = "0.1.0",
);
