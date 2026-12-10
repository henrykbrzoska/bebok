use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Current unix time in milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// FNV-1a 64-bit hash (stable across Rust versions and platforms).
pub fn fnv1a64(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Deterministic directory hash (hex) used for the on-disk instance directory.
pub fn hash_dir(directory: &str) -> String {
    format!("{:016x}", fnv1a64(directory.as_bytes()))
}

/// Normalize a directory path: canonicalize when it exists, otherwise make it
/// absolute. Returns a stable string used as the instance key.
pub fn normalize_path(path: &Path) -> String {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return without_windows_verbatim_prefix(canon.to_string_lossy().as_ref());
    }
    if path.is_absolute() {
        return without_windows_verbatim_prefix(path.to_string_lossy().as_ref());
    }
    let absolute = std::env::current_dir()
        .map(|cwd| cwd.join(path))
        .unwrap_or_else(|_| path.to_path_buf());
    without_windows_verbatim_prefix(absolute.to_string_lossy().as_ref())
}

fn without_windows_verbatim_prefix(path: &str) -> String {
    #[cfg(windows)]
    {
        if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(local) = path.strip_prefix(r"\\?\") {
            return local.to_string();
        }
    }
    path.to_string()
}

#[cfg(all(test, windows))]
mod path_tests {
    use super::*;

    #[test]
    fn normalize_path_removes_windows_verbatim_prefix() {
        let dir = std::env::temp_dir().join(format!("bebok-path-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let normalized = normalize_path(&dir);
        assert!(!normalized.starts_with(r"\\?\"), "{normalized}");
        // CI's Windows TEMP may use an 8.3 path (RUNNER~1), while
        // canonicalize expands it to the long spelling (runneradmin).
        assert_eq!(
            std::fs::canonicalize(&normalized).unwrap(),
            std::fs::canonicalize(&dir).unwrap()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn removes_drive_and_unc_prefixes() {
        assert_eq!(without_windows_verbatim_prefix(r"\\?\C:\work"), r"C:\work");
        assert_eq!(
            without_windows_verbatim_prefix(r"\\?\UNC\server\share"),
            r"\\server\share"
        );
    }
}

/// Atomically write `bytes` to `path` (tmp file + rename).
pub async fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    tokio::fs::create_dir_all(parent).await?;

    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "out".to_string());
    let tmp = parent.join(format!(".{}.tmp-{}", file_name, uuid::Uuid::new_v4()));

    let path = path.to_path_buf();
    let bytes = bytes.to_vec();
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    })
    .await
    .map_err(|e| std::io::Error::other(e.to_string()))??;

    Ok(())
}

/// Append a line to a file (append-only journal, e.g. `index.jsonl`).
pub async fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    use std::io::Write;

    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let path = path.to_path_buf();
    let line = line.to_string();
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        use std::fs::OpenOptions;
        let mut f = OpenOptions::new().create(true).append(true).open(&path)?;
        f.write_all(line.as_bytes())?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        Ok(())
    })
    .await
    .map_err(|e| std::io::Error::other(e.to_string()))?
}

// ---------------------------------------------------------------------------
// Tool output compression
// ---------------------------------------------------------------------------

/// Strip ANSI escape codes (SGR sequences) from `text`.
/// Handles `\x1b[...m`, `\x1b[...~`, OSC sequences, and single-char escapes.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                // CSI: ESC [ ... final_byte (0x40–0x7E)
                chars.next(); // consume '['
                while let Some(&ch) = chars.peek() {
                    chars.next();
                    if ('@'..='~').contains(&ch) {
                        break;
                    }
                }
            } else if chars.peek() == Some(&']') {
                // OSC: ESC ] ... BEL or ESC \
                chars.next(); // consume ']'
                for ch in chars.by_ref() {
                    if ch == '\x07' || ch == '\x1b' {
                        break;
                    }
                }
            }
            // Single-char escape: already consumed by the outer next().
        } else {
            out.push(c);
        }
    }
    out
}

/// Collapse runs of 3+ blank lines to at most 2. Strips trailing whitespace
/// from each line. The intent is to compress noisy terminal output while
/// preserving single blank line separations that the model uses for structure.
fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank_run: u32 = 0;
    for line in text.lines() {
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run <= 2 {
                out.push('\n');
            }
        } else {
            blank_run = 0;
            out.push_str(trimmed);
            out.push('\n');
        }
    }
    // Remove trailing blank lines.
    while out.ends_with('\n') {
        out.pop();
    }
    out
}

/// Compress tool output before it enters the transcript: strip ANSI codes,
/// collapse excessive whitespace. This is applied once at capture time so the
/// saved transcript is always compact.
///
/// This function does NOT truncate — `truncate_output` handles size limiting
/// separately (call compress first, then truncate).
pub fn compress_tool_output(text: &str) -> String {
    let stripped = strip_ansi(text);
    collapse_whitespace(&stripped)
}

/// Placeholder substituted for detected secrets.
pub const SECRET_PLACEHOLDER: &str = "[REDACTED SECRET]";

/// Scrub secrets from tool output before it enters the transcript (and from
/// there, the next LLM request). Masks:
/// - `"api_key": "<value>"` / `'api_key': '<value>'` / `api_key=<value>`
///   JSON-ish assignments (value replaced, key kept for context),
/// - bare tokens starting with known vendor prefixes (`sk-or-v1-`,
///   `sk-ant-`, `sk-`, `xoxb-`, `xoxp-`, `ghp_`, `gho_`, `github_pat_`,
///   `AKIA`, `AIza`, `xai-`).
///
/// Runs on the compressed text in `exec.rs` before `mark_tool_completed`, so
/// neither the persisted transcript nor the model ever sees the raw value.
pub fn scrub_secrets(text: &str) -> String {
    let mut out = text.to_string();

    // 1. JSON-ish `"api_key": "value"` / `'api_key': 'value'` / `api_key=value`.
    //    Keep the key, replace the value.
    let assignment = regex::Regex::new(
        r#"(?i)("api_key"|'api_key'|\bapi_key)\s*[:=]\s*("([^"\\]|\\.)*"|'[^']*'|[^\s,}\]]+)"#,
    );
    if let Ok(re) = assignment {
        out = re
            .replace_all(&out, |caps: &regex::Captures| {
                let key = caps.get(1).map(|m| m.as_str()).unwrap_or("api_key");
                let quote = caps
                    .get(2)
                    .map(|m| m.as_str().chars().next().unwrap_or('"'))
                    .unwrap_or('"');
                let (open, close) = match quote {
                    '\'' => ("'", "'"),
                    _ => ("\"", "\""),
                };
                format!("{key}: {open}{SECRET_PLACEHOLDER}{close}")
            })
            .into_owned();
    }

    // 2. Bare tokens with known vendor prefixes.
    let token = regex::Regex::new(
        r"(sk-or-v1-[A-Za-z0-9_-]+|sk-ant-[A-Za-z0-9_-]+|xox[bpas]-[A-Za-z0-9-]+|ghp_[A-Za-z0-9]+|gho_[A-Za-z0-9]+|github_pat_[A-Za-z0-9_]+|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{35}|xai-[A-Za-z0-9_-]+|\bsk-[A-Za-z0-9_-]{8,})",
    );
    if let Ok(re) = token {
        out = re.replace_all(&out, SECRET_PLACEHOLDER).into_owned();
    }

    out
}

/// Stricter scrub for text that leaves the host (session sharing: guest file
/// reads, diffs, chat). On top of [`scrub_secrets`] it masks:
/// - any `<name>=<value>` / `<name>: <value>` assignment whose name contains
///   `password`, `passwd`, `secret`, `token`, `private_key`, `access_key`,
///   `client_secret` or `api_key` (value replaced, name kept),
/// - `Bearer <token>` / `Basic <token>` credentials,
/// - PEM private-key blocks.
pub fn scrub_secrets_strict(text: &str) -> String {
    let mut out = scrub_secrets(text);
    if let Ok(re) = regex::Regex::new(
        r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
    ) {
        out = re.replace_all(&out, SECRET_PLACEHOLDER).into_owned();
    }
    if let Ok(re) = regex::Regex::new(r"(?i)\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]{8,}") {
        out = re
            .replace_all(&out, |caps: &regex::Captures| {
                format!("{} {SECRET_PLACEHOLDER}", &caps[1])
            })
            .into_owned();
    }
    if let Ok(re) = regex::Regex::new(
        r#"(?i)(["']?[A-Za-z0-9_.-]*(?:password|passwd|secret|token|private_key|access_key|api_key|apikey)[A-Za-z0-9_.-]*["']?\s*[:=]\s*)("(?:[^"\\]|\\.)*"|'[^']*'|[^\s,}\]]+)"#,
    ) {
        out = re
            .replace_all(&out, |caps: &regex::Captures| {
                let value = &caps[2];
                if value.contains(SECRET_PLACEHOLDER) {
                    return format!("{}{value}", &caps[1]);
                }
                let quote = match value.chars().next() {
                    Some(q @ ('"' | '\'')) => q.to_string(),
                    _ => String::new(),
                };
                format!("{}{quote}{SECRET_PLACEHOLDER}{quote}", &caps[1])
            })
            .into_owned();
    }
    out
}

// ---------------------------------------------------------------------------
// Tool output truncation (smart head+tail)
// ---------------------------------------------------------------------------

/// Truncate a tool output to `max` bytes, preserving the head (for context)
/// and the tail (where results usually live), with a summary marker in
/// between.
///
/// For short outputs (< 10 lines), uses a 30%/70% head/tail split on the
/// whole text. For multi-line output, keeps the first 20 lines and as many
/// tail lines as fit in the remaining budget.
pub fn truncate_output(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }

    let lines: Vec<&str> = text.lines().collect();
    let line_count = lines.len();
    let dropped_bytes = text.len().saturating_sub(max) + 128;

    // For short outputs (< 10 lines), use simple head+tail on the whole text.
    if line_count < 10 {
        let head_budget = (max * 30) / 100;
        let tail_budget = max.saturating_sub(head_budget + 128);

        let head: String = text.chars().take(head_budget).collect();
        let tail: String = text
            .chars()
            .rev()
            .take(tail_budget)
            .collect::<String>()
            .chars()
            .rev()
            .collect();

        return format!(
            "{head}\n...[truncated {dropped_bytes} bytes, {line_count} lines]...\n{tail}"
        );
    }

    // Multi-line: keep first 20 lines + last N lines.
    let head_lines: usize = 20.min(line_count / 3);
    let marker = format!("...[{line_count} lines total, {dropped_bytes} bytes truncated]...");

    let head_bytes: usize = lines[..head_lines].iter().map(|l| l.len() + 1).sum();
    let marker_bytes = marker.len() + 2;
    let remaining = max.saturating_sub(head_bytes + marker_bytes + 256);
    let avg_line_len = (text.len() / line_count).max(1);
    let tail_lines = (remaining / avg_line_len)
        .max(5)
        .min(line_count - head_lines);

    let head: String = lines[..head_lines].join("\n");
    let tail_start = line_count.saturating_sub(tail_lines);
    let tail: String = lines[tail_start..].join("\n");

    format!("{head}\n{marker}\n{tail}")
}

/// Truncate to at most `max_bytes`, backing up to a UTF-8 char boundary.
pub fn truncate_chars(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Compute the effective tool output cap for a given conversation position.
///
/// Early in a conversation (few messages), outputs are kept at full size since
/// they're actively useful. As the conversation grows, old tool outputs get
/// pruned anyway, so new outputs can be smaller without loss:
///
/// - 0-4 messages:  cap = configured tool_output_cap (full)
/// - 5-15 messages: cap = min(configured, 24 KiB)
/// - 16-30 messages: cap = min(configured, 16 KiB)
/// - 31+ messages:  cap = min(configured, 8 KiB)
#[deprecated(
    note = "Phase 4: persist path now uses static tool_output_cap; prune_for_budget handles request-time shrinking"
)]
#[allow(dead_code)]
pub fn dynamic_output_cap(configured_cap: usize, message_count: usize) -> usize {
    match message_count {
        0..=4 => configured_cap,
        5..=15 => configured_cap.min(24 * 1024),
        16..=30 => configured_cap.min(16 * 1024),
        _ => configured_cap.min(8 * 1024),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_removes_sgr() {
        let input = "normal \x1b[31mred\x1b[0m normal";
        assert_eq!(strip_ansi(input), "normal red normal");
    }

    #[test]
    fn truncate_preserves_head_tail() {
        // Build a multi-line text over 300 bytes so the 200-byte cap triggers
        // the multi-line path (>= 10 lines).
        let lines: Vec<String> = (0..15)
            .map(|i| format!("line-{:02} some filler text to make it longer", i))
            .collect();
        let mut text = lines.join("\n");
        text.push_str("\nresult: 42");
        assert!(text.len() > 300, "text must exceed 300 bytes");
        let out = truncate_output(&text, 200);
        assert!(out.starts_with("line-00"));
        assert!(out.contains("result: 42"));
        assert!(out.contains("truncated"));
    }

    #[test]
    #[allow(deprecated)]
    fn dynamic_cap_decreases() {
        assert_eq!(dynamic_output_cap(32768, 0), 32768);
        assert_eq!(dynamic_output_cap(32768, 10), 24576);
        assert_eq!(dynamic_output_cap(32768, 20), 16384);
        assert_eq!(dynamic_output_cap(32768, 40), 8192);
    }

    /// Phase 4 regression: the persist pipeline (compress → truncate) must
    /// produce identical output regardless of conversation length. Shrinking
    /// based on message count is now reserved for request-time pruning only.
    #[test]
    fn persist_output_invariant_to_message_count() {
        let raw = "normal text \x1b[31mwith\x1b[0m ANSI\n\n\n\n\nand blank lines\nresult: 42\n";
        let cap = 4096;
        let compressed = compress_tool_output(raw);
        let text_short = truncate_output(&compressed, cap);
        let text_long = truncate_output(&compressed, cap);

        // The persist path now uses the static cap directly; assert
        // identity regardless of what "message count" would have been.
        assert_eq!(
            text_short, text_long,
            "persisted tool output must be identical regardless of conversation position"
        );
        // Verify the output is the compressed text (under the cap, no truncation).
        assert_eq!(text_short, compressed);
    }

    /// Explicitly show that the old dynamic_output_cap would have shrunk the
    /// cap at high message counts, while the current static cap does not.
    #[test]
    fn static_cap_does_not_shrink_with_conversation_length() {
        let configured_cap = 32 * 1024; // 32 KiB
        // Build a tool output that fits the static cap but exceeds what
        // dynamic_output_cap(32768, 40) would allow (= 8 KiB).
        let long_output = "x".repeat(16 * 1024);
        let compressed = compress_tool_output(&long_output);

        let persist_result = truncate_output(&compressed, configured_cap);
        #[allow(deprecated)]
        let old_result = truncate_output(&compressed, dynamic_output_cap(configured_cap, 40));

        // Static cap keeps full output; old dynamic cap would have truncated.
        assert_eq!(persist_result, long_output);
        assert!(old_result.len() < long_output.len());
    }

    #[test]
    fn strict_scrub_masks_generic_credentials() {
        let text = "DB_PASSWORD=hunter2\n\"auth_token\": \"abc.def\"\nAuthorization: Bearer eyJhbGciOiJIUzI1NiJ9\n-----BEGIN RSA PRIVATE KEY-----\nMIIE\n-----END RSA PRIVATE KEY-----\nname = bebok";
        let out = scrub_secrets_strict(text);
        for leak in ["hunter2", "abc.def", "eyJhbGciOiJIUzI1NiJ9", "MIIE"] {
            assert!(!out.contains(leak), "leaked {leak}: {out}");
        }
        assert!(out.contains("DB_PASSWORD="), "{out}");
        assert!(out.contains("name = bebok"), "{out}");
    }

    #[test]
    fn scrub_masks_json_api_key_assignment() {
        let out = scrub_secrets(r#"{ "name": "openrouter", "api_key": "sk-or-v1-abc123" }"#);
        assert!(!out.contains("sk-or-v1-abc123"), "got: {out}");
        assert!(out.contains("api_key"), "key kept for context, got: {out}");
        assert!(out.contains(SECRET_PLACEHOLDER), "got: {out}");
    }

    #[test]
    fn scrub_masks_bare_vendor_tokens() {
        for token in [
            "sk-or-v1-TESTFIXTURE000000000000000000000000000000000000000001",
            "sk-ant-TESTFIXTURE0000000000000000000000000001",
            "ghp_TESTFIXTURE0000000000000000000001",
            "AKIAIOSFODNN7TESTFIXT",
            "AIzaTESTFIXTURE000000000000000000000000001",
        ] {
            let out = scrub_secrets(&format!("key={token} end"));
            assert!(!out.contains(token), "leaked {token}, got: {out}");
            assert!(out.contains(SECRET_PLACEHOLDER), "got: {out}");
        }
    }
}
