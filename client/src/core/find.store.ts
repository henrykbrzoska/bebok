
import { Injectable, computed, signal } from '@angular/core';

/** Options that turn a raw query into a matcher (see `find-matches.ts`). */
export interface FindOptions {
  matchCase: boolean;
  wholeWord: boolean;
  useRegex: boolean;
}

@Injectable({ providedIn: 'root' })
export class FindStore {
  readonly open = signal(false);
  readonly query = signal('');
  readonly matchCase = signal(false);
  readonly wholeWord = signal(false);
  readonly useRegex = signal(false);
  readonly total = signal(0);
  readonly activeIndex = signal(0);
  readonly limited = signal(false);
  readonly activeScope = signal<string | null>(null);

  readonly hasMatches = computed(() => this.total() > 0);

  readonly options = computed<FindOptions>(() => ({
    matchCase: this.matchCase(),
    wholeWord: this.wholeWord(),
    useRegex: this.useRegex(),
  }));

  openFind(scope: string): void {
    if (this.open()) {
      this.activeScope.set(scope);
      return;
    }
    this.activeScope.set(scope);
    this.total.set(0);
    this.activeIndex.set(0);
    this.limited.set(false);
    this.open.set(true);
  }

  closeFind(): void {
    this.open.set(false);
    this.activeScope.set(null);
    this.total.set(0);
    this.activeIndex.set(0);
    this.limited.set(false);
  }

  setQuery(query: string): void {
    if (this.query() === query) {
      return;
    }
    this.query.set(query);
    this.activeIndex.set(0);
    this.limited.set(false);
    this.total.set(0);
  }

  toggleMatchCase(): void {
    this.matchCase.update((value) => !value);
  }

  toggleWholeWord(): void {
    this.wholeWord.update((value) => !value);
  }

  toggleUseRegex(): void {
    this.useRegex.update((value) => !value);
  }

  setMatches(total: number, limited: boolean): void {
    const safeTotal = Number.isFinite(total) ? Math.max(0, Math.floor(total)) : 0;
    this.total.set(safeTotal);
    this.limited.set(safeTotal > 0 ? limited : false);
    if (safeTotal === 0) {
      this.activeIndex.set(0);
      return;
    }
    this.activeIndex.set(Math.min(this.activeIndex(), safeTotal - 1));
  }

  next(): void {
    const total = this.total();
    if (total <= 0) {
      return;
    }
    this.activeIndex.set((this.activeIndex() + 1) % total);
  }

  prev(): void {
    const total = this.total();
    if (total <= 0) {
      return;
    }
    this.activeIndex.set((this.activeIndex() - 1 + total) % total);
  }

  setActive(index: number): void {
    const total = this.total();
    if (total <= 0) {
      this.activeIndex.set(0);
      return;
    }
    if (!Number.isFinite(index)) {
      return;
    }
    this.activeIndex.set(Math.min(total - 1, Math.max(0, Math.floor(index))));
  }
}
