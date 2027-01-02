# Embedding and distribution

> Status: the Rust embedding surface (`tzlint::Linter`), the synchronous LSP server
> (`tzlint lsp` / `tzlint_lsp`), and the VS Code LSP client (`editors/vscode/`) are shipped,
> along with the Japanese morphology-enabled wasm build (`tzlint_wasm`). The wasm build exposes
> the browser/Node lint, detailed diagnostics, autofix, dictionary parsing, and plugin bridge
> documented below. The full npm browser package remains packaging work around this surface.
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

## Browser and Node (`tzlint_wasm`)

The `tzlint_wasm` package is the JS/TS embedding surface for both browsers and Node. It wraps the
same `tzlint` lint/fix dispatch as the CLI and LSP, so rule selection, severity, message locale,
and fixes agree with the native binary. The default build includes the morphology backend; a
`--no-default-features` build omits it (and `registerDictionary`).

### Linter and document APIs

- **`new TsuzuLint(configJson)`** — constructs a linter from a JSON config string (an empty
  string uses the default config). Invalid config throws a JS error. Config rules, aliases,
  options, `language`, and `message-language` follow [`config-reference.md`](config-reference.md).
- **`lint(text)`** — lints Markdown and returns the diagnostics JSON array with `ruleId`,
  `severity`, `message`, and byte offsets `start`/`end` (the same wire shape as the CLI/Rust
  facade).
- **`lintDetailed(text)`** — returns richer diagnostics that additionally carry 1-based UTF-16
  positions `line`, `column`, `endLine`, and `endColumn` (matching editor and LSP addressing,
  with astral characters counting as two code units) plus `fixes` (the diagnostic's replacement
  edits). Use this for editors and `@textlint/editor`-style integrations that render ranges and
  apply quick fixes directly.
- **`fix(text)`** — applies autofixes to a fixpoint (≤10 passes, deterministic overlap
  resolution) and returns the fixed text, matching `tzlint fix` / `tzlint_core::fix`.
- **`registerDictionary(lang, compressed, pinHex)`** — registers a hash-pinned, compressed
  dictionary (default morphology build only). `compressed` is the `.dict.zst` container bytes and
  `pinHex` is the 64-character lowercase BLAKE3 pin over those compressed bytes. wasm verifies
  the pin before decompressing; wrong pin, malformed container, or unsupported language throws.
  The host owns fetching and caching (see [Dictionary distribution (web)](#dictionary-distribution-web)).

### In-memory dictionary parsing

**`parseDictionary(text, filename)`** parses dictionary text already loaded by the caller, without
any filesystem or network I/O. `filename` supplies the extension/kind hint and mirrors the CLI's
format detection: legacy prh `.prh.yml`/`.prh.yaml`, Proofdict (JSON/JSONC or YAML),
`pattern-rules.yml`, and the extended TsuzuLint JSONC/YAML dictionary format. It returns a JSON
string (matching `lint` and `lintDetailed`) encoding `{ terms, imports }`, where `terms` is the
normalized extended terminology entries array and `imports` is the list of relative dictionary
paths declared by the source (the caller resolves, fetches, and parses those recursively if
desired). Malformed or unsupported input throws. For example:

```js
const { terms, imports } = JSON.parse(parseDictionary(text, filename));
```

### Dictionary default metadata

- **`defaultDictionaryUrl(lang)`** — returns the built-in default dictionary download URL for
  `lang` (currently `ja`, matched by primary subtag so `ja-JP` also resolves), or `undefined` when
  no default exists.
- **`defaultDictionaryPin(lang)`** — returns the matching 64-hex BLAKE3 pin, or `undefined`.

These are module exports, not `TsuzuLint` methods. Fetch the URL, verify/cache the compressed
bytes on the JS side, then pass them to `linter.registerDictionary(lang, compressed, pinHex)`.

### Plugin ABI bridge

- **`abiVersion()`** — module export returning the plugin ABI version implemented by the wasm
  host (`1` today). It matches the native host's `ABI_VERSION` and the guest export
  `tzlint_abi_version()`.
- **`linter.registerPlugin(metaDirBytes, invokeFn)`** — registers a standard TsuzuLint `.wasm`
  plugin built against the Rust PDK. `metaDirBytes` is the `TZLD` interface directory returned
  by the guest's `tzlint_meta()` export; `invokeFn` bridges one lint pass at a time:
  `invokeFn(requestDirBytes) -> responseDirBytes`. `tzlint_wasm` builds the `TZLD` request
  (`ast-core`, `run-config`, optional `morphology`, and optional `locale`) and validates the
  returned `TZLD` response (`lint-response`), enforcing the same checked boundary rules as the
  native host.

A standard `wasm32-unknown-unknown` plugin works unchanged in both hosts. The browser/Node
embedder instantiates the guest module directly with native `WebAssembly.instantiate` (there is
no WASM-in-WASM engine) and implements `invokeFn` with the guest's exported `memory`,
`tzlint_alloc`, `tzlint_free`, and `tzlint_lint`:

```js
import init, { TsuzuLint, abiVersion } from "@tsuzulint/wasm";

await init();

const bytes = await (await fetch("/plugins/my-pack.wasm")).arrayBuffer();
const { instance } = await WebAssembly.instantiate(bytes, {});
let exports = instance.exports;
let poisoned = false;

if (abiVersion() !== Number(exports.tzlint_abi_version())) {
  throw new Error("plugin ABI mismatch");
}

// Unpack the (ptr, len) u64 returned by tzlint_meta / tzlint_lint: low 32 = ptr, high 32 = len.
const unpack = (packed) => {
  const value = BigInt.asUintN(64, BigInt(packed));
  return { ptr: Number(value & 0xffff_ffffn), len: Number(value >> 32n) };
};
const readMemory = ({ ptr, len }) =>
  new Uint8Array(exports.memory.buffer, ptr, len).slice(); // copy before any guest alloc

const meta = unpack(exports.tzlint_meta());
let metaDirBytes;
try {
  metaDirBytes = readMemory(meta);
} finally {
  exports.tzlint_free(meta.ptr, meta.len);
}

const linter = new TsuzuLint(JSON.stringify({ language: "ja" }));
linter.registerPlugin(metaDirBytes, (requestDirBytes) => {
  if (poisoned) {
    throw new Error("plugin instance is poisoned; recreate the instance or Worker");
  }
  const ptr = exports.tzlint_alloc(requestDirBytes.length);
  if (requestDirBytes.length > 0 && ptr === 0) {
    throw new Error("guest allocation failed");
  }
  new Uint8Array(exports.memory.buffer, ptr, requestDirBytes.length).set(requestDirBytes);

  let res;
  try {
    res = unpack(exports.tzlint_lint(ptr, requestDirBytes.length));
  } catch (error) {
    // A trapped guest may be poisoned: never re-enter it (not even to call tzlint_free).
    // Mark/discard this WebAssembly instance and recreate it (or its Worker) before further calls,
    // matching the native wasmtime host.
    poisoned = true;
    throw error;
  }

  // Normal completion only: copy the response out, then free both guest buffers.
  const response = readMemory(res);
  exports.tzlint_free(res.ptr, res.len);
  exports.tzlint_free(ptr, requestDirBytes.length);
  return response;
});
```

The response buffer is copied out of guest memory before returning (or freeing) so later guest
allocations cannot invalidate it. Register metadata for each plugin before linting; plugin rules
participate in the same `rules`/severity/options resolution as built-in rules.

### Worker and extension architecture

Browser/Node embedders should keep `TsuzuLint`, guest plugin instances, and dictionary state off
the UI thread and isolate untrusted plugins:

- **Web Worker:** run the linter and plugin bridge in a dedicated Worker and communicate over
  `postMessage` (`lintDetailed`/`fix` requests in, diagnostics or fixed text out). This matches
  the `@textlint/editor`-style split: the editor owns the document/UI, and the worker owns the
  engine and plugins.
- **Chrome extension Offscreen Document:** Manifest V3 service workers cannot rely on long-lived
  in-memory WASM/plugin state across suspension, so extension embedders can host `tzlint_wasm`
  and plugin instances in an Offscreen Document and route editor requests to it (or to a Worker
  created from the extension).
- **Timeout and terminate protection for untrusted plugins:** browser `WebAssembly` has no fuel
  or epoch interruption like the native `wasmtime` host, and a synchronous guest call cannot be
  interrupted from inside the same thread. Run untrusted plugins in their own Worker (or isolate
  per plugin/group), enforce a host-side watchdog timer, and on timeout `terminate()` the Worker,
  discard the poisoned linter/instances, and recreate a fresh Worker. Termination also reclaims a
  runaway plugin's memory. Keep the bundled canonical ruleset available as the graceful fallback
  if dynamic plugin execution is unavailable or terminated.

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
- **The JS host owns the fetch, via `linter.registerDictionary(lang, compressedBytes, pinHex)`.**
  wasm verifies the pin and decompresses the bytes it is handed; the host fetches and caches them.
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
> already flow through the same shared `lint_document` / `fix` dispatch (M3 shipped), so native
> and plugin rules report identically in the CLI and LSP. `tzlint lsp` loads already-cached
> default dictionaries without blocking `initialize` on the network; running `tzlint dict fetch`
> once pre-warms morphology for LSP sessions.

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
