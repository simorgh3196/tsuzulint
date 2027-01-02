# TsuzuLint

[English](README.md) | [日本語](README.ja.md) | **简体中文** | [한국어](README.ko.md)

> **状态：预发布（0.1.0 开发中）。** 日语 lint 核心、LSP 服务器和编辑器集成已发布，内置 **88 条规则**（79 条默认启用、2 条已弃用且默认关闭、7 条需手动启用的 `ja-spacing` 规则；`ja-technical-writing` 共 24 条规则，完整覆盖上游 23 条并新增 `no-mixed-zenkaku-hankaku-alphabet`）。0.1.0 剩余工作是发布打包（预编译二进制、npm 包、VS Code Marketplace 发布），详见 [`docs/roadmap.md`](docs/roadmap.md)。

- **88 条内置规则** — 79 条默认启用，完整对齐 `textlint-rule-preset-ja-technical-writing`，并包含 7 条需手动启用的 `ja-spacing` 规则和 `ja-basic` 预设。
- **日语形态分析零配置** — 默认 IPADIC 词典首次使用时自动获取并缓存，不内嵌在二进制中。
- **多语言核心** — 语言无关的 `prh` 规则支持 `.prh.yml`、Proofdict、`pattern-rules.yml` 和扩展词典；`prh verify` 与 `prh migrate` 覆盖 CI 与迁移。日语提供完整预设，英语、中文（`--lang zh`）和韩语（`--lang ko`）开箱即用，支持 `prh`、诊断 `filters`、非日语自动英文诊断、Markdown 规则和自定义 WASM 插件（中文/韩语形态分析和专用预设计划支持）。
- **按需启用与过滤** — `"default-rules": false` 对齐 textlint 的按需启用模型；`filters` 通过 `comments`、`node-types` 和 `allowlist` 抑制诊断。
- **编辑器与插件** — 提供 `tzlint lsp` 与 [`editors/vscode/`](editors/vscode/README.md) 中的 VS Code 扩展；Plugin ABI v1 包含原生 `wasmtime` 宿主和浏览器/Node 的 `tzlint_wasm` 桥接。
- **高速且易于迁移** — 完整 `ja-technical-writing` 预设下比 Node 版 `textlint` 快约 **15 倍**，内存占用也大幅降低（参见[基准测试](docs/benchmarks.md)）。规则名、`.prh.yml` 词典和抑制注释可直接沿用（参见[从 textlint 迁移](docs/migration-from-textlint.md)）。

**TsuzuLint** 是用 Rust 编写的高性能自然语言 linter，旨在成为可嵌入的日语 `textlint` 高速替代品，并具备多语言核心。**品牌：** TsuzuLint。**命令 / crate：** `tzlint`（`tzlint_*`）——用短命令对应较长品牌名是常见做法（例如 Visual Studio Code → `code`）。**目标：** 执行速度（基于索引的 AST、零拷贝插件读取、单遍调度器）、可移植性（原生 + `wasm32`，并把浏览器作为一等设计目标）、易于扩展规则（Rust PDK、分层 Plugin ABI v1）、安全的破坏性变更（冻结 AST 核心、增量表、`bytecheck`），以及完善的测试和文档。

## 用法

请先[安装 `tzlint`](docs/install.md)：目前从源码构建（`cargo install --git …` 或 `cargo build --release` → `target/release/tzlint`）。预编译二进制、npm 包装器和 VS Code Marketplace 发布将随 0.1.0 提供；VS Code 扩展已在 [`editors/vscode/`](editors/vscode/README.md) 中实现。随后：

```sh
# 在当前目录写入初始 .tzlintrc.json（--lang ja|en|ko|zh|none，默认为 ja）。
tzlint init
# 或显式指定语言（例如中文项目）：
# tzlint init --lang zh

# 检查文件、目录（Markdown 会递归查找）或 glob；`-` 表示读取标准输入。
tzlint lint README.md docs/ 'src/**/*.md'
cat draft.md | tzlint lint -

# 选择输出格式（text | json | sarif）。
tzlint lint --format json docs/
tzlint lint --format sarif docs/ > results.sarif   # 例如：GitHub code scanning

# 就地应用自动修复（--dry-run 可预览）；`fix -` 从标准输入读到标准输出。
tzlint fix docs/
tzlint fix --dry-run docs/
cat draft.md | tzlint fix - > fixed.md

# 查看解析后的规则集（遵循 --config 与配置发现）。
tzlint rules list
tzlint rules list --format json
tzlint rules explain max-ten

# 校验并转换 prh / 扩展术语词典。
tzlint prh verify prh/web.prh.yml
tzlint prh migrate .prh.yml --output terms.yaml

# 获取、校验并缓存形态词典（为 CI / 离线运行预热）。
tzlint dict fetch
tzlint dict fetch --lang ja

# 通过 stdio 启动 LSP 服务器（VS Code 扩展使用）。
tzlint lsp
```

`tzlint init` 会写入包含 `"language": "ja"` 的 `.tzlintrc.json`，从而启用日语规则。其他语言请传入 `--lang en`、`--lang ko`、`--lang zh` 或 `--lang none`。目录参数会递归查找 `.md`/`.markdown` 文件（跳过隐藏项和符号链接）；glob（`*`、`?`、`[...]`、`**`）按精确规则匹配，请加引号以免被 shell 提前展开。

全局选项：

- `-c/--config <PATH>` — 使用指定配置文件，而非向上查找
- `-v/--verbose` — 向 stderr 输出额外提示
- `--no-cache` — 禁用文档缓存
- `-j/--jobs <N>` — 并行 lint 文件的工作线程数（默认：可用 CPU 核数；`1` 表示单线程）
- `--no-default-dictionary` — 禁用内置默认形态词典的自动获取

`lint` 无问题时返回 `0`，出现一条或更多诊断时返回 `1`，运行错误（配置无效、文件无法读取等）时返回 `2`——符合 CI 的惯用退出码。文本格式为 `path:line:col: severity: message [rule]`，其中 `col` 是诊断起始位置的 1 起始列号：

```text
$ tzlint init
$ printf '# 見出し\n\nこれはﾊﾛｰという文です。\n' | tzlint lint -
<stdin>:3:4: warning: 半角カタカナは推奨されません。全角カタカナを使ってください。 [no-hankaku-kana]
1 file(s) checked, 1 issue(s) found
```

`no-hankaku-kana` 仅作用于日语，因此只有初始配置中的 `"language": "ja"` 才会触发该诊断。

### 配置快速开始

中文项目的快速开始——先初始化语言，再使用带注释的 `.tzlintrc.jsonc` 搭配 `prh` 词典和 `filters`：

```sh
tzlint init --lang zh
```

`tzlint init --lang zh` 会生成包含 `"language": "zh"` 的 `.tzlintrc.json`；如需 JSONC 注释，可在同一目录创建 `.tzlintrc.jsonc`（发现优先级高于 `.json`）：

```jsonc
{
  // 只启用显式配置的规则（与 textlint 的按需启用模式一致）。
  "default-rules": false,
  "language": "zh",
  "rules": {
    "prh": {
      "options": {
        "dictionaries": ["./prh/terms.yml", "./prh/pattern-rules.yml"]
      }
    }
  },
  "filters": {
    "comments": true,
    "node-types": ["blockquote", "code"]
  }
}
```

`"language": "zh"` 会排除日语专用规则（例如 `max-kanji-continuous-len` 不会误报连续汉字）。未设置 `message-language` 时诊断默认使用英文；如需切换内置本地化消息，可显式设为 `"en"` 或 `"ja"`。如果项目同时包含日语内容，可使用 `"extends": ["ja-technical-writing", "ja-spacing"]` 并设置 `"language": "ja"`，此时日语预设和零配置 IPADIC 形态词典立即生效。中文形态分析与中文专用预设仍在规划中；`prh`、诊断 `filters`、Markdown 规则和自定义 WASM 插件现在即可使用。

## 文档

完整文档索引见 [`docs/README.md`](docs/README.md)。主要指南：

| 文档 | 内容 |
| --- | --- |
| [`docs/README.md`](docs/README.md) | 文档中心（按任务/角色索引） |
| [`docs/install.md`](docs/install.md) | 安装、预编译二进制/npm、形态词典 |
| [`docs/config-reference.md`](docs/config-reference.md) | 配置键、预设、完整规则列表、过滤器、插件、形态分析 |
| [`docs/migration-from-textlint.md`](docs/migration-from-textlint.md) | 从 textlint 迁移与规则名映射 |
| [`docs/morphology.md`](docs/morphology.md) | 形态分析模型、词典分发与缓存 |
| [`docs/processors.md`](docs/processors.md) | CSV/TSV 列检查与 `formats` 配置 |
| [`docs/json-output.md`](docs/json-output.md) | `--format json` 输出约定 |
| [`docs/embedding.md`](docs/embedding.md) | Rust/wasm/Node 嵌入与 LSP/编辑器设置 |
| [`docs/rule-development.md`](docs/rule-development.md) | 使用 Rust PDK 编写规则与 WASM 插件 |
| [`docs/security-model.md`](docs/security-model.md) | 集中 I/O、SSRF 防御、哈希固定、WASM 沙箱 |
| [`docs/benchmarks.md`](docs/benchmarks.md) | 与 textlint 的性能对比及复现步骤 |
| [`docs/roadmap.md`](docs/roadmap.md) | 里程碑与当前进度 |
| [`docs/acknowledgments.md`](docs/acknowledgments.md) | 致谢、参考资料、上游项目与许可证说明 |
| [`editors/vscode/README.md`](editors/vscode/README.md) | VS Code LSP 扩展设置与开发 |

## 工作区结构

```
crates/
  tzlint_ast                 冻结 ABI 类型（基于索引的 AST、Span）
  tzlint_abi                 共享内存插件 ABI
  tzlint_pdk                 规则作者 SDK（Rule / Context / Fix）
  tzlint_core                解析器 + lint 引擎 + 配置 + 缓存 + io + 过滤器
  tzlint_rules               内置原生规则
  tzlint_morphology_native   lindera / IPADIC 形态分析后端
  tzlint_plugin_host         原生 wasmtime 插件宿主
  tzlint                     Rust 嵌入门面（`tzlint::Linter`）
  tzlint_wasm                浏览器 / Node wasm 绑定（`wasm-bindgen`）
  tzlint_lsp                 LSP 服务器（同步 JSON-RPC 2.0）
  tzlint_cli                 `tzlint` 二进制
```

## 致谢与参考资料

TsuzuLint 建立在众多开源项目与标准的基础上。感谢 **textlint** 与 **textlint-ja** 规则生态、**markdownlint**、**prh**、**Proofdict**、**JTF 日语标准样式指南**、**Lindera** 与 **MeCab/IPADIC**、**markdown-rs**、**rkyv**、**Wasmtime** 等项目的启发与贡献。完整的上游项目列表、净室实现边界以及第三方词典的许可证说明见 [`docs/acknowledgments.md`](docs/acknowledgments.md)。

## 构建

```sh
cargo build          # 或：just build
cargo test           # 或：just test
just check           # rustfmt + clippy + tests（与 CI 等效）
```

构建时间、磁盘占用与 worktree 缓存策略参见 [`docs/build-cache.md`](docs/build-cache.md)。

MSRV: Rust **1.98** — 滚动策略：**最新稳定版 − 2**（跟随 wasmtime 的“最近 3 个稳定版”），每个 Rust 版本更新一次；开发使用最新稳定版。
许可证：**Apache-2.0**。

[`docs/`](docs/) 中的文档使用英文编写。本 README 提供 [English](README.md)、[日本語](README.ja.md)、[简体中文](README.zh-CN.md)、[한국어](README.ko.md) 版本。
