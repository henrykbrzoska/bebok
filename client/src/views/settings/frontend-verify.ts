
import { Component, computed, inject, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';

import { EngineClient } from '../../core/engine-client.service';
import {
  BUILD_TEST_MODES,
  BuildTestMode,
  FRONTEND_VERIFY_MODES,
  FrontendVerify,
  isBuildTestMode,
  isFrontendVerify,
} from '../../core/engine.dtos';
import { I18nService } from '../../i18n/i18n.service';
import { SettingsStore } from './settings.store';

/** Engine default when no layer sets `verify.frontend`. */
export const DEFAULT_FRONTEND_VERIFY: FrontendVerify = 'auto';

export type VerifyScope = 'global' | 'project';

/** Read `verify.frontend` out of a raw config-layer JSON text (as served by */
export function layerFrontendVerify(content: string | undefined): FrontendVerify | null {
  if (!content) {
    return null;
  }
  try {
    const parsed = JSON.parse(content) as { verify?: { frontend?: unknown } };
    const raw = parsed?.verify?.frontend;
    return isFrontendVerify(raw) ? raw : null;
  } catch {
    return null;
  }
}

@Component({
  selector: 'app-settings-frontend-verify',
  imports: [FormsModule],
  templateUrl: './frontend-verify.html',
  styleUrls: ['./settings-shared.css', './frontend-verify.css'],
})
export class FrontendVerifyCard {
  private readonly i18n = inject(I18nService);
  private readonly engine = inject(EngineClient);

  readonly store = inject(SettingsStore);
  readonly t = this.i18n.t.bind(this.i18n);

  readonly modes = FRONTEND_VERIFY_MODES;

  readonly scope = signal<VerifyScope>('project');

  readonly mode = computed<FrontendVerify>(() => {
    const raw = this.store.config()?.config.verify?.frontend;
    return isFrontendVerify(raw) ? raw : DEFAULT_FRONTEND_VERIFY;
  });

  readonly pending = signal<FrontendVerify | null>(null);

  readonly hasChanges = computed(() => {
    const p = this.pending();
    return p !== null && p !== this.mode();
  });

  readonly projectOverride = computed<FrontendVerify | null>(() =>
    layerFrontendVerify(this.store.config()?.scopes?.project?.content),
  );

  readonly effectiveMode = computed<FrontendVerify>(() => this.pending() ?? this.mode());

  modeLabel(mode: FrontendVerify): string {
    switch (mode) {
      case 'ask':
        return this.t('settings.frontendVerifyAsk');
      case 'off':
        return this.t('settings.frontendVerifyOff');
      default:
        return this.t('settings.frontendVerifyAuto');
    }
  }

  modeHelp(mode: FrontendVerify): string {
    switch (mode) {
      case 'ask':
        return this.t('settings.frontendVerifyAskHelp');
      case 'off':
        return this.t('settings.frontendVerifyOffHelp');
      default:
        return this.t('settings.frontendVerifyAutoHelp');
    }
  }

  setScope(raw: string): void {
    this.scope.set(raw === 'global' ? 'global' : 'project');
  }

  selectMode(raw: string): void {
    const mode = isFrontendVerify(raw) ? raw : DEFAULT_FRONTEND_VERIFY;
    this.pending.set(mode);
  }

  async save(): Promise<void> {
    const mode = this.pending() ?? this.mode();
    const dir = this.store.directory();
    if (!dir || this.store.saving()) {
      return;
    }
    this.store.saving.set(true);
    this.store.error.set(null);
    this.store.saved.set(null);
    try {
      const sibling = this.store.config()?.config.verify?.buildTest;
      const verify: { frontend: FrontendVerify; buildTest?: BuildTestMode } = {
        frontend: mode,
      };
      if (isBuildTestMode(sibling)) {
        verify.buildTest = sibling;
      }
      const cfg = await this.engine.putConfig(dir, { verify }, { scope: this.scope() });
      this.store.applyConfig(cfg);
      this.pending.set(null);
      this.store.saved.set(this.t('settings.frontendVerifySaved'));
    } catch (err) {
      this.store.error.set(this.store.describe(err));
    } finally {
      this.store.saving.set(false);
    }
  }
}
