# Rule development

> Status: shipped (M1/M3). Authoring rules with the Rust PDK.

- Implement `Rule`: `meta()` (id, `node_kinds`, required interfaces) + `check(node, cx)`;
  optional `finish(cx)` for cross-node rules (accumulate in `Context`, not `&self`).
- **Rule ids:** lowercase kebab-case; core rules bare (`no-doubled-joshi`), plugin rules
  namespaced `<namespace>/<rule>`.
- **Diagnostics:** `Diagnostic { rule_id, severity, message, span, fixes }`; messages come
  from a per-locale catalog (a language-specific rule may ship a single locale).
- **Fixes:** `Fix { span, replacement }` (absolute spans); overlaps resolved
  deterministically; applied to a fixpoint (≤10 passes).
- Reserves a future TS/AssemblyScript chapter.

## Writing and building a WASM plugin

A plugin implements `tzlint_pdk::Rule` and emits the ABI exports with
`tzlint_pdk::export_plugin!`:

```rust
use tzlint_ast::{NodeKind, Span};
use tzlint_pdk::{Context, Fix, NodeRef, Rule, RuleMeta, Severity};

struct NoForbiddenWord {
    meta: RuleMeta,
}

impl NoForbiddenWord {
    fn new() -> Self {
        Self {
            meta: RuleMeta::new("example/no-forbidden-word", Severity::Warning, [NodeKind::TEXT]),
        }
    }
}

impl Rule for NoForbiddenWord {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        const NEEDLE: &str = "FIXME";
        let base = node.span().start;
        for (offset, _) in node.text().match_indices(NEEDLE) {
            let Ok(rel) = u32::try_from(offset) else {
                continue;
            };
            let Some(start) = base.checked_add(rel) else {
                continue;
            };
            let Some(end) = start.checked_add(NEEDLE.len() as u32) else {
                continue;
            };
            let span = Span::new(start, end);
            cx.report_with_fixes(
                span,
                "forbidden word",
                [Fix::replace(span, "FIXED")],
            );
        }
    }
}

tzlint_pdk::export_plugin!(
    rule = NoForbiddenWord::new(),
    description = "Reports forbidden words.",
    version = "0.1.0",
);
```

Set `crate-type = ["cdylib"]` and depend on `tzlint_pdk` (plus `tzlint_ast` for node kinds
and spans), then build the guest module:

```sh
cargo build --release --target wasm32-unknown-unknown
```

The working reference is [`crates/tzlint_plugin_host/fixtures/conformance-plugin/`](../crates/tzlint_plugin_host/fixtures/conformance-plugin/)
(`conformance/no-forbidden-word`); its README gives the exact rebuild and copy commands.
Enable the resulting `.wasm` in `.tzlintrc.json` under `plugins`:

```json
{
  "plugins": ["./target/wasm32-unknown-unknown/release/my_rule.wasm"],
  "rules": {
    "example/no-forbidden-word": true
  }
}
```

Paths in `plugins` resolve relative to the config file directory (or absolute as written);
see [`config-reference.md`](config-reference.md#plugins--webassembly-lint-plugins) for the
pin, size cap, and rule-option controls.
