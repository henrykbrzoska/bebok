
import type { SessionMeta } from '../../core/engine.dtos';
import type { ContextMenuItem, ContextMenuProvider } from '../context-menu/context-menu.types';

export interface SidebarSessionPayload {
  session: SessionMeta;
  remoteEngine: boolean;
  actions: {
    copyText: (text: string) => void;
    openInExplorer: () => void;
    showInFileManager: () => void;
  };
}

/** Display title of a session: alias, then title, empty when neither exists. */
export function sidebarSessionTitle(session: SessionMeta): string {
  return session.alias?.trim() || session.title?.trim() || '';
}

/** True when the engine URL points at another host — `POST /fs/reveal` */
export function isRemoteEngineUrl(url: string): boolean {
  const trimmed = (url ?? '').trim();
  if (!trimmed) {
    return true;
  }
  try {
    const host = new URL(trimmed).hostname.replace(/^\[|\]$/g, '').toLowerCase();
    return host !== 'localhost' && host !== '127.0.0.1' && host !== '::1';
  } catch {
    return true;
  }
}

export const SIDEBAR_SESSION_PROVIDER: ContextMenuProvider<SidebarSessionPayload> = {
  id: 'sidebar.session',
  build: ({ data, selection }): ContextMenuItem[] => {
    const title = sidebarSessionTitle(data.session);
    const dir = data.session.directory ?? '';
    const items: ContextMenuItem[] = selection
      ? [
          {
            id: 'copy-selection',
            labelKey: 'ctx.copySelection',
            icon: '⧉',
            run: () => data.actions.copyText(selection),
          },
        ]
      : [];
    items.push({
      id: 'copy-title',
      labelKey: 'ctx.copyTitle',
      icon: '⧉',
      separated: items.length > 0,
      disabled: !title,
      run: () => data.actions.copyText(title),
    });
    items.push({
      id: 'copy-id',
      labelKey: 'ctx.copySessionId',
      icon: '⧉',
      run: () => data.actions.copyText(data.session.id),
    });
    items.push({
      id: 'copy-path',
      labelKey: 'ctx.copyPath',
      icon: '⧉',
      disabled: !dir,
      run: () => data.actions.copyText(dir),
    });
    items.push({
      id: 'open-in-explorer',
      labelKey: 'ctx.openInExplorer',
      icon: '▤',
      separated: true,
      disabled: !dir,
      run: () => data.actions.openInExplorer(),
    });
    items.push({
      id: 'show-in-file-manager',
      labelKey: 'ctx.showInFileManager',
      icon: '🗁',
      disabled: data.remoteEngine || !dir,
      disabledReasonKey: data.remoteEngine ? 'ctx.showInFileManagerRemote' : undefined,
      run: () => data.actions.showInFileManager(),
    });
    return items;
  },
};
