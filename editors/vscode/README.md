# TsuzuLint for VSCode

A CLI-backed VSCode extension that surfaces `tzlint` diagnostics and autofixes for Markdown
documents. It talks to the `tzlint` executable over stdin/stdout rather than reimplementing any
rules in JavaScript, so editor diagnostics match the CLI byte-for-byte (including CJK and
astral-plane UTF-16 column mapping).

## Prerequisites

Install the `tzlint` binary and make it available on `PATH`, or set `tzlint.binaryPath` to its
absolute path.

```sh
cargo install --path crates/tzlint_cli
# or use the release binary / npm wrapper
```

## Features

- Lints Markdown documents on open, on save, and after edits (debounced).
- Publishes diagnostics with rule ID as the diagnostic code and the exact source range.
- Quick Fix code actions for each diagnostic's `fixes[]`, plus a
  `source.fixAll.tzlint` ("Fix all TsuzuLint issues") action that applies a deterministic
  non-overlapping subset of fixes.
- Commands:
  - **TsuzuLint: Lint Document** (`tzlint.lint`)
  - **TsuzuLint: Fix Document** (`tzlint.fix`) — runs `tzlint fix -` and applies the fixed
    document.
  - **TsuzuLint: Fix All Issues** (`tzlint.fixAll`) — applies non-overlapping workspace edits.
- A warning is shown once per configured binary path when `tzlint` cannot be found (with links
  to settings and the TsuzuLint output channel), avoiding repeated popups while typing.

## Settings

| Setting              | Type    | Default   | Description                                                                 |
| -------------------- | ------- | --------- | --------------------------------------------------------------------------- |
| `tzlint.binaryPath`  | string  | `tzlint`  | Path to the `tzlint` executable.                                            |
| `tzlint.configPath`  | string  | `""`      | Explicit config passed as `-c`; empty means config discovery from the file. |
| `tzlint.runOnChange` | boolean | `true`    | Lint after edits, debounced.                                                |
| `tzlint.runOnSave`   | boolean | `true`    | Lint on save.                                                               |
| `tzlint.debounceMs`  | number  | `500`     | Debounce delay in milliseconds (minimum 0).                                 |

## Development

```sh
npm install
npm run typecheck
npm run build
npm test
```

- `npm run watch` rebuilds `dist/extension.js` on changes.
- `src/protocol.ts` is VSCode-free and unit-tested with Node's built-in `node:test` runner.
- Packaging/publishing with `vsce` is planned alongside the Marketplace workflow (R18); until
  then, load the extension from this directory in an Extension Development Host after
  `npm run build`.

## Contract

The CLI interface used here is documented in [`../../docs/json-output.md`](../../docs/json-output.md):
`tzlint lint - --format json` for diagnostics and `tzlint fix -` for fixed document output. Note
that `tzlint lint` exits `1` when diagnostics are present, which the runner treats as a
successful lint result; exit code `2` is treated as an operational error.
