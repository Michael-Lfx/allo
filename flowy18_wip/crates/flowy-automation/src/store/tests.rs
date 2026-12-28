mod recovery;

use super::*;
use crate::schedule::TriggerSpec;

fn automation(
    title: &str,
    conversation: &str,
    created_at_ms: i64,
) -> Automation {
    Automation {
        id: AutomationId::generate(),
        conversation_id: conversation.to_owned(),
        title: title.to_owned(),
        action: Action::AgentTask {
            prompt: "summarise".to_owned(),
        },
        trigger: TriggerSpec::Once {
            scheduled_at_ms: 1_000,
        },
        access: Access::Write,
        enabled: true,
        paused_reason: None,
        grant: None,
        next_run_at_ms: None,
        created_at_ms,
        updated_at_ms: created_at_ms,
        context_scope_json: None,
        owner_key: None,
    }
}

fn finished(automation: &Automation, created_at_ms: i64) -> Run {
    Run {
        status: RunStatus::Succeeded,
        work_id: Some("w-1".to_owned()),
        finished_at_ms: Some(created_at_ms + 1),
        ..Run::started(automation.id, created_at_ms)
    }
}

fn temp_db() -> PathBuf {
    std::env::temp_dir()
        .join(format!("flowy-automation-{}", AutomationId::generate()))
        .join("automations.sqlite3")
}

#[test]
fn saves_reads_and_deletes_with_runs() {
    let store = AutomationStore::open_in_memory().unwrap();
    let mut first = automation("first", "r-1", 1);
    let second = automation("second", "r-2", 2);
    store.save(&first).unwrap();
    store.save(&second).unwrap();
    assert_eq!(store.get(first.id).unwrap(), Some(first.clone()));

    first.title = "renamed".to_owned();
    first.next_run_at_ms = Some(10);
    store.save(&first).unwrap();
    assert_eq!(store.list().unwrap(), vec![first.clone(), second.clone()]);
    assert_eq!(store.list_for("r-2").unwrap(), vec![second.clone()]);
    assert_eq!(store.due(9).unwrap(), vec![]);
    assert_eq!(store.due(10).unwrap(), vec![first.clone()]);

    let run = finished(&first, 5);
    store.save_run(&run).unwrap();
    assert_eq!(store.run(run.id).unwrap(), Some(run.clone()));
    assert!(store.delete(first.id).unwrap());
    assert!(!store.delete(first.id).unwrap());
    assert_eq!(store.run(run.id).unwrap(), None);
    // A run finishing after its automation was deleted is not written back.
    store.save_run(&run).unwrap();
    assert_eq!(store.run(run.id).unwrap(), None);
    assert_eq!(store.list().unwrap(), vec![second]);
}

#[test]
fn reopening_keeps_data_and_unknown_databases_are_backed_up() {
    let path = temp_db();
    let saved = automation("kept", "r-1", 1);
    AutomationStore::open(&path).unwrap().save(&saved).unwrap();
    let reopened = AutomationStore::open(&path).unwrap();
    assert_eq!(reopened.list().unwrap(), vec![saved]);
    drop(reopened);

    let unknown = temp_db();
    fs::create_dir_all(unknown.parent().unwrap()).unwrap();
    let legacy = open_sqlite(&unknown).unwrap();
    legacy
        .execute_batch(
            "CREATE TABLE legacy (id TEXT); PRAGMA user_version = 1;",
        )
        .unwrap();
    drop(legacy);

    let fresh = AutomationStore::open(&unknown).unwrap();
    assert_eq!(fresh.list().unwrap(), vec![]);
    let backups = fs::read_dir(unknown.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().contains(".bak-"))
        .count();
    assert_eq!(backups, 1);
}

#[test]
fn unfinished_runs_become_interrupted_on_startup() {
    let store = AutomationStore::open_in_memory().unwrap();
    let owner = automation("owner", "r-1", 1);
    store.save(&owner).unwrap();
    let running = Run {
        status: RunStatus::Running,
        started_at_ms: Some(3),
        ..Run::started(owner.id, 2)
    };
    store.save_run(&running).unwrap();
    let done = finished(&owner, 4);
    store.save_run(&done).unwrap();

    let interrupted_now = store.mark_running_interrupted(9).unwrap();
    assert_eq!(interrupted_now.len(), 1);
    assert_eq!(interrupted_now[0].id, running.id);
    let interrupted = store.run(running.id).unwrap().unwrap();
    assert_eq!(interrupted.status, RunStatus::Interrupted);
    assert_eq!(interrupted.finished_at_ms, Some(9));
    assert_eq!(store.run(done.id).unwrap(), Some(done));
}

const SCHEMA_V2: &str = "
CREATE TABLE automations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    automation_id TEXT NOT NULL UNIQUE,
    conversation_id TEXT NOT NULL,
    title TEXT NOT NULL,
    action TEXT NOT NULL,
    trigger TEXT NOT NULL,
    access TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    next_run_at_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE TABLE runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL UNIQUE,
    automation_id TEXT NOT NULL,
    status TEXT NOT NULL,
    work_id TEXT,
    created_at_ms INTEGER NOT NULL,
    started_at_ms INTEGER,
    finished_at_ms INTEGER,
    error TEXT
);
PRAGMA user_version = 2;
";

#[test]
fn a_version_2_database_is_migrated_in_place_without_losing_automations() {
    let path = temp_db();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let enabled = AutomationId::generate();
    let disabled = AutomationId::generate();
    let run = RunId::generate();
    {
        let old = open_sqlite(&path).unwrap();
        old.execute_batch(SCHEMA_V2).unwrap();
        let action = serde_json::to_string(&Action::AgentTask {
            prompt: "summarise".to_owned(),
        })
        .unwrap();
        let trigger = serde_json::to_string(&TriggerSpec::Once {
            scheduled_at_ms: 1_000,
        })
        .unwrap();
        for (id, on) in [(enabled, 1), (disabled, 0)] {
            old.execute(
                "INSERT INTO automations (automation_id, conversation_id, \
                 title, action, trigger, access, enabled, next_run_at_ms, \
                 created_at_ms, updated_at_ms) \
                 VALUES (?1, 'r-1', 'old', ?2, ?3, 'write', ?4, NULL, 1, 1)",
                params![id.to_string(), action, trigger, on],
            )
            .unwrap();
        }
        old.execute(
            "INSERT INTO runs (run_id, automation_id, status, created_at_ms, \
             finished_at_ms) VALUES (?1, ?2, 'succeeded', 5, 6)",
            params![run.to_string(), enabled.to_string()],
        )
        .unwrap();
    }

    let store = AutomationStore::open(&path).unwrap();
    assert_eq!(user_version(&store.lock()).unwrap(), SCHEMA_VERSION);
    let backups = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().contains(".bak-"))
        .count();
    assert_eq!(backups, 0);

    let on = store.get(enabled).unwrap().unwrap();
    assert!(on.enabled);
    assert_eq!(on.paused_reason, None);
    let grant = on.grant.unwrap();
    assert_eq!(grant.access, Access::Write);
    assert!(grant.covers(&on.action, on.access));

    let off = store.get(disabled).unwrap().unwrap();
    assert!(!off.enabled);
    assert_eq!(off.paused_reason, Some(PausedReason::User));
    assert!(off.grant.is_some());

    let old_run = store.run(run).unwrap().unwrap();
    assert_eq!(old_run.status, RunStatus::Succeeded);
    assert_eq!(old_run.output, None);
    assert_eq!(old_run.delivered_at_ms, Some(6));
}

#[test]
fn new_fields_round_trip_and_delivery_is_recorded_once() {
    let store = AutomationStore::open_in_memory().unwrap();
    let mut owner = automation("owner", "r-1", 1);
    owner.enabled = false;
    owner.paused_reason = Some(PausedReason::Archived);
    owner.grant = Some(Grant::confirm(&owner.action, owner.access, 3));
    store.save(&owner).unwrap();
    assert_eq!(store.get(owner.id).unwrap(), Some(owner.clone()));

    let run = Run {
        output: Some("all good".to_owned()),
        ..finished(&owner, 4)
    };
    store.save_run(&run).unwrap();
    assert_eq!(store.run(run.id).unwrap(), Some(run.clone()));

    assert!(store.mark_delivered(run.id, 8).unwrap());
    assert!(!store.mark_delivered(run.id, 9).unwrap());
    // Saving the run again does not clear the delivery time.
    store.save_run(&run).unwrap();
    assert_eq!(store.run(run.id).unwrap().unwrap().delivered_at_ms, Some(8));
}

#[test]
fn prune_keeps_the_newest_finished_runs_and_all_active_ones() {
    let store = AutomationStore::open_in_memory().unwrap();
    let owner = automation("owner", "r-1", 1);
    store.save(&owner).unwrap();
    let runs: Vec<_> = (10..15).map(|at| finished(&owner, at)).collect();
    for run in &runs {
        store.save_run(run).unwrap();
    }
    let running = Run {
        status: RunStatus::Running,
        ..Run::started(owner.id, 1)
    };
    store.save_run(&running).unwrap();

    assert_eq!(store.prune(2).unwrap(), 3);
    let kept: Vec<_> = store
        .runs_for(owner.id, 10)
        .unwrap()
        .into_iter()
        .map(|run| run.id)
        .collect();
    assert_eq!(kept, vec![runs[4].id, runs[3].id, running.id]);
}

#[test]
fn claiming_an_occurrence_preserves_concurrent_edits_and_records_it_once() {
    let store = AutomationStore::open_in_memory().unwrap();
    let mut task = automation("before", "r-1", 1);
    task.next_run_at_ms = Some(10);
    store.save(&task).unwrap();
    let stale = task.clone();
    task.title = "after".to_owned();
    store.save(&task).unwrap();

    let run = Run::started(task.id, 10);
    assert!(!store.claim(&stale, None, &run).unwrap());
    assert_eq!(store.get(task.id).unwrap(), Some(task.clone()));
    assert_eq!(store.run(run.id).unwrap(), None);

    assert!(store.claim(&task, None, &run).unwrap());
    assert!(!store.claim(&task, None, &run).unwrap());
    assert_eq!(store.due(10).unwrap(), Vec::new());
    assert_eq!(store.run(run.id).unwrap(), Some(run.clone()));

    assert!(store.delete(task.id).unwrap());
    assert!(!store.claim(&task, None, &run).unwrap());
    assert_eq!(store.get(task.id).unwrap(), None);
}

#[test]
fn runs_revision_advances_across_all_run_mutations() {
    let store = AutomationStore::open_in_memory().unwrap();
    let mut rev = store.runs_revision();
    let mut task = automation("rev-test", "r-1", 1);
    task.next_run_at_ms = Some(10);
    store.save(&task).unwrap();

    let claimed_run = Run::started(task.id, 10);
    assert!(store.claim(&task, None, &claimed_run).unwrap());
    assert!(store.runs_revision() > rev);
    rev = store.runs_revision();

    let interrupted = store.mark_running_interrupted(15).unwrap();
    assert_eq!(interrupted.len(), 1);
    assert!(store.runs_revision() > rev);
    rev = store.runs_revision();

    let done1 = finished(&task, 20);
    let done2 = finished(&task, 30);
    store.save_run(&done1).unwrap();
    assert!(store.runs_revision() > rev);
    rev = store.runs_revision();

    assert!(store.mark_delivered(done1.id, 25).unwrap());
    assert!(store.runs_revision() > rev);
    rev = store.runs_revision();

    store.save_run(&done2).unwrap();
    assert!(store.runs_revision() > rev);
    assert!(store.mark_delivered(claimed_run.id, 32).unwrap());
    rev = store.runs_revision();
    assert_eq!(store.prune(1).unwrap(), 2);
    assert!(store.runs_revision() > rev);
    rev = store.runs_revision();

    assert!(store.delete(task.id).unwrap());
    assert!(store.runs_revision() > rev);
}

#[test]
fn automation_store_open_supports_windows_extended_deep_paths() {
    let base = std::env::temp_dir()
        .join(format!("flowy-auto-deep-{}", std::process::id()));
    let mut dir = base.clone();
    while dir.to_string_lossy().len() < 268 {
        dir.push("auto_deep_segment_1234567890_abcdef");
    }
    let db_path = dir.join("automations.sqlite3");
    assert!(db_path.to_string_lossy().len() > 265);
    let store =
        AutomationStore::open(&db_path).expect("open deep automation sqlite");
    let task = automation("deep-task", "r-deep", 10);
    store.save(&task).unwrap();
    assert_eq!(store.get(task.id).unwrap(), Some(task));
    drop(store);
    let _ = fs::remove_dir_all(flowy_core::persistence::windows_extended_path(
        &base,
    ));
}

#[test]
fn v3_migrates_to_v4_with_scoped_rows_immutable_across_updates_and_reopen() {
    let path = temp_db();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let old_id = AutomationId::generate();
    {
        let old = open_sqlite(&path).unwrap();
        old.execute_batch(SCHEMA_V2).unwrap();
        old.execute_batch(
            "ALTER TABLE automations ADD COLUMN paused_reason TEXT;\
             ALTER TABLE automations ADD COLUMN grant_json TEXT;\
             ALTER TABLE runs ADD COLUMN output TEXT;\
             ALTER TABLE runs ADD COLUMN delivered_at_ms INTEGER;\
             PRAGMA user_version = 3;",
        )
        .unwrap();
        let action = serde_json::to_string(&Action::AgentTask {
            prompt: "legacy".to_owned(),
        })
        .unwrap();
        let trigger = serde_json::to_string(&TriggerSpec::Once {
            scheduled_at_ms: 1_000,
        })
        .unwrap();
        old.execute(
            "INSERT INTO automations (automation_id, conversation_id, title, \
             action, trigger, access, enabled, next_run_at_ms, created_at_ms, \
             updated_at_ms, paused_reason, grant_json) \
             VALUES (?1, 'r-1', 'old', ?2, ?3, 'read', 1, NULL, 1, 1, NULL, NULL)",
            params![old_id.to_string(), action, trigger],
        )
        .unwrap();
    }
    let store = AutomationStore::open(&path).unwrap();
    assert_eq!(user_version(&store.lock()).unwrap(), 4);
    assert_eq!(store.get(old_id).unwrap().unwrap().context_scope_json, None);
    let scope_a = "{\"origin\":{\"kind\":\"home\"}}".to_owned();
    let scoped = Automation {
        context_scope_json: Some(scope_a.clone()),
        ..automation("scoped", "r-1", 20)
    };
    store.save(&scoped).unwrap();
    drop(store);
    let reopened = AutomationStore::open(&path).unwrap();
    assert_eq!(
        reopened.get(scoped.id).unwrap().unwrap().context_scope_json,
        Some(scope_a.clone())
    );
    let mut forged = scoped.clone();
    forged.context_scope_json =
        Some("{\"origin\":{\"kind\":\"home\"},\"forged\":true}".into());
    forged.title = "renamed".into();
    reopened.save(&forged).unwrap();
    let kept = reopened.get(scoped.id).unwrap().unwrap();
    assert_eq!(kept.title, "renamed");
    assert_eq!(kept.context_scope_json, Some(scope_a));
    let _ = fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn review_r9_v2_archive_preserves_rows_without_synthesizing_grants() {
    let path = temp_db();
    let root = path.parent().unwrap();
    fs::create_dir_all(root).unwrap();
    let old = open_sqlite(&path).unwrap();
    old.execute_batch(SCHEMA_V2).unwrap();
    old.execute_batch(
        "INSERT INTO automations VALUES
        (1,'old','router','private','{}','{}','write',1,NULL,1,1);
        INSERT INTO runs VALUES (1,'run','old','succeeded',NULL,1,2,3,NULL);",
    )
    .unwrap();
    assert!(migrate_legacy_store(root).unwrap());
    let snapshot =
        open_sqlite(&root.join("unassigned/automations.sqlite3")).unwrap();
    for db in [&old, &snapshot] {
        assert_eq!(user_version(db).unwrap(), 2);
        assert!(db.prepare("SELECT grant_json FROM automations").is_err());
        let count: i64 = db.query_row(
            "SELECT count(*) FROM automations JOIN runs USING(automation_id)
            WHERE automation_id='old' AND run_id='run' AND access='write' AND enabled=1",
            [], |row| row.get(0),
        ).unwrap();
        assert_eq!(count, 1);
    }
    drop(snapshot);
    drop(old);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn review_r9_quarantines_shared_tasks_with_wal_history_once() {
    let path = temp_db();
    let root = path.parent().unwrap();
    let source = AutomationStore::open(&path).unwrap();
    source
        .lock()
        .execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
        .unwrap();
    let task = automation("private", "r-legacy", 1);
    source.save(&task).unwrap();
    let run = finished(&task, 2);
    source.save_run(&run).unwrap();
    assert!(fs::is_file(root.join("automations.sqlite3-wal")));
    assert!(migrate_legacy_store(root).unwrap());
    let archive = root.join("unassigned/automations.sqlite3");
    assert!(fs::is_file(&archive));
    assert_eq!(source.get(task.id).unwrap(), Some(task.clone()));
    assert_eq!(source.run(run.id).unwrap(), Some(run.clone()));
    source.delete(task.id).unwrap();
    assert!(migrate_legacy_store(root).unwrap());
    let snapshot = AutomationStore::open(&archive).unwrap();
    assert_eq!(snapshot.get(task.id).unwrap(), Some(task));
    assert_eq!(snapshot.run(run.id).unwrap(), Some(run));
    assert_eq!(
        std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .filter(|e| fs::is_dir(e.path()))
            .count(),
        1
    );
    drop(snapshot);
    drop(source);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn review_r9_rejects_corrupt_shared_store_without_replacing_it() {
    let path = temp_db();
    let root = path.parent().unwrap();
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(&path, b"not SQLite").unwrap();
    assert!(migrate_legacy_store(root).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"not SQLite");
    assert!(!fs::exists(root.join("unassigned/automations.sqlite3")).unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn review_r16_recover_only_selected_history_without_grants() {
    let path = temp_db();
    let root = path.parent().unwrap();
    let source = AutomationStore::open(&path).unwrap();
    let owner = automation("verified", "router", 1);
    let other = automation("unrelated", "router", 2);
    source.save(&owner).unwrap();
    source.save(&other).unwrap();
    let run = finished(&owner, 3);
    source.save_run(&run).unwrap();
    assert!(migrate_legacy_store(root).unwrap());
    let export = root.join("history.json");
    legacy::export_legacy_history(root, owner.id, &export).unwrap();
    let contents = fs::read_to_string(&export).unwrap();
    let report: serde_json::Value = serde_json::from_str(&contents).unwrap();
    assert_eq!(report["task"]["automation_id"], owner.id.to_string());
    assert_eq!(report["runs"][0]["run_id"], run.id.to_string());
    assert!(!contents.contains("unrelated"));
    for key in ["grant_json", "enabled", "access"] {
        assert!(report["task"].get(key).is_none());
    }
    assert!(legacy::export_legacy_history(root, other.id, &export).is_err());
    assert_eq!(fs::read_to_string(&export).unwrap(), contents);
    assert_eq!(source.get(owner.id).unwrap(), Some(owner));
}

#[test]
fn review_r25_rearchive_new_history_after_a_downgrade() {
    let path = temp_db();
    let root = path.parent().unwrap();
    let source = AutomationStore::open(&path).unwrap();
    let first = automation("verified", "router", 1);
    source.save(&first).unwrap();
    assert!(migrate_legacy_store(root).unwrap());
    let second = automation("later", "router", 2);
    source.save(&second).unwrap();
    assert!(migrate_legacy_store(root).unwrap());
    assert!(migrate_legacy_store(root).unwrap());
    let archives = fs::read_dir(root)
        .unwrap()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("unassigned")
        })
        .collect::<Vec<_>>();
    assert_eq!(archives.len(), 2);
    drop(source);
    fs::remove_file(&path).unwrap();
    for task in [first, second] {
        legacy::export_legacy_history(
            root,
            task.id,
            &root.join(format!("{}.json", task.id)),
        )
        .unwrap();
    }
}

#[test]
fn p07_stale_title_edit_cannot_reopen_claimed_occurrence_after_restart() {
    let db = temp_db();
    let mut task = automation("original", "router", 1);
    task.next_run_at_ms = Some(1_000);
    {
        let store = AutomationStore::open(&db).unwrap();
        store.save(&task).unwrap();
        let editor = AutomationStore::open(&db).unwrap();
        let mut edit = editor.get(task.id).unwrap().unwrap();
        assert!(store.claim(&task, None, &finished(&task, 1_001)).unwrap());
        edit.title = "renamed".to_owned();
        edit.updated_at_ms = 1_002;
        editor.save(&edit).unwrap();
    }
    {
        let reopened = AutomationStore::open(&db).unwrap();
        assert_eq!(reopened.get(task.id).unwrap().unwrap().title, "renamed");
        assert_eq!(reopened.due(1_003).unwrap().len(), 0);
        assert_eq!(reopened.runs_for(task.id, 10).unwrap().len(), 1);
    }
    flowy_core::fs::remove_dir_all(db.parent().unwrap()).unwrap();
}

#[test]
fn p07_pending_missed_and_skipped_survive_history_pruning() {
    let store = AutomationStore::open_in_memory().unwrap();
    let task = automation("daily", "router", 1);
    store.save(&task).unwrap();
    for index in 0..8 {
        let status = if index % 2 == 0 {
            RunStatus::Skipped
        } else {
            RunStatus::Missed
        };
        store
            .save_run(&Run::not_run(task.id, status, index))
            .unwrap();
    }
    assert_eq!(store.prune(5).unwrap(), 0);
    let pending = store.runs_for(task.id, 10).unwrap();
    assert_eq!(pending.len(), 8);
    for run in pending {
        assert!(store.mark_delivered(run.id, 100).unwrap());
    }
    // An acknowledged row can still be unread. Only prune it when
    // it also falls outside the persisted notification window.
    assert_eq!(store.prune(5).unwrap(), 0);
    assert_eq!(store.prune_with_inbox(5, 5).unwrap(), 3);
}

#[test]
fn p07_second_process_must_not_interrupt_live_run() {
    const DB_ENV: &str = "FLOWY_AUTOMATION_P07_LEASE_TEST_DB";
    if let Some(path) = std::env::var_os(DB_ENV) {
        let store = AutomationStore::open(Path::new(&path)).unwrap();
        assert_eq!(store.mark_running_interrupted(12).unwrap().len(), 0);
        let task = store.list().unwrap().pop().unwrap();
        assert!(store.try_lease(&Run::started(task.id, 13)).is_none());
        return;
    }
    let db = temp_db();
    let store = AutomationStore::open(&db).unwrap();
    let task = automation("active", "router", 1);
    store.save(&task).unwrap();
    let run = Run::started(task.id, 10);
    let lease = store.try_lease(&run).unwrap();
    store.save_run(&run).unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "store::tests::p07_second_process_must_not_interrupt_live_run",
        ])
        .env(DB_ENV, &db)
        .output()
        .unwrap();
    drop(lease);
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
    assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
    assert_eq!(store.mark_running_interrupted(14).unwrap().len(), 1);
    drop(store);
    fs::remove_dir_all(db.parent().unwrap()).unwrap();
}

#[test]
fn p07_two_connections_claim_one_range_or_rollback_the_entire_batch() {
    const DAY: i64 = 86_400_000;
    let db = temp_db();
    let store = AutomationStore::open(&db).unwrap();
    let mut task = automation("daily", "router", 1);
    task.trigger = TriggerSpec::Calendar(crate::schedule::CalendarRule {
        time_zone: chrono_tz::UTC,
        local_time: chrono::NaiveTime::from_hms_opt(0, 0, 1).unwrap(),
        frequency: crate::schedule::CalendarFrequency::Daily,
    });
    task.next_run_at_ms = Some(1_000);
    let today = 1_000 + 9 * DAY;
    let next = Some(today + DAY);
    store.save(&task).unwrap();
    let mut range = Run::not_run(task.id, RunStatus::Missed, today);
    range.scheduled_at_ms = Some(1_000);
    range.last_scheduled_at_ms = Some(today - DAY);
    range.occurrence_count = 9;
    let mut active = Run::started(task.id, today + 1);
    active.scheduled_at_ms = Some(today);
    store.record_wait(&task, 1_010).unwrap();

    // A constraint failure after inserting the first run must not commit
    // that run, advance the schedule, or lose the existing waiting state.
    let mut invalid = active.clone();
    invalid.occurrence_count = 0;
    assert!(
        store
            .claim_batch(&task, next, &[range.clone(), invalid])
            .is_err()
    );
    assert_eq!(store.runs_for(task.id, 10).unwrap().len(), 0);
    assert_eq!(store.waiting_since(task.id).unwrap(), Some(1_010));
    assert_eq!(store.get(task.id).unwrap(), Some(task.clone()));

    let other = AutomationStore::open(&db).unwrap();
    let runs = [range.clone(), active];
    let barrier = std::sync::Barrier::new(2);
    let claim = |connection: &AutomationStore| {
        barrier.wait();
        connection.claim_batch(&task, next, &runs).unwrap()
    };
    std::thread::scope(|scope| {
        let concurrent = scope.spawn(|| claim(&other));
        assert_ne!(claim(&store), concurrent.join().unwrap());
    });
    assert_eq!(store.waiting_since(task.id).unwrap(), None);
    assert_eq!(store.runs_for(task.id, 10).unwrap().len(), 2);
    assert!(!store.replace_if_current(&task, &task).unwrap());
    drop(other);
    drop(store);
    range.scheduled_trigger = Some(task.trigger);
    let reopened = AutomationStore::open(&db).unwrap();
    assert_eq!(reopened.pending_occurrences(task.id).unwrap(), vec![range]);
    assert_eq!(reopened.get(task.id).unwrap().unwrap().next_run_at_ms, next);
    drop(reopened);
    fs::remove_dir_all(db.parent().unwrap()).unwrap();
}

#[test]
fn p07_v4_additive_upgrade_preserves_history_scope_and_grant_without_consent() {
    let db = temp_db();
    let mut task = automation("Legacy", "router", 1);
    task.context_scope_json = Some("{}".to_owned());
    task.next_run_at_ms = Some(1_000);
    task.access = Access::Read;
    task.grant = Some(Grant::confirm(&task.action, task.access, 1));
    let history = finished(&task, 10);
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    {
        let old = open_sqlite(&db).unwrap();
        old.execute_batch(SCHEMA).unwrap();
        old.execute(
            &format!("INSERT INTO automations ({AUTOMATION_COLUMNS}) VALUES (?1, 'router', 'Legacy', ?2, ?3, 'read', 1, NULL, ?4, 1000, 1, 1, '{{}}')"),
            params![task.id.to_string(), serde_json::to_string(&task.action).unwrap(),
                serde_json::to_string(&task.trigger).unwrap(), serde_json::to_string(&task.grant).unwrap()],
        ).unwrap();
        AutomationStore::write_run(&old, &history).unwrap();
    }
    for _ in 0..2 {
        let store = AutomationStore::open(&db).unwrap();
        legacy::validate_automation_database(&store.lock()).unwrap();
        assert_eq!(user_version(&store.lock()).unwrap(), 4);
        let loaded = store.get(task.id).unwrap().unwrap();
        assert_eq!(loaded, task);
        assert_eq!(loaded.recovery_timezone(), None);
        assert_eq!(store.run(history.id).unwrap(), Some(history.clone()));
        store.record_wait(&task, 1_010).unwrap();
        store.record_wait(&task, 1_020).unwrap();
        assert_eq!(store.waiting_since(task.id).unwrap(), Some(1_010));
    }
    let store = AutomationStore::open(&db).unwrap();
    assert_eq!(store.waiting_since(task.id).unwrap(), Some(1_010));
    let mut paused = task.clone();
    paused.enabled = false;
    paused.paused_reason = Some(PausedReason::User);
    paused.next_run_at_ms = None;
    assert!(store.replace_if_current(&task, &paused).unwrap());
    store.record_wait(&task, 1_030).unwrap();
    assert_eq!(store.waiting_since(task.id).unwrap(), None);
    drop(store);
    assert_eq!(fs::read_dir(db.parent().unwrap()).unwrap().count(), 1);
    fs::remove_dir_all(db.parent().unwrap()).unwrap();
}

#[test]
fn p07_recovery_grant_does_not_cover_write_even_for_a_reminder() {
    let mut task = automation("Reminder", "router", 1);
    task.action = Action::Reminder {
        text: "Review".to_owned(),
    };
    let mut grant = Grant::confirm(&task.action, Access::Write, 1);
    grant.recovery = Some(crate::model::RecoveryGrant {
        trigger: task.trigger,
        timezone: "UTC".to_owned(),
        context_scope_json: task.context_scope_json.clone(),
        conversation_id: task.conversation_id.clone(),
        action: task.action.clone(),
        automation_id: task.id,
    });
    task.grant = Some(grant);
    assert_eq!(task.recovery_timezone(), None);
}

#[test]
fn p07_inaccessible_lease_is_not_proof_of_interruption() {
    let db = temp_db();
    let store = AutomationStore::open(&db).unwrap();
    let task = automation("active", "router", 1);
    store.save(&task).unwrap();
    let run = Run::started(task.id, 10);
    store.save_run(&run).unwrap();
    let lock = db.with_added_extension(format!("{}.lock", task.id));
    fs::create_dir_all(&lock).unwrap();
    assert!(matches!(
        store.mark_running_interrupted(12),
        Err(StoreError::Io(_))
    ));
    assert_eq!(store.run(run.id).unwrap(), Some(run));
    fs::remove_dir_all(lock).unwrap();
    assert_eq!(store.mark_running_interrupted(13).unwrap().len(), 1);
    drop(store);
    fs::remove_dir_all(db.parent().unwrap()).unwrap();
}

#[test]
fn p07_surviving_host_recovers_an_abandoned_run_without_restarting() {
    let db = temp_db();
    let survivor = AutomationStore::open(&db).unwrap();
    let task = automation("daily", "router", 1);
    survivor.save(&task).unwrap();
    let run = Run::started(task.id, 10);
    {
        let peer = AutomationStore::open(&db).unwrap();
        let _lease = peer.try_lease(&run).unwrap();
        peer.save_run(&run).unwrap();
        assert_eq!(survivor.live_run(task.id).unwrap(), Some(run.id));
        assert_eq!(survivor.run(run.id).unwrap(), Some(run.clone()));
    }
    assert_eq!(survivor.live_run(task.id).unwrap(), None);
    let record = survivor.run(run.id).unwrap().unwrap();
    assert_eq!(record.status, RunStatus::Interrupted);
    assert!(record.finished_at_ms.is_some());
    assert_eq!(survivor.live_run(task.id).unwrap(), None);
    assert_eq!(
        survivor.pending_interruptions("router").unwrap(),
        vec![record]
    );
    drop(survivor);
    fs::remove_dir_all(db.parent().unwrap()).unwrap();
}

#[test]
fn p07_private_recovery_scope_round_trips_only_in_the_store() {
    let store = AutomationStore::open_in_memory().unwrap();
    let mut task = automation("Private", "router", 1);
    task.context_scope_json = Some("private-project-path".to_owned());
    task.access = Access::Read;
    let mut grant = Grant::confirm(&task.action, task.access, 1);
    grant.recovery = Some(crate::model::RecoveryGrant {
        trigger: task.trigger,
        timezone: "UTC".to_owned(),
        context_scope_json: task.context_scope_json.clone(),
        conversation_id: task.conversation_id.clone(),
        action: task.action.clone(),
        automation_id: task.id,
    });
    task.grant = Some(grant);
    store.save(&task).unwrap();
    let loaded = store.get(task.id).unwrap().unwrap();
    assert_eq!(loaded, task);
    assert_eq!(loaded.recovery_timezone(), Some("UTC"));
    let public = serde_json::to_string(&loaded).unwrap();
    assert!(!public.contains("private-project-path"));
    assert!(!public.contains("recovery"));
    let exposed: Automation = serde_json::from_str(&public).unwrap();
    assert_eq!(exposed.context_scope_json, None);
    assert_eq!(exposed.recovery_timezone(), None);
}

#[test]
fn p07_revision_observes_a_second_process_writing_a_missed_run() {
    const DB_ENV: &str = "FLOWY_AUTOMATION_P07_REVISION_TEST_DB";
    if let Some(path) = std::env::var_os(DB_ENV) {
        let store = AutomationStore::open(Path::new(&path)).unwrap();
        let task = store.list().unwrap().pop().unwrap();
        let mut run = Run::not_run(task.id, RunStatus::Missed, 100_000);
        run.scheduled_at_ms = Some(1_000);
        assert!(store.claim_batch(&task, None, &[run]).unwrap());
        return;
    }
    let db = temp_db();
    let store = AutomationStore::open(&db).unwrap();
    let mut task = automation("active", "router", 1);
    task.next_run_at_ms = Some(1_000);
    store.save(&task).unwrap();
    let before = store.runs_revision();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "store::tests::p07_revision_observes_a_second_process_writing_a_missed_run"])
        .env(DB_ENV, &db)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
    assert_eq!(store.pending_occurrences(task.id).unwrap().len(), 1);
    let after = store.runs_revision();
    drop(store);
    fs::remove_dir_all(db.parent().unwrap()).unwrap();
    assert!(
        after > before,
        "remote commit must invalidate the inbox cache"
    );
}

#[test]
fn review_r6_inbox_occurrence_outlives_short_history() {
    let store = AutomationStore::open_in_memory().unwrap();
    let task = automation("daily", "router", 1);
    store.save(&task).unwrap();
    let mut first = Run::not_run(task.id, RunStatus::Missed, 1);
    first.scheduled_at_ms = Some(1);
    store.save_run(&first).unwrap();
    store.mark_delivered(first.id, 2).unwrap();
    for i in 2..=21 {
        let mut next = Run::started(task.id, i);
        next.status = RunStatus::Succeeded;
        store.save_run(&next).unwrap();
    }
    store.prune(20).unwrap();
    assert!(store.run(first.id).unwrap().is_some());
}

#[test]
fn review_bound_host_grants_are_never_downgraded_or_scheduled_as_legacy() {
    let store = AutomationStore::open_in_memory().unwrap();
    let mut task = automation("owned", "router", 1);
    task.next_run_at_ms = Some(1000);
    store.save(&task).unwrap();
    let private_run = finished(&task, 2);
    store.save_run(&private_run).unwrap();
    let mut other = task.clone();
    other.id = AutomationId::generate();
    store.save(&other).unwrap();
    let mut grant =
        serde_json::to_value(Grant::confirm(&task.action, task.access, 1))
            .unwrap();
    grant["trial_run_id"] = serde_json::json!(RunId::generate());
    grant["retry_floor"] = serde_json::json!(12);
    let auth =
        serde_json::json!({"owner_key":"account-a","grant":grant}).to_string();
    store
        .lock()
        .execute(
            "UPDATE automations SET grant_json=?1 WHERE automation_id=?2",
            params![auth, task.id.to_string()],
        )
        .unwrap();
    assert_eq!(store.due(1000).unwrap(), vec![other.clone()]);
    assert_eq!(store.list().unwrap(), vec![other]);
    assert!(store.get(task.id).unwrap().is_none());
    assert!(store.run(private_run.id).unwrap().is_none());
    assert!(store.save(&task).is_err());
    assert_eq!(store.set_archived("router", true, 2).unwrap(), 1);
    assert!(!store.delete(task.id).unwrap());
    let stored: String = store
        .lock()
        .query_row(
            "SELECT grant_json FROM automations WHERE automation_id=?1",
            [task.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(auth, stored);
}
