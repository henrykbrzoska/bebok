
import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  computed,
  effect,
  inject,
  signal,
  viewChild,
} from '@angular/core';

import { I18nService } from '../../i18n/i18n.service';
import { ContextMenuService } from './context-menu.service';
import type { ContextMenuItem } from './context-menu.types';

const MENU_WIDTH = 260;
const ITEM_HEIGHT = 32;
const EDGE = 8;

@Component({
  selector: 'app-context-menu',
  changeDetection: ChangeDetectionStrategy.OnPush,
  templateUrl: './context-menu.html',
  styleUrl: './context-menu.css',
  host: {
    '(document:keydown)': 'onDocumentKeydown($event)',
    '(document:click)': 'onDocumentClick($event)',
    '(document:contextmenu)': 'onDocumentContextMenu($event)',
  },
})
export class ContextMenuComponent {
  private readonly menus = inject(ContextMenuService);
  private readonly i18n = inject(I18nService);
  private readonly host = inject(ElementRef<HTMLElement>);

  readonly t = this.i18n.t.bind(this.i18n);
  readonly menuRef = viewChild<ElementRef<HTMLElement>>('menu');

  private readonly openSubmenuId = signal<string | null>(null);
  private readonly focusIndex = signal(0);

  readonly items = computed<ContextMenuItem[]>(() => {
    const open = this.menus.openMenu();
    if (!open) {
      return [];
    }
    const provider = this.menus.provider(open.providerId);
    if (!provider) {
      return [];
    }
    try {
      return provider.build({ data: open.data, selection: open.selection });
    } catch {
      return [];
    }
  });

  private readonly focusable = computed<ContextMenuItem[]>(() =>
    this.items().filter((item) => !item.disabled && !item.children),
  );

  readonly position = computed(() => {
    const open = this.menus.openMenu();
    if (!open) {
      return { x: 0, y: 0 };
    }
    const height = Math.max(1, this.items().length) * ITEM_HEIGHT + 12;
    const maxX = Math.max(EDGE, window.innerWidth - MENU_WIDTH - EDGE);
    const maxY = Math.max(EDGE, window.innerHeight - height - EDGE);
    return {
      x: Math.min(Math.max(EDGE, open.x), maxX),
      y: Math.min(Math.max(EDGE, open.y), maxY),
    };
  });

  readonly submenu = computed<ContextMenuItem[] | null>(() => {
    const id = this.openSubmenuId();
    if (!id) {
      return null;
    }
    return this.items().find((item) => item.id === id)?.children ?? null;
  });

  constructor() {
    effect(() => {
      if (this.menus.openMenu()) {
        this.openSubmenuId.set(null);
        this.focusIndex.set(0);
        queueMicrotask(() => this.menuRef()?.nativeElement.focus());
      }
    });
    effect(() => {
      const open = this.menus.openMenu();
      if (!open) {
        return;
      }
      const close = (): void => this.menus.close();
      window.addEventListener('scroll', close, true);
      window.addEventListener('resize', close);
      return () => {
        window.removeEventListener('scroll', close, true);
        window.removeEventListener('resize', close);
      };
    });
  }

  label(item: ContextMenuItem): string {
    return this.t(item.labelKey, item.labelParams);
  }

  disabledReason(item: ContextMenuItem): string {
    return item.disabledReasonKey ? this.t(item.disabledReasonKey) : '';
  }

  onItemEnter(item: ContextMenuItem): void {
    this.openSubmenuId.set(item.children ? item.id : null);
  }

  onItemClick(item: ContextMenuItem): void {
    if (item.disabled || item.children) {
      return;
    }
    this.menus.close();
    try {
      void item.run?.();
    } catch {
    }
  }

  onSubItemClick(item: ContextMenuItem): void {
    if (item.disabled) {
      return;
    }
    this.menus.close();
    try {
      void item.run?.();
    } catch {
    }
  }

  onDocumentKeydown(event: KeyboardEvent): void {
    if (!this.menus.openMenu()) {
      return;
    }
    const focusable = this.focusable();
    switch (event.key) {
      case 'Escape':
        event.preventDefault();
        this.menus.close();
        break;
      case 'ArrowDown':
        event.preventDefault();
        this.focusIndex.update((i) => (focusable.length === 0 ? 0 : (i + 1) % focusable.length));
        this.focusCurrent();
        break;
      case 'ArrowUp':
        event.preventDefault();
        this.focusIndex.update((i) =>
          focusable.length === 0 ? 0 : (i - 1 + focusable.length) % focusable.length,
        );
        this.focusCurrent();
        break;
      case 'Enter':
      case ' ':
        event.preventDefault();
        focusable[this.focusIndex()]?.run?.();
        this.menus.close();
        break;
    }
  }

  private focusCurrent(): void {
    const root: Element = this.host.nativeElement;
    const el = root.querySelector<HTMLElement>(`[data-ctx-index="${this.focusIndex()}"]`);
    el?.focus();
  }

  onDocumentClick(event: MouseEvent): void {
    if (!this.menus.openMenu()) {
      return;
    }
    if (!this.host.nativeElement.contains(event.target as Node)) {
      this.menus.close();
    }
  }

  onDocumentContextMenu(event: MouseEvent): void {
    if (!this.menus.openMenu()) {
      const target = event.target as HTMLElement | null;
      const editable = target?.closest?.('input, textarea, [contenteditable="true"]');
      if (!editable || target?.closest?.('[appContextMenu]')) {
        event.preventDefault();
      }
      return;
    }
    if (this.host.nativeElement.contains(event.target as Node)) {
      event.preventDefault();
    }
  }
}
