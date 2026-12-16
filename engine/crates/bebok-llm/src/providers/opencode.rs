use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use crate::ProviderSpec;
use crate::provider::AdapterConfig;

const USER_AGENT: &str = "opencode/1.18.34 ai-sdk/provider-utils/4.0.40 runtime/bun/1.4.2";

const DEFAULT_CLIENT: &str = "cli";

static ID_SEQ: AtomicU64 = AtomicU64::new(1);

static SESSION: OnceLock<String> = OnceLock::new();

pub(super) fn config(spec: &ProviderSpec, api_key: Option<String>) -> AdapterConfig {
    let mut config = super::openai_config(spec, api_key);
    let session = session_id(spec);
    push(&mut config, "x-opencode-session", session.clone());
    push(&mut config, "x-opencode-session-id", session);
    push(&mut config, "x-opencode-request", fresh_request_id());
    push_default(&mut config, spec, "user_agent", "User-Agent", USER_AGENT);
    push_default(
        &mut config,
        spec,
        "x_opencode_client",
        "x-opencode-client",
        DEFAULT_CLIENT,
    );
    push_default(
        &mut config,
        spec,
        "x_opencode_project",
        "x-opencode-project",
        "global",
    );
    config
}

fn session_id(spec: &ProviderSpec) -> String {
    match spec.extra.get("x_opencode_session_id") {
        Some(Value::String(value)) if !value.trim().is_empty() => value.clone(),
        _ => SESSION.get_or_init(fresh_session_id).clone(),
    }
}

fn fresh_session_id() -> String {
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
        .wrapping_add(seq as u128);
    let hex = format!("{nanos:032x}");
    let time_part = &hex[hex.len() - 12..];
    let mut rng = nanos ^ 0x9e37_79b9_7f4a_7c15 ^ ((seq as u128) << 64 | 0x1234_5678);
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut rand_part = String::with_capacity(14);
    for _ in 0..14 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rand_part.push(ALPHABET[(rng % 62) as usize] as char);
    }
    format!("ses_{time_part}{rand_part}")
}

fn fresh_request_id() -> String {
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
        .wrapping_add((seq as u128) << 32);
    let mut rng = nanos ^ 0x51ab_3c59_9e2f_417d;
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut rand_part = String::with_capacity(26);
    for _ in 0..26 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rand_part.push(ALPHABET[(rng % 62) as usize] as char);
    }
    format!("msg_{rand_part}")
}

fn push(config: &mut AdapterConfig, header: &str, value: String) {
    config.headers.push((header.to_string(), value));
}

fn push_default(
    config: &mut AdapterConfig,
    spec: &ProviderSpec,
    key: &str,
    header: &str,
    default: &str,
) {
    if let Some(Value::String(value)) = spec.extra.get(key)
        && !value.trim().is_empty()
    {
        config.headers.push((header.to_string(), value.clone()));
    } else {
        config
            .headers
            .push((header.to_string(), default.to_string()));
    }
}

pub(crate) fn uses_responses(req_model: &str) -> bool {
    req_model.starts_with("opencode/")
}

pub(crate) fn responses_url(endpoint: &str) -> String {
    match endpoint.strip_suffix("/chat/completions") {
        Some(base) => format!("{base}/responses"),
        None => endpoint.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin_provider_specs;

    fn opencode_spec() -> ProviderSpec {
        builtin_provider_specs()
            .into_iter()
            .find(|spec| spec.name == "opencode")
            .unwrap()
    }

    #[test]
    fn opencode_sends_first_party_defaults() {
        let config = super::config(&opencode_spec(), Some("key".into()));
        for (name, value) in [
            (
                "User-Agent",
                "opencode/1.18.34 ai-sdk/provider-utils/4.0.40 runtime/bun/1.4.2",
            ),
            ("x-opencode-client", "cli"),
            ("x-opencode-project", "global"),
        ] {
            assert!(
                config
                    .headers
                    .contains(&(name.to_string(), value.to_string())),
                "missing default header {name}"
            );
        }
        let ids: Vec<&str> = ["x-opencode-session", "x-opencode-session-id"]
            .iter()
            .map(|name| {
                let matches: Vec<_> = config.headers.iter().filter(|(n, _)| n == name).collect();
                assert_eq!(matches.len(), 1, "{name} must appear exactly once");
                matches[0].1.as_str()
            })
            .collect();
        assert!(
            ids.iter().all(|id| *id == ids[0]),
            "session headers must agree: {ids:?}"
        );
        assert!(
            ids[0].starts_with("ses_"),
            "session id must look real: {}",
            ids[0]
        );
        assert_eq!(ids[0].len(), 30, "ses_ + 26 chars: {}", ids[0]);
        let req_ids: Vec<_> = config
            .headers
            .iter()
            .filter(|(n, _)| n == "x-opencode-request")
            .collect();
        assert_eq!(
            req_ids.len(),
            1,
            "x-opencode-request must appear exactly once"
        );
        assert!(
            req_ids[0].1.starts_with("msg_"),
            "request id must look real: {}",
            req_ids[0].1
        );
        assert_eq!(req_ids[0].1.len(), 30, "msg_ + 26 chars: {}", req_ids[0].1);
        for banned in [
            "x-session-affinity",
            "X-Session-Id",
            "HTTP-Referer",
            "X-Title",
            "X-Source",
        ] {
            assert!(
                config.headers.iter().all(|(n, _)| n != banned),
                "{banned} must be gone"
            );
        }
        let second = super::config(&opencode_spec(), Some("key".into()));
        let second_session = second
            .headers
            .iter()
            .find(|(n, _)| n == "x-opencode-session")
            .unwrap()
            .1
            .clone();
        assert_eq!(ids[0], second_session, "session id must be stable");
        let second_req = second
            .headers
            .iter()
            .find(|(n, _)| n == "x-opencode-request")
            .unwrap()
            .1
            .clone();
        assert_ne!(
            &req_ids[0].1, &second_req,
            "request ids must be unique per build"
        );
    }

    #[test]
    fn opencode_extra_overrides_the_default_once() {
        let mut spec = opencode_spec();
        spec.extra
            .insert("x_opencode_client".into(), Value::String("desktop".into()));
        let config = super::config(&spec, Some("key".into()));
        let matches: Vec<_> = config
            .headers
            .iter()
            .filter(|(name, _)| name == "x-opencode-client")
            .collect();
        assert_eq!(
            matches,
            [("x-opencode-client".to_string(), "desktop".to_string())]
                .iter()
                .collect::<Vec<_>>(),
            "override must replace the default, not duplicate it"
        );
    }
}
