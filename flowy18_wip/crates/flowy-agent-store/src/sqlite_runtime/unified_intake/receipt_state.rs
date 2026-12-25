use super::RuntimeStore;
use crate::{
    BootId, ContentDigest, HostImmutableConfig, StoreError, StoreResult,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

#[derive(Debug, Clone)]
pub struct ReceiptSnapshot {
    pub id: String,
    pub assignment_id: Option<String>,
    pub root_session_id: Option<String>,
    pub dispatch_identity: Option<String>,
    pub dispatch_request_id: Option<String>,
    pub work: bool,
    pub status: String,
    pub attempt_id: Option<String>,
    pub lease_until_ms: Option<i64>,
    pub available_at_ms: i64,
    pub created_at_ms: i64,
    pub body: String,
}

#[derive(Debug)]
pub struct ReceiptChange {
    pub before: Option<String>,
    pub after: ReceiptSnapshot,
}

const FIELDS: &str = "receipt_id, assignment_id, root_session_id, dispatch_identity, dispatch_request_id, work, status, attempt_id, lease_until_ms, available_at_ms, created_at_ms, body";

fn snapshot(row: &Row<'_>) -> rusqlite::Result<ReceiptSnapshot> {
    Ok(ReceiptSnapshot {
        id: row.get(0)?,
        assignment_id: row.get(1)?,
        root_session_id: row.get(2)?,
        dispatch_identity: row.get(3)?,
        dispatch_request_id: row.get(4)?,
        work: row.get(5)?,
        status: row.get(6)?,
        attempt_id: row.get(7)?,
        lease_until_ms: row.get(8)?,
        available_at_ms: row.get(9)?,
        created_at_ms: row.get(10)?,
        body: row.get(11)?,
    })
}

fn snapshot_with_seq(
    row: &Row<'_>,
) -> rusqlite::Result<(i64, ReceiptSnapshot)> {
    Ok((
        row.get(0)?,
        ReceiptSnapshot {
            id: row.get(1)?,
            assignment_id: row.get(2)?,
            root_session_id: row.get(3)?,
            dispatch_identity: row.get(4)?,
            dispatch_request_id: row.get(5)?,
            work: row.get(6)?,
            status: row.get(7)?,
            attempt_id: row.get(8)?,
            lease_until_ms: row.get(9)?,
            available_at_ms: row.get(10)?,
            created_at_ms: row.get(11)?,
            body: row.get(12)?,
        },
    ))
}

fn finish_seq_dedup(
    mut rows: Vec<(i64, ReceiptSnapshot)>,
) -> Vec<ReceiptSnapshot> {
    rows.sort_by_key(|(seq, _)| *seq);
    rows.dedup_by_key(|(seq, _)| *seq);
    rows.into_iter().map(|(_, item)| item).collect()
}

#[derive(Default)]
struct SharedStoreEntry {
    gate: Arc<crate::sqlite_runtime::SharedCloseGate>,
    weak: Mutex<Weak<RuntimeStore>>,
}

type SharedStore = Arc<SharedStoreEntry>;

impl RuntimeStore {
    /// Share one connection per root without extending the execution host's lifetime.
    ///
    /// Serializes open/probe against the last-handle `Drop` (`sqlite3_close`
    /// WAL/SHM teardown) so concurrent short-lived receipt readers/writers
    /// never collide with WAL header validation or Windows file deletion.
    pub fn shared_receipt_store(
        root: &Path,
        create: bool,
    ) -> StoreResult<Option<Arc<Self>>> {
        static STORES: OnceLock<Mutex<HashMap<PathBuf, SharedStore>>> =
            OnceLock::new();
        let path = root.join("runtime.sqlite");
        let cache_key = crate::local_file_io::normalize_lexical_abs_path(
            &path.to_string_lossy(),
        )
        .map_or_else(|| path.clone(), PathBuf::from);
        let entry = {
            let mut stores = STORES
                .get_or_init(Mutex::default)
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if stores.len() > 128 {
                stores.retain(|_, s| {
                    Arc::strong_count(s) > 1
                        || Arc::strong_count(&s.gate) > 1
                        || match s.weak.try_lock() {
                            Ok(weak) => weak.strong_count() > 0,
                            Err(_) => true,
                        }
                });
            }
            Arc::clone(stores.entry(cache_key).or_default())
        };
        let close_guard = entry.gate.lock_owned();
        let existing = entry
            .weak
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .upgrade();
        if let Some(store) = existing {
            drop(close_guard);
            return Ok(Some(store));
        }
        let boot = BootId::generate();
        let cfg = HostImmutableConfig::default();
        let mut store = if create {
            Self::open(&path, boot, cfg)?
        } else if let Some(store) = Self::open_existing(&path, boot, cfg)? {
            store
        } else {
            drop(close_guard);
            return Ok(None);
        };
        store.shared_close_slot = Some(Arc::clone(&entry.gate));
        let store = Arc::new(store);
        *entry
            .weak
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Arc::downgrade(&store);
        drop(close_guard);
        Ok(Some(store))
    }

    pub fn receipt_snapshot(
        &self,
        id: &str,
    ) -> StoreResult<Option<ReceiptSnapshot>> {
        let conn = self.lock_conn()?;
        Ok(conn
            .query_row(
                &format!(
                    "SELECT {FIELDS} FROM receipt_snapshots WHERE receipt_id=?1"
                ),
                [id],
                snapshot,
            )
            .optional()?)
    }

    pub fn receipt_for_assignment(
        &self,
        id: &str,
    ) -> StoreResult<Option<ReceiptSnapshot>> {
        let conn = self.lock_conn()?;
        Ok(conn.query_row(&format!("SELECT {FIELDS} FROM receipt_snapshots WHERE assignment_id=?1"),[id],snapshot).optional()?)
    }

    pub fn receipt_for_dispatch(
        &self,
        router: &str,
        identity: Option<&str>,
        request_id: Option<&str>,
    ) -> StoreResult<Option<ReceiptSnapshot>> {
        let conn = self.lock_conn()?;
        Ok(conn.query_row(&format!("SELECT {FIELDS} FROM receipt_snapshots WHERE root_session_id=?1 AND assignment_id IS NULL AND status<>'cancelled' AND (dispatch_identity=?2 OR dispatch_request_id=?3) ORDER BY seq DESC LIMIT 1"),params![router,identity,request_id],snapshot).optional()?)
    }

    pub fn receipt_snapshots(&self) -> StoreResult<Vec<ReceiptSnapshot>> {
        self.read_snapshots("")
    }

    pub fn active_receipt_snapshots(
        &self,
    ) -> StoreResult<Vec<ReceiptSnapshot>> {
        self.read_snapshots("WHERE status NOT IN ('completed','cancelled')")
    }

    pub fn reconciliation_receipt_snapshots(
        &self,
    ) -> StoreResult<Vec<ReceiptSnapshot>> {
        self.read_snapshots(
            "WHERE seq IN (
                SELECT seq FROM receipt_snapshots
                WHERE status NOT IN ('completed','cancelled')
                UNION
                SELECT seq FROM receipt_snapshots
                WHERE assignment_id >= ''
                  AND json_extract(body,'$.acknowledged') IS NOT 1
                UNION
                SELECT r.seq FROM unified_intake u
                JOIN receipt_snapshots r ON r.receipt_id = u.receipt_id
                WHERE u.kind = 'work'
                  AND u.status IN ('prepared','queued','claimed','running','needs_verification')
            )",
        )
    }

    /// Non-cancelled work receipts in acceptance order (`ORDER BY seq`),
    /// optionally scoped to one Router `root_session_id`.
    pub fn non_cancelled_work_receipt_snapshots(
        &self,
        router_session_id: Option<&str>,
    ) -> StoreResult<Vec<ReceiptSnapshot>> {
        let conn = self.lock_conn()?;
        let rows = if let Some(router_id) = router_session_id {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {FIELDS} FROM receipt_snapshots \
                 WHERE root_session_id=?1 AND work=1 AND status<>'cancelled' \
                 ORDER BY seq"
            ))?;
            stmt.query_map([router_id], snapshot)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {FIELDS} FROM receipt_snapshots \
                 WHERE root_session_id>='' AND work=1 AND status<>'cancelled' \
                 ORDER BY seq"
            ))?;
            stmt.query_map([], snapshot)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        drop(conn);
        Ok(rows)
    }

    /// All receipts (including completed and cancelled) scoped to the given
    /// `root_session_id` values and/or explicit `receipt_id`s, deduplicated
    /// and ordered by `seq`.
    pub fn receipt_snapshots_for_roots(
        &self,
        root_session_ids: &[&str],
        receipt_ids: &[&str],
    ) -> StoreResult<Vec<ReceiptSnapshot>> {
        if root_session_ids.is_empty() && receipt_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut rows = Vec::new();
        let conn = self.lock_conn()?;
        if !root_session_ids.is_empty() {
            let mut by_root = conn.prepare_cached(&format!(
                "SELECT seq, {FIELDS} FROM receipt_snapshots \
                 WHERE root_session_id=?1 ORDER BY seq"
            ))?;
            let mut seen = HashSet::with_capacity(root_session_ids.len());
            for &root_id in root_session_ids {
                if !seen.insert(root_id) {
                    continue;
                }
                for row in by_root.query_map([root_id], snapshot_with_seq)? {
                    rows.push(row?);
                }
            }
        }
        if !receipt_ids.is_empty() {
            let mut by_id = conn.prepare_cached(&format!(
                "SELECT seq, {FIELDS} FROM receipt_snapshots \
                 WHERE receipt_id=?1"
            ))?;
            let mut seen = HashSet::with_capacity(receipt_ids.len());
            for &receipt_id in receipt_ids {
                if !seen.insert(receipt_id) {
                    continue;
                }
                if let Some(row) = by_id
                    .query_row([receipt_id], snapshot_with_seq)
                    .optional()?
                {
                    rows.push(row);
                }
            }
        }
        drop(conn);
        Ok(finish_seq_dedup(rows))
    }

    /// Receipts needed to project child Worker summaries: all active rows,
    /// plus `retry_dead`-cancelled dead rows scoped to `root_session_ids`,
    /// plus exact completed `receipt_ids` (for `confirmed_card_resume`).
    pub fn child_work_receipt_snapshots(
        &self,
        root_session_ids: &[&str],
        receipt_ids: &[&str],
    ) -> StoreResult<Vec<ReceiptSnapshot>> {
        let mut rows = Vec::new();
        let conn = self.lock_conn()?;
        {
            let mut active = conn.prepare_cached(&format!(
                "SELECT seq, {FIELDS} FROM receipt_snapshots \
                 WHERE status NOT IN ('completed','cancelled') ORDER BY seq"
            ))?;
            for row in active.query_map([], snapshot_with_seq)? {
                rows.push(row?);
            }
        }
        if !root_session_ids.is_empty() {
            let mut cancelled_dead = conn.prepare_cached(&format!(
                "SELECT seq, {FIELDS} FROM receipt_snapshots \
                 WHERE root_session_id=?1 AND status='cancelled' \
                   AND json_extract(body,'$.receipt.dead')=1 \
                 ORDER BY seq"
            ))?;
            let mut seen = HashSet::with_capacity(root_session_ids.len());
            for &root_id in root_session_ids {
                if !seen.insert(root_id) {
                    continue;
                }
                for row in
                    cancelled_dead.query_map([root_id], snapshot_with_seq)?
                {
                    rows.push(row?);
                }
            }
        }
        if !receipt_ids.is_empty() {
            let mut by_id = conn.prepare_cached(&format!(
                "SELECT seq, {FIELDS} FROM receipt_snapshots \
                 WHERE receipt_id=?1"
            ))?;
            let mut seen = HashSet::with_capacity(receipt_ids.len());
            for &receipt_id in receipt_ids {
                if !seen.insert(receipt_id) {
                    continue;
                }
                if let Some(row) = by_id
                    .query_row([receipt_id], snapshot_with_seq)
                    .optional()?
                {
                    rows.push(row);
                }
            }
        }
        drop(conn);
        Ok(finish_seq_dedup(rows))
    }
    fn read_snapshots(
        &self,
        filter: &str,
    ) -> StoreResult<Vec<ReceiptSnapshot>> {
        let conn = self.lock_conn()?;
        let rows = {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {FIELDS} FROM receipt_snapshots {filter} ORDER BY seq"
            ))?;
            stmt.query_map([], snapshot)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        drop(conn);
        Ok(rows)
    }

    /// Write the current business receipt only if the reader's snapshot still matches.
    /// A Work lease belongs to the scheduler and is never granted by this operation.
    pub fn apply_receipt_changes(
        &self,
        changes: &[ReceiptChange],
    ) -> StoreResult<()> {
        if changes.is_empty() {
            return Ok(());
        }
        self.with_short_write_tx(|tx|{
            let conn=&tx.tx;
            for change in changes {
                let r=&change.after;
                let updated=if let Some(before)=&change.before{
                    conn.execute("UPDATE receipt_snapshots SET status=?2,attempt_id=?3,lease_until_ms=?4,available_at_ms=?5,body=?6 WHERE receipt_id=?1 AND body=?7 AND work=?8",
                        params![r.id,r.status,r.attempt_id,r.lease_until_ms,r.available_at_ms,r.body,before,r.work])?
                }else{
                    conn.execute(&format!("INSERT INTO receipt_snapshots ({FIELDS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)"),
                        params![r.id,r.assignment_id,r.root_session_id,r.dispatch_identity,r.dispatch_request_id,r.work,r.status,r.attempt_id,r.lease_until_ms,r.available_at_ms,r.created_at_ms,r.body])?
                };
                if updated!=1{return Err(StoreError::RouterTaskConflict)}
                if r.work {continue}
                if change.before.is_none(){
                    let digest=ContentDigest::from_bytes(r.body.as_bytes()).to_hex();
                    conn.execute("INSERT INTO unified_intake(receipt_id,kind,root_session_id,scope_key,request_key,payload_digest,status,available_at_ms,created_at_ms,updated_at_ms)
                        VALUES(?1,'user_input',COALESCE(?2,?1),'user_input',?1,?3,?4,?5,?6,?6)",
                        params![r.id,r.root_session_id,digest,r.status,r.available_at_ms,r.created_at_ms])?;
                    conn.execute("INSERT INTO intake_payloads(receipt_id,body,payload_bytes) VALUES(?1,?2,?3)",params![r.id,r.body,r.body.len()])?;
                }else{
                    let n=conn.execute("UPDATE unified_intake SET status=?2,attempt_id=?3,lease_until_ms=?4,available_at_ms=?5,
                        attempts=attempts+CASE WHEN ?2='claimed' AND attempt_id IS NOT ?3 THEN 1 ELSE 0 END,
                        updated_at_ms=MAX(updated_at_ms,?5) WHERE receipt_id=?1 AND kind='user_input' AND status NOT IN ('cancelled','completed')",
                        params![r.id,r.status,r.attempt_id,r.lease_until_ms,r.available_at_ms])?;
                    if n!=1{return Err(StoreError::RouterTaskConflict)}
                }
            }
            super::bump_visible_revision_in_tx(conn,changes[0].after.created_at_ms)?;
            Ok(())
        })
    }
}

impl RuntimeStore {
    /// Used on a staged, offline copy. Preserve the original input independently
    /// of the latest receipt, including its attempt and settlement fields.
    pub fn relocate_receipt_bodies(
        &self,
        changes: &[(String, String, String)],
    ) -> StoreResult<()> {
        if changes.is_empty() {
            return Ok(());
        }
        self.with_short_write_tx(|tx| {
            for (id, before, after) in changes {
                if tx.tx.execute(
                    "UPDATE receipt_snapshots SET body=?3 WHERE receipt_id=?1 AND body=?2",
                    params![id, before, after],
                )? != 1
                {
                    return Err(StoreError::RouterTaskConflict);
                }
                sync_intake_after_relocate(&tx.tx, id, before, after)?;
            }
            Ok(())
        })
    }
}

const RELOCATABLE_RECEIPT_FIELDS: [&str; 3] =
    ["draft_target", "submission", "expected_write_paths"];

struct RelocateIntakeRow {
    work: bool,
    assignment_id: Option<String>,
    intake_kind: Option<String>,
    intake_digest: Option<String>,
    intake_assignment_id: Option<String>,
    payload_body: Option<String>,
    assignment_phase: Option<String>,
    assignment_work_id: Option<String>,
    assignment_receipt_id: Option<String>,
}

fn read_relocate_intake_row(
    conn: &Connection,
    receipt_id: &str,
) -> StoreResult<RelocateIntakeRow> {
    conn.query_row(
        "SELECT r.work, r.assignment_id, u.kind, u.payload_digest, u.assignment_id, p.body, a.phase, a.work_id, a.receipt_id
         FROM receipt_snapshots r
         LEFT JOIN unified_intake u ON u.receipt_id = r.receipt_id
         LEFT JOIN intake_payloads p ON p.receipt_id = r.receipt_id
         LEFT JOIN task_assignments a ON a.assignment_id = r.assignment_id
         WHERE r.receipt_id = ?1",
        [receipt_id],
        |row| {
            Ok(RelocateIntakeRow {
                work: row.get(0)?,
                assignment_id: row.get(1)?,
                intake_kind: row.get(2)?,
                intake_digest: row.get(3)?,
                intake_assignment_id: row.get(4)?,
                payload_body: row.get(5)?,
                assignment_phase: row.get(6)?,
                assignment_work_id: row.get(7)?,
                assignment_receipt_id: row.get(8)?,
            })
        },
    )
    .optional()?
    .ok_or(StoreError::RouterTaskConflict)
}

fn is_unbound_reserved_assignment(row: &RelocateIntakeRow) -> bool {
    row.assignment_id.is_some()
        && matches!(
            row.assignment_phase.as_deref(),
            Some("reserved" | "cancelled" | "superseded")
        )
        && row.assignment_work_id.is_some()
        && row.assignment_receipt_id.is_none()
}

fn sync_intake_after_relocate(
    conn: &Connection,
    receipt_id: &str,
    before: &str,
    after: &str,
) -> StoreResult<()> {
    let row = read_relocate_intake_row(conn, receipt_id)?;
    let before_val = parse_json_value(before)?;
    let after_val = parse_json_value(after)?;
    let before_receipt = wrapped_receipt_object(&before_val)?;
    let after_receipt = wrapped_receipt_object(&after_val)?;

    let (kind, stored_digest, payload_body) = match (
        row.intake_kind.as_deref(),
        row.intake_digest.as_deref(),
        row.payload_body.as_deref(),
    ) {
        (None, None, None)
            if row.work
                && (row.assignment_id.is_none()
                    || is_unbound_reserved_assignment(&row)) =>
        {
            return Ok(());
        }
        (Some(kind), Some(stored_digest), Some(payload_body)) => {
            (kind, stored_digest, payload_body)
        }
        _ => return Err(StoreError::RouterTaskConflict),
    };

    let expected_kind = if row.work { "work" } else { "user_input" };
    if kind != expected_kind
        || row.intake_assignment_id != row.assignment_id
        || (row.assignment_id.is_some()
            && row.assignment_receipt_id.as_deref() != Some(receipt_id))
    {
        return Err(StoreError::RouterTaskConflict);
    }

    let actual_digest =
        ContentDigest::from_bytes(payload_body.as_bytes()).to_hex();
    if actual_digest != stored_digest {
        return Err(StoreError::RouterTaskConflict);
    }

    let updated_body = if row.work {
        relocate_work_payload(before_receipt, after_receipt, payload_body)?
    } else {
        relocate_user_input_payload(
            before_receipt,
            after_receipt,
            payload_body,
        )?
    };

    let Some(new_body) = updated_body else {
        return Ok(());
    };
    let new_digest = ContentDigest::from_bytes(new_body.as_bytes()).to_hex();
    let new_bytes = i64::try_from(new_body.len()).unwrap_or(i64::MAX);

    if conn.execute(
        "UPDATE intake_payloads SET body=?2, payload_bytes=?3 WHERE receipt_id=?1 AND body=?4",
        params![receipt_id, new_body, new_bytes, payload_body],
    )? != 1
    {
        return Err(StoreError::RouterTaskConflict);
    }
    if conn.execute(
        "UPDATE unified_intake SET payload_digest=?2 WHERE receipt_id=?1 AND kind=?3 AND payload_digest=?4",
        params![receipt_id, new_digest, expected_kind, stored_digest],
    )? != 1
    {
        return Err(StoreError::RouterTaskConflict);
    }
    Ok(())
}

fn parse_json_value(raw: &str) -> StoreResult<Value> {
    serde_json::from_str(raw).map_err(|_| StoreError::RouterTaskConflict)
}

fn wrapped_receipt_object(val: &Value) -> StoreResult<&Map<String, Value>> {
    val.as_object()
        .and_then(|obj| obj.get("receipt"))
        .and_then(Value::as_object)
        .ok_or(StoreError::RouterTaskConflict)
}

fn has_relocatable_receipt_field(obj: &Map<String, Value>) -> bool {
    RELOCATABLE_RECEIPT_FIELDS
        .iter()
        .any(|field| obj.contains_key(*field))
}

fn is_unwrapped_receipt_payload(
    before_receipt: &Map<String, Value>,
    payload_obj: &Map<String, Value>,
) -> bool {
    has_relocatable_receipt_field(payload_obj)
        || (before_receipt
            .get("id")
            .is_some_and(|id| payload_obj.get("id") == Some(id))
            && payload_obj.contains_key("created_at_ms")
            && payload_obj.contains_key("text"))
}

fn relocate_user_input_payload(
    before_receipt: &Map<String, Value>,
    after_receipt: &Map<String, Value>,
    payload_body: &str,
) -> StoreResult<Option<String>> {
    let mut payload_val = parse_json_value(payload_body)?;
    let target_receipt = payload_val
        .as_object_mut()
        .and_then(|obj| obj.get_mut("receipt"))
        .and_then(Value::as_object_mut)
        .ok_or(StoreError::RouterTaskConflict)?;
    if !patch_receipt_fields(before_receipt, after_receipt, target_receipt)? {
        return Ok(None);
    }
    let updated = serde_json::to_string(&payload_val)
        .map_err(|_| StoreError::RouterTaskConflict)?;
    Ok(Some(updated))
}

fn relocate_work_payload(
    before_receipt: &Map<String, Value>,
    after_receipt: &Map<String, Value>,
    payload_body: &str,
) -> StoreResult<Option<String>> {
    let Ok(mut payload_val) = serde_json::from_str::<Value>(payload_body)
    else {
        return Ok(None);
    };
    let Some(payload_obj) = payload_val.as_object_mut() else {
        return Ok(None);
    };
    let changed = if is_unwrapped_receipt_payload(before_receipt, payload_obj) {
        patch_receipt_fields(before_receipt, after_receipt, payload_obj)?
    } else if let Some(inner) = payload_obj
        .get_mut("receipt")
        .and_then(Value::as_object_mut)
    {
        patch_receipt_fields(before_receipt, after_receipt, inner)?
    } else {
        return Ok(None);
    };
    if !changed {
        return Ok(None);
    }
    let updated = serde_json::to_string(&payload_val)
        .map_err(|_| StoreError::RouterTaskConflict)?;
    Ok(Some(updated))
}

fn patch_receipt_fields(
    before_receipt: &Map<String, Value>,
    after_receipt: &Map<String, Value>,
    target_receipt: &mut Map<String, Value>,
) -> StoreResult<bool> {
    let mut changed = false;
    for field in RELOCATABLE_RECEIPT_FIELDS {
        let before_val = before_receipt.get(field);
        let after_val = after_receipt.get(field);
        if before_val == after_val {
            continue;
        }
        if target_receipt.get(field) != before_val {
            return Err(StoreError::RouterTaskConflict);
        }
        if let Some(val) = after_val {
            target_receipt.insert(field.to_owned(), val.clone());
        } else {
            target_receipt.remove(field);
        }
        changed = true;
    }
    Ok(changed)
}

#[cfg(test)]
#[path = "receipt_state_tests.rs"]
mod tests;
