import { Component, OnDestroy, computed, effect, inject, signal } from '@angular/core';

import { EngineClient } from '../../core/engine-client.service';
import {
  EngineEvent,
  LocalModelInfo,
  LocalModelState,
  ModelDownloadProgress,
} from '../../core/engine.dtos';
import { EventsStore } from '../../core/events.store';
import { MessageKey } from '../../i18n';
import { I18nService } from '../../i18n/i18n.service';
import { ToastStore } from '../../ui/toast/toast.store';
import { SettingsStore } from './settings.store';

const STATE_KEYS: Record<LocalModelState, MessageKey> = {
  not_downloaded: 'settings.localModelsStateNotDownloaded',
  downloading: 'settings.localModelsStateDownloading',
  downloaded: 'settings.localModelsStateDownloaded',
  starting: 'settings.localModelsStateStarting',
  running: 'settings.localModelsStateRunning',
  stopped: 'settings.localModelsStateStopped',
  error: 'settings.localModelsStateError',
};

const DELETEABLE_STATES: readonly LocalModelState[] = [
  'downloaded',
  'running',
  'error',
  'downloading',
  'starting',
];

@Component({
  selector: 'app-local-models-card',
  imports: [],
  templateUrl: './local-models-card.html',
  styleUrls: ['./settings-shared.css', './local-models-card.css'],
})
export class LocalModelsCard implements OnDestroy {
  private readonly i18n = inject(I18nService);
  private readonly engine = inject(EngineClient);
  private readonly toasts = inject(ToastStore);
  private readonly events = inject(EventsStore);

  readonly store = inject(SettingsStore);
  readonly t = this.i18n.t.bind(this.i18n);

  readonly models = signal<LocalModelInfo[]>([]);
  readonly loading = signal(false);
  readonly loadError = signal<string | null>(null);
  readonly progress = signal<Record<string, ModelDownloadProgress>>({});
  readonly starting = signal<Record<string, boolean>>({});
  readonly busy = signal<Record<string, boolean>>({});

  readonly computerUseEnabled = signal(false);
  readonly computerUseModel = signal('');
  readonly computerUseMaxSteps = signal(10);
  readonly computerUseDisplay = signal(0);
  readonly computerUseSaving = signal(false);

  readonly llamaServerPath = signal('');
  readonly llamaSaving = signal(false);

  readonly modelOptions = computed<{ value: string; label: string }[]>(() => {
    const options = this.models().map((m) => ({
      value: m.model,
      label: m.name || m.model,
    }));
    const current = this.computerUseModel();
    if (current && !options.some((o) => o.value === current)) {
      options.push({ value: current, label: current });
    }
    return options;
  });

  readonly selectedModelState = computed<LocalModelState | null>(() => {
    const current = this.computerUseModel();
    if (!current) {
      return null;
    }
    return this.models().find((m) => m.model === current)?.state ?? null;
  });

  private readonly off: () => void;
  /** User edited the computer-use fields (unsaved): skip config-driven resync. */
  private formDirty = false;
  private destroyed = false;

  constructor() {
    this.off = this.events.onEvent((ev) => this.onEngineEvent(ev));
    effect(() => {
      const cfg = this.store.config()?.config;
      if (!cfg) {
        return;
      }
      const cu = cfg.computer_use;
      this.computerUseEnabled.set(cu?.enabled === true);
      if (!this.formDirty && !this.destroyed) {
        this.computerUseModel.set(cu?.model ?? '');
        this.computerUseMaxSteps.set(
          typeof cu?.max_steps === 'number' ? cu.max_steps : 10,
        );
        this.computerUseDisplay.set(typeof cu?.display === 'number' ? cu.display : 0);
      }
      this.llamaServerPath.set(cfg.local_models?.llama_server_path ?? '');
    });
    void this.refresh();
  }

  ngOnDestroy(): void {
    this.destroyed = true;
    this.off();
  }

  async refresh(): Promise<void> {
    this.loading.set(true);
    this.loadError.set(null);
    try {
      const res = await this.engine.listLocalModels();
      const list = Array.isArray(res?.models) ? res.models : [];
      this.models.set(list);
    } catch (err) {
      this.loadError.set(describe(err));
    } finally {
      this.loading.set(false);
    }
  }

  stateLabel(state: LocalModelState): string {
    const key = STATE_KEYS[state];
    return key ? this.t(key) : state;
  }

  formatBytes(bytes: number): string {
    if (!Number.isFinite(bytes) || bytes <= 0) {
      return '0 B';
    }
    const units = ['B', 'KB', 'MB', 'GB', 'TB'];
    let value = bytes;
    let unit = 0;
    while (value >= 1024 && unit < units.length - 1) {
      value /= 1024;
      unit += 1;
    }
    const text = unit === 0 || value >= 10 ? Math.round(value).toString() : value.toFixed(1);
    return `${text} ${units[unit]}`;
  }

  sizeText(m: LocalModelInfo): string {
    return this.t('settings.localModelsSize', {
      downloaded: this.formatBytes(m.downloaded),
      size: this.formatBytes(m.size),
    });
  }

  /** Progress bar width (0..100): live event first, then the list snapshot. */
  percent(m: LocalModelInfo): number {
    const live = this.progress()[m.id];
    const downloaded = live ? live.downloaded : m.downloaded;
    const total = live ? live.total : m.size;
    if (!(total > 0)) {
      return 0;
    }
    return Math.max(0, Math.min(100, (downloaded / total) * 100));
  }

  canDownload(m: LocalModelInfo): boolean {
    return (m.state === 'not_downloaded' || m.state === 'error') && !this.busy()[m.id];
  }

  canStart(m: LocalModelInfo): boolean {
    return m.state === 'downloaded' && !this.busy()[m.id] && !this.starting()[m.id];
  }

  canStop(m: LocalModelInfo): boolean {
    return (
      (m.state === 'running' || m.state === 'starting' || this.starting()[m.id] === true) &&
      !this.busy()[m.id]
    );
  }

  canDelete(m: LocalModelInfo): boolean {
    return (
      (DELETEABLE_STATES.includes(m.state) || this.starting()[m.id] === true) &&
      !this.busy()[m.id]
    );
  }

  isStarting(m: LocalModelInfo): boolean {
    return this.starting()[m.id] === true;
  }

  async download(m: LocalModelInfo): Promise<void> {
    if (this.busy()[m.id]) {
      return;
    }
    this.setBusy(m.id, true);
    try {
      await this.engine.downloadLocalModel(m.id);
      this.patchModel(m.id, { state: 'downloading' });
    } catch (err) {
      this.toastError('settings.localModelsActionError', err);
    } finally {
      this.setBusy(m.id, false);
    }
  }

  async start(m: LocalModelInfo): Promise<void> {
    if (this.busy()[m.id] || this.starting()[m.id]) {
      return;
    }
    this.setStarting(m.id, true);
    try {
      const res = await this.engine.startLocalModel(m.id);
      const state: LocalModelState =
        typeof res?.state === 'string' ? (res.state as LocalModelState) : 'running';
      this.patchModel(m.id, {
        state,
        ...(typeof res?.port === 'number' ? { port: res.port } : {}),
      });
      this.setStarting(m.id, false);
      await this.refresh();
    } catch (err) {
      this.setStarting(m.id, false);
      this.toastError('settings.localModelsActionError', err);
      await this.refresh();
    }
  }

  async stop(m: LocalModelInfo): Promise<void> {
    if (this.busy()[m.id]) {
      return;
    }
    this.setBusy(m.id, true);
    try {
      await this.engine.stopLocalModel(m.id);
      this.patchModel(m.id, { state: 'stopped' });
      this.setStarting(m.id, false);
    } catch (err) {
      this.toastError('settings.localModelsActionError', err);
    } finally {
      this.setBusy(m.id, false);
    }
    await this.refresh();
  }

  async remove(m: LocalModelInfo): Promise<void> {
    if (this.busy()[m.id]) {
      return;
    }
    if (!window.confirm(this.t('settings.localModelsDeleteConfirm', { name: m.name || m.id }))) {
      return;
    }
    this.setBusy(m.id, true);
    try {
      await this.engine.deleteLocalModel(m.id);
      this.models.update((list) => list.filter((x) => x.id !== m.id));
      this.progress.update((map) => {
        const next = { ...map };
        delete next[m.id];
        return next;
      });
      this.setStarting(m.id, false);
    } catch (err) {
      this.toastError('settings.localModelsActionError', err);
    } finally {
      this.setBusy(m.id, false);
    }
  }

  setComputerUseEnabled(enabled: boolean): void {
    const previous = this.computerUseEnabled();
    this.computerUseEnabled.set(enabled);
    void this.saveComputerUseEnabled(enabled, previous);
  }

  setComputerUseModel(value: string): void {
    this.formDirty = true;
    this.computerUseModel.set(value);
  }

  setComputerUseMaxSteps(value: number): void {
    this.formDirty = true;
    this.computerUseMaxSteps.set(value);
  }

  setComputerUseDisplay(value: number): void {
    this.formDirty = true;
    this.computerUseDisplay.set(value);
  }

  async saveComputerUse(): Promise<void> {
    const dir = this.store.directory();
    if (!dir || this.computerUseSaving()) {
      return;
    }
    const steps = Number.isFinite(this.computerUseMaxSteps())
      ? Math.max(1, Math.round(this.computerUseMaxSteps()))
      : 10;
    const display = Number.isFinite(this.computerUseDisplay())
      ? Math.max(0, Math.round(this.computerUseDisplay()))
      : 0;
    this.computerUseSaving.set(true);
    try {
      const cfg = await this.engine.putConfig(dir, {
        computer_use: {
          enabled: this.computerUseEnabled(),
          model: this.computerUseModel().trim(),
          max_steps: steps,
          display,
        },
      });
      this.formDirty = false;
      this.store.applyConfig(cfg);
      this.toasts.show(this.t('settings.computerUseSaved'), { kind: 'success' });
    } catch (err) {
      this.toastError('settings.computerUseError', err);
    } finally {
      this.computerUseSaving.set(false);
    }
  }

  setLlamaServerPath(value: string): void {
    this.llamaServerPath.set(value);
  }

  async saveLlamaServerPath(): Promise<void> {
    const dir = this.store.directory();
    if (!dir || this.llamaSaving()) {
      return;
    }
    this.llamaSaving.set(true);
    try {
      const cfg = await this.engine.putConfig(
        dir,
        { local_models: { llama_server_path: this.llamaServerPath().trim() } },
        { scope: 'global' },
      );
      this.store.applyConfig(cfg);
      this.toasts.show(this.t('settings.localModelsLlamaSaved'), { kind: 'success' });
    } catch (err) {
      this.toastError('settings.localModelsLlamaError', err);
    } finally {
      this.llamaSaving.set(false);
    }
  }

  private async saveComputerUseEnabled(enabled: boolean, previous: boolean): Promise<void> {
    const dir = this.store.directory();
    if (!dir) {
      this.computerUseEnabled.set(previous);
      return;
    }
    try {
      const cfg = await this.engine.putConfig(dir, { computer_use: { enabled } });
      this.store.applyConfig(cfg);
    } catch (err) {
      this.computerUseEnabled.set(previous);
      this.toastError('settings.computerUseError', err);
    }
  }

  private onEngineEvent(event: EngineEvent): void {
    if (this.destroyed || !event) {
      return;
    }
    const props = event.properties ?? {};
    const id = typeof props['id'] === 'string' ? props['id'] : '';
    if (!id) {
      return;
    }
    if (event.type === 'model.download.progress') {
      const downloaded = typeof props['downloaded'] === 'number' ? props['downloaded'] : 0;
      const total = typeof props['total'] === 'number' ? props['total'] : 0;
      this.progress.update((map) => ({ ...map, [id]: { id, downloaded, total } }));
      return;
    }
    if (event.type === 'model.state') {
      const rawState = props['state'];
      if (typeof rawState !== 'string') {
        return;
      }
      const state = rawState as LocalModelState;
      const port = typeof props['port'] === 'number' ? props['port'] : undefined;
      this.patchModel(id, port === undefined ? { state } : { state, port });
      if (state !== 'starting' && state !== 'downloading') {
        this.setStarting(id, false);
      }
      if (state === 'downloaded' || state === 'running' || state === 'error') {
        void this.refresh();
      }
    }
  }

  private patchModel(id: string, patch: Partial<LocalModelInfo>): void {
    this.models.update((list) =>
      list.map((m) => {
        if (m.id !== id) {
          return m;
        }
        const next = { ...m, ...patch };
        if (patch.state && patch.state !== 'running' && patch.port === undefined) {
          delete next.port;
        }
        return next;
      }),
    );
  }

  private setStarting(id: string, value: boolean): void {
    this.starting.update((map) => ({ ...map, [id]: value }));
  }

  private setBusy(id: string, value: boolean): void {
    this.busy.update((map) => ({ ...map, [id]: value }));
  }

  private toastError(key: MessageKey, err: unknown): void {
    this.toasts.show(this.t(key, { msg: describe(err) }), { kind: 'danger' });
  }
}

function describe(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}
