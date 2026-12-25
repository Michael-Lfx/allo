//! Versioned append-only `SQLite` schema migrations with fail-closed reader checks.

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::store_error::{StoreError, StoreResult};

/// Latest schema version created by this binary.
pub const CURRENT_SCHEMA_VERSION: u32 = 9;

/// Highest `min_reader_version` supported by this binary.
pub const READER_SCHEMA_VERSION: u32 = 9;

/// Minimum reader version stamped into newly initialized databases.
pub const INITIAL_MIN_READER_VERSION: u32 = 9;

/// Protocol 5 proves the writer held the shared lock across a prepared mutation.
/// Schema-only upgrades must preserve recovery of these existing WAL entries.
pub(crate) const WAL_WRITER_PROTOCOL: u32 = 5;

/// Default total CAS quota budget (1 GiB) seeded when initializing `quota_ledger`.
pub const DEFAULT_TOTAL_QUOTA_BYTES: u64 = 1024 * 1024 * 1024;

const V1_INITIAL_SQL: &str = include_str!("v1_initial.sql");
const V2_VERIFY_REPORT_TARGET_PATH_SQL: &str =
    "ALTER TABLE verify_reports ADD COLUMN target_path TEXT;";
const V3_CAS_ROOTS_AND_INDEXES_SQL: &str =
    include_str!("v3_cas_roots_and_indexes.sql");
const V4_WAL_ROLLBACK_PINS_SQL: &str = include_str!("v4_wal_rollback_pins.sql");
const V5_WRITER_PROTOCOL_COLUMN_SQL: &str = "ALTER TABLE wal_rollback_pins ADD COLUMN writer_protocol INTEGER NOT NULL DEFAULT 4 CHECK (writer_protocol >= 4);";
const V5_WAL_WRITER_PROTOCOL_COLUMN_SQL: &str = "ALTER TABLE mutation_wal ADD COLUMN writer_protocol INTEGER NOT NULL DEFAULT 4 CHECK (writer_protocol >= 4);";
const V5_WRITER_PROTOCOL_SQL: &str = include_str!("v5_writer_protocol.sql");
const V6_ROUTER_TASKS_SQL: &str = include_str!("v6_router_tasks.sql");
const V7_TASK_ASSIGNMENTS_SQL: &str = include_str!("v7_task_assignments.sql");
const V8_UNIFIED_INTAKE_SQL: &str = include_str!("v8_unified_intake.sql");

/// Metadata read from `schema_meta` for compatibility checks and diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchemaMetadata {
    pub current_version: u32,
    pub min_reader_version: u32,
}

impl SchemaMetadata {
    const fn is_ready(self) -> StoreResult<bool> {
        if self.min_reader_version > READER_SCHEMA_VERSION {
            return Err(StoreError::SchemaMismatch {
                db_min_reader_version: self.min_reader_version,
                reader_version: READER_SCHEMA_VERSION,
            });
        }
        Ok(self.current_version > CURRENT_SCHEMA_VERSION
            || (self.current_version == CURRENT_SCHEMA_VERSION
                && self.min_reader_version >= INITIAL_MIN_READER_VERSION))
    }
}

/// Applies all pending append-only migrations and verifies `min_reader_version`.
pub(crate) fn apply_migrations(
    conn: &mut Connection,
    rollback_reserve_bytes: u64,
    now_ms: i64,
) -> StoreResult<SchemaMetadata> {
    // Persistent triggers check the schema capability of each connection,
    // including handles opened before another process upgraded the database.
    conn.create_scalar_function(
        "flowy_store_writer_version",
        0,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_INNOCUOUS,
        |_| Ok(i64::from(CURRENT_SCHEMA_VERSION)),
    )
    .map_err(StoreError::from_sqlite)?;
    if let Some(meta) = read_existing_schema_meta(conn)?
        && meta.is_ready()?
    {
        return Ok(meta);
    }

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(StoreError::from_sqlite)?;

    if let Some(meta) = read_existing_schema_meta(&tx)?
        && meta.is_ready()?
    {
        tx.commit().map_err(StoreError::from_sqlite)?;
        return Ok(meta);
    }

    tx.execute_batch(V1_INITIAL_SQL)
        .map_err(StoreError::from_sqlite)?;

    let v1_applied: Option<i64> = tx
        .query_row(
            "SELECT version FROM schema_migrations WHERE version = 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(StoreError::from_sqlite)?;

    if v1_applied.is_none() {
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_ms) VALUES (?1, ?2, ?3)",
            params![1_i64, "v1_initial", now_ms],
        )
        .map_err(StoreError::from_sqlite)?;
    }

    if !table_has_column(&tx, "verify_reports", "target_path")? {
        tx.execute_batch(V2_VERIFY_REPORT_TARGET_PATH_SQL)
            .map_err(StoreError::from_sqlite)?;
    }

    let v2_applied: Option<i64> = tx
        .query_row(
            "SELECT version FROM schema_migrations WHERE version = 2",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(StoreError::from_sqlite)?;

    if v2_applied.is_none() {
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_ms) VALUES (?1, ?2, ?3)",
            params![2_i64, "v2_verify_report_target_path", now_ms],
        )
        .map_err(StoreError::from_sqlite)?;
    }

    let v3_applied: Option<i64> = tx
        .query_row(
            "SELECT version FROM schema_migrations WHERE version = 3",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(StoreError::from_sqlite)?;

    if v3_applied.is_none() {
        tx.execute_batch(V3_CAS_ROOTS_AND_INDEXES_SQL)
            .map_err(StoreError::from_sqlite)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_ms) VALUES (?1, ?2, ?3)",
            params![3_i64, "v3_cas_roots_and_indexes", now_ms],
        )
        .map_err(StoreError::from_sqlite)?;
    }

    let v4_applied: Option<i64> = tx
        .query_row(
            "SELECT version FROM schema_migrations WHERE version = 4",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(StoreError::from_sqlite)?;

    // Also install the guards on pre-release v4 databases stamped with reader 1.
    tx.execute_batch(V4_WAL_ROLLBACK_PINS_SQL)
        .map_err(StoreError::from_sqlite)?;
    if v4_applied.is_none() {
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_ms) VALUES (?1, ?2, ?3)",
            params![4_i64, "v4_wal_rollback_pins", now_ms],
        )
        .map_err(StoreError::from_sqlite)?;
    }

    if !table_has_column(&tx, "wal_rollback_pins", "writer_protocol")? {
        tx.execute_batch(V5_WRITER_PROTOCOL_COLUMN_SQL)
            .map_err(StoreError::from_sqlite)?;
    }
    if !table_has_column(&tx, "mutation_wal", "writer_protocol")? {
        tx.execute_batch(V5_WAL_WRITER_PROTOCOL_COLUMN_SQL)
            .map_err(StoreError::from_sqlite)?;
    }

    let v5_applied: Option<i64> = tx
        .query_row(
            "SELECT version FROM schema_migrations WHERE version = 5",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(StoreError::from_sqlite)?;

    tx.execute_batch(V5_WRITER_PROTOCOL_SQL)
        .map_err(StoreError::from_sqlite)?;
    if v5_applied.is_none() {
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_ms) VALUES (?1, ?2, ?3)",
            params![5_i64, "v5_writer_protocol", now_ms],
        )
        .map_err(StoreError::from_sqlite)?;
    }

    let v6_applied: Option<i64> = tx
        .query_row(
            "SELECT version FROM schema_migrations WHERE version = 6",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(StoreError::from_sqlite)?;

    if v6_applied.is_none() {
        tx.execute_batch(V6_ROUTER_TASKS_SQL)
            .map_err(StoreError::from_sqlite)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_ms) VALUES (?1, ?2, ?3)",
            params![6_i64, "v6_router_tasks", now_ms],
        )
        .map_err(StoreError::from_sqlite)?;
    }

    let v7_applied: Option<i64> = tx
        .query_row(
            "SELECT version FROM schema_migrations WHERE version = 7",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(StoreError::from_sqlite)?;

    if v7_applied.is_none() {
        tx.execute_batch(V7_TASK_ASSIGNMENTS_SQL)
            .map_err(StoreError::from_sqlite)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_ms) VALUES (?1, ?2, ?3)",
            params![7_i64, "v7_task_assignments", now_ms],
        )
        .map_err(StoreError::from_sqlite)?;
    }

    let v8_applied: Option<i64> = tx
        .query_row(
            "SELECT version FROM schema_migrations WHERE version = 8",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(StoreError::from_sqlite)?;

    if v8_applied.is_none() {
        tx.execute_batch(V8_UNIFIED_INTAKE_SQL)
            .map_err(StoreError::from_sqlite)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_ms) VALUES (?1, ?2, ?3)",
            params![8_i64, "v8_unified_intake", now_ms],
        )
        .map_err(StoreError::from_sqlite)?;
    }

    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=9)",
        [],
        |row| row.get::<_, bool>(0),
    )? {
        tx.execute_batch(include_str!("v9_receipt_snapshots.sql"))?;
        tx.execute("INSERT INTO schema_migrations(version,name,applied_at_ms) VALUES(9,'v9_receipt_snapshots',?1)",[now_ms])?;
    }

    tx.execute(
        "INSERT OR IGNORE INTO schema_meta (id, current_version, min_reader_version, updated_at_ms)
         VALUES (1, ?1, ?2, ?3)",
        params![
            i64::from(CURRENT_SCHEMA_VERSION),
            i64::from(INITIAL_MIN_READER_VERSION),
            now_ms
        ],
    )
    .map_err(StoreError::from_sqlite)?;

    tx.execute(
        "UPDATE schema_meta
         SET current_version = MAX(current_version, ?1),
             min_reader_version = MAX(min_reader_version, ?2), updated_at_ms = ?3
         WHERE id = 1",
        params![i64::from(CURRENT_SCHEMA_VERSION), i64::from(INITIAL_MIN_READER_VERSION), now_ms],
    )
    .map_err(StoreError::from_sqlite)?;

    let total_limit = DEFAULT_TOTAL_QUOTA_BYTES.max(rollback_reserve_bytes);
    tx.execute(
        "INSERT OR IGNORE INTO quota_ledger (
            ledger_id, total_limit_bytes, rollback_reserve_bytes,
            used_regular_bytes, used_rollback_bytes, updated_at_ms
        ) VALUES (1, ?1, ?2, 0, 0, ?3)",
        params![
            i64::try_from(total_limit).unwrap_or(i64::MAX),
            i64::try_from(rollback_reserve_bytes).unwrap_or(i64::MAX),
            now_ms
        ],
    )
    .map_err(StoreError::from_sqlite)?;

    let meta =
        read_existing_schema_meta(&tx)?.ok_or(StoreError::SchemaMismatch {
            db_min_reader_version: u32::MAX,
            reader_version: READER_SCHEMA_VERSION,
        })?;

    if meta.min_reader_version > READER_SCHEMA_VERSION {
        return Err(StoreError::SchemaMismatch {
            db_min_reader_version: meta.min_reader_version,
            reader_version: READER_SCHEMA_VERSION,
        });
    }

    tx.commit().map_err(StoreError::from_sqlite)?;
    Ok(meta)
}

fn read_existing_schema_meta(
    conn: &Connection,
) -> StoreResult<Option<SchemaMetadata>> {
    let table_exists: Option<String> = conn
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'schema_meta'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(StoreError::from_sqlite)?;

    if table_exists.is_none() {
        return Ok(None);
    }

    let raw = conn
        .query_row(
            "SELECT current_version, min_reader_version FROM schema_meta WHERE id = 1",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()
        .map_err(StoreError::from_sqlite)?;

    raw.map(|(current_raw, min_reader_raw)| {
        let min_reader_version = decode_positive_u32(min_reader_raw).ok_or(
            StoreError::SchemaMismatch {
                db_min_reader_version: u32::MAX,
                reader_version: READER_SCHEMA_VERSION,
            },
        )?;
        let current_version = decode_positive_u32(current_raw).ok_or(
            StoreError::SchemaMismatch {
                db_min_reader_version: u32::MAX,
                reader_version: READER_SCHEMA_VERSION,
            },
        )?;
        Ok(SchemaMetadata {
            current_version,
            min_reader_version,
        })
    })
    .transpose()
}

fn table_has_column(
    conn: &Connection,
    table: &str,
    column: &str,
) -> StoreResult<bool> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(StoreError::from_sqlite)?;
    let mut rows = stmt.query([]).map_err(StoreError::from_sqlite)?;
    while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
        let name: String = row.get(1).map_err(StoreError::from_sqlite)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn decode_positive_u32(raw: i64) -> Option<u32> {
    if raw < 1 {
        return None;
    }
    u32::try_from(raw).ok()
}

#[cfg(test)]
mod tests {
    use super::{
        CURRENT_SCHEMA_VERSION, READER_SCHEMA_VERSION, StoreError,
        apply_migrations, read_existing_schema_meta,
    };
    use rusqlite::{Connection, params};

    #[test]
    fn v6_reader_cannot_open_an_assignment_runtime() {
        let mut db = Connection::open_in_memory().expect("empty runtime");
        let installed =
            apply_migrations(&mut db, 0, 1).expect("install runtime schema");
        let meta = read_existing_schema_meta(&db)
            .expect("read schema metadata")
            .expect("schema row");
        assert_eq!(meta, installed);
        // A v6 reader only rejects a future schema if its reader floor rose.
        assert!(meta.min_reader_version > 6, "v6 reader could open {meta:?}");
    }

    #[test]
    fn v5_reader_cannot_open_an_upgraded_runtime() {
        let mut db = Connection::open_in_memory().expect("empty runtime");
        let installed =
            apply_migrations(&mut db, 0, 1).expect("install runtime schema");
        let meta = read_existing_schema_meta(&db)
            .expect("read schema metadata")
            .expect("schema row");
        assert_eq!(meta, installed);
        // A v5 reader accepts a future database if its reader floor still permits v5.
        assert!(meta.min_reader_version > 5, "v5 reader could open {meta:?}");
        let future = CURRENT_SCHEMA_VERSION + 1;
        db.execute(
            "UPDATE schema_meta SET current_version = ?1, min_reader_version = ?2 WHERE id = 1",
            params![future, READER_SCHEMA_VERSION],
        ).expect("compatible future schema");
        assert_eq!(
            apply_migrations(&mut db, 0, 2)
                .expect("compatible future reader")
                .current_version,
            future
        );

        db.execute(
            "UPDATE schema_meta SET min_reader_version = ?1 WHERE id = 1",
            [future],
        )
        .expect("raise future reader requirement");
        assert!(matches!(
            apply_migrations(&mut db, 0, 3),
            Err(StoreError::SchemaMismatch { db_min_reader_version, reader_version: READER_SCHEMA_VERSION }) if db_min_reader_version == future
        ));
    }
}
