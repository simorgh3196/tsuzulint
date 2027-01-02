# TsuzuLint

**English** | [日本語](README.ja.md) | [简体中文](README.zh-CN.md) | [한국어](README.ko.md)

> **Status: pre-release (0.1.0 in progress).** The Japanese linting core, LSP server, and editor
> integration are shipped, including **88 built-in rules** (79 default-on, 2 deprecated default-off,
> and 7 opt-in `ja-spacing` rules; 24 rules in `ja-technical-writing`, matching all 23 upstream
> rules plus `no-mixed-zenkaku-hankaku-alphabet`). Remaining 0.1.0 work is release packaging
> (prebuilt binaries, npm packages, VS Code Marketplace publishing); see
> [`docs/roadmap.md`](docs/roadmap.md).

- **88 built-in rules** — 79 enabled by default, plus full parity with
  `textlint-rule-preset-ja-technical-writing`, the 7 opt-in `ja-spacing` rules, and `ja-basic`.
- **Zero-config Japanese morphology** — the default IPADIC dictionary is auto-fetched and cached
  on first use and is never embedded in the binary.
- **Multilingual core** — the language-neutral `prh` rule loads `.prh.yml`, Proofdict,
  `pattern-rules.yml`, and extended dictionaries; `prh verify` and `prh migrate` cover CI and
  migration. Japanese ships full presets, while English, Chinese (`--lang zh`), and Korean
  (`--lang ko`) work out of the box with `prh`, diagnostic `filters`, automatic English
  diagnostics, Markdown rules, and custom WASM plugins (Chinese/Korean morphology and
  language-specific presets are planned).
- **Opt-in and filters** — `"default-rules": false` mirrors textlint's opt-in model; `filters`
  suppress diagnostics via `comments`, `node-types`, and `allowlist`.
- **Editor and plugins** — `tzlint lsp` and the VS Code extension in
  [`editors/vscode/`](editors/vscode/README.md); Plugin ABI v1 with a native `wasmtime` host and a
  browser/Node `tzlint_wasm` bridge.
- **Fast and migration-friendly** — roughly **15× faster** than Node `textlint` on the full
  `ja-technical-writing` preset with much lower memory use (see
  [benchmarks](docs/benchmarks.md)); rule names, `.prh.yml` dictionaries, and suppression comments
  carry over from textlint (see [migrating from textlint](docs/migration-from-textlint.md)).

**TsuzuLint** is a high-performance natural-language linter written in Rust and a fast, embeddable
Japanese `textlint` replacement with a multilingual core. **Brand:** TsuzuLint. **Command / crates:**
`tzlint` (`tzlint_*`) — a short command name behind a longer brand (e.g. Visual Studio Code →
`code`). **Goals:** execution speed (index-based AST, zero-copy plugin reads, single-traversal
scheduler), portability (native + `wasm32`, browser as a first-class design target), easy rule
extension (Rust PDK, layered Plugin ABI v1), safe breaking changes (frozen AST core, additive
tables, `bytecheck`), and strong tests and docs.

## Usage

[Install `tzlint`](docs/install.md) — from source today (`cargo install --git …` or
`cargo build --release` → `target/release/tzlint`). Prebuilt binaries, an npm wrapper, and VS Code
Marketplace publishing ship with 0.1.0; the VS Code extension is already implemented in
[`editors/vscode/`](editors/vscode/README.md). Then:

```sh
# Write a starter .tzlintrc.json in the working directory (--lang ja|en|ko|zh|none; default ja).
tzlint init
# Or specify a language explicitly (e.g. for a fresh project):
# tzlint init --lang en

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
tzlint prh verify prh/web.prh.yml
tzlint prh migrate .prh.yml --output terms.yaml

# Fetch, verify, and cache the morphology dictionary (pre-warm for CI / offline runs).
tzlint dict fetch
tzlint dict fetch --lang ja

# Run the Language Server Protocol server over stdio (used by the VS Code extension).
tzlint lsp
```

`tzlint init` writes `.tzlintrc.json` with `"language": "ja"`, which activates the Japanese rules.
Pass `--lang en`, `--lang ko`, `--lang zh`, or `--lang none` for other languages. A directory
argument is searched recursively for `.md`/`.markdown` files (hidden entries and symlinks are
skipped); globs (`*`, `?`, `[...]`, `**`) match exactly, so quote them to keep the shell from
expanding them first.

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
$ tzlint init
$ printf '# 見出し\n\nこれはﾊﾛｰという文です。\n' | tzlint lint -
<stdin>:3:4: warning: 半角カタカナは推奨されません。全角カタカナを使ってください。 [no-hankaku-kana]
1 file(s) checked, 1 issue(s) found
```

`no-hankaku-kana` is scoped to Japanese, so the starter `"language": "ja"` config is what makes
the diagnostic fire.

### Config quick start

A minimal `.tzlintrc.jsonc` for a Japanese project that switches built-ins to opt-in mode and
combines presets, terminology dictionaries, and diagnostic filters (see
[`docs/config-reference.md`](docs/config-reference.md) for details):

```jsonc
{
  // Make built-in rules opt-in (the textlint model).
  "default-rules": false,
  "language": "ja",
  "message-language": "ja", // or "en"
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

For non-Japanese projects (`language: "en"`, `"zh"`, or `"ko"`), keep `"default-rules": false`
and opt into the rules you need. `prh`, `filters`, Markdown rules, and custom WASM plugins work
unchanged, and non-Japanese `language` values default built-in diagnostics to English. Chinese and
Korean morphology and language-specific presets are planned; the Japanese presets remain available
for bilingual or Japanese projects.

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
| [`docs/acknowledgments.md`](docs/acknowledgments.md) | Upstream projects, references, and license notes |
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

## Acknowledgments & References

TsuzuLint is built on the ideas and specifications of many open-source projects and standards. We
gratefully acknowledge **textlint** and the **textlint-ja** rule ecosystem, **markdownlint**,
**prh**, **Proofdict**, the **JTF Japanese Style Guide**, **Lindera** and **MeCab/IPADIC**,
**markdown-rs**, **rkyv**, and **Wasmtime** — among the many others listed in
[`docs/acknowledgments.md`](docs/acknowledgments.md). That page records the full upstream list,
the clean-room boundary, and license notes for third-party dictionaries.

## Build

```sh
cargo build          # or: just build
cargo test           # or: just test
just check           # rustfmt + clippy + tests (CI-equivalent)
```

See [`docs/build-cache.md`](docs/build-cache.md) for build times, disk use, and worktree cache
guidance.

MSRV: Rust **1.98** — rolling policy: **latest stable − 2** (tracking wasmtime's "last 3
stable releases"); bumped each Rust release. Development uses the latest stable.
License: **Apache-2.0**.

Documentation under [`docs/`](docs/) is written in English. This README is available in
[English](README.md), [Japanese](README.ja.md), [Simplified Chinese](README.zh-CN.md), and
[Korean](README.ko.md).
