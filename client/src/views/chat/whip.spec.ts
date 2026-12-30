import {
  WHIP_HURRY_PROMPT,
  WHIP_STATUS_PROMPT,
  whipPrompts,
} from './whip';

describe('whipPrompts', () => {
  it('asks for status before hurrying a running turn', () => {
    expect(whipPrompts(true)).toEqual([WHIP_STATUS_PROMPT, WHIP_HURRY_PROMPT]);
    expect(WHIP_STATUS_PROMPT).toContain('[BTW');
    expect(WHIP_STATUS_PROMPT).toContain('at most three short lines');
    expect(WHIP_HURRY_PROMPT).toContain('shortest correct path');
  });

  it('uses one prompt when idle so no hurry is left for a later turn', () => {
    const prompts = whipPrompts(false);

    expect(prompts.length).toBe(1);
    expect(prompts[0]).toContain(WHIP_STATUS_PROMPT);
    expect(prompts[0]).toContain('If any part of the current task is unfinished');
  });
});
