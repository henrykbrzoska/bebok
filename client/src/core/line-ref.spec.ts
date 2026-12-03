import { matchLineRefAfter, matchLineRefBefore, splitLineRef, withLineRef } from './line-ref';
import { renderMarkdown } from './markdown';

describe('line-ref', () => {
  describe('splitLineRef', () => {
    const cases: [string, string, number | undefined, number | undefined][] = [
      ['question_tool.rs:23', 'question_tool.rs', 23, undefined],
      ['src/a.rs:23:5', 'src/a.rs', 23, 5],
      ['src/a.rs:23-30', 'src/a.rs', 23, undefined],
      ['init.lua:7:', 'init.lua', 7, undefined],
      ['src/Foo.cs(23,5)', 'src/Foo.cs', 23, 5],
      ['src/Foo.cs(23)', 'src/Foo.cs', 23, undefined],
      ['src/a.py#L23', 'src/a.py', 23, undefined],
      ['src/a.py#L23C4', 'src/a.py', 23, 4],
      ['src/a.py#L23-L30', 'src/a.py', 23, undefined],
      ['question_tool.rs line 23', 'question_tool.rs', 23, undefined],
      ['"src/a.py", line 23', 'src/a.py', 23, undefined],
      ['src/a.php on line 9', 'src/a.php', 9, undefined],
      ['lib/a.pl line 7.', 'lib/a.pl', 7, undefined],
      ['src/a.rs (line 4)', 'src/a.rs', 4, undefined],
      ['src/a.rs, line 4, column 2', 'src/a.rs', 4, 2],
      ['src/a.rs linia 12', 'src/a.rs', 12, undefined],
      ['src/a.rs w linii 12', 'src/a.rs', 12, undefined],
      ['src/a.rs Zeile 12', 'src/a.rs', 12, undefined],
      ['src/a.rs L12', 'src/a.rs', 12, undefined],
    ];
    for (const [input, path, line, column] of cases) {
      it(`splits ${input}`, () => {
        expect(splitLineRef(input)).toEqual({ path, line, column });
      });
    }

    it('leaves text without a reference alone', () => {
      expect(splitLineRef(' src/pipeline.rs ')).toEqual({ path: 'src/pipeline.rs' });
      expect(splitLineRef('C:12')).toEqual({ path: 'C:12' });
      expect(splitLineRef(':12')).toEqual({ path: ':12' });
    });
  });

  it('matches a reference after a path in prose', () => {
    expect(matchLineRefAfter(' line 23 is wrong')).toEqual({ line: 23, column: undefined, length: 8 });
    expect(matchLineRefAfter('&quot;, line 3, in main')?.line).toBe(3);
    expect(matchLineRefAfter(' on line 9')?.line).toBe(9);
    expect(matchLineRefAfter(':12:4 error')).toEqual({ line: 12, column: 4, length: 5 });
    expect(matchLineRefAfter(' is fine')).toBeNull();
    expect(matchLineRefAfter(' lines up nicely')).toBeNull();
  });

  it('matches a reference before a path in prose', () => {
    expect(matchLineRefBefore('see line 23 in ')?.line).toBe(23);
    expect(matchLineRefBefore('linia 7 w pliku ')?.line).toBe(7);
    expect(matchLineRefBefore('the pipeline in ')).toBeNull();
  });

  it('builds the canonical href (slash-less names stay sanitizer-safe)', () => {
    expect(withLineRef('src/a.rs', 23)).toBe('src/a.rs:23');
    expect(withLineRef('src/a.rs', 23, 5)).toBe('src/a.rs:23:5');
    expect(withLineRef('a.rs', 23)).toBe('./a.rs:23');
    expect(withLineRef('a.rs')).toBe('a.rs');
  });

  describe('in rendered chat markdown', () => {
    const hrefs = (md: string): string[] =>
      Array.from(renderMarkdown(md).matchAll(/<a href="([^"]*)" class="preview-link/g), (m) => m[1]);

    it('links chips with a line', () => {
      expect(hrefs('see `question_tool.rs:23`')).toEqual(['./question_tool.rs:23']);
      expect(hrefs('see `src/Foo.cs(23,5)`')).toEqual(['src/Foo.cs:23:5']);
      expect(hrefs('see `src/a.py#L4`')).toEqual(['src/a.py:4']);
    });

    it('takes the line from the words around a link', () => {
      expect(hrefs('in `src/a.rs` line 23')).toEqual(['src/a.rs:23']);
      expect(hrefs('in `src/a.rs`, linia 23')).toEqual(['src/a.rs:23']);
      expect(hrefs('line 23 in `src/a.rs`')).toEqual(['src/a.rs:23']);
      expect(hrefs('File "app/x.py", line 3, in main')).toEqual(['app/x.py:3']);
    });

    it('links bare names only when a line comes with them', () => {
      expect(hrefs('panic at question_tool.rs:23 now')).toEqual(['./question_tool.rs:23']);
      expect(hrefs('at Foo.java:12)')).toEqual(['./Foo.java:12']);
      expect(hrefs('edit question_tool.rs please')).toEqual([]);
      expect(hrefs('version v1.2:3')).toEqual([]);
    });

    it('turns a markdown link fragment into a line', () => {
      expect(hrefs('[here](src/a.rs#L9)')).toEqual(['src/a.rs:9']);
    });
  });
});
