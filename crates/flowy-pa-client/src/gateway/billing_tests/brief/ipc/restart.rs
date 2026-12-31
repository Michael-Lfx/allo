//! Stop the launcher process without destructors on either side of the
//! private result to draft boundary. Only the separate test child may exit.
use super::*;
use crate::due::{BriefWork, WorkInput, WorkResult};
use crate::gateway::owner_key;
use flowy_morning_brief::run::Step;
use std::{io::Write, process};

const CUT: &str = "FLOWY_MANUAL_TEST_CUT";
const PREFIX: &str = "flowy-manual-reopen-";
const INPUT: &str = "019df118-b04a-7012-b830-267b07313974";

async fn child(boundary: &str) {
    let root = std::env::current_dir().unwrap();
    assert!(
        root.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with(PREFIX)
    );
    assert!(root.read_dir().unwrap().next().is_none());
    assert!(matches!(boundary, "work" | "draft"));
    let task = waiting_task(&root).await;
    let (gateway, listener, epoch) = scheduled::payer(&root).await;
    let h = open_account_harness(&gateway, &root, &Handle::current()).unwrap();
    let work = WorkspaceWork::bind(&h, gateway.clone()).unwrap();
    let grant = work.current().unwrap();
    let op = Operation::Manual {
        input_id: INPUT.into(),
        day: "2100-03-01".into(),
    };
    assert_eq!(
        due::execute(&h, &work, &grant, &op, || Ok(true))
            .await
            .unwrap(),
        State::Pending
    );
    let (socket, turn, payload) = receive(&listener).await;
    assert!(payload["messages"].to_string().contains(&task));
    let reply = json!({"choices":[{"delta":{"content":json!([task]).to_string()},"finish_reason":"stop"}]});
    respond(socket, 200, &format!("data: {reply}\n\ndata: [DONE]\n\n"));
    let session = timeout(Duration::from_secs(10), async {
        loop {
            match due::lookup_pending(&h, &work, &op).await.unwrap() {
                WorkResult::Complete {
                    task_id, revision, ..
                } => break format!("work/{task_id}/{revision}"),
                WorkResult::Proposed { .. } => {
                    panic!("manual generation cannot publish proactively")
                }
                WorkResult::Failed => panic!("private task failed"),
                WorkResult::Pending => sleep(Duration::from_millis(20)).await,
            }
        }
    })
    .await
    .unwrap();
    let stage = || due::inspect_step(&h, &op, &grant).unwrap().unwrap();
    assert!(matches!(stage(), Step::Lookup(_)));
    if boundary == "draft" {
        // The normal eligibility check runs again immediately after finish.
        let state = due::execute(&h, &work, &grant, &op, || {
            if matches!(stage(), Step::Known(State::Ready(_))) {
                stop(&h, &gateway, &op, &listener, &session, &turn, &epoch);
            }
            Ok(true)
        })
        .await;
        panic!("missed the draft boundary {state:?}");
    }
    stop(&h, &gateway, &op, &listener, &session, &turn, &epoch)
}

fn stop(
    h: &Harness,
    gateway: &crate::gateway::Gateway,
    op: &Operation,
    listener: &TcpListener,
    session: &str,
    turn: &str,
    epoch: &Value,
) -> ! {
    assert!(gateway.wait_for_idle(Duration::from_secs(8)));
    assert_eq!(gateway.requests(), 1);
    no_request(listener);
    assert!(
        h.notice_get(&format!("morning-brief/{}", op.key().unwrap()))
            .unwrap()
            .is_none()
    );
    let row = h
        .app_store("morning-brief")
        .unwrap()
        .transaction(|tx| tx.get(&format!("op/{}", op.key()?)))
        .unwrap()
        .unwrap();
    println!(
        "cut_receipt {}",
        json!({"source":session,"turn":turn,"epoch":epoch,"row":row})
    );
    std::io::stdout().flush().unwrap();
    process::exit(86)
}

fn unchanged_stage(root: &Path, boundary: &str, original: &Value) {
    let op = Operation::Manual {
        input_id: INPUT.into(),
        day: String::new(),
    };
    let (step, row) = Harness::read_closed_app(
        root,
        "local-workspace",
        "morning-brief",
        |tx| {
            Ok((
                due::read_step(tx, &op, &owner_key(1))?,
                tx.get(&format!("op/{}", op.key()?))?,
            ))
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(row.as_deref(), original["row"].as_str());
    assert!(matches!(
        (boundary, step),
        ("work", Some(Step::Lookup(_)))
            | ("draft", Some(Step::Known(State::Ready(_))))
    ));
}

// A pending public lookup alone cannot distinguish intact private work
// from lost work, or an intact draft from a return to the lookup stage.
async fn retained_work(root: &Path, original: &Value) {
    let row: Value =
        serde_json::from_str(original["row"].as_str().unwrap()).unwrap();
    let input = WorkInput {
        schedule_revision: None,
        operation: format!("manual/{INPUT}"),
        grant: serde_json::from_value(row["grant"].clone()).unwrap(),
        sources: serde_json::from_value(row["sources"].clone()).unwrap(),
    };
    assert_eq!(input.sources.len(), 1);
    let expected = input.sources[0].task_id.clone();
    let (gateway, listener, _) = scheduled::payer(root).await;
    let h = open_account_harness(&gateway, root, &Handle::current()).unwrap();
    let work = WorkspaceWork::bind(&h, gateway.clone()).unwrap();
    let WorkResult::Complete {
        task_id,
        revision,
        order,
    } = work.lookup(input).await
    else {
        panic!("private result lost on reopen")
    };
    assert_eq!(format!("work/{task_id}/{revision}"), original["source"]);
    assert_eq!(order, [expected]);
    assert_eq!(gateway.requests(), 0);
    no_request(&listener);
}

fn only_original(root: &Path, original: &Value) {
    for user in [1, 2] {
        let saved = Harness::read_closed_attempts(
            root,
            "local-workspace",
            &owner_key(user),
            original["source"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(saved.len(), usize::from(user == 1));
        if let Some(item) = saved.first() {
            assert_eq!(item.turn_id, original["turn"].as_str().unwrap());
            assert_eq!(item.session, original["source"].as_str().unwrap());
            assert_eq!(item.owner, owner_key(user));
        }
    }
}

async fn read(pa: &PaIpc, epoch: &Value) -> Value {
    pa.pa_brief_get(request(epoch, json!({"inputId":INPUT})))
        .await
        .unwrap()
}

async fn pending(pa: &PaIpc, epoch: &Value) {
    for _ in 0..2 {
        let reply = read(pa, epoch).await;
        assert_eq!(
            reply["data"],
            json!({"inputId":INPUT,"state":"pending","brief":null})
        );
        let history = pa
            .pa_brief_history(request(epoch, json!({"cursor":null})))
            .await
            .unwrap();
        assert_eq!(history["data"]["items"], json!([]));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_manual_result_across_process_death_cannot_borrow_a_fresh_login() {
    if let Ok(boundary) = std::env::var(CUT) {
        return child(&boundary).await;
    }
    for boundary in ["work", "draft"] {
        let dir = tempfile::Builder::new().prefix(PREFIX).tempdir().unwrap();
        let root = dir.path();
        let child=process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact","gateway::billing_tests::brief::ipc::restart::a_manual_result_across_process_death_cannot_borrow_a_fresh_login","--nocapture","--test-threads=1"])
            .env(CUT,boundary)
            .current_dir(root).output().unwrap();
        assert_eq!(
            child.status.code(),
            Some(86),
            "{boundary} {:?}",
            String::from_utf8_lossy(&child.stderr)
        );
        let output = String::from_utf8(child.stdout).unwrap();
        let original: Value = serde_json::from_str(
            output
                .split_once("cut_receipt ")
                .unwrap()
                .1
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap();
        unchanged_stage(root, boundary, &original);
        only_original(root, &original);
        let initial = closed_snapshot(root).await;
        let ids = |v: &flowy_pa_harness::Snapshot| {
            v.messages.iter().map(|m| m.id.clone()).collect::<Vec<_>>()
        };
        assert_eq!(
            initial
                .messages
                .iter()
                .filter(|m| m.origin == "notice")
                .count(),
            1
        );
        for (user, toggle) in [(1, false), (2, false), (1, true)] {
            let (pa, epoch, account) = login(root, user).await;
            assert_eq!(
                read(&pa, &original["epoch"]).await["error"]["code"],
                "STALE_EPOCH"
            );
            pending(&pa, &epoch).await;
            if toggle {
                for (enabled, revision) in [(false, "0"), (true, "1")] {
                    let reply=pa.pa_brief_settings_save(request(&epoch,json!({"enabled":enabled,"expectedRevision":revision}))).await.unwrap();
                    assert_eq!(reply["data"]["enabled"], enabled);
                    if enabled {
                        pending(&pa, &epoch).await
                    } else {
                        assert_eq!(
                            read(&pa, &epoch).await["error"]["code"],
                            "FORBIDDEN"
                        );
                    }
                }
            }
            no_request(&account);
            let removed =
                pa.pa_logout(request(&epoch, json!({}))).await.unwrap();
            assert_eq!(removed["ok"], true);
            drop(pa);
            let final_view = closed_snapshot(root).await;
            assert_eq!(ids(&initial), ids(&final_view));
            only_original(root, &original);
            unchanged_stage(root, boundary, &original);
            no_request(&account);
        }
        retained_work(root, &original).await;
        let reopened = closed_snapshot(root).await;
        assert_eq!(ids(&initial), ids(&reopened));
        unchanged_stage(root, boundary, &original);
        only_original(root, &original);
        println!("manual_cut={boundary} retained_original_work_and_stage");
    }
}
