# Configuration reference

> Status: the loader (`tzlint_core::config`), presets, `extends`, per-rule options/severity
> routing, and the published JSON Schema (`tzlint_core::CONFIG_SCHEMA`) are implemented. Per-file
> `overrides` are planned (see *Planned* below).

- **Files:** `.tzlintrc.jsonc` → `.tzlintrc.json` → `.tzlintrc.yaml` → `.tzlintrc.yml` →
  `.tzlintrc` (parsed as JSONC). Discovery walks upward from the working directory; the first
  directory holding any candidate wins, the highest-priority candidate in it is loaded, and
  co-located lower-priority candidates are returned as structured warnings (ignored, not
  merged — pass `--verbose` to see them). Use `-c/--config <PATH>` to load a specific file and
  skip discovery; the format is then inferred from the extension. A leading UTF-8 BOM is
  stripped, and an empty/whitespace-only (or comments-only) file is the default config —
  consistently across all formats. `tzlint init [--lang <LANG>]` writes a minimal starter
  `.tzlintrc.json` with that document `language` (for example `--lang ja`, `--lang en`, `--lang ko`,
  `--lang zh`, or `--lang none` to leave it untagged); `--lang` defaults to `ja` when omitted.
- **Formats:** strict JSON (`.json`); JSONC (`//` and `/* */` comments + trailing commas);
  YAML (`.yaml`/`.yml`). YAML **anchors/aliases are rejected** — they are unnecessary for
  configuration and enable alias-expansion ("billion laughs") memory-exhaustion that the
  config size cap cannot bound.
- **Validation:** serde `deny_unknown_fields` — an unknown top-level key is an error. Accepted
  top-level keys are: `language`, `message-language`, `default-rules`, `rules`, `extends`,
  `formats`, `morphology`, `plugins`, and `filters` (see below). Keys in the dynamic `rules` map
  that are not built-in rule ids (or configured plugin rule ids) are not an error but are
  **warned** by the CLI (`note: config references unknown rule '…'`), so a typo is surfaced rather
  than silently ignored.
- **Activation model (opt-out by default; opt-in with `default-rules: false`):** every built-in
  rule is **on by default**, except the deprecated markdownlint rules
  (`first-heading-h1`/MD002, `ul-start-left`/MD006) and the opt-in Japanese spacing rules
  (`ja-space-*` / `ja-no-space-*`), which are **off** unless enabled. A bare `tzlint lint` runs the
  default-enabled set; a `rules` entry set to `false` disables that rule and `true` (or an options
  object) can enable a default-off one. Setting `"default-rules": false` switches built-ins to
  **opt-in** mode: only rules enabled via `extends` or `rules` run (see
  [`default-rules`](#default-rules--opt-in-activation)). Plugin rules use their per-rule
  `default_enabled` metadata (`false` makes a plugin rule opt-in), and explicitly configured
  `plugins` entries remain active according to that metadata even in opt-in mode unless disabled
  in `rules` (`"ns/rule": false`). So configuration *narrows* the default set, opts into a
  default-off rule, or flips the whole built-in set to opt-in.
- **Rules:** map of `rule-id` → `false` (off) | `true` (on, defaults) | `{ severity?, options? }`.
  `severity` is one of `error` | `warning` | `info` | `hint` (overrides the rule's default);
  `options` is arbitrary JSON routed into the rule (each rule reads the keys it understands and
  ignores the rest; plugin rules receive their per-rule JSON through the `run-config`
  interface). In YAML, the boolean spellings `yes`/`no`/`on`/`off` are accepted in addition to
  `true`/`false`. Use `tzlint rules list` to see the resolved on/off + severity for every rule
  (including configured plugin rules), and `tzlint rules explain <id>` for one rule's effective
  state and options.
- **Presets & `extends`:** `extends` takes a preset id (string) or an array of ids; the
  preset's settings form a base layer that your own `rules` override by id (user wins on a
  collision). Built-in presets:
  - `ja-basic` — `no-hankaku-kana`, `no-mixed-zenkaku-hankaku-alphabet`, `no-nfd`,
    `no-zero-width-spaces`, `ja-no-mixed-period`.
  - `ja-spacing` — the seven opt-in Japanese spacing rules (`ja-space-between-half-and-full-width`,
    `ja-space-around-code`, `ja-space-around-link`, `ja-space-after-exclamation`,
    `ja-space-after-question`, `ja-no-space-between-full-width`, `ja-no-space-around-parentheses`),
    all enabled with default options.
  - `ja-technical-writing` — full parity with the upstream 23-rule
    [`textlint-rule-preset-ja-technical-writing`](https://github.com/textlint-ja/textlint-rule-preset-ja-technical-writing),
    plus the tsuzulint-original `no-mixed-zenkaku-hankaku-alphabet` (no upstream counterpart) —
    **24 rules in total**. The upstream thresholds are copied verbatim (`sentence-length` `max: 100`,
    `max-comma` `max: 3`, `max-ten` `max: 3`, `max-kanji-continuous-len` `max: 6`) and every other
    preset rule is enabled: the surface rules (`arabic-kanji-numbers`, `ja-no-mixed-period`, `no-nfd`,
    `no-invalid-control-character`, `no-zero-width-spaces`, `no-exclamation-question-mark`,
    `no-hankaku-kana`, `ja-no-weak-phrase`, `ja-no-abusage`, `ja-unnatural-alphabet`,
    `no-unmatched-pair`) and the morphology-backed style rules (`no-doubled-joshi`,
    `no-mix-dearu-desumasu`, `no-doubled-conjunction`, `no-doubled-conjunctive-particle-ga`,
    `no-double-negative-ja`, `no-dropping-the-ra`, `ja-no-redundant-expression`,
    `ja-no-successive-word`). `prh` (or its backwards-compatible alias `ja-prh`) is **not**
    bundled — its term list is project-specific, so configure it explicitly. See
    [`docs/migration-from-textlint.md`](migration-from-textlint.md) for the full rule-name mapping.

  The `ja-*` presets imply `language: ja` (your own `language` overrides it), so their Japanese
  rules run out of the box. Under the default opt-out mode (`default-rules: true`), a preset does
  **not** restrict *which* rules run — every default-enabled built-in rule is already on, so a
  preset effectively supplies **options and severities** for the rules it names (default-off
  rules stay off unless you enable them). Under `default-rules: false`, the rules contributed by
  `extends` (layered left to right, with this file's `rules` overriding by id) are the active built-in
  set. To run a narrower set under the default opt-out mode, disable the unwanted rules explicitly.
  The morphology-backed style rules `ja-technical-writing` enables are no-ops only when morphology
  is unavailable: on the native CLI/LSP the built-in default IPADIC dictionary is provisioned
  automatically when an active rule needs Japanese (see
  [`morphology`](#morphology--dictionary-for-morphology-dependent-rules)); in wasm the host must
  register a dictionary, or set `morphology: false` to skip morphology rules.
- **Language:** `language` (e.g. `ja`, `en`, `ko`, `zh`) and `message-language` (the diagnostic
  locale, independent of the document language). Config keys are kebab-case
  (`message-language`). `language` **scopes** which rules run: a Japanese-only rule (e.g.
  `sentence-length`, `max-ten`, `no-doubled-joshi`, `max-kanji-continuous-len`) runs only on
  Japanese documents, so continuous Hanzi in Chinese (`"language": "zh"`) is not falsely flagged
  by `max-kanji-continuous-len`; when `language` is unset only the language-neutral rules run.
  Terminology checking (`prh`, alias `ja-prh`) is **language-neutral** and runs for Japanese,
  English, Chinese, Korean, and untagged documents alike.

  `message-language` selects the diagnostic locale for built-in localized messages (`prh` (alias
  `ja-prh`), `no-exclamation-question-mark`, `no-invalid-control-character`,
  `no-mixed-zenkaku-hankaku-alphabet`): setting `"message-language": "en"` switches them to English.
  When `message-language` is omitted, non-Japanese `language` tags (`en`, `ko`, `zh`, …)
  automatically default to English messages, while `"ja"` (or an unset `language`) defaults to
  Japanese. See also [`docs/migration-from-textlint.md`](migration-from-textlint.md#non-japanese-projects-english-chinese-korean).
- **`prh` terminology dictionaries:** the terminology rule is `prh`; `ja-prh` is a
  backwards-compatible alias for it (both names refer to the same rule, and diagnostics always use
  `rule_id: "prh"`). Terminology checking is **language-neutral**: it runs
  for English, Chinese, Korean, Japanese, and untagged documents alike, loading `.prh.yml`,
  Proofdict, `pattern-rules.yml`, and extended term dictionaries. The rule reads terms two ways,
  which combine: an inline list under `options.terms`, and a list of external dictionaries under
  `options.dictionaries` (paths resolved relative to the config file). Each term entry accepts:

  ```json
  { "rules": { "prh": { "options": {
      "dictionaries": ["./prh/web.prh.yml", "./terms.yaml", "./terms.jsonc"],
      "terms": [{
        "expected": "JavaScript",
        "patterns": ["Javascript", "/java\\s*script/i"],
        "regexPatterns": [{ "source": "(?<=[^A-Za-z])API", "ignoreCase": false }],
        "allow": ["「Javascript」"],
        "wordBoundary": true,
        "regexpMustEmpty": "$1",
        "message": "use JavaScript",
        "autofix": false,
        "specs": [{ "from": "Javascript", "to": "JavaScript" }]
      }]
  } } } }
  ```

  External dictionaries are auto-detected from their extension/name and structure and may be any
  of these formats (they can be mixed in one `dictionaries` list):

  - **Legacy [`prh`](https://github.com/prh/prh)** `.prh.yml` / `.prh.yaml` files (`version` /
    `imports` / `rules`). Honors `imports` (including object-form `disableImports` and
    `ignoreRules`), shorthand / `expected`-only rules (deriving case-/width-variant patterns),
    `pattern`/`patterns` (each accepting either a scalar or a list, including scalar
    `patterns:`), `options.wordBoundary`, `regexpMustEmpty`, `specs`, and the optional `prh`
    message. JavaScript regexes using UTF-16 surrogate-pair character classes (e.g.
    `[\uD840-\uD87F][\uDC00-\uDFFF]`) are normalized to equivalent Unicode scalar ranges, and
    JavaScript `\/` escapes are handled before compilation.
  - **Extended TsuzuLint terminology** in YAML (`terms:`) or JSONC (`terms`, `.json`/`.jsonc`):
    `version` / `imports` / `terms` with the full term-entry fields above (`message`, `allow`,
    `autofix`, `regexPatterns`, …).
  - **Proofdict** in YAML or JSON/JSONC: a YAML single entry, sequence, or multi-document
    `---`/`...` stream; JSON/JSONC an object/single entry, array, or `{ "rules": [...] }`
    wrapper. Maps Proofdict `description` → `message`, `allows` → `allow`, and `specs` → `specs`;
    `pattern` / `patterns` / `allows` accept either a scalar or a list. An omitted `expected`
    becomes a diagnostic-only entry (`autofix: false`).
  - **`@textlint-rule/textlint-rule-pattern`** `pattern-rules.yml` files: a top-level `patterns`
    list of `{ pattern, message }` entries, each loaded as a diagnostic-only term
    (`expected: ""`, `autofix: false`).

  A term's `expected` is the replacement (a `$1`-style template for a regex match), and a pattern
  written `/source/flags` is a regex. A term's `allow` entries suppress matches: a literal string
  suppresses a match contained in an occurrence of that string; a `/source/flags` regex suppresses
  matches overlapping an allow match; and the Proofdict placeholder `{{COMBINATION_WORD}}`
  suppresses matches immediately adjacent to `-` or `_` (e.g. `node-webkit`, `webkit-transform`).
  Entries with `autofix: false`, or an omitted `expected` (which implies `autofix: false` in
  dictionaries), are diagnostic-only: they report diagnostics with zero fixes, using `message` or a
  prohibited-expression fallback message. In the extended dictionary format, omitting `expected`
  together with `autofix: true` is rejected. Regex matching uses a hybrid engine: standard patterns
  run on `regex` (worst-case `O(m*n)` matching, so ReDoS is impossible, with full Unicode support
  including `\p{…}` property classes), and patterns that need lookaround or backreferences fall
  back to `fancy-regex` bounded by a backtrack step limit. A pattern neither engine can compile is
  skipped and reported as a `warning:` on stderr rather than silently ignored. A dictionary that
  cannot be read or parsed is reported on stderr and skipped (lint still runs). Dictionaries are
  loaded at `lint`/`fix` time, not for `tzlint rules`.

  Two helper subcommands cover migration and validation: `tzlint prh migrate <file>` converts a
  legacy prh `.prh.yml`, a Proofdict dictionary, or a `pattern-rules.yml` file to the extended
  format (YAML by default; `--json`, or an `--output` path ending in `.json`/`.jsonc`, writes JSON;
  `--output <path>` writes to a file, refusing to overwrite without `--force`; import options the
  extended format cannot express are reported as notes on stderr). `tzlint prh verify <paths…>`
  resolves imports and checks that every regex compiles and every `specs` case passes across all
  supported dictionary formats (exit `0` clean, `1` on regex/spec failures, `2` on read/parse
  errors).
- **JSON Schema:** a Draft 2020-12 schema is published as `tzlint_core::CONFIG_SCHEMA`
  (`$id` `https://tsuzulint.dev/schema/config/v1.json`) for editor completion/validation and
  CLI emission. It describes the **JSON-level** contract and is intentionally stricter than the
  loader on one point: it accepts only real booleans for a rule, whereas the loader also accepts
  the YAML string spellings (`"on"`/`"yes"`/…). A differential test pins schema↔loader agreement
  (and that one deliberate asymmetry) so they cannot drift.
- **Cache:** an in-memory document cache (skips re-linting unchanged content within a run) plus
  a persistent on-disk cache written to `.tzlintcache` in the working directory, so a repeat run
  over unchanged files skips parse+lint. `--no-cache` disables both. The cache key is
  `blake3(content)` + the full config (including `default-rules`, `plugins`, and non-default
  `filters`) + rule versions + parser/engine version + a morphology dictionary fingerprint (the
  pins of the dictionaries active for the run, or empty when morphology is unavailable/disabled),
  so any change that could alter diagnostics — including a dictionary upgrade — invalidates the
  entry. A cache read/write failure only warns; results are unaffected.

## `default-rules` — opt-in activation

Top-level boolean `default-rules` (default `true`) controls how built-in rules are activated:

- **`true` (default) — opt-out:** built-in default-on rules run unless a `rules` entry sets them
  to `false`. The deprecated markdownlint rules and the opt-in Japanese spacing rules stay off
  unless enabled. This is the classic TsuzuLint behavior.
- **`false` — opt-in:** built-in rules absent from the resolved `rules` map (after `extends`
  preset layering) stay off. Only rules enabled via `extends` or `rules` run — useful when
  migrating from textlint's opt-in model:

  ```jsonc
  {
    "default-rules": false,
    "extends": ["ja-technical-writing", "ja-spacing"],
    "rules": {
      "no-exclamation-question-mark": false,
      "sentence-length": { "options": { "max": 120 } }
    }
  }
  ```

Explicit `plugins` entries stay active according to their per-rule `default_enabled` metadata in
both modes unless disabled in `rules` (`"ns/rule": false`), since listing a `.wasm` path under
`plugins` is already explicit opt-in. `default-rules` is folded into the config cache fingerprint,
and applies identically to CLI `lint`/`fix`/`rules`, LSP, `tzlint::Linter`, `tzlint_wasm`, and
CSV/TSV column overlays.

## Built-in rules

Every built-in rule is **on by default** (opt-out) unless `default-rules: false` makes built-ins
opt-in, except the deprecated markdownlint rules and the opt-in Japanese spacing rules; disable
one with `rule-id: false`, and enable a default-off one with `rule-id: true` or an options object.
The rules are grouped by scoping (see *Language* above): **language-neutral** rules always run,
while the **Japanese** rules run only when the document language is Japanese (`language: "ja"`).
The morphology-backed group requires a dictionary: on the native CLI/LSP the default IPADIC
dictionary is auto-provisioned in Auto mode when an active rule needs Japanese; in wasm the host
registers one; setting `morphology: false` (or `--no-default-dictionary`) skips the group. Use
`tzlint rules list` for the resolved on/off + severity and `tzlint rules explain <id>` for one
rule's effective options.

This catalog lists **all** built-in rules, which is not the same as preset membership: `no-todo` is
a standalone rule (not in `ja-technical-writing`, and not an upstream textlint-preset rule), `prh`
(alias `ja-prh`) is intentionally not bundled (see above), and
`no-mixed-zenkaku-hankaku-alphabet` is a tsuzulint-original that *is* bundled into the preset. See
[`docs/migration-from-textlint.md`](migration-from-textlint.md) for the textlint preset mapping.

### Language-neutral

| Rule | What it flags |
| --- | --- |
| `no-nfd` | NFD (decomposed) Unicode; prefer NFC (autofix) |
| `no-zero-width-spaces` | zero-width space characters (autofix) |
| `no-mixed-zenkaku-hankaku-alphabet` | mixing full-width and half-width Latin letters in one run |
| `no-exclamation-question-mark` | `!` / `?` (and full-width `！` / `？`) in prose |
| `no-invalid-control-character` | invalid C0 / DEL control characters |
| `no-todo` | `TODO` / `FIXME` markers left in prose |
| `prh` (alias `ja-prh`) | terminology / 表記ゆれ from term lists and `.prh.yml`, Proofdict, `pattern-rules.yml`, or extended dictionaries (language-neutral; autofix; see below) |

### Japanese — surface (no morphology)

| Rule | What it flags |
| --- | --- |
| `no-hankaku-kana` | half-width katakana; prefer full-width (autofix) |
| `ja-no-mixed-period` | mixed sentence-ending punctuation (`。` vs `.`) |
| `sentence-length` | sentences longer than `max` (default 100) |
| `max-ten` | more than `max` (default 3) 読点「、」 per sentence; options: `max` (flags `> max`), `strict` (default `false`; disables the `<名詞>、<名詞>` exception), `touten` (default `"、"`), `kuten` (default `"。"`); skips `BlockQuote` and non-prose subtrees (inline code, code, HTML, math, link URLs); applies the `<名詞>、<名詞>` exception when JA morphology is available (reverting to surface counting without it) |
| `max-comma` | more than `max` (default 3) ASCII commas per sentence |
| `max-kanji-continuous-len` | runs longer than `max` (default 6) continuous kanji (Japanese only, so Chinese Hanzi runs are not flagged) |
| `arabic-kanji-numbers` | inconsistent Arabic vs. kanji numeral usage (JTF 2.2.2) |
| `ja-unnatural-alphabet` | a stray single Latin letter between Japanese characters (likely IME error) |
| `no-unmatched-pair` | unmatched brackets / quotes (`detectOrphanedClosers` opts in to orphaned closers) |
| `ja-no-weak-phrase` | weak / hedging expressions (the 「かも」 family) |
| `ja-no-abusage` | common Japanese misuses (誤用) |
| `ja-space-between-half-and-full-width` | spacing between ASCII alphanumerics and full-width Japanese (`space`: `"never"` default / `"always"`; `exceptPunctuation` default `true`; autofix; opt-in) |
| `ja-space-around-code` | spacing around inline code (`before`/`after`, default `false`; autofix; opt-in) |
| `ja-space-around-link` | spacing around inline links (`before`/`after`, default `false`; autofix; opt-in) |
| `ja-space-after-exclamation` | full-width space after `！` when prose continues (autofix; opt-in) |
| `ja-space-after-question` | full-width space after `？` when prose continues (autofix; opt-in) |
| `ja-no-space-between-full-width` | no half-width space between two full-width Japanese characters (autofix; opt-in) |
| `ja-no-space-around-parentheses` | no spaces around/inside full-width parentheses `（` `）` (autofix; opt-in) |

The seven Japanese spacing rules are disabled by default; enable all seven at once with
`"extends": "ja-spacing"` (or add it to an `extends` array), or enable individual rules explicitly,
for example `"ja-space-around-code": { "options": { "before": true, "after": true } }`.

### Japanese — morphology-backed (need a dictionary)

| Rule | What it flags |
| --- | --- |
| `no-doubled-joshi` | the same 助詞 repeated within one sentence |
| `no-mix-dearu-desumasu` | mixing である (plain) and ですます (polite) styles in a document |
| `no-doubled-conjunction` | the same 接続詞 opening consecutive sentences |
| `no-doubled-conjunctive-particle-ga` | the 逆接の接続助詞「が」 used more than once in one sentence |
| `no-double-negative-ja` | a rhetorical double negative (ないことはない / なくはない) |
| `no-dropping-the-ra` | ら抜き言葉 (見れる → 見られる) |
| `ja-no-redundant-expression` | the redundant「〜することができる」family (reads as「〜できる」) |
| `ja-no-successive-word` | a word repeated in immediate succession |

## `formats` — per-format options

The `formats` key is a map from format id (`csv`, `tsv`, …) to format-specific settings. It
is an accepted top-level key (alongside `language`, `message-language`, `rules`, and
`extends`). See [`docs/processors.md`](processors.md) for the user-facing guide.

### `formats.<csv|tsv>`

- **`header`** (bool, optional; defaults to `false`): when `true` the first record is read
  as a header row (not linted; enables column lookup by name). When `false` (the default)
  only integer-key column selectors are valid — a name key is a config error.
- **`delimiter`** (optional): a single ASCII character that overrides the default delimiter
  (`,` for CSV, `\t` for TSV). Non-ASCII characters are rejected with a config error; omit
  the key to use the format default.
- **`columns`** (map): the columns to lint. **Only listed columns are linted** (opt-in
  semantics — unlisted columns such as IDs or timestamps are never linted).

  **Key:** a **header name** (string; requires `header: true`) or a **1-based column
  number** (bare integer string, e.g. `"2"`). When a region matches both a name-keyed and a
  number-keyed target, the **name** target's rules win (resolution is name-then-index,
  independent of key order).

  A **bare-integer key is always read as a column number**, even under `header: true` — so a
  header literally named `"2024"` cannot currently be selected by name (it would resolve to
  column 2024 and, if out of range, be skipped). Use a non-numeric header name, or select that
  column by its position. An explicit name/number disambiguation syntax is a possible future
  addition.

  **Value** (all fields optional):
  - `parse-mode`: `markdown` (default) | `plain`. `markdown` parses the cell as CommonMark
    and applies Markdown-aware rules. `plain` treats the cell as a single paragraph with no
    Markdown constructs (useful when `*`/`_`/`#` are literal).
  - `rules`: a rule overlay in the same shape as the top-level `rules` map
    (`false | true | { severity?, options? }`). **Layering**: the effective rule set is
    `base ⊕ column.rules` — the column overlay wins. To drop a base rule for one column,
    set it `false` in that column's `rules`. Rules contributed by a `.wasm` plugin pack are
    enabled, disabled, severity-overridden, and optioned individually here just like built-in
    rules.

  A configured column name absent from the actual file header produces a per-file note (not
  a hard error, because it is data-dependent).

**Example** — header CSV with two prose columns and different rules:

```yaml
language: ja
rules:
  no-hankaku-kana: true      # base: applies to every linted column unless overridden
formats:
  csv:
    header: true             # row 1 is a header → not linted; enables name lookup
    columns:                 # only these columns are linted (opt-in)
      title:
        parse-mode: plain
        rules:
          max-ten: { options: { max: 1 } }
      body:
        rules:
          no-todo: true
          max-ten: { options: { max: 3 } }
```

**Example** — headerless TSV by 1-based column number:

```yaml
formats:
  tsv:
    header: false
    columns:
      "2": { rules: { no-todo: true } }
      "5": { parse-mode: plain, rules: { max-ten: { options: { max: 0 } } } }
```

## `filters` — diagnostic suppression

Top-level `filters` suppresses diagnostics without disabling rules. All keys are optional and
unknown keys are rejected; an omitted block means `comments: true` with empty `node-types` and
`allowlist`.

```jsonc
{
  "filters": {
    "comments": true,
    "node-types": ["blockquote", "code", "link"],
    "allowlist": ["固有表現", "/https?:\\/\\/\\S+/"]
  }
}
```

- **`comments`** (boolean, default `true`): enables inline HTML comment directives. Directives are
  parsed only from AST `HTML` nodes, so directive-looking text inside fenced or inline code
  examples never triggers suppression. Supported forms (comma- or whitespace-separated rule ids
  are optional; omit them to target all rules; text after `--` is a note):
  - `<!-- tzlint-disable [rules] -->` / `<!-- tzlint-enable [rules] -->` — range suppression taking
    effect after the comment until the matching enable (or end of document).
  - `<!-- tzlint-disable-line [rules] -->` — suppresses diagnostics on the comment's line.
  - `<!-- tzlint-disable-next-line [rules] -->` — suppresses diagnostics on the line after the
    comment ends.
  - The equivalent `textlint-*` spellings (`textlint-disable`, `textlint-enable`,
    `textlint-disable-line`, `textlint-disable-next-line`) are accepted for textlint migration.
  - Rule ids are canonicalized, so aliases such as `MD001` match the canonical rule id. A
    preset-qualified filter such as `ja-technical-writing/max-ten` also matches the built-in
    rule `max-ten`; plugin rule ids containing `/` require an exact match.
- **`node-types`** (array of strings, default empty): AST node kinds whose spans suppress
  diagnostics contained within them. Names are validated at config load time and accept the
  canonical kebab-case names plus the common textlint PascalCase aliases:
  `blockquote`/`BlockQuote`, `code`/`code-block`/`CodeBlock`, `inline-code`/`Code`,
  `link`/`Link`, `link-reference`, `heading`/`Header`, `html`/`Html`, `table`,
  `emphasis`/`Emphasis`, `strong`/`Strong`, `list`/`List`, `list-item`/`ListItem`,
  `image`/`Image`, `yaml`, `toml`, `math`, `inline-math`, `footnote-definition`, `delete`.
  An unrecognized name is a config error.
- **`allowlist`** (array of strings, default empty): each entry is either a literal substring or a
  JS-style `/source/flags` regular expression (flags `i`, `m`, and `s` affect matching; other JS
  flags are accepted and ignored). Literal entries suppress diagnostics contained within a
  literal occurrence; regex entries
  suppress diagnostics whose span is contained in or overlaps a regex match in the document text.
  Regex entries use the same bounded hybrid engine as `prh` (linear `regex` first, bounded
  `fancy-regex` fallback).

Filtering runs inside the shared dispatch after native and plugin diagnostics are collected and
**before** fixes are applied, so suppressed diagnostics are never reported or autofixed, and the
same behavior applies to CLI `lint`/`fix`, LSP, `tzlint::Linter`, and `tzlint_wasm`. Non-default
filter settings are folded into the config fingerprint/cache key.

## `morphology` — dictionary for morphology-dependent rules

Some rules (e.g. `no-doubled-joshi`) need a tokenized, part-of-speech-tagged view of the text,
which comes from a **dynamic, hash-pinned dictionary** — never embedded in the binary. The
`morphology` key selects how that dictionary is provisioned. It is provisioned at runtime **only
when a rule active for the run needs its language**, so runs that don't exercise such a rule do no
network or disk work. See [`docs/morphology.md`](morphology.md) for the full model, cache
locations, CLI controls, and per-dictionary licenses.

The setting has three modes:

- **Omitted or `null` (default) — automatic (`Auto`):** use the built-in default dictionary
  (`DEFAULT_JA_DICT`, an IPADIC `.dict.zst` hosted release asset with a fixed BLAKE3 pin) when an
  active rule needs Japanese. On the native CLI, a cache miss fetches it over HTTPS (SSRF-guarded),
  verifies the pin before decompression, and caches it under the user-shared dictionary cache
  (`TZLINT_DICT_CACHE_DIR` → `$XDG_CACHE_HOME/tzlint/dict` → `~/.cache/tzlint/dict` on Unix /
  `%LOCALAPPDATA%\tzlint\dict` on Windows, falling back to `<cwd>/.tzlint/dict`). A verified cache
  hit works offline with zero network I/O. If automatic fetching fails (e.g. offline/air-gapped),
  the CLI prints a clear warning on stderr and continues linting with surface rules only. Pre-fetch
  with `tzlint dict fetch`; disable automatic provisioning with the global
  `--no-default-dictionary` flag or `TZLINT_NO_DEFAULT_DICT=1` (or `true`, case-insensitive).
  `tzlint lsp` is cached-only at startup in this mode: it loads an already-cached verified
  dictionary immediately, and on a cold cache falls back to surface rules with a stderr note
  instead of blocking initialization on the network.
- **`false` — disabled (`Disabled`):** never fetch or load a dictionary; morphology-dependent
  rules are skipped silently.
- **`{ path | url, pin, lang? }` — custom and strict (`Custom`):** exactly one of **`path`** /
  **`url`** (required): the compressed container (`.dict.zst`). `path` is resolved relative to the
  working directory; `url` must be `https` (SSRF-guarded, fetched on a cache miss). **`pin`**
  (required): a BLAKE3 hash over the **compressed** container, 64 hexadecimal characters; the
  bytes are verified against it before decompression, and it is the cache key — so a dictionary
  upgrade is simply a new pin. **`lang`** (optional; default `"ja"`): the language the dictionary
  serves — **only `"ja"` is supported today**, any other value is a config error. Provisioning
  failure is a hard error (exit `2`), and the verified compressed blob is cached under
  `.tzlint/dict/` in the working directory. `true` is rejected as ambiguous.

```jsonc
{
  // Custom strict dictionary; omit `morphology` (or set `null`) to use the built-in default.
  "morphology": {
    "url": "https://example.com/ipadic.dict.zst",
    "pin": "0000000000000000000000000000000000000000000000000000000000000000",
    "lang": "ja"
  }
}
```

`--no-default-dictionary` and `TZLINT_NO_DEFAULT_DICT` affect only `Auto` mode, not an explicit
`Custom` dictionary. `tzlint dict fetch` explicitly provisions and verifies the default (or
configured custom) dictionary (strict: exit `2` on failure; prints the cache path and pin). In the
browser the wasm build never fetches automatically: the JS host fetches the bytes
(`defaultDictionaryUrl` / `defaultDictionaryPin` are exported from `tzlint_wasm`), owns the cache,
and passes them to `registerDictionary(...)`. The cache key folds the actual provisioned dictionary
pin (or empty when morphology is unavailable/disabled), so an offline fallback run never poisons a
warm-dictionary cache entry.

## `plugins` — WebAssembly lint plugins

`plugins` is a list of compiled `.wasm` lint plugins loaded by the native CLI and LSP. A
single `.wasm` file can provide one rule or a **multi-rule pack** (`1..=N` rules advertised in
the plugin's metadata), with each rule controlled individually through `rules`. Each entry is
either a bare path string or an object with an optional BLAKE3 pin:

```jsonc
{
  "plugins": [
    "./rules/no-forbidden-word.wasm",
    { "path": "./rules/style-pack.wasm", "pin": "<64-hex blake3>" }
  ],
  "rules": {
    "conformance/no-forbidden-word": { "severity": "error" },
    "conformance/no-triple-bang": {
      "severity": "warning",
      "options": { "replacement": "!" }
    }
  }
}
```

- **Paths & pin:** a relative path resolves against the config file's directory (absolute
  paths are used as written). `pin` is an optional 64-hex-character BLAKE3 digest over the
  `.wasm` bytes; a mismatch is an error. Module reads are capped at `MAX_PLUGIN_BYTES`
  (32 MiB).
- **Rule control:** every rule advertised by a loaded `.wasm` (a single-rule module or one
  entry in a multi-rule pack) has its own rule id from plugin metadata (e.g.
  `example/my-rule`, `conformance/no-forbidden-word`). Each rule is controlled individually
  under the top-level `rules` map and can also be overridden per column under
  `formats.<csv|tsv>.columns.<col>.rules`: `false` disables the rule, `true` enables it
  (including opt-in rules whose metadata sets `default_enabled: false`), an object enables it
  with an optional `severity` overriding the plugin default, and `options` is passed to that
  rule through the `run-config` interface (`Context::rule_options_json()` /
  `rule_with_options`). Rules whose metadata sets `default_enabled: true` run by default
  unless disabled. One `.wasm` pack receives a single AST hand-off per file and traverses the
  AST once for all active rules in the pack. Plugin rule ids must be unique and must not
  collide with built-in rule ids.
- **Inspection:** `tzlint rules list` and `tzlint rules explain <rule-id>` include configured
  plugin rules, showing their resolved on/off state, effective severity, and options.
- **Cache & parity:** the plugin's BLAKE3 content hash is folded into the cache key, so
  swapping a `.wasm` module invalidates cached diagnostics. Plugins run through the same
  shared `lint_document` / `fix` dispatch in both the CLI and LSP.
- **Scope:** only local `.wasm` paths are supported today; remote registry fetch and trust
  live in M6.

## Planned

- Per-file **`overrides`** (glob-scoped `language`/rule settings), evolving the schema to a
  `v2` `$id`.
- General format-neutral `overrides` key (glob + region selector); only
  `formats.<csv|tsv>.columns` is wired today.
