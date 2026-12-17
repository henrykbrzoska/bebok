/**
 * Android: every `<select>` opens the platform single-choice dialog.
 *
 * The WebView decides on its own whether a `<select>` pops up as a dialog or
 * as an anchored dropdown list (large screens - tablets, foldables, landscape
 * - get the dropdown), and no CSS/HTML switch overrides that. So in the
 * Capacitor shell on Android the tap on a `<select>` is intercepted here, the
 * options are handed to the native `NativeSelect` plugin
 * (`android/app/src/main/java/dev/bebok/mobile/NativeSelectPlugin.java`),
 * and the picked option is written back with `input` + `change` events, which
 * is what Angular's `SelectControlValueAccessor` (`ngModel`) and plain
 * `(change)` bindings listen to.
 *
 * Skipped: `multiple` / `size > 1` list boxes, disabled selects and any
 * `<select data-native-select="off">`. Everywhere else (browser, Tauri, iOS)
 * `installNativeSelect()` is a no-op.
 */

import { Capacitor, registerPlugin } from '@capacitor/core';

interface NativeSelectPlugin {
  pick(options: { title?: string; options: string[]; selected: number }): Promise<{ index: number }>;
}

const NativeSelect = registerPlugin<NativeSelectPlugin>('NativeSelect');

/** Finger travel (px) above which a touch is a scroll, not a tap. */
const TAP_SLOP = 10;

let installed = false;

export function installNativeSelect(): void {
  if (installed || typeof document === 'undefined') {
    return;
  }
  if (Capacitor.getPlatform() !== 'android' || !Capacitor.isPluginAvailable('NativeSelect')) {
    return;
  }
  installed = true;

  let open = false;
  let touchX = 0;
  let touchY = 0;
  let lastTouchEnd = 0;

  document.addEventListener(
    'touchstart',
    (e) => {
      const t = e.touches[0];
      if (t) {
        touchX = t.clientX;
        touchY = t.clientY;
      }
    },
    { capture: true, passive: true },
  );

  // Cancelling `touchend` suppresses the synthetic mousedown/click of the tap,
  // so the WebView never opens its own popup; scrolling stays untouched
  // because `touchstart` is not cancelled.
  document.addEventListener(
    'touchend',
    (e) => {
      const select = pickable(e.target);
      if (!select) {
        return;
      }
      const t = e.changedTouches[0];
      if (t && Math.hypot(t.clientX - touchX, t.clientY - touchY) > TAP_SLOP) {
        return;
      }
      e.preventDefault();
      lastTouchEnd = Date.now();
      void show(select);
    },
    { capture: true, passive: false },
  );

  // Mouse / stylus / any tap whose touchend slipped through.
  document.addEventListener(
    'mousedown',
    (e) => {
      const select = pickable(e.target);
      if (!select) {
        return;
      }
      e.preventDefault();
      if (Date.now() - lastTouchEnd > 600) {
        void show(select);
      }
    },
    { capture: true },
  );

  async function show(select: HTMLSelectElement): Promise<void> {
    if (open) {
      return;
    }
    open = true;
    try {
      // No soft keyboard / focus ring while the dialog is up.
      select.blur();
      const entries = Array.from(select.options)
        .map((option, index) => ({ option, index }))
        .filter(({ option }) => !option.disabled && !option.hidden);
      if (entries.length === 0) {
        return;
      }
      const current = entries.findIndex(({ index }) => index === select.selectedIndex);
      const { index } = await NativeSelect.pick({
        title: titleOf(select),
        options: entries.map(({ option }) => labelOf(option)),
        selected: current,
      });
      const chosen = entries[index];
      if (!chosen || chosen.index === select.selectedIndex) {
        return;
      }
      select.selectedIndex = chosen.index;
      select.dispatchEvent(new Event('input', { bubbles: true }));
      select.dispatchEvent(new Event('change', { bubbles: true }));
    } catch {
      // Plugin failure: fall back to the WebView's own popup next time.
      select.dataset['nativeSelect'] = 'off';
    } finally {
      open = false;
    }
  }
}

function pickable(target: EventTarget | null): HTMLSelectElement | null {
  if (!(target instanceof Element)) {
    return null;
  }
  const select = target.closest('select');
  if (!select || select.disabled || select.multiple || select.size > 1) {
    return null;
  }
  if (select.dataset['nativeSelect'] === 'off') {
    return null;
  }
  return select;
}

function labelOf(option: HTMLOptionElement): string {
  const label = (option.label || option.text).trim();
  const group = option.parentElement instanceof HTMLOptGroupElement ? option.parentElement.label.trim() : '';
  return group ? `${group} · ${label}` : label;
}

function titleOf(select: HTMLSelectElement): string | undefined {
  const aria = select.getAttribute('aria-label') || select.title;
  if (aria) {
    return aria.trim();
  }
  const label = select.labels?.[0]?.textContent?.trim();
  return label || undefined;
}
