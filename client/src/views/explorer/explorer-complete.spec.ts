import type { FsCompleteItem } from '../../core/engine.dtos';
import {
  fuzzyMatch,
  isPhpPath,
  labelSegments,
  memberTriggerAt,
  popupPlacement,
  prefixAt,
  rankCompletions,
  reusablePrefix,
  utf8Offset,
} from './explorer-complete';

const item = (label: string, source: FsCompleteItem['source'] = 'local'): FsCompleteItem => ({
  label,
  kind: 'variable',
  source,
});

describe('explorer-complete helpers', () => {
  it('prefixAt returns the identifier ending at the caret', () => {
    expect(prefixAt('let total = fo', 14, false)).toBe('fo');
    expect(prefixAt('let total = fo', 9, false)).toBe('total');
    expect(prefixAt('let total = fo', 7, false)).toBe('tot');
    expect(prefixAt('a + ', 4, false)).toBe('');
  });

  it('prefixAt keeps a leading $ only for PHP', () => {
    expect(prefixAt('echo $us', 8, true)).toBe('$us');
    expect(prefixAt('echo $us', 8, false)).toBe('us');
  });

  it('utf8Offset converts UTF-16 indexes to UTF-8 bytes', () => {
    expect(utf8Offset('abc', 2)).toBe(2);
    expect(utf8Offset('zażół', 3)).toBe(4); // 'z' + 'a' + 'ż' (two bytes)
    expect(utf8Offset('x', 99)).toBe(1);
  });

  it('reusablePrefix keeps an answer while typing in the same word', () => {
    // Requested at `fn x() { ge`, the user typed `tU` meanwhile: re-rank for `getU`.
    expect(reusablePrefix('fn x() { ge', 11, 'fn x() { getU', 13, false)).toBe('getU');
    // Backspace inside the word.
    expect(reusablePrefix('a.foo', 5, 'a.f', 3, false)).toBe('f');
    // Unchanged buffer.
    expect(reusablePrefix('ab', 2, 'ab', 2, false)).toBe('ab');
    // PHP keeps the `$`.
    expect(reusablePrefix('echo $u', 7, 'echo $use', 9, true)).toBe('$use');
  });

  it('reusablePrefix drops an answer once the caret left the word', () => {
    expect(reusablePrefix('foo', 3, 'foo bar', 7, false)).toBeNull();
    expect(reusablePrefix('a foo', 5, 'a  foo', 6, false)).toBeNull();
    expect(reusablePrefix('a = b', 5, 'a = c.b', 7, false)).toBeNull();
  });

  it('isPhpPath is case-insensitive', () => {
    expect(isPhpPath('src/App.PHP')).toBeTrue();
    expect(isPhpPath('main.rs')).toBeFalse();
    expect(isPhpPath(null)).toBeFalse();
  });

  it('rankCompletions matches fuzzily and ignores $ and case', () => {
    const items = [item('$userName'), item('count'), item('userId')];
    expect(rankCompletions(items, 'us').map((i) => i.label)).toEqual(['userId', '$userName']);
    expect(rankCompletions(items, '$US').map((i) => i.label)).toEqual(['userId', '$userName']);
    expect(rankCompletions(items, 'uN').map((i) => i.label)).toEqual(['$userName', 'count']);
    expect(rankCompletions(items, 'zz')).toEqual([]);
  });

  it('rankCompletions puts word-boundary hits first, then the closer source', () => {
    const items = [item('plugin', 'project'), item('getUser', 'project'), item('gu', 'keyword'), item('gu', 'file')];
    const ranked = rankCompletions(items, 'gu');
    expect(ranked.map((i) => [i.label, i.source])).toEqual([
      ['gu', 'file'],
      ['gu', 'keyword'],
      ['getUser', 'project'],
    ]);
  });

  it('fuzzyMatch reports matched indices in the original label', () => {
    expect(fuzzyMatch('gu', 'getUser')?.indices).toEqual([0, 3]);
    expect(fuzzyMatch('un', '$userName')?.indices).toEqual([1, 5]);
    expect(fuzzyMatch('ug', 'getUser')).toBeNull();
    expect(fuzzyMatch('', 'x')).toEqual({ score: 0, indices: [] });
  });

  it('labelSegments groups matched runs', () => {
    expect(labelSegments('getUser', [0, 3, 4])).toEqual([
      { text: 'g', hit: true },
      { text: 'et', hit: false },
      { text: 'Us', hit: true },
      { text: 'er', hit: false },
    ]);
  });

  it('memberTriggerAt recognises ., -> and :: but not numbers', () => {
    expect(memberTriggerAt('self.', 5)).toBe('.');
    expect(memberTriggerAt('$this->', 7)).toBe('->');
    expect(memberTriggerAt('Foo::', 5)).toBe('::');
    expect(memberTriggerAt('x = 1.', 6)).toBeNull();
    expect(memberTriggerAt('0..', 3)).toBeNull();
    expect(memberTriggerAt('a ', 2)).toBeNull();
  });

  it('popupPlacement goes below the caret when there is room', () => {
    const pos = popupPlacement({ top: 40, left: 100, lineHeight: 20 }, { width: 800, height: 600 });
    expect(pos).toEqual({ left: 100, top: 60 });
  });

  it('popupPlacement flips above the caret near the bottom edge', () => {
    const pos = popupPlacement({ top: 500, left: 100, lineHeight: 20 }, { width: 800, height: 560 });
    expect(pos.top).toBeUndefined();
    expect(pos.bottom).toBe(60);
  });

  it('popupPlacement clamps the popup inside the editor width', () => {
    const pos = popupPlacement({ top: 0, left: 790, lineHeight: 20 }, { width: 800, height: 600 });
    expect(pos.left).toBe(480);
  });
});
