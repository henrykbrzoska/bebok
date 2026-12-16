
import { Injectable, inject, signal } from '@angular/core';

import { EngineClient } from './engine-client.service';

interface PickRequest {
  title: string;
  resolve: (path: string | null) => void;
}

@Injectable({ providedIn: 'root' })
export class DirectoryPicker {
  private readonly engine = inject(EngineClient);

  readonly request = signal<PickRequest | null>(null);

  async pick(title: string): Promise<string | null> {
    if (this.engine.platform === 'tauri') {
      try {
        return normalize(await this.engine.pickDirectory(title));
      } catch {
      }
    }
    return this.pickInApp(title);
  }

  private pickInApp(title: string): Promise<string | null> {
    this.request()?.resolve(null);
    return new Promise<string | null>((resolve) => {
      this.request.set({ title, resolve: (path) => resolve(normalize(path)) });
    });
  }

  resolve(path: string | null): void {
    const pending = this.request();
    this.request.set(null);
    pending?.resolve(path);
  }
}

function normalize(path: string | null): string | null {
  const value = path?.trim();
  return value ? value : null;
}
