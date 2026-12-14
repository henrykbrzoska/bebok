/**
 * Engine REST client (SPEC §7 / §5 subset implemented in M1–M2).
 *
 * GUI only renders and sends input; every state change lives in the engine.
 * This service is a thin typed wrapper over `fetch`.
 */

import { Injectable, computed, signal } from '@angular/core';

import { authFetch, getEngineToken, onEngineUnauthorized } from './auth.interceptor';
import {
  AbortResponse,
  XdebugAction,
  XdebugBreakpoint,
  XdebugContextName,
  XdebugEvalResponse,
  XdebugFrame,
  XdebugProperty,
  XdebugRun,
  XdebugSessionInfo,
  XdebugStatus,
  AbortTaskResponse,
  AgentEntry,
  AgentInfo,
  AgentListResponse,
  ChangeDiffResponse,
  ChangeEntry,
  ChangesResponse,
  CliBackend,
  CliDeployResult,
  CliProbeResult,
  CliProfilePreview,
  CopilotAuthorizeStart,
  CopilotDeviceStart,
  CopilotExchangeBody,
  CopilotExchangeResult,
  CopilotLoginPoll,
  CopilotStatus,
  CompactPreviewResponse,
  CompactResponse,
  ConfigCopyRequest,
  ConfigResponse,
  CreatePtyResponse,
  CreateSessionResponse,
  CreateSessionResult,
  DebugLogResponse,
  PluginRegistryResponse,
  PluginResponse,
  PluginsResponse,
  DeleteSessionResponse,
  DockerStatus,
  ExportResponse,
  FleetGenResponse,
  FsBrowseResponse,
  FsCompleteRequest,
  FsCompleteResponse,
  FsDefinitionResponse,
  FsSearchOptions,
  FsSearchResponse,
  FsFilesResponse,
  FsResolveResult,
  FsSymbolsResponse,
  FsFileResponse,
  FsExtractResponse,
  FsTreeResponse,
  GitBranchesResponse,
  GitCloneResponse,
  GitCommitResponse,
  GitConfigResponse,
  GitConfigScope,
  GitConflictsResponse,
  GitForgeResponse,
  GitLogResponse,
  GitRemotesResponse,
  GitResetMode,
  GitShow,
  GitStashListResponse,
  GitStatus,
  GitToolsResponse,
  McpListResponse,
  McpServerInput,
  McpServerResponse,
  McpStatus,
  Message,
  MessageListResponse,
  ModelsResponse,
  PermissionResponse,
  PendingPermissionSnapshot,
  ProjectEntry,
  ProjectGitInfo,
  ProjectPatch,
  ProjectsListResponse,
  ProcessInfo,
  ProcessLogResponse,
  PromptBody,
  PromptResponse,
  PtyInfo,
  PtyListResponse,
  PtyTicketResponse,
  RevertChangeResponse,
  SessionProcessesResponse,
  RemoveWorktreeResponse,
  SessionAgentsResponse,
  FleetStatus,
  FleetReviveResult,
  SessionListResponse,
  SessionMeta,
  SafetyCategory,
  StatsQuery,
  StatsResponse,
  ToolConfigPatch,
  ToolListResponse,
  ToolSafetyResponse,
  ResolvedTool,
  WorktreeSpec,
  BrowserAction,
  BrowserActionResult,
  BrowserFrame,
  BrowserState,
  BatchRecord,
  IndexRebuildResponse,
  IndexStatusResponse,
  CodeMapResponse,
  CodeGraphResponse,
  ScheduleTask,
  SshSessionInfo,
  QuestionAnswerBody,
  QuestionItem,
  parseQuestionAsked,
  FileDiffHunk,
  FileDiffResponse,
  FileBlameResponse,
  BlameLine,
  CreateShareBody,
  RemoteShare,
  RemoteShareMessage,
  ShareGuest,
  ShareInvite,
  ShareProbeResponse,
  ShareStatusResponse,
  parseShareGuest,
  parseShareInvite,
  parseTunnelState,
} from './engine.dtos';
import {
  BOOTSTRAP_ENGINE_PARAM,
  ConnectionProfile,
  EngineConnection,
  TransportStrategy,
} from './transport.strategy';

export interface PermissionDecisionInput {
  decision: 'allow' | 'deny';
  always?: boolean;
}

@Injectable({ providedIn: 'root' })
export class EngineClient {
  private readonly transport = new TransportStrategy();

  /** The resolved engine connection (null until `connect()` succeeds). */
  readonly connection = signal<EngineConnection | null>(null);
  readonly connected = computed(() => this.connection() !== null);
  /**
   * True when the runtime is the Tauri desktop webview. Deliberately based on
   * the PLATFORM, not on `connection` - the connection is null until connect()
   * succeeds, so the start view must know the platform before that.
   */
  readonly isTauri = signal(this.transport.platform === 'tauri');
  /**
   * True once the engine rejected our capability token (401): the engine was
   * restarted (new per-launch token) or the address changed. Every request
   * keeps failing until the user hands us the new `BEBOK_READY` address (or,
   * on the desktop shell, we re-read it from the sidecar), so the shell shows
   * a blocking reconnect prompt while this is set. Cleared by `reconnect()`.
   */
  readonly unauthorized = signal(false);

  /**
   * True when the user explicitly disconnected (sidebar Disconnect button).
   * `connect()` is a no-op while this flag is set until `reconnect()` clears
   * it. This prevents the event store or start view from reconnecting
   * automatically after a deliberate disconnect.
   */
  readonly isDisconnected = signal(false);

  /**
   * The engine's base URL (`http://host:port`), empty while disconnected.
   * Everything that shows the address to a human should use
   * `engineUrlWithToken()` instead: the engine refuses a request without the
   * per-launch capability token, so a bare base URL pasted into a browser is
   * a 401.
   */
  readonly engineBaseUrl = computed(() => this.connection()?.baseUrl ?? '');

  /**
   * Base URL plus the current capability token,
   * e.g. `http://127.0.0.1:38117/?token=…` - the exact string a browser needs
   * to open the engine. Falls back to the bare base URL when this engine
   * issued no token (`BEBOK_NO_AUTH=1`).
   */
  readonly engineUrlWithToken = computed(() => {
    const base = this.engineBaseUrl();
    if (!base) {
      return '';
    }
    const token = getEngineToken();
    return token ? `${base}/?token=${encodeURIComponent(token)}` : base;
  });

  constructor() {
    onEngineUnauthorized(() => this.unauthorized.set(true));
  }

  /** Origin of this client app (`http://localhost:4200` in dev), read lazily
   * so the value is correct even if the service was instantiated before the
   * DOM was ready (tests / early bootstrap). Empty inside the desktop shell. */
  private clientOrigin(): string {
    try {
      const origin = globalThis.location?.origin ?? '';
      return /^https?:\/\//i.test(origin) ? origin : '';
    } catch {
      return '';
    }
  }

  /**
   * Turn a URL into one the user's own browser can actually open, i.e. one
   * that is already authenticated. Used by the "open in my browser" entry
   * points (browser panel, browser viewer):
   *
   * - a page on the engine itself gets `?token=<capability token>`;
   * - a page on this client app (the agent browsing Bebok's own UI, e.g.
   *   `http://localhost:4200/explorer`) gets `?engine=<engine url + token>`,
   *   which is how the opened tab adopts the same engine and token instead of
   *   starting up disconnected;
   * - anything else (the web at large) is handed back untouched.
   */
  withEngineToken(url: string): string {
    const base = this.engineBaseUrl();
    const trimmed = (url ?? '').trim();
    if (!base || !trimmed) {
      return trimmed;
    }
    let target: URL;
    let engine: URL;
    try {
      target = new URL(trimmed);
      engine = new URL(base);
    } catch {
      return trimmed;
    }
    const bootstrap = this.engineUrlWithToken();
    const clientOrigin = this.clientOrigin();
    if (clientOrigin && target.origin === clientOrigin && target.origin !== engine.origin && bootstrap) {
      if (!target.searchParams.has(BOOTSTRAP_ENGINE_PARAM)) {
        target.searchParams.set(BOOTSTRAP_ENGINE_PARAM, bootstrap);
      }
      return target.toString();
    }
    if (target.origin !== engine.origin) {
      return trimmed;
    }
    if (target.searchParams.has('token')) {
      return trimmed;
    }
    const token = getEngineToken();
    if (!token) {
      return trimmed;
    }
    target.searchParams.set('token', token);
    return target.toString();
  }

  get platform(): TransportStrategy['platform'] {
    return this.transport.platform;
  }

  /** True on the Capacitor (mobile) shell: remote engine over LAN. */
  get isCapacitor(): boolean {
    return this.transport.isCapacitor;
  }

  /** Resolve (and cache) the engine connection for the current platform. */
  async connect(): Promise<EngineConnection> {
    // A deliberate disconnect blocks automatic reconnection until the user
    // explicitly reconnects (sidebar button or start screen).
    if (this.isDisconnected()) {
      throw new Error('engine disconnected by user');
    }
    const existing = this.connection();
    if (existing) {
      return existing;
    }
    const conn = await this.transport.connect();
    this.connection.set(conn);
    return conn;
  }

  /**
   * Replace the connection (used when the remote engine URL changes). The URL
   * may carry the engine capability token (`?token=…` from `BEBOK_READY`);
   * `adoptRemote` stores it and returns the connection with a clean base URL.
   */
  reconfigure(conn: EngineConnection): void {
    this.connection.set(this.transport.adoptRemote(conn));
  }

  /**
   * Recover from a rejected token. Browser/remote mode: `rawUrl` is the new
   * `BEBOK_READY http://host:port/?token=…` line (a plain URL keeps the saved
   * token). Desktop shell: re-reads the sidecar's current address. Resolves
   * once a probe gets through; rejects (leaving `unauthorized` set) when the
   * engine still answers 401 or is unreachable.
   */
  async reconnect(rawUrl?: string): Promise<void> {
    if (rawUrl !== undefined) {
      const normalized = rawUrl.trim().replace(/\/+$/, '');
      if (!normalized) {
        throw new Error('engine address is empty');
      }
      this.reconfigure({ kind: 'http', baseUrl: normalized });
    } else {
      this.connection.set(null);
      await this.connect();
    }
    this.isDisconnected.set(false);
    this.unauthorized.set(false);
    await this.ping();
    if (this.unauthorized()) {
      throw new Error('engine rejected the token (401)');
    }
  }

  /**
   * Reachability probe. Any response proves the engine is up (the `/session`
   * route without a `directory` answers 400).
   */
  async ping(): Promise<void> {
    const conn = this.requireConnection();
    await authFetch(`${conn.baseUrl}/session`, { method: 'GET' });
  }

  /** `GET /version` -> the engine's own version (workspace version). */
  getVersion(): Promise<{ version: string }> {
    return this.request<{ version: string }>('GET', '/version');
  }

  /** Tauri native directory picker; null in browser/http mode. */
  pickDirectory(title: string): Promise<string | null> {
    return this.transport.pickDirectory(title);
  }

  /** Tauri native file picker (executable paths); null in browser/http mode. */
  pickFile(title: string): Promise<string | null> {
    return this.transport.pickFile(title);
  }

  /** Last saved remote engine location (browser/http mode). */
  remoteDefaults(): { baseUrl: string } {
    return {
      baseUrl: this.transport.readRemoteUrl(),
    };
  }

  saveDirectory(directory: string): void {
    this.transport.saveDirectory(directory);
  }

  readLastDirectory(): string | null {
    return this.transport.readLastDirectory();
  }

  // -------------------------------------------------------------------------
  // Connection profile (Phase 2)
  // -------------------------------------------------------------------------

  /** Read the persisted connection profile (kind, URL, token). */
  getProfile(): ConnectionProfile {
    return this.transport.readProfile();
  }

  /**
   * Persist a fixed-engine profile (URL + token + kind). The Start screen
   * and sidebar call this after the user pastes a BEBOK_READY URL and opts
   * to "save as fixed".
   */
  saveFixedProfile(baseUrl: string, token?: string | null): void {
    this.transport.saveFixedProfile(baseUrl, token);
  }

  /** Clear the connection profile, reverting to manual mode. */
  clearProfile(): void {
    this.transport.clearProfile();
  }

  /** True when the user explicitly configured a fixed-engine connection. */
  isFixedProfile(): boolean {
    return this.transport.isFixedProfile();
  }

  /**
   * Disconnect from the engine: clear the connection, drop the token, stop
   * the event stream and set `isDisconnected` so automatic reconnect is
   * suppressed until the user explicitly reconnects.
   */
  disconnect(): void {
    this.connection.set(null);
    this.unauthorized.set(false);
    this.isDisconnected.set(true);
  }

  // ---------------------------------------------------------------------------
  // REST endpoints
  // ---------------------------------------------------------------------------

  /**
   * Create a session in `directory`. With a `worktree` spec (WP-GIT) the
   * engine first runs `git worktree add <directory>/.bebok/worktrees/<branch>`
   * and binds the session to that worktree instead; the response then also
   * carries `directory` + `worktree` (see `CreateWorktreeSessionResponse`).
   * An empty directory is allowed for global/hub mode.
   */
  createSession(
    directory: string,
    agent?: string,
    model?: string,
    worktree?: WorktreeSpec,
  ): Promise<CreateSessionResponse> {
    return this.request<CreateSessionResponse>('POST', '/session', {
      directory,
      agent: agent ?? 'code',
      ...(model ? { model } : {}),
      ...(worktree ? { worktree } : {}),
    });
  }

  /**
   * Create an independent branch of a session, retaining messages through
   * `messageIndex`. Callers that need the state before a message pass its
   * preceding index.
   */
  forkSession(
    directory: string,
    sessionID: string,
    messageIndex: number,
  ): Promise<CreateSessionResult> {
    return this.request<CreateSessionResult>('POST', '/session', {
      directory,
      forkOf: { sessionID, messageIndex },
    });
  }

  /** Resume the most recent session for a directory (`continueLast`). */
  continueLast(directory: string): Promise<CreateSessionResult> {
    return this.request<CreateSessionResult>('POST', '/session', {
      directory,
      continueLast: true,
    });
  }

  /**
   * Rewind a session in place (`POST /session/{id}/truncate`): drop every
   * message from `keep` onwards so the transcript ends right before the point
   * being rolled back to. Returns the same session (no fork / new session).
   */
  truncateSession(sessionID: string, keep: number): Promise<CreateSessionResult> {
    return this.request<CreateSessionResult>(
      'POST',
      `/session/${encodeURIComponent(sessionID)}/truncate`,
      { keep },
    );
  }

  /**
   * Permanently delete a session (`DELETE /session/{id}`): removes the
   * in-memory state and the on-disk transcript. The engine refuses with 409
   * while a turn is running on the session.
   */
  deleteSession(sessionID: string): Promise<DeleteSessionResponse> {
    return this.request<DeleteSessionResponse>(
      'DELETE',
      `/session/${encodeURIComponent(sessionID)}`,
    );
  }

  listSessions(directory: string): Promise<SessionMeta[]> {
    const data = this.request<SessionListResponse>(
      'GET',
      `/session?directory=${encodeURIComponent(directory)}`,
    );
    return data.then((d) => d.sessions);
  }

  sessionMeta(id: string): Promise<SessionMeta> {
    return this.request<SessionMeta>('GET', `/session/${id}`);
  }

  messages(id: string): Promise<Message[]> {
    return this.request<MessageListResponse>('GET', `/session/${id}/message`).then(
      (d) => d.messages,
    );
  }

  /** F6-12: live + finished sub-agents delegated from `id` (`task`/`fleet`). */
  sessionAgents(id: string): Promise<AgentEntry[]> {
    return this.request<SessionAgentsResponse>('GET', `/session/${id}/agents`).then(
      (d) => d.agents,
    );
  }

  /** Fleet availability of a session (Agents panel indicator). */
  sessionFleet(id: string): Promise<FleetStatus> {
    return this.request<FleetStatus>('GET', `/session/${id}/fleet`);
  }

  /** Repair the session's fleet (config reload, missing tools, stale
   *  children, leaked slots; optionally switch to the orchestrator). */
  reviveFleet(id: string, switchAgent = false): Promise<FleetReviveResult> {
    return this.request<FleetReviveResult>('POST', `/session/${id}/fleet/revive`, {
      switchAgent,
    });
  }

  exportSession(id: string): Promise<ExportResponse> {
    return this.request<ExportResponse>('GET', `/session/${id}/export`);
  }

  /** Dry-run of a compaction: what would be summarized and kept (no fork). */
  previewCompaction(id: string, budget?: number): Promise<CompactPreviewResponse> {
    return this.request<CompactPreviewResponse>('POST', `/session/${id}/compact/preview`, {
      ...(budget ? { budget } : {}),
    });
  }

  /**
   * Fork-based compaction. `cutoff` (from a preview) pins the split point;
   * omitted, the engine chooses it.
   */
  compactSession(id: string, budget?: number, cutoff?: number): Promise<CompactResponse> {
    return this.request<CompactResponse>('POST', `/session/${id}/compact`, {
      ...(budget ? { budget } : {}),
      ...(cutoff !== undefined ? { cutoff } : {}),
    });
  }

  // ---------------------------------------------------------------------------
  // WP-CHANGES (F6-9): engine-tracked file changes
  // ---------------------------------------------------------------------------

  /** `GET /session/{id}/changes` -> tracked files with +/- line counts. */
  sessionChanges(id: string): Promise<ChangeEntry[]> {
    return this.request<ChangesResponse>('GET', `/session/${encodeURIComponent(id)}/changes`).then(
      (d) => d.changes,
    );
  }

  /**
   * `GET /session/{id}/changes/diff?path=[&session=]` -> unified diff against
   * the baseline. F9-6: `session` picks the (descendant) session whose
   * tracker holds the path; omitted, the engine searches main then children.
   */
  sessionChangeDiff(id: string, path: string, session?: string): Promise<ChangeDiffResponse> {
    const query =
      `path=${encodeURIComponent(path)}` +
      (session ? `&session=${encodeURIComponent(session)}` : '');
    return this.request<ChangeDiffResponse>(
      'GET',
      `/session/${encodeURIComponent(id)}/changes/diff?${query}`,
    );
  }

  /** `POST /session/{id}/changes/revert` -> restore the baseline (bytes or absence). */
  revertSessionChange(id: string, path: string, session?: string): Promise<RevertChangeResponse> {
    return this.request<RevertChangeResponse>(
      'POST',
      `/session/${encodeURIComponent(id)}/changes/revert`,
      session ? { path, session } : { path },
    );
  }

  prompt(id: string, body: PromptBody | string, agent?: string, model?: string, fleet?: boolean): Promise<PromptResponse> {
    const payload: PromptBody =
      typeof body === 'string'
        ? {
            message: body,
            ...(agent ? { agent } : {}),
            ...(model ? { model } : {}),
            ...(fleet ? { fleet: true } : {}),
          }
        : {
            message: body.message,
            ...((body.agent ?? agent) ? { agent: (body.agent ?? agent) as string } : {}),
            ...((body.model ?? model) ? { model: (body.model ?? model) as string } : {}),
            ...(body.images?.length ? { images: body.images } : {}),
            ...(body.files?.length ? { files: body.files } : {}),
            ...((body.fleet ?? fleet) ? { fleet: true } : {}),
          };
    return this.request<PromptResponse>('POST', `/session/${id}/prompt`, payload);
  }

  abort(id: string): Promise<AbortResponse> {
    return this.request<AbortResponse>('POST', `/session/${id}/abort`);
  }

  // --- browser viewer (WP-BROWSER2 / F7-6) ---------------------------------

  /** State of the session's agent browser (open/headed/url/display). */
  browserState(id: string): Promise<BrowserState> {
    return this.request<BrowserState>('GET', `/session/${id}/browser`);
  }

  /** One frame right now; rejects with a 404 error when no browser is open. */
  browserFrame(id: string): Promise<BrowserFrame> {
    return this.request<BrowserFrame>('GET', `/session/${id}/browser/frame`);
  }

  /** Drive the session's browser by hand (same tools + permission rules as the model). */
  browserAction(
    id: string,
    action: BrowserAction,
    body: Record<string, unknown> = {},
  ): Promise<BrowserActionResult> {
    return this.request<BrowserActionResult>(
      'POST',
      `/session/${id}/browser/${encodeURIComponent(action)}`,
      body,
    );
  }

  /** Abort a specific child task spawned by the orchestrator. */
  abortTask(sessionID: string, taskID: string): Promise<AbortTaskResponse> {
    return this.request<AbortTaskResponse>(
      'POST',
      `/session/${encodeURIComponent(sessionID)}/task/${encodeURIComponent(taskID)}/abort`,
    );
  }

  /**
   * Resolve a pending `permission.asked` request.
   *
   * The first resolver wins; a late resolution returns 404 which we treat as
   * "already resolved" instead of an error (another client answered first).
   */
  async resolvePermission(
    id: string,
    requestId: string,
    decision: PermissionDecisionInput,
  ): Promise<PermissionResponse> {
    try {
      return await this.request<PermissionResponse>(
        'POST',
        `/session/${id}/permission/${encodeURIComponent(requestId)}`,
        { decision: decision.decision, always: decision.always ?? false },
      );
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      if (message.includes('404')) {
        return {
          sessionID: id,
          requestID: requestId,
          decision: decision.decision,
          resolved: false,
        };
      }
      throw err;
    }
  }

  pendingPermissions(directory: string): Promise<PendingPermissionSnapshot[]> {
    return this.request<{ asks: PendingPermissionSnapshot[] }>(
      'GET',
      `/permission?directory=${encodeURIComponent(directory)}`,
    ).then((response) => response.asks);
  }

  // ---------------------------------------------------------------------------
  // Persistent SSH sessions (`ssh` tool)
  // ---------------------------------------------------------------------------

  /** Open persistent SSH sessions of the engine. */
  async listSshSessions(): Promise<SshSessionInfo[]> {
    const response = await this.request<{ sessions: SshSessionInfo[] }>('GET', '/ssh');
    return response.sessions ?? [];
  }

  /**
   * Deliver (or cancel) the password prompt of a pending `ssh` connect. The
   * password goes straight to the `ssh` process and is never persisted.
   */
  async answerSshPrompt(
    requestID: string,
    body: { answer?: string; cancel?: boolean },
  ): Promise<void> {
    await this.request<unknown>(
      'POST',
      `/ssh/prompt/${encodeURIComponent(requestID)}`,
      body.cancel ? { cancel: true } : { answer: body.answer ?? '' },
    );
  }

  /**
   * Answer a `question.asked` prompt (or skip it with `skipped: true`):
   * `POST /session/{id}/question/{requestID}`. The engine, not the GUI,
   * decides what the blocked agent turn does with the answers.
   */
  async answerQuestion(
    sessionID: string,
    requestID: string,
    answers: Record<string, string | string[]>,
    skipped = false,
  ): Promise<void> {
    const body: QuestionAnswerBody = skipped ? { answers: {}, skipped: true } : { answers };
    await this.request<unknown>(
      'POST',
      `/session/${encodeURIComponent(sessionID)}/question/${encodeURIComponent(requestID)}`,
      body,
    );
  }

  /**
   * Pending `ask_user` prompts of a session (missed `question.asked` events,
   * e.g. after a reconnect): `GET /session/{id}/question`.
   */
  async pendingQuestions(sessionID: string): Promise<
    { requestID: string; messageIndex: number; questions: QuestionItem[] }[]
  > {
    const data = await this.request<{ questions: unknown[] }>(
      'GET',
      `/session/${encodeURIComponent(sessionID)}/question`,
    );
    const list: { requestID: string; messageIndex: number; questions: QuestionItem[] }[] = [];
    for (const raw of data.questions ?? []) {
      const parsed = parseQuestionAsked(raw as Record<string, unknown>);
      if (parsed) {
        list.push(parsed);
      }
    }
    return list;
  }

  /** Close an open SSH session. */
  async closeSshSession(id: string): Promise<void> {
    await this.request<unknown>('POST', `/ssh/${encodeURIComponent(id)}/close`);
  }

  /** Absolute URL of the global SSE stream (used by `EventsStore`). */
  eventUrl(): string {
    const conn = this.requireConnection();
    return `${conn.baseUrl}/event`;
  }

  // ---------------------------------------------------------------------------
  // M4: agents, MCP, config
  // ---------------------------------------------------------------------------

  listAgents(directory: string): Promise<AgentInfo[]> {
    return this.request<AgentListResponse>(
      'GET',
      `/agent?directory=${encodeURIComponent(directory)}`,
    ).then((d) => d.agents);
  }

  listMcp(directory: string): Promise<McpStatus[]> {
    return this.request<McpListResponse>(
      'GET',
      `/mcp?directory=${encodeURIComponent(directory)}`,
    ).then((d) => d.servers);
  }

  toggleMcp(directory: string, name: string, enabled: boolean): Promise<McpStatus[]> {
    return this.request<{ servers: McpStatus[] }>(
      'POST',
      `/mcp/${encodeURIComponent(name)}/toggle?directory=${encodeURIComponent(directory)}`,
      { enabled },
    ).then((d) => d.servers);
  }

  /**
   * `POST /mcp?directory=` -> create one MCP server.
   *
   * TODO(backend): the engine does not expose this endpoint yet (only
   * `GET /mcp` + `POST /mcp/{name}/toggle`). Until it does, a 404/405 falls
   * back to a client-side merge: the whole `config.mcp` map (read from the
   * caller's current config) with the new entry added, written via
   * `PUT /config`. `PUT /config` replaces the top-level `mcp` key wholesale,
   * so the fallback MUST send every existing server, not just the new one.
   * Swap the fallback out once the backend endpoints land.
   */
  async addMcp(
    directory: string,
    name: string,
    server: McpServerInput,
    currentMcp: Record<string, unknown>,
  ): Promise<McpStatus[]> {
    try {
      const d = await this.request<McpServerResponse>(
        'POST',
        `/mcp?directory=${encodeURIComponent(directory)}`,
        { name, ...server },
      );
      return d.servers ?? (d.server ? [d.server] : await this.listMcp(directory));
    } catch (err) {
      if (!isMissingEndpoint(err)) {
        throw err;
      }
      await this.putConfig(directory, { mcp: { ...currentMcp, [name]: server } });
      return this.listMcp(directory);
    }
  }

  /**
   * `PUT /mcp/{name}?directory=` -> replace one MCP server definition.
   * Falls back to the `PUT /config` merge described on {@link addMcp}.
   */
  async updateMcp(
    directory: string,
    name: string,
    server: McpServerInput,
    currentMcp: Record<string, unknown>,
  ): Promise<McpStatus[]> {
    try {
      const d = await this.request<McpServerResponse>(
        'PUT',
        `/mcp/${encodeURIComponent(name)}?directory=${encodeURIComponent(directory)}`,
        server,
      );
      return d.servers ?? (d.server ? [d.server] : await this.listMcp(directory));
    } catch (err) {
      if (!isMissingEndpoint(err)) {
        throw err;
      }
      await this.putConfig(directory, { mcp: { ...currentMcp, [name]: server } });
      return this.listMcp(directory);
    }
  }

  /**
   * `DELETE /mcp/{name}?directory=` -> remove one MCP server.
   * Falls back to the `PUT /config` merge described on {@link addMcp}
   * (the entry is dropped from the map sent back).
   */
  async deleteMcp(
    directory: string,
    name: string,
    currentMcp: Record<string, unknown>,
  ): Promise<McpStatus[]> {
    try {
      const d = await this.request<McpServerResponse>(
        'DELETE',
        `/mcp/${encodeURIComponent(name)}?directory=${encodeURIComponent(directory)}`,
      );
      return d.servers ?? (d.server ? [d.server] : await this.listMcp(directory));
    } catch (err) {
      if (!isMissingEndpoint(err)) {
        throw err;
      }
      const next = { ...currentMcp };
      delete next[name];
      await this.putConfig(directory, { mcp: next });
      return this.listMcp(directory);
    }
  }

  /**
   * TOR C: `GET /plugins?directory=` -> declared plugins from
   * `<project>/.bebok/plugins/*.json`. Requires `?directory=` (422 without).
   */
  listPlugins(directory: string): Promise<PluginsResponse> {
    return this.request<PluginsResponse>(
      'GET',
      `/plugins?directory=${encodeURIComponent(directory)}`,
    );
  }

  /**
   * `GET /plugins/registry` -> the installable-plugin catalogue from the
   * central registry (no `?directory=`; engine-wide, cached server-side).
   */
  pluginRegistry(): Promise<PluginRegistryResponse> {
    return this.request<PluginRegistryResponse>('GET', '/plugins/registry');
  }

  /**
   * TOR C: `POST /plugins/{name}/install?directory=` -> the created
   * declaration (`{plugin: {name, repo, url, enabled, installed}}`).
   */
  installPlugin(directory: string, name: string): Promise<PluginResponse> {
    return this.request<PluginResponse>(
      'POST',
      `/plugins/${encodeURIComponent(name)}/install?directory=${encodeURIComponent(directory)}`,
    );
  }

  /**
   * TOR C: `POST /plugins/{name}/toggle?directory=` with `{enabled}` ->
   * the parsed plugin object (at least `{enabled, installed}`).
   */
  togglePlugin(directory: string, name: string, enabled: boolean): Promise<PluginResponse> {
    return this.request<PluginResponse>(
      'POST',
      `/plugins/${encodeURIComponent(name)}/toggle?directory=${encodeURIComponent(directory)}`,
      { enabled },
    );
  }

  /**
   * Plan B: `POST /plugins/{name}/update?directory=` -> re-resolve the
   * plugin's release, download the binary for the running platform when it is
   * absent and refresh the declaration (`{plugin: {…, version, binary}}`).
   * The engine answers `503 binary_missing` when no asset matches the platform.
   */
  updatePlugin(directory: string, name: string): Promise<PluginResponse> {
    return this.request<PluginResponse>(
      'POST',
      `/plugins/${encodeURIComponent(name)}/update?directory=${encodeURIComponent(directory)}`,
    );
  }

  /**
   * `GET /code-index/status?directory=` -> live snapshot of the built-in
   * code index (`{ ok, status, files, symbols, directory }`). A project with
   * `code_index.enabled = false` answers `status: "disabled"` (not an error).
   */
  getIndexStatus(directory: string): Promise<IndexStatusResponse> {
    return this.request<IndexStatusResponse>(
      'GET',
      `/code-index/status?directory=${encodeURIComponent(directory)}`,
    );
  }

  /**
   * `POST /code-index/rebuild?directory=` -> kicks a full rebuild and returns
   * the status snapshot right after (`status: "disabled"` when the index is
   * off for this project — nothing is rebuilt then).
   */
  rebuildIndex(directory: string): Promise<IndexRebuildResponse> {
    return this.request<IndexRebuildResponse>(
      'POST',
      `/code-index/rebuild?directory=${encodeURIComponent(directory)}`,
      {},
    );
  }

  /**
   * `GET /code-map?directory=` -> cache status + rendered section.
   * Answers 404 (surfaced as an error) when no cache exists.
   */
  getCodeMap(directory: string): Promise<CodeMapResponse> {
    return this.request<CodeMapResponse>(
      'GET',
      `/code-map?directory=${encodeURIComponent(directory)}`,
    );
  }

  /** `POST /code-map/regenerate?directory=` -> rebuilt cache. */
  regenerateCodeMap(directory: string): Promise<CodeMapResponse> {
    return this.request<CodeMapResponse>(
      'POST',
      `/code-map/regenerate?directory=${encodeURIComponent(directory)}`,
      {},
    );
  }

  /**
   * `GET /code-graph?directory=` -> cached graph meta (module/edge counts).
   * Answers 404 (surfaced as an error) when no graph was built yet.
   */
  getCodeGraph(directory: string): Promise<CodeGraphResponse> {
    return this.request<CodeGraphResponse>(
      'GET',
      `/code-graph?directory=${encodeURIComponent(directory)}`,
    );
  }

  /** `POST /code-graph/regenerate?directory=` -> rebuilt graph. */
  regenerateCodeGraph(directory: string): Promise<CodeGraphResponse> {
    return this.request<CodeGraphResponse>(
      'POST',
      `/code-graph/regenerate?directory=${encodeURIComponent(directory)}`,
      {},
    );
  }

  getConfig(directory: string): Promise<ConfigResponse> {
    return this.request<ConfigResponse>(
      'GET',
      `/config?directory=${encodeURIComponent(directory)}`,
    );
  }

  putConfig(
    directory: string,
    delta: unknown,
    opts?: { scope?: 'project' | 'global'; replace?: boolean },
  ): Promise<ConfigResponse> {
    const query =
      `directory=${encodeURIComponent(directory)}` +
      (opts?.scope ? `&scope=${encodeURIComponent(opts.scope)}` : '') +
      (opts?.replace ? '&replace=true' : '');
    return this.request<ConfigResponse>('PUT', `/config?${query}`, delta);
  }

  /**
   * `POST /config/copy?directory=<target>` — the engine copies the source
   * project's config scope into the target project (secrets stay server-side).
   */
  copyConfig(targetDirectory: string, sourceDirectory: string): Promise<ConfigResponse> {
    const body: ConfigCopyRequest = { source_directory: sourceDirectory };
    return this.request<ConfigResponse>(
      'POST',
      `/config/copy?directory=${encodeURIComponent(targetDirectory)}`,
      body,
    );
  }

  /**
   * `POST /fleet/generate?directory=` -> the engine proposes fleet members
   * (name/agent/model) from the configured providers. Every field of `opts` is
   * optional; an empty provider pool is answered with 400 by the engine.
   */
  generateFleet(
    directory: string,
    opts?: { minPerType?: number; types?: string[] },
  ): Promise<FleetGenResponse> {
    return this.request<FleetGenResponse>(
      'POST',
      `/fleet/generate?directory=${encodeURIComponent(directory)}`,
      opts ?? {},
    );
  }

  /** F7-7: every tool the engine knows with its safety category. */
  getToolSafety(directory: string): Promise<ToolSafetyResponse> {
    return this.request<ToolSafetyResponse>(
      'GET',
      `/tools/safety?directory=${encodeURIComponent(directory)}`,
    );
  }

  /**
   * F7-7: merge category overrides into a config layer's `tool_safety` map
   * (`null` removes an override = reset to default). Global by default - a
   * category is a user-level judgement shared by every project.
   */
  putToolSafety(
    directory: string,
    overrides: Record<string, SafetyCategory | null>,
    opts?: { scope?: 'project' | 'global' },
  ): Promise<ToolSafetyResponse> {
    const query =
      `directory=${encodeURIComponent(directory)}` +
      (opts?.scope ? `&scope=${encodeURIComponent(opts.scope)}` : '');
    return this.request<ToolSafetyResponse>('PUT', `/tools/safety?${query}`, { overrides });
  }

  /**
   * `GET /tools/list?directory=` -> every tool the engine exposes for this
   * project with its enable flag, effective description, read-only marker,
   * safety category and source.
   */
  listTools(directory: string): Promise<ResolvedTool[]> {
    return this.request<ToolListResponse | ResolvedTool[]>(
      'GET',
      `/tools/list?directory=${encodeURIComponent(directory)}`,
    ).then((d) => normalizeTools(d));
  }

  /**
   * `PUT /tools/config?directory=` -> merge a per-tool patch
   * (`{ "<tool>": { enabled?, description? } }`) into the project's tool
   * config. Returns the refreshed list; callers fall back to `listTools`
   * when the engine answers without one.
   */
  putToolsConfig(
    directory: string,
    tools: Record<string, ToolConfigPatch>,
  ): Promise<ResolvedTool[]> {
    return this.request<ToolListResponse | ResolvedTool[]>(
      'PUT',
      `/tools/config?directory=${encodeURIComponent(directory)}`,
      { tools },
    ).then((d) => normalizeTools(d));
  }

  /** Probe Docker access for a directory (resolves `runtimes.docker`). */
  checkDocker(directory: string): Promise<DockerStatus> {
    return this.request<{ docker: DockerStatus }>(
      'GET',
      `/docker?directory=${encodeURIComponent(directory)}`,
    ).then((d) => d.docker);
  }

  // ---------------------------------------------------------------------------
  // M6: explorer (/fs/*), providers (/models)
  // ---------------------------------------------------------------------------

  fsTree(directory: string, path?: string): Promise<FsTreeResponse> {
    const query = `directory=${encodeURIComponent(directory)}${
      path ? `&path=${encodeURIComponent(path)}` : ''
    }`;
    return this.request<FsTreeResponse>('GET', `/fs/tree?${query}`);
  }

  fsFile(directory: string, path: string): Promise<FsFileResponse> {
    return this.request<FsFileResponse>(
      'GET',
      `/fs/file?directory=${encodeURIComponent(directory)}&path=${encodeURIComponent(path)}`,
    );
  }

  fsFileBinary(directory: string, path: string): Promise<FsFileResponse> {
    return this.request<FsFileResponse>(
      'GET',
      `/fs/file?directory=${encodeURIComponent(directory)}&path=${encodeURIComponent(path)}&binary=true`,
    );
  }

  /**
   * `GET /fs/extract?directory=&path=[&pages=]` -> plain text extracted from a
   * document (kind sniffed from the payload). Errors: 413 too large, 415 not a
   * document, 400 bad path / pages, 422 encrypted / corrupt / unsupported.
   */
  fsExtract(directory: string, path: string, pages?: string): Promise<FsExtractResponse> {
    return this.request<FsExtractResponse>(
      'GET',
      `/fs/extract?directory=${encodeURIComponent(directory)}&path=${encodeURIComponent(path)}${
        pages ? `&pages=${encodeURIComponent(pages)}` : ''
      }`,
    );
  }

  fsFileWrite(
    directory: string,
    path: string,
    content: string,
  ): Promise<{ path: string; saved: boolean }> {
    return this.request<{ path: string; saved: boolean }>(
      'PUT',
      `/fs/file?directory=${encodeURIComponent(directory)}&path=${encodeURIComponent(path)}`,
      { content },
    );
  }

  /** `POST /fs/file` — create an empty file (explorer "New file"). */
  fsFileCreate(directory: string, path: string): Promise<{ path: string; created: boolean }> {
    return this.request<{ path: string; created: boolean }>(
      'POST',
      `/fs/file?directory=${encodeURIComponent(directory)}&path=${encodeURIComponent(path)}`,
    );
  }

  /** `POST /fs/dir` — create a directory (explorer "New folder"). */
  fsDirCreate(directory: string, path: string): Promise<{ path: string; created: boolean }> {
    return this.request<{ path: string; created: boolean }>(
      'POST',
      `/fs/dir?directory=${encodeURIComponent(directory)}&path=${encodeURIComponent(path)}`,
    );
  }

  /** `DELETE /fs/path` — delete a file or directory (explorer "Delete"). */
  fsPathDelete(
    directory: string,
    path: string,
    recursive = false,
  ): Promise<{ path: string; deleted: boolean }> {
    const query =
      `directory=${encodeURIComponent(directory)}&path=${encodeURIComponent(path)}` +
      (recursive ? '&recursive=true' : '');
    return this.request<{ path: string; deleted: boolean }>('DELETE', `/fs/path?${query}`);
  }

  /** `POST /fs/rename` — atomic rename/move (explorer "Rename"). */
  /** Go-to-definition (tree-sitter: Rust, TS/JS, PHP, Go, Python). `path` is
   *  the file the click happened in - it picks the language and ranks first. */
  fsDefinition(directory: string, path: string, symbol: string): Promise<FsDefinitionResponse> {
    return this.request<FsDefinitionResponse>(
      'GET',
      `/fs/definition?directory=${encodeURIComponent(directory)}&path=${encodeURIComponent(path)}&symbol=${encodeURIComponent(symbol)}`,
    );
  }

  /** Scope-aware go-to-definition for the unsaved buffer: locals, imports and
   *  same-file definitions come from `text`; `offset` is a UTF-8 byte offset. */
  fsDefinitionAt(
    directory: string,
    body: { path: string; symbol: string; text: string; offset: number },
  ): Promise<FsDefinitionResponse> {
    return this.request<FsDefinitionResponse>(
      'POST',
      `/fs/definition?directory=${encodeURIComponent(directory)}`,
      body,
    );
  }

  /** Editor completion for the unsaved buffer (Explorer editor popup). */
  fsComplete(directory: string, body: FsCompleteRequest, signal?: AbortSignal): Promise<FsCompleteResponse> {
    return this.request<FsCompleteResponse>(
      'POST',
      `/fs/complete?directory=${encodeURIComponent(directory)}`,
      body,
      signal,
    );
  }

  /** Every project file, gitignore-aware (Explorer Go to File, Ctrl/Cmd+Shift+N). */
  fsFiles(directory: string): Promise<FsFilesResponse> {
    return this.request<FsFilesResponse>('GET', `/fs/files?directory=${encodeURIComponent(directory)}`);
  }

  /** Definitions whose name contains `query` (Explorer Go to Class / Symbol). */
  fsSymbols(directory: string, query: string, limit = 200): Promise<FsSymbolsResponse> {
    const p = new URLSearchParams({ directory, q: query, limit: String(limit) });
    return this.request<FsSymbolsResponse>('GET', `/fs/symbols?${p.toString()}`);
  }

  /** Project-wide text + symbol search (Explorer Ctrl/Cmd+Shift+F). */
  fsSearch(directory: string, query: string, opts: FsSearchOptions = {}): Promise<FsSearchResponse> {
    const p = new URLSearchParams({ directory, q: query });
    if (opts.caseSensitive) p.set('case', 'true');
    if (opts.wholeWord) p.set('word', 'true');
    if (opts.regex) p.set('regex', 'true');
    if (opts.mask) p.set('mask', opts.mask);
    if (opts.scopes?.length) p.set('scope', opts.scopes.join('\n'));
    if (opts.limit) p.set('limit', String(opts.limit));
    return this.request<FsSearchResponse>('GET', `/fs/search?${p.toString()}`);
  }

  fsRename(
    directory: string,
    from: string,
    to: string,
  ): Promise<{ from: string; to: string; renamed: boolean }> {
    return this.request<{ from: string; to: string; renamed: boolean }>(
      'POST',
      `/fs/rename?directory=${encodeURIComponent(directory)}`,
      { from, to },
    );
  }

  /**
   * `POST /fs/resolve` - map path mentions from prose (`src/main.rs:42`,
   * `template/sf/kawy/listing.phtml`) onto real project files. One request
   * per rendered burst; see `core/path-resolve.store.ts`.
   */
  fsResolve(directory: string, paths: string[]): Promise<FsResolveResult[]> {
    return this.request<{ results: FsResolveResult[] }>(
      'POST',
      `/fs/resolve?directory=${encodeURIComponent(directory)}`,
      { paths },
    ).then((d) => d.results ?? []);
  }

  /** `POST /fs/reveal` — otwiera katalog w systemowym menedżerze plików (engine musi działać lokalnie). */
  fsReveal(directory: string, path = ''): Promise<{ ok: boolean; path: string }> {
    return this.request<{ ok: boolean; path: string }>(
      'POST',
      `/fs/reveal?directory=${encodeURIComponent(directory)}`,
      { path },
    );
  }

  /** List available models for a provider ("check available models"). */
  listModels(directory: string, provider: string): Promise<ModelsResponse> {
    return this.request<ModelsResponse>(
      'GET',
      `/models?directory=${encodeURIComponent(directory)}&provider=${encodeURIComponent(provider)}`,
    );
  }

  /**
   * `GET /cli/backends` -> the agentic CLIs (Claude Code, …) installed on this
   * machine, each with availability, version and default models.
   *
   * The engine wraps the list in `{ "backends": [...] }` (like
   * `/providers/catalog`) so it can grow another key later; a bare array is
   * tolerated too so a shape change cannot blank the settings card.
   */
  async cliBackends(): Promise<CliBackend[]> {
    const body = await this.request<{ backends?: CliBackend[] } | CliBackend[]>(
      'GET',
      '/cli/backends',
    );
    if (Array.isArray(body)) {
      return body;
    }
    return Array.isArray(body?.backends) ? body.backends : [];
  }

  /**
   * `POST /cli/backends/{id}/probe` -> exit code + stdout/stderr of one bounded
   * `--version` run. "Not installed" is a 200 with `ok: false`, not an error.
   */
  probeCliBackend(id: string): Promise<CliProbeResult> {
    return this.request<CliProbeResult>(
      'POST',
      `/cli/backends/${encodeURIComponent(id)}/probe`,
    );
  }

  /**
   * `POST /cli/backends/{id}/deploy?directory=` -> whether the next turn can
   * mount Bebok's tools (binary, flags/version, and the `bebok-server mcp`
   * handshake). Read-only with respect to the CLI's own config; "not ready" is a
   * 200 with `ok: false`.
   */
  deployCliBackend(id: string, directory: string): Promise<CliDeployResult> {
    return this.request<CliDeployResult>(
      'POST',
      `/cli/backends/${encodeURIComponent(id)}/deploy?directory=${encodeURIComponent(directory)}`,
    );
  }

  /**
   * `GET /cli/profile/{provider}?directory=` -> read-only preview of the managed
   * profile (files, argv, env, probed flags). Nothing is written by the engine.
   * An engine without this route answers 404: that resolves to `null` so the
   * settings card just hides the preview instead of showing an error.
   */
  async cliProfile(providerName: string, directory: string): Promise<CliProfilePreview | null> {
    try {
      return await this.request<CliProfilePreview>(
        'GET',
        `/cli/profile/${encodeURIComponent(providerName)}?directory=${encodeURIComponent(directory)}`,
      );
    } catch (err) {
      if (err instanceof Error && /-> 404\b/.test(err.message)) {
        return null;
      }
      throw err;
    }
  }

  // ---------------------------------------------------------------------------
  // GitHub Copilot web OAuth flow (`/providers/copilot/*`)
  // ---------------------------------------------------------------------------

  /**
   * `POST /providers/copilot/authorize` -> start a GitHub web-OAuth login
   * (`loginId`, `authorizeUrl`, `redirectUri`, `mode`, `expiresIn`).
   */
  authorizeCopilot(redirectUri?: string): Promise<CopilotAuthorizeStart> {
    return this.request<CopilotAuthorizeStart>('POST', '/providers/copilot/authorize', {
      redirectUri,
    });
  }

  /**
   * `POST /providers/copilot/device/start` -> start a GitHub Device Flow login
   * (`loginId`, `userCode`, `verificationUri`, `expiresIn`, `interval`).
   * Used when the provider has no OAuth App client secret.
   */
  authorizeCopilotDevice(): Promise<CopilotDeviceStart> {
    return this.request<CopilotDeviceStart>('POST', '/providers/copilot/device/start');
  }

  /** `POST /providers/copilot/device/cancel` -> abandon a pending Device Flow login. */
  cancelCopilotDevice(loginId: string): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>('POST', '/providers/copilot/device/cancel', {
      loginId,
    });
  }

  /**
   * `GET /providers/copilot/login/{id}` -> `pending` | `done` | `failed`.
   * The wait-for-callback poll (`loopback` mode) and the Device Flow poll.
   */
  pollCopilotLogin(loginId: string): Promise<CopilotLoginPoll> {
    return this.request<CopilotLoginPoll>(
      'GET',
      `/providers/copilot/login/${encodeURIComponent(loginId)}`,
    );
  }

  /**
   * `POST /providers/copilot/exchange` -> trade the OAuth code (or the whole
   * pasted redirect URL) for a stored token.
   */
  exchangeCopilot(loginId: string, code: string): Promise<CopilotExchangeResult> {
    return this.request<CopilotExchangeResult>('POST', '/providers/copilot/exchange', {
      loginId,
      code,
    } satisfies CopilotExchangeBody);
  }

  /** `GET /providers/copilot/status` -> whether Copilot is logged in. */
  copilotStatus(): Promise<CopilotStatus> {
    return this.request<CopilotStatus>('GET', '/providers/copilot/status');
  }

  /** `POST /providers/copilot/logout` -> forget the stored Copilot token. */
  logoutCopilot(): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>('POST', '/providers/copilot/logout');
  }

  // ---------------------------------------------------------------------------
  // F5: projects registry (/projects) + directory picker (/fs/browse)
  // ---------------------------------------------------------------------------

  /** Registered projects, already in display order (pinned, recent, name). */
  listProjects(): Promise<ProjectEntry[]> {
    return this.request<ProjectsListResponse>('GET', '/projects').then((d) => d.projects);
  }

  /** Register a directory. Re-adding a known path returns the existing entry. */
  addProject(path: string, name?: string): Promise<ProjectEntry> {
    return this.request<ProjectEntry>('POST', '/projects', {
      path,
      ...(name ? { name } : {}),
    });
  }

  updateProject(id: string, patch: ProjectPatch): Promise<ProjectEntry> {
    return this.request<ProjectEntry>('PATCH', `/projects/${encodeURIComponent(id)}`, patch);
  }

  /** Forget a project. The directory itself is never touched. */
  removeProject(id: string): Promise<{ removed: boolean; id: string }> {
    return this.request<{ removed: boolean; id: string }>(
      'DELETE',
      `/projects/${encodeURIComponent(id)}`,
    );
  }

  /** Stamp `last_opened_at` and get back the normalised path to switch to. */
  openProject(id: string): Promise<ProjectEntry> {
    return this.request<ProjectEntry>('POST', `/projects/${encodeURIComponent(id)}/open`);
  }

  // ---------------------------------------------------------------------------
  // WP-GIT: git probe + worktree removal (/projects/{id}/git*)
  // ---------------------------------------------------------------------------

  /**
   * Probe the registered project's git state. Never fails for a non-repo:
   * `is_repo` is false and the other fields null (missing `git` included).
   */
  projectGit(id: string): Promise<ProjectGitInfo> {
    return this.request<ProjectGitInfo>('GET', `/projects/${encodeURIComponent(id)}/git`);
  }

  /**
   * Remove a Bebok worktree (`git worktree remove --force`). Explicit and
   * separate from `deleteSession` by design; the engine refuses (400) any
   * path outside the project's own `.bebok/worktrees/`.
   */
  removeWorktree(id: string, path: string): Promise<RemoveWorktreeResponse> {
    return this.request<RemoveWorktreeResponse>(
      'POST',
      `/projects/${encodeURIComponent(id)}/git/worktree/remove`,
      { path },
    );
  }

  /** `GET /projects/{id}/git/status` - branch, ahead/behind, per-file rows. */
  gitStatus(projectId: string): Promise<GitStatus> {
    return this.request<GitStatus>('GET', `/projects/${encodeURIComponent(projectId)}/git/status`);
  }

  /**
   * `GET /projects/{id}/git/log` - commit history, newest first. `limit` is
   * clamped by the engine to 1..200 (default 50); `path` is a project-relative
   * file filter.
   */
  gitLog(
    projectId: string,
    limit?: number,
    skip?: number,
    path?: string | null,
  ): Promise<GitLogResponse> {
    const params: string[] = [];
    if (limit !== undefined && limit !== null) {
      params.push(`limit=${limit}`);
    }
    if (skip !== undefined && skip !== null && skip > 0) {
      params.push(`skip=${skip}`);
    }
    if (path) {
      params.push(`path=${encodeURIComponent(path)}`);
    }
    const query = params.length ? `?${params.join('&')}` : '';
    return this.request<GitLogResponse>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/log${query}`,
    );
  }

  /** `GET /projects/{id}/git/branches` - local branches with tracking info. */
  gitBranches(projectId: string): Promise<GitBranchesResponse> {
    return this.request<GitBranchesResponse>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/branches`,
    );
  }

  /**
   * `GET /projects/{id}/git/show?rev=[&path=]` - one commit with its unified
   * diff. `path` is an optional project-relative file filter the engine may
   * not know yet: when a server rejects the query the call is retried without
   * it, so the caller can always ask and simply filter the answer itself.
   */
  async gitShow(projectId: string, rev: string, path?: string | null): Promise<GitShow> {
    const base = `/projects/${encodeURIComponent(projectId)}/git/show?rev=${encodeURIComponent(rev)}`;
    if (!path) {
      return this.request<GitShow>('GET', base);
    }
    try {
      return await this.request<GitShow>(
        'GET',
        `${base}&path=${encodeURIComponent(path)}`,
      );
    } catch {
      // Older engine (or a proxy rejecting the extra query): ignore `path`.
      return this.request<GitShow>('GET', base);
    }
  }

  /**
   * `GET /projects/{id}/git/file/diff?path=&rev=` - per-file hunks for the
   * explorer gutter. Falls back to `gitStatus` (whole file marked modified)
   * when the engine has no such route yet, so the client still compiles.
   */
  async gitFileDiff(projectId: string, path: string, rev?: string): Promise<FileDiffHunk[]> {
    const q = `path=${encodeURIComponent(path)}` + (rev ? `&rev=${encodeURIComponent(rev)}` : '');
    try {
      const res = await this.request<FileDiffResponse | { hunks?: FileDiffHunk[] } | FileDiffHunk[]>(
        'GET',
        `/projects/${encodeURIComponent(projectId)}/git/file/diff?${q}`,
      );
      if (Array.isArray(res)) return res;
      return res?.hunks ?? [];
    } catch {
      // Fallback: simplified gutter - mark the file modified if git status lists it.
      try {
        const st = await this.gitStatus(projectId);
        const hit = (st.files ?? []).some((f) => f.path === path);
        if (!hit) return [];
        return [{ newStart: 1, newLines: Number.MAX_SAFE_INTEGER, oldStart: 1, oldLines: 1 }];
      } catch {
        return [];
      }
    }
  }

  /**
   * `GET /projects/{id}/git/file/blame?path=&rev=` - per-line authorship
   * (`git blame --line-porcelain`). Throws when the engine has no such route
   * yet, so callers can fall back to the client-side best-effort blame.
   */
  async gitFileBlame(projectId: string, path: string, rev?: string): Promise<BlameLine[]> {
    const q = `path=${encodeURIComponent(path)}` + (rev ? `&rev=${encodeURIComponent(rev)}` : '');
    const res = await this.request<FileBlameResponse | { lines?: BlameLine[] } | BlameLine[]>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/file/blame?${q}`,
    );
    if (Array.isArray(res)) return res;
    return res?.lines ?? [];
  }

  /**
   * `GET /projects/{id}/git/file/content?path=&rev=` - file text at a
   * revision (default HEAD). The engine parallel change adds this endpoint;
   * `exists` may be absent on older engines, so it is optional here.
   */
  async gitFileContent(
    projectId: string,
    path: string,
    rev?: string,
  ): Promise<{ path: string; rev: string; content: string; exists?: boolean }> {
    const q =
      `path=${encodeURIComponent(path)}` + (rev ? `&rev=${encodeURIComponent(rev)}` : '');
    return this.request<{ path: string; rev: string; content: string; exists?: boolean }>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/file/content?${q}`,
    );
  }

  // ---------------------------------------------------------------------------
  // Git panel (write ops): every call answers `{ok:true}` unless stated and
  // makes the engine publish `git.changed`, which the panel listens to.
  // ---------------------------------------------------------------------------

  /** `POST /projects/{id}/git/stage` `{paths}` -> `git add`. */
  gitStage(projectId: string, paths: readonly string[]): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/stage`,
      { paths },
    );
  }

  /** `POST /projects/{id}/git/unstage` `{paths}` -> `git reset -- <paths>`. */
  gitUnstage(projectId: string, paths: readonly string[]): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/unstage`,
      { paths },
    );
  }

  /** `POST /projects/{id}/git/commit` `{message, amend?}` -> `{hash}`. */
  gitCommit(projectId: string, message: string, amend = false): Promise<GitCommitResponse> {
    return this.request<GitCommitResponse>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/commit`,
      amend ? { message, amend: true } : { message },
    );
  }

  /** `POST /projects/{id}/git/reset` `{mode, rev, confirm?}`; `hard` needs `confirm`. */
  gitReset(
    projectId: string,
    mode: GitResetMode,
    rev: string,
    confirm = false,
  ): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/reset`,
      confirm ? { mode, rev, confirm: true } : { mode, rev },
    );
  }

  /** `GET /projects/{id}/git/stash` -> stash entries, newest first. */
  gitStashList(projectId: string): Promise<GitStashListResponse> {
    return this.request<GitStashListResponse>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/stash`,
    );
  }

  /** `POST /projects/{id}/git/stash/push` `{message?}`. */
  gitStashPush(projectId: string, message?: string): Promise<{ ok: boolean }> {
    const body = message ? { message } : {};
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/stash/push`,
      body,
    );
  }

  /** `POST /projects/{id}/git/stash/{pop|apply|drop}` `{index}`. */
  gitStashAction(
    projectId: string,
    action: 'pop' | 'apply' | 'drop',
    index: number,
  ): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/stash/${action}`,
      { index },
    );
  }

  /** `POST /projects/{id}/git/checkout` `{target, force?, confirm?}`. */
  gitCheckout(
    projectId: string,
    target: string,
    force = false,
    confirm = false,
  ): Promise<{ ok: boolean }> {
    const body: Record<string, unknown> = { target };
    if (force) {
      body['force'] = true;
      if (confirm) {
        body['confirm'] = true;
      }
    }
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/checkout`,
      body,
    );
  }

  /** `POST /projects/{id}/git/branch` `{name, base?}`. */
  gitBranchCreate(
    projectId: string,
    name: string,
    base?: string | null,
  ): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/branch`,
      base ? { name, base } : { name },
    );
  }

  /** `DELETE /projects/{id}/git/branch?name=&force=&confirm=`; `force` needs `confirm`. */
  gitBranchDelete(
    projectId: string,
    name: string,
    force = false,
    confirm = false,
  ): Promise<{ ok: boolean }> {
    const params = [`name=${encodeURIComponent(name)}`];
    if (force) {
      params.push('force=true');
      if (confirm) {
        params.push('confirm=true');
      }
    }
    return this.request<{ ok: boolean }>(
      'DELETE',
      `/projects/${encodeURIComponent(projectId)}/git/branch?${params.join('&')}`,
    );
  }

  /** `POST /projects/{id}/git/branch/rename` `{from, to}`. */
  gitBranchRename(
    projectId: string,
    from: string,
    to: string,
  ): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/branch/rename`,
      { from, to },
    );
  }

  /** `POST /projects/{id}/git/cherry-pick` `{rev}`. */
  gitCherryPick(projectId: string, rev: string): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/cherry-pick`,
      { rev },
    );
  }

  /** `POST /projects/{id}/git/cherry-pick/abort` `{}`. */
  gitCherryPickAbort(projectId: string): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/cherry-pick/abort`,
      {},
    );
  }

  /** `POST /projects/{id}/git/cherry-pick/continue` `{}`. */
  gitCherryPickContinue(projectId: string): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/cherry-pick/continue`,
      {},
    );
  }

  /** `GET /projects/{id}/git/conflicts` -> unresolved merge paths. */
  gitConflicts(projectId: string): Promise<GitConflictsResponse> {
    return this.request<GitConflictsResponse>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/conflicts`,
    );
  }

  /** `GET /projects/{id}/git/remotes` -> remotes with their fetch URL. */
  gitRemotes(projectId: string): Promise<GitRemotesResponse> {
    return this.request<GitRemotesResponse>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/remotes`,
    );
  }

  /** `POST /projects/{id}/git/remotes/set-url` `{remote, url}`. */
  gitSetRemoteUrl(
    projectId: string,
    remote: string,
    url: string,
  ): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/remotes/set-url`,
      { remote, url },
    );
  }

  /** `POST /projects/{id}/git/sync/fetch` `{remote}`. */
  gitSyncFetch(projectId: string, remote: string): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/sync/fetch`,
      { remote },
    );
  }

  /** `POST /projects/{id}/git/sync/pull` `{remote, refspec?}`. */
  gitSyncPull(
    projectId: string,
    remote: string,
    refspec?: string | null,
  ): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/sync/pull`,
      refspec ? { remote, refspec } : { remote },
    );
  }

  /** `POST /projects/{id}/git/sync/push` `{remote, refspec}`. */
  gitSyncPush(
    projectId: string,
    remote: string,
    refspec: string,
  ): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/sync/push`,
      { remote, refspec },
    );
  }

  /** `GET /projects/{id}/git/config?key=` -> the value, `null` when unset. */
  gitConfigGet(projectId: string, key: string): Promise<GitConfigResponse> {
    return this.request<GitConfigResponse>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/config?key=${encodeURIComponent(key)}`,
    );
  }

  /**
   * `POST /projects/{id}/git/config` `{key, value, scope, confirm?}`. A
   * `global` write needs `confirm: true` (the engine rejects it otherwise).
   */
  gitConfigSet(
    projectId: string,
    key: string,
    value: string,
    scope: GitConfigScope,
    confirm = false,
  ): Promise<{ ok: boolean }> {
    const body: Record<string, unknown> = { key, value, scope };
    if (scope === 'global' && confirm) {
      body['confirm'] = true;
    }
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/config`,
      body,
    );
  }

  /**
   * `POST /git/clone` `{source, dest, branch?}` - clones into `dest` and
   * registers it as a project. Not project-scoped: the new project does not
   * exist yet when the call is made.
   */
  gitClone(source: string, dest: string, branch?: string | null): Promise<GitCloneResponse> {
    return this.request<GitCloneResponse>(
      'POST',
      '/git/clone',
      branch ? { source, dest, branch } : { source, dest },
    );
  }

  /** `GET /projects/{id}/git/tools` -> which of git / gh / glab exist on the host. */
  gitTools(projectId: string): Promise<GitToolsResponse> {
    return this.request<GitToolsResponse>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/tools`,
    );
  }

  /** `POST /projects/{id}/git/forge` `{tool, args}` -> the CLI's output. */
  gitForge(
    projectId: string,
    tool: 'gh' | 'glab',
    args: readonly string[],
  ): Promise<GitForgeResponse> {
    return this.request<GitForgeResponse>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/forge`,
      { tool, args },
    );
  }

  /**
   * List the subdirectories of `path`, or the host's roots when `path` is
   * omitted. Directory names only - this endpoint never returns file contents.
   */
  browseDirectory(path?: string | null, showHidden = false): Promise<FsBrowseResponse> {
    const query =
      (path ? `path=${encodeURIComponent(path)}&` : '') +
      `show_hidden=${showHidden ? 'true' : 'false'}`;
    return this.request<FsBrowseResponse>('GET', `/fs/browse?${query}`);
  }

  // ---------------------------------------------------------------------------
  // M6: debug log
  // ---------------------------------------------------------------------------

  debugLog(): Promise<DebugLogResponse> {
    return this.request<DebugLogResponse>('GET', '/debug/log');
  }

  clearDebugLog(): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>('DELETE', '/debug/log');
  }

  // ---------------------------------------------------------------------------
  // F7-5: usage statistics
  // ---------------------------------------------------------------------------

  /** `GET /stats` - aggregates over every persisted session (all projects when `directory` is omitted). */
  stats(query: StatsQuery = {}): Promise<StatsResponse> {
    const params = new URLSearchParams();
    if (query.directory) {
      params.set('directory', query.directory);
    }
    if (query.from !== undefined && query.from !== null) {
      params.set('from', String(query.from));
    }
    if (query.to !== undefined && query.to !== null) {
      params.set('to', String(query.to));
    }
    const qs = params.toString();
    return this.request<StatsResponse>('GET', qs ? `/stats?${qs}` : '/stats');
  }

  // ---------------------------------------------------------------------------
  // M5: terminal (PTY)
  // ---------------------------------------------------------------------------

  createPty(directory: string, cols?: number, rows?: number): Promise<CreatePtyResponse> {
    return this.request<CreatePtyResponse>('POST', '/pty', {
      ...(directory ? { directory } : {}),
      ...(cols ? { cols } : {}),
      ...(rows ? { rows } : {}),
    });
  }

  listPtys(): Promise<PtyInfo[]> {
    return this.request<PtyListResponse>('GET', '/pty').then((d) => d.ptys);
  }

  /** One-time, short-lived connect ticket for a terminal session. */
  async getTicket(ptyId: string): Promise<string> {
    const res = await this.request<PtyTicketResponse>(
      'POST',
      `/pty/${encodeURIComponent(ptyId)}/ticket`,
    );
    return res.ticket;
  }

  /**
   * Absolute WebSocket URL of a terminal connect endpoint, including the
   * one-time `?ticket=`. Browsers cannot set custom headers on a WS upgrade,
   * hence the ticket in the query string.
   */
  async ptyWebSocketUrl(ptyId: string): Promise<string> {
    const conn = this.requireConnection();
    const ticket = await this.getTicket(ptyId);
    const wsBase = conn.baseUrl.replace(/^http/, 'ws');
    return `${wsBase}/pty/${encodeURIComponent(ptyId)}/connect?ticket=${encodeURIComponent(ticket)}`;
  }

  // ---------------------------------------------------------------------------
  // F9-14: background process registry
  // ---------------------------------------------------------------------------

  /** `GET /session/{id}/processes` -> processes of the session and its descendants. */
  sessionProcesses(sessionId: string): Promise<ProcessInfo[]> {
    return this.request<SessionProcessesResponse>(
      'GET',
      `/session/${encodeURIComponent(sessionId)}/processes`,
    ).then((d) => d.processes ?? []);
  }

  /** `GET /processes/{id}/log?tail=<bytes>` -> the (tail of the) log file. */
  processLog(id: string, tail?: number): Promise<ProcessLogResponse> {
    const query = tail !== undefined ? `?tail=${encodeURIComponent(String(tail))}` : '';
    return this.request<ProcessLogResponse>(
      'GET',
      `/processes/${encodeURIComponent(id)}/log${query}`,
    );
  }

  /** `POST /processes/{id}/kill` -> the process row after the kill (whole tree). */
  killProcess(id: string): Promise<ProcessInfo> {
    return this.request<ProcessInfo>('POST', `/processes/${encodeURIComponent(id)}/kill`);
  }

  // ---------------------------------------------------------------------------
  // Batch (OpenRouter Batch API, async bulk jobs)
  // ---------------------------------------------------------------------------

  /** `POST /session/{id}/batch` -> `{ batchID }`. */
  submitBatch(
    sessionId: string,
    body: { directory: string; model: string; items: { messages: unknown[] }[] },
  ): Promise<{ batchID: string }> {
    return this.request<{ batchID: string }>(
      'POST',
      `/session/${encodeURIComponent(sessionId)}/batch`,
      body,
    );
  }

  /** `GET /session/{id}/batches?directory=` -> batches of the session. */
  sessionBatches(sessionId: string, directory: string): Promise<BatchRecord[]> {
    return this.request<{ batches: BatchRecord[] }>(
      'GET',
      `/session/${encodeURIComponent(sessionId)}/batches?directory=${encodeURIComponent(directory)}`,
    ).then((d) => d.batches ?? []);
  }

  /** `GET /batch/{id}?directory=` -> one batch record. */
  getBatch(id: string, directory: string): Promise<BatchRecord> {
    return this.request<BatchRecord>(
      'GET',
      `/batch/${encodeURIComponent(id)}?directory=${encodeURIComponent(directory)}`,
    );
  }

  /** `POST /batch/{id}/cancel?directory=` -> `{ cancelled }`. */
  cancelBatch(id: string, directory: string): Promise<{ cancelled: boolean }> {
    return this.request<{ cancelled: boolean }>(
      'POST',
      `/batch/${encodeURIComponent(id)}/cancel?directory=${encodeURIComponent(directory)}`,
    );
  }

  // ---------------------------------------------------------------------------
  // Xdebug (DBGp) - see engine routes/xdebug.rs
  // ---------------------------------------------------------------------------

  private xdebugPath(path: string, directory: string, extra = ''): string {
    return `/xdebug${path}?directory=${encodeURIComponent(directory)}${extra}`;
  }

  /** `GET /xdebug/status` -> listener, tunnels, sessions and breakpoints. */
  xdebugStatus(directory: string): Promise<XdebugStatus> {
    return this.request<XdebugStatus>('GET', this.xdebugPath('/status', directory));
  }

  /** `POST /xdebug/listen` `{ enabled }` -> status after the change. */
  xdebugListen(directory: string, enabled: boolean): Promise<XdebugStatus> {
    return this.request<XdebugStatus>('POST', this.xdebugPath('/listen', directory), { enabled });
  }

  /** `POST /xdebug/run` -> start a debugged request (`url`) or CLI `command` in the background. */
  xdebugRun(
    directory: string,
    spec: { url?: string; command?: string; method?: string; body?: string },
  ): Promise<XdebugRun> {
    return this.request<XdebugRun>('POST', this.xdebugPath('/run', directory), spec);
  }

  xdebugBreakpoints(directory: string): Promise<XdebugBreakpoint[]> {
    return this.request<XdebugBreakpoint[]>('GET', this.xdebugPath('/breakpoints', directory));
  }

  xdebugAddBreakpoint(
    directory: string,
    file: string,
    line: number,
    condition?: string,
  ): Promise<XdebugBreakpoint> {
    return this.request<XdebugBreakpoint>('POST', this.xdebugPath('/breakpoints', directory), {
      file,
      line,
      condition: condition || undefined,
    });
  }

  /** `POST /xdebug/breakpoints/toggle` -> the new breakpoint, or `null` when removed. */
  xdebugToggleBreakpoint(
    directory: string,
    file: string,
    line: number,
  ): Promise<{ breakpoint: XdebugBreakpoint | null }> {
    return this.request<{ breakpoint: XdebugBreakpoint | null }>(
      'POST',
      this.xdebugPath('/breakpoints/toggle', directory),
      { file, line },
    );
  }

  xdebugUpdateBreakpoint(
    directory: string,
    id: string,
    patch: { enabled?: boolean; condition?: string },
  ): Promise<XdebugBreakpoint> {
    return this.request<XdebugBreakpoint>(
      'PATCH',
      this.xdebugPath(`/breakpoints/${encodeURIComponent(id)}`, directory),
      patch,
    );
  }

  xdebugRemoveBreakpoint(directory: string, id: string): Promise<{ removed: boolean }> {
    return this.request<{ removed: boolean }>(
      'DELETE',
      this.xdebugPath(`/breakpoints/${encodeURIComponent(id)}`, directory),
    );
  }

  xdebugClearBreakpoints(directory: string): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>('DELETE', this.xdebugPath('/breakpoints', directory));
  }

  /** `POST /xdebug/sessions/clear` -> forget ended sessions. */
  xdebugClearSessions(directory: string): Promise<XdebugStatus> {
    return this.request<XdebugStatus>('POST', this.xdebugPath('/sessions/clear', directory));
  }

  xdebugStack(directory: string, session: string): Promise<XdebugFrame[]> {
    return this.request<XdebugFrame[]>(
      'GET',
      this.xdebugPath(`/session/${encodeURIComponent(session)}/stack`, directory),
    );
  }

  xdebugContexts(directory: string, session: string, depth: number): Promise<XdebugContextName[]> {
    return this.request<XdebugContextName[]>(
      'GET',
      this.xdebugPath(`/session/${encodeURIComponent(session)}/contexts`, directory, `&depth=${depth}`),
    );
  }

  xdebugVariables(
    directory: string,
    session: string,
    depth: number,
    context: number,
  ): Promise<XdebugProperty[]> {
    return this.request<XdebugProperty[]>(
      'GET',
      this.xdebugPath(
        `/session/${encodeURIComponent(session)}/variables`,
        directory,
        `&depth=${depth}&context=${context}`,
      ),
    );
  }

  /** `GET .../property?name=` -> one property with its children (one page). */
  xdebugProperty(
    directory: string,
    session: string,
    name: string,
    depth: number,
    context: number,
    page = 0,
  ): Promise<XdebugProperty> {
    return this.request<XdebugProperty>(
      'GET',
      this.xdebugPath(
        `/session/${encodeURIComponent(session)}/property`,
        directory,
        `&name=${encodeURIComponent(name)}&depth=${depth}&context=${context}&page=${page}`,
      ),
    );
  }

  xdebugEval(directory: string, session: string, expression: string): Promise<XdebugEvalResponse> {
    return this.request<XdebugEvalResponse>(
      'POST',
      this.xdebugPath(`/session/${encodeURIComponent(session)}/eval`, directory),
      { expression },
    );
  }

  /** Resume / step / stop / detach a session. */
  xdebugAction(
    directory: string,
    session: string,
    action: XdebugAction,
  ): Promise<{ ok: boolean; session: XdebugSessionInfo }> {
    return this.request<{ ok: boolean; session: XdebugSessionInfo }>(
      'POST',
      this.xdebugPath(`/session/${encodeURIComponent(session)}/${action}`, directory),
    );
  }

  // ---------------------------------------------------------------------------
  // PR1 host: session sharing
  // ---------------------------------------------------------------------------

  /**
   * `POST /session/{id}/share` -> create an invite for that session.
   * `ttlMinutes` 0/absent = no expiry; `requireApproval` makes every guest
   * join wait for the host's decision.
   */
  createShare(
    directory: string,
    session: string,
    opts?: CreateShareBody,
  ): Promise<ShareInvite> {
    const query = directory ? `?directory=${encodeURIComponent(directory)}` : '';
    return this.request<unknown>(
      'POST',
      `/session/${encodeURIComponent(session)}/share${query}`,
      opts ?? {},
    ).then((reply) => {
      const parsed = parseShareInvite(reply);
      if (parsed) {
        return parsed;
      }
      // Some engines wrap the invite in `{ invite: {...} }`.
      const wrapped = parseShareInvite((reply as Record<string, unknown> | null)?.['invite']);
      if (wrapped) {
        return wrapped;
      }
      throw new Error('engine returned no invite');
    });
  }

  /**
   * `GET /session/{id}/share` -> invites, guests and tunnel state of the
   * session. Tolerates snake_case and a wrapped `{ share: {...} }` reply.
   */
  async listShare(directory: string, session: string): Promise<ShareStatusResponse> {
    const query = directory ? `?directory=${encodeURIComponent(directory)}` : '';
    const reply = await this.request<unknown>(
      'GET',
      `/session/${encodeURIComponent(session)}/share${query}`,
    );
    return normalizeShareStatus(reply);
  }

  /** `DELETE /share/{invite}` -> revoke one invite. */
  revokeInvite(directory: string, invite: string): Promise<void> {
    return this.request<void>('DELETE', this.sharePath(`/share/${encodeURIComponent(invite)}`, directory));
  }

  /** `GET /share/{invite}/qr.svg` -> an authenticated URL for the QR `<img>`. */
  shareQrUrl(directory: string, invite: string): string {
    return this.authenticatedUrl(this.sharePath(`/share/${encodeURIComponent(invite)}/qr.svg`, directory));
  }

  /** `POST /share/join/{request}/decide` -> approve or reject a join request. */
  decideJoin(
    directory: string,
    requestID: string,
    decision: 'approve' | 'reject',
    role?: string,
  ): Promise<void> {
    return this.request<void>(
      'POST',
      this.sharePath(`/share/join/${encodeURIComponent(requestID)}/decide`, directory),
      { decision, ...(role ? { role } : {}) },
    );
  }

  /** `DELETE /share/guest/{id}` -> kick a guest off the shared session. */
  kickGuest(directory: string, guest: string): Promise<void> {
    return this.request<void>('DELETE', this.sharePath(`/share/guest/${encodeURIComponent(guest)}`, directory));
  }

  /** `PATCH /share/guest/{id}` with `{ role }` -> change a guest's role. */
  updateGuestRole(
    directory: string,
    guest: string,
    role: string,
  ): Promise<ShareGuest | null> {
    return this.request<unknown>(
      'PATCH',
      this.sharePath(`/share/guest/${encodeURIComponent(guest)}`, directory),
      { role },
    ).then((reply) => parseShareGuest(reply));
  }

  /**
   * `GET /share/probe` -> is sharing usable here (config on + tunnel binary)
   * and which public URL the host would hand out.
   */
  async probeShare(directory: string): Promise<ShareProbeResponse> {
    const reply = await this.request<unknown>(
      'GET',
      this.sharePath('/share/probe', directory),
    );
    const obj = (reply && typeof reply === 'object' ? reply : {}) as Record<string, unknown>;
    const tunnel = (obj['tunnel'] && typeof obj['tunnel'] === 'object' ? obj['tunnel'] : {}) as Record<string, unknown>;
    return {
      enabled: obj['enabled'] === true,
      tunnelState: parseTunnelState(obj['tunnelState'] ?? obj['tunnel_state'] ?? obj['state'] ?? tunnel['state']),
      publicUrl:
        typeof obj['publicUrl'] === 'string'
          ? obj['publicUrl']
          : typeof obj['public_url'] === 'string'
            ? obj['public_url']
            : typeof obj['url'] === 'string'
              ? obj['url']
              : undefined,
      tunnelMessage:
        typeof obj['tunnelMessage'] === 'string'
          ? obj['tunnelMessage']
          : typeof obj['message'] === 'string'
            ? obj['message']
            : typeof obj['error'] === 'string'
              ? obj['error']
              : undefined,
      tokenSource:
        obj['tokenSource'] === 'config' || obj['tokenSource'] === 'env'
          ? obj['tokenSource']
          : null,
    };
  }

  // --- guest side: sessions joined on another Bebok (`/share/remote/*`) ---

  /** `POST /share/remote/join` -> redeem a join link (`.../j/<id>#<token>`). */
  joinRemoteShare(link: string, nick: string): Promise<RemoteShare> {
    return this.request<RemoteShare>('POST', '/share/remote/join', { link, nick });
  }

  /** `GET /share/remote` -> sessions joined as a guest (engine memory only). */
  async listRemoteShares(): Promise<RemoteShare[]> {
    const reply = await this.request<{ sessions?: RemoteShare[] }>('GET', '/share/remote');
    return Array.isArray(reply?.sessions) ? reply.sessions : [];
  }

  /**
   * `GET /share/remote/{id}` -> one joined session; `collab` is refreshed
   * from the host on every call.
   */
  getRemoteShare(id: string): Promise<RemoteShare> {
    return this.request<RemoteShare>('GET', `/share/remote/${encodeURIComponent(id)}`);
  }

  /** `GET /share/remote/{id}/messages` -> the host transcript. */
  async remoteShareMessages(id: string): Promise<RemoteShareMessage[]> {
    const reply = await this.request<{ messages?: RemoteShareMessage[] }>(
      'GET',
      `/share/remote/${encodeURIComponent(id)}/messages`,
    );
    return Array.isArray(reply?.messages) ? reply.messages : [];
  }

  /**
   * `POST /share/remote/{id}/prompt` -> post a prompt into the host session;
   * the reply is produced by the local model and streamed over there.
   */
  promptRemoteShare(id: string, text: string, directory: string, model?: string): Promise<unknown> {
    return this.request<unknown>('POST', `/share/remote/${encodeURIComponent(id)}/prompt`, {
      text,
      directory,
      model: model ?? '',
    });
  }

  /** `DELETE /share/remote/{id}` -> forget a joined session. */
  leaveRemoteShare(id: string): Promise<unknown> {
    return this.request<unknown>('DELETE', `/share/remote/${encodeURIComponent(id)}`);
  }

  /**
   * One collaboration call (locks, chat, presence, conflicts) on the host
   * routes or, for a joined session, through the engine's
   * `/share/remote/{id}/collab/*` proxy. `path` is the full engine path; see
   * `core/collab.store.ts` for the mapping. Throws on non-2xx (404 = off).
   */
  collabRequest<T>(method: string, path: string, body?: unknown): Promise<T> {
    return this.request<T>(method, path, body);
  }

  /** Absolute URL of the proxied host SSE stream (read with `authFetch`). */
  remoteShareEventUrl(id: string): string {
    return `${this.requireConnection().baseUrl}/share/remote/${encodeURIComponent(id)}/event`;
  }

  /** Add `?directory=` to a share route (the engine resolves the instance by it). */
  private sharePath(path: string, directory: string): string {
    if (!directory) {
      return path;
    }
    const sep = path.includes('?') ? '&' : '?';
    return `${path}${sep}directory=${encodeURIComponent(directory)}`;
  }

  /** Append the capability token to an engine URL the browser loads directly. */
  private authenticatedUrl(path: string): string {
    const conn = this.connection();
    if (!conn) {
      return path;
    }
    const token = getEngineToken();
    const sep = path.includes('?') ? '&' : '?';
    return `${conn.baseUrl}${path}${token ? `${sep}token=${encodeURIComponent(token)}` : ''}`;
  }

  // ---------------------------------------------------------------------------
  // helpers
  // ---------------------------------------------------------------------------

  private requireConnection(): EngineConnection {
    const conn = this.connection();
    if (!conn) {
      throw new Error('engine not connected');
    }
    return conn;
  }

  private async request<T>(
    method: string,
    path: string,
    body?: unknown,
    signal?: AbortSignal,
  ): Promise<T> {
    const conn = this.requireConnection();
    const init: RequestInit = signal ? { method, signal } : { method };
    if (body !== undefined) {
      init.body = JSON.stringify(body);
    }
    const res = await authFetch(`${conn.baseUrl}${path}`, init);
    if (!res.ok) {
      let detail = '';
      try {
        detail = (await res.text()).trim();
      } catch {
        /* keep status only */
      }
      throw new Error(`engine ${method} ${path} -> ${res.status}${detail ? `: ${detail}` : ''}`);
    }
    if (res.status === 204) {
      return undefined as T;
    }
    return (await res.json()) as T;
  }

  /**
   * `GET /schedules?directory=` -> list of scheduled tasks (plain array).
   */
  listSchedules(directory: string): Promise<ScheduleTask[]> {
    return this.request<ScheduleTask[]>(
      'GET',
      `/schedules?directory=${encodeURIComponent(directory)}`,
    );
  }

  /**
   * `POST /schedules` with body {directory, ...task} -> create a new schedule.
   */
  createSchedule(task: Partial<ScheduleTask>): Promise<ScheduleTask> {
    return this.request<ScheduleTask>('POST', '/schedules', task);
  }

  /**
   * `PATCH /schedules/{id}` with body {name?, enabled?, prompt?} -> update a schedule.
   */
  patchSchedule(id: string, body: { name?: string; enabled?: boolean; prompt?: string }): Promise<ScheduleTask> {
    return this.request<ScheduleTask>(
      'PATCH',
      `/schedules/${encodeURIComponent(id)}`,
      body,
    );
  }

  /**
   * `POST /schedules/{id}/run` -> run a schedule now.
   */
  runSchedule(id: string): Promise<ScheduleTask> {
    return this.request<ScheduleTask>(
      'POST',
      `/schedules/${encodeURIComponent(id)}/run`,
    );
  }

  /**
   * `DELETE /schedules/{id}` -> delete a schedule.
   */
  deleteSchedule(id: string): Promise<void> {
    return this.request<void>(
      'DELETE',
      `/schedules/${encodeURIComponent(id)}`,
    );
  }
}

/**
 * `GET /tools/list` / `PUT /tools/config` reply -> typed rows. Accepts either
 * a `{ tools: [...] }` wrapper or a bare array, and tolerates snake_case
 * fields from a Rust serializer (`is_read_only`), so a small engine/DTO
 * casing mismatch cannot blank the Tools tab.
 */
function normalizeTools(reply: ToolListResponse | ResolvedTool[] | null | undefined): ResolvedTool[] {
  const raw = Array.isArray(reply) ? reply : (reply?.tools ?? []);
  return raw.map((entry) => {
    const obj = entry as unknown as Record<string, unknown>;
    return {
      name: String(obj['name'] ?? ''),
      enabled: obj['enabled'] !== false,
      description:
        typeof obj['description'] === 'string' ? (obj['description'] as string) : null,
      isReadOnly:
        typeof obj['isReadOnly'] === 'boolean'
          ? (obj['isReadOnly'] as boolean)
          : obj['is_read_only'] === true,
      safety: (obj['safety'] ?? obj['category']) as ResolvedTool['safety'],
      source: typeof obj['source'] === 'string' ? (obj['source'] as string) : undefined,
    };
  });
}

/**
 * Tolerant `ShareStatusResponse` normaliser: accepts `{ invites, guests,
 * tunnel: { state, url } }`, snake_case keys and a `{ share: {...} }` wrapper,
 * so an engine/DTO casing mismatch cannot blank the share dialog.
 */
export function normalizeShareStatus(reply: unknown): ShareStatusResponse {
  const outer = (reply && typeof reply === 'object' ? reply : {}) as Record<string, unknown>;
  const inner =
    outer['share'] && typeof outer['share'] === 'object'
      ? (outer['share'] as Record<string, unknown>)
      : outer;
  const tunnel = (inner['tunnel'] && typeof inner['tunnel'] === 'object'
    ? inner['tunnel']
    : {}) as Record<string, unknown>;
  const invitesRaw = Array.isArray(inner['invites']) ? inner['invites'] : [];
  const guestsRaw = Array.isArray(inner['guests']) ? inner['guests'] : [];
  const publicUrl =
    typeof inner['publicUrl'] === 'string'
      ? inner['publicUrl']
      : typeof inner['public_url'] === 'string'
        ? inner['public_url']
        : typeof tunnel['url'] === 'string'
          ? tunnel['url']
          : undefined;
  const message =
    typeof tunnel['message'] === 'string'
      ? tunnel['message']
      : typeof tunnel['error'] === 'string'
        ? tunnel['error']
        : typeof inner['tunnelMessage'] === 'string'
          ? inner['tunnelMessage']
          : undefined;
  return {
    enabled: inner['enabled'] !== false,
    tunnelState: parseTunnelState(
      inner['tunnelState'] ?? inner['tunnel_state'] ?? tunnel['state'] ?? inner['state'],
    ),
    publicUrl,
    tunnelMessage: message,
    invites: invitesRaw.map(parseShareInvite).filter((i): i is ShareInvite => i !== null),
    guests: guestsRaw.map(parseShareGuest).filter((g): g is ShareGuest => g !== null),
  };
}

/**
 * True when an engine error means "no such route" (404/405) — the signal to
 * use the `PUT /config` fallback for the MCP CRUD endpoints the engine does
 * not expose yet. `request()` embeds the status in the message text.
 */
export function isMissingEndpoint(err: unknown): boolean {
  const msg = err instanceof Error ? err.message : String(err);
  return /-> (404|405)\b/.test(msg);
}
