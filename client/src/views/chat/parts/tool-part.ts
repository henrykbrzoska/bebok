import { Component, DestroyRef, computed, inject, input, linkedSignal, signal } from '@angular/core';
import { RouterLink } from '@angular/router';
import { NgTemplateOutlet } from '@angular/common';

import { escapeAndLinkify } from '../../../core/linkify';
import { DiffViewComponent } from '../../../ui/diff-view/diff-view';
import { ContextMenuDirective } from '../../../ui/context-menu/context-menu.directive';
import { ContextMenuService } from '../../../ui/context-menu/context-menu.service';
import { CHAT_TOOL_PROVIDER, type ChatToolPayload } from '../chat.menus';
import {
  Part,
  SafetyCategory,
  TaskLink,
  ToolPart,
  ToolState,
  ToolStateCompleted,
  ToolStateError,
  safetyCategory,
} from '../../../core/engine.dtos';
import { formatBytes, prettyJson, toolCallPreview } from '../../../core/format';
import { LiveTaskEntry, TaskProgressStore } from '../../../core/task-progress.store';
import { TaskProgressLine } from '../../../ui/task-progress-line/task-progress-line';
import { ChatSessionStore } from '../chat-session.store';
import { ToolSafetyStore } from '../../../core/tool-safety.store';
import { UiPrefsStore } from '../../../core/ui-prefs.store';
import { I18nService } from '../../../i18n/i18n.service';
import { safetyLegend } from './safety-legend';

/** How long the copy glyph shows "copied" before it reverts. */
const COPY_FEEDBACK_MS = 1500;

/**
 * Tool-call block (F2-6 / F2-9).
 *
 * Bordered card whose header is a flex bar. The bar is a single clickable
 * `div.tool-head` — clicking anywhere on it (args preview, state label,
 * head-space, chevron) collapses/expands the details panel.
 *
 * **Delegation calls** (`task`) with a resolved child session: each span
 * inside the label cluster (safety dot, tool name, delegation badge) and
 * the task name are individual `<a>` links to the child session. Clicking
 * them navigates but does NOT toggle the panel (stopPropagation).
 *
 * When `childLink()` is absent (non-task calls or unresolved children)
 * all label-cluster elements are plain `<span>`s and the task name is a
 * muted `<span>`, matching the previous non-interactive layout.
 *
 * The right portion is always a `<button class="head-toggle">` that owns
 * the args preview, state label, flexible empty space (`.head-space`),
 * and the chevron.
 *
 * F6-1b: every tool call starts collapsed unless the "Expand tool calls
 * by default" preference is on. A collapsed call is a single ~28px line.
 */
@Component({
  selector: 'app-tool-part',
  imports: [DiffViewComponent, RouterLink, NgTemplateOutlet, TaskProgressLine, ContextMenuDirective],
  template: `
    <div
      class="tool"
      [class.failed]="kind() === 'error'"
      [appContextMenu]="'chat.tool'"
      [appContextMenuData]="toolMenuData()"
    >
      <div
        class="tool-head"
        [class.collapsed]="!detailsOpen()"
        (click)="detailsOpen.set(!detailsOpen())"
      >
        @if (isTask()) {
          <a
            class="dot safety-{{ safety() }} label-link"
            [class.pulse]="kind() === 'running'"
            [class.ring-failed]="kind() === 'error'"
            [title]="safetyTitle()"
            [attr.data-safety]="safety()"
            [routerLink]="childLink() ? ['/chat', childLink()] : null"
            [class.muted]="!childLink()"
            (click)="$event.stopPropagation()"
            tabindex="-1"
            aria-hidden="true"
          ></a>
          <a
            class="tool-name label-link text-link"
            [routerLink]="childLink() ? ['/chat', childLink()] : null"
            [class.muted]="!childLink()"
            [title]="childLink() ? t('tool.openSubagent') : null"
            (click)="$event.stopPropagation()"
          >{{ name() }}</a>
          <span class="badge delegation label-link">{{ t('tool.delegation') }}</span>
          <a
            class="target-name label-link text-link"
            [routerLink]="childLink() ? ['/chat', childLink()] : null"
            [class.muted]="!childLink()"
            [title]="childLink() ? t('tool.openSubagent') : null"
            (click)="$event.stopPropagation()"
          >{{ taskName() }}</a>
        } @else {
          <ng-container *ngTemplateOutlet="labelCluster"></ng-container>
        }
        <button
          type="button"
          class="head-toggle"
          (click)="$event.stopPropagation(); detailsOpen.set(!detailsOpen())"
          [attr.aria-expanded]="detailsOpen()"
          [title]="detailsOpen() ? t('tool.collapseCall') : t('tool.expandCall')"
        >
          <span class="tool-args">{{ summary() }}{{ sizeSuffix() }}</span>
          <span class="state-label state-{{ kind() }}">{{ stateLabel() }}</span>
          <span class="head-space" aria-hidden="true"></span>
          <span class="chevron" aria-hidden="true">{{ detailsOpen() ? '▾' : '▸' }}</span>
        </button>
      </div>

      @for (live of liveChildren(); track live.taskID) {
        <div class="progress-row" data-testid="task-progress-row">
          @if (!isTask()) {
            <span class="progress-name">{{ live.name }}</span>
          }
          <app-task-progress-line
            class="progress-line"
            [status]="live.status"
            [progress]="live.progress"
            [tokens]="live.tokens.input + live.tokens.output"
          />
        </div>
      }

      @if (detailsOpen()) {
        <div class="tool-details">
          @if (isExternal()) {
            <span class="external-badge" data-testid="tool-external-badge">{{ t('chat.tool.externalBy') }}</span>
          }
          <div class="section-head">
            <div class="section-label">{{ t('tool.arguments') }}</div>
            <button
              type="button"
              class="copy-btn"
              data-testid="copy-tool-input"
              [class.copied]="copiedKind() === 'input'"
              [title]="copiedKind() === 'input' ? t('chat.copied') : inputCopyLabel()"
              [attr.aria-label]="copiedKind() === 'input' ? t('chat.copied') : inputCopyLabel()"
              (click)="copy('input', inputCopyText())"
            >{{ copiedKind() === 'input' ? '✓' : '⧉' }}</button>
          </div>
          <pre class="panel"><code>{{ inputText() }}</code></pre>

          @switch (kind()) {
            @case ('completed') {
              @if (outputText()) {
                <div class="section-head">
                  <div class="section-label">{{ t('tool.output') }}</div>
                  <button
                    type="button"
                    class="copy-btn"
                    data-testid="copy-tool-output"
                    [class.copied]="copiedKind() === 'output'"
                    [title]="copiedKind() === 'output' ? t('chat.copied') : t('ctx.copyToolOutput')"
                    [attr.aria-label]="copiedKind() === 'output' ? t('chat.copied') : t('ctx.copyToolOutput')"
                    (click)="copy('output', outputText())"
                  >{{ copiedKind() === 'output' ? '✓' : '⧉' }}</button>
                </div>
                <app-diff-view [text]="outputText()" [fileLabel]="filePath()" />
              }
            }
            @case ('error') {
              @if (errorText()) {
                <div class="section-head">
                  <div class="section-label danger">{{ t('tool.error') }}</div>
                  <button
                    type="button"
                    class="copy-btn"
                    data-testid="copy-tool-output"
                    [class.copied]="copiedKind() === 'output'"
                    [title]="copiedKind() === 'output' ? t('chat.copied') : t('ctx.copyToolOutput')"
                    [attr.aria-label]="copiedKind() === 'output' ? t('chat.copied') : t('ctx.copyToolOutput')"
                    (click)="copy('output', errorText())"
                  >{{ copiedKind() === 'output' ? '✓' : '⧉' }}</button>
                </div>
                <pre class="panel error"><code [innerHTML]="errorHtml()"></code></pre>
              }
            }
            @case ('running') {
              <div class="running-note">{{ t('tool.running') }}</div>
            }
          }
        </div>
      }
    </div>

    <ng-template #labelCluster>
      <span
        class="dot safety-{{ safety() }}"
        [class.pulse]="kind() === 'running'"
        [class.ring-failed]="kind() === 'error'"
        [title]="safetyTitle()"
        [attr.data-safety]="safety()"
        aria-hidden="true"
      ></span>
      <span class="tool-name">{{ name() }}</span>
      @if (isTask()) {
        <span class="badge delegation">{{ t('tool.delegation') }}</span>
      }
    </ng-template>
  `,
  styles: `
    .tool {
      border: 1px solid var(--border);
      border-radius: var(--radius-panel);
      background: var(--surface);
      overflow: hidden;
    }
    /* F2-9: a failed tool call is a danger-bordered, red-tinted card. */
    .tool.failed {
      border-color: var(--danger);
      background: rgba(226, 100, 95, 0.06);
    }
    .tool.failed .tool-name {
      color: var(--diff-remove-text);
    }
    .tool.failed .tool-args {
      color: var(--diff-remove-text);
      opacity: 0.85;
    }

    .tool-head {
      display: flex;
      align-items: center;
      gap: var(--space-8);
      width: 100%;
      border-radius: 0;
      padding: var(--space-8) var(--space-12);
      min-width: 0;
      cursor: pointer;
    }
    .tool-head:hover {
      background: var(--surface-2);
    }
    /* F6-1: a collapsed call is one dense ~28px line. */
    .tool-head.collapsed {
      padding-top: 5px;
      padding-bottom: 5px;
      min-height: 28px;
    }

    /* Individual label elements when they are links to a child session. */
    .label-link {
      text-decoration: none;
      color: inherit;
      cursor: pointer;
    }
    .text-link:hover {
      text-decoration: underline;
    }

    .target-name {
      font-family: var(--font-mono);
      font-size: var(--fs-11-5);
      font-weight: 600;
      color: var(--accent);
      max-width: 220px;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .target-name.muted,
    .tool-name.muted {
      color: var(--text-muted);
      font-weight: 400;
    }

    .head-toggle {
      flex: 1 1 auto;
      min-width: 0;
      display: flex;
      align-items: center;
      gap: var(--space-8);
      background: none;
      border: none;
      border-radius: 0;
      padding: 0;
      cursor: pointer;
      text-align: left;
    }

    /* F7-7: the dot's fill is the tool's explicit safety category
       (safe / caution / dangerous / uncategorized), not the run state - the
       state stays visible as the uppercase text label next to it. */
    .dot {
      width: 7px;
      height: 7px;
      border-radius: 50%;
      flex: none;
      background: var(--text-faint);
    }
    .dot.safety-safe {
      background: var(--success);
    }
    .dot.safety-caution {
      background: var(--warning);
    }
    .dot.safety-dangerous {
      background: var(--accent);
    }
    .dot.safety-uncategorized {
      background: var(--text-faint);
    }
    .dot.pulse {
      animation: tool-dot-pulse 1.4s ease-in-out infinite;
    }
    /* F7-1: a failed call keeps a red ring regardless of its safety colour. */
    .dot.ring-failed {
      box-shadow: 0 0 0 2px var(--danger);
    }
    @keyframes tool-dot-pulse {
      0%, 100% { opacity: 1; }
      50% { opacity: 0.35; }
    }

    .tool-name {
      font-family: var(--font-mono);
      font-size: var(--fs-12-5);
      font-weight: 600;
      color: var(--text);
      flex: none;
    }

    .tool-args {
      flex: 0 1 auto;
      min-width: 0;
      font-family: var(--font-mono);
      font-size: var(--fs-11-5);
      color: var(--text-muted);
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }

    .state-label {
      flex: none;
      font-size: var(--fs-11);
      letter-spacing: var(--label-tracking);
      text-transform: uppercase;
      color: var(--text-faint);
    }
    .state-label.state-completed {
      color: var(--success);
    }
    .state-label.state-running {
      color: var(--accent);
    }
    .state-label.state-error {
      color: var(--danger);
    }

    .head-space {
      flex: 1 1 auto;
      min-width: 24px;
      align-self: stretch;
    }

    .chevron {
      flex: none;
      font-size: 10px;
      color: var(--text-faint);
    }

    .badge {
      flex: none;
      font-size: var(--fs-11);
      text-transform: uppercase;
      letter-spacing: var(--label-tracking);
      padding: 1px 7px;
      border-radius: 20px;
      border: 1px solid var(--accent);
      color: var(--accent);
    }

    .progress-row {
      display: flex;
      align-items: center;
      gap: var(--space-8);
      min-width: 0;
      padding: 0 var(--space-12) var(--space-6);
    }
    .progress-name {
      flex: none;
      font-family: var(--font-mono);
      font-size: var(--fs-11);
      color: var(--accent);
    }
    .progress-line {
      flex: 1 1 auto;
      min-width: 0;
    }

    .tool-details {
      padding: 0 var(--space-12) var(--space-12);
      display: flex;
      flex-direction: column;
      gap: var(--space-6);
    }

    .section-head {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: var(--space-8);
      min-width: 0;
    }
    .section-label {
      font-size: var(--fs-11);
      text-transform: uppercase;
      letter-spacing: var(--label-tracking);
      color: var(--text-faint);
    }
    .section-label.danger {
      color: var(--danger);
    }

    /* Copy affordance next to a section label (raw text, see copy()). */
    .copy-btn {
      flex: none;
      min-width: 22px;
      padding: 0 6px;
      font-size: var(--fs-11);
      line-height: 1.5;
      background: none;
      border: 1px solid var(--border);
      border-radius: var(--radius-control-sm);
      color: var(--text-faint);
      cursor: pointer;
      opacity: 0.6;
      transition: opacity 120ms ease, color 120ms ease, border-color 120ms ease;
    }
    .tool-details:hover .copy-btn,
    .copy-btn:focus-visible {
      opacity: 1;
    }
    .copy-btn:hover {
      color: var(--text);
    }
    .copy-btn.copied {
      opacity: 1;
      color: var(--success);
      border-color: var(--success);
    }

    .panel {
      background: var(--bg);
      border: 1px solid var(--border);
      border-radius: var(--radius-control-sm);
      padding: 8px 10px;
      overflow-x: auto;
      white-space: pre-wrap;
      word-break: break-word;
      margin: 0;
      font-size: var(--fs-12);
      line-height: 1.5;
      color: var(--code-text-strong);
      max-height: 420px;
      overflow-y: auto;
    }
    .panel.error {
      color: var(--diff-remove-text);
      border-color: var(--danger);
    }
    /* F9-11: a linkified bare URL in a plain-text error panel. */
    .panel a {
      color: inherit;
      text-decoration: underline;
    }

    .running-note {
      font-size: var(--fs-12);
      color: var(--text-muted);
    }
  `,
})
export class ToolPartComponent {
  private readonly i18n = inject(I18nService);
  private readonly prefs = inject(UiPrefsStore);
  private readonly toolSafety = inject(ToolSafetyStore);
  private readonly liveTasks = inject(TaskProgressStore);
  private readonly session = inject(ChatSessionStore);
  private readonly menus = inject(ContextMenuService);
  readonly t = this.i18n.t.bind(this.i18n);

  readonly part = input.required<Part>();
  /**
   * Ordinal of this tool call within its message. No longer affects the
   * default open state (F6-1b: every call starts collapsed) - kept for
   * numbering/debugging and to stay a stable input for callers.
   */
  readonly toolIndex = input(-1);
  /** Task name/ID → childSessionID map, passed down from the chat view. */
  readonly taskLinks = input<Map<string, string>>(new Map());

  /**
   * Default open state (F6-1b): every call starts collapsed unless the
   * "expand tool calls by default" preference is on, in which case every
   * call starts expanded. A user toggle overrides the default until the
   * preference changes.
   */
  readonly detailsOpen = linkedSignal(() => this.prefs.expandToolCallsByDefault());

  private readonly toolPart = computed(() => this.part() as ToolPart);
  private readonly state = computed<ToolState>(() => this.toolPart().state);

  readonly name = computed(() => this.toolPart().name);
  readonly kind = computed(() => this.state().state);
  /** True for the sub-agent delegation tool (`task`). */
  readonly isTask = computed(() => this.toolPart().name === 'task');
  /** True for the parallel fan-out tool (`fleet`). */
  readonly isFleet = computed(() => this.toolPart().name === 'fleet');

  /**
   * WP-DELEGATION: the child task(s) this call spawned, while it is still
   * running. A `task` call is matched by its `name`/`prompt` arguments; a
   * `fleet` call (one per turn, never parallel) shows every live child.
   */
  readonly liveChildren = computed<LiveTaskEntry[]>(() => {
    const sessionID = this.session.meta()?.id;
    if (this.isTask()) {
      // A background `task` call completes at once while its child keeps
      // running: follow the child (by the returned taskID, else by the
      // call's name/prompt) for as long as it is queued/running.
      const structured = this.completed()?.structured as TaskLink | undefined;
      const byId = structured?.taskID ? this.liveTasks.byTaskID(structured.taskID) : null;
      const match =
        byId ??
        this.liveTasks.matchTaskCall(
          this.state().input as Record<string, unknown> | undefined,
          sessionID,
        );
      return match && (match.status === 'queued' || match.status === 'running') ? [match] : [];
    }
    if (this.kind() !== 'running') {
      return [];
    }
    if (this.isFleet() || this.name() === 'task_wait') {
      // One fleet call per turn (never parallel) / a blocking wait: every
      // live child of this session belongs to it.
      return sessionID ? this.liveTasks.liveForSession(sessionID) : [];
    }
    return [];
  });

  /** Display name for the delegated task (from structured metadata or input). */
  readonly taskName = computed(() => {
    const completed = this.completed();
    const structured = completed?.structured as TaskLink | undefined;
    if (structured?.name) {
      return structured.name;
    }
    const input = this.state().input as Record<string, unknown> | undefined;
    const name = input?.['name'];
    if (typeof name === 'string' && name.trim()) {
      return name.trim();
    }
    const agent = input?.['agent'];
    if (typeof agent === 'string' && agent.trim()) {
      return agent.trim();
    }
    return structured?.agent ?? 'code';
  });

  /** Child session ID for a task link (from structured metadata or the parent map). */
  readonly taskLink = computed<string | null>(() => {
    const completed = this.completed();
    const structured = completed?.structured as TaskLink | undefined;
    if (structured?.childSessionID) {
      return structured.childSessionID;
    }
    // Fall back to the parent-provided name→id map.
    const name = this.taskName();
    return this.taskLinks().get(name) ?? null;
  });

  /**
   * The child link for the bar's navigational affordance. Only non-null
   * for `task` calls (not `fleet`) with a resolved child session id.
   */
  readonly childLink = computed<string | null>(() => (this.isTask() ? this.taskLink() : null));

  /** `path` argument, shown as the diff block's title when present. */
  readonly filePath = computed(() => {
    const input = this.state().input as Record<string, unknown> | undefined;
    const path = input?.['path'] ?? input?.['file'] ?? input?.['file_path'];
    return typeof path === 'string' ? path : '';
  });

  /**
   * F7-7 safety category for the header dot: the engine-stamped category,
   * else (historical part) the category the engine reports for the tool
   * name now, else `uncategorized`.
   */
  readonly safety = computed<SafetyCategory>(() =>
    safetyCategory(this.toolPart(), (name) => this.toolSafety.categoryOf(name)),
  );
  /** "<category label> · <legend>" tooltip on the dot. */
  readonly safetyTitle = computed(() => safetyLegend(this.t, this.safety()));

  readonly inputText = computed(() => prettyJson(this.state().input));
  readonly summary = computed(() => toolCallPreview(this.name(), this.state().input));
  /** RUNNING/COMPLETED/FAILED (uppercased by CSS) - `error` reads as "failed". */
  readonly stateLabel = computed(() => (this.kind() === 'error' ? 'failed' : this.kind()));
  /** Appended to the collapsed preview once a call has completed, e.g. " · 1.2 kB". */
  readonly sizeSuffix = computed(() => {
    const bytes = this.outputText().length;
    return this.kind() === 'completed' && bytes > 0 ? ` · ${formatBytes(bytes)}` : '';
  });

  private readonly completed = computed<ToolStateCompleted | null>(() =>
    this.state().state === 'completed' ? (this.state() as ToolStateCompleted) : null,
  );
  private readonly failed = computed<ToolStateError | null>(() =>
    this.state().state === 'error' ? (this.state() as ToolStateError) : null,
  );

  readonly isExternal = computed(() => !!(this.toolPart() as ToolPart).external);
  readonly outputText = computed(() => this.completed()?.output ?? '');
  readonly errorText = computed(() => this.failed()?.error ?? '');
  /** F9-11: `errorText`, escaped and with any bare http(s) URL linkified -
   *  plain text, no markdown (it is a raw tool/engine error message). */
  readonly errorHtml = computed(() => escapeAndLinkify(this.errorText()));

  /** Which copy button was just used ("copied" glyph until the timer resets it). */
  readonly copiedKind = signal<'input' | 'output' | null>(null);
  /** Raw shell command of a `bash` call ('' for any other tool). */
  private readonly commandText = computed(() => {
    const input = this.state().input as Record<string, unknown> | undefined;
    const command = input?.['command'];
    return this.name() === 'bash' && typeof command === 'string' ? command : '';
  });
  /** What the arguments' copy button copies: the raw command, else the args JSON. */
  readonly inputCopyText = computed(() => this.commandText() || this.inputText());
  readonly inputCopyLabel = computed(() =>
    this.commandText() ? this.t('ctx.copyCommand') : this.t('ctx.copyToolInput'),
  );

  private copyResetTimer: ReturnType<typeof setTimeout> | null = null;
  private destroyed = false;

  constructor() {
    this.menus.register(CHAT_TOOL_PROVIDER);
    inject(DestroyRef).onDestroy(() => {
      this.destroyed = true;
      if (this.copyResetTimer !== null) {
        clearTimeout(this.copyResetTimer);
      }
    });
  }

  /** Copy `text` (the raw string, never the highlighted DOM) and flash the glyph. */
  async copy(kind: 'input' | 'output', text: string): Promise<void> {
    const ok = await this.menus.copyText(text);
    if (!ok || this.destroyed) {
      return;
    }
    this.copiedKind.set(kind);
    if (this.copyResetTimer !== null) {
      clearTimeout(this.copyResetTimer);
    }
    this.copyResetTimer = setTimeout(() => {
      this.copyResetTimer = null;
      this.copiedKind.set(null);
    }, COPY_FEEDBACK_MS);
  }

  /** Payload for the `chat.tool` context menu (copy output / input). */
  readonly toolMenuData = computed<ChatToolPayload>(() => ({
    toolName: this.name(),
    title: this.summary(),
    output: this.outputText() || this.errorText(),
    actions: {
      copyOutput: () => void this.menus.copyText(this.outputText() || this.errorText()),
      copyInput: () => void this.menus.copyText(this.inputText()),
    },
  }));
}
