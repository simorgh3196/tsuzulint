# Rule development

> Status: shipped (M1/M3). Authoring rules and multi-rule plugin packs with the Rust PDK.

- Implement `Rule`: `meta()` (id, `node_kinds`, required interfaces) + `check(node, cx)`;
  optional `finish(cx)` for cross-node rules (accumulate in `Context`, not `&self`).
- **Rule ids:** lowercase kebab-case; core rules bare (`no-doubled-joshi`), plugin rules
  namespaced `<namespace>/<rule>`.
- **Diagnostics:** `Diagnostic { rule_id, severity, message, span, fixes }`; messages come
  from a per-locale catalog (a language-specific rule may ship a single locale).
- **Fixes:** `Fix { span, replacement }` (absolute spans into `Ast.text`); overlaps resolved
  deterministically; applied to a fixpoint (≤10 passes).
- **Rule options:** a rule's configured `options` arrive as optional UTF-8 JSON through the
  `run-config` interface. A configurable rule parses them in its `from_options` constructor
  (used with `rule_with_options`), or reads them during `check`/`finish` via
  `Context::rule_options_json()`.
- **Localized messages:** the host forwards the resolved diagnostic `message-language` tag
  through the additive optional `locale` interface. Rules read it with
  `Context::message_language() -> Option<&str>` (a BCP-47 tag such as `"ja"`, `"en"`, `"en-US"`)
  and `Context::prefers_english_messages() -> bool`, and can localize their own diagnostics
  from the host config's `message-language` / `language` settings.
- **Multi-rule packs:** one `.wasm` module may export one rule or a multi-rule pack. Inside
  the guest, `tzlint_pdk::guest` builds one `DocIndex` and walks the AST once for all active
  rules in the pack.
- Reserves a future TS/AssemblyScript chapter.

## Writing and building a single-rule WASM plugin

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

For a rule that takes configuration, use `rule_with_options = MyRule::from_options` instead
of `rule = ...`. `from_options` receives the rule's optional `options` JSON as
`Option<&str>` and returns `Result<Self, String>`. Because `tzlint_meta` always invokes
`from_options(None)` to inspect metadata regardless of user configuration, `from_options(None)`
must succeed with `Ok(default_rule)`; return `Err(message)` when `Some(json)` contains invalid
options. `Context::rule_options_json()` also returns that same JSON inside `check`/`finish`.
Add `default_enabled = false` to make the rule opt-in (off by default until enabled in
configuration):

```rust
tzlint_pdk::export_plugin!(
    rule_with_options = MaxHeadingDepth::from_options,
    description = "Limits heading depth.",
    version = "0.1.0",
    default_enabled = false,
);
```

Set `crate-type = ["cdylib"]` and depend on `tzlint_pdk` and `tzlint_ast` (plus `serde_json`
if your `from_options` parses JSON with `serde_json` as in the pack example below), then build
the guest module:

```sh
cargo build --release --target wasm32-unknown-unknown
```

## Localizing diagnostics

Rules should choose diagnostic wording from the host's resolved message language rather than
hard-coding a single locale. The host resolves `message-language` (or derives it from a
non-Japanese `language` tag), and sends it in the additive `locale` request entry when present.
Inside `check`/`finish`:

- `Context::message_language() -> Option<&str>` returns the resolved BCP-47 tag (`"ja"`,
  `"en"`, `"en-US"`, …), or `None` when the host omitted the optional `locale` interface.
- `Context::prefers_english_messages() -> bool` returns `true` when a tag is present and its
  primary subtag (the part before `-` or `_`, matched ASCII case-insensitively) is not `"ja"`.
  It returns `false` when the tag is absent (the backwards-compatible Japanese default) or when
  the primary subtag is `"ja"`.

```rust
let message = if cx.prefers_english_messages() {
    "forbidden word"
} else {
    "禁止語が含まれています"
};
cx.report_with_fixes(span, message, [Fix::replace(span, "FIXED")]);
```

Rules that do not check these methods keep working unchanged: the `locale` entry is optional,
older guests ignore unknown `TZLD` request entries automatically, and `prefers_english_messages()`
defaults to `false` when the host supplies no tag.

## Portability across hosts

A standard `wasm32-unknown-unknown` plugin built against the Rust PDK is host-agnostic: the same
`.wasm` artifact runs under the native `wasmtime` CLI/LSP plugin host **and** in browsers or Node
through `tzlint_wasm`'s `registerPlugin` bridge. The browser/Node embedder instantiates the
standard guest module directly with native `WebAssembly.instantiate` (no WASM-in-WASM) and bridges
the guest's `TZLD` buffers into `tzlint_wasm`; plugin authors do not need a separate browser build,
WASI, or host imports. See [`embedding.md`](embedding.md#browser-and-node-tzlint_wasm) for the
embedder-side bridge and sandboxing notes.

## Publishing a multi-rule pack

`tzlint_pdk::export_plugin_pack!` exports a single `.wasm` module that provides several
rules. Each entry registers one rule with `rule = ...` or `rule_with_options = ...`, declares
a required `description = "..."`, and can set `default_enabled = false` for an opt-in rule.
Entries may also prefix `id = "..."` (matching `RuleMeta.id`) so the guest skips constructing
inactive rules when `run-config` is present.

To combine the stateless `NoForbiddenWord` above with a configurable second rule in one crate,
keep the `NoForbiddenWord` struct and its `Rule` implementation (without repeating the `use`
imports) and replace the single-rule `export_plugin!` call with `export_plugin_pack!` (add
`serde_json` to `Cargo.toml` for option parsing):

```rust
// Alongside `NoForbiddenWord` and its `use` imports from above (replacing `export_plugin!`):
struct NoTripleBang {
    meta: RuleMeta,
    replacement: String,
}

impl NoTripleBang {
    fn from_options(options_json: Option<&str>) -> Result<Self, String> {
        let replacement = match options_json {
            None => String::from("!"),
            Some(json) => {
                let value: serde_json::Value =
                    serde_json::from_str(json).map_err(|error| format!("invalid options: {error}"))?;
                value
                    .get("replacement")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("!")
                    .to_owned()
            }
        };
        Ok(Self {
            meta: RuleMeta::new(
                "example/no-triple-bang",
                Severity::Warning,
                [NodeKind::TEXT],
            ),
            replacement,
        })
    }
}

impl Rule for NoTripleBang {
    fn meta(&self) -> &RuleMeta {
        &self.meta
    }

    fn check<'ast>(&self, node: NodeRef<'ast>, cx: &mut Context<'ast>) {
        let node_span = node.span();
        for (offset, matched) in node.text().match_indices("!!!") {
            let Ok(offset) = u32::try_from(offset) else {
                continue;
            };
            let Some(start) = node_span.start.checked_add(offset) else {
                continue;
            };
            let Ok(len) = u32::try_from(matched.len()) else {
                continue;
            };
            let Some(end) = start.checked_add(len) else {
                continue;
            };
            let span = Span::new(start, end);
            cx.report_with_fixes(
                span,
                "three exclamation marks",
                [Fix::replace(span, self.replacement.clone())],
            );
        }
    }
}

tzlint_pdk::export_plugin_pack!(
    version = "0.1.0",
    rules = [
        {
            id = "example/no-forbidden-word",
            rule = NoForbiddenWord::new(),
            description = "Reports forbidden words.",
        },
        {
            id = "example/no-triple-bang",
            rule_with_options = NoTripleBang::from_options,
            description = "Reports `!!!` with a configured replacement.",
            default_enabled = false,
        },
    ],
);
```

The pack receives a **single AST hand-off** per file: the host passes `ast-core`,
`run-config` (only the active rules for that file/column, each with its resolved `severity`
and optional `options_json`), and `morphology` only if at least one active rule in the pack
requires it. Inside the guest one `DocIndex` is built and the AST is traversed once for all
active rules rather than once per rule.

Each rule in the pack is enabled, disabled, severity-overridden, and given options individually
through configuration:

```json
{
  "plugins": ["./target/wasm32-unknown-unknown/release/my_pack.wasm"],
  "rules": {
    "example/no-forbidden-word": true,
    "example/no-triple-bang": {
      "severity": "error",
      "options": { "replacement": "!!" }
    }
  }
}
```

The working reference is [`crates/tzlint_plugin_host/fixtures/conformance-plugin/`](../crates/tzlint_plugin_host/fixtures/conformance-plugin/)
(`conformance/no-forbidden-word` + `conformance/no-triple-bang`); its README gives the exact
rebuild and copy commands. Paths in `plugins` resolve relative to the config file directory
(or absolute as written); see [`config-reference.md`](config-reference.md#plugins--webassembly-lint-plugins)
for the pin, size cap, and per-rule controls (including per-column overrides). The wire
contract is specified in [`design/abi-spec.md`](design/abi-spec.md).
