
import {
  ChangeDetectionStrategy,
  Component,
  effect,
  inject,
  input,
  output,
  signal,
} from '@angular/core';
import { Router } from '@angular/router';

import { EngineClient } from '../../core/engine-client.service';
import { ChangeBaseline } from '../../core/engine.dtos';
import { I18nService } from '../../i18n/i18n.service';
import { DiffViewComponent } from '../diff-view/diff-view';
import { ExplorerSelectionStore } from '../right-drawer/panels/explorer-selection.store';

@Component({
  selector: 'app-diff-overlay',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [DiffViewComponent],
  templateUrl: './diff-overlay.html',
  styleUrl: './diff-overlay.css',
  host: {
    '(document:keydown.escape)': 'close()',
  },
})
export class DiffOverlay {
  private readonly engine = inject(EngineClient);
  private readonly router = inject(Router);
  private readonly selection = inject(ExplorerSelectionStore);
  private readonly i18n = inject(I18nService);

  readonly t = this.i18n.t.bind(this.i18n);

  readonly sessionId = input.required<string>();
  readonly path = input.required<string>();
  readonly session = input<string | undefined>(undefined);
  readonly directory = input<string | null>(null);

  readonly closed = output<void>();
  readonly reverted = output<string>();

  readonly diff = signal<string | null>(null);
  readonly baseline = signal<ChangeBaseline | null>(null);
  readonly loading = signal(false);
  readonly reverting = signal(false);
  readonly error = signal<string | null>(null);

  constructor() {
    effect(() => {
      const id = this.sessionId();
      const path = this.path();
      const session = this.session();
      void this.load(id, path, session);
    });
  }

  close(): void {
    this.closed.emit();
  }

  async openInExplorer(): Promise<void> {
    const directory = this.directory();
    if (!directory) {
      return;
    }
    this.selection.select(directory, this.path());
    this.close();
    await this.router.navigate(['/explorer'], { queryParams: { directory } });
  }

  async revert(): Promise<void> {
    if (this.reverting()) {
      return;
    }
    if (!confirm(this.t('changes.revertConfirm', { path: this.path() }))) {
      return;
    }
    this.reverting.set(true);
    this.error.set(null);
    try {
      const result = await this.engine.revertSessionChange(
        this.sessionId(),
        this.path(),
        this.session(),
      );
      this.reverted.emit(result.path);
      this.close();
    } catch (err) {
      this.error.set(describe(err));
    } finally {
      this.reverting.set(false);
    }
  }

  private async load(id: string, path: string, session: string | undefined): Promise<void> {
    this.loading.set(true);
    this.error.set(null);
    this.diff.set(null);
    try {
      const res = await this.engine.sessionChangeDiff(id, path, session);
      if (this.sessionId() !== id || this.path() !== path || this.session() !== session) {
        return;
      }
      this.diff.set(res.diff);
      this.baseline.set(res.baseline);
    } catch (err) {
      this.error.set(describe(err));
    } finally {
      this.loading.set(false);
    }
  }
}

function describe(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}
