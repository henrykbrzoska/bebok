use bebok_llm::{StreamEvent, StreamResult, Usage, parse_openai_sse};

const TEXT_USAGE_DONE: &str = include_str!("fixtures/openai_text_usage_done.sse");
const TOOL_CALL_TRUNCATED: &str = include_str!("fixtures/openai_tool_call_truncated.sse");
const TOOL_CALL_USAGE_DONE: &str = include_str!("fixtures/openai_tool_call_usage_done.sse");
const REASONING: &str = include_str!("fixtures/openai_reasoning.sse");

const CHUNKINGS: [Option<usize>; 5] = [None, Some(1), Some(7), Some(64), Some(4096)];

fn events(body: &str, chunk: Option<usize>) -> Vec<StreamEvent> {
    parse_openai_sse(body, chunk)
        .into_iter()
        .map(|ev: StreamResult<StreamEvent>| ev.expect("no parse/stream error expected"))
        .collect()
}

fn dones(events: &[StreamEvent]) -> Vec<Usage> {
    events
        .iter()
        .filter_map(|ev| match ev {
            StreamEvent::Done(u) => Some(u.clone()),
            _ => None,
        })
        .collect()
}

fn text(events: &[StreamEvent]) -> String {
    events
        .iter()
        .filter_map(|ev| match ev {
            StreamEvent::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

fn tool_calls(events: &[StreamEvent]) -> Vec<(String, String, serde_json::Value)> {
    events
        .iter()
        .filter_map(|ev| match ev {
            StreamEvent::ToolCall(c) => Some((c.id.clone(), c.name.clone(), c.input.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn finish_then_usage_then_done_emits_exactly_one_done_with_usage() {
    for chunk in CHUNKINGS {
        let evs = events(TEXT_USAGE_DONE, chunk);
        let done = dones(&evs);
        assert_eq!(
            done.len(),
            1,
            "chunking {chunk:?}: expected exactly one Done"
        );
        assert_eq!(done[0].input_tokens, 1200);
        assert_eq!(done[0].output_tokens, 37);
        assert_eq!(text(&evs), "Hello world");
        assert!(matches!(evs.last(), Some(StreamEvent::Done(_))));
    }
}

#[test]
fn stream_truncated_after_tool_call_still_emits_exactly_one_done() {
    for chunk in CHUNKINGS {
        let evs = events(TOOL_CALL_TRUNCATED, chunk);
        let calls = tool_calls(&evs);
        assert_eq!(calls.len(), 1, "chunking {chunk:?}");
        assert_eq!(calls[0].0, "call_abc123");
        assert_eq!(calls[0].1, "read_file");
        assert_eq!(calls[0].2, serde_json::json!({ "path": "src/main.rs" }));

        let done = dones(&evs);
        assert_eq!(
            done.len(),
            1,
            "chunking {chunk:?}: expected exactly one Done"
        );
        assert_eq!(done[0].input_tokens, 0);
        assert_eq!(done[0].output_tokens, 0);
        assert!(matches!(evs.last(), Some(StreamEvent::Done(_))));
    }
}

#[test]
fn tool_calls_with_usage_tail_emit_one_done_after_the_calls() {
    for chunk in CHUNKINGS {
        let evs = events(TOOL_CALL_USAGE_DONE, chunk);
        let calls = tool_calls(&evs);
        assert_eq!(calls.len(), 2, "chunking {chunk:?}");
        assert_eq!(calls[0].0, "call_one");
        assert_eq!(calls[1].0, "call_two");
        assert_eq!(calls[1].2, serde_json::json!({ "path": "README.md" }));

        let done = dones(&evs);
        assert_eq!(done.len(), 1, "chunking {chunk:?}");
        assert_eq!(done[0].input_tokens, 842);
        assert_eq!(done[0].output_tokens, 64);
        assert!(matches!(evs.last(), Some(StreamEvent::Done(_))));
    }
}

#[test]
fn reasoning_stream_emits_thinking_and_one_done() {
    let evs = events(REASONING, None);
    let thinking: String = evs
        .iter()
        .filter_map(|ev| match ev {
            StreamEvent::Thinking(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(thinking, "let me think");
    assert_eq!(text(&evs), "42");
    assert_eq!(dones(&evs).len(), 1);
}

#[test]
fn crlf_line_endings_parse_identically() {
    let crlf = REASONING.replace('\n', "\r\n");
    let lf_events = events(REASONING, None);
    let crlf_events = events(&crlf, None);
    assert_eq!(text(&crlf_events), text(&lf_events));
    assert_eq!(dones(&crlf_events).len(), 1);
    assert_eq!(dones(&crlf_events)[0].input_tokens, 10);
}

#[test]
fn unterminated_final_line_is_flushed_and_done_once() {
    let body = TEXT_USAGE_DONE.trim_end_matches(['\n', '\r']);
    let evs = events(body, None);
    assert_eq!(dones(&evs).len(), 1);
    assert_eq!(dones(&evs)[0].input_tokens, 1200);
}
