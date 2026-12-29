use flowy_account::{AuthClient, Config};
use flowy_pa_client::ipc::PaIpc;
use serde_json::{Value, json};
use std::{io::Write, net::TcpListener, path::Path, time::Duration};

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

    fn open(&self, path: &Path) -> PaIpc {
        PaIpc::with_auth(
            path.to_owned(),
            AuthClient::new(Config {
                base_url: format!("http://{}", self.0.local_addr().unwrap()),
                channel: String::new(),
                app: String::new(),
                invite_code: String::new(),
            }),
        )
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
        ("GET /credits/balance ", json!({"code":200,"data":{}})),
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
        &pa.pa_usage_get(request(&epoch, json!({"period":"all"})))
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
    println!("\npa_case={line}");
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
