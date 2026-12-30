use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

mod usage;

#[tokio::test]
async fn cold_application_reads_leave_an_empty_workspace_absent() {
    let root = tempfile::tempdir().unwrap();
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) =
        super::catalog::signed_in(root.path(), &account, false).await;
    let before = root
        .path()
        .join(format!("{:x}", Sha256::digest(OWNER.as_bytes())));
    assert!(!before.exists());
    let prefs = data(
        pa.pa_brief_settings_get(request(&epoch, json!({})))
            .await
            .unwrap(),
    );
    assert_eq!(prefs, json!({"enabled":true,"revision":"0"}));
    for reply in [
        pa.pa_schedules_get(request(
            &epoch,
            json!({"planId":null,"cursor":null}),
        ))
        .await,
        pa.pa_brief_history(request(&epoch, json!({"cursor":null})))
            .await,
    ] {
        assert_eq!(data(reply.unwrap()), json!({"items":[],"nextCursor":null}));
    }
    let receipt = pa
        .pa_brief_get(request(&epoch, json!({"inputId":key()})))
        .await
        .unwrap();
    assert_eq!(receipt["error"]["code"], "NOT_FOUND");
    assert!(!before.exists(), "browsing created a workspace");
    assert!(
        pa.gate
            .running(epoch.as_str().unwrap())
            .is_ok_and(|x| x.is_none())
    );
}

#[tokio::test]
async fn cold_application_reads_do_not_recover_an_unrelated_conversation() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let (model, stream) = crate::fixture::sample();
    let h = Harness::open(path, OWNER, model, stream).unwrap();
    let message = h.submit("未开始的工作").unwrap();
    drop(h);
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(path, &account, false).await;
    let status = |s: Snapshot| {
        s.messages
            .into_iter()
            .find(|m| m.id == message)
            .unwrap()
            .status
    };
    let before = status(Harness::read_snapshot(path, OWNER).unwrap());
    assert!(
        matches!(before.as_str(), "queued" | "running"),
        "initial state {before}"
    );
    let reply = data(
        pa.pa_brief_history(request(&epoch, json!({"cursor":null})))
            .await
            .unwrap(),
    );
    assert_eq!(reply["items"], json!([]));
    let (_, after) = pa
        .gate
        .workspace
        .snapshot(&pa.gate, epoch.as_str().unwrap())
        .unwrap_or_else(|_| panic!("snapshot failed"));
    assert_eq!(status(after), before);
}

#[tokio::test]
async fn cold_application_reads_preserve_settings_and_reject_writes_or_a_second_owner()
 {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let (model, stream) = crate::fixture::sample();
    let h = Harness::open(path, OWNER, model, stream).unwrap();
    crate::due::set_enabled(&h, false).unwrap();
    let inspect = || {
        Harness::read_closed_app(path, OWNER, "due", crate::due::read_settings)
    };
    assert!(inspect().is_err());
    drop(h);
    assert_eq!(inspect().unwrap(), Some((false, 1)));
    assert!(
        Harness::read_closed_app(path, OWNER, "due", |tx| tx
            .put("brief/enabled", "1"))
        .is_err()
    );
    assert_eq!(inspect().unwrap(), Some((false, 1)));
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(path, &account, false).await;
    let prefs = data(
        pa.pa_brief_settings_get(request(&epoch, json!({})))
            .await
            .unwrap(),
    );
    assert_eq!(prefs, json!({"enabled":false,"revision":"1"}));
    let history = pa
        .pa_brief_history(request(&epoch, json!({"cursor":null})))
        .await
        .unwrap();
    assert_eq!(history["error"]["code"], "FORBIDDEN");
    assert_eq!(inspect().unwrap(), Some((false, 1)));
}

pub(super) async fn wait_for_question(h: &Harness) -> String {
    h.submit("受控询问").unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(task) = h
                .snapshot()
                .unwrap()
                .tasks
                .into_iter()
                .find(|t| t.status == "waiting")
            {
                return task.id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_brief_reaches_history_after_window_close_without_replaying_a_lost_reply()
 {
    scenario(Change::CloseWindow).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_brief_cannot_reuse_settings_after_disable_and_enable() {
    scenario(Change::DuringCatalog).await;
    scenario(Change::DuringInference).await;
}

#[derive(Clone, Copy)]
enum Change {
    CloseWindow,
    DuringCatalog,
    DuringInference,
}

pub(super) async fn toggle(pa: &PaIpc, epoch: &Value) {
    for (enabled, revision, next) in
        [(false, "0", "1"), (false, "1", "1"), (true, "1", "2")]
    {
        let updated = data(
            pa.pa_brief_settings_save(request(
                epoch,
                json!({"enabled":enabled,"expectedRevision":revision}),
            ))
            .await
            .unwrap(),
        );
        assert_eq!(updated, json!({"enabled":enabled,"revision":next}));
    }
}

async fn scenario(change: Change) {
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("manual");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(&path, &account, true).await;
    let (model, stream) = crate::fixture::sample();
    let h = Harness::open(&path, OWNER, model, stream).unwrap();
    let source = wait_for_question(&h).await;
    let expected_id = source.clone();
    let attempts = Arc::new(AtomicUsize::new(0));
    let hold = Arc::new(tokio::sync::Notify::new());
    let (count, barrier) = (attempts.clone(), hold.clone());
    h.register_work_resolver(Arc::new(move |_, _, _| {
        let result = json!([source]).to_string();
        let (count, barrier) = (count.clone(), barrier.clone());
        Ok((
            crate::fixture::sample().0,
            rpi_agent::stream_fn(move |m, c, _| {
                assert!(c.tools.is_empty());
                count.fetch_add(1, Ordering::SeqCst);
                crate::fixture::reply(
                    m,
                    rpi_ai::Content::text(result.clone()),
                    Some(barrier.clone()),
                )
            }),
        ))
    }))
    .unwrap();
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || Running::bind(gateway, h))
        .unwrap_or_else(|_| panic!("bind failed"));
    for _ in 0..2 {
        let result = data(
            pa.pa_brief_history(request(&epoch, json!({"cursor":null})))
                .await
                .unwrap(),
        );
        assert_eq!(result, json!({"items":[],"nextCursor":null}));
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 0);
    let input = key();
    let generate =
        || request(&epoch, json!({"inputId":input,"expectedRevision":"0"}));
    let call = generate();
    let ipc = pa.clone();
    let original =
        tokio::spawn(async move { ipc.pa_brief_generate(call).await.unwrap() });
    let held = account_request(&account).await.unwrap();
    if matches!(change, Change::DuringCatalog) {
        toggle(&pa, &epoch).await;
    }
    super::catalog::catalog_reply(held, Some(1));
    let lost = tokio::time::timeout(Duration::from_secs(4), original)
        .await
        .unwrap()
        .unwrap();
    if matches!(change, Change::DuringCatalog) {
        assert_eq!(lost["error"]["code"], "UNCONFIRMED");
        let missing = pa
            .pa_brief_get(request(&epoch, json!({"inputId":input})))
            .await
            .unwrap();
        assert_eq!(missing["error"]["code"], "NOT_FOUND");
        assert_eq!(attempts.load(Ordering::SeqCst), 0);
        return;
    }
    assert_eq!(data(lost)["state"], "pending");
    if matches!(change, Change::DuringInference) {
        tokio::time::timeout(Duration::from_secs(4), async {
            while attempts.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        toggle(&pa, &epoch).await;
        hold.notify_one();
        tokio::time::sleep(Duration::from_millis(1700)).await;
        let page = data(
            pa.pa_brief_history(request(&epoch, json!({"cursor":null})))
                .await
                .unwrap(),
        );
        assert_eq!(page["items"], json!([]));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert!(
            running
                .harness
                .notice_get(&format!("morning-brief/manual/{input}"))
                .unwrap()
                .is_none()
        );
        return;
    }
    let read = data(
        pa.pa_brief_get(request(&epoch, json!({"inputId":input})))
            .await
            .unwrap(),
    );
    assert_eq!(read["state"], "pending");
    let duplicate = data(pa.pa_brief_generate(generate()).await.unwrap());
    assert_eq!(duplicate, read);
    pa.window_closed();
    hold.notify_one();
    let published = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let page =
                crate::due::history(&running.harness, &running.work, None)
                    .unwrap();
            if let Some(brief) = page.items.first() {
                assert_eq!(page.items.len(), 1);
                break brief.clone();
            }
            tokio::time::sleep(Duration::from_millis(45)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(published.sources.len(), 1);
    assert_eq!(published.sources[0].task_id, expected_id);
    let stale = pa
        .pa_brief_get(request(&epoch, json!({"inputId":input})))
        .await
        .unwrap();
    assert_eq!(stale["error"]["code"], "STALE_EPOCH");
    let epoch = confirm(&pa, &account).await;
    let query = request(&epoch, json!({"inputId":input}));
    let result = data(pa.pa_brief_get(query).await.unwrap());
    assert_eq!(result["state"], "published");
    assert_eq!(result["brief"]["messageId"], published.message_id);
    assert_eq!(result["brief"]["sources"][0]["revision"], "1");
    let page = data(
        pa.pa_brief_history(request(&epoch, json!({"cursor":null})))
            .await
            .unwrap(),
    );
    assert_eq!(page["items"], json!([result["brief"]]));
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    account.set_nonblocking(true).unwrap();
    assert_eq!(
        account.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
