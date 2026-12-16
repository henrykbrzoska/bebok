
let engineToken: string | null = null;

type UnauthorizedListener = () => void;
const unauthorizedListeners = new Set<UnauthorizedListener>();

/** Called whenever the engine answers 401: the token we hold is not the one */
export function onEngineUnauthorized(listener: UnauthorizedListener): () => void {
  unauthorizedListeners.add(listener);
  return () => unauthorizedListeners.delete(listener);
}

function notifyUnauthorized(): void {
  for (const listener of [...unauthorizedListeners]) {
    try {
      listener();
    } catch (err) {
      console.error('engine unauthorized listener failed', err);
    }
  }
}

/** Store the capability token handed to us by the engine handshake. */
export function setEngineToken(token: string | null): void {
  engineToken = token && token.length > 0 ? token : null;
}

/** The current capability token, or null when the engine issued none. */
export function getEngineToken(): string | null {
  return engineToken;
}

/** Split a `…?token=<t>` engine URL into its base URL and the token. */
export function splitEngineUrl(raw: string): { baseUrl: string; token: string | null } {
  const trimmed = (raw ?? '').trim();
  const cut = trimmed.indexOf('?');
  if (cut < 0) {
    return { baseUrl: stripTrailingSlash(trimmed), token: null };
  }
  const base = stripTrailingSlash(trimmed.slice(0, cut));
  const params = new URLSearchParams(trimmed.slice(cut + 1));
  const token = params.get('token');
  return { baseUrl: base, token: token && token.length > 0 ? token : null };
}

function stripTrailingSlash(url: string): string {
  return url.endsWith('/') ? url.slice(0, -1) : url;
}

/** fetch() with the engine capability token and a JSON Content-Type header when */
export async function authFetch(url: string, init: RequestInit = {}): Promise<Response> {
  const headers = new Headers(init.headers);
  if (init.body !== undefined && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json');
  }
  if (engineToken && !headers.has('Authorization')) {
    headers.set('Authorization', `Bearer ${engineToken}`);
  }
  const res = await fetch(url, { ...init, headers });
  if (res.status === 401) {
    notifyUnauthorized();
  }
  return res;
}
