import { provideZonelessChangeDetection } from '@angular/core';
import { ComponentFixture, TestBed } from '@angular/core/testing';

import { ComputerFrame, EngineEvent } from '../../../core/engine.dtos';
import { EventsStore } from '../../../core/events.store';
import { ChatSessionStore } from '../../../views/chat/chat-session.store';
import { ScreenPanel } from './screen-panel';

const SID = 's-1';
const META = { id: SID, directory: '/p' } as never;

function frame(seq: number, over: Partial<ComputerFrame> = {}): ComputerFrame {
  return {
    sessionID: SID,
    directory: '/p',
    media_type: 'image/jpeg',
    data: 'AAAA',
    width: 1920,
    height: 1080,
    seq,
    ...over,
  };
}

function frameEvent(seq: number, over: Partial<ComputerFrame> = {}): EngineEvent {
  return {
    type: 'computer.frame',
    directory: '/p',
    sessionID: SID,
    properties: { ...frame(seq, over) },
  };
}

describe('ScreenPanel', () => {
  let fixture: ComponentFixture<ScreenPanel>;
  let session: ChatSessionStore;
  let listeners: ((ev: EngineEvent) => void)[];

  beforeEach(() => {
    localStorage.clear();
    listeners = [];
    const events = {
      onEvent: (fn: (ev: EngineEvent) => void) => {
        listeners.push(fn);
        return () => undefined;
      },
    };
    TestBed.resetTestingModule();
    TestBed.configureTestingModule({
      imports: [ScreenPanel],
      providers: [
        provideZonelessChangeDetection(),
        { provide: EventsStore, useValue: events },
      ],
    });
    session = TestBed.inject(ChatSessionStore);
    fixture = TestBed.createComponent(ScreenPanel);
    fixture.detectChanges();
  });

  afterEach(() => fixture.destroy());

  async function settle(): Promise<void> {
    await fixture.whenStable();
    fixture.detectChanges();
  }

  function el(): HTMLElement {
    return fixture.nativeElement as HTMLElement;
  }

  function emit(ev: EngineEvent): void {
    for (const fn of listeners) {
      fn(ev);
    }
  }

  it('shows the no-session hint without a session', () => {
    expect(el().textContent).toContain('Open a session');
  });

  it('shows the empty state until a frame arrives', async () => {
    session.meta.set(META);
    await settle();
    expect(el().querySelector('[data-testid="screen-none"]')).not.toBeNull();
    expect(el().querySelector('[data-testid="screen-image"]')).toBeNull();
  });

  it('renders the newest computer.frame of this session and ignores older ones', async () => {
    session.meta.set(META);
    emit(frameEvent(2, { data: 'BBBB' }));
    await settle();
    const img = el().querySelector<HTMLImageElement>('[data-testid="screen-image"]');
    expect(img).not.toBeNull();
    expect(img!.getAttribute('src')).toBe('data:image/jpeg;base64,BBBB');
    expect(el().querySelector('[data-testid="screen-meta"]')!.textContent).toContain('#2');

    emit(frameEvent(1, { data: 'OLD' }));
    await settle();
    expect(el().querySelector<HTMLImageElement>('[data-testid="screen-image"]')!.getAttribute('src'))
      .toBe('data:image/jpeg;base64,BBBB');

    emit(frameEvent(3, { data: 'CCCC' }));
    await settle();
    expect(el().querySelector<HTMLImageElement>('[data-testid="screen-image"]')!.getAttribute('src'))
      .toBe('data:image/jpeg;base64,CCCC');
  });

  it('ignores frames of other sessions and other event types', async () => {
    session.meta.set(META);
    emit(frameEvent(1, { sessionID: 's-2', data: 'OTHER' }));
    emit({ type: 'browser.frame', directory: '/p', sessionID: SID, properties: { data: 'X', seq: 1 } });
    await settle();
    expect(el().querySelector('[data-testid="screen-none"]')).not.toBeNull();
  });
});
