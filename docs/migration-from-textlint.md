# Migration from textlint

> Status: **shipped (0.1.0).** TsuzuLint implements the full
> [`textlint-rule-preset-ja-technical-writing`](https://github.com/textlint-ja/textlint-rule-preset-ja-technical-writing)
> rule set plus a `prh` counterpart, so a Japanese textlint project can switch with a small
> config translation. This page is the concrete switch guide.

TsuzuLint deliberately names its rules after the textlint preset's, so for most projects the
migration is a config translation rather than a rewrite. The linting still runs through the same
[`tzlint lint`](../README.md#usage) dispatch, so editor and CI results match byte-for-byte.

## At a glance

| | textlint | TsuzuLint |
| --- | --- | --- |
| Runtime | Node.js + npm dependency tree | a single native binary (`tzlint`) |
| Config file | `.textlintrc.{json,yml,…}` | `.tzlintrc.{jsonc,json,yaml,yml}` |
| Preset | `preset-ja-technical-writing` | `extends: "ja-technical-writing"` (add `"ja-spacing"` for spacing rules) |
| Terminology | `textlint-rule-prh` (`.prh.yml`), Proofdict, `textlint-rule-pattern` | `prh` rule (alias `ja-prh`; language-neutral) loads all three formats directly |
| Rule activation | opt-in (rules listed are on) | opt-out by default; set `"default-rules": false` for opt-in parity |
| Diagnostic filters | `textlint-filter-rule-*` plugins | top-level `filters` (`comments`, `node-types`, `allowlist`) |
| Morphology dictionary | manually configured tokenizer/dictionary | built-in IPADIC default auto-provisioned on native CLI/LSP |

## 1. Install and initialize

```sh
cargo install --git https://github.com/simorgh3196/tsuzulint tzlint_cli   # see docs/install.md
tzlint init --lang ja                                                     # writes a starter .tzlintrc.json
```

`tzlint init --lang <LANG>` writes a starter `.tzlintrc.json` for that document language — for
example `--lang en`, `--lang ko`, `--lang zh`, or `--lang none` (no `language` tag); it defaults to
`ja` when omitted. See [`docs/install.md`](install.md) for the other install methods.

## 2. Translate the config

A typical Japanese `.textlintrc`:

```json
{
  "plugins": ["@textlint/markdown"],
  "rules": {
    "preset-ja-technical-writing": {
      "sentence-length": { "max": 100 },
      "no-exclamation-question-mark": false
    },
    "preset-ja-spacing": true,
    "prh": { "rulePaths": ["./prh/tech.yml", "./prh/pattern-rules.yml"] }
  },
  "filters": {
    "comments": true,
    "node-types": { "nodeTypes": ["BlockQuote"] },
    "allowlist": { "allow": ["固有表現", "/https?:\\/\\/\\S+/"] }
  }
}
```

becomes `.tzlintrc.jsonc`:

```jsonc
{
  // Opt-in activation like textlint: only rules enabled via `extends` or `rules` run.
  "default-rules": false,
  // Both presets imply `language: ja`; `ja-spacing` enables the 7 opt-in spacing rules.
  "extends": ["ja-technical-writing", "ja-spacing"],
  "rules": {
    "sentence-length": { "options": { "max": 100 } },
    "no-exclamation-question-mark": false,
    "prh": {
      "options": {
        "dictionaries": ["./prh/tech.yml", "./prh/pattern-rules.yml"]
      }
    }
  },
  "filters": {
    "comments": true,
    "node-types": ["blockquote"], // canonical kebab-case or textlint PascalCase aliases
    "allowlist": ["固有表現", "/https?:\\/\\/\\S+/"]
  }
}
```

Key differences to keep in mind:

- **Markdown is built in** — there is no `plugins` key for the Markdown parser; TsuzuLint parses
  Markdown natively. (The `plugins` key is only for compiled `.wasm` tools.)
- **Per-rule options move under `options`** — textlint's `"rule": { "max": 100 }` becomes
  `"rule": { "options": { "max": 100 } }`. Severity is a sibling key (`{ "severity": "error" }`).
- **Activation is opt-out by default** — listing a rule is not what turns it on (default-enabled
  built-in rules are on by default; the deprecated markdownlint rules and the opt-in Japanese
  spacing rules are off until enabled). Disable a rule with `false`, exactly as textlint does.
  To mirror textlint's **opt-in** model, set `"default-rules": false`: built-in rules absent from
  the resolved `rules` map (after `extends`) stay off, and `extends`/`rules` select the active
  set. Explicit `plugins` entries stay active according to their metadata unless disabled in
  `rules` (`"ns/rule": false`).
- **Spacing preset** — `"extends": ["ja-technical-writing", "ja-spacing"]` enables all seven
  opt-in spacing rules (the `ja-spacing` preset implies `language: ja`). You can also enable them
  individually under `rules`.
- **Filters are built in** — top-level `filters` replaces the textlint comment/node-types/allowlist
  filter plugins. `filters.comments` defaults to `true` and accepts both `tzlint-*` and
  `textlint-*` directives, so existing suppression comments such as `<!-- textlint-disable -->`,
  `<!-- textlint-enable -->`, `<!-- textlint-disable-line -->`, and
  `<!-- textlint-disable-next-line -->` keep working (`tzlint-*` directives work as well). Optional
  rule ids narrow the directive; text after `--` is a note. `filters.node-types` takes canonical
  node names (e.g. `blockquote`, `code`, `inline-code`, `link`) or textlint PascalCase aliases
  (`BlockQuote`, `CodeBlock`, `Code`, `Link`, `Header`, `Html`, …). `filters.allowlist` takes
  literal strings or `/source/flags` regexes. Suppressed diagnostics are never reported or
  autofixed. See the [config reference](config-reference.md#filters--diagnostic-suppression).
- **`language: ja`** — set it (or extend a `ja-*` preset, which implies it) so the Japanese rules
  run; with `language` unset only the language-neutral rules fire. Terminology checking
  (`prh`, alias `ja-prh`) is language-neutral and runs regardless of `language`; non-Japanese
  repos use `language: en` / `ko` / `zh` and get English diagnostics by default. See
  [Non-Japanese projects](#non-japanese-projects-english-chinese-korean) and the
  [config reference](config-reference.md).
- **Zero-config morphology** — on the native CLI/LSP, the morphology-backed rules now work out of
  the box with a built-in, non-embedded IPADIC default dictionary (no `morphology` key needed);
  see [section 5](#5-default-morphology-dictionary).

## 3. Rule mapping

Every rule of `textlint-rule-preset-ja-technical-writing` (23 rules) has a same-named TsuzuLint
rule, all bundled in the `ja-technical-writing` preset.

| textlint preset rule | TsuzuLint rule id | Notes |
| --- | --- | --- |
| `sentence-length` | `sentence-length` | |
| `max-comma` | `max-comma` | |
| `max-ten` | `max-ten` | parity with `textlint-rule-max-ten` v4/v5: `max` (flags `> max`), `strict`, `touten`, `kuten`, blockquote/inline-code exclusion, and optional morphology `<名詞>、<名詞>` exception (surface counting when no dictionary is available) |
| `max-kanji-continuous-len` | `max-kanji-continuous-len` | |
| `arabic-kanji-numbers` | `arabic-kanji-numbers` | |
| `no-mix-dearu-desumasu` | `no-mix-dearu-desumasu` | needs [morphology](morphology.md) |
| `ja-no-mixed-period` | `ja-no-mixed-period` | |
| `no-double-negative-ja` | `no-double-negative-ja` | needs morphology |
| `no-dropping-the-ra` | `no-dropping-the-ra` | needs morphology |
| `no-doubled-conjunction` | `no-doubled-conjunction` | needs morphology |
| `no-doubled-conjunctive-particle-ga` | `no-doubled-conjunctive-particle-ga` | needs morphology |
| `no-doubled-joshi` | `no-doubled-joshi` | needs morphology |
| `no-nfd` | `no-nfd` | |
| `no-zero-width-spaces` | `no-zero-width-spaces` | |
| `no-exclamation-question-mark` | `no-exclamation-question-mark` | |
| `no-hankaku-kana` | `no-hankaku-kana` | |
| `ja-no-weak-phrase` | `ja-no-weak-phrase` | |
| `ja-no-successive-word` | `ja-no-successive-word` | needs morphology |
| `ja-no-abusage` | `ja-no-abusage` | |
| `ja-no-redundant-expression` | `ja-no-redundant-expression` | needs morphology |
| `ja-unnatural-alphabet` | `ja-unnatural-alphabet` | |
| `no-unmatched-pair` | `no-unmatched-pair` | only unclosed openers by default; `detectOrphanedClosers` opts in |
| `no-invalid-control-character` | `no-invalid-control-character` | |
| `textlint-rule-prh` (plugin) | `prh` (alias `ja-prh`) | language-neutral; imports `.prh.yml`, Proofdict, and pattern-rules — see below |

The morphology-backed rules are **on by default** and, on the native CLI/LSP, use the built-in
default IPADIC dictionary automatically when an active rule needs Japanese (pre-fetch it with
`tzlint dict fetch` for offline/CI, or disable with `morphology: false`). In the wasm build the
host must register a dictionary first. See [`docs/morphology.md`](morphology.md).

TsuzuLint also ships two rules with no upstream-preset counterpart: `no-mixed-zenkaku-hankaku-alphabet`
(bundled in `ja-technical-writing`) and `no-todo`.

The off-preset spacing rules from `textlint-rule-preset-ja-spacing` are available as built-in
rules and bundled in the **`ja-spacing` preset** (disabled by default unless you extend
`ja-spacing` or enable them individually): `ja-space-between-half-and-full-width`,
`ja-space-around-code`, `ja-space-around-link`, `ja-space-after-exclamation`,
`ja-space-after-question`, `ja-no-space-between-full-width`, and `ja-no-space-around-parentheses`.

## 4. `prh`, Proofdict, and `pattern-rules.yml` dictionaries

Point `rules.prh.options.dictionaries` (or `rules.ja-prh.options.dictionaries`; `ja-prh` is a
backwards-compatible alias for `prh`, and diagnostics always use `rule_id: "prh"`) at one or more
dictionary files (paths resolve relative to the config file; formats can be mixed and are
auto-detected). Terminology checking is language-neutral: it runs for
English, Chinese, Korean, Japanese, and untagged documents alike. Existing
[`prh`](https://github.com/prh/prh) `.prh.yml` dictionaries load directly, including `version`,
`imports` (with object-form `disableImports` / `ignoreRules`), `rules` (`expected` +
`pattern`/`patterns`, shorthand and `expected`-only rules, `options.wordBoundary`,
`regexpMustEmpty`, `specs`, and the `prh` message). Both `pattern` and `patterns` accept a scalar
string or a list, and JS-style regexes with surrogate-pair character classes (e.g.
`[\uD840-\uD87F][\uDC00-\uDFFF]`) are normalized before compilation. `expected` is the replacement
and may use `$1`-style capture references for a regex (`/source/flags`) pattern.

**Proofdict** dictionaries load directly too. YAML may be a single entry, a sequence, a
multi-document stream (`---`/`...`), or a `rules:` wrapper; JSON/JSONC may be a `{ "rules": [...] }`
wrapper, an array, or a single entry. `description` maps to the diagnostic message, `allows` to
`allow`, and `specs` to specs. `pattern`, `patterns`, and `allows` accept either a scalar or a
list. Entries without `expected` are diagnostic-only (`autofix: false`):

```yaml
# proofdict.yml
- id: webkit
  expected: WebKit
  patterns: [webkit]
  allows: ["{{COMBINATION_WORD}}", "/node-webkit/"]
  description: Use WebKit
- patterns: [TODO]
  description: Prohibited phrase
```

**`@textlint-rule/textlint-rule-pattern`** `pattern-rules.yml` files load directly as
diagnostic-only terms (entries have no `expected` and never autofix):

```yaml
# pattern-rules.yml
patterns:
  - pattern: "ログイン・通知用メールアドレス"
    message: "半角中点を使う"
  - pattern: /ECMASCRIPT\d+/i
    message: "大文字の ECMAScript は避ける"
```

In both Proofdict and pattern-rules entries, a pattern written `/source/flags` is a regex (the JS
flags `i` and `m` affect matching; other JS flags are accepted and ignored). Terms also accept
`allow` entries: literal strings, `/source/flags` regexes, and Proofdict's
`{{COMBINATION_WORD}}` placeholder, which ignores matches immediately adjacent to `-` or `_`
(e.g. `node-webkit`, `webkit-transform`). Diagnostic-only entries report diagnostics with zero
fixes and use `message`/`description` when present, otherwise a prohibited-expression fallback
message.

Regex matching uses a hybrid engine: standard patterns run on `regex` (worst-case `O(m*n)`
matching, so ReDoS is impossible, with full Unicode support including `\p{…}` property classes),
and patterns that need lookaround or backreferences fall back to `fancy-regex` bounded by a
backtrack step limit. A pattern neither engine can compile is skipped with a warning on stderr
rather than failing the load.

**Migrating and verifying dictionaries:**

- `tzlint prh migrate <file>` converts a legacy `.prh.yml`, a Proofdict dictionary, or a
  `pattern-rules.yml` file to TsuzuLint's extended terminology format (YAML by default; `--json`
  or an `--output` path ending in `.json`/`.jsonc` emits JSON, `--output <path>` writes a file and
  `--force` overwrites an existing one). Import options the extended format cannot express are
  reported as notes on stderr. Input already in the extended format is rejected.
- `tzlint prh verify <dictionary…>` resolves imports and checks that every regex compiles and
  every `specs` case passes across all supported dictionary formats. It exits `0` when clean,
  `1` on regex/spec failures, and `2` on read/parse errors; use it in CI.

## 5. Default morphology dictionary

On the native CLI and LSP, the morphology-backed rules work with **zero config**: when
`morphology` is omitted (or `null`, the `Auto` mode), the built-in default IPADIC dictionary
(`DEFAULT_JA_DICT`) is provisioned automatically by the CLI only when an active rule needs
Japanese (LSP loads it from the cache if present). It is
never embedded in the binary; on a cache miss it is fetched over HTTPS, verified against its
BLAKE3 pin before decompression, and cached in the shared user cache (`TZLINT_DICT_CACHE_DIR` →
`$XDG_CACHE_HOME/tzlint/dict` → `~/.cache/tzlint/dict` / `%LOCALAPPDATA%\tzlint\dict`, falling back
to `<cwd>/.tzlint/dict`). A verified cache hit needs no network I/O.

- **Pre-fetch for CI / Docker / offline:** `tzlint dict fetch` downloads, verifies, and caches the
  dictionary ahead of time (prints the cache path and pin; exits `2` on failure). In `Auto` mode
  `tzlint lsp` checks only the cache at startup, so run `tzlint dict fetch` before launching the
  editor for morphology diagnostics there.
- **Disable morphology:** set `"morphology": false` in the config, or pass the global
  `--no-default-dictionary` flag / set `TZLINT_NO_DEFAULT_DICT=1` (or `true`) for `Auto` mode.
- **Offline without a cached dictionary:** the CLI warns on stderr and continues with surface
  rules only (never a hard failure in `Auto`). An explicit custom
  `morphology: { path | url, pin }` stays strict (failure is an error).
- **Custom pinned dictionary:** configure `morphology: { "url" | "path", "pin" }` to pin your own
  container; see the [config reference](config-reference.md#morphology--dictionary-for-morphology-dependent-rules)
  and [`docs/morphology.md`](morphology.md).
- **Wasm / browser:** the host fetches the default dictionary using the `defaultDictionaryUrl`
  and `defaultDictionaryPin` exports from `tzlint_wasm`, caches it, and passes the bytes to
  `registerDictionary(...)`.

**Markdown-structural (markdownlint) rules are implemented.** The MD001-MD060 family (with
MD057 excepted, as in markdownlint) ships as built-in rules, addressable by their MD number as
well as their kebab-case id. See [`docs/design/markdownlint-rules.md`](design/markdownlint-rules.md)
for the rule-by-rule parity design.

## Non-Japanese projects (English, Chinese, Korean)

TsuzuLint supports non-Japanese repositories without Japanese-only rules firing or Japanese
diagnostics appearing. Set `"default-rules": false` to enable only the rules you list, declare the
document `language` (`en`, `ko`, `zh`, …), and use `prh` (alias `ja-prh`) with any dictionary
format — terminology checking is language-neutral.

```jsonc
{
  "default-rules": false,
  "language": "ko",
  "rules": {
    "prh": {
      "options": {
        "dictionaries": ["./prh/terms.yml", "./prh/pattern-rules.yml"]
      }
    },
    "no-todo": true
  },
  "filters": {
    "comments": true,
    "node-types": ["code"],
    "allowlist": ["https?:\\/\\/\\S+"]
  },
  "plugins": ["./rules/custom-rule.wasm"]
}
```

- **Japanese-only rules stay off** — `language: en` / `ko` / `zh` scopes Japanese-only built-ins
  out of the run (including `max-kanji-continuous-len`, so continuous Hanzi in Chinese is not
  flagged); with `default-rules: false` only the rules listed under `rules` and configured plugin
  rules (per their metadata) run.
- **English diagnostics by default** — when `message-language` is omitted, non-Japanese `language`
  tags default the built-in localized messages (`prh`, alias `ja-prh`,
  `no-exclamation-question-mark`, `no-invalid-control-character`,
  `no-mixed-zenkaku-hankaku-alphabet`) to English. Set
  `"message-language": "en"` explicitly if you prefer, or `"message-language": "ja"` for Japanese.
- **Filters and WASM plugins work the same way** — top-level `filters` (`comments`, `node-types`,
  `allowlist`) and `plugins` are language-independent; control each plugin rule under `rules`.
- **Initialization** — `tzlint init --lang ko` (or `en`, `zh`, `none`) writes a starter config with
  that language choice (`--lang` defaults to `ja` when omitted).

## What's not covered yet

- **Other off-preset prose rules** outside `textlint-rule-preset-ja-technical-writing` (beyond
  the opt-in spacing rules listed above) are not implemented yet.
- **Custom textlint rules / plugins** authored in JavaScript do not run; TsuzuLint rules are
  authored against the Rust PDK (no binary rule-API compatibility). A WebAssembly plugin ABI is on
  the roadmap (M3).
- **Editor integration** ships first as a CLI-backed VSCode extension; a full LSP server is the
  0.2.0 upgrade (M5).

## Compatibility scope and intentional divergence

**Compatibility scope (v1 mirrors):** the node-kind vocabulary (mdast/TxtAST-derived), config
concepts (rules map, per-rule options, presets, include/exclude, default-rules opt-in mode,
filters), terminology formats (`prh`, Proofdict, pattern-rules), and preset naming close to
`textlint-rule-preset-ja-technical-writing`.

**Intentional divergence:** config filename `.tzlintrc.*` (closer to `.textlintrc`); per-rule
options nest under an `options` key; activation is opt-out by default (use
`"default-rules": false` for textlint-style opt-in); rules are authored against the Rust PDK
(no binary rule-API compatibility).
