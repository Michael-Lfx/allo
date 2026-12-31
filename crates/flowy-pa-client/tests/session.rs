use flowy_account::{AuthClient, Config};
use flowy_pa_client::ipc::PaIpc;
use serde_json::{Value, json};
use std::{io::Write, net::TcpListener, path::Path, time::Duration};

#[path = "session/periods.rs"]
mod periods;
#[path = "session/schedule.rs"]
mod schedule;

fn request(epoch: &Value, body: Value) -> Value {
    json!({"v":1,"requestId":uuid::Uuid::now_v7().to_string(),"epoch":epoch,"body":body})
}

fn success(reply: Value) -> Value {
    assert_eq!(reply["ok"], true);
    assert!(reply.get("error").is_none());
    reply.get("data").unwrap().clone()
}

fn rejected(reply: &Value, code: &str) {
    assert_eq!(reply["ok"], false);
    assert!(reply.get("data").is_none());
    assert_eq!(reply["error"]["code"], code);
    assert_eq!(reply["error"]["intake"], "notApplicable");
}

async fn session(pa: &PaIpc) -> Value {
    let first = request(&Value::Null, json!({}));
    let result = pa.pa_session_get(first.clone()).await.unwrap();
    assert_eq!(result["requestId"], first["requestId"]);
    assert!(result["epoch"].is_null());
    success(result)
}

#[tokio::test]
async fn signed_out_views_have_no_business_access() {
    let root = tempfile::tempdir().unwrap();
    let pa = PaIpc::new(root.path().to_owned());
    let state = session(&pa).await;
    let epoch = &state["epoch"];
    assert!(epoch.as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(
        state,
        json!({"epoch":epoch,"state":"signedOut","profile":null})
    );
    let read = pa.pa_snapshot_get(request(epoch, json!({}))).await.unwrap();
    rejected(&read, "AUTH_REQUIRED");
    let old = request(&json!("old"), json!({"period":"month"}));
    let stale = pa.pa_usage_get(old.clone()).await.unwrap();
    rejected(&stale, "STALE_EPOCH");
    assert_eq!(stale["epoch"], old["epoch"]);
    assert_eq!(stale["requestId"], old["requestId"]);
    assert_eq!(
        stale["error"],
        json!({
            "code":"STALE_EPOCH","messageKey":"pa.error.stale_epoch","scope":"session",
            "inputId":null,"taskId":null,"revision":null,"intake":"notApplicable","action":"refresh"
        })
    );
    rejected(
        &pa.pa_capabilities_get(request(epoch, json!({"taskId":null})))
            .await
            .unwrap(),
        "AUTH_REQUIRED",
    );
    rejected(
        &pa.pa_usage_get(request(epoch, json!({"period":"month"})))
            .await
            .unwrap(),
        "AUTH_REQUIRED",
    );
    rejected(
        &pa.pa_login_finish(request(
            epoch,
            json!({"challengeId":"expired","code":"123456"}),
        ))
        .await
        .unwrap(),
        "INVALID_INPUT",
    );
    for invalid in [
        json!({"v":1,"requestId":"test","body":{}}),
        json!({"v":2,"requestId":"test","epoch":null,"body":{}}),
        json!({"v":1,"requestId":" ","epoch":null,"body":{}}),
        json!({"v":1,"requestId":"test","epoch":1,"body":{}}),
    ] {
        assert!(pa.pa_session_get(invalid).await.is_err());
    }
    assert!(
        pa.pa_logout(request(&Value::Null, json!({})))
            .await
            .is_err()
    );
    rejected(
        &pa.pa_logout(request(epoch, json!({"force":true})))
            .await
            .unwrap(),
        "INVALID_INPUT",
    );
    println!(
        "\nguest={}",
        json!({"state":state["state"],"read":read["error"]["code"],"wrongEpoch":stale["error"]["code"]})
    );
    assert!(root.path().read_dir().unwrap().next().is_none());
}

struct Account(TcpListener);

impl Account {
    fn local() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").unwrap())
    }

    fn config(&self) -> Config {
        Config {
            base_url: format!("http://{}", self.0.local_addr().unwrap()),
            channel: String::new(),
            app: String::new(),
            invite_code: String::new(),
        }
    }

    fn open(&self, path: &Path) -> PaIpc {
        PaIpc::with_auth(path.to_owned(), AuthClient::new(self.config()))
    }

    fn reply(
        &self,
        script: Vec<(&'static str, Value)>,
    ) -> tokio::task::JoinHandle<()> {
        let server = self.0.try_clone().unwrap();
        tokio::task::spawn_blocking(move || {
            for (expected, body) in script {
                let mut stream = receive(&server, expected);
                answer(&mut stream, &body);
            }
        })
    }
}

fn receive(server: &TcpListener, expected: &str) -> std::net::TcpStream {
    server.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut stream = loop {
        match server.accept() {
            Ok((stream, _)) => break stream,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(2))
            }
            _ => panic!("missing controlled request {expected}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    use std::io::{BufRead, BufReader};
    let mut first = String::new();
    // Inspect just the request line without consuming buffered body bytes.
    let mut reader = BufReader::with_capacity(1, &mut stream);
    reader.read_line(&mut first).unwrap();
    assert!(first.starts_with(expected), "unexpected account endpoint");
    flowy_http::test_support::drain_request(&stream).unwrap();
    stream
}

fn answer(stream: &mut std::net::TcpStream, body: &Value) {
    let payload = body.to_string();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
        payload.len(),
        payload
    )
    .unwrap();
}

async fn login(
    pa: &PaIpc,
    account: &Account,
    epoch: &Value,
    user: i64,
) -> Value {
    let service = account.reply(vec![
        (
            "POST /user/getEmailRegisterValidCode ",
            json!({"code":200,"data":"private-reference"}),
        ),
        (
            "POST /user/doLoginByEmail ",
            json!({"code":200,"data":"private-credential"}),
        ),
        (
            "GET /user/me ",
            json!({"code":200,"data":{"id":user,"nickname":"Fixture"}}),
        ),
    ]);
    let begin = pa
        .pa_login_begin(request(epoch, json!({"email":"local@example.test"})))
        .await
        .unwrap();
    let challenge = success(begin);
    assert!(!challenge.to_string().contains("private-reference"));
    assert!(
        challenge["challengeId"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    let body = json!({"challengeId":challenge["challengeId"],"code":"123456"});
    let finished = pa
        .pa_login_finish(request(epoch, body.clone()))
        .await
        .unwrap();
    assert_eq!(finished["epoch"], *epoch);
    let active = success(finished);
    service.await.unwrap();
    assert_ne!(active["epoch"], *epoch);
    assert_eq!(
        active,
        json!({"state":"signedIn","epoch":active["epoch"],"profile":{"displayName":"Fixture","plan":null}})
    );
    rejected(
        &pa.pa_login_finish(request(epoch, body)).await.unwrap(),
        "STALE_EPOCH",
    );
    active["epoch"].clone()
}

#[tokio::test]
async fn confirmed_profile_gates_local_history_independently_of_catalog_and_credits()
 {
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let guest = session(&pa).await;
    let epoch = login(&pa, &account, &guest["epoch"], 7).await;
    let service = account.reply(vec![
        (
            "GET /api/v2/model/availableListClaw?",
            json!({"code":503,"msg":"restricted details"}),
        ),
        (
            "GET /credits/balance ",
            json!({"code":200,"data":{"balance":0}}),
        ),
        (
            "GET /credits/consumptionStats?dim=day ",
            json!({"code":503}),
        ),
        ("GET /credits/balance ", json!({"code":200,"data":{}})),
        (
            "GET /credits/consumptionStats?dim=day ",
            json!({"code":503}),
        ),
    ]);
    let m = success(
        pa.pa_capabilities_get(request(&epoch, json!({"taskId":null})))
            .await
            .unwrap(),
    );
    assert_eq!(m["features"]["text"]["state"], "unknown");
    assert_eq!(m["features"].as_object().unwrap().len(), 6);
    assert!(!m.to_string().contains("restricted details"));
    let mut amounts = Vec::new();
    for _ in 0..2 {
        let u = success(
            pa.pa_usage_get(request(&epoch, json!({"period":"month"})))
                .await
                .unwrap(),
        );
        assert_eq!(u["scope"], "personal");
        assert_eq!(u["spent"], json!({"state":"unknown","value":null}));
        amounts.push(u["balance"].clone());
    }
    assert_eq!(
        amounts,
        [
            json!({"state":"complete","value":"0"}),
            json!({"state":"unknown","value":null})
        ]
    );
    service.await.unwrap();
    let snapshot = success(
        pa.pa_snapshot_get(request(&epoch, json!({})))
            .await
            .unwrap(),
    );
    assert_eq!(snapshot["tasks"], json!([]));
    assert!(snapshot["nextCursor"].is_null());
    assert_eq!(
        success(
            pa.pa_snapshot_get(request(&epoch, json!({})))
                .await
                .unwrap()
        ),
        snapshot
    );
    rejected(
        &pa.pa_snapshot_get(request(&epoch, json!({"cursor":"expired"})))
            .await
            .unwrap(),
        "CURSOR_EXPIRED",
    );
    rejected(
        &pa.pa_capabilities_get(request(&epoch, json!({"taskId":"absent"})))
            .await
            .unwrap(),
        "NOT_FOUND",
    );
    rejected(
        &pa.pa_usage_get(request(&epoch, json!({"period":"year"})))
            .await
            .unwrap(),
        "UNSUPPORTED",
    );
    drop(pa);
    let reopened = account.open(root.path());
    let service = account.reply(vec![("GET /user/me ", json!({"code":503}))]);
    let locked = session(&reopened).await;
    service.await.unwrap();
    assert_eq!(locked["state"], "unverified");
    assert!(locked["profile"].is_null());
    rejected(
        &reopened
            .pa_snapshot_get(request(&locked["epoch"], json!({})))
            .await
            .unwrap(),
        "AUTH_REQUIRED",
    );
    let service = account
        .reply(vec![("GET /user/me ", json!({"code":200,"data":{"id":8}}))]);
    assert_eq!(session(&reopened).await["state"], "reauthRequired");
    service.await.unwrap();
}

async fn still_requires_login(pa: &PaIpc, account: &Account) -> Value {
    let read = tokio::time::timeout(Duration::from_secs(3), session(pa)).await;
    account.0.set_nonblocking(true).unwrap();
    assert!(
        matches!(account.0.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "the retired session made another identity request"
    );
    let locked = read.unwrap();
    assert_eq!(locked["state"], "reauthRequired");
    assert!(locked["profile"].is_null());
    locked
}

#[tokio::test]
async fn recheck_rejects_a_denied_session_until_new_login() {
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let guest = session(&pa).await;
    let first = login(&pa, &account, &guest["epoch"], 7).await;
    let mut events = pa.subscribe();
    pa.window_closed();
    let service = account.reply(vec![("GET /user/me ", json!({"code":401}))]);
    let denied = session(&pa).await;
    service.await.unwrap();
    assert_eq!(denied["state"], "reauthRequired");
    assert_ne!(denied["epoch"], first);
    assert_eq!(events.try_recv().unwrap()["kind"], "session");
    assert_eq!(still_requires_login(&pa, &account).await, denied);
    assert!(events.try_recv().is_err());
    pa.window_closed();
    let locked = still_requires_login(&pa, &account).await;
    assert_ne!(locked["epoch"], denied["epoch"]);
    rejected(
        &pa.pa_snapshot_get(request(&locked["epoch"], json!({})))
            .await
            .unwrap(),
        "AUTH_REQUIRED",
    );
    let current = login(&pa, &account, &locked["epoch"], 7).await;
    let service = account
        .reply(vec![("GET /user/me ", json!({"code":200,"data":{"id":7}}))]);
    assert_eq!(session(&pa).await["epoch"], current);
    service.await.unwrap();
}

#[tokio::test]
async fn recheck_cannot_revive_a_denial_that_arrived_after_window_close() {
    for replace_cache in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let account = Account::local();
        let pa = std::sync::Arc::new(account.open(root.path()));
        let guest = session(&pa).await;
        let first = login(&pa, &account, &guest["epoch"], 7).await;
        let pending = pa.clone();
        let read = tokio::spawn(async move {
            pending
                .pa_session_get(request(&first, json!({})))
                .await
                .unwrap()
        });
        let server = account.0.try_clone().unwrap();
        let mut delayed = tokio::task::spawn_blocking(move || {
            receive(&server, "GET /user/me ")
        })
        .await
        .unwrap();
        pa.window_closed();
        if replace_cache {
            flowy_account::SessionStore::for_config(
                root.path().to_owned(),
                &account.config(),
            )
            .save(&flowy_account::Session {
                access_token: "replacement-for-test".into(),
                email: "second@example.test".into(),
                display_name: "Second".into(),
                user_id: Some(8),
            })
            .unwrap();
        }
        answer(&mut delayed, &json!({"code":401}));
        rejected(&read.await.unwrap(), "STALE_EPOCH");
        if replace_cache {
            let service = account.reply(vec![(
                "GET /user/me ",
                json!({"code":200,"data":{"id":8,"nickname":"Second"}}),
            )]);
            let current = session(&pa).await;
            assert_eq!(current["state"], "signedIn");
            assert_eq!(current["profile"]["displayName"], "Second");
            service.await.unwrap();
        } else {
            still_requires_login(&pa, &account).await;
        }
    }
}

#[tokio::test]
async fn recheck_can_confirm_after_a_temporary_service_failure() {
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let guest = session(&pa).await;
    login(&pa, &account, &guest["epoch"], 7).await;
    pa.window_closed();
    let service = account.reply(vec![
        ("GET /user/me ", json!({"code":503})),
        ("GET /user/me ", json!({"code":200,"data":{"id":7}})),
    ]);
    let locked = session(&pa).await;
    assert_eq!(locked["state"], "unverified");
    assert!(locked["profile"].is_null());
    let checked = session(&pa).await;
    assert_eq!(checked["state"], "signedIn");
    assert_ne!(checked["epoch"], locked["epoch"]);
    service.await.unwrap();
}

#[tokio::test]
async fn same_root_relogin_rejects_in_flight_data_and_old_notifications() {
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = std::sync::Arc::new(account.open(root.path()));
    let guest = session(&pa).await;
    let first = login(&pa, &account, &guest["epoch"], 7).await;
    let mut invalidations = pa.subscribe();
    let pending = pa.clone();
    let old_request = request(&first, json!({"period":"month"}));
    let read = tokio::spawn(async move {
        pending.pa_usage_get(old_request).await.unwrap()
    });
    let server = account.0.try_clone().unwrap();
    let mut delayed = tokio::task::spawn_blocking(move || {
        receive(&server, "GET /credits/balance ")
    })
    .await
    .unwrap();
    let logout = tokio::time::timeout(
        Duration::from_secs(3),
        pa.pa_logout(request(&first, json!({}))),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(logout["epoch"], first);
    let locked = success(logout);
    assert_eq!(locked["state"], "signedOut");
    assert!(locked["profile"].is_null());
    let event = invalidations.try_recv().unwrap();
    assert_eq!(
        event,
        json!({"kind":"session","epoch":first,"v":1,"seq":"0","turnId":null,"taskId":null})
    );
    let current = login(&pa, &account, &locked["epoch"], 7).await;
    assert_ne!(current, first);
    let mut subscribed = pa.subscribe();
    answer(&mut delayed, &json!({"code":200,"data":{"balance":42}}));
    drop(delayed);
    let old_response = read.await.unwrap();
    rejected(&old_response, "STALE_EPOCH");
    assert_eq!(old_response["epoch"], first);
    let mut stale = usize::from(old_response.get("data").is_some());
    while let Ok(event) = subscribed.try_recv() {
        stale += usize::from(event["epoch"] != current);
    }
    println!("lateUsageEvents={stale}");
    assert_eq!(stale, 0);
    rejected(
        &pa.pa_logout(request(&first, json!({}))).await.unwrap(),
        "STALE_EPOCH",
    );
    success(
        pa.pa_snapshot_get(request(&current, json!({})))
            .await
            .unwrap(),
    );
}

#[cfg(windows)]
#[tokio::test]
async fn a_denied_delete_locks_the_ui_and_the_reopened_workspace() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let guest = session(&pa).await;
    let epoch = login(&pa, &account, &guest["epoch"], 7).await;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(root.path().join("auth/session.json"))
        .unwrap();
    let failed = pa.pa_logout(request(&epoch, json!({}))).await.unwrap();
    rejected(&failed, "UNAVAILABLE");
    rejected(
        &pa.pa_snapshot_get(request(&epoch, json!({})))
            .await
            .unwrap(),
        "STALE_EPOCH",
    );
    let signed_out = session(&pa).await;
    assert_eq!(signed_out["state"], "signedOut");
    drop(file);
    drop(pa);
    let reopened = account.open(root.path());
    let fresh = session(&reopened).await;
    assert_eq!(fresh["state"], "signedOut");
    assert_ne!(fresh["epoch"], signed_out["epoch"]);
    success(
        reopened
            .pa_logout(request(&fresh["epoch"], json!({})))
            .await
            .unwrap(),
    );
    assert!(!root.path().join("auth/session.json").exists());
}

fn emit(id: &str, cmd: &str, response: &Value) {
    let line =
        json!({"caseId":id,"command":cmd,"response":response}).to_string();
    for forbidden in [
        "private-reference",
        "private-credential",
        "\"code\":\"123456\"",
        "local@example.test",
        "restricted details",
    ] {
        assert!(!line.contains(forbidden));
    }
    if id.starts_with(['B', 'D', 'F', 'H']) {
        println!("\npa_workspace_case={line}");
    } else {
        println!("\npa_case={line}");
    }
}

#[tokio::test]
async fn emits_public_projection_cases() {
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let guest = session(&pa).await;
    let epoch = &guest["epoch"];
    let missing = pa
        .pa_login_finish(request(
            epoch,
            json!({"challengeId":"expired","code":"123456"}),
        ))
        .await
        .unwrap();
    rejected(&missing, "INVALID_INPUT");
    emit("L4", "pa_login_finish", &missing);
    let service = account.reply(vec![
        (
            "POST /user/getEmailRegisterValidCode ",
            json!({"code":200,"data":"private-reference"}),
        ),
        (
            "POST /user/doLoginByEmail ",
            json!({"code":200,"data":"private-credential"}),
        ),
        (
            "GET /user/me ",
            json!({"code":200,"data":{"id":7,"nickname":"Fixture"}}),
        ),
        (
            "GET /user/me ",
            json!({"code":200,"data":{"id":7,"nickname":"Fixture"}}),
        ),
        (
            "GET /api/v2/model/availableListClaw?",
            json!({"code":503,"msg":"restricted details"}),
        ),
        (
            "GET /credits/balance ",
            json!({"code":200,"data":{"balance":0}}),
        ),
        (
            "GET /credits/consumptionStats?dim=day ",
            json!({"code":503}),
        ),
        ("GET /user/me ", json!({"code":401})),
    ]);
    let begin = pa
        .pa_login_begin(request(epoch, json!({"email":"local@example.test"})))
        .await
        .unwrap();
    assert_eq!(begin["ok"], true);
    emit("L1", "pa_login_begin", &begin);
    let finish = pa
        .pa_login_finish(request(
            epoch,
            json!({
                "challengeId":begin["data"]["challengeId"],"code":"123456"
            }),
        ))
        .await
        .unwrap();
    assert_eq!(finish["data"]["state"], "signedIn");
    emit("L2", "pa_login_finish", &finish);
    let active = &finish["data"]["epoch"];
    let confirmed = pa
        .pa_session_get(request(&Value::Null, json!({})))
        .await
        .unwrap();
    assert_eq!(confirmed["data"]["epoch"], *active);
    emit("A1", "pa_session_get", &confirmed);
    let caps = pa
        .pa_capabilities_get(request(active, json!({"taskId":null})))
        .await
        .unwrap();
    assert_eq!(caps["data"]["features"]["text"]["state"], "unknown");
    emit("M1-UNKNOWN", "pa_capabilities_get", &caps);
    let usage = pa
        .pa_usage_get(request(active, json!({"period":"month"})))
        .await
        .unwrap();
    assert_eq!(usage["data"]["balance"]["value"], "0");
    emit("U1-BALANCE", "pa_usage_get", &usage);
    let previous = pa.pa_session_get(request(active, json!({}))).await.unwrap();
    assert_eq!(previous["data"]["state"], "reauthRequired");
    assert_ne!(previous["data"]["epoch"], *active);
    emit("A2", "pa_session_get", &previous);
    let stale = pa
        .pa_usage_get(request(active, json!({"period":"month"})))
        .await
        .unwrap();
    rejected(&stale, "STALE_EPOCH");
    emit("E1", "pa_usage_get", &stale);
    let logout = pa
        .pa_logout(request(&previous["data"]["epoch"], json!({})))
        .await
        .unwrap();
    assert_eq!(logout["data"]["state"], "signedOut");
    emit("L3", "pa_logout", &logout);
    service.await.unwrap();
}

#[path = "../src/fixture.rs"]
mod fixture;

#[tokio::test]
async fn same_machine_history_survives_switch_without_replaying_or_stealing_the_lock()
 {
    use flowy_pa_harness::Harness;
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let first = login(&pa, &account, &session(&pa).await["epoch"], 7).await;
    let (model, stream) = fixture::sample();
    let harness =
        Harness::open(root.path(), "local-workspace", model, stream).unwrap();
    let id = harness.submit("SQLite").unwrap();
    let original = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = harness.snapshot().unwrap();
            if snapshot.messages.iter().any(|m| !m.assets.is_empty()) {
                break snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    rejected(
        &pa.pa_snapshot_get(request(&first, json!({})))
            .await
            .unwrap(),
        "UNAVAILABLE",
    );
    drop(harness);
    let initial = success(
        pa.pa_snapshot_get(request(&first, json!({})))
            .await
            .unwrap(),
    );
    let snapshot = &initial["tasks"][0];
    assert_eq!(snapshot["sourceId"], id);
    assert_eq!(snapshot["latest"]["parentId"], id);
    assert_eq!(snapshot["revision"], "1");
    assert!(snapshot.get("staged").is_none());
    assert!(snapshot.get("feedback").is_none());
    let logged_out =
        success(pa.pa_logout(request(&first, json!({}))).await.unwrap());
    let second = login(&pa, &account, &logged_out["epoch"], 8).await;
    let reopened = success(
        pa.pa_snapshot_get(request(&second, json!({})))
            .await
            .unwrap(),
    );
    assert_eq!(initial, reopened);
    let after = Harness::read_snapshot(root.path(), "local-workspace").unwrap();
    assert_eq!(after.tasks.len(), original.tasks.len());
    assert_eq!(after.messages.len(), original.messages.len());
    assert_eq!(
        after.messages.iter().map(|m| &m.id).collect::<Vec<_>>(),
        original.messages.iter().map(|m| &m.id).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn closing_a_window_retires_its_pending_challenge_without_logging_out() {
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = std::sync::Arc::new(account.open(root.path()));
    let guest = session(&pa).await;
    let pending = pa.clone();
    let begin = request(&guest["epoch"], json!({"email":"local@example.test"}));
    let exchange =
        tokio::spawn(
            async move { pending.pa_login_begin(begin).await.unwrap() },
        );
    let server = account.0.try_clone().unwrap();
    let mut delayed = tokio::task::spawn_blocking(move || {
        receive(&server, "POST /user/getEmailRegisterValidCode ")
    })
    .await
    .unwrap();
    pa.window_closed();
    answer(
        &mut delayed,
        &json!({"code":200,"data":"private-reference"}),
    );
    drop(delayed);
    rejected(&exchange.await.unwrap(), "STALE_EPOCH");
    let next = session(&pa).await;
    assert_ne!(next["epoch"], guest["epoch"]);
    let active = login(&pa, &account, &next["epoch"], 7).await;
    pa.window_closed();
    rejected(
        &pa.pa_snapshot_get(request(&active, json!({})))
            .await
            .unwrap(),
        "STALE_EPOCH",
    );
    let service = account.reply(vec![(
        "GET /user/me ",
        json!({"code":200,"data":{"id":7,"nickname":"Fixture"}}),
    )]);
    let restored = session(&pa).await;
    service.await.unwrap();
    assert_eq!(restored["state"], "signedIn");
    assert_ne!(restored["epoch"], active);
}

#[tokio::test]
async fn writes_reject_unexpected_controls_and_duplicate_ids_before_dispatch() {
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let guest = session(&pa).await;
    let mut injected =
        request(&guest["epoch"], json!({"email":"local@example.test"}));
    injected["force"] = json!(true);
    rejected(&pa.pa_login_begin(injected).await.unwrap(), "INVALID_INPUT");
    let service = account.reply(vec![(
        "POST /user/getEmailRegisterValidCode ",
        json!({"code":200,"data":"private-reference"}),
    )]);
    let begin = request(&guest["epoch"], json!({"email":"local@example.test"}));
    let challenge = success(pa.pa_login_begin(begin.clone()).await.unwrap());
    service.await.unwrap();
    assert!(pa.pa_login_begin(begin).await.is_err());
    let finish =
        json!({"challengeId":challenge["challengeId"],"code":"123456"});
    let mut invalid = finish.clone();
    invalid["allow"] = json!(true);
    rejected(
        &pa.pa_login_finish(request(&guest["epoch"], invalid))
            .await
            .unwrap(),
        "INVALID_INPUT",
    );
    let service = account.reply(vec![
        (
            "POST /user/doLoginByEmail ",
            json!({"code":200,"data":"private-credential"}),
        ),
        ("GET /user/me ", json!({"code":401})),
    ]);
    rejected(
        &pa.pa_login_finish(request(&guest["epoch"], finish.clone()))
            .await
            .unwrap(),
        "AUTH_REQUIRED",
    );
    service.await.unwrap();
    rejected(
        &pa.pa_login_finish(request(&guest["epoch"], finish))
            .await
            .unwrap(),
        "INVALID_INPUT",
    );
    assert_eq!(session(&pa).await["state"], "signedOut");
    assert!(root.path().read_dir().unwrap().next().is_none());
    account.0.set_nonblocking(true).unwrap();
    assert_eq!(
        account.0.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test(start_paused = true)]
async fn an_expired_challenge_is_rejected_locally_before_verification() {
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let guest = session(&pa).await;
    let service = account.reply(vec![(
        "POST /user/getEmailRegisterValidCode ",
        json!({"code":200,"data":"private-reference"}),
    )]);
    let begin = request(&guest["epoch"], json!({"email":"local@example.test"}));
    let challenge = success(pa.pa_login_begin(begin).await.unwrap());
    service.await.unwrap();
    drop(account);
    tokio::time::advance(Duration::from_secs(300)).await;
    let finish =
        json!({"challengeId":challenge["challengeId"],"code":"123456"});
    rejected(
        &pa.pa_login_finish(request(&guest["epoch"], finish))
            .await
            .unwrap(),
        "INVALID_INPUT",
    );
    assert_eq!(session(&pa).await["state"], "signedOut");
}

#[tokio::test]
async fn workspace_commands_require_live_identity_before_effects() {
    let root = tempfile::tempdir().unwrap();
    let service = Account::local();
    let pa = service.open(root.path());
    let guest = session(&pa).await;
    let epoch = &guest["epoch"];
    assert_eq!(pa.selection_epoch(), None);
    let req = || request(epoch, json!({}));
    for reply in [
        pa.pa_upload_select(request(epoch, json!({"source":"picker"})), |_| {
            panic!("unauthorized selector")
        })
        .await,
        pa.pa_upload_accept(req()).await,
        pa.pa_upload_get(req()).await,
        pa.pa_upload_cancel(req()).await,
        pa.pa_upload_open(req()).await,
        pa.pa_messages_get(req()).await,
        pa.pa_input_submit(req()).await,
        pa.pa_input_get(req()).await,
        pa.pa_library_get(req()).await,
        pa.pa_asset_open(req()).await,
    ] {
        rejected(&reply.unwrap(), "AUTH_REQUIRED");
    }
    assert!(
        pa.dropped(epoch.as_str().unwrap().to_owned(), Vec::new())
            .await
            .is_none()
    );
    let current = login(&pa, &service, epoch, 7).await;
    assert_eq!(pa.selection_epoch().as_deref(), current.as_str());
    let body = json!({"source":"picker","path":"forged"});
    rejected(
        &pa.pa_upload_select(request(&current, body), |_| {
            panic!("forged path")
        })
        .await
        .unwrap(),
        "INVALID_INPUT",
    );
    let mut forged = request(&current, json!({"source":"picker"}));
    forged["force"] = json!(true);
    rejected(
        &pa.pa_upload_select(forged, |_| panic!("forged envelope"))
            .await
            .unwrap(),
        "INVALID_INPUT",
    );
    let cancel = pa
        .pa_upload_select(request(&current, json!({"source":"paste"})), |s| {
            assert_eq!(s, "paste");
            Ok(vec![])
        })
        .await
        .unwrap();
    assert_eq!(success(cancel), json!({"selections":[]}));
    let empty = json!({"taskId":null,"cursor":null});
    assert_eq!(
        success(pa.pa_messages_get(request(&current, empty)).await.unwrap()),
        json!({"items":[],"nextCursor":null})
    );
    let unknown = uuid::Uuid::now_v7().to_string();
    let data = success(
        pa.pa_input_get(request(&current, json!({"inputId":unknown})))
            .await
            .unwrap(),
    );
    assert_eq!(data["intake"], "unknown");
    let (start, ready) = tokio::sync::oneshot::channel();
    let (end, wait) = std::sync::mpsc::channel();
    let pa = std::sync::Arc::new(pa);
    let old = pa.clone();
    let active = current.clone();
    let pending = tokio::spawn(async move {
        old.pa_upload_select(
            request(&active, json!({"source":"picker"})),
            move |_| {
                start.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(vec![])
            },
        )
        .await
        .unwrap()
    });
    ready.await.unwrap();
    pa.window_closed();
    assert_eq!(pa.selection_epoch(), None);
    end.send(()).unwrap();
    rejected(&pending.await.unwrap(), "STALE_EPOCH");
    let response = service.reply(vec![(
        "GET /user/me ",
        json!({"code":200,"data":{"id":7,"nickname":"Fixture"}}),
    )]);
    let restored = session(&pa).await;
    response.await.unwrap();
    assert_ne!(restored["epoch"], current);
    assert_eq!(pa.selection_epoch().as_deref(), restored["epoch"].as_str());
    success(
        pa.pa_logout(request(&restored["epoch"], json!({})))
            .await
            .unwrap(),
    );
    assert_eq!(pa.selection_epoch(), None);
}

#[tokio::test]
async fn durable_intent_precedes_target_validation_and_catalog_after_restart() {
    use flowy_pa_harness::Harness;
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let epoch = login(&pa, &account, &session(&pa).await["epoch"], 7).await;
    let (model, stream) = fixture::sample();
    let owner = "local-workspace";
    let h = Harness::open(root.path(), owner, model, stream).unwrap();
    let input = uuid::Uuid::now_v7().to_string();
    let body = json!({"inputId":input,"taskId":null,"expectedRevision":null,"kind":"message","text":"SQLite","uploadIds":[],"waitId":null});
    // Drop the first receipt. A busy owner cannot prove rejection of a retry.
    h.input_submit(serde_json::from_value(body.clone()).unwrap())
        .unwrap();
    let busy = pa
        .pa_input_submit(request(&epoch, body.clone()))
        .await
        .unwrap();
    assert_eq!(busy["error"]["code"], "UNCONFIRMED");
    assert_eq!(busy["error"]["intake"], "unknown");
    emit("B6-BUSY", "pa_input_submit", &busy);
    let view = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let view = h.snapshot().unwrap();
            if view.messages.iter().any(|m| !m.assets.is_empty()) {
                break view;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let mut uncertain = body.clone();
    uncertain["inputId"] = json!(uuid::Uuid::now_v7().to_string());
    uncertain["taskId"] = json!(view.tasks[0].id);
    uncertain["expectedRevision"] = json!(view.tasks[0].revision.to_string());
    let reply = pa
        .pa_input_submit(request(&epoch, uncertain.clone()))
        .await
        .unwrap();
    assert_eq!(reply["error"]["intake"], "unknown");
    assert_eq!(reply["error"]["code"], "UNCONFIRMED");
    assert_eq!(reply["error"]["taskId"], uncertain["taskId"]);
    assert_eq!(reply["error"]["revision"], uncertain["expectedRevision"]);
    emit("B6", "pa_input_submit", &reply);
    drop(h);
    drop(pa);
    let pa = account.open(root.path());
    let confirm = account.reply(vec![(
        "GET /user/me ",
        json!({"code":200,"data":{"id":7,"nickname":"Fixture"}}),
    )]);
    let restored = session(&pa).await;
    confirm.await.unwrap();
    let new = &restored["epoch"];
    assert_ne!(new, &epoch);
    let lookup = json!({"inputId":uncertain["inputId"]});
    let old = pa
        .pa_input_get(request(&epoch, lookup.clone()))
        .await
        .unwrap();
    rejected(&old, "STALE_EPOCH");
    let unavailable = pa.pa_input_get(request(new, lookup)).await.unwrap();
    assert_eq!(unavailable["data"]["inputId"], uncertain["inputId"]);
    assert_eq!(unavailable["data"]["intake"], "unknown");
    assert!(unavailable["data"]["messageId"].is_null());
    assert_eq!(unavailable["data"]["links"], json!([]));
    emit("B6-LOOKUP", "pa_input_get", &unavailable);
    assert_eq!(
        json!(view),
        json!(Harness::read_snapshot(root.path(), owner).unwrap())
    );
    let get = || request(new, json!({"inputId":input}));
    let receipt = pa.pa_input_get(get()).await.unwrap();
    assert_eq!(receipt["data"]["intake"], "accepted");
    assert_eq!(receipt["data"]["links"][0]["taskId"], view.tasks[0].id);
    emit("B2-RESTART", "pa_input_get", &receipt);
    let mut changed = body.clone();
    changed["taskId"] = json!("other-target");
    changed["expectedRevision"] = json!("99");
    let conflict = pa.pa_input_submit(request(new, changed)).await.unwrap();
    emit("B3-RESTART", "pa_input_submit", &conflict);
    println!(
        "\nR2={}",
        json!({"changedTargetError":conflict["error"]["code"],"intake":conflict["error"]["intake"]})
    );
    assert_eq!(conflict["error"]["code"], "INPUT_CONFLICT");
    assert_eq!(conflict["error"]["intake"], "accepted");
    assert_eq!(conflict["error"]["action"], "lookup");
    assert!(conflict["error"]["taskId"].is_null());
    let replay = success(pa.pa_input_submit(request(new, body)).await.unwrap());
    assert_eq!(receipt["data"], replay);
    assert_eq!(success(pa.pa_input_get(get()).await.unwrap()), replay);
    let library = success(
        pa.pa_library_get(request(new, json!({"cursor":null,"query":null})))
            .await
            .unwrap(),
    );
    let asset = &library["items"][0]["ref"];
    let read = pa
        .pa_asset_open(request(
            new,
            json!({"parentId":asset["parentId"],"assetId":asset["assetId"]}),
        ))
        .await
        .unwrap();
    assert_eq!(read["data"]["ref"], *asset);
    assert_eq!(read["data"]["text"], "# SQLite 正文");
    emit("D3-RESTART", "pa_asset_open", &read);
    let rejected = pa
        .pa_asset_open(request(
            new,
            json!({"parentId":"wrong","assetId":asset["assetId"]}),
        ))
        .await
        .unwrap();
    assert_eq!(rejected["error"]["code"], "NOT_FOUND");
    emit("D5-RESTART", "pa_asset_open", &rejected);
    let messages = success(
        pa.pa_messages_get(request(new, json!({"taskId":null,"cursor":null})))
            .await
            .unwrap(),
    );
    let user = messages["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["origin"] == "user")
        .unwrap();
    assert_eq!(user["messageId"], receipt["data"]["messageId"]);
    assert_eq!(user["text"], "SQLite");
    assert_eq!(
        json!(view),
        json!(Harness::read_snapshot(root.path(), owner).unwrap())
    );
}

#[tokio::test]
async fn paging_is_bound_to_identity_scope_query_and_read_boundary() {
    use flowy_pa_harness::Harness;
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let epoch = login(&pa, &account, &session(&pa).await["epoch"], 7).await;
    let owner = "local-workspace";
    let (model, stream) = fixture::sample();
    let h = Harness::open(root.path(), owner, model, stream).unwrap();
    let ids: Vec<_> = (0..54)
        .map(|i| h.submit(&format!("page-{i}")).unwrap())
        .collect();
    drop(h);
    let page = |cursor: &Value| json!({"taskId":null,"cursor":cursor});
    let first = success(
        pa.pa_messages_get(request(&epoch, page(&Value::Null)))
            .await
            .unwrap(),
    );
    let cursor = &first["nextCursor"];
    assert!(cursor.is_string());
    let second = success(
        pa.pa_messages_get(request(&epoch, page(cursor)))
            .await
            .unwrap(),
    );
    assert!(second["nextCursor"].is_null());
    let rows = first["items"]
        .as_array()
        .unwrap()
        .iter()
        .chain(second["items"].as_array().unwrap());
    let ordered: Vec<_> =
        rows.map(|m| m["messageId"].as_str().unwrap()).collect();
    assert_eq!(
        ordered,
        ids.iter().rev().map(String::as_str).collect::<Vec<_>>()
    );
    rejected(
        &pa.pa_library_get(request(
            &epoch,
            json!({"cursor":cursor,"query":"other"}),
        ))
        .await
        .unwrap(),
        "CURSOR_EXPIRED",
    );
    rejected(
        &pa.pa_snapshot_get(request(&epoch, json!({"cursor":cursor})))
            .await
            .unwrap(),
        "CURSOR_EXPIRED",
    );
    let out = success(pa.pa_logout(request(&epoch, json!({}))).await.unwrap());
    let current = login(&pa, &account, &out["epoch"], 7).await;
    rejected(
        &pa.pa_messages_get(request(&current, page(cursor)))
            .await
            .unwrap(),
        "CURSOR_EXPIRED",
    );
    let first = success(
        pa.pa_messages_get(request(&current, page(&Value::Null)))
            .await
            .unwrap(),
    );
    let (model, stream) = fixture::sample();
    let h = Harness::open(root.path(), owner, model, stream).unwrap();
    h.submit("new message").unwrap();
    drop(h);
    rejected(
        &pa.pa_messages_get(request(&current, page(&first["nextCursor"])))
            .await
            .unwrap(),
        "CURSOR_EXPIRED",
    );
}

#[tokio::test]
async fn missing_legacy_time_rejects_only_the_affected_page_not_document_access()
 {
    use flowy_pa_harness::Harness;
    use sha2::{Digest, Sha256};
    let root = tempfile::tempdir().unwrap();
    let owner = "local-workspace";
    let (model, stream) = fixture::sample();
    let h = Harness::open(root.path(), owner, model, stream).unwrap();
    let id = h.submit("SQLite").unwrap();
    let file = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(file) = h
                .snapshot()
                .unwrap()
                .messages
                .into_iter()
                .flat_map(|m| m.assets)
                .next()
            {
                break file;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    for n in 0..50 {
        h.submit(&format!("page {n}")).unwrap();
    }
    drop(h);
    let path = root
        .path()
        .join(format!("{:x}", Sha256::digest(owner.as_bytes())))
        .join("chats.sqlite3");
    #[expect(
        clippy::disallowed_methods,
        reason = "Exercise an old synthetic fixture in a private temporary database using a platform-normalized path."
    )]
    let db = rusqlite::Connection::open_with_flags(
        flowy_platform::persistence::windows_extended_path(&path),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    let changed=db.execute("UPDATE chat_message SET body=json_remove(body,'$.created_at','$.origin') WHERE id=?",[&id]).unwrap();
    assert_eq!(changed, 1);
    drop(db);
    let account = Account::local();
    let pa = account.open(root.path());
    let epoch = login(&pa, &account, &session(&pa).await["epoch"], 7).await;
    let page = |cursor: &Value| {
        request(&epoch, json!({"taskId":null,"cursor":cursor}))
    };
    let current =
        success(pa.pa_messages_get(page(&Value::Null)).await.unwrap());
    assert_eq!(current["items"].as_array().unwrap().len(), 50);
    let old = pa
        .pa_messages_get(page(&current["nextCursor"]))
        .await
        .unwrap();
    rejected(&old, "UNAVAILABLE");
    let original = success(
        pa.pa_input_get(request(&epoch, json!({"inputId":id})))
            .await
            .unwrap(),
    );
    assert_eq!(original["intake"], "accepted");
    let preview = success(
        pa.pa_asset_open(request(
            &epoch,
            json!({"parentId":id,"assetId":file.id}),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(preview["text"], "# SQLite 正文");
    println!(
        "\nlegacy={}",
        json!({"affectedPage":old["error"]["code"],"currentRows":current["items"].as_array().unwrap().len(),"receipt":original["intake"],"text":preview["text"]})
    );
}
#[tokio::test]
async fn an_old_write_cannot_resume_after_logout_during_entitlement_check() {
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = std::sync::Arc::new(account.open(root.path()));
    let epoch = login(&pa, &account, &session(&pa).await["epoch"], 7).await;
    let file = root.path().join("exhibit.txt");
    flowy_platform::fs::write(&file, b"temporary").unwrap();
    let payload = pa
        .dropped(epoch.as_str().unwrap().to_owned(), vec![file])
        .await
        .unwrap();
    assert_eq!(payload["epoch"], epoch);
    let chosen = &payload["selections"][0];
    assert_eq!(chosen["name"], "exhibit.txt");
    assert_eq!(chosen.as_object().unwrap().len(), 2);
    let key = uuid::Uuid::now_v7().to_string();
    let input = request(
        &epoch,
        json!({"inputId":key,"taskId":null,"expectedRevision":null,"kind":"message","text":"old assignment","uploadIds":[],"waitId":null}),
    );
    let old = pa.clone();
    let pending =
        tokio::spawn(async move { old.pa_input_submit(input).await.unwrap() });
    let server = account.0.try_clone().unwrap();
    let mut delayed = tokio::task::spawn_blocking(move || {
        receive(&server, "GET /api/v2/model/availableListClaw?")
    })
    .await
    .unwrap();
    let out = success(
        tokio::time::timeout(
            Duration::from_secs(3),
            pa.pa_logout(request(&epoch, json!({}))),
        )
        .await
        .unwrap()
        .unwrap(),
    );
    assert_eq!(out["state"], "signedOut");
    let current = login(&pa, &account, &out["epoch"], 7).await;
    let blocked=pa.pa_upload_accept(request(&current,json!({"uploadId":uuid::Uuid::now_v7().to_string(),"selectionId":chosen["selectionId"]}))).await.unwrap();
    assert!(matches!(
        blocked["error"]["code"].as_str(),
        Some("FORBIDDEN" | "NOT_FOUND")
    ));
    answer(&mut delayed, &json!({"code":503}));
    drop(delayed);
    rejected(&pending.await.unwrap(), "STALE_EPOCH");
    let status = success(
        pa.pa_input_get(request(&current, json!({"inputId":key})))
            .await
            .unwrap(),
    );
    assert_eq!(status["intake"], "unknown");
    let empty = success(
        pa.pa_messages_get(request(
            &current,
            json!({"taskId":null,"cursor":null}),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(empty["items"], json!([]));
}

#[tokio::test]
async fn reopened_direct_and_control_receipts_point_to_original_user_messages()
{
    use flowy_pa_harness::{Harness, Input};
    let root = tempfile::tempdir().unwrap();
    let (model, stream) = fixture::sample();
    let h =
        Harness::open(root.path(), "local-workspace", model, stream).unwrap();
    let main = h.submit("受控询问").unwrap();
    let target = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            if let Some(task) = h
                .snapshot()
                .unwrap()
                .tasks
                .iter()
                .find(|t| t.status == "waiting")
            {
                break task.clone();
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    let mut rows = vec![];
    for (kind, text) in
        [("stop", ""), ("message", "provider_failure 勿自动恢复")]
    {
        let body = json!({"inputId":uuid::Uuid::now_v7().to_string(),"kind":kind,"text":text,"uploadIds":[],"waitId":null,"taskId":target.id,"expectedRevision":target.revision.to_string()});
        let input: Input = serde_json::from_value(body.clone()).unwrap();
        let receipt = h.input_submit(input).unwrap();
        rows.push((body, receipt));
    }
    let final_state = h.snapshot().unwrap();
    assert_eq!(final_state.tasks[0].status, "stopped");
    drop(h);
    let service = Account::local();
    let pa = service.open(root.path());
    let epoch = login(&pa, &service, &session(&pa).await["epoch"], 7).await;
    let messages = success(
        pa.pa_messages_get(request(
            &epoch,
            json!({"taskId":target.id,"cursor":null}),
        ))
        .await
        .unwrap(),
    );
    let visible = messages["items"].as_array().unwrap();
    assert!(
        visible
            .iter()
            .any(|m| m["origin"] == "forward" && m["messageId"] == main)
    );
    for (body, original) in rows {
        let request_body = json!({"inputId":body["inputId"]});
        let receipt = success(
            pa.pa_input_get(request(&epoch, request_body))
                .await
                .unwrap(),
        );
        assert_eq!(receipt["inputId"], original.input_id);
        assert_eq!(receipt["messageId"], json!(original.message_id));
        assert!(visible.iter().any(|m| m["origin"] == "user"
            && m["messageId"] == receipt["messageId"]
            && m["text"] == body["text"]));
        let replay =
            success(pa.pa_input_submit(request(&epoch, body)).await.unwrap());
        assert_eq!(replay, receipt);
    }
    assert_eq!(
        json!(Harness::read_snapshot(root.path(), "local-workspace").unwrap()),
        json!(final_state)
    );
}

#[tokio::test]
async fn invalid_write_metadata_is_never_echoed_as_a_valid_identifier() {
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let epoch = login(&pa, &account, &session(&pa).await["epoch"], 7).await;
    for bad_key in [
        "oops",
        "00000000-0000-4000-8000-000000000001",
        "00000000-0000-7000-8000-00000000000A",
    ] {
        let body = json!({"inputId":bad_key,"taskId":"target","expectedRevision":"+1","kind":"message","text":"synthetic","uploadIds":[],"waitId":null});
        let response = pa.pa_input_submit(request(&epoch, body)).await.unwrap();
        let error = &response["error"];
        println!(
            "invalid metadata input={} revision={}",
            error["inputId"], error["revision"]
        );
        assert_eq!(error["code"], "INVALID_INPUT");
        assert!(error["inputId"].is_null() && error["revision"].is_null());
    }
}

#[tokio::test]
async fn dropped_files_are_accepted_in_the_same_authorized_window() {
    let root = tempfile::tempdir().unwrap();
    let account = Account::local();
    let pa = account.open(root.path());
    let epoch = login(&pa, &account, &session(&pa).await["epoch"], 7).await;
    let materials = tempfile::tempdir().unwrap();
    let paths = ["first.txt", "second.txt"].map(|name| {
        let path = materials.path().join(name);
        flowy_platform::fs::write(&path, b"synthetic").unwrap();
        path
    });
    let payload = pa
        .dropped(epoch.as_str().unwrap().to_owned(), paths.to_vec())
        .await
        .unwrap();
    assert_eq!(payload["epoch"], epoch);
    let refs = &payload["selections"];
    let upload = "01956bb6-d013-7cfe-b814-290aa208d56e";
    let body = json!({"uploadId":upload,"selectionId":refs[0]["selectionId"]});
    let accepted = pa.pa_upload_accept(request(&epoch, body)).await.unwrap();
    println!(
        "drop state={} code={}",
        accepted["data"]["state"], accepted["error"]["code"]
    );
    assert_eq!(accepted["data"]["state"], "accepted");
    assert_eq!(accepted["data"]["name"], "first.txt");
}
