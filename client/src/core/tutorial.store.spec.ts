/**
 * First-run tutorial: auto-start only on a fresh install, the done flag,
 * and the step list filtered against the DOM before the tour starts.
 */

import { Component } from '@angular/core';
import { TestBed, fakeAsync, tick } from '@angular/core/testing';
import { Router, provideRouter } from '@angular/router';
import { GuidedTourConfig, GuidedTourService } from '@pantarey.io/ngx-guided-tour-lite';

import {
  TUTORIAL_DONE_KEY,
  TUTORIAL_STEPS,
  TutorialStepDef,
  TutorialStore,
  tourSelector,
} from './tutorial.store';
import { UiPrefsStore } from './ui-prefs.store';

describe('TutorialStore', () => {
  let store: TutorialStore;
  let tour: GuidedTourService;
  let host: HTMLElement;

  beforeEach(() => {
    localStorage.clear();
    TestBed.resetTestingModule();
    TestBed.configureTestingModule({});
    store = TestBed.inject(TutorialStore);
    tour = TestBed.inject(GuidedTourService);
    host = document.createElement('div');
    document.body.appendChild(host);
  });

  afterEach(() => {
    host.remove();
    localStorage.clear();
  });

  function addTarget(target: string): void {
    const el = document.createElement('div');
    el.setAttribute('data-tour', target);
    host.appendChild(el);
  }

  it('auto-starts on a fresh install only', () => {
    expect(store.shouldAutoStart()).toBeTrue();

    localStorage.setItem(TUTORIAL_DONE_KEY, 'true');
    expect(store.shouldAutoStart()).toBeFalse();
  });

  it('does not interrupt users upgrading from a release without the tour', () => {
    localStorage.setItem('bebok.ui.shell.sidebarExpanded', 'true');
    expect(store.shouldAutoStart()).toBeFalse();

    localStorage.clear();
    localStorage.setItem('bebok.lang', 'pl');
    expect(store.shouldAutoStart()).toBeFalse();
  });

  it('ignores engine connection keys written on a first browser-mode launch', () => {
    localStorage.setItem('bebok.remote.baseUrl', 'http://127.0.0.1:8787');
    expect(store.shouldAutoStart()).toBeTrue();
  });

  it('markDone records the tour as seen', () => {
    store.markDone();
    expect(localStorage.getItem(TUTORIAL_DONE_KEY)).toBe('true');
  });

  it('keeps shell steps whose target is in the DOM, in order', () => {
    addTarget('tutorial-btn');
    addTarget('brand');

    const defs = store.planSteps(host);

    expect(defs.map((s) => s.target)).toEqual(['brand']);
    const steps = store.toTourSteps(defs);
    expect(steps[0].selector).toBe(tourSelector('brand'));
    expect(steps[0].text?.['en']?.title).toBeTruthy();
    expect(steps[0].text?.['en']?.description).toBeTruthy();
  });

  it('drops the Settings walkthrough when the Settings nav item is missing', () => {
    addTarget('brand');
    expect(store.planSteps(host).some((s) => s.settings)).toBeFalse();
  });

  it('keeps the Settings walkthrough (absent from the DOM) after the Settings nav item', () => {
    addTarget('brand');
    addTarget('settings');

    const defs = store.planSteps(host);
    const navIdx = defs.findIndex((s) => s.target === 'settings');

    expect(navIdx).toBeGreaterThan(0);
    expect(defs.slice(navIdx + 1).every((s) => !!s.settings)).toBeTrue();
    expect(defs.length - navIdx - 1).toBe(TUTORIAL_STEPS.filter((s) => s.settings).length);
    expect(defs[defs.length - 1].target).toBe('tutorial-btn');
  });

  it('covers code, ask, plan and orchestrator only when models are available', () => {
    const agents = TUTORIAL_STEPS.filter((s) => s.models === 'yes').map((s) => s.settings?.agent);
    expect(agents).toContain('code');
    expect(agents).toContain('ask');
    expect(agents).toContain('plan');
    expect(agents).toContain('orchestrator');
    expect(TUTORIAL_STEPS.filter((s) => s.models === 'no').length).toBe(1);
  });

  it('start expands the sidebar and launches the tour; finishing marks it done', fakeAsync(() => {
    const prefs = TestBed.inject(UiPrefsStore);
    prefs.setSidebarExpanded(false);
    addTarget('brand');
    let config: GuidedTourConfig | null = null;
    spyOn(tour, 'startTour').and.callFake((c) => {
      config = c as GuidedTourConfig;
    });

    store.start();
    expect(prefs.sidebarExpanded()).toBeTrue();
    tick(50);

    expect(tour.startTour).toHaveBeenCalledTimes(1);
    expect(config!.steps.length).toBe(1);
    expect(localStorage.getItem(TUTORIAL_DONE_KEY)).toBeNull();

    config!.onComplete?.();
    expect(localStorage.getItem(TUTORIAL_DONE_KEY)).toBe('true');
  }));

  it('maybeAutoStart does nothing once the tour was seen', fakeAsync(() => {
    store.markDone();
    addTarget('brand');
    spyOn(tour, 'startTour');

    store.maybeAutoStart();
    tick(50);

    expect(tour.startTour).not.toHaveBeenCalled();
  }));
});

describe('TutorialStore step navigation', () => {
  @Component({ template: '' })
  class Blank {}

  let store: TutorialStore;
  let tour: GuidedTourService;
  let router: Router;
  let shown: jasmine.Spy;
  let host: HTMLElement;

  const proto = GuidedTourService.prototype as unknown as { showStep(i: number): Promise<void> };
  const show = (i: number) => (tour as unknown as { showStep(i: number): Promise<void> }).showStep(i);

  beforeEach(() => {
    localStorage.clear();
    TestBed.resetTestingModule();
    shown = spyOn(proto, 'showStep').and.resolveTo();
    TestBed.configureTestingModule({
      providers: [provideRouter([{ path: '**', component: Blank }])],
    });
    store = TestBed.inject(TutorialStore);
    tour = TestBed.inject(GuidedTourService);
    router = TestBed.inject(Router);
    host = document.createElement('div');
    document.body.appendChild(host);
    for (const t of ['brand', 'settings']) {
      const el = document.createElement('div');
      el.setAttribute('data-tour', t);
      host.appendChild(el);
    }
    spyOn(tour, 'startTour').and.callFake(() => tour.active.set(true));
  });

  afterEach(() => {
    host.remove();
    tour.active.set(false);
    localStorage.clear();
  });

  function startTour(): TutorialStepDef[] {
    const defs = store.planSteps();
    store.start();
    tick(50);
    return defs;
  }

  function agentList(models: 'yes' | 'no'): void {
    const el = document.createElement('div');
    el.setAttribute('data-tour', 'agent-list');
    el.setAttribute('data-tour-models', models);
    host.appendChild(el);
  }

  it('opens the Settings tab of a step before showing it', fakeAsync(() => {
    const defs = startTour();
    const idx = defs.findIndex((s) => s.target === 'provider-list');

    void show(idx);
    tick(1000);

    expect(router.url).toContain('/settings?');
    expect(router.url).toContain('tab=providers');
    expect(shown).toHaveBeenCalledWith(idx);
  }));

  it('selects the agent of an agent step', fakeAsync(() => {
    agentList('yes');
    const defs = startTour();
    const idx = defs.findIndex((s) => s.settings?.agent === 'plan');

    void show(idx);
    tick(1000);

    expect(router.url).toContain('tab=agents');
    expect(router.url).toContain('agent=plan');
    expect(shown).toHaveBeenCalledWith(idx);
  }));

  it('skips the model and fleet steps without models', fakeAsync(() => {
    agentList('no');
    const defs = startTour();
    const first = defs.findIndex((s) => s.models === 'yes');
    const after = defs.findIndex((s, i) => i > first && !s.models);

    void show(first);
    tick(1000);

    expect(shown).toHaveBeenCalledWith(after);
  }));

  it('skips the no-models hint when models are available', fakeAsync(() => {
    agentList('yes');
    const defs = startTour();
    const hint = defs.findIndex((s) => s.models === 'no');

    void show(hint);
    tick(1000);

    expect(shown).toHaveBeenCalledWith(hint + 1);
    expect(defs[hint + 1].models).toBe('yes');
  }));

  it('returns to the starting screen for a shell step', fakeAsync(() => {
    const defs = startTour();
    const start = router.url;
    void show(defs.findIndex((s) => s.target === 'provider-list'));
    tick(1000);
    expect(router.url).not.toBe(start);

    void show(defs.findIndex((s) => s.target === 'settings'));
    tick(1000);

    expect(router.url).toBe(start);
  }));
});
