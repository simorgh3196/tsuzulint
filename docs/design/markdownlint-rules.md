# Markdownlint (MD001–MD060) Parity Implementation Plan

TsuzuLint に広く使われている `markdownlint` (`markdownlint-cli-2`) 互換の Markdown 構造・フォーマットルールを追加・サポートするための全体計画書です。

## 0. 実装状況（2026-08 現在）

- **MD001〜MD060 全ルール実装済み**（各ルールは `crates/tzlint_rules/src/rules/` 配下にビルトインルールとして実装。実在ルールは MD008 / MD015 / MD016 / MD017 / MD057 が欠番のため、MD058 `blanks-around-tables` / MD059 `descriptive-link-text` / MD060 `table-column-style` を含む全 55 ルールで完結）。
- **移行互換（markdownlint とのデフォルト整合）**:
  - 全 markdownlint ルールは **言語中立**（日本語ドキュメントに限定しない。markdown 構造ルールはあらゆる文書で動作）。
  - **デフォルト ON**: 非 deprecated ルール（markdownlint の `default: true` に一致）。
  - **デフォルト OFF（deprecated）**: `first-heading-h1` (MD002), `ul-start-left` (MD006)。設定で明示的に有効化可能（`MD002`/`MD006` エイリアスも解決）。
  - `first-line-h1` (MD041), `no-alt-text` (MD045), `table-column-count` (MD056) に加え、後発の `blanks-around-tables` (MD058), `descriptive-link-text` (MD059), `table-column-style` (MD060) も markdownlint 同様デフォルト ON。
- **テスト**: 各ルールに markdownlint の公式ドキュメント（`doc/Rules.md`）および実装セマンティクスに基づくパリティテストを同梱（同じ入力で同じ行を検出）。

## 1. ルール ID とエイリアス方針

- **プライマリルール ID**: `kebab-case` 名（例: `heading-increment`, `no-trailing-spaces`）
- **エイリアス (別名)**: `MDxxx` 番号（例: `MD001`, `MD009`）
- **設定ファイルでの指定**: `.tzlintrc` において `heading-increment` と `MD001` のどちらの表記でも同じルールとして認識可能にします。

---

## 2. カテゴリ別全ルール一覧 (MD001〜MD060)

### ① 見出し (Headings)

| 番号 | プライマリ ID (`kebab-case`) | 概要 | パース層要求 | 優先度 |
| :--- | :--- | :--- | :--- | :--- |
| **MD001** | `heading-increment` | 見出しレベルの急激な飛躍を禁止（H1 → H3 は不可） | AST (Heading) | 🔥 高 |
| **MD002** | `first-heading-h1` | 最初の見出しは H1 でなければならない | AST (Heading) | 中 |
| **MD003** | `heading-style` | 見出しのスタイル統一 (atx, setext, closed) | ソース行/AST | 中 |
| **MD018** | `no-missing-space-at-heading` | `#` の後にスペースが必要 (atx 見出し) | ソース行 | 🔥 高 |
| **MD019** | `no-multiple-space-at-heading` | `#` の後の重複スペース禁止 | ソース行 | 🔥 高 |
| **MD020** | `no-missing-space-closed-heading` | closed atx 見出し内のスペース不足禁止 | ソース行 | 低 |
| **MD021** | `no-multiple-space-closed-heading` | closed atx 見出し内の重複スペース禁止 | ソース行 | 低 |
| **MD022** | `headings-space` | 見出しの前後には空行が必要 | AST + ソース行 | 🔥 高 |
| **MD023** | `heading-start-left` | 見出しは行頭から開始しなければならない | ソース行 | 中 |
| **MD024** | `no-duplicate-heading` | 同一階層・同一内容の重複見出し禁止 | AST (Heading) | 🔥 高 |
| **MD025** | `single-h1` | ドキュメント内に H1 (タイトル) は1つのみ | AST (Heading) | 🔥 高 |
| **MD026** | `no-trailing-punctuation` | 見出し末尾のピリオドや感嘆符等を禁止 | AST (Heading) | 中 |
| **MD036** | `no-emphasis-as-heading` | 太字強調だけで見出しを代用するのを禁止 | AST (Paragraph) | 低 |
| **MD041** | `first-line-h1` | ファイルの先頭行は H1 見出しで始まる必要がある | AST + ソース行 | 🔥 高 |
| **MD043** | `required-headings` | 指定された見出し構造が存在すること | AST (Heading) | 低 |

### ② 改行・空白・行長 (Blank Lines, Spaces & Line Length)

| 番号 | プライマリ ID (`kebab-case`) | 概要 | パース層要求 | 優先度 |
| :--- | :--- | :--- | :--- | :--- |
| **MD009** | `no-trailing-spaces` | 行末の無駄な空白スペースを禁止 | ソース行 | 🔥 高 |
| **MD010** | `no-hard-tabs` | タブ文字 (ハードタブ) の使用禁止 | ソース行 | 🔥 高 |
| **MD012** | `no-multiple-blanks` | 連続する空行を禁止（最大1行まで） | ソース行 | 🔥 高 |
| **MD013** | `line-length` | 1行の文字数上限チェック | ソース行 | 中 |
| **MD027** | `no-multiple-space-blockquote` | 引用符 `>` 直後の重複スペース禁止 | ソース行 | 中 |
| **MD028** | `no-blanks-blockquote` | 引用（blockquote）内の空行を禁止 | ソース行 | 中 |
| **MD047** | `single-trailing-newline` | ファイル末尾は単一の改行コードで終わる必要がある | ソース文字 | 🔥 高 |

### ③ コードブロック (Code Blocks)

| 番号 | プライマリ ID (`kebab-case`) | 概要 | パース層要求 | 優先度 |
| :--- | :--- | :--- | :--- | :--- |
| **MD014** | `commands-show-output` | 出力がないシェルコマンドでの `$` 記号使用禁止 | AST (Code) | 低 |
| **MD031** | `blanks-around-fences` | コードブロックの前後には空行が必要 | AST + ソース行 | 🔥 高 |
| **MD038** | `no-space-in-code` | インラインコード `` ` code ` `` 内の端のスペース禁止 | AST (Code) | 中 |
| **MD040** | `fenced-code-language` | フェンス付きコードブロックに言語指定を必須化 | AST (Code) | 🔥 高 |
| **MD046** | `code-block-style` | コードブロックのスタイル統一 (fenced / indented) | AST (Code) | 中 |
| **MD048** | `code-fence-style` | コードフェンス記号の統一 (backtick ``` / tilde ~~~) | AST (Code) | 低 |

### ④ リスト (Lists)

| 番号 | プライマリ ID (`kebab-case`) | 概要 | パース層要求 | 優先度 |
| :--- | :--- | :--- | :--- | :--- |
| **MD004** | `ul-style` | 箇条書き記号の統一 (`*`, `-`, `+`) | ソース行 / AST | 中 |
| **MD005** | `list-indent` | 同一レベルのリスト項目のインデント統一 | AST (List) | 中 |
| **MD007** | `ul-indent` | 箇条書きリストのネストインデント数（2/4スペース等） | AST (List) | 中 |
| **MD029** | `ol-prefix` | 順序付きリストの番号形式統一 (1. 1. 1. / 1. 2. 3.) | AST (List) | 中 |
| **MD030** | `list-marker-space` | リストマーカー直後のスペース数統一 | ソース行 / AST | 中 |
| **MD032** | `blanks-around-lists` | リストの前後には空行が必要 | AST + ソース行 | 🔥 高 |

### ⑤ リンク・画像・強調 (Links, Images & Emphasis)

| 番号 | プライマリ ID (`kebab-case`) | 概要 | パース層要求 | 優先度 |
| :--- | :--- | :--- | :--- | :--- |
| **MD011** | `no-reversed-links` | 誤ったリンク記法 `(text)[url]` の禁止 | AST / ソース行 | 中 |
| **MD034** | `no-bare-urls` | `<url>` または `[title](url)` を使わない直書き URL の禁止 | AST (Text) | 中 |
| **MD037** | `no-space-in-emphasis` | 強調記号 `** text **` 内の端のスペース禁止 | AST (Emphasis) | 中 |
| **MD039** | `no-space-in-links` | リンクテキスト `[ text ]` 内の端のスペース禁止 | AST (Link) | 中 |
| **MD042** | `no-empty-links` | 空のリンク `[]()` の禁止 | AST (Link) | 中 |
| **MD044** | `proper-names` | 固有名詞の表記大文字小文字（JavaScript, GitHub等） | AST (Text) | 低 |
| **MD045** | `no-alt-text` | 画像への alt テキスト設定を必須化 | AST (Image) | 🔥 高 |
| **MD049** | `emphasis-style` | 斜体記号の統一 (`*` vs `_`) | AST (Emphasis) | 低 |
| **MD050** | `strong-style` | 太字記号の統一 (`**` vs `__`) | AST (Strong) | 低 |
| **MD051** | `link-fragments` | 内部リンクフラグメント (`#anchor`) の存在確認 | AST (Link/Header) | 中 |
| **MD052** | `reference-links-images` | 参照型リンク・画像の定義存在確認 | AST (Link/Def) | 中 |
| **MD053** | `link-image-reference-definitions` | 未使用の参照型定義の禁止 | AST (Link/Def) | 中 |
| **MD054** | `link-image-style` | リンク・画像の記述スタイル統一 | AST (Link) | 低 |
| **MD059** | `descriptive-link-text` | リンクテキストは説明的であるべき（`here`/`link`/`more` 等を禁止） | AST (Link) | 中 |

### ⑥ HTML・テーブル (HTML & Tables)

| 番号 | プライマリ ID (`kebab-case`) | 概要 | パース層要求 | 優先度 |
| :--- | :--- | :--- | :--- | :--- |
| **MD033** | `no-inline-html` | インライン HTML の禁止・制限 | AST (Html) | 中 |
| **MD035** | `hr-style` | 水平線記号の統一 (`---`, `***` 等) | AST / ソース行 | 低 |
| **MD055** | `table-pipe-style` | テーブルの枠線パイプ `\|` スタイル | AST (Table) | 低 |
| **MD056** | `table-column-count` | テーブルの各行のカラム数一致 | AST (Table) | 🔥 高 |
| **MD058** | `blanks-around-tables` | テーブルの前後には空行が必要 | AST + ソース行 | 🔥 高 |
| **MD060** | `table-column-style` | テーブル列スタイル統一 (aligned / compact / tight) | ソース行 | 中 |

---

## 3. 実装ロードマップフェーズ

### フェーズ 1: エイリアス機構 + 優先度「高」ルール 15個
1. **エイリアスルーティング機能 (`crates/tzlint_core/src/config`)**
   - 設定ファイルで `MD001` 等が指定された場合に対応する `heading-increment` 等に透過的にマッピングするレジストリ拡張。
2. **主要見出しルール**: `heading-increment` (MD001), `no-missing-space-at-heading` (MD018), `no-multiple-space-at-heading` (MD019), `headings-space` (MD022), `no-duplicate-heading` (MD024), `single-h1` (MD025), `first-line-h1` (MD041)
3. **主要空白・コード・テーブルルール**: `no-trailing-spaces` (MD009), `no-hard-tabs` (MD010), `no-multiple-blanks` (MD012), `single-trailing-newline` (MD047), `blanks-around-fences` (MD031), `fenced-code-language` (MD040), `blanks-around-lists` (MD032), `no-alt-text` (MD045), `table-column-count` (MD056)

### フェーズ 2: 優先度「中」ルール
- 空白・インデント・リスト・リンク全般のルール追加 (`list-indent`, `ul-indent`, `no-bare-urls`, `no-empty-links`, `no-space-in-code` 等)。

### フェーズ 3: 優先度「低」ルール & リポジトリ全ドキュメント適用
- 構文スタイル統一（強調記号・フェンス記号等）や参照リンク整合性検証。
- リポジトリ内の `.tzlintrc` で本設定を有効化し、`just check` の標準タスクとして統合。
