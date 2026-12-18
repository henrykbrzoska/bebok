# Bebok 1.17.2

**English** · [Polski](docs/readme/README.pl.md) · [Deutsch](docs/readme/README.de.md) ·
[Español](docs/readme/README.es.md) · [Français](docs/readme/README.fr.md) ·
[Italiano](docs/readme/README.it.md) · [Português](docs/readme/README.pt.md) ·
[Українська](docs/readme/README.uk.md) · [हिन्दी](docs/readme/README.hi.md) ·
[日本語](docs/readme/README.ja.md) · [한국어](docs/readme/README.ko.md) ·
[中文](docs/readme/README.zh.md)

Bebok is a local-first AI coding agent that puts in one engine what usually
takes several tools: Claude Code-style permissions, hooks, skills and
sub-agents; Cursor-style checkpoints and a code index; an Aider-style repo
map; LiteLLM-style routing across many providers; Playwright MCP-style browser
control; and a lightweight IDE around it. It can also serve its own tools as
an MCP server and supervise other CLI agents (Claude Code, Codex, Copilot,
Grok, WorkBuddy). Everything runs on your machine; the only network traffic is
to the LLM providers you configure (and, when you turn it on, the tunnel for a
shared session).

## Bebok vs. tools you know

These are Bebok's own implementations of the same ideas; no code is taken
from the tools named here.

### Coding agents (Claude Code, Cursor, Aider, OpenCode)

| Idea | In Bebok |
|---|---|
| `CLAUDE.md` / `AGENTS.md` and skills | `bebok-skills` discovers `AGENTS.md` and skills, toggles them, assembles the prompt |
| allow / ask / deny permission rules, YOLO mode | `permission/`: globset rules over `tool(arg)`, order YOLO → agent → project → global; plus `safe` / `caution` / `dangerous` tool safety levels |
| pre / post / stop hooks | `bebok-server cli-hook pre\|post\|stop` - the permission path for CLI agents; `pre` is fail-closed |
| Sub-agents, plan / ask modes | `code` / `ask` / `plan` / `debug` / `orchestrator` presets, hot-reloaded file agents, `fleet` + `task_*` |
| `AskUserQuestion` | `ask_user` (up to 4 questions, 2-4 options each) |
| `/compact`, fork and rewind | compact, fork, truncate and export of sessions |
| Background commands with logs | `bash` with `background: true`: logs in `.bebok/run/<id>.log`, process-tree kill, readiness via `ready_port` / `ready_text` |
| Checkpoints and revert (Cursor, Windsurf) | change tracking: snapshot on first write, per-session diff and revert |
| Repo map (Aider) | `code_map` (directory descriptions) and `code_graph` (import graph: depends / dependents / impact) |
| Codebase indexing (Cursor) | `bebok-index` on tantivy (full-text, no embeddings) |
| Git worktrees for parallel work | worktrees in `.bebok/worktrees/<branch>` |
| Server API with SSE (OpenCode) | one `GET /event` stream; the `opencode` provider speaks OpenAI Responses |
| MCP server mode (Serena, Desktop Commander) | `bebok-server mcp [--read-only] [--exclude]` exposes Bebok's tools to other MCP clients |

### Code search (Sourcegraph, ctags, ripgrep)

- `code_ast` - embedded tree-sitter structural queries (Rust, TS, JS, PHP,
  Python), between ctags and ast-grep.
- Native coreutils as tools (`grep`, `find`, `tree`, `head` / `tail`, `wc`,
  `sort`, `uniq`, `diff`, `du`, `sha256sum`, `which`, ...) that behave the same
  on Windows, where `bash` is `cmd /C`.

### Model routing (LiteLLM, OpenRouter)

- 12 built-in providers merged by name with your config, a vendored models.dev
  catalog, cost tracking, shared error classification and retry with backoff
  and `retry-after`.
- GitHub Copilot login through the device flow, as in VS Code.
- Agentic CLIs as "models" (Claude Code, Codex, Copilot, Grok, WorkBuddy):
  Bebok supervises other agents through its own permission hooks.
- OpenRouter Batch API for cheaper asynchronous jobs.

### Multi-agent (CrewAI, AutoGen)

- An orchestrator with a `fleet` roster, a concurrency limit per session and a
  watchdog that restarts looping sub-agents and hands the work back after
  `max_restarts`.

### Browser automation (Playwright MCP, browser-use, Claude in Chrome)

- One Chromium per session driven over CDP, with a live view of the page.
- `browser_solve_captcha` switches to a visible window and hands control to
  you until the challenge clears.
- Remote browser through the Bebok Companion extension (Chrome MV3 + Firefox):
  the agent drives your real browser with your logged-in accounts.

### IDE pieces (VS Code, tmux, Remote-SSH, Live Share)

- Engine-owned terminals over WebSocket that replay scrollback on reconnect,
  single-use tickets, env scrubbed of secrets.
- Explorer, Find in Files ranked by the index, command palette, diff views.
- SSH with a persistent `ssh -T` connection and password prompts in the GUI.
- Session sharing with guest policies and per-project file locks (off by
  default).

### Infrastructure

- Cron-style scheduler (`/schedules`, 30 s tick).
- pm2-style background processes with logs and tree kill.
- A plugin system like VS Code extensions: binaries speaking JSON lines over
  stdio, installed from a registry with sha256 checks and zip-slip guards;
  `bebok-jev` can auto-decide permission prompts.
- Desktop auto-update that stops the engine before the installer runs.
- Full-text search over chat history (SQLite FTS).

## Bebok vs. LangChain

Bebok uses no LLM framework (no LangChain, rig, async-openai or genai); the
equivalent layers are written by hand in Rust.

| LangChain | In Bebok |
|---|---|
| ChatModel | `Provider` trait in `bebok-llm` (one `stream()` → typed `StreamEvent`s), protocol adapters for OpenAI Chat / Responses and Anthropic Messages |
| Streaming callbacks | `StreamEvent` → `EventBus` → SSE `GET /event` |
| AgentExecutor (ReAct loop) | `bebok-core/src/agent/`: streaming, tool execution with output caps, context pruning to `context_budget` |
| Tools | `bebok-tools` plus MCP servers bridged by `bebok-mcp` |
| Prompt templates | agent presets, file agents and injected prompt sections |
| Memory | full history in SQLite (`bebok.db`), fork / compact / truncate |
| LangGraph (multi-agent) | orchestrator, `fleet` / `task_*`, slot gate, watchdog |
| Retry | shared error kinds, 3 attempts with backoff and `retry-after` |
| Retriever | tantivy code index, optional `code_graph_*` and `code_ast` |

**Not in Bebok (by design):** embeddings, vector stores and chunking (no RAG
layer); structured output (`response_format` / output parsers - structured
data comes only through tool calls); LCEL / Runnable chains; general
LangGraph-style state graphs with checkpoints on any node; an LLM response
cache (only provider-side prompt caching); evals and datasets; a prompt hub or
few-shot example selectors; an integration catalog (MCP and plugins fill that
role).

**Only basic:** tracing is an in-memory buffer of recent LLM calls shown in
the `/debug` view (no persistent spans, no OpenTelemetry export); document
loading is text extraction as an agent tool, not a RAG loader; memory is not
shared across sessions; fallbacks retry the same model, with no automatic
switch to another model or provider.

What you get in one window:

- **An agent that does the work** - `code` / `ask` / `plan` / `debug` /
  `orchestrator` presets, a fleet of parallel sub-agents with a watchdog,
  autonomous frontend verification in a real browser, background dev servers,
  SSH, MCP, skills and plugins.
- **Any model** - 12 built-in HTTP providers (OpenAI, Anthropic, xAI,
  DeepSeek, Google, Mistral, Groq, Qwen, OpenRouter, OpenCode Zen, Ollama,
  GitHub Copilot) plus agentic CLIs as providers: Claude Code, OpenAI Codex
  CLI, Grok Build, GitHub Copilot CLI and WorkBuddy Code, all driven through
  Bebok's own tools.
- **An IDE around it** - Explorer with editor, fuzzy autocomplete, git gutter,
  blame, Find in Files, PDF/Office viewer and an Xdebug debugger; a full Git
  panel; engine-owned terminals; change tracking with diff and revert.
- **You stay in control** - permission rules, tool safety levels, a per-launch
  capability token, path guards, read-only CLI agents by default.
- **Work together** - share a session through a link or QR code; guests
  follow live, send prompts, chat with you and get file locks with conflict
  negotiation.

Roadmap: Android app (chat + remote follow) in progress - Capacitor shell +
`EngineLauncher` plugin exist in `client/android/` but no binaries are bundled
yet and nothing is released.

## Screenshots

![Chat: tool calls collapsed into one-line rows and groups, session panel with tokens, cost and sub-agents](docs/screenshots/chat-tool-groups.png)

![Agents panel: live sub-agents of an orchestrator run with model, duration and token usage](docs/screenshots/agents-panel.png)

![Explorer: Changes view of the git working tree, editor with git gutter markers](docs/screenshots/explorer-changes.png)

![Git panel: working tree, commit, reset and branches next to the chat](docs/screenshots/git-panel.png)

![Changes panel with a unified diff of a file modified by the agent](docs/screenshots/changes-diff.png)

![Settings > Providers: built-in providers, CLI agents, masked API key](docs/screenshots/settings-providers.png)

![Settings > General: session sharing through an ngrok tunnel and guest collaboration](docs/screenshots/settings-sharing.png)

![Share dialog in a chat: invite lifetime, guest approval, invites and guests](docs/screenshots/share-dialog.png)

![Right-click context menu on an Explorer folder](docs/screenshots/context-menu-explorer.png)

## Features

### Chat
- Every tool call collapses into a one-line row; consecutive tool-only turns merge
  into one group with summed In/Out usage (group -> call -> arguments/output expand).
- Safety-level dots on each tool call (`safe` / `caution` / `dangerous` /
  `uncategorized`) with a legend.
- Context meter (tokens sent vs. the model window from the catalog), "Compact
  context" button, automatic compaction at 85 % with a server-side marker.
- Smart file links: paths the agent mentions are resolved against the project
  (a path relative to the wrong folder still finds the real file, a mention that
  matches nothing is not clickable, several matches open the best one). Line
  references in every common form (`a.rs:23`, `a.rs:23:5`, `Foo.cs(23,5)`,
  `a.py#L23`, `File "a.py", line 23`, `a.php on line 9`, ...) open the file in
  Preview scrolled to the line; Ctrl/Cmd+click opens it in the Explorer editor.
- Copy buttons on code blocks, shell commands, routes, env vars, package
  names, path chips, the last tool call and your own messages (the `$` / `>`
  prompt glyph is never copied).
- Typed inline chips for paths, commands and identifiers; `.md` links open the
  Preview panel; bare URLs are clickable.
- Syntax highlighting (highlight.js, lazy per language) shared by chat, Preview,
  Explorer and the diff view; model text is HTML-escaped.
- `ask_user`: the agent asks multiple-choice questions in a popup instead of
  guessing; answered questions stay where they were asked.
- Long transcripts render the last 60 messages with "Load earlier messages".
- Attachments: images (png/jpeg/webp/gif, 5 per prompt, 5 MiB each) for vision
  models, UTF-8 text files and documents (PDF, Word, Excel, PowerPoint, ODT,
  EPUB, RTF - sent as extracted text).
- Thinking effort per session (`off` / `low` / `medium` / `high` / `max`).
- Right-click a session in the sidebar to copy its title, id or directory, open
  it in the Explorer or reveal the folder in the system file manager.
- A guided tour on first launch (project picker, sessions, command palette,
  panels, then provider, CLI agents, agent models and fleet in Settings);
  replay it with the `?` button or "Show the tutorial" in Ctrl/Cmd+K.

### Explorer (built-in IDE)
- Gitignore-aware lazy tree with Project / Changes views: Changes lists the
  files modified in the git working tree, with a jump-to-tree button.
- Editor served by the engine: dirty state + Ctrl+S, go to definition,
  Go to File (Ctrl/Cmd+Shift+N, accepts `file:line`), editor context menu.
- Fuzzy autocomplete (`gtUsr` finds `getUser`) with kind icons, signature
  panel and member completion after `.` / `->` / `::`, limited to the open
  file's language; the project is indexed in the background so suggestions
  appear right away.
- Find in Files ranked by the code index, optionally scoped to the folders you
  select (Ctrl/Cmd+click, Shift+click, then Ctrl/Cmd+Shift+F or "Find in Path").
- Git gutter (per-line uncommitted-change markers, click for HEAD-vs-working
  diff with fragment restore), per-file history (`git log --follow` + diff,
  compare with working) and blame column, including repos nested under the
  project root.
- PDF, Word, Excel, PowerPoint, ODT, EPUB and RTF files open as read-only text,
  page by page (scans without a text layer say so).
- **Xdebug** (PHP): Listen, click a line number for a breakpoint (conditions,
  enable/disable), step with F9 / F8 / F7 / Shift+F8; Debug window with call
  stack, expandable variables, watches, Evaluate and script output; path
  mappings for ddev / Docker and an SSH tunnel for remote servers. Agents debug
  alongside you through `xdebug_*` tools. See [docs/xdebug.md](docs/xdebug.md).

### Panels (right drawer, multi-select)
- **Session** - tokens, cache hit rate, cost, sub-agents, models used, active
  MCP servers and skills, YOLO toggle.
- **Git** - working tree grouped into staged / unstaged / untracked, local
  branches with upstream + ahead/behind, commit log with unified-diff overlay,
  stage / unstage, commit (amend), reset, stash, checkout, branch create /
  rename / delete, cherry-pick, remotes (fetch / pull / push), config get /
  set, clone, tool detection (`git` / `gh` / `glab`) and a guarded `gh` /
  `glab` forge runner, hand-rolled branch graph, live refresh on every change.
- **Explorer** - the project tree inside the chat drawer.
- **Terminal** - engine-owned PTYs (xterm.js, 1 MiB scrollback, survive GUI
  restarts) plus **Processes**: background `bash` jobs with log tailing and kill.
- **Agents** - live sub-agent list with a read-only streaming transcript overlay.
- **Changes** - files modified by tools, unified/split diff against git HEAD or a
  first-write snapshot, "Open in Explorer", confirmed revert (sub-agent sessions included).
- **Preview** - Markdown renderer with file picker, pin, line highlight and
  modified-on-disk notice.
- **Browser** - latest screenshot and URL from the browser tools, "Open in window".
- **Batch** - OpenRouter `:batch` jobs: progress, per-item results, cancel.
- **Debug** - the Xdebug window next to the chat.

### Agents & verification
- Presets `code`, `ask`, `plan`, `debug`, `orchestrator` plus your own
  `<config dir>/bebok/agent/*.md` and `<project>/.bebok/agent/*.md` (hot reload).
- Delegation with supervision: sub-agents spawn only via `fleet` from the
  configured fleet roster (LLM-backed generation via "Generate fleet" in
  Settings > Agents), capped by `delegation.max_concurrent`; a sub-agent never
  runs on a model outside the roster. Supervised with `task_status`,
  `task_wait`, `task_cancel`, `task_report` (read what an aborted child did and
  build the re-task on it); token-free progress rows in the parent transcript;
  the watchdog restarts looping/wandering children (`delegation.max_restarts`,
  `delegation.watchdog_secs`).
- Default model, per-agent models, fleet and delegation are global settings
  shared by every project.
- Autonomous frontend verification (`verify.frontend`): the sub-agent starts every
  dependency on its own non-default port, waits for readiness, screenshots the
  loaded page, checks the API, fixes and re-verifies, and must report
  `Status: PASS` / `PASS WITH NOTES` / `FAIL` - the parent treats it as a gate.
  Build & test policy (`verify.buildTest` = `auto` / `ask` / `off`).
- `browser_open` / `screenshot` / `click` / `type` / `get_text` / `eval` /
  `console` / `wait` / `find` drive an installed Chrome, Edge or Chromium through
  CDP (`chromiumoxide`). Display modes: `headed` (default), `viewer` (a second
  window with a live frame stream), `drawer`. Screenshots reach the model as
  images. `browser_solve_captcha` hands an anti-bot page to you in a visible
  window and continues once it is solved.
- `bash` supports `background: true` with readiness waits (`ready_port` /
  `ready_text` / `ready_timeout`) and `bash_kill`.
- `ssh`: persistent remote shells (`cd` and env survive between calls),
  password prompts answered in the GUI.
- **Schedules** - recurring prompts (interval / daily / weekly per project,
  agent preset, toggle, run-now, history).
- OpenRouter batch models (`:batch` suffix): async Batch API, submitted from
  chat or `POST /session/{id}/batch`, tracked in the Batch panel.

### CLI agents
- Any agentic CLI can be a provider: pick a `kind: "cli"` entry
  named `<backend>-cli` (`claude-cli/sonnet`, `codex-cli/<model>`, `copilot-cli/auto`)
  and the turn - or a delegated sub-agent - is driven by that CLI instead of an
  HTTP API. Backends: Claude Code, OpenAI Codex CLI, Grok Build, GitHub Copilot
  CLI, WorkBuddy Code.
- Settings > Providers detects installed CLI agents (binary path, version,
  one-click "Add as provider"); "Test" runs the CLI and checks every
  requirement for Bebok's tools (flags or version, and that `bebok-server mcp`
  answers the MCP handshake). Nothing is written to the CLI's own configuration.
- Managed profiles (`bebok` / `isolated`) enforce Bebok's permission engine
  through CLI hooks and mount Bebok's own tools (`code_index_*`, `code_ast`,
  `read_file`, `edit_file`, `bash`, `browser_*`, `ssh`, `fetch`, ...) as the
  `bebok` MCP server (`extra.bebok_tools`, default on). The CLI's built-in file
  and shell tools are switched off, so it reads, searches, edits and runs
  commands only through Bebok (code index first). In `user` profile only the
  CLI's own flags apply.
- Reads only by default: without `allow_write` Claude Code gets
  `--permission-mode plan` *and* an explicit `--disallowedTools Edit Write Bash`;
  Codex runs read-only and with writes allowed may edit only inside the project.
  `bypassPermissions` is never emitted.
- Streaming is preserved (text, reasoning, parallel tool calls), the turn is
  aborted by killing the whole process tree (also on Windows, where npm wraps
  the CLI as `claude.cmd`), and token/cost usage is reported per turn.
- Caveat, shown next to the setting: in `user` profile a CLI's tools do **not**
  go through Bebok's permission rules, and files it edits do not appear in the
  Changes panel.
- Adding another CLI is one file in `bebok-cli-agents/src/backends/` - see
  [docs/cli-agents.md](docs/cli-agents.md).

### Session sharing & collaboration
- Share a session from its menu: an invite link plus QR code (15 minutes up to
  no expiry, optional approval per guest, revoke any time), published through
  an ngrok tunnel (authtoken in Settings > General or `NGROK_AUTHTOKEN`).
- Guests follow the transcript live in the browser page or join from inside
  Bebok (paste the link or open a `bebok://join/...` deep link, which launches
  the desktop app) and, as collaborators, send prompts.
- "Let guests collaborate" (off by default) adds a "Working together" panel:
  who is present and working, which files are locked, and a host/guest chat
  whose messages can go into the model's context. Files being edited are locked
  automatically; when two agents want the same file the other side is asked to
  hand it over, apply the change, wait or reject.
- The link is public - do not share a session that holds secrets.

### Projects & git
- Project registry with groups and a grouped, collapsible switcher.
- Git awareness per project (branch, remote, GitHub, dirty count).
- Worktree sessions: "Run in a git worktree" creates a branch under
  `<project>/.bebok/worktrees/` (gitignored by the engine); branch badge in the
  sidebar; worktree removal offered when the session is deleted.

### Providers & models
- Catalog-driven provider settings ("Test connection", model list, per-provider
  env var hint), vendored [models.dev](https://models.dev) snapshot for context
  windows, pricing and cheaper-sibling mapping. Providers (and the top-level
  `api_key`) live only in the global config and are shared by all projects.
- GitHub Copilot: "Log in with GitHub" (device flow, or web OAuth with your own
  OAuth App) instead of an API key; needs an active Copilot subscription.
- Streaming with retry/backoff and vendor-neutral error mapping (rate limits,
  `retry_after`), prompt-cache accounting, cost per session.
- Reasoning effort mapped per provider (`reasoning_effort` for OpenAI-compatible,
  `budget_tokens` for Anthropic).
- Searchable model picker (filterable combobox, grouped by provider).

### Security
- Per-launch capability token: the engine prints `BEBOK_READY http://127.0.0.1:<port>/?token=...`;
  every request needs `Authorization: Bearer` or `?token=`; a rejected token shows a
  reconnect prompt in the client.
- Path guards confine file tools and the Explorer to the project root; the engine
  binds `127.0.0.1` and restricts CORS to known origins.
- Secrets are redacted in `GET /config` and the diagnostic log; the `token=` query
  is scrubbed from access logs; PTY environments are scrubbed of keys and tokens.
- Explicit tool safety categories (`GET /tools/safety`, overridable per tool in
  config) and permission rules (`globset` patterns over `tool(args)`, verdicts
  `allow` / `deny` / `ask`, global + project layers, "Always allow this tool").
- `browser_*` tools default to Ask even when read-only; MCP tools join the same
  gate as `mcp__<server>__<tool>`.

### Also
- Code navigation: built-in local full-text code index (tantivy, incremental,
  auto-refresh after writes, `code_index_status` / `code_index_search`, on by
  default, also in MCP mode), AST-aware structural search (`code_ast`, opt-in
  via `ast_search.enabled`), module dependency graph (`code_graph_*`, opt-in via
  `code_graph.enabled`), pre-computed code map (`code_map.*`, opt-in).
- MCP server mode: `bebok-server mcp --project <dir>` serves Bebok's tools to
  any MCP client (`claude mcp add bebok -- <path>/bebok-server mcp --project <dir>`);
  `npm run package:mcp` builds a ready-to-install archive.
- **Stats**: per-project / per-model / per-day usage and cost with sortable
  tables (Settings > General).
- **Debug** view (`BEBOK_DIAGNOSTIC=1`): redacted LLM + HTTP trace, copy the
  request and response JSON of a call.
- Skills: bundled layer (`skills/<name>/SKILL.md`) overridable per-user and
  per-project; ships with `remote-browser-extension`. Off by default - turn a
  skill on in Settings > Skills (or `"skills": { "<name>": true }`), otherwise
  its text never reaches the system prompt.
- Dynamic plugins: external plugin binaries as subprocesses (JSON-lines over
  stdio), install/toggle/update from Settings > General.
- Companion browser extension (`client/chrome-extension`, MV3, unpacked in
  Chrome/Edge/Brave; `npm run extension:firefox` builds the Firefox copy into
  `dist/firefox-extension`): ask the local engine about the page you read,
  plus remote piloting of your own tabs by the `browser_*` tools - see
  [docs/chrome-extension-remote-browser.md](docs/chrome-extension-remote-browser.md).
- Sampling parameters (`temperature`, `top_p`, `frequency_penalty`,
  `presence_penalty`, `seed`, `top_k`) via `sampling` / `sampling.<agent>`.
- Auto-update: desktop shell checks on start + every 6 h, non-modal banner
  with progress, Updates screen (`/updates`); `GET /version`.
- Built-in cross-platform tools: `read_file`, `write_file`, `edit_file`,
  `append_file`, `sed`, `fetch`, `bash` and native ports of `pwd`, `list_dir`,
  `tree`, `stat`, `du`, `head`, `tail`, `wc`, `sort`, `uniq`, `diff`, `which`,
  `glob`, `grep`, `find`, `mkdir`, `touch`, `cp`, `mv`, `rm`, `chmod`, `ln`,
  `gzip`, `realpath`, `basename`, `dirname`, `sha256sum`, `base64`.
- Right-click context menus (chat, sidebar, Explorer, terminal, debug log,
  settings): one DOM overlay shared by the web and Tauri builds.
- UI in 12 languages (English, Polish, German, Spanish, French, Italian,
  Portuguese, Ukrainian, Hindi, Japanese, Korean, Chinese); this README is
  translated in [docs/readme/](docs/readme/).

## Supported providers

Built into `bebok-llm` (`engine/crates/bebok-llm/src/spec.rs`); the model prefix
selects the provider (`openai/gpt-4.1`, `anthropic/claude-sonnet-4-5`, ...).
A fresh install lists only `openrouter` and `opencode` (default model
`opencode/mimo-v2.6-flash-free`); the other built-ins below are templates you
add in Settings > Providers > Add provider.
The API key comes from the provider entry in config, else `<NAME>_API_KEY`
(e.g. `OPENAI_API_KEY`, `OPENROUTER_API_KEY`), else the top-level `api_key` fallback.

| Name | Kind | Default endpoint |
|---|---|---|
| `openai` | openai | `https://api.openai.com/v1` |
| `anthropic` | anthropic | `https://api.anthropic.com/v1` |
| `xai` | openai | `https://api.x.ai/v1` |
| `deepseek` | openai | `https://api.deepseek.com/v1` |
| `google` | openai | `https://generativelanguage.googleapis.com/v1beta/openai` |
| `mistralai` | openai | `https://api.mistral.ai/v1` |
| `groq` | openai | `https://api.groq.com/openai/v1` |
| `qwen` | openai | `https://dashscope-intl.aliyuncs.com/compatible-mode/v1` |
| `openrouter` | openai | `https://openrouter.ai/api/v1` |
| `opencode` | openai | `https://opencode.ai/inference/v1` (`OPENCODE_API_KEY`; `muse-spark`/`gpt`/`grok` families route to `/responses`) |
| `ollama` | openai | `http://localhost:11434/v1` (no key) |
| `copilot` | openai | `https://api.githubcopilot.com` (no key - "Log in with GitHub", Copilot subscription) |
| *your CLI* | cli | none — runs the binary in the project root (see below) |

Any other OpenAI-compatible or Anthropic-compatible server can be added as a
custom provider (name, kind, endpoint, key) in Settings > Providers.

A CLI provider needs no endpoint and no key — the CLI authenticates itself:

```jsonc
{
  "providers": [
    {
      "name": "claude-cli",
      "kind": "cli",
      "models": ["opus", "sonnet", "haiku"],
      "extra": { "backend": "claude", "mode": "agent", "allow_write": false }
    }
  ],
  "model": "claude-cli/sonnet"
}
```

`extra.backend` picks the backend (`claude`, `codex`, `grok`, `copilot`), `allow_write` (default `false`)
is the only switch that lets the CLI modify files, and `timeout_secs` (default
`900`) bounds a turn. See [docs/cli-agents.md](docs/cli-agents.md).

## Downloads (1.17.2)

Release page: <https://github.com/henrykbrzoska/bebok/releases/tag/1.17.2>
(all assets built by the release workflow; checksums in `SHA256SUMS.txt`).

| OS | Desktop app | Headless engine |
|---|---|---|
| Windows x64 | `bebok_1.17.2_x64-setup.exe` (NSIS), `bebok_1.17.2_x64_en-US.msi`, `bebok-1.17.2-windows-x64-portable.zip` | `bebok-server-1.17.2-windows-x64.exe` |
| Linux x64 | `bebok_1.17.2_amd64.deb`, `bebok_1.17.2_amd64.AppImage`, `bebok-1.17.2-linux-x64-portable.tar.gz` | `bebok-server-1.17.2-linux-x64` |
| macOS Apple silicon | `bebok_1.17.2_aarch64.dmg`, `bebok_1.17.2_aarch64.app.tar.gz` | `bebok-server-1.17.2-macos-arm64` |
| macOS Intel | `bebok_1.17.2_x64.dmg`, `bebok_1.17.2_x64.app.tar.gz` | `bebok-server-1.17.2-macos-x64` |

The builds are **unsigned**. macOS: Gatekeeper blocks the first launch -
right-click > Open, or `xattr -dr com.apple.quarantine /Applications/bebok.app`.
Windows: SmartScreen shows "Windows protected your PC" - More info > Run anyway.
Linux: the AppImage and the portable build need WebKitGTK 4.1 on the host.
Portable archives contain `bebok-desktop` and `bebok-server` side by side; keep
them together (the shell resolves the sidecar next to its own executable). The
standalone `bebok-server` binary is for browser mode / a remote engine.

## Quick start (from source)

Prerequisites: Rust >= 1.88 (edition 2024), Node.js 22 (>= 20 works) + npm,
and for the desktop shell the Tauri 2 system dependencies for your OS
(WebView2 + MSVC build tools on Windows, `webkit2gtk-4.1` / `libsoup-3.0` /
`gtk+-3.0` / `librsvg-2.0` on Linux, Xcode command line tools on macOS - see
[tauri.app](https://tauri.app/start/prerequisites/)). Browser mode needs no Tauri deps.

```bash
npm run doctor                    # rustc/cargo, node/npm, tauri cli, OS-level Tauri deps
npm run full-build-dev -- --open  # engine (debug) + ng serve, browser opens already connected
npm run full-build-app            # engine release + sidecar + Tauri bundles for this OS + SHA256
```

Run these from the repo root (`dev.cmd` / `./dev.sh` are shortcuts for
`full-build-dev`; `dev.cmd tauri` / `./dev.sh tauri` run the desktop shell via
`tauri dev` instead). `full-build-dev` builds `bebok-server`, starts it on
`:8787`, waits for the `BEBOK_READY http://127.0.0.1:8787/?token=...` line on
its stdout, starts `ng serve` on `:4200` and prints
`http://localhost:4200/?engine=<url-encoded BEBOK_READY url>`. The client adopts
the `?engine=` parameter once on first load (engine URL + token, stored like a
manual Connect), strips it from the address bar and then talks to the engine with
`Authorization: Bearer`. Ctrl+C stops both processes.

Flags: `--port`, `--client-port`, `--no-auth` (`BEBOK_NO_AUTH=1`),
`--diagnostic` (`BEBOK_DIAGNOSTIC=1`), `--open`, `--tauri`; `full-build-app`
takes `--bundles nsis,msi|deb,appimage|dmg`, `--skip-engine`, `--skip-tauri`.
`npm run engine` / `npm run client` run one half only. `node scripts/bebok.mjs --help`
lists everything.

Manual equivalent:

```bash
cd engine && cargo run                          # engine on http://127.0.0.1:8787, prints BEBOK_READY
cd client && npm install && npm start           # http://localhost:4200, paste the BEBOK_READY URL
cd engine && cargo build --release && cd ../client && npm run sidecar:copy && npm run tauri:build
```

Engine flags: `--host IP`, `--port PORT` (`0` = random, used by the desktop
shell), `--addr IP:PORT`; explicit flags beat `BEBOK_ADDR`. Logs go to stderr;
stdout is reserved for the `BEBOK_READY` handshake.

## Configuration

Configuration is stored in the engine database `bebok.db` (override with
`BEBOK_DB`) and edited through Settings (or `GET`/`PUT /config`); there are no
config files. It is layered defaults -> global -> project. **Providers are
global**: `providers` and the top-level `api_key` live only in the global scope
and are shared by every project; a project can still choose its own `model`.

| OS | Config directory (agents, skills) | Engine data (`bebok.db`, sessions) |
|---|---|---|
| Linux | `~/.config/bebok/` | `~/.local/share/bebok/` |
| Windows | `%APPDATA%\bebok\` | `%APPDATA%\bebok\` |
| macOS | `~/Library/Application Support/bebok/` | `~/Library/Application Support/bebok/` |

Custom agents, `AGENTS.md` and `skill/*/SKILL.md` go in the config directory (`bebok/agent/`,
`bebok/AGENTS.md`, `bebok/skill/`); the diagnostic log `bebok/debug.log` is cleared
on every start and served only with `BEBOK_DIAGNOSTIC=1`. Background process logs
land in `<project>/.bebok/run/<id>.log`.

Environment variables read by the engine:

| Variable | Effect |
|---|---|
| `BEBOK_ADDR` | bind address `IP:PORT` (default `127.0.0.1:8787`; CLI flags win) |
| `BEBOK_NO_AUTH=1` | disable the capability token (local API unauthenticated - logged loudly) |
| `BEBOK_TOKEN` | use this token instead of generating one per launch (`--token` flag wins) |
| `BEBOK_PORT` | port for the engine / desktop sidecar (with u16 validation) |
| `BEBOK_CORS` | extra allowed origins, comma separated |
| `BEBOK_DIAGNOSTIC=1` | enable `GET/DELETE /debug/log` (redacted LLM + HTTP trace; 404 otherwise) |
| `BEBOK_SHELL` | shell for `bash` and the terminal (default `cmd /C` on Windows, `sh -c` elsewhere) |
| `BEBOK_BROWSER` | path to the Chrome/Edge/Chromium binary for the `browser_*` tools |
| `BEBOK_BROWSER_HEADLESS=1` | run that browser headless (also `BEBOK_BROWSER_NO_SANDBOX`, `BEBOK_BROWSER_WINDOW_POS`) |
| `BEBOK_MODEL_CATALOG` | path to a models.dev JSON overriding the vendored snapshot |
| `BEBOK_NO_INDEX=1` | turn off the built-in code index |
| `NGROK_AUTHTOKEN` | ngrok authtoken for session sharing when none is saved in settings |
| `<NAME>_API_KEY` | provider key when the config entry leaves `api_key` empty |

Main sections (all editable in Settings; the GUI writes deltas atomically):

```jsonc
{
  "model": "openai/gpt-4.1",                 // default model; prefix = provider
  "models": { "plan": "anthropic/claude-sonnet-4-5" },   // per-agent overrides
  "providers": [                             // registry; empty api_key = env var
    { "name": "openai", "kind": "openai", "endpoint": "https://api.openai.com/v1", "api_key": "" },
    { "name": "ollama", "kind": "openai", "endpoint": "http://localhost:11434/v1", "api_key": "" }
  ],
  "api_key": "",                             // fallback key
  "max_tokens": 8192,
  "thinking": "off",                         // off | low | medium | high | max
  "context_budget": 64000,                   // tokens before pruning / auto-compaction
  "tool_output_cap": 32768,                  // per-tool-output truncation (bytes)
  "yolo": false,                             // auto-allow every tool call (dangerous)

  "delegation": { "max_concurrent": 3, "max_restarts": 2, "watchdog_secs": 60 },
  "verify": { "frontend": "auto", "buildTest": "auto" },  // auto | ask | off
  "allowed_paths": ["/srv/hub-a", "/srv/hub-b"],          // multi-workspace allowlist
  "sampling": { "temperature": 0.2 },                     // + sampling.<agent> overrides
  "ast_search": { "enabled": false }, "code_graph": { "enabled": false }, "code_map": { "enabled": false },
  "tool_safety": { "fetch": "safe", "mcp__github__*": "caution" },     // per-tool overrides
  "permission": { "rules": [
    { "pattern": "bash(git *)", "action": "allow" },
    { "pattern": "fetch(http://127.0.0.1:*)", "action": "allow" },
    { "pattern": "rm(*)", "action": "deny" }
  ]},
  "browser": { "display": "headed" },        // headed | viewer | drawer
  "mcp": { "filesystem": { "transport": "stdio", "command": "npx", "args": ["-y", "..."], "enabled": true } },
  "skills": { "commit-helper": true },   // skills are off by default; true opts one in
  "runtimes": { "python": "/usr/bin/python3", "node": "/usr/bin/node", "docker": "/usr/bin/docker", "git": "/usr/bin/git" },
  "ui": { "customCss": "", "customCssFiles": [] }
}
```

Effective model per turn: prompt-body model -> agent preset model -> session
model -> `models.<agent>` -> `model`. Read-only tools default to `allow`,
mutating ones to `ask`; `browser_*` always asks unless the verification policy
or a rule says otherwise.

## Development

### Under the hood

A headless Rust engine (axum + tokio, HTTP + SSE + WebSocket) owns sessions,
tools, permissions, sub-agents and configuration; a thin Angular client
renders it. The client runs as a desktop app (Tauri 2, engine bundled as a
sidecar) or in the browser against an engine you start yourself.

```text
engine/                    Rust workspace (edition 2024; default-members = bebok-server)
  crates/bebok-core/       config/ (SQLite `bebok.db`: global + project scopes, history),
                           session/, agent/ (presets, delegation, fleet_gen, verify prompts),
                           permission/, store/, change_tracking, git (incl. file diff/blame),
                           stats, tool_safety, plugin, code index backend, share/ (locks,
                           guest chat, collaboration), xdebug (DBGp), context, event bus
  crates/bebok-server/     binary: cli, auth (token), cors, middleware, routes/ (route table), services/; `mcp` subcommand
  crates/bebok-tools/      Tool trait + built-ins, browser/ (CDP + remote pull queue),
                           processes (background bash), pathguard
  crates/bebok-llm/        providers (incl. opencode, copilot, openrouter_batch), protocols
                           (openai_chat, openai_responses, anthropic_messages), model_catalog, cost, cache_policy
  crates/bebok-index/      tantivy full-text index backend (used by bebok-core)
  crates/bebok-mcp/        rmcp bridge        crates/bebok-skills/  AGENTS.md + skills
  crates/bebok-pty/        PTY manager (portable-pty, scrollback ring, tickets)
  crates/bebok-cli-agents/ agentic CLIs as providers (backends/ claude, codex, grok, copilot; hooks, MCP bridge)
  crates/bebok-ast-cli/    standalone `bebok-ast` binary (Rust/TS legacy helper)
client/                    Angular 20.3 (standalone, signals, zoneless) + Tauri 2 shell (src-tauri/)
  src/app | core | views (start, chat, explorer, terminal, settings, stats, about, debug,
    browser-view, updates, schedules) | src/ui (shell, sidebar, right-drawer/panels,
    command-palette, diff-view, ...) | src/i18n (12 languages)
  chrome-extension/        Companion MV3 extension (popup, options, remote piloting); Firefox build via scripts/build-firefox-extension.mjs
  android/                 Capacitor shell + EngineLauncher plugin (unreleased scaffolding)
skills/                    bundled skills (e.g. remote-browser-extension)
scripts/bebok.mjs          doctor / full-build-dev / full-build-app / engine / client
scripts/release.md         release runbook        .github/workflows/{ci,release}.yml
```

Tests:

```bash
cd engine && cargo test --workspace                      # engine suite (browser round-trip auto-skips without Chrome)
cd engine && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings
npm run check:windows                                    # compile + clippy for Windows via zig (before pushing engine changes)
cd client && npm test                                    # ng test (Karma + Jasmine; not in CI)
cd client && npm run build                               # type-check + bundle
```

CI (`.github/workflows/ci.yml`) runs fmt, clippy, build and test for the engine
and `npm ci` + `npm run build` for the client on `ubuntu-22.04` and `windows-latest`.
Engine builds use [sccache](https://github.com/mozilla/sccache) when it is
installed (`RUSTC_WRAPPER` is set automatically by `scripts/bebok.mjs`;
mandatory in CI), and every orchestrated build trims `engine/target` to
`BEBOK_SWEEP_MAXSIZE` (default 12 GB, `npm run engine:sweep`).

Linux tests from a Windows host (Docker Desktop, WSL2 backend; use a real clone,
not a linked worktree, and `bash -c`, not `bash -lc`):

```powershell
docker run --rm -v "C:\path\to\bebok:/src" -w /src/engine -e CARGO_TERM_COLOR=never rust:1.97-bookworm bash -c "apt-get update -qq && apt-get install -y -qq git pkg-config libssl-dev && git config --global --add safe.directory /src && cargo test --workspace --no-fail-fast"
docker run --rm -v "C:\path\to\bebok:/src" -w /src/client node:22 bash -c "npm ci && npx ng build"
```

Copy the tree into a named volume first if `npm ci` over the bind mount is slow.

## Releasing

`npm run release` - the script suggests the version from the commits, drafts
the changelog, opens a `release/X.Y.Z` PR; CI builds a draft release from it;
merging publishes it and installed desktop apps update themselves. Never
assemble releases by hand. CI internals are in
[scripts/release.md](scripts/release.md).

## Contributing

See [AGENTS.md](AGENTS.md).

## License

GNU Affero General Public License v3.0 or later - see [LICENSE](LICENSE).
Copyright (C) 2026 Henryk Brzoska.
