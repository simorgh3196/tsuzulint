# TsuzuLint

[日本語](README.md) | **English**

> **Status: pre-release (0.1.0 in progress).** The Japanese linting core and editor integration
> are shipped — full parity with the 23-rule `textlint-rule-preset-ja-technical-writing`
> (24 rules in this preset including the tsuzulint-original `no-mixed-zenkaku-hankaku-alphabet`;
> 81 built-in rules in total), the `ja-spacing` preset, opt-in `"default-rules": false` mode,
> a built-in zero-config default IPADIC morphology dictionary (auto-fetched and cached on first
> use, never embedded in the binary), a language-neutral `prh` terminology rule supporting
> `.prh.yml` / Proofdict / `pattern-rules.yml` / extended dictionaries, diagnostic `filters`
> (`comments`, `node-types`, `allowlist`), `tzlint lsp` + the VS Code LSP extension
> (`editors/vscode/`), Plugin ABI v1 (native `wasmtime` host + browser/Node `tzlint_wasm` plugin
> bridge), and a multilingual core (`language` scoping + `message-language` locale +
> `init --lang`). The remaining 0.1.0 work is release packaging (prebuilt binaries, npm packages,
> VS Code Marketplace publishing) — not the LSP server or VS Code client, which are already
> shipped in-tree. See [`docs/roadmap.md`](docs/roadmap.md) for milestones.

**TsuzuLint** is a high-performance natural-language linter written in Rust — a fast, embeddable
**Japanese `textlint` replacement** with a multilingual core (terminology dictionaries, filters,
English/Japanese diagnostics, and WASM plugins work across Japanese, English, Chinese, and
Korean; Korean/Chinese morphology and language-specific presets are planned). On the full
`ja-technical-writing` preset it runs roughly **15× faster** than Node `textlint` using far less
memory (see [benchmarks](docs/benchmarks.md)), and is **migration-friendly**: its rules
deliberately mirror textlint's names and it imports existing `prh` `.prh.yml`, Proofdict, and
`pattern-rules.yml` dictionaries (see [migrating from textlint](docs/migration-from-textlint.md)).

- **Brand:** TsuzuLint. **Command / crates:** `tzlint` (`tzlint_*`). A short command name
  behind a longer brand is a common convention (e.g. Visual Studio Code → `code`).
- **Goals:** execution speed (index-based AST, zero-copy plugin reads, single-traversal
  scheduler), portability (native + `wasm32`, browser as a first-class design target),
  easy rule extension (Rust PDK; layered Plugin ABI v1), safe breaking changes (frozen AST
  core + additive tables + `bytecheck`), strong tests & docs.

## Usage

[Install `tzlint`](docs/install.md) — from source today (`cargo install --git …` or
`cargo build --release` → `target/release/tzlint`); prebuilt binaries, an npm wrapper, and
VS Code Marketplace publishing ship with 0.1.0 (the VS Code extension is already implemented in
[`editors/vscode/`](editors/vscode/README.md)). Then:

```sh
# Write a starter .tzlintrc.json in the working directory (--lang ja|en|ko|zh|none; default ja).
tzlint init
tzlint init --lang ja

# Lint files, directories (recursed for Markdown), or globs; `-` reads stdin.
tzlint lint README.md docs/ 'src/**/*.md'
cat draft.md | tzlint lint -

# Pick an output format (text | json | sarif).
tzlint lint --format json docs/
tzlint lint --format sarif docs/ > results.sarif   # e.g. GitHub code scanning

# Apply autofixes in place (preview with --dry-run); `fix -` filters stdin to stdout.
tzlint fix docs/
tzlint fix --dry-run docs/
cat draft.md | tzlint fix - > fixed.md

# Inspect the resolved rule set (honors --config / discovery).
tzlint rules list
tzlint rules list --format json
tzlint rules explain max-ten

# Validate and convert prh / extended terminology dictionaries.
tzlint prh verify prh/*.yml
tzlint prh migrate .prh.yml --output terms.yaml

# Fetch, verify, and cache the morphology dictionary (pre-warm for CI / offline runs).
tzlint dict fetch
tzlint dict fetch --lang ja

# Run the Language Server Protocol server over stdio (used by the VS Code extension).
tzlint lsp
```

A directory argument is searched recursively for `.md`/`.markdown` files (hidden entries and
symlinks are skipped); globs (`*`, `?`, `[...]`, `**`) match exactly, so quote them to keep the
shell from expanding them first.

Global options:

- `-c/--config <PATH>` — use a specific config instead of upward discovery
- `-v/--verbose` — print extra notes to stderr
- `--no-cache` — disable the document cache
- `-j/--jobs <N>` — worker threads for parallel file linting (default: available CPU cores;
  `1` = single-threaded)
- `--no-default-dictionary` — disable automatic provisioning of the built-in default morphology
  dictionary

`lint` exits `0` when clean, `1` when it reports one or more diagnostics, and `2` on an
operational error (bad config, unreadable file, …) — the conventional codes for CI. The text
format is `path:line:col: severity: message [rule]`, where `col` is the diagnostic's 1-based
start column:

```text
$ printf 'これはﾊﾛｰという文です。\n' | tzlint lint -
<stdin>:1:4: warning: 半角カタカナは推奨されません。全角カタカナを使ってください。 [no-hankaku-kana]
1 file(s) checked, 1 issue(s) found
```

### Config quick start

A minimal `.tzlintrc.jsonc` that switches built-ins to opt-in mode and combines presets,
terminology dictionaries, and diagnostic filters (see
[`docs/config-reference.md`](docs/config-reference.md) for details):

```jsonc
{
  // Make built-in rules opt-in (the textlint model).
  "default-rules": false,
  "language": "ja",
  "message-language": "ja",
  "extends": ["ja-technical-writing", "ja-spacing"],
  "rules": {
    "sentence-length": { "options": { "max": 120 } },
    "prh": {
      "options": {
        "dictionaries": ["./prh/web.prh.yml", "./terms.yaml"]
      }
    }
  },
  "filters": {
    "comments": true,
    "node-types": ["blockquote", "code"]
  }
}
```

## Documentation

See [`docs/README.md`](docs/README.md) for the full documentation hub. Key guides:

| Document | What it covers |
| --- | --- |
| [`docs/README.md`](docs/README.md) | Documentation hub (index by task/persona) |
| [`docs/install.md`](docs/install.md) | Installation, prebuilt binaries/npm, morphology dictionary |
| [`docs/config-reference.md`](docs/config-reference.md) | Config keys, presets, full rule list, filters, plugins, morphology |
| [`docs/migration-from-textlint.md`](docs/migration-from-textlint.md) | Migrating from textlint and rule-name mapping |
| [`docs/morphology.md`](docs/morphology.md) | Morphology model, dictionary provisioning, caching |
| [`docs/processors.md`](docs/processors.md) | CSV/TSV column linting and `formats` config |
| [`docs/json-output.md`](docs/json-output.md) | The `--format json` output contract |
| [`docs/embedding.md`](docs/embedding.md) | Rust/wasm/Node embedding and LSP/editor setup |
| [`docs/rule-development.md`](docs/rule-development.md) | Authoring rules and WASM plugins with the Rust PDK |
| [`docs/security-model.md`](docs/security-model.md) | Centralized I/O, SSRF defense, hash pinning, WASM sandbox |
| [`docs/benchmarks.md`](docs/benchmarks.md) | textlint performance comparison and reproduction |
| [`docs/roadmap.md`](docs/roadmap.md) | Milestones and current progress |
| [`editors/vscode/README.md`](editors/vscode/README.md) | VS Code LSP extension settings and development |

## Workspace layout

```
crates/
  tzlint_ast                 frozen ABI types (index-based AST, Span)
  tzlint_abi                 shared-memory plugin ABI
  tzlint_pdk                 rule-author SDK (Rule / Context / Fix)
  tzlint_core                parser + lint engine + config + cache + io + filters
  tzlint_rules               built-in native rules
  tzlint_morphology_native   lindera / IPADIC morphology backend
  tzlint_plugin_host         native wasmtime plugin host
  tzlint                     Rust embedding facade (`tzlint::Linter`)
  tzlint_wasm                browser / Node wasm bindings (`wasm-bindgen`)
  tzlint_lsp                 LSP server (synchronous JSON-RPC 2.0)
  tzlint_cli                 the `tzlint` binary
```

## Build

```sh
cargo build          # or: just build
cargo test           # or: just test
just check           # rustfmt + clippy + tests (CI-equivalent)
```

MSRV: Rust **1.98** — rolling policy: **latest stable − 2** (tracking wasmtime's "last 3
stable releases"); bumped each Rust release. Development uses the latest stable.
License: **Apache-2.0**.

Documentation lives under [`docs/`](docs/) and is written in English. The Japanese-facing landing
page is [`README.md`](README.md); this file mirrors it in English.
