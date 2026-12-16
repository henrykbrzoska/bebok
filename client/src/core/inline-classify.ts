
import { splitLineRef, withLineRef } from './line-ref';
import { LINK_REL } from './linkify';

export type InlineKind =
  | 'path'
  | 'url'
  | 'route'
  | 'http'
  | 'shell'
  | 'env'
  | 'package'
  | 'json'
  | 'identifier'
  | 'number'
  | 'code';

const HTTP_METHODS = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'] as const;
const HTTP_ROUTE_RE = new RegExp(`^(${HTTP_METHODS.join('|')})\\s+(\\S.*)$`);

const ENV_RE = /^[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+$/;

const PACKAGE_RE = /^(@?[\w.-]+(?:\/[\w.-]+)?)@([\w.^~+><=-]+)$/;

const URL_RE = /^[a-zA-Z][a-zA-Z0-9+.-]*:\/\/\S+$/;

const ROUTE_RE = /^\/(?!\/)[\w\-./:]*$/;

const WIN_PATH_RE = /^[A-Za-z]:[\\/]/;
const BACKSLASH_RE = /\\/;

const KNOWN_EXTS = new Set([
  'ts', 'tsx', 'js', 'jsx', 'mjs', 'cjs', 'json', 'md', 'markdown',
  'rs', 'py', 'go', 'java', 'kt', 'kts', 'c', 'h', 'cpp', 'hpp', 'cc', 'cs',
  'sh', 'bash', 'zsh', 'ps1', 'psm1', 'yml', 'yaml', 'toml', 'css', 'scss',
  'less', 'html', 'htm', 'txt', 'lock', 'env', 'ini', 'xml', 'sql',
  'png', 'jpg', 'jpeg', 'svg', 'gif', 'conf', 'config', 'gitignore',
  'php', 'phtml', 'phpt', 'twig', 'blade', 'liquid', 'hbs', 'handlebars',
  'ejs', 'njk', 'mustache', 'cshtml', 'razor', 'aspx', 'jsp', 'jspf',
  'vue', 'svelte', 'astro', 'jsx', 'tsx',
  'rb', 'erb', 'ex', 'exs', 'swift', 'scala', 'lua', 'pl', 'pm', 'r', 'jl',
  'proto', 'graphql', 'gql', 'tf', 'gradle', 'properties', 'csv', 'tsv',
  'pdf', 'ico', 'webp', 'woff', 'woff2', 'ttf', 'otf', 'map', 'wasm',
]);

const SLASH_PATH_RE = /^\.{0,2}\/?(?:[\w.-]+\/)+[\w.-]*$/;
const BARE_FILE_RE = /^[\w-]+\.([A-Za-z0-9]{1,10})$/;

const NUMBER_RE = /^\d+$/;

const IDENTIFIER_CHAIN_RE = /^[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*(?:\(\))?$/;

const WINDOWS_SHELL_CMDS = new Set(['set', 'dir', 'cls', 'copy', 'del', 'rd', 'ren', 'findstr', 'tasklist', 'taskkill']);

const SHELL_KNOWN_CMDS = new Set([
  'npm', 'npx', 'yarn', 'pnpm', 'cargo', 'git', 'cd', 'export', 'docker',
  'node', 'python', 'python3', 'pip', 'pip3', 'brew', 'curl', 'wget',
  'sudo', 'rm', 'mkdir', 'ls', 'cat', 'mv', 'cp', 'chmod', 'chown', 'ssh',
  'scp', 'make', 'go', 'dotnet', 'mvn', 'gradle', 'kubectl', 'ng', 'tsc',
  'vite', 'webpack', ...WINDOWS_SHELL_CMDS,
]);

function decodeBasicEntities(value: string): string {
  return value
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&amp;/g, '&');
}

function stripQuotes(token: string): string {
  return token.replace(/^["']|["']$/g, '');
}

function looksLikeShell(decoded: string): boolean {
  const trimmed = decoded.trim();
  if (!/\s/.test(trimmed)) {
    return false;
  }
  if (/^[$>]\s+\S/.test(trimmed)) {
    return true;
  }
  const tokens = trimmed.split(/\s+/);
  const first = stripQuotes(tokens[0] ?? '').toLowerCase();
  if (SHELL_KNOWN_CMDS.has(first)) {
    return true;
  }
  const hasKnownCmdAnywhere = tokens.some((t) => SHELL_KNOWN_CMDS.has(stripQuotes(t).toLowerCase()));
  const hasFlag = /(^|\s)--[a-zA-Z][\w-]*/.test(trimmed);
  const hasPipeChain = /\s(&&|\|\|)\s/.test(trimmed) || /\s\|\s/.test(trimmed);
  const hasEnvAssignment = /\b[A-Z][A-Z0-9_]*=\S/.test(trimmed);
  if (hasKnownCmdAnywhere && (hasFlag || hasPipeChain || hasEnvAssignment)) {
    return true;
  }
  if (hasFlag && hasPipeChain) {
    return true;
  }
  if (hasEnvAssignment && hasPipeChain) {
    return true;
  }
  return false;
}

function looksLikeIdentifier(decoded: string): boolean {
  if (!IDENTIFIER_CHAIN_RE.test(decoded)) {
    return false;
  }
  const hasUnderscore = decoded.includes('_');
  const hasCamel = /[a-z][A-Z]/.test(decoded);
  const hasCall = decoded.endsWith('()');
  const hasDotChain = decoded.includes('.');
  return hasUnderscore || hasCamel || hasCall || hasDotChain;
}

function looksLikeJson(decoded: string): boolean {
  if (decoded.length < 2) {
    return false;
  }
  return (
    (decoded.startsWith('{') && decoded.endsWith('}')) ||
    (decoded.startsWith('[') && decoded.endsWith(']'))
  );
}

/** `true` when the last path segment ends in a known source/data extension. */
export function hasKnownFileExtension(pathLike: string): boolean {
  return lastSegmentHasKnownExtension(pathLike);
}

function lastSegmentHasKnownExtension(pathLike: string): boolean {
  const lastSegment = pathLike.split(/[\\/]/).pop() ?? '';
  const dot = lastSegment.lastIndexOf('.');
  if (dot <= 0 || dot === lastSegment.length - 1) {
    return false;
  }
  return KNOWN_EXTS.has(lastSegment.slice(dot + 1).toLowerCase());
}

function escapeAttr(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function isPathText(p: string): boolean {
  if (WIN_PATH_RE.test(p) || BACKSLASH_RE.test(p)) {
    return true;
  }
  if (SLASH_PATH_RE.test(p)) {
    return !p.endsWith('/');
  }
  return BARE_FILE_RE.test(p) && lastSegmentHasKnownExtension(p);
}

function pathWithLine(decoded: string) {
  const ref = splitLineRef(decoded);
  if (ref.line === undefined || !isPathText(ref.path)) {
    return null;
  }
  return ref;
}

/** Classify one inline-code span's content. See module header for the */
export function classifyInline(text: string): InlineKind {
  const trimmed = text.trim();
  if (trimmed.length === 0) {
    return 'code';
  }
  const decoded = decodeBasicEntities(trimmed);

  if (looksLikeJson(decoded)) {
    return 'json';
  }
  if (HTTP_ROUTE_RE.test(decoded)) {
    return 'http';
  }
  if (looksLikeShell(decoded)) {
    return 'shell';
  }
  if (pathWithLine(decoded)) {
    return 'path';
  }
  if (PACKAGE_RE.test(decoded)) {
    return 'package';
  }
  if (ENV_RE.test(decoded)) {
    return 'env';
  }
  if (URL_RE.test(decoded)) {
    return 'url';
  }
  if (ROUTE_RE.test(decoded) && !lastSegmentHasKnownExtension(decoded)) {
    return 'route';
  }
  if (WIN_PATH_RE.test(decoded) || BACKSLASH_RE.test(decoded)) {
    return 'path';
  }
  if (SLASH_PATH_RE.test(decoded)) {
    return 'path';
  }
  if (BARE_FILE_RE.test(decoded) && lastSegmentHasKnownExtension(decoded)) {
    return 'path';
  }
  if (NUMBER_RE.test(decoded)) {
    return 'number';
  }
  if (looksLikeIdentifier(decoded)) {
    return 'identifier';
  }
  return 'code';
}

function isRelativePath(decoded: string): boolean {
  return !WIN_PATH_RE.test(decoded) && !BACKSLASH_RE.test(decoded);
}

function parseHttpRoute(escaped: string): { method: string; route: string } | null {
  const m = HTTP_ROUTE_RE.exec(escaped.trim());
  return m ? { method: m[1], route: m[2] } : null;
}

function parsePackage(escaped: string): { name: string; version: string } | null {
  const m = PACKAGE_RE.exec(escaped.trim());
  return m ? { name: m[1], version: m[2] } : null;
}

const JSON_TOKEN_RE =
  /(&quot;(?:(?!&quot;)[\s\S])*&quot;)|([{}[\]:,])|(true|false|null)|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)/g;

/** Tokenize an already-HTML-escaped `{"...":...}` / `[...]` span into */
export function highlightInlineJson(escaped: string): string {
  let out = '';
  let last = 0;
  JSON_TOKEN_RE.lastIndex = 0;
  let m: RegExpExecArray | null;
  while ((m = JSON_TOKEN_RE.exec(escaped))) {
    out += escaped.slice(last, m.index);
    const [full, str, punct, boolOrNull, num] = m;
    if (str !== undefined) {
      const rest = escaped.slice(m.index + full.length);
      const isKey = /^\s*:/.test(rest);
      out += `<span class="ic-jt-${isKey ? 'key' : 'string'}">${full}</span>`;
    } else if (punct !== undefined) {
      out += `<span class="ic-jt-punct">${full}</span>`;
    } else if (boolOrNull !== undefined) {
      out += `<span class="ic-jt-bool">${full}</span>`;
    } else if (num !== undefined) {
      out += `<span class="ic-jt-num">${full}</span>`;
    }
    last = m.index + full.length;
  }
  out += escaped.slice(last);
  return out;
}

const COPY_SPAN =
  '<span class="ic-copy" role="button" tabindex="0" title="Copy" aria-label="Copy">⧉</span>';

function chipBody(escaped: string): string {
  return `<span class="ic-body">${escaped}</span>`;
}

export interface ClassifiedInlineCodeOptions {
  pathLinkClass?: string;
}

/** Build the full inline-code markup for one already-escaped backtick span: */
export function renderClassifiedInlineCode(escaped: string, options: ClassifiedInlineCodeOptions = {}): string {
  const kind = classifyInline(escaped);

  switch (kind) {
    case 'json':
      return `<code class="ic ic-json">${highlightInlineJson(escaped)}</code>`;

    case 'http': {
      const parsed = parseHttpRoute(escaped);
      if (!parsed) {
        break;
      }
      const methodClass = `ic-method-${parsed.method.toLowerCase()}`;
      return (
        `<code class="ic ic-http">` +
        `<span class="ic-body">` +
        `<span class="ic-method ${methodClass}">${parsed.method}</span> ${parsed.route}` +
        `</span>${COPY_SPAN}</code>`
      );
    }

    case 'shell': {
      const decoded = decodeBasicEntities(escaped.trim());
      const firstWord = stripQuotes(decoded.trim().split(/\s+/)[0] ?? '').toLowerCase();
      const glyph = WINDOWS_SHELL_CMDS.has(firstWord) ? '&gt;' : '$';
      return (
        `<code class="ic ic-shell">` +
        `<span class="ic-shell-glyph">${glyph}</span>${chipBody(escaped)}${COPY_SPAN}` +
        `</code>`
      );
    }

    case 'package': {
      const parsed = parsePackage(escaped);
      if (!parsed) {
        break;
      }
      return (
        `<code class="ic ic-package"><span class="ic-body">` +
        `${parsed.name}<span class="ic-pkg-version">@${parsed.version}</span>` +
        `</span>${COPY_SPAN}</code>`
      );
    }

    case 'url':
      return `<a href="${escaped}" target="_blank" rel="${LINK_REL}" class="ic ic-url">${escaped}</a>`;

    case 'route':
      return `<code class="ic ic-route">${chipBody(escaped)}${COPY_SPAN}</code>`;

    case 'env':
      return `<code class="ic ic-env">${chipBody(escaped)}${COPY_SPAN}</code>`;

    case 'number':
      return `<code class="ic ic-number">${escaped}</code>`;

    case 'identifier':
      return `<code class="ic ic-identifier">${escaped}</code>`;

    case 'path': {
      const decoded = decodeBasicEntities(escaped.trim());
      const ref = pathWithLine(decoded);
      const target = ref ? ref.path : decoded;
      if (options.pathLinkClass && isRelativePath(target)) {
        const href = ref ? escapeAttr(withLineRef(ref.path, ref.line, ref.column)) : escaped;
        return (
          `<a href="${href}" class="${options.pathLinkClass} ic ic-path">` +
          `${chipBody(escaped)}${COPY_SPAN}</a>`
        );
      }
      return `<code class="ic ic-path">${chipBody(escaped)}${COPY_SPAN}</code>`;
    }

    case 'code':
      break;
  }
  return `<code class="ic">${escaped}</code>`;
}
