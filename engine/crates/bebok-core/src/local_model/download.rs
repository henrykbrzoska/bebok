//! Resumable HTTP downloader for multi-GB model files.
//!
//! Data goes to `<dest>.part`; an interrupted download resumes with an HTTP
//! `Range` request. Each chunk read has its own idle timeout (no total
//! request timeout, a slow but live transfer never aborts). After the last
//! byte the SHA-256 digest is verified and the part file renamed to `dest`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::{CoreError, Result};
use crate::plugin_download::sha256_hex;

/// Hard upper bound for one downloaded file (16 GiB).
pub const MAX_MODEL_DOWNLOAD_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// Default per-chunk idle timeout.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Connect timeout for each request.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// One file to download.
#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub url: String,
    pub dest: PathBuf,
    /// Expected size in bytes, when known.
    pub expected_size: Option<u64>,
    /// Expected lowercase/uppercase hex SHA-256, when known.
    pub sha256: Option<String>,
    pub max_bytes: u64,
    pub idle_timeout: Duration,
}

impl DownloadRequest {
    pub fn new(url: impl Into<String>, dest: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            dest: dest.into(),
            expected_size: None,
            sha256: None,
            max_bytes: MAX_MODEL_DOWNLOAD_BYTES,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
        }
    }
}

/// What to do with an existing part file before requesting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumePlan {
    /// Start from zero (no part file, or it is larger than expected).
    Fresh,
    /// Continue from this byte offset.
    Resume(u64),
    /// The part file already holds every expected byte.
    Complete,
}

/// Decide how to continue given the bytes already on disk.
pub fn resume_plan(existing: u64, expected: Option<u64>) -> ResumePlan {
    match expected {
        Some(total) if existing == total && total > 0 => ResumePlan::Complete,
        Some(total) if existing > total => ResumePlan::Fresh,
        _ if existing == 0 => ResumePlan::Fresh,
        _ => ResumePlan::Resume(existing),
    }
}

/// `Range` header value for an offset (`None` for offset 0).
pub fn range_header(offset: u64) -> Option<String> {
    (offset > 0).then(|| format!("bytes={offset}-"))
}

/// How to treat the response body given the status and the requested offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteMode {
    /// Append to the existing part file (206 for a ranged request).
    Append,
    /// Truncate the part file and write from zero (200 = server ignored Range).
    Truncate,
    /// 416: the requested range is past the end; the part file is complete
    /// (or wrong) - verify it.
    AlreadyComplete,
}

/// Map an HTTP status to a write mode; `Err` for a non-success status.
pub fn write_mode(status: u16, offset: u64) -> std::result::Result<WriteMode, String> {
    match status {
        206 if offset > 0 => Ok(WriteMode::Append),
        200 | 206 => Ok(WriteMode::Truncate),
        416 if offset > 0 => Ok(WriteMode::AlreadyComplete),
        s => Err(format!("HTTP {s}")),
    }
}

/// Total size implied by a response: `offset + content-length` for a ranged
/// response, the content length for a full one.
pub fn implied_total(mode: WriteMode, offset: u64, content_length: Option<u64>) -> Option<u64> {
    let len = content_length?;
    Some(match mode {
        WriteMode::Append => offset + len,
        WriteMode::Truncate => len,
        WriteMode::AlreadyComplete => offset,
    })
}

/// Path of the in-progress part file for `dest`.
pub fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

/// Bytes on disk for `dest` (final file, else part file).
pub fn bytes_on_disk(dest: &Path) -> u64 {
    std::fs::metadata(dest)
        .or_else(|_| std::fs::metadata(part_path(dest)))
        .map(|m| m.len())
        .unwrap_or(0)
}

fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(format!("bebok/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| CoreError::Other(format!("failed to build HTTP client: {e}")))
}

async fn verify(path: &Path, expected: Option<&str>) -> Result<bool> {
    let Some(expected) = expected else {
        return Ok(true);
    };
    let p = path.to_path_buf();
    let actual = tokio::task::spawn_blocking(move || sha256_hex(&p))
        .await
        .map_err(|e| CoreError::Other(format!("hash task failed: {e}")))??;
    Ok(actual.eq_ignore_ascii_case(expected))
}

/// Download `req.url` into `req.dest`, resuming a previous part file.
/// `progress(downloaded, total)` is called after every chunk (`total` is 0
/// when unknown). Returns once `dest` exists and matches the digest.
pub async fn download_resumable<F>(req: &DownloadRequest, mut progress: F) -> Result<()>
where
    F: FnMut(u64, u64) + Send,
{
    let expected_sha = req.sha256.as_deref();
    if req.dest.is_file() {
        let size_ok = req
            .expected_size
            .is_none_or(|s| bytes_on_disk(&req.dest) == s);
        if size_ok && verify(&req.dest, expected_sha).await? {
            let n = bytes_on_disk(&req.dest);
            progress(n, req.expected_size.unwrap_or(n));
            return Ok(());
        }
        let _ = std::fs::remove_file(&req.dest);
    }
    if let Some(parent) = req.dest.parent() {
        std::fs::create_dir_all(parent).map_err(CoreError::Io)?;
    }
    let part = part_path(&req.dest);
    let client = http_client()?;

    // Two passes at most: a resumed part file that fails verification is
    // discarded and fetched once more from zero.
    for attempt in 0..2 {
        let existing = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let start = match resume_plan(existing, req.expected_size) {
            ResumePlan::Complete => None,
            ResumePlan::Fresh => Some(0),
            ResumePlan::Resume(n) => Some(n),
        };
        if let Some(start) = start {
            fetch(&client, req, &part, start, &mut progress).await?;
        }
        if verify(&part, expected_sha).await? {
            std::fs::rename(&part, &req.dest).map_err(CoreError::Io)?;
            return Ok(());
        }
        tracing::warn!(
            url = %req.url,
            attempt,
            "local model download failed SHA-256 verification, restarting from zero"
        );
        let _ = std::fs::remove_file(&part);
    }
    Err(CoreError::BadRequest(format!(
        "SHA-256 mismatch for {}",
        req.dest.display()
    )))
}

/// One HTTP request from `offset`; returns the final byte count on disk.
async fn fetch<F>(
    client: &reqwest::Client,
    req: &DownloadRequest,
    part: &Path,
    offset: u64,
    progress: &mut F,
) -> Result<u64>
where
    F: FnMut(u64, u64) + Send,
{
    let mut builder = client.get(&req.url);
    if let Some(range) = range_header(offset) {
        builder = builder.header(reqwest::header::RANGE, range);
    }
    let send = tokio::time::timeout(req.idle_timeout, builder.send())
        .await
        .map_err(|_| CoreError::Other(format!("download timed out connecting to {}", req.url)))?
        .map_err(|e| CoreError::BadRequest(format!("download failed for {}: {e}", req.url)))?;
    let mut response = send;
    let mode = write_mode(response.status().as_u16(), offset)
        .map_err(|e| CoreError::BadRequest(format!("download returned {e} for {}", req.url)))?;
    if mode == WriteMode::AlreadyComplete {
        return Ok(offset);
    }
    let total = implied_total(mode, offset, response.content_length()).or(req.expected_size);
    if let Some(t) = total
        && t > req.max_bytes
    {
        return Err(CoreError::BadRequest(format!(
            "download too large: {t} bytes (max {})",
            req.max_bytes
        )));
    }
    if let (Some(t), Some(e)) = (total, req.expected_size)
        && t != e
    {
        return Err(CoreError::BadRequest(format!(
            "unexpected size for {}: server reports {t}, expected {e}",
            req.url
        )));
    }

    let mut file = match mode {
        WriteMode::Append => std::fs::OpenOptions::new()
            .append(true)
            .open(part)
            .map_err(CoreError::Io)?,
        _ => std::fs::File::create(part).map_err(CoreError::Io)?,
    };
    let mut downloaded = if mode == WriteMode::Append { offset } else { 0 };
    let total_hint = total.unwrap_or(0);
    progress(downloaded, total_hint);

    loop {
        let chunk = tokio::time::timeout(req.idle_timeout, response.chunk())
            .await
            .map_err(|_| {
                CoreError::Other(format!(
                    "download stalled: no data for {}s from {}",
                    req.idle_timeout.as_secs(),
                    req.url
                ))
            })?
            .map_err(|e| CoreError::Other(format!("download stream error: {e}")))?;
        let Some(chunk) = chunk else { break };
        downloaded += chunk.len() as u64;
        if downloaded > req.max_bytes {
            drop(file);
            let _ = std::fs::remove_file(part);
            return Err(CoreError::BadRequest(format!(
                "download too large: exceeded {} bytes",
                req.max_bytes
            )));
        }
        file.write_all(&chunk).map_err(CoreError::Io)?;
        progress(downloaded, total_hint);
    }
    file.sync_all().map_err(CoreError::Io)?;
    if let Some(t) = total
        && downloaded != t
    {
        return Err(CoreError::Other(format!(
            "download incomplete: {downloaded} of {t} bytes (will resume)"
        )));
    }
    Ok(downloaded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_plan_math() {
        assert_eq!(resume_plan(0, Some(100)), ResumePlan::Fresh);
        assert_eq!(resume_plan(0, None), ResumePlan::Fresh);
        assert_eq!(resume_plan(40, Some(100)), ResumePlan::Resume(40));
        assert_eq!(resume_plan(40, None), ResumePlan::Resume(40));
        assert_eq!(resume_plan(100, Some(100)), ResumePlan::Complete);
        assert_eq!(resume_plan(150, Some(100)), ResumePlan::Fresh);
    }

    #[test]
    fn range_and_status() {
        assert_eq!(range_header(0), None);
        assert_eq!(range_header(42).as_deref(), Some("bytes=42-"));
        assert_eq!(write_mode(206, 42), Ok(WriteMode::Append));
        assert_eq!(write_mode(200, 42), Ok(WriteMode::Truncate));
        assert_eq!(write_mode(200, 0), Ok(WriteMode::Truncate));
        assert_eq!(write_mode(416, 42), Ok(WriteMode::AlreadyComplete));
        assert!(write_mode(416, 0).is_err());
        assert!(write_mode(404, 0).is_err());
    }

    #[test]
    fn implied_total_math() {
        assert_eq!(implied_total(WriteMode::Append, 40, Some(60)), Some(100));
        assert_eq!(implied_total(WriteMode::Truncate, 40, Some(100)), Some(100));
        assert_eq!(implied_total(WriteMode::Append, 40, None), None);
    }

    #[test]
    fn part_path_and_bytes_on_disk() {
        let dir = std::env::temp_dir().join(format!("bebok-dl-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("m.gguf");
        assert_eq!(part_path(&dest), dir.join("m.gguf.part"));
        assert_eq!(bytes_on_disk(&dest), 0);
        std::fs::write(part_path(&dest), b"abc").unwrap();
        assert_eq!(bytes_on_disk(&dest), 3);
        std::fs::write(&dest, b"abcdef").unwrap();
        assert_eq!(bytes_on_disk(&dest), 6);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
