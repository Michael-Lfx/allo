use super::*;
use flowy_account::CloudModel;
use std::{io::Write, net::TcpListener};

const IDS: [&str; 3] =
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
    (turn.unwrap(), value["model"].as_str().unwrap().to_owned())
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
        priority: &IDS,
        required_level: 1,
        routes: Mutex::default(),
        probe_limit: None,
        turns: Mutex::default(),
        streams: Arc::default(),
    }));
    (root, listener, gateway, models)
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
        let (_root, listener, gateway, models) = local_gateway();
        *gateway.0.routes.lock().unwrap() = models;
        let account = gateway.clone();
        let server = tokio::task::spawn_blocking(move || {
            listener.set_nonblocking(true).unwrap();
            let until = std::time::Instant::now() + Duration::from_secs(10);
            let mut requests = Vec::new();
            for &status in statuses {
                let mut socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                && std::time::Instant::now() < until =>
                        {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(e) => panic!("expected a request: {e}"),
                    }
                };
                socket.set_nonblocking(false).unwrap();
                requests.push(read_attempt(&socket));
                if statuses == [503] {
                    let mut latest = catalog();
                    match body {
                        "catalog lost" => latest.cloud.clear(),
                        "tier lost" => (),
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
        let mut events = (gateway.stream())(
            &gateway.model(),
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
