//! Process-wide cache of full document extractions, keyed by sha256 of the bytes.
//!
//! A second `read_file` on the same PDF with a different `pages` window does not
//! parse the file again. Bounded: the oldest entry is evicted first.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use sha2::{Digest, Sha256};

use super::{DocKind, DocResult, Extracted};

const MAX_ENTRIES: usize = 8;

type Key = ([u8; 32], DocKind);

#[derive(Default)]
struct Store {
    order: VecDeque<Key>,
    items: Vec<(Key, Arc<Extracted>)>,
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(Store::default()))
}

/// Return the full extraction of `bytes`, parsing only on a cache miss.
/// Synchronous and CPU-bound: call from `spawn_blocking`.
pub fn load(kind: DocKind, bytes: &[u8]) -> DocResult<Arc<Extracted>> {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    let key = (digest, kind);
    if let Some(hit) = lookup(&key) {
        return Ok(hit);
    }
    let parsed = Arc::new(super::parse(kind, bytes)?);
    insert(key, Arc::clone(&parsed));
    Ok(parsed)
}

fn lookup(key: &Key) -> Option<Arc<Extracted>> {
    let s = store().lock().ok()?;
    s.items
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| Arc::clone(v))
}

fn insert(key: Key, value: Arc<Extracted>) {
    let Ok(mut s) = store().lock() else { return };
    if s.items.iter().any(|(k, _)| *k == key) {
        return;
    }
    if s.items.len() >= MAX_ENTRIES
        && let Some(old) = s.order.pop_front()
    {
        s.items.retain(|(k, _)| *k != old);
    }
    s.order.push_back(key);
    s.items.push((key, value));
}
