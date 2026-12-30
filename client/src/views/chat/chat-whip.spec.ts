import { provideZonelessChangeDetection, signal } from '@angular/core';
import { ComponentFixture, TestBed } from '@angular/core/testing';
import { ActivatedRoute, Router, convertToParamMap, provideRouter } from '@angular/router';
import { of } from 'rxjs';

import { EngineClient } from '../../core/engine-client.service';
import { Message, SessionMeta } from '../../core/engine.dtos';
import { EventsStore } from '../../core/events.store';
import { ChatView } from './chat';
import { WHIP_HURRY_PROMPT, WHIP_STATUS_PROMPT } from './whip';

interface EngineMock {
  connected: ReturnType<typeof signal<boolean>>;
  connect: jasmine.Spy;
  sessionMeta: jasmine.Spy;
  messages: jasmine.Spy;
  listAgents: jasmine.Spy;
  isTauri: jasmine.Spy;
  getConfig: jasmine.Spy;
  pendingPermissions: jasmine.Spy;
  prompt: jasmine.Spy;
}

async function settle(fixture: ComponentFixture<ChatView>): Promise<void> {
  for (let i = 0; i < 8; i++) {
    await Promise.resolve();
    await fixture.whenStable();
  }
  fixture.detectChanges();
}

describe('ChatView Whip', () => {
  let fixture: ComponentFixture<ChatView>;
  let engine: EngineMock;

  async function mount(running: boolean): Promise<void> {
    const meta = {
      id: 's1',
      directory: '/p',
      agent: 'code',
      created_at: 0,
      updated_at: 0,
      usage: { input_tokens: 0, output_tokens: 0 },
      running,
    } as SessionMeta;
    engine = {
      connected: signal(true),
      connect: jasmine.createSpy('connect').and.resolveTo({}),
      sessionMeta: jasmine.createSpy('sessionMeta').and.resolveTo(meta),
      messages: jasmine.createSpy('messages').and.resolveTo([] as Message[]),
      listAgents: jasmine.createSpy('listAgents').and.resolveTo([]),
      isTauri: jasmine.createSpy('isTauri').and.returnValue(false),
      getConfig: jasmine.createSpy('getConfig').and.resolveTo({
        config: { thinking: 'off' },
        providers: [],
        mcp: [],
        skills: [],
      }),
      pendingPermissions: jasmine.createSpy('pendingPermissions').and.resolveTo([]),
      prompt: jasmine.createSpy('prompt').and.resolveTo({
        sessionID: 's1',
        messageIndex: 1,
        status: running ? 'injected' : 'running',
      }),
    };
    const events = {
      start: () => undefined,
      onEvent: () => () => undefined,
      state: signal({ status: 'connected' }),
      reconnectVersion: signal(0),
    };
    localStorage.clear();
    TestBed.configureTestingModule({
      imports: [ChatView],
      providers: [
        provideZonelessChangeDetection(),
        provideRouter([]),
        { provide: EngineClient, useValue: engine },
        { provide: EventsStore, useValue: events },
        {
          provide: ActivatedRoute,
          useValue: {
            paramMap: of(convertToParamMap({ sessionID: 's1' })),
            snapshot: {
              firstChild: null,
              data: {},
              paramMap: convertToParamMap({ sessionID: 's1' }),
            },
          },
        },
      ],
    });
    spyOn(TestBed.inject(Router), 'navigate').and.resolveTo(true);
    fixture = TestBed.createComponent(ChatView);
    fixture.detectChanges();
    await fixture.componentInstance.ngOnInit();
    await settle(fixture);
  }

  function button(): HTMLButtonElement {
    const element = (fixture.nativeElement as HTMLElement).querySelector<HTMLButtonElement>(
      '[data-testid="whip"]',
    );
    expect(element).not.toBeNull();
    return element!;
  }

  afterEach(() => fixture?.destroy());

  it('sends status then hurry to a running turn without aborting tools', async () => {
    await mount(true);

    button().click();
    await settle(fixture);

    expect(engine.prompt.calls.allArgs().map((args) => args[1])).toEqual([
      WHIP_STATUS_PROMPT,
      WHIP_HURRY_PROMPT,
    ]);
    expect(button().disabled).toBeFalse();
    expect(fixture.componentInstance.whipping()).toBeFalse();
  });

  it('uses one status-and-finish prompt when idle', async () => {
    await mount(false);

    await fixture.componentInstance.crackWhip();
    await settle(fixture);

    expect(engine.prompt).toHaveBeenCalledTimes(1);
    const text = engine.prompt.calls.mostRecent().args[1] as string;
    expect(text).toContain(WHIP_STATUS_PROMPT);
    expect(text).toContain('If any part of the current task is unfinished');
    expect(text).not.toBe(WHIP_HURRY_PROMPT);
  });

  it('ignores a second press while the first one is being sent', async () => {
    await mount(true);
    let release!: (value: { sessionID: string; messageIndex: number; status: 'injected' }) => void;
    engine.prompt.and.returnValue(
      new Promise((resolve) => {
        release = resolve;
      }),
    );

    const first = fixture.componentInstance.crackWhip();
    const second = fixture.componentInstance.crackWhip();
    await Promise.resolve();
    release({ sessionID: 's1', messageIndex: 1, status: 'injected' });
    await first;
    await second;

    expect(engine.prompt.calls.count()).toBe(2);
  });

  it('reports a failed request and re-enables the button', async () => {
    await mount(true);
    engine.prompt.and.rejectWith(new Error('offline'));

    await fixture.componentInstance.crackWhip();
    await settle(fixture);

    expect(fixture.componentInstance.error()).toContain('offline');
    expect(button().disabled).toBeFalse();
  });
});
