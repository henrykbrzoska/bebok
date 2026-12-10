# Bebok 1.17.2

[English](../../README.md) · [Polski](README.pl.md) · [Deutsch](README.de.md) ·
[Español](README.es.md) · [Français](README.fr.md) ·
[Italiano](README.it.md) · [Português](README.pt.md) ·
[Українська](README.uk.md) · [हिन्दी](README.hi.md) ·
[日本語](README.ja.md) · [한국어](README.ko.md) ·
**中文**

> 本译文包含简介、功能和快速开始。配置、提供商列表、环境变量和开发者说明请参阅
> [英文 README](../../README.md)。

Bebok 是一个本地优先、内置 IDE 的 AI 编程代理。用 Rust 编写的无界面引擎
（axum + tokio，HTTP + SSE + WebSocket）负责会话、工具、权限、子代理和配置；
轻量的 Angular 客户端负责展示。客户端可以作为桌面应用运行（Tauri 2，引擎以
sidecar 形式打包），也可以在浏览器中连接你自己启动的引擎。一切都在你的机器上
运行；网络流量只会发往你配置的 LLM 提供商（以及启用时共享会话的隧道）。

一个窗口里就有：

- **真正干活的代理** - `code` / `ask` / `plan` / `debug` / `orchestrator` 预设，
  带 watchdog 的并行子代理舰队，在真实浏览器中自主验证前端，后台开发服务器，
  SSH、MCP、技能和插件。
- **任意模型** - 13 个内置 HTTP 提供商（OpenAI、Anthropic、Z.ai、xAI、DeepSeek、
  Google、Mistral、Groq、Qwen、OpenRouter、OpenCode Zen、Ollama、GitHub Copilot），
  以及作为提供商的代理式 CLI：Claude Code、OpenAI Codex CLI、Grok Build 和
  GitHub Copilot CLI，全部通过 Bebok 自己的工具驱动。
- **围绕它的 IDE** - 带编辑器的 Explorer、模糊补全、git gutter、blame、
  Find in Files、PDF/Office 查看器和 Xdebug 调试器；完整的 Git 面板；由引擎管理的
  终端；带 diff 和还原的变更跟踪。
- **掌控在你手中** - 权限规则、工具安全级别、每次启动生成的令牌、路径防护，
  CLI 代理默认只读。
- **协同工作** - 通过链接或二维码共享会话；访客实时跟随、发送提示词、与你聊天，
  并获得带冲突协商的文件锁。

路线图：Android 应用（聊天 + 远程跟随）开发中 - 尚未发布。

## 截图

![聊天：工具调用折叠为单行和分组，会话面板显示令牌、费用和子代理](../screenshots/chat-tool-groups.png)

![Agents 面板：编排器运行中的实时子代理，含模型、耗时和令牌用量](../screenshots/agents-panel.png)

![Explorer：git 工作区的 Changes 视图，带 git gutter 标记的编辑器](../screenshots/explorer-changes.png)

![Git 面板：聊天旁的工作区、commit、reset 和分支](../screenshots/git-panel.png)

![Changes 面板显示代理修改的文件 diff](../screenshots/changes-diff.png)

![设置 > Providers：内置提供商、CLI 代理、已遮盖的 API 密钥](../screenshots/settings-providers.png)

![设置 > General：通过 ngrok 隧道共享会话以及与访客协作](../screenshots/settings-sharing.png)

![聊天中的 Share 对话框：邀请有效期、访客审批、邀请和访客](../screenshots/share-dialog.png)

![Explorer 中文件夹的右键菜单](../screenshots/context-menu-explorer.png)

## 功能

### 聊天
- 每次工具调用占一行；连续的纯工具回合合并为一组，并汇总 In/Out 用量。
- 每次工具调用的安全级别标记（`safe` / `caution` / `dangerous` /
  `uncategorized`）及图例。
- 上下文计量、“Compact context” 按钮，以及在 85 % 时自动压缩。
- 智能文件链接和行引用（`a.rs:23`、`Foo.cs(23,5)`、`a.py#L23` 等），可在 Preview
  或编辑器中打开。
- 代码块、命令、路径和消息上的复制按钮。
- `ask_user`：代理会提出选择题，而不是瞎猜。
- 附件：供视觉模型使用的图片、文本文件和文档（PDF、Word、Excel、PowerPoint、
  ODT、EPUB、RTF）。
- 每个会话的 thinking 级别，以及首次启动时的引导教程。

### Explorer（内置 IDE）
- 遵循 `.gitignore` 的文件树，Project / Changes 视图。
- 支持 Ctrl+S、跳转到定义和 Go to File 的编辑器。
- 带签名提示的模糊补全（`gtUsr` 可找到 `getUser`）。
- 按代码索引排序的 Find in Files，可限定在所选文件夹。
- Git gutter、文件历史和 blame 列。
- PDF 和 Office 文件以文本形式查看。
- **Xdebug**（PHP）：断点、单步执行、调用栈、变量、监视、ddev / Docker 路径映射
  以及 SSH 隧道。参见 [docs/xdebug.md](../xdebug.md)。

### 面板（右侧抽屉，可多选）
- **Session** - 令牌、缓存、费用、子代理、模型、MCP 服务器、技能。
- **Git** - staged / unstaged / untracked，带 ahead/behind 的分支，带 diff 的日志，
  commit（amend）、reset、stash、checkout、cherry-pick、fetch / pull / push、分支图。
- **Explorer**、**Terminal**（引擎 PTY + 后台进程）、**Agents**（子代理实时记录）、
  **Changes**（diff 和还原）、**Preview**（Markdown）、**Browser**、**Batch**、**Debug**。

### 代理与验证
- 预设以及 `*.md` 文件定义的自定义代理（热重载）。
- 通过 `fleet` 委派给配置好的舰队，带并发上限、监督（`task_status` /
  `task_wait` / `task_cancel` / `task_report`）以及重启卡住子代理的 watchdog。
- 带 `Status: PASS` / `FAIL` 门禁的自主前端验证；构建与测试策略
  （`auto` / `ask` / `off`）。
- 浏览器工具（通过 CDP 驱动 Chrome/Edge/Chromium）、`browser_solve_captcha`、
  可等待就绪的后台 `bash`、持久 `ssh` 会话、定时提示词、OpenRouter 批处理任务。

### CLI 代理
- 将 Claude Code、OpenAI Codex CLI、Grok Build 和 GitHub Copilot CLI 作为提供商
  （`claude-cli/sonnet`、`codex-cli/<model>`、`copilot-cli/auto`）。
- 在 设置 > Providers 中检测和测试；托管配置通过钩子执行 Bebok 的权限，并将
  Bebok 的工具作为 MCP 服务器提供。
- 默认只读；从不使用 `bypassPermissions`。
  详情：[docs/cli-agents.md](../cli-agents.md)。

### 会话共享与协作
- 通过 ngrok 隧道发布带二维码的邀请链接（有效期、访客审批、随时撤销）。
- 访客在浏览器或 Bebok 中（`bebok://join/...`）跟随。
- “Let guests collaborate”：在线状态、文件锁、主持人/访客聊天，以及两个代理
  争用同一文件时的协商。
- 链接是公开的 - 不要共享包含机密的会话。

### 项目、提供商、安全及其他
- 带分组的项目注册表，git worktree 会话。
- 基于 models.dev 目录的提供商设置、GitHub Copilot 登录、带退避的重试、
  按会话统计费用。
- 访问令牌、路径防护、机密脱敏、权限规则。
- 本地代码索引（tantivy）、AST 搜索、依赖图、代码地图。
- MCP 服务器模式：`bebok-server mcp --project <dir>`。
- 统计、Debug 视图、技能、插件、浏览器扩展、自动更新、12 种语言界面。

## 下载（1.17.2）

发布页面：<https://github.com/henrykbrzoska/bebok/releases/tag/1.17.2>
（校验和见 `SHA256SUMS.txt`）。提供 Windows x64、Linux x64（deb、AppImage、
便携版）和 macOS（Apple silicon、Intel）安装包，以及独立的 `bebok-server`。
构建**未签名**：macOS 上右键 > 打开；Windows 上“更多信息” > “仍要运行”。

## 快速开始（从源码）

前置要求：Rust >= 1.88、Node.js 22（>= 20）+ npm，桌面应用还需要 Tauri 2 的
系统依赖（[tauri.app](https://tauri.app/start/prerequisites/)）。

```bash
npm run doctor                    # 检查工具和依赖
npm run full-build-dev -- --open  # 引擎 (debug) + ng serve，浏览器已自动连接
npm run full-build-app            # 引擎 release + sidecar + 当前系统的 Tauri 安装包
```

## 许可证

AGPL-3.0-or-later - 参见 [LICENSE](../../LICENSE)。
