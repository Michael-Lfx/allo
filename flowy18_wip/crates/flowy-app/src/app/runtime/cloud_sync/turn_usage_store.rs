//! Per-account + per-origin atomic disk persistence for confirmed `Settled`
//! per-turn cloud credit usage (`GET /credits/usageByTurn`).
//!
//! Reuses `crate::disk` PII-free account hashing, full-chain
//! symlink / Windows reparse-point checks (`flowy_agent::is_windows_reparse_point`),
//! collision-safe corrupt-file quarantine, and `crate::disk::commit` atomic writes.
//!
//! Hard invariants:
//! - Partitioned by `(account_storage_key(user_id, email), normalized_base_url)`
//!   so rotating JWT `access_token`s never invalidate storage while switching
//!   accounts or staging/prod API origins never cross-contaminates data.
//! - Only confirmed `Settled` records with `call_count > 0` are ever persisted
//!   (never `call_count == 0`, `Provisional`, `Loading`, or `Failed`).
//! - Compact JSON (`serde_json::to_vec`) capped at [`MAX_PERSISTED_TURNS`]
//!   newest entries (evicting oldest `UUIDv7` keys first).

use flowy_core::fs;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use flowy_studio::TurnCreditsUsage;
use serde::{Deserialize, Serialize};

use crate::disk::{
    account_storage_key, fnv1a_hex16, path_is_link_or_reparse,
    unique_quarantine_path,
};

const BILLING_DIR: &str = "billing";
const SCHEMA_VERSION: u32 = 1;

const fn default_min_reader_version() -> u32 {
    SCHEMA_VERSION
}

/// Maximum confirmed settled turn usage rows retained on disk per account+origin.
const MAX_PERSISTED_TURNS: usize = 5_000;

/// Computes a deterministic, PII-free 16-hex partition key isolating both
/// signed-in account identity and normalized `FlowyClaw` API base URL.
#[must_use]
pub(super) fn turn_usage_partition_key(
    user_id: Option<i64>,
    email: &str,
    api_base_url: &str,
) -> String {
    let account = account_storage_key(user_id, email);
    let normalized_base = api_base_url
        .trim()
        .trim_end_matches('/')
        .to_ascii_lowercase();
    fnv1a_hex16(&format!("{account}|{normalized_base}"))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedTurnUsageFile {
    version: u32,
    #[serde(default = "default_min_reader_version")]
    min_reader_version: u32,
    partition_key: String,
    #[serde(default)]
    turns: BTreeMap<String, TurnCreditsUsage>,
}

#[derive(Serialize)]
struct PersistedTurnUsageFileRef<'a> {
    version: u32,
    min_reader_version: u32,
    partition_key: &'a str,
    turns: &'a BTreeMap<String, TurnCreditsUsage>,
}

/// In-memory mirror of one account+origin partition's persisted settled turns.
#[derive(Clone, Debug)]
pub(super) struct LoadedTurnUsage {
    pub(super) partition_key: String,
    pub(super) turns: BTreeMap<String, TurnCreditsUsage>,
    pub(super) persist_blocked: bool,
}

impl LoadedTurnUsage {
    fn empty(partition_key: &str, persist_blocked: bool) -> Self {
        Self {
            partition_key: partition_key.to_owned(),
            turns: BTreeMap::new(),
            persist_blocked,
        }
    }

    /// Inserts a confirmed settled turn record if it passes the `call_count > 0`
    /// invariant and would survive cap pruning. Returns `true` ONLY when the
    /// persisted map actually changed (preventing self-eviction write thrash).
    pub(super) fn record_settled(&mut self, usage: TurnCreditsUsage) -> bool {
        let turn_id = usage.turn_id.trim();
        if turn_id.is_empty() || usage.call_count == 0 {
            return false;
        }
        let key = turn_id.to_owned();
        if self.turns.get(&key) == Some(&usage) {
            return false;
        }
        if self.turns.len() >= MAX_PERSISTED_TURNS
            && !self.turns.contains_key(&key)
            && self
                .turns
                .keys()
                .next()
                .is_some_and(|oldest| key.as_str() <= oldest.as_str())
        {
            return false;
        }
        self.turns.insert(key, usage);
        prune_to_cap(&mut self.turns, MAX_PERSISTED_TURNS);
        true
    }
}

/// Atomic per-account + per-origin persistence for settled per-turn credits.
///
/// Shares a per-store [`Mutex<u64>`] write gate across cloned background writer
/// handles so coalesced off-thread saves and synchronous shutdown/sign-out
/// flushes serialize strictly and stale lower-sequence snapshots can never
/// overwrite newer durable state.
#[derive(Clone, Debug, Default)]
pub(super) struct TurnUsageStore {
    root: PathBuf,
    save_gate: Arc<Mutex<u64>>,
}

impl TurnUsageStore {
    #[must_use]
    pub(super) fn new(data_root: PathBuf) -> Self {
        Self {
            root: data_root,
            save_gate: Arc::new(Mutex::new(0)),
        }
    }

    #[must_use]
    fn path_for_partition(&self, partition_key: &str) -> PathBuf {
        let safe_key: String = partition_key
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
            .take(32)
            .collect();
        let key = if safe_key.is_empty() {
            "local".to_owned()
        } else {
            safe_key
        };
        self.root
            .join(BILLING_DIR)
            .join(format!("turn-usage-{key}.json"))
    }

    /// Loads persisted settled turns for `partition_key`.
    ///
    /// Fails closed (`persist_blocked = true`) on symlink/reparse paths,
    /// non-`NotFound` IO errors, unreadable/newer incompatible schemas, or
    /// failed quarantine renames so intact disk data is never overwritten.
    #[must_use]
    pub(super) fn load(
        &self,
        partition_key: &str,
        now_ms: u64,
    ) -> LoadedTurnUsage {
        // Serialize against any in-flight background writer so rapid re-login
        // to the same partition never reads a half-replaced snapshot.
        let _gate = self
            .save_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = self.path_for_partition(partition_key);
        if self.path_chain_is_unsafe(&path) {
            tracing::warn!(
                target: "flowy.billing",
                path = %path.display(),
                "refusing symlink or reparse point for turn usage store"
            );
            return LoadedTurnUsage::empty(partition_key, true);
        }

        match fs::read(&path) {
            Ok(bytes) => {
                match serde_json::from_slice::<PersistedTurnUsageFile>(&bytes) {
                    Ok(mut file)
                        if file.partition_key == partition_key
                            && file.version >= SCHEMA_VERSION
                            && file.min_reader_version <= SCHEMA_VERSION =>
                    {
                        sanitize_turns(&mut file.turns);
                        LoadedTurnUsage {
                            partition_key: partition_key.to_owned(),
                            turns: file.turns,
                            // Preserve forward-compatible newer schema files
                            // without downgrading or stripping future fields.
                            persist_blocked: file.version > SCHEMA_VERSION,
                        }
                    }
                    Ok(file)
                        if file.partition_key == partition_key
                            && file.min_reader_version > SCHEMA_VERSION =>
                    {
                        tracing::warn!(
                            target: "flowy.billing",
                            path = %path.display(),
                            version = file.version,
                            min_reader_version = file.min_reader_version,
                            "turn usage store requires newer app version; running read-only"
                        );
                        LoadedTurnUsage::empty(partition_key, true)
                    }
                    Ok(file) => {
                        tracing::warn!(
                            target: "flowy.billing",
                            path = %path.display(),
                            version = file.version,
                            "quarantining incompatible turn usage store file"
                        );
                        let quarantined =
                            self.quarantine_corrupt(&path, now_ms);
                        LoadedTurnUsage::empty(partition_key, !quarantined)
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "flowy.billing",
                            %error,
                            path = %path.display(),
                            "quarantining corrupt turn usage store file"
                        );
                        let quarantined =
                            self.quarantine_corrupt(&path, now_ms);
                        LoadedTurnUsage::empty(partition_key, !quarantined)
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                LoadedTurnUsage::empty(partition_key, false)
            }
            Err(error) => {
                tracing::warn!(
                    target: "flowy.billing",
                    %error,
                    path = %path.display(),
                    "turn usage store unreadable; running read-only in memory"
                );
                LoadedTurnUsage::empty(partition_key, true)
            }
        }
    }

    /// Atomically persists `state` as compact JSON when persistence is allowed.
    #[cfg(test)]
    pub(super) fn save(&self, state: &mut LoadedTurnUsage) -> io::Result<()> {
        let mut last_seq = self
            .save_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let res = self.save_unlocked(state);
        if res.is_ok() {
            *last_seq = last_seq.saturating_add(1);
        }
        drop(last_seq);
        res
    }

    /// Serializes disk writes across background and shutdown flush callers
    /// using monotonic `seq`, skipping stale snapshots (`seq <= last_written`)
    /// so an older OS thread can never overwrite newer durable state.
    pub(super) fn save_sequenced(
        &self,
        state: &mut LoadedTurnUsage,
        seq: u64,
    ) -> io::Result<bool> {
        let mut last_seq = self
            .save_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if seq <= *last_seq {
            return Ok(false);
        }
        self.save_unlocked(state)?;
        *last_seq = seq;
        drop(last_seq);
        Ok(true)
    }

    fn save_unlocked(&self, state: &mut LoadedTurnUsage) -> io::Result<()> {
        if state.persist_blocked {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "turn usage store is read-only after unsafe or unreadable load",
            ));
        }
        let path = self.path_for_partition(&state.partition_key);
        if self.path_chain_is_unsafe(&path) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "refusing to write turn usage store through symlink/reparse point",
            ));
        }
        sanitize_turns(&mut state.turns);
        let payload = PersistedTurnUsageFileRef {
            version: SCHEMA_VERSION,
            min_reader_version: SCHEMA_VERSION,
            partition_key: &state.partition_key,
            turns: &state.turns,
        };
        let bytes = serde_json::to_vec(&payload).map_err(io::Error::other)?;
        crate::disk::commit(&path, &bytes)
    }

    fn path_chain_is_unsafe(&self, path: &Path) -> bool {
        path_is_link_or_reparse(&self.root)
            || path.parent().is_some_and(path_is_link_or_reparse)
            || path_is_link_or_reparse(path)
    }

    fn quarantine_corrupt(&self, path: &Path, now_ms: u64) -> bool {
        if self.path_chain_is_unsafe(path) {
            return false;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            return false;
        };
        let Some(quarantine) = unique_quarantine_path(path, stem, now_ms)
        else {
            return false;
        };
        if let Err(error) = fs::rename(path, &quarantine) {
            tracing::warn!(
                target: "flowy.billing",
                %error,
                from = %path.display(),
                to = %quarantine.display(),
                "could not quarantine corrupt turn usage store"
            );
            return false;
        }
        true
    }
}

fn sanitize_turns(turns: &mut BTreeMap<String, TurnCreditsUsage>) {
    turns.retain(|key, usage| {
        !key.trim().is_empty()
            && usage.turn_id.trim() == key.trim()
            && usage.call_count > 0
    });
    prune_to_cap(turns, MAX_PERSISTED_TURNS);
}

fn prune_to_cap(turns: &mut BTreeMap<String, TurnCreditsUsage>, cap: usize) {
    while turns.len() > cap {
        let _ = turns.pop_first();
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use flowy_studio::{TurnCallEntry, TurnCreditsUsage};

    use super::{
        MAX_PERSISTED_TURNS, TurnUsageStore, prune_to_cap,
        turn_usage_partition_key,
    };

    fn scratch_root(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir()
            .join(format!("flowy-turn-usage-store-{label}-{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    fn sample_usage(
        turn_id: &str,
        calls: usize,
        credits: i64,
    ) -> TurnCreditsUsage {
        TurnCreditsUsage {
            turn_id: turn_id.to_owned(),
            session_id: Some("s-1".to_owned()),
            call_count: calls,
            credits_consumed: credits,
            calls: vec![TurnCallEntry {
                chat_id: 101,
                model_name: "qwen3.8-flash".to_owned(),
                channel_model_id: 7,
                prompt_tokens: 1200,
                completion_tokens: 300,
                cache_tokens: 400,
                credit_consumed: credits,
                call_status: "SUCCESS".to_owned(),
                created_at: Some("2026-12-07T02:19:14Z".to_owned()),
            }],
        }
    }

    #[test]
    fn turn_usage_store_roundtrips_compact_json_rejects_zero_calls_and_isolates_partitions()
     {
        let root = scratch_root("roundtrip");
        let store = TurnUsageStore::new(root.clone());

        let key_prod = turn_usage_partition_key(
            Some(42),
            "Alice@Example.com",
            "https://server.flowyaipc.com/claw/",
        );
        let key_prod_no_slash = turn_usage_partition_key(
            Some(42),
            "alice@example.com",
            "https://server.flowyaipc.com/claw",
        );
        let key_staging = turn_usage_partition_key(
            Some(42),
            "alice@example.com",
            "https://test.flowyaipc.cn/claw",
        );
        let key_other_user = turn_usage_partition_key(
            Some(99),
            "bob@example.com",
            "https://server.flowyaipc.com/claw",
        );
        assert_eq!(key_prod, key_prod_no_slash);
        assert_ne!(key_prod, key_staging);
        assert_ne!(key_prod, key_other_user);
        assert!(!key_prod.contains("alice"));
        assert!(!key_prod.contains("42"));

        // Normal write -> reload reverse-asserting non-empty & zero-call rejection.
        let mut loaded = store.load(&key_prod, 1_000);
        assert!(!loaded.persist_blocked);
        assert!(loaded.turns.is_empty());

        assert!(
            !loaded.record_settled(sample_usage("t-zero", 0, 0)),
            "call_count == 0 must NEVER be persisted as Settled"
        );
        assert!(loaded.record_settled(sample_usage("t-1", 2, 30)));
        assert!(loaded.record_settled(sample_usage("t-2", 7, 180)));
        store.save(&mut loaded).expect("save settled turns");

        let raw_path = store.path_for_partition(&key_prod);
        let raw_bytes = fs::read(&raw_path).expect("read persisted file");
        assert!(
            !raw_bytes.contains(&b'\n'),
            "persisted turn usage must use compact JSON"
        );

        let reloaded = store.load(&key_prod, 2_000);
        assert!(!reloaded.persist_blocked);
        assert_eq!(reloaded.turns.len(), 2);
        assert_eq!(
            reloaded.turns.get("t-1"),
            Some(&sample_usage("t-1", 2, 30))
        );
        assert_eq!(
            reloaded.turns.get("t-2"),
            Some(&sample_usage("t-2", 7, 180))
        );
        assert!(!reloaded.turns.contains_key("t-zero"));

        // Different origin or user sees isolated empty state.
        assert!(store.load(&key_staging, 2_000).turns.is_empty());
        assert!(store.load(&key_other_user, 2_000).turns.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn turn_usage_store_quarantines_corrupt_or_mismatched_files_and_evicts_oldest()
     {
        let root = scratch_root("corrupt-and-cap");
        let store = TurnUsageStore::new(root.clone());
        let key = turn_usage_partition_key(
            Some(7),
            "dev@example.com",
            "https://server.flowyaipc.com/claw",
        );
        let path = store.path_for_partition(&key);
        fs::create_dir_all(path.parent().expect("billing dir"))
            .expect("mkdir billing");
        fs::write(&path, b"{not valid json").expect("write corrupt");

        let recovered = store.load(&key, 5_000);
        assert!(!recovered.persist_blocked);
        assert!(recovered.turns.is_empty());
        assert!(
            !flowy_core::fs::exists(&path).unwrap_or(false),
            "corrupt file must be quarantined out of place"
        );
        let quarantined_exists = fs::read_dir(path.parent().expect("dir"))
            .expect("read dir")
            .filter_map(Result::ok)
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .contains(".corrupt-5000.json")
            });
        assert!(quarantined_exists, "expected quarantined corrupt copy");

        // Mismatched partition_key inside valid JSON is also rejected and quarantined.
        fs::write(
            &path,
            br#"{"version":1,"partition_key":"other-account","turns":{}}"#,
        )
        .expect("write mismatched");
        let recovered_mismatch = store.load(&key, 6_000);
        assert!(!recovered_mismatch.persist_blocked);
        assert!(recovered_mismatch.turns.is_empty());
        assert!(!flowy_core::fs::exists(&path).unwrap_or(false));

        // Cap eviction drops oldest lexicographical keys while retaining newest.
        let mut big = std::collections::BTreeMap::new();
        for ix in 0..(MAX_PERSISTED_TURNS + 5) {
            let tid = format!("01a24e41-{ix:08}");
            big.insert(tid.clone(), sample_usage(&tid, 1, 10));
        }
        prune_to_cap(&mut big, MAX_PERSISTED_TURNS);
        assert_eq!(big.len(), MAX_PERSISTED_TURNS);
        assert!(!big.contains_key("01a24e41-00000000"));
        assert!(!big.contains_key("01a24e41-00000004"));
        assert!(big.contains_key("01a24e41-00000005"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn turn_usage_store_fails_closed_on_directory_or_symlink_target() {
        let root = scratch_root("fail-closed");
        let store = TurnUsageStore::new(root.clone());
        let key = turn_usage_partition_key(
            Some(8),
            "sec@example.com",
            "https://server.flowyaipc.com/claw",
        );
        let path = store.path_for_partition(&key);
        // Place a directory where the JSON file should live -> non-NotFound read error -> fail closed!
        fs::create_dir_all(&path).expect("create dir at file path");

        let mut loaded = store.load(&key, 7_000);
        assert!(
            loaded.persist_blocked,
            "unreadable store path must fail closed"
        );
        assert!(loaded.turns.is_empty());
        loaded.record_settled(sample_usage("t-1", 1, 10));
        assert!(
            store.save(&mut loaded).is_err(),
            "persist_blocked store must refuse writes"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn turn_usage_store_refuses_billing_dir_symlink_or_windows_junction() {
        let root = scratch_root("reparse-parent");
        let outside = scratch_root("reparse-outside");
        let billing_link = root.join("billing");

        #[cfg(windows)]
        let linked = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &billing_link.to_string_lossy(),
                &outside.to_string_lossy(),
            ])
            .output()
            .is_ok_and(|out| out.status.success());

        #[cfg(unix)]
        let linked =
            std::os::unix::fs::symlink(&outside, &billing_link).is_ok();

        assert!(linked, "expected test junction/symlink creation to succeed");

        let store = TurnUsageStore::new(root.clone());
        let key = turn_usage_partition_key(
            Some(9),
            "link@example.com",
            "https://server.flowyaipc.com/claw",
        );
        let mut loaded = store.load(&key, 8_000);
        assert!(
            loaded.persist_blocked,
            "symlink/junction parent must fail closed on load"
        );
        // Even if someone flips persist_blocked manually, save must still refuse.
        loaded.persist_blocked = false;
        loaded.record_settled(sample_usage("t-link", 1, 10));
        assert!(
            store.save(&mut loaded).is_err(),
            "symlink/junction parent must fail closed on save"
        );
        assert!(
            !flowy_core::fs::exists(
                outside.join(format!("turn-usage-{key}.json"))
            )
            .unwrap_or(false),
            "refused save must never write through junction/symlink into outside dir"
        );

        #[cfg(windows)]
        let _ = fs::remove_dir(&billing_link);
        #[cfg(unix)]
        let _ = fs::remove_file(&billing_link);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn turn_usage_store_prevents_full_cap_self_eviction_and_handles_future_schemas_safely()
     {
        let root = scratch_root("cap-and-schema");
        let store = TurnUsageStore::new(root.clone());
        let key = turn_usage_partition_key(
            Some(10),
            "cap@example.com",
            "https://server.flowyaipc.com/claw",
        );

        // 1. At full cap, inserting an older turn_id below `oldest` must NOT thrash or claim dirty.
        let mut loaded = store.load(&key, 9_000);
        for ix in 1..=MAX_PERSISTED_TURNS {
            let tid = format!("01a24e41-{ix:08}");
            assert!(loaded.record_settled(sample_usage(&tid, 1, 10)));
        }
        assert_eq!(loaded.turns.len(), MAX_PERSISTED_TURNS);
        assert!(
            !loaded.record_settled(sample_usage("01a24e41-00000000", 1, 10)),
            "older key below full-cap floor must return false without self-evicting"
        );
        assert!(
            loaded.record_settled(sample_usage("01a24e41-99999999", 2, 20)),
            "newer key above floor must insert and evict oldest"
        );
        assert_eq!(loaded.turns.len(), MAX_PERSISTED_TURNS);
        assert!(!loaded.turns.contains_key("01a24e41-00000001"));
        assert!(loaded.turns.contains_key("01a24e41-99999999"));

        // 2. Forward-compatible newer schema (version=2, min_reader_version=1): loads turns read-only.
        let path = store.path_for_partition(&key);
        fs::create_dir_all(path.parent().expect("billing dir")).expect("mkdir");
        let fwd_json = serde_json::json!({
            "version": 2,
            "min_reader_version": 1,
            "partition_key": key,
            "future_envelope_field": true,
            "turns": {
                "t-fwd": {
                    "turn_id": "t-fwd",
                    "call_count": 3,
                    "credits_consumed": 50,
                    "future_turn_field": "ignored",
                    "calls": []
                }
            }
        });
        fs::write(&path, serde_json::to_vec(&fwd_json).unwrap())
            .expect("write fwd");
        let fwd_loaded = store.load(&key, 9_100);
        assert!(
            fwd_loaded.persist_blocked,
            "newer compatible version must stay read-only"
        );
        assert_eq!(
            fwd_loaded.turns.get("t-fwd").map(|u| u.credits_consumed),
            Some(50)
        );
        assert!(
            flowy_core::fs::exists(&path).unwrap_or(false),
            "compatible newer file must not be quarantined"
        );

        // 3. Incompatible future schema (version=3, min_reader_version=2): read-only, NEVER quarantined!
        let incompat_json = serde_json::json!({
            "version": 3,
            "min_reader_version": 2,
            "partition_key": key,
            "turns": {}
        });
        fs::write(&path, serde_json::to_vec(&incompat_json).unwrap())
            .expect("write incompat");
        let incompat_loaded = store.load(&key, 9_200);
        assert!(
            incompat_loaded.persist_blocked,
            "incompatible future schema must stay read-only"
        );
        assert!(incompat_loaded.turns.is_empty());
        assert!(
            flowy_core::fs::exists(&path).unwrap_or(false),
            "incompatible future schema file must NEVER be destroyed or quarantined"
        );

        // 4. Sequenced save fence: a stale lower sequence must skip cleanly and
        //    never overwrite a newer durable snapshot on disk.
        let fresh_store = TurnUsageStore::new(scratch_root("seq-fence"));
        let mut snap_v1 = fresh_store.load(&key, 9_300);
        snap_v1.record_settled(sample_usage("t-1", 1, 10));
        let mut snap_v2 = snap_v1.clone();
        snap_v2.record_settled(sample_usage("t-2", 2, 30));
        assert!(
            fresh_store
                .save_sequenced(&mut snap_v2, 2)
                .expect("newer seq=2 writes")
        );
        assert!(
            !fresh_store
                .save_sequenced(&mut snap_v1, 1)
                .expect("stale seq=1 skips without error")
        );
        let reloaded = fresh_store.load(&key, 9_400);
        assert!(
            reloaded.turns.contains_key("t-2"),
            "stale seq=1 background write must never clobber seq=2 durable state"
        );
        let _ = fs::remove_dir_all(&fresh_store.root);

        let _ = fs::remove_dir_all(&root);
    }
}
