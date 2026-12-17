import { Component, computed, inject, input, linkedSignal } from '@angular/core';

import { Message, SafetyResolver, ToolStateKind } from '../../../core/engine.dtos';
import { formatMs } from '../../../core/format';
import { I18nService } from '../../../i18n/i18n.service';
import { ToolSafetyStore } from '../../../core/tool-safety.store';
import { UiPrefsStore } from '../../../core/ui-prefs.store';
import { isCapacitorShell } from '../../../core/transport.strategy';
import {
  GroupRow,
  RenderedPart,
  SafetyCounts,
  ToolGroupComponent,
  summarizeToolRun,
} from './tool-group';

/** Everything `ToolRunRowComponent` needs, pre-computed from the merged turns. */
export interface ToolRunSummary {
  key: string;
  rows: GroupRow[];
  state: ToolStateKind;
  names: string;
  count: number;
  /** F7-7 per-category safety counts for the group header's dot cluster. */
  safety: SafetyCounts;
  tokensIn: number;
  tokensOut: number;
  cost: number | null;
}

/** F6-1c: fold a run of >= 2 consecutive tool-only assistant turns (no text */
export function buildToolRun(
  messages: readonly Message[],
  resolve?: SafetyResolver,
): ToolRunSummary {
  const rows: GroupRow[] = [];
  const toolRows: RenderedPart[] = [];
  let tokensIn = 0;
  let tokensOut = 0;
  let cost: number | null = null;
  let toolIndex = -1;

  for (const message of messages) {
    let turnIn = 0;
    let turnOut = 0;
    const turnRows: RenderedPart[] = [];
    for (const part of message.parts) {
      if (part.type === 'usage') {
        turnIn += part.input_tokens;
        turnOut += part.output_tokens;
        if (typeof part.cost === 'number') {
          cost = (cost ?? 0) + part.cost;
        }
        continue;
      }
      const rp: RenderedPart = {
        kind: 'part',
        part,
        toolIndex: part.type === 'tool' ? ++toolIndex : -1,
      };
      turnRows.push(rp);
      if (part.type === 'tool') {
        toolRows.push(rp);
      }
    }
    rows.push({ kind: 'turn', tokensIn: turnIn, tokensOut: turnOut });
    rows.push(...turnRows);
    tokensIn += turnIn;
    tokensOut += turnOut;
  }

  const { state, names, safety } = summarizeToolRun(toolRows, resolve);
  return {
    key: messages[0]?.id ?? '',
    rows,
    state,
    names,
    count: toolRows.length,
    safety,
    tokensIn,
    tokensOut,
    cost,
  };
}

@Component({
  selector: 'app-tool-run-row',
  imports: [ToolGroupComponent],
  host: { '[id]': 'rowId()' },
  template: `
    <div class="assistant-row">
      <div class="label-row" [title]="t('chat.mergedTurns', { n: messages().length })">
        <span class="who">{{ t('chat.assistantLabel') }}</span>
        @if (agentModel()) {
          <span class="model">{{ agentModel() }}</span>
        }
        @if (time()) {
          <span class="time">{{ time() }}</span>
        }
      </div>
      <div class="body">
        <app-tool-group
          [rows]="summary().rows"
          [state]="summary().state"
          [names]="summary().names"
          [count]="summary().count"
          [safety]="summary().safety"
          [open]="open()"
          [taskLinks]="taskLinks()"
          (toggle)="toggle()"
        />
        <div class="usage">
          <span>{{ t('drawer.tokensIn') }} {{ summary().tokensIn }}</span>
          <span>{{ t('drawer.tokensOut') }} {{ summary().tokensOut }}</span>
          @if (summary().cost !== null) {
            <span>· {{ summary().cost }} USD</span>
          }
        </div>
      </div>
    </div>
  `,
  styles: `
    :host {
      display: block;
    }
    .assistant-row {
      display: flex;
      flex-direction: column;
      gap: 3px;
      max-width: 100%;
    }
    .label-row {
      display: flex;
      align-items: baseline;
      gap: var(--space-8);
    }
    .who {
      font-size: var(--fs-11);
      font-weight: 600;
      letter-spacing: var(--label-tracking);
      text-transform: uppercase;
      color: var(--text-faint);
    }
    .model,
    .time {
      font-family: var(--font-mono);
      font-size: var(--fs-11);
      color: var(--text-faint);
    }
    .body {
      font-size: 13px;
      line-height: 1.45;
      color: var(--text);
      display: flex;
      flex-direction: column;
      gap: var(--space-4);
      overflow-wrap: anywhere;
    }
    .usage {
      display: flex;
      gap: 10px;
      font-family: var(--font-mono);
      font-size: var(--fs-11);
      color: var(--text-faint);
      justify-content: flex-end;
      border-top: 1px dashed var(--border);
      margin-top: 6px;
      padding-top: 6px;
    }
  `,
})
export class ToolRunRowComponent {
  private readonly i18n = inject(I18nService);
  private readonly prefs = inject(UiPrefsStore);
  private readonly toolSafety = inject(ToolSafetyStore);
  readonly t = this.i18n.t.bind(this.i18n);

  readonly rowId = input('');
  readonly messages = input.required<Message[]>();
  readonly taskLinks = input<Map<string, string>>(new Map());

  readonly summary = computed<ToolRunSummary>(() =>
    buildToolRun(this.messages(), (name) => this.toolSafety.categoryOf(name)),
  );

  private readonly openOverride = linkedSignal<
    { id: string; expand: boolean },
    boolean | null
  >({
    source: () => ({
      id: this.messages()[0]?.id ?? '',
      expand: this.prefs.expandToolCallsByDefault(),
    }),
    computation: (src, prev) =>
      prev && prev.source.id === src.id && prev.source.expand === src.expand ? prev.value : null,
  });

  /** Collapsed by default on the phone (compact transcript). */
  readonly open = computed(
    () => this.openOverride() ?? (!isCapacitorShell() && this.prefs.expandToolCallsByDefault()),
  );

  toggle(): void {
    this.openOverride.set(!this.open());
  }

  readonly time = computed(() => {
    const created = this.messages()[0]?.meta?.created_at;
    return created ? formatMs(created) : '';
  });
  readonly agentModel = computed(() => {
    const meta = this.messages()[0]?.meta;
    if (!meta?.agent && !meta?.model) {
      return '';
    }
    return [meta?.agent, meta?.model].filter(Boolean).join(' · ');
  });
}
