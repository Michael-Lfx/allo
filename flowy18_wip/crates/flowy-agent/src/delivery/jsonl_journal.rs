//! Append-only JSONL journal reader/writer with fail-closed interior-corruption replay.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::PoisonError;

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::journal_cache::{
    CachedKind, JournalBoundaryDigest, JsonlCacheEntry, advance_cache_meta,
    cache_get, cache_insert, cache_invalidate, compute_boundary_slices,
    normalize_cache_path, store_lock, verify_boundary_slices,
};
#[cfg(test)]
use super::journal_cache::{ReplayStatKind, record_replay_stat};
use super::{AuditEvent, Report, artifact_key};

fn ensure_trailing_newline(path: &Path, cache_key: &Path) -> io::Result<()> {
    let metadata = match flowy_core::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if metadata.len() == 0 {
        return Ok(());
    }
    let mut file = flowy_core::fs::open(path)?;
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0_u8; 1];
    file.read_exact(&mut last)?;
    if last[0] == b'\n' {
        return Ok(());
    }
    drop(file);
    let mut handle = flowy_core::fs::open_with(
        path,
        std::fs::OpenOptions::new().append(true),
    )?;
    handle.write_all(b"\n")?;
    handle.flush()?;
    handle.sync_all()?;
    cache_invalidate(cache_key);
    Ok(())
}

pub(super) fn append_json<T: Serialize>(
    path: &Path,
    value: &T,
) -> io::Result<()> {
    let lock = store_lock(path);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    append_json_locked(path, value)
}

pub(super) fn append_json_locked<T: Serialize>(
    path: &Path,
    value: &T,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        flowy_core::fs::create_dir_all(parent)?;
    }
    let cache_key = normalize_cache_path(path);
    ensure_trailing_newline(path, &cache_key)?;
    let line = serde_json::to_string(value)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let res = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        let mut file = flowy_core::fs::open_with(path, &options)?;
        writeln!(file, "{line}")?;
        file.flush()?;
        file.sync_all()
    })();
    cache_invalidate(&cache_key);
    res
}

fn report_lookup_key(report: &Report) -> String {
    if report.artifact_key.is_empty() {
        artifact_key(Path::new(&report.artifact_path))
    } else {
        report.artifact_key.clone()
    }
}

fn parse_tail_slice<T: DeserializeOwned>(
    tail_bytes: &[u8],
) -> Option<(Vec<T>, usize, Option<T>)> {
    let complete_len = tail_bytes
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |idx| idx + 1);
    let complete_text = String::from_utf8_lossy(&tail_bytes[..complete_len]);
    let mut parsed = Vec::new();
    for line in complete_text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
    {
        parsed.push(serde_json::from_str::<T>(line).ok()?);
    }
    let trailing = &tail_bytes[complete_len..];
    let trailing_item = if trailing.is_empty() {
        None
    } else {
        let trimmed_text = String::from_utf8_lossy(trailing);
        let trimmed = trimmed_text.trim();
        (!trimmed.is_empty())
            .then(|| serde_json::from_str::<T>(trimmed).ok())
            .flatten()
    };
    Some((parsed, complete_len, trailing_item))
}

fn replay_reports_bytes(
    path: &Path,
    bytes: &[u8],
) -> (HashMap<String, Report>, bool) {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let mut latest_by_key = HashMap::new();
    let mut has_unparseable = false;
    for (idx, line) in lines.iter().enumerate() {
        let Ok(report) = serde_json::from_str::<Report>(line) else {
            has_unparseable = true;
            if idx + 1 < lines.len() {
                tracing::error!(
                    target: "flowy.delivery",
                    path = %path.display(),
                    line = idx + 1,
                    "interior corruption in reports.jsonl; invalidating prior reports"
                );
                latest_by_key.clear();
            }
            continue;
        };
        latest_by_key.insert(report_lookup_key(&report), report);
    }
    (latest_by_key, has_unparseable)
}

fn replay_events_bytes(bytes: &[u8]) -> (Vec<AuditEvent>, bool) {
    let text = String::from_utf8_lossy(bytes);
    let mut events = Vec::new();
    let mut has_unparseable = false;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Ok(event) = serde_json::from_str::<AuditEvent>(line) {
            events.push(event);
        } else {
            has_unparseable = true;
        }
    }
    (events, has_unparseable)
}

pub(super) fn latest_report_locked(
    path: &Path,
    key: &str,
) -> io::Result<Option<Report>> {
    let cache_key = normalize_cache_path(path);
    let mut file = match flowy_core::fs::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            cache_invalidate(&cache_key);
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let meta = file.metadata()?;
    let (file_len, file_modified) = (meta.len(), meta.modified().ok());

    if let Some(mut entry) = cache_get(&cache_key)
        && let CachedKind::Reports { latest_by_key } = &mut entry.kind
        && file_len >= entry.meta.parsed_len
        && verify_boundary_slices(
            &mut file,
            entry.meta.parsed_len,
            &entry.meta.head,
            &entry.meta.tail,
        )?
    {
        if file_len == entry.meta.parsed_len {
            if file_modified.is_some() && file_modified == entry.meta.modified {
                #[cfg(test)]
                record_replay_stat(ReplayStatKind::CacheHit);
                return Ok(latest_by_key.get(key).cloned());
            }
        } else if !entry.meta.has_unparseable {
            file.seek(SeekFrom::Start(entry.meta.parsed_len))?;
            let mut tail_bytes = Vec::new();
            file.read_to_end(&mut tail_bytes)?;
            if !tail_bytes.is_empty()
                && let Some((parsed, complete_len, trailing_rep)) =
                    parse_tail_slice::<Report>(&tail_bytes)
            {
                #[cfg(test)]
                record_replay_stat(ReplayStatKind::TailParse);
                if complete_len > 0 {
                    for report in parsed {
                        latest_by_key
                            .insert(report_lookup_key(&report), report);
                    }
                    let has_trailing = complete_len < tail_bytes.len();
                    advance_cache_meta(
                        &file,
                        &mut entry.meta,
                        &tail_bytes[..complete_len],
                        has_trailing,
                    );
                }
                let mut found = latest_by_key.get(key).cloned();
                if complete_len > 0 {
                    cache_insert(cache_key, entry);
                }
                if let Some(rep) = trailing_rep
                    && report_lookup_key(&rep) == key
                {
                    found = Some(rep);
                }
                return Ok(found);
            }
        }
    }

    #[cfg(test)]
    record_replay_stat(ReplayStatKind::FullReplay);
    cache_invalidate(&cache_key);
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let after_modified = file
        .metadata()
        .ok()
        .filter(|m| m.len() == bytes.len() as u64)
        .and_then(|m| m.modified().ok());
    let committed_len = bytes
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |idx| idx + 1);
    let trailing_fragment = &bytes[committed_len..];
    let trailing_non_empty =
        !String::from_utf8_lossy(trailing_fragment).trim().is_empty();

    let (latest_by_key, has_unparseable) =
        replay_reports_bytes(path, &bytes[..committed_len]);
    if trailing_non_empty && has_unparseable {
        let (full_map, _) = replay_reports_bytes(path, &bytes);
        return Ok(full_map.get(key).cloned());
    }
    let (head, tail) = compute_boundary_slices(&bytes[..committed_len]);
    cache_insert(
        cache_key,
        JsonlCacheEntry {
            meta: JournalBoundaryDigest {
                parsed_len: committed_len as u64,
                head,
                tail,
                modified: if trailing_non_empty || committed_len != bytes.len()
                {
                    None
                } else {
                    after_modified
                },
                has_unparseable,
            },
            kind: CachedKind::Reports {
                latest_by_key: latest_by_key.clone(),
            },
            last_used_seq: 0,
        },
    );
    let mut found = latest_by_key.get(key).cloned();
    if trailing_non_empty {
        let trimmed_text = String::from_utf8_lossy(trailing_fragment);
        if let Ok(report) = serde_json::from_str::<Report>(trimmed_text.trim())
            && report_lookup_key(&report) == key
        {
            found = Some(report);
        }
    }
    Ok(found)
}

pub(super) fn read_events_from_locked(
    path: &Path,
) -> io::Result<Vec<AuditEvent>> {
    let cache_key = normalize_cache_path(path);
    let mut file = match flowy_core::fs::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            cache_invalidate(&cache_key);
            return Ok(Vec::new());
        }
        Err(error) => return Err(error),
    };
    let meta = file.metadata()?;
    let (file_len, file_modified) = (meta.len(), meta.modified().ok());

    if let Some(mut entry) = cache_get(&cache_key)
        && let CachedKind::Events { events } = &mut entry.kind
        && file_len >= entry.meta.parsed_len
        && verify_boundary_slices(
            &mut file,
            entry.meta.parsed_len,
            &entry.meta.head,
            &entry.meta.tail,
        )?
    {
        if file_len == entry.meta.parsed_len {
            if file_modified.is_some() && file_modified == entry.meta.modified {
                #[cfg(test)]
                record_replay_stat(ReplayStatKind::CacheHit);
                return Ok(events.clone());
            }
        } else if !entry.meta.has_unparseable {
            file.seek(SeekFrom::Start(entry.meta.parsed_len))?;
            let mut tail_bytes = Vec::new();
            file.read_to_end(&mut tail_bytes)?;
            if !tail_bytes.is_empty()
                && let Some((parsed, complete_len, trailing_evt)) =
                    parse_tail_slice::<AuditEvent>(&tail_bytes)
            {
                #[cfg(test)]
                record_replay_stat(ReplayStatKind::TailParse);
                let mut out = if complete_len > 0 {
                    events.extend(parsed);
                    let cloned = events.clone();
                    let has_trailing = complete_len < tail_bytes.len();
                    advance_cache_meta(
                        &file,
                        &mut entry.meta,
                        &tail_bytes[..complete_len],
                        has_trailing,
                    );
                    cache_insert(cache_key, entry);
                    cloned
                } else {
                    events.clone()
                };
                if let Some(evt) = trailing_evt {
                    out.push(evt);
                }
                return Ok(out);
            }
        }
    }

    #[cfg(test)]
    record_replay_stat(ReplayStatKind::FullReplay);
    cache_invalidate(&cache_key);
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let after_modified = file
        .metadata()
        .ok()
        .filter(|m| m.len() == bytes.len() as u64)
        .and_then(|m| m.modified().ok());
    let committed_len = bytes
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |idx| idx + 1);
    let trailing_fragment = &bytes[committed_len..];
    let trailing_non_empty =
        !String::from_utf8_lossy(trailing_fragment).trim().is_empty();

    let (mut events, has_unparseable) =
        replay_events_bytes(&bytes[..committed_len]);
    let (head, tail) = compute_boundary_slices(&bytes[..committed_len]);
    cache_insert(
        cache_key,
        JsonlCacheEntry {
            meta: JournalBoundaryDigest {
                parsed_len: committed_len as u64,
                head,
                tail,
                modified: if trailing_non_empty || committed_len != bytes.len()
                {
                    None
                } else {
                    after_modified
                },
                has_unparseable,
            },
            kind: CachedKind::Events {
                events: events.clone(),
            },
            last_used_seq: 0,
        },
    );
    if trailing_non_empty {
        let trimmed_text = String::from_utf8_lossy(trailing_fragment);
        if let Ok(event) =
            serde_json::from_str::<AuditEvent>(trimmed_text.trim())
        {
            events.push(event);
        }
    }
    Ok(events)
}
