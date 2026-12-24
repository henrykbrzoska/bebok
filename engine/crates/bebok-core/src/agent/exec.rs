//! Tool-execution helpers shared by the ToolHost (`tool_host.rs`) and the
//! turn loop: the gate outcome type, transcript failure/image helpers and
//! output post-processing pieces.

use std::sync::Arc;

use super::observe::{emit_message, emit_part};
use crate::event::{Event, EventBus};
use crate::store::SessionState;

/// What the permission gate decided for one tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOutcome {
    Run,
    Denied(&'static str),
    Aborted,
}

/// True when `tool_name` mutated a file and its output is not an error
/// (drives the `AFTER_FILE_WRITE` hook).
pub fn ok_tool_mutation(tool_name: &str, output_text: &str) -> bool {
    const FILE_MUTATING_TOOLS: &[&str] = &[
        "write_file",
        "append_file",
        "edit_file",
        "rm",
        "mv",
        "cp",
        "ln",
        "touch",
        "mkdir",
        "chmod",
    ];
    FILE_MUTATING_TOOLS.contains(&tool_name) && !output_text.trim_start().starts_with("error:")
}

fn is_network_tool(tool_name: &str) -> bool {
    matches!(tool_name, "fetch" | "browser_open" | "browser_get_text")
        || tool_name.starts_with("mcp__")
}

/// A challenge page returned by a plain HTTP tool is a dead end: the model
/// cannot solve it and retrying only deepens the block. Append one hint line
pub fn with_challenge_hint(tool_name: &str, text: String) -> String {
    if !is_network_tool(tool_name) || text.trim_start().starts_with("error:") {
        return text;
    }
    let Some(marker) = bebok_tools::browser::detect_challenge(&text) else {
        return text;
    };
    format!(
        "{text}\n\n[hint: this result looks like a CAPTCHA / anti-bot page (matched \"{marker}\"). \
         Do not retry the same request: call `browser_solve_captcha` with the URL that returned \
         it (for an MCP server without a URL, use its own HTTP address, e.g. a search URL) — a \
         visible browser window opens, the user solves the challenge, and you continue with \
         `browser_get_text` on the solved page, which keeps the cookies.]"
    )
}

/// Insert an image part produced by tool `name` (call `call_id`) directly
/// after its tool part. Replaces a previous image of the same call (a retried
pub fn attach_tool_image(
    m: &mut crate::session::Message,
    call_id: &str,
    name: &str,
    media_type: &str,
    data: &str,
) {
    use crate::session::Part;
    let Some(idx) = m.tool_part_index(call_id) else {
        return;
    };
    let image_name = Some(format!("{name}:{call_id}"));
    if let Some(Part::Image { name: existing, .. }) = m.parts.get(idx + 1)
        && *existing == image_name
    {
        m.parts.remove(idx + 1);
    }
    m.parts.insert(
        idx + 1,
        Part::Image {
            media_type: media_type.to_string(),
            data: data.to_string(),
            name: image_name,
        },
    );
}

/// Fail a tool part (mark `ToolState::Error`), persist and emit events.
pub async fn fail_tool(
    state: &Arc<SessionState>,
    bus: &EventBus,
    assistant_idx: usize,
    call_id: &str,
    message: &str,
) {
    state
        .update_tool_state(assistant_idx, call_id, |m, _| {
            m.mark_tool_error(call_id, message.to_string())
        })
        .await;
    state.persist_message_at(assistant_idx).await;
    emit_part(bus, state, "message.part.updated", assistant_idx).await;
    emit_message(bus, state, "message.updated", assistant_idx);
}

/// Publish a `debug.log` response event (LLM usage line) for one `Done`.
pub fn emit_llm_response(bus: &EventBus, state: &SessionState, model: &str, detail: String) {
    bus.publish(
        Event::new("debug.log", state.directory(), &state.id().to_string()).with_properties(
            serde_json::json!({
                "source": "llm",
                "kind": "response",
                "title": format!("llm {model}"),
                "detail": detail,
            }),
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::attach_tool_image;
    use super::with_challenge_hint;
    use crate::session::{Message, Part};

    #[test]
    fn challenge_output_gets_a_handoff_hint() {
        let wall = "Please verify you are human before continuing.";
        let hinted = with_challenge_hint("fetch", wall.to_string());
        assert!(hinted.starts_with(wall), "{hinted}");
        assert!(hinted.contains("browser_solve_captcha"), "{hinted}");

        let hinted = with_challenge_hint("mcp__searxng__searxng_web_search", wall.to_string());
        assert!(hinted.contains("browser_solve_captcha"), "{hinted}");

        assert_eq!(
            with_challenge_hint("fetch", "sunny, 21C".to_string()),
            "sunny, 21C"
        );
        assert_eq!(
            with_challenge_hint("read_file", wall.to_string()),
            wall.to_string()
        );
        assert_eq!(
            with_challenge_hint("fetch", "error: 429 too many requests".to_string()),
            "error: 429 too many requests"
        );
    }

    fn message_with_tool(call_id: &str) -> Message {
        let mut m = Message::assistant_with("code", "m");
        m.add_tool_call(
            call_id.to_string(),
            "browser_screenshot".to_string(),
            serde_json::json!({}),
        );
        assert!(m.mark_tool_completed(
            call_id,
            "shot".to_string(),
            "browser_screenshot".to_string(),
            None
        ));
        m
    }

    #[test]
    fn tool_image_is_inserted_after_the_tool_part() {
        let mut m = message_with_tool("c1");
        m.append_text("done");
        attach_tool_image(&mut m, "c1", "browser_screenshot", "image/png", "aGVsbG8=");
        assert_eq!(m.parts.len(), 3);
        assert!(matches!(&m.parts[0], Part::Tool { id, .. } if id == "c1"));
        match &m.parts[1] {
            Part::Image {
                media_type,
                data,
                name,
            } => {
                assert_eq!(media_type, "image/png");
                assert_eq!(data, "aGVsbG8=");
                assert_eq!(name.as_deref(), Some("browser_screenshot:c1"));
            }
            other => panic!("expected image part, got {other:?}"),
        }
        assert!(matches!(&m.parts[2], Part::Text { text } if text == "done"));
        assert_eq!(m.image_parts().len(), 1);
    }

    #[test]
    fn tool_image_replaces_a_previous_image_of_the_same_call() {
        let mut m = message_with_tool("c1");
        attach_tool_image(&mut m, "c1", "browser_screenshot", "image/png", "AAAA");
        attach_tool_image(&mut m, "c1", "browser_screenshot", "image/jpeg", "BBBB");
        assert_eq!(m.image_parts().len(), 1);
        assert_eq!(m.image_parts()[0].0, "image/jpeg");
    }
}
