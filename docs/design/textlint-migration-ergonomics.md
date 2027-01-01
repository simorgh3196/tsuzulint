# Design: Textlint Migration Ergonomics (Default Dictionary, prh/Proofdict, Filters, Opt-In Activation)

> Status: **implemented.** This design covers four ergonomic improvements identified by testing
> real-world OSS projects built on `textlint` (`bun913/textlint-rule-aws-service-name`,
> `kufu/textlint-rule-preset-smarthr`, `h1data/weblate-check-textlint`, `ics-creative` prh
> dictionaries, and `proofdict`) against TsuzuLint.
>
> Historical note: the terminology rule originally named `ja-prh` is now canonical `prh`;
> `ja-prh` and `tzlint_rules::rules::ja_prh` remain backwards-compatible aliases, and
> diagnostics use `rule_id: "prh"`. References below use the original name.

## 1. Opt-In Rule Activation (`default-rules`) & `ja-spacing` Preset

### Problem
TsuzuLint activates all non-deprecated built-in rules by default (opt-out: 79 of 88 rules on).
Projects migrating from `textlint` (which is opt-in) often want only `ja-prh` or only
`ja-technical-writing` without disabling 50+ markdownlint rules individually.

### Design
- Add a top-level boolean config key **`default-rules`** (default: `true`), mapped to
  `Config::default_rules: bool` (with an explicit `impl Default for Config` setting
  `default_rules: true`).
  - `default-rules: true` (default): unchanged opt-out behavior.
  - `default-rules: false`: opt-in mode. Built-in rules absent from the resolved `config.rules`
    map (after `extends` preset layering) stay disabled; only rules enabled via `extends` or
    `rules` run.
  - Explicit `plugins` entries remain enabled unless disabled in `rules` (`"ns/rule": false`),
    since listing a `.wasm` path in `plugins` is already explicit opt-in.
- Add built-in preset **`ja-spacing`** (`Preset::JaSpacing`, implies `language: "ja"`), enabling
  the 7 opt-in Japanese spacing rules (`ja-space-between-half-and-full-width`,
  `ja-space-around-code`, `ja-space-around-link`, `ja-space-after-exclamation`,
  `ja-space-after-question`, `ja-no-space-between-full-width`,
  `ja-no-space-around-parentheses`).
- Share resolution through `tzlint::resolve_rules_from_map_with_default(rules, default_rules)` so
  CLI (`lint`, `fix`, `rules list/explain`), LSP, `tzlint::Linter`, `tzlint_wasm`, and CSV/TSV
  column overlays remain byte-for-byte identical.
- Fold `default_rules` into `config_fingerprint` so cache keys distinguish opt-in from opt-out.

## 2. prh, Proofdict, and Pattern-Rules Dictionary Support

### Problem
Real-world Japanese rule repositories revealed four gaps in `ja-prh`:
1. Some legacy `.prh.yml` dictionaries (e.g. `ics-creative/textlint-rule-preset-icsmedia`) write
   `patterns: "single string"` instead of a list.
2. Japanese JS regexes (e.g. `kufu/textlint-rule-preset-smarthr`) encode supplementary CJK planes
   via UTF-16 surrogate-pair ranges such as `[\uD840-\uD87F][\uDC00-\uDFFF]`, which Rust's
   `regex` / `fancy-regex` reject as invalid scalar values.
3. Diagnostic-only prohibited-phrase dictionaries (`@textlint-rule/textlint-rule-pattern`, e.g.
   SmartHR `pattern-rules.yml`: `patterns: [{ pattern, message }]`) have no `expected` field and
   cannot be loaded directly.
4. `proofdict` dictionaries (YAML single/multi-doc/list or JSON `{ rules: [...] }`) use `allows`
   including `/regex/flags` patterns and the `{{COMBINATION_WORD}}` placeholder.

### Design
- **`tzlint_core::prh`**:
  - Accept scalar or list for `RawRuleDetail.patterns` (`Option<StringOrList>`).
  - Allow `TermEntry.expected` to default to `""` (for `autofix: false` diagnostic-only terms).
  - Add `parse_proofdict(text, is_json) -> Result<TermDictionary, PrhError>` (YAML single entry,
    YAML sequence, multi-document `---`, and JSON/JSONC object/array/`{ rules: [...] }`), mapping
    `description` → `message`, `allows` → `allow`, `specs` → `specs`, and optional `expected`
    (omitted ⇒ `autofix: false`).
  - Add `parse_pattern_rules(text) -> Result<TermDictionary, PrhError>` for
    `patterns: [{ pattern, message }]` YAML dictionaries (`autofix: false`, empty `expected`).
- **`tzlint_rules::rules::ja_prh`**:
  - Add `normalize_js_regex(source)` before compiling regexes:
    - Convert UTF-16 surrogate-pair class sequences `[\uHHHH-\uHHHH][\uLLLL-\uLLLL]`
      (`0xD800..=0xDBFF`, `0xDC00..=0xDFFF`) into equivalent Unicode scalar ranges
      (e.g. `[\u{20000}-\u{2FFFF}]`), and unescape JS `\/` → `/` safely.
  - Extend `Term.allow` to `AllowMatcher::{Literal, Regex, CombinationWord}`:
    - `"{{COMBINATION_WORD}}"` ignores matches joined to adjacent alphanumeric words via `-` or `_`
      (e.g. `node-webkit`, `webkit-transform`).
    - `"/source/flags"` compiles as a regex and ignores matches overlapping/contained in an allow
      match.
  - Ensure `autofix: false` entries with empty `expected` emit diagnostics (using `message` or a
    prohibited-expression fallback) with zero fixes and without falsely triggering the idempotence
    guard.
- **`tzlint_cli::prh_dict`**:
  - Auto-detect extended `TermDictionary`, `pattern-rules`, `proofdict`, and legacy `prh`
    dictionaries in `parse_dictionary`, reusing the same loader across `lint`, `fix`, `prh verify`,
    and `prh migrate`.

## 3. Diagnostic Filters (`filters`)

### Problem
`textlint` projects rely on `filters` (`textlint-filter-rule-comments`,
`textlint-filter-rule-node-types`, `textlint-filter-rule-allowlist`) to suppress false positives
locally without disabling rules globally.

### Design
- Add a top-level `filters` config block (`Config::filters: FilterConfig`):
  ```jsonc
  {
    "filters": {
      "comments": true,
      "node-types": ["blockquote", "code", "link"],
      "allowlist": ["固有表現", "/https?:\\/\\/\\S+/"]
    }
  }
  ```
- **`filters.comments`** (default: `true`):
  - Parses directives inside AST `NodeKind::HTML` nodes (so fenced/inline code examples never
    trigger suppression).
  - Supports both `tzlint-*` and `textlint-*` directives for seamless migration:
    - `<!-- tzlint-disable [r1, r2] -->` / `<!-- tzlint-enable [r1, r2] -->`
    - `<!-- tzlint-disable-next-line [r1, r2] -->`
    - `<!-- tzlint-disable-line [r1, r2] -->`
    - `<!-- textlint-disable ... -->` / `<!-- textlint-enable ... -->` /
      `<!-- textlint-disable-next-line ... -->`
  - Rule IDs are canonicalized (aliases such as `MD001` match their canonical id).
- **`filters.node-types`** (default: empty):
  - Accepts kebab-case (`blockquote`, `code`, `inline-code`, `link`, `heading`, `html`, `table`,
    `emphasis`, `strong`, `list`, `list-item`, `image`, `yaml`, `toml`, `math`, `footnote-definition`)
    and `textlint` PascalCase aliases (`BlockQuote`, `CodeBlock`, `Code`, `Link`, `Header`, `Html`,
    etc.), validated at config load time.
  - Suppresses diagnostics whose span falls within a matching AST node's span.
- **`filters.allowlist`** (default: empty):
  - Accepts literals or `/source/flags` regexes (compiled with the same bounded hybrid engine).
  - Suppresses diagnostics whose span is contained within or overlaps an allowlisted match in the
    document text.
- **Single dispatch parity**:
  - Filtering runs inside `tzlint_core` (`lint_ast_into` / `lint_document`) after native + plugin
    diagnostics are collected, before `fix` applies edits and before diagnostics are returned to
    CLI, LSP, `tzlint::Linter`, and `tzlint_wasm`.
  - `FilterConfig` is folded into `config_fingerprint` (omitted when at default to preserve
    fingerprint stability when unused, or explicitly encoded with a discriminant).

## 4. Default Morphology Dictionary

### Problem
Morphology-backed Japanese rules (`no-doubled-joshi`, `no-mix-dearu-desumasu`,
`ja-no-redundant-expression`, etc.) are enabled by default in `ja-technical-writing`, but stay
silently inert unless the user manually constructs a `.dict.zst` container and writes a
`morphology` config block.

### Design
- Keep the core architectural invariants intact: **never embed the ~13 MiB dictionary in the
  binary/wasm**, always verify BLAKE3 pin before decompression, and provision **only** when an
  active rule in the run requires that language.
- **Default source constants (`tzlint_core::dict`)**:
  - Define `DefaultDict { lang, url, pin_hex }` and `DEFAULT_JA_DICT` (IPADIC `.dict.zst` hosted
    artifact + BLAKE3 pin), plus `default_dictionary(lang)`.
- **Config model (`MorphologySetting`)**:
  - `morphology` omitted / `null` ⇒ `MorphologySetting::Auto` (use default dictionary when a
    supported morphology language is required by active rules).
  - `morphology: false` ⇒ `MorphologySetting::Disabled` (never fetch/load a dictionary; stay
    silent and skip morphology rules).
  - `morphology: { path | url, pin, lang? }` ⇒ `MorphologySetting::Custom(MorphologyConfig)`
    (existing strict behavior: provisioning failure is a hard error).
- **User-level shared cache & CLI/env controls**:
  - Default dictionary caches under a user-shared cache directory (`TZLINT_DICT_CACHE_DIR` →
    `$XDG_CACHE_HOME/tzlint/dict` → `~/.cache/tzlint/dict` / `%LOCALAPPDATA%\tzlint\dict`,
    falling back to `<cwd>/.tzlint/dict`), addressed by BLAKE3 pin.
  - Add `--no-default-dictionary` global CLI flag and `TZLINT_NO_DEFAULT_DICT=1` env var to disable
    automatic default-dictionary provisioning (equivalent to `MorphologySetting::Disabled` when
    config is `Auto`).
  - Add `tzlint dict fetch` subcommand to pre-fetch and verify the default (or configured)
    dictionary explicitly in CI/Docker setups (strict: exits with error code 2 on failure).
  - Error policy:
    - `Custom`: provisioning failure is a **hard error** (exit 2).
    - `Auto`: if the cached verified blob exists, use it offline with zero network I/O; on a
      cache miss, fetch via `Host::fetch` (with SSRF-validated redirect following up to 5 hops in
      `CliHost`). If the automatic fetch fails (e.g. offline/air-gapped environment), emit a clear
      stderr warning explaining how to fetch, configure, or disable (`morphology: false` /
      `--no-default-dictionary`) and continue linting with surface rules only.
- **Cache key correctness**:
  - Document cache keys fold the *actual* provisioned `DictId` pin (or empty when morphology is
    unavailable/disabled), so an offline fallback run never poisons a warm-dictionary cache entry.
- **WASM / Embedding surface (`tzlint_wasm`, `tzlint`)**:
  - Export `defaultDictionaryUrl(lang)` and `defaultDictionaryPin(lang)` from `tzlint_wasm` so
    browser/Node embedders can fetch + IndexedDB-cache the default dictionary and pass it to
    `registerDictionary(lang, bytes, pin)`.
