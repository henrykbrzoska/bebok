/** Lightweight markdown "reading view" for the Explorer content pane (F2-17). */

export type MarkdownRow =
  | { kind: 'h1' | 'h2' | 'h3'; text: string }
  | { kind: 'bullet'; keyword: string | null; text: string }
  | { kind: 'quote'; text: string }
  | { kind: 'code'; text: string }
  | { kind: 'blank' }
  | { kind: 'text'; text: string };

function plain(value: string): string {
  return value
    .replace(/\*\*([^*]+)\*\*/g, '$1')
    .replace(/(^|\W)\*([^*\n]+)\*(?=\W|$)/g, '$1$2')
    .replace(/`([^`\n]+)`/g, '$1')
    .replace(/\[([^\]\n]+)\]\([^)\s]+\)/g, '$1');
}

function splitBullet(body: string): { keyword: string | null; text: string } {
  const bold = /^\*\*([^*]+)\*\*\s*[-–—:]?\s*(.*)$/.exec(body);
  if (bold) {
    return { keyword: bold[1].trim(), text: plain(bold[2]).trim() };
  }
  const dashed = /^([^-–—\n]{1,60}?)\s+[-–—]\s+(.*)$/.exec(body);
  if (dashed) {
    return { keyword: plain(dashed[1]).trim(), text: plain(dashed[2]).trim() };
  }
  return { keyword: null, text: plain(body).trim() };
}

/** Parse markdown source into the rows the Explorer content pane renders. */
export function toMarkdownRows(source: string): MarkdownRow[] {
  const rows: MarkdownRow[] = [];
  const lines = source.split(/\r?\n/);
  let inFence = false;

  for (const raw of lines) {
    const line = raw.replace(/\s+$/, '');

    if (/^\s*```/.test(line)) {
      inFence = !inFence;
      continue;
    }
    if (inFence) {
      rows.push({ kind: 'code', text: raw });
      continue;
    }
    if (line.trim() === '') {
      rows.push({ kind: 'blank' });
      continue;
    }

    const heading = /^(#{1,6})\s+(.*)$/.exec(line);
    if (heading) {
      const level = heading[1].length;
      rows.push({
        kind: level === 1 ? 'h1' : level === 2 ? 'h2' : 'h3',
        text: plain(heading[2]).trim(),
      });
      continue;
    }

    const bullet = /^\s*[-*+]\s+(.*)$/.exec(line);
    if (bullet) {
      rows.push({ kind: 'bullet', ...splitBullet(bullet[1]) });
      continue;
    }

    const quote = /^\s*>\s?(.*)$/.exec(line);
    if (quote) {
      rows.push({ kind: 'quote', text: plain(quote[1]) });
      continue;
    }

    rows.push({ kind: 'text', text: plain(line) });
  }

  return rows;
}
