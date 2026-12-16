
/** True when `href` carries an explicit URI scheme (`http:`, `mailto:`, ...). */
export function hasUriScheme(href: string): boolean {
  return /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(href);
}

/** Resolve a markdown link's `href` against the engine path of the document it */
export function resolveRelativePath(basePath: string | null, href: string): string | null {
  const clean = href.split(/[?#]/)[0]?.trim();
  if (!clean || hasUriScheme(clean) || clean.startsWith('/') || /^[a-zA-Z]:[\\/]/.test(clean)) {
    return null;
  }

  const baseDir = (basePath ?? '').split(/[\\/]+/).filter((s) => s.length > 0);
  baseDir.pop();

  const segments = [...baseDir];
  for (const part of clean.split('/')) {
    if (part === '' || part === '.') {
      continue;
    }
    if (part === '..') {
      segments.pop();
      continue;
    }
    segments.push(part);
  }

  return segments.join('/');
}
