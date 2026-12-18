# Bebok

[English](../../README.md) · [Polski](README.pl.md) · [Deutsch](README.de.md) ·
[Español](README.es.md) · [Français](README.fr.md) ·
[Italiano](README.it.md) · [Português](README.pt.md) ·
[Українська](README.uk.md) · [हिन्दी](README.hi.md) ·
[日本語](README.ja.md) · [한국어](README.ko.md) ·
**中文**

> 本译文包含简介、功能和快速开始。配置、提供商列表、环境变量和开发者说明请参阅
> [英文 README](../../README.md)。

Bebok 是一个内置 IDE 的本地优先 AI 编程代理：一个 Rust 引擎在你的机器上运行代理、工具、权限和子代理，只与你配置的 LLM 提供商通信。

## 功能一览

| 功能 | 作用 |
|---|---|
| 代理与预设 | 模型自行选择工具；`code` / `ask` / `plan` / `debug` / `orchestrator` 预设以及自定义代理。 |
| 多代理 | 编排器把任务委派给子代理 fleet，带并发上限和 watchdog。 |
| 可调的自主程度 | 从只读、allow / ask / deny 规则到完全 YOLO。 |
| 对话框提问 | 请求不明确时，代理不会猜测，而是在弹窗中提出最多 4 个选择题（CLI 代理同样适用）；回答保留在对话记录中。 |
| 任意模型 | 12 个内置提供商、models.dev 目录、成本统计。 |
| CLI 代理 | Claude Code、Codex、Copilot CLI、Grok 和 WorkBuddy 作为提供商，由 Bebok 钩子管控。 |
| 浏览器 | 通过 CDP 驱动 Chromium，把验证码交给你处理，借助扩展操控你自己的浏览器。 |
| 代码理解 | 全文代码索引、AST 查询、依赖关系图。 |
| 文档 | 以文本方式读取 PDF、Office、ODT、RTF 和 EPUB。 |
| MCP 与 SSH | 使用 MCP 服务器，自身也可作为 MCP 服务器；持久 SSH 会话。 |
| IDE | Explorer、Git 面板、终端、Xdebug、变更跟踪与撤销。 |
| 共享 | 链接或二维码，访客实时跟随，文件锁。 |
| 定时任务与 batch | 周期性提示词；通过 OpenRouter Batch API 运行更便宜的任务。 |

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

## 与其他工具的比较

Bebok 汇集了 Claude Code、Cursor、Aider、LiteLLM、Playwright MCP 等工具的理念，用 Rust 原生实现，不依赖 LLM 框架。完整对照表以及 Bebok 不具备的功能：[英文 README](../../README.md#how-bebok-compares)。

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

## 下载

发布页面：<https://github.com/henrykbrzoska/bebok/releases/latest>
（校验和见 `SHA256SUMS.txt`）。提供 Windows x64、Linux x64（deb、AppImage、
便携版）和 macOS（Apple silicon、Intel）安装包，以及独立的 `bebok-server`。
构建**未签名**：macOS 上右键 > 打开；Windows 上“更多信息” > “仍要运行”。 Android：远程客户端（预览版）的 `.apk` 附在同一发布中。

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
