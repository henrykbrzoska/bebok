# Bebok

[English](../../README.md) · [Polski](README.pl.md) · [Deutsch](README.de.md) ·
[Español](README.es.md) · [Français](README.fr.md) ·
[Italiano](README.it.md) · [Português](README.pt.md) ·
[Українська](README.uk.md) · [हिन्दी](README.hi.md) ·
[日本語](README.ja.md) · **한국어** ·
[中文](README.zh.md)

> 이 번역은 소개, 기능, 빠른 시작을 다룹니다. 설정, 프로바이더 목록, 환경 변수,
> 개발자 참고 사항은 [영어 README](../../README.md)를 참고하세요.

Bebok은 IDE가 내장된 로컬 우선 AI 코딩 에이전트입니다. 하나의 Rust 엔진이 에이전트, 도구, 권한, 서브 에이전트를 사용자의 컴퓨터에서 실행하며, 설정한 LLM 프로바이더와만 통신합니다.

## 기능 한눈에 보기

| 기능 | 하는 일 |
|---|---|
| 에이전트와 프리셋 | 모델이 직접 도구를 선택합니다. `code` / `ask` / `plan` / `debug` / `orchestrator` 프리셋과 사용자 에이전트. |
| 멀티 에이전트 | 오케스트레이터가 동시 실행 한도와 watchdog을 갖춘 서브 에이전트 fleet에 작업을 위임합니다. |
| 조절 가능한 자율성 | 읽기 전용부터 allow / ask / deny 규칙, 완전한 YOLO까지. |
| 대화 상자 질문 | 요청이 모호하면 에이전트가 추측하지 않고 팝업으로 최대 4개의 객관식 질문을 합니다(CLI 에이전트 포함). 답변은 대화 기록에 남습니다. |
| 모든 모델 | 12개 내장 프로바이더, models.dev 카탈로그, 비용 추적. |
| CLI 에이전트 | Claude Code, Codex, Copilot CLI, Grok, WorkBuddy를 프로바이더로 사용하며 Bebok 훅으로 제어합니다. |
| 브라우저 | CDP를 통한 Chromium, captcha를 사용자에게 넘기기, 확장 프로그램으로 내 브라우저 제어. |
| 코드 이해 | 전문 검색 코드 인덱스, AST 쿼리, 의존성 그래프. |
| 문서 | PDF, Office, ODT, RTF, EPUB을 텍스트로 읽습니다. |
| MCP와 SSH | MCP 서버를 사용하고 스스로 MCP 서버가 됩니다. 지속형 SSH 셸. |
| IDE | Explorer, Git 패널, 터미널, Xdebug, 변경 추적과 되돌리기. |
| 공유 | 링크 또는 QR, 게스트가 실시간으로 따라보기, 파일 잠금. |
| 예약과 batch | 반복 프롬프트, OpenRouter Batch API로 더 저렴한 작업. |

## 기능

### 채팅
- 모든 도구 호출은 한 줄로 표시되고, 도구만 있는 연속 턴은 In/Out 사용량을
  합산한 하나의 그룹으로 묶입니다.
- 도구 호출별 안전 등급 표시(`safe` / `caution` / `dangerous` / `uncategorized`)와 범례.
- 컨텍스트 미터, “Compact context” 버튼, 85 %에서 자동 압축.
- 스마트 파일 링크와 줄 참조(`a.rs:23`, `Foo.cs(23,5)`, `a.py#L23` 등)를 Preview
  또는 편집기에서 엽니다.
- 코드 블록, 명령, 경로, 메시지에 복사 버튼.
- `ask_user`: 에이전트가 추측하는 대신 객관식 질문을 합니다.
- 첨부: 비전 모델용 이미지, 텍스트 파일, 문서(PDF, Word, Excel, PowerPoint, ODT,
  EPUB, RTF).
- 세션별 thinking 수준과 첫 실행 시 가이드 투어.

### Explorer (내장 IDE)
- `.gitignore`를 따르는 트리, Project / Changes 보기.
- Ctrl+S, 정의로 이동, Go to File을 지원하는 편집기.
- 시그니처를 보여주는 퍼지 자동 완성(`gtUsr`로 `getUser`를 찾음).
- 코드 인덱스로 순위를 매기는 Find in Files, 선택한 폴더로 범위 제한 가능.
- Git gutter, 파일 기록, blame 열.
- PDF와 Office 파일을 텍스트로 표시.
- **Xdebug**(PHP): 중단점, 단계 실행, 호출 스택, 변수, 감시식, ddev / Docker용
  경로 매핑, SSH 터널. [docs/xdebug.md](../xdebug.md) 참고.

### 패널 (오른쪽 서랍, 다중 선택)
- **Session** - 토큰, 캐시, 비용, 서브 에이전트, 모델, MCP 서버, 스킬.
- **Git** - staged / unstaged / untracked, ahead/behind가 있는 브랜치, diff가 있는
  로그, commit(amend), reset, stash, checkout, cherry-pick, fetch / pull / push,
  브랜치 그래프.
- **Explorer**, **Terminal**(엔진 PTY + 백그라운드 프로세스), **Agents**(서브
  에이전트 실시간 기록), **Changes**(diff와 되돌리기), **Preview**(Markdown),
  **Browser**, **Batch**, **Debug**.

### 에이전트와 검증
- 프리셋과 `*.md` 파일로 만든 사용자 에이전트(핫 리로드).
- 설정한 함대에 `fleet`으로 위임, 동시 실행 제한, 감독(`task_status` /
  `task_wait` / `task_cancel` / `task_report`), 막힌 서브 에이전트를 재시작하는 watchdog.
- `Status: PASS` / `FAIL` 게이트가 있는 자율 프런트엔드 검증; 빌드 및 테스트
  정책(`auto` / `ask` / `off`).
- 브라우저 도구(CDP를 통한 Chrome/Edge/Chromium), `browser_solve_captcha`,
  준비 상태를 기다리는 백그라운드 `bash`, 지속적인 `ssh` 세션, 예약된 프롬프트,
  OpenRouter 배치 작업.

### CLI 에이전트
- Claude Code, OpenAI Codex CLI, Grok Build, GitHub Copilot CLI를 프로바이더로 사용
  (`claude-cli/sonnet`, `codex-cli/<model>`, `copilot-cli/auto`).
- 설정 > Providers에서 감지 및 테스트; 관리형 프로필은 훅을 통해 Bebok의 권한을
  적용하고 Bebok 도구를 MCP 서버로 제공합니다.
- 기본은 읽기 전용이며 `bypassPermissions`는 절대 사용하지 않습니다.
  자세히: [docs/cli-agents.md](../cli-agents.md).

### 세션 공유와 협업
- ngrok 터널을 통한 QR 코드 초대 링크(만료 시간, 게스트 승인, 취소).
- 게스트는 브라우저나 Bebok(`bebok://join/...`)에서 따라봅니다.
- “Let guests collaborate”: 접속 상태, 파일 잠금, 호스트/게스트 채팅, 두 에이전트가
  같은 파일을 원할 때의 협상.
- 링크는 공개됩니다 - 비밀 정보가 담긴 세션은 공유하지 마세요.

### 프로젝트, 프로바이더, 보안 등
- 그룹이 있는 프로젝트 레지스트리, git worktree 세션.
- models.dev 카탈로그 기반 프로바이더 설정, GitHub Copilot 로그인, 백오프 재시도,
  세션별 비용.
- 접근 토큰, 경로 보호, 비밀 정보 가림, 권한 규칙.
- 로컬 코드 인덱스(tantivy), AST 검색, 의존성 그래프, 코드 맵.
- MCP 서버 모드: `bebok-server mcp --project <dir>`.
- 통계, Debug 보기, 스킬, 플러그인, 브라우저 확장, 자동 업데이트, 12개 언어 UI.

## 다른 도구와의 비교

Bebok은 Claude Code, Cursor, Aider, LiteLLM, Playwright MCP 등의 아이디어를 LLM 프레임워크 없이 Rust로 직접 구현해 하나로 묶었습니다. 전체 비교표와 Bebok에 없는 기능: [영어 README](../../README.md#how-bebok-compares).

## 스크린샷

![채팅: 한 줄 행과 그룹으로 접힌 도구 호출, 토큰·비용·서브 에이전트를 보여주는 세션 패널](../screenshots/chat-tool-groups.png)

![Agents 패널: 오케스트레이터 실행의 실시간 서브 에이전트와 모델, 소요 시간, 토큰](../screenshots/agents-panel.png)

![Explorer: git 작업 트리의 Changes 보기, git gutter 표시가 있는 편집기](../screenshots/explorer-changes.png)

![Git 패널: 채팅 옆의 작업 트리, commit, reset, 브랜치](../screenshots/git-panel.png)

![에이전트가 수정한 파일의 diff를 보여주는 Changes 패널](../screenshots/changes-diff.png)

![설정 > Providers: 내장 프로바이더, CLI 에이전트, 가려진 API 키](../screenshots/settings-providers.png)

![설정 > General: ngrok 터널을 통한 세션 공유와 게스트 협업](../screenshots/settings-sharing.png)

![채팅의 Share 대화상자: 초대 유효 기간, 게스트 승인, 초대와 게스트](../screenshots/share-dialog.png)

![Explorer 폴더의 오른쪽 클릭 메뉴](../screenshots/context-menu-explorer.png)

## 다운로드

릴리스 페이지: <https://github.com/henrykbrzoska/bebok/releases/latest>
(체크섬은 `SHA256SUMS.txt`). Windows x64, Linux x64(deb, AppImage, 포터블),
macOS(Apple silicon, Intel)용 설치 파일과 단독 `bebok-server`. 빌드는
**서명되지 않았습니다**: macOS에서는 오른쪽 클릭 > 열기, Windows에서는
“추가 정보” > “실행”. Android: 원격 클라이언트(프리뷰) `.apk`는 같은 릴리스에 첨부되어 있습니다.

## 빠른 시작 (소스에서)

요구 사항: Rust >= 1.88, Node.js 22(>= 20) + npm, 데스크톱 앱에는 Tauri 2 시스템
의존성([tauri.app](https://tauri.app/start/prerequisites/)).

```bash
npm run doctor                    # 도구와 의존성 확인
npm run full-build-dev -- --open  # 엔진 (debug) + ng serve, 브라우저가 이미 연결됨
npm run full-build-app            # 엔진 release + sidecar + 이 OS용 Tauri 패키지
```

## 라이선스

AGPL-3.0-or-later - [LICENSE](../../LICENSE) 참고.
