
import { setEngineToken, splitEngineUrl } from './auth.interceptor';

export type PlatformKind = 'tauri' | 'http';

export type ConnectionProfileKind = 'tauri' | 'fixed' | 'manual';

export interface ConnectionProfile {
  kind: ConnectionProfileKind;
  baseUrl: string;
  token: string | null;
}

export interface EngineConnection {
  kind: PlatformKind;
  baseUrl: string;
}

export interface EngineInfo {
  baseUrl: string;
}

const REMOTE_URL_KEY = 'bebok.remote.baseUrl';
const REMOTE_TOKEN_KEY = 'bebok.remote.token';
const PROFILE_KIND_KEY = 'bebok.remote.profileKind';
const DIRECTORY_KEY = 'bebok.lastDirectory';

const DEFAULT_REMOTE_URL = 'http://127.0.0.1:8787';

/** Query parameter carrying the engine URL (+ token) on first load (F9-17). */
export const BOOTSTRAP_ENGINE_PARAM = 'engine';

/** Read the `?engine=` bootstrap value from a page query string. Returns the */
export function readBootstrapEngine(search: string): string | null {
  const raw = new URLSearchParams(search ?? '').get(BOOTSTRAP_ENGINE_PARAM);
  const value = (raw ?? '').trim();
  if (!value) {
    return null;
  }
  try {
    const parsed = new URL(value);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
      return null;
    }
  } catch {
    return null;
  }
  return value;
}

/** The same page URL without the `?engine=` parameter (other query parameters */
export function stripBootstrapParam(href: string): string {
  const url = new URL(href);
  url.searchParams.delete(BOOTSTRAP_ENGINE_PARAM);
  return url.toString();
}

/**
 * Turn a scanned QR payload or a typed/pasted line into an engine URL (with its
 * `?token=` when present). Accepts the two shapes the client produces:
 *   - a client link `…/?engine=<url-encoded engine url>` (the phone opens it, or
 *     the scanner unwraps it - same contract as `?engine=` bootstrap), and
 *   - a bare engine URL `http://host:port/?token=…` (`BEBOK_READY` line).
 * Returns null when the text is not an http(s) URL.
 */
export function parsePairingPayload(raw: string): string | null {
  const text = (raw ?? '').trim();
  if (!text) {
    return null;
  }
  let parsed: URL;
  try {
    parsed = new URL(text);
  } catch {
    return null;
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    return null;
  }
  return readBootstrapEngine(parsed.search) ?? parsed.toString();
}

/**
 * True inside the Capacitor (mobile) shell. Static for the lifetime of the
 * page, so components read it once (`readonly mobile = isCapacitorShell()`)
 * instead of injecting the transport (engine-client owns that instance).
 */
export function isCapacitorShell(): boolean {
  if (typeof window === 'undefined') {
    return false;
  }
  // Tauri desktop is never the mobile shell.
  if ('__TAURI_INTERNALS__' in window) {
    return false;
  }
  // `'Capacitor' in window` is NOT enough: importing `@capacitor/core` (any
  // bundle that uses `registerPlugin`) installs a web `window.Capacitor` on
  // every platform. Only a native Android/iOS bridge counts.
  const cap = (window as unknown as { Capacitor?: { isNativePlatform?: () => boolean } })
    .Capacitor;
  return typeof cap?.isNativePlatform === 'function' && cap.isNativePlatform();
}

export class TransportStrategy {
  private readonly kind: PlatformKind;
  private readonly capacitor: boolean;

  constructor() {
    this.kind = this.detect();
    this.capacitor = this.detectCapacitor();
    if (this.kind === 'http') {
      this.adoptBootstrapParam();
    }
  }

  get platform(): PlatformKind {
    return this.kind;
  }

  get isCapacitor(): boolean {
    return this.capacitor;
  }

  private detect(): PlatformKind {
    if (typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
      return 'tauri';
    }
    return 'http';
  }

  private detectCapacitor(): boolean {
    return isCapacitorShell();
  }

  readProfile(): ConnectionProfile {
    let kind: ConnectionProfileKind = 'manual';
    try {
      const stored = localStorage.getItem(PROFILE_KIND_KEY);
      if (stored === 'fixed' || stored === 'tauri') {
        kind = stored;
      }
    } catch {
    }
    return {
      kind,
      baseUrl: this.readRemoteUrl(),
      token: this.readRemoteToken(),
    };
  }

  saveFixedProfile(baseUrl: string, token?: string | null): void {
    this.saveRemote(baseUrl, token);
    try {
      localStorage.setItem(PROFILE_KIND_KEY, 'fixed');
    } catch {
    }
  }

  clearProfile(): void {
    try {
      localStorage.removeItem(PROFILE_KIND_KEY);
      localStorage.removeItem(REMOTE_URL_KEY);
      localStorage.removeItem(REMOTE_TOKEN_KEY);
    } catch {
    }
  }

  isFixedProfile(): boolean {
    try {
      return localStorage.getItem(PROFILE_KIND_KEY) === 'fixed';
    } catch {
      return false;
    }
  }

  async connect(): Promise<EngineConnection> {
    if (this.kind === 'tauri') {
      const { invoke } = await import('@tauri-apps/api/core');
      const info = await invoke<EngineInfo>('engine_info');
      return this.adopt('tauri', info.baseUrl);
    }

    if (this.capacitor) {
      try {
        const { EngineLauncher } = await import('./engine-launcher');
        const info = await EngineLauncher.start();
        return this.adopt('http', info.baseUrl);
      } catch (err) {
        console.error('embedded engine launch failed; falling back to remote URL', err);
      }
    }

    return this.adopt('http', this.readRemoteUrl(), this.readRemoteToken());
  }

  private adoptBootstrapParam(): void {
    if (typeof window === 'undefined' || !window.location) {
      return;
    }
    const raw = readBootstrapEngine(window.location.search);
    if (!raw) {
      return;
    }
    const { baseUrl, token } = splitEngineUrl(raw);
    if (!baseUrl) {
      return;
    }
    this.saveRemote(baseUrl, token);
    if (!token) {
      this.clearRemoteToken();
    }
    try {
      window.history.replaceState(
        window.history.state,
        '',
        stripBootstrapParam(window.location.href),
      );
    } catch {
    }
  }

  private clearRemoteToken(): void {
    try {
      localStorage.removeItem(REMOTE_TOKEN_KEY);
    } catch {
    }
  }

  adoptRemote(conn: EngineConnection): EngineConnection {
    const { baseUrl, token } = splitEngineUrl(conn.baseUrl);
    this.saveRemote(baseUrl, token);
    return this.adopt(conn.kind, baseUrl, token ?? this.readRemoteToken());
  }

  adopt(kind: PlatformKind, rawUrl: string, fallbackToken?: string | null): EngineConnection {
    const { baseUrl, token } = splitEngineUrl(rawUrl);
    setEngineToken(token ?? fallbackToken ?? null);
    return { kind, baseUrl };
  }

  async pickDirectory(title: string): Promise<string | null> {
    if (this.kind !== 'tauri') {
      return null;
    }
    const { open } = await import('@tauri-apps/plugin-dialog');
    const picked = await open({
      directory: true,
      multiple: false,
      title,
    });
    return typeof picked === 'string' ? picked : null;
  }

  async pickFile(title: string): Promise<string | null> {
    if (this.kind !== 'tauri') {
      return null;
    }
    const { open } = await import('@tauri-apps/plugin-dialog');
    const picked = await open({
      directory: false,
      multiple: false,
      title,
    });
    return typeof picked === 'string' ? picked : null;
  }

  saveRemote(baseUrl: string, token?: string | null): void {
    const clean = splitEngineUrl(baseUrl);
    try {
      localStorage.setItem(REMOTE_URL_KEY, clean.baseUrl || DEFAULT_REMOTE_URL);
      const effective = token ?? clean.token;
      if (effective) {
        localStorage.setItem(REMOTE_TOKEN_KEY, effective);
      }
    } catch {
    }
  }

  readRemoteUrl(): string {
    try {
      return localStorage.getItem(REMOTE_URL_KEY) ?? DEFAULT_REMOTE_URL;
    } catch {
      return DEFAULT_REMOTE_URL;
    }
  }

  readRemoteToken(): string | null {
    try {
      return localStorage.getItem(REMOTE_TOKEN_KEY);
    } catch {
      return null;
    }
  }

  saveDirectory(directory: string): void {
    try {
      localStorage.setItem(DIRECTORY_KEY, directory);
    } catch {
    }
  }

  readLastDirectory(): string | null {
    try {
      return localStorage.getItem(DIRECTORY_KEY);
    } catch {
      return null;
    }
  }
}
