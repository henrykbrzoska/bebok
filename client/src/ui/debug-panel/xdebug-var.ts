/**
 * One node of the Xdebug Variables tree. Arrays and objects load their
 * children lazily (`GET /xdebug/session/{id}/property?name=<fullname>`), one
 * page at a time ("more" when `numchildren` exceeds what is loaded).
 */

import { ChangeDetectionStrategy, Component, computed, inject, input, signal } from '@angular/core';

import { XdebugProperty } from '../../core/engine.dtos';
import { XdebugStore } from '../../core/xdebug.store';
import { I18nService } from '../../i18n/i18n.service';

/** Short display of a property's value (`"abc"`, `42`, `array(3)`, `Foo`). */
export function xdebugValue(p: XdebugProperty): string {
  switch (p.type) {
    case 'string': {
      const v = p.value ?? '';
      const more = p.size !== undefined && p.size > v.length ? '…' : '';
      return `"${v}${more}"`;
    }
    case 'array':
      return `array(${p.numchildren})`;
    case 'object':
      return p.classname ?? 'object';
    case 'null':
    case 'uninitialized':
      return p.type;
    default:
      return p.value ?? '';
  }
}

@Component({
  selector: 'app-xdebug-var',
  changeDetection: ChangeDetectionStrategy.OnPush,
  template: `
    <div class="var" [style.padding-left.px]="level() * 12 + 4">
      @if (expandable()) {
        <button
          type="button"
          class="twisty"
          data-testid="xdebug-var-toggle"
          (click)="toggle()"
          [attr.aria-expanded]="open()"
          [attr.aria-label]="prop().name"
        >
          {{ open() ? '▾' : '▸' }}
        </button>
      } @else {
        <span class="twisty" aria-hidden="true"></span>
      }
      <span class="name" [title]="prop().fullname">{{ prop().name }}</span>
      <span class="eq">=</span>
      <span class="value" [attr.data-type]="prop().type" [title]="valueTitle()">{{ display() }}</span>
      <span class="type">{{ prop().type }}</span>
    </div>
    @if (open()) {
      @if (loading()) {
        <div class="hint" [style.padding-left.px]="(level() + 1) * 12 + 18">{{ t('xdebug.loading') }}</div>
      }
      @if (error()) {
        <div class="hint err" [style.padding-left.px]="(level() + 1) * 12 + 18">{{ error() }}</div>
      }
      @for (child of children(); track child.fullname + '#' + $index) {
        <app-xdebug-var [prop]="child" [context]="context()" [level]="level() + 1" />
      }
      @if (hasMore()) {
        <button
          type="button"
          class="more"
          data-testid="xdebug-var-more"
          [style.margin-left.px]="(level() + 1) * 12 + 18"
          (click)="loadMore()"
          [disabled]="loading()"
        >
          {{ t('xdebug.more', { n: prop().numchildren - children().length }) }}
        </button>
      }
    }
  `,
  styles: [
    `
      :host {
        display: block;
      }
      .var {
        display: flex;
        align-items: baseline;
        gap: 4px;
        min-width: 0;
        font-family: var(--font-mono);
        font-size: var(--fs-11);
        line-height: 1.6;
        white-space: nowrap;
      }
      .var:hover {
        background: var(--surface-2);
      }
      .twisty {
        flex: none;
        width: 12px;
        border: none;
        background: transparent;
        padding: 0;
        color: var(--text-muted);
        cursor: pointer;
        font-size: var(--fs-10);
      }
      .name {
        flex: none;
        color: var(--code-text-strong);
      }
      .eq {
        flex: none;
        color: var(--text-faint);
      }
      .value {
        flex: 1 1 auto;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        color: var(--accent);
      }
      .value[data-type='string'] {
        color: var(--diff-add-text);
      }
      .value[data-type='array'],
      .value[data-type='object'] {
        color: var(--text-muted);
      }
      .value[data-type='null'],
      .value[data-type='uninitialized'] {
        color: var(--text-faint);
        font-style: italic;
      }
      .type {
        flex: none;
        font-size: var(--fs-10);
        color: var(--text-faint);
      }
      .hint {
        font-size: var(--fs-10);
        color: var(--text-faint);
      }
      .hint.err {
        color: var(--danger);
      }
      .more {
        border: none;
        background: transparent;
        padding: 0;
        color: var(--accent);
        font-size: var(--fs-10);
        cursor: pointer;
      }
    `,
  ],
})
export class XdebugVar {
  private readonly store = inject(XdebugStore);
  private readonly i18n = inject(I18nService);
  readonly t = this.i18n.t.bind(this.i18n);

  readonly prop = input.required<XdebugProperty>();
  /** DBGp context id (0 = Locals, 1 = Superglobals, ...). */
  readonly context = input(0);
  readonly level = input(0);

  readonly open = signal(false);
  readonly loading = signal(false);
  readonly error = signal<string | null>(null);
  /** Children fetched on expand (null = use what came with the parent). */
  private readonly loaded = signal<XdebugProperty[] | null>(null);
  private page = 0;

  readonly expandable = computed(() => this.prop().has_children || this.prop().numchildren > 0);
  readonly display = computed(() => xdebugValue(this.prop()));
  readonly valueTitle = computed(() => {
    const p = this.prop();
    return p.value ?? this.display();
  });
  readonly children = computed(() => this.loaded() ?? this.prop().children ?? []);
  readonly hasMore = computed(
    () => this.loaded() !== null && this.children().length < this.prop().numchildren,
  );

  async toggle(): Promise<void> {
    if (this.open()) {
      this.open.set(false);
      return;
    }
    this.open.set(true);
    if (this.loaded() === null) {
      this.page = 0;
      await this.fetch(0, false);
    }
  }

  async loadMore(): Promise<void> {
    await this.fetch(this.page + 1, true);
  }

  private async fetch(page: number, append: boolean): Promise<void> {
    this.loading.set(true);
    this.error.set(null);
    try {
      const p = await this.store.property(this.prop().fullname, this.context(), page);
      const kids = p?.children ?? [];
      this.page = page;
      this.loaded.set(append ? [...(this.loaded() ?? []), ...kids] : kids);
    } catch (err) {
      this.error.set(err instanceof Error ? err.message : String(err));
      if (!append && this.prop().children?.length) {
        this.loaded.set(null);
      }
    } finally {
      this.loading.set(false);
    }
  }
}
