/**
 * First-run tutorial: a spotlight tour over the app shell and Settings,
 * driven by `@pantarey.io/ngx-guided-tour-lite` (zero-dependency,
 * signal-based).
 *
 * Targets are `[data-tour="<id>"]` attributes on existing elements. The
 * library has no "before step" hook, so `showStep` (the single path every
 * Next / Back / keyboard move goes through) is wrapped: before a step is
 * shown the tour opens the screen it lives on - `/settings?tab=&agent=` for
 * the Settings walkthrough, the screen the tour started on for the shell
 * steps - and skips steps that do not apply (the model / orchestrator steps
 * need a provider with models). The library then waits for the element.
 *
 * Navigation goes through the router, never through synthetic clicks: the
 * library closes the tour on any click outside the highlighted element.
 *
 * Auto-start: once, on a fresh install. `bebok.ui.tutorial.done` records
 * that the tour was finished or dismissed (the library calls `onComplete`
 * for Done, Escape, the close button and a click outside alike). Users who
 * upgrade from a release without the tour already have other `bebok.*`
 * keys and are not interrupted; they can start it from the topbar `?`
 * button or the command palette.
 */

import { Injectable, inject } from '@angular/core';
import { Router } from '@angular/router';
import { GuidedTourService, GuidedTourStep } from '@pantarey.io/ngx-guided-tour-lite';

import { I18nService } from '../i18n/i18n.service';
import { MessageKey } from '../i18n/en';
import { UiPrefsStore } from './ui-prefs.store';

export const TUTORIAL_DONE_KEY = 'bebok.ui.tutorial.done';

/** Keys whose presence means the app was used before the tour existed. */
const EXISTING_USER_PREFIXES = ['bebok.ui.', 'bebok.lang', 'bebok.openSessions', 'bebok.sessionDrafts'];

/** Settings rail tabs the tour visits (a subset of `SettingsTab`). */
export type TutorialSettingsTab = 'general' | 'providers' | 'agents' | 'tools' | 'skills';

export interface TutorialStepDef {
  /** `data-tour` id of the highlighted element. */
  target: string;
  side: NonNullable<GuidedTourStep['side']>;
  titleKey: MessageKey;
  bodyKey: MessageKey;
  /**
   * Settings screen the step lives on; the tour opens it first. Steps
   * without it are shell steps, shown on the screen the tour started on.
   */
  settings?: { tab: TutorialSettingsTab; agent?: string };
  /**
   * `yes`: only when agents can pick a model (a provider with models is
   * saved); `no`: only when they cannot. Absent: always.
   */
  models?: 'yes' | 'no';
}

export const TUTORIAL_STEPS: readonly TutorialStepDef[] = [
  // Shell (sidebar + topbar).
  { target: 'brand', side: 'right', titleKey: 'tutorial.welcome.title', bodyKey: 'tutorial.welcome.body' },
  { target: 'project', side: 'right', titleKey: 'tutorial.project.title', bodyKey: 'tutorial.project.body' },
  { target: 'new-session', side: 'right', titleKey: 'tutorial.newSession.title', bodyKey: 'tutorial.newSession.body' },
  { target: 'sessions', side: 'right', titleKey: 'tutorial.sessions.title', bodyKey: 'tutorial.sessions.body' },
  { target: 'palette', side: 'right', titleKey: 'tutorial.palette.title', bodyKey: 'tutorial.palette.body' },
  { target: 'nav', side: 'right', titleKey: 'tutorial.nav.title', bodyKey: 'tutorial.nav.body' },
  { target: 'version', side: 'bottom', titleKey: 'tutorial.version.title', bodyKey: 'tutorial.version.body' },
  { target: 'panels', side: 'bottom', titleKey: 'tutorial.panels.title', bodyKey: 'tutorial.panels.body' },
  { target: 'settings', side: 'right', titleKey: 'tutorial.settings.title', bodyKey: 'tutorial.settings.body' },
  // Settings → Providers.
  { target: 'provider-list', side: 'right', settings: { tab: 'providers' }, titleKey: 'tutorial.providers.title', bodyKey: 'tutorial.providers.body' },
  { target: 'provider-save', side: 'top', settings: { tab: 'providers' }, titleKey: 'tutorial.providerSave.title', bodyKey: 'tutorial.providerSave.body' },
  { target: 'provider-test', side: 'top', settings: { tab: 'providers' }, titleKey: 'tutorial.providerTest.title', bodyKey: 'tutorial.providerTest.body' },
  { target: 'cli-card', side: 'top', settings: { tab: 'providers' }, titleKey: 'tutorial.cliAgents.title', bodyKey: 'tutorial.cliAgents.body' },
  // Settings → Agents: per-agent models and the orchestrator's fleet.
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
  // Settings → Tools, Skills, General (code intelligence).
  { target: 'settings-tab-tools', side: 'right', settings: { tab: 'tools' }, titleKey: 'tutorial.tools.title', bodyKey: 'tutorial.tools.body' },
  { target: 'settings-tab-skills', side: 'right', settings: { tab: 'skills' }, titleKey: 'tutorial.skills.title', bodyKey: 'tutorial.skills.body' },
  { target: 'code-features', side: 'top', settings: { tab: 'general' }, titleKey: 'tutorial.codeIntel.title', bodyKey: 'tutorial.codeIntel.body' },
  // Finish on Providers - the place a new user starts from.
  { target: 'tutorial-btn', side: 'bottom', settings: { tab: 'providers' }, titleKey: 'tutorial.replay.title', bodyKey: 'tutorial.replay.body' },
];

export function tourSelector(target: string): string {
  return `[data-tour="${target}"]`;
}

/** Resolve once `selector` matches, or with `null` after `timeoutMs`. */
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

/** The library's private step entry point (wrapped, see the file header). */
interface ShowStepHost {
  showStep(index: number): Promise<void>;
}

@Injectable({ providedIn: 'root' })
export class TutorialStore {
  private readonly tour = inject(GuidedTourService);
  private readonly i18n = inject(I18nService);
  private readonly prefs = inject(UiPrefsStore);
  private readonly router = inject(Router);

  /** Whether the tour is on screen right now. */
  readonly active = this.tour.active;

  /** Step definitions of the running tour, index-aligned with its steps. */
  private defs: TutorialStepDef[] | null = null;
  /** URL the tour started on; shell steps are shown there. */
  private origin: string | null = null;
  /** Whether the tour itself navigated away from `origin`. */
  private away = false;
  /** Index of the last step handed to the library (move direction). */
  private lastIndex = -1;

  constructor() {
    this.hookShowStep();
  }

  /** True on a fresh install that has not seen (or dismissed) the tour. */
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

  /** Start the tour on a fresh install; no-op otherwise. */
  maybeAutoStart(): void {
    if (this.shouldAutoStart()) {
      this.start();
    }
  }

  /**
   * Start (or restart) the tour. The sidebar targets exist only in the
   * expanded sidebar, so it is expanded first and the DOM gets a moment
   * to render before the step list is filtered.
   */
  start(): void {
    if (this.tour.active()) {
      return;
    }
    this.prefs.setSidebarExpanded(true);
    setTimeout(() => this.launch(), 50);
  }

  /** Record the tour as seen (finished or dismissed). */
  markDone(): void {
    try {
      localStorage.setItem(TUTORIAL_DONE_KEY, 'true');
    } catch {
      /* storage unavailable - the tour may show again next launch */
    }
  }

  /**
   * The steps of a tour started now. Shell steps need their element in the
   * DOM; Settings steps are kept when the Settings nav item is there (the
   * tour opens Settings itself).
   */
  planSteps(root: ParentNode = document): TutorialStepDef[] {
    const present = (target: string) => root.querySelector(tourSelector(target)) !== null;
    const settingsReachable = present('settings');
    return TUTORIAL_STEPS.filter((s) => (s.settings ? settingsReachable : present(s.target)));
  }

  /** Library form of step definitions. */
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
        // Text is already translated by `t()`; the library only looks it up.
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

  /**
   * Wrap the library's `showStep` so each step first opens its screen and
   * inapplicable steps are skipped in the direction of travel. Without the
   * method (a library update renamed it) the tour still runs, it just does
   * not navigate.
   */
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
        // Moving back past the first applicable step: stay where we were.
        i = Math.max(this.lastIndex, 0);
      }
      this.lastIndex = i;
      return original.call(host, i);
    };
  }

  /** Navigate to the screen of `def` (no-op when already there). */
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
      // Let the new tab / selection render before the library measures it.
      await new Promise((r) => setTimeout(r, 150));
    }
  }

  /** Whether `def` applies; the `models` condition reads the Agents tab. */
  private async applies(def: TutorialStepDef): Promise<boolean> {
    if (!def.models) {
      return true;
    }
    const list = await waitForElement(tourSelector('agent-list'), 5000);
    const hasModels = list?.getAttribute('data-tour-models') === 'yes';
    return def.models === 'yes' ? hasModels : !hasModels;
  }
}
