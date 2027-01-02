# TsuzuLint

**日本語** | [English](README.en.md)

> **ステータス: プレリリース（0.1.0 開発中）。** 日本語リントの中核とエディタ連携は出荷済みです —
> 23ルールの `textlint-rule-preset-ja-technical-writing` と完全パリティ（同プリセットにはオリジナルの
> `no-mixed-zenkaku-hankaku-alphabet` を加えた24ルール、組み込みルールは合計81）、`ja-spacing`
> プリセット、オプトインの `"default-rules": false` モード、ゼロ設定で使える組み込みのデフォルト
> IPADIC 形態素辞書（初回利用時に自動取得・キャッシュ、バイナリには同梱しない）、言語非依存の `prh`
> 用語ルール（`.prh.yml` / Proofdict / `pattern-rules.yml` / 拡張辞書に対応）、診断フィルタ
> （`comments` / `node-types` / `allowlist`）、`tzlint lsp` と VS Code LSP 拡張
> （[`editors/vscode/`](editors/vscode/README.md)）、Plugin ABI v1（ネイティブ `wasmtime` ホスト +
> ブラウザ/Node 向け `tzlint_wasm` プラグインブリッジ）、多言語コア（`language` スコープ +
> `message-language` ロケール + `init --lang`）を搭載しています。残る 0.1.0 の作業はリリース
> パッケージング（プリビルドバイナリ、npm パッケージ、VS Code Marketplace 公開）で、LSP サーバや
> VS Code クライアントはすでにツリー内に実装済みです。マイルストーンは
> [`docs/roadmap.md`](docs/roadmap.md) を参照してください。

**TsuzuLint** は Rust 製の高速な自然言語リンターで、**日本語版 `textlint` の置き換え**を目指しています
（コア・用語辞書・フィルタ・プラグイン基盤は日英中韓に対応、韓国語・中国語の形態素解析と専用プリセットは
将来対応予定）。`ja-technical-writing` プリセット全体で Node 版 `textlint` の約 **15倍
高速**、メモリ使用量も大幅に少なく動作します（[ベンチマーク](docs/benchmarks.md)）。さらに**移行しやすい**
設計です: ルール名は textlint に意図的に揃えてあり、既存の `prh` `.prh.yml` 辞書や Proofdict・
`pattern-rules.yml` をそのまま読み込めます（[textlint からの移行](docs/migration-from-textlint.md)）。

- **ブランド:** TsuzuLint。**コマンド / クレート:** `tzlint`（`tzlint_*`）。長いブランド名に短いコマンド
  名を割り当てるのは一般的な慣習です（例: Visual Studio Code → `code`）。
- **目標:** 実行速度（インデックスベース AST、ゼロコピーのプラグイン読み取り、単一走査スケジューラ）、
  移植性（ネイティブ + `wasm32`、ブラウザを第一級の設計対象に）、容易なルール拡張（Rust PDK、
  階層化 Plugin ABI v1）、安全な破壊的変更（凍結された AST コア + 追加専用テーブル + `bytecheck`）、
  充実したテストとドキュメント。

## 使い方

[`tzlint` をインストール](docs/install.md)してください — 現時点ではソースからビルドします
（`cargo install --git …` または `cargo build --release` → `target/release/tzlint`）。プリビルドバイナリ・
npm ラッパー・VS Code Marketplace 公開は 0.1.0 で提供予定です（VS Code 拡張は
[`editors/vscode/`](editors/vscode/README.md) に実装済み）。その後:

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
tzlint prh verify prh/*.yml
tzlint prh migrate .prh.yml --output terms.yaml

# 形態素辞書を取得・検証してキャッシュする（CI / オフライン実行の事前準備）。
tzlint dict fetch
tzlint dict fetch --lang ja

# stdio 上で LSP サーバを起動する（VS Code 拡張が利用）。
tzlint lsp
```

ディレクトリ引数は `.md`/`.markdown` を再帰的に探索します（隠しエントリとシンボリックリンクはスキップ）。
glob（`*`, `?`, `[...]`, `**`）は厳密にマッチするため、シェルが先に展開しないようクォートしてください。

グローバルオプション:

- `-c/--config <PATH>` — 上位探索の代わりに指定の設定ファイルを使用
- `-v/--verbose` — 追加の注記を stderr へ出力
- `--no-cache` — ドキュメントキャッシュを無効化
- `-j/--jobs <N>` — 並列ファイルリントのワーカースレッド数（既定: 利用可能な CPU コア数、`1` で単一スレッド）
- `--no-default-dictionary` — 組み込みデフォルト形態素辞書の自動取得を無効化

`lint` は問題なしで `0`、診断が1件以上で `1`、運用エラー（不正な設定、読み取り不能なファイルなど）で `2`
を返します — CI 向けの慣例的な終了コードです。text フォーマットは `path:line:col: severity: message [rule]`
で、`col` は診断開始位置の1始まりの桁です:

```text
$ printf 'これはﾊﾛｰという文です。\n' | tzlint lint -
<stdin>:1:4: warning: 半角カタカナは推奨されません。全角カタカナを使ってください。 [no-hankaku-kana]
1 file(s) checked, 1 issue(s) found
```

### 設定のクイックスタート

`.tzlintrc.jsonc` の最小例です。`default-rules: false` で組み込みルールをオプトインにし、プリセット・
用語辞書・診断フィルタをまとめて設定します（詳細は
[`docs/config-reference.md`](docs/config-reference.md)）:

```jsonc
{
  // 組み込みルールをオプトイン方式にする（textlint と同じ発想）。
  "default-rules": false,
  "language": "ja",
  "message-language": "ja",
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

## ドキュメント

すべてのユーザー向けガイドの一覧は [`docs/README.md`](docs/README.md) を参照してください。主要なもの:

| ドキュメント | 内容 |
| --- | --- |
| [`docs/README.md`](docs/README.md) | ドキュメントハブ（目的別インデックス） |
| [`docs/install.md`](docs/install.md) | インストール、プリビルドバイナリ・npm、形態素辞書の取得 |
| [`docs/config-reference.md`](docs/config-reference.md) | 設定キー、プリセット、全ルール一覧、フィルタ、プラグイン、形態素辞書 |
| [`docs/migration-from-textlint.md`](docs/migration-from-textlint.md) | textlint からの移行とルール対応表 |
| [`docs/morphology.md`](docs/morphology.md) | 形態素解析モデル、辞書プロビジョニング、キャッシュ |
| [`docs/processors.md`](docs/processors.md) | CSV/TSV の列リントと `formats` 設定 |
| [`docs/json-output.md`](docs/json-output.md) | `--format json` の出力契約 |
| [`docs/embedding.md`](docs/embedding.md) | Rust / wasm / Node への組み込みと LSP・エディタ設定 |
| [`docs/rule-development.md`](docs/rule-development.md) | Rust PDK でのルール・WASM プラグイン開発 |
| [`docs/security-model.md`](docs/security-model.md) | 集中 I/O、SSRF 防御、ハッシュ固定、WASM サンドボックス |
| [`docs/benchmarks.md`](docs/benchmarks.md) | textlint との性能比較と再現手順 |
| [`docs/roadmap.md`](docs/roadmap.md) | マイルストーンと現在の進捗 |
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

## ビルド

```sh
cargo build          # または: just build
cargo test           # または: just test
just check           # rustfmt + clippy + tests（CI と同等）
```

ビルド時間・ディスク・worktreeキャッシュの方針は [`docs/build-cache.md`](docs/build-cache.md) を参照してください。

MSRV: Rust **1.98** — ローリングポリシー: **最新安定版 − 2**（wasmtime の「直近3つの安定版」に追従）。
Rust のリリースごとに更新します。開発は最新安定版で行います。
ライセンス: **Apache-2.0**。

ドキュメント（[`docs/`](docs/)）と Rustdoc は英語で記述されています。この README の英語版は
[README.en.md](README.en.md) を参照してください。
