/**
 * Join a session shared by ANOTHER Bebok.
 *
 * The user pastes the host's join link (`https://<tunnel>/j/<id>#<token>`,
 * or arrives via a `bebok://join/...` deep link) and a nickname; the engine
 * redeems it (`POST /share/remote/join`) and from then on proxies the host:
 * transcript (`/messages`), live SSE (`/event`) and - for collaborators -
 * prompts answered by the LOCAL model (`/prompt`). The client never talks to
 * the foreign tunnel itself, and the guest token stays inside the engine.
 *
 * Joined sessions live in engine memory only (`GET /share/remote`), so the
 * list survives a GUI reload but not an engine restart.
 */

import {
  ChangeDetectionStrategy,
  Component,
  OnDestroy,
  OnInit,
  computed,
  inject,
  signal,
} from '@angular/core';
import { FormsModule } from '@angular/forms';

import { authFetch } from '../../core/auth.interceptor';
import { DeepLinkService } from '../../core/deep-link.service';
import { EngineClient } from '../../core/engine-client.service';
import { JoinedSharesStore } from '../../core/joined-shares.store';
import type { RemoteShare, RemoteShareMessage } from '../../core/engine.dtos';
import { I18nService } from '../../i18n/i18n.service';
import { CollabPanel } from '../../ui/collab-panel/collab-panel';
import { MarkdownViewComponent } from '../../ui/markdown-view/markdown-view';
import { ProjectSessionsStore } from '../../ui/shell/project-sessions.store';

/** One rendered line of a transcript message. */
export type RemoteLine =
  | { kind: 'text'; text: string }
  | { kind: 'thinking'; text: string }
  | { kind: 'tool'; text: string; error: boolean }
  | { kind: 'status'; text: string };

/** A transcript message reduced to what the view renders. */
export interface RemoteRow {
  role: 'user' | 'assistant' | 'other';
  /** Author label without translation (`null` = host / plain assistant). */
  guestNick: string | null;
  model: string | null;
  lines: RemoteLine[];
}

type StreamState = 'off' | 'live' | 'reconnecting' | 'ended';

@Component({
  selector: 'app-join-share',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [FormsModule, MarkdownViewComponent, CollabPanel],
  templateUrl: './join-share.html',
  styleUrl: './join-share.css',
})
export class JoinShareView implements OnInit, OnDestroy {
  private readonly engine = inject(EngineClient);
  private readonly i18n = inject(I18nService);
  private readonly project = inject(ProjectSessionsStore);
  private readonly deepLinks = inject(DeepLinkService);
  private readonly joinedStore = inject(JoinedSharesStore);

  readonly t = this.i18n.t.bind(this.i18n);

  // --- join form ---
  readonly link = signal('');
  readonly nick = signal('');
  readonly joining = signal(false);
  readonly joinError = signal<string | null>(null);
  /** The pasted link has no `#token` part (cannot join). */
  readonly linkIncomplete = computed(() => {
    const l = this.link().trim();
    return l.length > 0 && !/#.+/.test(l);
  });

  // --- joined sessions ---
  readonly joined = signal<RemoteShare[]>([]);
  readonly active = signal<RemoteShare | null>(null);
  readonly rows = signal<RemoteRow[]>([]);
  readonly loadError = signal<string | null>(null);
  readonly stream = signal<StreamState>('off');

  // --- prompt ---
  readonly draft = signal('');
  readonly sending = signal(false);
  readonly sendError = signal<string | null>(null);
  readonly canPrompt = computed(() => this.active()?.role === 'collaborator');

  private streamAbort: AbortController | null = null;
  private refreshTimer: ReturnType<typeof setTimeout> | null = null;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private destroyed = false;

  constructor() {
    const fromDeepLink = this.deepLinks.takeJoinLink();
    if (fromDeepLink) {
      this.link.set(fromDeepLink);
    }
    const lastNick = localStorage.getItem(NICK_KEY);
    if (lastNick) {
      this.nick.set(lastNick);
    }
  }

  ngOnInit(): void {
    void this.loadJoined();
  }

  ngOnDestroy(): void {
    this.destroyed = true;
    this.stopStream();
  }

  async loadJoined(): Promise<void> {
    try {
      this.joined.set(await this.engine.listRemoteShares());
    } catch {
      // Older engine without `/share/remote`: the form still works or errors.
      this.joined.set([]);
    }
    this.joinedStore.set(this.joined());
  }

  async join(): Promise<void> {
    const link = this.link().trim();
    if (!link || this.joining()) {
      return;
    }
    if (this.linkIncomplete()) {
      this.joinError.set(this.t('join.linkIncomplete'));
      return;
    }
    const nick = this.nick().trim() || 'guest';
    localStorage.setItem(NICK_KEY, nick);
    this.joining.set(true);
    this.joinError.set(null);
    try {
      const share = await this.engine.joinRemoteShare(link, nick);
      this.link.set('');
      await this.loadJoined();
      await this.open(share);
    } catch (err) {
      this.joinError.set(cleanError(err));
    } finally {
      this.joining.set(false);
    }
  }

  async open(share: RemoteShare): Promise<void> {
    this.stopStream();
    this.active.set(share);
    // Whether the host has collaboration on may have changed since the join.
    try {
      const fresh = await this.engine.getRemoteShare(share.id);
      if (!this.destroyed && this.active()?.id === share.id) {
        this.active.set({ ...share, collab: fresh.collab === true });
      }
    } catch {
      /* keep the joined snapshot */
    }
    this.rows.set([]);
    this.loadError.set(null);
    this.sendError.set(null);
    this.draft.set('');
    await this.refresh();
    if (this.stream() !== 'ended') {
      void this.runStream(share);
    }
  }

  /** Back to the form/list; the session stays joined in the engine. */
  close(): void {
    this.stopStream();
    this.active.set(null);
    this.rows.set([]);
    this.stream.set('off');
  }

  async leave(share: RemoteShare): Promise<void> {
    if (this.active()?.id === share.id) {
      this.close();
    }
    try {
      await this.engine.leaveRemoteShare(share.id);
    } catch {
      /* already gone */
    }
    await this.loadJoined();
  }

  async send(): Promise<void> {
    const share = this.active();
    const text = this.draft().trim();
    if (!share || !text || this.sending() || !this.canPrompt()) {
      return;
    }
    this.sending.set(true);
    this.sendError.set(null);
    try {
      await this.engine.promptRemoteShare(share.id, text, this.project.directory() ?? '');
      this.draft.set('');
      this.scheduleRefresh();
    } catch (err) {
      this.sendError.set(cleanError(err));
    } finally {
      this.sending.set(false);
    }
  }

  onDraftKeydown(event: KeyboardEvent): void {
    if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      void this.send();
    }
  }

  private async refresh(): Promise<void> {
    const share = this.active();
    if (!share) {
      return;
    }
    try {
      const messages = await this.engine.remoteShareMessages(share.id);
      if (this.active()?.id === share.id) {
        this.rows.set(toRows(messages));
        this.loadError.set(null);
      }
    } catch (err) {
      if (this.active()?.id !== share.id) {
        return;
      }
      if (isAccessGone(err)) {
        this.markEnded();
      } else {
        this.loadError.set(cleanError(err));
      }
    }
  }

  private scheduleRefresh(): void {
    if (this.refreshTimer) {
      return;
    }
    this.refreshTimer = setTimeout(() => {
      this.refreshTimer = null;
      void this.refresh();
    }, 250);
  }

  private markEnded(): void {
    this.stopStream();
    this.stream.set('ended');
  }

  /** Proxied host SSE: every data block just triggers a transcript refresh. */
  private async runStream(share: RemoteShare): Promise<void> {
    const ctrl = new AbortController();
    this.streamAbort = ctrl;
    try {
      const res = await authFetch(this.engine.remoteShareEventUrl(share.id), {
        method: 'GET',
        headers: { Accept: 'text/event-stream' },
        signal: ctrl.signal,
      });
      if (res.status === 403 || res.status === 404 || res.status === 401) {
        this.markEnded();
        return;
      }
      if (!res.ok || !res.body) {
        throw new Error(`HTTP ${res.status}`);
      }
      this.stream.set('live');
      const reader = res.body.getReader();
      const decoder = new TextDecoder();
      let buffer = '';
      for (;;) {
        const { done, value } = await reader.read();
        if (done) {
          break;
        }
        buffer += decoder.decode(value, { stream: true }).replace(/\r\n/g, '\n');
        let sep: number;
        while ((sep = buffer.indexOf('\n\n')) >= 0) {
          const block = buffer.slice(0, sep);
          buffer = buffer.slice(sep + 2);
          if (block.split('\n').some((l) => l.startsWith('data:'))) {
            this.scheduleRefresh();
          }
        }
      }
      throw new Error('stream closed');
    } catch {
      if (ctrl.signal.aborted || this.destroyed || this.streamAbort !== ctrl) {
        return;
      }
      this.stream.set('reconnecting');
      this.retryTimer = setTimeout(() => {
        this.retryTimer = null;
        if (this.streamAbort === ctrl && this.active()?.id === share.id) {
          void this.refresh().then(() => {
            if (this.stream() !== 'ended' && this.streamAbort === ctrl) {
              void this.runStream(share);
            }
          });
        }
      }, 3000);
    }
  }

  private stopStream(): void {
    this.streamAbort?.abort();
    this.streamAbort = null;
    if (this.retryTimer) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
    if (this.refreshTimer) {
      clearTimeout(this.refreshTimer);
      this.refreshTimer = null;
    }
  }
}

const NICK_KEY = 'bebok.join.nick';

/** Host transcript -> rows (usage parts and empty messages dropped). */
export function toRows(messages: RemoteShareMessage[]): RemoteRow[] {
  const rows: RemoteRow[] = [];
  for (const m of messages) {
    const lines: RemoteLine[] = [];
    for (const p of m.parts ?? []) {
      const type = p.type;
      if (type === 'text' && typeof p['text'] === 'string' && p['text']) {
        lines.push({ kind: 'text', text: p['text'] as string });
      } else if (type === 'thinking' && typeof p['text'] === 'string' && p['text']) {
        lines.push({ kind: 'thinking', text: p['text'] as string });
      } else if (type === 'tool') {
        lines.push(toolLine(p));
      } else if (type === 'status' && typeof p['text'] === 'string') {
        lines.push({ kind: 'status', text: p['text'] as string });
      } else if (type === 'file' || type === 'image') {
        const name = typeof p['name'] === 'string' ? (p['name'] as string) : type;
        lines.push({ kind: 'status', text: `📎 ${name}` });
      }
    }
    if (!lines.length) {
      continue;
    }
    const meta = m.meta ?? {};
    rows.push({
      role: m.role === 'user' ? 'user' : m.role === 'assistant' ? 'assistant' : 'other',
      guestNick: meta.author?.nick ?? null,
      model: typeof meta.model === 'string' ? meta.model : null,
      lines,
    });
  }
  return rows;
}

function toolLine(p: Record<string, unknown>): RemoteLine {
  const st = (p['state'] && typeof p['state'] === 'object' ? p['state'] : {}) as Record<string, unknown>;
  const input = (st['input'] && typeof st['input'] === 'object' ? st['input'] : {}) as Record<string, unknown>;
  const arg = ['path', 'command', 'pattern', 'query', 'url']
    .map((k) => input[k])
    .find((v): v is string => typeof v === 'string' && v.length > 0);
  const name = typeof p['name'] === 'string' ? (p['name'] as string) : 'tool';
  const label = typeof st['title'] === 'string' && st['title'] ? (st['title'] as string) : arg ? `${name} ${arg}` : name;
  const state = st['state'];
  const mark = state === 'error' ? '✗' : state === 'completed' ? '✓' : '…';
  return { kind: 'tool', text: `${mark} ${label}`, error: state === 'error' };
}

/** `engine POST /x -> 400: message` -> `message`. */
function cleanError(err: unknown): string {
  const msg = err instanceof Error ? err.message : String(err);
  const m = /-> \d{3}: ([\s\S]*)$/.exec(msg);
  return (m ? m[1] : msg).trim();
}

/** The host revoked/expired our access, or the engine forgot the session. */
function isAccessGone(err: unknown): boolean {
  const msg = err instanceof Error ? err.message : String(err);
  return /-> (401|403|404)\b/.test(msg);
}
