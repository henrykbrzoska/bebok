/**
 * "Xdebug" card, shown in Settings -> General (project scope).
 *
 * Edits the project's `xdebug` config section: master toggle, DBGp listener
 * (port, bind address), IDE key filter, break at first line, and the server
 * list. A server maps server paths to project paths (`/var/www/html` -> `.`
 * for ddev / Docker) and may carry an SSH reverse tunnel for a remote host
 * (`ssh -N -R <remote_port>:127.0.0.1:<port> user@host`). Saving writes the
 * whole section with `PUT /config` (`{ xdebug: {...} }`); the engine reloads
 * the instance, (un)registers the `xdebug_*` agent tools and restarts the
 * listener when the port, bind address or tunnels changed.
 */

import {
  ChangeDetectionStrategy,
  Component,
  computed,
  effect,
  inject,
  signal,
  untracked,
} from '@angular/core';

import { EngineClient } from '../../core/engine-client.service';
import {
  XdebugConfigDto,
  XdebugPathMapping,
  XdebugServerDto,
  XdebugSshTunnel,
} from '../../core/engine.dtos';
import { XdebugStore } from '../../core/xdebug.store';
import { I18nService } from '../../i18n/i18n.service';
import { SettingsStore } from './settings.store';

/** Editable form shape: every field present, tunnel args as one string. */
interface TunnelForm {
  enabled: boolean;
  target: string;
  remote_port: number;
  ssh_port: string;
  identity_file: string;
  extra_args: string;
}

interface ServerForm {
  name: string;
  host: string;
  mappings: XdebugPathMapping[];
  tunnel: TunnelForm | null;
  trigger_value: string;
}

interface XdebugForm {
  enabled: boolean;
  port: number;
  bind: string;
  break_at_first_line: boolean;
  idekey: string;
  max_children: number;
  max_data: number;
  max_depth: number;
  servers: ServerForm[];
}

const DEFAULT_PORT = 9003;

/**
 * `autoEnabled`: what the engine runs with when `enabled` is not set (on for
 * PHP / ddev projects), so the checkbox shows the effective state.
 */
function toForm(raw: XdebugConfigDto | boolean | undefined | null, autoEnabled = false): XdebugForm {
  const c: XdebugConfigDto = typeof raw === 'boolean' ? { enabled: raw } : (raw ?? {});
  return {
    enabled: c.enabled ?? autoEnabled,
    port: c.port ?? DEFAULT_PORT,
    bind: c.bind ?? '0.0.0.0',
    break_at_first_line: !!c.break_at_first_line,
    idekey: c.idekey ?? '',
    max_children: c.max_children ?? 100,
    max_data: c.max_data ?? 10_000,
    max_depth: c.max_depth ?? 1,
    servers: (c.servers ?? []).map((s) => ({
      name: s.name ?? '',
      host: s.host ?? '',
      trigger_value: s.trigger_value ?? '',
      mappings: (s.mappings ?? []).map((m) => ({ remote: m.remote ?? '', local: m.local ?? '' })),
      tunnel: s.tunnel
        ? {
            enabled: s.tunnel.enabled !== false,
            target: s.tunnel.target ?? '',
            remote_port: s.tunnel.remote_port ?? DEFAULT_PORT,
            ssh_port: s.tunnel.ssh_port ? String(s.tunnel.ssh_port) : '',
            identity_file: s.tunnel.identity_file ?? '',
            extra_args: (s.tunnel.extra_args ?? []).join(' '),
          }
        : null,
    })),
  };
}

function fromForm(f: XdebugForm): XdebugConfigDto {
  return {
    enabled: f.enabled,
    port: f.port,
    bind: f.bind.trim() || '0.0.0.0',
    break_at_first_line: f.break_at_first_line,
    idekey: f.idekey.trim(),
    max_children: f.max_children,
    max_data: f.max_data,
    max_depth: f.max_depth,
    servers: f.servers.map((s): XdebugServerDto => {
      const tunnel: XdebugSshTunnel | null = s.tunnel
        ? {
            enabled: s.tunnel.enabled,
            target: s.tunnel.target.trim(),
            remote_port: s.tunnel.remote_port || DEFAULT_PORT,
            ssh_port: Number(s.tunnel.ssh_port) > 0 ? Number(s.tunnel.ssh_port) : null,
            identity_file: s.tunnel.identity_file.trim() || null,
            extra_args: s.tunnel.extra_args.split(/\s+/).filter(Boolean),
          }
        : null;
      return {
        name: s.name.trim(),
        host: s.host.trim(),
        trigger_value: s.trigger_value.trim(),
        mappings: s.mappings
          .map((m) => ({ remote: m.remote.trim(), local: m.local.trim() || '.' }))
          .filter((m) => m.remote),
        tunnel,
      };
    }),
  };
}

function describe(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

@Component({
  selector: 'app-xdebug-card',
  changeDetection: ChangeDetectionStrategy.OnPush,
  templateUrl: './xdebug-card.html',
  styleUrls: ['./settings-shared.css', './xdebug-card.css'],
})
export class XdebugCard {
  private readonly i18n = inject(I18nService);
  private readonly engine = inject(EngineClient);
  readonly store = inject(SettingsStore);
  private readonly xdebug = inject(XdebugStore);
  readonly t = this.i18n.t.bind(this.i18n);

  /** Servers the engine adds by itself (ddev detected). */
  readonly autoServers = computed(
    () => this.xdebug.status()?.servers.filter((s) => s.auto) ?? [],
  );

  readonly form = signal<XdebugForm>(toForm(null));
  private readonly loaded = signal<string>(JSON.stringify(fromForm(toForm(null))));
  readonly saving = signal(false);
  readonly error = signal<string | null>(null);
  readonly saved = signal(false);

  readonly dirty = computed(() => JSON.stringify(fromForm(this.form())) !== this.loaded());

  constructor() {
    effect(() => {
      const dir = this.store.directory();
      if (dir) {
        untracked(() => this.xdebug.follow(dir));
      }
    });
    effect(() => {
      const raw = this.store.config()?.config?.xdebug;
      const form = toForm(raw, !!this.xdebug.status()?.enabled);
      this.form.set(form);
      this.loaded.set(JSON.stringify(fromForm(form)));
    });
  }

  // -- top-level fields ---------------------------------------------------------

  set<K extends keyof XdebugForm>(key: K, value: XdebugForm[K]): void {
    this.form.update((f) => ({ ...f, [key]: value }));
    this.saved.set(false);
  }

  // -- servers ------------------------------------------------------------------

  addServer(): void {
    this.form.update((f) => ({
      ...f,
      servers: [
        ...f.servers,
        { name: '', host: '', mappings: [{ remote: '/var/www/html', local: '.' }],
          tunnel: null,
          trigger_value: '',
        },
      ],
    }));
  }

  removeServer(i: number): void {
    this.form.update((f) => ({ ...f, servers: f.servers.filter((_, idx) => idx !== i) }));
  }

  setServer(i: number, patch: Partial<ServerForm>): void {
    this.form.update((f) => ({
      ...f,
      servers: f.servers.map((s, idx) => (idx === i ? { ...s, ...patch } : s)),
    }));
    this.saved.set(false);
  }

  addMapping(i: number): void {
    const s = this.form().servers[i];
    this.setServer(i, { mappings: [...s.mappings, { remote: '', local: '.' }] });
  }

  setMapping(i: number, j: number, patch: Partial<XdebugPathMapping>): void {
    const s = this.form().servers[i];
    this.setServer(i, {
      mappings: s.mappings.map((m, idx) => (idx === j ? { ...m, ...patch } : m)),
    });
  }

  removeMapping(i: number, j: number): void {
    const s = this.form().servers[i];
    this.setServer(i, { mappings: s.mappings.filter((_, idx) => idx !== j) });
  }

  toggleTunnel(i: number, on: boolean): void {
    this.setServer(i, {
      tunnel: on
        ? {
            enabled: true,
            target: '',
            remote_port: DEFAULT_PORT,
            ssh_port: '',
            identity_file: '',
            extra_args: '',
          }
        : null,
    });
  }

  setTunnel(i: number, patch: Partial<TunnelForm>): void {
    const s = this.form().servers[i];
    if (!s.tunnel) {
      return;
    }
    this.setServer(i, { tunnel: { ...s.tunnel, ...patch } });
  }

  // -- save ---------------------------------------------------------------------

  reset(): void {
    this.form.set(toForm(JSON.parse(this.loaded()) as XdebugConfigDto));
  }

  async save(): Promise<void> {
    const dir = this.store.directory();
    if (!dir || this.saving()) {
      return;
    }
    this.saving.set(true);
    this.error.set(null);
    this.saved.set(false);
    try {
      const cfg = await this.engine.putConfig(dir, { xdebug: fromForm(this.form()) });
      this.store.applyConfig(cfg);
      this.saved.set(true);
    } catch (err) {
      this.error.set(describe(err));
    } finally {
      this.saving.set(false);
    }
  }

  // -- template helpers -----------------------------------------------------------

  str(event: Event): string {
    return (event.target as HTMLInputElement).value;
  }

  num(event: Event, fallback: number): number {
    const v = (event.target as HTMLInputElement).valueAsNumber;
    return Number.isFinite(v) && v > 0 ? Math.floor(v) : fallback;
  }

  checked(event: Event): boolean {
    return (event.target as HTMLInputElement).checked;
  }
}
