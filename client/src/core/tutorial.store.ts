
import { Injectable, inject } from '@angular/core';
import { Router } from '@angular/router';
import { GuidedTourService, GuidedTourStep } from '@pantarey.io/ngx-guided-tour-lite';

import { I18nService } from '../i18n/i18n.service';
import { MessageKey } from '../i18n/en';
import { UiPrefsStore } from './ui-prefs.store';

export const TUTORIAL_DONE_KEY = 'bebok.ui.tutorial.done';

const EXISTING_USER_PREFIXES = ['bebok.ui.', 'bebok.lang', 'bebok.openSessions', 'bebok.sessionDrafts'];

/** Settings rail tabs the tour visits (a subset of `SettingsTab`). */
export type TutorialSettingsTab = 'general' | 'providers' | 'agents' | 'tools' | 'skills';

export interface TutorialStepDef {
  target: string;
  side: NonNullable<GuidedTourStep['side']>;
  titleKey: MessageKey;
  bodyKey: MessageKey;
  settings?: { tab: TutorialSettingsTab; agent?: string };
  models?: 'yes' | 'no';
}

export const TUTORIAL_STEPS: readonly TutorialStepDef[] = [
  { target: 'brand', side: 'right', titleKey: 'tutorial.welcome.title', bodyKey: 'tutorial.welcome.body' },
  { target: 'project', side: 'right', titleKey: 'tutorial.project.title', bodyKey: 'tutorial.project.body' },
  { target: 'new-session', side: 'right', titleKey: 'tutorial.newSession.title', bodyKey: 'tutorial.newSession.body' },
  { target: 'sessions', side: 'right', titleKey: 'tutorial.sessions.title', bodyKey: 'tutorial.sessions.body' },
  { target: 'palette', side: 'right', titleKey: 'tutorial.palette.title', bodyKey: 'tutorial.palette.body' },
  { target: 'nav', side: 'right', titleKey: 'tutorial.nav.title', bodyKey: 'tutorial.nav.body' },
  { target: 'version', side: 'bottom', titleKey: 'tutorial.version.title', bodyKey: 'tutorial.version.body' },
  { target: 'panels', side: 'bottom', titleKey: 'tutorial.panels.title', bodyKey: 'tutorial.panels.body' },
  { target: 'settings', side: 'right', titleKey: 'tutorial.settings.title', bodyKey: 'tutorial.settings.body' },
  { target: 'provider-list', side: 'right', settings: { tab: 'providers' }, titleKey: 'tutorial.providers.title', bodyKey: 'tutorial.providers.body' },
  { target: 'provider-save', side: 'top', settings: { tab: 'providers' }, titleKey: 'tutorial.providerSave.title', bodyKey: 'tutorial.providerSave.body' },
  { target: 'provider-test', side: 'top', settings: { tab: 'providers' }, titleKey: 'tutorial.providerTest.title', bodyKey: 'tutorial.providerTest.body' },
  { target: 'cli-card', side: 'top', settings: { tab: 'providers' }, titleKey: 'tutorial.cliAgents.title', bodyKey: 'tutorial.cliAgents.body' },
  { target: 'agent-list', side: 'right', settings: { tab: 'agents', agent: 'code' }, titleKey: 'tutorial.agentTypes.title', bodyKey: 'tutorial.agentTypes.body' },
  { target: 'agent-list', side: 'right', settings: { tab: 'agents', agent: 'code' }, models: 'no', titleKey: 'tutorial.agentsNoModels.title', bodyKey: 'tutorial.agentsNoModels.body' },
  { target: 'agent-model', side: 'bottom', settings: { tab: 'agents', agent: 'code' }, models: 'yes', titleKey: 'tutorial.agentCode.title', bodyKey: 'tutorial.agentCode.body' },
  { target: 'agent-model', side: 'bottom', settings: { tab: 'agents', agent: 'ask' }, models: 'yes', titleKey: 'tutorial.agentAsk.title', bodyKey: 'tutorial.agentAsk.body' },
  { target: 'agent-model', side: 'bottom', settings: { tab: 'agents', agent: 'plan' }, models: 'yes', titleKey: 'tutorial.agentPlan.title', bodyKey: 'tutorial.agentPlan.body' },
  { target: 'agent-model', side: 'bottom', settings: { tab: 'agents', agent: 'orchestrator' }, models: 'yes', titleKey: 'tutorial.orchestratorModel.title', bodyKey: 'tutorial.orchestratorModel.body' },
  { target: 'fleet-card', side: 'top', settings: { tab: 'agents', agent: 'orchestrator' }, models: 'yes', titleKey: 'tutorial.orchestrator.title', bodyKey: 'tutorial.orchestrator.body' },
  { target: 'fleet-add', side: 'top', settings: { tab: 'agents', agent: 'orchestrator' }, models: 'yes', titleKey: 'tutorial.fleetAdd.title', bodyKey: 'tutorial.fleetAdd.body' },
  { target: 'fleet-save', side: 'top', settings: { tab: 'agents', agent: 'orchestrator' }, models: 'yes', titleKey: 'tutorial.fleetSave.title', bodyKey: 'tutorial.fleetSave.body' },
  { target: 'delegation', side: 'top', settings: { tab: 'agents', agent: 'orchestrator' }, models: 'yes', titleKey: 'tutorial.delegation.title', bodyKey: 'tutorial.delegation.body' },
  { target: 'settings-tab-tools', side: 'right', settings: { tab: 'tools' }, titleKey: 'tutorial.tools.title', bodyKey: 'tutorial.tools.body' },
  { target: 'settings-tab-skills', side: 'right', settings: { tab: 'skills' }, titleKey: 'tutorial.skills.title', bodyKey: 'tutorial.skills.body' },
  { target: 'code-features', side: 'top', settings: { tab: 'general' }, titleKey: 'tutorial.codeIntel.title', bodyKey: 'tutorial.codeIntel.body' },
  { target: 'tutorial-btn', side: 'bottom', settings: { tab: 'providers' }, titleKey: 'tutorial.replay.title', bodyKey: 'tutorial.replay.body' },
];

export function tourSelector(target: string): string {
  return `[data-tour="${target}"]`;
}

function waitForElement(selector: string, timeoutMs: number): Promise<Element | null> {
  return new Promise((resolve) => {
    const start = Date.now();
    const tick = () => {
      const el = document.querySelector(selector);
      if (el || Date.now() - start >= timeoutMs) {
        resolve(el);
        return;
      }
      setTimeout(tick, 100);
    };
    tick();
  });
}

interface ShowStepHost {
  showStep(index: number): Promise<void>;
}

@Injectable({ providedIn: 'root' })
export class TutorialStore {
  private readonly tour = inject(GuidedTourService);
  private readonly i18n = inject(I18nService);
  private readonly prefs = inject(UiPrefsStore);
  private readonly router = inject(Router);

  readonly active = this.tour.active;

  private defs: TutorialStepDef[] | null = null;
  private origin: string | null = null;
  private away = false;
  private lastIndex = -1;

  constructor() {
    this.hookShowStep();
  }

  shouldAutoStart(): boolean {
    try {
      if (localStorage.getItem(TUTORIAL_DONE_KEY) !== null) {
        return false;
      }
      for (let i = 0; i < localStorage.length; i++) {
        const key = localStorage.key(i) ?? '';
        if (EXISTING_USER_PREFIXES.some((p) => key.startsWith(p))) {
          return false;
        }
      }
      return true;
    } catch {
      return false;
    }
  }

  maybeAutoStart(): void {
    if (this.shouldAutoStart()) {
      this.start();
    }
  }

  start(): void {
    if (this.tour.active()) {
      return;
    }
    this.prefs.setSidebarExpanded(true);
    setTimeout(() => this.launch(), 50);
  }

  markDone(): void {
    try {
      localStorage.setItem(TUTORIAL_DONE_KEY, 'true');
    } catch {
    }
  }

  planSteps(root: ParentNode = document): TutorialStepDef[] {
    const present = (target: string) => root.querySelector(tourSelector(target)) !== null;
    const settingsReachable = present('settings');
    return TUTORIAL_STEPS.filter((s) => (s.settings ? settingsReachable : present(s.target)));
  }

  toTourSteps(defs: readonly TutorialStepDef[]): GuidedTourStep[] {
    const t = this.i18n.t.bind(this.i18n);
    return defs.map((s) => ({
      selector: tourSelector(s.target),
      side: s.side,
      text: { en: { title: t(s.titleKey), description: t(s.bodyKey) } },
    }));
  }

  private launch(): void {
    if (this.tour.active()) {
      return;
    }
    const defs = this.planSteps();
    if (defs.length === 0) {
      return;
    }
    this.defs = defs;
    this.origin = this.router.url;
    this.away = false;
    this.lastIndex = -1;
    const t = this.i18n.t.bind(this.i18n);
    this.tour.startTour({
      options: {
        overlayOpacity: 0.55,
        showProgress: true,
        stagePadding: 6,
        stageRadius: 8,
        locale: 'en',
        labels: {
          prev: t('tutorial.prev'),
          next: t('tutorial.next'),
          done: t('tutorial.done'),
          close: t('tutorial.close'),
        },
      },
      steps: this.toTourSteps(defs),
      onComplete: () => {
        this.defs = null;
        this.markDone();
      },
    });
  }

  private hookShowStep(): void {
    const host = this.tour as unknown as Partial<ShowStepHost>;
    const original = host.showStep;
    if (typeof original !== 'function') {
      console.warn('[tutorial] guided-tour showStep not found - steps will not navigate');
      return;
    }
    host.showStep = async (index: number): Promise<void> => {
      const defs = this.defs;
      if (!defs) {
        return original.call(host, index);
      }
      const step = this.lastIndex > index ? -1 : 1;
      let i = index;
      while (i >= 0 && i < defs.length) {
        await this.openScreen(defs[i]);
        if (!this.tour.active() || this.defs !== defs) {
          return;
        }
        if (await this.applies(defs[i])) {
          break;
        }
        i += step;
      }
      if (i < 0) {
        i = Math.max(this.lastIndex, 0);
      }
      this.lastIndex = i;
      return original.call(host, i);
    };
  }

  private async openScreen(def: TutorialStepDef): Promise<void> {
    let navigated = false;
    if (def.settings) {
      navigated = await this.router.navigate(['/settings'], {
        queryParams: { tab: def.settings.tab, agent: def.settings.agent ?? null, provider: null },
        queryParamsHandling: 'merge',
      });
      this.away = true;
    } else if (this.away && this.origin !== null) {
      navigated = await this.router.navigateByUrl(this.origin);
      this.away = false;
    }
    if (navigated) {
      await new Promise((r) => setTimeout(r, 150));
    }
  }

  private async applies(def: TutorialStepDef): Promise<boolean> {
    if (!def.models) {
      return true;
    }
    const list = await waitForElement(tourSelector('agent-list'), 5000);
    const hasModels = list?.getAttribute('data-tour-models') === 'yes';
    return def.models === 'yes' ? hasModels : !hasModels;
  }
}
