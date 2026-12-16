
import { Injectable } from '@angular/core';

import {
  HighlightOptions,
  HighlightResult,
  highlightBlockHtml,
  highlightCode,
  resolveLanguage,
} from './code-highlight';

@Injectable({ providedIn: 'root' })
export class CodeHighlightService {
  highlight(code: string, options?: HighlightOptions): HighlightResult {
    return highlightCode(code, options);
  }

  highlightBlock(code: string, options?: HighlightOptions): string {
    return highlightBlockHtml(code, options);
  }

  resolveLanguage(hint?: string | null, filename?: string | null): string | null {
    return resolveLanguage(hint, filename);
  }
}
