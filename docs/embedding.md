# Embedding and distribution

> Status: the Rust embedding surface (`tzlint::Linter`), the synchronous LSP server
> (`tzlint lsp` / `tzlint_lsp`), and the VS Code LSP client (`editors/vscode/`) are shipped,
> along with the Japanese morphology-enabled wasm build (`tzlint_wasm` + `registerDictionary`).
> The full npm browser package and plugin ABI notes below describe the remaining surfaces.
> "Compiles to wasm" ≠ embeddable for free.

Three deliberate, semver'd surfaces:

1. **Rust library** (`tzlint_core` + a thin `tzlint` facade): a small stable embedding API
   built on `tzlint::Linter::from_config_json(config_json)` and `lint_text(text) ->
   Result<Vec<Diagnostic>, Error>`, distinct from the plugin ABI.
2. **npm package via `wasm-bindgen`:** one artifact for **browser and Node**, ergonomic JS
   API. The "write once" surface for JS/TS embedders.
3. **Optional Node native addon (`napi-rs`):** only if the wasm path is too slow.

- **Editors integrate primarily via LSP** (see [Language Server Protocol (LSP)](#language-server-protocol-lsp));
  in-process embedding is for build tools, CI libraries, the playground, or tighter-than-LSP
  integration.
- **`Host` provider trait** abstracts the I/O the engine needs (file, dictionary fetch,
  cache, clock) so native / Node / browser each inject their environment. Keep
  `tzlint_core` free of native-only hard deps (it must compile to `wasm32`).
- **Dynamic plugins degrade gracefully** without COOP/COEP → fall back to the bundled
  canonical ruleset; the API exposes whether dynamic plugins are available.

## Dictionary distribution (web)

> Status: the runtime-fetch model below is **shipped** for Japanese (the default wasm build
> with morphology enabled plus `registerDictionary`); the opt-in bundled sidecar is still design
> intent. The code-only wasm is light (~157 KiB brotli, measured); the morphology dictionary (tens
> of MB for Japanese) is the only real bandwidth term and is delivered separately. See
> [`morphology.md`](morphology.md) for the dictionary model.

- **Default: dictionary fetched at runtime, never embedded.** Hash-pinned, compressed,
  IndexedDB-cached, per-enabled-language. The npm/wasm artifact ships code only, so a code
  update never re-downloads the dictionary and a dictionary update never re-downloads the
  code. Rule sets that need no morphology fetch no dictionary at all.
- **The JS host owns the fetch, via `registerDictionary(lang, compressedBytes, pinHex)`.** wasm
  verifies the pin and decompresses the bytes it is handed; the host fetches and caches them.
  Because the host owns the fetch, warming up is just loading + registering during idle/splash
  time rather than on the first lint. Pairs with `<link rel="prefetch">` and a Service Worker
  precache (recommended patterns, not requirements).
- **Opt-in bundled variant** (e.g. a `@tsuzulint/dict-ja-*` sidecar package, or an
  all-in-one build) for offline / air-gapped / Electron / zero-config embedders. It is an
  explicit opt-in, never the default: bundling into the main artifact would force the
  dictionary on every embedder, break cache granularity, and entangle dictionary licenses
  with the binary.

## Language Server Protocol (LSP)

> Status: **shipped (M5)** — `crates/tzlint_lsp` exposed via `tzlint lsp`, consumed by the
> VS Code extension in [`editors/vscode/`](../editors/vscode/README.md). Plugin diagnostics
> will flow through the same path automatically once M3 (Plugin ABI) lands.

`tzlint lsp` (or `tzlint --config <PATH> lsp`) starts the language server over stdio. It
routes every lint through `tzlint_core::lint_document` and every autofix through
`tzlint_core::fix` — the exact same dispatch entries, per-format rule plans (Markdown, CSV,
TSV, falling back to `didOpen`'s `languageId` when a URI has no file extension), and
morphology registry (`build_morphology_registry`) used by the CLI.

### Framework and transport

`tzlint_lsp` is a **hand-rolled, synchronous JSON-RPC 2.0 server** with no async runtime and
no `tower-lsp` or `lsp-server` dependency (its only external dependency is `serde_json`).
Transport uses standard LSP `Content-Length` framing (`crates/tzlint_lsp/src/framing.rs`):

- Case-insensitive `Content-Length` header parsing (extra headers are tolerated).
- Hard cap of **64 MiB** per frame (`MAX_FRAME_SIZE`), rejected as soon as the header is
  parsed so oversized frames cannot allocate unbounded memory.
- Pure `LspServer::handle_message(&mut self, body: &str) -> Vec<String>` state machine driven
  by `run_stdio` / `run_streams`.

### Protocol surface and capabilities

| Capability / method | Behavior |
| --- | --- |
| `initialize` / `initialized` / `shutdown` / `exit` | Standard LSP lifecycle; duplicate `initialize` returns JSON-RPC `-32600`, unknown requests return `-32601`, unknown notifications are ignored. |
| `textDocumentSync` | **Full (`1`)** — handles `didOpen`, `didChange`, `didSave`, and `didClose` (publishes an empty diagnostic list on close). |
| `textDocument/publishDiagnostics` | Published on open, change, save, and close using the rule ID as `code` and LSP severity mapping. |
| `textDocument/codeAction` | Advertised when the client declares `codeActionLiteralSupport`; provides `quickfix` actions for per-diagnostic fixes and `source.fixAll.tzlint` (fixed-to-fixpoint via `tzlint_core::fix`). |

### `positionEncoding` negotiation

`crates/tzlint_lsp/src/position.rs` layers 0-based LSP `(line, character)` positions on top
of `tzlint_core::LineIndex`:

- During `initialize`, if the client lists `"utf-8"` (case-insensitive) in
  `capabilities.general.positionEncodings`, the server negotiates **`"utf-8"`** (byte offset
  from line start).
- Otherwise it defaults to **`"utf-16"`** (UTF-16 code units; astral-plane characters such as
  emoji count as 2, BMP CJK characters count as 1).
- `\r\n`, `\n`, and standalone `\r` are all recognized as line terminators in both encodings.
- Out-of-range and mid-character offsets clamp safely without panicking.

### Editing latency and incremental strategy

The baseline strategy is **synchronous full re-parse and full re-lint on every full-document
sync (`textDocumentSync: 1`)**, with **no server-side debounce**. Keeping the server
deterministic and stateless per lint avoids stale diagnostics and async runtime overhead;
clients that want typing debounce can apply it before sending `didChange`.

A block-level incremental cache (and the `tree-sitter-md` incremental parser escape hatch)
remains deferred and **correctness-gated**: any future incremental optimization must produce
byte-for-byte identical diagnostics and ranges to the full-document dispatch path.

### CLI/LSP parity gate

CI enforces parity in `crates/tzlint_cli/src/app.rs` with:

- `lsp_matches_cli_diagnostics_and_fix_for_markdown_fixture`
- `lsp_matches_cli_diagnostics_and_fix_for_csv_fixture`
- `lsp_command_runs_protocol_over_injected_streams`

These tests verify that `tzlint lint` and `tzlint lsp` agree on diagnostic rule IDs,
severities, ranges, and ordering, and that `source.fixAll.tzlint` matches `tzlint_core::fix`
directly (note that CLI `tzlint fix` end-to-end parity is not asserted by these tests).

### Minimal editor setup

#### VS Code

Install the `tzlint` binary on `PATH` (or configure `tzlint.binaryPath`), then use the
client in [`editors/vscode/`](../editors/vscode/README.md). Relevant settings:

- `tzlint.binaryPath` (default: `"tzlint"`) — executable invoked as `tzlint lsp`.
- `tzlint.configPath` (default: `""`) — passed as `--config <PATH>`; empty uses upward
  config discovery from the workspace directory.

#### Neovim

With `tzlint` on `PATH` (built-in LSP client in Neovim 0.10+):

```lua
vim.api.nvim_create_autocmd("FileType", {
  pattern = { "markdown", "csv", "tsv" },
  callback = function(args)
    local root = vim.fs.root(args.buf, {
      ".tzlintrc.jsonc",
      ".tzlintrc.json",
      ".tzlintrc.yaml",
      ".tzlintrc.yml",
      ".tzlintrc",
      ".git",
    }) or vim.fn.getcwd()
    local capabilities = vim.lsp.protocol.make_client_capabilities()
    capabilities.general = capabilities.general or {}
    -- Omit to use the default "utf-16" encoding.
    capabilities.general.positionEncodings = { "utf-8", "utf-16" }
    vim.lsp.start({
      name = "tzlint",
      cmd = { "tzlint", "lsp" },
      root_dir = root,
      cmd_cwd = root,
      capabilities = capabilities,
    })
  end,
})
```

To use an explicit config file, set `cmd = { "tzlint", "--config", "/path/to/.tzlintrc.json", "lsp" }`.
