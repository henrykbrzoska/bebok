/** Typed DTOs mirroring the engine JSON API (bebok-core session/part model). */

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
  permission?: PermissionLevel;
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

/** F9-7: one progress row appended to the parent's latest assistant message */
export interface StatusPart {
  type: 'status';
  kind: string;
  text: string;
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
  agent?: string | null;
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
  running?: boolean;
  directory: string;
  title?: string | null;
  alias?: string | null;
  agent: string;
  model?: string | null;
  parent?: [string, number] | null;
  created_at: number;
  updated_at: number;
  usage: UsageTotals;
  context_used?: number | null;
  context_model?: string | null;
  context_window?: number | null;
  share?: unknown;
  worktree_branch?: string | null;
  effective_model?: string;
  effective_provider?: string;
}

/** F9-12: is this session a sub-agent child (spawned by the `task` / `fleet` */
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
  status?: 'running' | 'batch' | 'injected';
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
  fleet?: boolean;
}

export interface AbortResponse {
  sessionID: string;
  aborted: boolean;
  stopped: boolean;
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

/** One event from `GET /event` (the global SSE stream). Clients route by */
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
  sessionAlias?: string;
  parentSessionID?: string;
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
  rule?: string;
  scope?: string;
}

/** One selectable answer of a question (`question.asked`). */
export interface QuestionOption {
  label: string;
  description?: string;
}

/** One question inside a `question.asked` prompt. */
export interface QuestionItem {
  id: string;
  header: string;
  question: string;
  options: QuestionOption[];
  multiple: boolean;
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

export type AskUserToolPart = ToolPart & { name: 'ask_user' | `${string}__ask_user` };

/** An `ask_user` call (native or `mcp__<server>__ask_user` through a CLI backend). */
export function isAskUserPart(part: Part): part is AskUserToolPart {
  return part.type === 'tool' && (part.name === 'ask_user' || part.name.endsWith('__ask_user'));
}

/** Questions + answers of a finished `ask_user` call, for the inline transcript record;
 *  `answers` is `null` when skipped. `null` while the call is still running or unparsable. */
export function askUserRecord(
  part: Part,
): { questions: QuestionItem[]; answers: Record<string, string | string[]> | null } | null {
  if (!isAskUserPart(part) || part.state.state !== 'completed') {
    return null;
  }
  const parseJson = (raw: unknown): unknown => {
    if (typeof raw !== 'string') return raw;
    try {
      return JSON.parse(raw);
    } catch {
      return null;
    }
  };
  const input = parseJson(part.state.input) as Record<string, unknown> | null;
  const rawQuestions = input && Array.isArray(input['questions']) ? input['questions'] : [];
  const questions = rawQuestions
    .map(parseQuestion)
    .filter((item): item is QuestionItem => item !== null);
  if (questions.length === 0) {
    return null;
  }
  const output = parseJson(part.state.output) as Record<string, unknown> | null;
  const raw = output?.['answers'];
  const answers =
    raw && typeof raw === 'object' && Object.keys(raw).length > 0
      ? (raw as Record<string, string | string[]>)
      : null;
  return { questions, answers };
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
  requestID: string;
  sessionID: string;
  directory: string;
  host: string;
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
  status: string;
}

/** Active sub-task spawned by the orchestrator (emitted via `task.started`). */
export interface ActiveTask {
  taskID: string;
  description: string;
  childSessionID: string;
  name?: string;
  agent?: string;
  model?: string;
  startedAt?: number;
}

/** F6-12: lifecycle of one delegated child as reported by `GET /session/{id}/agents`. */
export type AgentStatus = 'queued' | 'running' | 'done' | 'failed' | 'aborted' | 'unknown';

/** WP-DELEGATION: one-line live view of what a child is doing (payload of */
export interface TaskProgress {
  lastTool?: string;
  lastToolState?: string;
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
  progress?: TaskProgress;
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
  source: string;
  category: SafetyCategory;
  default_category: SafetyCategory;
  is_override: boolean;
  override_pattern?: string;
}

/** One tool as resolved by `GET /tools/list` — the per-tool enable/disable */
export interface ResolvedTool {
  name: string;
  enabled: boolean;
  description?: string | null;
  isReadOnly?: boolean;
  safety?: SafetyCategory;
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
  uncategorized: number;
  categories: SafetyCategory[];
  overrides: { global: Record<string, string>; project: Record<string, string> };
}

export interface AgentInfo {
  name: string;
  description?: string | null;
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

/** One MCP server definition as written to `config.mcp.<name>` (stdio: */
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
  version?: string;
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

/** `POST /fleet/generate?directory=` - fleet members proposed by the engine from */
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
  models?: Record<string, string>;
  providers?: ProviderSpec[];
  context_budget?: number;
  tool_output_cap?: number;
  yolo?: boolean;
  thinking?: string;
  fleet?: FleetConfig;
  delegation?: DelegationConfig;
  permission: unknown;
  mcp: unknown;
  skills: unknown;
  terminal: unknown;
  runtimes: unknown;
  ui?: UiConfig;
  browser?: BrowserConfig;
  tool_safety?: Record<string, string>;
  verify?: VerifyConfig;
  code_map?: {
    enabled?: boolean;
    max_tokens?: number;
    max_depth?: number;
    overrides?: Record<string, string>;
  };
  code_graph?: {
    enabled?: boolean;
    max_files?: number;
    ignore_patterns?: string[];
  };
  code_index?: {
    enabled?: boolean;
    max_files?: number;
  };
  ast_search?: {
    enabled?: boolean;
    max_files?: number;
    languages?: string[];
  };
  ssh?: {
    enabled?: boolean;
  };
  xdebug?: XdebugConfigDto | boolean;
  share?: {
    enabled?: boolean;
    path?: string;
    ngrok_authtoken?: string | null;
    guest_policy?: ShareGuestPolicyDto;
  };
}

/** `share.guest_policy`: what guests of a shared session can do. */
export interface ShareGuestPolicyDto {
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
  frontend?: FrontendVerify;
  buildTest?: BuildTestMode;
}

/** `browser` config section (WP-BROWSER2 / F7-6). */
export type BrowserDisplay = 'headed' | 'viewer' | 'drawer';

export const BROWSER_DISPLAYS: readonly BrowserDisplay[] = ['headed', 'viewer', 'drawer'];

export function isBrowserDisplay(value: unknown): value is BrowserDisplay {
  return typeof value === 'string' && (BROWSER_DISPLAYS as readonly string[]).includes(value);
}

/** Browser backend: system Chrome/Chromium (default) or optional CloakBrowser. */
export type BrowserEngine = 'system' | 'cloak';

export const BROWSER_ENGINES: readonly BrowserEngine[] = ['system', 'cloak'];

export function isBrowserEngine(value: unknown): value is BrowserEngine {
  return typeof value === 'string' && (BROWSER_ENGINES as readonly string[]).includes(value);
}

export interface BrowserCloakConfig {
  executablePath?: string;
  extraArgs?: string[];
}

export interface BrowserConfig {
  engine?: BrowserEngine;
  cloak?: BrowserCloakConfig;
  display?: BrowserDisplay;
  windowPosition?: [number, number];
}

/** `GET /session/{id}/browser` (WP-BROWSER2 / F7-6). */
export interface BrowserState {
  sessionID: string;
  directory: string;
  display: BrowserDisplay;
  open: boolean;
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

/** Wire protocol of a provider. `cli` is not an HTTP protocol at all: it drives */
export type ProviderKind = 'openai' | 'anthropic' | 'cli';

/** One provider (name, endpoint, API key, known models). */
export interface ProviderSpec {
  name: string;
  kind: ProviderKind;
  endpoint?: string | null;
  api_key?: string | null;
  models: string[];
  has_key?: boolean;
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
  available: boolean;
  binary: string | null;
  version: string | null;
  capabilities: CliCapabilities;
  defaultModels: string[];
  envOverride: string;
}

/** What the installed binary advertises (`features` of a probe result). */
export interface CliProbeFeatures {
  version: string | null;
  flags: string[];
}

/** `POST /cli/backends/{id}/probe` result; `code` is null when killed. */
export interface CliProbeResult {
  id: string;
  ok: boolean;
  code: number | null;
  stdout: string;
  stderr: string;
  features: CliProbeFeatures | null;
  models?: string[];
}

/** One precondition of `POST /cli/backends/{id}/deploy`. */
export interface CliDeployCheck {
  name: string;
  ok: boolean;
  detail: string;
}

/** `POST /cli/backends/{id}/deploy?directory=` result: whether the next turn can */
export interface CliDeployResult {
  id: string;
  ok: boolean;
  checks: CliDeployCheck[];
  repaired: boolean;
  message: string;
}

/** One file of a managed CLI profile (`GET /cli/profile/{provider}`). */
export interface CliProfileFile {
  name: string;
  contents: string;
}

/** Read-only preview of the managed profile a CLI provider would use */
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

/** `POST /providers/copilot/device/start` answer: one GitHub Device Flow login */
export interface CopilotDeviceStart {
  loginId: string;
  userCode: string;
  verificationUri: string;
  verificationUriComplete?: string | null;
  expiresIn: number;
  interval: number;
  mode: 'device';
}

/** Any login start the Copilot flow can return: the web-OAuth session */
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
  scope: string;
  exists: boolean;
  content: string;
}

/** Which layer `PUT /config` writes to. */
export type ConfigScope = 'project' | 'global';

/** Shape of `GET /config` / `PUT /config` (resolved view + raw scope documents). */
export interface ConfigResponse {
  config: ResolvedConfig;
  providers: ProviderSpec[];
  skills: ResolvedSkill[];
  mcp: McpStatus[];
  agents: AgentInfo[];
  runtimes: Runtimes;
  scopes: { global: ConfigScopeDoc; project: ConfigScopeDoc };
}

/** Body of `POST /config/copy?directory=<target>`. */
export interface ConfigCopyRequest {
  source_directory: string;
}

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
  line: number;
  column: number;
  kind: string;
  snippet: string;
}

export interface FsDefinitionResponse {
  symbol: string;
  results: FsDefinitionHit[];
  parsed_files: number;
  truncated: boolean;
  on_declaration?: boolean;
}

/** One completion suggestion (`POST /fs/complete`). */
export interface FsCompleteItem {
  label: string;
  kind: string;
  detail?: string;
  path?: string;
  line?: number;
  snippet?: string;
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
  mask?: string;
  scopes?: string[];
  limit?: number;
}

export interface FsTextHit {
  path: string;
  line: number;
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

/** `POST /fs/resolve` - how one path mentioned in text maps onto the project. */
export type PathResolveStatus = 'exact' | 'suffix' | 'ambiguous' | 'dir' | 'none' | 'unavailable';

/** One entry of `POST /fs/resolve`'s `results` array. */
export interface FsResolveResult {
  input: string;
  status: PathResolveStatus;
  path?: string | null;
  line?: number | null;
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
  indexed: boolean;
}

export interface FsFileResponse {
  path: string;
  content: string;
  binary?: boolean;
  media_type?: string;
}

/** `GET /fs/extract` - plain text extracted from a document (PDF, DOCX, …). */
export interface FsExtractResponse {
  path: string;
  kind: string;
  media_type: string;
  title: string | null;
  units: number;
  unit_name: string;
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
  sessionID: string;
  parent: [string, number];
  before?: number;
  after?: number;
}

/** One transcript message in a compaction preview (`index` = position in the transcript). */
export interface CompactPreviewMessage {
  index: number;
  role: string;
  excerpt: string;
  tokens: number;
}

/** `POST /session/{id}/compact/preview` - what a compaction would do, without */
export interface CompactPreviewResponse {
  cutoff: number;
  total: number;
  kept: number;
  before: number;
  after: number;
  messages: CompactPreviewMessage[];
}

export interface DeleteSessionResponse {
  sessionID: string;
  directory: string;
  deleted: boolean;
  is_worktree?: boolean;
  worktree_path?: string | null;
  worktree_branch?: string | null;
  project_root?: string | null;
}

/** `GET /projects/{id}/git` (mirrors `bebok_core::git::GitInfo` + project fields). */
export interface ProjectGitInfo {
  project_id: string;
  path: string;
  worktrees_dir: string;
  is_repo: boolean;
  root: string | null;
  branch: string | null;
  remote_url: string | null;
  is_github: boolean;
  dirty_count: number | null;
}

/** `POST /session` `worktree` field: run the session in a fresh git worktree. */
export interface WorktreeSpec {
  branch: string;
  base?: string;
}

/** `POST /session` answer when a `worktree` spec was sent. */
export interface CreateWorktreeSessionResponse extends CreateSessionResponse {
  directory: string;
  worktree: { path: string; branch: string };
}

/** `POST /projects/{id}/git/worktree/remove` answer. */
export interface RemoveWorktreeResponse {
  removed: boolean;
  path: string;
}

/** One file row of `git status --porcelain=v1` (`bebok_core::git::GitFileStatus`). */
export interface GitFileStatus {
  path: string;
  x: string;
  y: string;
  staged: boolean;
  unstaged: boolean;
  untracked: boolean;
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
  ts: number;
  subject: string;
  body: string;
  refs: string[];
}

/** `GET /projects/{id}/git/log?limit&skip&path` answer. */
export interface GitLogResponse {
  entries: GitLogEntry[];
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
  status: string;
  path: string;
}

/** `GET /projects/{id}/git/show?rev=` answer (`bebok_core::git::GitShow`). */
export interface GitShow {
  hash: string;
  subject: string;
  diff: string;
  files: GitShowFile[];
}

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
  index: number;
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
  calls?: DebugLlmCall[];
}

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

/** One registered project directory (mirrors `bebok_core::config::projects::ProjectEntry`). */
export interface ProjectEntry {
  id: string;
  name: string;
  path: string;
  added_at: number;
  last_opened_at: number | null;
  pinned: boolean;
  group?: string | null;
}

export interface ProjectsListResponse {
  projects: ProjectEntry[];
}

/** `PATCH /projects/{id}` body. */
export interface ProjectPatch {
  name?: string;
  pinned?: boolean;
  group?: string;
}

/** WP-CHANGES (F6-9): which baseline a change diff / revert is computed against. */
export type ChangeBaseline = 'git' | 'snapshot';

/** One engine-tracked file change (`GET /session/{id}/changes`). */
export interface ChangeEntry {
  path: string;
  added: number;
  removed: number;
  baseline: ChangeBaseline;
  exists: boolean;
  sessionID?: string;
  agent?: string;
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
  path: string | null;
  entries: FsBrowseEntry[];
}

/** Token/cost totals shared by every stats row (`bebok_core::stats::Totals`). */
export interface StatsTotals {
  sessions: number;
  turns: number;
  llm_calls: number;
  tool_calls: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  cost: number | null;
  cost_unknown_calls: number;
}

/** One breakdown row (model / provider / agent / project): `key` + totals. */
export interface StatsBucket extends StatsTotals {
  key: string;
}

export interface StatsDay {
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
  by_day: StatsDay[];
  top_sessions: StatsSessionRow[];
  tools: StatsToolRow[];
  compaction: { count: number; avg_context_before: number | null };
}

export interface StatsQuery {
  directory?: string | null;
  from?: number | string | null;
  to?: number | string | null;
}

/** One registry row as serialised by the engine (snake_case struct fields) plus */
export interface ProcessInfo {
  id: string;
  sessionID?: string;
  session_id: string;
  command: string;
  cwd: string;
  pid: number;
  started_at: number;
  status: 'running' | 'exited';
  exit_code?: number | null;
  ended_at?: number | null;
  log_path: string;
  agent: string;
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
  size: number;
}

/** `GET /code-index/status?directory=` payload: built-in code-index snapshot. */
export interface IndexStatusResponse {
  status: string;
  files: number;
  symbols: number;
  rebuild?: boolean;
}

/** `POST /code-index/rebuild?directory=` payload: status snapshot after the kick. */
export interface IndexRebuildResponse {
  status: string;
  files: number;
  symbols: number;
  rebuild?: boolean;
  ok?: boolean;
  directory?: string;
}

/** `GET /code-map` / `POST /code-map/regenerate` payload. */
export interface CodeMapResponse {
  enabled: boolean;
  map?: unknown;
  section: string | null;
}

/** `GET /code-graph` / `POST /code-graph/regenerate` payload. */
export interface CodeGraphResponse {
  enabled: boolean;
  graph?: unknown;
}

/** `process.output` event properties (coalesced, at most ~3/s per process). */
export interface ProcessOutputEvent {
  id: string;
  sessionID: string;
  chunk: string;
  at: number;
}

/** `process.exited` event properties. */
export interface ProcessExitedEvent {
  id: string;
  sessionID: string;
  code: number | null;
}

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

/** One hunk of `GET /projects/{id}/git/file/diff` (unified=0 style). */
export interface FileDiffHunk {
  newStart?: number;
  newLines?: number;
  oldStart?: number;
  oldLines?: number;
  new_start?: number;
  new_lines?: number;
  old_start?: number;
  old_lines?: number;
}

/** One line of `GET /projects/{id}/git/file/blame` (`git blame --line-porcelain`). */
export interface BlameLine {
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

/** `xdebug.servers[].mappings[]`: server path -> project path. */
export interface XdebugPathMapping {
  remote: string;
  local: string;
}

/** `xdebug.servers[].tunnel`: reverse SSH forward for a remote host. */
export interface XdebugSshTunnel {
  enabled: boolean;
  target: string;
  remote_port: number;
  ssh_port?: number | null;
  identity_file?: string | null;
  extra_args?: string[];
}

export interface XdebugServerDto {
  name: string;
  host: string;
  mappings: XdebugPathMapping[];
  tunnel?: XdebugSshTunnel | null;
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
  file?: string;
  remote_file?: string;
  line?: number;
  reason?: string;
  exception?: string;
  started_at: number;
}

export interface XdebugBreakpoint {
  id: string;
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
    auto?: boolean;
  }[];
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

/** One share invite (`POST /session/{id}/share`, `GET /session/{id}/share`). */
export interface ShareInvite {
  invite: string;
  code?: string;
  url?: string;
  token?: string;
  expiresAt?: number;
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
  joinedAt?: number;
}

/** `GET /session/{id}/share` -> the whole share snapshot of one session. */
export interface ShareStatusResponse {
  enabled: boolean;
  tunnelState: ShareTunnelState;
  publicUrl?: string;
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
  tokenSource?: 'config' | 'env' | null;
}

/** A guest asking to join a shared session (`share.join.asked`). */
export interface ShareJoinRequest {
  requestID: string;
  invite?: string;
  name?: string;
  sessionID?: string;
  askedAt: number;
}

/** `POST /session/{id}/share` body. */
export interface CreateShareBody {
  ttlMinutes?: number;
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

/** One shared session this engine joined as a guest. */
export interface RemoteShare {
  id: string;
  base: string;
  invite_id: string;
  nick: string;
  role: string;
  session_id: string;
  collab?: boolean;
}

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
