
import { ChangeDetectionStrategy, Component, OnDestroy, computed, effect, ElementRef, inject, input, model, signal, viewChild } from '@angular/core';
import { FormsModule } from '@angular/forms';

import { I18nService } from '../../i18n/i18n.service';

export interface ModelGroup {
  provider: string;
  items: string[];
}

/** Split `provider/model` for grouped display (`short` drops the prefix). */
export function splitModelOption(id: string): { provider: string; short: string } {
  const slash = id.indexOf('/');
  if (slash < 0) {
    return { provider: '', short: id };
  }
  return { provider: id.slice(0, slash), short: id.slice(slash + 1) };
}

/** Case-insensitive substring filter over the full `provider/model` ids. */
export function filterModelOptions(models: readonly string[], filter: string): string[] {
  const needle = filter.trim().toLowerCase();
  if (!needle) {
    return [...models];
  }
  return models.filter((m) => m.toLowerCase().includes(needle));
}

/** True when the id targets the Batch API (`:batch` suffix, case-insensitive). */
export function isBatchModel(id: string): boolean {
  const slash = id.lastIndexOf('/');
  const name = slash < 0 ? id : id.slice(slash + 1);
  return name.toLowerCase().endsWith(':batch');
}
/** Group ids by provider prefix, preserving first-seen order. */
export function groupModelOptions(models: readonly string[]): ModelGroup[] {
  const groups: ModelGroup[] = [];
  const byProvider = new Map<string, string[]>();
  for (const id of models) {
    const { provider } = splitModelOption(id);
    const list = byProvider.get(provider);
    if (list) {
      list.push(id);
    } else {
      byProvider.set(provider, [id]);
    }
  }
  for (const [provider, items] of byProvider) {
    groups.push({ provider, items });
  }
  return groups;
}

@Component({
  selector: 'app-model-select',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [FormsModule],
  templateUrl: './model-select.html',
  styleUrl: './model-select.css',
  host: { '(document:click)': 'onDocumentClick($event)', '(document:keydown)': 'onDocumentKeydown($event)' },
})
export class ModelSelect implements OnDestroy {
  private readonly el = inject(ElementRef<HTMLElement>);
  private readonly i18n = inject(I18nService);
  readonly t = this.i18n.t.bind(this.i18n);

  /**
   * Narrow viewport (≤700px, same breakpoint as the chat's mobile toolbar):
   * the panel renders as a fixed bottom sheet with a backdrop instead of an
   * absolute dropdown, so a scrolling/overflow parent cannot clip it.
   */
  private readonly narrowQuery =
    typeof window !== 'undefined' && typeof window.matchMedia === 'function'
      ? window.matchMedia('(max-width: 700px)')
      : null;
  readonly narrow = signal(this.narrowQuery?.matches ?? false);
  private readonly onNarrowChange = (event: MediaQueryListEvent): void => {
    this.narrow.set(event.matches);
    if (!event.matches) {
      this.open.set(false);
    }
  };

  /** Full `provider/model` ids to offer. */
  readonly models = input.required<string[]>();
  readonly value = model<string>('');
  readonly defaultLabel = input.required<string>();
  readonly buttonClass = input('');
  readonly testId = input<string | null>(null);
  readonly disabled = input(false);

  readonly open = signal(false);
  readonly filter = signal('');
  readonly highlight = signal(0);
  readonly searchInput = viewChild<ElementRef<HTMLInputElement>>('search');

  readonly options = computed<string[]>(() => {
    const list = this.models();
    const current = this.value();
    if (current && !list.includes(current)) {
      return [current, ...list];
    }
    return list;
  });

  readonly filtered = computed<string[]>(() => filterModelOptions(this.options(), this.filter()));
  readonly groups = computed<ModelGroup[]>(() => groupModelOptions(this.filtered()));
  readonly flatRows = computed<string[]>(() => ['', ...this.filtered()]);

  readonly displayText = computed(() => this.value() || this.defaultLabel());
  readonly displayTitle = computed(() => this.value() || this.defaultLabel());

  constructor() {
    this.narrowQuery?.addEventListener('change', this.onNarrowChange);
    // A new filter (or reopen) invalidates the keyboard highlight.
    effect(() => {
      this.filter();
      this.open();
      this.highlight.set(0);
    });
  }

  ngOnDestroy(): void {
    this.narrowQuery?.removeEventListener('change', this.onNarrowChange);
  }

  toggle(event: Event): void {
    event.stopPropagation();
    if (this.disabled()) {
      return;
    }
    this.open.update((o) => !o);
    if (this.open()) {
      this.filter.set('');
      // The panel renders on the next change-detection pass; focus afterwards.
      this.focusAndRevealSelected();
    }
  }

  /** Close the panel (backdrop tap, Escape). */
  close(): void {
    this.open.set(false);
  }

  /**
   * Focus the search box (auto-focus on open) and scroll the currently
   * selected option into view so a long, grouped list opens at the choice.
   */
  private focusAndRevealSelected(): void {
    setTimeout(() => {
      try {
        this.searchInput()?.nativeElement.focus({ preventScroll: true });
      } catch {
        this.searchInput()?.nativeElement.focus();
      }
      const selected = this.el.nativeElement.querySelector('.ms-option.selected');
      if (selected && typeof selected.scrollIntoView === 'function') {
        selected.scrollIntoView({ block: 'nearest' });
      }
    }, 0);
  }

  pick(id: string): void {
    this.value.set(id);
    this.open.set(false);
  }

  shortName(id: string): string {
    return splitModelOption(id).short;
  }

  isBatch(id: string): boolean {
    return isBatchModel(id);
  }

  onSearchKeydown(event: KeyboardEvent): void {
    const rows = this.flatRows();
    if (event.key === 'Escape') {
      event.preventDefault();
      this.open.set(false);
    } else if (event.key === 'Enter') {
      event.preventDefault();
      this.pick(rows[Math.min(this.highlight(), rows.length - 1)] ?? '');
    } else if (event.key === 'ArrowDown') {
      event.preventDefault();
      this.highlight.update((h) => Math.min(h + 1, rows.length - 1));
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      this.highlight.update((h) => Math.max(h - 1, 0));
    }
  }

  onDocumentClick(event: Event): void {
    if (this.open() && !this.el.nativeElement.contains(event.target as Node)) {
      this.open.set(false);
    }
  }

  onDocumentKeydown(event: KeyboardEvent): void {
    if (event.key === 'Escape' && this.open()) {
      this.open.set(false);
    }
  }
}
