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
        let row = strip_frame(line);
        let Some(label) = numbered_label(row) else {
            continue;
        };
        // `Opus 5.6 (disabled)  Update to … to use Opus 5.6`: not pickable.
        if row.to_ascii_lowercase().contains("(disabled)") {
            continue;
        }
        let Some(mut alias) = alias_for(label) else {
            continue;
        };
        // Bare alias row (`Opus ✔   Opus 5.5 · …`): resolve the concrete
        // version the picker shows in the description column.
        if alias != "default"
            && !alias.contains('-')
            && let Some(version) = described_version(row, &alias)
        {
            alias = format!("claude-{alias}-{version}");
        }
        if !aliases.contains(&alias) {
            aliases.push(alias);
        }
    }
    aliases
}

/// Find `<Family> <x.y>` after the label in a picker row and return the
/// version as `x-y`.
fn described_version(row: &str, family: &str) -> Option<String> {
    let words: Vec<&str> = row.split_whitespace().collect();
    words.windows(2).skip(2).find_map(|pair| {
        let ver = pair[1].trim_end_matches(['·', ',', ';']);
        (pair[0].eq_ignore_ascii_case(family)
            && !ver.is_empty()
            && ver.starts_with(|c: char| c.is_ascii_digit())
            && ver.chars().all(|c| c.is_ascii_digit() || c == '.'))
        .then(|| ver.trim_end_matches('.').replace('.', "-"))
    })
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

/// Map a picker label to a `--model` value. No family list is baked in:
/// whatever the picker shows is taken as-is. Bare rows (`Opus`) become the
/// alias (`opus`), versioned rows (`Opus 5.6`) the full id
/// (`claude-opus-5-6`) so every listed version stays selectable.
fn alias_for(label: String) -> Option<String> {
    let lower = label.to_ascii_lowercase();
    let mut words = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty());
    let first = words.next()?;
    let rest: Vec<&str> = words.collect();
    if first == "default" {
        return Some("default".into());
    }
    if rest.contains(&"plan") {
        return Some(format!("{first}plan"));
    }
    if first.len() < 2 || !first.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let family = first;
    let version: Vec<&str> = rest
        .iter()
        .copied()
        .take_while(|w| w.chars().all(|c| c.is_ascii_digit()))
        .collect();
    if version.is_empty() {
        Some(family.into())
    } else {
        Some(format!("claude-{family}-{}", version.join("-")))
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
            vec![
                "default",
                "claude-opus-5-5",
                "claude-fable-5-2",
                "claude-sonnet-5-5",
                "claude-haiku-5-5",
                "claude-opus-5",
            ]
        );
    }

    #[test]
    fn versioned_rows_become_full_model_ids() {
        let text = "\
  Select model
    1.  Default (recommended)  Opus 5.5 · For complex work and everyday tasks
  ❯ 2.  Opus 5.5 ✔             For complex work and everyday tasks
    3.  Opus 5.6               For complex work and everyday tasks
    4.  Sonnet 5.5             Most efficient for simpler tasks
    5.  Sonnet 5.6             Most efficient for simpler tasks
    6.  Fable 5.2              For your toughest challenges
    7.  Haiku 5.5              Fastest for quick answers
    ▸   More models
";
        assert_eq!(
            parse_model_picker(text),
            vec![
                "default",
                "claude-opus-5-5",
                "claude-opus-5-6",
                "claude-sonnet-5-5",
                "claude-sonnet-5-6",
                "claude-fable-5-2",
                "claude-haiku-5-5",
            ]
        );
    }

    #[test]
    fn alias_rows_resolve_described_version_and_skip_disabled() {
        // Captured live from Claude Code 2.1.352 (`/model` in a PTY).
        let text = "\
  Select model
  Your pick is the default for new sessions. For other models, use --model.

    1. Default (recommended)  Opus 5.5 · For complex work and everyday tasks
  ❯ 2. Opus ✔                 Opus 5.5 · For complex work and everyday tasks
    3. Fable                  Fable 5.2 · For your toughest challenges
    4. Sonnet                 Sonnet 5.5 · Most efficient for simpler tasks
    5. Haiku                  Haiku 5.5 · Fastest for quick answers
    6. Opus 5.6 (disabled)    Update to 2.1.354+ to use Opus 5.6
    7. Sonnet 5.6 (disabled)  Update to 2.1.354+ to use Sonnet 5.6
";
        assert_eq!(
            parse_model_picker(text),
            vec![
                "default",
                "claude-opus-5-5",
                "claude-fable-5-2",
                "claude-sonnet-5-5",
                "claude-haiku-5-5",
            ]
        );
    }

    #[test]
    fn parser_dedupes_and_keeps_unknown_families() {
        let text = "\
 ❯ 1. Default (recommended)  Opus for complex tasks
   2. Opus  Opus
   3. Mystery 7.1  something new
   4. Default (recommended)  again
   5. Haiku  fast
";
        assert_eq!(
            parse_model_picker(text),
            vec!["default", "opus", "claude-mystery-7-1", "haiku"]
        );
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
