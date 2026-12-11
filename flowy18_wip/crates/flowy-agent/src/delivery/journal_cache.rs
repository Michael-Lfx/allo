//! Boundary-verified bounded LRU tail cache and per-file mutex registry for JSONL journals.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::SystemTime;

use super::{AuditEvent, Report};

const BOUNDARY_SLICE_BYTES: usize = 4096;
pub(super) const MAX_CACHE_ENTRIES: usize = 64;

#[derive(Clone)]
pub(super) struct JournalBoundaryDigest {
    pub(super) parsed_len: u64,
    pub(super) head: Vec<u8>,
    pub(super) tail: Vec<u8>,
    pub(super) modified: Option<SystemTime>,
    pub(super) has_unparseable: bool,
}

#[derive(Clone)]
pub(super) enum CachedKind {
    Reports {
        latest_by_key: HashMap<String, Report>,
    },
    Events {
        events: Vec<AuditEvent>,
    },
}

#[derive(Clone)]
pub(super) struct JsonlCacheEntry {
    pub(super) meta: JournalBoundaryDigest,
    pub(super) kind: CachedKind,
    pub(super) last_used_seq: u64,
}

pub(super) fn cache_registry()
-> &'static Mutex<HashMap<PathBuf, JsonlCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, JsonlCacheEntry>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_cache_seq() -> u64 {
    static CACHE_LRU_SEQ: AtomicU64 = AtomicU64::new(1);
    CACHE_LRU_SEQ.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn cache_get(key: &Path) -> Option<JsonlCacheEntry> {
    let mut map = cache_registry()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let cloned = if let Some(entry) = map.get_mut(key) {
        entry.last_used_seq = next_cache_seq();
        Some(entry.clone())
    } else {
        None
    };
    drop(map);
    cloned
}

pub(super) fn cache_insert(key: PathBuf, mut entry: JsonlCacheEntry) {
    let mut map = cache_registry()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if !map.contains_key(&key)
        && map.len() >= MAX_CACHE_ENTRIES
        && let Some(evict_key) = map
            .iter()
            .min_by_key(|(_, val)| val.last_used_seq)
            .map(|(k, _)| k.clone())
    {
        map.remove(&evict_key);
    }
    entry.last_used_seq = next_cache_seq();
    map.insert(key, entry);
}

pub(super) fn cache_invalidate(key: &Path) {
    cache_registry()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(key);
}

pub(super) fn normalize_cache_path(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut clean = PathBuf::new();
    for component in abs.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                clean.pop();
            }
            other => clean.push(other.as_os_str()),
        }
    }
    let mut tail = Vec::new();
    let mut probe = clean.as_path();
    loop {
        if let Ok(canon) = flowy_core::fs::canonicalize(probe) {
            let mut out = canon;
            for seg in tail.into_iter().rev() {
                out.push(seg);
            }
            return out;
        }
        match (probe.parent(), probe.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                probe = parent;
            }
            _ => return clean,
        }
    }
}

pub(super) fn store_lock(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
        OnceLock::new();
    let registry = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let key = normalize_cache_path(path);
    registry
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(key)
        .or_default()
        .clone()
}

pub(super) fn compute_boundary_slices(bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let head_len = bytes.len().min(BOUNDARY_SLICE_BYTES);
    let tail_start = bytes.len().saturating_sub(BOUNDARY_SLICE_BYTES);
    (bytes[..head_len].to_vec(), bytes[tail_start..].to_vec())
}

pub(super) fn advance_cache_meta(
    file: &std::fs::File,
    meta: &mut JournalBoundaryDigest,
    complete_slice: &[u8],
    has_trailing: bool,
) {
    meta.parsed_len =
        meta.parsed_len.saturating_add(complete_slice.len() as u64);
    if meta.head.len() < BOUNDARY_SLICE_BYTES {
        let need = BOUNDARY_SLICE_BYTES - meta.head.len();
        meta.head.extend_from_slice(
            &complete_slice[..complete_slice.len().min(need)],
        );
    }
    if complete_slice.len() >= BOUNDARY_SLICE_BYTES {
        meta.tail = complete_slice
            [complete_slice.len() - BOUNDARY_SLICE_BYTES..]
            .to_vec();
    } else {
        let mut combined = Vec::with_capacity(
            (meta.tail.len() + complete_slice.len())
                .min(BOUNDARY_SLICE_BYTES * 2),
        );
        combined.extend_from_slice(&meta.tail);
        combined.extend_from_slice(complete_slice);
        let start = combined.len().saturating_sub(BOUNDARY_SLICE_BYTES);
        meta.tail = combined[start..].to_vec();
    }
    meta.modified = if has_trailing {
        None
    } else {
        file.metadata()
            .ok()
            .filter(|m| m.len() == meta.parsed_len)
            .and_then(|m| m.modified().ok())
    };
}

pub(super) fn verify_boundary_slices(
    file: &mut std::fs::File,
    parsed_len: u64,
    expected_head: &[u8],
    expected_tail: &[u8],
) -> io::Result<bool> {
    if parsed_len == 0 {
        return Ok(expected_head.is_empty() && expected_tail.is_empty());
    }
    let head_len = usize::try_from(parsed_len.min(BOUNDARY_SLICE_BYTES as u64))
        .unwrap_or(BOUNDARY_SLICE_BYTES);
    if expected_head.len() != head_len {
        return Ok(false);
    }
    let mut head_buf = vec![0_u8; head_len];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut head_buf)?;
    if head_buf != expected_head {
        return Ok(false);
    }
    if parsed_len <= BOUNDARY_SLICE_BYTES as u64 {
        return Ok(head_buf == expected_tail);
    }
    if expected_tail.len() != BOUNDARY_SLICE_BYTES {
        return Ok(false);
    }
    let tail_start = parsed_len - BOUNDARY_SLICE_BYTES as u64;
    let mut tail_buf = vec![0_u8; BOUNDARY_SLICE_BYTES];
    file.seek(SeekFrom::Start(tail_start))?;
    file.read_exact(&mut tail_buf)?;
    Ok(tail_buf == expected_tail)
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) enum ReplayStatKind {
    CacheHit,
    TailParse,
    FullReplay,
}

#[cfg(test)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct ReplayStats {
    pub(super) cache_hits: usize,
    pub(super) tail_parses: usize,
    pub(super) full_replays: usize,
}

#[cfg(test)]
std::thread_local! {
    static TEST_REPLAY_STATS: std::cell::Cell<ReplayStats> =
        const { std::cell::Cell::new(ReplayStats { cache_hits: 0, tail_parses: 0, full_replays: 0 }) };
}

#[cfg(test)]
pub(super) fn record_replay_stat(kind: ReplayStatKind) {
    TEST_REPLAY_STATS.with(|cell| {
        let mut stats = cell.get();
        match kind {
            ReplayStatKind::CacheHit => stats.cache_hits += 1,
            ReplayStatKind::TailParse => stats.tail_parses += 1,
            ReplayStatKind::FullReplay => stats.full_replays += 1,
        }
        cell.set(stats);
    });
}

#[cfg(test)]
pub(super) fn take_replay_stats() -> ReplayStats {
    TEST_REPLAY_STATS.with(|cell| cell.replace(ReplayStats::default()))
}
