(() => {
  'use strict';

  const DEFAULT_MAX_CHARS = 4000;

  const NOISE_SELECTOR =
    'script, style, noscript, svg, canvas, template, nav, header, footer, aside, form, iframe, [aria-hidden="true"], [hidden]';

  const CONTENT_SELECTORS = [
    'article',
    'main',
    '[role="main"]',
    '#content',
    '#main',
    '#main-content',
    '.post-content',
    '.markdown-body',
    '.content',
  ];

  function normalize(value) {
    return String(value || '')
      .replace(/\s+/g, ' ')
      .trim();
  }

  function metaDescription() {
    const pick = (selector) =>
      document.querySelector(selector)?.getAttribute('content') || '';
    return normalize(
      pick('meta[name="description"]') ||
        pick('meta[property="og:description"]') ||
        pick('meta[name="twitter:description"]')
    );
  }

  function selection() {
    return normalize(window.getSelection()?.toString());
  }

  function mainText() {
    const clean = (root) => {
      if (!root) return '';
      const clone = root.cloneNode(true);
      clone.querySelectorAll(NOISE_SELECTOR).forEach((node) => node.remove());
      return normalize(clone.textContent || '');
    };

    for (const selector of CONTENT_SELECTORS) {
      const text = clean(document.querySelector(selector));
      if (text.length >= 200) return text;
    }
    return clean(document.body);
  }

  function collectPageContext(maxChars) {
    const cap = Number(maxChars) > 0 ? Number(maxChars) : DEFAULT_MAX_CHARS;
    const text = mainText();
    return {
      url: location.href,
      title: document.title || '',
      selection: selection(),
      metaDescription: metaDescription(),
      text: text.length > cap ? `${text.slice(0, cap)}…` : text,
      truncated: text.length > cap,
    };
  }

  chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
    if (!message || message.type !== 'bebok.pageContext') return undefined;
    try {
      sendResponse({ ok: true, context: collectPageContext(message.maxChars) });
    } catch (error) {
      sendResponse({ ok: false, error: String(error?.message || error) });
    }
    return false;
  });
})();
