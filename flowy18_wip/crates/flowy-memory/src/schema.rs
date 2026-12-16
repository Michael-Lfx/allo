//! Exact v1/v2 DDL initializer, incremental upgrader, and strict schema verifier.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use super::error::{MemoryError, MemoryResult};
use super::types::{MEMORY_SCHEMA_VERSION, SELF_SUBJECT_ID};

/// Exact v1 DDL from `SCHEMA-AND-CONTRACTS.md` §2 (3 tables, 2 indexes, `sub-self` seed, `user_version = 1`).
pub const INIT_V1_DDL: &str = "
CREATE TABLE memory_subject (
    id TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('self','matter','contact')),
    name TEXT NOT NULL CHECK(length(trim(name)) BETWEEN 1 AND 120),
    contact_org TEXT CHECK(contact_org IS NULL OR (kind='contact' AND length(contact_org)<=120)),
    archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0,1)),
    row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    CHECK((kind='self' AND id='sub-self' AND archived=0) OR (kind<>'self' AND id<>'sub-self'))
);
CREATE TABLE memory_item (
    id TEXT PRIMARY KEY NOT NULL,
    subject_id TEXT NOT NULL REFERENCES memory_subject(id) ON DELETE RESTRICT,
    matter_id TEXT REFERENCES memory_subject(id) ON DELETE RESTRICT,
    category TEXT NOT NULL CHECK(category IN ('redline','preference','fact','note')),
    title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 160),
    body TEXT NOT NULL CHECK(length(trim(body)) BETWEEN 1 AND 4000),
    status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','muted')),
    row_rev INTEGER NOT NULL DEFAULT 1 CHECK(row_rev>=1),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX idx_memory_scope ON memory_item(matter_id,status,updated_at_ms DESC,id);
CREATE INDEX idx_memory_owner ON memory_item(subject_id,status,updated_at_ms DESC,id);
CREATE TABLE memory_history (
    item_id TEXT NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE,
    row_rev INTEGER NOT NULL CHECK(row_rev>=1),
    prev_title TEXT NOT NULL,
    prev_body TEXT NOT NULL,
    prev_category TEXT NOT NULL CHECK(prev_category IN ('redline','preference','fact','note')),
    changed_at_ms INTEGER NOT NULL,
    PRIMARY KEY(item_id,row_rev)
);
INSERT INTO memory_subject(id,kind,name,created_at_ms,updated_at_ms)
    VALUES('sub-self','self','self',0,0);
PRAGMA user_version = 1;
";

/// Incremental v1 -> v2 DDL adding `memory_source_excerpt` (PR-7).
pub const UPGRADE_V1_TO_V2_DDL: &str = "
CREATE TABLE memory_source_excerpt (
    item_id TEXT PRIMARY KEY NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE,
    excerpt TEXT NOT NULL CHECK(length(trim(excerpt)) BETWEEN 1 AND 4000)
);
";

/// Incremental v2 -> v3 DDL adding `memory_usage` (PR-6).
/// `PRAGMA user_version = 3` is executed only after `verify_v3_schema` succeeds in the same transaction.
const UPGRADE_V2_TO_V3_DDL: &str = "
CREATE TABLE memory_usage (
    item_id TEXT NOT NULL REFERENCES memory_item(id) ON DELETE CASCADE,
    turn_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    outcome TEXT NOT NULL CHECK(outcome IN ('unknown','not_sent','rejected','answered')),
    PRIMARY KEY(item_id,turn_id)
);
";

struct ExpectedColumn {
    name: &'static str,
    col_type: &'static str,
    notnull: bool,
    default_sql: Option<&'static str>,
    pk: i64,
}

pub fn initialize_or_upgrade_schema(conn: &mut Connection) -> MemoryResult<()> {
    initialize_or_upgrade_schema_inner(conn, None)
}

#[cfg(test)]
pub fn initialize_or_upgrade_schema_with_fault(
    conn: &mut Connection,
    fault_before_commit: fn(&Connection) -> MemoryResult<()>,
) -> MemoryResult<()> {
    initialize_or_upgrade_schema_inner(conn, Some(fault_before_commit))
}

fn initialize_or_upgrade_schema_inner(
    conn: &mut Connection,
    fault_before_commit: Option<fn(&Connection) -> MemoryResult<()>>,
) -> MemoryResult<()> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(MemoryError::from_sqlite)?;

    let user_version: i64 = tx
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .map_err(MemoryError::from_sqlite)?;
    let obj_count: i64 = tx
        .query_row("SELECT COUNT(*) FROM sqlite_master", [], |row| row.get(0))
        .map_err(MemoryError::from_sqlite)?;

    if user_version == 0 && obj_count == 0 {
        tx.execute_batch(INIT_V1_DDL)
            .map_err(MemoryError::from_sqlite)?;
        tx.execute_batch(UPGRADE_V1_TO_V2_DDL)
            .map_err(MemoryError::from_sqlite)?;
        tx.execute_batch(UPGRADE_V2_TO_V3_DDL)
            .map_err(MemoryError::from_sqlite)?;
        if let Some(fault) = fault_before_commit {
            fault(&tx)?;
        }
        verify_v3_schema(&tx)?;
        tx.execute_batch("PRAGMA user_version = 3;")
            .map_err(MemoryError::from_sqlite)?;
        tx.commit().map_err(MemoryError::from_sqlite)?;
        return Ok(());
    }

    if user_version == 1 {
        verify_v1_schema(&tx)?;
        tx.execute_batch(UPGRADE_V1_TO_V2_DDL)
            .map_err(MemoryError::from_sqlite)?;
        verify_v2_schema(&tx)?;
        tx.execute_batch(UPGRADE_V2_TO_V3_DDL)
            .map_err(MemoryError::from_sqlite)?;
        if let Some(fault) = fault_before_commit {
            fault(&tx)?;
        }
        verify_v3_schema(&tx)?;
        tx.execute_batch("PRAGMA user_version = 3;")
            .map_err(MemoryError::from_sqlite)?;
        tx.commit().map_err(MemoryError::from_sqlite)?;
        return Ok(());
    }

    if user_version == 2 {
        verify_v2_schema(&tx)?;
        tx.execute_batch(UPGRADE_V2_TO_V3_DDL)
            .map_err(MemoryError::from_sqlite)?;
        if let Some(fault) = fault_before_commit {
            fault(&tx)?;
        }
        verify_v3_schema(&tx)?;
        tx.execute_batch("PRAGMA user_version = 3;")
            .map_err(MemoryError::from_sqlite)?;
        tx.commit().map_err(MemoryError::from_sqlite)?;
        return Ok(());
    }

    if user_version == i64::from(MEMORY_SCHEMA_VERSION) {
        verify_v3_schema(&tx)?;
        tx.commit().map_err(MemoryError::from_sqlite)?;
        return Ok(());
    }

    if let Ok(found) = u32::try_from(user_version)
        && found != 0
    {
        return Err(MemoryError::UnsupportedSchemaVersion {
            found,
            expected: MEMORY_SCHEMA_VERSION,
        });
    }

    Err(MemoryError::InvalidSchema {
        reason: format!(
            "database changed unexpectedly before init (user_version={user_version}, objects={obj_count})"
        ),
    })
}

/// Strictly validates the v1 3-table schema, columns, defaults, FKs, indexes, CHECKs, and `sub-self` seed.
pub fn verify_v1_schema(conn: &Connection) -> MemoryResult<()> {
    let _ = verify_base_tables(
        conn,
        &["memory_subject", "memory_item", "memory_history"],
    )?;
    Ok(())
}

/// Strictly validates the v2 4-table schema (v1 base + `memory_source_excerpt`).
pub fn verify_v2_schema(conn: &Connection) -> MemoryResult<()> {
    let tables = verify_base_tables(
        conn,
        &[
            "memory_subject",
            "memory_item",
            "memory_history",
            "memory_source_excerpt",
        ],
    )?;
    verify_excerpt_table(conn, &tables)
}

/// Strictly validates the v3 5-table schema (v2 + `memory_usage`).
pub fn verify_v3_schema(conn: &Connection) -> MemoryResult<()> {
    let tables = verify_base_tables(
        conn,
        &[
            "memory_subject",
            "memory_item",
            "memory_history",
            "memory_source_excerpt",
            "memory_usage",
        ],
    )?;
    verify_excerpt_table(conn, &tables)?;
    verify_table_columns(
        conn,
        "memory_usage",
        &[
            ExpectedColumn {
                name: "item_id",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 1,
            },
            ExpectedColumn {
                name: "turn_id",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 2,
            },
            ExpectedColumn {
                name: "session_id",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "created_at_ms",
                col_type: "INTEGER",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "outcome",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
        ],
    )?;
    verify_table_fks(
        conn,
        "memory_usage",
        &[("item_id", "memory_item", "id", "CASCADE")],
    )?;
    verify_table_checks(
        "memory_usage",
        tables.get("memory_usage").map_or("", String::as_str),
        &["CHECK(outcome IN ('unknown','not_sent','rejected','answered'))"],
    )?;
    Ok(())
}

fn verify_excerpt_table(
    conn: &Connection,
    tables: &BTreeMap<String, String>,
) -> MemoryResult<()> {
    verify_table_columns(
        conn,
        "memory_source_excerpt",
        &[
            ExpectedColumn {
                name: "item_id",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 1,
            },
            ExpectedColumn {
                name: "excerpt",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
        ],
    )?;
    verify_table_fks(
        conn,
        "memory_source_excerpt",
        &[("item_id", "memory_item", "id", "CASCADE")],
    )?;
    verify_table_checks(
        "memory_source_excerpt",
        tables
            .get("memory_source_excerpt")
            .map_or("", String::as_str),
        &["CHECK(length(trim(excerpt)) BETWEEN 1 AND 4000)"],
    )?;
    Ok(())
}

fn verify_base_tables(
    conn: &Connection,
    expected_table_names: &[&str],
) -> MemoryResult<BTreeMap<String, String>> {
    let bad_obj_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type IN ('trigger', 'view')",
            [],
            |row| row.get(0),
        )
        .map_err(MemoryError::from_sqlite)?;
    if bad_obj_count != 0 {
        return Err(MemoryError::InvalidSchema {
            reason: format!(
                "unexpected triggers or views present ({bad_obj_count})"
            ),
        });
    }

    let mut table_stmt = conn
        .prepare(
            "SELECT name, sql FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        )
        .map_err(MemoryError::from_sqlite)?;
    let mut table_rows =
        table_stmt.query([]).map_err(MemoryError::from_sqlite)?;
    let mut tables: BTreeMap<String, String> = BTreeMap::new();
    while let Some(row) = table_rows.next().map_err(MemoryError::from_sqlite)? {
        let name: String = row.get(0).map_err(MemoryError::from_sqlite)?;
        let sql: Option<String> =
            row.get(1).map_err(MemoryError::from_sqlite)?;
        tables.insert(name, sql.unwrap_or_default());
    }
    drop(table_rows);
    drop(table_stmt);

    let expected_tables: BTreeSet<&str> =
        expected_table_names.iter().copied().collect();
    let actual_tables: BTreeSet<&str> =
        tables.keys().map(String::as_str).collect();
    if actual_tables != expected_tables {
        return Err(MemoryError::InvalidSchema {
            reason: format!(
                "expected exact tables {expected_tables:?}, found {actual_tables:?}"
            ),
        });
    }

    verify_table_columns(
        conn,
        "memory_subject",
        &[
            ExpectedColumn {
                name: "id",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 1,
            },
            ExpectedColumn {
                name: "kind",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "name",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "contact_org",
                col_type: "TEXT",
                notnull: false,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "archived",
                col_type: "INTEGER",
                notnull: true,
                default_sql: Some("0"),
                pk: 0,
            },
            ExpectedColumn {
                name: "row_rev",
                col_type: "INTEGER",
                notnull: true,
                default_sql: Some("1"),
                pk: 0,
            },
            ExpectedColumn {
                name: "created_at_ms",
                col_type: "INTEGER",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "updated_at_ms",
                col_type: "INTEGER",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
        ],
    )?;
    verify_table_columns(
        conn,
        "memory_item",
        &[
            ExpectedColumn {
                name: "id",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 1,
            },
            ExpectedColumn {
                name: "subject_id",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "matter_id",
                col_type: "TEXT",
                notnull: false,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "category",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "title",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "body",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "status",
                col_type: "TEXT",
                notnull: true,
                default_sql: Some("'active'"),
                pk: 0,
            },
            ExpectedColumn {
                name: "row_rev",
                col_type: "INTEGER",
                notnull: true,
                default_sql: Some("1"),
                pk: 0,
            },
            ExpectedColumn {
                name: "created_at_ms",
                col_type: "INTEGER",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "updated_at_ms",
                col_type: "INTEGER",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
        ],
    )?;
    verify_table_columns(
        conn,
        "memory_history",
        &[
            ExpectedColumn {
                name: "item_id",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 1,
            },
            ExpectedColumn {
                name: "row_rev",
                col_type: "INTEGER",
                notnull: true,
                default_sql: None,
                pk: 2,
            },
            ExpectedColumn {
                name: "prev_title",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "prev_body",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "prev_category",
                col_type: "TEXT",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
            ExpectedColumn {
                name: "changed_at_ms",
                col_type: "INTEGER",
                notnull: true,
                default_sql: None,
                pk: 0,
            },
        ],
    )?;

    verify_table_fks(conn, "memory_subject", &[])?;
    verify_table_fks(
        conn,
        "memory_item",
        &[
            ("subject_id", "memory_subject", "id", "RESTRICT"),
            ("matter_id", "memory_subject", "id", "RESTRICT"),
        ],
    )?;
    verify_table_fks(
        conn,
        "memory_history",
        &[("item_id", "memory_item", "id", "CASCADE")],
    )?;

    verify_table_checks(
        "memory_subject",
        tables.get("memory_subject").map_or("", String::as_str),
        &[
            "CHECK(kind IN ('self','matter','contact'))",
            "CHECK(length(trim(name)) BETWEEN 1 AND 120)",
            "CHECK(contact_org IS NULL OR (kind='contact' AND length(contact_org)<=120))",
            "CHECK(archived IN (0,1))",
            "CHECK(row_rev>=1)",
            "CHECK((kind='self' AND id='sub-self' AND archived=0) OR (kind<>'self' AND id<>'sub-self'))",
        ],
    )?;
    verify_table_checks(
        "memory_item",
        tables.get("memory_item").map_or("", String::as_str),
        &[
            "CHECK(category IN ('redline','preference','fact','note'))",
            "CHECK(length(trim(title)) BETWEEN 1 AND 160)",
            "CHECK(length(trim(body)) BETWEEN 1 AND 4000)",
            "CHECK(status IN ('active','muted'))",
            "CHECK(row_rev>=1)",
        ],
    )?;
    verify_table_checks(
        "memory_history",
        tables.get("memory_history").map_or("", String::as_str),
        &[
            "CHECK(row_rev>=1)",
            "CHECK(prev_category IN ('redline','preference','fact','note'))",
        ],
    )?;

    verify_memory_indexes(conn)?;
    verify_self_subject_seed(conn)?;
    Ok(tables)
}

fn verify_table_columns(
    conn: &Connection,
    table: &str,
    expected: &[ExpectedColumn],
) -> MemoryResult<()> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(MemoryError::from_sqlite)?;
    let mut rows = stmt.query([]).map_err(MemoryError::from_sqlite)?;
    let mut actual = Vec::new();
    while let Some(row) = rows.next().map_err(MemoryError::from_sqlite)? {
        let name: String = row.get(1).map_err(MemoryError::from_sqlite)?;
        let col_type: String = row.get(2).map_err(MemoryError::from_sqlite)?;
        let notnull: i64 = row.get(3).map_err(MemoryError::from_sqlite)?;
        let dflt_value: Option<String> =
            row.get(4).map_err(MemoryError::from_sqlite)?;
        let pk: i64 = row.get(5).map_err(MemoryError::from_sqlite)?;
        actual.push((
            name,
            col_type.to_ascii_uppercase(),
            notnull != 0,
            dflt_value.map(|v| canonicalize_sql(&v)),
            pk,
        ));
    }
    if actual.len() != expected.len() {
        return Err(MemoryError::InvalidSchema {
            reason: format!(
                "table {table} expected {} columns, found {}",
                expected.len(),
                actual.len()
            ),
        });
    }
    for col in expected {
        let exp_default = col.default_sql.map(canonicalize_sql);
        let matched = actual.iter().any(|(n, t, nn, dflt, pk)| {
            n == col.name
                && t == col.col_type
                && *nn == col.notnull
                && *dflt == exp_default
                && *pk == col.pk
        });
        if !matched {
            return Err(MemoryError::InvalidSchema {
                reason: format!(
                    "table {table} missing or mismatched column '{}' ({}, notnull={}, default={:?}, pk={})",
                    col.name,
                    col.col_type,
                    col.notnull,
                    col.default_sql,
                    col.pk
                ),
            });
        }
    }
    Ok(())
}

fn verify_table_fks(
    conn: &Connection,
    table: &str,
    expected: &[(&str, &str, &str, &str)],
) -> MemoryResult<()> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA foreign_key_list({table})"))
        .map_err(MemoryError::from_sqlite)?;
    let mut rows = stmt.query([]).map_err(MemoryError::from_sqlite)?;
    let mut actual = Vec::new();
    while let Some(row) = rows.next().map_err(MemoryError::from_sqlite)? {
        let target_table: String =
            row.get(2).map_err(MemoryError::from_sqlite)?;
        let from_col: String = row.get(3).map_err(MemoryError::from_sqlite)?;
        let to_col: String = row.get(4).map_err(MemoryError::from_sqlite)?;
        let on_delete: String = row.get(6).map_err(MemoryError::from_sqlite)?;
        actual.push((
            from_col,
            target_table,
            to_col,
            on_delete.to_ascii_uppercase(),
        ));
    }
    if actual.len() != expected.len() {
        return Err(MemoryError::InvalidSchema {
            reason: format!(
                "table {table} expected {} foreign key(s), found {}",
                expected.len(),
                actual.len()
            ),
        });
    }
    for (from_c, to_t, to_c, on_del) in expected {
        let matched = actual.iter().any(|(fc, tt, tc, od)| {
            fc == from_c && tt == to_t && tc == to_c && od == on_del
        });
        if !matched {
            return Err(MemoryError::InvalidSchema {
                reason: format!(
                    "table {table} missing expected FK {from_c} -> {to_t}({to_c}) ON DELETE {on_del}"
                ),
            });
        }
    }
    Ok(())
}

fn verify_table_checks(
    table: &str,
    create_sql: &str,
    expected_checks: &[&str],
) -> MemoryResult<()> {
    let canonical = canonicalize_sql(create_sql);
    for expected in expected_checks {
        let needle = canonicalize_sql(expected);
        if !canonical.contains(&needle) {
            return Err(MemoryError::InvalidSchema {
                reason: format!(
                    "table {table} missing required CHECK constraint: {expected}"
                ),
            });
        }
    }
    Ok(())
}

fn verify_memory_indexes(conn: &Connection) -> MemoryResult<()> {
    let mut stmt = conn
        .prepare(
            "SELECT name, tbl_name FROM sqlite_master WHERE type = 'index' AND name NOT LIKE 'sqlite_autoindex_%'",
        )
        .map_err(MemoryError::from_sqlite)?;
    let mut rows = stmt.query([]).map_err(MemoryError::from_sqlite)?;
    let mut index_tables = BTreeSet::new();
    while let Some(row) = rows.next().map_err(MemoryError::from_sqlite)? {
        let name: String = row.get(0).map_err(MemoryError::from_sqlite)?;
        let tbl_name: String = row.get(1).map_err(MemoryError::from_sqlite)?;
        index_tables.insert((name, tbl_name));
    }
    drop(rows);
    drop(stmt);

    let expected_index_tables: BTreeSet<(String, String)> = [
        ("idx_memory_scope".to_owned(), "memory_item".to_owned()),
        ("idx_memory_owner".to_owned(), "memory_item".to_owned()),
    ]
    .into_iter()
    .collect();
    if index_tables != expected_index_tables {
        return Err(MemoryError::InvalidSchema {
            reason: format!(
                "expected exact indexes on memory_item {expected_index_tables:?}, found {index_tables:?}"
            ),
        });
    }

    let mut list_stmt = conn
        .prepare("PRAGMA index_list(memory_item)")
        .map_err(MemoryError::from_sqlite)?;
    let mut list_rows =
        list_stmt.query([]).map_err(MemoryError::from_sqlite)?;
    let mut listed = BTreeMap::new();
    while let Some(row) = list_rows.next().map_err(MemoryError::from_sqlite)? {
        let name: String = row.get(1).map_err(MemoryError::from_sqlite)?;
        let unique: i64 = row.get(2).map_err(MemoryError::from_sqlite)?;
        let origin: String = row.get(3).map_err(MemoryError::from_sqlite)?;
        let partial: i64 = row.get(4).map_err(MemoryError::from_sqlite)?;
        listed.insert(name, (unique, origin, partial));
    }
    drop(list_rows);
    drop(list_stmt);

    for name in ["idx_memory_scope", "idx_memory_owner"] {
        match listed.get(name) {
            Some((unique, origin, partial))
                if *unique == 0 && origin == "c" && *partial == 0 => {}
            other => {
                return Err(MemoryError::InvalidSchema {
                    reason: format!(
                        "index {name} must be non-unique, non-partial CREATE INDEX on memory_item, found {other:?}"
                    ),
                });
            }
        }
    }

    verify_index_columns(
        conn,
        "idx_memory_scope",
        &[
            ("matter_id", false),
            ("status", false),
            ("updated_at_ms", true),
            ("id", false),
        ],
    )?;
    verify_index_columns(
        conn,
        "idx_memory_owner",
        &[
            ("subject_id", false),
            ("status", false),
            ("updated_at_ms", true),
            ("id", false),
        ],
    )?;
    Ok(())
}

fn verify_index_columns(
    conn: &Connection,
    index_name: &str,
    expected: &[(&str, bool)],
) -> MemoryResult<()> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA index_xinfo({index_name})"))
        .map_err(MemoryError::from_sqlite)?;
    let mut rows = stmt.query([]).map_err(MemoryError::from_sqlite)?;
    let mut cols = Vec::new();
    while let Some(row) = rows.next().map_err(MemoryError::from_sqlite)? {
        let key_col: i64 = row.get(5).map_err(MemoryError::from_sqlite)?;
        if key_col == 0 {
            continue;
        }
        let name: Option<String> =
            row.get(2).map_err(MemoryError::from_sqlite)?;
        let desc: i64 = row.get(3).map_err(MemoryError::from_sqlite)?;
        cols.push((name.unwrap_or_default(), desc != 0));
    }
    let matches = cols.len() == expected.len()
        && cols
            .iter()
            .zip(expected.iter())
            .all(|((n, d), (en, ed))| n == en && d == ed);
    if !matches {
        return Err(MemoryError::InvalidSchema {
            reason: format!(
                "index {index_name} columns {cols:?} do not match expected {expected:?}"
            ),
        });
    }
    Ok(())
}

fn verify_self_subject_seed(conn: &Connection) -> MemoryResult<()> {
    let self_row: Option<(String, i64)> = conn
        .query_row(
            "SELECT kind, archived FROM memory_subject WHERE id = ?1",
            [SELF_SUBJECT_ID],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(MemoryError::from_sqlite)?;
    match self_row {
        Some((kind, archived)) if kind == "self" && archived == 0 => {}
        _ => {
            return Err(MemoryError::InvalidSchema {
                reason:
                    "missing valid built-in 'sub-self' row in memory_subject"
                        .to_owned(),
            });
        }
    }
    let self_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM memory_subject WHERE kind = 'self'",
            [],
            |row| row.get(0),
        )
        .map_err(MemoryError::from_sqlite)?;
    if self_count != 1 {
        return Err(MemoryError::InvalidSchema {
            reason: format!(
                "expected exactly 1 'self' subject row, found {self_count}"
            ),
        });
    }
    Ok(())
}

/// Canonicalizes SQL DDL outside single-quoted string literals, stripping `--` and `/* ... */` comments.
fn canonicalize_sql(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut in_single_quote = false;
    let mut pending_space = false;
    let mut chars = sql.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_single_quote {
            out.push(ch);
            if ch == '\'' {
                if chars.peek() == Some(&'\'') {
                    if let Some(escaped) = chars.next() {
                        out.push(escaped);
                    }
                } else {
                    in_single_quote = false;
                }
            }
            continue;
        }
        if ch == '-' && chars.peek() == Some(&'-') {
            let _ = chars.next();
            for comment_ch in chars.by_ref() {
                if comment_ch == '\n' {
                    break;
                }
            }
            pending_space = !out.is_empty();
            continue;
        }
        if ch == '/' && chars.peek() == Some(&'*') {
            let _ = chars.next();
            while let Some(comment_ch) = chars.next() {
                if comment_ch == '*' && chars.peek() == Some(&'/') {
                    let _ = chars.next();
                    break;
                }
            }
            pending_space = !out.is_empty();
            continue;
        }
        if ch == '\'' {
            if pending_space && needs_sql_separator(out.chars().last(), ch) {
                out.push(' ');
            }
            pending_space = false;
            in_single_quote = true;
            out.push(ch);
            continue;
        }
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        let lower = ch.to_ascii_lowercase();
        if pending_space && needs_sql_separator(out.chars().last(), lower) {
            out.push(' ');
        }
        pending_space = false;
        out.push(lower);
    }
    out
}

fn needs_sql_separator(prev: Option<char>, next: char) -> bool {
    let Some(prev) = prev else {
        return false;
    };
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    is_word(prev) && is_word(next)
}

#[cfg(test)]
mod tests {
    use super::canonicalize_sql;

    #[test]
    fn canonicalize_sql_strips_comments_outside_literals_and_preserves_quotes()
    {
        let raw = "CREATE TABLE t ( -- CHECK(x=1)\n a TEXT /* CHECK(y=2) */ DEFAULT 'a--b/*c*/' )";
        let canon = canonicalize_sql(raw);
        assert!(!canon.contains("check(x=1)"));
        assert!(!canon.contains("check(y=2)"));
        assert!(canon.contains("default'a--b/*c*/'"));
    }
}
