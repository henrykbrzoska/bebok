
import { Injectable, signal } from '@angular/core';

export interface NewSessionRequest {
  directory: string;
  agent?: string;
}

@Injectable({ providedIn: 'root' })
export class NewSessionDialogStore {
  readonly request = signal<NewSessionRequest | null>(null);
  readonly open = () => this.request() !== null;

  openFor(directory: string, options: { agent?: string } = {}): void {
    this.request.set({ directory, agent: options.agent });
  }

  close(): void {
    this.request.set(null);
  }
}
