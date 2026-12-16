
import type { MessageKey } from '../../i18n';

/** What the user right-clicked: mouse position plus the view's payload. */
export interface ContextMenuContext<T = unknown> {
  data: T;
  selection: string;
}

/** One row in the menu. `children` turns it into a submenu. */
export interface ContextMenuItem {
  id: string;
  labelKey: MessageKey;
  labelParams?: Record<string, unknown>;
  icon?: string;
  hint?: string;
  disabled?: boolean;
  disabledReasonKey?: MessageKey;
  separated?: boolean;
  children?: ContextMenuItem[];
  run?: () => void | Promise<void>;
}

/** Builds the item list for one right-click. Providers are pure functions of */
export interface ContextMenuProvider<T = unknown> {
  id: string;
  build(ctx: ContextMenuContext<T>): ContextMenuItem[];
}
