import { provideZonelessChangeDetection } from '@angular/core';
import { ComponentFixture, TestBed } from '@angular/core/testing';

import { EngineClient } from '../../core/engine-client.service';
import { ConfigResponse, EngineEvent, LocalModelInfo } from '../../core/engine.dtos';
import { EventsStore } from '../../core/events.store';
import { ToastStore } from '../../ui/toast/toast.store';
import { LocalModelsCard } from './local-models-card';
import { SettingsStore } from './settings.store';

function configResponse(sections?: Record<string, unknown>): ConfigResponse {
  return {
    config: {
      model: 'opencode/glm-4.6',
      provider: 'opencode',
      max_tokens: 4096,
      models: {},
      permission: { rules: [] },
      mcp: {},
      skills: {},
      terminal: {},
      runtimes: {},
      ...(sections ? { ...sections } : {}),
    },
    providers: [],
    skills: [],
    mcp: [],
    agents: [],
    runtimes: { python: '', python3: '', node: '', php: '', docker: '', git: '' },
    scopes: {
      global: { scope: 'global', exists: false, content: '{}' },
      project: { scope: 'project:/tmp/project', exists: false, content: '{}' },
    },
  };
}

function model(overrides: Partial<LocalModelInfo> = {}): LocalModelInfo {
  return {
    id: 'minicpm-v-4.7-1b',
    name: 'MiniCPM-V 4.7 1B',
    model: 'local/minicpm-v-4.7-1b',
    size: 1024 * 1024 * 1024,
    downloaded: 0,
    state: 'not_downloaded',
    ...overrides,
  };
}

class FakeEventsStore {
  private readonly listeners = new Set<(event: EngineEvent) => void>();

  onEvent(listener: (event: EngineEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  publish(event: EngineEvent): void {
    for (const listener of [...this.listeners]) {
      listener(event);
    }
  }

  event(type: string, properties: Record<string, unknown>): void {
    this.publish({ type, directory: '/tmp/project', sessionID: '', properties });
  }
}

describe('LocalModelsCard', () => {
  let fixture: ComponentFixture<LocalModelsCard>;
  let component: LocalModelsCard;
  let engine: EngineClient;
  let events: FakeEventsStore;
  let toasts: ToastStore;
  let models: LocalModelInfo[];

  function el<T extends HTMLElement>(testid: string): T {
    return (fixture.nativeElement as HTMLElement).querySelector<T>(
      `[data-testid="${testid}"]`,
    )!;
  }

  async function setup(
    initial: LocalModelInfo[] = [model()],
    sections?: Record<string, unknown>,
  ): Promise<void> {
    models = initial;
    events = new FakeEventsStore();
    TestBed.resetTestingModule();
    TestBed.configureTestingModule({
      imports: [LocalModelsCard],
      providers: [
        provideZonelessChangeDetection(),
        SettingsStore,
        { provide: EventsStore, useValue: events },
      ],
    });
    engine = TestBed.inject(EngineClient);
    toasts = TestBed.inject(ToastStore);
    toasts.clear();
    spyOn(engine, 'getConfig').and.returnValue(Promise.resolve(configResponse(sections)));
    spyOn(engine, 'listLocalModels').and.callFake(() => Promise.resolve({ models }));
    fixture = TestBed.createComponent(LocalModelsCard);
    component = fixture.componentInstance;
    await component.store.load('/tmp/project');
    await component.refresh();
    fixture.detectChanges();
  }

  afterEach(() => {
    fixture?.destroy();
  });

  it('renders the local model list with state and size', async () => {
    await setup([
      model({ state: 'running', port: 8081, downloaded: 1024 * 1024 * 1024 }),
      model({ id: 'other', name: 'Other', model: 'local/other', state: 'not_downloaded' }),
    ]);

    expect(component.models().length).toBe(2);
    expect(el('model-row-minicpm-v-4.7-1b')).toBeTruthy();
    expect(el('model-state-minicpm-v-4.7-1b').textContent).toContain('Running');
    expect(el('model-port-minicpm-v-4.7-1b').textContent).toContain('8081');
    expect(el('model-row-other')).toBeTruthy();
  });

  it('shows the engine error text when a model is in the error state', async () => {
    await setup([model({ state: 'error', error: 'llama-server crashed' })]);
    expect(el('model-error-minicpm-v-4.7-1b').textContent).toContain('llama-server crashed');
  });

  it('Download calls downloadLocalModel(id) and progress events update the bar', async () => {
    await setup([model({ state: 'not_downloaded' })]);
    spyOn(engine, 'downloadLocalModel').and.returnValue(
      Promise.resolve({ ok: true, id: 'minicpm-v-4.7-1b', state: 'downloading' }),
    );

    const button = el<HTMLButtonElement>('model-download-minicpm-v-4.7-1b');
    expect(button.disabled).toBeFalse();
    button.click();
    await fixture.whenStable();
    fixture.detectChanges();

    expect(engine.downloadLocalModel).toHaveBeenCalledWith('minicpm-v-4.7-1b');
    expect(el('model-progress-minicpm-v-4.7-1b')).toBeTruthy();

    events.event('model.download.progress', {
      id: 'minicpm-v-4.7-1b',
      downloaded: 256 * 1024 * 1024,
      total: 1024 * 1024 * 1024,
    });
    fixture.detectChanges();

    const fill = el('model-progress-minicpm-v-4.7-1b').querySelector<HTMLElement>(
      '.lm-progress-fill',
    )!;
    expect(fill.style.width).toBe('25%');
  });

  it('treats a progress event with total 0 as 0% and ignores unknown ids', async () => {
    await setup([model({ state: 'downloading', downloaded: 0, size: 0 })]);
    events.event('model.download.progress', { id: 'minicpm-v-4.7-1b', downloaded: 5, total: 0 });
    events.event('model.download.progress', { id: 'does-not-exist', downloaded: 1, total: 2 });
    fixture.detectChanges();

    expect(component.percent(component.models()[0])).toBe(0);
    expect(el('model-progress-minicpm-v-4.7-1b')).toBeTruthy();
  });

  it('Start calls startLocalModel(id) and tracks the starting state', async () => {
    await setup([model({ state: 'downloaded', downloaded: 1024 * 1024 * 1024 })]);
    let resolveStart!: (value: {
      ok: boolean;
      id: string;
      model: string;
      state: string;
      port?: number;
    }) => void;
    spyOn(engine, 'startLocalModel').and.returnValue(
      new Promise((resolve) => {
        resolveStart = resolve;
      }),
    );

    const promise = component.start(component.models()[0]);
    fixture.detectChanges();
    expect(component.isStarting(component.models()[0])).toBeTrue();
    expect(el<HTMLButtonElement>('model-stop-minicpm-v-4.7-1b').disabled).toBeFalse();

    resolveStart({
      ok: true,
      id: 'minicpm-v-4.7-1b',
      model: 'local/minicpm-v-4.7-1b',
      state: 'running',
      port: 9090,
    });
    await promise;
    fixture.detectChanges();

    expect(engine.startLocalModel).toHaveBeenCalledWith('minicpm-v-4.7-1b');
    expect(component.isStarting(component.models()[0])).toBeFalse();
  });

  it('a rejected Start surfaces the error text in a toast and clears starting', async () => {
    await setup([model({ state: 'downloaded', downloaded: 1024 * 1024 * 1024 })]);
    spyOn(engine, 'startLocalModel').and.returnValue(
      Promise.reject(new Error('llama-server did not answer')),
    );

    await component.start(component.models()[0]);
    fixture.detectChanges();

    expect(component.isStarting(component.models()[0])).toBeFalse();
    expect(toasts.toasts().some((t) => t.text.includes('llama-server did not answer'))).toBeTrue();
  });

  it('model.state events patch the row and refresh the list', async () => {
    await setup([model({ state: 'starting' })]);
    models = [model({ state: 'running', port: 8123, downloaded: 1024 * 1024 * 1024 })];
    // refresh() also runs from the constructor and setup(); only assert that the
    // model.state event triggers a refresh, not the exact call count.
    (engine.listLocalModels as jasmine.Spy).calls.reset();
    events.event('model.state', { id: 'minicpm-v-4.7-1b', state: 'running', port: 8123 });
    await fixture.whenStable();
    fixture.detectChanges();

    expect(component.models()[0].state).toBe('running');
    expect(component.models()[0].port).toBe(8123);
    expect(engine.listLocalModels).toHaveBeenCalled();
  });

  it('Stop calls stopLocalModel(id)', async () => {
    await setup([model({ state: 'running', port: 8081, downloaded: 1024 * 1024 * 1024 })]);
    spyOn(engine, 'stopLocalModel').and.returnValue(
      Promise.resolve({ ok: true, id: 'minicpm-v-4.7-1b', stopped: true }),
    );

    await component.stop(component.models()[0]);
    fixture.detectChanges();

    expect(engine.stopLocalModel).toHaveBeenCalledWith('minicpm-v-4.7-1b');
  });

  it('Delete asks for confirmation before calling deleteLocalModel(id)', async () => {
    await setup([model({ state: 'downloaded', downloaded: 1024 * 1024 * 1024 })]);
    spyOn(engine, 'deleteLocalModel').and.returnValue(
      Promise.resolve({ ok: true, id: 'minicpm-v-4.7-1b' }),
    );
    const confirmSpy = spyOn(window, 'confirm').and.returnValue(false);

    await component.remove(component.models()[0]);
    expect(confirmSpy).toHaveBeenCalled();
    expect(engine.deleteLocalModel).not.toHaveBeenCalled();

    confirmSpy.and.returnValue(true);
    await component.remove(component.models()[0]);
    fixture.detectChanges();

    expect(engine.deleteLocalModel).toHaveBeenCalledWith('minicpm-v-4.7-1b');
    expect(component.models().length).toBe(0);
  });

  it('disables buttons according to the model state', async () => {
    await setup([
      model({ id: 'nd', model: 'local/nd', state: 'not_downloaded' }),
      model({ id: 'dl', model: 'local/dl', state: 'downloaded' }),
      model({ id: 'run', model: 'local/run', state: 'running', port: 1 }),
    ]);

    // not_downloaded: only Download is enabled (Start, Stop and Delete are disabled)
    expect(el<HTMLButtonElement>('model-download-nd').disabled).toBeFalse();
    expect(el<HTMLButtonElement>('model-start-nd').disabled).toBeTrue();
    expect(el<HTMLButtonElement>('model-stop-nd').disabled).toBeTrue();
    expect(el<HTMLButtonElement>('model-delete-nd').disabled).toBeTrue();

    // downloaded: Start enabled, Stop disabled
    expect(el<HTMLButtonElement>('model-download-dl').disabled).toBeTrue();
    expect(el<HTMLButtonElement>('model-start-dl').disabled).toBeFalse();
    expect(el<HTMLButtonElement>('model-stop-dl').disabled).toBeTrue();

    // running: Stop enabled, Start disabled
    expect(el<HTMLButtonElement>('model-start-run').disabled).toBeTrue();
    expect(el<HTMLButtonElement>('model-stop-run').disabled).toBeFalse();
    expect(el<HTMLButtonElement>('model-delete-run').disabled).toBeFalse();
  });

  it('the computer-use toggle PUTs { computer_use: { enabled } }', async () => {
    await setup([model()], {
      computer_use: { enabled: false, model: '', max_steps: 10, display: 0 },
    });
    spyOn(engine, 'putConfig').and.callFake((_dir: string, delta: unknown) =>
      Promise.resolve(configResponse(delta as Record<string, unknown>)),
    );

    const toggle = el<HTMLInputElement>('computer-use-toggle');
    toggle.checked = true;
    toggle.dispatchEvent(new Event('change'));
    await fixture.whenStable();
    fixture.detectChanges();

    expect(engine.putConfig).toHaveBeenCalledWith('/tmp/project', {
      computer_use: { enabled: true },
    });
  });

  it('the computer-use model select uses the qualified local/<id> value', async () => {
    await setup([model({ state: 'running', port: 9000 })], {
      computer_use: { enabled: true, model: 'local/minicpm-v-4.7-1b', max_steps: 8, display: 1 },
    });

    const select = el<HTMLSelectElement>('computer-use-model');
    const values = Array.from(select.options).map((o) => o.value);
    expect(values).toContain('local/minicpm-v-4.7-1b');
    expect(values[0]).toBe('');
    expect(el('computer-use-model-state').textContent).toContain('Running');
  });

  it('Save PUTs the full computer_use object', async () => {
    await setup([model({ state: 'downloaded' })], {
      computer_use: { enabled: false, model: '', max_steps: 10, display: 0 },
    });
    spyOn(engine, 'putConfig').and.callFake((_dir: string, delta: unknown) =>
      Promise.resolve(configResponse(delta as Record<string, unknown>)),
    );

    component.setComputerUseEnabled(true);
    // The toggle itself PUTs { computer_use: { enabled } }; wait for it to
    // settle so only the full save below is exercised.
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(component.computerUseEnabled()).toBeTrue();
    (engine.putConfig as jasmine.Spy).calls.reset();

    component.setComputerUseModel('local/minicpm-v-4.7-1b');
    component.setComputerUseMaxSteps(7);
    component.setComputerUseDisplay(2);
    fixture.detectChanges();

    await component.saveComputerUse();
    fixture.detectChanges();

    expect(engine.putConfig).toHaveBeenCalledWith('/tmp/project', {
      computer_use: {
        enabled: true,
        model: 'local/minicpm-v-4.7-1b',
        max_steps: 7,
        display: 2,
      },
    });
  });

  it('keeps a configured model that is missing from the list selectable', async () => {
    await setup([model()], {
      computer_use: { enabled: true, model: 'local/gone', max_steps: 10, display: 0 },
    });
    const select = el<HTMLSelectElement>('computer-use-model');
    const values = Array.from(select.options).map((o) => o.value);
    expect(values).toContain('local/gone');
  });

  it('saves the llama-server path with the global scope', async () => {
    await setup([model()], { local_models: { llama_server_path: '' } });
    spyOn(engine, 'putConfig').and.callFake((_dir: string, delta: unknown) =>
      Promise.resolve(configResponse(delta as Record<string, unknown>)),
    );

    const input = el<HTMLInputElement>('llama-server-path');
    input.value = 'C:\\tools\\llama-server.exe';
    input.dispatchEvent(new Event('change'));
    fixture.detectChanges();
    await component.saveLlamaServerPath();

    expect(engine.putConfig).toHaveBeenCalledWith(
      '/tmp/project',
      { local_models: { llama_server_path: 'C:\\tools\\llama-server.exe' } },
      { scope: 'global' },
    );
  });
});
