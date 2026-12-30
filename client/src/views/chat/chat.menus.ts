
import type { ContextMenuItem, ContextMenuProvider } from '../../ui/context-menu/context-menu.types';

export interface ChatMessagePayload {
  messageId: string;
  role: 'user' | 'assistant';
  text: string;
  canRollback: boolean;
  actions: {
    copyText: () => void;
    rollback?: () => void;
    quoteInComposer?: (text: string) => void;
    shareSession?: () => void;
  };
}

export interface ChatToolPayload {
  toolName: string;
  title: string;
  output: string;
  actions: {
    copyOutput: () => void;
    copyInput?: () => void;
  };
}

function shareItem(share?: () => void): ContextMenuItem[] {
  return share
    ? [
        {
          id: 'share-session',
          labelKey: 'share.open',
          icon: '🔗',
          separated: true,
          run: () => share(),
        },
      ]
    : [];
}

function selectionItem(selection: string): ContextMenuItem[] {
  return selection
    ? [
        {
          id: 'copy-selection',
          labelKey: 'ctx.copySelection',
          icon: '⧉',
          run: () => navigator.clipboard?.writeText(selection).catch(() => {}),
        },
      ]
    : [];
}

export const CHAT_USER_PROVIDER: ContextMenuProvider<ChatMessagePayload> = {
  id: 'chat.message-user',
  build: ({ data, selection }): ContextMenuItem[] => {
    const items = selectionItem(selection);
    items.push({
      id: 'copy',
      labelKey: 'ctx.copyMessage',
      icon: '⧉',
      separated: items.length > 0,
      run: () => data.actions.copyText(),
    });
    if (data.canRollback && data.actions.rollback) {
      items.push({
        id: 'rollback',
        labelKey: 'chat.rollback',
        icon: '↩',
        run: () => data.actions.rollback?.(),
      });
    }
    items.push(...shareItem(data.actions.shareSession));
    return items;
  },
};

export const CHAT_ASSISTANT_PROVIDER: ContextMenuProvider<ChatMessagePayload> = {
  id: 'chat.message-assistant',
  build: ({ data, selection }): ContextMenuItem[] => {
    const items = selectionItem(selection);
    items.push({
      id: 'copy',
      labelKey: 'ctx.copyMessage',
      icon: '⧉',
      separated: items.length > 0,
      run: () => data.actions.copyText(),
    });
    if (data.actions.quoteInComposer) {
      items.push({
        id: 'quote',
        labelKey: 'ctx.quoteInComposer',
        icon: '❝',
        disabled: !data.text,
        run: () => data.actions.quoteInComposer?.(data.text),
      });
    }
    items.push(...shareItem(data.actions.shareSession));
    return items;
  },
};

export interface ChatLinkPayload {
  value: string;
  isFile: boolean;
  copy: (text: string) => void;
}

/** What "copy" should put on the clipboard for the link under `target`. */
export function linkUnder(target: EventTarget | null): Omit<ChatLinkPayload, 'copy'> | null {
  const anchor = (target as HTMLElement | null)?.closest?.('a') as HTMLAnchorElement | null;
  if (!anchor) {
    return null;
  }
  const isFile =
    anchor.classList.contains('preview-link') || anchor.classList.contains('link-missing');
  const resolved = anchor.dataset['bebokPath'];
  const line = anchor.dataset['bebokLine'];
  const value = resolved
    ? resolved + (line ? `:${line}` : '')
    : (anchor.getAttribute('href') ?? anchor.textContent ?? '');
  return value ? { value, isFile } : null;
}

export const CHAT_LINK_PROVIDER: ContextMenuProvider<ChatLinkPayload> = {
  id: 'chat.link',
  build: ({ data, selection }): ContextMenuItem[] => [
    {
      id: 'copy-link',
      labelKey: data.isFile ? 'ctx.copyPath' : 'ctx.copyLink',
      icon: '⧉',
      run: () => data.copy(data.value),
    },
    ...selectionItem(selection),
  ],
};

export const CHAT_TOOL_PROVIDER: ContextMenuProvider<ChatToolPayload> = {
  id: 'chat.tool',
  build: ({ data }): ContextMenuItem[] => [
    {
      id: 'copy-output',
      labelKey: 'ctx.copyToolOutput',
      icon: '⧉',
      disabled: !data.output,
      run: () => data.actions.copyOutput(),
    },
    ...(data.actions.copyInput
      ? [
          {
            id: 'copy-input',
            labelKey: 'ctx.copyToolInput',
            icon: '⧉',
            run: () => data.actions.copyInput?.(),
          } as ContextMenuItem,
        ]
      : []),
  ],
};
