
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
  LocalModelsResponse,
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

  readonly connection = signal<EngineConnection | null>(null);
  readonly connected = computed(() => this.connection() !== null);
  readonly isTauri = signal(this.transport.platform === 'tauri');
  readonly unauthorized = signal(false);

  readonly isDisconnected = signal(false);

  readonly engineBaseUrl = computed(() => this.connection()?.baseUrl ?? '');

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

  private clientOrigin(): string {
    try {
      const origin = globalThis.location?.origin ?? '';
      return /^https?:\/\//i.test(origin) ? origin : '';
    } catch {
      return '';
    }
  }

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

  get isCapacitor(): boolean {
    return this.transport.isCapacitor;
  }

  async connect(): Promise<EngineConnection> {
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

  reconfigure(conn: EngineConnection): void {
    this.connection.set(this.transport.adoptRemote(conn));
  }

  /**
   * Drop the cached connection so the next `connect()` resolves it again. Used
   * after a dropped stream: the embedded (Capacitor) engine may need relaunching
   * and a changed address is picked up from storage.
   */
  forgetConnection(): void {
    this.connection.set(null);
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

  async ping(): Promise<void> {
    const conn = this.requireConnection();
    await authFetch(`${conn.baseUrl}/session`, { method: 'GET' });
  }

  getVersion(): Promise<{ version: string }> {
    return this.request<{ version: string }>('GET', '/version');
  }

  pickDirectory(title: string): Promise<string | null> {
    return this.transport.pickDirectory(title);
  }

  pickFile(title: string): Promise<string | null> {
    return this.transport.pickFile(title);
  }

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

  getProfile(): ConnectionProfile {
    return this.transport.readProfile();
  }

  saveFixedProfile(baseUrl: string, token?: string | null): void {
    this.transport.saveFixedProfile(baseUrl, token);
  }

  clearProfile(): void {
    this.transport.clearProfile();
  }

  isFixedProfile(): boolean {
    return this.transport.isFixedProfile();
  }

  disconnect(): void {
    this.connection.set(null);
    this.unauthorized.set(false);
    this.isDisconnected.set(true);
  }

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

  continueLast(directory: string): Promise<CreateSessionResult> {
    return this.request<CreateSessionResult>('POST', '/session', {
      directory,
      continueLast: true,
    });
  }

  truncateSession(sessionID: string, keep: number): Promise<CreateSessionResult> {
    return this.request<CreateSessionResult>(
      'POST',
      `/session/${encodeURIComponent(sessionID)}/truncate`,
      { keep },
    );
  }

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

  sessionAgents(id: string): Promise<AgentEntry[]> {
    return this.request<SessionAgentsResponse>('GET', `/session/${id}/agents`).then(
      (d) => d.agents,
    );
  }

  sessionFleet(id: string): Promise<FleetStatus> {
    return this.request<FleetStatus>('GET', `/session/${id}/fleet`);
  }

  reviveFleet(id: string, switchAgent = false): Promise<FleetReviveResult> {
    return this.request<FleetReviveResult>('POST', `/session/${id}/fleet/revive`, {
      switchAgent,
    });
  }

  exportSession(id: string): Promise<ExportResponse> {
    return this.request<ExportResponse>('GET', `/session/${id}/export`);
  }

  previewCompaction(id: string, budget?: number): Promise<CompactPreviewResponse> {
    return this.request<CompactPreviewResponse>('POST', `/session/${id}/compact/preview`, {
      ...(budget ? { budget } : {}),
    });
  }

  compactSession(id: string, budget?: number, cutoff?: number): Promise<CompactResponse> {
    return this.request<CompactResponse>('POST', `/session/${id}/compact`, {
      ...(budget ? { budget } : {}),
      ...(cutoff !== undefined ? { cutoff } : {}),
    });
  }

  sessionChanges(id: string): Promise<ChangeEntry[]> {
    return this.request<ChangesResponse>('GET', `/session/${encodeURIComponent(id)}/changes`).then(
      (d) => d.changes,
    );
  }

  sessionChangeDiff(id: string, path: string, session?: string): Promise<ChangeDiffResponse> {
    const query =
      `path=${encodeURIComponent(path)}` +
      (session ? `&session=${encodeURIComponent(session)}` : '');
    return this.request<ChangeDiffResponse>(
      'GET',
      `/session/${encodeURIComponent(id)}/changes/diff?${query}`,
    );
  }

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

  browserState(id: string): Promise<BrowserState> {
    return this.request<BrowserState>('GET', `/session/${id}/browser`);
  }

  browserFrame(id: string): Promise<BrowserFrame> {
    return this.request<BrowserFrame>('GET', `/session/${id}/browser/frame`);
  }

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

  abortTask(sessionID: string, taskID: string): Promise<AbortTaskResponse> {
    return this.request<AbortTaskResponse>(
      'POST',
      `/session/${encodeURIComponent(sessionID)}/task/${encodeURIComponent(taskID)}/abort`,
    );
  }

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

  async listSshSessions(): Promise<SshSessionInfo[]> {
    const response = await this.request<{ sessions: SshSessionInfo[] }>('GET', '/ssh');
    return response.sessions ?? [];
  }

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

  async closeSshSession(id: string): Promise<void> {
    await this.request<unknown>('POST', `/ssh/${encodeURIComponent(id)}/close`);
  }

  eventUrl(): string {
    const conn = this.requireConnection();
    return `${conn.baseUrl}/event`;
  }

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

  listPlugins(directory: string): Promise<PluginsResponse> {
    return this.request<PluginsResponse>(
      'GET',
      `/plugins?directory=${encodeURIComponent(directory)}`,
    );
  }

  pluginRegistry(): Promise<PluginRegistryResponse> {
    return this.request<PluginRegistryResponse>('GET', '/plugins/registry');
  }

  installPlugin(directory: string, name: string): Promise<PluginResponse> {
    return this.request<PluginResponse>(
      'POST',
      `/plugins/${encodeURIComponent(name)}/install?directory=${encodeURIComponent(directory)}`,
    );
  }

  togglePlugin(directory: string, name: string, enabled: boolean): Promise<PluginResponse> {
    return this.request<PluginResponse>(
      'POST',
      `/plugins/${encodeURIComponent(name)}/toggle?directory=${encodeURIComponent(directory)}`,
      { enabled },
    );
  }

  updatePlugin(directory: string, name: string): Promise<PluginResponse> {
    return this.request<PluginResponse>(
      'POST',
      `/plugins/${encodeURIComponent(name)}/update?directory=${encodeURIComponent(directory)}`,
    );
  }

  getIndexStatus(directory: string): Promise<IndexStatusResponse> {
    return this.request<IndexStatusResponse>(
      'GET',
      `/code-index/status?directory=${encodeURIComponent(directory)}`,
    );
  }

  rebuildIndex(directory: string): Promise<IndexRebuildResponse> {
    return this.request<IndexRebuildResponse>(
      'POST',
      `/code-index/rebuild?directory=${encodeURIComponent(directory)}`,
      {},
    );
  }

  getCodeMap(directory: string): Promise<CodeMapResponse> {
    return this.request<CodeMapResponse>(
      'GET',
      `/code-map?directory=${encodeURIComponent(directory)}`,
    );
  }

  regenerateCodeMap(directory: string): Promise<CodeMapResponse> {
    return this.request<CodeMapResponse>(
      'POST',
      `/code-map/regenerate?directory=${encodeURIComponent(directory)}`,
      {},
    );
  }

  getCodeGraph(directory: string): Promise<CodeGraphResponse> {
    return this.request<CodeGraphResponse>(
      'GET',
      `/code-graph?directory=${encodeURIComponent(directory)}`,
    );
  }

  regenerateCodeGraph(directory: string): Promise<CodeGraphResponse> {
    return this.request<CodeGraphResponse>(
      'POST',
      `/code-graph/regenerate?directory=${encodeURIComponent(directory)}`,
      {},
    );
  }

  /** Machine-global local model list (no directory query). */
  listLocalModels(): Promise<LocalModelsResponse> {
    return this.request<LocalModelsResponse>('GET', '/local-models');
  }

  downloadLocalModel(id: string): Promise<{ ok: boolean; id: string; state: string }> {
    return this.request<{ ok: boolean; id: string; state: string }>(
      'POST',
      `/local-models/${encodeURIComponent(id)}/download`,
      {},
    );
  }

  /** Health-checked: resolves only once llama-server answers (can take ~180 s). */
  startLocalModel(
    id: string,
  ): Promise<{ ok: boolean; id: string; model: string; state: string; port?: number }> {
    return this.request<{ ok: boolean; id: string; model: string; state: string; port?: number }>(
      'POST',
      `/local-models/${encodeURIComponent(id)}/start`,
      {},
    );
  }

  stopLocalModel(id: string): Promise<{ ok: boolean; id: string; stopped: boolean }> {
    return this.request<{ ok: boolean; id: string; stopped: boolean }>(
      'POST',
      `/local-models/${encodeURIComponent(id)}/stop`,
      {},
    );
  }

  deleteLocalModel(id: string): Promise<{ ok: boolean; id: string }> {
    return this.request<{ ok: boolean; id: string }>(
      'DELETE',
      `/local-models/${encodeURIComponent(id)}`,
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

  copyConfig(targetDirectory: string, sourceDirectory: string): Promise<ConfigResponse> {
    const body: ConfigCopyRequest = { source_directory: sourceDirectory };
    return this.request<ConfigResponse>(
      'POST',
      `/config/copy?directory=${encodeURIComponent(targetDirectory)}`,
      body,
    );
  }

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

  checkDocker(directory: string): Promise<DockerStatus> {
    return this.request<{ docker: DockerStatus }>(
      'GET',
      `/docker?directory=${encodeURIComponent(directory)}`,
    ).then((d) => d.docker);
  }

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

  fsFileCreate(directory: string, path: string): Promise<{ path: string; created: boolean }> {
    return this.request<{ path: string; created: boolean }>(
      'POST',
      `/fs/file?directory=${encodeURIComponent(directory)}&path=${encodeURIComponent(path)}`,
    );
  }

  fsDirCreate(directory: string, path: string): Promise<{ path: string; created: boolean }> {
    return this.request<{ path: string; created: boolean }>(
      'POST',
      `/fs/dir?directory=${encodeURIComponent(directory)}&path=${encodeURIComponent(path)}`,
    );
  }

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

  fsDefinition(directory: string, path: string, symbol: string): Promise<FsDefinitionResponse> {
    return this.request<FsDefinitionResponse>(
      'GET',
      `/fs/definition?directory=${encodeURIComponent(directory)}&path=${encodeURIComponent(path)}&symbol=${encodeURIComponent(symbol)}`,
    );
  }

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

  fsComplete(directory: string, body: FsCompleteRequest, signal?: AbortSignal): Promise<FsCompleteResponse> {
    return this.request<FsCompleteResponse>(
      'POST',
      `/fs/complete?directory=${encodeURIComponent(directory)}`,
      body,
      signal,
    );
  }

  fsFiles(directory: string): Promise<FsFilesResponse> {
    return this.request<FsFilesResponse>('GET', `/fs/files?directory=${encodeURIComponent(directory)}`);
  }

  fsSymbols(directory: string, query: string, limit = 200): Promise<FsSymbolsResponse> {
    const p = new URLSearchParams({ directory, q: query, limit: String(limit) });
    return this.request<FsSymbolsResponse>('GET', `/fs/symbols?${p.toString()}`);
  }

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

  fsResolve(directory: string, paths: string[]): Promise<FsResolveResult[]> {
    return this.request<{ results: FsResolveResult[] }>(
      'POST',
      `/fs/resolve?directory=${encodeURIComponent(directory)}`,
      { paths },
    ).then((d) => d.results ?? []);
  }

  fsReveal(directory: string, path = ''): Promise<{ ok: boolean; path: string }> {
    return this.request<{ ok: boolean; path: string }>(
      'POST',
      `/fs/reveal?directory=${encodeURIComponent(directory)}`,
      { path },
    );
  }

  listModels(directory: string, provider: string): Promise<ModelsResponse> {
    return this.request<ModelsResponse>(
      'GET',
      `/models?directory=${encodeURIComponent(directory)}&provider=${encodeURIComponent(provider)}`,
    );
  }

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

  probeCliBackend(id: string): Promise<CliProbeResult> {
    return this.request<CliProbeResult>(
      'POST',
      `/cli/backends/${encodeURIComponent(id)}/probe`,
    );
  }

  deployCliBackend(id: string, directory: string): Promise<CliDeployResult> {
    return this.request<CliDeployResult>(
      'POST',
      `/cli/backends/${encodeURIComponent(id)}/deploy?directory=${encodeURIComponent(directory)}`,
    );
  }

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

  authorizeCopilot(redirectUri?: string): Promise<CopilotAuthorizeStart> {
    return this.request<CopilotAuthorizeStart>('POST', '/providers/copilot/authorize', {
      redirectUri,
    });
  }

  authorizeCopilotDevice(): Promise<CopilotDeviceStart> {
    return this.request<CopilotDeviceStart>('POST', '/providers/copilot/device/start');
  }

  cancelCopilotDevice(loginId: string): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>('POST', '/providers/copilot/device/cancel', {
      loginId,
    });
  }

  pollCopilotLogin(loginId: string): Promise<CopilotLoginPoll> {
    return this.request<CopilotLoginPoll>(
      'GET',
      `/providers/copilot/login/${encodeURIComponent(loginId)}`,
    );
  }

  exchangeCopilot(loginId: string, code: string): Promise<CopilotExchangeResult> {
    return this.request<CopilotExchangeResult>('POST', '/providers/copilot/exchange', {
      loginId,
      code,
    } satisfies CopilotExchangeBody);
  }

  copilotStatus(): Promise<CopilotStatus> {
    return this.request<CopilotStatus>('GET', '/providers/copilot/status');
  }

  logoutCopilot(): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>('POST', '/providers/copilot/logout');
  }

  listProjects(): Promise<ProjectEntry[]> {
    return this.request<ProjectsListResponse>('GET', '/projects').then((d) => d.projects);
  }

  addProject(path: string, name?: string): Promise<ProjectEntry> {
    return this.request<ProjectEntry>('POST', '/projects', {
      path,
      ...(name ? { name } : {}),
    });
  }

  updateProject(id: string, patch: ProjectPatch): Promise<ProjectEntry> {
    return this.request<ProjectEntry>('PATCH', `/projects/${encodeURIComponent(id)}`, patch);
  }

  removeProject(id: string): Promise<{ removed: boolean; id: string }> {
    return this.request<{ removed: boolean; id: string }>(
      'DELETE',
      `/projects/${encodeURIComponent(id)}`,
    );
  }

  openProject(id: string): Promise<ProjectEntry> {
    return this.request<ProjectEntry>('POST', `/projects/${encodeURIComponent(id)}/open`);
  }

  projectGit(id: string): Promise<ProjectGitInfo> {
    return this.request<ProjectGitInfo>('GET', `/projects/${encodeURIComponent(id)}/git`);
  }

  removeWorktree(id: string, path: string): Promise<RemoveWorktreeResponse> {
    return this.request<RemoveWorktreeResponse>(
      'POST',
      `/projects/${encodeURIComponent(id)}/git/worktree/remove`,
      { path },
    );
  }

  gitStatus(projectId: string): Promise<GitStatus> {
    return this.request<GitStatus>('GET', `/projects/${encodeURIComponent(projectId)}/git/status`);
  }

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

  gitBranches(projectId: string): Promise<GitBranchesResponse> {
    return this.request<GitBranchesResponse>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/branches`,
    );
  }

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
      return this.request<GitShow>('GET', base);
    }
  }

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

  async gitFileBlame(projectId: string, path: string, rev?: string): Promise<BlameLine[]> {
    const q = `path=${encodeURIComponent(path)}` + (rev ? `&rev=${encodeURIComponent(rev)}` : '');
    const res = await this.request<FileBlameResponse | { lines?: BlameLine[] } | BlameLine[]>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/file/blame?${q}`,
    );
    if (Array.isArray(res)) return res;
    return res?.lines ?? [];
  }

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

  gitStage(projectId: string, paths: readonly string[]): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/stage`,
      { paths },
    );
  }

  gitUnstage(projectId: string, paths: readonly string[]): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/unstage`,
      { paths },
    );
  }

  gitCommit(projectId: string, message: string, amend = false): Promise<GitCommitResponse> {
    return this.request<GitCommitResponse>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/commit`,
      amend ? { message, amend: true } : { message },
    );
  }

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

  gitStashList(projectId: string): Promise<GitStashListResponse> {
    return this.request<GitStashListResponse>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/stash`,
    );
  }

  gitStashPush(projectId: string, message?: string): Promise<{ ok: boolean }> {
    const body = message ? { message } : {};
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/stash/push`,
      body,
    );
  }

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

  gitCherryPick(projectId: string, rev: string): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/cherry-pick`,
      { rev },
    );
  }

  gitCherryPickAbort(projectId: string): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/cherry-pick/abort`,
      {},
    );
  }

  gitCherryPickContinue(projectId: string): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/cherry-pick/continue`,
      {},
    );
  }

  gitConflicts(projectId: string): Promise<GitConflictsResponse> {
    return this.request<GitConflictsResponse>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/conflicts`,
    );
  }

  gitRemotes(projectId: string): Promise<GitRemotesResponse> {
    return this.request<GitRemotesResponse>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/remotes`,
    );
  }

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

  gitSyncFetch(projectId: string, remote: string): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(
      'POST',
      `/projects/${encodeURIComponent(projectId)}/git/sync/fetch`,
      { remote },
    );
  }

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

  gitConfigGet(projectId: string, key: string): Promise<GitConfigResponse> {
    return this.request<GitConfigResponse>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/config?key=${encodeURIComponent(key)}`,
    );
  }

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

  gitClone(source: string, dest: string, branch?: string | null): Promise<GitCloneResponse> {
    return this.request<GitCloneResponse>(
      'POST',
      '/git/clone',
      branch ? { source, dest, branch } : { source, dest },
    );
  }

  gitTools(projectId: string): Promise<GitToolsResponse> {
    return this.request<GitToolsResponse>(
      'GET',
      `/projects/${encodeURIComponent(projectId)}/git/tools`,
    );
  }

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

  browseDirectory(path?: string | null, showHidden = false): Promise<FsBrowseResponse> {
    const query =
      (path ? `path=${encodeURIComponent(path)}&` : '') +
      `show_hidden=${showHidden ? 'true' : 'false'}`;
    return this.request<FsBrowseResponse>('GET', `/fs/browse?${query}`);
  }

  debugLog(): Promise<DebugLogResponse> {
    return this.request<DebugLogResponse>('GET', '/debug/log');
  }

  clearDebugLog(): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>('DELETE', '/debug/log');
  }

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

  async getTicket(ptyId: string): Promise<string> {
    const res = await this.request<PtyTicketResponse>(
      'POST',
      `/pty/${encodeURIComponent(ptyId)}/ticket`,
    );
    return res.ticket;
  }

  async ptyWebSocketUrl(ptyId: string): Promise<string> {
    const conn = this.requireConnection();
    const ticket = await this.getTicket(ptyId);
    const wsBase = conn.baseUrl.replace(/^http/, 'ws');
    return `${wsBase}/pty/${encodeURIComponent(ptyId)}/connect?ticket=${encodeURIComponent(ticket)}`;
  }

  sessionProcesses(sessionId: string): Promise<ProcessInfo[]> {
    return this.request<SessionProcessesResponse>(
      'GET',
      `/session/${encodeURIComponent(sessionId)}/processes`,
    ).then((d) => d.processes ?? []);
  }

  processLog(id: string, tail?: number): Promise<ProcessLogResponse> {
    const query = tail !== undefined ? `?tail=${encodeURIComponent(String(tail))}` : '';
    return this.request<ProcessLogResponse>(
      'GET',
      `/processes/${encodeURIComponent(id)}/log${query}`,
    );
  }

  killProcess(id: string): Promise<ProcessInfo> {
    return this.request<ProcessInfo>('POST', `/processes/${encodeURIComponent(id)}/kill`);
  }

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

  sessionBatches(sessionId: string, directory: string): Promise<BatchRecord[]> {
    return this.request<{ batches: BatchRecord[] }>(
      'GET',
      `/session/${encodeURIComponent(sessionId)}/batches?directory=${encodeURIComponent(directory)}`,
    ).then((d) => d.batches ?? []);
  }

  getBatch(id: string, directory: string): Promise<BatchRecord> {
    return this.request<BatchRecord>(
      'GET',
      `/batch/${encodeURIComponent(id)}?directory=${encodeURIComponent(directory)}`,
    );
  }

  cancelBatch(id: string, directory: string): Promise<{ cancelled: boolean }> {
    return this.request<{ cancelled: boolean }>(
      'POST',
      `/batch/${encodeURIComponent(id)}/cancel?directory=${encodeURIComponent(directory)}`,
    );
  }

  private xdebugPath(path: string, directory: string, extra = ''): string {
    return `/xdebug${path}?directory=${encodeURIComponent(directory)}${extra}`;
  }

  xdebugStatus(directory: string): Promise<XdebugStatus> {
    return this.request<XdebugStatus>('GET', this.xdebugPath('/status', directory));
  }

  xdebugListen(directory: string, enabled: boolean): Promise<XdebugStatus> {
    return this.request<XdebugStatus>('POST', this.xdebugPath('/listen', directory), { enabled });
  }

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
      const wrapped = parseShareInvite((reply as Record<string, unknown> | null)?.['invite']);
      if (wrapped) {
        return wrapped;
      }
      throw new Error('engine returned no invite');
    });
  }

  async listShare(directory: string, session: string): Promise<ShareStatusResponse> {
    const query = directory ? `?directory=${encodeURIComponent(directory)}` : '';
    const reply = await this.request<unknown>(
      'GET',
      `/session/${encodeURIComponent(session)}/share${query}`,
    );
    return normalizeShareStatus(reply);
  }

  revokeInvite(directory: string, invite: string): Promise<void> {
    return this.request<void>('DELETE', this.sharePath(`/share/${encodeURIComponent(invite)}`, directory));
  }

  shareQrUrl(directory: string, invite: string): string {
    return this.authenticatedUrl(this.sharePath(`/share/${encodeURIComponent(invite)}/qr.svg`, directory));
  }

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

  kickGuest(directory: string, guest: string): Promise<void> {
    return this.request<void>('DELETE', this.sharePath(`/share/guest/${encodeURIComponent(guest)}`, directory));
  }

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

  joinRemoteShare(link: string, nick: string): Promise<RemoteShare> {
    return this.request<RemoteShare>('POST', '/share/remote/join', { link, nick });
  }

  async listRemoteShares(): Promise<RemoteShare[]> {
    const reply = await this.request<{ sessions?: RemoteShare[] }>('GET', '/share/remote');
    return Array.isArray(reply?.sessions) ? reply.sessions : [];
  }

  getRemoteShare(id: string): Promise<RemoteShare> {
    return this.request<RemoteShare>('GET', `/share/remote/${encodeURIComponent(id)}`);
  }

  async remoteShareMessages(id: string): Promise<RemoteShareMessage[]> {
    const reply = await this.request<{ messages?: RemoteShareMessage[] }>(
      'GET',
      `/share/remote/${encodeURIComponent(id)}/messages`,
    );
    return Array.isArray(reply?.messages) ? reply.messages : [];
  }

  promptRemoteShare(id: string, text: string, directory: string, model?: string): Promise<unknown> {
    return this.request<unknown>('POST', `/share/remote/${encodeURIComponent(id)}/prompt`, {
      text,
      directory,
      model: model ?? '',
    });
  }

  leaveRemoteShare(id: string): Promise<unknown> {
    return this.request<unknown>('DELETE', `/share/remote/${encodeURIComponent(id)}`);
  }

  collabRequest<T>(method: string, path: string, body?: unknown): Promise<T> {
    return this.request<T>(method, path, body);
  }

  remoteShareEventUrl(id: string): string {
    return `${this.requireConnection().baseUrl}/share/remote/${encodeURIComponent(id)}/event`;
  }

  private sharePath(path: string, directory: string): string {
    if (!directory) {
      return path;
    }
    const sep = path.includes('?') ? '&' : '?';
    return `${path}${sep}directory=${encodeURIComponent(directory)}`;
  }

  private authenticatedUrl(path: string): string {
    const conn = this.connection();
    if (!conn) {
      return path;
    }
    const token = getEngineToken();
    const sep = path.includes('?') ? '&' : '?';
    return `${conn.baseUrl}${path}${token ? `${sep}token=${encodeURIComponent(token)}` : ''}`;
  }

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
      }
      throw new Error(`engine ${method} ${path} -> ${res.status}${detail ? `: ${detail}` : ''}`);
    }
    if (res.status === 204) {
      return undefined as T;
    }
    return (await res.json()) as T;
  }

  listSchedules(directory: string): Promise<ScheduleTask[]> {
    return this.request<ScheduleTask[]>(
      'GET',
      `/schedules?directory=${encodeURIComponent(directory)}`,
    );
  }

  createSchedule(task: Partial<ScheduleTask>): Promise<ScheduleTask> {
    return this.request<ScheduleTask>('POST', '/schedules', task);
  }

  patchSchedule(id: string, body: { name?: string; enabled?: boolean; prompt?: string }): Promise<ScheduleTask> {
    return this.request<ScheduleTask>(
      'PATCH',
      `/schedules/${encodeURIComponent(id)}`,
      body,
    );
  }

  runSchedule(id: string): Promise<ScheduleTask> {
    return this.request<ScheduleTask>(
      'POST',
      `/schedules/${encodeURIComponent(id)}/run`,
    );
  }

  deleteSchedule(id: string): Promise<void> {
    return this.request<void>(
      'DELETE',
      `/schedules/${encodeURIComponent(id)}`,
    );
  }
}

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

/** Tolerant `ShareStatusResponse` normaliser: accepts `{ invites, guests, */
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

/** True when an engine error means "no such route" (404/405) — the signal to */
export function isMissingEndpoint(err: unknown): boolean {
  const msg = err instanceof Error ? err.message : String(err);
  return /-> (404|405)\b/.test(msg);
}
