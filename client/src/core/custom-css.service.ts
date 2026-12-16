
import { Injectable, inject } from '@angular/core';

import { EngineClient } from './engine-client.service';
import type { ResolvedConfig } from './engine.dtos';

const STYLE_ID = 'bebok-custom-css';
const MAX_CSS_CHARS = 200 * 1024;

@Injectable({ providedIn: 'root' })
export class CustomCssService {
  private readonly engine = inject(EngineClient);
  private lastDirectory: string | null = null;

  async sync(directory: string): Promise<void> {
    this.lastDirectory = directory;
    try {
      const cfg = await this.engine.getConfig(directory);
      const files = await this.loadCssFiles(directory, cfg.config);
      this.apply(this.combine(cfg.config, files));
    } catch {
    }
  }

  async resync(): Promise<void> {
    const dir = this.lastDirectory;
    if (dir) {
      await this.sync(dir);
    }
  }

  apply(css: string): void {
    const doc = globalThis.document;
    if (!doc) {
      return;
    }
    const text = css.length > MAX_CSS_CHARS ? css.slice(0, MAX_CSS_CHARS) : css;
    let el = doc.getElementById(STYLE_ID) as HTMLStyleElement | null;
    if (!el) {
      el = doc.createElement('style');
      el.id = STYLE_ID;
      el.setAttribute('data-source', 'bebok-ui-customCss');
      doc.head.appendChild(el);
    }
    el.textContent = text;
  }

  clear(): void {
    globalThis.document?.getElementById(STYLE_ID)?.remove();
  }

  private combine(config: ResolvedConfig, filesCss: string): string {
    const ui = config.ui as
      | {
          customCss?: string;
          custom_css?: string;
          customCssFiles?: string[];
          custom_css_files?: string[];
        }
      | undefined;
    const inline = ui?.customCss ?? ui?.custom_css ?? '';
    return [inline, filesCss].filter((s) => s.trim().length > 0).join('\n');
  }

  private async loadCssFiles(directory: string, config: ResolvedConfig): Promise<string> {
    const ui = config.ui as
      | { customCssFiles?: string[]; custom_css_files?: string[] }
      | undefined;
    const list = ui?.customCssFiles ?? ui?.custom_css_files ?? [];
    if (!Array.isArray(list) || list.length === 0) {
      return '';
    }
    const out: string[] = [];
    for (const raw of list.slice(0, 32)) {
      if (typeof raw !== 'string' || !raw.trim()) {
        continue;
      }
      const p = raw.trim();
      if (p.startsWith('http://') || p.startsWith('https://') || p.startsWith('/') || p.includes('..')) {
        continue;
      }
      try {
        const res = await this.engine.fsFile(directory, p);
        if (res.content) {
          out.push(`/* ${p} */\n${res.content}`);
        }
      } catch {
      }
    }
    return out.join('\n');
  }
}
