
import { Injectable, signal } from '@angular/core';

export type DiffViewMode = 'unified' | 'split';

const KEY = 'bebok.ui.diffViewMode';

function read(): DiffViewMode {
  try {
    return localStorage.getItem(KEY) === 'split' ? 'split' : 'unified';
  } catch {
    return 'unified';
  }
}

@Injectable({ providedIn: 'root' })
export class DiffViewStore {
  readonly mode = signal<DiffViewMode>(read());

  setMode(mode: DiffViewMode): void {
    this.mode.set(mode);
    try {
      localStorage.setItem(KEY, mode);
    } catch {
    }
  }

  toggle(): void {
    this.setMode(this.mode() === 'unified' ? 'split' : 'unified');
  }
}
