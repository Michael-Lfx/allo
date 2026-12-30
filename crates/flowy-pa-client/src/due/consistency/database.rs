use super::*;

fn schema(db: &Connection) -> Vec<(String, String)> {
    db.prepare("SELECT name,sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY name")
        .unwrap().query_map([],|row|Ok((row.get(0)?,row.get(1)?))).unwrap().map(|r|r.unwrap()).collect()
}

#[tokio::test]
async fn failing_recovery_rolls_back_every_schema_change_before_the_next_open()
{
    let source = tempfile::tempdir().unwrap();
    let h = open(source.path());
    let id = h.submit("检查受理与迁移的边界").unwrap();
    drop(h);
    let body: String = offline(source.path())
        .query_row("SELECT body FROM chat_message WHERE id=?", [&id], |r| {
            r.get(0)
        })
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let db = folder(root);
    std::fs::create_dir(&db).unwrap();
    let legacy = open_fixture(root, OpenFlags::default());
    legacy.execute_batch(
        "CREATE TABLE chat_message(id TEXT PRIMARY KEY,parent TEXT,body TEXT NOT NULL);
         CREATE TRIGGER halt_recovery BEFORE UPDATE ON chat_message BEGIN
           SELECT RAISE(ABORT,'controlled migration interruption'); END;"
    ).unwrap();
    legacy
        .execute(
            "INSERT INTO chat_message VALUES(?,NULL,?)",
            rusqlite::params![&id, &body],
        )
        .unwrap();
    let before = schema(&legacy);
    drop(legacy);
    let (model, stream) = crate::fixture::sample();
    let failure = Harness::open(root, OWNER, model, stream).err().unwrap();
    assert!(
        failure.contains("controlled migration interruption"),
        "{failure}"
    );
    let after = offline(root);
    assert_eq!(
        schema(&after),
        before,
        "partial schema after failed startup"
    );
    let retained: String = after
        .query_row("SELECT body FROM chat_message WHERE id=?", [&id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(retained, body);
    after.execute_batch("DROP TRIGGER halt_recovery").unwrap();
    drop(after);
    for _ in 0..2 {
        let h = open(root);
        let view = h.snapshot().unwrap();
        assert_eq!(view.messages.len(), 1);
        assert_eq!(view.messages[0].id, id);
        assert_eq!(view.messages[0].status, "interrupted");
        assert!(view.tasks.is_empty());
        assert!(
            h.app_store("morning-brief")
                .unwrap()
                .transaction(|tx| tx.list("", None, 2))
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_open_keeps_the_winner_until_every_contender_has_returned() {
    use std::sync::{Arc, Barrier};
    const REQUEST: &str = "FLOWY_TEST_COMPETING_OPEN";
    const TEMP: &str = "flowy-open-race-";
    if std::env::var_os(REQUEST).is_some() {
        let dir = std::env::current_dir().unwrap();
        assert!(dir.file_name().unwrap().to_str().unwrap().starts_with(TEMP));
        assert!(folder(&dir).join("owner.lock").is_file());
        let (model, stream) = crate::fixture::sample();
        assert!(Harness::open(&dir, OWNER, model, stream).is_err());
        println!("competing process refused");
        return;
    }
    let root = tempfile::Builder::new().prefix(TEMP).tempdir().unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let handles = [0, 1].map(|_| {
        let barrier = barrier.clone();
        let path = root.path().to_owned();
        tokio::task::spawn_blocking(move || {
            let (model, stream) = crate::fixture::sample();
            barrier.wait();
            let start = std::time::Instant::now();
            let result = Harness::open(&path, OWNER, model, stream);
            eprintln!(
                "open_us={} acquired={}",
                start.elapsed().as_micros(),
                result.is_ok()
            );
            result
        })
    });
    let [a, b] = handles;
    let owners = [a.await.unwrap(), b.await.unwrap()];
    let mut held = owners.iter().filter_map(|r| r.as_ref().ok());
    let h = held.next().expect("no active owner");
    assert!(held.next().is_none(), "two active owners");
    let message = h.publish_notice("manual/check", "首条消息").unwrap();
    assert!(Harness::read_snapshot(root.path(), OWNER).is_err());
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact","due::consistency::database::concurrent_open_keeps_the_winner_until_every_contender_has_returned","--nocapture"])
        .env(REQUEST,"1")
        .current_dir(root.path()).output().unwrap();
    assert!(child.status.success(), "{child:?}");
    assert!(
        String::from_utf8(child.stdout)
            .unwrap()
            .contains("competing process refused")
    );
    drop(owners);
    let h = open(root.path());
    assert_eq!(h.notice_get("manual/check").unwrap().unwrap().id, message);
}

fn backup(root: &Path, target: &Path) {
    let db = offline(root);
    let mode: String = db
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    // Deliberate lock contention on a closed copy, separate from app timings.
    let second = offline(root);
    second.busy_timeout(Duration::from_millis(25)).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let at = std::time::Instant::now();
    let failure = second.execute_batch("BEGIN IMMEDIATE").unwrap_err();
    assert_eq!(
        failure.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy)
    );
    eprintln!(
        "offline journal_mode={mode} immediate_samples=1 busy=1 wait_us={}",
        at.elapsed().as_micros()
    );
    db.execute_batch("ROLLBACK").unwrap();
    second.execute_batch("BEGIN IMMEDIATE; ROLLBACK").unwrap();
    drop(second);
    let directory = folder(target);
    std::fs::create_dir(&directory).unwrap();
    let dest = database_path(target);
    let at = std::time::Instant::now();
    db.execute("VACUUM INTO ?", [dest.to_str().unwrap()])
        .unwrap();
    let copy = offline(target);
    let integrity: String = copy
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    assert_eq!(schema(&db), schema(&copy));
    eprintln!("cold_backup_check_us={}", at.elapsed().as_micros());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_database_restores_the_same_main_source_and_brief_after_concurrent_access()
 {
    use std::{sync::Arc, time::Instant};
    let root = tempfile::tempdir().unwrap();
    prepare(root.path()).await;
    let h = Arc::new(open(root.path()));
    let work = Arc::new(Work::default());
    let id = uuid::Uuid::now_v7().to_string();
    let barrier = Arc::new(tokio::sync::Barrier::new(3));
    let writer = {
        let (h, barrier) = (h.clone(), barrier.clone());
        tokio::spawn(async move {
            barrier.wait().await;
            let at = Instant::now();
            let user = h.submit("另一项受控询问").unwrap();
            let mut written = vec![user];
            for i in 0..6 {
                let id = h
                    .publish_notice(
                        &format!("scheduled/{i}"),
                        &format!("日程提醒 {i}"),
                    )
                    .unwrap();
                written.push(id);
                tokio::task::yield_now().await;
            }
            eprintln!(
                "main_submissions=1 main_notices=6 total_us={}",
                at.elapsed().as_micros()
            );
            written
        })
    };
    let reader = {
        let (h, barrier, work) = (h.clone(), barrier.clone(), work.clone());
        tokio::spawn(async move {
            barrier.wait().await;
            let mut us = Vec::new();
            for _ in 0..12 {
                let at = Instant::now();
                let history = history(&h, &*work, None).unwrap();
                let view = h.snapshot().unwrap();
                us.push(at.elapsed().as_micros());
                assert!(history.items.len() <= 1);
                for item in history.items {
                    assert!(view.messages.iter().any(|m| m.id
                        == item.message_id
                        && m.text == item.text));
                }
                tokio::task::yield_now().await;
            }
            eprintln!("async_read_samples={} read_us={us:?}", us.len());
        })
    };
    barrier.wait().await;
    let at = Instant::now();
    let first = generate(&h, &work, &id).await.unwrap();
    let elapsed = at.elapsed().as_micros();
    let messages = writer.await.unwrap();
    reader.await.unwrap();
    wait_for_source(&h, &messages[0]).await;
    // A concurrent write between the eligibility check and the SQLite
    // transaction may defer publication. Only the same original key may resume.
    assert!(matches!(first, State::Pending | State::Published(_)));
    eprintln!(
        "brief_write_samples=1 elapsed_us={elapsed} deferred={}",
        first == State::Pending
    );
    let State::Published(item) = generate(&h, &work, &id).await.unwrap() else {
        panic!("lost draft")
    };
    assert_eq!(work.0.load(Ordering::SeqCst), 1);
    let before = h.snapshot().unwrap();
    let current = sources(&h).unwrap();
    assert_eq!(current.len(), 2);
    assert!(!item.sources.is_empty());
    assert!(item.sources.iter().all(|s| current.contains(s)));
    assert_eq!(
        before
            .messages
            .iter()
            .filter(|m| m.origin == "notice")
            .count(),
        7
    );
    for id in messages {
        assert!(before.messages.iter().any(|m| m.id == id));
    }
    drop(h);
    let copy = tempfile::tempdir().unwrap();
    backup(root.path(), copy.path());
    let at = Instant::now();
    let h = open(copy.path());
    assert_eq!(
        serde_json::to_value(h.snapshot().unwrap()).unwrap(),
        serde_json::to_value(before).unwrap()
    );
    assert_eq!(sources(&h).unwrap(), current);
    assert_eq!(
        history(&h, &*work, None).unwrap().items.as_slice(),
        std::slice::from_ref(&item)
    );
    assert_eq!(
        generate(&h, &work, &id).await.unwrap(),
        State::Published(item)
    );
    assert_eq!(work.0.load(Ordering::SeqCst), 1);
    eprintln!(
        "restored_read_samples=1 elapsed_us={}",
        at.elapsed().as_micros()
    );
}
