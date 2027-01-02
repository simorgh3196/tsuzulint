# Acknowledgments & References

TsuzuLint stands on the work of the natural-language linting, Markdown, Japanese morphological
analysis, Rust, and WebAssembly communities. This page records the upstream projects, rule
ecosystems, dictionary formats, style guides, crates, and standards that TsuzuLint references or
builds upon, together with license notes where applicable. It is a reference list, not a claim of
affiliation or endorsement by the projects named here.

## Clean-room boundary and third-party data

- **Clean-room engine and rule implementations.** TsuzuLint's AST, dispatch, rule engine, plugin
  ABI, and built-in rule logic are written from scratch in Rust, guided by the public
  specifications, documentation, rule names, options, and observable semantics of the projects
  below. Rule identifiers intentionally follow upstream naming where practical so existing
  configs, dictionaries, and suppression comments can migrate.
- **Upstream-derived rule pattern tables.** A few Japanese built-in rules embed compact static
  pattern tables adapted from upstream MIT-licensed `textlint-ja` data rather than fetching them
  at runtime:
  - `ja-no-abusage` (`crates/tzlint_rules/src/rules/ja_no_abusage.rs`) includes 46 static entries
    adapted from [`textlint-ja/textlint-rule-ja-no-abusage`](https://github.com/textlint-ja/textlint-rule-ja-no-abusage)
    (`dict/prh.yml` and `dictionary.ts`, MIT License).
  - `ja-no-weak-phrase` (`crates/tzlint_rules/src/rules/ja_no_weak_phrase.rs`),
    `ja-no-redundant-expression` (`crates/tzlint_rules/src/rules/ja_no_redundant_expression.rs`),
    and `arabic-kanji-numbers` (`crates/tzlint_rules/src/rules/arabic_kanji_numbers.rs`) encode
    the public pattern sets documented by [`textlint-ja`](https://github.com/textlint-ja) (MIT
    License) and JTF Style Guide 2.2.2.
- **Morphological dictionaries are separate.** Large morphological dictionaries such as IPADIC
  retain their own upstream licenses and terms. They are never embedded in TsuzuLint binaries:
  they are distributed separately at runtime and verified against a pinned BLAKE3 hash before
  use. See [`morphology.md`](morphology.md) for the provisioning, caching, and pinning model.
- **Trademarks and names** belong to their respective owners. References to upstream rule names
  exist for compatibility, migration, and attribution.

## Natural-language and Japanese linting (`textlint` ecosystem)

### textlint

- **[textlint](https://github.com/textlint/textlint)** — created by azu and contributors, MIT.
  Primary inspiration for TsuzuLint's rule ecosystem and ergonomics: rule naming, preset
  composition, opt-in activation (`"default-rules": false`), diagnostic filters (`comments`,
  `node-types`, and `allowlist`), `<!-- textlint-disable -->` comment-directive compatibility,
  and migration ergonomics. See
  [`migration-from-textlint.md`](migration-from-textlint.md) for the concrete switch guide.

### textlint-ja rule ecosystem

- **[textlint-ja](https://github.com/textlint-ja)** — the Japanese textlint rule ecosystem (MIT),
  which informed TsuzuLint's Japanese presets and rule behavior:
  - **[textlint-rule-preset-ja-technical-writing](https://github.com/textlint-ja/textlint-rule-preset-ja-technical-writing)**
    — the 23-rule Japanese technical-writing preset mirrored by TsuzuLint's
    `ja-technical-writing` preset.
  - **[textlint-rule-preset-ja-spacing](https://github.com/textlint-ja/textlint-rule-preset-ja-spacing)**
    — the 7 spacing rules mirrored by TsuzuLint's `ja-spacing` preset:
    `ja-space-between-half-and-full-width`, `ja-space-around-code`, `ja-space-around-link`,
    `ja-space-after-exclamation`, `ja-space-after-question`,
    `ja-no-space-between-full-width`, and `ja-no-space-around-parentheses`.
  - **Individual upstream rules** whose names, options, and semantics informed TsuzuLint's Rust
    implementations: `sentence-length`, `max-comma`, `max-ten`, `max-kanji-continuous-len`,
    `ja-no-mixed-period`, `no-nfd`, `no-invalid-control-character`, `no-zero-width-spaces`,
    `no-exclamation-question-mark`, `no-hankaku-kana`, `ja-no-weak-phrase`, `ja-no-abusage`,
    `ja-no-redundant-expression`, `ja-unnatural-alphabet`, `no-unmatched-pair`,
    `no-mix-dearu-desumasu`, `no-doubled-conjunction`,
    `no-doubled-conjunctive-particle-ga`, `no-double-negative-ja`, `no-dropping-the-ra`,
    `no-doubled-joshi`, and `ja-no-successive-word`.

### Diagnostic filter rules

- **[textlint-filter-rule-comments](https://github.com/textlint/textlint-filter-rule-comments)**,
  **[textlint-filter-rule-node-types](https://github.com/textlint/textlint-filter-rule-node-types)**,
  and **[textlint-filter-rule-allowlist](https://github.com/textlint/textlint-filter-rule-allowlist)**
  — inspiration for TsuzuLint's built-in `filters` (`comments`, `node-types`, and `allowlist`)
  and for the suppression directive semantics that existing textlint comments rely on. See
  [`config-reference.md`](config-reference.md) for the filter configuration.

## Terminology and dictionary formats

- **[prh](https://github.com/prh/prh)** — by vvakame and contributors, MIT — and
  **[textlint-rule-prh](https://github.com/textlint-rule/textlint-rule-prh)**. Reference for the
  `.prh.yml` dictionary format, including `imports`, `wordBoundary`, `regexpMustEmpty`, and
  `specs`. TsuzuLint's language-neutral `prh` rule (alias `ja-prh`) loads `.prh.yml` dictionaries
  and extends the format for migration workflows.
- **[Proofdict](https://github.com/proofdict/proofdict)** — by azu and contributors, MIT.
  Reference for the Proofdict YAML/JSON dictionary format, including `allows` and
  `{{COMBINATION_WORD}}` conventions.
- **[textlint-rule-pattern](https://github.com/textlint-rule/textlint-rule-pattern)** and
  **[textlint-rule-preset-smarthr](https://github.com/kufu/textlint-rule-preset-smarthr)** —
  reference for `pattern-rules.yml` compatibility and real-world Japanese dictionaries used during
  compatibility testing.

## Markdown style rules

- **[markdownlint](https://github.com/DavidAnson/markdownlint)** — by David Anson and
  contributors, MIT. Inspiration for TsuzuLint's `MD001`–`MD060` rule set, rule ID aliases,
  configuration options, and default activation posture, including keeping deprecated `MD002` and
  `MD006` off by default.

## Style guides and linguistic specifications

- **[JTF Japanese Style Guide (JTF 日本語標準スタイルガイド（翻訳用）)](https://www.jtf.jp/tips/styleguide)**
  — Japan Translation Federation. Reference for Japanese technical-writing conventions, including
  rule 2.2.2 (`arabic-kanji-numbers`).
- **[CommonMark](https://spec.commonmark.org/)** and
  **[GitHub Flavored Markdown (GFM)](https://github.github.com/gfm/)** — reference for Markdown
  syntax and heading-slug conventions.

## Morphological analysis and dictionaries

- **[Lindera](https://github.com/lindera/lindera)** — MIT. Rust morphological analysis engine
  powering the `tzlint_morphology_native` component and the wasm build (`tzlint_wasm`).
- **[MeCab](https://taku910.github.io/mecab/)** /
  **[IPADIC](https://taku910.github.io/mecab/#license)** — NAIST / ICOT / Nara Institute of
  Science and Technology, IPADIC license. Reference for the morphological dictionary format and
  tag set used by the separately distributed `dict-ja-ipadic-v1` default dictionary. IPADIC is
  not embedded in TsuzuLint binaries; see [`morphology.md`](morphology.md).
- **[kuromoji.js](https://github.com/takuyaa/kuromoji.js)** and
  **[kuromojin](https://github.com/azu/kuromojin)** — reference implementations for IPADIC
  tokenization behavior used by textlint's Japanese rules.

## Core Rust crates and interoperability standards

- **[markdown-rs](https://github.com/wooorm/markdown-rs)** — MIT. Reference for CommonMark/GFM
  parsing behavior and the `mdast` vocabulary that informs TsuzuLint's Markdown AST mapping.
- **[rkyv](https://github.com/rkyv/rkyv)** — MIT. Zero-copy serialization and `bytecheck`
  validation techniques used for Plugin ABI v1.
- **[Wasmtime](https://github.com/bytecodealliance/wasmtime)** — Apache-2.0 with LLVM exception —
  and **[wasm-bindgen](https://github.com/rustwasm/wasm-bindgen)** — Apache-2.0 / MIT. Native
  plugin sandboxing (`tzlint_plugin_host`) and browser/Node WebAssembly bindings (`tzlint_wasm`).
- **[Language Server Protocol (LSP 3.17)](https://microsoft.github.io/language-server-protocol/)**
  and **[SARIF 2.1.0](https://docs.oasis-open.org/sarif/sarif/v2.1.0/sarif-v2.1.0.html)** —
  standards for editor integration (`tzlint lsp`) and static-analysis result interchange
  (`tzlint lint --format sarif`).

## License notes

TsuzuLint itself is distributed under **Apache-2.0**. The projects and specifications listed here
remain under their own licenses and terms; consult each upstream repository or specification for
the authoritative text. TsuzuLint's `LICENSE` applies only to TsuzuLint's own code and does not
relicense upstream dictionaries, specifications, or third-party assets.

## Related TsuzuLint documentation

- [`morphology.md`](morphology.md) — morphology model, dictionary provisioning, pinning, and
  caching.
- [`migration-from-textlint.md`](migration-from-textlint.md) — migrating configs, rules,
  dictionaries, and suppression comments from textlint.
- [`config-reference.md`](config-reference.md) — presets, built-in rules, dictionaries, filters,
  and morphology configuration.
- [`rule-development.md`](rule-development.md) — writing custom rules and WASM plugins.
- [`README.md`](README.md) — the documentation hub.
