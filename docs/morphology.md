# Morphology (Japanese; ko/zh planned)

> Status: **shipped for Japanese (IPADIC)** — on the native CLI/LSP (with automatic provisioning
> of the built-in default dictionary), and in the wasm build by default. The model reserves Korean
> and Chinese, but they are not wired yet (see [Languages](#languages)).

Morphology-dependent rules (e.g. [`no-doubled-joshi`](rule-development.md)) need a tokenized,
part-of-speech-tagged view of the text. TsuzuLint produces that through a backend-agnostic
**provider seam**, fed by a **dynamic, non-embedded dictionary**.

## The model

- **`MorphologyProvider`** (`tzlint_pdk`) — the seam a tokenizer backend implements:
  `lang() -> Lang` and `analyze(text, base_offset, node) -> Result<MorphologyV1, _>`. It is
  `no_std`/`alloc` and names no concrete tokenizer; backends are injected Host-style, so the
  core stays dictionary-free and `wasm32`-clean by default.
- **`MorphologyV1`** (`tzlint_ast`) — a frozen, additive table keyed by node. Each `Token`
  carries `surface`, `lang`, `tagset`, optional `reading`/`base_form`, and **open `(key, value)`
  feature pairs**. The open `FeatureKey` (a bare `u32`) is deliberate: a new dictionary scheme
  emits its own columns without forcing a `V1 → V2` bump. An `is_unknown` flag marks
  out-of-vocabulary runs the analyzer guessed rather than looked up.
- **The lindera backend** (`tzlint_morphology_native`) is the shipped provider. It is
  target-agnostic (native **and** `wasm32`) but lives outside the morphology seam, so the seam
  crates (`tzlint_ast`/`tzlint_pdk`/`tzlint_core`) never depend on it — enforced by a CI
  dependency-tree check. It maps IPADIC's `details()` columns to the canonical feature keys.

The analysis pass runs only the providers whose language an enabled rule actually requires, and
folds the result into one `MorphologyV1` per document for the engine. The registry and the
node-keyed table are described in
[`design/morphology-registry-and-fingerprint.md`](design/morphology-registry-and-fingerprint.md).

## Dictionaries (dynamic, not embedded)

Dictionaries are **provisioned at runtime**, never compiled into the binary:

- The source is a **hash-pinned, compressed container** (`.dict.zst`). On use it is verified
  against `pin` — a BLAKE3 hash over the **compressed** bytes — **before** decompression, then
  decompressed in memory and assembled into a lindera `Dictionary`. A wrong pin, malformed pin,
  or undecodable container is an error, never a panic.
- It is **cached** keyed by the pin (the verified **compressed** blob is stored as
  `<pin-hex>.dict` and re-verified on every load; a corrupt cache entry self-heals by
  re-provisioning). The dictionary's identity (its pin) is part of the document cache key, so a
  dictionary upgrade invalidates stale cached diagnostics.
- It is provisioned **only when a rule active for the current run needs that dictionary's
  language** — a run that lints no Japanese-rule input does no network or disk work.
- The document cache key folds the **actual provisioned `DictId` pin** (or empty when morphology
  is unavailable/disabled), so an offline fallback run never poisons a warm-dictionary cache
  entry.

The container is a positional, self-describing blob (no per-member name strings); its format and
the in-memory bridge are documented in
[`design/dictionary-container-and-cli-wiring.md`](design/dictionary-container-and-cli-wiring.md).
Maintainers build one from lindera's embedded IPADIC with the `pack_ipadic` example, compress it
(`zstd`), and publish its `b3sum` as the config `pin`.

### Built-in default dictionary (`Auto` mode)

The core ships a **default dictionary descriptor** (`DefaultDict` / `DEFAULT_JA_DICT` in
`tzlint_core::dict`, re-exported by the `tzlint` facade): the Japanese IPADIC `.dict.zst`
release asset URL and its 64-hex BLAKE3 pin. `default_dictionary(lang)` resolves a language tag
by its primary subtag case-insensitively (`ja`, `JA`, `ja-JP`, `ja_JP` all match). The
dictionary bytes are **not embedded** in the binary or wasm.

With `morphology` omitted or `null` (the default `Auto` mode), the native CLI/LSP provisions
this default dictionary **only when an active rule needs Japanese**. It is validated against
the pinned BLAKE3 hash before decompression, and the verified compressed blob is cached so later
runs need no network I/O.

### Shared user cache

The default dictionary uses a user-shared cache directory, resolved in this order:

1. `TZLINT_DICT_CACHE_DIR` (when non-empty)
2. `$XDG_CACHE_HOME/tzlint/dict`
3. `~/.cache/tzlint/dict` on Unix, or `%LOCALAPPDATA%\tzlint\dict` on Windows
4. Fallback: `<cwd>/.tzlint/dict` (when no ambient cache location is available)

Cache entries are named by the 64-hex pin (`<pin>.dict`). An explicitly configured custom
`morphology: { path | url, pin, lang? }` dictionary is cached in the project-local
`.tzlint/dict/` directory instead.

### Configuration, CLI controls, and error policy

`morphology` has three modes:

- **Omitted / `null` — `Auto` (default):** use the built-in default dictionary when an active
  rule needs Japanese.
- **`false` — `Disabled`:** never fetch or load a dictionary; morphology-dependent rules are
  skipped silently.
- **`{ path | url, pin, lang? }` — `Custom`:** explicitly configured, strict provisioning.
  Exactly one of `path`/`url`; `pin` is the 64-hex BLAKE3 over the compressed container; `lang`
  defaults to `"ja"` (the only supported language today).

```jsonc
{
  "morphology": {
    "path": "dict/ipadic.dict.zst",   // local container (or "url" for an https source)
    "pin":  "<64 hex BLAKE3 over the compressed container>",
    "lang": "ja"                       // only "ja" is supported today
  }
}
```

- **Disable automatic provisioning:** pass the global `--no-default-dictionary` flag or set
  `TZLINT_NO_DEFAULT_DICT=1` (or `true`, case-insensitive). This applies to `Auto` mode only
  (equivalent to skipping morphology rules); an explicit `Custom` dictionary is unaffected.
- **Pre-fetch / CI and Docker setups:** `tzlint dict fetch` explicitly provisions, verifies, and
  caches the dictionary, then prints the cache path and pin to stdout. It ignores
  `--no-default-dictionary` (use it precisely to pre-fetch for later runs). `--lang <lang>`
  selects a default dictionary language (defaults to `ja`); with a `Custom` config it must match
  the configured `morphology.lang`, and with `morphology: false` it is required to fetch a
  default dictionary explicitly. Failure is strict (exit code `2`).
- **Error policy:**
  - `Custom`: provisioning failure is a **hard error** (exit `2`).
  - `Auto`: if a verified cached blob exists, it is used offline with zero network I/O; on a
    cache miss, the CLI fetches via `Host::fetch` (`CliHost` uses HTTPS, SSRF-validated URLs,
    redirect re-validation, and at most 5 redirect hops). If the automatic fetch fails (offline
    or air-gapped environment), the CLI emits a clear warning on stderr explaining how to fetch,
    configure, or disable it, and continues linting with surface rules only.
- **LSP cached-only startup:** `tzlint lsp` never blocks `initialize` on a network fetch in
  `Auto` mode. It loads an already-cached verified default dictionary immediately; on a cold
  cache it prints a stderr note suggesting `tzlint dict fetch` and runs with surface rules until
  the cache is populated (restart the server after fetching).

## Web delivery & loading

> The code-only wasm payload is small (~157 KiB brotli, measured: parser + config + engine); a
> Japanese dictionary is tens of MB. The dictionary — not the code — dominates web traffic, so it
> stays a separately cached artifact and is **never** embedded in the wasm.

- **One default artifact.** `tzlint_wasm` enables the `morphology` feature by default, so the
  shipped wasm bundles the Japanese backend and morphology rules fire with the same analysis as the
  CLI once a dictionary is registered. Until then morphology-dependent rules stay inert. The feature
  is named for the capability, not the backend, and is language-neutral — the language is chosen at
  runtime by the dictionary you register, not at compile time. `--no-default-features` still
  produces a tokenizer-free build for embedders that need no morphological analysis (the Rust
  `tzlint` facade keeps `morphology` opt-in).
- **Default source metadata exports.** `tzlint_wasm` exports `defaultDictionaryUrl(lang)` and
  `defaultDictionaryPin(lang)` so browser/Node embedders can obtain the built-in default source
  URL and BLAKE3 pin (currently for `ja`; they return no value for languages without a default).
- **`registerDictionary(lang, compressedBytes, pinHex)`** is the JS surface. The host owns the
  fetch **and** the IndexedDB/OPFS cache; wasm only verifies the pin and decompresses the bytes it
  is handed (the same container/pin pipeline as the CLI). This keeps fetch policy, caching, and
  offline strategy in the embedder's hands. The wasm build never auto-fetches the default
  dictionary.
- **Warm up by fetching ahead of the first lint.** Because the host owns the fetch, an app can
  load + `registerDictionary` during idle/splash time instead of paying the latency inline. Pairs
  with `<link rel="prefetch">`/`rel="preload"` for the dictionary URL and a Service Worker
  precache for offline use; second and later visits hit the cache and transfer zero bytes.
- **Dictionary size levers** (independent of delivery): prefer a compact base dictionary over
  expanded variants (plain IPADIC over NEologd; UniDic only when its precision is needed), ship
  compressed, trim features to those the enabled rules read, and offer a reduced **"lite"
  dictionary** for the playground.
- **An opt-in bundled variant** (a sidecar package / all-in-one build) for offline / air-gapped /
  Electron / zero-config use is never the default — see [`embedding.md`](embedding.md).

## Languages

- **Japanese (IPADIC)** ships today and powers `no-doubled-joshi`.
- **Korean and Chinese are reserved, not yet wired.** The frozen model already carries
  `Lang::{KO, ZH}` and `Tagset::{KO_DIC, CC_CEDICT}`, and features are open, so adding them is
  **additive** (no ABI bump). lindera serves ja/ko/zh from one engine; what remains is a
  per-scheme `analyze` column mapping (ko-dic / CC-CEDICT columns differ from IPADIC), deriving
  the `Lang`/`Tagset` from the dictionary's metadata instead of the current IPADIC hard-coding,
  relaxing the `"ja"`-only config/wasm guards, packing the dictionaries, and — the real work —
  designing the Korean/Chinese rules that consume the tokens.
- **UniDic** (`Tagset::UNIDIC`) is reserved but unexercised; Japanese ships on IPADIC.

## Licenses

The tokenizer **engine** (lindera, **MIT**) is the only morphology code in the binary/wasm.
**Dictionaries are not embedded** — each is fetched or packed separately under its own license,
so a share-alike dictionary (CC-CEDICT) never attaches its terms to the artifact:

| Dictionary | Language | License (summary) |
| --- | --- | --- |
| IPADIC | ja | BSD-style (IPADIC license) |
| UniDic | ja | tri-license (GPL / LGPL / BSD) |
| mecab-ko-dic | ko | Apache-2.0 |
| CC-CEDICT | zh | CC BY-SA (share-alike) |

These are summaries; consult each dictionary's upstream for exact terms before redistributing a
packed container. Because the dictionary travels as a separate artifact, redistributing one is a
decision the operator makes explicitly, with that dictionary's license in view.
