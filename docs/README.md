# TsuzuLint Documentation

Start here for user-facing guides. Every document in this hub is in English. Landing pages:
[`../README.md`](../README.md) (English), [`../README.ja.md`](../README.ja.md) (Japanese),
[`../README.zh-CN.md`](../README.zh-CN.md) (Simplified Chinese), and
[`../README.ko.md`](../README.ko.md) (Korean).

## Getting Started

- [`install.md`](install.md) — install `tzlint`, prebuilt binaries/npm (0.1.0 onward), and
  morphology dictionary provisioning.
- [`config-reference.md`](config-reference.md) — `.tzlintrc` formats and discovery, presets,
  `default-rules`, the full built-in rule list, `prh` dictionaries, CSV/TSV `formats`,
  diagnostic `filters`, `morphology`, and `plugins`.
- [`migration-from-textlint.md`](migration-from-textlint.md) — switch from textlint, map rule
  names, reuse `.prh.yml` dictionaries, and understand intentional differences.

## Features & Formats

- [`morphology.md`](morphology.md) — the Japanese morphology model, the built-in default IPADIC
  dictionary, caching, and web delivery.
- [`processors.md`](processors.md) — CSV/TSV column linting and `formats` options.
- [`json-output.md`](json-output.md) — the stable `tzlint lint --format json` output contract.
- [`../editors/vscode/README.md`](../editors/vscode/README.md) — the VS Code LSP extension
  (`tzlint lsp`), settings, and development notes.

## Extending & Embedding

- [`rule-development.md`](rule-development.md) — author rules and WASM plugin packs with the
  Rust PDK.
- [`embedding.md`](embedding.md) — embed the Rust facade (`tzlint::Linter`), use the
  browser/Node `tzlint_wasm` bindings, and configure the LSP server in VS Code and Neovim.

## References & Acknowledgments

- [`acknowledgments.md`](acknowledgments.md) — upstream projects, rule ecosystems, dictionary
  formats, style guides, Rust crates, standards, and license notes.

## Architecture, Performance & Security

- [`benchmarks.md`](benchmarks.md) — the textlint performance comparison and how to reproduce
  it.
- [`security-model.md`](security-model.md) — centralized I/O, atomic writes, SSRF defense,
  hash pinning, and WASM sandbox limits.
- [`roadmap.md`](roadmap.md) — milestone status (M0–M6).
- [`build-cache.md`](build-cache.md) — build times, disk use, and worktree cache guidance.
- [`CONTRIBUTING.md`](CONTRIBUTING.md) — contribution workflow, TDD, and `just check`.
- [`design/`](design/) — internal design specifications (frozen ABI, plugin stability,
  processors, morphology registry, and more); see also [`research/`](research/) for
  historical spikes and measurements.
