//! File-backed compatibility tests for the Router task migration.

use std::path::PathBuf;
use std::sync::{Arc, Barrier};

use flowy_agent_store::{
    BootId, CURRENT_SCHEMA_VERSION, CasStore, HostImmutableConfig,
    RollbackExecutor, RuntimeStore, StoreError, TaskId, WalIntentState,
};
use flowy_core::{fs, persistence::windows_extended_path};
use rusqlite::{Connection, OpenFlags, types::Value};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> TestResult<Self> {
        let root = std::env::temp_dir()
            .join(format!("flowy-router-{}", Uuid::now_v7()));
        fs::create_dir_all(&root)?;
        Ok(Self(root))
    }

    fn open(&self) -> Result<RuntimeStore, StoreError> {
        RuntimeStore::open(
            self.0.join("runtime.sqlite"),
            BootId::new("boot-router")?,
            HostImmutableConfig::default(),
        )
    }

    fn connect(&self, flags: OpenFlags) -> rusqlite::Result<Connection> {
        let path = windows_extended_path(&self.0.join("runtime.sqlite"));
        #[expect(
            clippy::disallowed_methods,
            reason = "fixture uses a normalized Windows extended path"
        )]
        Connection::open_with_flags(path, flags)
    }

    fn reader(&self) -> rusqlite::Result<Connection> {
        self.connect(OpenFlags::SQLITE_OPEN_READ_ONLY)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn schema_state(db: &Connection) -> rusqlite::Result<(u32, u32, u32, u32)> {
    db.query_row(
        "SELECT current_version, min_reader_version,
                (SELECT count(*) FROM schema_migrations WHERE version = 6),
                (SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'router_tasks')
         FROM schema_meta WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
}

#[test]
fn fresh_store_installs_router_schema_once() -> TestResult {
    let fixture = Fixture::new()?;
    fs::write(fixture.0.join("plan.md"), "- [ ] Legacy plan\n")?;
    for _ in 0..2 {
        let store = fixture.open()?;
        let db = fixture.reader()?;
        assert_eq!(
            schema_state(&db)?,
            (CURRENT_SCHEMA_VERSION, CURRENT_SCHEMA_VERSION, 1, 1)
        );
        assert_eq!(
            store.schema_metadata().current_version,
            CURRENT_SCHEMA_VERSION
        );
        assert_eq!(assignment_schema(&db)?, (1, 1));
        assert_eq!(store.verify_runtime_pragmas()?.journal_mode, "wal");
        let count: i64 =
            db.query_row("SELECT count(*) FROM router_tasks", [], |r| {
                r.get(0)
            })?;
        assert_eq!(count, 0);
    }
    let db = fixture.reader()?;
    for (sql, index) in [
        ("SELECT task_id FROM router_tasks WHERE root_session_id='r' AND scope_key='s' AND source_key='src'","idx_router_tasks_source"),
        ("SELECT task_id FROM router_tasks WHERE root_session_id='r' AND scope_key='s' AND state='open'
            AND (position, task_id) > (0, 'first') ORDER BY position, task_id LIMIT 32","idx_router_tasks_page"),
        ("SELECT max(change_rev) FROM router_tasks WHERE root_session_id='r' AND scope_key='s'","idx_router_tasks_changes"),
        ("SELECT 1 FROM router_tasks WHERE root_session_id='r' AND state='root_deleted' LIMIT 1","idx_router_tasks_retired"),
    ] {
        let plan = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?
            .query_map([],|r|r.get::<_,String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?.join(" ");
        assert!(plan.contains(index) && !plan.contains("TEMP B-TREE"),"{plan}");
    }
    Ok(())
}

fn register_writer(db: &Connection, version: i64) -> rusqlite::Result<()> {
    use rusqlite::functions::FunctionFlags;
    db.create_scalar_function(
        "flowy_store_writer_version",
        0,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_INNOCUOUS,
        move |_| Ok(version),
    )
}

fn v5_database(fixture: &Fixture) -> TestResult<Connection> {
    let db = fixture.connect(
        OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    register_writer(&db, 5)?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
    db.execute_batch(include_str!("../src/schema/v1_initial.sql"))?;
    db.execute_batch(
        "ALTER TABLE verify_reports ADD COLUMN target_path TEXT;",
    )?;
    db.execute_batch(include_str!(
        "../src/schema/v3_cas_roots_and_indexes.sql"
    ))?;
    db.execute_batch(include_str!("../src/schema/v4_wal_rollback_pins.sql"))?;
    db.execute_batch(
        "ALTER TABLE wal_rollback_pins ADD COLUMN writer_protocol INTEGER NOT NULL DEFAULT 4 CHECK (writer_protocol >= 4);
         ALTER TABLE mutation_wal ADD COLUMN writer_protocol INTEGER NOT NULL DEFAULT 4 CHECK (writer_protocol >= 4);"
    )?;
    db.execute_batch(include_str!("../src/schema/v5_writer_protocol.sql"))?;
    db.execute_batch(
        "INSERT INTO schema_meta VALUES(1,5,5,10);
         INSERT INTO schema_migrations VALUES
            (1,'v1_initial',1), (2,'v2_verify_report_target_path',2),
            (3,'v3_cas_roots_and_indexes',3), (4,'v4_wal_rollback_pins',4),
            (5,'v5_writer_protocol',5);
         INSERT INTO work_queue VALUES('work','session',NULL,'queued',1,NULL,'{}',1,2);
         INSERT INTO task_scopes VALUES('old','work','fs','/legacy','[]',1);
         INSERT INTO approval_tickets VALUES('ticket','work','write','managed_write','boot-router',0,10,'pending',NULL);
         INSERT INTO quota_ledger VALUES(1,1000,200,0,12,5);
         INSERT INTO rollback_plans VALUES('undo','work',0,1,'planned',NULL,5);"
    )?;
    let digest = "a".repeat(64);
    db.execute("INSERT INTO verify_reports VALUES('report','work',?1,1,'[]',NULL,5,'/legacy/path')", [&digest])?;
    db.execute("INSERT INTO cas_objects VALUES(?1,12,1,1,3)", [&digest])?;
    db.execute(
        "INSERT INTO cas_object_roots VALUES(?1,'/legacy/cas',1,1,3,4)",
        [&digest],
    )?;
    db.execute("INSERT INTO mutation_wal VALUES('work',1,'/legacy/path',?1,NULL,'prepared',NULL,NULL,3,5)", [&digest])?;
    db.execute(
        "INSERT INTO wal_rollback_pins VALUES('work',1,?1,'/legacy/cas',5,5)",
        [&digest],
    )?;
    assert_eq!(schema_state(&db)?, (5, 5, 0, 0));
    Ok(db)
}

fn legacy_rows(db: &Connection) -> rusqlite::Result<Vec<Vec<Value>>> {
    [
        "work_queue",
        "task_scopes",
        "approval_tickets",
        "verify_reports",
        "quota_ledger",
        "cas_objects",
        "cas_object_roots",
        "mutation_wal",
        "wal_rollback_pins",
        "rollback_plans",
    ]
    .into_iter()
    .map(|table| {
        let mut query =
            db.prepare(&format!("SELECT count(*) OVER (), * FROM {table}"))?;
        let columns = query.column_count();
        query.query_row([], |row| (0..columns).map(|i| row.get(i)).collect())
    })
    .collect()
}

#[test]
fn v5_upgrade_preserves_runtime_rows_and_blocks_stale_task_writes() -> TestResult
{
    let fixture = Fixture::new()?;
    let stale = v5_database(&fixture)?;
    let before = legacy_rows(&stale)?;
    drop(fixture.open()?);
    assert_eq!(
        schema_state(&stale)?,
        (CURRENT_SCHEMA_VERSION, CURRENT_SCHEMA_VERSION, 1, 1)
    );
    assert_eq!(legacy_rows(&stale)?, before);
    assert_stale_queue_writes_blocked(&stale);
    let current = fixture.connect(OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    register_writer(&current, i64::from(CURRENT_SCHEMA_VERSION))?;
    // Exercise the SQL boundary directly, including stale writes to a retired root.
    let insert = "INSERT INTO router_tasks(task_id,root_session_id,scope_key,plan_key,item_key,
        source_key,create_digest,title,acceptance,depends_on,position,row_rev,goal_rev,change_rev,state)
        VALUES(?1,'retired','home','plan',?1,'submit',?2,'','','[]',0,1,1,1,'root_deleted')";
    let digest = "0".repeat(64);
    assert_eq!(current.execute(insert, ["first", &digest])?, 1);
    for error in [
        stale.execute(insert, ["second", &digest]),
        stale.execute("UPDATE router_tasks SET state='open'", []),
        stale.execute("DELETE FROM router_tasks", []),
    ] {
        assert!(
            error
                .expect_err("reject stale writer")
                .to_string()
                .contains("v6 store writer")
        );
    }
    drop(current);
    drop(fixture.open()?);
    let state: String = stale.query_row(
        "SELECT group_concat(state) FROM router_tasks",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(state, "root_deleted");
    assert_eq!(legacy_rows(&stale)?, before);
    let bad_fk: i64 = stale.query_row(
        "SELECT count(*) FROM pragma_foreign_key_check",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(bad_fk, 0);
    Ok(())
}

#[test]
fn interrupted_v6_rolls_back_then_reopens() -> TestResult {
    let fixture = Fixture::new()?;
    let db = v5_database(&fixture)?;
    let before = legacy_rows(&db)?;
    db.execute_batch("CREATE TRIGGER interrupt_v6 BEFORE INSERT ON schema_migrations WHEN NEW.version=6
        BEGIN SELECT RAISE(ABORT,'v6 interrupted'); END;")?;
    let err = fixture.open().expect_err("stop before recording v6");
    assert!(err.to_string().contains("v6 interrupted"), "{err:?}");
    assert_eq!(schema_state(&db)?, (5, 5, 0, 0));
    assert_eq!(legacy_rows(&db)?, before);
    db.execute_batch("DROP TRIGGER interrupt_v6;")?;
    drop(db);
    drop(fixture.open()?);
    let db = fixture.reader()?;
    assert_eq!(
        schema_state(&db)?,
        (CURRENT_SCHEMA_VERSION, CURRENT_SCHEMA_VERSION, 1, 1)
    );
    assert_eq!(legacy_rows(&db)?, before);
    Ok(())
}

#[test]
fn concurrent_open_migrates_once_with_read_only_snapshot() -> TestResult {
    let fixture = Fixture::new()?;
    drop(v5_database(&fixture)?);
    let reader = fixture.reader()?;
    reader.execute_batch("BEGIN")?;
    assert_eq!(schema_state(&reader)?, (5, 5, 0, 0));
    let barrier = Barrier::new(2);
    std::thread::scope(|threads| -> TestResult {
        let open = || {
            barrier.wait();
            fixture.open().map(|s| s.schema_metadata())
        };
        let peer = threads.spawn(open);
        let local = open()?;
        assert_eq!(peer.join().expect("peer opener")?, local);
        assert_eq!(local.current_version, CURRENT_SCHEMA_VERSION);
        Ok(())
    })?;
    assert_eq!(schema_state(&reader)?, (5, 5, 0, 0));
    assert_eq!(
        schema_state(&fixture.reader()?)?,
        (CURRENT_SCHEMA_VERSION, CURRENT_SCHEMA_VERSION, 1, 1)
    );
    reader.execute_batch("COMMIT")?;
    assert_eq!(
        schema_state(&reader)?,
        (CURRENT_SCHEMA_VERSION, CURRENT_SCHEMA_VERSION, 1, 1)
    );
    let err = reader
        .execute("UPDATE schema_meta SET current_version=5", [])
        .expect_err("read-only connection");
    assert_eq!(err.sqlite_error_code(), Some(rusqlite::ErrorCode::ReadOnly));
    Ok(())
}

#[test]
fn busy_v5_writer_cannot_publish_partial_migration() -> TestResult {
    let fixture = Fixture::new()?;
    let db = v5_database(&fixture)?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    assert!(matches!(fixture.open(), Err(StoreError::BusyTimeout)));
    assert_eq!(schema_state(&fixture.reader()?)?, (5, 5, 0, 0));
    db.execute_batch("ROLLBACK")?;
    drop(fixture.open()?);
    assert_eq!(
        schema_state(&db)?,
        (CURRENT_SCHEMA_VERSION, CURRENT_SCHEMA_VERSION, 1, 1)
    );
    Ok(())
}

fn assignment_schema(db: &Connection) -> rusqlite::Result<(u32, u32)> {
    db.query_row(
        "SELECT (SELECT count(*) FROM schema_migrations
                 WHERE version=7 AND name='v7_task_assignments'),
                (SELECT count(*) FROM sqlite_master
                 WHERE type='table' AND name='task_assignments')",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

fn v6_database(fixture: &Fixture) -> TestResult<Connection> {
    let db = v5_database(fixture)?;
    register_writer(&db, 6)?;
    db.execute_batch(include_str!("../src/schema/v6_router_tasks.sql"))?;
    db.execute_batch(
        "INSERT INTO schema_migrations VALUES (6,'v6_router_tasks',6);
         UPDATE schema_meta SET current_version=6, min_reader_version=6;
         INSERT INTO router_tasks VALUES
            ('board-live','root','home','plan','check','plan',lower(hex(zeroblob(32))),
             'Check','Confirm total','[]','plan_only','open',0,2,1,2),
            ('board-old','root','home','plan','old','plan',lower(hex(zeroblob(32))),
             'Draft','Old goal','[]','plan_only','deleted',1,3,2,3),
            ('board-gone','retired','','board-gone','board-gone','board-gone',lower(hex(zeroblob(32))),
             '','','[]','plan_only','root_deleted',0,1,1,1);",
    )?;
    assert_eq!(schema_state(&db)?, (6, 6, 1, 1));
    assert_eq!(assignment_schema(&db)?, (0, 0));
    Ok(db)
}

fn router_rows(db: &Connection) -> rusqlite::Result<Vec<Vec<Value>>> {
    let mut query =
        db.prepare("SELECT * FROM router_tasks ORDER BY task_id")?;
    let columns = query.column_count();
    query
        .query_map([], |row| (0..columns).map(|i| row.get(i)).collect())?
        .collect()
}

fn assert_stale_writes_blocked(db: &Connection, statements: &[&str]) {
    for sql in statements {
        let result = db.execute(sql, []);
        assert!(
            matches!(&result, Err(err) if err.to_string().contains("v7 store writer")),
            "{sql}: {result:?}"
        );
    }
}

fn assert_stale_queue_writes_blocked(db: &Connection) {
    assert_stale_writes_blocked(
        db,
        &[
            "INSERT INTO work_queue VALUES('new','session',NULL,'queued',1,NULL,'{}',1,2)",
            "UPDATE work_queue SET status='running', assigned_slot=0 WHERE task_id='work'",
            "DELETE FROM work_queue WHERE task_id='work'",
            "INSERT INTO task_scopes VALUES('new','work','fs','/new','[]',3)",
            "UPDATE task_scopes SET root_locator='/new' WHERE task_id='work'",
            "DELETE FROM task_scopes WHERE task_id='work'",
        ],
    );
}

#[test]
fn v6_upgrade_preserves_rows_and_fences_open_writers() -> TestResult {
    const INSERT_ASSIGNMENT: &str =
        "INSERT INTO task_assignments(assignment_id,task_id,goal_rev,slot_key,required,
            operation_key,grant_id,origin_id,request_digest)
         VALUES('a','board-live',1,'review',1,'operation','grant','origin',lower(hex(zeroblob(32))))";
    let fixture = Fixture::new()?;
    let stale = v6_database(&fixture)?;
    let before = legacy_rows(&stale)?;
    let tasks = router_rows(&stale)?;
    drop(fixture.open()?);
    assert_eq!(
        schema_state(&stale)?,
        (CURRENT_SCHEMA_VERSION, CURRENT_SCHEMA_VERSION, 1, 1)
    );
    assert_eq!(assignment_schema(&stale)?, (1, 1));
    assert_eq!(legacy_rows(&stale)?, before);
    assert_eq!(router_rows(&stale)?, tasks);
    let count: u32 = stale.query_row(
        "SELECT count(*) FROM task_assignments",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(count, 0, "existing plans must remain unassigned");
    assert_stale_queue_writes_blocked(&stale);
    assert_stale_writes_blocked(&stale, &[
        "INSERT INTO router_tasks VALUES('new','root','home','plan','new','append',
         lower(hex(zeroblob(32))),'Title','Goal','[]','plan_only','open',2,1,1,4)",
        "UPDATE router_tasks SET state='root_deleted' WHERE root_session_id='root'",
        "DELETE FROM router_tasks WHERE task_id='board-live'",
        INSERT_ASSIGNMENT,
    ]);
    let current = fixture.connect(OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    register_writer(&current, i64::from(CURRENT_SCHEMA_VERSION))?;
    current.execute_batch("PRAGMA foreign_keys = ON")?;
    assert_eq!(current.execute(INSERT_ASSIGNMENT, [])?, 1);
    assert_stale_writes_blocked(
        &stale,
        &[
            "UPDATE task_assignments SET row_rev = row_rev + 1 WHERE assignment_id='a'",
            "DELETE FROM task_assignments WHERE assignment_id='a'",
        ],
    );
    drop(current);
    drop(fixture.open()?);
    assert_eq!(assignment_schema(&stale)?, (1, 1));
    assert_eq!(legacy_rows(&stale)?, before);
    assert_eq!(router_rows(&stale)?, tasks);
    let binding: (String, u64) = stale.query_row(
        "SELECT task_id, row_rev FROM task_assignments WHERE assignment_id='a'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(binding, ("board-live".to_owned(), 1));
    Ok(())
}

#[test]
fn interrupted_v7_rolls_back_then_reopens() -> TestResult {
    let fixture = Fixture::new()?;
    let db = v6_database(&fixture)?;
    let before = legacy_rows(&db)?;
    let tasks = router_rows(&db)?;
    db.execute_batch(
        "CREATE TRIGGER interrupt_v7 BEFORE UPDATE ON schema_meta WHEN NEW.current_version>=7
         BEGIN SELECT RAISE(ABORT,'v7 interrupted'); END;",
    )?;
    let err = fixture.open().expect_err("interrupt v7 before commit");
    assert!(err.to_string().contains("v7 interrupted"), "{err:?}");
    assert_eq!(schema_state(&db)?, (6, 6, 1, 1));
    assert_eq!(assignment_schema(&db)?, (0, 0));
    assert_eq!(legacy_rows(&db)?, before);
    assert_eq!(router_rows(&db)?, tasks);
    // The failed upgrade must not leave writer fences on v6 tables.
    assert_eq!(db.execute("UPDATE work_queue SET priority=1", [])?, 1);
    assert_eq!(db.execute("UPDATE router_tasks SET title=title", [])?, 3);
    db.execute_batch("DROP TRIGGER interrupt_v7")?;
    drop(db);
    drop(fixture.open()?);
    let db = fixture.reader()?;
    assert_eq!(
        schema_state(&db)?,
        (CURRENT_SCHEMA_VERSION, CURRENT_SCHEMA_VERSION, 1, 1)
    );
    assert_eq!(assignment_schema(&db)?, (1, 1));
    assert_eq!(legacy_rows(&db)?, before);
    assert_eq!(router_rows(&db)?, tasks);
    Ok(())
}

#[test]
fn guarded_wal_still_uses_and_recovers_protocol_five() -> TestResult {
    let fixture = Fixture::new()?;
    let workspace = fixture.0.join("workspace");
    fs::create_dir_all(&workspace)?;
    let file = workspace.join("doc.txt");
    fs::write(&file, b"before")?;
    let task = TaskId::new("rollback-work")?;
    {
        let store = Arc::new(fixture.open()?);
        let executor = RollbackExecutor::new(CasStore::for_workspace(
            &workspace,
            Arc::clone(&store),
        )?);
        let prepared = executor.begin_prepared_mutation(&task, &file, None)?;
        assert!(store.try_lock_writer_exclusive()?.is_none());
        let protocols: (i64,i64) = fixture.reader()?.query_row(
            "SELECT w.writer_protocol,p.writer_protocol
             FROM mutation_wal w JOIN wal_rollback_pins p USING(task_id,wal_seq)",
            [], |r| Ok((r.get(0)?,r.get(1)?)))?;
        assert_eq!(protocols, (5, 5));
        drop(prepared);
    }
    let store = Arc::new(fixture.open()?);
    let guard = store
        .try_lock_writer_exclusive()?
        .expect("released prepared writer");
    let cas =
        CasStore::open_existing_for_workspace(&workspace, Arc::clone(&store))?;
    let executor = RollbackExecutor::new(cas);
    for expected in [1, 0] {
        let report = executor.recover_unmutated_prepared_mutations(&guard)?;
        assert_eq!(report.recovered, expected);
        assert_eq!(report.errors, 0);
    }
    assert_eq!(
        store.list_mutation_wal(&task)?[0].intent_state,
        WalIntentState::Failed
    );
    let remaining: i64 = fixture.reader()?.query_row(
        "SELECT count(*) FROM wal_rollback_pins",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(remaining, 0);
    assert_eq!(fs::read(&file)?, b"before");
    Ok(())
}
