/**
 * Sidebar session context-menu provider: item order, defensive states
 * (missing title / empty directory) and remote-engine handling.
 */

import type { SessionMeta } from '../../core/engine.dtos';
import {
  SIDEBAR_SESSION_PROVIDER,
  isRemoteEngineUrl,
  sidebarSessionTitle,
  type SidebarSessionPayload,
} from './sidebar.menus';

function session(overrides: Partial<SessionMeta> = {}): SessionMeta {
  return {
    id: 'sess-123',
    directory: '/proj',
    agent: 'code',
    title: 'My title',
    alias: null,
    created_at: 0,
    updated_at: 0,
    usage: { input_tokens: 0, output_tokens: 0 },
    ...overrides,
  } as SessionMeta;
}

function payload(overrides: Partial<SidebarSessionPayload> = {}): SidebarSessionPayload {
  return {
    session: session(),
    remoteEngine: false,
    actions: {
      copyText: () => {},
      openInExplorer: () => {},
      showInFileManager: () => {},
    },
    ...overrides,
  };
}

describe('SIDEBAR_SESSION_PROVIDER', () => {
  it('has id sidebar.session and the required item order', () => {
    expect(SIDEBAR_SESSION_PROVIDER.id).toBe('sidebar.session');
    const items = SIDEBAR_SESSION_PROVIDER.build({ data: payload(), selection: '' });
    expect(items.map((i) => i.id)).toEqual([
      'copy-title',
      'copy-id',
      'copy-path',
      'open-in-explorer',
      'show-in-file-manager',
    ]);
  });

  it('prepends copy-selection when text is selected', () => {
    const items = SIDEBAR_SESSION_PROVIDER.build({ data: payload(), selection: 'foo' });
    expect(items[0].id).toBe('copy-selection');
    expect(items[1].separated).toBeTrue();
  });

  it('disables copy-title when alias and title are missing', () => {
    const items = SIDEBAR_SESSION_PROVIDER.build({
      data: payload({ session: session({ title: null, alias: null }) }),
      selection: '',
    });
    expect(items.find((i) => i.id === 'copy-title')?.disabled).toBeTrue();
  });

  it('disables path items when directory is empty', () => {
    const items = SIDEBAR_SESSION_PROVIDER.build({
      data: payload({ session: session({ directory: '' }) }),
      selection: '',
    });
    expect(items.find((i) => i.id === 'copy-path')?.disabled).toBeTrue();
    expect(items.find((i) => i.id === 'open-in-explorer')?.disabled).toBeTrue();
    expect(items.find((i) => i.id === 'show-in-file-manager')?.disabled).toBeTrue();
  });

  it('disables show-in-file-manager with a remote reason on a remote engine', () => {
    const items = SIDEBAR_SESSION_PROVIDER.build({
      data: payload({ remoteEngine: true }),
      selection: '',
    });
    const item = items.find((i) => i.id === 'show-in-file-manager');
    expect(item?.disabled).toBeTrue();
    expect(item?.disabledReasonKey).toBe('ctx.showInFileManagerRemote');
  });

  it('routes run callbacks through the payload actions', () => {
    const seen: string[] = [];
    const data = payload({
      actions: {
        copyText: (t: string) => void seen.push(`copy:${t}`),
        openInExplorer: () => void seen.push('explorer'),
        showInFileManager: () => void seen.push('reveal'),
      },
    });
    const items = SIDEBAR_SESSION_PROVIDER.build({ data, selection: '' });
    for (const item of items) {
      item.run?.();
    }
    expect(seen).toEqual([
      'copy:My title',
      'copy:sess-123',
      'copy:/proj',
      'explorer',
      'reveal',
    ]);
  });
});

describe('sidebarSessionTitle', () => {
  it('prefers alias over title and tolerates nulls', () => {
    expect(sidebarSessionTitle(session({ alias: ' A ', title: 'T' }))).toBe('A');
    expect(sidebarSessionTitle(session({ alias: null, title: 'T' }))).toBe('T');
    expect(sidebarSessionTitle(session({ alias: null, title: null }))).toBe('');
  });
});

describe('isRemoteEngineUrl', () => {
  it('treats loopback hosts as local', () => {
    expect(isRemoteEngineUrl('http://localhost:8787/?token=x')).toBeFalse();
    expect(isRemoteEngineUrl('http://127.0.0.1:8787/')).toBeFalse();
    expect(isRemoteEngineUrl('http://[::1]:8787/')).toBeFalse();
  });

  it('treats other hosts, empty and unparseable urls as remote', () => {
    expect(isRemoteEngineUrl('http://192.168.1.10:8787/')).toBeTrue();
    expect(isRemoteEngineUrl('')).toBeTrue();
    expect(isRemoteEngineUrl('not a url')).toBeTrue();
  });
});
