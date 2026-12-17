import {
  Component,
  ElementRef,
  OnDestroy,
  computed,
  effect,
  inject,
  input,
  signal,
  viewChild,
} from '@angular/core';

import { EngineClient } from '../../core/engine-client.service';
import { EngineEvent, PermissionAsked } from '../../core/engine.dtos';
import { EventsStore } from '../../core/events.store';
import { prettyJson } from '../../core/format';
import { I18nService } from '../../i18n/i18n.service';
import { isCapacitorShell } from '../../core/transport.strategy';
import { ToastStore } from '../toast/toast.store';

export interface PendingAsk {
  sessionID: string;
  requestID: string;
  messageIndex: number;
  toolName: string;
  agent: string;
  pattern: string;
  input: unknown;
  sessionAlias?: string;
  parentSessionID?: string;
  suggestedRule?: string;
  inputText: string;
  askedAt: number;
  busy: boolean;
}

function optionalString(value: unknown): string | undefined {
  return typeof value === 'string' && value.length > 0 ? value : undefined;
}

function parseAsked(properties: Record<string, unknown> | undefined): PermissionAsked | null {
  if (!properties) {
    return null;
  }
  const requestID = properties['requestID'];
  if (typeof requestID !== 'string') {
    return null;
  }
  return {
    requestID,
    messageIndex: Number(properties['messageIndex'] ?? 0),
    toolName: String(properties['toolName'] ?? '?'),
    agent: String(properties['agent'] ?? 'code'),
    input: properties['input'] ?? {},
    pattern: String(properties['pattern'] ?? ''),
    sessionAlias: optionalString(properties['sessionAlias']),
    parentSessionID: optionalString(properties['parentSessionID']),
    suggestedRule: optionalString(properties['suggestedRule']),
  };
}

let dialogSeq = 0;

@Component({
  selector: 'app-permission-popup',
  template: `
    @if (asks().length > 0) {
      <div
        class="perm"
        [class.sheet]="mobile"
        role="dialog"
        aria-modal="true"
        [attr.aria-labelledby]="titleId"
        [attr.aria-describedby]="bodyId"
        (keydown)="onKeydown($event)"
        #dialog
      >
        <div class="perm-head">
          <span class="dot" aria-hidden="true"></span>
          <h3 class="perm-title" [id]="titleId">{{ t('perm.title') }}</h3>
          @if (asks().length > 1) {
            <span class="queue">{{ t('perm.queued', { n: asks().length - 1 }) }}</span>
          }
        </div>

        <p class="perm-body" [id]="bodyId" data-testid="perm-body">
          @if (current().parentSessionID) {
            {{ t('perm.subagentHint', {
              name: current().sessionAlias || current().agent,
              agent: current().agent,
              tool: current().toolName
            }) }}
          } @else {
            {{ t('perm.hint', { tool: current().toolName, agent: current().agent }) }}
          }
        </p>

        <div class="meta">
          <span class="meta-label">{{ t('perm.pattern') }}</span>
          <code data-testid="perm-pattern">{{ current().suggestedRule || current().pattern }}</code>
        </div>

        <details>
          <summary>{{ t('perm.arguments') }}</summary>
          <pre><code>{{ current().inputText }}</code></pre>
        </details>

        <div class="perm-actions">
          <button
            type="button"
            class="allow"
            #allowBtn
            (click)="allow(false)"
            [disabled]="current().busy"
          >{{ t('perm.allow') }}</button>
          <button
            type="button"
            class="always"
            (click)="allow(true)"
            [disabled]="current().busy"
            [title]="alwaysTitle()"
            data-testid="perm-always"
          >{{ t('perm.allowAlwaysTool') }}</button>
          <button
            type="button"
            class="deny"
            (click)="deny()"
            [disabled]="current().busy"
          >{{ t('perm.deny') }}</button>
        </div>
      </div>
    }
  `,
  styles: `
    :host {
      display: block;
    }

    /* Capacitor (mobile): bottom sheet pinned above the tab bar and safe area. */
    .perm.sheet {
      position: fixed;
      left: 0;
      right: 0;
      bottom: 0;
      z-index: 1000;
      margin: 0;
      max-height: 70dvh;
      overflow-y: auto;
      border-radius: var(--radius-panel) var(--radius-panel) 0 0;
      box-shadow: 0 -8px 24px rgba(0, 0, 0, 0.25);
      padding-bottom: calc(var(--space-14) + env(safe-area-inset-bottom, 0px));
    }

    .perm.sheet .perm-actions button {
      min-height: 44px;
      flex: 1 1 0;
    }

    .perm {
      border: 1px solid var(--warning);
      border-radius: var(--radius-panel);
      background: var(--surface);
      padding: var(--space-12) var(--space-14);
      display: flex;
      flex-direction: column;
      gap: var(--space-8);
    }

    .perm-head {
      display: flex;
      align-items: center;
      gap: var(--space-8);
    }

    .dot {
      width: 7px;
      height: 7px;
      border-radius: 50%;
      background: var(--warning);
      flex: none;
    }

    .perm-title {
      margin: 0;
      font-size: var(--fs-13-5);
      font-weight: 600;
      color: var(--text);
    }

    .queue {
      margin-left: auto;
      font-size: var(--fs-11);
      color: var(--text-faint);
    }

    .perm-body {
      margin: 0;
      font-size: var(--fs-13);
      line-height: 1.55;
      color: var(--text-muted);
    }

    .meta {
      display: flex;
      align-items: baseline;
      gap: var(--space-6);
      font-size: var(--fs-11-5);
    }

    .meta-label {
      text-transform: uppercase;
      letter-spacing: var(--label-tracking);
      color: var(--text-faint);
      font-size: var(--fs-11);
    }

    .meta code {
      font-family: var(--font-mono);
      color: var(--text);
      overflow-wrap: anywhere;
    }

    details {
      font-size: var(--fs-12);
    }

    summary {
      cursor: pointer;
      color: var(--text-faint);
      user-select: none;
    }

    pre {
      background: var(--bg);
      border: 1px solid var(--border);
      border-radius: var(--radius-control-sm);
      padding: 8px 10px;
      overflow: auto;
      max-height: 260px;
      font-size: var(--fs-12);
      color: var(--code-text-strong);
      margin: 6px 0 0;
    }

    .perm-actions {
      display: flex;
      align-items: center;
      gap: var(--space-8);
    }

    .perm-actions button {
      font-size: var(--fs-12-5);
      padding: 5px 14px;
      border-radius: var(--radius-control-sm);
    }

    .allow {
      background: var(--success);
      border: 1px solid var(--success);
      color: var(--bg);
      font-weight: 600;
    }

    .allow:hover:not(:disabled) {
      background: var(--success);
      filter: brightness(1.08);
    }

    .always {
      background: transparent;
      border: 1px solid var(--border-strong);
      color: var(--text-muted);
    }

    .always:hover:not(:disabled) {
      color: var(--text);
      border-color: var(--text-muted);
    }

    .deny {
      margin-left: auto;
      background: transparent;
      border: 1px solid var(--danger);
      color: var(--danger);
    }

    .deny:hover:not(:disabled) {
      background: rgba(226, 100, 95, 0.12);
    }
  `,
})
export class PermissionPopup implements OnDestroy {
  /** Capacitor (mobile) shell renders the prompt as a bottom sheet. */
  readonly mobile = isCapacitorShell();

  private readonly engine = inject(EngineClient);
  private readonly events = inject(EventsStore);
  private readonly i18n = inject(I18nService);
  private readonly toasts = inject(ToastStore);

  readonly t = this.i18n.t.bind(this.i18n);

  readonly activeSessionID = input<string>();
  readonly directory = input<string>();

  readonly asks = signal<PendingAsk[]>([]);
  readonly current = () => this.asks()[0];
  readonly blocking = computed(() => this.asks().length > 0);

  readonly alwaysTitle = computed(() => {
    const item = this.current();
    if (!item) {
      return '';
    }
    const rule = item.suggestedRule || item.pattern;
    const title = this.t('perm.allowAlwaysToolTitle', { tool: item.toolName });
    return rule ? `${title}\n${rule}` : title;
  });

  readonly titleId = `perm-title-${++dialogSeq}`;
  readonly bodyId = `perm-body-${dialogSeq}`;

  private readonly dialog = viewChild<ElementRef<HTMLElement>>('dialog');
  private readonly allowBtn = viewChild<ElementRef<HTMLButtonElement>>('allowBtn');

  private unsubscribe: () => void;
  private readonly resolvedIds = new Set<string>();

  constructor() {
    this.unsubscribe = this.events.onEvent((event: EngineEvent) => this.handle(event));
    effect(() => {
      const directory = this.directory();
      this.asks.set([]);
      this.resolvedIds.clear();
      if (directory) {
        void this.restorePending(directory);
      }
    });
    effect(() => {
      const id = this.current()?.requestID;
      if (!id) {
        return;
      }
      const button = this.allowBtn()?.nativeElement;
      if (button) {
        queueMicrotask(() => button.focus());
      }
    });
  }

  ngOnDestroy(): void {
    this.unsubscribe();
  }

  private async restorePending(directory: string): Promise<void> {
    try {
      const pending = await this.engine.pendingPermissions(directory);
      if (this.directory() !== directory) {
        return;
      }
      this.asks.update((list) => {
        const seen = new Set(list.map((item) => item.requestID));
        const restored = [...list];
        for (const raw of pending) {
          const asked = parseAsked(raw as unknown as Record<string, unknown>);
          if (!asked || !raw.sessionID || seen.has(asked.requestID)
              || this.resolvedIds.has(asked.requestID)) {
            continue;
          }
          seen.add(asked.requestID);
          restored.push({
            ...asked,
            sessionID: raw.sessionID,
            inputText: prettyJson(asked.input),
            askedAt: Date.now(),
            busy: false,
          });
        }
        return restored;
      });
    } catch {
    }
  }

  onKeydown(event: KeyboardEvent): void {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      this.deny();
      return;
    }
    if (event.key !== 'Tab') {
      return;
    }
    const root = this.dialog()?.nativeElement;
    if (!root) {
      return;
    }
    const focusable = [
      ...root.querySelectorAll<HTMLElement>('button:not([disabled]), summary, [tabindex]:not([tabindex="-1"])'),
    ].filter((el) => el.offsetParent !== null);
    if (focusable.length === 0) {
      return;
    }
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    const active = document.activeElement as HTMLElement | null;
    if (event.shiftKey && (active === first || !root.contains(active))) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && active === last) {
      event.preventDefault();
      first.focus();
    }
  }

  private handle(event: EngineEvent): void {
    const active = this.activeSessionID();
    const dir = this.directory();
    const matches =
      (!!active && event.sessionID === active) || (!!dir && event.directory === dir);
    if (!matches) {
      return;
    }
    if (event.type === 'permission.asked') {
      const asked = parseAsked(event.properties);
      if (!asked) {
        return;
      }
      this.asks.update((list) => {
        if (list.some((a) => a.requestID === asked.requestID)) {
          return list;
        }
        return [
          ...list,
          {
            ...asked,
            sessionID: event.sessionID,
            inputText: prettyJson(asked.input),
            askedAt: Date.now(),
            busy: false,
          },
        ];
      });
    } else if (event.type === 'permission.resolved') {
      const requestID = event.properties?.['requestID'];
      if (typeof requestID === 'string') {
        this.resolvedIds.add(requestID);
        this.asks.update((list) => list.filter((a) => a.requestID !== requestID));
      }
    }
  }

  private async resolve(decision: 'allow' | 'deny', always: boolean): Promise<void> {
    const item = this.current();
    if (!item) {
      return;
    }
    const sessionID = item.sessionID;
    this.asks.update((list) =>
      list.map((a) => (a.requestID === item.requestID ? { ...a, busy: true } : a)),
    );
    try {
      await this.engine.resolvePermission(sessionID, item.requestID, { decision, always });
      if (always && decision === 'allow') {
        this.toasts.show(this.t('perm.allowedToast', { tool: item.toolName }), { kind: 'success' });
      }
    } catch (err) {
      console.error('permission decision failed', err);
    } finally {
      this.resolvedIds.add(item.requestID);
      this.asks.update((list) => list.filter((a) => a.requestID !== item.requestID));
    }
  }

  allow(always: boolean): void {
    void this.resolve('allow', always);
  }

  deny(): void {
    void this.resolve('deny', false);
  }
}
