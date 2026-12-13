# Claude TUI fixtures

Captured 2026-12-13 from a real `claude` 2.1.330 (Claude Code) in a PTY (140x50)
with an empty directory under `%TEMP%`, logged-in account. The capture scratch
program (`.bebok/tui-probe-keys/`, not in the repo) sent only: Down + Enter on the
trust gate (default highlight is "No, exit", so Enter alone would quit), then
`/model` + Enter. Login and theme screens were never reached, so none were
answered. The trust entry the run created in `~/.claude.json` was removed
afterwards (backup-verified).

Status per file:

| File | Meant to represent | Status |
|------|--------------------|--------|
| trust_prompt.txt | first-run trust gate | REAL (2.1.330). Wording is "Is this a project you created or one you trust?", options `❯ No, exit` / `Yes, I trust this folder`. The classifier expects "Do you trust the files in this folder": the classifier is wrong for this real capture. |
| input_ready.txt | main chat, empty input box | REAL (2.1.330). Input prompt is a `❯` at the end of a rule line (`───❯`), with no `>` row and no "? for shortcuts" hint. The classifier expects `│ > │`, a bare `>`, or "? for shortcuts": the classifier is wrong for this real capture. |
| model_picker.txt | `/model` picker, numbered list | REAL (2.1.330). Rows: 1 Default, 2 Opus, 3 Fable, 4 Sonnet, 5 Haiku, 6 Opus 5 (current, `✔`). No "Opus Plan" row. The classifier has no `fable` alias, so Fable is dropped. |
| model_picker_broken.txt | picker frame with the list garbled | hypothesis |
| login.txt | login / auth screen (must classify as Unknown) | hypothesis (not captured: the account was already logged in and no login or theme screen appeared) |
| empty.txt | blank screen (must classify as Unknown) | hypothesis |

Hypotheses still open: `model_picker_broken.txt`, `login.txt`, `empty.txt`. Replace
them with real captures before the WP2 parser's expectations are trusted.

Known mismatches against the real captures (`cargo test -p bebok-cli-agents tui_probe`,
3 failing as of this capture):

- `classifies_trust_prompt`: real trust gate lacks "Do you trust the files in this folder".
- `classifies_input_ready`: real input prompt is `❯` on a rule line, not `>`.
- `parses_picker_aliases_in_order_without_duplicates`: real picker yields
  `default, opus, sonnet, haiku` (no `opusplan`, `fable` unmapped).

These are heuristic corrections, not fixture errors. Per the rule in this README,
fix the heuristic (`screens.rs`) and keep the real capture; the `opusplan` expectation
came from a hypothesis fixture and should be re-derived from the real picker.
