# Bebok

**English** · [Polski](docs/readme/README.pl.md) · [Deutsch](docs/readme/README.de.md) ·
[Español](docs/readme/README.es.md) · [Français](docs/readme/README.fr.md) ·
[Italiano](docs/readme/README.it.md) · [Português](docs/readme/README.pt.md) ·
[Українська](docs/readme/README.uk.md) · [हिन्दी](docs/readme/README.hi.md) ·
[日本語](docs/readme/README.ja.md) · [한국어](docs/readme/README.ko.md) ·
[中文](docs/readme/README.zh.md)

Bebok is a local-first AI coding agent with a built-in IDE: one Rust engine
runs the agent, its tools, permissions and sub-agents on your machine, and
talks only to the LLM providers you configure.

## Features at a glance

| Feature | What it does |
|---|---|
| [Agent loop and presets](#agents--verification) | The model picks tools itself; `code` / `ask` / `plan` / `debug` / `orchestrator` presets plus your own hot-reloaded agents. |
| [Multi-agent orchestration](#agents--verification) | An orchestrator delegates to a `fleet` of sub-agents with a concurrency limit, supervision tools and a watchdog. |
| [Autonomy you can dial](#security--permissions) | From read-only (`ask` / `plan`) through allow / ask / deny rules to full YOLO. |
| [Questions in a dialog](#chat) | When a request is ambiguous the agent asks up to 4 multiple-choice questions in a popup instead of guessing (also with CLI agents); answers stay in the transcript. |
| [Any model](#providers--models) | 12 built-in HTTP providers, any OpenAI- or Anthropic-compatible server, a models.dev catalog with prices and cost tracking. |
| [CLI agents as models](#cli-agents) | Claude Code, Codex, Copilot CLI, Grok Build and WorkBuddy run as providers, gated by Bebok's own permission hooks. |
| [Browser control](#browser) | One Chromium per session over CDP with a live view, captcha hand-off and remote control of your own browser. |
| [Frontend verification](#agents--verification) | A sub-agent starts the dev servers, opens the page, screenshots it, checks the console and reports `PASS` / `FAIL`. |
| [Code knowledge](#code-navigation) | Full-text code index on by default; opt-in tree-sitter queries (`code_ast`), repo map and dependency graph. |
| [Documents](#documents) | `read_file` reads PDF, Word, Excel, PowerPoint, ODT, RTF and EPUB as text. |
| [MCP both ways](#mcp-skills--plugins) | Uses MCP servers (stdio + streamable HTTP) and serves its own tools as an MCP server. |
| [SSH](#ssh) | Persistent remote shells with password prompts in the GUI; the password never reaches the model. |
| [Schedules and batch](#schedules--batch) | Recurring prompts per project and agent; cheaper async jobs through the OpenRouter Batch API. |
| [Built-in IDE](#explorer-built-in-ide) | Explorer with editor, autocomplete, git gutter, blame, Find in Files, Git panel, terminals and an Xdebug debugger. |
| [Checkpoints](#panels-right-drawer-multi-select) | Every file the agent touches is snapshotted; per-session diff and revert. |
| [Session sharing](#session-sharing--collaboration) | Share a session by link or QR code; guests follow live, prompt, chat and negotiate file locks. |
| [Observability](#observability) | Live SSE event stream, usage and cost stats, a redacted LLM/HTTP trace view. |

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
- `ask_user`: the agent asks up to 4 multiple-choice questions (2-4 options
  each) in a popup instead of guessing; answered questions stay where they
  were asked.
- Long transcripts render the last 60 messages with "Load earlier messages".
- Attachments: images (png/jpeg/webp/gif, 5 per prompt, 5 MiB each) for vision
  models, UTF-8 text files and documents (PDF, Word, Excel, PowerPoint, ODT,
  EPUB, RTF - sent as extracted text).
- Thinking effort per session (`off` / `low` / `medium` / `high` / `max`).
- Sessions: compact, fork (the same context on another model), truncate,
  export, full-text search over history (SQLite FTS).
- Right-click a session in the sidebar to copy its title, id or directory, open
  it in the Explorer or reveal the folder in the system file manager.
- A guided tour on first launch (project picker, sessions, command palette,
  panels, then provider, CLI agents, agent models and fleet in Settings);
  replay it with the `?` button or "Show the tutorial" in Ctrl/Cmd+K.

### Agents & verification
- The agent loop is Bebok's own Rust code (no LLM framework): streaming,
  tool execution with output caps, context pruning to `context_budget`.
- Presets `code`, `ask`, `plan`, `debug`, `orchestrator` plus your own
  `<config dir>/bebok/agent/*.md` and `<project>/.bebok/agent/*.md` (hot reload).
- Delegation with supervision: sub-agents spawn only via `fleet` from the
  configured fleet roster (LLM-backed generation via "Generate fleet" in
  Settings > Agents), capped by `delegation.max_concurrent`; a sub-agent never
  runs on a model outside the roster. Supervised with `task_status`,
  `task_wait`, `task_cancel`, `task_report` (read what an aborted child did and
  build the re-task on it); token-free progress rows in the parent transcript;
  the watchdog restarts looping/wandering children (`delegation.max_restarts`,
  `delegation.watchdog_secs`) and then hands the work back. See
  [docs/orchestrator.md](docs/orchestrator.md).
- Default model, per-agent models, fleet and delegation are global settings
  shared by every project.
- Autonomous frontend verification (`verify.frontend`): the sub-agent starts every
  dependency on its own non-default port, waits for readiness, screenshots the
  loaded page, checks the API, fixes and re-verifies, and must report
  `Status: PASS` / `PASS WITH NOTES` / `FAIL` - the parent treats it as a gate.
- Build & test policy (`verify.buildTest` = `auto` / `ask` / `off`); `off`
  hard-blocks test commands before the permission engine.
- `bash` supports `background: true` with readiness waits (`ready_port` /
  `ready_text` / `ready_timeout`), logs in `.bebok/run/<id>.log` and
  `bash_kill` (process-tree kill).

### Schedules & batch
- **Schedules** - recurring prompts: every N minutes, daily or weekly at a set
  time, per project and agent preset, with toggle, run-now and history
  (`/schedules`, 30 s tick, `schedule.ran` event).
- OpenRouter batch models (`:batch` suffix): async Batch API, submitted from
  chat or `POST /session/{id}/batch`, tracked in the Batch panel, without
  holding the session's turn lock.

### Providers & models
- One `Provider` trait with protocol adapters for OpenAI Chat, OpenAI
  Responses and Anthropic Messages; 12 built-in providers (see
  [Supported providers](#supported-providers)) plus any compatible server.
- Catalog-driven provider settings ("Test connection", model list, per-provider
  env var hint), vendored [models.dev](https://models.dev) snapshot for context
  windows, pricing and cheaper-sibling mapping (`BEBOK_MODEL_CATALOG`
  overrides it). Providers (and the top-level `api_key`) live only in the
  global config and are shared by all projects.
- GitHub Copilot: "Log in with GitHub" (device flow, or web OAuth with your own
  OAuth App) instead of an API key; needs an active Copilot subscription.
- Streaming with retry (3 attempts, backoff, `retry-after`) and vendor-neutral
  error mapping (`rate_limited`, `server_error`, `auth_error`, ...),
  prompt-cache accounting, cost per session.
- Reasoning effort mapped per provider (`reasoning_effort` for OpenAI-compatible,
  `budget_tokens` for Anthropic); sampling parameters (`temperature`, `top_p`,
  `frequency_penalty`, `presence_penalty`, `seed`, `top_k`) via `sampling` /
  `sampling.<agent>`.
- Searchable model picker (filterable combobox, grouped by provider).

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
  through CLI hooks (fail-closed, with a per-turn token that never touches
  disk) and mount Bebok's own tools (`code_index_*`, `code_ast`, `read_file`,
  `edit_file`, `bash`, `browser_*`, `ssh`, `fetch`, ...) as the `bebok` MCP
  server (`extra.bebok_tools`, default on). The CLI's built-in file and shell
  tools are switched off, so it reads, searches, edits and runs commands only
  through Bebok (code index first). In `user` profile only the CLI's own flags
  apply.
- Reads only by default: without `allow_write` Claude Code gets
  `--permission-mode plan` *and* an explicit `--disallowedTools Edit Write Bash`;
  Codex runs read-only and with writes allowed may edit only inside the project.
  `bypassPermissions` is never emitted.
- Optional persistent process per session (`extra.persistent`) instead of one
  process per turn.
- Streaming is preserved (text, reasoning, parallel tool calls), the turn is
  aborted by killing the whole process tree (also on Windows, where npm wraps
  the CLI as `claude.cmd`), and token/cost usage is reported per turn.
- Caveat, shown next to the setting: in `user` profile a CLI's tools do **not**
  go through Bebok's permission rules, and files it edits do not appear in the
  Changes panel.
- Adding another CLI is one file in `bebok-cli-agents/src/backends/` - see
  [docs/cli-agents.md](docs/cli-agents.md).

### Browser
- `browser_open` / `screenshot` / `click` / `type` / `get_text` / `eval` /
  `console` / `wait` / `find` drive an installed Chrome, Edge or Chromium through
  CDP (`chromiumoxide`); nothing is downloaded. Display modes: `headed`
  (default), `viewer` (a second window with a live frame stream), `drawer`.
  Screenshots reach the model as images.
- `browser_solve_captcha` hands an anti-bot page to you in a visible window and
  continues with the solved session's cookies.
- Remote browser: the Bebok Companion extension (`client/chrome-extension`, MV3,
  unpacked in Chrome/Edge/Brave; `npm run extension:firefox` builds the Firefox
  copy into `dist/firefox-extension`) lets the `browser_*` tools drive your own
  tabs with your logged-in accounts, and lets you ask the local engine about
  the page you read - see
  [docs/chrome-extension-remote-browser.md](docs/chrome-extension-remote-browser.md).
- Experimental, opt-in CloakBrowser backend (`browser.engine = "cloak"`, your
  own licensed binary; not downloaded or bundled) - see
  [docs/cloak-browser.md](docs/cloak-browser.md).

### Code navigation
- Built-in local full-text code index (tantivy/BM25, incremental, auto-refresh
  after writes, `code_index_status` / `code_index_search`, on by default, also
  in MCP mode); it also ranks Find in Files. No embeddings.
- AST-aware structural search (`code_ast`, tree-sitter for Rust, TS, JS, PHP,
  Python; opt-in via `ast_search.enabled`).
- Module dependency graph (`code_graph_depends` / `dependents` / `impact`,
  opt-in via `code_graph.enabled`) and a pre-computed directory map
  (`code_map.*`, opt-in).
- Built-in cross-platform tools that behave the same on Windows (where `bash`
  is `cmd /C`): `read_file`, `write_file`, `edit_file`, `append_file`, `sed`,
  `fetch`, `bash` and native ports of `pwd`, `list_dir`, `tree`, `stat`, `du`,
  `head`, `tail`, `wc`, `sort`, `uniq`, `diff`, `which`, `glob`, `grep`,
  `find`, `mkdir`, `touch`, `cp`, `mv`, `rm`, `chmod`, `ln`, `gzip`,
  `realpath`, `basename`, `dirname`, `sha256sum`, `base64`. Paths are confined
  to the project root.

### Documents
- `read_file` detects PDF, DOCX, XLSX, PPTX, ODT, RTF and EPUB by content and
  returns plain text; `pages` selects PDF pages, slides, sheets or chapters.
- Limits: 20 MB input, 200,000 characters output, zip-bomb guard (128 MB
  unpacked / 10,000 entries). No OCR - scans without a text layer say so.

### MCP, skills & plugins
- MCP client: stdio and streamable HTTP servers; their tools appear as
  `mcp__<server>__<tool>` and go through the same permission gate.
- MCP server mode: `bebok-server mcp --project <dir> [--read-only]
  [--exclude a,b]` serves Bebok's tools to any MCP client
  (`claude mcp add bebok -- <path>/bebok-server mcp --project <dir>`);
  `npm run package:mcp` builds a ready-to-install archive.
- Skills and `AGENTS.md`: bundled layer (`skills/<name>/SKILL.md`) overridable
  per-user and per-project. Off by default - turn a skill on in Settings >
  Skills (or `"skills": { "<name>": true }`), otherwise its text never reaches
  the system prompt.
- Dynamic plugins: external binaries speaking JSON lines over stdio,
  installed from a registry with sha256 checks and zip/tar-slip guards,
  install/toggle/update from Settings > General. `bebok-jev` can auto-decide
  permission prompts (on failure the normal popup appears).

### SSH
- A persistent `ssh -T` process per connection, so `cd`, variables and
  functions survive between calls; each command reports its exit code and
  working directory.
- Key / agent auth first; otherwise a password prompt in the GUI. The password
  never reaches the model, the transcript or the logs.
- Uses the system OpenSSH, so `~/.ssh/config` and `known_hosts` apply. Limits:
  8 sessions, 200 KB output, 120 s timeout (max 600 s). On by default; turn it
  off per project to drop the tool.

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
  page by page.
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
- **Changes** - files modified by tools (snapshot on first write),
  unified/split diff against git HEAD or that snapshot, "Open in Explorer",
  confirmed revert (sub-agent sessions included).
- **Preview** - Markdown renderer with file picker, pin, line highlight and
  modified-on-disk notice.
- **Browser** - latest screenshot and URL from the browser tools, "Open in window".
- **Batch** - OpenRouter `:batch` jobs: progress, per-item results, cancel.
- **Debug** - the Xdebug window next to the chat.

### Projects & git
- Project registry with groups and a grouped, collapsible switcher.
- Git awareness per project (branch, remote, GitHub, dirty count).
- Worktree sessions: "Run in a git worktree" creates a branch under
  `<project>/.bebok/worktrees/` (gitignored by the engine); branch badge in the
  sidebar; worktree removal offered when the session is deleted.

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

### Security & permissions
- Autonomy levels: `ask` / `plan` presets are read-only; by default read-only
  tools are allowed and mutating ones ask; `yolo` allows everything.
- Permission rules (`globset` patterns over `tool(args)`, verdicts `allow` /
  `deny` / `ask`, order YOLO -> agent -> project -> global -> default, "Always
  allow this tool"); explicit tool safety categories (`safe` / `caution` /
  `dangerous`, `GET /tools/safety`, overridable per tool).
- `browser_*` tools default to Ask even when read-only; MCP tools join the same
  gate as `mcp__<server>__<tool>`.
- Per-launch capability token: the engine prints `BEBOK_READY http://127.0.0.1:<port>/?token=...`;
  every request needs `Authorization: Bearer` or `?token=`; a rejected token shows a
  reconnect prompt in the client.
- Path guards confine file tools and the Explorer to the project root; the engine
  binds `127.0.0.1` and restricts CORS to known origins.
- Secrets are redacted in `GET /config` and the diagnostic log; the `token=` query
  is scrubbed from access logs; terminals use single-use 30 s tickets and
  environments scrubbed of keys and tokens.
- No OS-level sandbox (container, Landlock, Seatbelt): protection is rules,
  path guards and change tracking.

### Observability
- One SSE stream (`GET /event`) with every session, message, permission, task,
  process and browser event.
- **Stats**: per-project / per-model / per-day usage and cost with sortable
  tables (Settings > General, `GET /stats`).
- **Debug** view (`BEBOK_DIAGNOSTIC=1`): an in-memory, redacted trace of recent
  LLM and HTTP calls; copy the request and response JSON of a call.

### Also
- Auto-update: desktop shell checks on start + every 6 h, non-modal banner
  with progress, Updates screen (`/updates`); the engine stops before the
  installer runs; `GET /version`.
- Android remote client (preview): pair with an engine on your computer by QR
  code, get notified when a turn finishes; the `.apk` is attached to each
  release.
- Right-click context menus (chat, sidebar, Explorer, terminal, debug log,
  settings): one DOM overlay shared by the web and Tauri builds.
- UI in 12 languages (English, Polish, German, Spanish, French, Italian,
  Portuguese, Ukrainian, Hindi, Japanese, Korean, Chinese); this README is
  translated in [docs/readme/](docs/readme/).

## How Bebok compares

Bebok puts in one engine ideas you may know from several tools. These are
Bebok's own implementations; no code is taken from the tools named here.

| If you know | The same idea in Bebok |
|---|---|
| Claude Code: `CLAUDE.md`, skills, allow/ask/deny, hooks, subagents, plan mode, `AskUserQuestion` | `AGENTS.md` + skills, permission rules, CLI hooks, `fleet` sub-agents, `ask` / `plan` presets, `ask_user` |
| Cursor / Windsurf: checkpoints, codebase indexing, YOLO | change tracking with revert, tantivy code index (full-text, not vectors), `yolo` |
| Aider: repo map | `code_map` + `code_graph_*` |
| OpenCode: server API with SSE | one `GET /event` stream; the `opencode` provider speaks OpenAI Responses |
| LiteLLM / OpenRouter: many providers, model prices | 12 built-in providers, models.dev catalog, cost tracking, retry with backoff |
| LangChain / Strands / Semantic Kernel: ChatModel, agent loop, tools | `Provider` trait, a model-driven loop in Rust, `bebok-tools` + MCP; no LLM framework used |
| LangGraph supervisor / CrewAI / AutoGen | orchestrator with `fleet`, slot gate, watchdog |
| Playwright MCP / browser-use / Claude in Chrome | CDP browser tools, captcha hand-off, Companion extension |
| AgentGateway (MCP aggregation, RBAC) | MCP client + permission rules (no A2A, OAuth or rate limiting) |
| Serena / Desktop Commander | `bebok-server mcp` |
| Conductor / Claude Squad | CLI agents as providers under Bebok's hooks |
| VS Code Remote-SSH, tmux, Live Share | `ssh` tool, engine-owned terminals, session sharing |

### Framework concepts in Bebok's code

If you think in terms of agent frameworks: this is what each concept is called
there and where its counterpart lives in Bebok. Paths are relative to
`engine/crates/`.

| Concept | Strands Agents | LangChain / LangGraph | AgentGateway | Bebok (where) |
|---|---|---|---|---|
| Model abstraction | `Model` (`BedrockModel`, `AnthropicModel`, `OpenAIModel`) | `BaseChatModel` (`ChatOpenAI`, `ChatAnthropic`) | LLM gateway routes | `Provider` trait (`bebok-llm/src/provider.rs`), wire protocols in `bebok-llm/src/protocols/`, 12 providers in `bebok-llm/src/providers/` |
| Agent loop | `Agent`, model-driven event loop | `create_agent` / `create_react_agent`, `AgentExecutor` | - | `bebok-core/src/agent/turn.rs` (streaming loop), `agent/exec.rs` (tool execution, output caps) |
| Tools | `@tool`, `ToolRegistry` | `@tool`, `BaseTool`, `ToolNode` | - | `Tool` trait (`bebok-tools/src/tool.rs`), `registry.rs`, `lib.rs::builtin_tools()` |
| MCP client | `MCPClient` | `langchain-mcp-adapters` (`MultiServerMCPClient`) | MCP federation / multiplexing | `bebok-mcp/src/manager.rs`; tools exposed as `mcp__<server>__<tool>` |
| Agent as a server | A2A server | LangGraph Platform / Agent Server | A2A, MCP exposure | `bebok-server mcp` (`bebok-server/src/mcp_server.rs`); HTTP + SSE API (`bebok-server/src/routes/mod.rs`); no A2A |
| Context window management | `SlidingWindowConversationManager`, `SummarizingConversationManager` | `trim_messages`, `SummarizationMiddleware` | - | `context_budget` pruning (`agent/request.rs`, `context.rs`), compaction (`store/lifecycle.rs`) |
| Persistence / threads | `SessionManager` (`FileSessionManager`, `S3SessionManager`) | checkpointer (`SqliteSaver`, `thread_id`) | - | SQLite `bebok.db` (`bebok-core/src/db.rs`, `session/persist.rs`, `store/`); fork, truncate, export |
| Undo / time travel | - | checkpoint replay | - | file snapshots + revert (`change_tracking.rs`), session fork / truncate |
| Hooks / callbacks | `HookProvider` (`BeforeToolCallEvent`, ...) | `BaseCallbackHandler`, middleware | - | `BebokPlugin` + `Hook` (`plugin/mod.rs`), `EventBus` (`event.rs`), CLI hooks (`bebok-server/src/routes/cli_hook.rs`) |
| Human in the loop | `handoff_to_user`, interrupts | `interrupt()` + `Command(resume=...)`, `HumanInTheLoopMiddleware` | - | `ask_user` (`agent/question_tool.rs`), permission popup (`agent/gate.rs`) |
| Multi-agent | agents-as-tools, `Swarm`, `Graph` | `create_supervisor`, `Send`, subgraphs | - | `fleet` (`agent/fleet_tool.rs`), `SlotGate` (`agent/delegation.rs`), `task_*` (`agent/supervision_tools.rs`), watchdog (`agent/watchdog.rs`) |
| Tool authorization | cancel a tool in a hook | middleware | RBAC / CEL policies | permission rules (`permission/engine.rs`, `rule.rs`), safety classes (`tool_safety.rs`), path guard (`bebok-tools/src/pathguard.rs`) |
| System prompt / instructions | `system_prompt` | `ChatPromptTemplate`, `SystemMessage` | - | presets (`agent/preset.rs`), `AGENTS.md` + skills (`bebok-skills/src/lib.rs`) |
| Retries | retry on `ModelThrottledException` | `.with_retry()` | retries, timeouts | 3 attempts with backoff + `retry-after` (`bebok-llm/src/provider.rs`) |
| Streaming | `stream_async`, `callback_handler` | `astream_events`, `stream_mode` | - | provider streams -> SSE `GET /event` (`event.rs`) |
| Cost / usage | `EventLoopMetrics` (tokens) | `usage_metadata`, LangSmith costs | token metrics | `bebok-llm/src/cost.rs`, `model_catalog.rs`, `stats.rs` |
| Tracing | OpenTelemetry | LangSmith | OpenTelemetry | in-memory redacted trace (`llm_trace.rs`, `debug.rs`); no OTel |

**Not in Bebok (by design or not yet):** embeddings, vector stores and
chunking (no RAG layer); structured output (`response_format` - structured
data comes only through tool calls); LCEL / general state graphs; an LLM
response cache (only provider-side prompt caching); fallback to another model
(retries use the same one); OpenTelemetry, persistent traces, evals and
datasets; an OS-level sandbox.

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

## Downloads

Release page: <https://github.com/henrykbrzoska/bebok/releases/latest>
(all assets built by the release workflow; checksums in `SHA256SUMS.txt`;
`X.Y.Z` stands for the release version). Android: the remote-client `.apk`
(preview) is attached to the same release.

| OS | Desktop app | Headless engine |
|---|---|---|
| Windows x64 | `bebok_X.Y.Z_x64-setup.exe` (NSIS), `bebok_X.Y.Z_x64_en-US.msi`, `bebok-X.Y.Z-windows-x64-portable.zip` | `bebok-server-X.Y.Z-windows-x64.exe` |
| Linux x64 | `bebok_X.Y.Z_amd64.deb`, `bebok_X.Y.Z_amd64.AppImage`, `bebok-X.Y.Z-linux-x64-portable.tar.gz` | `bebok-server-X.Y.Z-linux-x64` |
| macOS Apple silicon | `bebok_X.Y.Z_aarch64.dmg`, `bebok_X.Y.Z_aarch64.app.tar.gz` | `bebok-server-X.Y.Z-macos-arm64` |
| macOS Intel | `bebok_X.Y.Z_x64.dmg`, `bebok_X.Y.Z_x64.app.tar.gz` | `bebok-server-X.Y.Z-macos-x64` |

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
