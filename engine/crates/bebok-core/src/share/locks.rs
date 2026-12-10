//! File locks of a shared project (session sharing cz.2, part B).
//!
//! One [`FileLockRegistry`] per project directory ([`for_directory`]), shared
//! by the host's turns and every guest of every shared session in that
//! directory. Nothing is persisted: an engine restart drops every lock.
//!
//! - A **manual** lock is taken by a human (UI padlock) or by an agent
//!   (`file_lock`); it expires after its TTL unless activity extends it.
//! - A **turn** lock is taken automatically by the first write of a file in
//!   a turn and dropped when that turn ends ([`FileLockRegistry::release_turn`]).
//!
//! Besides locks the registry remembers, per party, the hash (and a bounded
//! copy) of the file content at that party's last `read_file`. A write over a
//! file that changed since then is refused as *stale* with a short diff:
//! optimistic concurrency control, independent of the locks.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

/// Largest file content remembered per read (for the stale diff).
const MAX_READ_COPY: usize = 256 * 1024;
/// Longest stale diff handed back to the model, in bytes.
const MAX_STALE_DIFF: usize = 4 * 1024;

/// Who acts on a shared project: the host (its agents and its human) or one
/// guest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Party {
    Host,
    Guest { id: String, nick: String },
}

impl Party {
    pub fn guest(id: &str, nick: &str) -> Self {
        Party::Guest {
            id: id.to_string(),
            nick: nick.to_string(),
        }
    }

    /// Stable identity key: `host` or `guest:<id>`.
    pub fn key(&self) -> String {
        match self {
            Party::Host => "host".to_string(),
            Party::Guest { id, .. } => format!("guest:{id}"),
        }
    }

    /// Human label: `host` or the guest's nickname.
    pub fn label(&self) -> String {
        match self {
            Party::Host => "host".to_string(),
            Party::Guest { nick, .. } => nick.clone(),
        }
    }

    pub fn is_host(&self) -> bool {
        matches!(self, Party::Host)
    }

    /// Change-tracking author (`guest:<nick>`; the host's own agent has none).
    pub fn change_author(&self) -> Option<String> {
        match self {
            Party::Host => None,
            Party::Guest { nick, .. } => Some(format!("guest:{nick}")),
        }
    }

    fn same(&self, other: &Party) -> bool {
        self.key() == other.key()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LockKind {
    Manual,
    Turn,
}

/// One held lock.
#[derive(Debug, Clone, Serialize)]
pub struct FileLock {
    /// Project-relative path, forward slashes.
    pub path: String,
    pub owner: Party,
    pub kind: LockKind,
    pub reason: String,
    /// Session in which the lock was taken (turn locks die with its turn).
    #[serde(rename = "sessionID")]
    pub session_id: String,
    pub since: DateTime<Utc>,
    /// `None` for turn locks (they end with the turn).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<DateTime<Utc>>,
}

impl FileLock {
    fn expired(&self, now: DateTime<Utc>) -> bool {
        self.expires.is_some_and(|e| e <= now)
    }
}

/// A write refused because the other side holds the lock.
#[derive(Debug, Clone)]
pub struct LockConflict(pub Box<FileLock>);

impl LockConflict {
    /// The structured tool error the model receives.
    pub fn to_json(&self) -> Value {
        let lock = &self.0;
        json!({
            "locked": true,
            "path": lock.path,
            "by": lock.owner.label(),
            "kind": lock.kind,
            "reason": lock.reason,
            "since": lock.since.to_rfc3339(),
            "hint": "the file is locked by the other side of this shared session; \
                     work on something else, or call share_negotiate to ask for it",
        })
    }
}

/// Why an unlock was refused.
#[derive(Debug, Clone)]
pub enum UnlockError {
    NotLocked,
    /// A guest cannot remove the host's lock.
    HostLock(Box<FileLock>),
    /// Held by someone else (the host can `force`).
    NotOwner(Box<FileLock>),
}

/// The file changed since this party last read it.
#[derive(Debug, Clone)]
pub struct Stale {
    pub path: String,
    pub diff: String,
}

impl Stale {
    pub fn to_json(&self) -> Value {
        json!({
            "stale": true,
            "path": self.path,
            "diff": self.diff,
            "hint": "the file changed since you last read it (the other side of the shared \
                     session edited it); read_file it again and redo your change",
        })
    }
}

struct ReadMark {
    sha: String,
    content: Option<String>,
}

/// Locks + read marks of one project directory.
#[derive(Default)]
pub struct FileLockRegistry {
    locks: Mutex<HashMap<String, FileLock>>,
    reads: Mutex<HashMap<(String, String), ReadMark>>,
    waiters: Mutex<HashMap<String, Vec<oneshot::Sender<()>>>>,
}

/// The registry of one project directory (created on first use).
pub fn for_directory(directory: &str) -> Arc<FileLockRegistry> {
    static ALL: OnceLock<Mutex<HashMap<String, Arc<FileLockRegistry>>>> = OnceLock::new();
    let mut all = ALL
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    all.entry(directory_key(directory))
        .or_insert_with(|| Arc::new(FileLockRegistry::default()))
        .clone()
}

pub(crate) fn directory_key(directory: &str) -> String {
    let d = directory.replace('\\', "/");
    let d = d.trim_end_matches('/');
    if cfg!(windows) {
        d.to_lowercase()
    } else {
        d.to_string()
    }
}

/// Hex SHA-256 of a file body.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

impl FileLockRegistry {
    fn locks(&self) -> MutexGuard<'_, HashMap<String, FileLock>> {
        self.locks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Drop expired locks; returns them (their waiters are woken).
    pub fn purge_expired(&self) -> Vec<FileLock> {
        let now = Utc::now();
        let expired: Vec<FileLock> = {
            let mut locks = self.locks();
            let paths: Vec<String> = locks
                .values()
                .filter(|l| l.expired(now))
                .map(|l| l.path.clone())
                .collect();
            paths.iter().filter_map(|p| locks.remove(p)).collect()
        };
        for lock in &expired {
            self.wake(&lock.path);
        }
        expired
    }

    pub fn get(&self, rel: &str) -> Option<FileLock> {
        self.purge_expired();
        self.locks().get(rel).cloned()
    }

    /// Every live lock, sorted by path.
    pub fn list(&self) -> Vec<FileLock> {
        self.purge_expired();
        let mut all: Vec<FileLock> = self.locks().values().cloned().collect();
        all.sort_by(|a, b| a.path.cmp(&b.path));
        all
    }

    /// May `party` write `rel`? Refused when the other side holds a lock.
    pub fn check(&self, party: &Party, rel: &str) -> Result<(), LockConflict> {
        match self.get(rel) {
            Some(lock) if !lock.owner.same(party) => Err(LockConflict(Box::new(lock))),
            _ => Ok(()),
        }
    }

    /// Take (or refresh) a lock. A party holding a manual lock keeps it when
    /// a turn lock is requested over it. Returns the lock and whether it is
    /// new (an event is worth publishing).
    pub fn acquire(
        &self,
        party: &Party,
        session_id: &str,
        rel: &str,
        kind: LockKind,
        reason: &str,
        ttl: Option<Duration>,
    ) -> Result<(FileLock, bool), LockConflict> {
        self.purge_expired();
        let now = Utc::now();
        let mut locks = self.locks();
        if let Some(existing) = locks.get_mut(rel) {
            if !existing.owner.same(party) {
                return Err(LockConflict(Box::new(existing.clone())));
            }
            let changed = existing.kind != kind && kind == LockKind::Manual;
            if kind == LockKind::Manual {
                existing.kind = LockKind::Manual;
                existing.expires = ttl.map(|t| now + t);
                if !reason.is_empty() {
                    existing.reason = reason.to_string();
                }
            }
            return Ok((existing.clone(), changed));
        }
        let lock = FileLock {
            path: rel.to_string(),
            owner: party.clone(),
            kind,
            reason: reason.to_string(),
            session_id: session_id.to_string(),
            since: now,
            expires: match kind {
                LockKind::Manual => ttl.map(|t| now + t),
                LockKind::Turn => None,
            },
        };
        locks.insert(rel.to_string(), lock.clone());
        Ok((lock, true))
    }

    /// Extend `party`'s manual lock on `rel` (activity keeps it alive).
    pub fn touch(&self, party: &Party, rel: &str, ttl: Duration) {
        if let Some(lock) = self.locks().get_mut(rel)
            && lock.owner.same(party)
            && lock.kind == LockKind::Manual
        {
            lock.expires = Some(Utc::now() + ttl);
        }
    }

    /// Remove a lock. The owner always may; the host may `force` any lock; a
    /// guest never removes the host's lock.
    pub fn release(&self, party: &Party, rel: &str, force: bool) -> Result<FileLock, UnlockError> {
        self.purge_expired();
        let removed = {
            let mut locks = self.locks();
            let Some(lock) = locks.get(rel) else {
                return Err(UnlockError::NotLocked);
            };
            if !lock.owner.same(party) {
                if lock.owner.is_host() && !party.is_host() {
                    return Err(UnlockError::HostLock(Box::new(lock.clone())));
                }
                if !(force && party.is_host()) {
                    return Err(UnlockError::NotOwner(Box::new(lock.clone())));
                }
            }
            locks.remove(rel).expect("checked above")
        };
        self.wake(rel);
        Ok(removed)
    }

    /// Drop the turn locks taken in `session_id` (its turn ended).
    pub fn release_turn(&self, session_id: &str) -> Vec<FileLock> {
        self.release_where(|l| l.kind == LockKind::Turn && l.session_id == session_id)
    }

    /// Drop every lock of one party (a guest left or was revoked).
    pub fn release_party(&self, party_key: &str) -> Vec<FileLock> {
        self.release_where(|l| l.owner.key() == party_key)
    }

    /// Drop every lock (collaboration was switched off).
    pub fn release_all(&self) -> Vec<FileLock> {
        self.release_where(|_| true)
    }

    fn release_where(&self, pred: impl Fn(&FileLock) -> bool) -> Vec<FileLock> {
        let removed: Vec<FileLock> = {
            let mut locks = self.locks();
            let paths: Vec<String> = locks
                .values()
                .filter(|l| pred(l))
                .map(|l| l.path.clone())
                .collect();
            paths.iter().filter_map(|p| locks.remove(p)).collect()
        };
        for lock in &removed {
            self.wake(&lock.path);
        }
        removed
    }

    /// Hand a lock over to `to` (negotiation: "pass the lock"). The new lock
    /// is manual with `ttl`. Returns it.
    pub fn transfer(
        &self,
        rel: &str,
        to: &Party,
        session_id: &str,
        reason: &str,
        ttl: Duration,
    ) -> FileLock {
        let now = Utc::now();
        let lock = FileLock {
            path: rel.to_string(),
            owner: to.clone(),
            kind: LockKind::Manual,
            reason: reason.to_string(),
            session_id: session_id.to_string(),
            since: now,
            expires: Some(now + ttl),
        };
        self.locks().insert(rel.to_string(), lock.clone());
        lock
    }

    /// Resolves once `rel` is unlocked (immediately when it is free now).
    pub fn wait_unlocked(&self, rel: &str) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        if self.get(rel).is_none() {
            let _ = tx.send(());
            return rx;
        }
        self.waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(rel.to_string())
            .or_default()
            .push(tx);
        rx
    }

    fn wake(&self, rel: &str) {
        let waiting = self
            .waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(rel);
        for tx in waiting.into_iter().flatten() {
            let _ = tx.send(());
        }
    }

    // ---- read marks (stale detection) -----------------------------------

    /// Remember what `party` has seen of `rel` (after a read or its own write).
    pub fn record_read(&self, party: &Party, rel: &str, content: &[u8]) {
        let copy = (content.len() <= MAX_READ_COPY)
            .then(|| std::str::from_utf8(content).ok().map(str::to_string))
            .flatten();
        self.reads.lock().unwrap_or_else(|e| e.into_inner()).insert(
            (party.key(), rel.to_string()),
            ReadMark {
                sha: sha256_hex(content),
                content: copy,
            },
        );
    }

    /// Forget a read mark (the file was removed).
    pub fn forget_read(&self, party: &Party, rel: &str) {
        self.reads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(party.key(), rel.to_string()));
    }

    /// `Some` when `party` read `rel` before and the file differs now.
    /// A party that never read the file is not checked.
    pub fn check_stale(&self, party: &Party, rel: &str, current: Option<&[u8]>) -> Option<Stale> {
        let reads = self.reads.lock().unwrap_or_else(|e| e.into_inner());
        let mark = reads.get(&(party.key(), rel.to_string()))?;
        let now = current.unwrap_or_default();
        if sha256_hex(now) == mark.sha {
            return None;
        }
        let old = mark.content.clone().unwrap_or_default();
        let new = String::from_utf8_lossy(now);
        let mut diff = bebok_tools::diff::unified_diff(
            &old,
            &new,
            &format!("a/{rel} (your read)"),
            &format!("b/{rel} (now)"),
            2,
        );
        if diff.len() > MAX_STALE_DIFF {
            let mut cut = MAX_STALE_DIFF;
            while !diff.is_char_boundary(cut) {
                cut -= 1;
            }
            diff.truncate(cut);
            diff.push_str("\n... (diff truncated)");
        }
        Some(Stale {
            path: rel.to_string(),
            diff,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ala() -> Party {
        Party::guest("g1", "Ala")
    }

    #[test]
    fn other_side_is_refused_owner_is_not() {
        let r = FileLockRegistry::default();
        r.acquire(&ala(), "s1", "src/a.rs", LockKind::Manual, "refactor", None)
            .unwrap();
        assert!(r.check(&ala(), "src/a.rs").is_ok());
        let err = r.check(&Party::Host, "src/a.rs").unwrap_err();
        assert_eq!(err.to_json()["by"], "Ala");
        assert_eq!(err.to_json()["locked"], true);
        assert!(r.check(&Party::Host, "src/b.rs").is_ok());
        assert!(
            r.acquire(&Party::Host, "s1", "src/a.rs", LockKind::Turn, "", None)
                .is_err()
        );
    }

    #[test]
    fn guest_cannot_unlock_host_and_host_can_force() {
        let r = FileLockRegistry::default();
        r.acquire(&Party::Host, "s1", "a", LockKind::Manual, "", None)
            .unwrap();
        assert!(matches!(
            r.release(&ala(), "a", true),
            Err(UnlockError::HostLock(_))
        ));
        r.release(&Party::Host, "a", false).unwrap();
        r.acquire(&ala(), "s1", "b", LockKind::Manual, "", None)
            .unwrap();
        assert!(matches!(
            r.release(&Party::Host, "b", false),
            Err(UnlockError::NotOwner(_))
        ));
        assert!(r.release(&Party::Host, "b", true).is_ok());
        assert!(matches!(
            r.release(&Party::Host, "b", true),
            Err(UnlockError::NotLocked)
        ));
    }

    #[test]
    fn turn_locks_end_with_their_turn_manual_ones_stay() {
        let r = FileLockRegistry::default();
        r.acquire(&ala(), "s1", "a", LockKind::Turn, "", None)
            .unwrap();
        r.acquire(&ala(), "s1", "b", LockKind::Manual, "", None)
            .unwrap();
        // A turn write over an own manual lock keeps it manual.
        let (lock, new) = r
            .acquire(&ala(), "s1", "b", LockKind::Turn, "", None)
            .unwrap();
        assert_eq!(lock.kind, LockKind::Manual);
        assert!(!new);
        r.acquire(&Party::Host, "s2", "c", LockKind::Turn, "", None)
            .unwrap();
        let released = r.release_turn("s1");
        assert_eq!(released.len(), 1);
        assert_eq!(released[0].path, "a");
        assert_eq!(r.list().len(), 2);
        assert_eq!(r.release_party(&ala().key()).len(), 1);
        assert_eq!(r.list().len(), 1);
    }

    #[test]
    fn manual_locks_expire() {
        let r = FileLockRegistry::default();
        r.acquire(
            &ala(),
            "s1",
            "a",
            LockKind::Manual,
            "",
            Some(Duration::milliseconds(-1)),
        )
        .unwrap();
        assert!(r.get("a").is_none());
        assert!(r.check(&Party::Host, "a").is_ok());
    }

    #[tokio::test]
    async fn waiters_wake_on_release() {
        let r = FileLockRegistry::default();
        assert!(r.wait_unlocked("a").await.is_ok(), "free file resolves now");
        r.acquire(&ala(), "s1", "a", LockKind::Manual, "", None)
            .unwrap();
        let rx = r.wait_unlocked("a");
        r.release(&ala(), "a", false).unwrap();
        assert!(rx.await.is_ok());
    }

    #[test]
    fn transfer_hands_the_lock_over() {
        let r = FileLockRegistry::default();
        r.acquire(&ala(), "s1", "a", LockKind::Turn, "", None)
            .unwrap();
        r.transfer("a", &Party::Host, "s1", "handed over", Duration::minutes(5));
        assert!(r.check(&Party::Host, "a").is_ok());
        assert!(r.check(&ala(), "a").is_err());
    }

    #[test]
    fn stale_write_is_detected_with_a_diff() {
        let r = FileLockRegistry::default();
        assert!(r.check_stale(&Party::Host, "a", Some(b"x")).is_none());
        r.record_read(&Party::Host, "a", b"one\ntwo\n");
        assert!(
            r.check_stale(&Party::Host, "a", Some(b"one\ntwo\n"))
                .is_none()
        );
        let stale = r
            .check_stale(&Party::Host, "a", Some(b"one\nTWO\n"))
            .unwrap();
        assert!(stale.diff.contains("+TWO"), "{}", stale.diff);
        assert_eq!(stale.to_json()["stale"], true);
        // Own write refreshes the mark.
        r.record_read(&Party::Host, "a", b"one\nTWO\n");
        assert!(
            r.check_stale(&Party::Host, "a", Some(b"one\nTWO\n"))
                .is_none()
        );
        // Other parties keep their own marks.
        assert!(r.check_stale(&ala(), "a", Some(b"one\nTWO\n")).is_none());
    }

    #[test]
    fn directory_registry_is_shared() {
        let dir = format!("/tmp/locks-{}", uuid::Uuid::new_v4());
        let a = for_directory(&dir);
        a.acquire(&ala(), "s1", "x", LockKind::Manual, "", None)
            .unwrap();
        let b = for_directory(&format!("{dir}/"));
        assert!(b.get("x").is_some());
    }
}
