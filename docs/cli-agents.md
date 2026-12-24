# CLI agents

Bebok can run a turn — or a delegated sub-agent — through an external agentic
CLI instead of an HTTP API. Claude Code is the first backend, Grok Build the second, Codex CLI the third, WorkBuddy Code the fourth; the design makes
adding another one a single file.

## Why a separate crate

```text
bebok-llm        ProviderKind::Cli (enum variant only, no process logic)
   ▲  depends on
bebok-cli-agents trait CliBackend + process runner + CliProvider: bebok_llm::Provider
   ▲                       └── backends/claude.rs (and future ones)
   │  depends on
bebok-core       provider.rs: dispatch on ProviderKind + project root
   ▲
bebok-server     routes/cli.rs (GET /cli/backends, POST /cli/backends/{id}/probe,
                 GET /cli/profile/{provider}), routes/cli_hook.rs (permission hooks)
```

`bebok-llm` speaks HTTP protocols and owns no processes. `bebok-cli-agents`
depends on it (`Provider`, `StreamEvent`, `Usage`) and adds the process layer.
There is no cycle: llm ← cli-agents ← core ← server.

## The one hard rule

**A CLI's tool activity is never a `StreamEvent::ToolCall`.**

An agentic CLI performs its own tool use: it runs Bash, edits files, reads the
tree. It cannot be handed Bebok's tool registry the way `ChatRequest.tools`
hands one to an HTTP model. If CLI tool use surfaced as `StreamEvent::ToolCall`,
the agent loop (`bebok-core/src/agent/turn.rs`) would try to execute it through
`exec.rs` against a registry that never defined those tools — a failed turn at
best, a hallucinated tool at worst.

So a CLI is a **transport** provider. Its tool use is presentation only:
paired `tool_use`/`tool_result` blocks become `StreamEvent::ExternalTool` (see
[Native tool rows](#native-tool-rows)), and unpaired activity becomes
`StreamEvent::Thinking`.

## Known limitations

Status as of the CLI-parity work:

| Limitation | Status |
|---|---|
| Bebok's permission engine covers CLI tools only through the managed profile's hooks. In `extra.profile: "user"` no Bebok hooks are written, so only the CLI's own flags (`--permission-mode`, `--disallowedTools`, `--allowedTools`) apply. | Still true for `user` mode. Solved for `bebok` and `isolated` (see [Permission hooks](#permission-hooks)). |
| Files a CLI shell command writes are not tracked. `Edit`, `Write`, `MultiEdit` and `NotebookEdit` are snapshotted before they run, but `Bash` is not, and nothing is snapshotted after the turn. Such files do not show in the Changes panel. | Still true. |
| A CLI cannot call Bebok's own tools (`code_index_*`, `code_ast`, `browser_*`, `ssh`, Bebok's `fetch`). | Solved for Claude in `bebok` and `isolated` mode: `extra.bebok_tools` (default on) mounts them as the `bebok` MCP server (see [MCP bridge](#mcp-bridge)). Still true for `user` mode and Grok. |
| CLI cost is what the CLI reports (`total_cost_usd`). Bebok does not price CLI turns. | By design. The context window is resolved from `model_catalog.rs` through the CLI's `system/init` model id. |
| The hook answer and the CLI flags are only as stable as the installed Claude Code. Shapes marked `[verify]` in the code were checked against one CLI version. | Ongoing risk. Flags are gated by a `--help` probe. |
| The `post` hook publishes a `tool.external` SSE event, but nothing in the client consumes it, and it is not a transcript part. The transcript's native rows come only from the CLI's JSONL stream. | Open. |

## Configuration

A CLI is an ordinary provider entry — no new config section. `extra` is already
round-tripped verbatim by the config store (`bebok.db`), so nothing in the loader or the
writers had to change.

```jsonc
{
  "providers": [
    {
      "name": "claude-cli",
      "kind": "cli",
      "models": ["opus", "sonnet", "haiku"],
      "extra": {
        "backend": "claude",
        "mode": "agent",
        "allow_write": false,
        "timeout_secs": 900,
        "profile": "bebok"
      }
    }
  ],
  "model": "claude-cli/sonnet"
}
```

| `extra` key | Default | Meaning |
|---|---|---|
| `backend` | *(required)* | Backend id from the registry (`claude`). Missing is an error, never guessed. |
| `command` | — | Explicit binary path, bypassing discovery. |
| `args` | `[]` | Extra flags appended verbatim, last (so they can override defaults). `bypassPermissions` and `--dangerously-skip-permissions` are refused with a config error. |
| `mode` | `agent` | `agent` or `text`. |
| `allow_write` | **`false`** | Whether the CLI may modify files. |
| `bebok_tools` | **`true`** | Mount Bebok's own tools in the CLI as the `bebok` MCP server (Claude, managed profiles only). |
| `timeout_secs` | `900` | Per-turn hard timeout, clamped to 30–7200. |
| `max_turns` | — | Forwarded as `--max-turns`. |
| `profile` | `bebok` | `bebok`, `user` or `isolated`. See [Managed profile](#managed-profile). |
| `profile_overrides` | — | A JSON object deep-merged over the generated `settings.json`. Must be an object. |
| `system_prompt_mode` | `append` | `append` or `replace`. `replace` needs a CLI that accepts `--system-prompt-file`; otherwise the turn fails with a config error rather than quietly appending. Ignored in `user` mode. |

Because `provider_auth` returns `ProviderAuth::None` for `kind: "cli"`, the
provider needs no API key, `is_configured()` is true without one, and the
settings UI hides the key and base-URL fields.

## Managed profile

Bebok does not hand the CLI its rules as prompt text. For `bebok` and
`isolated` it writes a profile — settings, MCP config and system prompt — and
the CLI enforces them through its own configuration.

| `extra.profile` | What the CLI loads | Login |
|---|---|---|
| `bebok` (default) | The generated `settings.json` on top of the user's settings. `--setting-sources user` keeps the repository's own `.claude/` out, since it would duplicate `AGENTS.md`. `--mcp-config` (and `--strict-mcp-config` when the binary has it), so the user's own MCP servers are ignored in this mode. | The user's account, unchanged. |
| `user` | The user's configuration as before. Only `profile_overrides` and the project layer are added, and no Bebok hooks are written. | The user's account. |
| `isolated` | `CLAUDE_CONFIG_DIR` points at the profile directory; none of `~/.claude` is read. | A **separate** login, run against that directory. |

**Where it lives.** `<data dir>/bebok/cli-profiles/<project-key>/<backend>/`,
where `<data dir>` is `dirs::data_dir()` and `<project-key>` is the first 8
bytes of SHA-256 over the project path, in hex. The directory is outside the
repository, so it never shows in `git status`, and it contains no secrets: the
turn token travels through the environment only.

**Files.**

| File | Written when |
|---|---|
| `settings.json` | Always in managed modes; in `user` mode only when overrides exist. |
| `mcp.json` | Managed modes, when the binary has `--mcp-config`. Holds only the `bebok` server (Bebok's own tools, see [MCP bridge](#mcp-bridge)), or `{"mcpServers": {}}` with `extra.bebok_tools: false`. |
| `system.md` | When there is system-prompt text and the binary can take it from a file. |
| `profile.lock.json` | With every write: schema, generator, `contentHash`, CLI version, the flags used, and the file names. |

Writes are atomic (temp file plus rename). A turn compares the freshly rendered
content hash with the lock and rewrites only on a difference, or when a file is
missing. The hash covers the CLI version, the flags, argv, env and every file's
bytes.

**Generated settings** (managed modes). `permissions` depends on
`allow_write`: `plan` mode with `Edit`, `Write` and `Bash` denied, or
`acceptEdits` with a list of shell and file tools allowed. `includeCoAuthoredBy`
is `false` (AGENTS.md §6). Auto-update, nonessential traffic and telemetry are
off through `env`. The `hooks` block is described under
[Permission hooks](#permission-hooks).

**Layering.** Settings are built in this order: Bebok's base, then
`profile_overrides`, then the project layer `<project>/.bebok/cli/claude/settings.json`.
The project file must be a JSON object. The system prompt is the turn's own
prompt followed by `<project>/.bebok/cli/claude/system.append.md`, when present.

**Validation.** The merged settings are refused with a config error when they
set `permissions.defaultMode` to `bypassPermissions`, or when an override drops
one of Bebok's own hook entries. Arrays replace on merge, so an override that
lists only its own `PreToolUse` entry would silently remove Bebok's. The check
catches that.

**Flags are probed.** A managed profile needs `--settings`. If the binary's
`--help` does not list it, the turn fails with a message that names the fix
(update Claude Code, or set `"profile": "user"`). Every other optional flag
(`--setting-sources`, `--mcp-config`, `--strict-mcp-config`,
`--append-system-prompt-file`, `--system-prompt-file`) is added only when the
probe reports it.

**Preview.** `GET /cli/profile/{provider}?directory=…` returns the files, args,
env, probed flags and directory the next turn would use. No tokens are in it.

## Permission hooks

In managed modes the profile registers three Claude Code command hooks, all
running the Bebok binary itself (`std::env::current_exe()`):

| Hook | Matcher | CLI timeout | Engine route |
|---|---|---|---|
| `PreToolUse` → `bebok-server cli-hook pre` | `*` | 600 s | `POST /cli-hook/{session}/pre` |
| `PostToolUse` → `bebok-server cli-hook post` | `*` | 60 s | `POST /cli-hook/{session}/post` |
| `Stop` → `bebok-server cli-hook stop` | — | 60 s | `POST /cli-hook/{session}/stop` |

`cli-hook` reads the CLI's hook JSON from stdin and POSTs it to
`$BEBOK_HOOK_URL/<event>` with `Authorization: Bearer $BEBOK_HOOK_TOKEN`. It
prints the engine's answer on stdout.

**`pre` is the permission path.** For each tool call, the route:

1. Canonicalises the call through the backend's `CliToolAdapter`
   (`bebok-cli-agents/src/tool_adapter.rs`) into a Bebok tool invocation:
   `Bash`/`run_terminal_command`/`command_execution` → `bash`,
   `Edit`/`MultiEdit`/`NotebookEdit`/`search_replace`/`file_change` → `edit_file`,
   `Write` → `write_file`, `Read` → `read_file`, `WebFetch` → `fetch`, and
   `mcp__bebok__*` / `bebok_turn__*` / `mcp__bebok_turn__*` prefixes are
   stripped to the native name. Arguments are normalised too: paths become
   project-relative (also inside Codex `changes` lists), while the fields used
   by native rules and hooks are preserved. The adapters cover
   Claude/WorkBuddy (shared table), Grok and Codex; an unknown CLI tool keeps
   its raw name and defaults to `ask`, rather than being allowed as read-only.
2. Defers engine-hosted MCP SSH calls to `/tool`, which applies the same gate
   immediately before execution. Other calls apply the build & test policy and
   plugin/share vetoes first.
3. Runs the permission engine under the canonical native name, then the jev
   auto-decider, then the user popup. The hook waits for the answer. Read-only
   tools default to `allow`; mutating and unknown tools default to `ask`.
4. After the call is allowed, snapshots every mutating path so the Changes
   panel can diff and revert it (`write_file`, `edit_file`, `append_file`,
   `sed`). A denied call leaves no snapshot.
5. Answers `hookSpecificOutput.permissionDecision` (`allow` or `deny`) with a
   reason.

**Rule names.** Native rules win: a `bash(git *)`, `edit_file(src/**)` or
`write_file(*)` rule matches the CLI call exactly as it matches the in-process
agent, and an explicit native rule (or YOLO) normally settles the call before
legacy names are considered. Legacy `cli:Bash(...)`, `cli:Edit(...)`,
`cli:WebFetch(...)` rules still work as a fallback during migration: the
`cli:<raw>` name is evaluated when the canonical verdict is the engine default
and a legacy rule explicitly matches. As a safety exception, an explicit legacy
`deny` also overrides a canonical or YOLO `allow`, so migration cannot silently
remove an existing prohibition. New "always allow" suggestions always use the native tool name
(`edit_file(*)`, `write_file(*)`, …), including when an old `cli:*` rule
settled the current call. The effective rule name also keys the
session decision cache, the `permission.asked` event, the jev plugin and the
`permission.resolved` hook.

The engine gives up after 595 s (`BEBOK_CLI_HOOK_TIMEOUT_SECS` overrides this),
five seconds before the CLI's own 600 s, so the CLI gets a readable `deny`
rather than "hook timed out".

**Fail-closed.** Any failure on `pre` produces `deny`: the engine is unreachable,
`BEBOK_HOOK_URL` or `BEBOK_HOOK_TOKEN` is missing, the route refuses the token,
the payload has no tool name, or the popup times out. `post` and `stop` exit
non-zero on failure, so the failure does not look like success. Nothing is
silently allowed.

**Turn token.** `bebok_core::cli_turn_token` issues a credential per turn:

- issued when the CLI provider is built for a turn (`services/turn.rs`), and
  delegated children get their own token (`agent/delegation.rs`);
- scoped to one session: a token of one session is refused (`403`) by another
  session's route;
- revoked when the turn ends or is cancelled, with a 12-hour expiry as a
  backstop;
- passed only in the child's environment (`BEBOK_HOOK_URL` =
  `<engine>/cli-hook/<session>`, `BEBOK_HOOK_TOKEN`), never written to the profile.

The route answers `401` for a missing, unknown or expired token, `403` for a
token of another session or a non-loopback peer (checked whenever the transport
reports a peer address), and `404` for an unknown event.

**Turn end.** `stop` publishes `cli.turn.stopped` with `changedFiles`, the number
of paths the change tracker holds for the session. Only managed modes publish
it, because only they write the hooks.

## Resume

A CLI conversation continues across turns through `--resume <key>`, so a
follow-up sends only the new messages.

- **Record.** The session keeps `cli_session` in its metadata: the CLI key,
  provider, model, system-prompt hash, `msg_index` (how many messages the CLI
  already has) and the profile hash. Sessions written before this field existed
  load with it empty.
- **Gate.** `--resume` is emitted only when the binary's `--help` lists it.
- **Use.** The record is used only when provider, model and system-prompt hash
  all match, the profile hash matches, and the transcript before `msg_index`
  holds no tool parts. Anything else sends the full transcript.
- **Invalidation.** Truncating the chat clears the record. A fork starts without
  it, and so does a compaction, which creates a new session. Changing the model,
  system prompt or profile falls back to the full transcript.
- **Lost conversation.** If the CLI answers that it has no such conversation
  (`No conversation found` in stderr or the result), the turn is retried once
  with the full transcript, provided nothing has been streamed yet. A second
  loss is reported as an error.

## Claude Code model probe (`/model`)

For Claude Code, "Check available models" (`list_cli_models`) reads the model
list from the CLI's own interactive `/model` picker instead of a hardcoded
list, so the result reflects the signed-in subscription plan (e.g. Opus Plan
Mode). The probe (`tui_probe/`) starts the bare binary in a throwaway PTY in
an **empty temporary directory**, so a trust-folder prompt is answered there
and never touches the user's project; it is mode-independent (no profile,
settings, MCP config or hook variables) and compiled out on Android. Any
anomaly — login wall, theme picker, update nag, unknown screen, spawn
failure, or the ~20 s global timeout — yields no result and Bebok falls back
to the provider entry's models, then the backend defaults
(`opus`/`sonnet`/`haiku`). A successful read is cached per binary path and
mtime for 24 h (a binary upgrade misses the cache at once); misses are not
cached and are retried on the next call.

### Parsing the picker (`tui_probe/screens.rs::parse_model_picker`)

**What.** Every numbered picker row becomes one `--model` value:

| Picker row | Result |
|---|---|
| `Default (recommended)  Opus 5.5 · …` | `default` |
| `Opus ✔   Opus 5.5 · For complex work…` | `claude-opus-5-5` |
| `Opus 5.6   For complex work…` | `claude-opus-5-6` |
| `Opus Plan Mode …` | `opusplan` |
| `Opus 5.6 (disabled)  Update to 2.1.354+ to use Opus 5.6` | skipped |
| `▸ More models` (no number) | skipped |

**How.**
- `numbered_label` takes the label after `N.` / `N)` / `N:`: the first word,
  plus the second one when it is a version (`5.6`) or a parenthesised tag
  (`(recommended)`); rows without a number are ignored.
- Rows containing `(disabled)` are skipped: they can't be selected.
- `alias_for` has **no family whitelist**. The first word of the label is the
  family (alphabetic, ≥ 2 chars); leading digit words after it are the
  version. `Opus 5.6` → `claude-opus-5-6`; a bare `Opus` → `opus`; any word
  `plan` → `<family>plan`.
- A bare alias is then resolved by `described_version`: it looks for
  `<Family> <x.y>` in the description column (`Opus ✔ … Opus 5.5 ·`) and turns
  the row into `claude-opus-5-5`. If none is found the alias stays as is.
- Results are deduplicated, picker order is kept.

**Why.**
- Claude's `/model` layout differs between versions and plans. On 2.1.352 the
  label column holds only the short name (`Opus`, `Fable`, …) and the concrete
  version sits in the description; newer builds/plans show `Opus 5.6` right in
  the label. Reading only the label produced `default/opus/sonnet/fable/haiku`
  instead of the versions the user actually sees.
- A hardcoded family list (`opus|sonnet|haiku|fable`) silently drops new
  families; taking whatever the picker shows means a new model appears without
  a code change.
- Full ids (`claude-opus-5-6`) keep every listed version selectable; with
  aliases only, two versions of one family (`Opus 5.5`, `Opus 5.6`) collapse
  into one `opus`.
- Disabled rows (version gated behind a CLI upgrade) would fail at `--model`,
  so they are not offered. They show up automatically once the binary is
  upgraded (the cache key includes the binary mtime).

### Tests

- Unit tests in `screens.rs` cover both layouts with screens captured from a
  real PTY: alias rows with the version in the description plus disabled rows
  (2.1.352), versioned label rows, unknown families and deduplication. Fixture:
  `tests/fixtures/claude_tui/model_picker.txt`.
- **Live test** `live_claude_model_picker_lists_available_models`
  (`tui_probe/mod.rs`) launches the real `claude` from `PATH`, opens `/model`
  and parses what this account can pick. It prints the raw picker screen and
  the parsed list, and fails if the picker can't be read or yields no
  versioned `claude-*` id. It needs an installed, logged-in Claude Code, so it
  is `#[ignore]` (CI skips it):

  ```
  cd engine
  cargo test -p bebok-cli-agents live_claude -- --ignored --nocapture
  ```

  When Claude changes the picker, run it, paste the printed screen into a
  unit test and adjust the parser — don't hardcode model names.

## Persistent mode

By default every turn starts the CLI, streams it and waits for it to exit. With
`extra.persistent: true` a **main session** keeps one CLI process alive between
turns (Claude only: the backend must implement `supports_persistent`,
`is_turn_end` and `interrupt_message`; others stay one-shot). Code:
`bebok-cli-agents/src/session_pool.rs`.

```json
{ "name": "claude-code", "kind": "cli",
  "extra": { "backend": "claude", "persistent": true, "idle_secs": 600, "max_processes": 4 } }
```

| Key | Default | Meaning |
|---|---|---|
| `persistent` | `false` | Keep the CLI alive between turns. |
| `idle_secs` | `600` | Close a process idle this long (min 1). |
| `max_processes` | `4` | Per project; the oldest idle process is closed when exceeded (min 1). |

- **Turns.** Each turn is one `user` line on the process's stdin; Claude's
  `result` line ends the turn, not the exit. No `--resume` on the second turn:
  the same process keeps the conversation (checked on a live `claude`: one PID,
  one `system/init` + `result` per turn, same `session_id`, usage and cost per
  turn as before). One turn at a time per process.
- **Pool key.** Session id plus a hash of model, profile digest, write access,
  system prompt, flags and the rest of the request shape. A different key
  closes the old process and starts a new one with `--resume <id>`; a dead
  process is replaced the same way.
- **Interrupt.** Abort or the hard per-turn timeout sends
  `{"type":"control_request","request_id":…,"request":{"subtype":"interrupt"}}`.
  Verified live: Claude answers `control_response` success, a
  `[Request interrupted by user]` user line and a normal `result`, and the
  process keeps running. No `result` within 10 s means a tree kill.
- **Hook token.** Tokens stay per turn. The pool strips `BEBOK_HOOK_TOKEN` from
  the spawn environment and sets `BEBOK_HOOK_TOKEN_FILE` to a 0600 file in the
  process's scratch dir. The file is rewritten at each turn start and emptied at
  the end, and the engine revokes the token at turn end as in one-shot mode.
  `cli-hook` and the `bebok` MCP bridge read the file on every call, so a hook
  fired between turns has no valid token and is denied fail-closed (`pre`
  outside an active turn is denied too).
- **Cleanup.** The idle reaper, `max_processes`, session deletion, instance
  reload (`PUT /config`) and engine shutdown each tree-kill their processes.
- **Limitations.** Main sessions only: delegated children (`task` / `fleet`)
  always run one-shot. Measured without MCP, cold start to `system/init` takes
  ~0.5–0.9 s and a short turn ~2.5–3.2 s, so the saving is ~20–30 % of a short
  turn. The start-up cost with the `bebok` MCP bridge mounted, and how
  mid-turn live messages behave on a pooled process, were not measured on a
  live CLI.

## Grok Build backend

`extra.backend: "grok"` (provider `grok-cli`, models `grok-4.7`, `grok-4.7-build-fast`,
`grok-4.6`, `grok-4.5`; binary override `BEBOK_GROK_BIN`). Checked against `grok` 1.0.89.

`grok --output-format streaming-messages-json` emits the same JSONL dialect as
Claude Code's `stream-json`, so `GrokBackend::parse_line` delegates to the Claude parser.
Differences:

| | Claude | Grok |
|---|---|---|
| Prompt | stdin stream-json | `--prompt-file` (temp file, no argv limit) |
| System prompt | `--append-system-prompt[-file]` / profile | `--rules` when it fits on argv; otherwise `--system-prompt-file` |
| Read-only | `plan` + `--disallowedTools` | `plan` + `--disallowed-tools run_terminal_command,search_replace,write` |
| `allow_write` | `acceptEdits` + tool list | `acceptEdits` + `--allow Bash/Edit/Write` |
| Managed profile, permission hooks | yes | **no** (Grok uses its own `.grok/config.toml`) |
| Images, MCP bridge | yes | MCP yes (per-turn `--plugin-dir`, grok ≥ 1.0.104), images no |

`--always-approve` / `bypassPermissions` is never emitted. In a headless run Grok cannot ask,
so a shell command with a file redirect (`echo x > f`) is cancelled even with `allow_write`;
plain commands and the `write` / `search_replace` tools work.

## Codex CLI backend

`extra.backend: "codex"` (provider `codex-cli`, models `gpt-5-codex`, `gpt-5`, `gpt-5-mini`;
binary override `BEBOK_CODEX_BIN`). Sign in once with `codex login`, or set
`OPENAI_API_KEY` / `CODEX_API_KEY`: the runner scrubs `*API_KEY*` variables, and the
Codex backend forwards these two to the Codex child only.

The turn runs as `codex exec --json --skip-git-repo-check [--model M] --sandbox <mode>
[extra.args] [resume <thread_id>] -`, with the prompt on stdin. Codex emits its own JSONL
dialect, parsed by `CodexBackend::parse_line`:

| Codex event | Bebok event |
|---|---|
| `thread.started` | session key (resume) |
| `item.completed` `agent_message` / `reasoning` | text / thinking |
| `item.completed` `command_execution` / `file_change` / `mcp_tool_call` | native tool row (`Bash` / `Edit` / `mcp__server__tool`) |
| `item.completed` `web_search` / `todo_list` | tool activity |
| `turn.completed.usage` | usage (`cached_input_tokens` → cache read) |
| `turn.failed`, `error` | run failed |
| `item.started` / `item.updated` | ignored (the completed item carries everything) |

| | Claude | Codex |
|---|---|---|
| Prompt | stdin stream-json | stdin plain text (`-`) |
| System prompt | `--append-system-prompt[-file]` / profile | prepended to the prompt in `<system_instructions>` |
| Read-only | `plan` + `--disallowedTools` | `--sandbox read-only` |
| `allow_write` | `acceptEdits` + tool list | `--sandbox workspace-write` |
| Resume | `--resume <id>` | `exec resume <thread_id>` (only when `codex --help` lists `resume`) |
| Managed profile, permission hooks | yes | **no** (Codex uses its own `~/.codex/config.toml`) |
| Images, MCP bridge | yes | no |

`danger-full-access`, `--dangerously-bypass-approvals-and-sandbox` and `--yolo` are never
emitted and are refused in `extra.args`. Not yet checked against a live binary: the argv
order of `exec … resume`, and the exact `item.*` field names (unknown fields degrade to
empty strings, unknown item types to a generic tool row).

## WorkBuddy Code backend

`extra.backend: "workbuddy"` (provider `workbuddy-cli`, binary `codebuddy`, also
installed as `cbc`; binary override `BEBOK_WORKBUDDY_BIN`). Install with
`npm install -g @tencent-ai/codebuddy-code` and sign in once with `codebuddy`.

WorkBuddy Code (formerly CodeBuddy Code) is a Claude Code fork: the headless
flags, the `stream-json` dialect and the hook protocol are the same, so
`backends/workbuddy.rs` delegates every code path to `backends/claude.rs` and
only swaps the identity — id `workbuddy`, label `WorkBuddy Code`, the model
list, and `CODEBUDDY_CONFIG_DIR` for `isolated` mode. Checked against
`codebuddy --help` of 2.191.3: it lists `-p`, `--output-format` /
`--input-format stream-json`, `--include-partial-messages`, `--model`,
`--max-turns`, `--resume`, `--permission-mode`, `--allowedTools` /
`--disallowedTools`, `--mcp-config`, `--strict-mcp-config`, `--settings`,
`--setting-sources`, `--append-system-prompt`, `--system-prompt-file`, and
`PreToolUse`/`PostToolUse`/`Stop` hooks with
`hookSpecificOutput.permissionDecision`. So it gets the managed profile,
permission hooks, MCP bridge, resume and persistent mode exactly like Claude
Code.

| | Claude | WorkBuddy Code |
|---|---|---|
| Binary / env override | `claude` / `BEBOK_CLAUDE_BIN` | `codebuddy` (or `cbc`) / `BEBOK_WORKBUDDY_BIN` |
| Config dir (`isolated`) | `CLAUDE_CONFIG_DIR` | `CODEBUDDY_CONFIG_DIR` |
| Append system prompt | `--append-system-prompt-file` when the probe lists it, else `--append-system-prompt` on argv | leading `<system_instructions>` text block of the `stream-json` user message on stdin (no `-file` variant, so never on argv — a large prompt would not fit Windows' command line) |
| Models from the binary | `/model` TUI probe | no TUI probe; provider entry, then `default-model`, `deepseek-v4.1-flash`, `gpt-5.6-sol`, `gemini-3.5-flash`, `glm-5.3`, `kimi-k3`, `hy4-preview` |
| Managed profile, hooks, MCP bridge, resume, persistent | yes | yes (same code path) |

The default model list mirrors the `--model` choices printed by `codebuddy
--help`; edit the provider entry's `models` if your account offers others.

## Parity matrix

Goal: every CLI backend offers what the Claude backend offers, **except permission
hooks**. Claude Code stays the only backend with Bebok's `PreToolUse` gate
(`CliCapabilities::permission_hooks`). Without hooks, the MCP bridge is gated by the
posture of the server itself: `CliSpec::bebok_mcp_active_for(has_hooks)` mounts it when
`bebok_tools && profile != user && (has_hooks || allow_write || read-only mount)`, and a
turn without `allow_write` always mounts `bebok-server mcp --read-only` through the shared
`bebok_mcp_server` helper.

Cell format: **now → after parity**. "—" means not planned.

| Feature | Claude | Grok | Copilot | Codex ¹ |
|---|---|---|---|---|
| Managed profile (`profile_writer`) | yes | no → yes (own config, no hooks) | no → yes (own config, no hooks) | no → yes (own config, no hooks) |
| Permission hooks | yes | no → — | no → — | no → — |
| MCP bridge (Bebok tools) | yes (`mcp.json`, hook-gated) | yes (`--plugin-dir`, ≥ 1.0.104, read-only mount unless `allow_write`) | yes (`--additional-mcp-config`, read-only mount unless `allow_write`) | no → yes (read-only mount unless `allow_write`) |
| Resume | yes (`--resume`) | yes (probe-gated) | yes (probe-gated) | yes (`exec resume`, probe-gated) |
| System prompt | yes (append / replace) | yes (`--rules` / `--system-prompt-file`) | yes | yes (prepended `<system_instructions>`) → native flag if the binary has one |
| Images | yes (stdin stream-json) | no → yes if the binary accepts them | no → yes if the binary accepts them | no → yes if the binary accepts them |
| `live_message` (mid-turn input) | yes (stream-json stdin) | no → yes if the binary keeps stdin open | no → yes if the binary keeps stdin open | no → yes if the binary keeps stdin open |
| Partial streaming (token deltas) | yes (`--include-partial-messages`) | yes (`--include-partial-messages`, probe-gated) | no → yes if the binary streams deltas | no → yes (`item.updated`) |
| Models from the binary | yes (`/model` TUI probe, plan-aware; fallback to provider entry / defaults) | no → yes if the CLI lists them | yes (`models_args`) | yes (`codex debug models` + `models_cache.json`) |

¹ Codex is **not verified against a live binary** yet: argv order, `item.*` field names,
the models listing and every "after parity" cell are written from documentation only.

Note: Grok and Copilot report `capabilities().mcp = false` but mount the bridge in
`build_command` themselves, so `CliProvider::transport()` reports `bebok_tools: false` and
the system prompt does not name the bridged tools for them. Aligning that flag is part of
the parity work.

## Native tool rows

A CLI tool call appears in the transcript as a tool part marked as executed by
Claude Code.

- **Source.** The CLI's JSONL stream is the source. Each `assistant` `tool_use`
  is remembered by its id. The `user` `tool_result` with the matching
  `tool_use_id` becomes `CliEvent::ExternalTool`, then
  `StreamEvent::ExternalTool { source: ExternalSource::Cli }`. `agent/turn.rs`
  appends it as a tool part with `external: true`, deduplicated by id. It is
  never executed by Bebok.
- **Unpaired** tool results stay as activity text in the Thinking block.
- **Client.** The tool row shows an "executed by the CLI agent" badge
  (`data-testid="tool-external-badge"`) and a diff view for edits.
- **HTTP models.** When a session continues on an HTTP provider, `agent/request.rs`
  renders external parts as text, `[Claude Code ran <name>: <input> → <output>]`,
  appended to the assistant message. No orphaned `tool_use` reaches the API.
- **Hook path.** `post` publishes a `tool.external` SSE event with `toolName`,
  `input`, `response`, `changed` and `source: "cli-hook"`. It is not a transcript
  part, and no client consumes it yet.

## MCP bridge

With `extra.bebok_tools` (default `true`) and a managed profile (`bebok` or
`isolated`), the Claude backend mounts Bebok's own tools in the CLI. The
profile's `mcp.json` holds a single stdio server, `bebok`: the engine binary
itself in `mcp` mode (`bebok-server mcp --project <root>`, plus `--read-only`
when `allow_write` is off, so the mutating tools are not even listed).
`--strict-mcp-config` still keeps the user's own MCP servers out.

- **Grant.** Under `-p` an MCP tool missing from `--allowedTools` is denied
  outright, so `mcp__bebok` (every tool of that server) is added to it in both
  permission postures.
- **Gate.** The MCP server runs calls without asking, so Bebok's `PreToolUse`
  hook is the gate. `cli-hook` strips `mcp__bebok__` and evaluates the call
  under the tool's *native* name with its real arguments (`bash(git *)`,
  `edit_file(src/**)`), so the ordinary permission rules, the build & test
  policy and change tracking (`write_file`, `edit_file`, `append_file`, `sed`)
  apply as they do for the in-process agent. Bebok's own MCP tools have no
  `cli:` legacy name, so the `cli:` fallback rules do not apply to them.
- **Prompt.** `CliProvider::transport()` reports `bebok_tools: true`, so
  `tool_ref` names the tools `mcp__bebok__<tool>` in the system prompt (`CliBackend::mcp_name_prefix`; Grok overrides it with `bebok_turn__<tool>`).
- **Fleet.** On an `orchestrator` or `hub` session the same bridge lists
  `task`, `fleet`, `task_status`, `task_wait`, `task_cancel` and `task_report`.
  The MCP process does not run them: it `POST`s `/cli-hook/{session}/delegate`
  and the engine runs the tool in the live session (children, slot gate,
  events). A standalone `bebok-server mcp` (no `BEBOK_HOOK_URL`) still hides
  them. A CLI without `bebok_tools`, and every other preset, still works solo.
- **SSH.** `ssh` calls are engine-hosted: the MCP process does not run them.
  It forwards `POST /cli-hook/{session}/tool` with
  `{"name":"ssh","arguments":…}` and the engine executes the tool in the live
  session's project. That is what makes password and sudo prompts reach the UI
  (`ssh.prompt` on the engine's bus, answered by
  `POST /ssh/prompt/{requestID}`) and keeps sessions in the engine's
  `SshRegistry`: `GET /ssh`, `POST /ssh/{id}/close` and later CLI turns see the
  same connections. The route requires an attached active turn (per-turn hook
  token; 409 outside a turn) and an engine (`BEBOK_HOOK_URL` + hook token); a
  standalone `bebok-server mcp` answers immediately with an error instead of
  waiting for a password nobody can enter. With `allow_write: false` the bridge
  is mounted `--read-only` and `ssh` is not exposed (`connect`/`run` are
  mutating and need write access; `list`/`close` are read-only at the tool
  level). With `ssh.enabled = false` in the project, the engine refuses the
  forwarded call with a clear error.

The bridge is off in `user` mode (no hooks would gate it). Grok (1.0.104 or
newer) mounts it as a per-turn plugin passed with `--plugin-dir`, under the
server name `bebok_turn`. Set `extra.bebok_tools: false` to give
the CLI its own tools only.

## Security

- `allow_write` defaults to **false**. The Claude backend then emits
  `--permission-mode plan` *and* `--disallowedTools Edit Write Bash` — belt and
  braces, because a permission mode alone is one config key away from wrong.
- With `allow_write: true` the backend emits `--permission-mode acceptEdits`
  **and** `--allowedTools`, naming exactly the shell and file tools that mode
  covers. The second flag is not redundant: `-p` has nobody to answer a
  permission prompt, so a tool that would still ask — `Bash` above all — is
  denied outright and reported back as a `permission_denials` entry. Without it
  a write-enabled CLI can edit files but never run a build or a test, and the
  turn reads as stuck. `--permission-mode plan` + `--disallowedTools` stay the
  read-only path, and nothing outside that tool list is loosened.
- In managed modes the same posture is also written into `settings.json`, and
  the permission hooks gate every call on top of it.
- `--permission-mode bypassPermissions` and `--dangerously-skip-permissions` are
  **never** emitted, even with `allow_write: true`, and `extra.args` or
  `profile_overrides` cannot introduce them.
- The CLI always runs with `current_dir` set to the instance root. No `--add-dir`
  is added without explicit configuration.
- `spec.api_key` is never passed to the child process; the CLI has its own
  authentication.
- A hard timeout plus a tree-wide kill on drop, so an aborted turn does not
  leave a zombie CLI holding the project open.

## Adding a new CLI

1. Create `engine/crates/bebok-cli-agents/src/backends/<name>.rs`.
2. Implement `CliBackend`: `id`, `label`, `capabilities`, `default_models`,
   `binary_names`, `env_override`, `build_command`, `parse_line`. Optional
   hooks with defaults: `profile_writer` (managed profile), `resume_flag_available`
   and `catalog_model`.
3. Add one line to `all_backends()` in `backends/mod.rs`.
4. Add unit tests over recorded JSONL lines (never require the real binary in CI).
5. If a new backend needs a change **anywhere outside its own file**, the trait
   is wrong — fix the trait, not the backend.

`parse_line` should be forgiving: an unknown `type` or a non-JSON line returns
`Ok(None)` with a `tracing::debug!`, because CLIs add fields between releases
and a stray log line on stdout must not fail a turn.

## Platform notes

- On Windows, npm installs Claude Code as `claude.cmd`. The runner detects a
  `.cmd`/`.bat` and wraps it as `cmd /C <program> <args…>`; `discovery.rs` tries
  `name.exe`, `name.cmd`, `name.bat`, then the bare name, honouring `PATHEXT`.
- The child is spawned as a new process group (Unix `process_group(0)`, Windows
  `CREATE_NEW_PROCESS_GROUP`), so the kill hits the whole tree — the npm wrapper
  spawns a `node` grandchild that a plain `kill` would orphan.
- `--disallowedTools` takes a variadic value list. Claude Code therefore needs a
  `--` separator before the prompt, or the prompt is swallowed as another tool
  name.
- Hook commands are quoted (`"<path>" cli-hook pre`), because the binary path
  may contain spaces and the CLI runs the command through a shell.

## Endpoints

- `GET /cli/backends` — registered backends, whether the binary was found, its
  version, capabilities and default models. Cached ~60 s.
- `POST /cli/backends/{id}/probe` — runs `--version` on demand for the settings
  "Test" button and returns stdout/stderr.
- `GET /cli/profile/{provider}?directory=` — the managed profile the next turn
  would use, without tokens (see [Managed profile](#managed-profile)).
- `POST /cli-hook/{session}/{pre|post|stop}` — internal. Called by
  `bebok-server cli-hook`; authenticated by the per-turn token, not the engine's
  capability token.

## GitHub Copilot device flow

The `copilot` provider (`auth: "github-device"` in `GET /providers/catalog`)
has no API key field: it authenticates with a GitHub device-flow login whose
token the engine stores server-side. The settings Providers tab shows a
"Log in with GitHub" button instead of the key input.

- `POST /providers/copilot/login` — starts one login: answers `{ loginId,
  verificationUri, userCode, expiresIn, interval }`. The client shows the
  `userCode` (monospace, with a copy button) and opens `verificationUri` in a
  new tab; the user types the code at GitHub.
- `GET /providers/copilot/login/{id}` — poll state: `{ status: pending | done
  | failed, login?, error? }`. The client polls every `interval` seconds until
  `done` (refresh `status`), `failed` (show `error`), or `expiresIn` elapses
  (timeout — start over).
- `GET /providers/copilot/status` — `{ configured, login? }`: whether a token
  is stored and which GitHub user it belongs to. Shown as "Logged in as X".
- `POST /providers/copilot/logout` — forgets the stored token (`{ ok: true }`).

The provider entry itself stays an ordinary `providers[]` row (`name:
"copilot"`); only the credential comes from the device flow, never from the
config file.
