//! `computer`: drive the user's desktop (screen stream + mouse / keyboard).
//!
//! The screen of the selected monitor is streamed as [`Frame`]s through the
//! sink installed with [`set_frame_sink`] (at most [`frames::MAX_FPS`] per
//! second, unchanged captures dropped) while a session uses the tool; the
//! `screenshot` action hands the latest frame to the model as an image.
//! Pointer coordinates are normalized `0..=1000` by default (what MiniCPM-V
//! answers), see [`coords`].

pub mod coords;
pub mod frames;
pub mod input;
mod platform;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::tool::{Tool, ToolCtx, ToolOutput};
use coords::Geometry;
pub use frames::{
    Frame, FrameSink, FrameSource, XcapSource, forget_session, latest_frame, set_frame_sink,
};
use input::{EnigoBackend, InputBackend, MouseButton};

/// Longest `wait` action.
pub const MAX_WAIT_SECS: f64 = 10.0;
/// A streamed frame younger than this is reused by `screenshot`.
const FRESH_FRAME: Duration = Duration::from_millis(600);
/// Settle time after an input action before the next capture.
const SETTLE: Duration = Duration::from_millis(250);

/// Builds the input backend on the blocking thread that runs an action.
pub type InputFactory = Arc<dyn Fn() -> Result<Box<dyn InputBackend>, String> + Send + Sync>;

/// A UI element localized by the vision model.
#[derive(Debug, Clone, PartialEq)]
pub struct Located {
    /// The model that answered (e.g. `local/minicpm-v-4.7-1b`).
    pub model: String,
    /// Box in PIXELS of the frame that was passed to the locator.
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    pub cx: f64,
    pub cy: f64,
}

/// Async vision locator: (instruction, frame, display) -> box in pixels of `frame`.
pub type Locator = Arc<
    dyn Fn(String, Frame, u32) -> Pin<Box<dyn Future<Output = Result<Located, String>> + Send>>
        + Send
        + Sync,
>;

/// How `x`/`y`/`x2`/`y2` are interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Space {
    /// `0..=1000` fractions of the monitor (vision-model boxes).
    Normalized,
    /// Pixels of the last screenshot image.
    Pixels,
}

/// One parsed `computer` call.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Screenshot,
    Click {
        at: Option<(f64, f64)>,
        button: MouseButton,
    },
    DoubleClick {
        at: Option<(f64, f64)>,
    },
    Move {
        at: (f64, f64),
    },
    Drag {
        from: (f64, f64),
        to: (f64, f64),
    },
    Type {
        text: String,
    },
    Key {
        keys: Vec<input::KeySpec>,
    },
    Scroll {
        at: Option<(f64, f64)>,
        amount: i32,
    },
    Wait {
        seconds: f64,
    },
    Locate {
        instruction: String,
        frame: bool,
    },
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Action::Screenshot => "screenshot",
            Action::Click { .. } => "click",
            Action::DoubleClick { .. } => "double_click",
            Action::Move { .. } => "move",
            Action::Drag { .. } => "drag",
            Action::Type { .. } => "type",
            Action::Key { .. } => "key",
            Action::Scroll { .. } => "scroll",
            Action::Wait { .. } => "wait",
            Action::Locate { .. } => "locate",
        }
    }

    fn touches_input(&self) -> bool {
        !matches!(
            self,
            Action::Screenshot | Action::Wait { .. } | Action::Locate { .. }
        )
    }
}

fn num(args: &Value, k: &str) -> Result<Option<f64>, String> {
    match args.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|f| f.is_finite())
            .map(Some)
            .ok_or_else(|| format!("`{k}` must be a number")),
    }
}

fn point(args: &Value, kx: &str, ky: &str) -> Result<Option<(f64, f64)>, String> {
    match (num(args, kx)?, num(args, ky)?) {
        (Some(x), Some(y)) => Ok(Some((x, y))),
        (None, None) => Ok(None),
        _ => Err(format!("`{kx}` and `{ky}` must be given together")),
    }
}

fn need_point(args: &Value, kx: &str, ky: &str, action: &str) -> Result<(f64, f64), String> {
    point(args, kx, ky)?.ok_or_else(|| format!("`{action}` needs `{kx}` and `{ky}`"))
}

fn string(args: &Value, k: &str) -> Option<String> {
    args.get(k).and_then(Value::as_str).map(str::to_string)
}

/// Parse the coordinate space (`coordinates`, default normalized).
pub fn parse_space(args: &Value) -> Result<Space, String> {
    match args.get("coordinates").and_then(Value::as_str) {
        None | Some("normalized") => Ok(Space::Normalized),
        Some("pixels") => Ok(Space::Pixels),
        Some(o) => Err(format!(
            "unknown `coordinates` `{o}` (use normalized or pixels)"
        )),
    }
}

/// Parse the tool arguments into an [`Action`].
pub fn parse_action(args: &Value) -> Result<Action, String> {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .ok_or("missing `action`")?;
    Ok(match action {
        "screenshot" => Action::Screenshot,
        "click" => {
            let button = match args.get("button").and_then(Value::as_str) {
                None | Some("left") => MouseButton::Left,
                Some("right") => MouseButton::Right,
                Some("middle") => MouseButton::Middle,
                Some(o) => return Err(format!("unknown `button` `{o}`")),
            };
            Action::Click {
                at: point(args, "x", "y")?,
                button,
            }
        }
        "double_click" => Action::DoubleClick {
            at: point(args, "x", "y")?,
        },
        "move" => Action::Move {
            at: need_point(args, "x", "y", "move")?,
        },
        "drag" => Action::Drag {
            from: need_point(args, "x", "y", "drag")?,
            to: need_point(args, "x2", "y2", "drag")?,
        },
        "type" => {
            let text = string(args, "text").ok_or("`type` needs `text`")?;
            if text.is_empty() {
                return Err("`text` is empty".into());
            }
            Action::Type { text }
        }
        "key" => {
            let keys = string(args, "keys").ok_or("`key` needs `keys` (e.g. \"ctrl+s\")")?;
            Action::Key {
                keys: input::parse_chord(&keys)?,
            }
        }
        "scroll" => {
            let amount = num(args, "amount")?.unwrap_or(3.0).round();
            if amount == 0.0 || amount.abs() > 100.0 {
                return Err("`amount` must be a non-zero number of notches within ±100".into());
            }
            Action::Scroll {
                at: point(args, "x", "y")?,
                amount: amount as i32,
            }
        }
        "wait" => {
            let s = num(args, "seconds")?.unwrap_or(1.0);
            if s < 0.0 {
                return Err("`seconds` must not be negative".into());
            }
            Action::Wait {
                seconds: s.min(MAX_WAIT_SECS),
            }
        }
        "locate" => {
            let instruction = string(args, "instruction")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .ok_or(
                    "`locate` needs `instruction` (the plain-language description of the element)",
                )?;
            let frame = match args.get("frame") {
                None | Some(Value::Null) => true,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err("`frame` must be a boolean".into()),
            };
            Action::Locate { instruction, frame }
        }
        other => return Err(format!("unknown action `{other}`")),
    })
}

/// Map a tool coordinate into absolute input space.
pub fn to_input(g: &Geometry, space: Space, p: (f64, f64)) -> (i32, i32) {
    let (x, y) = match space {
        Space::Normalized => g.norm_to_input(p.0, p.1),
        Space::Pixels => g.image_to_input(p.0, p.1),
    };
    (coords::to_i32(x), coords::to_i32(y))
}

/// Run an input action with an already-mapped geometry (blocking).
fn run_input(
    b: &mut dyn InputBackend,
    action: &Action,
    g: &Geometry,
    space: Space,
) -> Result<String, String> {
    let map = |p: (f64, f64)| to_input(g, space, p);
    match action {
        Action::Click { at, button } => {
            input::click(b, at.map(map), *button, 1)?;
            Ok(format!("clicked {button:?}{}", at_text(at.map(map))))
        }
        Action::DoubleClick { at } => {
            input::click(b, at.map(map), MouseButton::Left, 2)?;
            Ok(format!("double-clicked{}", at_text(at.map(map))))
        }
        Action::Move { at } => {
            let (x, y) = map(*at);
            b.move_to(x, y)?;
            Ok(format!("moved to {x},{y}"))
        }
        Action::Drag { from, to } => {
            let (f, t) = (map(*from), map(*to));
            input::drag(b, f, t)?;
            Ok(format!("dragged {},{} -> {},{}", f.0, f.1, t.0, t.1))
        }
        Action::Type { text } => {
            b.text(text)?;
            Ok(format!("typed {} character(s)", text.chars().count()))
        }
        Action::Key { keys } => {
            input::chord(b, keys)?;
            Ok(format!("pressed {} key(s)", keys.len()))
        }
        Action::Scroll { at, amount } => {
            if let Some((x, y)) = at.map(map) {
                b.move_to(x, y)?;
            }
            b.scroll(*amount)?;
            Ok(format!("scrolled {amount}{}", at_text(at.map(map))))
        }
        Action::Screenshot | Action::Wait { .. } | Action::Locate { .. } => Ok(String::new()),
    }
}

fn at_text(p: Option<(i32, i32)>) -> String {
    p.map(|(x, y)| format!(" at {x},{y}")).unwrap_or_default()
}

/// The `computer` tool.
pub struct ComputerTool {
    display: u32,
    max_steps: u32,
    source: Arc<dyn FrameSource>,
    input: InputFactory,
    locator: Option<Locator>,
    steps: Mutex<HashMap<String, u32>>,
}

impl ComputerTool {
    /// Drive monitor `display` (index into the monitor list), at most
    /// `max_steps` actions per session (`0` = unlimited).
    pub fn new(display: u32, max_steps: u32) -> ComputerTool {
        Self::with_backends(
            display,
            max_steps,
            Arc::new(XcapSource),
            Arc::new(|| EnigoBackend::new().map(|b| Box::new(b) as Box<dyn InputBackend>)),
        )
    }

    /// Same as [`ComputerTool::new`] with custom frame / input backends.
    pub fn with_backends(
        display: u32,
        max_steps: u32,
        source: Arc<dyn FrameSource>,
        input: InputFactory,
    ) -> ComputerTool {
        ComputerTool {
            display,
            max_steps,
            source,
            input,
            locator: None,
            steps: Mutex::new(HashMap::new()),
        }
    }

    /// Install the vision locator behind `action=locate`.
    pub fn with_locator(mut self, locator: Locator) -> Self {
        self.locator = Some(locator);
        self
    }

    pub fn display(&self) -> u32 {
        self.display
    }

    pub fn max_steps(&self) -> u32 {
        self.max_steps
    }

    /// Reset the step counter of one session (a new run starts).
    pub fn reset_steps(&self, session_id: &str) {
        self.steps.lock().unwrap().remove(session_id);
    }

    /// Reset every session's step counter.
    pub fn reset_all_steps(&self) {
        self.steps.lock().unwrap().clear();
    }

    /// Steps taken by `session_id` so far.
    pub fn steps_taken(&self, session_id: &str) -> u32 {
        self.steps
            .lock()
            .unwrap()
            .get(session_id)
            .copied()
            .unwrap_or(0)
    }

    /// Count one step; `Err(message)` when the cap is reached.
    fn take_step(&self, session_id: &str) -> Result<u32, String> {
        let mut map = self.steps.lock().unwrap();
        let n = map.entry(session_id.to_string()).or_insert(0);
        if self.max_steps > 0 && *n >= self.max_steps {
            return Err(format!(
                "error: step limit reached - this session already used {} of {} computer actions. \
                 Stop and report the progress to the user; a new run (or raising computer.max_steps) resets the counter.",
                *n, self.max_steps
            ));
        }
        *n += 1;
        Ok(*n)
    }

    async fn geometry(&self, session_id: &str) -> Result<Geometry, String> {
        if let Some(g) = frames::last_geometry(session_id) {
            return Ok(g);
        }
        let source = self.source.clone();
        let display = self.display;
        tokio::task::spawn_blocking(move || source.geometry(display))
            .await
            .map_err(|e| format!("geometry task failed: {e}"))?
    }

    async fn screenshot(&self, session_id: &str) -> Result<(Frame, Geometry), String> {
        if let Some(hit) = frames::recent_frame(session_id, FRESH_FRAME) {
            return Ok(hit);
        }
        frames::capture_into(self.source.clone(), self.display, session_id).await
    }

    async fn run(&self, ctx: &ToolCtx, action: Action, space: Space) -> Result<ToolOutput, String> {
        let title = format!("computer {}", action.name());
        match &action {
            Action::Screenshot => {
                let (frame, g) = self.screenshot(&ctx.session_id).await?;
                let text = format!(
                    "screenshot of display {} ({}x{} px, frame {}). Coordinates: normalized 0-1000 \
                     (default) or pixels of this image with coordinates=\"pixels\".",
                    self.display, g.image_width, g.image_height, frame.seq
                );
                Ok(ToolOutput::new(text, title)
                    .with_structured(json!({
                        "display": self.display,
                        "width": frame.width,
                        "height": frame.height,
                        "seq": frame.seq,
                    }))
                    .with_image(frame.media_type, frame.data))
            }
            Action::Wait { seconds } => {
                let d = Duration::from_secs_f64(*seconds);
                tokio::select! {
                    _ = tokio::time::sleep(d) => {}
                    _ = ctx.abort.cancelled() => return Err("error: cancelled".into()),
                }
                Ok(ToolOutput::new(format!("waited {seconds:.1}s"), title))
            }
            Action::Locate { instruction, frame } => {
                let locator = self.locator.clone().ok_or_else(|| {
                    "vision localization is not configured (no local vision model)".to_string()
                })?;
                let image = if *frame {
                    self.screenshot(&ctx.session_id).await?.0
                } else {
                    frames::latest_frame(&ctx.session_id).ok_or_else(|| {
                        "no frame captured yet for this session - call action=screenshot first"
                            .to_string()
                    })?
                };
                let found = locator(instruction.clone(), image.clone(), self.display).await?;
                let p = |v: f64| coords::to_i32(v);
                let text = format!(
                    "located \"{instruction}\" at {},{} (box {},{} - {},{}) on display {} via {} - click it with coordinates=\"pixels\" and these numbers",
                    p(found.cx),
                    p(found.cy),
                    p(found.x1),
                    p(found.y1),
                    p(found.x2),
                    p(found.y2),
                    self.display,
                    found.model
                );
                Ok(ToolOutput::new(text, title).with_structured(json!({
                    "instruction": instruction,
                    "model": found.model,
                    "x1": found.x1,
                    "y1": found.y1,
                    "x2": found.x2,
                    "y2": found.y2,
                    "cx": found.cx,
                    "cy": found.cy,
                    "display": self.display,
                    "coordinates": "pixels",
                    "seq": image.seq,
                })))
            }
            _ => {
                let g = self.geometry(&ctx.session_id).await?;
                let factory = self.input.clone();
                let act = action.clone();
                let text = tokio::task::spawn_blocking(move || {
                    let mut b = factory()?;
                    run_input(b.as_mut(), &act, &g, space)
                })
                .await
                .map_err(|e| format!("input task failed: {e}"))??;
                if action.touches_input() {
                    tokio::time::sleep(SETTLE).await;
                }
                Ok(ToolOutput::new(text, title))
            }
        }
    }
}

#[async_trait]
impl Tool for ComputerTool {
    fn name(&self) -> &str {
        "computer"
    }

    fn description(&self) -> &str {
        "Control the user's desktop: take a screenshot of the screen and move/click the mouse, drag, \
         type text, press keys and scroll. Start with action=screenshot to see the screen, act, then \
         screenshot again to check the result. Coordinates x,y (and x2,y2 for drag) are normalized \
         0-1000 across the monitor by default (0,0 = top-left, 1000,1000 = bottom-right; use the \
         center of the target's bounding box); pass coordinates=\"pixels\" to use pixels of the last \
         screenshot instead. To point at a UI element without computing coordinates yourself: take a screenshot, then call action=locate with a plain-language instruction (e.g. \"the Save button\"); the local vision model returns the element's box and its center cx,cy in pixels of the frame it saw - click that center with coordinates=\"pixels\" and those numbers. locate takes a fresh screenshot unless frame=false (reuse the latest streamed frame). The number of actions per run is limited."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["screenshot", "click", "double_click", "move", "drag", "type", "key", "scroll", "wait", "locate"],
                    "description": "What to do."
                },
                "x": { "type": "number", "description": "Target x (click, double_click, move, scroll; drag start)." },
                "y": { "type": "number", "description": "Target y (click, double_click, move, scroll; drag start)." },
                "x2": { "type": "number", "description": "Drag end x." },
                "y2": { "type": "number", "description": "Drag end y." },
                "coordinates": {
                    "type": "string",
                    "enum": ["normalized", "pixels"],
                    "description": "Space of x/y/x2/y2: normalized 0-1000 (default) or screenshot pixels."
                },
                "button": { "type": "string", "enum": ["left", "right", "middle"], "description": "Mouse button for click (default left)." },
                "text": { "type": "string", "description": "Text to type (type)." },
                "keys": { "type": "string", "description": "Key or chord for key, e.g. \"enter\", \"ctrl+s\", \"alt+f4\", \"a\"." },
                "amount": { "type": "integer", "description": "Scroll notches; positive = down, negative = up (default 3)." },
                "seconds": { "type": "number", "description": "Seconds to wait (wait; max 10)." },
                "instruction": { "type": "string", "description": "Plain-language description of the element to find, e.g. 'the Save button' (locate)." },
                "frame": { "type": "boolean", "description": "locate only: true (default) takes a fresh screenshot first; false reuses the session's latest streamed frame without capturing." }
            },
            "required": ["action"]
        })
    }

    async fn execute(&self, ctx: ToolCtx, args: Value) -> ToolOutput {
        let title = "computer".to_string();
        if let Some(reason) = platform::unavailable_reason() {
            return ToolOutput::new(format!("error: computer use unavailable: {reason}"), title);
        }
        let parsed = parse_action(&args).and_then(|a| Ok((a, parse_space(&args)?)));
        let (action, space) = match parsed {
            Ok(p) => p,
            Err(e) => return ToolOutput::new(format!("error: {e}"), title),
        };
        if let Err(msg) = self.take_step(&ctx.session_id) {
            return ToolOutput::new(msg, title);
        }
        let directory = ctx.root.to_string_lossy().to_string();
        frames::touch(&self.source, self.display, &ctx.session_id, &directory);
        match self.run(&ctx, action.clone(), space).await {
            Ok(out) => out,
            Err(e) => {
                let e = if e.starts_with("error:") {
                    e
                } else {
                    format!("error: {e}")
                };
                ToolOutput::new(e, format!("computer {}", action.name()))
            }
        }
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn destructive_hint(&self) -> Option<bool> {
        Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::frames::Captured;
    use super::input::fake::FakeInput;
    use super::*;
    use tokio_util::sync::CancellationToken;

    struct FakeSource {
        geometry: Geometry,
    }

    impl FrameSource for FakeSource {
        fn geometry(&self, _display: u32) -> Result<Geometry, String> {
            Ok(self.geometry)
        }
        fn capture(&self, _display: u32) -> Result<Captured, String> {
            let g = self.geometry;
            Ok(Captured {
                rgba: vec![128; (g.image_width * g.image_height * 4) as usize],
                geometry: g,
            })
        }
    }

    fn tool(max_steps: u32) -> (ComputerTool, FakeInput) {
        let fake = FakeInput::default();
        let f2 = fake.clone();
        let source = FakeSource {
            geometry: Geometry {
                x: 1000,
                y: 0,
                width: 200,
                height: 100,
                image_width: 200,
                image_height: 100,
            },
        };
        let t = ComputerTool::with_backends(
            0,
            max_steps,
            Arc::new(source),
            Arc::new(move || Ok(Box::new(f2.clone()) as Box<dyn InputBackend>)),
        );
        (t, fake)
    }

    fn ctx(sid: &str) -> ToolCtx {
        crate::tool::tool_ctx(
            std::env::temp_dir(),
            sid.to_string(),
            CancellationToken::new(),
        )
    }

    #[test]
    fn schema_and_metadata() {
        let (t, _) = tool(5);
        assert_eq!(t.name(), "computer");
        assert!(!t.is_read_only());
        assert_eq!(t.destructive_hint(), Some(true));
        let s = t.parameters_schema();
        let actions: Vec<&str> = s["properties"]["action"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(
            actions,
            [
                "screenshot",
                "click",
                "double_click",
                "move",
                "drag",
                "type",
                "key",
                "scroll",
                "wait",
                "locate"
            ]
        );
        for k in [
            "x",
            "y",
            "x2",
            "y2",
            "text",
            "keys",
            "amount",
            "seconds",
            "instruction",
            "frame",
        ] {
            assert!(s["properties"].get(k).is_some(), "{k}");
        }
        assert_eq!(s["required"], json!(["action"]));
    }

    #[test]
    fn actions_parse() {
        assert_eq!(
            parse_action(&json!({"action": "screenshot"})).unwrap(),
            Action::Screenshot
        );
        assert_eq!(
            parse_action(&json!({"action": "click", "x": 10, "y": 20, "button": "right"})).unwrap(),
            Action::Click {
                at: Some((10.0, 20.0)),
                button: MouseButton::Right
            }
        );
        assert_eq!(
            parse_action(&json!({"action": "drag", "x": 1, "y": 2, "x2": 3, "y2": 4})).unwrap(),
            Action::Drag {
                from: (1.0, 2.0),
                to: (3.0, 4.0)
            }
        );
        assert_eq!(
            parse_action(&json!({"action": "wait", "seconds": 99})).unwrap(),
            Action::Wait {
                seconds: MAX_WAIT_SECS
            }
        );
        assert_eq!(
            parse_action(&json!({"action": "scroll", "amount": -2})).unwrap(),
            Action::Scroll {
                at: None,
                amount: -2
            }
        );
        for bad in [
            json!({}),
            json!({"action": "fly"}),
            json!({"action": "move", "x": 1}),
            json!({"action": "drag", "x": 1, "y": 1}),
            json!({"action": "type", "text": ""}),
            json!({"action": "key"}),
            json!({"action": "key", "keys": "ctrl+nope"}),
            json!({"action": "click", "x": "a", "y": 1}),
            json!({"action": "scroll", "amount": 0}),
            json!({"action": "wait", "seconds": -1}),
        ] {
            assert!(parse_action(&bad).is_err(), "{bad}");
        }
        assert_eq!(parse_space(&json!({})).unwrap(), Space::Normalized);
        assert_eq!(
            parse_space(&json!({"coordinates": "pixels"})).unwrap(),
            Space::Pixels
        );
        assert!(parse_space(&json!({"coordinates": "inches"})).is_err());
    }

    #[tokio::test]
    async fn click_maps_normalized_onto_monitor_and_uses_fake_input() {
        let (t, fake) = tool(0);
        let out = t
            .execute(
                ctx("computer-test-click"),
                json!({"action": "click", "x": 500, "y": 500}),
            )
            .await;
        assert!(!out.text.starts_with("error"), "{}", out.text);
        assert_eq!(fake.events(), vec!["move 1100,50", "button Left Click"]);
        forget_session("computer-test-click");
    }

    #[tokio::test]
    async fn screenshot_returns_image_from_fake_source() {
        let (t, _) = tool(0);
        let out = t
            .execute(ctx("computer-test-shot"), json!({"action": "screenshot"}))
            .await;
        let img = out.image.expect("image attached");
        assert_eq!(img.media_type, "image/jpeg");
        assert!(!img.data.is_empty());
        assert_eq!(out.structured.unwrap()["width"], 200);
        forget_session("computer-test-shot");
    }

    #[tokio::test]
    async fn step_cap_is_enforced_and_resettable() {
        let (t, _) = tool(2);
        let c = ctx("computer-test-cap");
        let wait = json!({"action": "wait", "seconds": 0});
        assert!(
            !t.execute(c.clone(), wait.clone())
                .await
                .text
                .starts_with("error")
        );
        assert!(
            !t.execute(c.clone(), wait.clone())
                .await
                .text
                .starts_with("error")
        );
        let capped = t.execute(c.clone(), wait.clone()).await;
        assert!(
            capped.text.contains("step limit reached"),
            "{}",
            capped.text
        );
        assert_eq!(t.steps_taken("computer-test-cap"), 2);
        t.reset_steps("computer-test-cap");
        assert!(!t.execute(c, wait).await.text.starts_with("error"));
        forget_session("computer-test-cap");
    }

    type Calls = Arc<Mutex<Vec<(String, Frame, u32)>>>;

    /// Fake vision locator: records its arguments, answers a fixed box (or `fail`).
    fn fake_locator(calls: Calls, fail: Option<&'static str>) -> Locator {
        Arc::new(
            move |instruction: String,
                  frame: Frame,
                  display: u32|
                  -> Pin<Box<dyn Future<Output = Result<Located, String>> + Send>> {
                calls.lock().unwrap().push((instruction, frame, display));
                Box::pin(async move {
                    match fail {
                        Some(e) => Err(e.to_string()),
                        None => Ok(Located {
                            model: "local/fake-vision".into(),
                            x1: 10.0,
                            y1: 20.0,
                            x2: 30.0,
                            y2: 40.0,
                            cx: 20.0,
                            cy: 30.0,
                        }),
                    }
                })
            },
        )
    }

    #[test]
    fn locate_parses_and_validates() {
        let p =
            parse_action(&json!({"action": "locate", "instruction": "the Save button"})).unwrap();
        assert_eq!(
            p,
            Action::Locate {
                instruction: "the Save button".into(),
                frame: true
            }
        );
        assert_eq!(p.name(), "locate");
        assert!(!p.touches_input());
        assert_eq!(
            parse_action(&json!({"action": "locate", "instruction": "x", "frame": false})).unwrap(),
            Action::Locate {
                instruction: "x".into(),
                frame: false
            }
        );
        for bad in [
            json!({"action": "locate"}),
            json!({"action": "locate", "instruction": "   "}),
            json!({"action": "locate", "instruction": "x", "frame": "yes"}),
            json!({"action": "locate", "instruction": "x", "frame": 1}),
        ] {
            assert!(parse_action(&bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn locate_returns_box_and_center_and_passes_instruction_and_frame() {
        let calls: Calls = Arc::default();
        let (t, _) = tool(0);
        let t = t.with_locator(fake_locator(calls.clone(), None));
        let out = t
            .execute(
                ctx("computer-test-locate"),
                json!({"action": "locate", "instruction": "the Save button"}),
            )
            .await;
        assert!(!out.text.starts_with("error"), "{}", out.text);
        assert!(out.text.contains("20,30"), "{}", out.text);
        let s = out.structured.expect("structured output");
        assert_eq!(s["instruction"], json!("the Save button"));
        assert_eq!(s["model"], json!("local/fake-vision"));
        assert_eq!(s["x1"], json!(10.0));
        assert_eq!(s["y1"], json!(20.0));
        assert_eq!(s["x2"], json!(30.0));
        assert_eq!(s["y2"], json!(40.0));
        assert_eq!(s["cx"], json!(20.0));
        assert_eq!(s["cy"], json!(30.0));
        assert_eq!(s["display"], json!(0));
        assert_eq!(s["coordinates"], json!("pixels"));
        let seen = calls.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, "the Save button");
        assert_eq!(seen[0].1.width, 200);
        assert_eq!(seen[0].1.seq, s["seq"].as_u64().unwrap());
        assert_eq!(seen[0].2, 0);
        drop(seen);
        forget_session("computer-test-locate");
    }

    #[tokio::test]
    async fn locate_reuses_latest_frame_when_frame_is_false() {
        let calls: Calls = Arc::default();
        let (t, _) = tool(0);
        let t = t.with_locator(fake_locator(calls.clone(), None));
        let c = ctx("computer-test-locate-frame");
        let none = t
            .execute(
                c.clone(),
                json!({"action": "locate", "instruction": "x", "frame": false}),
            )
            .await;
        assert!(
            none.text.contains("call action=screenshot first"),
            "{}",
            none.text
        );
        let shot = t.execute(c.clone(), json!({"action": "screenshot"})).await;
        let seq = shot.structured.unwrap()["seq"].as_u64().unwrap();
        let out = t
            .execute(
                c.clone(),
                json!({"action": "locate", "instruction": "x", "frame": false}),
            )
            .await;
        assert!(!out.text.starts_with("error"), "{}", out.text);
        assert_eq!(out.structured.unwrap()["seq"], json!(seq));
        assert_eq!(calls.lock().unwrap()[0].1.seq, seq);
        forget_session("computer-test-locate-frame");
    }

    #[tokio::test]
    async fn locate_without_a_locator_is_an_error() {
        let (t, _) = tool(0);
        let out = t
            .execute(
                ctx("computer-test-locate-none"),
                json!({"action": "locate", "instruction": "x"}),
            )
            .await;
        assert!(out.text.starts_with("error: "), "{}", out.text);
        assert!(
            out.text.contains("vision localization is not configured"),
            "{}",
            out.text
        );
        forget_session("computer-test-locate-none");
    }

    #[tokio::test]
    async fn locate_consumes_a_step() {
        let (t, _) = tool(1);
        let t = t.with_locator(fake_locator(Arc::default(), None));
        let c = ctx("computer-test-locate-steps");
        let q = json!({"action": "locate", "instruction": "the Save button"});
        assert!(
            !t.execute(c.clone(), q.clone())
                .await
                .text
                .starts_with("error")
        );
        let capped = t.execute(c, q).await;
        assert!(
            capped.text.contains("step limit reached"),
            "{}",
            capped.text
        );
        assert_eq!(t.steps_taken("computer-test-locate-steps"), 1);
        forget_session("computer-test-locate-steps");
    }

    #[tokio::test]
    async fn locator_failure_surfaces_as_error() {
        let (t, _) = tool(0);
        let t = t.with_locator(fake_locator(Arc::default(), Some("boom")));
        let out = t
            .execute(
                ctx("computer-test-locate-fail"),
                json!({"action": "locate", "instruction": "x"}),
            )
            .await;
        assert_eq!(out.text, "error: boom");
        forget_session("computer-test-locate-fail");
    }
}
