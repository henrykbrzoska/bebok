//! Vision localization: ask a running local `llama-server` (MiniCPM-V) for
//! the bounding box of a UI element described in plain language.
//!
//! The model answers in NORMALIZED 0..=1000 coordinates of the image it was
//! shown; [`to_hit`] maps that onto PIXELS of the captured frame image, not
//! absolute desktop coordinates. That is deliberate: the `computer` tool's
//! `coordinates="pixels"` space is the screenshot image itself, and
//! `bebok_tools::computer::coords` divides out the DPI scale
//! (`Geometry::scale`) and adds the monitor origin when it maps image pixels
//! to the pointer space. A localized box therefore feeds `click` with
//! `coordinates="pixels"` exactly, including on HiDPI/Retina displays and on
//! secondary monitors with a negative origin.

use std::time::Duration;

use bebok_tools::computer::Frame;
use bebok_tools::computer::coords::{center, norm_bbox_to_pixels};
use serde_json::{Value, json};

/// Fixed localization prompt appended to the user's instruction.
const LOCATE_PROMPT: &str = "Answer with ONLY the bounding box of that element \
in NORMALIZED 0-1000 coordinates of the image, in the format \"(x1, y1, x2, y2)\". \
No other text.";

/// Upper bound of the normalized coordinate space.
const NORM_MAX: f64 = 1000.0;
/// A 1B vision model on CPU can take several seconds for the first encode.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How much of an error body ends up in an error message.
const ERROR_BODY_MAX: usize = 300;

/// A localized UI element, in PIXELS of the captured frame image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisionHit {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    pub cx: f64,
    pub cy: f64,
}

/// Pure: the OpenAI-compatible chat-completions request body.
pub fn build_request(model: &str, instruction: &str, frame: &Frame) -> Value {
    let id = model.strip_prefix("local/").unwrap_or(model);
    let mime = if frame.media_type.trim().is_empty() {
        "image/jpeg"
    } else {
        frame.media_type.trim()
    };
    let text = format!("{}\n\n{LOCATE_PROMPT}", instruction.trim());
    json!({
        "model": id,
        "temperature": 0,
        "max_tokens": 128,
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": text},
                {"type": "image_url", "image_url": {"url": format!("data:{mime};base64,{}", frame.data)}}
            ]
        }]
    })
}

/// Split `content` into groups of numbers that are only separated by
/// whitespace, commas, semicolons or brackets. Any other character (a word,
/// a colon, ...) ends the current group.
fn number_groups(content: &str) -> Vec<Vec<f64>> {
    let chars: Vec<char> = content.chars().collect();
    let mut groups: Vec<Vec<f64>> = Vec::new();
    let mut cur: Vec<f64> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let starts_negative = c == '-'
            && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit())
            && !(i > 0 && chars[i - 1].is_ascii_alphanumeric());
        if c.is_ascii_digit() || starts_negative {
            let start = i;
            i += 1;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                i += 1;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            // A number glued to letters ("x1", "2nd") is not a coordinate.
            let glued = (start > 0 && chars[start - 1].is_alphabetic())
                || chars.get(i).is_some_and(|n| n.is_alphabetic());
            let token: String = chars[start..i].iter().collect();
            match token.parse::<f64>() {
                Ok(v) if !glued && v.is_finite() => cur.push(v),
                _ => {
                    if !cur.is_empty() {
                        groups.push(std::mem::take(&mut cur));
                    }
                }
            }
            continue;
        }
        if !(c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '[' | ']')) && !cur.is_empty()
        {
            groups.push(std::mem::take(&mut cur));
        }
        i += 1;
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    groups
}

/// Pure: parse the model's reply into a NORMALIZED 0..=1000 box (x1, y1, x2, y2).
///
/// Takes the first group of at least 4 numbers (`(x1, y1, x2, y2)`,
/// `[x1, y1, x2, y2]`, bare `x1 y1 x2 y2`, `(x1, y1), (x2, y2)`), or a
/// 2-number point `(x, y)` as a degenerate box, whichever comes first.
/// Values are clamped into 0..=1000 after parsing.
pub fn parse_box(content: &str) -> Result<(f64, f64, f64, f64), String> {
    let hint = "expected the bounding box as \"(x1, y1, x2, y2)\" in normalized 0-1000 coordinates";
    let text = content.trim();
    if text.is_empty() {
        return Err(format!("the vision model returned no text; {hint}"));
    }
    let clamp = |v: f64| v.clamp(0.0, NORM_MAX);
    for g in number_groups(text) {
        if g.len() >= 4 {
            return Ok((clamp(g[0]), clamp(g[1]), clamp(g[2]), clamp(g[3])));
        }
        if g.len() == 2 {
            let (x, y) = (clamp(g[0]), clamp(g[1]));
            return Ok((x, y, x, y));
        }
    }
    let shown: String = text.chars().take(ERROR_BODY_MAX).collect();
    Err(format!(
        "could not find a bounding box in the vision model reply {shown:?}; {hint}"
    ))
}

/// Pure: normalized 0..=1000 box -> pixels of an image of `width` x `height`.
pub fn to_hit(norm: (f64, f64, f64, f64), width: u32, height: u32) -> VisionHit {
    let b = norm_bbox_to_pixels(norm.0, norm.1, norm.2, norm.3, 0, 0, width, height);
    let (cx, cy) = center(b);
    VisionHit {
        x1: b.0,
        y1: b.1,
        x2: b.2,
        y2: b.3,
        cx,
        cy,
    }
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| {
                let is_text = p
                    .get("type")
                    .and_then(Value::as_str)
                    .is_none_or(|t| t == "text");
                is_text
                    .then(|| p.get("text").and_then(Value::as_str))
                    .flatten()
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// Pure: pull the assistant text out of a chat-completions response body.
pub fn response_content(body: &Value) -> Result<String, String> {
    let message = body
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("message"))
        .ok_or_else(|| {
            let shown: String = body.to_string().chars().take(ERROR_BODY_MAX).collect();
            format!("vision model response has no choices[0].message: {shown}")
        })?;
    let content = message.get("content").map(text_of).unwrap_or_default();
    if !content.trim().is_empty() {
        return Ok(content);
    }
    let reasoning = ["reasoning_content", "reasoning"]
        .iter()
        .filter_map(|k| message.get(*k))
        .map(text_of)
        .find(|s| !s.trim().is_empty());
    let mut err = "the vision model returned empty content; use the NON-THINKING GGUF build \
of the model (a thinking build puts its answer in reasoning_content and leaves content empty)"
        .to_string();
    if let Some(r) = reasoning {
        let shown: String = r.trim().chars().take(ERROR_BODY_MAX).collect();
        err.push_str(&format!(
            "; the reply carried reasoning text instead: {shown:?}"
        ));
    }
    Err(err)
}

/// End-to-end against the port of the running server for `model`.
pub async fn locate(
    model: &str,
    instruction: &str,
    frame: &Frame,
    display: u32,
) -> Result<VisionHit, String> {
    let model = model.trim();
    if model.is_empty() {
        return Err(
            "no vision model configured: set computer_use.model to a local model such as local/<id>"
                .to_string(),
        );
    }
    let port = super::running_port_for_model(model).ok_or_else(|| {
        format!(
            "local model '{model}' is not running (display {display}); start it from the local-models settings"
        )
    })?;
    // `display` shadows `tracing::field::display` inside the macro.
    let monitor = display;
    tracing::debug!(model, port, monitor, "vision locate");
    locate_at(
        &format!("http://127.0.0.1:{port}"),
        model,
        instruction,
        frame,
    )
    .await
    .map_err(|e| format!("{e} (model {model}, display {display})"))
}

/// Same, against an explicit base URL such as `http://127.0.0.1:8080` (used by `locate` and by tests).
pub async fn locate_at(
    base: &str,
    model: &str,
    instruction: &str,
    frame: &Frame,
) -> Result<VisionHit, String> {
    let url = format!("{}/v1/chat/completions", base.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))?;
    let resp = client
        .post(&url)
        .json(&build_request(model, instruction, frame))
        .send()
        .await
        .map_err(|e| format!("vision request to {url} failed: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("failed to read vision response from {url}: {e}"))?;
    if !status.is_success() {
        let shown: String = text.chars().take(ERROR_BODY_MAX).collect();
        return Err(format!("vision server answered {status}: {shown}"));
    }
    let body: Value = serde_json::from_str(&text).map_err(|e| {
        let shown: String = text.chars().take(ERROR_BODY_MAX).collect();
        format!("vision server returned invalid JSON ({e}): {shown}")
    })?;
    let content = response_content(&body)?;
    let norm = parse_box(&content)?;
    let hit = to_hit(norm, frame.width, frame.height);
    tracing::debug!(?norm, ?hit, "vision locate hit");
    Ok(hit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn frame(width: u32, height: u32) -> Frame {
        Frame {
            session_id: "s".into(),
            directory: "d".into(),
            media_type: "image/jpeg".into(),
            data: "AAAA".into(),
            width,
            height,
            seq: 1,
        }
    }

    #[test]
    fn parse_box_accepts_common_forms() {
        assert_eq!(
            parse_box("(120, 340, 200, 380)").unwrap(),
            (120.0, 340.0, 200.0, 380.0)
        );
        assert_eq!(
            parse_box("(512, 384)").unwrap(),
            (512.0, 384.0, 512.0, 384.0)
        );
        assert_eq!(
            parse_box("The Save button is located at (100, 200, 300, 400).").unwrap(),
            (100.0, 200.0, 300.0, 400.0)
        );
        assert_eq!(
            parse_box("[10, 20, 30, 40]").unwrap(),
            (10.0, 20.0, 30.0, 40.0)
        );
        assert_eq!(
            parse_box("<box>1 2.5 3 4</box>").unwrap(),
            (1.0, 2.5, 3.0, 4.0)
        );
        assert_eq!(
            parse_box("(10, 20), (30, 40)").unwrap(),
            (10.0, 20.0, 30.0, 40.0)
        );
        assert_eq!(
            parse_box("(-5, 20, 1200, 40.5)").unwrap(),
            (0.0, 20.0, 1000.0, 40.5)
        );
    }

    #[test]
    fn parse_box_rejects_garbage() {
        for bad in [
            "",
            "   ",
            "no box here",
            "(1, 2, 3)",
            "(a, b, c, d)",
            "(NaN, inf)",
        ] {
            let err = parse_box(bad).unwrap_err();
            assert!(err.contains("(x1, y1, x2, y2)"), "{bad:?}: {err}");
        }
    }

    #[test]
    fn build_request_shape() {
        let v = build_request("local/minicpm-v-4.7-1b", "the Save button", &frame(10, 10));
        assert_eq!(v["model"], "minicpm-v-4.7-1b");
        assert_eq!(v["temperature"], 0);
        assert_eq!(v["max_tokens"], 128);
        let msgs = v["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["role"], "user");
        let parts = msgs[0]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        let text = parts[0]["text"].as_str().unwrap();
        assert!(text.contains("the Save button"));
        assert!(text.contains("(x1, y1, x2, y2)"));
        assert_eq!(parts[1]["type"], "image_url");
        let url = parts[1]["image_url"]["url"].as_str().unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));
        assert!(url.ends_with("AAAA"));

        let mut f = frame(1, 1);
        f.media_type = String::new();
        let v = build_request("other", "x", &f);
        assert_eq!(v["model"], "other");
        let url = v["messages"][0]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));
    }

    #[test]
    fn to_hit_maps_onto_frame_pixels() {
        let h = to_hit((100.0, 200.0, 300.0, 400.0), 1000, 500);
        assert_eq!(
            h,
            VisionHit {
                x1: 100.0,
                y1: 100.0,
                x2: 300.0,
                y2: 200.0,
                cx: 200.0,
                cy: 150.0
            }
        );
        // Corners are re-ordered.
        let h = to_hit((300.0, 400.0, 100.0, 200.0), 1000, 500);
        assert_eq!((h.x1, h.y1, h.x2, h.y2), (100.0, 100.0, 300.0, 200.0));
    }

    #[test]
    fn response_content_forms() {
        let v = json!({"choices": [{"message": {"content": "(1, 2, 3, 4)"}}]});
        assert_eq!(response_content(&v).unwrap(), "(1, 2, 3, 4)");
        let v = json!({"choices": [{"message": {"content": [
            {"type": "text", "text": "(1, 2, "},
            {"type": "text", "text": "3, 4)"}
        ]}}]});
        assert_eq!(response_content(&v).unwrap(), "(1, 2, 3, 4)");
        assert!(
            response_content(&json!({"choices": []}))
                .unwrap_err()
                .contains("choices")
        );
        let v = json!({"choices": [{"message": {"content": "  ", "reasoning_content": "thinking..."}}]});
        let err = response_content(&v).unwrap_err();
        assert!(err.contains("NON-THINKING GGUF"), "{err}");
        assert!(err.contains("thinking..."), "{err}");
    }

    /// One-shot HTTP stub on 127.0.0.1: answers the first request with
    /// `body` and hands back the raw request body it received.
    fn stub_server(body: String) -> (String, tokio::task::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::task::spawn_blocking(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let header_end = loop {
                let n = sock.read(&mut chunk).unwrap();
                assert!(n > 0, "client closed before headers");
                buf.extend_from_slice(&chunk[..n]);
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break p + 4;
                }
            };
            let headers = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
            let len: usize = headers
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .map(|v| v.trim().parse().unwrap())
                .unwrap_or(0);
            while buf.len() < header_end + len {
                let n = sock.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(reply.as_bytes()).unwrap();
            sock.flush().unwrap();
            String::from_utf8_lossy(&buf[header_end..]).to_string()
        });
        (base, handle)
    }

    #[tokio::test]
    async fn locate_at_happy_path() {
        let body = json!({"choices": [{"message": {"role": "assistant",
            "content": "The Save button is at (100, 200, 300, 400)."}}]})
        .to_string();
        let (base, server) = stub_server(body);
        let hit = locate_at(
            &base,
            "local/minicpm-v-4.7-1b",
            "Save button",
            &frame(1000, 500),
        )
        .await
        .unwrap();
        assert_eq!(
            (hit.x1, hit.y1, hit.x2, hit.y2),
            (100.0, 100.0, 300.0, 200.0)
        );
        assert_eq!((hit.cx, hit.cy), (200.0, 150.0));
        let sent: Value = serde_json::from_str(&server.await.unwrap()).unwrap();
        assert_eq!(sent["model"], "minicpm-v-4.7-1b");
    }

    #[tokio::test]
    async fn locate_at_empty_content_names_non_thinking_build() {
        let body = json!({"choices": [{"message": {"role": "assistant", "content": "",
            "reasoning_content": "Let me look at the image"}}]})
        .to_string();
        let (base, server) = stub_server(body);
        let err = locate_at(&base, "local/m", "Save button", &frame(1000, 500))
            .await
            .unwrap_err();
        assert!(err.contains("NON-THINKING GGUF"), "{err}");
        assert!(err.contains("reasoning"), "{err}");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn locate_requires_model() {
        let err = locate("  ", "x", &frame(1, 1), 0).await.unwrap_err();
        assert!(err.contains("computer_use.model"), "{err}");
    }
}
