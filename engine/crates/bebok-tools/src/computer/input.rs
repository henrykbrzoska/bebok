//! Synthetic mouse / keyboard input behind a small backend trait, so the
//! action logic is testable with a fake and never touches the real desktop
//! in CI.

use std::time::Duration;

/// Mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// Press / release / both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Press,
    Release,
    Click,
}

/// Keys the tool knows by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedKey {
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Space,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Ctrl,
    Shift,
    Alt,
    Meta,
    CapsLock,
    F(u8),
}

/// One key of a chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySpec {
    Named(NamedKey),
    Char(char),
}

/// Parse one key name (`enter`, `ctrl`, `f5`, `a`, `+`).
pub fn parse_key(name: &str) -> Result<KeySpec, String> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Ok(KeySpec::Char(c));
    }
    let lower = name.trim().to_ascii_lowercase();
    let k = match lower.as_str() {
        "enter" | "return" => NamedKey::Enter,
        "tab" => NamedKey::Tab,
        "esc" | "escape" => NamedKey::Escape,
        "backspace" => NamedKey::Backspace,
        "delete" | "del" => NamedKey::Delete,
        "space" => NamedKey::Space,
        "home" => NamedKey::Home,
        "end" => NamedKey::End,
        "pageup" | "page_up" | "pgup" => NamedKey::PageUp,
        "pagedown" | "page_down" | "pgdn" => NamedKey::PageDown,
        "up" | "arrowup" => NamedKey::Up,
        "down" | "arrowdown" => NamedKey::Down,
        "left" | "arrowleft" => NamedKey::Left,
        "right" | "arrowright" => NamedKey::Right,
        "ctrl" | "control" => NamedKey::Ctrl,
        "shift" => NamedKey::Shift,
        "alt" | "option" => NamedKey::Alt,
        "meta" | "super" | "win" | "cmd" | "command" => NamedKey::Meta,
        "capslock" => NamedKey::CapsLock,
        f if f.len() >= 2 && f.starts_with('f') => match f[1..].parse::<u8>() {
            Ok(n @ 1..=12) => NamedKey::F(n),
            _ => return Err(format!("unknown key `{name}`")),
        },
        _ => return Err(format!("unknown key `{name}`")),
    };
    Ok(KeySpec::Named(k))
}

/// Parse a chord like `ctrl+shift+t`, `Enter` or `a`. A literal `+` is
/// written as `plus` or as the trailing key (`ctrl++`).
pub fn parse_chord(keys: &str) -> Result<Vec<KeySpec>, String> {
    let keys = keys.trim();
    if keys.is_empty() {
        return Err("`keys` is empty".into());
    }
    if keys == "+" {
        return Ok(vec![KeySpec::Char('+')]);
    }
    let (body, trailing_plus) = match keys.strip_suffix("++") {
        Some(b) => (b, true),
        None => (keys, false),
    };
    let mut out = Vec::new();
    for part in body.split('+') {
        let part = part.trim();
        if part.is_empty() {
            return Err(format!("malformed key chord `{keys}`"));
        }
        if part.eq_ignore_ascii_case("plus") {
            out.push(KeySpec::Char('+'));
        } else {
            out.push(parse_key(part)?);
        }
    }
    if trailing_plus {
        out.push(KeySpec::Char('+'));
    }
    Ok(out)
}

/// The primitives every action is built from.
pub trait InputBackend {
    fn move_to(&mut self, x: i32, y: i32) -> Result<(), String>;
    fn button(&mut self, b: MouseButton, d: Dir) -> Result<(), String>;
    fn key(&mut self, k: KeySpec, d: Dir) -> Result<(), String>;
    fn text(&mut self, s: &str) -> Result<(), String>;
    /// Vertical scroll; positive = down.
    fn scroll(&mut self, amount: i32) -> Result<(), String>;
    fn pause(&mut self, d: Duration);
}

/// Pause between the steps of a compound action so the target app sees them.
const STEP_PAUSE: Duration = Duration::from_millis(40);

/// Click (optionally after moving) with `count` clicks.
pub fn click(
    b: &mut dyn InputBackend,
    at: Option<(i32, i32)>,
    button: MouseButton,
    count: u32,
) -> Result<(), String> {
    if let Some((x, y)) = at {
        b.move_to(x, y)?;
        b.pause(STEP_PAUSE);
    }
    for i in 0..count {
        if i > 0 {
            b.pause(STEP_PAUSE);
        }
        b.button(button, Dir::Click)?;
    }
    Ok(())
}

/// Press at `from`, move to `to`, release.
pub fn drag(b: &mut dyn InputBackend, from: (i32, i32), to: (i32, i32)) -> Result<(), String> {
    b.move_to(from.0, from.1)?;
    b.pause(STEP_PAUSE);
    b.button(MouseButton::Left, Dir::Press)?;
    b.pause(STEP_PAUSE);
    // A midpoint helps apps that need intermediate motion to start a drag.
    let mid = ((from.0 + to.0) / 2, (from.1 + to.1) / 2);
    let moved = b.move_to(mid.0, mid.1).and_then(|_| {
        b.pause(STEP_PAUSE);
        b.move_to(to.0, to.1)
    });
    b.pause(STEP_PAUSE);
    // Always release, even when a move failed, so the button is not stuck.
    let released = b.button(MouseButton::Left, Dir::Release);
    moved.and(released)
}

/// Press a chord: modifiers down in order, last key clicked, modifiers up in
/// reverse order (released even when the middle fails).
pub fn chord(b: &mut dyn InputBackend, keys: &[KeySpec]) -> Result<(), String> {
    let Some((last, mods)) = keys.split_last() else {
        return Err("no key to press".into());
    };
    let mut pressed = Vec::new();
    let mut result = Ok(());
    for k in mods {
        match b.key(*k, Dir::Press) {
            Ok(()) => pressed.push(*k),
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    if result.is_ok() {
        result = b.key(*last, Dir::Click);
    }
    for k in pressed.iter().rev() {
        let r = b.key(*k, Dir::Release);
        if result.is_ok() {
            result = r;
        }
    }
    result
}

/// The real desktop, through `enigo`. Created per action on the blocking
/// thread that runs it (an `Enigo` is not `Send` on every platform).
pub struct EnigoBackend {
    inner: enigo::Enigo,
}

impl EnigoBackend {
    pub fn new() -> Result<Self, String> {
        enigo::Enigo::new(&enigo::Settings::default())
            .map(|inner| Self { inner })
            .map_err(|e| format!("cannot initialise input: {e}"))
    }
}

fn dir(d: Dir) -> enigo::Direction {
    match d {
        Dir::Press => enigo::Direction::Press,
        Dir::Release => enigo::Direction::Release,
        Dir::Click => enigo::Direction::Click,
    }
}

fn key(k: KeySpec) -> enigo::Key {
    use enigo::Key;
    match k {
        KeySpec::Char(c) => Key::Unicode(c),
        KeySpec::Named(n) => match n {
            NamedKey::Enter => Key::Return,
            NamedKey::Tab => Key::Tab,
            NamedKey::Escape => Key::Escape,
            NamedKey::Backspace => Key::Backspace,
            NamedKey::Delete => Key::Delete,
            NamedKey::Space => Key::Space,
            NamedKey::Home => Key::Home,
            NamedKey::End => Key::End,
            NamedKey::PageUp => Key::PageUp,
            NamedKey::PageDown => Key::PageDown,
            NamedKey::Up => Key::UpArrow,
            NamedKey::Down => Key::DownArrow,
            NamedKey::Left => Key::LeftArrow,
            NamedKey::Right => Key::RightArrow,
            NamedKey::Ctrl => Key::Control,
            NamedKey::Shift => Key::Shift,
            NamedKey::Alt => Key::Alt,
            NamedKey::Meta => Key::Meta,
            NamedKey::CapsLock => Key::CapsLock,
            NamedKey::F(n) => match n {
                1 => Key::F1,
                2 => Key::F2,
                3 => Key::F3,
                4 => Key::F4,
                5 => Key::F5,
                6 => Key::F6,
                7 => Key::F7,
                8 => Key::F8,
                9 => Key::F9,
                10 => Key::F10,
                11 => Key::F11,
                _ => Key::F12,
            },
        },
    }
}

impl InputBackend for EnigoBackend {
    fn move_to(&mut self, x: i32, y: i32) -> Result<(), String> {
        use enigo::Mouse as _;
        self.inner
            .move_mouse(x, y, enigo::Coordinate::Abs)
            .map_err(|e| format!("mouse move failed: {e}"))
    }

    fn button(&mut self, b: MouseButton, d: Dir) -> Result<(), String> {
        use enigo::Mouse as _;
        let b = match b {
            MouseButton::Left => enigo::Button::Left,
            MouseButton::Right => enigo::Button::Right,
            MouseButton::Middle => enigo::Button::Middle,
        };
        self.inner
            .button(b, dir(d))
            .map_err(|e| format!("mouse button failed: {e}"))
    }

    fn key(&mut self, k: KeySpec, d: Dir) -> Result<(), String> {
        use enigo::Keyboard as _;
        self.inner
            .key(key(k), dir(d))
            .map_err(|e| format!("key press failed: {e}"))
    }

    fn text(&mut self, s: &str) -> Result<(), String> {
        use enigo::Keyboard as _;
        self.inner
            .text(s)
            .map_err(|e| format!("typing failed: {e}"))
    }

    fn scroll(&mut self, amount: i32) -> Result<(), String> {
        use enigo::Mouse as _;
        self.inner
            .scroll(amount, enigo::Axis::Vertical)
            .map_err(|e| format!("scroll failed: {e}"))
    }

    fn pause(&mut self, d: Duration) {
        std::thread::sleep(d);
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Records every primitive instead of touching the desktop.
    #[derive(Clone, Default)]
    pub struct FakeInput {
        pub log: Arc<Mutex<Vec<String>>>,
        pub fail_moves: bool,
    }

    impl FakeInput {
        pub fn events(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
        fn push(&self, s: String) {
            self.log.lock().unwrap().push(s);
        }
    }

    impl InputBackend for FakeInput {
        fn move_to(&mut self, x: i32, y: i32) -> Result<(), String> {
            if self.fail_moves {
                return Err("move refused".into());
            }
            self.push(format!("move {x},{y}"));
            Ok(())
        }
        fn button(&mut self, b: MouseButton, d: Dir) -> Result<(), String> {
            self.push(format!("button {b:?} {d:?}"));
            Ok(())
        }
        fn key(&mut self, k: KeySpec, d: Dir) -> Result<(), String> {
            self.push(format!("key {k:?} {d:?}"));
            Ok(())
        }
        fn text(&mut self, s: &str) -> Result<(), String> {
            self.push(format!("text {s}"));
            Ok(())
        }
        fn scroll(&mut self, amount: i32) -> Result<(), String> {
            self.push(format!("scroll {amount}"));
            Ok(())
        }
        fn pause(&mut self, _d: Duration) {}
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeInput;
    use super::*;

    #[test]
    fn chords_parse() {
        assert_eq!(
            parse_chord("ctrl+shift+t").unwrap(),
            vec![
                KeySpec::Named(NamedKey::Ctrl),
                KeySpec::Named(NamedKey::Shift),
                KeySpec::Char('t'),
            ]
        );
        assert_eq!(
            parse_chord("Enter").unwrap(),
            vec![KeySpec::Named(NamedKey::Enter)]
        );
        assert_eq!(parse_chord("+").unwrap(), vec![KeySpec::Char('+')]);
        assert_eq!(
            parse_chord("ctrl++").unwrap(),
            vec![KeySpec::Named(NamedKey::Ctrl), KeySpec::Char('+')]
        );
        assert_eq!(
            parse_chord("cmd+F5").unwrap(),
            vec![
                KeySpec::Named(NamedKey::Meta),
                KeySpec::Named(NamedKey::F(5))
            ]
        );
        assert!(parse_chord("").is_err());
        assert!(parse_chord("ctrl+bogus").is_err());
        assert!(parse_chord("f13").is_err());
        assert!(parse_chord("a++b").is_err());
    }

    #[test]
    fn chord_releases_modifiers_in_reverse() {
        let mut f = FakeInput::default();
        chord(&mut f, &parse_chord("ctrl+alt+delete").unwrap()).unwrap();
        assert_eq!(
            f.events(),
            vec![
                "key Named(Ctrl) Press",
                "key Named(Alt) Press",
                "key Named(Delete) Click",
                "key Named(Alt) Release",
                "key Named(Ctrl) Release",
            ]
        );
    }

    #[test]
    fn drag_and_double_click_sequences() {
        let mut f = FakeInput::default();
        drag(&mut f, (0, 0), (100, 50)).unwrap();
        assert_eq!(
            f.events(),
            vec![
                "move 0,0",
                "button Left Press",
                "move 50,25",
                "move 100,50",
                "button Left Release",
            ]
        );
        let mut f = FakeInput::default();
        click(&mut f, Some((5, 6)), MouseButton::Left, 2).unwrap();
        assert_eq!(
            f.events(),
            vec!["move 5,6", "button Left Click", "button Left Click"]
        );
    }

    #[test]
    fn drag_with_failed_first_move_presses_nothing() {
        let mut f = FakeInput {
            fail_moves: true,
            ..Default::default()
        };
        assert!(drag(&mut f, (0, 0), (1, 1)).is_err());
        // The first move failed, so nothing was pressed.
        assert!(f.events().is_empty());
    }
}
