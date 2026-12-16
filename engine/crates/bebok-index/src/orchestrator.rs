use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::backend::{CodeIndexStatusDto, StatusCallback};
use super::scan::{file_fingerprint, needs_reindex, scan_project};
use super::schema::IndexedFile;
use super::search::{CodeIndex, IndexError};
use crate::{CODE_INDEX_DISABLED, CODE_INDEX_INDEXING, CODE_INDEX_READY};

/// Debounce window for change-notification bursts (ms).
pub const DEBOUNCE_MS: u64 = 1500;
/// Max files read into tantivy per (re)build; the scan cap comes from config.
pub const MAX_TANTIVY_DOCS: usize = 20_000;
/// Max bytes of file content fed to tantivy per document.
pub const MAX_CONTENT_BYTES: usize = 256 * 1024;
const LOCK_RETRY_MIN: Duration = Duration::from_secs(5);
const FAILED_RETRY_MIN: Duration = Duration::from_secs(1);
const LOCK_RETRY_MAX: Duration = Duration::from_secs(120);

fn status_dto(status: &str, files: usize) -> CodeIndexStatusDto {
    CodeIndexStatusDto {
        status: status.to_string(),
        files,
        symbols: 0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Ensure,
    Rescan,
    Rebuild,
}

#[derive(Debug)]
enum Outcome {
    Done(usize),
    LockBusy { files: usize },
    Failed(String),
}

/// Background orchestrator for one project's code index.
pub struct IndexOrchestrator {
    root: PathBuf,
    index_dir: PathBuf,
    enabled: bool,
    status: Arc<Mutex<CodeIndexStatusDto>>,
    callbacks: Arc<Mutex<Vec<StatusCallback>>>,
    tx: mpsc::Sender<Command>,
    worker_abort: AbortHandle,
}

impl IndexOrchestrator {
    pub fn spawn(
        root: PathBuf,
        index_dir: PathBuf,
        excludes: Vec<String>,
        max_files: usize,
        enabled: bool,
        on_status: StatusCallback,
    ) -> Arc<Self> {
        if enabled {
            let _ = std::fs::create_dir_all(&index_dir);
        }
        let initial = if enabled {
            status_dto(CODE_INDEX_INDEXING, 0)
        } else {
            status_dto(CODE_INDEX_DISABLED, 0)
        };
        let status = Arc::new(Mutex::new(initial.clone()));
        let callbacks: Arc<Mutex<Vec<StatusCallback>>> = Arc::new(Mutex::new(vec![on_status]));
        let fan_out = callbacks.clone();
        let worker_cb: StatusCallback = Arc::new(move |s: CodeIndexStatusDto| {
            let cbs = fan_out.lock().unwrap().clone();
            for cb in cbs.iter() {
                cb(s.clone());
            }
        });
        worker_cb(initial);
        let (tx, rx) = mpsc::channel::<Command>(16);
        let job = BuildJob {
            root: root.clone(),
            index_dir: index_dir.clone(),
            excludes,
            max_files,
            status: status.clone(),
            cb: worker_cb,
        };
        let worker = tokio::spawn(worker_loop(rx, job, enabled));
        let orch = Arc::new(Self {
            root,
            index_dir,
            enabled,
            status,
            callbacks,
            tx: tx.clone(),
            worker_abort: worker.abort_handle(),
        });
        if enabled {
            let _ = tx.try_send(Command::Ensure);
        }
        orch
    }

    pub fn status(&self) -> CodeIndexStatusDto {
        self.status.lock().unwrap().clone()
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn subscribe_status(&self, cb: StatusCallback) {
        self.callbacks.lock().unwrap().push(cb);
    }

    pub fn notify_changed(&self) {
        if self.enabled {
            let _ = self.tx.try_send(Command::Rescan);
        }
    }

    pub fn rebuild(&self) {
        if !self.enabled {
            return;
        }
        if self.tx.try_send(Command::Rebuild).is_err() {
            let tx = self.tx.clone();
            tokio::spawn(async move {
                let _ = tx.send(Command::Rebuild).await;
            });
        }
    }

    pub async fn query(
        &self,
        q: &str,
        extension: Option<&str>,
        limit: usize,
    ) -> Result<Vec<super::search::Hit>, String> {
        if !self.enabled {
            return Err("code index is disabled".to_string());
        }
        let index_dir = self.index_dir.clone();
        let q = q.to_string();
        let ext = extension.map(str::to_string);
        tokio::task::spawn_blocking(move || {
            let idx = CodeIndex::open_existing(&index_dir)?;
            idx.query(&q, ext.as_deref(), limit.clamp(1, 50))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for IndexOrchestrator {
    fn drop(&mut self) {
        self.worker_abort.abort();
    }
}

struct BuildJob {
    root: PathBuf,
    index_dir: PathBuf,
    excludes: Vec<String>,
    max_files: usize,
    status: Arc<Mutex<CodeIndexStatusDto>>,
    cb: StatusCallback,
}

impl BuildJob {
    fn set_status(&self, next: CodeIndexStatusDto) {
        *self.status.lock().unwrap() = next.clone();
        (self.cb)(next);
    }

    async fn run(&self, force: bool) -> Outcome {
        let current = self.status.lock().unwrap().clone();
        if force || current.status != CODE_INDEX_READY {
            self.set_status(status_dto(CODE_INDEX_INDEXING, current.files));
        }
        let root = self.root.clone();
        let index_dir = self.index_dir.clone();
        let excludes = self.excludes.clone();
        let max_files = self.max_files;
        let outcome = tokio::task::spawn_blocking(move || {
            build_serialized(&root, &index_dir, &excludes, max_files, force)
        })
        .await
        .unwrap_or_else(|e| Outcome::Failed(e.to_string()));
        match &outcome {
            Outcome::Done(files) => self.set_status(status_dto(CODE_INDEX_READY, *files)),
            Outcome::LockBusy { files } => {
                tracing::debug!(
                    dir = %self.index_dir.display(),
                    "code index locked by another writer; retrying later"
                );
                let state = if *files > 0 {
                    CODE_INDEX_READY
                } else {
                    CODE_INDEX_INDEXING
                };
                self.set_status(status_dto(state, *files));
            }
            Outcome::Failed(e) => {
                tracing::warn!(error = %e, "code index build failed; retrying later");
                let state = if current.status == CODE_INDEX_READY {
                    CODE_INDEX_READY
                } else {
                    CODE_INDEX_DISABLED
                };
                self.set_status(status_dto(state, current.files));
            }
        }
        outcome
    }
}

async fn worker_loop(mut rx: mpsc::Receiver<Command>, job: BuildJob, enabled: bool) {
    let mut retry_in: Option<Duration> = None;
    loop {
        let first = match retry_in {
            Some(delay) => match tokio::time::timeout(delay, rx.recv()).await {
                Ok(Some(cmd)) => cmd,
                Ok(None) => return,
                Err(_) => Command::Ensure,
            },
            None => match rx.recv().await {
                Some(cmd) => cmd,
                None => return,
            },
        };
        if !enabled {
            continue;
        }
        let mut force = first == Command::Rebuild;
        if first == Command::Rescan {
            let deadline = tokio::time::sleep(Duration::from_millis(DEBOUNCE_MS));
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    cmd = rx.recv() => match cmd {
                        Some(Command::Rebuild) => force = true,
                        Some(_) => {}
                        None => return,
                    },
                    _ = &mut deadline => break,
                }
            }
        }
        while let Ok(cmd) = rx.try_recv() {
            if cmd == Command::Rebuild {
                force = true;
            }
        }
        retry_in = match job.run(force).await {
            Outcome::LockBusy { .. } => Some(
                retry_in
                    .map(|d| (d * 2).min(LOCK_RETRY_MAX))
                    .unwrap_or(LOCK_RETRY_MIN),
            ),
            Outcome::Failed(_) => Some(
                retry_in
                    .map(|d| (d * 2).min(LOCK_RETRY_MAX))
                    .unwrap_or(FAILED_RETRY_MIN),
            ),
            Outcome::Done(_) => None,
        };
    }
}

fn build_lock(index_dir: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .entry(index_dir.to_path_buf())
        .or_default()
        .clone()
}

fn build_serialized(
    root: &Path,
    index_dir: &Path,
    excludes: &[String],
    max_files: usize,
    force: bool,
) -> Outcome {
    let lock = build_lock(index_dir);
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    match build_blocking(root, index_dir, excludes, max_files, force) {
        Ok(files) => Outcome::Done(files),
        Err(IndexError::LockBusy) => Outcome::LockBusy {
            files: CodeIndex::open_existing(index_dir)
                .map(|i| i.num_docs() as usize)
                .unwrap_or(0),
        },
        Err(IndexError::Other(e)) => Outcome::Failed(e),
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn build_blocking(
    root: &Path,
    index_dir: &Path,
    excludes: &[String],
    max_files: usize,
    force: bool,
) -> Result<usize, IndexError> {
    let io = |e: std::io::Error| IndexError::Other(e.to_string());
    std::fs::create_dir_all(index_dir).map_err(io)?;
    let mut scanned = scan_project(root, excludes, max_files.max(1));
    scanned.truncate(MAX_TANTIVY_DOCS);
    let meta_path = index_dir.join("meta.json");
    let meta: HashMap<String, IndexedFile> = std::fs::read_to_string(&meta_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let idx = CodeIndex::open(index_dir).map_err(IndexError::Other)?;
    let full = force || meta.is_empty() || idx.num_docs() != meta.len() as u64;
    let now = now_secs();

    let entry = |f: &super::scan::ScannedFile, hash: String| IndexedFile {
        path_rel: f.rel.clone(),
        mtime_ns: f.mtime_ns,
        size: f.size,
        hash,
        updated_at: now,
    };

    if full {
        let mut batch = idx.batch()?;
        batch.delete_all()?;
        let mut fresh = HashMap::with_capacity(scanned.len());
        for f in &scanned {
            batch.add(&f.rel, &read_indexable_text(&f.abs))?;
            let hash = file_fingerprint(&f.abs).unwrap_or_default();
            fresh.insert(f.rel.clone(), entry(f, hash));
        }
        batch.commit()?;
        write_meta(&meta_path, &fresh)?;
        return Ok(fresh.len());
    }

    let changed: Vec<_> = scanned
        .iter()
        .filter(|f| needs_reindex(meta.get(&f.rel), f.size, f.mtime_ns))
        .collect();
    let live: std::collections::HashSet<&str> = scanned.iter().map(|f| f.rel.as_str()).collect();
    let removed: Vec<&String> = meta.keys().filter(|k| !live.contains(k.as_str())).collect();
    if changed.is_empty() && removed.is_empty() {
        return Ok(meta.len());
    }

    let mut batch = idx.batch()?;
    let mut fresh = meta.clone();
    for path in &removed {
        batch.remove(path);
        fresh.remove(*path);
    }
    for f in &changed {
        batch.upsert(&f.rel, &read_indexable_text(&f.abs))?;
        let hash = file_fingerprint(&f.abs).unwrap_or_default();
        fresh.insert(f.rel.clone(), entry(f, hash));
    }
    batch.commit()?;
    write_meta(&meta_path, &fresh)?;
    Ok(fresh.len())
}

fn write_meta(path: &Path, meta: &HashMap<String, IndexedFile>) -> Result<(), IndexError> {
    let json = serde_json::to_string(meta).map_err(|e| IndexError::Other(e.to_string()))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| IndexError::Other(e.to_string()))?;
    let mut attempt = 0u64;
    loop {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 10 => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(20 * attempt));
            }
            Err(e) => return Err(IndexError::Other(e.to_string())),
        }
    }
}

fn read_indexable_text(abs: &Path) -> String {
    let bytes = std::fs::read(abs).unwrap_or_default();
    if bytes.is_empty() {
        return String::new();
    }
    if bytes.iter().take(8192).any(|&b| b == 0) {
        return String::new();
    }
    let capped = if bytes.len() > MAX_CONTENT_BYTES {
        &bytes[..MAX_CONTENT_BYTES]
    } else {
        &bytes[..]
    };
    String::from_utf8_lossy(capped).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noop_cb() -> StatusCallback {
        Arc::new(|_| {})
    }

    fn tmp(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("bebok-orch-{tag}-{}", uuid::Uuid::new_v4()))
    }

    async fn wait_ready(orch: &IndexOrchestrator) {
        for _ in 0..200 {
            let s = orch.status().status;
            if s == CODE_INDEX_READY {
                return;
            }
            assert_ne!(s, CODE_INDEX_DISABLED, "index build failed");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("orchestrator never became ready");
    }

    #[test]
    fn incremental_build_updates_changed_and_removed_only() {
        let base = tmp("inc");
        let root = base.join("proj");
        let idx = base.join("idx");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.rs"), "alphaprobe").unwrap();
        std::fs::write(root.join("b.rs"), "betaprobe").unwrap();
        assert_eq!(build_blocking(&root, &idx, &[], 1000, false).unwrap(), 2);

        {
            let other = CodeIndex::open(&idx).unwrap();
            let _held = other.batch().unwrap();
            assert_eq!(build_blocking(&root, &idx, &[], 1000, false).unwrap(), 2);
            std::fs::write(root.join("c.rs"), "gammaprobe").unwrap();
            assert!(matches!(
                build_blocking(&root, &idx, &[], 1000, false),
                Err(IndexError::LockBusy)
            ));
        }

        std::fs::remove_file(root.join("b.rs")).unwrap();
        assert_eq!(build_blocking(&root, &idx, &[], 1000, false).unwrap(), 2);
        let index = CodeIndex::open_existing(&idx).unwrap();
        assert_eq!(index.num_docs(), 2);
        assert!(index.query("betaprobe", None, 5).unwrap().is_empty());
        assert_eq!(index.query("gammaprobe", None, 5).unwrap()[0].path, "c.rs");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn enabled_orchestrator_builds_and_queries() {
        let base = tmp("en");
        let root = base.join("proj");
        let idx = base.join("idx");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src").join("main.rs"),
            "fn orchestratortestfn() {}",
        )
        .unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel::<CodeIndexStatusDto>();
        let cb: StatusCallback = Arc::new(move |s| {
            let _ = tx.send(s);
        });
        let orch = IndexOrchestrator::spawn(root, idx, vec![], 1000, true, cb);
        wait_ready(&orch).await;
        assert!(orch.status().files >= 1);
        let hits = orch.query("orchestratortestfn", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "src/main.rs");
        assert!(rx.try_recv().is_ok());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn notify_triggers_debounced_rescan() {
        let base = tmp("deb");
        let root = base.join("proj");
        let idx = base.join("idx");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "debounceprobe content").unwrap();
        let orch = IndexOrchestrator::spawn(root.clone(), idx, vec![], 1000, true, noop_cb());
        wait_ready(&orch).await;
        std::fs::write(root.join("b.txt"), "debounceprobe content").unwrap();
        orch.notify_changed();
        let mut saw_two = false;
        for _ in 0..120 {
            if orch.status().files >= 2 {
                saw_two = true;
                break;
            }
            assert_eq!(orch.status().status, CODE_INDEX_READY);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(saw_two, "debounced rescan did not index the new file");
        let hits = orch.query("debounceprobe", None, 10).await.unwrap();
        assert_eq!(hits.len(), 2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bursts_and_replaced_orchestrators_never_fail() {
        let base = tmp("burst");
        let root = base.join("proj");
        let idx = base.join("idx");
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..200 {
            std::fs::write(root.join(format!("f{i}.rs")), format!("burstprobe {i}")).unwrap();
        }
        let first =
            IndexOrchestrator::spawn(root.clone(), idx.clone(), vec![], 1000, true, noop_cb());
        for _ in 0..5 {
            first.rebuild();
            first.notify_changed();
        }
        drop(first);
        let second =
            IndexOrchestrator::spawn(root.clone(), idx.clone(), vec![], 1000, true, noop_cb());
        for _ in 0..5 {
            second.rebuild();
        }
        wait_ready(&second).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        wait_ready(&second).await;
        assert_eq!(second.status().files, 200);
        assert_eq!(
            second.query("burstprobe", None, 50).await.unwrap().len(),
            50
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
