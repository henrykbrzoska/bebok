//! Pure text classifiers for the Claude Code TUI. No PTY, no I/O: they take
//! the already-captured screen text and answer "which screen is this" and
//! "which model aliases does the picker offer".
//!
//! The heuristics are checked against real Claude Code 2.1.330 captures in
//! `tests/fixtures/claude_tui/` (see the README there). The `model_picker_broken`,
//! `login` and `empty` fixtures are still hypotheses.

/// The screen Claude Code is currently showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// "Do you trust the files in this folder?" gate.
    TrustPrompt,
    /// Main chat screen with the empty input box ready for typing.
    InputReady,
    /// `/model` picker with a numbered list of model choices.
    ModelPicker,
    /// Anything else (login, empty output, garbage, a half-drawn frame).
    Unknown,
}

/// Classify a captured screen. Order matters: the trust gate and the picker
/// are checked before the input box, because both can also draw a `❯` cursor.
pub fn classify_screen(text: &str) -> Screen {
    if text.contains("Is this a project you created or one you trust") {
        return Screen::TrustPrompt;
    }
    if text
        .lines()
        .any(|l| strip_frame(l).starts_with("Select model"))
        && !parse_model_picker(text).is_empty()
    {
        return Screen::ModelPicker;
    }
    if text.lines().any(is_input_box_row) {
        return Screen::InputReady;
    }
    Screen::Unknown
}

/// Extract `--model` aliases from a `/model` picker screen, in on-screen
/// order, without duplicates. Numbered rows whose label is not a known model
/// family are skipped; a screen without numbered rows yields an empty list.
pub fn parse_model_picker(text: &str) -> Vec<String> {
    let mut aliases: Vec<String> = Vec::new();
    for line in text.lines() {
        let Some(label) = numbered_label(strip_frame(line)) else {
            continue;
        };
        let Some(alias) = alias_for(label) else {
            continue;
        };
        if !aliases.iter().any(|a| a == alias) {
            aliases.push(alias.to_string());
        }
    }
    aliases
}

/// True for the empty input prompt of Claude Code 2.1.330: a `❯` closing a
/// horizontal rule (`────❯`). Nothing else in the row may follow the cursor.
fn is_input_box_row(line: &str) -> bool {
    let Some(before) = line.trim_end().strip_suffix('❯') else {
        return false;
    };
    let rule = before.trim();
    rule.starts_with('─') && rule.chars().all(|c| c == '─')
}

/// Remove box-drawing frame characters, the selection cursor and surrounding
/// whitespace from a TUI row. Leading whitespace and at most one frame char
/// are stripped (loop, not `trim_start_matches`, because `›` would also eat
/// the O of "Opus" — only spaces and frame chars may go).
fn strip_frame(line: &str) -> &str {
    let mut row: &str = line.trim();
    loop {
        let next = row
            .strip_prefix([' ', '│', '|', '❯', '›', '>', '*'])
            .unwrap_or(row);
        if next == row {
            break;
        }
        row = next;
    }
    row.trim_end_matches(['│', '|', ' ']).trim()
}

/// For a row shaped like `3. Label  description`, return the label part.
/// Requires a `.`/`)`/`:` separator after the number: `3 Opus` (no
/// separator) is not a picker row.
fn numbered_label(row: &str) -> Option<String> {
    let digits_end = row.find(|c: char| !c.is_ascii_digit())?;
    if digits_end == 0 {
        return None;
    }
    let after_digits = &row[digits_end..];
    let sep_len = after_digits
        .strip_prefix(['.', ')', ':'])
        .map(|_| 1)
        .or_else(|| after_digits.strip_prefix("..").map(|_| 2))?;
    let _ = sep_len;
    let rest = after_digits
        .trim_start_matches(['.', ')', ':'])
        .trim_start();
    if rest.is_empty() {
        return None;
    }
    // The label is the first 1-3 whitespace-separated words; the rest is
    // the description. "Default (recommended) Opus 5.5 · …" → "Default
    // (recommended)". "Opus Plan Mode" → kept whole (opusplan, not opus).
    let words: Vec<&str> = rest.split_whitespace().collect();
    let mut len = 1;
    if words.len() > 1
        && (words[1].starts_with('(') || words[1].chars().all(|c| c.is_ascii_digit() || c == '.'))
    {
        len = 2;
    }
    if !words.is_empty()
        && words[0].eq_ignore_ascii_case("opus")
        && words
            .get(len)
            .is_some_and(|w| w.eq_ignore_ascii_case("plan"))
    {
        len += 1;
        if words
            .get(len)
            .is_some_and(|w| w.eq_ignore_ascii_case("mode"))
        {
            len += 1;
        }
    }
    Some(words[..len.min(words.len())].join(" "))
}

/// Map a picker label to a `--model` alias. Unknown families map to `None`.
/// The label must start with a known family word; "???" and other garbage
/// never qualify. "Opus Plan Mode" maps to `opusplan` even though plain
/// "Opus [5.5]" is `opus`.
fn alias_for(label: String) -> Option<&'static str> {
    let lower = label.to_ascii_lowercase();
    let mut words = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty());
    let first = words.next()?;
    match first {
        "default" => Some("default"),
        "opus" => {
            let rest: Vec<&str> = words.collect();
            if rest.contains(&"plan") {
                Some("opusplan")
            } else {
                Some("opus")
            }
        }
        "fable" => Some("fable"),
        "sonnet" => Some("sonnet"),
        "haiku" => Some("haiku"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRUST: &str = include_str!("../../tests/fixtures/claude_tui/trust_prompt.txt");
    const INPUT: &str = include_str!("../../tests/fixtures/claude_tui/input_ready.txt");
    const PICKER: &str = include_str!("../../tests/fixtures/claude_tui/model_picker.txt");
    const PICKER_BROKEN: &str =
        include_str!("../../tests/fixtures/claude_tui/model_picker_broken.txt");
    const LOGIN: &str = include_str!("../../tests/fixtures/claude_tui/login.txt");
    const EMPTY: &str = include_str!("../../tests/fixtures/claude_tui/empty.txt");

    #[test]
    fn classifies_trust_prompt() {
        assert_eq!(classify_screen(TRUST), Screen::TrustPrompt);
    }

    #[test]
    fn classifies_input_ready() {
        assert_eq!(classify_screen(INPUT), Screen::InputReady);
    }

    #[test]
    fn classifies_model_picker() {
        assert_eq!(classify_screen(PICKER), Screen::ModelPicker);
    }

    #[test]
    fn negative_screens_are_unknown() {
        assert_eq!(classify_screen(EMPTY), Screen::Unknown);
        assert_eq!(classify_screen(LOGIN), Screen::Unknown);
        assert_eq!(classify_screen(""), Screen::Unknown);
        assert_eq!(classify_screen("   \n\n  "), Screen::Unknown);
    }

    #[test]
    fn broken_picker_is_not_classified_as_picker() {
        assert_eq!(classify_screen(PICKER_BROKEN), Screen::Unknown);
    }

    #[test]
    fn parses_picker_aliases_in_order_without_duplicates() {
        // Real 2.1.330 picker: row 6 "Opus 5 ✔" dedupes onto "opus".
        assert_eq!(
            parse_model_picker(PICKER),
            vec!["default", "opus", "fable", "sonnet", "haiku"]
        );
    }

    #[test]
    fn parser_dedupes_and_skips_unknown_labels() {
        let text = "\
 ❯ 1. Default (recommended)  Opus for complex tasks
   2. Opus  Opus
   3. Mystery model  something new
   4. Default (recommended)  again
   5. Haiku  fast
";
        assert_eq!(parse_model_picker(text), vec!["default", "opus", "haiku"]);
    }

    #[test]
    fn parser_accepts_paren_numbering_and_frame_chars() {
        let text = "│ 1) Sonnet  daily │\n│ 2) Opus Plan Mode │\n";
        assert_eq!(parse_model_picker(text), vec!["sonnet", "opusplan"]);
    }

    #[test]
    fn negative_inputs_yield_empty_list() {
        assert!(parse_model_picker("").is_empty());
        assert!(parse_model_picker(EMPTY).is_empty());
        assert!(parse_model_picker(LOGIN).is_empty());
        // Numbered rows with garbled/unknown labels only.
        assert!(parse_model_picker("1. ???\n2.\n3 Opus\n").is_empty());
        assert!(parse_model_picker(PICKER_BROKEN).is_empty());
    }
}
