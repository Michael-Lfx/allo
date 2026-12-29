use serde_json::{Value, json};
use tauri::{
    Manager, WebviewWindow, WebviewWindowBuilder,
    ipc::{CallbackFn, InvokeBody},
    test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder},
    webview::InvokeRequest,
};

fn invoke(
    window: &WebviewWindow<MockRuntime>,
    command: &str,
    request: Value,
) -> Result<Value, Value> {
    let url = if cfg!(windows) {
        "http://tauri.localhost"
    } else {
        "tauri://localhost"
    };
    invoke_from(window, url, command, request)
}

fn invoke_from(
    window: &WebviewWindow<MockRuntime>,
    url: &str,
    command: &str,
    request: Value,
) -> Result<Value, Value> {
    let result = get_ipc_response(
        window,
        InvokeRequest {
            cmd: command.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: url.parse().unwrap(),
            body: InvokeBody::Json(json!({"request": request})),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.into(),
        },
    )?;
    Ok(result.deserialize().unwrap())
}

fn guest() -> (
    tempfile::TempDir,
    tauri::App<MockRuntime>,
    WebviewWindow<MockRuntime>,
) {
    let root = tempfile::tempdir().unwrap();
    let host = super::Host::open(root.path().to_owned()).unwrap();
    let app = super::commands(mock_builder())
        .manage(host)
        .build(tauri::generate_context!())
        .unwrap();
    let main = super::open_main(app.handle()).unwrap();
    (root, app, main)
}

#[test]
fn cold_start_requires_login() {
    let (_root, _app, main) = guest();
    let request = json!({"v":1,"requestId":"cold","epoch":null,"body":{}});
    let reply = invoke(&main, "pa_session_get", request).unwrap();
    println!("COLD_SESSION={reply}");
    assert_eq!(reply["v"], 1);
    assert_eq!(reply["requestId"], "cold");
    assert_eq!(reply["epoch"], Value::Null);
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["data"]["state"], "signedOut");
    assert_eq!(reply["data"]["profile"], Value::Null);
    assert!(!reply["data"]["epoch"].as_str().unwrap().is_empty());
}

#[test]
fn only_one_process_can_open_the_same_product_root() {
    let root = tempfile::tempdir().unwrap();
    let open = || super::Host::open(root.path().to_owned());
    let owner = open().unwrap();
    assert!(open().is_err(), "second owner must not run recovery");
    let other_user = tempfile::tempdir().unwrap();
    let _other = super::Host::open(other_user.path().to_owned()).unwrap();
    drop(owner);
    assert!(open().is_ok());
}

#[test]
fn registered_commands_preserve_business_rejections() {
    let (_root, _app, main) = guest();
    let initial = json!({"v":1,"requestId":"guest","epoch":null,"body":{}});
    let reply = invoke(&main, "pa_session_get", initial).unwrap();
    let epoch = &reply["data"]["epoch"];
    for (command, body, code) in [
        ("pa_snapshot_get", json!({}), "AUTH_REQUIRED"),
        (
            "pa_capabilities_get",
            json!({"taskId":null}),
            "AUTH_REQUIRED",
        ),
        ("pa_usage_get", json!({"period":"month"}), "AUTH_REQUIRED"),
        ("pa_login_begin", json!({"email":""}), "INVALID_INPUT"),
        (
            "pa_login_finish",
            json!({"challengeId":"expired","code":"123456"}),
            "INVALID_INPUT",
        ),
        ("pa_logout", json!({"force":true}), "INVALID_INPUT"),
    ] {
        let request =
            json!({"v":1,"requestId":command,"epoch":epoch,"body":body});
        let reply = invoke(&main, command, request).unwrap();
        assert_eq!(reply["requestId"], command);
        assert_eq!(&reply["epoch"], epoch);
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["code"], code, "{command}");
        assert!(reply.get("data").is_none());
    }
}

#[test]
fn only_local_main_can_invoke_named_commands() {
    let (root, app, main) = guest();
    let other = WebviewWindowBuilder::new(&app, "other", Default::default())
        .data_directory(root.path().join("other"))
        .build()
        .unwrap();
    let request = json!({"v":1,"requestId":"test","epoch":null,"body":{}});
    assert!(invoke(&other, "pa_session_get", request.clone()).is_err());
    assert!(
        invoke_from(
            &main,
            "https://example.invalid/",
            "pa_session_get",
            request.clone()
        )
        .is_err()
    );
    assert!(invoke(&main, "rpc_call", request.clone()).is_err());
    assert!(invoke(&main, "pa_session_get", json!({"v":2})).is_err());
    assert_eq!(
        invoke(&main, "pa_session_get", request).unwrap()["ok"],
        true
    );
}

#[test]
fn waking_the_host_reuses_the_open_window() {
    let (_root, app, first) = guest();
    let second = super::open_main(app.handle()).unwrap();
    assert_eq!(first.label(), second.label());
    assert_eq!(app.webview_windows().len(), 1);
}

#[test]
fn logging_out_notifies_the_previous_view_without_account_data() {
    use tauri::Listener;
    let (root, app, main) = guest();
    let other = WebviewWindowBuilder::new(&app, "other", Default::default())
        .data_directory(root.path().join("other"))
        .build()
        .unwrap();
    let (unrelated, denied) = std::sync::mpsc::channel();
    other.listen("pa-changed", move |_| {
        unrelated.send(()).unwrap();
    });
    let (sender, receiver) = std::sync::mpsc::channel();
    main.listen("pa-changed", move |event| {
        sender.send(event.payload().to_owned()).unwrap();
    });
    let request = json!({"v":1,"requestId":"initial","epoch":null,"body":{}});
    let session = invoke(&main, "pa_session_get", request).unwrap();
    let epoch = &session["data"]["epoch"];
    let logout = json!({"v":1,"requestId":"logout","epoch":epoch,"body":{}});
    let reply = invoke(&main, "pa_logout", logout).unwrap();
    assert_eq!(reply["ok"], true);
    assert_ne!(&reply["data"]["epoch"], epoch);
    let payload = receiver
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    assert!(denied.try_recv().is_err());
    assert_eq!(
        serde_json::from_str::<Value>(&payload).unwrap(),
        json!({
            "v":1,"epoch":epoch,"seq":"0","kind":"session","taskId":null,"turnId":null
        })
    );
}
