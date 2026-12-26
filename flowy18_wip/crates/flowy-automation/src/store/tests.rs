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
