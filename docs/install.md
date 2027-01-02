# Installing TsuzuLint

TsuzuLint is the single `tzlint` binary. Pick whichever install method fits your environment;
all of them give you the same command.

> Prebuilt binaries, the npm wrapper, and the editor extension are published **from the 0.1.0
> release onward**. Until then, install from source.

## From source (works today)

With a [Rust toolchain](https://rustup.rs/) (MSRV **1.98**):

```sh
# Install the latest from git (the binary lands in ~/.cargo/bin):
cargo install --git https://github.com/simorgh3196/tsuzulint tzlint_cli

# …or build a local checkout:
git clone https://github.com/simorgh3196/tsuzulint
cd tsuzulint
cargo build --release          # produces target/release/tzlint
```

Once 0.1.0 is published to crates.io, `cargo install tzlint_cli` will work without `--git`.

## Prebuilt binaries (0.1.0 onward)

Each [GitHub Release](https://github.com/simorgh3196/tsuzulint/releases) attaches a
self-contained `tzlint` archive per platform:

| Platform | Asset |
| --- | --- |
| Linux x86_64 | `tzlint-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| Linux aarch64 | `tzlint-<version>-aarch64-unknown-linux-gnu.tar.gz` |
| macOS (Apple Silicon) | `tzlint-<version>-aarch64-apple-darwin.tar.gz` |
| macOS (Intel) | `tzlint-<version>-x86_64-apple-darwin.tar.gz` |
| Windows x86_64 | `tzlint-<version>-x86_64-pc-windows-msvc.zip` |

Download, verify against `SHA256SUMS`, extract, and put `tzlint` on your `PATH`:

```sh
tar xzf tzlint-*-x86_64-unknown-linux-gnu.tar.gz
sudo mv tzlint /usr/local/bin/
```

## npm (0.1.0 onward)

For Node-based projects, a thin wrapper downloads the matching prebuilt binary on install:

```sh
npm install --save-dev tzlint     # or: npx tzlint lint docs/
```

The wrapper just fetches the release binary for your platform and execs it — there is no
JavaScript reimplementation.

## Editor extension

TsuzuLint ships a synchronous LSP server (`tzlint lsp`) and a VS Code LSP client under
[`editors/vscode/`](../editors/vscode/README.md) supporting Markdown, CSV, and TSV (including
Quick Fix and `source.fixAll.tzlint`). See [`docs/embedding.md`](embedding.md#language-server-protocol-lsp)
for VS Code and Neovim setup instructions. Marketplace publishing is planned alongside the
release cut; until then, load `editors/vscode/` from source after `npm run build`.

## Verify

Run the smoke test in a temporary directory so `tzlint init` does not write a `.tzlintrc.json`
into an existing project (where `.tzlintrc.json` takes precedence over `.tzlintrc.yaml`).
`tzlint init` sets `"language": "ja"`, activating the Japanese rules so `no-hankaku-kana` fires:

```sh
tzlint --version
(cd "$(mktemp -d)" && tzlint init && printf '# 見出し\n\nこれはﾊﾛｰという文です。\n' | tzlint lint -)
```

Expected output includes:

```text
<stdin>:3:4: warning: 半角カタカナは推奨されません。全角カタカナを使ってください。 [no-hankaku-kana]
1 file(s) checked, 1 issue(s) found
```

## Morphology dictionary

Japanese rules activate when `language: "ja"` is configured, either explicitly (for example
via `tzlint init`, which writes `"language": "ja"`) or through a `ja-*` preset such as
`ja-technical-writing`. The morphology-backed Japanese rules (e.g. `no-doubled-joshi`) then work
out of the box: when a Japanese morphology rule is active, the CLI automatically fetches and
caches the hash-pinned default IPADIC dictionary into the user cache (`~/.cache/tzlint/dict` on
Unix, or `%LOCALAPPDATA%\tzlint\dict` on Windows; override with `TZLINT_DICT_CACHE_DIR`). The
dictionary is never embedded in the binary — it is verified against its BLAKE3 pin before
decompression and reused offline on later runs.

For CI, Docker images, or air-gapped environments, pre-warm the cache once with:

```sh
tzlint dict fetch
```

To opt out of automatic provisioning and stay fully offline, pass
`--no-default-dictionary`, set `TZLINT_NO_DEFAULT_DICT=1`, or set `"morphology": false` in the
config. Disabling morphology skips rules that require it (such as `no-doubled-joshi`), while
optional-morphology rules such as `max-ten` fall back to surface counting. See
[`docs/morphology.md`](morphology.md) and the
[`morphology` config key](config-reference.md#morphology--dictionary-for-morphology-dependent-rules)
for the full provisioning model, custom hash-pinned dictionaries, and cache locations.
