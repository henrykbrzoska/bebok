
import { Injectable, inject, signal } from '@angular/core';

import { UiPrefsStore } from './ui-prefs.store';

/** F6-10: one explicit "jump to this file in Preview" request. A plain nonce */
export interface PreviewRequest {
  directory: string;
  path: string;
  nonce: number;
  line?: number;
  column?: number;
}

/** F7-3: one explicit "open this file in the full-screen Explorer" request, */
export interface ExplorerOpenRequest {
  directory: string;
  path: string;
  nonce: number;
  line?: number;
  column?: number;
}

function lineFields(line?: number, column?: number): { line?: number; column?: number } {
  if (!line || line < 1) {
    return {};
  }
  return column && column > 0 ? { line, column } : { line };
}

@Injectable({ providedIn: 'root' })
export class ExplorerSelectionStore {
  readonly selectedPath = signal<string | null>(null);
  readonly directory = signal<string | null>(null);
  readonly previewRequest = signal<PreviewRequest | null>(null);
  readonly openRequest = signal<ExplorerOpenRequest | null>(null);

  private readonly prefs = inject(UiPrefsStore);

  private previewNonce = 0;
  private openNonce = 0;

  select(directory: string | null, path: string | null): void {
    this.directory.set(directory);
    this.selectedPath.set(path);
  }

  clear(): void {
    this.selectedPath.set(null);
  }

  openInPreview(directory: string, path: string, line?: number, column?: number): void {
    this.select(directory, path);
    this.previewNonce += 1;
    this.previewRequest.set({ directory, path, nonce: this.previewNonce, ...lineFields(line, column) });
    this.prefs.revealRightDrawerPanel('preview');
  }

  openInExplorer(directory: string, path: string, line?: number, column?: number): void {
    this.select(directory, path);
    this.openNonce += 1;
    this.openRequest.set({ directory, path, nonce: this.openNonce, ...lineFields(line, column) });
  }

  clearOpenRequest(): void {
    this.openRequest.set(null);
  }
}
