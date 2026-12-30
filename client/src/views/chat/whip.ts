export const WHIP_STATUS_PROMPT =
  '[BTW — side question about current task, answer concisely without interrupting main work]: ' +
  "Report status in at most three short lines: what is done, what is in progress, and what remains or is blocking. " +
  "Use only evidence in this conversation; do not estimate a completion time. Answer in the user's language.";

export const WHIP_HURRY_PROMPT =
  'The user pressed the Whip button: stop analysing and act. ' +
  'Finish the current task by the shortest correct path, without more exploration than the next step needs. ' +
  'Still run the checks the task requires, and stop only if you are truly blocked.';

/**
 * A running turn accepts both messages at its next step. When idle, one turn
 * asks for status and continues only if the task is actually unfinished.
 */
export function whipPrompts(running: boolean): string[] {
  if (running) {
    return [WHIP_STATUS_PROMPT, WHIP_HURRY_PROMPT];
  }
  return [
    `${WHIP_STATUS_PROMPT} If any part of the current task is unfinished, continue by the shortest correct path and finish it; otherwise only report the status.`,
  ];
}

export function playWhipCrack(): void {
  try {
    const audio = new Audio('/sounds/whip-crack.wav');
    audio.volume = 0.55;
    void audio.play().catch(() => {
      // Audio is optional; some hosts and autoplay policies block it.
    });
  } catch {
    // The visual crack and status request still work without audio support.
  }
}
