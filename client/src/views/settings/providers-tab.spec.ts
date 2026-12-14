/**
 * Providers tab specs.
 *
 * F3-4: "Test connection" must only exercise the connection - it must not
 *       persist an unconfirmed draft of the form.
 * F3-5: the `kind` select must be disabled for built-in providers and only
 *       editable for genuinely custom ones.
 * CLI:  a `kind: "cli"` provider is keyless and endpoint-less, so neither the
 *       API-key nor the base-URL input may render; the "CLI agents" card lists
 *       one row per backend the engine reports.
 */

import { provideZonelessChangeDetection } from '@angular/core';
import { ComponentFixture, TestBed } from '@angular/core/testing';

import { EngineClient } from '../../core/engine-client.service';
import { CliBackend, CliDeployResult, CliProbeResult, ConfigResponse } from '../../core/engine.dtos';
import { ProviderCatalog } from './provider-catalog';
import { ProvidersTab } from './providers-tab';
import { SettingsStore } from './settings.store';

function configResponse(): ConfigResponse {
  return {
    config: {
      model: 'zai/glm-4.6',
      provider: 'zai',
      max_tokens: 4096,
      models: {},
      permission: {},
      mcp: {},
      skills: {},
      terminal: {},
      runtimes: {},
    },
    providers: [
      { name: 'openai', kind: 'openai', endpoint: null, api_key: null, models: [], has_key: true },
      { name: 'mycorp', kind: 'openai', endpoint: null, api_key: null, models: [], has_key: false },
      { name: 'claude-cli', kind: 'cli', endpoint: null, models: [], has_key: false },
      { name: 'copilot', kind: 'openai', endpoint: null, api_key: null, models: [], has_key: false },
    ],
    skills: [],
    mcp: [],
    agents: [],
    runtimes: { python: '', python3: '', node: '', php: '', docker: '', git: '' },
    scopes: {
      global: { scope: 'global', exists: false, content: '{}' },
      project: { scope: 'project:/p', exists: false, content: '{}' },
    },
  };
}

function cliBackend(overrides: Partial<CliBackend>): CliBackend {
  return {
    id: 'claude',
    label: 'Claude Code',
    available: true,
    binary: '/usr/local/bin/claude',
    version: '2.0.1',
    capabilities: {
      streaming: true,
      resume: true,
      system_prompt: true,
      tool_events: true,
      usage: true,
      images: false,
      mcp: true,
    },
    defaultModels: ['opus', 'sonnet', 'haiku'],
    envOverride: 'BEBOK_CLAUDE_BIN',
    ...overrides,
  };
}

function deployResult(overrides: Partial<CliDeployResult>): CliDeployResult {
  return {
    id: 'claude',
    ok: true,
    checks: [
      { name: 'binary', ok: true, detail: '/usr/local/bin/claude' },
      { name: 'bebok-tools', ok: true, detail: '--mcp-config and --settings listed' },
      { name: 'mcp-server', ok: true, detail: 'answered initialize and listed 40 tools' },
    ],
    repaired: false,
    message: 'Bebok tools can be mounted on the next turn',
    ...overrides,
  };
}

function probeResult(overrides: Partial<CliProbeResult>): CliProbeResult {
  return {
    id: 'claude',
    ok: true,
    code: 0,
    stdout: '2.0.1 (Claude Code)',
    stderr: '',
    features: { version: '2.0.1', flags: ['--mcp-config', '--settings'] },
    ...overrides,
  };
}

describe('ProvidersTab', () => {
  let fixture: ComponentFixture<ProvidersTab>;
  let component: ProvidersTab;
  let engine: EngineClient;

  beforeEach(async () => {
    TestBed.resetTestingModule();
    TestBed.configureTestingModule({
      imports: [ProvidersTab],
      providers: [provideZonelessChangeDetection(), SettingsStore],
    });

    engine = TestBed.inject(EngineClient);
    spyOn(engine, 'getConfig').and.returnValue(Promise.resolve(configResponse()));
    spyOn(engine, 'putConfig').and.returnValue(Promise.resolve(configResponse()));
    spyOn(engine, 'listModels').and.returnValue(
      Promise.resolve({ provider: 'openai', models: ['gpt-4o', 'gpt-4o-mini'] }),
    );
    spyOn(engine, 'cliBackends').and.returnValue(
      Promise.resolve([
        cliBackend({}),
        cliBackend({ id: 'other', label: 'Other CLI', available: false, binary: null, version: null }),
      ]),
    );

    spyOn(engine, 'probeCliBackend').and.returnValue(Promise.resolve(probeResult({})));
    spyOn(engine, 'deployCliBackend').and.returnValue(Promise.resolve(deployResult({})));

    // The catalog is fetched over HTTP; the static built-in list is enough here.
    const catalog = TestBed.inject(ProviderCatalog);
    spyOn(catalog, 'load').and.returnValue(Promise.resolve());

    fixture = TestBed.createComponent(ProvidersTab);
    component = fixture.componentInstance;
    await component.store.load('C:/tmp/project');
    fixture.detectChanges();
  });

  it('F3-4: "Test connection" does not save the config', async () => {
    // A pending edit that must NOT reach the engine while only testing.
    component.store.updateProvider('openai', { endpoint: 'https://draft.example/v1' });
    component.store.setKeyDraft('openai', 'sk-typed-but-not-saved');

    await component.checkModels(component.store.providers()[0]);

    expect(engine.listModels).toHaveBeenCalled();
    expect(engine.putConfig).not.toHaveBeenCalled();
    expect(component.store.checkedModels()['openai']).toEqual(['gpt-4o', 'gpt-4o-mini']);
    // The user is told that the test ran against the saved configuration.
    expect(component.dirty()).toBeTrue();
  });

  it('F3-4: saving providers is what writes the config', async () => {
    await component.store.saveProviders();
    expect(engine.putConfig).toHaveBeenCalled();
    // Providers are global-only: always written to the global scope.
    const opts = (engine.putConfig as jasmine.Spy).calls.mostRecent().args[2];
    expect(opts).toEqual({ scope: 'global' });
  });

  it('deleting a custom provider drops it from the persisted list after a confirm', async () => {
    await fixture.whenStable();
    spyOn(window, 'confirm').and.returnValue(true);
    const target = component.store.providers().find((p) => p.name === 'mycorp')!;
    await component.deleteProvider(target);

    expect(window.confirm).toHaveBeenCalled();
    const putArg = (engine.putConfig as jasmine.Spy).calls.mostRecent().args[1] as {
      providers: { name: string }[];
    };
    expect(putArg.providers.some((p) => p.name === 'mycorp')).toBeFalse();
    expect(putArg.providers.some((p) => p.name === 'openai')).toBeTrue();
  });

  it('a cancelled delete confirm writes nothing', async () => {
    await fixture.whenStable();
    spyOn(window, 'confirm').and.returnValue(false);
    const target = component.store.providers().find((p) => p.name === 'mycorp')!;
    await component.deleteProvider(target);
    expect(engine.putConfig).not.toHaveBeenCalled();
    expect(component.store.providers().some((p) => p.name === 'mycorp')).toBeTrue();
  });

  it('F3-5: the kind select is disabled for a built-in provider', async () => {
    component.select('openai');
    await fixture.whenStable();
    fixture.detectChanges();

    const select = (fixture.nativeElement as HTMLElement).querySelector(
      'select.kind-select',
    ) as HTMLSelectElement;
    expect(select).not.toBeNull();
    expect(select.disabled).withContext('built-in providers keep their kind').toBeTrue();
  });

  it('F3-5: the kind select is editable for a custom provider', async () => {
    component.select('mycorp');
    await fixture.whenStable();
    fixture.detectChanges();

    const select = (fixture.nativeElement as HTMLElement).querySelector(
      'select.kind-select',
    ) as HTMLSelectElement;
    expect(select).not.toBeNull();
    expect(select.disabled).toBeFalse();
    expect(select.options.length).withContext('both protocols offered').toBe(2);
  });

  it('the stored API key is never bound into the DOM', async () => {
    component.store.updateProvider('openai', { api_key: 'sk-secret-from-engine' });
    component.select('openai');
    await fixture.whenStable();
    fixture.detectChanges();

    const input = (fixture.nativeElement as HTMLElement).querySelector(
      'input[type="password"]',
    ) as HTMLInputElement;
    expect(input).not.toBeNull();
    expect(input.value).toBe('');
  });

  it('renders no API-key or endpoint input for a kind: "cli" provider', async () => {
    component.select('claude-cli');
    await fixture.whenStable();
    fixture.detectChanges();

    const host = fixture.nativeElement as HTMLElement;
    expect(host.querySelector('input[data-testid="provider-api-key"]')).toBeNull();
    expect(host.querySelector('input[data-testid="provider-endpoint"]')).toBeNull();
    // The CLI-specific extra fields take their place.
    expect(host.querySelector('input[data-testid="cli-extra-command"]')).not.toBeNull();
    expect(host.querySelector('input[data-testid="cli-extra-allow-write"]')).not.toBeNull();
    // Writing through the CLI is opt-in, so the warning is always visible.
    expect(host.textContent).toContain(component.t('settings.cliAllowWriteWarning'));
  });

  it('renders one row per CLI backend', async () => {
    await fixture.whenStable();
    fixture.detectChanges();

    const host = fixture.nativeElement as HTMLElement;
    expect(host.querySelectorAll('.cli-row').length).toBe(2);
    expect(host.querySelector('[data-testid="cli-backend-test-claude"]')).not.toBeNull();
    expect(host.querySelector('[data-testid="cli-backend-add-claude"]')).not.toBeNull();
    // An unavailable backend says so instead of printing a missing binary.
    expect(host.textContent).toContain(component.t('settings.cliNotInstalled'));
  });

  it('"Add as provider" writes a keyless cli entry through the config PUT', async () => {
    await fixture.whenStable();
    // Start from a config without the CLI provider so the entry is created here.
    component.store.removeProvider('claude-cli');
    await component.addCliProvider(component.backends()[0]);

    expect(engine.putConfig).toHaveBeenCalled();
    const putArg = (engine.putConfig as jasmine.Spy).calls.mostRecent().args[1] as {
      providers: { name: string; kind: string; models: string[]; extra: unknown }[];
    };
    const added = putArg.providers.find((p) => p.name === 'claude-cli');
    expect(added).withContext('the backend becomes a provider').toBeDefined();
    expect(added!.kind).toBe('cli');
    expect(added!.models).toEqual(['opus', 'sonnet', 'haiku']);
    expect(added!.extra).toEqual({
      backend: 'claude',
      mode: 'agent',
      allow_write: false,
      timeout_secs: 900,
    });

    // The new provider is keyless by construction, so no key field appears.
    // putConfig triggers a reload from the (static) mock, so re-select it.
    component.store.addProvider({
      name: 'claude-cli',
      kind: 'cli',
      endpoint: null,
      api_key: "[REDACTED SECRET]",
      models: ['opus', 'sonnet', 'haiku'],
      extra: { backend: 'claude', mode: 'agent', allow_write: false, timeout_secs: 900 },
    });
    component.select('claude-cli');
    await fixture.whenStable();
    fixture.detectChanges();
    const host = fixture.nativeElement as HTMLElement;
    expect(host.querySelector('input[data-testid="provider-api-key"]')).toBeNull();
  });

  it('"Add as provider" runs the deploy check for the project and shows the verdict', async () => {
    await fixture.whenStable();
    component.store.removeProvider('claude-cli');
    await component.addCliProvider(component.backends()[0]);
    fixture.detectChanges();

    expect(engine.deployCliBackend).toHaveBeenCalledWith('claude', 'C:/tmp/project');
    const host = fixture.nativeElement as HTMLElement;
    const status = host.querySelector('[data-testid="cli-deploy-status-claude"]');
    expect(status?.textContent).toContain(component.t('settings.cliDeployReady'));
    expect(host.querySelector('[data-testid="cli-deploy-check-claude-mcp-server"]')).not.toBeNull();
  });

  it('"Test" probes the backend, then shows a failed deploy check with its reason', async () => {
    (engine.deployCliBackend as jasmine.Spy).and.returnValue(
      Promise.resolve(
        deployResult({
          ok: false,
          checks: [
            { name: 'binary', ok: true, detail: '/usr/local/bin/claude' },
            { name: 'bebok-tools', ok: false, detail: 'grok 1.0.103 is older than 1.0.104' },
          ],
        }),
      ),
    );

    await component.probeBackend(component.backends()[0]);
    fixture.detectChanges();

    expect(engine.probeCliBackend).toHaveBeenCalledWith('claude');
    expect(engine.deployCliBackend).toHaveBeenCalledWith('claude', 'C:/tmp/project');
    const host = fixture.nativeElement as HTMLElement;
    const status = host.querySelector('[data-testid="cli-deploy-status-claude"]');
    expect(status?.textContent).toContain(component.t('settings.cliDeployNotReady'));
    const check = host.querySelector('[data-testid="cli-deploy-check-claude-bebok-tools"]');
    expect(check?.textContent).toContain('grok 1.0.103 is older than 1.0.104');
    expect(host.querySelector('[data-testid="cli-deploy-repaired-claude"]')).toBeNull();
  });

  it('"Test" says so when the deploy check repaired something', async () => {
    (engine.deployCliBackend as jasmine.Spy).and.returnValue(
      Promise.resolve(deployResult({ repaired: true })),
    );
    await component.probeBackend(component.backends()[0]);
    fixture.detectChanges();

    const host = fixture.nativeElement as HTMLElement;
    expect(host.querySelector('[data-testid="cli-deploy-repaired-claude"]')).not.toBeNull();
  });

  it('skips the deploy check without a project directory', async () => {
    component.store.directory.set(null);
    await component.deployBackend(component.backends()[0]);
    expect(engine.deployCliBackend).not.toHaveBeenCalled();
  });

  describe('Copilot web OAuth flow', () => {
    beforeEach(() => {
      (engine as unknown as Record<string, jasmine.Spy>)['authorizeCopilot'] = jasmine
        .createSpy('authorizeCopilot')
        .and.returnValue(
          Promise.resolve({
            loginId: 'abc',
            authorizeUrl: 'https://github.com/login/oauth/authorize?x=1',
            redirectUri: 'http://127.0.0.1:8787/providers/copilot/callback',
            mode: 'paste',
            expiresIn: 600,
          }),
        );
      (engine as unknown as Record<string, jasmine.Spy>)['exchangeCopilot'] = jasmine
        .createSpy('exchangeCopilot')
        .and.returnValue(Promise.resolve({ ok: true, login: 'octocat' }));
      (engine as unknown as Record<string, jasmine.Spy>)['pollCopilotLogin'] = jasmine
        .createSpy('pollCopilotLogin')
        .and.returnValue(Promise.resolve({ status: 'pending' }));
      (engine as unknown as Record<string, jasmine.Spy>)['copilotStatus'] = jasmine
        .createSpy('copilotStatus')
        .and.returnValue(Promise.resolve({ configured: true, login: 'octocat' }));
      (engine as unknown as Record<string, jasmine.Spy>)['logoutCopilot'] = jasmine
        .createSpy('logoutCopilot')
        .and.returnValue(Promise.resolve({ ok: true }));
    });

    it('authorize -> paste -> exchange -> status refresh', async () => {
      component.select('copilot');
      await component.startCopilotOAuth();
      const eng = engine as unknown as Record<string, jasmine.Spy>;
      expect(eng['authorizeCopilot']).toHaveBeenCalled();
      expect(component.copilotAuth()?.mode).toBe('paste');
      // Paste mode does not poll: it waits for the user's submit.
      expect(component.copilotPolling()).toBeFalse();

      component.pastedCode.set('the-code');
      await component.submitCopilotCode();
      expect(eng['exchangeCopilot']).toHaveBeenCalledWith('abc', 'the-code');
      expect(eng['copilotStatus']).toHaveBeenCalled();
      expect(component.copilotAuth()).toBeNull();
    });

    it('loopback mode polls until done', async () => {
      const eng = engine as unknown as Record<string, jasmine.Spy>;
      eng['authorizeCopilot'].and.returnValue(
        Promise.resolve({
          loginId: 'abc',
          authorizeUrl: 'https://github.com/login/oauth/authorize?x=1',
          redirectUri: 'http://127.0.0.1:8787/providers/copilot/callback',
          mode: 'loopback',
          expiresIn: 600,
        }),
      );
      eng['pollCopilotLogin'].and.returnValue(Promise.resolve({ status: 'done', login: 'octocat' }));

      component.select('copilot');
      await component.startCopilotOAuth();
      expect(component.copilotPolling()).toBeTrue();

      await (component as unknown as { pollCopilotOnce(id: string): Promise<void> }).pollCopilotOnce('abc');
      expect(eng['copilotStatus']).toHaveBeenCalled();
      expect(component.copilotPolling()).toBeFalse();
    });
  });
});
