/// The screen Claude Code is currently showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    TrustPrompt,
    InputReady,
    ModelPicker,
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

fn is_input_box_row(line: &str) -> bool {
    let Some(before) = line.trim_end().strip_suffix('❯') else {
        return false;
    };
    let rule = before.trim();
    rule.starts_with('─') && rule.chars().all(|c| c == '─')
}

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
        assert!(parse_model_picker("1. ???\n2.\n3 Opus\n").is_empty());
        assert!(parse_model_picker(PICKER_BROKEN).is_empty());
    }
}
