use super::*;
use crate::gateway::routing_tests::routed_loopback;

async fn signed_in(
    root: &Path,
    account: &TcpListener,
    synthetic_grants: bool,
) -> (Arc<PaIpc>, Value) {
    let config = Config {
        base_url: format!("http://{}", account.local_addr().unwrap()),
        channel: String::new(),
        app: String::new(),
        invite_code: String::new(),
    };
    let mut pa = PaIpc::with_auth(root.to_owned(), AuthClient::new(config));
    let gate = Arc::get_mut(&mut pa.gate).unwrap();
    gate.store
        .save(&Session {
            access_token: "test-auth-key".into(),
            email: "test@example.test".into(),
            user_id: Some(1),
            display_name: "Synthetic".into(),
        })
        .unwrap();
    if synthetic_grants {
        // Only the deterministic in-process stream receives these catalogs.
        gate.workspace.catalog = |auth, token| {
            let mut catalog = auth.available_models(token)?;
            for entry in &mut catalog.cloud {
                entry.endpoint =
                    format!("{}/v1", flowy_account::DEFAULT_BASE_URL);
            }
            Ok(catalog)
        };
    }
    let epoch = confirm(&pa, account).await;
    (Arc::new(pa), epoch)
}

fn catalog_reply(socket: std::net::TcpStream, tier: Option<i64>) {
    let endpoint = format!("http://{}/v1", socket.local_addr().unwrap());
    let body = match tier {
        Some(level) => json!({"code":200,"data":{
            "cloud":[{"id":"AIPC-deepseek-v4.1-flash","minTierLevel":1,"endpoint":endpoint}],
            "effectiveModelTier":level
        }}),
        None => json!({"code":502}),
    };
    reply_account(socket, body);
}

fn fetch(pa: &Arc<PaIpc>, epoch: &Value) -> tokio::task::JoinHandle<Value> {
    let pa = pa.clone();
    let query = request(epoch, json!({"taskId":null}));
    tokio::spawn(
        async move { data(pa.pa_capabilities_get(query).await.unwrap()) },
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn capabilities_withdraw_a_live_route_before_its_fallback() {
    for (tier, state) in [(Some(0), "denied"), (None, "unknown")] {
        let (root, wire, gateway) = routed_loopback();
        let account = TcpListener::bind("127.0.0.1:0").unwrap();
        let history = root.path().join("history");
        let (pa, epoch) = signed_in(&history, &account, false).await;
        let active = pa
            .gate
            .install(epoch.as_str().unwrap(), || {
                Running::open(gateway.clone(), &history)
            })
            .unwrap_or_else(|_| panic!("failed to install loopback"));
        let source = active.harness.submit("draft").unwrap();
        let mut held = account_request(&wire).await.unwrap();
        assert_eq!(gateway.requests(), 1);
        let query = fetch(&pa, &epoch);
        catalog_reply(account_request(&account).await.unwrap(), tier);
        let view = query.await.unwrap();
        assert_eq!(view["features"]["text"]["state"], state);
        let error = r#"{"error":{"code":"model_unavailable"}}"#;
        write!(held,"HTTP/1.1 503 Unavailable\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",error.len(),error).unwrap();
        drop(held);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let rows = active.harness.snapshot().unwrap().messages;
                if gateway.requests() > 1
                    || rows.iter().any(|m| {
                        m.id == source
                            && !matches!(
                                m.status.as_str(),
                                "queued" | "running"
                            )
                    })
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(8)).await;
            }
        })
        .await
        .unwrap();
        eprintln!(
            "capability_withdrawal {state} requests={} route={}",
            gateway.requests(),
            gateway.has_route()
        );
        assert_eq!((gateway.requests(), gateway.has_route()), (1, false));
        assert_eq!(
            wire.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn older_submit_cannot_restore_a_grant_after_a_newer_catalog() {
    for (tier, state, accepted) in [
        (Some(0), "denied", false),
        (None, "unknown", false),
        (Some(1), "available", true),
    ] {
        let (root, wire, gateway) = routed_loopback();
        let account = TcpListener::bind("127.0.0.1:0").unwrap();
        let history = root.path().join("history");
        let (pa, epoch) = signed_in(&history, &account, true).await;
        let (model, stream) = crate::fixture::sample();
        let harness = Harness::open(&history, OWNER, model, stream).unwrap();
        let active = pa
            .gate
            .install(epoch.as_str().unwrap(), || {
                Ok(Running {
                    gateway: gateway.clone(),
                    harness,
                })
            })
            .unwrap_or_else(|_| panic!("failed to install test session"));
        let first = input("test earlier submission");
        let submit = {
            let call = request(&epoch, first.clone());
            let pa = pa.clone();
            tokio::spawn(async move { pa.pa_input_submit(call).await.unwrap() })
        };
        let held = account_request(&account).await.unwrap();
        let query = fetch(&pa, &epoch);
        catalog_reply(account_request(&account).await.unwrap(), tier);
        let caps = query.await.unwrap();
        assert_eq!(caps["features"]["text"]["state"], state);
        assert!(
            pa.pa_snapshot_get(request(&epoch, json!({})))
                .await
                .unwrap()["ok"]
                == true
        );
        catalog_reply(held, Some(1));
        let result = submit.await.unwrap();
        let saved = active
            .harness
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .any(|m| first["inputId"] == m.id);
        eprintln!(
            "catalog_reordered {state} saved={saved} active={}",
            gateway.has_route()
        );
        assert_eq!(
            (result["ok"] == true, saved, gateway.has_route()),
            (accepted, accepted, accepted)
        );
        assert_eq!(gateway.requests(), 0);
        assert_eq!(
            wire.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}
