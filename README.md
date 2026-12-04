# Bebok 1.14.0

Bebok is a local-first AI coding agent. A headless Rust engine (axum + tokio,
HTTP + SSE + WebSocket) owns sessions, tools, permissions, sub-agents and
configuration; a thin Angular client renders it. The client runs as a desktop
app (Tauri 2, engine bundled as a sidecar) or in the browser against an engine
you start yourself. Everything runs on your machine; the only network traffic
is to the LLM providers you configure.

Roadmap: Android app (chat + remote follow) in progress — Capacitor shell +
`EngineLauncher` plugin exist in `client/android/` but no binaries are bundled
yet and nothing is released.

![Chat with collapsed tool groups, context meter and the right drawer](docs/screenshots/chat-tool-groups.png)

![Agents panel with live sub-agent tasks](docs/screenshots/agents-panel.png)

![Changes panel with a unified diff of a file modified by the agent](docs/screenshots/changes-diff.png)

![Explorer with syntax highlighting](docs/screenshots/explorer-highlight.png)

![Provider settings with a masked API key](docs/screenshots/settings-providers.jpg)

![Right-click context menu on an Explorer file](docs/screenshots/context-menu-explorer.png)

## Features

### Chat
- Every tool call collapses into a one-line row; consecutive tool-only turns merge
  into one group with summed In/Out usage (group -> call -> arguments/output expand).
- Safety-level dots on each tool call (`safe` / `caution` / `dangerous` /
  `uncategorized`) with a legend.
- Context meter (tokens sent vs. the model window from the catalog), "Compact
  context" button, automatic compaction at 85 % with a server-side marker.
- Typed inline chips for paths, commands and identifiers; file paths and `.md`
  links open the Preview panel; bare URLs are clickable.
- Syntax highlighting (highlight.js, lazy per language) shared by chat, Preview,
  Explorer and the diff view; ATX headings; model text is HTML-escaped.
- Long transcripts render the last 60 messages with "Load earlier messages".
- Image attachments (png/jpeg/webp/gif, 5 per prompt, 5 MiB each) for vision models.
- Thinking effort per session (`off` / `low` / `medium` / `high` / `max`).

### Panels (right drawer, 320 px, multi-select)
- **Session** - tokens, cache hit rate, cost, sub-agents, active MCP servers and
  skills, YOLO toggle.
- **Git** - working tree grouped into staged / unstaged / untracked, local
  branches with upstream + ahead/behind, commit log with unified-diff overlay,
  stage / unstage, commit (amend), reset, stash, checkout, branch create /
  rename / delete, cherry-pick, remotes (fetch / pull / push), config get /
  set, clone, tool detection (`git` / `gh` / `glab`) and a guarded `gh` /
  `glab` forge runner, hand-rolled branch graph, live refresh on every change.
- **Explorer** - gitignore-aware lazy tree with viewer/editor served by the
  engine, git gutter (per-line uncommitted-change markers, click for
  HEAD-vs-working diff with fragment restore), per-file history
  (`git log --follow` + diff, compare with working) and blame column,
  including repos nested under the project root.
- **Terminal** - engine-owned PTYs (xterm.js, 1 MiB scrollback, survive GUI
  restarts) plus **Processes**: background `bash` jobs with log tailing and kill.
- **Agents** - live sub-agent list with a read-only streaming transcript overlay.
- **Batch** - OpenRouter `:batch` jobs: progress, per-item results, cancel.
- **Schedules** - recurring tasks (interval / daily / weekly per project, prompt
  + agent preset, toggle, run-now, history).
- **Changes** - files modified by tools, unified/split diff against git HEAD or a
  first-write snapshot, "Open in Explorer", confirmed revert (sub-agent sessions included).
- **Preview** - Markdown renderer with file picker, pin and modified-on-disk notice.
- **Browser** - latest screenshot and URL from the browser tools, "Open in window".

### Agents & verification
- Presets `code`, `ask`, `plan`, `debug`, `orchestrator` plus your own
  `<config dir>/bebok/agent/*.md` and `<project>/.bebok/agent/*.md` (hot reload).
- Delegation with supervision: sub-agents spawn only via `fleet` from the
  configured fleet roster (LLM-backed generation via "Generate fleet" in
  Settings > Agents), capped by `delegation.max_concurrent`; supervised
  with `task_status`, `task_wait`, `task_cancel`, `task_report` (read what an
  aborted child did and build the re-task on it); token-free progress rows in
  the parent transcript; orchestrator watchdog restarts looping/wandering
  children (`delegation.max_restarts`, `delegation.watchdog_secs`).
- OpenRouter batch models (`:batch` suffix): async Batch API — submit with
  `POST /session/{id}/batch`, track in the right-drawer Batch panel
  (live `batch.*` events, per-item results, cancel).
- Autonomous frontend verification (`verify.frontend`): the sub-agent starts every
  dependency on its own non-default port, waits for readiness, screenshots the
  loaded page, checks the API, fixes and re-verifies, and must report
  `Status: PASS` / `PASS WITH NOTES` / `FAIL` - the parent treats it as a gate.
- `browser_open` / `screenshot` / `click` / `type` / `get_text` / `eval` /
  `console` / `wait` / `find` drive an installed Chrome, Edge or Chromium through
  CDP (`chromiumoxide`). Display modes: `headed` (default), `viewer` (a second
  window with a live frame stream), `drawer`. Screenshots reach the model as images.
- `bash` supports `background: true` with readiness waits (`ready_port` /
  `ready_text` / `ready_timeout`) and `bash_kill`.

### CLI agents
- Any agentic CLI can be a provider: pick a `kind: "cli"` entry
  (`claude-cli/sonnet`) and the turn — or a delegated sub-agent — is driven by
  that CLI instead of an HTTP API. Backends: Claude Code, Grok Build and
  OpenAI Codex CLI.
- Settings > Providers detects installed CLI agents (binary path, version,
  one-click "Add as provider"), shows their capabilities and has a "Test"
  button that runs the CLI and prints its output.
- Managed profiles (`bebok` / `isolated`) enforce Bebok's permission engine
  through CLI hooks and mount Bebok's own tools (`code_index_*`, `code_ast`,
  `browser_*`, `ssh`, `fetch`) as the `bebok` MCP server
  (`extra.bebok_tools`, default on). In `user` profile only the CLI's own
  flags apply.
- Reads only by default: without `allow_write` the CLI gets
  `--permission-mode plan` *and* an explicit `--disallowedTools Edit Write Bash`.
  `bypassPermissions` is never emitted, even with writes enabled.
- Streaming is preserved (text, reasoning and the CLI's own tool activity reach
  the transcript live), the turn is aborted by killing the whole process tree
  (also on Windows, where npm wraps the CLI as `claude.cmd`), and token/cost
  usage is reported per turn.
- Caveat, shown next to the setting: a CLI's tools do **not** go through
  Bebok's permission rules, and files it edits do not appear in the Changes
  panel (they are missing from change tracking, not from disk).
- Adding another CLI (codex, gemini, aider, opencode) is one file in
  `bebok-cli-agents/src/backends/` — see
  [docs/cli-agents.md](docs/cli-agents.md).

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
  `api_key`) live only in the global config and are shared by all projects;
  per-project provider settings migrate to global automatically on first start.
- Streaming with retry/backoff and vendor-neutral error mapping (rate limits,
  `retry_after`), prompt-cache accounting, cost per session.
- Reasoning effort mapped per provider (`reasoning_effort` for OpenAI-compatible,
  `budget_tokens` for Anthropic / Z.ai).

### Security
- Per-launch capability token: the engine prints `BEBOK_READY http://127.0.0.1:<port>/?token=...`;
  every request needs `Authorization: Bearer` or `?token=`; a rejected token shows a
  reconnect prompt in the client.
- Path guards confine file tools and the Explorer to the project root; the engine
  binds `127.0.0.1` and restricts CORS to known origins.
- Secrets are redacted in `GET /config` and the diagnostic log; the `token=` query
  is scrubbed from access logs.
- Explicit tool safety categories (`GET /tools/safety`, overridable per tool in
  config) and permission rules (`globset` patterns over `tool(args)`, verdicts
  `allow` / `deny` / `ask`, global + project layers, "Always allow this tool").
- `browser_*` tools default to Ask even when read-only; MCP tools join the same
  gate as `mcp__<server>__<tool>`.

### Also
- **Stats** screen: per-project / per-model / per-day usage and cost
  with sortable tables (sidebar button now opens Schedules; Stats moved to a
  card in Settings → General).
- Code navigation: built-in local full-text code index (tantivy,
  auto-rebuild after writes, `code_index_status` / `code_index_search` tools,
  on by default), AST-aware
  structural search (`code_ast`, opt-in via `ast_search.enabled`),
  module dependency graph (`code_graph_*`, opt-in via `code_graph.enabled`),
  pre-computed code map (`code_map.*`, opt-in).
- Skills: bundled layer (`skills/<name>/SKILL.md`) overridable per-user and
  per-project; ships with `remote-browser-extension`.
- Dynamic plugins: external plugin binaries as subprocesses (JSON-lines over
  stdio), install/toggle/update from Settings → General.
- Companion browser extension (`client/chrome-extension`, MV3, unpacked in
  Chrome/Edge/Brave; `npm run extension:firefox` builds the Firefox copy into
  `dist/firefox-extension`): ask the local engine about the page you read
  (popup, "Ask Bebok about selection", Options with Test connection), plus
  remote piloting of the user's own tabs (`POST /browser/remote/*`,
  `session_id=extension`) with pinned token + port search for stable
  reconnects.
- Sampling parameters (`temperature`, `top_p`, `frequency_penalty`,
  `presence_penalty`, `seed`, `top_k`) via `sampling` / `sampling.<agent>`.
- Searchable model picker (filterable combobox, grouped by provider).
- Auto-update: desktop shell checks on start + every 6 h, non-modal banner
  with progress, Updates screen (`/updates`); `GET /version`.
- Built-in cross-platform tools: `read_file`, `write_file`, `edit_file`,
  `append_file`, `sed`, `fetch`, `bash` and native ports of `pwd`, `list_dir`,
  `tree`, `stat`, `du`, `head`, `tail`, `wc`, `sort`, `uniq`, `diff`, `which`,
  `glob`, `grep`, `find`, `mkdir`, `touch`, `cp`, `mv`, `rm`, `chmod`, `ln`,
  `gzip`, `realpath`, `basename`, `dirname`, `sha256sum`, `base64`.
- Right-click context menus (chat, Explorer, terminal, debug log, settings):
  one DOM overlay shared by the web and Tauri builds, per-view providers
  (`client/src/views/*/[view].menus.ts`) — see
  [docs/context-menu.md](docs/context-menu.md).

## Supported providers

Built into `bebok-llm` (`engine/crates/bebok-llm/src/spec.rs`); the model prefix
selects the provider (`openai/gpt-4.1`, `anthropic/claude-sonnet-4-5`, ...).
The API key comes from the provider entry in config, else `<NAME>_API_KEY`
(e.g. `OPENAI_API_KEY`, `ZAI_API_KEY`), else the top-level `api_key` fallback.

| Name | Kind | Default endpoint |
|---|---|---|
| `openai` | openai | `https://api.openai.com/v1` |
| `anthropic` | anthropic | `https://api.anthropic.com/v1` |
| `zai` | anthropic | `https://api.z.ai/api/anthropic/v1` |
| `xai` | openai | `https://api.x.ai/v1` |
| `deepseek` | openai | `https://api.deepseek.com/v1` |
| `google` | openai | `https://generativelanguage.googleapis.com/v1beta/openai` |
| `mistralai` | openai | `https://api.mistral.ai/v1` |
| `groq` | openai | `https://api.groq.com/openai/v1` |
| `qwen` | openai | `https://dashscope-intl.aliyuncs.com/compatible-mode/v1` |
| `openrouter` | openai | `https://openrouter.ai/api/v1` |
| `opencode` | openai | `https://opencode.ai/inference/v1` (`OPENCODE_API_KEY`; `muse-spark`/`gpt`/`grok` families route to `/responses`) |
| `ollama` | openai | `http://localhost:11434/v1` (no key) |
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

`extra.backend` picks the backend (`claude`), `allow_write` (default `false`)
is the only switch that lets the CLI modify files, and `timeout_secs` (default
`900`) bounds a turn. See [docs/cli-agents.md](docs/cli-agents.md).

## Downloads (1.14.0)

Release page: <https://github.com/henrykbrzoska/bebok/releases/tag/1.14.0>
(all assets built by the release workflow; checksums in `SHA256SUMS.txt`).

| OS | Desktop app | Headless engine |
|---|---|---|
| Windows x64 | `bebok_1.14.0_x64-setup.exe` (NSIS), `bebok_1.14.0_x64_en-US.msi`, `bebok-1.14.0-windows-x64-portable.zip` | `bebok-server-1.14.0-windows-x64.exe` |
| Linux x64 | `bebok_1.14.0_amd64.deb`, `bebok_1.14.0_amd64.AppImage`, `bebok-1.14.0-linux-x64-portable.tar.gz` | `bebok-server-1.14.0-linux-x64` |
| macOS Apple silicon | `bebok_1.14.0_aarch64.dmg`, `bebok_1.14.0_aarch64.app.tar.gz` | `bebok-server-1.14.0-macos-arm64` |
| macOS Intel | `bebok_1.14.0_x64.dmg`, `bebok_1.14.0_x64.app.tar.gz` | `bebok-server-1.14.0-macos-x64` |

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
  "skills": { "commit-helper": false },
  "runtimes": { "python": "/usr/bin/python3", "node": "/usr/bin/node", "docker": "/usr/bin/docker", "git": "/usr/bin/git" },
  "ui": { "customCss": "", "customCssFiles": [] }
}
```

Effective model per turn: prompt-body model -> agent preset model -> session
model -> `models.<agent>` -> `model`. Read-only tools default to `allow`,
mutating ones to `ask`; `browser_*` always asks unless the verification policy
or a rule says otherwise.

## Development

```text
engine/                    Rust workspace (edition 2024; default-members = bebok-server)
  crates/bebok-core/       config/ (SQLite `bebok.db`: global + project scopes, history),
                           session/, agent/ (presets, delegation, fleet_gen, verify prompts),
                           permission/, store/, change_tracking, git (incl. file diff/blame),
                           stats, tool_safety, plugin, code index backend,
                           context, event bus
  crates/bebok-server/     binary: cli, auth (token), cors, middleware, routes/ (route table), services/; `mcp` subcommand
  crates/bebok-tools/      Tool trait + built-ins, browser/ (CDP + remote pull queue),
                           processes (background bash), pathguard
  crates/bebok-llm/        providers (incl. opencode, openrouter_batch), protocols
                           (openai_chat, openai_responses, anthropic_messages), model_catalog, cost, cache_policy
  crates/bebok-index/      tantivy full-text index backend (used by bebok-core)
  crates/bebok-mcp/        rmcp bridge        crates/bebok-skills/  AGENTS.md + skills
  crates/bebok-pty/        PTY manager (portable-pty, scrollback ring, tickets)
  crates/bebok-cli-agents/ agentic CLIs as providers (backends/, hooks, MCP bridge)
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
cd engine && cargo test --workspace                      # engine suite (1.5.0 QA: 550 tests / 0 failures)
cd engine && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings
cd client && npm test                                    # ng test (Karma + Jasmine; 1.5.0 QA: 576 tests / 0)
cd client && npm run build                               # type-check + bundle
```

CI (`.github/workflows/ci.yml`) runs fmt, clippy, build and test for the engine
and `npm ci` + `npm run build` for the client on `ubuntu-22.04` and `windows-latest`.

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
assemble releases by hand. [CONTRIBUTING.md](CONTRIBUTING.md#releasing)
([PL](CONTRIBUTING.pl.md)) has the three steps; CI internals are in
[scripts/release.md](scripts/release.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) (Polish: [CONTRIBUTING.pl.md](CONTRIBUTING.pl.md))
and [AGENTS.md](AGENTS.md).

## License

GNU Affero General Public License v3.0 or later - see [LICENSE](LICENSE).
Copyright (C) 2026 Henryk Brzoska.
