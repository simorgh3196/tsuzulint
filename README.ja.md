# TsuzuLint

[English](README.md) | **日本語** | [简体中文](README.zh-CN.md) | [한국어](README.ko.md)

> **ステータス: プレリリース（0.1.0 開発中）。** 日本語リントの中核、LSP サーバ、エディタ連携は出荷済みで、組み込みルールは **88 個**（既定有効 79、非推奨で既定無効 2、オプトインの `ja-spacing` 7）です。残る 0.1.0 の作業はリリースパッケージングで、進捗は [`docs/roadmap.md`](docs/roadmap.md) にあります。

- **組み込みルール 88 個** — 既定有効 79 個、非推奨で既定無効 2 個、オプトインの `ja-spacing` 7 個です。`ja-technical-writing` は上流 23 ルールに `no-mixed-zenkaku-hankaku-alphabet` を加えた 24 ルールに完全対応します。`ja-spacing` と `ja-basic` も利用できます。
- **日本語の形態素解析は設定不要** — 既定の IPADIC 辞書を初回利用時に自動取得してキャッシュします。バイナリには同梱しません。
- **多言語コア** — 言語非依存の `prh` は複数の辞書形式を読み込みます。対象は `.prh.yml`、Proofdict、`pattern-rules.yml`、拡張辞書です。`prh verify` と `prh migrate` で検証と移行ができます。日本語には専用プリセットがあります。英語・中国語（`--lang zh`）・韓国語（`--lang ko`）は `prh`・診断フィルタ・自動英語診断・Markdown ルール・カスタム WASM プラグインですぐ使えます。中国語と韓国語の形態素解析と専用プリセットは将来対応予定です。
- **オプトインとフィルタ** — `"default-rules": false` で textlint と同じオプトイン方式になります。`filters` は `comments`、`node-types`、`allowlist` で診断を抑制します。
- **エディタとプラグイン** — `tzlint lsp` と VS Code 拡張（[`editors/vscode/`](editors/vscode/README.md)）を提供します。Plugin ABI v1 はネイティブ `wasmtime` ホストとブラウザ/Node 向け `tzlint_wasm` ブリッジを含みます。
- **高速で移行しやすい** — `ja-technical-writing` 全体で Node 版 `textlint` より約 **15 倍高速** です。メモリ使用量も大幅に少ないです（[ベンチマーク](docs/benchmarks.md)）。ルール名、`.prh.yml` 辞書、抑制コメントは textlint から引き継げます（[textlint からの移行](docs/migration-from-textlint.md)）。

**TsuzuLint** は Rust 製の高速な自然言語リンターです。日本語版 `textlint` の置き換えを目指し、多言語コアを備えます。ブランドは TsuzuLint、コマンドとクレートは `tzlint`（`tzlint_*`）です。短いコマンド名を長いブランド名に割り当てるのは一般的な慣習です（例: Visual Studio Code → `code`）。目標は実行速度と移植性です。ルール拡張の容易さ、安全な破壊的変更、充実したテストとドキュメントも重視します。

## 使い方

[`tzlint` をインストール](docs/install.md)してください。現時点ではソースからビルドします（`cargo install --git …` または `cargo build --release` → `target/release/tzlint`）。プリビルドバイナリ、npm ラッパー、VS Code Marketplace 公開は 0.1.0 で提供予定です。VS Code 拡張は [`editors/vscode/`](editors/vscode/README.md) に実装済みです。その後:

```sh
# 作業ディレクトリに雛形 .tzlintrc.json を書き出す（--lang ja|en|ko|zh|none、既定は ja）。
tzlint init
tzlint init --lang ja

# ファイル・ディレクトリ（Markdown は再帰探索）・glob をリント。`-` は標準入力を読む。
tzlint lint README.md docs/ 'src/**/*.md'
cat draft.md | tzlint lint -

# 出力フォーマットを選択（text | json | sarif）。
tzlint lint --format json docs/
tzlint lint --format sarif docs/ > results.sarif   # 例: GitHub code scanning

# 自動修正をその場で適用（--dry-run でプレビュー）。`fix -` は標準入力→標準出力。
tzlint fix docs/
tzlint fix --dry-run docs/
cat draft.md | tzlint fix - > fixed.md

# 解決後のルールセットを確認（--config / 設定探索を尊重）。
tzlint rules list
tzlint rules list --format json
tzlint rules explain max-ten

# prh / 拡張用語辞書を検証・変換する。
tzlint prh verify prh/web.prh.yml
tzlint prh migrate .prh.yml --output terms.yaml

# 形態素辞書を取得・検証してキャッシュする（CI / オフライン実行の事前準備）。
tzlint dict fetch
tzlint dict fetch --lang ja

# stdio 上で LSP サーバを起動する（VS Code 拡張が利用）。
tzlint lsp
```

`tzlint init` は `.tzlintrc.json` に `"language": "ja"` を書き込み、日本語ルールを有効にします。他の言語では `--lang en`、`--lang ko`、`--lang zh`、`--lang none` を渡します。ディレクトリ引数は `.md`/`.markdown` を再帰探索し、隠しエントリとシンボリックリンクをスキップします。glob は `*`、`?`、`[...]`、`**` に対応し厳密にマッチします。シェル展開を防ぐためにクォートしてください。

グローバルオプション:

- `-c/--config <PATH>` — 上位探索の代わりに指定の設定ファイルを使用
- `-v/--verbose` — 追加の注記を stderr へ出力
- `--no-cache` — ドキュメントキャッシュを無効化
- `-j/--jobs <N>` — 並列ファイルリントのワーカースレッド数（既定: 利用可能な CPU コア数、`1` で単一スレッド）
- `--no-default-dictionary` — 組み込みデフォルト形態素辞書の自動取得を無効化

`lint` は問題なしで `0`、診断が 1 件以上で `1`、運用エラー（不正な設定、読み取り不能なファイルなど）で `2` を返します。これは CI 向けの慣例的な終了コードです。text フォーマットは `path:line:col: severity: message [rule]` で、`col` は診断開始位置の 1 始まりの桁です:

```text
$ tzlint init
$ printf '# 見出し\n\nこれはﾊﾛｰという文です。\n' | tzlint lint -
<stdin>:3:4: warning: 半角カタカナは推奨されません。全角カタカナを使ってください。 [no-hankaku-kana]
1 file(s) checked, 1 issue(s) found
```

`no-hankaku-kana` は日本語向けのルールです。そのため雛形の `"language": "ja"` 設定があって初めて診断が出ます。

### 設定のクイックスタート

日本語プロジェクト向けの最小 `.tzlintrc.jsonc` です。`default-rules: false` で組み込みルールをオプトインにし、プリセット、用語辞書、診断フィルタをまとめて設定します（詳細は [`docs/config-reference.md`](docs/config-reference.md)）:

```jsonc
{
  // 組み込みルールをオプトイン方式にする（textlint と同じ発想）。
  "default-rules": false,
  "language": "ja",
  "message-language": "ja", // or "en"
  "extends": ["ja-technical-writing", "ja-spacing"],
  "rules": {
    "sentence-length": { "options": { "max": 120 } },
    "prh": {
      "options": {
        "dictionaries": ["./prh/web.prh.yml", "./terms.yaml"]
      }
    }
  },
  "filters": {
    "comments": true,
    "node-types": ["blockquote", "code"]
  }
}
```

日本語以外のプロジェクト（`language` が `"en"`、`"zh"`、`"ko"`）では `"default-rules": false` のまま必要なルールだけを有効にします。`prh`、`filters`、Markdown ルール、カスタム WASM プラグインはそのまま使えます。日本語以外の `language` では組み込み診断が既定で英語になります。中国語と韓国語の形態素解析と専用プリセットは将来対応予定です。日本語プリセットはバイリンガルや日本語プロジェクトで引き続き使えます。

## ドキュメント

すべてのユーザー向けガイドの一覧は [`docs/README.md`](docs/README.md) を参照してください。主要なもの:

| ドキュメント | 内容 |
| --- | --- |
| [`docs/README.md`](docs/README.md) | ドキュメントハブ（目的別インデックス） |
| [`docs/install.md`](docs/install.md) | インストール、プリビルドバイナリ・npm、形態素辞書の取得 |
| [`docs/config-reference.md`](docs/config-reference.md) | 設定キー・プリセット・全ルール一覧・フィルタ・プラグイン・形態素辞書 |
| [`docs/migration-from-textlint.md`](docs/migration-from-textlint.md) | textlint からの移行とルール対応表 |
| [`docs/morphology.md`](docs/morphology.md) | 形態素解析モデル、辞書プロビジョニング、キャッシュ |
| [`docs/processors.md`](docs/processors.md) | CSV/TSV の列リントと `formats` 設定 |
| [`docs/json-output.md`](docs/json-output.md) | `--format json` の出力契約 |
| [`docs/embedding.md`](docs/embedding.md) | Rust / wasm / Node への組み込みと LSP・エディタ設定 |
| [`docs/rule-development.md`](docs/rule-development.md) | Rust PDK でのルール・WASM プラグイン開発 |
| [`docs/security-model.md`](docs/security-model.md) | 集中 I/O、SSRF 防御、ハッシュ固定、WASM サンドボックス |
| [`docs/benchmarks.md`](docs/benchmarks.md) | textlint との性能比較と再現手順 |
| [`docs/roadmap.md`](docs/roadmap.md) | マイルストーンと現在の進捗 |
| [`docs/acknowledgments.md`](docs/acknowledgments.md) | 謝辞・参考資料、上流プロジェクト、ライセンス注記 |
| [`editors/vscode/README.md`](editors/vscode/README.md) | VS Code LSP 拡張の設定と開発 |

## ワークスペース構成

```
crates/
  tzlint_ast                 凍結 ABI 型（インデックスベース AST、Span）
  tzlint_abi                 共有メモリのプラグイン ABI
  tzlint_pdk                 ルール作成者向け SDK（Rule / Context / Fix）
  tzlint_core                パーサ + リントエンジン + 設定 + キャッシュ + io + フィルタ
  tzlint_rules               組み込みネイティブルール
  tzlint_morphology_native   lindera / IPADIC 形態素解析バックエンド
  tzlint_plugin_host         ネイティブ wasmtime プラグインホスト
  tzlint                     Rust 組み込みファサード（`tzlint::Linter`）
  tzlint_wasm                ブラウザ / Node 向け wasm バインディング（`wasm-bindgen`）
  tzlint_lsp                 LSP サーバ（同期 JSON-RPC 2.0）
  tzlint_cli                 `tzlint` バイナリ
```

## 謝辞・参考文献

TsuzuLint は、多くのオープンソースプロジェクトと標準規格の知見に支えられています。

- **textlint** と **textlint-ja** のルール群、**markdownlint**、**prh**、**Proofdict** に感謝します。
- **JTF 日本語標準スタイルガイド**、**Lindera** と **MeCab/IPADIC** に感謝します。
- **markdown-rs**、**rkyv**、**Wasmtime** などの Rust クレートにも感謝します。
- 上流プロジェクトの一覧、クリーンルーム実装の境界、ライセンス注記は [`docs/acknowledgments.md`](docs/acknowledgments.md) にまとめています。

## ビルド

```sh
cargo build          # または: just build
cargo test           # または: just test
just check           # rustfmt + clippy + tests（CI と同等）
```

ビルド時間・ディスク・worktree キャッシュの方針は [`docs/build-cache.md`](docs/build-cache.md) を参照してください。

MSRV: Rust **1.98** — ローリングポリシー: **最新安定版 − 2**（wasmtime の「直近 3 つの安定版」に追従）。Rust のリリースごとに更新します。開発は最新安定版で行います。
ライセンス: **Apache-2.0**。

ドキュメント（[`docs/`](docs/)）は英語で記述されています。この README は [English](README.md)、[日本語](README.ja.md)、[简体中文](README.zh-CN.md)、[한국어](README.ko.md) で読めます。
