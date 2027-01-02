# Changelog

## 1.19.7 — 2027-01-02

### Fixes

- CLI agents now see the real output of `ssh` commands. Claude Code was only
  given the session details (id, host, working directory) instead of what the
  command printed; background `bash`, `wait_for` and `browser_*` results had the
  same problem.

### Other

- Releases no longer include a macOS Apple silicon build, so installed Apple
  silicon apps stop receiving updates. The macOS Intel build is still provided.

## 1.19.6 — 2026-12-30

### Features

- Chat now has a Whip button with a crack animation and sound. It asks for a
  short status report and, while the agent is working, queues a request to
  finish the current task without interrupting running tools.

### Fixes

- Right-clicking a link in chat, including links in tool output, now lets you
  copy the link (or the path, for a file link) instead of only offering to copy
  the whole message or output.
- The Parallel fleet list in Settings now has room for full model names.

## 1.19.5 — 2026-12-24

### Features

- CLI agents now use Bebok's normal permission rules: a CLI tool call is matched
  under its native tool name (`bash(...)`, `edit_file(...)`, `write_file(...)`),
  and "always allow" saves a native rule. Existing `cli:*` rules keep working as
  a fallback while you migrate, and an explicit legacy `deny` still overrides a
  native or YOLO `allow`.

### Fixes

- SSH password and sudo prompts now appear in Bebok when a model runs through a
  CLI agent, and SSH sessions opened by a CLI are managed by the engine: they
  show up in `GET /ssh`, can be closed from the UI and stay reusable across
  turns. With a read-only CLI bridge, mutating SSH actions are unavailable
  instead of hanging, and a standalone MCP server reports the missing engine
  immediately.
- Fixed persistent SSH returning a previous command's output after a timeout.
  A timed-out or cancelled command now closes its desynchronized session instead
  of letting the next command consume a stale result; reconnect before continuing.
- Fixed the app using gigabytes of memory and a lot of CPU while a long answer
  was streaming, most visibly with CLI agents: the chat no longer reloads the
  whole conversation for every streamed fragment.
- Opening Bebok no longer loads the last project's sessions on its own: the
  session list loads only once you pick a project.
- "Test connection" for OpenRouter now rejects an invalid API key instead of
  reporting success.
- Testing a saved provider no longer marks its settings as unsaved.

## 1.19.4 — 2026-12-20

### Features

- "Open in window" in the Browser panel opens a real browser window on the
  desktop app: the page is shown with its own address bar, back/forward and
  reload. It is a separate browser from the agent's Chromium (no shared
  cookies or sign-ins).

### Fixes

- "Open in window" in the Browser panel no longer freezes Bebok on Windows:
  the viewer window is now created off the main thread, so the app stays
  responsive and the window can be closed normally.

## 1.19.3 — 2026-12-18

### Features

- New `wait_for` tool: the agent waits for a background process to print a
  matching line, to exit, or for a time limit, then gets control back with the
  reason and the latest output. Optionally stops the process when the limit is
  reached.

### Fixes

- An answered agent question now stays where it was asked in the chat
  (also with CLI agents), instead of jumping to the end of the
  conversation, and it survives reloading the session.

### Other

- The README (and its 11 translations) now leads with a feature overview,
  followed by the details and a comparison with other tools.

## 1.19.2 — 2026-12-17

### Features

- Android remote client (preview): an Android app connects to a Bebok engine
  running on your computer. Scan the engine's QR code to pair, get a
  notification when a turn finishes, and switch between Chat, Sessions and
  Settings from a bottom tab bar. The `.apk` is attached to each GitHub Release.
  Drop-down fields open the standard Android choice dialog, also on tablets
  and foldables. The Bebok logo is now the Android launcher icon (and the
  launch screen), regenerated from the desktop icon with
  `npm run icons:android`.

### Other

- `npm run apk:install` builds the Android debug APK and installs it straight
  onto a phone connected over USB (`adb`), then opens the app. `--skip-build`
  reuses the last APK, `--device <serial>` picks between several phones,
  `--release` installs the release build.

## 1.19.1 — 2026-12-16

### Other

- A fresh install now lists only the OpenRouter and OpenCode Zen providers
  (default model `opencode/mimo-v2.6-flash-free`); OpenAI, Anthropic, Gemini
  and the other built-ins are one click away under Settings → Providers →
  Add provider. The leftover Z.ai provider is gone; providers you already
  saved stay as they are.

### Fixes

- CLI providers without Bebok's tools mounted now receive your enabled skills
  and AGENTS.md in the system prompt, same as every other transport.
- The orchestrator and hub on a CLI provider now always keep the fleet: full
  delegation prompt plus the Fleet roster, with `task`/`fleet` calls routed
  through `bebok-server cli-hook delegate` when the `bebok` MCP bridge is not
  mounted. Sub-agents still never receive delegation tools, and hooks without
  a valid turn token are still denied fail-closed.
- Sub-agent sessions on CLI providers no longer fail permission gates with
  "no active turn": the child's hook token is now active for the duration of
  its turn, mirroring the main turn runner.

## 1.19.0 — 2026-12-14

### Features

- Claude Code providers can keep Claude running between turns (`"persistent": true` in the provider's `extra`): each turn skips ~0.5 s of CLI start-up, stopping a turn interrupts instead of killing, idle processes close after `idle_secs` (default 10 min, max 4 per project). Sub-agents stay one-shot.
- Fifteen more bundled skills (`ponytail`, `cleanup-specialist`, `cleanup-audit`, `code-review`, `code-review-and-quality`, `requesting-code-review`, `receiving-code-review`, `security-review`, `debugging`, `test-driven-development`, `refactoring-guide`, `rust-patterns`, `frontend-design`, `git-commit`, `skill-creator`), each toggleable in Settings → Skills.
- Skills are now off by default: a skill reaches the system prompt only after you opt in, so unused skills cost no tokens. Existing toggles are kept.
- The Agents panel shows fleet (sub-agent) availability — member roster, slots in use, reason when unavailable — with a Revive button that reloads config, restores delegation tools and frees stuck slots.
- Settings → Providers can delete a custom provider or reset a built-in one, warning when models or fleet members still use it.
- Settings → MCP can add (stdio/http), edit and delete servers with validation and connect-on-save, plus a box that opens a code-agent session to set a server up from your description.

## 1.18.2 — 2026-12-13

### Features

- Claude Code providers now list the models your Claude Code actually offers:
  Bebok reads them from Claude Code's own `/model` picker, so the list
  reflects your subscription plan (for example Opus Plan Mode on higher
  plans) instead of a fixed built-in list. If the picker cannot be read,
  Bebok falls back to the previous model list.

## 1.18.1 — 2026-12-13

### Features

- Orchestrator (and hub) sessions that run through a CLI provider with Bebok's
  tools mounted can fan out with `fleet` and `task`. Those calls go back to
  the engine session, so sub-agents, the concurrency cap and supervision
  (`task_status`, `task_wait`, `task_cancel`, `task_report`) work the same way
  as with an HTTP model. A CLI without Bebok's tools still does the work itself.

## 1.18.0 — 2026-12-10

### Features

- Settings → General has a "Copy config from other project" card: pick another registered project, confirm, and its project config replaces the current project's (providers and API keys are never copied; model/fleet/delegation stay global).
- Groundwork for giving the Grok, Copilot and Codex CLI providers the same features as Claude Code: Bebok's own tools can be offered to a CLI without Bebok's permission hooks, mounted read-only unless you allowed the CLI to write. Claude Code remains the only CLI whose tool calls go through Bebok's permission prompts.
- A collaborator's agent now learns the host's tool allowlist (sent with the session info and repeated in its system prompt), so it knows which host tools it may call instead of guessing.
- A "Shared sessions" button appears in the top bar, next to the version number, while you are joined to a session shared from another Bebok; it opens the list of your joined sessions.

### Fixes

- Fleet fan-out no longer collapses sibling sub-agents onto the same model: within one `fleet` call, tasks are spread over different fleet models (a member whose model is missing from its provider's model list keeps its rostered model instead of falling back to the first member's, and a repeated explicit member is dealt onwards). Saving a fleet member whose model is not in any provider's model list now warns instead of silently mis-routing sub-agents.
- The Codex CLI provider now offers the models your Codex account actually has (read from Codex's own model cache, the same list as its `/model` picker) instead of a fixed, outdated list. "Check available models" and the backend's Test button now ask Codex directly (`codex debug models`), and Test lists the models it found.
- Changing a guest's role in the share dialog no longer fails with an "unknown variant `driver`" error; "Can drive" now grants the collaborator role, and a guest's current role is shown correctly.

### Other

- Engine builds can now use sccache (`RUSTC_WRAPPER=sccache`, auto-detected by `scripts/bebok.mjs` and `check-windows.mjs`, mandatory in CI via mozilla-actions/sccache-action): faster rebuilds of unchanged dependencies, no behaviour change on machines without sccache.
- README screenshots retaken with the expanded sidebar and the share dialog.

## 1.17.3 — 2026-12-10

### Features

- A collaborator's agent now learns the host's tool allowlist (sent with the
  session info and repeated in its system prompt), so it knows which host
  tools it may call instead of guessing.
- A "Shared sessions" button appears in the top bar, next to the version
  number, while you are joined to a session shared from another Bebok; it
  opens the list of your joined sessions.

### Fixes

- Changing a guest's role in the share dialog no longer fails with an
  "unknown variant `driver`" error; "Can drive" now grants the collaborator
  role, and a guest's current role is shown correctly.

## 1.17.2 — 2026-12-10

### Other

- Engine builds can now use sccache (`RUSTC_WRAPPER=sccache`, auto-detected
  by `scripts/bebok.mjs` and `check-windows.mjs`, mandatory in CI via
  mozilla-actions/sccache-action): faster rebuilds of unchanged
  dependencies, no behaviour change on machines without sccache.

## 1.17.1 — 2026-12-10

### Features

- Session sharing: guests can now work together with the host. Turn on
  "Let guests collaborate" in Settings → General (off by default). When it is
  on, a "Working together" panel in the Share dialog and in a joined session
  shows who is there and who is working, which files are locked, and a chat
  between host and guests whose messages can also go to the model's context.
  Files being edited are locked automatically, and when two people's agents
  want the same file, the other side is asked to hand it over, apply the
  change, wait or reject. Switching it off releases every lock at once.

## 1.17.0 — 2026-12-09

### Features

- Explorer: the sidebar has Project and Changes buttons above the file tree.
  Changes lists the files modified in the git working tree; click a file to
  open it, or its crosshair icon to jump to it in the project tree.
- Explorer: Find in Files can search just the folders you pick. Select one or
  more folders in the tree (Ctrl/Cmd+click adds to the selection,
  Shift+click picks a range) and press Ctrl/Cmd+Shift+F, or right-click a
  folder and choose Find in Path. The dialog shows the folders as chips you
  can remove one by one. Clicking a folder now only selects it: expand it
  with the arrow or a double-click.
- Claude Code with Bebok tools: once Bebok's tools are mounted, Claude
  reads, searches, edits and runs commands only through them (code index
  first). Its built-in file and shell tools are switched off, so it no longer
  slips back to its own grep.
- Join a shared session from inside Bebok: paste the share link (or open a
  `bebok://join/…` link, which now launches the desktop app or hands the link
  to the window that is already open) to follow the host's transcript live
  and, as a collaborator, send prompts. The link's guest page also shows the
  transcript live and has an "Open in Bebok" button.

### Fixes

- Session sharing: leaving a shared session now frees your place on the
  host, so leaving and joining again no longer counts as an extra guest
  toward the invite's limit.
- Session sharing: share links always include the secret part after `#`, and
  the guest page escapes the session text it shows.

- Answered questions from the agent now stay where they were asked in the
  chat instead of moving to the bottom of the conversation.
- Session sharing can be turned on again: the "Allow sharing sessions"
  switch in Settings → General no longer fails with a "global-only" error,
  and toggling it keeps your saved ngrok token.
- Settings → General → Session sharing has a field for your ngrok authtoken,
  with a link to get a free one, and shows whether a token is set (from
  settings or the `NGROK_AUTHTOKEN` variable). The card also explains how
  sharing works, and its status now reflects the real tunnel state.

## 1.16.7 — 2026-12-08

### Features

- GitHub Copilot login now offers the device flow as an alternative to the web
  OAuth flow: when the OAuth client secret is empty, the Providers tab shows a
  user code to enter at github.com/login/device instead of requiring your own
  OAuth App with a callback URL. The web flow still applies when the secret is
  set; both need an active Copilot subscription on the GitHub account.

### Fixes

- With Parallel fleet enabled, sub-agents can no longer silently run on a model outside the fleet roster (for example the global default model when none of the fleet models is configured). Bebok now always picks a fleet model, and if it cannot, it refuses to start the sub-agent with a clear error naming the allowed fleet models.
- GitHub Copilot: a token from your own OAuth App (which GitHub's internal
  token exchange rejects) is now used directly against the Copilot API, and
  "check available models" lists each chat model once, without embedding
  models or dated snapshots.

### Other

- The default model, per-agent models, fleet and delegation settings are now
  shared by all projects: they live in the global settings only. Existing
  per-project values are merged into the global settings on first start
  (an existing global value wins, otherwise the most recently changed
  project's value), and changing them from any project updates the global
  setting.

## 1.16.6 — 2026-12-08

### Fixes

- Copilot CLI provider: "check available models" now asks the installed
  `copilot` for the models your account can use today, with `auto` (let
  Copilot pick) first. The old built-in list offered retired models such as
  `gpt-5-mini`, which failed with "Model is not available". New Copilot CLI
  providers start with `auto` selected.

## 1.16.5 — 2026-12-08

### Fixes

- Copilot login failures now show the full reason GitHub returned instead of
  the bare error code, and every failed token poll is written to the Debug tab
  with the client id prefix and the raw GitHub response, so a rejected login
  can be diagnosed without engine logs.
- Copilot login now uses the GitHub web OAuth flow: the Providers tab opens
  the GitHub authorize page in the browser and either waits for the callback
  or asks for the code back, replacing the broken device flow. Fill in the
  OAuth App client id AND client secret in the provider fields, save, then
  log in.

### Features

- GitHub Copilot provider with a device-flow login. The Providers tab shows a
  "Log in with GitHub" button instead of an API-key field: it shows a code,
  opens the GitHub verification page, and polls until approval. The login
  state shows as "Logged in as X" with a logout button.

## 1.16.4 — 2026-12-08

### Fixes

- Parallel tool calls in one Grok or Claude message all show up in the turn.
  Previously only the first call in the message was rendered, so two
  subagents started together looked like one.
- A Grok CLI turn no longer fails when Bebok's system prompt is larger than
  the Windows command line. The short prompt still goes through `--rules`.
  A longer one is written to a file and passed as `--system-prompt-file`.
- A Grok CLI turn now names Bebok's tools the way Grok sees them
  (`bebok_turn__<tool>`) in the system prompt, instead of Claude's
  `mcp__bebok__<tool>`.

## 1.16.3 — 2026-12-07

### Features

- Share a session with a link and a QR code. From the session menu, create an
  invite (15 minutes up to no expiry). Anyone with the link can follow the
  conversation and send prompts until you revoke it. You can require your
  approval for each guest. Turn sharing on in Settings → General → Session
  sharing. The link is public — do not share a session that holds secrets.

### Fixes

- Grok CLI provider (`grok-cli`) no longer cancels every shell call with
  "User cancelled the execution". The engine pre-granted Claude's tool names
  (`Bash`, `Edit`, `Write`), which grant nothing on Grok, so its native
  `run_terminal_command` was never approved in a headless run. The engine now
  pre-grants Grok's own names and denies its mutating tools whenever Bebok's
  tools are mounted, so the shell goes through `bebok_turn__bash`.
- Grok CLI provider (`grok-cli`) no longer burns a turn on its native
  `spawn_subagent` tool. Spawning a subagent needs an interactive approval,
  so every headless attempt ended with "User cancelled the execution".
  The engine now passes `--no-subagents`, so the model answers directly
  instead of trying.
- Grok CLI provider (`grok-cli`) no longer fails with "Claude Code reported
  an error (error_during_execution)". Two causes: the engine scrubbed
  `XAI_API_KEY` / `GROK_API_KEY` from the CLI child's environment, so `grok`
  ran unauthenticated, and the real cause ("Not signed in…") was hidden
  because Grok reports failures in an `errors` array that the error message
  ignored. Both are fixed — the keys are forwarded like the Claude ones, and
  the `errors` text is now shown.
- Claude Code and other agentic CLI providers no longer invent a
  `spawn_subagent` tool. The orchestrator and hub presets described the
  `task` / `fleet` tools, which a CLI session never has, so the model
  hallucinated a replacement. For CLI sessions those delegation paragraphs
  are now removed and replaced with a note that the work is done solo.
- Claude Code sessions now reach the project through Bebok's own tools.
  When Bebok's tools are mounted, Claude Code's built-in Read, Grep, Glob
  and LS are withheld, and the system prompt tells the model to use the
  `mcp__bebok__*` tools for files, search and shell. Previously the model
  could still fall back to its own file tools and skip Bebok's engine.
- Grok CLI provider (`grok-cli`) sessions now reach the project through
  Bebok's own tools too. On `grok` 1.0.104 or newer, each turn loads a
  temporary plugin that mounts Bebok's tools (read-only unless the provider
  may write). Grok's built-in `read_file`, `grep` and `list_dir` are
  withheld, and the system prompt tells the model to use the
  `bebok_turn__*` tools. Profile mode `user` is unchanged.
- Claude Code and Grok CLI providers now check that Bebok's tools can reach
  the next turn. "Add as provider" and "Test" on the CLI agents card run the
  check and show each requirement: the binary, the flags (Claude Code needs
  `--mcp-config` and `--settings`) or the version (Grok needs 1.0.104 or newer),
  and whether `bebok-server mcp` answers the MCP handshake. Nothing is written to
  the CLI's own configuration; a failing check says what to update.
- Opening a PDF, Word, Excel, PowerPoint, ODT, EPUB or RTF file in the Explorer
  shows its text, read-only, page by page. A scan with no text layer says so
  instead of showing an empty editor. The same extraction is what the agent
  reads when you attach one of those files.
- The Debug view can copy the request and response JSON of a call.

## 1.16.2 — 2026-12-07

### Fixes

- Claude Code (and other agentic CLIs) now actually uses Bebok's tools. The
  agent instructions named the tools as `read_file` or `code_index_search`,
  but inside the CLI they are called `mcp__bebok__read_file` and so on, so
  the CLI could not find them and fell back to its own Read, Grep and Bash.
- The browser console check no longer occasionally comes back empty for a
  page that logged warnings or errors right as it loaded.

## 1.16.1 — 2026-12-07

### Fixes

- Autocomplete in the Explorer editor is much faster. The first suggestions
  appear right away instead of after a second-long project scan, because the
  project is now indexed in the background as soon as the Explorer opens.
  Later suggestions come back in a few milliseconds and keep up while you
  type.
- Autocomplete suggests only symbols from the same language as the open
  file, so a Rust file no longer gets TypeScript or PHP names. After `.`,
  `->` or `::` it lists members (fields and methods) and shows the open
  file's own members first.

## 1.16.0 — 2026-12-06

### Features

- Autocomplete in the Explorer editor now works like in Lapce: suggestions
  match fuzzily (`gtUsr` finds `getUser`), the matched letters are shown in
  bold, each item has a coloured kind icon, and a panel next to the list
  shows the signature and file of the selected item. Typing `.`, `->` or `::`
  opens member suggestions right away. Backspace widens the list again
  instead of closing it, Ctrl+N / Ctrl+P move the selection, and moving the
  caret out of the word closes the popup.
- Debug PHP with Xdebug, the way PhpStorm does it. Turn it on in
  Settings → General → Xdebug, press Listen and send a request with Xdebug
  enabled. Click a line number in a PHP file in the Explorer to set a
  breakpoint. When the script stops, the line is highlighted and the Debug
  window at the bottom of the Explorer shows the call stack, variables you can
  expand, watches, an Evaluate box and the script output. Resume and step with
  the toolbar or with F9 / F8 / F7 / Shift+F8. Breakpoints can have conditions
  and can be switched off without deleting them. Path mappings cover ddev and
  Docker (`/var/www/html` → project). For a remote server, Bebok opens an SSH
  tunnel while it listens. Agents can debug alongside you with the new
  `xdebug_*` tools. The Debug window is also available as a panel in the chat
  side drawer. See `docs/xdebug.md`.
- OpenAI Codex CLI can now be a provider, next to Claude Code and Grok. If
  `codex` is installed, Settings → Providers → CLI agents finds it; press
  "Add as provider" and pick `codex-cli/<model>`. Sign in with `codex login`
  or set `OPENAI_API_KEY`. Codex runs read-only by default; with "allow
  write" it may edit files inside the project only. Image attachments are not
  passed to Codex yet.

### Fixes

- The code index no longer stops working after a single failed update
  (common on Windows when an antivirus briefly locks a file): it keeps
  answering from the last good state and retries on its own.

## 1.15.0 — 2026-12-03

### Features

- A short guided tour introduces the app on first launch: project picker,
  new session, session list, command palette, navigation, updates and the
  chat panels. It then opens Settings by itself and points at the real
  controls: save a provider before you test it, add Claude Code / Grok CLI
  as a provider, the agent types, tools, skills and code intelligence. Once
  a provider with models is saved it also shows how to pick a model for the
  code, ask, plan and orchestrator agents and how to add the orchestrator's
  sub-agents. Replay it any time with the `?` button in the top bar or
  "Show the tutorial" in the command palette (Ctrl/Cmd+K).
- File paths mentioned in chat are now checked against the project before
  they become links. A path the agent writes relative to the wrong directory
  (`template/sf/kawy/listing.phtml` instead of
  `app/design/frontend/.../template/sf/kawy/listing.phtml`) is resolved to the
  real file, and a mention that matches nothing stops being clickable instead
  of opening "Cannot open …". A path with several matches opens the best one
  (dotted underline, the alternatives in the tooltip); a directory mention
  opens it in the system file manager.
- File links jump to the line they mention. Chat understands the usual ways
  of pointing at a line - `question_tool.rs:23`, `a.rs:23:5`, `Foo.cs(23,5)`,
  `a.py#L23`, `a.rs line 23`, `File "a.py", line 23`, `a.php on line 9`,
  `line 23 in a.rs` (also "linia 23", "Zeile 23", ...) - and a file name with
  a line is clickable even without a folder in front of it. A click opens the
  file in Preview scrolled to that line and highlighted; Ctrl/Cmd+click opens
  it in the Explorer editor with the caret on the line. Go to File
  (Ctrl/Cmd+Shift+N), the Preview "Open file…" picker and `#L23` links inside
  previewed markdown accept the same forms, and "Open in Explorer" from
  Preview keeps the line.
- Code blocks in chat and in the Preview panel have a copy button, and so do
  shell commands, HTTP routes, env vars, package names and path chips. The
  copied text never includes the `$` / `>` prompt glyph.
- The last tool call's command/arguments/output and your own messages have a
  copy button too.
- Right-click a session in the sidebar to copy its title, id or directory,
  open it in the Bebok Explorer, or reveal the folder in the system file
  manager.
- The code index is built into Bebok. Nothing to install per project any
  more: `code_index_status` / `code_index_search`, the Find in Files ranking
  and the auto-refresh after edits work out of the box, also in MCP mode.
  Settings → General → Code intelligence has a Code index switch (on by
  default); turning it off removes the tools and their prompt section.
  Searching by part of a file name now works, and searching with an
  extension filter returns up to the full limit of results.

### Fixes

- The code index no longer rebuilds itself from scratch on every launch and
  project switch. Only files changed since the last run are re-read, an
  unchanged project costs no disk writes, and a busy index (for example while
  a second Bebok process uses it) is retried instead of being reported as
  disabled. Switching projects and loading Settings no longer stall while it
  works.

- "Open in Bebok Explorer" on a sidebar session now opens that session's own
  folder. It used to fall back to the last directory the engine remembered
  (the project root) and, when the session ran in a git worktree, was
  immediately snapped back to the project root; the empty file path also
  produced a `400: not a file:` error. Opening the Explorer while it is
  already on screen now switches directories too, instead of ignoring the
  click.
- `ask_user` no longer strands a turn when its prompt is missed. The question
  is re-published every few seconds while it waits (clients ignore the
  repeats), the question popup re-checks the engine whenever the event stream
  reconnects, and a standalone Bebok MCP server without an attached engine now
  answers "ask_user is unavailable here" instead of blocking for fifteen
  minutes and then reporting "aborted".

### Other

- New engine endpoints `POST /fs/resolve` (map path mentions onto project
  files) and `POST /fs/reveal` (open a project folder in the OS file
  manager).
- New engine endpoints `GET /code-index/status`, `POST /code-index/search`
  and `POST /code-index/rebuild`; the old `/plugins/bebok-index/*` routes
  forward to them for one release. A leftover `.bebok/plugins/bebok-index/`
  install is ignored (not deleted) and `bebok-index` can no longer be
  installed as a plugin. The index now lives under
  `<data dir>/bebok/code-index/` and is built once from scratch after the
  update.

## 1.14.0 — 2026-12-02

### Features
- **config**: global-only providers, scope-based raw JSON editor (77cb3e3)

### Other
- update README to 1.14.0 (git panel, gutter, global providers, MCP bridge) (9d335b5)
- release 1.13.3 (#53) (5777e2a)
- release 1.13.3 (a2247af)
- release 1.13.2 (d8dca17)

## 1.13.3 — 2026-12-02

### Features

- Providers are now shared by all projects: provider settings (and the
  top-level `api_key`) live only in the global config. Provider settings that
  were stored per project are moved into the global config automatically on
  first start; "check available models" now saves to the global config too.
- The Settings raw JSON editor works again and shows the stored config scopes
  (`global` / `project:<dir>`).

### Other

- Removed the import of old `config.json` files ("Import bebok to DB" button,
  `POST /config/import-to-db`) and the leftover file-config tables; a
  `.bebok/config.json` in a project is now an ordinary file.

## 1.13.2 — 2026-11-27

### Fixes
- **explorer**: accept snake_case hunk fields from engine file/diff (da27c01)

### Other
- release 1.13.1 (#51) (e3ec97c)

## 1.13.1 — 2026-11-27

### Features

- New read-only **Git** panel in the right drawer: the working tree status
  grouped into staged / unstaged / untracked files, the local branches with
  their upstream and ahead/behind counts, and the recent commit log. Clicking
  a commit opens its unified diff in an overlay. Nothing in the panel changes
  the repository yet — staging and committing come later.
- The **Git** panel is now fully interactive: stage / unstage (per file and
  bulk), commit (with amend), soft / mixed / hard reset, stash push / pop /
  apply / drop, checkout, branch create / rename / delete, cherry-pick with
  conflict banner, remotes with fetch / pull / push, config get / set,
  clone with project registration, tool detection (`git` / `gh` / `glab`)
  and a guarded `gh` / `glab` forge runner, plus a hand-rolled branch graph
  and live refresh on every change.

### Fixes

- CLI providers now follow the session agent's write access: `code` / `debug` /
  `orchestrator` (and file-based agents without a `write_file` / `edit_file`
  deny rule) run the CLI with `--permission-mode acceptEdits`, while `ask` /
  `plan` / `hub` keep `--permission-mode plan`. Previously every CLI turn
  started in plan mode unless `extra.allow_write` was set in config.
- The `ask_user` dialog no longer gets stuck when the model sends `questions`
  as a JSON-encoded string: the engine parses it instead of failing the turn.
- The question dialog recovers a missed `question.asked` event: it asks the
  engine for pending prompts (`GET /session/{id}/question`) whenever the
  active session changes, so a blocked turn always shows its dialog.
- Sub-agent model fallback prefers a fleet member whose agent matches the
  child (an `ask` task no longer inherits a `code` member's model when
  `models.ask` is not configured).
- Heterogeneous `fleet` tasks with `agent` but no `member` are dealt
  round-robin from the configured members of that agent (three `ask` tasks
  run as ask-1, ask-2, ask-1), so sibling tasks spread across the roster.
  The model always comes from the orchestrator's fleet config.

## 1.13.0 — 2026-11-25

### Features

- Bebok now has an embedded SQLite database (`bebok.db` in the data folder)
  with WAL mode, foreign keys and versioned schema migrations. Schedules and
  batch jobs are the first data stored in it.
- Explorer workspace is now persisted per project in the database
  (`GET/PUT /fs/workspace?directory=` backed by `explorer_state`), so open
  tabs and layout survive engine restarts.

- Context compaction now shows a confirmation dialog before compacting (summary, kept messages, fork note) with Compact / Cancel / Send without compacting actions.
- Context compaction settings moved to Settings → General: "Kompaktowanie kontekstu" card with "Proponuj kompaktowanie, gdy kontekst sie zapelnia" toggle and threshold (50–99, default 85).

### Fixes

- Scheduled tasks and batch jobs are stored in the Bebok database. Batch jobs
  survive an engine restart, and a scheduled run that was interrupted by a
  restart is shown as failed instead of staying "running". Re-enabling a
  paused schedule no longer fires a run that came due while it was off; it
  waits for its next time slot. Existing schedules are imported once.
- The question dialog (ask_user) now sends answers in the format the engine
  expects, so Submit and Skip actually close the dialog instead of showing
  "Could not send your answer". Skip (and a Submit that hits a question the
  engine no longer knows, e.g. after a restart) always dismisses the dialog
  so it can never block the composer forever.

## 1.12.1 — 2026-11-25

### Features

- When the agent needs a decision, it can now ask you a question in a dialog
  (single or multiple choice, with an optional free-text answer). Submit sends
  your answers back and the Q&A stays in the transcript; Skip or Esc lets the
  agent continue without an answer. Sending messages is paused while a question
  is open.
- The Explorer editor now has tabs. Each opened file gets its own tab with a
  dirty dot for unsaved edits; switching tabs keeps your unsaved text. Close a
  tab with its ×, a middle-click or Ctrl/Cmd+W, and cycle with Ctrl/Cmd+Tab.
  Closing a tab with unsaved edits asks you to save first. Open tabs are
  remembered per project and come back when you return to it (up to 20).

### Other

- Go to definition in PHP no longer guesses file paths from Magento 1 / PEAR
  class names (`Vendor_Module_Class` → `vendor/module/class.php`). Namespaced
  classes, `use` statements and `extends` clauses still resolve as before.

## 1.12.0 — 2026-11-24

### Features
- scrollbar, minimap and /btw command (c41f5e6)

### Other
- 1.11.0 (#47) (396a64a)

## 1.11.0 — 2026-11-18

### Features
- Grok backend, mid-turn injection, scope-aware go-to-definition (#46) (14f1de3)
- **cli**: CLI parity — managed profile, permission hooks, resume, transport-aware prompt, docs + Settings UI (#44) (d1370b5)

### Other
- release 1.10.0 (d462eb7)

## 1.10.6 — 2026-11-18

### Features

- Claude Code turns now run with a **managed Bebok profile** by default (`providers[].extra.profile`: `bebok`, `user` or `isolated`). Bebok writes the profile's settings, MCP config, system prompt and agents once per instance and rewrites them only when their inputs change. Permissions map from Bebok's own rules, `yolo` becomes `acceptEdits` (never `bypassPermissions`), and co-author trailers and auto-updates are switched off. `extra.profile_overrides`, `extra.system_prompt_mode` and the project files `.bebok/cli/claude/settings.json` and `system.append.md` customise it, and forbidden keys are rejected with a config error. Bebok checks which Claude Code flags the installed binary supports before using them, and the probe now reports those flags. `GET /cli/profile/{provider}` previews the generated files without any tokens.

- Settings → Providers shows a **Profile** picker for Claude Code providers: Bebok (managed), your own Claude Code settings, or Isolated, which needs its own login. **Show generated profile** lists the files Bebok would write for the next turn, the profile folder with a copy button, the extra CLI arguments, the probed flags and the detected Claude Code version. The preview reads the saved configuration, so save your changes first.

- **Go to File / Class / Symbol** in the Explorer, IntelliJ-style: Ctrl/Cmd+Shift+N finds any project file by a fuzzy name (`fif` finds `find-in-files.ts`, `views/expl` narrows to a folder, `app.ts:42` opens at line 42), Ctrl/Cmd+N finds classes, structs, interfaces, traits and enums by camel humps (`FiF` → `FindInFiles`), Ctrl/Cmd+Alt+Shift+N finds any symbol, and pressing Shift twice searches everything at once. Tab switches between the tabs; an empty query lists recently opened files. In a regular browser tab Chrome keeps Ctrl+N / Ctrl+Shift+N for itself, so use Shift Shift or the **Go to file** button there (the desktop app gets every shortcut).
- The Explorer has an IntelliJ-style **navigation bar** above the editor showing the open file's path (`project › src › app › file.ts`). Click a folder to list its contents, or click the file name to list the files next to it. Arrow keys move through the list (→ opens a folder, ← goes up), typing filters it, and Enter opens the file. Double-click a segment to reveal it in the tree; Alt+Home jumps to the bar from the keyboard.
- The left sidebar is now drag-resizable: grab its right edge and drag (190–560 px, remembered across restarts). The right drawer's resize handle is easier to hit — it used to be half-clipped by the panel edge, leaving a 3 px strip — and both handles highlight on hover while dragging.
- Ctrl/Cmd+Shift+F in the Explorer opens a **Find in Files** dialog, IntelliJ-style: search the whole project as you type, with Match case / Words / Regex toggles and a file mask (`*.ts, !*.spec.ts`). The **Text** tab lists every matching line, the **Symbols** tab lists functions, classes, methods and types whose name contains the query (Rust, TS/JS, PHP, Go, Python). Use the arrow keys to move through the results and see the surrounding code in the preview below; Enter opens the file at that line. When the code index plugin is installed, it puts the most relevant files first.
- Explorer files now open straight in the editor, with syntax highlighting kept while you type (Save and Discard changes sit in the header; Markdown and HTML files get a Preview toggle). Ctrl/Cmd+click a function, method, class, struct, interface, trait, enum, type or constant in a Rust, TypeScript/JavaScript, PHP, Go or Python file to jump to its definition, PhpStorm-style — the file opens at the right line, several matches show a picker, and Alt+← goes back. Switching files with unsaved edits now asks whether to save them first. Right-clicking in the editor opens Bebok's own menu (Go to definition, Cut, Copy, Paste, Select all, Find, Save) instead of the desktop app's native webview menu.
- The Explorer is now a small IDE: right-click a folder for New file / New folder, a file for Rename / Delete (with a confirmation modal, recursive checkbox for non-empty folders) and Copy relative path; the pane header offers Reveal in tree. Editing tracks unsaved changes (a dot in the header and the tree row) and Ctrl/Cmd+S saves. Engine side: new `POST /fs/file`, `POST /fs/dir`, `DELETE /fs/path` and `POST /fs/rename` endpoints with the same path-guard and config protection as the existing file routes.
- Right-click context menus across chat, Explorer, terminal, debug log and settings: one DOM overlay shared by the web and Tauri builds (no native-menu plugin, identical look and behaviour everywhere), with per-view providers (`client/src/views/*/[view].menus.ts`) — Explorer rows offer Open / Open in preview / Edit / Copy path / Copy file name, terminal tabs and process rows offer switch / copy / close / stop, chat messages offer copy / roll back, debug rows offer copy / filter-by-this, settings raw JSON offers copy / paste / format. See `docs/context-menu.md` (includes the proposed IDE follow-ups for the Explorer: new file/folder, rename/delete, reveal in tree, ask-agent-about-file).
- A CAPTCHA or anti-bot page no longer stops the agent dead: the new `browser_solve_captcha` tool opens that URL in a **visible** browser window, waits while you click through the challenge (up to five minutes) and then hands the page back to the agent, which continues there with the cookies it just earned instead of hammering the blocked API in a loop. The agent is told about it in its prompt, so when `fetch` or a search server answers with "verify you are human" it asks for help instead of retrying.
- Bebok can now act as an MCP server for other agents: run `bebok-server mcp --project <dir>` (for Claude Code: `claude mcp add bebok -- bebok-server mcp --project <dir>`) to give them Bebok's tools, including the code index, AST search and code graph. In this mode Bebok's own permission rules are skipped and the connecting agent decides what to allow; add `--read-only` to offer only tools that do not change anything, or `--exclude bash,ssh` to hide specific tools.
- The Bebok Companion browser extension now runs in Firefox as well: `npm run extension:firefox` builds `dist/firefox-extension/` from the same sources with a Firefox manifest (background event page instead of an MV3 service worker, gecko id), and remote piloting installs a keepalive alarm so a suspended background page picks the heartbeat and the command loop back up.

- Claude Code CLI turns now pass through Bebok's permission gate instead of running unasked: the managed CLI profile calls `bebok-server cli-hook <event>` before and after every tool call, so a `claude` that wants to run a shell command or edit a file is checked by the same rules, the same Jev auto-decider and the same popup as a Bebok tool call (each call is scoped as `cli:Bash(…)` / `cli:Edit(…)`, so your `bash(…)` rules never silently authorise a command line the CLI assembled). Files the CLI edits are snapshotted first and show up in the Changes panel, and the hook answers `deny` rather than allowing a call it could not check when Bebok is unreachable or the answer takes too long. The hook credential is a short-lived token per turn, valid only for that session, only from this machine.
- Claude Code conversations now continue where they left off: the CLI keeps its own conversation, so a follow-up message sends only the new messages instead of replaying the whole transcript. Bebok resumes the CLI session only while the model, the system prompt and the CLI profile are unchanged; switching any of them, forking, compacting or truncating the chat starts a fresh transcript. If the CLI has lost the saved conversation, Bebok sends the full transcript once instead of failing the turn.

### Fixes

- A delegated sub-agent driven by the Claude Code CLI can run tools again: `task` and `fleet` children were started without the hook credential, so every `Bash`, `Read` or edit they attempted was refused and the turn ended with "Claude Code could not run: …". Each child now gets its own turn token — scoped to the child's session and revoked when its turn ends — so its tool calls go through the same permission gate, popup and change tracking as everything else.
- The engine address shown in the sidebar footer and on the Start screen now includes the capability token (`http://127.0.0.1:38117/?token=…`). **Open in my browser** is now a button next to **Open in window** in the Browser panel, and it always hands the browser an authenticated address: `?token=…` for a page on the engine itself, `?engine=<url+token>` for a page on Bebok's own address (the agent browsing the app's own UI), so the tab it opens is never a 401 or a disconnected copy of Bebok.
- The image attachment counter under the composer no longer prints a literal `{n}`: it reads "3/5 images — ready to send" and is translated in every language.
- Ctrl+Z / Ctrl+Y (and Ctrl+Shift+Z, Cmd on macOS) now undo and redo in every text field — the Explorer editor, the chat input, settings. Typing is undone word by word, and opening another file starts a fresh history.
- "Open in preview" in the Explorer now actually shows the preview: it opens as a column next to the editor, follows the file you open and refreshes after you save. Before, it only prepared the Chat screen's side panel, so nothing visible happened in the Explorer.
- Right-click on a tool call no longer shows the webview's native Back/Forward/Reload menu: the `chat.tool` provider (Copy tool output / Copy tool input) is now wired to every tool row, the directive always suppresses the native menu even for unknown provider ids, and a document-level fallback swallows the native menu on plain areas too (text inputs keep theirs).
- A session or sub-agent running through the Claude Code CLI can now actually run commands and builds: in `allow_write` mode Bebok asked for `acceptEdits` but pre-granted nothing, and a non-interactive `-p` turn has nobody to answer a permission prompt — so `Bash` was denied every time and the CLI quietly re-read the project instead of working. The shell and file tools that mode covers are now granted explicitly (still no `bypassPermissions`, and read-only turns grant nothing).
- An orchestrator sub-agent driven by a CLI no longer gets killed for "being silent" while it is working. The watchdog judged progress by Bebok tool calls, which a CLI never produces (its tool use is shown as text), so a busy child looked frozen: it was restarted after one minute, and because the restart cancelled the child's own abort token the respawned turn aborted instantly, burning every retry and failing the sub-task. Progress is now also measured by transcript activity, and a restart cancels only the attempt it is replacing.
- Claude Code CLI sessions are more reliable and more accurate: when the installed CLI supports it, the prompt is sent over stdin instead of the command line, so long prompts no longer hit the OS argument limit, and attached images reach the CLI as real image blocks (older CLIs keep the previous behaviour). Replies stream token by token when the CLI supports partial messages, without the text appearing twice. A failed CLI turn (error, max-turns limit, denied permissions) now shows a readable error or status message instead of an empty answer. The context meter uses the prompt size the CLI reports, and CLI model names such as `opus` or `claude-opus-5` resolve to their real context window instead of a 64k default.
- The system prompt is now transport-aware: a turn running through an agentic CLI without Bebok tools no longer receives sections describing tools it cannot call (AGENTS.md/skills, host OS/bash, verification, code map/graph, code index, delegation), while the build & test policy is always included.- Claude Code tool calls now appear as native tool rows: each `tool_use`/`tool_result` pair from the CLI is shown as a tool card with input, output and diff (for edits), marked "executed by Claude Code" and without a retry button. When the session is sent to an HTTP model, those rows are rendered as plain text (`[Claude Code ran …]`) so no orphaned `tool_use` is sent to the API. Each row is paired by `tool_use_id` from the CLI's own event stream, and a duplicate id is shown once.

### Other

- Delegation is now a coordinator-only capability: only the `orchestrator` (and the `hub` operator preset) receives the `task` tool, the fleet/supervision tools and the delegation prompt section, so a plain `code`/`debug`/`ask`/`plan` session is no longer told how to fan out. A delegated sub-agent never gets any delegation tool and its prompt now opens with an explicit `## Sub-agent` section stating that it works on one delegated part, that the user is not talking to it directly and that `task`/`fleet`/`task_*` are absent by design.

## 1.10.0 — 2026-11-04

### Features

- Run a session (or a delegated sub-agent) through **Claude Code CLI** instead of an API key: add a provider with `"kind": "cli"` and pick a `claude-cli/sonnet`-style model — Settings → Providers now detects installed CLI agents, shows their version and offers one click to add them. The CLI edits files only if you explicitly enable `allow_write` (off by default, and Bebok warns that its own permission rules and the Changes panel do not cover CLI edits). Adding another CLI (codex, gemini, aider, opencode) is one file in `bebok-cli-agents/src/backends/` — see `docs/cli-agents.md`.
- New `ssh` tool: a remote server is now one persistent SSH session instead of a fresh `ssh host "cmd"` per command. `connect` logs in once (key/agent auth when available, otherwise a password dialog in the chat — the password is handed straight to the `ssh` process and never stored or shown in the transcript), `run` executes commands in that same remote shell so the working directory, exports and shell state persist between calls, and `close`/`list` manage the open sessions. Commands that need root (`sudo ...`, or `sudo: true`) are asked for the sudo password in the chat — once per session, reused afterwards, forgotten the moment the host rejects it — while hosts with NOPASSWD sudo are detected at connect and never prompt. `connect` also takes `options` — any extra `ssh` flags exactly as on the command line (a bare `Key=Value` becomes `-o Key=Value`), so you can force a method such as `PreferredAuthentications=password` on hosts where an agent full of keys trips `Too many authentication failures`. Open sessions are also visible at `GET /ssh`.
- AST search (`code_ast`) now also covers PHP (`.php`), JavaScript (`.js/.jsx/.mjs/.cjs`) and Python (`.py`) files — not just Rust and TypeScript. Functions, classes, methods, interfaces, traits and enums in those languages are found structurally (by AST node, not regex), with the same `name_regex` / `path_regex` filters.
- The Bebok Companion extension can now switch to another of your open tabs: the new `switchTab` command (`POST /browser/remote/switchTab` with the tab id from `tabs`) activates that tab and focuses its window, so every following command — click, type, screenshot — runs on the tab you picked instead of only on whatever was active.
- OpenCode Zen now goes through the Responses protocol for every request (`POST https://opencode.ai/inference/v1/responses`, like the official CLI) instead of Chat Completions on the retired `/zen/v1` endpoint — free-tier models answer again, and stale `https://opencode.ai/zen/v1` configs are auto-migrated to the new base URL.

### Fixes

- The right-drawer **Batch** panel now lists the session's batch jobs: it was never loading them, so a prompt sent to a `:batch` model opened an empty panel and a running job looked lost. The panel starts the list itself from the visible session, re-reads a running job every 15 s (a batch job genuinely sits with the provider for minutes, and one missed `batch.*` event used to leave it stuck at `running 0/1` until a manual refresh), and shows how long the job has been waiting.
- The Debug log's expanded LLM-call JSON no longer paints over the log rows below: the calls panel scrolls internally instead of overflowing.
- The SSH password dialog now actually appears: the engine emitted `requestId` while the client read `requestID`, so every password prompt was silently dropped and a login waited the full five minutes. The dialog is also a viewport overlay (it was rendered inline at the end of the transcript, below the fold on a long chat), and forcing a password no longer breaks the connection — the `-o PreferredAuthentications=...` flags are passed to `ssh` instead of being sent as the remote command (`bash: - : invalid option`).

### Other

- The `ssh` tool can now be switched off (Settings → Code intelligence, or `"ssh": { "enabled": false }`) so its schema and description are not sent with every request in projects that never touch a remote server. On by default; a project or global layer can flip it and the change applies to the next turn.

## 1.9.3 — 2026-10-07

### Fixes

- The Chrome extension's Options page no longer fails every action with "Receiving end does not exist": the background service worker now actually serves the messages the popup and Options send (`Test connection`, `Search local Bebok`, remote-piloting status, `Ask`), so testing the connection, asking about the page and the right-click "Ask Bebok about selection" entry work again. Port scanning also finds a token-protected engine (the `/version` probe now carries the token) instead of reporting "No engine found in scan range", and "Search local Bebok" no longer saves an Engine URL with a stray empty `&token=` appended.

- OpenCode Zen models that refuse Chat Completions (`muse-spark-1.2-contributor-free`, `muse-spark-1.3-contributor-free`, `longcat-2.5-preview-free`) now answer from Bebok instead of failing with `400 Model does not support this protocol`: those three free models are sent through the Responses endpoint (`/responses`), exactly like the official OpenCode CLI, while every other model keeps the Chat Completions path unchanged.

- Unchecking a skill in the session panel (or Settings → Skills) no longer re-enables a previously unchecked one: skill toggles are now merged into the `skills` config section instead of replacing it, so each switch sticks to its own skill.

## 1.9.2 — 2026-10-02

### Features

- Sending a chat prompt with a `:batch` model no longer fails with a 400: the prompt is queued as a Batch API job (toast + marker in the transcript, progress in the Batch panel) while the session stays responsive.
- New `task_report` supervision tool: the orchestrator can now read what a sub-agent actually did — its tool-call work log, the files it changed and its last output — straight from the child transcript. Called after `task_cancel` (or on any aborted/errored child, whose result carries no report text), it lets the re-task brief build on the partial work instead of repeating it; the orchestrator prompt, the delegation policy and the `task_cancel` result all point at it.

### Fixes

- OpenCode Zen free-tier gate (oh-my-pi bisection, `312022151125/oh-my-pi#1` → `can1357#12306`): `opencode/*` requests now send the canonical `opencode/<version>` User-Agent, pad tool-less bodies with inert `bash`+`read` stubs (`tool_choice: "none"`), and scope a `403 FreeTierError` denial as model policy instead of an auth failure — free models (e.g. `opencode/mimo-v2.6-flash-free`) work from Bebok like in the oh-my-pi client.
- Chat turn rejects `:batch` models up front with a hint (use the Batch panel or the same model without the suffix) instead of sending them to `chat/completions`, where OpenRouter answers `404 ... cannot be used with the chat/completions endpoint`.
- Batch-only models are tagged with a `batch` badge and tooltip in the model picker so they are not mistaken for chat models.
- Batch jobs now use OpenRouter's native batch API (inline `requests` in a single `POST /batches` call) instead of the legacy file-upload flow — `:batch` models no longer fail with `404 ... cannot be used with the chat/completions endpoint`.

## 1.9.1 — 2026-09-29

### Features

- New built-in provider **OpenCode Zen** (`opencode/*`, base URL `https://opencode.ai/zen/v1`, OpenAI Chat Completions, `OPENCODE_API_KEY`): appears in the Providers settings catalog and accepts the gateway model ids (e.g. `opencode/claude-opus-5`, `opencode/gpt-5.5`, `opencode/deepseek-v4-pro`).

### Fixes

- Plugin update is refused while the plugin process is running (disable it first), with a localised message; universal archives with a `sh -c` shim entrypoint are now correctly detected as installed.

### Other

- Orchestrator prompt now carries a parity guard: when it runs behind an external harness that pasted the prompt as plain text (no `fleet`/`task_status`/`task_wait`/`task_cancel` in the function schema), the model works subtasks itself and says so instead of hallucinating delegation calls.
- Agent prompts now teach the full code-navigation chain (project code map → module dependency graph → `code_ast` → full-text index → `grep`/`glob`) instead of pushing the code index as the mandatory first step — models should orient via the map/graph/AST before reaching for index search.

### Features

- New `before.permission.ask` plugin hook (`PermissionAskHook`): when the permission gate says "Ask", the gate first consults the `bebok-jev` dynamic plugin (lazy-registered from its declaration + slot dir) via a `decide` action; a confident `allow`/`deny` answer short-circuits the user popup, anything else falls through to the popup as before.

## 1.9.0 — 2026-09-28

### Features

- OpenRouter batch models (`:batch` suffix) now work via a new async Batch API: submit a bulk job with `POST /session/{id}/batch`, track it in the new right-drawer Batch panel (live progress via `batch.*` events, per-item results, cancel), without blocking the interactive chat turn. Endpoints: `GET /session/{id}/batches`, `GET /batch/{id}`, `POST /batch/{id}/cancel`.

## 1.8.6 — 2026-09-25

### Features

- Agent prompts now steer the model to use `code_ast` before `grep` for structural questions ("where is X defined", "who implements trait Y", "functions returning T"), with copy-pasteable call examples — previously the tool was documented but models defaulted to regex `grep` out of habit.

### Fixes

- `code_ast` filters (`name_regex`, `path_regex`, …) are now also accepted flat at the top level of the tool arguments, not only nested under `filters` (nested wins on conflict) — previously flat keys were silently dropped and the query returned unfiltered results.
- `code_ast` applies `path_regex` before the `max_files` cap (and returns files in sorted order), so a path-filtered query can no longer miss matches that fall beyond the cap; the response now echoes the search `root`, reports `scanned_files`, and sets `truncated` when `max_files`/`limit` cut the result set short. Default `ast_search.max_files` raised from 500 to 2000.
- `code_ast` is no longer gated by a `bebok-ast` plugin declaration (a built-in tool needs no plugin file): only `ast_search.enabled` in `.bebok/config.json` controls it.
- `code_ast` `path_regex` now matches against `/`-normalized relative paths, fixing path filtering on Windows (where separators are `\`).
- Ask/Plan prompts now document that `code_ast` filters are also accepted flat at the top level.
- Tool outputs are scrubbed for secrets (`api_key` assignments and known vendor token prefixes like `sk-or-v1-`, `sk-ant-`, `sk-`, `ghp_`, `AKIA`) before they enter the session transcript, so API keys can no longer leak into the next LLM request (previously blocked downstream by the provider's content filter with a 403).
- Secrets are additionally scrubbed when the provider request is built (message content, tool results, tool-call inputs, text parts), so sessions whose persisted transcript already contains an API key no longer send it to the model. The on-disk transcript is left untouched.
- Fixed `fetch` failing on Qwen free models via OpenRouter (`400 ... more than one JSON reading of the same emitted value`): the `json` body parameter now declares `type: object` instead of accepting any JSON value. For arrays or raw payloads, send a JSON string via `body`.

## 1.8.5 — 2026-09-24

### Fixes

- Fixed the code index never rebuilding after file writes: the auto-rescan plugin now lazily registers `bebok-index` from disk before invoking the rebuild, instead of silently skipping it after every engine restart.
- Switching projects (and launching Bebok) now replays a programmatic disable→enable of the project's enabled plugins before rebuilding the code index — the same toggle that manually revives a stale index.
- The right-drawer Explorer panel now follows the current project's directory instead of the open chat session's directory.
- Rebuild and refresh the code index when Bebok starts and whenever the current project changes.
- Reload the Settings screen and its code-index card when the project changes while Settings is open.
- Reload the plugin list, Explorer tree, Terminal tabs and the Stats "current" scope when the project changes while those screens are open.

### Features
- The chat composer now accepts pasted, dropped, or picked UTF-8 text files alongside images. Text attachments are validated, shown in the transcript, and supplied to the model as clearly delimited file content; native Ctrl/Cmd+Z and Ctrl/Cmd+V remain available in the prompt.
- Desktop (Tauri) composer attachments: OS file drops are read through the window's native `drag-drop` event (the webview never populates HTML `dataTransfer.files`), image paste falls back to the async Clipboard API when `clipboardData` arrives empty, and the prompt field is focused after navigation so native Ctrl/Cmd+Z works immediately.
- AST-aware structural search (`code_ast`): find `impl Trait for X`, structs with specific derives, functions returning a given type, annotated items, and test functions across Rust and TypeScript files. Opt-in per project via `ast_search.enabled = true` in `.bebok/config.json`.
- Module dependency graph: when `code_graph.enabled` is true in the project config, Bebok scans Rust `use`/`mod` declarations into a per-project graph (`.bebok/code_graph.json`) and injects a summary into the system prompt. Agents can query it via `code_graph_depends` (what a module imports), `code_graph_dependents` (reverse dependencies) and `code_graph_impact` (change blast-radius analysis). Inspect via `GET /code-graph`, force a rescan via `POST /code-graph/regenerate`. Off by default.
- Pre-computed code map: when `code_map.enabled` is true in the project config, Bebok generates a concise directory-to-description map and injects it into the system prompt so the model immediately knows "what is where" without file-system exploration. Manual overrides via `code_map.overrides`, size cap via `code_map.max_tokens`, scan depth via `code_map.max_depth`, cache in `.bebok/code-map.json` (stale after 24 h, regenerate on demand via `POST /code-map/regenerate`; inspect via `GET /code-map`). Off by default — nothing is generated or injected until you turn it on.
- Sampling parameters: `temperature`, `top_p`, `frequency_penalty`, `presence_penalty`, `seed` (OpenAI + Anthropic) and `top_k` (Anthropic) flow from per-agent defaults (code/debug 0.2, ask/plan 0.4, orchestrator 0.7) through the new `sampling` / `sampling.<agent>` config keys to an optional per-call `task` override.
- Orchestrator watchdog: child sub-agents stuck in a loop, wandering or silent are aborted and restarted in the same session (new `task.restarted` event), up to `delegation.max_restarts` (default 2) with `delegation.watchdog_secs` (default 60).
- Build-test policy enforcement: when `verify.buildTest` is `"off"`, bash commands that look like test runners (`cargo test`, `npm test`, `pytest`, `go test`, `make test`, etc.) are blocked with a clear message suggesting `"auto"` or `"ask"`. Detection covers shell prefixes (`sudo`, `env VAR=x`, `nohup`), wrappers (`python -m`, `npx`), and shell operators (`|`, `&&`, `||`, `;`).

### Fixes
- Abort and force-send now react immediately: the engine waits for the cancelled turn to release its session, explicit running-state events prevent false idle states, and queued prompts survive a short slow-tool race.
- `fetch` now returns the readable text of web pages instead of raw HTML, so long pages no longer lose their middle to output truncation.
- Fleet generation (`POST /fleet/generate`) no longer biases toward the cheapest models: the candidate pool is ordered alphabetically, prices in the planner prompt are informational only, and models are chosen on merit for each role.

## 1.8.4 — 2026-09-21

### Features
- Extension server status & control: port scan discovery (8780–8790) from
  background worker with `/version` probe, status dot in popup, start command
  copy, fixed port and token control in Options.
- Fixed-engine profile: the client can save a server address + token as a
  "fixed" profile (`localStorage bebok.remote.profileKind`). When fixed, the
  Start screen skips the address form and shows a status dot with a "Use
  different server" link; the sidebar footer gains a Connect/Disconnect
  toggle. A deliberate disconnect blocks automatic reconnection until the
  user reconnects manually.
- SSE exponential backoff: reconnection attempts after a dropped stream grow
  from 1.5 s to a 30 s cap and reset on live. The `visibilitychange` event
  triggers an immediate retry when the user returns to the tab.
- `bebok-server --token <val>`: stable, predictable engine token via CLI flag
  (highest precedence: `--token` > `BEBOK_TOKEN` env > token file > random);
  `--port` fallback from `BEBOK_PORT` env with u16 validation; readable
  `AddrInUse` error when the port is occupied; dynamic CORS origin for
  non-default ports; `scripts/bebok.mjs` passes `BEBOK_PORT` through to both
  `cmdFullBuildDev` and `cmdEngine`.
- Companion extension: pinned `BEBOK_TOKEN` + **Search local Bebok** that
  probes the Engine URL, `8787` and the last known port with the pinned
  token and saves the working URL — auto-reconnect after restarts with no
  more pasting. New **Pinned token** field in Options; `BEBOK_PORT` pins
  the desktop sidecar to a fixed port; `scripts/bebok.mjs` passes both
  through. Details in the extension README ("Stable token + port").

### Fixes
- Companion extension Options: new **Search local Bebok** button probes the
  Engine URL field (or `127.0.0.1:8787`) and saves it when the engine needs
  no token; otherwise it says whether to paste the fresh `BEBOK_READY` URL
  or start the engine. A positive **Test connection** now saves both fields
  automatically. (Token auto-handoff for desktop random-port mode is still
  open — the scan deliberately never guesses tokens.)
- Remote browser piloting reconnects by itself after an engine restart
  (heartbeat re-registers a wiped registry), rejects commands to a stale
  extension with a clear wake-up hint instead of a 30 s hang, and no longer
  breaks on `tabs` with an empty or legacy body. The Companion Options
  page shows live connection proof with accurate error hints (stale token
  vs unreachable engine vs asleep worker).
- Companion extension requests `<all_urls>` host access: without it Chrome
  refuses script injection into ordinary tabs ("Extension manifest must
  request permission to access this host") and remote commands
  (`getPageContext`, `click`, `type`, screenshots) fail everywhere except
  activated tabs. After updating, reload the extension (↻) and re-allow
  site access if Chrome asks.

## 1.8.3 — 2026-09-21

### Features
- Remote browser piloting (Chrome extension preview): the agent can drive
  the user's active tab through a pull queue (register, heartbeat, pending,
  result) with `browser.remote.enabled` routing. Multiple commands in flight
  per session (waiters keyed by command id).
- Chrome companion extension: new `tabs` remote command listing open tabs
  (`{id, title, url, active, windowId}`, optional `chrome.tabs.query`
  filter) without switching tabs. The extension README now documents the
  Options status texts, the stale-Engine-URL trap in desktop mode (random
  port + fresh token per launch), the MV3 service-worker sleep (~35 s) with
  wake-up steps, and the unpacked-reload step after editing extension files.
- Skills: new bundled layer — `skills/<name>/SKILL.md` next to the engine
  binary (repo `skills/` dir in dev) is loaded first and can be overridden
  per-user (`~/.config/bebok/skill/`) or per-project (`.bebok/skill/`).
  Ships with the `remote-browser-extension` skill (pilot the user's own
  Brave/Chrome tabs via the Companion extension). Toggles in
  Settings → Skills work for bundled skills as before.

## 1.8.2 — 2026-09-18

### Features
- Skills: new bundled layer — `skills/<name>/SKILL.md` next to the engine
  binary (repo `skills/` dir in dev) is loaded first and can be overridden
  per-user (`~/.config/bebok/skill/`) or per-project (`.bebok/skill/`).
  Ships with the `remote-browser-extension` skill (pilot the user's own
  Brave/Chrome tabs via the Companion extension). Toggles in
  Settings → Skills work for bundled skills as before.
- Schedules: new built-in scheduler for recurring tasks (interval / daily /
  weekly per project, with prompt + agent preset, toggle, run-now and run
  history). The sidebar button now opens Schedules instead of Stats; the
  Stats view moved to a card in Settings → General.

### Fixes
- Plugins: the `list_install_toggle_roundtrip` engine test no longer needs
  network access (it seeds the plugin slot with a fixture manifest), so the
  Windows CI job is not at the mercy of the live registry download.
- Remote browser piloting (Chrome extension preview): the agent can drive the
  user's active tab through a pull queue (register, heartbeat, pending,
  result) with `browser.remote.enabled` routing in the engine. Multiple
  commands in flight per session (waiters keyed by command id);
  `extension_port` is not yet used by the pull flow.
- Chrome companion extension: new `tabs` remote command listing open tabs
  (`{id, title, url, active, windowId}`, optional `chrome.tabs.query`
  filter) without switching tabs. The extension README now documents the
  Options status texts, the stale-Engine-URL trap in desktop mode (random
  port + fresh token per launch), the MV3 service-worker sleep (~35 s) with
  wake-up steps, and the unpacked-reload step after editing extension files.
- New `remote-browser-extension` skill (Settings → Skills toggle): teaches
  the agent when to pilot the user's own Brave/Chrome tabs via the Companion
  extension pull queue (`POST /browser/remote/*` with
  `session_id=extension`) instead of the built-in Chromium, including the
  503-asleep / 404-unregistered / 401-stale-URL failure modes. The skill now
  ships bundled with Bebok (see above) instead of living in `.bebok/`.

## 1.8.1 — 2026-09-18

### Features
- Index: the code index now rebuilds automatically a few seconds after file
  writes (debounced per project directory, fire-and-forget); the manual
  "Rebuild index" button remains as a fallback.
- Config: new `allowed_paths` key (global or project config) — an allowlist of
  directories for multi-workspace ("hub") setups. It is parsed, resolved into
  the effective config and preserved through config edits (JSONC round-trip,
  project layer replaces the global list). Not yet enforced — gate-keeping of
  tool calls arrives in a follow-up.

## 1.8.0 — 2026-09-17

### Features
- Chrome companion extension (`client/chrome-extension`, MV3, unpacked): ask the
  local engine about the page you are reading — popup with question +
  attach toggles (URL/title, selection, page text, screenshot), right-click
  "Ask Bebok about selection", options page with Test connection. See
  `client/chrome-extension/README.md` for install (paste the `BEBOK_READY` URL).

### Fixes
- Plugins: `code_index_status`/`code_index_search` now lazy-register
  `bebok-index` from its on-disk declaration + slot, so they keep working
  right after an engine restart without a prior status call; a crashed or
  timed-out plugin reports `{ok:false,error}` (instead of a misleading
  "not registered"), the subprocess keeps a persistent stdout reader
  (no lost responses on back-to-back calls), stderr is captured on
  failure (bounded, for diagnostics), and the binary resolution is cached.
- Plugins: `prompt_file` from the slot manifest is validated (plain file
  name only — absolute paths, `..` and separators are rejected and fall
  back to `AGENT_INDEX.md`); it is now also a typed `PluginManifest` field.
  A corrupt declaration is fail-closed (treated as disabled) everywhere —
  tools, prompt injection and `is_disabled` agree.
- Plugins: `GET /plugins` no longer claims `binary:"present"` for the
  typeless conversion and `installed` is consistently `is_dir()`; toggle ON
  re-registers the plugin; `POST …/update` shares the `slot_state` binary
  check (manifest/entrypoint aware); `GET …/status` forwards the
  normalized instance root; `GET /plugins/registry` returns
  `{plugins,cached}`; invoking a reserved action name
  (`install|update|toggle|status`) is a 400.
- Plugins (Settings → General): rebuild no longer reports success on
  `ok:false` (sets the inline error instead), the Update label shows the
  registry version (`Update vX` only when it differs from the installed
  one), toggle/install/update refresh the index card, three quiet-poll
  failures in a row show `unknown` instead of a stale `ready`, and the
  status dot + version got `data-testid`s.

- Plugins: Settings → General now has an **Update** button on every installed
  plugin. It re-resolves the plugin's release and downloads the binary for
  your platform when it is missing, so a plugin that was installed without an
  asset for your OS can be repaired in place (the button becomes the primary
  action and the row shows the available version); the plugin's version is
  shown in the button label.

### Fixes
- Plugins: updating a plugin whose platform binary is unavailable now reports
  a clear "binary missing for this platform" message (engine answers
  `503 binary_missing`, and `no_asset_for_platform` / `offline_fallback` /
  `checksum_mismatch` get their own messages) instead of a confusing
  `404 Not Found`.

## 1.7.2 — 2026-09-16

### Fixes
- **engine**: spawn dynamic plugin subprocesses reliably on Windows (7346c19)

## 1.7.1 — 2026-09-16

### Fixes
- Fix: dynamic plugin subprocesses now spawn reliably on Windows
  (`split_entrypoint` honours quotes so script paths with spaces from
  `%TEMP%` survive, `where` takes the first match line, test stubs prefer
  `pwsh` with a `powershell` fallback). Fixes the two
  `routes::plugins` invoke roundtrip failures on CI windows-latest.
- Settings → Agents: saving "Frontend verification" no longer wipes a
  previously saved "Build & test" value (and vice versa). Each card now
  merges the sibling `verify.*` key into its `PUT /config` delta, because
  the engine replaces the whole top-level `verify` section.

### Features
- Searchable model picker: every model dropdown (chat toolbar, new-session
  dialog, agent model override, fleet members) is now a filterable combobox
  with models grouped by provider, so long lists like OpenRouter's can be
  searched instead of scrolled.
- Native `code_index_status` and `code_index_search` tools: in-process tools
  in `bebok-core` that delegate to the `bebok-index` plugin, enabling the
  model to query the local code index (tantivy) directly from the agent loop.
  Both tools are read-only, abort-aware, and registered for all agent presets.
- Central enforcement of code-index-first: every prompt (user sessions and
  delegated sub-agents via task/fleet) now includes a "Code index first" section
  when the `bebok-index` plugin is available. The section instructs the model to
  query the local code index before falling back to `grep`/`glob`. The prompt
  text is read from the plugin's `AGENT_INDEX.md` (or a custom file named in
  `bebok-plugin.json`'s `prompt_file` field), with a built-in fallback when the
  file is missing. Injection happens in `apply_request_hook` so it covers all
  code paths — no prompt bypasses it.
- `GET /stats` now includes a `delegation` object with `direct` and `delegated` totals (tokens, cost, calls), splitting top-level sessions from sub-agent sessions by `parent`. Each `top_sessions` row carries a `parent` field (`null` or the parent UUID string).
- `ask` and `plan` presets now include `fetch` in their tool whitelist with an
  `Allow` permission rule, enabling read-only HTTP access for the local code
  index (`GET /plugins/bebok-index/status`, `POST /plugins/bebok-index/search`).
- Dynamic plugin loading: the engine can now spawn external plugin binaries
  as subprocesses (JSON-lines over stdio). `PluginProcess` manages the
  child lifecycle, `DynamicPlugin` wraps it behind `BebokPlugin`, and
  `PluginHost::invoke(name, action, input)` dispatches to the matching
  plugin. New HTTP routes `GET /plugins/{name}/status` and
  `POST /plugins/{name}/{action}` expose the protocol. Manifest
  `bebok-plugin.json` gains an optional `entrypoint` field (backward
  compatible). When the binary is missing, invocation returns `None`
  (graceful degradation, no panic).
- Orchestrator supervision: the orchestrator watches sub-agents for looping /
  wandering, cancels a stray child with `task_cancel` and re-delegates it with
  a corrective brief.

### Other
- BREAKING: removed the delegation mode / model_policy configuration —
  sub-agents spawn only from the fleet list, `delegation` keeps just
  `max_concurrent`, and `GET /delegation/models` is gone.

### Fixes
- Disabling a plugin via `POST /plugins/{name}/toggle` with `enabled: false`
  now immediately unregisters it from the global backend and blocks all access
  to its endpoints (`/plugins/{name}/status`, `/plugins/{name}/{action}`) and
  tools (`code_index_status`, `code_index_search`) for the project, even if
  the plugin is still registered globally for another project. Previously
  toggling a plugin off left the backend running and cross-project isolation
  was broken.
- `GET /plugins/{name}/status` and `POST /plugins/{name}/{action}` now
  automatically load and register declared, enabled, installed plugins on
  first access instead of returning 404. Previously the engine only
  registered plugins during startup, so a freshly installed plugin
  required a full restart to become reachable.
- Fix: plugin subprocesses are now spawned via their resolved binary path
  (slot dir or `PATH`) instead of the bare command name. Previously a
  registered plugin sitting in its slot dir failed to start with
  `No such file or directory`, because the OS resolves the binary via
  `PATH`, not via the child's working directory.
- Fix: `code_search` no longer appears twice in the tool list sent to the
  provider (DeepSeek rejected it with 400 "Tool names must be unique").
  `ToolRegistry::list()` now skips a built-in shadowed by a dynamic tool,
  same as `list_with_source()` already did.
- Fix: the code-index settings card now calls the correct plugin routes
  (`/plugins/bebok-index/status` and `/plugins/bebok-index/rebuild`) instead
  of the non-existent `/index/status` and `/index/rebuild`, which returned 404.

## 1.7.0 — 2026-09-14

### Auto-update
- Desktop shell: `tauri-plugin-updater` driven from Rust (`update_check`,
  `update_install` with `update://progress`, `relaunch_after_update`,
  `desktop_info`); the sidecar is killed in `on_before_exit` so the Windows
  installer can overwrite `bebok-server.exe`. Feed:
  `releases/latest/download/latest.json`, verified against
  `plugins.updater.pubkey`.
- Client: `UpdateStore` (check 10 s after start, then every 6 h; GitHub API
  fallback in browser mode / dev builds), non-modal `<app-update-banner>` with
  download progress, a version chip in the topbar (highlights `↑ x.y.z` when
  a newer release exists) opening the new Updates screen (`/updates`:
  versions, "Check for updates", install / download, release notes, recent
  releases from GitHub); install is blocked while an agent turn runs.
- Engine: `GET /version`.
- Release: `scripts/latest-json.mjs` composes `latest.json` in the `release`
  job; `TAURI_SIGNING_PRIVATE_KEY` is now required; macOS updater archives are
  named `bebok_<version>_<arch>.app.tar.gz`.
- Release process: `npm run release -- X.Y.Z` opens a `release/X.Y.Z`
  PR (changelog section + version bump); the PR builds a draft release, the
  merge tags and publishes it automatically (`release.yml` now also runs on
  `pull_request` from `release/**` and on `push` to `main`). Pre-release
  suffixes must be numeric (MSI). `CONTRIBUTING.md` documents the flow.

## 1.6.0 — 2026-09-13

Fleet generation, delegation roster, preview/explorer/chat upgrades,
about-page rewrite.

### Fleet generation
- New `fleet_gen` engine module: LLM-backed fleet generation from
  configured providers, with a default-member fallback and a
  generate endpoint surfaced in Settings.
- Settings > Agents gains "Generate fleet" (store + agents-tab +
  engine client/DTOs, strings in all 12 locales).

### Delegation
- The `Fleet:` paragraph of the delegation prompt is rendered from
  the resolved config (`FleetContext`), so the model sees the real
  member labels; agents without the `fleet` tool never see it.
- `task` / `fleet` tool wiring carries `childSessionID`, agent and
  effective model through structured output.

### Chat / Explorer / Preview
- Delegation tool rows: link to the child session, effective model
  display, collapsed-by-default rendering.
- Preview panel and Explorer upgrades (binary/media file support
  in `/fs`, UI improvements).
- Interrupted tool calls (Running/Pending after a crash or engine
  restart) are repaired to Error on session open so future prompts
  don't fail with "Missing tool response".

### Session & worktree
- `effective_model` / `effective_provider` on sessions and listings;
  worktree branch attached to worktree-backed sessions.
- Task abort cancels the child token and explicitly the parent
  orchestrator token (CancellationToken propagates parent→child only).

### About page
- Silesian bebok legend rewritten across all 11 locales; single
  `bebok.png` illustration replaces the two CC BY-SA JPGs.

## 1.5.0 — 2026-09-13

Rounds 2–4 after 1.4.1: 28 work packages merged on top of `13cf422`.
QA before release: engine 550 tests / 0 failures, client 576 / 0,
`cargo fmt` + `cargo clippy -D warnings` clean.

### Chat
- Every tool call is collapsed by default into a one-line row (status, tool, argument preview, COMPLETED/FAILED/RUNNING) with three-level expand (group → call → arguments/output); thinking blocks collapsed; "Expand tool calls by default" preference.
- Consecutive assistant turns that contain only tool calls are merged into one group with a single header and summed In/Out usage.
- Long transcripts render the last 60 messages with "Load earlier messages"; the scroll minimap is gone; scroll-to-bottom waits for the transcript to actually render.
- Context meter in the session toolbar and Session panel (tokens sent vs. the model window from the catalog); "Compact now" (toolbar + palette); automatic compaction at 85 % with a server-side marker message and before/after counts; cost shows "—" when pricing is unknown.
- Safety-level dots on tool calls, colour-coded by category, with a legend.
- Typed inline code chips (paths, commands, identifiers) in assistant text.
- Syntax highlighting via highlight.js shared by chat, Preview, Explorer and the diff view.
- Bare URLs are clickable in chat, Preview and tool output; ATX headings render; model text is HTML-escaped.
- The effective model is shown everywhere (session, sub-agents, tool rows).

### Panels
- **Changes**: files modified by tools in the session, unified/split diff against git HEAD or a first-write snapshot, "Open in Explorer", confirmed revert; aggregates sub-agent sessions tagged by agent, with diff/revert reaching the child tracker. Replaces the heuristic FILES CHANGED list.
- **Preview**: Markdown renderer with file-name header, toolbar (file picker, Explorer, refresh, pin), empty state and modified-on-disk notice; file paths and `.md` links in assistant text / tool output open in it; per-file "Open in preview" in the drawer Explorer.
- **Agents**: live sub-agent list (`GET /session/{id}/agents`, refreshed on `task.*` SSE) with a read-only streaming transcript overlay; the whole card opens the transcript, "Open session" as secondary action; nested sub-agent sessions with a parent breadcrumb.
- **Browser**: latest screenshot and URL from the browser tools, "Open in window".
- **Processes**: background `bash` processes with log tailing and kill-tree.
- Right drawer: one scroller, sticky collapsible panel headers, 320 px default width, reveal requests from links; clicking a drawer Explorer file opens the full-screen Explorer; sidebar icon rail.

### Agents & verification
- Sub-agent delegation mode with supervision: `delegation.mode` / `max_concurrent` / `model_policy` (`inherit` | `cheaper` (default, catalog-based cheaper-sibling mapping) | explicit), background tasks with `task_status` / `task_wait` / `task_cancel`, per-session concurrency gate, throttled `task.progress` events, Delegation block in Settings > Agents; sub-agents get no delegation tools under a policy.
- Token-free progress rows in the parent transcript plus a narration policy; live progress on completed background task rows and the active-tasks block.
- Autonomous frontend verification policy (`verify.frontend`, "Frontend verification" card in Settings > Agents): start every dependency on its own non-default port, wait for readiness, screenshot the loaded page before interacting, check the API, fix and re-verify, strict FAIL conditions and an acceptance gate.
- `bash` gains `background: true` with a process registry, readiness waits (`ready_port` / `ready_text` / `ready_timeout`) and `bash_kill` without prompts.
- "Always allow this tool" persists a tool-level project rule that sticks for parent and sub-agent sessions.

### Projects & git
- Project groups in the registry (`PATCH /projects/{id}` with `group`) and a grouped, collapsible project switcher; PATCH allowed through the engine CORS layer.
- Git awareness: `GET /projects/{id}/git` (repo, branch, remote, GitHub, dirty count) backed by a git CLI module in `bebok-core`.
- Worktree-backed sessions: new-session dialog (agent / model / "Run in a git worktree") creating a branch under `.bebok/worktrees/` (gitignored), branch badge in the sidebar, worktree removal offered on delete (`DELETE /session` reports `is_worktree`).

### Browser tools
- `browser_open` / `screenshot` / `click` / `type` / `get_text` / `eval` / `console` / `wait` / `find` driving an installed Chrome/Edge/Chromium through CDP (`chromiumoxide`); screenshots reach the model as image parts; the browser is closed with the session.
- Display modes headed / viewer / drawer, a viewer window with a live frame stream and viewer API, HiDPI-correct captures, "Browser display" setting.
- `browser_*` defaults to Ask even when read-only; `browser_console` / `wait` / `find` are classified safe and auto-allowed under the verification policy.

### Stats
- `GET /stats`: session-digest scan with filtered aggregation and an event-invalidated cache.
- Stats screen: sortable tables, CSS daily chart, projects grouped by normalised directory, sidebar and palette entries; refreshes on the end-of-turn `session.updated` event.

### Settings / Safety
- Explicit tool safety categories exposed by `GET /tools/safety`, "Tool safety" settings with category colours and legend.
- Settings > Agents: Delegation and Frontend verification cards.
- Reconnect prompt when the engine token is rejected (401); token handling for the new endpoints.

### About page
- "What is Bebok?" page with the Silesian legend.

### Scripts / CI
- Tag-triggered multi-OS release workflow (`.github/workflows/release.yml`): preflight version check across all four manifests, linux-x64 / windows-x64 / macos-arm64 / macos-x64 matrix, standalone `bebok-server` binaries, portable archives, merged `SHA256SUMS.txt`, optional Authenticode / GPG / Tauri-updater signing gated on secrets, refusal to overwrite a published release from `workflow_dispatch`; runbook in `scripts/release.md`.
- `npm run version:bump -- x.y.z` edits every manifest and lockfile; `npm run full-build-dev` / `full-build-app` / `doctor` cross-platform orchestration in `scripts/bebok.mjs`; client adopts `?engine=<url>` bootstrap on first load.

### Fixes
- JSONC writer: `with_set` replaced nothing after an array of strings and appended duplicate top-level keys.
- Preview link interception broken by the innerHTML sanitizer stripping `data-*`; `browser_open` accepted `https:///path`; tool-run row lost its manual expand state while streaming; Agents panel double-fetched on mount.
- Page-level overflow from the status-dot hidden label; session toolbar fields overlapping at narrow widths; Stats daily chart collapsing and tables clipping their last column; Changes panel rows keep the basename visible.
- Slash-separated Explorer paths and reveal of the opened file in the tree; Chrome launch switches passed with a double `--` prefix; chromiumoxide per-event WS deserialisation warnings silenced.
- Reasoning no longer re-sent with tools to models that reject it; vendored models.dev snapshot extended with current-generation models.
- Tests: server test apps use an isolated data dir (they leaked sessions into `%APPDATA%\bebok`); browser round-trip test uses a free ephemeral port.

Known limitations: the Linux, macOS arm64/x64 legs and the MSI bundle of the
release workflow had never run in CI before this release; macOS builds are
unsigned (Gatekeeper warns), Windows binaries are unsigned (SmartScreen
warns). New i18n keys in the 11 non-English locales are machine translations.


## 1.4.1 — 2026-09-12

- Lista sesji natychmiast pokazuje aktualny tytuł i użycie tokenów; przełączenie projektu czyści poprzednie sesje i odrzuca spóźnione odpowiedzi.
- Wiadomości oczekujące w kolejce zachowują agenta i model wybrane przy wysłaniu.
- Dostosowano dwa testy ścieżek do krótkiej postaci katalogu tymczasowego Windows; dodano trzy anglojęzyczne zrzuty aplikacji do README.

## 1.4.0 — 2026-09-12

- Poprawiono wybór katalogu projektu w aplikacji przeglądarkowej i Tauri, z uwzględnieniem ścieżek Windows i Linux oraz ponownego połączenia eksploratora po zmianie projektu.
- Ujednolicono wersje klienta, silnika i aplikacji Tauri. Aplikacja desktopowa uruchamia dołączony silnik jako sidecar na lokalnym porcie.
- Poprawiono obsługę modeli OpenAI: parametr limitu tokenów, wywołania narzędzi z trybem rozumowania, katalog modeli i obsługę błędów providera.
- Naprawiono ponawianie wiadomości, skrócono odstępy w czacie oraz zaktualizowano logo i ikonę aplikacji Windows.
- Wzmocniono ochronę konfiguracji projektu przy operacjach na plikach i poprawiono obsługę poleceń oraz terminala na Windows.

Pakiety Windows są budowane z `engine/` przez `cargo build --release`, a następnie z `client/` przez `npm run sidecar:copy` i `npm run tauri:build`. Instalatory NSIS/MSI, samodzielne pliki EXE i sumy SHA-256 są załączane do wydania GitHub.

Znane ograniczenie: wybór katalogu na pulpicie Linux wymaga jeszcze ręcznego testu w sesji GTK/KDE; kompilacja na Linux jest sprawdzana przez CI.
