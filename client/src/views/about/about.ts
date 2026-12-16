
import { ChangeDetectionStrategy, Component, effect, inject, signal } from '@angular/core';
import { RouterLink } from '@angular/router';

import { I18nService } from '../../i18n/i18n.service';
import { MarkdownViewComponent } from '../../ui/markdown-view/markdown-view';

async function tryFetch(path: string, fetchImpl: typeof fetch): Promise<string | null> {
  try {
    const res = await fetchImpl(path);
    if (!res.ok) {
      return null;
    }
    return await res.text();
  } catch {
    return null;
  }
}

/** Fetches `about/bebok.<lang>.md`, falling back to `about/bebok.en.md` when */
export async function loadAboutMarkdown(lang: string, fetchImpl: typeof fetch = fetch): Promise<string> {
  const primary = await tryFetch(`about/bebok.${lang}.md`, fetchImpl);
  if (primary !== null) {
    return primary;
  }
  if (lang !== 'en') {
    const fallback = await tryFetch('about/bebok.en.md', fetchImpl);
    if (fallback !== null) {
      return fallback;
    }
  }
  throw new Error(`about/bebok.${lang}.md (and the English fallback) could not be loaded`);
}

@Component({
  selector: 'app-about',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [RouterLink, MarkdownViewComponent],
  templateUrl: './about.html',
  styleUrl: './about.css',
})
export class AboutView {
  private readonly i18n = inject(I18nService);

  readonly t = this.i18n.t.bind(this.i18n);

  readonly content = signal('');
  readonly loading = signal(true);
  readonly error = signal<string | null>(null);

  constructor() {
    effect(() => {
      const lang = this.i18n.lang();
      void this.load(lang);
    });
  }

  private async load(lang: string): Promise<void> {
    this.loading.set(true);
    this.error.set(null);
    try {
      const text = await loadAboutMarkdown(lang);
      this.content.set(text);
    } catch (err) {
      this.content.set('');
      this.error.set(err instanceof Error ? err.message : String(err));
    } finally {
      this.loading.set(false);
    }
  }
}
