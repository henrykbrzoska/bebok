
import { Injectable, signal } from '@angular/core';

import type { ContextMenuContext, ContextMenuProvider } from './context-menu.types';

export interface OpenMenu {
  providerId: string;
  x: number;
  y: number;
  data: unknown;
  selection: string;
}

@Injectable({ providedIn: 'root' })
export class ContextMenuService {
  private readonly providers = new Map<string, ContextMenuProvider<never>>();

  readonly openMenu = signal<OpenMenu | null>(null);

  register<T>(provider: ContextMenuProvider<T>): void {
    this.providers.set(provider.id, provider as ContextMenuProvider<never>);
  }

  provider(id: string): ContextMenuProvider<unknown> | null {
    return (this.providers.get(id) as ContextMenuProvider<unknown> | undefined) ?? null;
  }

  open(providerId: string, event: MouseEvent, data: unknown = undefined): boolean {
    event.preventDefault();
    event.stopPropagation();
    if (!this.providers.has(providerId)) {
      return false;
    }
    this.openMenu.set({
      providerId,
      x: event.clientX,
      y: event.clientY,
      data,
      selection: selectedTextInside(event),
    });
    return true;
  }

  close(): void {
    this.openMenu.set(null);
  }

  readonly isOpen = this.openMenu.asReadonly;

  async copyText(text: string): Promise<boolean> {
    if (!text) {
      return false;
    }
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
    }
    try {
      const area = document.createElement('textarea');
      area.value = text;
      area.setAttribute('readonly', '');
      area.style.position = 'fixed';
      area.style.opacity = '0';
      document.body.appendChild(area);
      area.select();
      const ok = document.execCommand('copy');
      area.remove();
      return ok;
    } catch {
      return false;
    }
  }

  async readText(): Promise<string | null> {
    try {
      return await navigator.clipboard.readText();
    } catch {
      return null;
    }
  }
}

function selectedTextInside(event: MouseEvent): string {
  try {
    const selection = window.getSelection();
    if (!selection || selection.isCollapsed) {
      return '';
    }
    const target = event.target as Node | null;
    if (target && selection.containsNode(target, true)) {
      return selection.toString();
    }
    return '';
  } catch {
    return '';
  }
}
