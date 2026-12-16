
import {
  AfterViewInit,
  Component,
  ElementRef,
  EventEmitter,
  Input,
  OnDestroy,
  Output,
  ViewChild,
  inject,
} from '@angular/core';
import { Terminal, type ITerminalOptions } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { WebglAddon } from '@xterm/addon-webgl';

import { EngineClient } from '../../core/engine-client.service';
import { ContextMenuDirective } from '../../ui/context-menu/context-menu.directive';
import { ContextMenuService } from '../../ui/context-menu/context-menu.service';
import { TERMINAL_SCREEN_PROVIDER, type TerminalScreenPayload } from './terminal.menus';

export type TerminalTabStatus = 'connecting' | 'live' | 'exited' | 'error';

const RESIZE_DEBOUNCE_MS = 100;

/** One xterm instance with the design's terminal palette (F2-19): the #0f1013 */
export function createXterm(options: ITerminalOptions = {}): Terminal {
  return new Terminal({
    cursorBlink: true,
    cursorStyle: 'block',
    fontSize: 12.5,
    lineHeight: 1.7,
    fontFamily: "'JetBrains Mono', ui-monospace, 'Cascadia Mono', Menlo, Consolas, monospace",
    scrollback: 5000,
    theme: {
      background: '#0f1013',
      foreground: '#c7cbd3',
      cursor: '#eceef2',
      cursorAccent: '#0f1013',
      selectionBackground: '#2a2d35',
      green: '#5fb88a',
      brightGreen: '#8fd4ab',
      red: '#e2645f',
      brightRed: '#e2938f',
      yellow: '#e0b64a',
      brightYellow: '#f2a86f',
      white: '#eceef2',
      brightBlack: '#6b7280',
    },
    ...options,
  });
}

@Component({
  selector: 'app-terminal-tab',
  imports: [ContextMenuDirective],
  template: '<div class="xterm-screen" #screen [appContextMenu]="\'terminal.screen\'" [appContextMenuData]="menuData()"></div>',
  styles: [
    `
      :host {
        display: block;
        height: 100%;
      }
      .xterm-screen {
        height: 100%;
        width: 100%;
      }
    `,
  ],
})
export class TerminalTab implements AfterViewInit, OnDestroy {
  @Input({ required: true }) ptyId!: string;

  @Output() status = new EventEmitter<TerminalTabStatus>();

  @ViewChild('screen') screen!: ElementRef<HTMLElement>;

  private readonly engine = inject(EngineClient);
  private readonly menus = inject(ContextMenuService);

  private term?: Terminal;
  private fit?: FitAddon;
  private ws?: WebSocket;
  private resizeObserver?: ResizeObserver;
  private resizeTimer?: number;
  private terminated = false;

  constructor() {
    this.menus.register(TERMINAL_SCREEN_PROVIDER);
  }

  ngAfterViewInit(): void {
    void this.connect();
  }

  ngOnDestroy(): void {
    this.terminated = true;
    if (this.resizeTimer !== undefined) {
      window.clearTimeout(this.resizeTimer);
    }
    this.resizeObserver?.disconnect();
    this.ws?.close();
    this.term?.dispose();
  }

  private async connect(): Promise<void> {
    this.status.emit('connecting');
    try {
      const url = await this.engine.ptyWebSocketUrl(this.ptyId);
      if (this.terminated) {
        return;
      }
      this.openTerminal();

      this.ws = new WebSocket(url);
      this.ws.binaryType = 'arraybuffer';
      this.ws.onopen = () => {
        this.status.emit('live');
        this.fitAndFocus();
      };
      this.ws.onmessage = (ev: MessageEvent) => this.onMessage(ev);
      this.ws.onclose = () => this.status.emit('exited');
      this.ws.onerror = () => this.status.emit('error');
    } catch {
      this.status.emit('error');
    }
  }

  private openTerminal(): void {
    const term = createXterm();

    const fit = new FitAddon();
    term.loadAddon(fit);

    try {
      const webgl = new WebglAddon();
      term.loadAddon(webgl);
      webgl.onContextLoss(() => webgl.dispose());
    } catch {
    }

    term.open(this.screen.nativeElement);
    term.onData((data) => this.sendInput(data));
    term.onResize(() => this.scheduleResize());

    this.term = term;
    this.fit = fit;

    this.resizeObserver = new ResizeObserver(() => this.fit?.fit());
    this.resizeObserver.observe(this.screen.nativeElement);
  }

  private fitAndFocus(): void {
    this.fit?.fit();
    this.term?.focus();
  }

  private onMessage(ev: MessageEvent): void {
    if (ev.data instanceof ArrayBuffer && this.term) {
      this.term.write(new Uint8Array(ev.data));
    }
  }

  menuData(): TerminalScreenPayload {
    return {
      hasSelection: !!this.term?.hasSelection(),
      canPaste: true,
      actions: {
        copySelection: () => {
          const text = this.term?.getSelection() ?? '';
          void this.menus.copyText(text);
        },
        paste: () => void this.pasteFromClipboard(),
        clearScreen: () => this.term?.clear(),
      },
    };
  }

  private async pasteFromClipboard(): Promise<void> {
    const text = await this.menus.readText();
    if (text) {
      this.sendInput(text);
    }
  }

  private sendInput(data: string): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return;
    }
    const bytes = new TextEncoder().encode(data);
    let binary = '';
    for (const b of bytes) {
      binary += String.fromCharCode(b);
    }
    const b64 = btoa(binary);
    this.ws.send(JSON.stringify({ type: 'input', data: b64 }));
  }

  private scheduleResize(): void {
    if (this.resizeTimer !== undefined) {
      return;
    }
    this.resizeTimer = window.setTimeout(() => {
      this.resizeTimer = undefined;
      this.sendResize();
    }, RESIZE_DEBOUNCE_MS);
  }

  private sendResize(): void {
    if (!this.term || !this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return;
    }
    this.ws.send(
      JSON.stringify({ type: 'resize', cols: this.term.cols, rows: this.term.rows }),
    );
  }
}
