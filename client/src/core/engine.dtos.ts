/**
 * Typed DTOs mirroring the engine JSON API (bebok-core session/part model).
 *
 * Wire naming follows the Rust `serde` output exactly (snake_case fields,
 * tagged enums), so these types can be used 1:1 against the REST + SSE API.
 */

export type Role = 'user' | 'assistant';

export interface TextPart {
  type: 'text';
  text: string;
}

export interface ThinkingPart {
  type: 'thinking';
  text: string;
}

export interface ToolStatePending {
  state: 'pending';
  input: unknown;
}

export interface ToolStateRunning {
  state: 'running';
  input: unknown;
  started_at: number;
}

export interface TaskLink {
  taskID: string;
  name: string;
  agent: string;
  childSessionID: string;
  /** F9-9: effective model of the child turn (`task`/`fleet` structured output). */
  model?: string;
}

export interface ToolStateCompleted {
  state: 'completed';
  input: unknown;
  output: string;
  title: string;
  structured?: TaskLink;
}

export interface ToolStateError {
  state: 'error';
  input: unknown;
  error: string;
}

export type ToolState = ToolStatePending | ToolStateRunning | ToolStateCompleted | ToolStateError;

/**
 * Safety tier the engine's permission gate applied to a call (F7-1).
 * `undefined` for a call whose permission has not been resolved yet, or for
 * a session persisted before this field existed.
 */
export type PermissionLevel = 'allow' | 'ask' | 'deny';

/**
 * Explicit safety category of a tool (F7-7): `safe` (green) / `caution`
 * (yellow) / `dangerous` (orange) / `uncategorized` (gray). Resolved by the
 * engine from its built-in default table plus the `tool_safety` config map;
 * purely informational (never changes an allow/ask/deny verdict).
 */
export type SafetyCategory = 'safe' | 'caution' | 'dangerous' | 'uncategorized';

export const SAFETY_CATEGORIES: readonly SafetyCategory[] = [
  'safe',
  'caution',
  'dangerous',
  'uncategorized',
];

export function isSafetyCategory(value: unknown): value is SafetyCategory {
  return typeof value === 'string' && (SAFETY_CATEGORIES as readonly string[]).includes(value);
}

export interface ToolPart {
  type: 'tool';
  id: string;
  name: string;
  state: ToolState;
  /** Verdict the permission gate applied to this call (F7-1, kept for
   *  backward compatibility; no longer drives the dot colour). */
  permission?: PermissionLevel;
  /** Whether the call is mutating/dangerous, independent of the verdict
   *  actually applied (F7-1, kept for backward compatibility). */
  mutating?: boolean;
  /** Explicit safety category stamped by the engine (F7-7). Absent on
   *  parts persisted before this field existed - derive it from the tool
   *  name via `GET /tools/safety` then (`ToolSafetyStore.categoryOf`). */
  safety?: SafetyCategory;
  external?: boolean;
}

export interface UsagePart {
  type: 'usage';
  input_tokens: number;
  output_tokens: number;
  cost?: number | null;
  cache_read_input_tokens?: number | null;
  cache_creation_input_tokens?: number | null;
}

/**
 * F9-7: one progress row appended to the parent's latest assistant message
 * while a delegated child runs (`task.started` / `task.progress` /
 * `task.ended`). Display only - never sent to the LLM.
 */
export interface StatusPart {
  type: 'status';
  /** `task.started` | `task.progress` | `task.ended` (open set). */
  kind: string;
  text: string;
  /** Unix ms. */
  at: number;
  taskID?: string;
  name?: string;
  childSessionID?: string;
}

export type Part = TextPart | ThinkingPart | ToolPart | UsagePart | ImagePart | FilePart | StatusPart;

/** An image attached to a message (engine `Part` union member). */
export interface ImagePart {
  type: 'image';
  media_type: string;
  /** Raw base64 payload (no `data:` prefix). */
  data: string;
  name?: string;
  bytes?: number;
}

export interface FilePart {
  type: 'file';
  media_type: string;
  name: string;
  text: string;
}

/** One UTF-8 text file attached to an outgoing prompt (raw base64, max 20 MB). */
export interface PromptFile {
  media_type: string;
  data: string;
  name: string;
}

export interface MessageMeta {
  created_at?: number;
  /** Agent preset that produced this message (assistant messages only). */
  agent?: string | null;
  /** Model that produced this message (assistant messages only). */
  model?: string | null;
}

export interface Message {
  id: string;
  role: Role;
  parts: Part[];
  meta?: MessageMeta;
}

export interface UsageTotals {
  input_tokens: number;
  output_tokens: number;
  cost?: number | null;
  cache_read_input_tokens?: number | null;
  cache_creation_input_tokens?: number | null;
}

export interface SessionMeta {
  id: string;
  /** Current engine turn state, also available after a page reload. */
  running?: boolean;
  /** Normalized working directory the session is bound to. */
  directory: string;
  title?: string | null;
  alias?: string | null;
  agent: string;
  model?: string | null;
  parent?: [string, number] | null;
  created_at: number;
  updated_at: number;
  usage: UsageTotals;
  /**
   * F6-3: tokens the provider read on the *last* LLM call (input + cache
   * buckets) - the live context size, not a running total. Absent until the
   * first turn completes.
   */
  context_used?: number | null;
  /** Model that produced `context_used` (may differ from `model`). */
  context_model?: string | null;
  /** Context window of that model, resolved live from the engine's catalog. */
  context_window?: number | null;
  share?: unknown;
  /**
   * WP-GIT: branch name when the session runs in a Bebok git worktree
   * (`<root>/.bebok/worktrees/<branch>`), derived by the engine from
   * `directory` at response time. `null`/absent for ordinary sessions - the
   * client never splits paths to work this out.
   */
  worktree_branch?: string | null;
  /**
   * F9-9: engine-attached effective model (`session.model`, else the agent
   * preset model, else `models.<agent>`, else the config default), e.g.
   * `openai/gpt-5.6-luna`. Absent on older engines.
   */
  effective_model?: string;
  /** F9-9: the part of `effective_model` before the first `/` (or the config provider). */
  effective_provider?: string;
}

/**
 * F9-12: is this session a sub-agent child (spawned by the `task` / `fleet`
 * tools)? The engine sets `parent` for three kinds of derived session - a
 * fork, a compaction and a delegated child - but only the child gets an
 * `alias` (the orchestrator-assigned name, allocated at spawn time). A fork
 * or compaction copies neither, so "has a parent AND an alias" is the
 * client-side definition; no extra engine field is needed.
 */
export function isSubAgentSession(session: Pick<SessionMeta, 'parent' | 'alias'>): boolean {
  return !!session.parent && !!session.alias?.trim();
}

/** Parent session id of a derived session, or null. */
export function parentSessionId(session: Pick<SessionMeta, 'parent'>): string | null {
  return session.parent?.[0] ?? null;
}

export interface PendingPermissionSnapshot extends PermissionAsked {
  sessionID: string;
  directory: string;
}

export interface CreateSessionResponse {
  sessionID: string;
}

export interface MessageListResponse {
  messages: Message[];
}

export interface SessionListResponse {
  sessions: SessionMeta[];
}

export interface PromptResponse {
  sessionID: string;
  messageIndex: number;
  /**
   * `running` = a live turn was started (default), `batch` = the prompt was
   * queued into an async Batch job and no turn is running for it,
   * `injected` = the message was handed to the running turn (CLI stdin, or
   * the native loop's steering queue — appended at its next step).
   */
  status?: 'running' | 'batch' | 'injected';
  /** Batch job the prompt was queued into (only when `status` is `batch`). */
  batchID?: string;
}

/** One image attached to an outgoing prompt (raw base64, no `data:` prefix; max 5 images, 5 MB each, png/jpeg/webp/gif). */
export interface PromptImage {
  media_type: string;
  data: string;
  name?: string;
}

/** `POST /session/{id}/prompt` body: text plus optional image attachments. */
export interface PromptBody {
  message: string;
  agent?: string;
  model?: string;
  images?: PromptImage[];
  files?: PromptFile[];
  /** Per-prompt fan-out to the parallel fleet (solo turn when absent/false). */
  fleet?: boolean;
}

export interface AbortResponse {
  sessionID: string;
  aborted: boolean;
  /** The running turn released its slot before the response was produced. */
  stopped: boolean;
  /** Cancellation was accepted but the turn exceeded the five-second grace period. */
  timedOut: boolean;
}

export interface AbortTaskResponse {
  sessionID: string;
  taskID: string;
  aborted: boolean;
}

export interface PermissionResponse {
  sessionID: string;
  requestID: string;
  decision: 'allow' | 'deny';
  resolved: boolean;
}

/**
 * One event from `GET /event` (the global SSE stream). Clients route by
 * `directory`/`sessionID`; `properties` carries event-specific payloads.
 */
export interface EngineEvent {
  type: string;
  directory: string;
  sessionID: string;
  properties?: Record<string, unknown>;
}

/** Shapes of `permission.asked` / `permission.resolved` properties. */
export interface PermissionAsked {
  requestID: string;
  messageIndex: number;
  toolName: string;
  agent: string;
  input: unknown;
  pattern: string;
  /** F9-5: alias of the asking session (sub-agent name); absent for a main session. */
  sessionAlias?: string;
  /** F9-5: set when the asking session is a child (sub-agent). */
  parentSessionID?: string;
  /** F9-5: the rule "Always allow" will write, e.g. `write_file(*)`. */
  suggestedRule?: string;
}

export interface PermissionResolved {
  requestID: string;
  messageIndex: number;
  toolName: string;
  agent: string;
  pattern: string;
  decision: string;
  always: boolean;
  allowed: boolean;
  /** F9-5: the rule written when `always: true` was applied. */
  rule?: string;
  /** F9-5: `"project"` when `always: true` was applied. */
  scope?: string;
}

/** One selectable answer of a question (`question.asked`). */
export interface QuestionOption {
  label: string;
  description?: string;
}

/** One question inside a `question.asked` prompt. */
export interface QuestionItem {
  /** Stable key; the answer object is keyed by it. */
  id: string;
  /** Short heading shown above the question (may be empty). */
  header: string;
  question: string;
  options: QuestionOption[];
  /** `true` = checkboxes (several answers), `false` = radio buttons (one answer). */
  multiple: boolean;
  /** Offer a free-text answer besides the options (always true when there are no options). */
  allowFreeText: boolean;
}

/** Shape of `question.asked` properties: the agent is waiting for the user's answers. */
export interface QuestionAsked {
  requestID: string;
  messageIndex: number;
  questions: QuestionItem[];
}

/** Normalise `question.asked` properties (SSE event or `GET /session/{id}/question`); `null` when unusable. */
export function parseQuestionAsked(
  properties: Record<string, unknown> | undefined,
): QuestionAsked | null {
  if (!properties) {
    return null;
  }
  const requestID = properties['requestID'];
  const rawQuestions = properties['questions'];
  if (typeof requestID !== 'string' || requestID.length === 0 || !Array.isArray(rawQuestions)) {
    return null;
  }
  const questions = rawQuestions
    .map(parseQuestion)
    .filter((item): item is QuestionItem => item !== null);
  if (questions.length === 0) {
    return null;
  }
  return {
    requestID,
    messageIndex: Number(properties['messageIndex'] ?? 0),
    questions,
  };
}

function parseQuestion(raw: unknown): QuestionItem | null {
  if (!raw || typeof raw !== 'object') {
    return null;
  }
  const record = raw as Record<string, unknown>;
  const id = typeof record['id'] === 'string' ? record['id'] : '';
  const question = typeof record['question'] === 'string' ? record['question'] : '';
  if (!id.trim() || !question.trim()) {
    return null;
  }
  const rawOptions = Array.isArray(record['options']) ? record['options'] : [];
  const options = rawOptions
    .map(parseOption)
    .filter((option): option is QuestionOption => option !== null);
  return {
    id,
    header: typeof record['header'] === 'string' ? record['header'] : '',
    question,
    options,
    // Wire format is `multiSelect` (serde rename); accept legacy `multiple`.
    multiple: record['multiSelect'] === true || record['multiple'] === true,
    allowFreeText: record['allowFreeText'] !== false || options.length === 0,
  };
}

function parseOption(raw: unknown): QuestionOption | null {
  if (!raw || typeof raw !== 'object') {
    return null;
  }
  const record = raw as Record<string, unknown>;
  const label = typeof record['label'] === 'string' ? record['label'] : '';
  if (!label.trim()) {
    return null;
  }
  const description = typeof record['description'] === 'string' ? record['description'] : undefined;
  return description === undefined ? { label } : { label, description };
}

/** Shape of `question.resolved` properties (answered or skipped, possibly by another client). */
export interface QuestionResolved {
  requestID: string;
  skipped?: boolean;
}

/** One answer to one question: `selected` holds option labels, `text` a free-text answer. */
export interface QuestionAnswer {
  /** Stable key of the question (`QuestionItem.id`). */
  id: string;
  selected: string[];
  text?: string;
}

/** `POST /session/{id}/question/{requestID}` body: `{ <questionId>: string | string[] }`. */
export interface QuestionAnswerBody {
  answers: Record<string, string | string[]>;
  skipped?: boolean;
}

/** Event types that carry a question prompt lifecycle. */
export type QuestionEventType = 'question.asked' | 'question.resolved';

/** An `EngineEvent` narrowed to the question lifecycle. */
export type QuestionEvent = EngineEvent & { type: QuestionEventType };

/** Properties of an `ssh.prompt` event: the engine needs a password to open a persistent SSH session. */
export interface SshPrompt {
  /** Single-use id answered with `POST /ssh/prompt/{requestID}`. */
  requestID: string;
  /** Bebok session that is trying to connect. */
  sessionID: string;
  directory: string;
  /** `user@host:port` shown to the user. */
  host: string;
  /** Short reason, currently always `password`. */
  prompt: string;
}

/** One open persistent SSH session (`GET /ssh`). */
export interface SshSessionInfo {
  id: string;
  sessionID: string;
  directory: string;
  host: string;
  label: string;
  cwd: string;
  startedAt: number;
  lastUsed: number;
  commands: number;
  /** `running` or `dead`. */
  status: string;
}

/** Active sub-task spawned by the orchestrator (emitted via `task.started`). */
export interface ActiveTask {
  taskID: string;
  description: string;
  childSessionID: string;
  name?: string;
  agent?: string;
  /** F6-12: effective model of the child turn. */
  model?: string;
  /** F6-12: unix ms when the child turn was registered. */
  startedAt?: number;
}

/** F6-12: lifecycle of one delegated child as reported by `GET /session/{id}/agents`. */
export type AgentStatus = 'queued' | 'running' | 'done' | 'failed' | 'aborted' | 'unknown';

/**
 * WP-DELEGATION: one-line live view of what a child is doing (payload of
 * `task.progress` events and of `AgentEntry.progress`).
 */
export interface TaskProgress {
  /** Name of the most recent tool call in the child's transcript. */
  lastTool?: string;
  /** `pending` | `running` | `completed` | `error` of that call. */
  lastToolState?: string;
  /** Last non-empty line of the child's latest assistant text. */
  summary: string;
  toolCalls: number;
  steps: number;
}

/** WP-DELEGATION: properties of a `task.progress` SSE event (parent session). */
export interface TaskProgressEvent {
  taskID: string;
  childSessionID: string;
  name: string;
  agent: string;
  status: 'queued' | 'running';
  progress: TaskProgress;
  tokens: { input: number; output: number };
  at: number;
}

/** One row of `GET /session/{id}/agents` (live task map merged with finished children). */
export interface AgentEntry {
  /** Present while running only (the id is not persisted once the task ends). */
  taskID?: string;
  childSessionID: string;
  name: string;
  agent: string;
  model?: string;
  status: AgentStatus;
  description: string;
  startedAt: number;
  endedAt?: number;
  error?: string;
  usage: UsageTotals;
  /** WP-DELEGATION: live progress line (running children only). */
  progress?: TaskProgress;
  /** WP-DELEGATION: spawned with `background: true`. */
  background?: boolean;
}

export interface SessionAgentsResponse {
  agents: AgentEntry[];
}

/** Why the fleet is (not) usable in a session (`GET /session/{id}/fleet`). */
export type FleetReason =
  | 'ok'
  | 'subagent'
  | 'notOrchestrator'
  | 'cli'
  | 'disabled'
  | 'noMembers'
  | 'toolDisabled'
  | 'toolMissing';

export interface FleetMemberStatus {
  name: string;
  agent: string;
  model: string;
  /** False when the model is not in any provider's model list. */
  modelListed: boolean;
}

/** `GET /session/{id}/fleet`: can this session fan out to the fleet now? */
export interface FleetStatus {
  available: boolean;
  reason: FleetReason;
  agent: string;
  enabled: boolean;
  toolRegistered: boolean;
  members: FleetMemberStatus[];
  maxConcurrent: number;
  slotsHeld: number;
  live: number;
  stale: number;
  parentRunning: boolean;
  canRevive: boolean;
}

/** `POST /session/{id}/fleet/revive` report. */
export interface FleetReviveResult {
  toolsRestored: boolean;
  staleChildren: number;
  slotsFreed: number;
  agentSwitched: boolean;
  status: FleetStatus;
}

export type ToolStateKind = 'pending' | 'running' | 'completed' | 'error';

export const TOOL_STATE_KINDS: readonly ToolStateKind[] = [
  'pending',
  'running',
  'completed',
  'error',
];

export function toolStateKind(state: ToolState): ToolStateKind {
  return state.state;
}

/**
 * Resolver used for tool parts that carry no stamped `safety` field
 * (historical sessions): maps a tool name to its current category, or
 * `null` when the name is unknown to the client.
 */
export type SafetyResolver = (toolName: string) => SafetyCategory | null;

/**
 * Safety-dot colour for a tool call (F7-7): the explicit category stamped
 * by the engine when the call was gated; for a part persisted before the
 * field existed, the category the engine reports for that tool name *now*
 * (via `resolve`, backed by `GET /tools/safety`); `uncategorized` (gray)
 * when neither is known. The old F7-1 `permission`/`mutating` fields are
 * deliberately ignored - the runtime verdict is not a safety category.
 */
export function safetyCategory(part: ToolPart, resolve?: SafetyResolver): SafetyCategory {
  if (isSafetyCategory(part.safety)) {
    return part.safety;
  }
  const derived = resolve?.(part.name) ?? null;
  return derived ?? 'uncategorized';
}

/** One row of `GET /tools/safety` (F7-7). */
export interface ToolSafetyEntry {
  name: string;
  /** `built-in`, `mcp:<server>` or `plugin`. */
  source: string;
  category: SafetyCategory;
  default_category: SafetyCategory;
  is_override: boolean;
  /** The `tool_safety` key that produced the override (name or glob). */
  override_pattern?: string;
}

/**
 * One tool as resolved by `GET /tools/list` — the per-tool enable/disable
 * + description view of the Settings "Tools" tab.
 */
export interface ResolvedTool {
  name: string;
  enabled: boolean;
  /** Effective description (user override or the built-in one). */
  description?: string | null;
  isReadOnly?: boolean;
  safety?: SafetyCategory;
  /** `built-in`, `mcp:<server>`, `plugin` or `ssh` (free-form on the engine). */
  source?: string;
}

/** `GET /tools/list` / `PUT /tools/config` payload. */
export interface ToolListResponse {
  tools: ResolvedTool[];
}

/** Per-tool config delta accepted by `PUT /tools/config`. */
export interface ToolConfigPatch {
  enabled?: boolean;
  description?: string;
}

/** `GET /tools/safety` / `PUT /tools/safety` payload (F7-7). */
export interface ToolSafetyResponse {
  tools: ToolSafetyEntry[];
  /** Number of tools currently `uncategorized`. */
  uncategorized: number;
  categories: SafetyCategory[];
  /** Raw `tool_safety` maps of each config layer. */
  overrides: { global: Record<string, string>; project: Record<string, string> };
}

// ---------------------------------------------------------------------------
// M4: agents, skills, MCP, config
// ---------------------------------------------------------------------------

export interface AgentInfo {
  name: string;
  description?: string | null;
  /**
   * Effective model for this agent: the preset's own model if it pins one,
   * else `config.models.<name>`, else the global `config.model`.
   */
  model?: string | null;
  builtin: boolean;
  source?: string | null;
}

export interface AgentListResponse {
  agents: AgentInfo[];
}

export interface McpStatus {
  name: string;
  enabled: boolean;
  connected: boolean;
  tool_count: number;
  error?: string | null;
}

export interface McpListResponse {
  servers: McpStatus[];
}

/** Transport of one MCP server entry (`config.mcp.<name>.transport`). */
export type McpTransport = 'stdio' | 'http';

/**
 * One MCP server definition as written to `config.mcp.<name>` (stdio:
 * command/args/env; http: url/headers). `enabled` defaults to true in the UI.
 */
export interface McpServerInput {
  transport: McpTransport;
  command?: string;
  args?: string[];
  env?: Record<string, string>;
  url?: string;
  headers?: Record<string, string>;
  enabled?: boolean;
}

/** Reply of the (new) `POST /mcp` / `PUT|DELETE /mcp/{name}` endpoints. */
export interface McpServerResponse {
  server?: McpStatus;
  servers?: McpStatus[];
}

/** TOR C: one declared plugin from `GET /plugins?directory=` (`declared` array). */
export interface DeclaredPlugin {
  name: string;
  repo: string;
  url: string;
  enabled: boolean;
  installed: boolean;
  /**
   * Plan B: version of the installed plugin (omitted by engines that predate
   * the version-aware install/update path).
   */
  version?: string;
  /**
   * Plan B: whether the release binary for the running platform is present
   * (`missing` = the plugin was installed without a usable build for this OS).
   */
  binary?: 'present' | 'missing';
}

/** TOR C: `GET /plugins?directory=` payload (plus legacy host introspection). */
export interface PluginsResponse {
  declared: DeclaredPlugin[];
  plugins?: string[];
  hooks?: string[];
  attached?: boolean;
}

/** TOR C: `POST /plugins/{name}/install|toggle` payload. */
export interface PluginResponse {
  plugin: DeclaredPlugin;
}

/** Central registry entry from `GET /plugins/registry` (installable plugin). */
export interface RegistryPlugin {
  name: string;
  repo: string;
  url: string;
  description: string;
  /** Latest version advertised by the registry (absent on older engines). */
  version?: string;
}

/** `GET /plugins/registry` payload: the installable-plugin catalogue. */
export interface PluginRegistryResponse {
  plugins: RegistryPlugin[];
}

export interface ResolvedSkill {
  name: string;
  description?: string | null;
  content: string;
  source: 'bundled' | 'global' | 'project';
  path: string;
  enabled: boolean;
}

/** One member of the parallel-agents fleet (`fleet.members` in config). */
export interface FleetMember {
  name: string;
  agent: string;
  model: string;
}

/**
 * `POST /fleet/generate?directory=` - fleet members proposed by the engine from
 * the configured providers. `fallback` is set when the LLM call was not usable
 * and the engine produced a deterministic list instead; `warning` carries the
 * provider error (or `null` when the generation went through the LLM).
 */
export interface FleetGenResponse {
  members: FleetMember[];
  generationModel: string;
  fallback: boolean;
  warning: string | null;
}

/** `delegation` section of the config: only `max_concurrent` (1..16, default 3). */
export interface DelegationConfig {
  max_concurrent: number;
}

/** Parallel-agents fleet config (`fleet` section of the config). */
export interface FleetConfig {
  enabled: boolean;
  members: FleetMember[];
}

export interface ResolvedConfig {
  model: string;
  provider: string;
  max_tokens: number;
  api_key?: string | null;
  /** Per-agent-type model overrides (`{ code, ask, plan, debug, orchestrator }`). */
  models?: Record<string, string>;
  /** Raw provider overrides from config (resolved view is `ConfigResponse.providers`). */
  providers?: ProviderSpec[];
  context_budget?: number;
  tool_output_cap?: number;
  /** YOLO mode: auto-allow every tool call without asking. */
  yolo?: boolean;
  /** Reasoning/thinking effort: `off` | `low` | `medium` | `high` | `max`. */
  thinking?: string;
  /** Parallel-agents fleet (absent = disabled with no members). */
  fleet?: FleetConfig;
  /** WP-DELEGATION: sub-agent delegation policy (absent on older engines = defaults). */
  delegation?: DelegationConfig;
  permission: unknown;
  mcp: unknown;
  skills: unknown;
  terminal: unknown;
  runtimes: unknown;
  /** Client-only UI overrides: custom CSS (plain text, never executed by the engine). */
  ui?: UiConfig;
  /** WP-BROWSER2 (F7-6): how the agent's browser is shown. */
  browser?: BrowserConfig;
  /** F7-7: `{ "<tool name or glob>": SafetyCategory }` (merged global + project). */
  tool_safety?: Record<string, string>;
  /** WP-AUTOVERIFY (F8-1): autonomous frontend verification policy. */
  verify?: VerifyConfig;
  /** Pre-computed project code map injected into the system prompt (opt-in). */
  code_map?: {
    enabled?: boolean;
    max_tokens?: number;
    max_depth?: number;
    overrides?: Record<string, string>;
  };
  /** Module dependency graph for the code_graph_* tools (opt-in). */
  code_graph?: {
    enabled?: boolean;
    max_files?: number;
    ignore_patterns?: string[];
  };
  /** Built-in full-text code index behind code_index_* and Find in Files (on by default). */
  code_index?: {
    enabled?: boolean;
    max_files?: number;
  };
  /** AST-aware structural search backing the code_ast tool (opt-in). */
  ast_search?: {
    enabled?: boolean;
    max_files?: number;
    languages?: string[];
  };
  /** Remote-server access through the `ssh` tool (on by default). */
  ssh?: {
    enabled?: boolean;
  };
  /** Xdebug (DBGp) debugger: listener, path mappings, SSH tunnels (opt-in). */
  xdebug?: XdebugConfigDto | boolean;
  /** Session sharing host (invites, guests, tunnel) - off by default. */
  share?: {
    enabled?: boolean;
    /** Public path the tunnel proxies (`/` by default). */
    path?: string;
    /**
     * ngrok authtoken (global scope). GET /config always returns `null`
     * (redacted); sending `null` back keeps the stored value.
     */
    ngrok_authtoken?: string | null;
    /** Collaboration with guests (locks, chat, conflicts). */
    guest_policy?: ShareGuestPolicyDto;
  };
}

/** `share.guest_policy`: what guests of a shared session can do. */
export interface ShareGuestPolicyDto {
  /** Master switch (global only, off by default). */
  enabled?: boolean;
  locks?: {
    enabled?: boolean;
    auto_lock_on_write?: boolean;
    manual_ttl_secs?: number;
    guest_can_lock?: boolean;
  };
  negotiation?: { enabled?: boolean; timeout_secs?: number; max_patch_bytes?: number };
  chat?: { enabled?: boolean; to_model_default?: boolean };
  expose_changes?: boolean;
  expose_files?: boolean;
}

/** `verify` config section (WP-AUTOVERIFY / F8-1). */
export type FrontendVerify = 'auto' | 'ask' | 'off';

export const FRONTEND_VERIFY_MODES: readonly FrontendVerify[] = ['auto', 'ask', 'off'];

export function isFrontendVerify(value: unknown): value is FrontendVerify {
  return (
    typeof value === 'string' && (FRONTEND_VERIFY_MODES as readonly string[]).includes(value)
  );
}

export type BuildTestMode = 'auto' | 'ask' | 'off';

export const BUILD_TEST_MODES: readonly BuildTestMode[] = ['auto', 'ask', 'off'];

export function isBuildTestMode(value: unknown): value is BuildTestMode {
  return typeof value === 'string' && (BUILD_TEST_MODES as readonly string[]).includes(value);
}

export interface VerifyConfig {
  /** `auto` (default): verify without asking; `ask`: ask once; `off`: no policy. */
  frontend?: FrontendVerify;
  /** `auto` (default): agent runs builds/tests; `ask`: ask first; `off`: no policy. */
  buildTest?: BuildTestMode;
}

/** `browser` config section (WP-BROWSER2 / F7-6). */
export type BrowserDisplay = 'headed' | 'viewer' | 'drawer';

export const BROWSER_DISPLAYS: readonly BrowserDisplay[] = ['headed', 'viewer', 'drawer'];

export function isBrowserDisplay(value: unknown): value is BrowserDisplay {
  return typeof value === 'string' && (BROWSER_DISPLAYS as readonly string[]).includes(value);
}

export interface BrowserConfig {
  display?: BrowserDisplay;
  /** Top-left corner for the headed window (screen px), `[x, y]`. */
  windowPosition?: [number, number];
}

/** `GET /session/{id}/browser` (WP-BROWSER2 / F7-6). */
export interface BrowserState {
  sessionID: string;
  directory: string;
  display: BrowserDisplay;
  /** A browser process is live for the session. */
  open: boolean;
  /** Visible OS window (headed mode); `null` when no browser is open. */
  headed: boolean | null;
  url: string;
  title: string;
  running: boolean;
  streaming: boolean;
}

/** One frame: `GET /session/{id}/browser/frame` and `browser.frame` SSE properties. */
export interface BrowserFrame {
  sessionID: string;
  directory: string;
  url: string;
  title: string;
  media_type: string;
  /** Raw base64 (no `data:` prefix). */
  data: string;
  width: number;
  height: number;
  seq: number;
  headed: boolean;
}

/** `POST /session/{id}/browser/{action}` actions. */
export type BrowserAction =
  'navigate' | 'back' | 'forward' | 'reload' | 'click' | 'type' | 'screenshot' | 'close';

export interface BrowserActionResult {
  sessionID: string;
  action?: string;
  ok?: boolean;
  text?: string;
  url?: string;
  title?: string;
  structured?: unknown;
  image?: { media_type: string; data: string };
  closed?: boolean;
}

/** Client-only UI overrides (`ui` section of the config). */
export interface UiConfig {
  customCss?: string;
  custom_css?: string;
  customCssFiles?: string[];
  custom_css_files?: string[];
}

/**
 * Wire protocol of a provider. `cli` is not an HTTP protocol at all: it drives
 * an external agentic CLI (Claude Code) as a subprocess, is always keyless and
 * has no endpoint/base URL.
 */
export type ProviderKind = 'openai' | 'anthropic' | 'cli';

/** One provider (name, endpoint, API key, known models). */
export interface ProviderSpec {
  name: string;
  kind: ProviderKind;
  endpoint?: string | null;
  api_key?: string | null;
  models: string[];
  /** True when an API key is resolvable (explicit or env var). */
  has_key?: boolean;
  /**
   * Provider-specific extra fields declared by the catalog (WP-LLM F3-2).
   * Values are raw JSON on the wire: CLI providers store booleans
   * (`allow_write`) and numbers (`timeout_secs`) here, not just strings.
   */
  extra?: Record<string, unknown>;
}

/** Capability flags of a CLI backend (`GET /cli/backends`, camelCase wire names). */
export interface CliCapabilities {
  streaming: boolean;
  resume: boolean;
  system_prompt: boolean;
  tool_events: boolean;
  usage: boolean;
  images: boolean;
  mcp: boolean;
}

/** One agentic CLI the engine can drive as a provider (`GET /cli/backends`). */
export interface CliBackend {
  id: string;
  label: string;
  /** The binary was found on this machine; `binary` may still be null otherwise. */
  available: boolean;
  binary: string | null;
  version: string | null;
  capabilities: CliCapabilities;
  /** Model ids offered by default when adding this backend as a provider. */
  defaultModels: string[];
  /** Environment variable that overrides the discovered binary path. */
  envOverride: string;
}

/** What the installed binary advertises (`features` of a probe result). */
export interface CliProbeFeatures {
  /** First line of `--version`; null when the binary did not answer. */
  version: string | null;
  /** Advertised long flags (`--foo`), sorted. Empty when `--help` did not answer. */
  flags: string[];
}

/** `POST /cli/backends/{id}/probe` result; `code` is null when killed. */
export interface CliProbeResult {
  id: string;
  ok: boolean;
  code: number | null;
  stdout: string;
  stderr: string;
  /** Null when no binary was found. The engine has no login-status probe. */
  features: CliProbeFeatures | null;
  /** Models the CLI itself reports (e.g. `codex debug models`); empty when unknown. */
  models?: string[];
}

/** One precondition of `POST /cli/backends/{id}/deploy`. */
export interface CliDeployCheck {
  /** Stable id: `binary`, `bebok-tools` or `mcp-server`. */
  name: string;
  ok: boolean;
  /** Reason or evidence, in English like the probe's stderr. */
  detail: string;
}

/**
 * `POST /cli/backends/{id}/deploy?directory=` result: whether the next turn can
 * mount Bebok's tools. `repaired` is true only when the engine changed something.
 */
export interface CliDeployResult {
  id: string;
  ok: boolean;
  checks: CliDeployCheck[];
  repaired: boolean;
  message: string;
}

/** One file of a managed CLI profile (`GET /cli/profile/{provider}`). */
export interface CliProfileFile {
  /** Path relative to the profile directory. */
  name: string;
  contents: string;
}

/**
 * Read-only preview of the managed profile a CLI provider would use
 * (`GET /cli/profile/{provider}?directory=`). Serialised snake_case by the
 * engine (plain serde struct); `env` is a list of `[key, value]` pairs.
 */
export interface CliProfilePreview {
  dir: string;
  files: CliProfileFile[];
  args: string[];
  env: [string, string][];
  flags: string[];
  version: string | null;
}

/** `POST /providers/copilot/authorize` answer: one GitHub web-OAuth session. */
export interface CopilotAuthorizeStart {
  loginId: string;
  authorizeUrl: string;
  redirectUri: string;
  mode: 'loopback' | 'paste';
  expiresIn: number;
}

/**
 * `POST /providers/copilot/device/start` answer: one GitHub Device Flow login
 * (used when no OAuth App client secret is configured).
 */
export interface CopilotDeviceStart {
  loginId: string;
  userCode: string;
  verificationUri: string;
  verificationUriComplete?: string | null;
  /** Seconds until the user code expires. */
  expiresIn: number;
  /** Minimum seconds between polls, as GitHub suggests. */
  interval: number;
  mode: 'device';
}

/**
 * Any login start the Copilot flow can return: the web-OAuth session
 * (`loopback` / `paste`) or the Device Flow session (`device`). Narrow on `mode`.
 */
export type CopilotAuthorizeResult = CopilotAuthorizeStart | CopilotDeviceStart;

/** `GET /providers/copilot/login/{id}` answer: poll state of one login. */
export interface CopilotLoginPoll {
  status: 'pending' | 'done' | 'failed';
  login?: string | null;
  error?: string | null;
}

/** `POST /providers/copilot/exchange` body: trade the OAuth code for a token. */
export interface CopilotExchangeBody {
  loginId: string;
  code: string;
}

/** `POST /providers/copilot/exchange` answer. */
export interface CopilotExchangeResult {
  ok: boolean;
  login: string;
}

/** `GET /providers/copilot/status` answer: whether Copilot is logged in. */
export interface CopilotStatus {
  configured: boolean;
  login?: string | null;
  /** Exact callback URL to register on GitHub (engine's own bind address). */
  redirectUri?: string;
}

/** Executable paths for language runtimes (resolved with defaults). */
export interface Runtimes {
  python: string;
  python3: string;
  node: string;
  php: string;
  docker: string;
  git: string;
}

export interface DockerStatus {
  executable: string;
  available: boolean;
  version?: string | null;
  error?: string | null;
}

/** One stored config scope in `bebok.db` (`global` or `project:<dir>`), secrets redacted. */
export interface ConfigScopeDoc {
  /** Scope key: `global` or `project:<dir>`. */
  scope: string;
  /** Whether the scope holds any key. */
  exists: boolean;
  /** Pretty-printed JSON of the scope (`{}` when empty). */
  content: string;
}

/** Which layer `PUT /config` writes to. */
export type ConfigScope = 'project' | 'global';

/** Shape of `GET /config` / `PUT /config` (resolved view + raw scope documents). */
export interface ConfigResponse {
  config: ResolvedConfig;
  /** Effective provider registry (built-ins + config overrides). */
  providers: ProviderSpec[];
  skills: ResolvedSkill[];
  mcp: McpStatus[];
  agents: AgentInfo[];
  runtimes: Runtimes;
  /** Stored scope contents for the raw JSON editor. */
  scopes: { global: ConfigScopeDoc; project: ConfigScopeDoc };
}

/** Body of `POST /config/copy?directory=<target>`. */
export interface ConfigCopyRequest {
  /** Project whose project-scope config is copied into the target. */
  source_directory: string;
}

// ---------------------------------------------------------------------------
// M6: explorer (/fs/*), providers (/models), session lifecycle
// ---------------------------------------------------------------------------

/** One directory entry from `GET /fs/tree`. */
export interface FsEntry {
  name: string;
  path: string;
  is_dir: boolean;
}

export interface FsTreeResponse {
  path: string;
  entries: FsEntry[];
}

/** One hit of `GET /fs/definition` (Explorer Ctrl/Cmd+click). */
export interface FsDefinitionHit {
  path: string;
  /** 1-based. */
  line: number;
  /** 1-based. */
  column: number;
  kind: string;
  snippet: string;
}

export interface FsDefinitionResponse {
  symbol: string;
  results: FsDefinitionHit[];
  parsed_files: number;
  truncated: boolean;
  /** The caret is on the declaration itself (POST only). */
  on_declaration?: boolean;
}

/** One completion suggestion (`POST /fs/complete`). */
export interface FsCompleteItem {
  label: string;
  /** `variable`, `parameter`, `function`, `class`, …, `keyword`. */
  kind: string;
  detail?: string;
  path?: string;
  line?: number;
  /** Definition line (signature) for symbols. */
  snippet?: string;
  /** `local` | `file` | `project` | `keyword`. */
  source: 'local' | 'file' | 'project' | 'keyword';
}

/** Body of `POST /fs/complete`. `text` is the unsaved buffer, `offset` a UTF-8 byte offset. */
export interface FsCompleteRequest {
  path: string;
  text: string;
  offset: number;
  limit?: number;
}

export interface FsCompleteResponse {
  prefix: string;
  items: FsCompleteItem[];
}

/** Options of `GET /fs/search` (Explorer "Find in Files"). */
export interface FsSearchOptions {
  caseSensitive?: boolean;
  wholeWord?: boolean;
  regex?: boolean;
  /** File-name globs, e.g. `*.rs, !*.min.js`. */
  mask?: string;
  /** Project-relative folders / files to search in; empty = whole project. */
  scopes?: string[];
  limit?: number;
}

export interface FsTextHit {
  path: string;
  /** 1-based. */
  line: number;
  /** 1-based, in characters. */
  column: number;
  length: number;
  text: string;
}

export interface FsSymbolHit {
  name: string;
  path: string;
  line: number;
  column: number;
  kind: string;
  snippet: string;
}

/** `GET /fs/files` - every project file (Go to File, Ctrl/Cmd+Shift+N). */
export interface FsFilesResponse {
  files: string[];
  truncated: boolean;
}

/**
 * `POST /fs/resolve` - how one path mentioned in text maps onto the project.
 *  - `exact`      relative path exists as a file
 *  - `suffix`     unique suffix match against the project file list
 *  - `ambiguous`  several files match; `path` is the best-ranked one
 *  - `dir`        the path exists but is a directory
 *  - `none`       nothing in the project matches (the link must not work)
 *  - `unavailable` the engine does not serve `/fs/resolve` (client-side only)
 */
export type PathResolveStatus = 'exact' | 'suffix' | 'ambiguous' | 'dir' | 'none' | 'unavailable';

/** One entry of `POST /fs/resolve`'s `results` array. */
export interface FsResolveResult {
  /** The input exactly as it was sent (the key to map results back by). */
  input: string;
  status: PathResolveStatus;
  /** Project-relative path (`/`-separated); null for `none`. */
  path?: string | null;
  /** Line number parsed from a `:42` / `:42:7` suffix, when present. */
  line?: number | null;
  /** Ranked matches for `ambiguous` (best first, `path` included). */
  candidates?: string[];
}

/** `GET /fs/symbols` - definitions whose name contains the query. */
export interface FsSymbolsResponse {
  symbols: FsSymbolHit[];
}

export interface FsSearchResponse {
  text: {
    results: FsTextHit[];
    files_matched: number;
    files_searched: number;
    truncated: boolean;
  };
  symbols: FsSymbolHit[];
  /** The built-in code index ranked the scanned files. */
  indexed: boolean;
}

export interface FsFileResponse {
  path: string;
  content: string;
  /** Present when `?binary=true` – the file was read as raw bytes. */
  binary?: boolean;
  /** MIME type detected from the file extension (only when `binary: true`). */
  media_type?: string;
}

/** `GET /fs/extract` - plain text extracted from a document (PDF, DOCX, …). */
export interface FsExtractResponse {
  path: string;
  /** Sniffed kind label: `PDF`, `DOCX`, `XLSX`, `PPTX`, `ODT`, `RTF`, `EPUB`. */
  kind: string;
  media_type: string;
  title: string | null;
  /** Number of units (pages, slides, sheets, chapters or sections). */
  units: number;
  /** Name of one unit: `page`, `slide`, `sheet`, `chapter`, `section`. */
  unit_name: string;
  /** `false` for a scanned document without a text layer. */
  has_text: boolean;
  text: string;
  warnings: string[];
}

export interface ModelsResponse {
  provider: string;
  models: string[];
}

export interface CreateSessionResult {
  sessionID: string;
  parent?: [string, number] | null;
}

export interface ExportResponse {
  session: SessionMeta;
  messages: Message[];
}

export interface CompactResponse {
  /** The *new* (forked) session holding the summary + tail. */
  sessionID: string;
  parent: [string, number];
  /** Context size before compaction (last-call gauge, else an estimate). */
  before?: number;
  /** Estimated context size of the forked transcript. */
  after?: number;
}

/** One transcript message in a compaction preview (`index` = position in the transcript). */
export interface CompactPreviewMessage {
  index: number;
  role: string;
  excerpt: string;
  tokens: number;
}

/**
 * `POST /session/{id}/compact/preview` - what a compaction would do, without
 * forking. Messages with `index < cutoff` are summarized; the rest are kept.
 */
export interface CompactPreviewResponse {
  /** First kept message index: messages `0..cutoff-1` get summarized. */
  cutoff: number;
  /** Total number of messages in the transcript. */
  total: number;
  /** Number of messages kept verbatim after the summary. */
  kept: number;
  /** Estimated context size before compaction. */
  before: number;
  /** Estimated context size of the compacted transcript. */
  after: number;
  messages: CompactPreviewMessage[];
}

export interface DeleteSessionResponse {
  sessionID: string;
  directory: string;
  deleted: boolean;
  /**
   * WP-GIT: the deleted session's directory was a Bebok git worktree. The
   * engine never removes it as a side effect - the client may *offer* removal
   * through `EngineClient.removeWorktree` (explicit, separate call).
   */
  is_worktree?: boolean;
  /** Worktree path (same as `directory`) when `is_worktree`. */
  worktree_path?: string | null;
  worktree_branch?: string | null;
  /** Project root that owns the worktree (`<root>/.bebok/worktrees/...`). */
  project_root?: string | null;
}

// ---------------------------------------------------------------------------
// WP-GIT: git probe + worktree-backed sessions
// ---------------------------------------------------------------------------

/** `GET /projects/{id}/git` (mirrors `bebok_core::git::GitInfo` + project fields). */
export interface ProjectGitInfo {
  project_id: string;
  /** Registered, engine-normalised project path. */
  path: string;
  /** `<path>/.bebok/worktrees`, engine-built. */
  worktrees_dir: string;
  /** False for a non-repo directory or a host without `git`; other fields are then null. */
  is_repo: boolean;
  root: string | null;
  /** Current branch; null on a detached HEAD. */
  branch: string | null;
  remote_url: string | null;
  is_github: boolean;
  /** `git status --porcelain` line count (staged + unstaged + untracked). */
  dirty_count: number | null;
}

/** `POST /session` `worktree` field: run the session in a fresh git worktree. */
export interface WorktreeSpec {
  /** Branch to check out (created from `base` when new); also the path below `.bebok/worktrees`. */
  branch: string;
  /** Start point for a new branch; engine default is the current HEAD. */
  base?: string;
}

/** `POST /session` answer when a `worktree` spec was sent. */
export interface CreateWorktreeSessionResponse extends CreateSessionResponse {
  /** Normalised worktree path the session is bound to. */
  directory: string;
  worktree: { path: string; branch: string };
}

/** `POST /projects/{id}/git/worktree/remove` answer. */
export interface RemoveWorktreeResponse {
  removed: boolean;
  path: string;
}

// ---------------------------------------------------------------------------
// Git panel (read ops): status / log / branches / show
// ---------------------------------------------------------------------------

/** One file row of `git status --porcelain=v1` (`bebok_core::git::GitFileStatus`). */
export interface GitFileStatus {
  path: string;
  /** Index (staged) status code, `' '` when nothing staged for this file. */
  x: string;
  /** Worktree (unstaged) status code, `' '` when nothing unstaged. */
  y: string;
  staged: boolean;
  unstaged: boolean;
  untracked: boolean;
  /** Previous path of a rename, `null` otherwise. */
  renamed_from: string | null;
}

/** `GET /projects/{id}/git/status` (`bebok_core::git::GitStatus`). */
export interface GitStatus {
  branch: string | null;
  ahead: number;
  behind: number;
  files: GitFileStatus[];
}

/** One commit row of `GET /projects/{id}/git/log` (`bebok_core::git::GitLogEntry`). */
export interface GitLogEntry {
  hash: string;
  parents: string[];
  author: string;
  email: string;
  /** Commit time, seconds since epoch. */
  ts: number;
  subject: string;
  body: string;
  /** Decorations (`git log --decorate`), e.g. `HEAD -> main`, `tag: v1.0`. */
  refs: string[];
}

/** `GET /projects/{id}/git/log?limit&skip&path` answer. */
export interface GitLogResponse {
  entries: GitLogEntry[];
  /** The engine returned a full page - asking for the next `skip` may yield more. */
  has_more: boolean;
}

/** One local branch row (`bebok_core::git::GitBranch`). */
export interface GitBranch {
  name: string;
  current: boolean;
  upstream: string | null;
  ahead: number;
  behind: number;
  last_commit: string;
  last_ts: number;
}

/** `GET /projects/{id}/git/branches` answer. */
export interface GitBranchesResponse {
  current: string | null;
  branches: GitBranch[];
}

/** One file touched by a commit (`bebok_core::git::GitShowFile`). */
export interface GitShowFile {
  /** Name-status code: `A`, `M`, `D`, `R100`, … */
  status: string;
  path: string;
}

/** `GET /projects/{id}/git/show?rev=` answer (`bebok_core::git::GitShow`). */
export interface GitShow {
  hash: string;
  subject: string;
  /** Unified diff of the commit, capped by the engine at 2 MB. */
  diff: string;
  files: GitShowFile[];
}

// ---------------------------------------------------------------------------
// Git panel (write ops): stage / commit / stash / branch / sync / config / …
// ---------------------------------------------------------------------------

/** `git reset --<mode>`; `hard` discards work-tree changes and needs `confirm`. */
export type GitResetMode = 'soft' | 'mixed' | 'hard';

/** Scope of a `git config` write; `global` needs `confirm`. */
export type GitConfigScope = 'local' | 'global';

/** `POST /projects/{id}/git/commit` answer: the new (or amended) commit hash. */
export interface GitCommitResponse {
  hash: string;
}

/** One remote with its fetch URL (`GET /projects/{id}/git/remotes`). */
export interface GitRemote {
  name: string;
  url: string;
}

/** `GET /projects/{id}/git/remotes` answer. */
export interface GitRemotesResponse {
  remotes: GitRemote[];
}

/** One `git stash list` entry. */
export interface GitStashEntry {
  /** Position in the stash stack (0 = most recent). */
  index: number;
  /** `stash@{0}` style selector. */
  name: string;
  message: string;
}

/** `GET /projects/{id}/git/stash` answer. */
export interface GitStashListResponse {
  stashes: GitStashEntry[];
}

/** One path with unresolved merge conflicts. */
export interface GitConflict {
  path: string;
  /** Number of unresolved index stages (1..3). */
  stages: number;
}

/** `GET /projects/{id}/git/conflicts` answer. */
export interface GitConflictsResponse {
  conflicts: GitConflict[];
}

/** `GET /projects/{id}/git/config?key=` answer; `value` is null when unset. */
export interface GitConfigResponse {
  key: string;
  value: string | null;
}

/** Which VCS/forge CLIs the engine host has on `PATH`. */
export interface GitTools {
  git: boolean;
  gh: boolean;
  glab: boolean;
}

/** `GET /projects/{id}/git/tools` answer. */
export interface GitToolsResponse {
  tools: GitTools;
}

/** `POST /projects/{id}/git/forge` answer: the forge CLI's combined output. */
export interface GitForgeResponse {
  ok: boolean;
  output: string;
}

/** `POST /git/clone` answer: the freshly registered project. */
export interface GitCloneResponse {
  ok: boolean;
  project_id: string;
  path: string;
}

// ---------------------------------------------------------------------------
// M6: debug log
// ---------------------------------------------------------------------------

export interface DebugEntry {
  ts: number;
  source: 'llm' | 'http';
  kind: 'request' | 'response' | 'error';
  title: string;
  detail: string;
}

/** One captured LLM call: full wire request + assembled response (memory-only, last 2). */
export interface DebugLlmCall {
  id: number;
  ts: number;
  model: string;
  request: unknown;
  response: unknown;
}

export interface DebugLogResponse {
  entries: DebugEntry[];
  maxChars: number;
  /** Last 2 full LLM request/response payloads (absent on old engines). */
  calls?: DebugLlmCall[];
}

// ---------------------------------------------------------------------------
// M5: terminal (PTY)
// ---------------------------------------------------------------------------

/** One terminal session returned by `GET /pty`. */
export interface PtyInfo {
  pty_id: string;
  cwd?: string | null;
  command: string;
  title?: string | null;
  exited: boolean;
  exit_code?: number | null;
}

export interface PtyListResponse {
  ptys: PtyInfo[];
}

export interface CreatePtyResponse {
  ptyId: string;
}

export interface PtyTicketResponse {
  ptyId: string;
  ticket: string;
}

// ---------------------------------------------------------------------------
// F5: projects registry (`/projects`) + directory picker (`/fs/browse`)
// ---------------------------------------------------------------------------

/** One registered project directory (mirrors `bebok_core::config::projects::ProjectEntry`). */
export interface ProjectEntry {
  id: string;
  name: string;
  /** Absolute, engine-normalised path - never split it client-side. */
  path: string;
  added_at: number;
  last_opened_at: number | null;
  pinned: boolean;
  /**
   * Free-form group name for the project switcher's collapsible sections
   * (F6-7). `null` (or missing, for entries from an older engine) means
   * "ungrouped".
   */
  group?: string | null;
}

export interface ProjectsListResponse {
  projects: ProjectEntry[];
}

/**
 * `PATCH /projects/{id}` body.
 *
 * Wire contract for `group` (mirrors `bebok_core::config::projects::ProjectPatch`):
 * omit the field to leave the group unchanged; send `''` (or whitespace-only)
 * to ungroup; send a non-empty name to set/move the group. There is no
 * separate "create group" call - a project's `group` value *is* the group.
 */
export interface ProjectPatch {
  name?: string;
  pinned?: boolean;
  group?: string;
}

/** WP-CHANGES (F6-9): which baseline a change diff / revert is computed against. */
export type ChangeBaseline = 'git' | 'snapshot';

/** One engine-tracked file change (`GET /session/{id}/changes`). */
export interface ChangeEntry {
  /** Project-relative path, forward slashes. */
  path: string;
  added: number;
  removed: number;
  baseline: ChangeBaseline;
  /** Whether the file currently exists on disk. */
  exists: boolean;
  /** F9-6: session that made the change (the main session or a descendant). */
  sessionID?: string;
  /** F9-6: label - the child's alias, or the session agent name for the main session (e.g. `main`). */
  agent?: string;
  /** F9-6: the change was made by a child (sub-agent) session. */
  isChild?: boolean;
}

export interface ChangesResponse {
  changes: ChangeEntry[];
}

/** `GET /session/{id}/changes/diff?path=`: a plain unified diff string. */
export interface ChangeDiffResponse {
  path: string;
  diff: string;
  baseline: ChangeBaseline;
  added: number;
  removed: number;
}

/** `POST /session/{id}/changes/revert`. */
export interface RevertChangeResponse {
  path: string;
  baseline: ChangeBaseline;
  exists: boolean;
}

/** One row of the directory picker: always a directory, never a file. */
export interface FsBrowseEntry {
  name: string;
  path: string;
  hidden: boolean;
  readable: boolean;
}

export interface FsBrowseResponse {
  /** The listed directory, or null when the response carries the host roots. */
  path: string | null;
  entries: FsBrowseEntry[];
}

// ---------------------------------------------------------------------------
// F7-5: usage statistics (`GET /stats`)
// ---------------------------------------------------------------------------

/** Token/cost totals shared by every stats row (`bebok_core::stats::Totals`). */
export interface StatsTotals {
  sessions: number;
  /** User prompts. */
  turns: number;
  /** LLM round-trips. */
  llm_calls: number;
  tool_calls: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  /** Sum over calls with known pricing; null when none had a price. */
  cost: number | null;
  /** Calls whose model had no pricing entry. */
  cost_unknown_calls: number;
}

/** One breakdown row (model / provider / agent / project): `key` + totals. */
export interface StatsBucket extends StatsTotals {
  key: string;
}

export interface StatsDay {
  /** `YYYY-MM-DD` (UTC). */
  day: string;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  cost: number | null;
  llm_calls: number;
  tool_calls: number;
}

export interface StatsSessionRow extends StatsTotals {
  id: string;
  title: string | null;
  directory: string;
  agent: string;
  updated_at: number;
}

export interface StatsToolRow {
  name: string;
  calls: number;
  errors: number;
}

export interface StatsResponse {
  range: {
    directory: string | null;
    from: number | null;
    to: number | null;
    scanned_sessions: number;
  };
  totals: StatsTotals;
  by_model: StatsBucket[];
  by_provider: StatsBucket[];
  by_agent: StatsBucket[];
  by_project: StatsBucket[];
  /** 30 contiguous days, oldest first. */
  by_day: StatsDay[];
  top_sessions: StatsSessionRow[];
  tools: StatsToolRow[];
  compaction: { count: number; avg_context_before: number | null };
}

export interface StatsQuery {
  directory?: string | null;
  /** Epoch ms or ISO date. */
  from?: number | string | null;
  to?: number | string | null;
}

// ---------------------------------------------------------------------------
// F9-14: background process registry (`bash background:true` / `bash_kill`)
// ---------------------------------------------------------------------------

/**
 * One registry row as serialised by the engine (snake_case struct fields) plus
 * the per-request decorations of `GET /session/{id}/processes` (`agent`, and
 * `port`/`url` when detected in the log).
 */
export interface ProcessInfo {
  /** uuid */
  id: string;
  /** camelCase alias some payloads carry; `session_id` is the canonical field. */
  sessionID?: string;
  session_id: string;
  command: string;
  cwd: string;
  pid: number;
  /** Unix ms. */
  started_at: number;
  status: 'running' | 'exited';
  exit_code?: number | null;
  /** Unix ms, set once exited. */
  ended_at?: number | null;
  /** Absolute path of `<root>/.bebok/run/<id>.log`. */
  log_path: string;
  /** Child alias or the owning session's agent name. */
  agent: string;
  /** First `http://localhost:<port>` / `127.0.0.1:<port>` / "port <n>" seen in the log. */
  port?: number;
  url?: string;
}

/** `GET /session/{id}/processes` (includes descendant sessions). */
export interface SessionProcessesResponse {
  processes: ProcessInfo[];
}

/** `GET /processes/{id}/log?tail=<bytes>`. */
export interface ProcessLogResponse {
  id: string;
  log: string;
  /** Total size of the log file in bytes (before the tail cut). */
  size: number;
}

/** `GET /code-index/status?directory=` payload: built-in code-index snapshot. */
export interface IndexStatusResponse {
  /** `ready` | `indexing` | `disabled` (`code_index.enabled = false` or a failed build). */
  status: string;
  files: number;
  symbols: number;
  /** Legacy full-rebuild echo of the former plugin; the engine no longer sends it. */
  rebuild?: boolean;
}

/** `POST /code-index/rebuild?directory=` payload: status snapshot after the kick. */
export interface IndexRebuildResponse {
  status: string;
  files: number;
  symbols: number;
  /** Legacy full-rebuild echo of the former plugin; the engine no longer sends it. */
  rebuild?: boolean;
  /** `false` = the rebuild did not start. */
  ok?: boolean;
  /** Normalised project root the snapshot belongs to. */
  directory?: string;
}

/** `GET /code-map` / `POST /code-map/regenerate` payload. */
export interface CodeMapResponse {
  enabled: boolean;
  /** `{ version, generated_at, root, entries: [...] }` when a cache exists. */
  map?: unknown;
  /** Rendered prompt section (null when the feature is off or empty). */
  section: string | null;
}

/** `GET /code-graph` / `POST /code-graph/regenerate` payload. */
export interface CodeGraphResponse {
  enabled: boolean;
  /** `{ meta, modules, edges }` when a graph is cached. */
  graph?: unknown;
}

/** `process.output` event properties (coalesced, at most ~3/s per process). */
export interface ProcessOutputEvent {
  id: string;
  sessionID: string;
  chunk: string;
  /** Unix ms. */
  at: number;
}

/** `process.exited` event properties. */
export interface ProcessExitedEvent {
  id: string;
  sessionID: string;
  code: number | null;
}

// ---------------------------------------------------------------------------
// Batch (OpenRouter Batch API, async bulk jobs)
// ---------------------------------------------------------------------------

/** One item inside a batch record. */
export interface BatchItem {
  index: number;
  model: string;
  messages: unknown[];
  status: string;
  result?: string | null;
  error?: string | null;
}

/** `GET /session/{id}/batches` / `GET /batch/{id}` record. */
export interface BatchRecord {
  id: string;
  directory: string;
  session_id: string;
  provider: string;
  model: string;
  state: string;
  job_id?: string | null;
  items: BatchItem[];
  created_at: string;
  updated_at: string;
  error?: string | null;
}

/** `batch.submitted` event properties. */
export interface BatchSubmittedEvent {
  batchID: string;
  count: number;
}

/** `batch.progress` event properties. */
export interface BatchProgressEvent {
  batchID: string;
  done: number;
  total: number;
}

/** `batch.completed` event properties. */
export interface BatchCompletedEvent {
  batchID: string;
  ok: number;
  failed: number;
}

/** `batch.failed` event properties. */
export interface BatchFailedEvent {
  batchID: string;
  error: string;
}

// ---------------------------------------------------------------------------
// Schedules (task scheduling / cron-like)
// ---------------------------------------------------------------------------

export interface ScheduleTask {
  id: string;
  name: string;
  kind: string;
  interval_mins: number | null;
  hour: number | null;
  minute: number | null;
  weekday: number | null;
  prompt: string;
  directory?: string;
  agent: string | null;
  enabled: boolean;
  last_run_at: string | null;
  last_status: string;
  next_run_at: string;
}

// ---------------------------------------------------------------------------

/** One hunk of `GET /projects/{id}/git/file/diff` (unified=0 style).
 * The engine serializes Rust `Hunk` as snake_case; both casings are accepted
 * because older payloads/tests may already use camelCase. */
export interface FileDiffHunk {
  /** 1-based start line in the new file. */
  newStart?: number;
  /** Number of new-file lines the hunk covers (0 = deletion only). */
  newLines?: number;
  /** 1-based start line in the old file. */
  oldStart?: number;
  /** Number of old-file lines the hunk covers (0 = addition only). */
  oldLines?: number;
  new_start?: number;
  new_lines?: number;
  old_start?: number;
  old_lines?: number;
}

/** One line of `GET /projects/{id}/git/file/blame` (`git blame --line-porcelain`). */
export interface BlameLine {
  /** 1-based line number in the blamed revision (or working tree). */
  line: number;
  hash: string;
  author: string;
  authorMail: string;
  ts: number;
  summary: string;
  content: string;
}

/** `GET /projects/{id}/git/file/blame` reply. */
export interface FileBlameResponse {
  path: string;
  lines: BlameLine[];
}

/** `GET /projects/{id}/git/file/diff` reply. */
export interface FileDiffResponse {
  path: string;
  hunks: FileDiffHunk[];
  added: number;
  removed: number;
}

// ---------------------------------------------------------------------------
// Xdebug (DBGp) debugger - `/xdebug/*` routes and `xdebug.*` events
// ---------------------------------------------------------------------------

/** `xdebug.servers[].mappings[]`: server path -> project path. */
export interface XdebugPathMapping {
  /** Absolute path on the server (`/var/www/html`). */
  remote: string;
  /** Project-relative (or absolute) local path (`.`, `web`). */
  local: string;
}

/** `xdebug.servers[].tunnel`: reverse SSH forward for a remote host. */
export interface XdebugSshTunnel {
  enabled: boolean;
  /** `user@host` or a `~/.ssh/config` alias. */
  target: string;
  /** Port Xdebug connects to on the remote host. */
  remote_port: number;
  ssh_port?: number | null;
  identity_file?: string | null;
  extra_args?: string[];
}

export interface XdebugServerDto {
  name: string;
  /** Informational (site URL). */
  host: string;
  mappings: XdebugPathMapping[];
  tunnel?: XdebugSshTunnel | null;
  /** The server's `xdebug.trigger_value` (sent as the trigger cookie). */
  trigger_value?: string;
}

/** The project's `xdebug` config section. */
export interface XdebugConfigDto {
  enabled?: boolean;
  port?: number;
  bind?: string;
  break_at_first_line?: boolean;
  idekey?: string;
  max_children?: number;
  max_data?: number;
  max_depth?: number;
  servers?: XdebugServerDto[];
}

export type XdebugSessionState = 'starting' | 'running' | 'break' | 'stopping' | 'stopped';

export interface XdebugSessionInfo {
  id: string;
  idekey: string;
  language: string;
  file_uri: string;
  entry?: string;
  server?: string;
  peer: string;
  state: XdebugSessionState;
  /** Paused location, project-relative (absent when it does not map). */
  file?: string;
  remote_file?: string;
  line?: number;
  reason?: string;
  exception?: string;
  started_at: number;
}

export interface XdebugBreakpoint {
  id: string;
  /** Project-relative path. */
  file: string;
  line: number;
  condition?: string;
  enabled: boolean;
}

export interface XdebugFrame {
  level: number;
  where: string;
  file?: string;
  remote_file: string;
  line: number;
}

export interface XdebugContextName {
  id: number;
  name: string;
}

export interface XdebugProperty {
  name: string;
  fullname: string;
  type: string;
  classname?: string;
  facet?: string;
  value?: string;
  size?: number;
  has_children: boolean;
  numchildren: number;
  page?: number;
  pagesize?: number;
  children?: XdebugProperty[];
}

export interface XdebugTunnelStatus {
  server: string;
  target: string;
  remote_port: number;
  /** `starting` | `up` | `failed` | `closed`. */
  state: string;
  error?: string;
}

/** `GET /xdebug/status`. */
export interface XdebugStatus {
  enabled: boolean;
  listening: boolean;
  port: number;
  bind: string;
  breakAtFirstLine: boolean;
  servers: {
    name: string;
    host: string;
    mappings: XdebugPathMapping[];
    tunnel: string | null;
    /** Implicit server (ddev detected), not stored in the config. */
    auto?: boolean;
  }[];
  /** Last request / command started by Bebok (`POST /xdebug/run`). */
  lastRun?: XdebugRun | null;
  tunnels: XdebugTunnelStatus[];
  sessions: XdebugSessionInfo[];
  breakpoints: XdebugBreakpoint[];
}

export type XdebugAction = 'run' | 'step_into' | 'step_over' | 'step_out' | 'stop' | 'detach';

export interface XdebugEvalResponse {
  ok: boolean;
  result?: XdebugProperty | null;
  error?: string;
}

/** A debugged request / CLI command Bebok started (`xdebug.run` event). */
export interface XdebugRun {
  id: string;
  kind: 'http' | 'command';
  target: string;
  state: 'running' | 'done' | 'failed';
  startedAt: number;
  status?: number;
  exitCode?: number | null;
  ms?: number;
  error?: string;
  output?: string;
}

// ---------------------------------------------------------------------------
// PR1 host: session sharing (invites, guests, tunnel)
// ---------------------------------------------------------------------------

/** One share invite (`POST /session/{id}/share`, `GET /session/{id}/share`). */
export interface ShareInvite {
  /** Invite identifier used by `DELETE /share/{invite}` and the QR route. */
  invite: string;
  /** Short human-typable code the guest enters to join. */
  code?: string;
  /** Public link (tunnel URL + invite) the guest opens. */
  url?: string;
  /** Secret invite token (the `#fragment` of the join link), when known. */
  token?: string;
  /** Unix ms (or ISO string, both normalised to ms by `parseShareInvite`). */
  expiresAt?: number;
  /** True when a guest joining through this invite needs an explicit approval. */
  requireApproval?: boolean;
}

/** Where the share tunnel currently stands. */
export type ShareTunnelState =
  | 'off'
  | 'starting'
  | 'connected'
  | 'error'
  | 'unavailable'
  | 'unknown';

/** One connected guest of a shared session. */
export interface ShareGuest {
  id: string;
  name?: string;
  role: string;
  /** Unix ms, when the engine reports it. */
  joinedAt?: number;
}

/** `GET /session/{id}/share` -> the whole share snapshot of one session. */
export interface ShareStatusResponse {
  enabled: boolean;
  tunnelState: ShareTunnelState;
  /** Public base URL of the tunnel, when one is up. */
  publicUrl?: string;
  /** Human-readable tunnel detail (error message / "starting" hint). */
  tunnelMessage?: string;
  invites: ShareInvite[];
  guests: ShareGuest[];
}

/** `GET /share/probe` -> is sharing usable here, and over which URL. */
export interface ShareProbeResponse {
  enabled: boolean;
  tunnelState: ShareTunnelState;
  publicUrl?: string;
  tunnelMessage?: string;
  /** Where the ngrok authtoken comes from (`null` = not configured). */
  tokenSource?: 'config' | 'env' | null;
}

/** A guest asking to join a shared session (`share.join.asked`). */
export interface ShareJoinRequest {
  requestID: string;
  /** Invite the guest used (may be empty for a code-matched request). */
  invite?: string;
  /** Display name the guest sent. */
  name?: string;
  /** Session the request belongs to, when the payload carries it. */
  sessionID?: string;
  askedAt: number;
}

/** `POST /session/{id}/share` body. */
export interface CreateShareBody {
  /** Invite lifetime in minutes (0 / absent = no expiry). */
  ttlMinutes?: number;
  /** Require the host to approve every guest (off by default). */
  requireApproval?: boolean;
}

/** Roles a guest can be given (wire names of the engine's `share::Role`). */
export const SHARE_GUEST_ROLES: readonly string[] = ['viewer', 'collaborator'];

function pickString(source: Record<string, unknown>, ...keys: string[]): string | undefined {
  for (const key of keys) {
    const value = source[key];
    if (typeof value === 'string' && value.length > 0) {
      return value;
    }
  }
  return undefined;
}

function toMillis(value: unknown): number | undefined {
  if (typeof value === 'number' && Number.isFinite(value)) {
    return value < 1e12 ? value * 1000 : value;
  }
  if (typeof value === 'string' && value) {
    const parsed = Date.parse(value);
    return Number.isNaN(parsed) ? undefined : parsed;
  }
  return undefined;
}

/** Tolerant `ShareInvite` parser: accepts snake_case and ISO timestamps. */
export function parseShareInvite(raw: unknown): ShareInvite | null {
  if (!raw || typeof raw !== 'object') {
    return null;
  }
  const obj = raw as Record<string, unknown>;
  // The engine answers `invite_id` (+ `invite_token`); `invite_id` is what
  // `DELETE /share/{id}`, the QR route and the `/j/{id}` join link use.
  const invite = pickString(obj, 'invite', 'invite_id', 'inviteId', 'id', 'token', 'code') ?? '';
  if (!invite) {
    return null;
  }
  return {
    invite,
    code: pickString(obj, 'code', 'short_code', 'shortCode'),
    url: pickString(obj, 'url', 'link'),
    token: pickString(obj, 'invite_token', 'inviteToken'),
    expiresAt: toMillis(obj['expiresAt'] ?? obj['expires_at']),
    requireApproval:
      typeof obj['requireApproval'] === 'boolean'
        ? obj['requireApproval']
        : obj['require_approval'] === true
          ? true
          : undefined,
  };
}

/** Tolerant `ShareGuest` parser (snake_case + `guest` as the id). */
export function parseShareGuest(raw: unknown): ShareGuest | null {
  if (!raw || typeof raw !== 'object') {
    return null;
  }
  const obj = raw as Record<string, unknown>;
  const id = pickString(obj, 'id', 'guest', 'guestID', 'guest_id');
  if (!id) {
    return null;
  }
  return {
    id,
    name: pickString(obj, 'name', 'label'),
    role: pickString(obj, 'role') ?? 'viewer',
    joinedAt: toMillis(obj['joinedAt'] ?? obj['joined_at']),
  };
}

/** Anything the engine's state field may say -> our small closed set. */
export function parseTunnelState(value: unknown): ShareTunnelState {
  const text = typeof value === 'string' ? value.toLowerCase() : '';
  if (text === 'connected' || text === 'up' || text === 'ready' || text === 'open') {
    return 'connected';
  }
  if (text === 'starting' || text === 'connecting' || text === 'pending') {
    return 'starting';
  }
  if (text === 'error' || text === 'failed' || text === 'down') {
    return 'error';
  }
  if (text === 'unavailable' || text === 'disabled') {
    return 'unavailable';
  }
  if (text === 'off' || text === 'stopped' || text === 'idle' || text === 'closed') {
    return 'off';
  }
  return 'unknown';
}

// ---------------------------------------------------------------------------
// Guest side of sharing: sessions this engine joined on ANOTHER Bebok
// (`/share/remote/*`, the engine proxies the foreign tunnel).
// ---------------------------------------------------------------------------

/** One shared session this engine joined as a guest. */
export interface RemoteShare {
  /** Local id of the joined session (path segment for `/share/remote/{id}`). */
  id: string;
  /** Host tunnel base, e.g. `https://abcd.ngrok-free.app`. */
  base: string;
  invite_id: string;
  nick: string;
  /** `collaborator` may send prompts, `viewer` only watches. */
  role: string;
  /** Host-side session id. */
  session_id: string;
  /** The host has guest collaboration on (locks, chat, conflicts). */
  collab?: boolean;
}

// ---------------------------------------------------------------------------
// Collaboration in a shared session (host: `/session/{id}/locks|share/*`,
// guest: `/share/remote/{id}/collab/*`). All 404 while it is switched off.
// ---------------------------------------------------------------------------

/** Who did something in a shared session. */
export type CollabParty = { kind: 'host' } | { kind: 'guest'; id: string; nick: string };

/** One file lock of the project. */
export interface CollabLock {
  path: string;
  owner: CollabParty;
  kind: 'turn' | 'manual' | string;
  reason?: string;
  sessionID?: string;
  since?: string;
  /** Absent for turn locks (they end with the turn). */
  expires?: string;
}

/** One chat message of the shared session. */
export interface CollabChatMessage {
  id: string;
  sessionID: string;
  at: string;
  author: CollabParty;
  agent: boolean;
  text: string;
  to_model: boolean;
}

/** `presence` answer. */
export interface CollabPresence {
  sessionID: string;
  guests: Array<{ id: string; nick: string; role: string }>;
  turn: { by: string; guestID?: string } | null;
  locks: CollabLock[];
}

/** One open conflict (`share_negotiate`) the caller may answer. */
export interface CollabConflict {
  requestID: string;
  path: string;
  intent?: string;
  question?: string;
  fromLabel?: string;
  diff?: string | null;
  options: Array<{ id: string; label: string }>;
  timeoutSecs?: number;
}

/** One message of the host transcript, as served by `/share/remote/{id}/messages`. */
export interface RemoteShareMessage {
  role: string;
  parts?: Array<Record<string, unknown> & { type?: string }>;
  meta?: Record<string, unknown> & {
    author?: { kind?: string; nick?: string } | null;
    model?: string;
  };
}
