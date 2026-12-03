/**
 * "Go to line" references attached to a file path.
 *
 * Compilers, linters, stack traces and models all point at a line in a
 * different way. This module understands the common ones, so a chat link, the
 * Go to File query (Ctrl/Cmd+Shift+N), a Preview-panel link and the Preview
 * file picker all land on the same line:
 *
 * | Form                               | Seen in                                   |
 * |------------------------------------|-------------------------------------------|
 * | `src/a.rs:23` / `:23:5` / `:23-30` | rustc, gcc/clang, tsc, go, eslint, Java    |
 * | `a.lua:23:` / `a.rb:23:in 'x'`     | Lua, Ruby (trailing `:` / text)            |
 * | `Foo.cs(23)` / `(23,5)`            | MSVC, C#, tsc `--pretty false`, VB         |
 * | `a.py#L23` / `#L23C5` / `#L23-L30` | GitHub / GitLab / Bitbucket URLs           |
 * | `a.rs line 23` / `, line 23`       | Python (`File "a.py", line 23`), prose     |
 * | `a.php on line 23`                 | PHP errors                                 |
 * | `a.pl line 23.` / `at line 23`     | Perl, prose                                |
 * | `a.rs (line 23)` / `a.rs L23`      | prose                                      |
 * | `line 23 in a.rs` / `linia 23 w a.rs` | prose, reversed order                   |
 *
 * The word "line" is also accepted in the UI languages the app ships
 * (`linia`/`linii` pl, `Zeile` de, `ligne` fr, `línea` es, `linha` pt,
 * `riga` it, `строка` ru, `рядок` uk), with an optional `column`/`col`.
 *
 * The engine's resolver (`POST /fs/resolve`) understands the compact
 * `path:line[:col]` form; `withLineRef` produces it, so every link this client
 * builds carries one canonical shape on the wire.
 */

export interface LineRef {
  /** The path without its line suffix (trimmed, quotes dropped). */
  path: string;
  /** 1-based line, when the text carried one. */
  line?: number;
  /** 1-based column, when the text carried one. */
  column?: number;
}

/** A line reference found next to a path in running text. */
export interface LineMatch {
  line: number;
  column?: number;
  /** How many characters of the scanned text the reference spans. */
  length: number;
}

// "line" in the languages people (and models) write to us in. Longest
// alternatives first so `linii` is not cut to `lin`.
const LINE_WORD =
  '(?:line|ln|linii|linijce|linijka|linia|lini|zeile|ligne|línea|linea|linha|riga|строке|строка|рядку|рядок)';
const COL_WORD = '(?:column|col|kolumnie|kolumna|kol|spalte|colonne|columna|coluna|colonna|столбец|стовпець)';

// `, column 5` / ` col: 5` after a line word form.
const COL_TAIL = `(?:[,;]?\\s*${COL_WORD}\\.?\\s*:?\\s*(\\d+))?`;

/**
 * Forms that END a single token (the whole string is "path + reference").
 * Order matters: the first match wins.
 */
const SUFFIX_FORMS: readonly RegExp[] = [
  // GitHub/GitLab fragment: #L23, #L23C5, #L23-L30, #L23-30
  /#L(\d+)(?:C(\d+))?(?:-L?\d+(?:C\d+)?)?$/i,
  // MSVC / C# / tsc: (23) (23,5) (23:5) (23-30)
  /\s*\((\d+)(?:\s*[,:]\s*(\d+))?(?:\s*-\s*\d+)?\)$/,
  // Prose / Python / PHP / Perl: `, line 23`, ` on line 23`, ` (line 23)`
  new RegExp(
    `[\\s,]+\\(?(?:(?:on|at|in|w|we|na|in der|à la|en la|na linha|alla)\\s+)?${LINE_WORD}\\.?\\s*:?\\s*(\\d+)${COL_TAIL}\\)?\\.?$`,
    'iu',
  ),
  // ` L23`
  /\s+L(\d+)$/,
  // Colon family: :23  :23:5  :23-30  :L23  and a dangling `:` (Lua, grep -n)
  /:L?(\d+)(?::(\d+))?(?:\s*[-–]\s*\d+)?:?$/,
];

/**
 * Forms that START the text right after a path in prose (`<path>` + this).
 * HTML-escaped quotes are accepted in front so Python's
 * `File "a.py", line 23` works on already-escaped markdown output.
 */
const AFTER_FORMS: readonly RegExp[] = [
  /^#L(\d+)(?:C(\d+))?(?:-L?\d+(?:C\d+)?)?/i,
  /^\((\d+)(?:\s*[,:]\s*(\d+))?(?:\s*-\s*\d+)?\)/,
  /^:L?(\d+)(?::(\d+))?(?:-\d+)?(?![\w.]*\/)/,
  new RegExp(
    `^(?:&quot;|&#39;|["'\`])?,?\\s*\\(?(?:(?:on|at|in|w|we|na|in der|à la|en la|na linha|alla)\\s+)?${LINE_WORD}\\.?\\s*:?\\s*(\\d+)${COL_TAIL}\\)?`,
    'iu',
  ),
  /^\s+L(\d+)\b/,
];

/**
 * Forms that END the text right before a path in prose:
 * `line 23 in <path>`, `linia 23 w pliku <path>`, `line 23 of <path>`.
 */
const BEFORE_FORM = new RegExp(
  `${LINE_WORD}\\.?\\s*:?\\s*(\\d+)${COL_TAIL}\\s+(?:of|in|from|w|we|z|ze|im|in der|dans|de|en|em|di|в|у)\\s+(?:(?:file|pliku|plik|datei|fichier|archivo|arquivo|файле|файлі)\\s+)?$`,
  'iu',
);

function positive(raw: string | undefined): number | undefined {
  if (raw === undefined) {
    return undefined;
  }
  const n = Number(raw);
  return Number.isInteger(n) && n > 0 ? n : undefined;
}

/** Strip wrapping quotes / backticks and a dangling comma from a path. */
function cleanPath(raw: string): string {
  return raw
    .trim()
    .replace(/[,;]$/, '')
    .replace(/^(["'`])(.*)\1$/, '$2')
    .replace(/^["'`]|["'`]$/g, '')
    .trim();
}

/**
 * Split `text` (a path possibly followed by a line reference in any of the
 * forms above) into the path and the location. Text without a reference
 * comes back as `{ path: text }` (trimmed).
 */
export function splitLineRef(text: string): LineRef {
  const trimmed = text.trim();
  for (const form of SUFFIX_FORMS) {
    const m = form.exec(trimmed);
    if (!m || m.index === 0) {
      continue;
    }
    const line = positive(m[1]);
    if (line === undefined) {
      continue;
    }
    const path = cleanPath(trimmed.slice(0, m.index));
    // `C:` alone is a drive, `8080` alone is a port - neither is a path.
    if (!path || /^[A-Za-z]$/.test(path) || /^\d+$/.test(path)) {
      continue;
    }
    return { path, line, column: positive(m[2]) };
  }
  return { path: cleanPath(trimmed) };
}

/** A line reference at the very start of `text` (the text after a path). */
export function matchLineRefAfter(text: string): LineMatch | null {
  for (const form of AFTER_FORMS) {
    const m = form.exec(text);
    const line = positive(m?.[1]);
    if (m && line !== undefined) {
      return { line, column: positive(m[2]), length: m[0].length };
    }
  }
  return null;
}

/** A line reference at the very end of `text` (the text before a path). */
export function matchLineRefBefore(text: string): LineMatch | null {
  const m = BEFORE_FORM.exec(text);
  const line = positive(m?.[1]);
  if (!m || line === undefined) {
    return null;
  }
  return { line, column: positive(m[2]), length: m[0].length };
}

/**
 * Canonical `path:line[:col]` - the form the engine resolver understands.
 *
 * A slash-less name gets a `./` prefix: `question_tool.rs:23` in an `href`
 * reads as a URL scheme (`question_tool.rs:`), which Angular's `[innerHTML]`
 * sanitizer rewrites to `unsafe:...`. `./question_tool.rs:23` is a plain
 * relative URL, and the engine drops the `./` again.
 */
export function withLineRef(path: string, line?: number, column?: number): string {
  if (!line) {
    return path;
  }
  const safe = /[/\\]/.test(path) ? path : `./${path}`;
  return column ? `${safe}:${line}:${column}` : `${safe}:${line}`;
}
