use super::*;
use flowy_account::CloudModel;
use std::{io::Write, net::TcpListener};

pub(super) const IDS: [&str; 3] =
    ["AIPC-deepseek-v4.1-flash", ROUTE, "AIPC-deepseek-v4-flash"];

fn catalog() -> AvailableModels {
    AvailableModels {
        cloud: IDS
            .map(|id| CloudModel {
                id: id.into(),
                min_tier_level: 0,
                endpoint: format!("{DEFAULT_BASE_URL}/v1"),
                ..CloudModel::default()
            })
            .to_vec(),
        effective_model_tier: 0,
    }
}

#[test]
fn catalog_uses_exact_order_and_both_entitlements() {
    let mut catalog = catalog();
    catalog.cloud.reverse();
    assert!(permitted_routes(&catalog, &[ROUTE, ROUTE], 0).is_err());
    assert!(permitted_routes(&catalog, &IDS, 1).is_err());
    assert_eq!(permitted_routes(&catalog, &IDS, 0).unwrap()[0].id, IDS[0]);
    catalog.cloud.pop();
    assert_eq!(permitted_routes(&catalog, &IDS, 0).unwrap()[0].id, ROUTE);
    catalog.cloud[1].min_tier_level = 1;
    let selected = permitted_routes(&catalog, &IDS, 0).unwrap();
    assert_eq!(selected[0].id, IDS[2]);
    assert_eq!(selected.len(), 1);
    assert_eq!(
        permitted_routes(&catalog, &[ROUTE], 0).unwrap(),
        Vec::<Model>::new()
    );
    catalog.cloud[0].endpoint = "https://example.invalid".into();
    assert!(permitted_routes(&catalog, &IDS, 0).is_err());
}

#[test]
fn only_a_service_rejection_can_switch_models() {
    for message in [
        "http error 402: payment required",
        "http error 409: conflict",
        "http error 400: invalid_request",
        "http error 429: insufficient_quota",
        "http error 500: unauthorized",
        "http error 502: [HTTP error body truncated]",
        "http error 503: proxy failure",
        "http error 504: timeout",
        "http error 503: insufficient credits",
        "http error: timeout",
        "provider error: http error 503: unavailable",
        "sse error: http error 502: bad gateway",
    ] {
        assert!(!unavailable_before_start(message));
    }
    assert!(unavailable_before_start(
        r#"http error 404: {"error":{"code":"model_not_found"}}"#
    ));
}

#[test]
fn attempts_share_the_pi_limit_and_cancelled_runs_retire() {
    let id = uuid::Uuid::now_v7();
    assert!(!valid_receipt_list(&[
        id.to_string(),
        id.simple().to_string()
    ]));
    let turns = Mutex::new(Turns::default());
    let a = tokio_util::sync::CancellationToken::new();
    let b = tokio_util::sync::CancellationToken::new();
    for i in 0..flowy_pa_harness::MAX_REQUESTS {
        let index = i.min(2);
        reserve(&turns, None, IDS[index], Some(("A", &a)), "one").unwrap();
    }
    assert!(reserve(&turns, None, ROUTE, Some(("A", &a)), "two").is_err());
    assert_eq!(turns.lock().unwrap().runs["A"].rejected, 0);
    a.cancel();
    assert!(reserve(&turns, None, ROUTE, Some(("A", &a)), "two").is_err());
    reserve(&turns, None, IDS[0], Some(("B", &b)), "three").unwrap();
    let ledger = turns.lock().unwrap();
    assert_eq!(ledger.runs.len(), 1);
    assert_eq!(ledger.runs["B"].rejected, 0);
}

fn read_attempt(socket: &std::net::TcpStream) -> (String, String) {
    let (turn, value) = read_payload(socket);
    (turn, value["model"].as_str().unwrap().to_owned())
}

pub(super) fn read_payload(socket: &std::net::TcpStream) -> (String, Value) {
    use std::io::{BufRead, BufReader, Read};
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(socket);
    let mut length = None;
    let mut turn = None;
    for line in reader.by_ref().lines() {
        let line = line.unwrap();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            } else if name.eq_ignore_ascii_case("x-flowy-turn-id") {
                turn = Some(value.trim().to_owned());
            }
        }
    }
    let mut bytes = vec![0; length.unwrap()];
    reader.read_exact(&mut bytes).unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    (turn.unwrap(), value)
}

pub(crate) fn local_gateway()
-> (tempfile::TempDir, TcpListener, Gateway, Vec<Model>) {
    let root = tempfile::tempdir().unwrap();
    let store = SessionStore::new(root.path().to_owned());
    let session = Session {
        user_id: Some(1),
        access_token: "fixture".into(),
        display_name: String::new(),
        email: String::new(),
    };
    store.save(&session).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let mut models = permitted_routes(&catalog(), &IDS, 0).unwrap();
    for route in &mut models {
        route.base_url.clone_from(&endpoint);
    }
    let gateway = Gateway(Arc::new(Binding {
        auth: AuthClient::new(flowy_account::Config::default()),
        store,
        owner: owner_key(1),
        had_local_id: true,
        login: Sha256::digest(&session.access_token).into(),
        session_id: uuid::Uuid::now_v7().to_string(),
        closed: AtomicBool::new(false),
        http: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .unwrap(),
        model: models[0].clone(),
        priority: &CLOUD_ROUTES,
        required_level: 1,
        routes: Mutex::default(),
        request_limit: None,
        turns: Mutex::default(),
        streams: Arc::default(),
        attempts: OnceLock::new(),
    }));
    (root, listener, gateway, models)
}

pub(crate) fn routed_loopback() -> (tempfile::TempDir, TcpListener, Gateway) {
    let (root, listener, gateway, models) = local_gateway();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    (root, listener, gateway)
}

#[tokio::test]
async fn bounded_formal_routes_obey_catalog_revocation_before_fallback() {
    use super::work_tests::{receive, respond};
    let (_auth, listener, mut gateway) = routed_loopback();
    Arc::get_mut(&mut gateway.0).unwrap().request_limit = Some(4);
    let mut events = gateway.stream()(
        &gateway.model(),
        &Context::new(vec![rpi_ai::Message::User(rpi_ai::UserMessage::new(
            "test".to_string(),
            0,
        ))]),
        &SimpleStreamOptions::default(),
    );
    let (socket, _, sent) = receive(&listener).await;
    assert_eq!(sent["model"], IDS[0]);
    gateway.refresh_catalog(&AvailableModels::default());
    respond(socket, 503, r#"{"error":{"code":"model_unavailable"}}"#);
    let _ =
        tokio::time::timeout(Duration::from_millis(900), events.next()).await;
    assert_eq!(
        gateway.requests(),
        1,
        "account lost entitlement during a bounded run"
    );
    assert!(!gateway.has_route());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn downgrade_blocks_an_actual_stream_even_when_ids_remain() {
    let (_root, listener, gateway, models) = local_gateway();
    let endpoint = models[0].base_url.clone();
    let mut granted = catalog();
    granted.effective_model_tier = 1;
    gateway.refresh_catalog(&granted);
    assert!(gateway.has_route());
    gateway.refresh_catalog(&catalog());
    // Any route erroneously retained by a refresh must still point only to loopback.
    for model in gateway.0.routes.lock().unwrap().iter_mut() {
        model.base_url.clone_from(&endpoint);
    }
    listener.set_nonblocking(true).unwrap();
    let mut denied = (gateway.stream())(
        &gateway.model(),
        &Context::new(vec![rpi_ai::Message::User(rpi_ai::UserMessage::new(
            "test".to_owned(),
            0,
        ))]),
        &SimpleStreamOptions::default(),
    );
    let event =
        tokio::time::timeout(Duration::from_millis(500), denied.next()).await;
    let outbounds = match listener.accept() {
        Ok((socket, _)) => {
            socket.set_nonblocking(false).unwrap();
            read_attempt(&socket);
            1
        }
        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => 0,
        Err(err) => panic!("loopback error: {err}"),
    };
    println!("downgradeOutbounds={outbounds}");
    assert_eq!(outbounds, 0, "same model ID, lost tier");
    assert_eq!(gateway.requests(), 0);
    assert!(matches!(event, Ok(Some(Event::Error { .. }))));
    assert!(!gateway.has_route());
    let mut one = granted.clone();
    one.cloud.retain(|m| m.id == ROUTE);
    gateway.refresh_catalog(&one);
    assert_eq!(gateway.0.routes.lock().unwrap()[0].id, ROUTE);
    gateway.refresh_catalog(&AvailableModels::default());
    assert!(!gateway.has_route());
    gateway.refresh_catalog(&granted);
    assert_eq!(gateway.0.routes.lock().unwrap()[0].id, IDS[0]);
}

#[test]
fn lost_session_closes_all_routes_across_clones() {
    let (_root, _listener, gateway, models) = local_gateway();
    *gateway.0.routes.lock().unwrap() = models;
    let retained = gateway.clone();
    assert!(retained.has_route());
    gateway.0.store.clear().unwrap();
    assert!(gateway.check_owner().is_err());
    assert!(!retained.has_route());
}

// Real Pi adapter, loopback HTTP only. The credentials and all server data are synthetic.
#[tokio::test]
async fn gateway_retries_only_a_rejected_inference_before_start() {
    let ok = "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let broken = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\ndata: {\"error\":{\"message\":\"http error 503: down\"}}\n\n";
    for (statuses, body, success) in [
        (&[200][..], ok, true),
        (&[503, 200], ok, true),
        (&[503, 503, 200], ok, true),
        (&[503], "revoked", false),
        (&[503], "catalog lost", false),
        (&[503], "tier lost", false),
        (&[503], "others locked", false),
        (&[503], "unknown effect", false),
        (&[502, 503, 200], ok, true),
        (&[503, 502, 503], "", false),
        (&[401], "", false),
        (&[403], "", false),
        (&[429], "quota", false),
        (
            &[429],
            r#"{"error":{"code":"model_unavailable","message":"insufficient balance"}}"#,
            false,
        ),
        (
            &[429],
            r#"{"error":{"code":"model_unavailable","code":"model_overloaded"}}"#,
            false,
        ),
        (&[408], "", false),
        (&[504], "", false),
        (&[402], "", false),
        (
            &[429],
            r#"{"error":{"code":"model_unavailable","type":"insufficient_quota"}}"#,
            false,
        ),
        (&[200], broken, false),
        (
            &[200],
            "data: {\"error\":{\"message\":\"http error 503: {\\\"error\\\":{\\\"code\\\":\\\"model_unavailable\\\"}}\"}}\n\n",
            false,
        ),
    ] {
        let (_root, listener, mut gateway) = routed_loopback();
        if statuses == [503, 503, 200] {
            Arc::get_mut(&mut gateway.0).unwrap().request_limit = Some(3);
        }
        let account = gateway.clone();
        let server = tokio::task::spawn_blocking(move || {
            let until = std::time::Instant::now() + Duration::from_secs(10);
            let mut requests = Vec::new();
            // Keep listening past the scripted responses. An unintended retry
            // must be counted on the wire and answered rather than hanging.
            loop {
                let mut socket = match listener.accept() {
                    Ok((socket, _)) => socket,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if !requests.is_empty()
                            && account.wait_for_idle(Duration::ZERO)
                        {
                            break;
                        }
                        assert!(
                            std::time::Instant::now() < until,
                            "loopback request deadline"
                        );
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(e) => panic!("loopback failed: {e}"),
                };
                socket.set_nonblocking(false).unwrap();
                let (turn, model) = read_attempt(&socket);
                let status =
                    statuses.get(requests.len()).copied().unwrap_or(403);
                requests.push((turn, model, status));
                if statuses == [503] && requests.len() == 1 {
                    let mut latest = catalog();
                    match body {
                        "catalog lost" => latest.cloud.clear(),
                        "tier lost" => (),
                        "revoked" => account.revoke(),
                        "others locked" => {
                            latest.effective_model_tier = 1;
                            latest.cloud[1].min_tier_level = 2;
                            latest.cloud[2].min_tier_level = 2;
                        }
                        "unknown effect" => break, // accepted bytes, no HTTP response
                        _ => unreachable!(),
                    }
                    account.refresh_catalog(&latest);
                    for route in account.0.routes.lock().unwrap().iter_mut() {
                        route.base_url = format!(
                            "http://{}/v1",
                            listener.local_addr().unwrap()
                        );
                    }
                }
                let reply = if status == 429 || status == 200 {
                    body
                } else {
                    r#"{"error":{"code":"model_unavailable"}}"#
                };
                write!(socket,"HTTP/1.1 {status} Response\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            }
            requests
        });
        let ctx = Context::new(vec![rpi_ai::Message::User(
            rpi_ai::UserMessage::new("test".to_owned(), 0),
        )]);
        let (model, stream) = gateway.work_resolver()(
            "test",
            1,
            flowy_pa_harness::Depth::Standard,
        )
        .unwrap();
        let mut events = stream(
            &model,
            &ctx,
            &SimpleStreamOptions {
                session_id: Some("work/test/1".into()),
                ..SimpleStreamOptions::default()
            },
        );
        let mut done = false;
        let mut starts = 0;
        while let Some(event) = events.next().await {
            match event {
                Event::Start { .. } => starts += 1,
                Event::Done { message, .. } => {
                    assert_eq!(message.model, IDS[statuses.len() - 1]);
                    done = true;
                    break;
                }
                Event::Error { error, .. } => {
                    if statuses == [429] && body.contains("insufficient_quota")
                    {
                        println!(
                            "conflicting429Attempts={}",
                            gateway.requests()
                        );
                    }
                    if statuses == [503] && body != "unknown effect" {
                        assert_eq!(error.error_message.as_deref(), Some("503"));
                    }
                    assert_eq!(error.model, IDS[statuses.len() - 1]);
                    break;
                }
                _ => {}
            }
        }
        let requests = server.await.unwrap();
        let scenario = match (statuses, body) {
            ([503, 503, 200], _) => Some("fallback"),
            (
                [503],
                "catalog lost" | "tier lost" | "others locked" | "revoked",
            ) => Some(body),
            ([200], value) if value == broken => Some("started"),
            _ => None,
        };
        if let Some(scenario) = scenario {
            let wire = requests
                .iter()
                .map(|(_, model, status)| (model, status))
                .collect::<Vec<_>>();
            println!(
                "binding_http={}",
                json!({"scenario":scenario,"wire":wire,"starts":starts,"done":done})
            );
        }
        assert_eq!(requests.len(), statuses.len());
        assert_eq!(done, success, "{statuses:?}");
        assert_eq!(starts, usize::from(statuses.contains(&200)));
        assert_eq!(gateway.requests(), statuses.len());
        let ids = gateway
            .turn_ids()
            .into_iter()
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(ids.len(), statuses.len());
        let turns = gateway.0.turns.lock().unwrap();
        let rejected = match statuses.len() {
            3 => 3,
            2 => 1,
            _ => 0,
        };
        assert_eq!(turns.runs["work/test/1"].rejected, rejected);
        for (index, attempt) in turns.recent.iter().enumerate() {
            assert_eq!(requests[index].0, attempt.id);
            assert_eq!(requests[index].1, IDS[index]);
            assert_eq!(attempt.route, IDS[index]);
            assert_eq!(attempt.inference, turns.recent[0].inference);
            assert!(attempt.outcome.is_some());
        }
        let signal = turns.runs["work/test/1"].signal.clone();
        drop(turns);
        let run = Some(("work/test/1", &signal));
        let next = || {
            reserve(
                &gateway.0.turns,
                gateway.0.request_limit,
                IDS[statuses.len() - 1],
                run,
                "next",
            )
        };
        if statuses == [503, 503, 200] {
            assert!(
                next().is_err(),
                "both rejected routes count toward the probe budget"
            );
        }
        if statuses == [503, 200] {
            for _ in 1..flowy_pa_harness::MAX_REQUESTS {
                next().unwrap();
            }
            assert!(next().is_err());
            assert_eq!(gateway.requests(), flowy_pa_harness::MAX_REQUESTS + 1);
        }
    }
}

#[test]
fn projection_honors_the_first_authorized_route_without_guessing_vision() {
    let mut entries = catalog();
    assert_eq!(capabilities(&entries), (true, None));
    entries.cloud[0].supports_vision = Some(false);
    entries.cloud[1].supports_vision = Some(true);
    assert_eq!(capabilities(&entries), (true, Some(false)));
    entries.cloud[0].min_tier_level = 1;
    assert_eq!(capabilities(&entries), (true, Some(true)));
    entries.cloud.clear();
    assert_eq!(capabilities(&entries), (false, None));
}

#[tokio::test]
async fn revocation_invalidates_existing_streams_even_after_reauthorization() {
    let (_root, listener, gateway, models) = local_gateway();
    let stream = gateway.stream();
    let retained = gateway.clone();
    gateway.revoke();
    assert!(retained.is_revoked());
    assert!(retained.check_owner().is_err());
    let mut fresh = catalog();
    fresh.effective_model_tier = 1;
    retained.refresh_catalog(&fresh);
    *gateway.0.routes.lock().unwrap() = models;
    assert!(!retained.has_route());
    let mut events = stream(
        &gateway.model(),
        &Context::new(vec![rpi_ai::Message::User(rpi_ai::UserMessage::new(
            "test".to_owned(),
            0,
        ))]),
        &SimpleStreamOptions::default(),
    );
    assert!(matches!(events.next().await, Some(Event::Error { .. })));
    assert_eq!(gateway.requests(), 0);
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn unconfirmed_vision_does_not_send_images_to_a_text_route() {
    let (_root, listener, gateway, models) = local_gateway();
    listener.set_nonblocking(true).unwrap();
    *gateway.0.routes.lock().unwrap() = models;
    let message = serde_json::from_value(json!({
        "role":"user","timestamp":0,
        "content":[{"type":"image","mimeType":"image/png","data":"AA=="}]
    }))
    .unwrap();
    let mut events = (gateway.stream())(
        &gateway.model(),
        &Context::new(vec![message]),
        &SimpleStreamOptions::default(),
    );
    let event =
        tokio::time::timeout(Duration::from_secs(2), events.next()).await;
    assert_eq!(
        gateway.requests(),
        0,
        "image requires a confirmed vision route"
    );
    assert!(matches!(event, Ok(Some(Event::Error { .. }))));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

pub(super) fn account_with_local_billing(
    uid: i64,
) -> (tempfile::TempDir, TcpListener, Gateway) {
    let (auth, listener, mut gateway, _) = local_gateway();
    let binding = Arc::get_mut(&mut gateway.0).unwrap();
    let mut data = binding.store.load().unwrap();
    data.user_id = Some(uid);
    data.access_token = format!("fixture-{uid}");
    binding.store.save(&data).unwrap();
    binding.login = Sha256::digest(&data.access_token).into();
    binding.owner = owner_key(uid);
    binding.auth = AuthClient::new(flowy_account::Config {
        base_url: format!("http://{}", listener.local_addr().unwrap()),
        ..flowy_account::Config::default()
    });
    listener.set_nonblocking(true).unwrap();
    (auth, listener, gateway)
}

async fn unauthorized_receipt_requests(
    gateway: Gateway,
    listener: TcpListener,
    turn: String,
) -> usize {
    let mut read =
        tokio::task::spawn_blocking(move || gateway.receipts(&[turn]));
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut requests = 0;
        loop {
            match listener.accept() {
                Ok((mut socket,_)) => {
                    requests += 1;
                    socket.set_nonblocking(false).unwrap();
                    flowy_http::test_support::drain_request(&socket).unwrap();
                    write!(socket, "HTTP/1.1 403 Denied\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    if read.is_finished() {
                        let _ = (&mut read).await.unwrap();
                        return requests;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(err) => panic!("unexpected billing transport failure: {err}"),
            }
        }
    }).await.unwrap()
}
async fn prior_account_session(
    statuses: &[u16],
) -> (tempfile::TempDir, String, Vec<(String, String)>) {
    use tokio::runtime::Handle;
    let workspace = tempfile::tempdir().unwrap();
    let input = uuid::Uuid::now_v7();
    let attempts = {
        let (_auth, listener, gateway, models) = local_gateway();
        *gateway.0.routes.lock().unwrap() = models;
        let client = crate::account_client(
            gateway.clone(),
            workspace.path(),
            Handle::current(),
        )
        .unwrap();
        listener.set_nonblocking(true).unwrap();
        assert!(client.submit_once(input, "hello".to_owned()));
        let mut turns = Vec::new();
        for status in statuses {
            let mut socket =
                tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        match listener.accept() {
                            Ok((socket, _)) => break socket,
                            Err(e)
                                if e.kind()
                                    == std::io::ErrorKind::WouldBlock =>
                            {
                                tokio::time::sleep(Duration::from_millis(10))
                                    .await;
                            }
                            Err(err) => {
                                panic!("unexpected loopback failure: {err}")
                            }
                        }
                    }
                })
                .await
                .unwrap();
            socket.set_nonblocking(false).unwrap();
            turns.push(read_attempt(&socket));
            let body = match status {
                403 => "",
                503 => r#"{"error":{"code":"model_unavailable"}}"#,
                200 => {
                    "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                }
                _ => unreachable!(),
            };
            write!(socket, "HTTP/1.1 {status} Response\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
        assert!(gateway.wait_for_idle(Duration::from_secs(10)));
        assert_eq!(
            gateway.turn_ids(),
            turns.iter().map(|pair| pair.0.clone()).collect::<Vec<_>>()
        );
        assert_eq!(gateway.requests(), statuses.len());
        drop(client);
        turns
    };
    let snapshot = closed_snapshot(workspace.path()).await;
    assert!(snapshot.messages.iter().any(|m| m.id == input.to_string()));
    (workspace, input.to_string(), attempts)
}

pub(crate) async fn closed_snapshot(
    workspace: &Path,
) -> flowy_pa_harness::Snapshot {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(snapshot) =
                Harness::read_snapshot(workspace, "local-workspace")
            {
                break snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("workspace not released")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_account_cannot_query_a_prior_turn() {
    use tokio::runtime::Handle;
    let (workspace, input, mut attempts) = prior_account_session(&[403]).await;
    let attempt = attempts.remove(0).0;
    let (_auth, listener, other) = account_with_local_billing(2);
    let _session = crate::account_client(
        other.clone(),
        workspace.path(),
        Handle::current(),
    )
    .unwrap();
    assert_eq!(other.requests(), 0);
    assert_eq!(other.reserved_attempts_for_input(&input).unwrap(), 0);
    let requests =
        unauthorized_receipt_requests(other, listener, attempt).await;
    println!("otherAccountReceiptRequests={requests}");
    assert_eq!(
        requests, 0,
        "a prior account receipt must not trigger a lookup"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_preserves_only_the_previous_inputs_reservations() {
    for statuses in [&[403][..], &[503, 200]] {
        let (workspace, input, turns) = prior_account_session(statuses).await;
        let (_auth, listener, same_user, _) = local_gateway();
        let _session = crate::account_client(
            same_user.clone(),
            workspace.path(),
            tokio::runtime::Handle::current(),
        )
        .unwrap();
        assert_eq!(same_user.requests(), 0);
        assert!(same_user.turn_ids().is_empty());
        let restored = same_user.recorded_attempts(&input).unwrap();
        assert_eq!(
            restored.len(),
            turns.len(),
            "lookup after same-account restart"
        );
        for (attempt, (id, route)) in restored.iter().zip(turns) {
            assert_eq!(attempt.turn_id, id);
            assert_eq!(attempt.route, route);
            assert_eq!(attempt.inference, restored[0].inference);
            assert_eq!(attempt.session, format!("chat/{input}"));
            assert!(attempt.reserved_at_ms > 0);
        }
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        same_user.revoke();
        assert!(same_user.reserved_attempts_for_input(&input).is_err());
    }
}

#[test]
fn session_gate_binding_must_match_the_current_session_and_default_service() {
    let (root, _listener, gateway, _) = local_gateway();
    let mut session = gateway.0.store.load().unwrap();
    let service = AuthClient::new(flowy_account::Config {
        base_url: DEFAULT_BASE_URL.to_owned(),
        channel: DEFAULT_CHANNEL.to_owned(),
        app: DEFAULT_APP.to_owned(),
        invite_code: String::new(),
    });
    let bound =
        Gateway::for_session(&service, root.path(), &session, &catalog())
            .unwrap();
    assert!(bound.has_route());
    assert_eq!(bound.requests(), 0);
    let foreign = AuthClient::new(flowy_account::Config {
        base_url: "https://example.invalid".into(),
        ..service.config().clone()
    });
    assert!(
        Gateway::for_session(&foreign, root.path(), &session, &catalog())
            .is_err()
    );
    session.user_id = Some(2);
    assert!(
        Gateway::for_session(&service, root.path(), &session, &catalog())
            .is_err()
    );
    session.user_id = Some(1);
    session.access_token = "fixture-replaced".into();
    assert!(
        Gateway::for_session(&service, root.path(), &session, &catalog())
            .is_err()
    );
}

#[tokio::test]
async fn main_stream_must_reject_an_unbound_work_before_reservation() {
    let (_root, listener, gateway, models) = local_gateway();
    listener.set_nonblocking(true).unwrap();
    *gateway.0.routes.lock().unwrap() = models;
    let task = uuid::Uuid::now_v7();
    let mut events = (gateway.stream())(
        &gateway.model(),
        &Context::new(vec![rpi_ai::Message::User(rpi_ai::UserMessage::new(
            "work".to_string(),
            0,
        ))]),
        &SimpleStreamOptions {
            session_id: Some(format!("work/{task}/1")),
            ..Default::default()
        },
    );
    let event =
        tokio::time::timeout(Duration::from_secs(1), events.next()).await;
    println!("unboundWorkAttempts={}", gateway.requests());
    assert_eq!(gateway.requests(), 0);
    assert!(matches!(event, Ok(Some(Event::Error { .. }))));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_existing_work_stream_cannot_be_reused_for_a_different_task_or_revision()
 {
    let (_root, listener, gateway, models) = local_gateway();
    listener.set_nonblocking(true).unwrap();
    *gateway.0.routes.lock().unwrap() = models;
    let task = uuid::Uuid::now_v7();
    let other = uuid::Uuid::now_v7();
    let (model, stream) = gateway.work_resolver()(
        &task.to_string(),
        1,
        flowy_pa_harness::Depth::Quick,
    )
    .unwrap();
    // Confirm that this exact model and stream are live on the first work item.
    let mut initial = stream(
        &model,
        &Context::new(vec![rpi_ai::Message::User(rpi_ai::UserMessage::new(
            "work".to_string(),
            0,
        ))]),
        &SimpleStreamOptions {
            session_id: Some(format!("work/{task}/1")),
            ..Default::default()
        },
    );
    let mut socket = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    tokio::time::sleep(Duration::from_millis(5)).await
                }
                Err(err) => {
                    panic!("failed to receive the authorized work: {err}")
                }
            }
        }
    })
    .await
    .unwrap();
    socket.set_nonblocking(false).unwrap();
    let (_, id) = read_attempt(&socket);
    assert_eq!(id, IDS[0]);
    write!(socket,"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    assert!(matches!(initial.next().await, Some(Event::Error { .. })));
    assert_eq!(gateway.requests(), 1);
    for session in [
        format!("work/{other}/1"),
        format!("work/{task}/2"),
        format!("chat/{task}"),
    ] {
        let mut events = stream(
            &model,
            &Context::new(vec![rpi_ai::Message::User(
                rpi_ai::UserMessage::new("work".to_string(), 0),
            )]),
            &SimpleStreamOptions {
                session_id: Some(session),
                ..Default::default()
            },
        );
        let event =
            tokio::time::timeout(Duration::from_secs(1), events.next()).await;
        println!("wrongTargetAttempts={}", gateway.requests() - 1);
        assert_eq!(
            gateway.requests(),
            1,
            "wrong identity reached a billable stream"
        );
        assert!(matches!(event, Ok(Some(Event::Error { .. }))));
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[tokio::test]
async fn a_bound_work_stops_when_same_id_loses_its_required_level() {
    let (_auth, listener, gateway, models) = local_gateway();
    let endpoint = models[0].base_url.clone();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    let task = uuid::Uuid::now_v7().to_string();
    let resolve = gateway.work_resolver();
    let (model, stream) =
        resolve(&task, 1, flowy_pa_harness::Depth::Deep).unwrap();
    gateway.refresh_catalog(&catalog());
    for model in gateway.0.routes.lock().unwrap().iter_mut() {
        model.base_url.clone_from(&endpoint);
    }
    let mut events = stream(
        &model,
        &Context::new(vec![rpi_ai::Message::User(rpi_ai::UserMessage::new(
            "continuation".to_owned(),
            0,
        ))]),
        &SimpleStreamOptions {
            session_id: Some(format!("work/{task}/1")),
            ..Default::default()
        },
    );
    let event =
        tokio::time::timeout(Duration::from_secs(1), events.next()).await;
    assert_eq!(gateway.requests(), 0);
    assert!(matches!(event, Ok(Some(Event::Error { .. }))));
    assert!(resolve(&task, 2, flowy_pa_harness::Depth::Quick).is_err());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

async fn finish_exact_work_stream(
    mut events: rpi_ai::AssistantMessageEventStream,
) -> Result<AssistantMessage, Box<AssistantMessage>> {
    let mut terminal = None;
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(event) = events.next().await {
            match event {
                Event::Done { message, .. } => terminal = Some(Ok(message)),
                Event::Error { error, .. } => {
                    terminal = Some(Err(Box::new(error)))
                }
                _ => {}
            }
        }
    })
    .await
    .expect("stream did not terminate");
    terminal.expect("missing terminal event")
}

#[tokio::test]
async fn exact_work_pins_outbound_across_tool_turns_without_fallback_or_affecting_defaults()
 {
    use super::work_tests::{receive, respond};
    const DONE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let (_auth, listener, gateway) = routed_loopback();
    let task = uuid::Uuid::now_v7().to_string();
    let session = format!("work/{task}/1");
    let signal = tokio_util::sync::CancellationToken::new();

    let (model, stream) = gateway
        .resolve_work(&task, 1, flowy_pa_harness::Depth::Standard, Some(IDS[1]))
        .unwrap();
    assert_eq!(model.id, IDS[1]);
    assert_eq!(gateway.model().id, IDS[0]);
    assert_eq!(
        gateway
            .0
            .routes
            .lock()
            .unwrap()
            .iter()
            .map(|route| route.id.as_str())
            .collect::<Vec<_>>(),
        IDS
    );

    let mut ctx = Context::new(vec![rpi_ai::Message::User(
        rpi_ai::UserMessage::new("inspect".to_owned(), 0),
    )]);
    ctx.tools.push(rpi_ai::Tool {
        name: "read".into(),
        description: String::new(),
        parameters: json!({"type":"object"}).into(),
        constrained_sampling: None,
    });
    let options = SimpleStreamOptions {
        session_id: Some(session.clone()),
        signal,
        ..SimpleStreamOptions::default()
    };

    let turn1 = stream(&model, &ctx, &options);
    let (socket1, id1, payload1) = receive(&listener).await;
    assert_eq!(payload1["model"], IDS[1]);
    let tool = json!({"index":0,"id":"call-1","type":"function","function":{"name":"read","arguments":"{}"}});
    let tool_chunk = json!({"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[tool]},"finish_reason":"tool_calls"}]});
    respond(
        socket1,
        200,
        &format!("data: {tool_chunk}\n\ndata: [DONE]\n\n"),
    );
    let first_reply = finish_exact_work_stream(turn1)
        .await
        .expect("turn 1 should complete");
    assert_eq!(first_reply.model, IDS[1]);
    assert!(first_reply.content.iter().any(|block| {
        matches!(block, rpi_ai::Content::ToolCall(call) if call.name == "read")
    }));

    let tool_result: rpi_ai::Message = serde_json::from_value(json!({
        "role": "toolResult",
        "toolCallId": "call-1",
        "toolName": "read",
        "timestamp": 1,
        "isError": false,
        "content": [{"type": "text", "text": "ok"}]
    }))
    .unwrap();
    ctx.messages
        .push(rpi_ai::Message::Assistant(Box::new(first_reply)));
    ctx.messages.push(tool_result);
    let turn2 = stream(&model, &ctx, &options);
    let (socket2, id2, payload2) = receive(&listener).await;
    assert_eq!(payload2["model"], IDS[1]);
    assert_ne!(id1, id2);
    respond(socket2, 200, DONE);
    let final_reply = finish_exact_work_stream(turn2)
        .await
        .expect("tool continuation should complete");
    assert_eq!(final_reply.model, IDS[1]);
    assert_eq!(gateway.requests(), 2);
    {
        let turns = gateway.0.turns.lock().unwrap();
        assert_eq!(turns.runs[session.as_str()].requests, 2);
        assert_eq!(turns.runs[session.as_str()].rejected, 0);
        assert_eq!(turns.recent.len(), 2);
        for (attempt, turn_id) in turns.recent.iter().zip([id1, id2]) {
            assert_eq!(attempt.id, turn_id);
            assert_eq!(attempt.route, IDS[1]);
            assert_eq!(
                attempt.outcome.as_ref().and_then(|v| v["lane"].as_str()),
                Some("work")
            );
        }
    }

    let fail_session = format!("work/{task}/2");
    let (fail_model, fail_stream) = gateway
        .resolve_work(&task, 2, flowy_pa_harness::Depth::Deep, Some(IDS[1]))
        .unwrap();
    let plain_ctx = Context::new(vec![rpi_ai::Message::User(
        rpi_ai::UserMessage::new("retry-check".to_owned(), 0),
    )]);
    let failed = fail_stream(
        &fail_model,
        &plain_ctx,
        &SimpleStreamOptions {
            session_id: Some(fail_session.clone()),
            ..SimpleStreamOptions::default()
        },
    );
    let (socket3, _, payload3) = receive(&listener).await;
    assert_eq!(payload3["model"], IDS[1]);
    respond(socket3, 503, r#"{"error":{"code":"model_unavailable"}}"#);
    let error = finish_exact_work_stream(failed)
        .await
        .expect_err("pinned B failure must not fall back");
    assert_eq!(error.model, IDS[1]);
    assert_eq!(error.error_message.as_deref(), Some("503"));
    assert_eq!(gateway.requests(), 3);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    {
        let turns = gateway.0.turns.lock().unwrap();
        assert_eq!(turns.runs[fail_session.as_str()].rejected, 0);
        let latest = turns.recent.back().unwrap();
        assert_eq!(latest.route, IDS[1]);
        assert_eq!(
            latest.outcome,
            Some(json!({"error": "503", "before_start": true}))
        );
    }

    let default_session = format!("work/{task}/3");
    let (default_model, default_stream) =
        gateway.work_resolver()(&task, 3, flowy_pa_harness::Depth::Standard)
            .unwrap();
    assert_eq!(default_model.id, IDS[0]);
    let default_events = default_stream(
        &default_model,
        &plain_ctx,
        &SimpleStreamOptions {
            session_id: Some(default_session.clone()),
            ..SimpleStreamOptions::default()
        },
    );
    for expected in [IDS[0], IDS[1]] {
        let (socket, _, payload) = receive(&listener).await;
        assert_eq!(payload["model"], expected);
        respond(socket, 503, r#"{"error":{"code":"model_unavailable"}}"#);
    }
    let (socket_c, _, payload_c) = receive(&listener).await;
    assert_eq!(payload_c["model"], IDS[2]);
    respond(socket_c, 200, DONE);
    let default_reply = finish_exact_work_stream(default_events)
        .await
        .expect("default work should fall back to C");
    assert_eq!(default_reply.model, IDS[2]);
    assert_eq!(
        gateway.0.turns.lock().unwrap().runs[default_session.as_str()].rejected,
        3
    );

    let main_session = format!("chat/{}", uuid::Uuid::now_v7());
    let main_events = gateway.stream()(
        &gateway.model(),
        &plain_ctx,
        &SimpleStreamOptions {
            session_id: Some(main_session.clone()),
            ..SimpleStreamOptions::default()
        },
    );
    let (main_a, _, main_payload_a) = receive(&listener).await;
    assert_eq!(main_payload_a["model"], IDS[0]);
    respond(main_a, 503, r#"{"error":{"code":"model_unavailable"}}"#);
    let (main_b, _, main_payload_b) = receive(&listener).await;
    assert_eq!(main_payload_b["model"], IDS[1]);
    respond(main_b, 200, DONE);
    let main_reply = finish_exact_work_stream(main_events)
        .await
        .expect("main stream should fall back to B");
    assert_eq!(main_reply.model, IDS[1]);
    assert_eq!(
        gateway.0.turns.lock().unwrap().runs[main_session.as_str()].rejected,
        1
    );
    assert_eq!(gateway.requests(), 8);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn exact_work_rejects_invalid_ids_revocation_and_catalog_loss_without_outbound()
 {
    use super::work_tests::{receive, respond};
    let (_auth, listener, gateway, models) = local_gateway();
    let endpoint = models[0].base_url.clone();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    let task = uuid::Uuid::now_v7().to_string();

    for bad in [
        "",
        "auto",
        "AIPC-auto",
        "qwen3.8-flash",
        "deepseek-v4.1-flash",
        " AIPC-qwen3.8-flash",
        "AIPC-qwen3.8-flash ",
        "aipc-qwen3.8-flash",
        "AIPC-fake-secret-991",
    ] {
        let err = gateway
            .resolve_work(
                &task,
                1,
                flowy_pa_harness::Depth::Standard,
                Some(bad),
            )
            .err()
            .expect("invalid exact model must be rejected");
        if !bad.is_empty() {
            assert!(!err.contains(bad), "error leaked requested id: {err}");
        }
        for id in IDS {
            assert!(!err.contains(id), "error leaked catalog id: {err}");
        }
    }

    let extra = Model::new(
        "AIPC-extra",
        "AIPC-extra",
        Api::OpenaiCompletions,
        "flowy",
        endpoint.as_str(),
    );
    gateway.0.routes.lock().unwrap().push(extra);
    assert!(
        gateway
            .resolve_work(
                &task,
                1,
                flowy_pa_harness::Depth::Standard,
                Some("AIPC-extra"),
            )
            .is_err()
    );

    let mut b_locked = catalog();
    b_locked.effective_model_tier = 1;
    b_locked.cloud[1].min_tier_level = 2;
    gateway.refresh_catalog(&b_locked);
    for route in gateway.0.routes.lock().unwrap().iter_mut() {
        route.base_url.clone_from(&endpoint);
    }
    assert!(gateway.has_route());
    let locked_err = gateway
        .resolve_work(&task, 1, flowy_pa_harness::Depth::Standard, Some(IDS[1]))
        .err()
        .expect("tier-locked B must be rejected");
    assert!(!locked_err.contains(IDS[1]));

    let mut without_b = catalog();
    without_b.effective_model_tier = 1;
    without_b.cloud.retain(|entry| entry.id != IDS[1]);
    gateway.refresh_catalog(&without_b);
    for route in gateway.0.routes.lock().unwrap().iter_mut() {
        route.base_url.clone_from(&endpoint);
    }
    assert!(gateway.has_route());
    assert!(
        gateway
            .resolve_work(
                &task,
                1,
                flowy_pa_harness::Depth::Standard,
                Some(IDS[1]),
            )
            .is_err()
    );
    assert_eq!(gateway.requests(), 0);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    let mut granted = catalog();
    granted.effective_model_tier = 1;
    gateway.refresh_catalog(&granted);
    for route in gateway.0.routes.lock().unwrap().iter_mut() {
        route.base_url.clone_from(&endpoint);
    }
    let session = format!("work/{task}/1");
    let signal = tokio_util::sync::CancellationToken::new();
    let (model, stream) = gateway
        .resolve_work(&task, 1, flowy_pa_harness::Depth::Standard, Some(IDS[1]))
        .unwrap();
    let mut ctx = Context::new(vec![rpi_ai::Message::User(
        rpi_ai::UserMessage::new("step1".to_owned(), 0),
    )]);
    ctx.tools.push(rpi_ai::Tool {
        name: "read".into(),
        description: String::new(),
        parameters: json!({"type":"object"}).into(),
        constrained_sampling: None,
    });
    let options = SimpleStreamOptions {
        session_id: Some(session),
        signal,
        ..SimpleStreamOptions::default()
    };
    let turn1 = stream(&model, &ctx, &options);
    let (socket1, _, payload1) = receive(&listener).await;
    assert_eq!(payload1["model"], IDS[1]);
    let tool = json!({"index":0,"id":"call-1","type":"function","function":{"name":"read","arguments":"{}"}});
    let tool_chunk = json!({"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[tool]},"finish_reason":"tool_calls"}]});
    respond(
        socket1,
        200,
        &format!("data: {tool_chunk}\n\ndata: [DONE]\n\n"),
    );
    let first_reply = finish_exact_work_stream(turn1)
        .await
        .expect("turn 1 should complete");

    gateway.refresh_catalog(&without_b);
    for route in gateway.0.routes.lock().unwrap().iter_mut() {
        route.base_url.clone_from(&endpoint);
    }
    assert!(gateway.has_route());
    let tool_result: rpi_ai::Message = serde_json::from_value(json!({
        "role": "toolResult",
        "toolCallId": "call-1",
        "toolName": "read",
        "timestamp": 1,
        "isError": false,
        "content": [{"type": "text", "text": "ok"}]
    }))
    .unwrap();
    ctx.messages
        .push(rpi_ai::Message::Assistant(Box::new(first_reply)));
    ctx.messages.push(tool_result);
    let turn2 = stream(&model, &ctx, &options);
    assert!(finish_exact_work_stream(turn2).await.is_err());
    assert_eq!(gateway.requests(), 1);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    let (_auth2, listener2, revoked, models2) = local_gateway();
    let endpoint2 = models2[0].base_url.clone();
    *revoked.0.routes.lock().unwrap() = models2.clone();
    listener2.set_nonblocking(true).unwrap();
    let (revoked_model, revoked_stream) = revoked
        .resolve_work(&task, 2, flowy_pa_harness::Depth::Quick, Some(IDS[1]))
        .unwrap();
    revoked.revoke();
    assert!(
        revoked
            .resolve_work(
                &task,
                3,
                flowy_pa_harness::Depth::Quick,
                Some(IDS[1]),
            )
            .is_err()
    );
    revoked.refresh_catalog(&granted);
    *revoked.0.routes.lock().unwrap() = models2;
    for route in revoked.0.routes.lock().unwrap().iter_mut() {
        route.base_url.clone_from(&endpoint2);
    }
    let denied = revoked_stream(
        &revoked_model,
        &Context::new(vec![rpi_ai::Message::User(rpi_ai::UserMessage::new(
            "revoked".to_owned(),
            0,
        ))]),
        &SimpleStreamOptions {
            session_id: Some(format!("work/{task}/2")),
            ..SimpleStreamOptions::default()
        },
    );
    assert!(finish_exact_work_stream(denied).await.is_err());
    assert_eq!(revoked.requests(), 0);
    assert_eq!(
        listener2.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    let (_auth3, listener3, lost) = routed_loopback();
    let (lost_model, lost_stream) = lost
        .resolve_work(&task, 4, flowy_pa_harness::Depth::Quick, Some(IDS[1]))
        .unwrap();
    lost.0.store.clear().unwrap();
    let lost_events = lost_stream(
        &lost_model,
        &Context::new(vec![rpi_ai::Message::User(rpi_ai::UserMessage::new(
            "lost-session".to_owned(),
            0,
        ))]),
        &SimpleStreamOptions {
            session_id: Some(format!("work/{task}/4")),
            ..SimpleStreamOptions::default()
        },
    );
    assert!(finish_exact_work_stream(lost_events).await.is_err());
    assert!(lost.is_revoked());
    assert_eq!(lost.requests(), 0);
    assert_eq!(
        listener3.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn exact_work_blocks_unsupported_vision_wrong_session_and_stale_generation()
 {
    use super::work_tests::{receive, respond};
    const DONE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let (_auth, listener, gateway, mut models) = local_gateway();
    models[0].input.push(InputModality::Image);
    models[2].input.push(InputModality::Image);
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();

    let task = uuid::Uuid::now_v7().to_string();
    let other = uuid::Uuid::now_v7().to_string();
    let session = format!("work/{task}/1");
    let (model_b, stream_b) = gateway
        .resolve_work(&task, 1, flowy_pa_harness::Depth::Standard, Some(IDS[1]))
        .unwrap();
    assert_eq!(model_b.id, IDS[1]);

    let image_message: rpi_ai::Message = serde_json::from_value(json!({
        "role": "user",
        "timestamp": 0,
        "content": [{"type": "image", "mimeType": "image/png", "data": "AA=="}]
    }))
    .unwrap();
    let image_events = stream_b(
        &model_b,
        &Context::new(vec![image_message]),
        &SimpleStreamOptions {
            session_id: Some(session.clone()),
            ..SimpleStreamOptions::default()
        },
    );
    assert!(finish_exact_work_stream(image_events).await.is_err());
    assert_eq!(gateway.requests(), 0);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    let text_ctx = Context::new(vec![rpi_ai::Message::User(
        rpi_ai::UserMessage::new("work".to_owned(), 0),
    )]);
    for bad_session in [
        None,
        Some(format!("work/{other}/1")),
        Some(format!("work/{task}/2")),
        Some(format!("chat/{task}")),
    ] {
        let bad = stream_b(
            &model_b,
            &text_ctx,
            &SimpleStreamOptions {
                session_id: bad_session,
                ..SimpleStreamOptions::default()
            },
        );
        assert!(finish_exact_work_stream(bad).await.is_err());
    }
    let wrong_model = stream_b(
        &gateway.model(),
        &text_ctx,
        &SimpleStreamOptions {
            session_id: Some(session.clone()),
            ..SimpleStreamOptions::default()
        },
    );
    assert!(finish_exact_work_stream(wrong_model).await.is_err());
    let wrong_main = gateway.stream()(
        &model_b,
        &text_ctx,
        &SimpleStreamOptions {
            session_id: Some(format!("chat/{task}")),
            ..SimpleStreamOptions::default()
        },
    );
    assert!(finish_exact_work_stream(wrong_main).await.is_err());
    assert_eq!(gateway.requests(), 0);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    let active = Arc::new(AtomicBool::new(true));
    let recorded = Arc::new(Mutex::new(Vec::<AttemptRef>::new()));
    let active_guard = Arc::clone(&active);
    let recorded_sink = Arc::clone(&recorded);
    let expected_session = session.clone();
    assert!(
        gateway
            .0
            .attempts
            .set(WorkspaceAttempts {
                current: Arc::new(move |id| {
                    if id == expected_session.as_str()
                        && active_guard.load(Ordering::Acquire)
                    {
                        Ok(())
                    } else {
                        Err("superseded".into())
                    }
                }),
                record: Arc::new(move |attempt| {
                    recorded_sink.lock().unwrap().push(attempt);
                    Ok(())
                }),
                lookup: Arc::new(|_, _| Ok(Vec::new())),
            })
            .is_ok()
    );

    let live_events = stream_b(
        &model_b,
        &text_ctx,
        &SimpleStreamOptions {
            session_id: Some(session.clone()),
            ..SimpleStreamOptions::default()
        },
    );
    let (socket, turn_id, payload) = receive(&listener).await;
    assert_eq!(payload["model"], IDS[1]);
    respond(socket, 200, DONE);
    let live_reply = finish_exact_work_stream(live_events)
        .await
        .expect("active exact work should succeed");
    assert_eq!(live_reply.model, IDS[1]);
    {
        let rows = recorded.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].route, IDS[1]);
        assert_eq!(rows[0].session, session);
        assert_eq!(rows[0].turn_id, turn_id);
    }

    active.store(false, Ordering::Release);
    let stale_events = stream_b(
        &model_b,
        &text_ctx,
        &SimpleStreamOptions {
            session_id: Some(session),
            ..SimpleStreamOptions::default()
        },
    );
    assert!(finish_exact_work_stream(stale_events).await.is_err());
    assert_eq!(gateway.requests(), 1);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn losing_authority_in_the_attempt_recorder_never_starts_transport() {
    let (_auth, listener, gateway, models) = local_gateway();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    let id = uuid::Uuid::now_v7().to_string();
    let session = format!("work/{id}/1");
    let (m, stream) = gateway
        .resolve_work(&id, 1, flowy_pa_harness::Depth::Standard, Some(IDS[1]))
        .unwrap();
    let valid = Arc::new(AtomicBool::new(true));
    let guard = valid.clone();
    let sink = valid.clone();
    assert!(
        gateway
            .0
            .attempts
            .set(WorkspaceAttempts {
                current: Arc::new(move |_| if guard.load(Ordering::Acquire) {
                    Ok(())
                } else {
                    Err("revoked".into())
                }),
                record: Arc::new(move |_| {
                    sink.store(false, Ordering::Release);
                    Ok(())
                }),
                lookup: Arc::new(|_, _| Ok(Vec::new())),
            })
            .is_ok()
    );
    let events = stream(
        &m,
        &Context::new(vec![rpi_ai::Message::User(rpi_ai::UserMessage::new(
            "work".to_owned(),
            0,
        ))]),
        &SimpleStreamOptions {
            session_id: Some(session),
            ..Default::default()
        },
    );
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        finish_exact_work_stream(events),
    )
    .await;
    assert!(!valid.load(Ordering::Acquire));
    assert!(
        listener.accept().is_err(),
        "transport started after registration lost authority"
    );
    assert!(matches!(result, Ok(Err(_))));
}
