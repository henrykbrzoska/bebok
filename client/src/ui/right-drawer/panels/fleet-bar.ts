/**
 * Fleet indicator bar at the top of the right-drawer Agents panel.
 *
 * Shows whether the open session can fan out to the fleet right now (and why
 * not), the member count and concurrency slots, and - when the engine reports
 * something repairable - a revive action (`POST /session/{id}/fleet/revive`):
 * config reload, missing delegation tools, stale children, leaked slots, or a
 * switch to the orchestrator agent. Clicking the summary expands the roster.
 */

import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';

import { FleetReason } from '../../../core/engine.dtos';
import { I18nService } from '../../../i18n/i18n.service';
import { MessageKey } from '../../../i18n';
import { ToastStore } from '../../toast/toast.store';
import { FleetStatusStore } from '../fleet-status.store';

const REASON_LABEL: Record<FleetReason, MessageKey> = {
  ok: 'fleet.reason.ok',
  subagent: 'fleet.reason.subagent',
  notOrchestrator: 'fleet.reason.notOrchestrator',
  cli: 'fleet.reason.cli',
  disabled: 'fleet.reason.disabled',
  noMembers: 'fleet.reason.noMembers',
  toolDisabled: 'fleet.reason.toolDisabled',
  toolMissing: 'fleet.reason.toolMissing',
};

@Component({
  selector: 'app-fleet-bar',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    @if (fleet.status(); as s) {
      <div class="fleet" [attr.data-state]="fleet.indicator()" data-testid="fleet-bar">
        <div class="head">
          <button
            type="button"
            class="summary"
            data-testid="fleet-toggle"
            [attr.aria-expanded]="expanded()"
            [title]="t(reasonKey())"
            (click)="expanded.set(!expanded())"
          >
            <span class="dot" aria-hidden="true"></span>
            <span class="label">{{ t('fleet.title') }}:</span>
            <span class="state">{{ s.available ? t('fleet.available') : t('fleet.unavailable') }}</span>
            @if (s.members.length > 0) {
              <span class="meta">· {{ t('fleet.members', { count: s.members.length }) }}</span>
            }
            @if (s.available || s.slotsHeld > 0) {
              <span class="meta" [title]="t('fleet.slotsHint')">
                · {{ s.slotsHeld }}/{{ s.maxConcurrent }}
              </span>
            }
          </button>
          @if (s.canRevive) {
            <button
              type="button"
              class="revive"
              data-testid="fleet-revive"
              [disabled]="fleet.reviving() || (switchesAgent() && s.parentRunning)"
              [title]="switchesAgent() ? t('fleet.switchHint') : t('fleet.reviveHint')"
              (click)="revive()"
            >
              {{
                fleet.reviving()
                  ? t('fleet.reviving')
                  : switchesAgent()
                    ? t('fleet.switch')
                    : t('fleet.revive')
              }}
            </button>
          }
        </div>
        @if (!s.available) {
          <div class="reason">{{ t(reasonKey()) }}</div>
        } @else if (s.stale > 0) {
          <div class="reason warn">{{ t('fleet.stale', { count: s.stale }) }}</div>
        }
        @if (expanded() && s.members.length > 0) {
          <ul class="roster" data-testid="fleet-roster">
            @for (m of s.members; track m.name) {
              <li [class.unlisted]="!m.modelListed">
                <span class="m-name">{{ m.name }}</span>
                <span class="m-agent">{{ m.agent }}</span>
                @if (m.model) {
                  <span
                    class="m-model"
                    [title]="m.modelListed ? m.model : t('fleet.modelUnlisted')"
                    >{{ m.modelListed ? m.model : m.model + ' ⚠' }}</span
                  >
                }
              </li>
            }
          </ul>
        }
      </div>
    }
  `,
  styles: [
    `
      .fleet {
        margin: var(--space-8) var(--space-10) 0;
        padding: var(--space-6) var(--space-8);
        border: 1px solid var(--border);
        border-radius: var(--radius-control-sm);
        background: var(--surface-2);
        font-size: var(--fs-11);
        display: flex;
        flex-direction: column;
        gap: 3px;
      }

      .head {
        display: flex;
        align-items: center;
        gap: var(--space-6);
        min-width: 0;
      }

      .summary {
        flex: 1 1 auto;
        min-width: 0;
        display: flex;
        align-items: center;
        gap: 5px;
        padding: 0;
        border: 0;
        background: transparent;
        color: inherit;
        font: inherit;
        text-align: left;
        cursor: pointer;
        white-space: nowrap;
        overflow: hidden;
      }

      .dot {
        flex: none;
        width: 7px;
        height: 7px;
        border-radius: 50%;
        background: var(--text-faint);
      }

      .fleet[data-state='ok'] .dot {
        background: var(--success);
      }

      .fleet[data-state='warn'] .dot {
        background: var(--warning);
      }

      .fleet[data-state='down'] .dot {
        background: var(--danger);
      }

      .fleet[data-state='down'] {
        border-color: color-mix(in srgb, var(--danger) 45%, var(--border));
      }

      .label {
        color: var(--text-muted);
      }

      .state {
        font-weight: 600;
        color: var(--text);
      }

      .meta {
        color: var(--text-faint);
      }

      .reason {
        color: var(--text-faint);
        line-height: 1.35;
      }

      .fleet[data-state='down'] .reason {
        color: var(--danger);
      }

      .reason.warn {
        color: var(--warning);
      }

      .revive {
        flex: none;
        padding: 1px 8px;
        font-size: 10.5px;
        line-height: 1.5;
        color: var(--accent);
        background: var(--surface);
        border: 1px solid var(--accent);
        border-radius: var(--radius-bubble);
        cursor: pointer;
      }

      .revive:disabled {
        opacity: 0.55;
        cursor: default;
      }

      .roster {
        list-style: none;
        margin: 2px 0 0;
        padding: 3px 0 0;
        border-top: 1px dashed var(--border);
        display: flex;
        flex-direction: column;
        gap: 1px;
      }

      .roster li {
        display: flex;
        gap: var(--space-6);
        min-width: 0;
        color: var(--text-faint);
      }

      .m-name {
        color: var(--text);
        flex: none;
      }

      .m-agent {
        font-family: var(--font-mono);
        color: var(--accent);
        flex: none;
      }

      .m-model {
        font-family: var(--font-mono);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        min-width: 0;
      }

      .roster li.unlisted .m-model {
        color: var(--warning);
      }
    `,
  ],
})
export class FleetBar {
  private readonly i18n = inject(I18nService);
  private readonly toast = inject(ToastStore);
  readonly fleet = inject(FleetStatusStore);

  readonly t = this.i18n.t.bind(this.i18n);
  readonly expanded = signal(false);

  readonly reasonKey = computed<MessageKey>(
    () => REASON_LABEL[this.fleet.status()?.reason ?? 'ok'] ?? 'fleet.reason.ok',
  );

  /** The revive action for a non-orchestrator session is the agent switch. */
  readonly switchesAgent = computed(() => this.fleet.status()?.reason === 'notOrchestrator');

  async revive(): Promise<void> {
    try {
      const r = await this.fleet.revive(this.switchesAgent());
      if (!r) {
        return;
      }
      const parts: string[] = [];
      if (r.agentSwitched) {
        parts.push(this.t('fleet.done.switched'));
      }
      if (r.toolsRestored) {
        parts.push(this.t('fleet.done.tools'));
      }
      if (r.staleChildren > 0) {
        parts.push(this.t('fleet.done.stale', { count: r.staleChildren }));
      }
      if (r.slotsFreed > 0) {
        parts.push(this.t('fleet.done.slots', { count: r.slotsFreed }));
      }
      const head = r.status.available ? this.t('fleet.done.ok') : this.t('fleet.done.still');
      this.toast.show(parts.length ? `${head} ${parts.join(', ')}` : head, {
        kind: r.status.available ? 'success' : 'warning',
      });
    } catch (e) {
      this.toast.show(`${this.t('fleet.done.failed')} ${String(e)}`, { kind: 'danger' });
    }
  }
}
