# AGENTS.md — Bebok

Orientation for anyone (human or agent) working in this repo. Only the
non-obvious facts; the code is the specification (there is no `SPEC.md`).

Read order: `README.md` → this file → `engine/crates/bebok-server/src/routes/mod.rs`
(single route table), `bebok-core/src/agent/mod.rs`, `store/mod.rs`,
`client/src/app/app.routes.ts`. Deeper docs: `docs/orchestrator.md`,
`docs/cli-agents.md`, `docs/chrome-extension-remote-browser.md` (Polish).

## 1. What this is

Local-first AI coding agent: headless Rust engine (HTTP + SSE + WebSocket for
the terminal) + thin Angular GUI (Tauri 2 desktop with the engine as a sidecar,
or browser mode). All state and logic live in the engine.

## 2. Build, run, test

Orchestration is `scripts/bebok.mjs` (Node ≥ 20, zero deps) via root
`package.json`: `doctor`, `full-build-dev [-- --open]`, `full-build-app`,
`engine`, `client`, `engine:sweep`, `engine:clean`, `check:windows`, `lint:cfg`,
`package:mcp`, `apk*`, `release:check|status`, `release -- X.Y.Z`.

- `full-build-dev` waits for the engine's `BEBOK_READY http://127.0.0.1:8787/?token=…`
  stdout line, then prints `http://localhost:4200/?engine=<url-encoded>`; the
  client adopts `?engine=` once (`client/src/core/transport.strategy.ts`).
  Flags: `--port`, `--client-port`, `--no-auth` (`BEBOK_NO_AUTH=1`),
  `--diagnostic` (`BEBOK_DIAGNOSTIC=1`), `--open`, `--tauri`; `full-build-app`:
  `--bundles`, `--skip-engine`, `--skip-tauri`.
- Manual: `cd engine && cargo run` (:8787), `cd client && npm install && npm start`
  (:4200); desktop = `cargo build --release` → `npm run sidecar:copy` →
  `npm run tauri:build` (sidecar at `client/src-tauri/binaries/bebok-server-<triple>[.exe]`).
- `engine/target` is auto-trimmed after orchestrated builds
  (`BEBOK_SWEEP_MAXSIZE`, default 12GB, cargo-sweep); dev/test use
  `debug = "line-tables-only"` (`CARGO_PROFILE_DEV_DEBUG=2` for full debuginfo).
- CI runs exactly: `npm run check:windows`; `cargo fmt --check && cargo clippy
  --workspace --all-targets -- -D warnings`; `cargo test --workspace` (browser
  round-trip skips without Chrome); `cd client && npm run build` (`npm test` =
  Karma/Jasmine, not in CI). Engine tests need `BEBOK_NO_AUTH` unset. Linux
  tests from Windows: `docker run --rm -v <clone>:/src -w /src/engine
  rust:1.97-bookworm bash -c "apt-get install -y -qq git pkg-config libssl-dev
  && cargo test --workspace"` (real clone, not a worktree; `bash -c`, not `-lc`).

## 3. Layout

```text
engine/                 Rust workspace (edition 2024, rust ≥ 1.88, default-members = bebok-server)
  bebok-core/           config/ session/ store/ agent/ code_graph/ plugin/ permission/ share/;
                        batch, scheduler, fleet_gen, provider, change_tracking, git, stats,
                        tool_safety, context, event, debug, llm_trace
  bebok-server/         BINARY: main, cli, auth, cors, state, server, mcp_server, share_guest_api,
                        services/ (turn, provider_factory, batch), routes/ (mod = route table)
  bebok-tools/          Tool trait + registry + builtin_tools(); file/coreutils natives, bash,
                        processes, ssh/, browser/, pathguard, fetch
  bebok-llm/            Provider trait, 12 built-in HTTP providers, protocols/, model_catalog, cost
  bebok-cli-agents/     CliBackend trait + runner + CliProvider; backends/ (claude, codex, copilot, grok, workbuddy)
  bebok-mcp/            rmcp bridge (stdio + streamable HTTP)
  bebok-skills/         AGENTS.md + skills discovery/toggles, prompt assembly
  bebok-pty/            PTY manager;  bebok-ast-cli/  standalone bebok-ast;  bebok-index/  tantivy index
client/                 Angular 20.3 (standalone, signals, zoneless); src-tauri/ (Tauri 2 shell, updater);
                        chrome-extension/ (Bebok Companion MV3 + Firefox build); android/ (unreleased)
scripts/                bebok.mjs, release.mjs, check-windows.mjs, release.md (runbook)
skills/ docs/ .github/workflows/ (ci.yml, release.yml)
```

## 4. Engine architecture

**stdout is a protocol.** Exactly one stdout line: `BEBOK_READY
http://host:port/?token=<64 hex>`, flushed. Logs go to stderr (`RUST_LOG`);
never `println!`.

**MCP server mode** (`mcp_server.rs`): `bebok-server mcp [--project DIR]
[--read-only] [--exclude a,b]` serves instance tools over MCP stdio (hand-rolled
JSON-RPC); no HTTP listener, no `BEBOK_READY`. No delegation or bridged MCP
tools; runs YOLO (client is the only gate — narrow with `--read-only`/`--exclude`).

**Auth** (`auth.rs`): per-launch capability token (`BEBOK_TOKEN` pins,
`BEBOK_NO_AUTH=1` disables with warning) as `Authorization: Bearer` or
`?token=`; exempt `OPTIONS` and `GET /pty/{id}/connect` (ticket). CORS allows
localhost/tauri/capacitor + `BEBOK_CORS`. `GET /config` and `/debug/log` redact
secrets; `/debug/log` is 404 unless `BEBOK_DIAGNOSTIC=1`.

**Store & sessions** (`store/`): instances keyed by normalised directory,
sessions by `Uuid`; one running turn per session (`try_begin_turn` → 409).
Lifecycle: fork, compact, truncate, export, delete. Data root
`dirs::data_dir()/bebok`: `instances/<hash>/`, `bebok.db` (`sessions`, `messages`
+ FTS `messages_fts`, `changes/`). Inspect live sessions via `sqlite3
<data>/bebok.db`; `session.json`/`msg-NNNNNN.json` are legacy import only.

**Config** (`config/`): stored only in `bebok.db` (`config_kv` +
`config_history`); no config files. Layers: defaults → `global` → `project:<dir>`.
**Global-only**: `providers`, `api_key`, `model`, `models`, `fleet`,
`delegation` (project-scope writes go to `global`). Providers merge by name over
built-ins; `models`, `tool_safety`, `delegation` merge per key; `fleet` replaces.
Writers: `write_project_delta`, `write_global_delta`, `write_full_project`,
`write_full_global`. Sections: `model`, `models`, `providers`, `api_key`,
`max_tokens`, `thinking`, `sampling`, `context_budget`, `tool_output_cap`,
`yolo`, `allowed_paths` (parsed, not enforced), `permission`, `mcp`, `skills`,
`terminal`, `runtimes`, `browser` (+ `browser.remote.*`), `verify` (`frontend`,
`buildTest`), `tool_safety`, `delegation` (`max_concurrent`, `max_restarts`,
`watchdog_secs`), `fleet`, `ui`, `code_map`, `code_graph`, `ast_search` (last
three off by default), `ssh` (on by default), `projects`.

**CLI providers**: `kind: "cli"` (`extra.backend`) builds
`bebok-cli-agents::CliProvider`, spawning the CLI in `instance.root`.
`bebok_llm::build_provider` refuses `Cli`; real turns use
`bebok_core::provider::build_provider_for(.., &ProviderCtx)` (ctx-less variant
stays HTTP-only so `fleet_gen` cannot drive a CLI). Routes: `routes/cli.rs`,
`routes/cli_hook.rs`. **Hooks are the permission path** in managed profiles
(`bebok`/`isolated`): `bebok-server cli-hook pre|post|stop` posts to
`/cli-hook/{session}/{event}` with `BEBOK_HOOK_URL`/`BEBOK_HOOK_TOKEN`; `pre` is
fail-closed. Token = per-turn, per-session (`cli_turn_token`), revoked at turn
end, never on disk. Profile dir:
`<data>/bebok/cli-profiles/<project-key>/<backend>/` (+ `profile.lock.json`).
`extra.persistent: true` keeps one CLI process per session between turns
(`session_pool.rs`; hook token via `BEBOK_HOOK_TOKEN_FILE`). Details:
`docs/cli-agents.md`.

**Providers** (`bebok-llm`): `provider_from_model` = text before first `/` →
`ProviderSpec`. `opencode` speaks OpenAI Responses + mimics CLI headers;
`copilot` uses GitHub device flow (`auth: "github-device"`, `/providers/copilot/*`).
Key precedence: config → `<NAME>_API_KEY` → top-level `api_key`. Effective model
per turn (`services/turn.rs`): prompt-body → agent preset → session →
`models.<agent>` → `model`. `model_catalog.rs` loads the vendored models.dev
snapshot (`BEBOK_MODEL_CATALOG` overrides). Errors map to `rate_limited`/
`server_error`/`auth_error`/…; transient ones retry (3 attempts, backoff,
`retry-after`).

**Agent loop** (`agent/`): presets `code`/`ask`/`plan`/`debug`/`orchestrator`
(+ hot-reloaded file agents). `request.rs` builds + prunes for `context_budget`;
`exec.rs` runs tools, caps output, snapshots files; `turn.rs` streams.
Delegation: orchestrator spawns sub-agents only via `fleet` (roster from resolved
`fleet` config); children run under a per-session `SlotGate`
(`delegation.max_concurrent`), supervised with `task_status`/`task_wait`/
`task_cancel`; `watchdog.rs` restarts looping children (`max_restarts`) then
hands work back (`task.restarted`). Sub-agents never get delegation tools.
`verify_prompt.rs` injects the frontend-verification section (`Status:
PASS|FAIL`); `build_test_prompt.rs` injects build & test policy
(`verify.buildTest` = `auto|ask|off`), `build_test_gate.rs` hard-blocks test
commands under `off` before the permission engine. Attachments: images
(`images.rs`), UTF-8 text files (`files.rs`).

**Code navigation**: `code_map` (cached dir→description map in
`.bebok/code-map.json`, 24 h TTL, `GET /code-map`, `POST /code-map/regenerate`);
`code_graph` (module graph from `use`/`mod`/imports, `.bebok/code_graph.json`,
`GET /code-graph`, tools `code_graph_depends/dependents/impact`); `ast_search`
registers `code_ast` (embedded tree-sitter: Rust/TS/JS/PHP/Python); `code_index`
(on by default, `BEBOK_NO_INDEX=1` kill-switch) is the tantivy index
(`bebok-index`, `<data>/bebok/code-index/<blake3(dir)>`) backing
`code_index_status`/`code_index_search`, Find in Files ranking, `/code-index/*`;
plugin name `bebok-index` is blocked and `/plugins/bebok-index/*` forwards to
`/code-index/*`. These tools live in `bebok-core` (avoid core→tools→mcp→core
cycle) and register conditionally in `store/instance_store.rs`.

**Plugins** (`plugin/`, `plugin_*.rs`): in-process `BebokPlugin`s on `PluginHost`
observe `EventBus`, run filters at `Hook` points; dynamic plugins are binaries in
`<project>/.bebok/plugins/<name>/` declared by `<name>.json` (JSON-lines on
stdio), installable only from the remote registry (git clone or `asset_url` +
`asset_sha256`, zip/tar-slip checks). `bebok-jev` (`jev_tool.rs`) = optional
permission auto-decider consulted on Ask; failure falls through to the user popup.

**Batch & schedules**: `batch.rs` + `services/batch.rs` run OpenRouter Batch API
jobs (`:batch` suffix model; `POST /session/{id}/batch`, events `batch.*`) without
the turn lock. `scheduler.rs` persists JSON schedules in the data dir, ticks
every 30 s (`/schedules`, `schedule.ran`).

**SSH** (`bebok-tools/src/ssh/`): persistent `ssh -T` child per connection
(`connect`/`run`/`close`/`list`), `SshRegistry` process-wide; password prompts
via `ssh.prompt` + `POST /ssh/prompt/{requestID}`; `ssh.enabled = false`
unregisters the tool.

**Share collaboration** (`share/`, `share_guest_api.rs`, `routes/share_collab.rs`):
all behind `share.guest_policy.enabled` (global, off by default → 404, no
locks); per-project in-memory locks. **Remote browser**: `browser.remote.enabled`
drives the user's Chrome via `client/chrome-extension` (`RemotePage`); extension
registers at `POST /browser/register`, heartbeats 5 s, polls
`/browser/remote/pending`, posts `/browser/remote/result`.

**Permissions** (`permission/`): globset rules over `tool(arg-text)` with
`allow`/`ask`/`deny`; order YOLO → agent → project → global → default (read-only
allow, mutating ask); `browser_*` asks by default (except `verify.frontend =
auto`). `tool_safety.rs` classifies `safe`/`caution`/`dangerous`/`uncategorized`.

**Tools** (`bebok-tools`): implement `tool.rs::Tool`; `is_read_only` drives the
default verdict; register in `lib.rs::builtin_tools()` and add read-only tools to
the `ask`/`plan` whitelists in `agent/preset.rs`. `pathguard.rs` confines paths to
the project root. `bash.rs` runs `BEBOK_SHELL` → `cmd /C`/`$SHELL`/`sh -c`;
`background: true` → `processes.rs` (`<project>/.bebok/run/<id>.log`, tree kill,
`bash_kill`). `browser/` drives one Chromium per session over CDP (never
downloaded; `BEBOK_BROWSER`/`CHROME`/PATH); frames stream as `browser.frame`;
`browser_solve_captcha` (`handoff.rs`) forces headed mode and polls until the
challenge clears.

**Change tracking / git / stats**: `change_tracking.rs` snapshots first writes of
`write_file`/`append_file`/`edit_file` (diff/revert; `/session/{id}/changes*`);
`git.rs` shells out to git (30 s timeout), worktrees in
`<project>/.bebok/worktrees/<branch>`; `stats.rs` → `GET /stats`.

**Events**: one SSE stream `GET /event`, envelope `{type, directory, sessionID,
properties}`; types include `session.*`, `message.*`, `permission.asked/resolved`,
`task.*`, `fleet.started`, `browser.*`, `process.*`, `config.changed`,
`pty.exited`, `ssh.prompt`, `batch.*`, `schedule.ran`, `plugin.*`, `debug.log`.

**Terminal** (`bebok-pty`): `POST /pty` → `POST /pty/{id}/ticket` (30 s,
single-use) → `GET /pty/{id}/connect?ticket=` WebSocket; scrollback then live
bytes; JSON frames `resize`/`input`; env scrubbed of `*PASSWORD*`/`*API_KEY*`/
`*TOKEN*`/`*SECRET*`. Compiled out on Android.

## 5. Client (Angular)

- Angular 20.3, standalone, signals, zoneless; RxJS only for real streams. Routes
  (`src/app/app.routes.ts`): `/`, `/chat/:sessionID`, `/settings?tab=…`,
  `/terminal`, `/explorer`, `/debug`, `/stats`, `/schedules`, `/about`,
  `/updates`, `/browser-view`.
- `src/core/`: `engine-client.service.ts`, `transport.strategy.ts`
  (tauri/http/capacitor, `?engine=`, `localStorage` `bebok.remote.*`),
  `auth.interceptor.ts`, signal stores (events, sessions, projects, processes,
  task-progress, tool-safety, ui-prefs, batch, find, update).
- `src/ui/` shell, sidebar, topbar, drawers/panels, command-palette, dialogs,
  diff/markdown views, transcript; `src/views/` chat (with
  `chat-session.store.ts` context meter / auto-compaction), settings (8 tabs),
  explorer, terminal, stats, schedules, about, updates, debug, start,
  browser-view.
- `src/i18n/`: 12 dictionaries; `en` is the reference, `MessageKey` derived from
  it (missing key elsewhere = compile error).
- Tauri shell (`src-tauri/src/lib.rs`): spawns `bebok-server --port 0`, parses
  `BEBOK_READY`; auto-update lives in Rust (`update_check`/`update_install`/
  `relaunch_after_update`) so the sidecar dies before the installer runs.
- Mobile (`capacitor.config.ts`, `android/`): wired, unreleased scaffolding.

## 6. Conventions

- **Branches**: `main` is PR-only. Work packages run in a git worktree
  (`git worktree add ../bebok-wt/<name> -b wp/<name>`), one branch per package,
  rebased onto the integration branch before the PR.
- **Commits**: Conventional Commits (`feat:`, `fix:`, `docs:`, `chore:`,
  `refactor:`, `test:`, optional scope, `feat!`/`BREAKING CHANGE:`). The release
  script derives version + changelog from prefixes (`feat` = minor, `fix` =
  patch). Imperative subject, no trailing period. **Never add `Co-Authored-By`,
  `Generated with`, `Signed-off-by` or any attribution trailer/footer/badge** —
  not in commits, PRs, comments or changelog.
- **i18n**: every user-visible string is a key in all 12 dictionaries; keys are
  append-only; machine translations acceptable.
- **Engine hygiene**: `cargo fmt` + clippy `-D warnings` clean; new tools via
  `builtin_tools()` + preset whitelists (or conditional registration in
  `store/instance_store.rs`); new routes via `routes/mod.rs`; new config keys via
  `config/loader.rs::apply` + `store.rs` writers; new SSE events in `event.rs`.
- **Client hygiene**: signals over RxJS, no zone.js, `npm run build` passes,
  `data-testid` on interactive elements, specs next to the file.
- **Secrets**: never commit keys; tests use isolated data dirs
  (`InstanceStore::with_data_dir`).
- **Changelog**: user-visible changes add a bullet under `## Unreleased` in the
  same PR (`### Features` / `### Fixes` / `### Other`), written for users.
- **Releasing**: an agent never tags, creates a GitHub Release, edits versions
  by hand or uploads assets. Only `npm run release` (readiness check → suggested
  version → changelog → bump all seven manifests → `release/X.Y.Z` PR). When
  asked to release: run `npm run release:check`, report blockers, run
  `npm run release`, hand back the PR link — do not merge. CI mechanics:
  `scripts/release.md`.

## 7. Gotchas

- Desktop sidecar listens on a random port (`--port 0`); `8787` is only the
  manual engine. On Windows: `tasklist | findstr bebok` + `netstat -ano | findstr LISTENING`.
- Android builds need **JDK 21** (Capacitor 7 + Gradle 8.11.1; JDK 24+ fails).
  Signing reads `ANDROID_KEYSTORE_PATH/PASSWORD`, `ANDROID_KEY_ALIAS`,
  `ANDROID_KEY_PASSWORD` from env only; unset keystore = unsigned APK.
- `bash` on Windows is `cmd /C` (no `head`/`grep`/`curl`); use native tools.
  `BEBOK_SHELL` overrides the shell for `bash` and the terminal.
- **Windows is not your machine**: `#[cfg(windows)]`-only imports/consts are
  `dead_code` on Linux and a `-D warnings` failure on Windows. Run
  `npm run check:windows` before pushing engine changes; give each platform its
  own `#[cfg(...)] mod` with its own imports/consts (see
  `bebok-cli-agents/src/runner.rs`'s `platform` modules).
- CLI hook without its turn token is denied fail-closed; debug hooks through the
  engine, not by piping JSON by hand.
- `profile: "user"` CLI providers write no Bebok hooks → tool calls skip the
  permission engine and `change_tracking.rs`; only the CLI's own flags guard
  them. Even in managed modes `Bash` writes are not tracked. `extra.allow_write`
  defaults to false — never flip silently, never emit `bypassPermissions`.
- Persistent CLI never sees `BEBOK_HOOK_TOKEN` in env: hooks read
  `BEBOK_HOOK_TOKEN_FILE`, empty between turns (hooks between turns are denied
  by design). Changing model/profile/system prompt restarts the process
  (`--resume`); a CLI ignoring an interrupt for 10 s is tree-killed.
- Windows npm installs Claude Code as `claude.cmd` (runner wraps `.cmd`/`.bat` as
  `cmd /C`). Claude's `--disallowedTools` is variadic: the prompt must follow `--`.
- `code_map`, `code_graph`, `ast_search` are off by default (tools and prompt
  sections do not exist until enabled); `code_graph_*` only reads cache
  (`{ok: false}` when never built). `code_index` is on by default;
  `code_index.enabled = false` / `BEBOK_NO_INDEX=1` drops tools + prompt section.
- `ssh` is on by default; disable per project to drop the tool schema from every
  request when no remote host is involved.
- Batch jobs always use the `openrouter` provider spec and a `:batch` suffix
  model (`openrouter/deepseek/deepseek-chat:batch`), else submit is rejected.
- The `release` job's GitHub API upload can fail transiently; re-upload from
  workflow artifacts with `gh run download` + `gh release upload`.
