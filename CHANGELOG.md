# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

While the project is in `0.x`, the public API and rule behavior may change between
minor releases.

## [0.1.0] - Unreleased

The first public release: a fast, embeddable Japanese prose linter — the Rust
counterpart to `textlint`. The release date is set when 0.1.0 is cut; entries below
accumulate as the release is built.

### Added

- **Lean core (`tzlint_core`).** A `markdown-rs` parser with an mdast → index-AST
  transform over the frozen `AstCoreV1` (rkyv) layout, a single-traversal lint engine
  with a stable `(span.start, span.end, rule_id, message)` diagnostic order, a
  document-level in-memory cache keyed by every input that can change a result, a
  multi-format configuration loader (JSON / JSONC / YAML) with presets, a byte-offset →
  line/column position mapper, and an `io` / `Host` boundary that routes all filesystem
  and network access through a single abstraction.
- **Diagnostic and fix model.** A `Diagnostic` / `Fix` model with a convergent
  autofix engine.
- **Starter rules (`tzlint_rules`).** Eleven rules: `no-hankaku-kana`,
  `no-mixed-zenkaku-hankaku-alphabet`, `no-nfd`, `no-zero-width-spaces`,
  `ja-no-mixed-period`, `no-exclamation-question-mark`, `no-todo`, `sentence-length`,
  `max-ten`, `max-kanji-continuous-len`, and the morphology-backed `no-doubled-joshi`.
- **Japanese morphology style rules.** `no-mix-dearu-desumasu` flags mixing the である
  (plain) and ですます (polite) sentence styles within a document — auto-detecting the
  majority and flagging the minority, or enforcing a configured `prefer`red style.
  `no-doubled-conjunctive-particle-ga` flags the 逆接の接続助詞「が」 used more than once
  in one sentence (the subject-marking 格助詞「が」 is not counted).
  `ja-no-redundant-expression` flags the redundant「〜することができる」family (こと + が +
  できる/可能), which reads more tightly as 「〜できる」.
  `no-dropping-the-ra` flags ら抜き言葉 (a 一段/カ変 verb + the potential 「れる」 where
  「られる」 is standard, e.g. 見れる → 見られる; 五段 passives like 書かれる are not flagged).
  `no-double-negative-ja` flags a rhetorical double negative — a negative closed by
  「は」+ another negative (ないことはない / なくはない); 〜なければならない is not flagged.
  All five ship enabled in the `ja-technical-writing` preset (alongside `no-doubled-joshi`),
  mirroring `textlint-rule-preset-ja-technical-writing`; they stay no-ops until a morphology
  dictionary is configured.
- **Terminology / 表記ゆれ (`ja-prh`).** The `prh` counterpart: each configured term pairs
  an `expected` spelling with the `patterns` to rewrite to it (e.g. `Javascript` →
  `JavaScript`, `サーバ` → `サーバー`), reported with an autofix. Idempotent (a match already
  in the expected form is left alone). Terms are supplied inline via `options.terms` and/or by
  importing external [`prh`](https://github.com/prh/prh) `.prh.yml` dictionaries named in
  `options.dictionaries` (with `imports` followed): full prh parity covers object-form imports
  (`disableImports` / `ignoreRules`), shorthand and `expected`-only rules, `wordBoundary`,
  `regexpMustEmpty`, `specs`, and `prh` messages. Extended YAML / JSONC terminology dictionaries
  (`terms` with `allow`, `autofix`, `message`, `regexPatterns`, …) are also supported. Patterns
  may be literal or regex (`/source/flags`), and `expected` is a `$1`-style replacement template
  for a regex match; regex matching uses a hybrid engine (`regex` for worst-case `O(m*n)` matching
  with full Unicode support, falling back to backtrack-bounded `fancy-regex` for lookaround and
  backreferences), and an uncompilable pattern is warned on stderr instead of silently skipped.
- **Surface parity rules (`textlint-rule-preset-ja-technical-writing`).** `max-comma`
  (limits ASCII commas per sentence, the sibling of `max-ten`), `no-invalid-control-character`
  (flags invalid C0 / DEL control characters), `no-unmatched-pair` (flags unmatched
  brackets/quotes within a text block), `ja-unnatural-alphabet` (flags a stray single Latin
  letter sandwiched between Japanese characters, a likely IME input error), and
  `arabic-kanji-numbers` (Arabic vs. kanji numeral usage, JTF style guide 2.2.2) — closing the
  surface half of the preset-parity gap. Report-only. `no-unmatched-pair` mirrors upstream
  textlint by default (only unclosed *openers* are reported, so enumeration markers like `1)` are
  never flagged); its opt-in `detectOrphanedClosers` option additionally flags orphaned Japanese
  quotation/corner-bracket closers (`」` `』` `】` and guillemets), which can never be enumeration
  markers.
- **Lexical & repetition parity rules (`textlint-rule-preset-ja-technical-writing`).**
  `ja-no-weak-phrase` (flags weak / hedging expressions such as the 「かも」 family),
  `ja-no-abusage` (flags common Japanese misuses, 誤用, from a ported dictionary),
  `no-doubled-conjunction` (flags the same 接続詞 opening consecutive sentences), and
  `ja-no-successive-word` (flags a word repeated in immediate succession) — the
  lexicon / morphology half of the preset-parity gap. `no-doubled-conjunction` and
  `ja-no-successive-word` are morphology-backed (no-ops until a dictionary is configured).
  Report-only.
- **Full `ja-technical-writing` preset parity.** The `ja-technical-writing` preset now bundles all
  23 rules of `textlint-rule-preset-ja-technical-writing` — the surface and lexical/morphology
  parity rules above join the style rules already shipped — with the upstream `rulesConfig`
  thresholds copied verbatim (`max-comma` 3, `max-ten` 3, `max-kanji-continuous-len` 6,
  `sentence-length` 100). The preset also keeps the tsuzulint-original `no-mixed-zenkaku-hankaku-alphabet`,
  which has no upstream counterpart.
- **Command-line interface (`tzlint`).** `lint`, `fix`, `init`, `rules`, and `prh` (`migrate`
  and `verify`) subcommands with `text`, `json`, and `sarif` output formats.
- **Distribution.** Prebuilt `tzlint` binaries per platform (Linux x64 / arm64, macOS
  x64 / arm64, Windows x64) built with the optimized release profile (thin LTO, one codegen
  unit, stripped symbols) attached to each tagged GitHub Release with a `SHA256SUMS`
  manifest, plus a size-optimized `wasm-release` (`opt-level = "z"` + fat LTO + `wasm-opt -Oz`)
  wasm artifact, and a thin [`tzlint` npm wrapper](https://github.com/simorgh3196/tsuzulint/tree/main/npm)
  that downloads and verifies the matching binary on install.
- **Japanese morphology.** A language-neutral `MorphologyProvider` seam over the
  frozen `MorphologyV1` token table, a Japanese backend (native, feature-gated), and a
  dynamic, non-embedded dictionary pipeline — hash-pinned provisioning, verification,
  decompression, and caching — folded into the cache key as a morphology fingerprint.
- **WebAssembly bindings (`tzlint_wasm`).** A `TsuzuLint` binding exposing `lint`, plus
  `registerDictionary` for host-supplied morphology dictionaries, shipped as a single
  default artifact with the morphology backend enabled (`--no-default-features` opts out to a
  tokenizer-free build).
- **Markdownlint rules.** The markdownlint MD001-MD060 family (with MD057 excepted, as in
  markdownlint) ships as built-in Markdown-structural rules, addressable by MD number or
  kebab-case id; see [`docs/design/markdownlint-rules.md`](docs/design/markdownlint-rules.md).
- **Rust library facade (`tzlint`).** A `tzlint::Linter` embedding surface built from a JSON
  config (`from_config_json`) or the default config, with `lint_text` / `lint_to_json` /
  `fix_text`, sharing the CLI's rule resolution (`resolve_rules`) and document-language scoping;
  the optional `morphology` feature bundles the Japanese morphology backend.
- **Frozen ABIs.** `AstCoreV1` and `MorphologyV1` are frozen and extended only via
  additive tables.

[0.1.0]: https://github.com/simorgh3196/tsuzulint/releases/tag/v0.1.0
