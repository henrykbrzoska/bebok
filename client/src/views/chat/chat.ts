import {
  Component,
  OnDestroy,
  OnInit,
  computed,
  effect,
  inject,
  signal,
  viewChild,
} from '@angular/core';
import { CdkScrollable } from '@angular/cdk/scrolling';
import { FormsModule } from '@angular/forms';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import type { ElementRef } from '@angular/core';
import { Subscription } from 'rxjs';

import { EngineClient } from '../../core/engine-client.service';
import type { CompactPreviewResponse } from '../../core/engine.dtos';
import { selectableModels } from '../../core/model-list';
import { isCapacitorShell } from '../../core/transport.strategy';
import {
  ActiveTask,
  AgentInfo,
  EngineEvent,
  Message,
  PromptBody,
  PromptImage,
  PromptFile,
  SessionMeta,
  isAskUserPart,
} from '../../core/engine.dtos';
import { EventsStore } from '../../core/events.store';
import { OpenSessionsStore } from '../../core/open-sessions.store';
import { SessionActivityStore } from '../../core/session-activity.store';
import { TaskProgressStore } from '../../core/task-progress.store';
import { ToolSafetyStore } from '../../core/tool-safety.store';
import { I18nService } from '../../i18n/i18n.service';
import {
  COMPACT_REQUESTED_EVENT,
  CompactConfirmDialog,
  type CompactConfirmMode,
} from '../../ui/compact-confirm-dialog/compact-confirm-dialog';
import { ModelSelect } from '../../ui/model-select/model-select';
import { PermissionPopup } from '../../ui/permission-popup/permission-popup';
import { QuestionDialog } from '../../ui/question-dialog/question-dialog';
import { ShareDialog } from '../../ui/share-dialog/share-dialog';
import { ShareJoinPopup } from '../../ui/share-join-popup/share-join-popup';
import { SshPromptPopup } from '../../ui/ssh-prompt/ssh-prompt';
import { TaskProgressLine } from '../../ui/task-progress-line/task-progress-line';
import { ToastHost } from '../../ui/toast/toast-host';
import { ToastStore } from '../../ui/toast/toast.store';
import { ShellStore } from '../../ui/shell/shell.store';
import { ChatSessionStore } from './chat-session.store';
import { resolveEffectiveModel } from './effective-model';
import { MessageRowComponent } from './parts/message-row';
import { ToolRunRowComponent } from './parts/tool-run-row';
import { playWhipCrack, whipPrompts } from './whip';

const REFRESH_DEBOUNCE_MS = 300;
/** F6-2: how many of the newest messages the transcript renders initially, and */
export const MESSAGE_WINDOW = 60;
const DRAFT_KEY = 'bebok.sessionDrafts';
const MAX_IMAGES = 5;
const MAX_IMAGE_BYTES = 5 * 1024 * 1024;
const MAX_FILES = 10;
const MAX_FILE_BYTES = 20 * 1024 * 1024;
const TEXT_FILE_TYPES = new Set([
  'application/json', 'application/xml', 'application/javascript',
  'application/x-yaml', 'application/yaml', 'application/x-sh',
]);
const TEXT_FILE_EXTENSIONS = /\.(txt|md|markdown|json|jsonc|csv|tsv|log|ya?ml|toml|xml|html?|css|scss|js|jsx|ts|tsx|py|rs|go|java|c|cc|cpp|h|hpp|cs|sh|bash|zsh|ps1|sql|ini|conf|env|gitignore)$/i;
const DOCUMENT_MEDIA_TYPES: Readonly<Record<string, string>> = {
  pdf: 'application/pdf',
  docx: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
  xlsx: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
  pptx: 'application/vnd.openxmlformats-officedocument.presentationml.presentation',
  odt: 'application/vnd.oasis.opendocument.text',
  rtf: 'application/rtf',
  epub: 'application/epub+zip',
};

function documentMediaType(name: string): string | null {
  const dot = name.lastIndexOf('.');
  if (dot < 0) {
    return null;
  }
  return DOCUMENT_MEDIA_TYPES[name.slice(dot + 1).toLowerCase()] ?? null;
}
const ACCEPTED_IMAGE_TYPES = new Set([
  'image/png',
  'image/jpeg',
  'image/webp',
  'image/gif',
]);
const IMAGE_MAX_EDGE = 2048;
const IMAGE_DOWNSCALE_THRESHOLD = 1 * 1024 * 1024;
const IMAGE_TARGET_BYTES = 2 * 1024 * 1024;
const COMPOSER_MAX_HEIGHT = 200;
let pendingSeq = 0;
let attachmentSeq = 0;

type CompactDecision =
  | { action: 'compact'; cutoff?: number }
  | { action: 'cancel' }
  | { action: 'send-without' };

interface SpeechRecognitionResultLike {
  readonly length: number;
  [index: number]: { transcript: string };
}
interface SpeechRecognitionEventLike {
  resultIndex: number;
  results: { length: number; [index: number]: SpeechRecognitionResultLike };
}
interface SpeechRecognitionLike {
  lang: string;
  interimResults: boolean;
  continuous: boolean;
  onresult: ((event: SpeechRecognitionEventLike) => void) | null;
  onend: (() => void) | null;
  onerror: (() => void) | null;
  start(): void;
  stop(): void;
}

function speechRecognitionCtor(): (new () => SpeechRecognitionLike) | null {
  const scope = globalThis as unknown as Record<string, unknown>;
  const ctor = scope['SpeechRecognition'] ?? scope['webkitSpeechRecognition'];
  return typeof ctor === 'function' ? (ctor as new () => SpeechRecognitionLike) : null;
}

interface PendingPrompt {
  id: string;
  text: string;
  images?: PromptImage[];
  files?: PromptFile[];
  state: 'sending' | 'sent';
  ts: number;
}

/** One queued prompt: text plus image attachments (raw base64). */
export interface QueuedPrompt {
  text: string;
  images: PromptImage[];
  files: PromptFile[];
  agent: string;
  model?: string;
  fleet?: boolean;
  btw?: boolean;
}

/** Freeze the composer settings together with the message that will use them. */
export function queuePrompt(
  text: string,
  images: PromptImage[],
  agent: string,
  selectedModel: string,
  fleet = false,
  files: PromptFile[] = [],
): QueuedPrompt {
  const model = selectedModel.trim();
  return {
    text,
    images,
    files,
    agent,
    ...(model ? { model } : {}),
    ...(fleet ? { fleet: true } : {}),
  };
}

/** Build the exact engine request from the settings frozen at queue time. */
export function queuedPromptBody(prompt: QueuedPrompt): PromptBody {
  return {
    message: prompt.text,
    agent: prompt.agent,
    ...(prompt.model ? { model: prompt.model } : {}),
    ...(prompt.images.length ? { images: prompt.images } : {}),
    ...(prompt.files.length ? { files: prompt.files } : {}),
    ...(prompt.fleet ? { fleet: true } : {}),
  };
}

/** An image staged in the composer (dataUrl for preview, base64 for sending). */
export interface StagedAttachment {
  id: string;
  media_type: string;
  dataUrl: string;
  base64: string;
  name: string;
  size: number;
  fileBase64?: string;
}

function loadDrafts(): Record<string, string> {
  try {
    const raw = localStorage.getItem(DRAFT_KEY);
    const parsed: unknown = raw ? JSON.parse(raw) : {};
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, string>) : {};
  } catch {
    return {};
  }
}

function persistDrafts(drafts: Record<string, string>): void {
  try {
    localStorage.setItem(DRAFT_KEY, JSON.stringify(drafts));
  } catch {
  }
}

@Component({
  selector: 'app-chat',
  imports: [
    CdkScrollable,
    FormsModule,
    RouterLink,
    ModelSelect,
    CompactConfirmDialog,
    PermissionPopup,
    QuestionDialog,
    SshPromptPopup,
    ShareDialog,
    ShareJoinPopup,
    MessageRowComponent,
    ToolRunRowComponent,
    TaskProgressLine,
    ToastHost,
  ],
  templateUrl: './chat.html',
  styleUrl: './chat.css',
  host: { '(document:keydown.escape)': 'onEscapeKey()' },
})
export class ChatView implements OnInit, OnDestroy {
  private readonly engine = inject(EngineClient);
  private readonly toolSafety = inject(ToolSafetyStore);
  readonly liveTasks = inject(TaskProgressStore);
  private readonly events = inject(EventsStore);
  private readonly route = inject(ActivatedRoute);
  private readonly router = inject(Router);
  private readonly i18n = inject(I18nService);
  private readonly tabs = inject(OpenSessionsStore);
  private readonly activity = inject(SessionActivityStore);
  private readonly toasts = inject(ToastStore);
  private readonly shell = inject(ShellStore);
  private readonly sessionStore = inject(ChatSessionStore);

  readonly t = this.i18n.t.bind(this.i18n);

  readonly sessionID = signal<string>('');

  readonly shareOpen = signal(false);

  readonly meta = signal<SessionMeta | null>(null);
  private readonly directory = signal<string | null>(null);
  readonly workingDirectory = computed(() => this.directory() ?? '');
  readonly messages = signal<Message[]>([]);
  readonly loading = signal(true);
  /** Capacitor (mobile) shell: compact toolbar, camera button, Stop in the composer. */
  readonly mobile = isCapacitorShell();
  /**
   * Narrow viewport (≤700px): one-line toolbar (agent + model + options
   * button) with the remaining controls in a bottom sheet. A reactive
   * `matchMedia` instead of a one-shot `isCapacitorShell()` read, because the
   * narrow layout must also apply to a phone-sized browser window / DevTools
   * (360–430px) and follow rotation; the Capacitor webview is narrow too, so
   * both are covered. The `mobile` flag keeps driving Capacitor-only
   * affordances (camera button, Stop-in-composer) unchanged.
   */
  private readonly narrowQuery =
    typeof window !== 'undefined' && typeof window.matchMedia === 'function'
      ? window.matchMedia('(max-width: 700px)')
      : null;
  readonly narrow = signal(this.narrowQuery?.matches ?? false);
  private readonly onNarrowViewport = (event: MediaQueryListEvent): void => {
    this.narrow.set(event.matches);
    if (!event.matches) {
      this.optionsOpen.set(false);
    }
  };

  /** Mobile "Session options" bottom sheet (thinking, context, Compact, Share, Abort). */
  readonly optionsOpen = signal(false);
  readonly error = signal<string | null>(null);
  readonly running = signal(false);
  readonly sending = signal(false);
  readonly aborting = signal(false);
  readonly forceSending = signal(false);
  readonly whipping = signal(false);
  private readonly injecting = signal(0);
  readonly draft = signal('');
  readonly follow = signal(true);

  readonly agents = signal<AgentInfo[]>([]);
  readonly selectedAgent = signal('code');
  readonly availableModels = signal<string[]>([]);
  readonly selectedModel = signal('');
  readonly configDefaultModel = signal<string | null>(null);
  readonly effectiveModel = computed(() =>
    resolveEffectiveModel(
      this.selectedModel(),
      this.meta(),
      this.agents(),
      this.configDefaultModel(),
    ),
  );

  readonly thinking = signal('off');

  readonly runAsFleet = signal(false);
  readonly fleetAvailable = signal(false);

  readonly filterModel = this.sessionStore.filterModel;

  readonly contextLabel = this.sessionStore.contextLabel;
  readonly contextLevel = this.sessionStore.contextLevel;
  readonly contextFill = computed(() =>
    Math.min(100, Math.max(0, this.sessionStore.contextPercent() ?? 0)),
  );

  readonly compacting = signal(false);
  readonly compactPrompting = signal(false);
  readonly canCompact = computed(
    () =>
      this.sessionStore.canCompact() &&
      !this.running() &&
      !this.sending() &&
      !this.loading() &&
      !this.compacting() &&
      !this.compactPrompting(),
  );
  private readonly autoCompacted = new Set<string>();

  readonly compactConfirm = viewChild(CompactConfirmDialog);

  readonly queue = signal<QueuedPrompt[]>([]);

  readonly attachments = signal<StagedAttachment[]>([]);
  readonly attachError = signal<string | null>(null);
  readonly attachCount = computed(() => this.attachments().length);

  readonly pending = signal<PendingPrompt[]>([]);

  readonly activeTasks = signal<ActiveTask[]>([]);

  readonly taskLinks = signal<Map<string, string>>(new Map());

  resolveTaskLink(nameOrId: string): string | null {
    return this.taskLinks().get(nameOrId) ?? null;
  }

  readonly filteredMessages = computed<Message[]>(() => {
    const filter = this.filterModel();
    if (!filter) {
      return this.messages();
    }
    return this.messages().filter((m) => m.meta?.model === filter);
  });

  readonly visibleCount = signal(MESSAGE_WINDOW);

  readonly windowedMessages = computed<Message[]>(() =>
    windowMessages(this.filteredMessages(), this.visibleCount()),
  );

  readonly hiddenCount = computed(() =>
    Math.max(0, this.filteredMessages().length - this.visibleCount()),
  );

  readonly transcriptRows = computed<TranscriptRow[]>(() =>
    groupMessageRuns(this.windowedMessages()),
  );

  readonly showJump = computed<boolean>(() => {
    if (this.follow()) {
      return false;
    }
    return this.filteredMessages().some((m) => m.role === 'user');
  });

  readonly scrollArea = viewChild<ElementRef<HTMLElement>>('scroll');
  private readonly scrollable = viewChild(CdkScrollable);
  readonly permission = viewChild(PermissionPopup);

  readonly permissionBlocked = computed(
    () => (this.permission()?.asks().length ?? 0) > 0,
  );

  readonly question = viewChild(QuestionDialog);

  readonly questionBlocked = computed(() => this.question()?.blocking() ?? false);

  private readonly drafts: Record<string, string> = loadDrafts();
  private readonly queuedBySession = new Map<string, QueuedPrompt[]>();
  private readonly pendingBySession = new Map<string, PendingPrompt[]>();
  private readonly retryAttachmentsBySession = new Map<string, StagedAttachment[]>();
  private readonly runningBySession = new Map<string, boolean>();
  private readonly unsubscribeEvents: () => void;
  private refreshTimer: number | undefined;
  private lastReconnectVersion = 0;
  private routeSub: Subscription | null = null;
  private tauriDropUnlisten: (() => void) | null = null;
  private loadSeq = 0;

  constructor() {
    this.unsubscribeEvents = this.events.onEvent((ev) => this.handleEvent(ev));
    this.narrowQuery?.addEventListener('change', this.onNarrowViewport);
    // The command palette asks for a compaction of the open session (it has no
    // access to this view's confirmation dialog, so it dispatches an event).
    window.addEventListener(COMPACT_REQUESTED_EVENT, this.onCompactRequested);

    effect(() => this.sessionStore.meta.set(this.meta()));
    effect(() => this.sessionStore.messages.set(this.messages()));
    effect(() => this.sessionStore.running.set(this.running()));
    effect(() => this.sessionStore.awaitingAnswer.set(this.questionBlocked()));

    effect(() => {
      const version = this.events.reconnectVersion();
      if (version !== this.lastReconnectVersion) {
        this.lastReconnectVersion = version;
        void this.refreshFull();
      }
    });

    effect(() => {
      this.messages();
      this.windowedMessages();
      this.running();
      this.loading();
      const el = this.scrollArea();
      if (!el || !this.follow()) {
        return;
      }
      requestAnimationFrame(() => {
        const container = el.nativeElement;
        container.scrollTop = container.scrollHeight;
      });
    });

    effect(() => {
      const running = this.running();
      if (this.loading()) {
        return;
      }
      if (!running && this.queue().length > 0 && !this.aborting() && !this.forceSending()) {
        void this.drainQueue();
      }
    });

    effect(() => {
      const id = this.sessionID();
      if (!id) {
        return;
      }
      this.runningBySession.set(id, this.running());
    });

    effect(() => {
      const id = this.sessionID();
      if (!id) {
        return;
      }
      this.queuedBySession.set(id, this.queue());
    });
    effect(() => {
      const id = this.sessionID();
      if (!id) {
        return;
      }
      this.pendingBySession.set(id, this.pending());
    });
  }

  async ngOnInit(): Promise<void> {
    if (!this.engine.connected()) {
      try {
        await this.engine.connect();
      } catch (err) {
        this.error.set(this.describe(err));
        this.loading.set(false);
        return;
      }
    }
    this.events.start();
    this.routeSub = this.route.paramMap.subscribe((params) => {
      void this.switchSession(params.get('sessionID') ?? '');
    });
    void this.listenTauriDrop();
  }

  private async listenTauriDrop(): Promise<void> {
    if (!this.engine.isTauri()) {
      return;
    }
    try {
      const { getCurrentWindow } = await import('@tauri-apps/api/window');
      this.tauriDropUnlisten = await getCurrentWindow().onDragDropEvent((event) => {
        if (event.payload.type !== 'drop' || event.payload.paths.length === 0) {
          return;
        }
        if (!this.sessionID()) {
          return;
        }
        void this.addTauriPaths(event.payload.paths);
      });
    } catch {
      this.tauriDropUnlisten = null;
    }
  }

  private async addTauriPaths(paths: string[]): Promise<void> {
    try {
      const { readFile, stat } = await import('@tauri-apps/plugin-fs');
      const files: File[] = [];
      for (const path of paths) {
        try {
          const info = await stat(path);
          if (info.isDirectory) {
            continue;
          }
          const bytes = await readFile(path);
          const name = path.split(/[/\\]/).pop() ?? path;
          files.push(new File([bytes as unknown as BlobPart], name));
        } catch {
        }
      }
      if (files.length > 0) {
        await this.addFiles(files);
      }
    } catch {
      this.attachError.set(this.t('chat.dropReadFailed'));
    }
  }

  private readonly onCompactRequested = (event: Event): void => {
    const sessionID = (event as CustomEvent<{ sessionID?: string }>).detail?.sessionID;
    if (sessionID && sessionID === this.sessionID()) {
      void this.compactNow();
    }
  };

  ngOnDestroy(): void {
    this.narrowQuery?.removeEventListener('change', this.onNarrowViewport);
    window.removeEventListener(COMPACT_REQUESTED_EVENT, this.onCompactRequested);
    this.compactConfirm()?.close();
    this.sessionStore.clear();
    this.unsubscribeEvents();
    this.routeSub?.unsubscribe();
    this.routeSub = null;
    this.tauriDropUnlisten?.();
    this.tauriDropUnlisten = null;
    if (this.refreshTimer !== undefined) {
      window.clearTimeout(this.refreshTimer);
    }
  }

  private async switchSession(nextID: string): Promise<void> {
    if (!nextID) {
      void this.router.navigate(['/']);
      return;
    }
    if (nextID === this.sessionID() && this.meta() !== null) {
      return;
    }
    const seq = ++this.loadSeq;
    if (this.refreshTimer !== undefined) {
      window.clearTimeout(this.refreshTimer);
      this.refreshTimer = undefined;
    }
    const prevID = this.sessionID();
    if (prevID) {
      this.queuedBySession.set(prevID, this.queue());
      this.pendingBySession.set(prevID, this.pending());
      this.runningBySession.set(prevID, this.running());
    }
    this.sessionID.set(nextID);
    this.meta.set(null);
    this.messages.set([]);
    this.pending.set(this.pendingBySession.get(nextID) ?? []);
    this.queue.set(this.queuedBySession.get(nextID) ?? []);
    this.attachments.set(this.retryAttachmentsBySession.get(nextID) ?? []);
    this.retryAttachmentsBySession.delete(nextID);
    this.attachError.set(null);
    this.activeTasks.set([]);
    this.error.set(null);
    this.running.set(
      this.activity.isRunning(nextID) || this.runningBySession.get(nextID) === true,
    );
    this.sending.set(false);
    this.filterModel.set(null);
    this.follow.set(true);
    this.visibleCount.set(MESSAGE_WINDOW);
    await this.loadAll(nextID, seq);
    if (seq !== this.loadSeq || nextID !== this.sessionID()) {
      return;
    }
    this.running.set(
      this.activity.isRunning(nextID) || this.running(),
    );
    if (!this.running() && this.queue().length > 0) {
      void this.drainQueue();
    }
  }

  private async loadAll(sessionID: string, seq: number): Promise<void> {
    this.loading.set(true);
    this.error.set(null);
    try {
      const [meta, messages] = await Promise.all([
        this.engine.sessionMeta(sessionID),
        this.engine.messages(sessionID),
      ]);
      if (seq !== this.loadSeq || sessionID !== this.sessionID()) {
        return;
      }
      this.meta.set(meta);
      this.messages.set(messages);
      this.running.set(meta.running === true || this.activity.isRunning(sessionID));
      this.directory.set(meta.directory);
      // F7-7: the tool safety map colours historical tool calls' dots.
      void this.toolSafety.ensure(meta.directory);
      this.selectedAgent.set(meta.agent);
      this.selectedModel.set(meta.model ?? '');
      this.setComposerText(this.drafts[sessionID] ?? '');
      requestAnimationFrame(() => {
        if (sessionID === this.sessionID()) {
          this.composerInput()?.nativeElement.focus({ preventScroll: true });
        }
      });
      if (!this.tabs.get(meta.id)) {
        this.tabs.open(meta.id, meta.title ?? null, meta.alias ?? null);
      } else {
        this.tabs.setTitle(meta.id, meta.title ?? null);
        this.tabs.setAlias(meta.id, meta.alias ?? null);
      }
      try {
        const [agents, cfg] = await Promise.all([
          this.engine.listAgents(meta.directory),
          this.engine.getConfig(meta.directory),
        ]);
        if (seq !== this.loadSeq || sessionID !== this.sessionID()) {
          return;
        }
        this.agents.set(agents);
        this.thinking.set(cfg.config.thinking ?? 'off');
        const fleet = cfg.config.fleet;
        const available = !!fleet?.enabled && (fleet?.members?.length ?? 0) > 0;
        const wasAvailable = this.fleetAvailable();
        this.fleetAvailable.set(available);
        if (!available) {
          this.runAsFleet.set(false);
        } else if (!wasAvailable) {
          this.runAsFleet.set(true);
        }
        const defaultModel = (cfg.config.model ?? '').trim();
        this.configDefaultModel.set(
          !defaultModel
            ? null
            : defaultModel.includes('/') || !cfg.config.provider
              ? defaultModel
              : `${cfg.config.provider}/${defaultModel}`,
        );
        const models = selectableModels(cfg.providers);
        this.availableModels.set(models);
      } catch {
      }
    } catch (err) {
      if (seq !== this.loadSeq || sessionID !== this.sessionID()) {
        return;
      }
      const message = this.describe(err);
      if (message.includes('404')) {
        this.tabs.close(sessionID);
        void this.router.navigate(['/']);
        return;
      }
      this.error.set(message);
    } finally {
      if (seq === this.loadSeq && sessionID === this.sessionID()) {
        this.loading.set(false);
      }
    }
  }

  private reconcilePending(): void {
    const texts = new Set(
      this.messages()
        .filter((m) => m.role === 'user')
        .map((m) => this.userText(m)),
    );
    if (texts.size === 0) {
      return;
    }
    this.pending.update((p) =>
      p.filter((x) => {
        if (!texts.has(x.text)) {
          return true;
        }
        if (x.images?.length) {
          return !this.messages().some(
            (m) =>
              m.role === 'user' &&
              this.userText(m) === x.text &&
              m.parts.some((part) => part.type === 'image'),
          );
        }
        return false;
      }),
    );
  }

  private userText(m: Message): string {
    for (const part of m.parts) {
      if (part.type === 'text') {
        return part.text;
      }
    }
    return '';
  }

  private async refreshFull(): Promise<void> {
    if (this.loading()) {
      return;
    }
    const sessionID = this.sessionID();
    if (!sessionID) {
      return;
    }
    try {
      const messages = await this.engine.messages(sessionID);
      if (sessionID !== this.sessionID()) {
        return;
      }
      this.messages.set(messages);
      this.reconcilePending();
    } catch (err) {
      if (sessionID !== this.sessionID()) {
        return;
      }
      this.error.set(this.describe(err));
    }
  }

  private async refreshMeta(): Promise<void> {
    const sessionID = this.sessionID();
    if (!sessionID || this.loading()) {
      return;
    }
    try {
      const meta = await this.engine.sessionMeta(sessionID);
      if (sessionID === this.sessionID()) {
        this.meta.set(meta);
      }
    } catch {
    }
  }

  private scheduleRefresh(): void {
    if (this.refreshTimer !== undefined) {
      return;
    }
    this.refreshTimer = window.setTimeout(() => {
      this.refreshTimer = undefined;
      void this.refreshFull();
    }, REFRESH_DEBOUNCE_MS);
  }

  private handleEvent(event: EngineEvent): void {
    if (event.sessionID !== this.sessionID()) {
      return;
    }
    switch (event.type) {
      case 'message.part.updated': {
        this.applyPartEvent(event);
        break;
      }
      case 'message.updated': {
        this.scheduleRefresh();
        break;
      }
      case 'session.updated': {
        const running = event.properties?.['running'];
        if (typeof running !== 'boolean') {
          break;
        }
        this.running.set(running);
        if (!running) {
          this.aborting.set(false);
          this.forceSending.set(false);
          this.scheduleRefresh();
          void this.refreshMeta();
          this.activeTasks.set([]);
          const err = event.properties?.['error'];
          if (typeof err === 'string' && err) {
            this.error.set(err);
          }
        }
        break;
      }
      case 'task.started': {
        const props = event.properties;
        if (props) {
          const taskID = String(props['taskID'] ?? props['task_id'] ?? '');
          const description = String(props['description'] ?? '');
          const childSessionID = String(props['childSessionID'] ?? props['child_session_id'] ?? '');
          const name = String(props['name'] ?? '');
          const agent = String(props['agent'] ?? '');
          const task: ActiveTask = { taskID, description, childSessionID, name, agent };
          if (taskID) {
            this.activeTasks.update((tasks) => [...tasks, task]);
          }
          if (childSessionID) {
            this.taskLinks.update((m) => {
              const next = new Map(m);
              if (name) {
                next.set(name, childSessionID);
              }
              if (taskID) {
                next.set(taskID, childSessionID);
              }
              return next;
            });
          }
        }
        break;
      }
      case 'task.ended': {
        const props = event.properties;
        if (props) {
          const taskID = String(props['taskID'] ?? '');
          if (taskID) {
            this.activeTasks.update((tasks) => tasks.filter((t) => t.taskID !== taskID));
          }
        }
        break;
      }
      case 'task.aborted': {
        const props = event.properties;
        if (props) {
          const taskID = String(props['taskID'] ?? '');
          if (taskID) {
            this.activeTasks.update((tasks) => tasks.filter((t) => t.taskID !== taskID));
          }
        }
        break;
      }
      default:
        break;
    }
  }

  private applyPartEvent(event: EngineEvent): void {
    const props = event.properties;
    if (!props) {
      return;
    }
    const index = props['messageIndex'];
    const rawMessage = properties_message(props);
    if (typeof index !== 'number' || !rawMessage) {
      return;
    }
    const known = this.messages().length;
    if (index < 0 || index > known || this.loading()) {
      // A gap (or a history still loading): only a re-fetch can fill it.
      this.scheduleRefresh();
      return;
    }
    this.messages.update((list) => {
      const next = [...list];
      next[index] = rawMessage;
      return next;
    });
  }

  onScroll(): void {
    const el = this.scrollArea()?.nativeElement;
    if (!el) {
      return;
    }
    const distance =
      this.scrollable()?.measureScrollOffset('bottom') ??
      el.scrollHeight - el.scrollTop - el.clientHeight;
    this.follow.set(distance < 90);
  }

  loadEarlier(): void {
    if (this.hiddenCount() === 0) {
      return;
    }
    const el = this.scrollArea()?.nativeElement;
    const heightBefore = el?.scrollHeight ?? 0;
    const topBefore = el?.scrollTop ?? 0;
    this.visibleCount.update((count) => count + MESSAGE_WINDOW);
    if (!el) {
      return;
    }
    requestAnimationFrame(() => {
      el.scrollTop = topBefore + (el.scrollHeight - heightBefore);
    });
  }

  scrollToLastUser(): void {
    const msgs = this.windowedMessages();
    for (let i = msgs.length - 1; i >= 0; i--) {
      if (msgs[i].role === 'user') {
        const el = this.scrollArea()?.nativeElement;
        if (!el) {
          return;
        }
        const target = el.querySelector<HTMLElement>(
          '#' + CSS.escape('msg-' + msgs[i].id),
        );
        if (target) {
          target.scrollIntoView({ behavior: 'smooth', block: 'start' });
          this.follow.set(false);
        }
        return;
      }
    }
  }

  async sendPrompt(): Promise<void> {
    let text = this.draft().trim();
    const staged = this.attachments();
    if ((!text && staged.length === 0) || this.loading()) {
      return;
    }
    const btw = text.startsWith('/btw ');
    if (btw) {
      const btwPrompt = text.slice(5).trim();
      if (!btwPrompt) return;
      text = `[BTW — side question about current task, answer concisely without interrupting main work]: ${btwPrompt}`;
    }
    if (this.permissionBlocked() || this.questionBlocked()) {
      return;
    }
    this.setComposerText('');
    const images: PromptImage[] = staged.filter((a) => !a.fileBase64).map((a) => ({
      media_type: a.media_type,
      data: a.base64,
      ...(a.name ? { name: a.name } : {}),
    }));
    const files: PromptFile[] = staged.filter((a) => a.fileBase64).map((a) => ({
      media_type: a.media_type,
      data: a.fileBase64!,
      name: a.name,
    }));
    this.attachments.set([]);
    this.attachError.set(null);
    const fleet = this.fleetAvailable() && this.runAsFleet();
    const queued = {
      ...queuePrompt(text, images, this.selectedAgent(), this.selectedModel(), fleet, files),
      ...(btw ? { btw: true } : {}),
    };
    this.queue.update((q) => [...q, queued]);
    this.pending.update((p) => [
      ...p,
      {
        id: `pending-${++pendingSeq}`,
        text,
        ...(images.length ? { images } : {}),
        ...(files.length ? { files } : {}),
        state: 'sending',
        ts: Date.now(),
      },
    ]);
    if (this.running()) {
      await this.injectPrompt(queued);
      return;
    }
    await this.drainQueue();
  }

  async crackWhip(): Promise<void> {
    const sessionID = this.sessionID();
    if (
      !sessionID ||
      this.whipping() ||
      this.loading() ||
      this.sending() ||
      this.compacting() ||
      this.compactPrompting() ||
      this.aborting() ||
      this.forceSending() ||
      this.permissionBlocked() ||
      this.questionBlocked()
    ) {
      return;
    }
    this.whipping.set(true);
    playWhipCrack();
    try {
      const running = this.running();
      // Send in order: a running turn consumes both at its next step. When the
      // turn ends between calls the second prompt starts one final short turn.
      for (const text of whipPrompts(running)) {
        this.injecting.update((n) => n + 1);
        try {
          const response = await this.engine.prompt(
            sessionID,
            text,
            this.selectedAgent(),
            this.selectedModel(),
          );
          if (!response.sessionID) {
            throw new Error(this.t('chat.whipFailed'));
          }
          if (sessionID === this.sessionID()) {
            if (response.status === 'running') {
              this.running.set(true);
            } else if (response.status === 'batch') {
              this.running.set(false);
            }
            // `injected` joins the existing turn; its state comes from SSE.
          }
        } finally {
          this.injecting.update((n) => Math.max(0, n - 1));
        }
      }
      this.toasts.show(this.t('chat.whipSent'), { kind: 'success' });
    } catch (err) {
      this.error.set(this.describe(err));
    } finally {
      if (sessionID === this.sessionID()) {
        this.whipping.set(false);
      }
    }
  }

  private markPending(text: string, state: PendingPrompt['state']): void {
    this.pending.update((p) => {
      const copy = [...p];
      const match = copy.find((x) => x.text === text && x.state === 'sending');
      if (match) {
        match.state = state;
      }
      return copy;
    });
  }

  private async drainQueue(): Promise<void> {
    if (
      this.running() ||
      this.sending() ||
      this.compacting() ||
      this.compactPrompting() ||
      this.injecting() > 0 ||
      this.queue().length === 0
    ) {
      return;
    }
    const sessionID = this.sessionID();
    if (!sessionID) {
      return;
    }
    if (
      this.sessionStore.needsAutoCompact() &&
      this.sessionStore.canCompact() &&
      !this.autoCompacted.has(sessionID)
    ) {
      this.autoCompacted.add(sessionID);
      const decision = await this.decideCompaction(sessionID, 'suggest');
      if (sessionID !== this.sessionID()) {
        return;
      }
      if (decision.action === 'compact') {
        const forked = await this.compactInto(sessionID, decision.cutoff);
        if (forked) {
          this.queuedBySession.set(forked, this.queue());
          this.pendingBySession.set(forked, this.pending());
          this.queue.set([]);
          this.pending.set([]);
          await this.router.navigate(['/chat', forked]);
          return;
        }
        if (sessionID !== this.sessionID()) {
          return;
        }
      }
    }
    const head = this.queue()[0];
    this.sending.set(true);
    this.error.set(null);
    try {
      const result = await this.engine.prompt(
        sessionID,
        queuedPromptBody(head),
      );
      if (sessionID !== this.sessionID()) {
        return;
      }
      this.markPending(head.text, 'sent');
      this.queue.update((q) => q.slice(1));
      if (result?.status === 'batch') {
        this.running.set(false);
        this.toasts.show(this.t('chat.batch.queued'), { kind: 'success' });
        this.shell.revealRightDrawerPanel('batch');
        return;
      }
      this.running.set(true);
    } catch (err) {
      if (sessionID !== this.sessionID()) {
        return;
      }
      const message = this.describe(err);
      if (message.includes('409')) {
        this.running.set(true);
      } else {
        this.error.set(message);
        this.queue.update((q) => q.slice(1));
      }
    } finally {
      if (sessionID === this.sessionID()) {
        this.sending.set(false);
      }
    }
  }

  private async injectPrompt(item: QueuedPrompt): Promise<boolean> {
    const sessionID = this.sessionID();
    if (!sessionID || item.images.length || item.files?.length) {
      return false;
    }
    this.injecting.update((n) => n + 1);
    try {
      const result = await this.engine.prompt(sessionID, queuedPromptBody(item));
      if (sessionID !== this.sessionID() || result?.status !== 'injected') {
        return false;
      }
      this.markPending(item.text, 'sent');
      this.queue.update((q) => q.filter((x) => x !== item));
      return true;
    } catch {
      return false;
    } finally {
      this.injecting.update((n) => Math.max(0, n - 1));
      if (sessionID === this.sessionID() && !this.running()) {
        void this.drainQueue();
      }
    }
  }

  async forceSend(): Promise<void> {
    if (this.queue().length === 0 || this.forceSending() || this.aborting()) {
      return;
    }
    if (this.running()) {
      for (const item of [...this.queue()]) {
        await this.injectPrompt(item);
      }
      const rest = this.queue();
      if (rest.length === 0 || rest.every((q) => q.btw)) {
        return;
      }
    }
    const sessionID = this.sessionID();
    this.forceSending.set(true);
    this.error.set(null);
    try {
      const result = await this.engine.abort(sessionID);
      if (sessionID !== this.sessionID()) {
        return;
      }
      this.running.set(result.stopped ? false : this.running());
      for (let attempt = 0; result.timedOut && attempt < 12; attempt++) {
        await new Promise((resolve) => setTimeout(resolve, 250));
        if (sessionID !== this.sessionID()) {
          return;
        }
        await this.drainQueue();
        if (!this.running() && !this.sending()) {
          return;
        }
      }
      this.running.set(false);
      await this.drainQueue();
    } catch (err) {
      if (sessionID === this.sessionID()) {
        this.error.set(this.describe(err));
      }
    } finally {
      if (sessionID === this.sessionID()) {
        this.forceSending.set(false);
      }
    }
  }

  removeFromQueue(index: number): void {
    const removed = this.queue()[index];
    this.queue.update((q) => q.filter((_, i) => i !== index));
    if (removed) {
      this.pending.update((p) => {
        const at = p.findIndex(
          (x) => x.text === removed.text && x.state === 'sending',
        );
        if (at < 0) {
          return p;
        }
        return p.filter((_, i) => i !== at);
      });
    }
  }

  clearQueue(): void {
    this.queue.set([]);
    this.pending.update((p) => p.filter((x) => x.state !== 'sending'));
  }

  async rollbackTo(messageID: string): Promise<void> {
    const index = this.messages().findIndex((m) => m.id === messageID);
    if (index < 0 || this.sending() || this.loading()) {
      return;
    }
    const sessionID = this.sessionID();
    const source = this.messages()[index];
    const directory = this.directory();
    if (!source || source.role !== 'user' || !directory) {
      return;
    }
    this.error.set(null);
    try {
      const created = index === 0
        ? await this.engine.createSession(
            directory,
            this.meta()?.agent ?? this.selectedAgent(),
            this.meta()?.model ?? undefined,
          )
        : await this.engine.forkSession(directory, sessionID, index - 1);
      if (sessionID !== this.sessionID()) {
        return;
      }
      const draft = retryDraft(source);
      this.drafts[created.sessionID] = draft.text;
      persistDrafts(this.drafts);
      if (draft.attachments.length > 0) {
        this.retryAttachmentsBySession.set(created.sessionID, draft.attachments);
      }
      await this.router.navigate(['/chat', created.sessionID]);
    } catch (err) {
      if (sessionID !== this.sessionID()) {
        return;
      }
      this.error.set(this.describe(err));
    }
  }

  readonly composerInput = viewChild<ElementRef<HTMLTextAreaElement>>('composerInput');

  saveDraft(text: string): void {
    const sessionID = this.sessionID();
    if (!sessionID) {
      return;
    }
    this.drafts[sessionID] = text;
    persistDrafts(this.drafts);
  }

  onComposerInput(event: Event, el: HTMLTextAreaElement): void {
    const value = (event.target as HTMLTextAreaElement | null)?.value ?? el.value;
    this.draft.set(value);
    this.saveDraft(value);
    this.autoGrow(el);
  }

  private setComposerText(text: string): void {
    this.draft.set(text);
    this.saveDraft(text);
    const el = this.composerInput()?.nativeElement;
    if (el && el.value !== text) {
      el.value = text;
      this.autoGrow(el);
    }
  }

  onThinkingChange(value: string): void {
    this.thinking.set(value);
    const dir = this.directory();
    if (!dir) {
      return;
    }
    void this.engine.putConfig(dir, { thinking: value }).catch(() => {
    });
  }

  onAgentChange(value: string): void {
    this.selectedAgent.set(value);
    this.selectedModel.set('');
  }

  openShare(): void {
    if (!this.sessionID()) {
      return;
    }
    this.shareOpen.set(true);
  }

  /** Mobile "Session options" bottom sheet open/close. */
  openSessionOptions(): void {
    this.optionsOpen.set(true);
  }

  closeSessionOptions(): void {
    this.optionsOpen.set(false);
  }

  /** Escape closes the options sheet (the model picker handles its own). */
  onEscapeKey(): void {
    if (this.optionsOpen()) {
      this.closeSessionOptions();
    }
  }

  closeShare(): void {
    this.shareOpen.set(false);
  }

  async compactNow(): Promise<void> {
    if (!this.canCompact()) {
      return;
    }
    const sessionID = this.sessionID();
    const decision = await this.decideCompaction(sessionID, 'manual');
    if (decision.action !== 'compact' || sessionID !== this.sessionID()) {
      return;
    }
    const forked = await this.compactInto(sessionID, decision.cutoff);
    if (forked && sessionID === this.sessionID()) {
      await this.router.navigate(['/chat', forked]);
    }
  }

  private async decideCompaction(
    sessionID: string,
    mode: CompactConfirmMode,
  ): Promise<CompactDecision> {
    this.compactPrompting.set(true);
    try {
      let preview: CompactPreviewResponse;
      try {
        preview = await this.engine.previewCompaction(sessionID, this.sessionStore.compactBudget());
      } catch {
        if (mode === 'suggest') {
          return { action: 'send-without' };
        }
        return { action: 'compact' };
      }
      const dialog = this.compactConfirm();
      if (!dialog) {
        if (mode === 'suggest') {
          return { action: 'send-without' };
        }
        return { action: 'compact' };
      }
      const outcome = await dialog.open(preview, mode);
      if (outcome === 'compact') {
        return { action: 'compact', cutoff: preview.cutoff };
      }
      return { action: outcome === 'send-without' ? 'send-without' : 'cancel' };
    } finally {
      this.compactPrompting.set(false);
    }
  }

  private async compactInto(sessionID: string, cutoff?: number): Promise<string | null> {
    this.compacting.set(true);
    this.error.set(null);
    try {
      const result = await this.engine.compactSession(
        sessionID,
        this.sessionStore.compactBudget(),
        cutoff,
      );
      return result.sessionID;
    } catch (err) {
      if (sessionID === this.sessionID()) {
        this.error.set(this.describe(err));
      }
      return null;
    } finally {
      this.compacting.set(false);
    }
  }

  async abortTurn(): Promise<void> {
    if (!this.running() || this.aborting() || this.forceSending()) {
      return;
    }
    const sessionID = this.sessionID();
    this.aborting.set(true);
    this.error.set(null);
    try {
      const result = await this.engine.abort(sessionID);
      if (sessionID === this.sessionID()) {
        this.running.set(result.stopped ? false : this.running());
      }
    } catch (err) {
      if (sessionID === this.sessionID()) {
        this.error.set(this.describe(err));
      }
    } finally {
      if (sessionID === this.sessionID()) {
        this.aborting.set(false);
      }
    }
  }

  async abortTask(taskID: string): Promise<void> {
    const sessionID = this.sessionID();
    this.error.set(null);
    try {
      await this.engine.abortTask(sessionID, taskID);
    } catch (err) {
      this.error.set(this.describe(err));
    }
  }

  onComposerKeydown(event: KeyboardEvent): void {
    if (event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault();
      void this.sendPrompt();
    }
  }

  autoGrow(el: HTMLTextAreaElement): void {
    el.style.height = 'auto';
    el.style.height = `${Math.min(el.scrollHeight, COMPOSER_MAX_HEIGHT)}px`;
  }

  readonly micSupported = signal(speechRecognitionCtor() !== null);
  readonly dictating = signal(false);
  private recognition: SpeechRecognitionLike | null = null;

  toggleDictation(): void {
    if (this.dictating()) {
      this.recognition?.stop();
      this.dictating.set(false);
      return;
    }
    const Ctor = speechRecognitionCtor();
    if (!Ctor) {
      return;
    }
    try {
      const recognition = new Ctor();
      recognition.lang = navigator.language || 'en-US';
      recognition.interimResults = false;
      recognition.continuous = false;
      recognition.onresult = (event: SpeechRecognitionEventLike) => {
        let text = '';
        for (let i = event.resultIndex; i < event.results.length; i++) {
          text += event.results[i][0]?.transcript ?? '';
        }
        if (!text) {
          return;
        }
        const next = this.draft() ? `${this.draft()} ${text.trim()}` : text.trim();
        this.setComposerText(next);
      };
      recognition.onend = () => this.dictating.set(false);
      recognition.onerror = () => this.dictating.set(false);
      recognition.start();
      this.recognition = recognition;
      this.dictating.set(true);
    } catch {
      this.micSupported.set(false);
      this.dictating.set(false);
    }
  }

  describe(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
  }

  truncateQueueText(text: string): string {
    return text.length > 60 ? text.slice(0, 60) + '\u2026' : text;
  }

  queuedImageUrl(image: PromptImage): string {
    return `data:${image.media_type};base64,${image.data}`;
  }

  pendingImageUrl(image: PromptImage): string {
    return `data:${image.media_type};base64,${image.data}`;
  }

  onFilesPicked(event: Event): void {
    const input = event.target as HTMLInputElement | null;
    if (input?.files) {
      void this.addFiles([...input.files]);
      input.value = '';
    }
  }

  onComposerDragOver(event: DragEvent): void {
    event.preventDefault();
    if (event.dataTransfer) {
      event.dataTransfer.dropEffect = 'copy';
    }
  }

  onComposerDrop(event: DragEvent): void {
    event.preventDefault();
    event.stopPropagation();
    const dt = event.dataTransfer;
    const files = [...(dt?.files ?? [])];
    if (files.length > 0) {
      void this.addFiles(files);
      return;
    }
    const entries = [...(dt?.items ?? [])]
      .map((item) => (typeof item.webkitGetAsEntry === 'function' ? item.webkitGetAsEntry() : null))
      .filter((e): e is FileSystemEntry => e !== null && e.isFile);
    if (entries.length > 0) {
      void this.addEntryFiles(entries as FileSystemFileEntry[]);
    }
  }

  onComposerPaste(event: ClipboardEvent): void {
    const cd = event.clipboardData;
    if (!cd) {
      return;
    }
    const files = [...(cd.files ?? [])];
    if (files.length > 0) {
      event.preventDefault();
      void this.addFiles(files);
      return;
    }
    const itemFiles = [...(cd.items ?? [])]
      .filter((item) => item.kind === 'file')
      .map((item) => item.getAsFile())
      .filter((f): f is File => f !== null);
    if (itemFiles.length > 0) {
      event.preventDefault();
      void this.addFiles(itemFiles);
      return;
    }
    void this.pasteFromAsyncClipboard();
  }

  private async pasteFromAsyncClipboard(): Promise<void> {
    const clipboard = navigator.clipboard as unknown as {
      read?: () => Promise<Array<{ types: string[]; getType: (t: string) => Promise<Blob> }>>;
    } | undefined;
    if (typeof clipboard?.read !== 'function') {
      return;
    }
    try {
      const items = await clipboard.read();
      const files: File[] = [];
      for (const item of items ?? []) {
        for (const type of item.types ?? []) {
          if (!type.startsWith('image/')) {
            continue;
          }
          try {
            const blob = await item.getType(type);
            const ext = type.split('/')[1] ?? 'png';
            files.push(new File([blob], `pasted-image.${ext}`, { type }));
          } catch {
          }
        }
      }
      if (files.length > 0) {
        await this.addFiles(files);
      }
    } catch {
    }
  }

  private async addEntryFiles(entries: FileSystemFileEntry[]): Promise<void> {
    const files = await Promise.all(
      entries.map(
        (entry) =>
          new Promise<File | null>((resolve) => {
            entry.file(
              (f) => resolve(f),
              () => resolve(null),
            );
          }),
      ),
    );
    const valid = files.filter((f): f is File => f !== null);
    if (valid.length > 0) {
      await this.addFiles(valid);
    }
  }

  async addFiles(files: File[]): Promise<void> {
    for (const file of files) {
      const docType = documentMediaType(file.name);
      const mime = docType ?? ((file.type || '').toLowerCase() || 'application/octet-stream');
      if (file.size === 0) {
        if (!file.name) {
          this.attachError.set(this.t('chat.emptyAttachment'));
        }
        continue;
      }
      const isImage = !docType && (mime.startsWith('image/') || ACCEPTED_IMAGE_TYPES.has(mime));
      if (!isImage && !docType && !TEXT_FILE_TYPES.has(mime) && !TEXT_FILE_EXTENSIONS.test(file.name)) {
        // files (LICENSE, Dockerfile) still pass via the text/* prefix.
        if (!mime.startsWith('text/')) {
          this.attachError.set(this.t('chat.unsupportedFileType').replace('{name}', file.name));
          continue;
        }
      }
      if (!isImage && file.size > MAX_FILE_BYTES) {
        this.attachError.set(this.t('chat.fileTooLarge').replace('{name}', file.name));
        continue;
      }
      if (isImage && this.attachments().filter((a) => !a.fileBase64).length >= MAX_IMAGES) {
        this.attachError.set(this.t('chat.tooManyImages').replace('{n}', String(MAX_IMAGES)));
        continue;
      }
      if (!isImage && this.attachments().filter((a) => a.fileBase64).length >= MAX_FILES) {
        this.attachError.set(this.t('chat.tooManyFiles').replace('{n}', String(MAX_FILES)));
        continue;
      }
      try {
        let dataUrl: string;
        let fileData: string;
        let size: number;
        if (isImage) {
          const prepared = await prepareImage(file, mime);
          if (prepared.size > MAX_IMAGE_BYTES) {
            this.attachError.set(this.t('chat.imageTooLarge').replace('{name}', file.name));
            continue;
          }
          dataUrl = prepared.dataUrl;
          size = prepared.size;
        } else {
          fileData = await readAsDataUrl(file);
          if (!docType) {
            try {
              const comma = fileData.indexOf(',');
              const bytes = Uint8Array.from(atob(fileData.slice(comma + 1)), (c) => c.charCodeAt(0));
              new TextDecoder('utf-8', { fatal: true }).decode(bytes);
            } catch {
              this.attachError.set(this.t('chat.invalidTextFile').replace('{name}', file.name));
              continue;
            }
          }
          dataUrl = fileData;
          size = file.size;
        }
        const comma = dataUrl.indexOf(',');
        const base64 = comma >= 0 ? dataUrl.slice(comma + 1) : dataUrl;
        this.attachError.set(null);
        this.attachments.update((list) => [
          ...list,
          {
            id: `attach-${++attachmentSeq}`,
            media_type: isImage ? (sniffMediaType(base64) ?? mime) : mime,
            dataUrl,
            base64,
            name: file.name || `attachment-${attachmentSeq}`,
            size,
            ...(isImage ? {} : { fileBase64: base64 }),
          },
        ]);
      } catch {
        this.attachError.set(this.t('chat.unsupportedFileType').replace('{name}', file.name));
      }
    }
  }

  removeAttachment(id: string): void {
    this.attachments.update((list) => list.filter((a) => a.id !== id));
  }
}

/** F6-2: the newest `count` entries of `messages` (the whole list if shorter). */
export function windowMessages<T>(messages: readonly T[], count: number): T[] {
  if (count <= 0) {
    return [];
  }
  return messages.length > count ? messages.slice(-count) : [...messages];
}

/** F6-1c: a "tool-only" turn - the unit `groupMessageRuns` merges - is an */
export function isToolOnlyTurn(message: Message): boolean {
  return (
    message.role === 'assistant' &&
    !message.parts.some((part) => part.type === 'text' || isAskUserPart(part))
  );
}

/** One rendered transcript row: an ordinary message, or a merged run. */
export interface SingleMessageRow {
  kind: 'single';
  message: Message;
}

/** A run of >= 2 consecutive tool-only turns (F6-1c), rendered as one */
export interface ToolRunRow {
  kind: 'run';
  key: string;
  messages: Message[];
}

export type TranscriptRow = SingleMessageRow | ToolRunRow;

/** F6-1c: walk a (already windowed/filtered) message list and fold every run */
export function groupMessageRuns(messages: readonly Message[]): TranscriptRow[] {
  const rows: TranscriptRow[] = [];
  let run: Message[] = [];

  const flush = (): void => {
    if (run.length >= 2) {
      rows.push({ kind: 'run', key: run[0].id, messages: run });
    } else if (run.length === 1) {
      rows.push({ kind: 'single', message: run[0] });
    }
    run = [];
  };

  for (const message of messages) {
    if (isToolOnlyTurn(message)) {
      run.push(message);
      continue;
    }
    flush();
    rows.push({ kind: 'single', message });
  }
  flush();
  return rows;
}

/** Recover a user prompt into the composer when opening its retry branch. */
export function retryDraft(message: Message): {
  text: string;
  attachments: StagedAttachment[];
} {
  const text = message.parts.find((part) => part.type === 'text');
  const attachments = message.parts.flatMap((part) => {
    if (part.type !== 'image') {
      return [];
    }
    const base64 = part.data;
    return [{
      id: `retry-attachment-${++attachmentSeq}`,
      media_type: part.media_type,
      dataUrl: `data:${part.media_type};base64,${base64}`,
      base64,
      name: part.name ?? '',
      size: part.bytes ?? Math.floor((base64.length * 3) / 4),
    }];
  });
  return { text: text?.type === 'text' ? text.text : '', attachments };
}

function readAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ''));
    reader.onerror = () => reject(reader.error ?? new Error('read failed'));
    reader.readAsDataURL(file);
  });
}

function dataUrlBytes(dataUrl: string): number {
  const comma = dataUrl.indexOf(',');
  const payload = comma >= 0 ? dataUrl.length - comma - 1 : dataUrl.length;
  return Math.floor((payload * 3) / 4);
}

function sniffMediaType(base64: string): string | null {
  const head = base64.slice(0, 24);
  if (head.length < 4) return null;
  let raw: string;
  try {
    raw = atob(head.slice(0, Math.floor(head.length / 4) * 4));
  } catch {
    return null;
  }
  const bytes = [...raw].map((c) => c.charCodeAt(0));
  const ascii = (from: number, to: number) =>
    String.fromCharCode(...bytes.slice(from, to));
  if (bytes[0] === 0x89 && ascii(1, 4) === 'PNG') return 'image/png';
  if (bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) return 'image/jpeg';
  if (ascii(0, 4) === 'GIF8') return 'image/gif';
  if (bytes.length >= 12 && ascii(0, 4) === 'RIFF' && ascii(8, 12) === 'WEBP') {
    return 'image/webp';
  }
  return null;
}

async function prepareImage(
  file: File,
  declared: string,
): Promise<{ dataUrl: string; media_type: string; size: number }> {
  const original = await readAsDataUrl(file);
  if (file.size <= IMAGE_DOWNSCALE_THRESHOLD || declared === 'image/gif') {
    return { dataUrl: original, media_type: declared, size: file.size };
  }
  try {
    const bitmap = await createImageBitmap(file);
    const longest = Math.max(bitmap.width, bitmap.height) || 1;
    const scale = Math.min(1, IMAGE_MAX_EDGE / longest);
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(bitmap.width * scale));
    canvas.height = Math.max(1, Math.round(bitmap.height * scale));
    const ctx = canvas.getContext('2d');
    if (!ctx) throw new Error('no 2d context');
    ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    bitmap.close?.();
    let outType = declared === 'image/png' ? 'image/png' : 'image/jpeg';
    let dataUrl = canvas.toDataURL(outType, 0.85);
    let quality = 0.85;
    while (dataUrlBytes(dataUrl) > IMAGE_TARGET_BYTES && quality > 0.4) {
      quality -= 0.15;
      outType = 'image/jpeg';
      dataUrl = canvas.toDataURL('image/jpeg', quality);
    }
    if (dataUrlBytes(dataUrl) > MAX_IMAGE_BYTES) {
      throw new Error('still too large after downscale');
    }
    return { dataUrl, media_type: outType, size: dataUrlBytes(dataUrl) };
  } catch {
    return { dataUrl: original, media_type: declared, size: file.size };
  }
}

function properties_message(props: Record<string, unknown>): Message | null {
  const raw = props['message'];
  if (raw && typeof raw === 'object') {
    return raw as Message;
  }
  return null;
}
