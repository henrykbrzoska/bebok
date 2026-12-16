import { parseJoinDeepLink } from './deep-link.service';
import { toRows } from '../views/join-share/join-share';

describe('parseJoinDeepLink', () => {
  const link = 'https://ab.ngrok-free.app/j/8c167d71#62002cd2';

  it('decodes a bebok://join link into the join link', () => {
    expect(parseJoinDeepLink(`bebok://join/${encodeURIComponent(link)}`)).toBe(link);
    expect(parseJoinDeepLink(`BEBOK://join/${encodeURIComponent(link)}`)).toBe(link);
  });

  it('rejects other shapes and links without a token', () => {
    expect(parseJoinDeepLink('bebok://open/x')).toBeNull();
    expect(parseJoinDeepLink('https://example.com')).toBeNull();
    expect(
      parseJoinDeepLink(`bebok://join/${encodeURIComponent('https://ab.ngrok-free.app/j/8c167d71')}`),
    ).toBeNull();
    expect(parseJoinDeepLink('bebok://join/%E0%A4%A')).toBeNull();
  });
});

describe('toRows', () => {
  it('keeps renderable parts and tags guest authors', () => {
    const rows = toRows([
      { role: 'user', parts: [{ type: 'text', text: 'hi' }], meta: { author: { nick: 'Ala' } } },
      { role: 'assistant', parts: [{ type: 'usage' }], meta: {} },
      {
        role: 'assistant',
        parts: [
          { type: 'tool', name: 'read_file', state: { state: 'completed', input: { path: 'a.rs' } } },
          { type: 'text', text: 'done' },
        ],
        meta: { model: 'opencode/glm' },
      },
    ]);
    expect(rows.length).toBe(2);
    expect(rows[0].guestNick).toBe('Ala');
    expect(rows[1].model).toBe('opencode/glm');
    expect(rows[1].lines[0]).toEqual({ kind: 'tool', text: '✓ read_file a.rs', error: false });
  });
});
