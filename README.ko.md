# TsuzuLint

[English](README.md) | [日本語](README.ja.md) | [简体中文](README.zh-CN.md) | **한국어**

> **상태: 프리릴리스(0.1.0 개발 중).** 일본어 린트 코어, LSP 서버, 에디터 연동이 출시되었으며 **내장 규칙 88개**(기본 활성 79개, 사용 중단으로 기본 비활성 2개, 옵트인 `ja-spacing` 7개; `ja-technical-writing`은 업스트림 23개 규칙에 `no-mixed-zenkaku-hankaku-alphabet`을 더한 24개 규칙과 완전히 호환)를 포함합니다. 남은 0.1.0 작업은 릴리스 패키징(사전 빌드 바이너리, npm 패키지, VS Code Marketplace 배포)이며 자세한 내용은 [`docs/roadmap.md`](docs/roadmap.md)를 참조하세요.

- **내장 규칙 88개** — 기본 활성 79개에 `textlint-rule-preset-ja-technical-writing` 호환 규칙, 옵트인 `ja-spacing` 7개, `ja-basic` 프리셋을 포함합니다.
- **설정 없는 일본어 형태소 분석** — 기본 IPADIC 사전을 처음 사용할 때 자동으로 내려받아 캐시하며 바이너리에 포함하지 않습니다.
- **다국어 코어** — 언어 독립적인 `prh` 규칙이 `.prh.yml`, Proofdict, `pattern-rules.yml`, 확장 사전을 읽습니다. `prh verify`와 `prh migrate`로 검증과 마이그레이션을 처리합니다. 일본어는 전용 프리셋을 제공하고, 영어·중국어(`--lang zh`)·한국어(`--lang ko`)는 `prh`, 진단 `filters`, 비일본어 자동 영어 진단, Markdown 규칙, 사용자 WASM 플러그인을 바로 사용할 수 있습니다(중국어/한국어 형태소 분석과 전용 프리셋은 계획 중).
- **옵트인과 필터** — `"default-rules": false`는 textlint의 옵트인 모델과 같습니다. `filters`는 `comments`, `node-types`, `allowlist`로 진단을 억제합니다.
- **에디터와 플러그인** — `tzlint lsp`와 [`editors/vscode/`](editors/vscode/README.md)의 VS Code 확장을 제공합니다. Plugin ABI v1은 네이티브 `wasmtime` 호스트와 브라우저/Node용 `tzlint_wasm` 브리지를 포함합니다.
- **빠르고 마이그레이션하기 쉬움** — 전체 `ja-technical-writing` 프리셋에서 Node `textlint`보다 약 **15배 빠르고** 메모리 사용량도 크게 적습니다([벤치마크](docs/benchmarks.md)). 규칙 이름, `.prh.yml` 사전, 억제 주석을 textlint에서 그대로 가져올 수 있습니다([textlint에서 마이그레이션](docs/migration-from-textlint.md)).

**TsuzuLint**는 Rust로 작성된 고성능 자연어 linter이며, 임베드 가능한 일본어 `textlint` 대체제를 목표로 하는 다국어 코어를 갖추고 있습니다. **브랜드:** TsuzuLint. **명령 / crate:** `tzlint`(`tzlint_*`) — 긴 브랜드 이름에 짧은 명령을 붙이는 일반적인 관례입니다(예: Visual Studio Code → `code`). **목표:** 실행 속도(인덱스 기반 AST, 제로 카피 플러그인 읽기, 단일 순회 스케줄러), 이식성(네이티브 + `wasm32`, 브라우저를 1급 설계 대상으로), 쉬운 규칙 확장(Rust PDK, 계층형 Plugin ABI v1), 안전한 호환성 파괴(동결 AST 코어, 추가 전용 테이블, `bytecheck`), 탄탄한 테스트와 문서.

## 사용법

먼저 [`tzlint`를 설치](docs/install.md)하세요. 현재는 소스에서 빌드합니다(`cargo install --git …` 또는 `cargo build --release` → `target/release/tzlint`). 사전 빌드 바이너리, npm 래퍼, VS Code Marketplace 배포는 0.1.0에 함께 제공됩니다. VS Code 확장은 이미 [`editors/vscode/`](editors/vscode/README.md)에 구현되어 있습니다. 그런 다음:

```sh
# 현재 디렉터리에 초기 .tzlintrc.json을 작성합니다(--lang ja|en|ko|zh|none, 기본값 ja).
tzlint init
# 또는 언어를 명시적으로 지정할 수 있습니다(예: 한국어 프로젝트):
# tzlint init --lang ko

# 파일, 디렉터리(Markdown은 재귀 탐색), glob을 린트합니다. `-`는 표준 입력을 읽습니다.
tzlint lint README.md docs/ 'src/**/*.md'
cat draft.md | tzlint lint -

# 출력 형식을 선택합니다(text | json | sarif).
tzlint lint --format json docs/
tzlint lint --format sarif docs/ > results.sarif   # 예: GitHub code scanning

# 자동 수정을 제자리에 적용합니다(--dry-run으로 미리 보기). `fix -`는 표준 입력을 표준 출력으로 보냅니다.
tzlint fix docs/
tzlint fix --dry-run docs/
cat draft.md | tzlint fix - > fixed.md

# 해석된 규칙 집합을 확인합니다(--config와 설정 탐색을 존중합니다).
tzlint rules list
tzlint rules list --format json
tzlint rules explain max-ten

# prh / 확장 용어 사전을 검증하고 변환합니다.
tzlint prh verify prh/web.prh.yml
tzlint prh migrate .prh.yml --output terms.yaml

# 형태소 사전을 가져와 검증하고 캐시합니다(CI / 오프라인 실행용 사전 준비).
tzlint dict fetch
tzlint dict fetch --lang ja

# stdio로 LSP 서버를 실행합니다(VS Code 확장이 사용).
tzlint lsp
```

`tzlint init`은 `"language": "ja"`가 들어간 `.tzlintrc.json`을 작성해 일본어 규칙을 활성화합니다. 다른 언어에는 `--lang en`, `--lang ko`, `--lang zh`, `--lang none`을 넘기세요. 디렉터리 인자는 `.md`/`.markdown` 파일을 재귀적으로 탐색하며 숨김 항목과 심볼릭 링크는 건너뜁니다. glob(`*`, `?`, `[...]`, `**`)은 정확히 일치하므로 셸이 먼저 확장하지 않도록 따옴표로 감싸세요.

전역 옵션:

- `-c/--config <PATH>` — 상위 탐색 대신 지정한 설정 파일 사용
- `-v/--verbose` — stderr에 추가 메모 출력
- `--no-cache` — 문서 캐시 비활성화
- `-j/--jobs <N>` — 병렬 파일 린트 작업자 스레드 수(기본값: 사용 가능한 CPU 코어 수, `1`이면 단일 스레드)
- `--no-default-dictionary` — 내장 기본 형태소 사전의 자동 다운로드 비활성화

`lint`는 문제가 없으면 `0`, 진단이 하나 이상이면 `1`, 운영 오류(잘못된 설정, 읽을 수 없는 파일 등)면 `2`로 종료합니다. CI에 익숙한 종료 코드입니다. 텍스트 형식은 `path:line:col: severity: message [rule]`이며 `col`은 진단 시작 위치의 1 기반 열 번호입니다:

```text
$ tzlint init
$ printf '# 見出し\n\nこれはﾊﾛｰという文です。\n' | tzlint lint -
<stdin>:3:4: warning: 半角カタカナは推奨されません。全角カタカナを使ってください。 [no-hankaku-kana]
1 file(s) checked, 1 issue(s) found
```

`no-hankaku-kana`는 일본어에만 적용되므로 초기 설정의 `"language": "ja"`가 있어야 진단이 발생합니다.

### 설정 빠른 시작

한국어 프로젝트를 위한 빠른 시작입니다. 먼저 언어를 초기화한 뒤, `prh` 사전과 `filters`를 포함한 `.tzlintrc.jsonc`를 사용합니다:

```sh
tzlint init --lang ko
```

`tzlint init --lang ko`는 `"language": "ko"`가 들어간 `.tzlintrc.json`을 작성합니다. 주석이 필요하면 같은 디렉터리에 `.tzlintrc.jsonc`를 만드세요(발견 우선순위가 `.json`보다 높습니다):

```jsonc
{
  // 내장 규칙을 옵트인 방식으로 전환합니다(textlint와 같은 모델).
  "default-rules": false,
  "language": "ko",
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

`"language": "ko"`는 일본어 전용 규칙을 제외합니다(예: `max-kanji-continuous-len`이 연속 한자를 잘못 보고하지 않습니다). `message-language`를 생략하면 비일본어 언어의 진단은 기본적으로 영어를 사용하며, 내장 지역화 메시지를 바꾸려면 `"message-language": "en"` 또는 `"ja"`를 명시하세요. 프로젝트에 일본어가 함께 있다면 `"extends": ["ja-technical-writing", "ja-spacing"]`와 `"language": "ja"`를 사용하세요. 일본어 프리셋과 설정 없는 IPADIC 형태소 사전이 바로 활성화됩니다. 한국어 형태소 분석과 한국어 전용 프리셋은 계획 중이며, `prh`, 진단 `filters`, Markdown 규칙, 사용자 WASM 플러그인은 지금 사용할 수 있습니다.

## 문서

전체 문서 허브는 [`docs/README.md`](docs/README.md)를 참조하세요. 주요 가이드:

| 문서 | 내용 |
| --- | --- |
| [`docs/README.md`](docs/README.md) | 문서 허브(작업/역할별 색인) |
| [`docs/install.md`](docs/install.md) | 설치, 사전 빌드 바이너리/npm, 형태소 사전 |
| [`docs/config-reference.md`](docs/config-reference.md) | 설정 키, 프리셋, 전체 규칙 목록, 필터, 플러그인, 형태소 분석 |
| [`docs/migration-from-textlint.md`](docs/migration-from-textlint.md) | textlint에서 마이그레이션과 규칙 이름 대응표 |
| [`docs/morphology.md`](docs/morphology.md) | 형태소 분석 모델, 사전 프로비저닝, 캐시 |
| [`docs/processors.md`](docs/processors.md) | CSV/TSV 열 린트와 `formats` 설정 |
| [`docs/json-output.md`](docs/json-output.md) | `--format json` 출력 계약 |
| [`docs/embedding.md`](docs/embedding.md) | Rust/wasm/Node 임베딩과 LSP/에디터 설정 |
| [`docs/rule-development.md`](docs/rule-development.md) | Rust PDK로 규칙과 WASM 플러그인 작성 |
| [`docs/security-model.md`](docs/security-model.md) | 중앙 집중 I/O, SSRF 방어, 해시 고정, WASM 샌드박스 |
| [`docs/benchmarks.md`](docs/benchmarks.md) | textlint 성능 비교와 재현 방법 |
| [`docs/roadmap.md`](docs/roadmap.md) | 마일스톤과 현재 진행 상황 |
| [`docs/acknowledgments.md`](docs/acknowledgments.md) | 감사의 글, 참고 자료, 업스트림 프로젝트와 라이선스 고지 |
| [`editors/vscode/README.md`](editors/vscode/README.md) | VS Code LSP 확장 설정과 개발 |

## 워크스페이스 구성

```
crates/
  tzlint_ast                 동결 ABI 타입(인덱스 기반 AST, Span)
  tzlint_abi                 공유 메모리 플러그인 ABI
  tzlint_pdk                 규칙 작성자용 SDK(Rule / Context / Fix)
  tzlint_core                파서 + 린트 엔진 + 설정 + 캐시 + io + 필터
  tzlint_rules               내장 네이티브 규칙
  tzlint_morphology_native   lindera / IPADIC 형태소 분석 백엔드
  tzlint_plugin_host         네이티브 wasmtime 플러그인 호스트
  tzlint                     Rust 임베딩 파사드(`tzlint::Linter`)
  tzlint_wasm                브라우저 / Node wasm 바인딩(`wasm-bindgen`)
  tzlint_lsp                 LSP 서버(동기 JSON-RPC 2.0)
  tzlint_cli                 `tzlint` 바이너리
```

## 감사의 글 및 참고 자료

TsuzuLint는 많은 오픈 소스 프로젝트와 표준 규격의 성과 위에 세워졌습니다. **textlint**와 **textlint-ja** 규칙 생태계, **markdownlint**, **prh**, **Proofdict**, **JTF 일본어 표준 스타일 가이드**, **Lindera**와 **MeCab/IPADIC**, **markdown-rs**, **rkyv**, **Wasmtime** 등에 깊이 감사드립니다. 전체 업스트림 프로젝트 목록, 클린룸 구현 경계, 제3자 사전의 라이선스 고지는 [`docs/acknowledgments.md`](docs/acknowledgments.md)에 정리되어 있습니다.

## 빌드

```sh
cargo build          # 또는: just build
cargo test           # 또는: just test
just check           # rustfmt + clippy + tests(CI와 동일)
```

빌드 시간, 디스크 사용량, worktree 캐시 지침은 [`docs/build-cache.md`](docs/build-cache.md)를 참조하세요.

MSRV: Rust **1.98** — 롤링 정책: **최신 안정 버전 − 2**(wasmtime의 "최근 3개 안정 버전" 추적), Rust 릴리스마다 갱신합니다. 개발은 최신 안정 버전을 사용합니다.
라이선스: **Apache-2.0**.

[`docs/`](docs/)의 문서는 영어로 작성되어 있습니다. 이 README는 [English](README.md), [日本語](README.ja.md), [简体中文](README.zh-CN.md), [한국어](README.ko.md)로 제공됩니다.
