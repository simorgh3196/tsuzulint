# TsuzuLint for VSCode

An LSP client for VSCode that surfaces `tzlint` diagnostics and autofixes for Markdown, CSV, and
TSV documents. It spawns `tzlint lsp` over stdio and uses the language server for diagnostics and
code actions, so editor results match the CLI (including CJK and astral-plane UTF-16 column
mapping) without reimplementing rules in JavaScript.

## Prerequisites

Install the `tzlint` binary (with the `lsp` subcommand) and make it available on `PATH`, or set
`tzlint.binaryPath` to its absolute path.

```sh
cargo install --path crates/tzlint_cli
# or use the release binary / npm wrapper
```

`tzlint lsp` uses the cached default Japanese morphology dictionary and never blocks editor
startup on a network fetch. Run `tzlint dict fetch` once to pre-warm the cache and enable
morphology-backed rules (such as `no-doubled-joshi`) in VS Code; on a cold cache the server notes
that the dictionary is not cached yet and runs surface rules until you fetch and restart it.

## Features

- Starts `tzlint lsp` (with `--config <PATH>` when `tzlint.configPath` is set) and syncs
  Markdown, CSV, and TSV documents to the server. CSV/TSV untitled documents use their language
  id when the URI has no extension.
- Publishes server diagnostics with the rule ID as the diagnostic code and exact source ranges.
- Quick Fix code actions for each diagnostic's fixes plus a `source.fixAll.tzlint` ("Fix all
  auto-fixable issues") source action, provided by the language server.
- Commands:
  - **TsuzuLint: Lint Document** (`tzlint.lint`) — asks the server to re-lint the active document.
  - **TsuzuLint: Fix Document** (`tzlint.fix`) — applies the server's `source.fixAll.tzlint` edit.
  - **TsuzuLint: Fix All Issues** (`tzlint.fixAll`) — applies the server's
    `source.fixAll.tzlint` edit.
  - **TsuzuLint: Restart Language Server** (`tzlint.restartServer`) — stops and restarts the LSP
    server (for example after installing `tzlint` or editing the config).
- Changing `tzlint.binaryPath` or `tzlint.configPath` restarts the language server automatically.
- A warning is shown once per configured binary path when `tzlint` cannot be found (with links to
  settings and the TsuzuLint output channel), avoiding repeated popups while typing.

## Settings

| Setting             | Type   | Default  | Description                                                                                                                     |
| ------------------- | ------ | -------- | ------------------------------------------------------------------------------------------------------------------------------- |
| `tzlint.binaryPath` | string | `tzlint` | Path to the `tzlint` executable launched as `tzlint lsp`. A bare name is resolved via PATH.                                      |
| `tzlint.configPath` | string | `""`     | Path passed as `--config <PATH>` to `tzlint lsp`. Empty means config discovery by walking up from the workspace directory.       |

The editor lints on open, on change, and on save through LSP document synchronization; the old
CLI-only `runOnChange`, `runOnSave`, and `debounceMs` settings are no longer used.

## Development

```sh
npm install
npm run typecheck
npm run build
npm test
```

- `npm run watch` rebuilds `dist/extension.js` on changes.
- `src/lspConfig.ts` is VSCode-free and unit-tested with Node's built-in `node:test` runner.
- Packaging/publishing with `vsce` is planned alongside the Marketplace workflow (R18); until
  then, load the extension from this directory in an Extension Development Host after
  `npm run build`.

## Contract

The extension launches `tzlint lsp` (or `tzlint --config <PATH> lsp`) over stdio and speaks LSP
3.17: `textDocumentSync` is Full (`1`), diagnostics are published by the server, and code actions
include `quickfix` and `source.fixAll.tzlint`. The language server lints through the same dispatch
entry as the CLI, keeping editor and CLI results in parity.
