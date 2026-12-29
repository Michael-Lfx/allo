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

// Real Pi adapter, loopback HTTP only. The credentials and all server data are synthetic.
#[tokio::test]
async fn gateway_retries_only_a_rejected_inference_before_start() {
    let ok = "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let broken = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\ndata: {\"error\":{\"message\":\"http error 503: down\"}}\n\n";
    for (statuses, body, success) in [
        (&[200][..], ok, true),
        (&[503, 200], ok, true),
        (&[502, 503, 200], ok, true),
        (&[503, 502, 503], "", false),
        (&[401], "", false),
        (&[403], "", false),
        (&[429], "", false),
        (&[200], broken, false),
        (
            &[200],
            "data: {\"error\":{\"message\":\"http error 503: {\\\"error\\\":{\\\"code\\\":\\\"model_unavailable\\\"}}\"}}\n\n",
            false,
        ),
    ] {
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
            routes: Mutex::default(),
            probe_limit: None,
            turns: Mutex::default(),
            streams: Arc::default(),
        }));
        let mut one = catalog();
        one.cloud.retain(|m| m.id == ROUTE);
        gateway.refresh_catalog(&one);
        assert_eq!(gateway.0.routes.lock().unwrap()[0].id, ROUTE);
        gateway.refresh_catalog(&AvailableModels::default());
        assert!(!gateway.has_route());
        gateway.refresh_catalog(&catalog());
        assert_eq!(gateway.0.routes.lock().unwrap()[0].id, IDS[0]);
        *gateway.0.routes.lock().unwrap() = models;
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
                let reply = if status == 429 {
                    "quota"
                } else if status == 200 {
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
