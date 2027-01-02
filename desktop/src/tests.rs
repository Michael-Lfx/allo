use serde_json::{Value, json};
#[cfg(windows)]
mod plans;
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

#[test]
fn signed_out_workspace_commands_require_login_before_any_dialog_or_io() {
    let (root, app, main) = guest();
    let other = WebviewWindowBuilder::new(&app, "other", Default::default())
        .data_directory(root.path().join("other"))
        .build()
        .unwrap();
    let initial = json!({"v":1,"requestId":"guest","epoch":null,"body":{}});
    let reply = invoke(&main, "pa_session_get", initial).unwrap();
    let epoch = &reply["data"]["epoch"];
    let id = "01956bb6-d013-7cfe-b814-290aa208d56d";
    let mut missing = Vec::new();
    for (command, body) in [
        (
            "pa_input_submit",
            json!({"inputId":id,"taskId":null,"expectedRevision":null,"kind":"message","text":"draft","uploadIds":[],"waitId":null}),
        ),
        ("pa_input_get", json!({"inputId":id})),
        ("pa_messages_get", json!({"taskId":null,"cursor":null})),
        ("pa_upload_select", json!({"source":"paste"})),
        (
            "pa_upload_accept",
            json!({"uploadId":id,"selectionId":"gone"}),
        ),
        ("pa_upload_get", json!({"uploadId":id})),
        ("pa_upload_cancel", json!({"uploadId":id})),
        (
            "pa_upload_open",
            json!({"messageId":"missing","uploadId":id}),
        ),
        ("pa_library_get", json!({"cursor":null,"query":null})),
        (
            "pa_asset_open",
            json!({"parentId":"missing","assetId":"gone"}),
        ),
    ] {
        let request =
            json!({"v":1,"requestId":command,"epoch":epoch,"body":body});
        assert!(invoke(&other, command, request.clone()).is_err());
        assert!(
            invoke_from(
                &main,
                "https://example.invalid/",
                command,
                request.clone()
            )
            .is_err()
        );
        let Ok(reply) = invoke(&main, command, request) else {
            missing.push(command);
            continue;
        };
        assert_eq!(reply["requestId"], command);
        assert_eq!(&reply["epoch"], epoch);
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["code"], "AUTH_REQUIRED", "{command}");
        assert!(reply.get("data").is_none());
    }
    assert!(
        missing.is_empty(),
        "Missing guest rejections for {missing:?}"
    );
}

#[test]
fn another_process_can_only_open_after_owner_releases() {
    use std::process::Command;
    const CHILD: &str = "FLOWY_TEST_OWNER";
    if std::env::var_os(CHILD).is_some() {
        let root = tempfile::tempdir().unwrap();
        let owner = super::Host::open(root.path().to_owned()).unwrap();
        println!("LOCKED={}", root.path().display());
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "release");
        drop(owner);
        println!("RELEASED");
        // The parent must open the same root before this test removes it.
        line.clear();
        std::io::stdin().read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "done");
        return;
    }
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::another_process_can_only_open_after_owner_releases",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok);
    let path = lines
        .find_map(|line| {
            line.split_once("LOCKED=").map(|(_, path)| path.to_owned())
        })
        .unwrap();
    let open = || super::Host::open(path.clone().into());
    assert!(open().is_err());
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "release").unwrap();
    assert!(lines.any(|line| line == "RELEASED"));
    drop(open().unwrap());
    writeln!(input, "done").unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
fn registration_and_permissions_match_the_documented_commands() {
    let mut expected: Vec<_> = include_str!("../../docs/IPC-CONTRACT.md")
        .lines()
        .filter(|line| line.starts_with("| pa_"))
        .map(|line| line.split('|').nth(1).unwrap().trim())
        .collect();
    expected.sort_unstable();
    assert!(!expected.is_empty());
    let mut actual = super::REGISTERED.to_vec();
    actual.sort_unstable();
    assert_eq!(actual, expected);
    let policy: Value =
        serde_json::from_str(include_str!("../permissions/pa.json")).unwrap();
    assert_eq!(
        policy["permission"][0]["commands"],
        json!({"allow":super::REGISTERED})
    );
}

#[cfg(windows)]
fn authenticated() -> (
    tempfile::TempDir,
    tauri::App<MockRuntime>,
    WebviewWindow<MockRuntime>,
    Value,
) {
    use flowy_account::{AuthClient, Config};
    use std::{io::Write, net::TcpListener};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut host = super::Host::open(root.path().to_owned()).unwrap();
    let auth = AuthClient::new(Config {
        base_url: format!("http://{}", listener.local_addr().unwrap()),
        channel: String::new(),
        app: String::new(),
        invite_code: String::new(),
    });
    host.ipc = super::PaIpc::with_auth(root.path().to_owned(), auth);
    let app = super::commands(mock_builder())
        .manage(host)
        .build(tauri::generate_context!())
        .unwrap();
    let main = super::open_main(app.handle()).unwrap();
    let service = std::thread::spawn(move || {
        for data in [
            json!("local"),
            json!("example"),
            json!({"id":42,"nickname":"Test"}),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            flowy_http::test_support::drain_request(&stream).unwrap();
            let body = json!({"code":200,"data":data}).to_string();
            write!(stream,"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",body.len(),body).unwrap();
        }
    });
    let command = |name: &str, epoch: &Value, body: Value| {
        let request = json!({"v":1,"requestId":name,"epoch":epoch,"body":body});
        let reply = invoke(&main, name, request).unwrap();
        assert_eq!(reply["ok"], true);
        reply["data"].clone()
    };
    let session = command("pa_session_get", &Value::Null, json!({}));
    let epoch = &session["epoch"];
    let challenge = command(
        "pa_login_begin",
        epoch,
        json!({"email":"local@example.test"}),
    );
    let active = command(
        "pa_login_finish",
        epoch,
        json!({"challengeId":challenge["challengeId"],"code":"123456"}),
    );
    assert_eq!(active["state"], "signedIn");
    service.join().unwrap();
    (root, app, main, active["epoch"].clone())
}

#[cfg(windows)]
#[test]
fn a_web_request_alone_cannot_select_paths_or_read_the_clipboard() {
    let (_root, _app, main, epoch) = authenticated();
    assert!(!main.is_focused().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("private.txt");
    std::fs::write(&local, b"private").unwrap();
    for (id, body) in [
        ("direct", json!({"source":"picker","path":local})),
        ("paste", json!({"source":"paste"})),
        ("picker", json!({"source":"picker"})),
    ] {
        let request = json!({"v":1,"requestId":id,"epoch":epoch,"body":body});
        let reply = invoke(&main, "pa_upload_select", request).unwrap();
        assert_eq!(reply["ok"], false);
        assert!(reply.get("data").is_none());
        assert!(!reply.to_string().contains("private"));
    }
}

#[cfg(windows)]
#[test]
fn dropped_files_go_only_to_the_active_window_as_selections() {
    use tauri::Listener;
    let (root, app, main, epoch) = authenticated();
    let other = WebviewWindowBuilder::new(&app, "other", Default::default())
        .data_directory(root.path().join("other"))
        .build()
        .unwrap();
    let (wrong, denied) = std::sync::mpsc::channel();
    other.listen("pa-selected", move |_| {
        wrong.send(()).unwrap();
    });
    let (send, events) = std::sync::mpsc::channel();
    main.listen("pa-selected", move |event| {
        send.send(serde_json::from_str::<Value>(event.payload()).unwrap())
            .unwrap();
    });
    let materials = tempfile::tempdir().unwrap();
    let paths = ["first.txt", "second.txt"].map(|name| {
        let path = materials.path().join(name);
        std::fs::write(&path, b"synthetic").unwrap();
        path
    });
    let handle = app.handle();
    let epoch_string = epoch.as_str().unwrap().to_owned();
    let position = tauri::PhysicalPosition::new(32.0, 64.0);
    let id = super::files::begin_drop(handle, &epoch_string, position).unwrap();
    let start = events
        .recv_timeout(std::time::Duration::from_secs(3))
        .unwrap();
    assert_eq!(
        start,
        serde_json::json!({
            "v":1,"epoch":epoch,"dropId":id,"position":{"x":32.0,"y":64.0},"selections":[]
        })
    );
    tauri::async_runtime::block_on(super::files::send_drop(
        handle,
        epoch_string.clone(),
        paths.to_vec(),
        id.clone(),
    ));
    let event = events
        .recv_timeout(std::time::Duration::from_secs(3))
        .unwrap();
    let refs = event["selections"].as_array().unwrap();
    assert_eq!(refs.len(), 2);
    assert_eq!(event.as_object().unwrap().len(), 4);
    assert_eq!(event["dropId"], id);
    assert_eq!(event["v"], 1);
    assert_eq!(event["epoch"], epoch);
    for (selection, path) in refs.iter().zip(&paths) {
        assert_eq!(selection.as_object().unwrap().len(), 2);
        assert_eq!(
            selection["name"],
            path.file_name().unwrap().to_str().unwrap()
        );
        assert!(
            selection["selectionId"]
                .as_str()
                .is_some_and(|id| !id.is_empty() && !id.contains(['\\', '/']))
        );
    }
    assert!(denied.try_recv().is_err());
    let upload = "01956bb6-d013-7cfe-b814-290aa208d56e";
    let request = json!({"v":1,"requestId":"accept","epoch":epoch,"body":{"uploadId":upload,"selectionId":refs[0]["selectionId"]}});
    let accepted = invoke(&main, "pa_upload_accept", request).unwrap();
    assert_eq!(
        accepted["ok"],
        true,
        "selection not accepted: code={}, epochMatched={}, rootLen={}, selectionLen={}, sourceLen={}",
        accepted["error"]["code"],
        accepted["epoch"] == epoch,
        root.path().as_os_str().len(),
        refs[0]["selectionId"].as_str().unwrap().len(),
        paths[0].as_os_str().len()
    );
    assert_eq!(accepted["data"]["state"], "accepted");
    let call = |cmd: &str, body: Value| {
        let request = json!({"v":1,"requestId":cmd,"epoch":epoch,"body":body});
        let reply = invoke(&main, cmd, request).unwrap();
        assert_eq!(reply["ok"], true, "{cmd}");
        reply["data"].clone()
    };
    assert_eq!(
        call("pa_upload_get", json!({"uploadId":upload})),
        accepted["data"]
    );
    let empty = json!({"items":[],"nextCursor":null});
    assert_eq!(
        call("pa_library_get", json!({"cursor":null,"query":null})),
        empty
    );
    assert_eq!(
        call("pa_messages_get", json!({"taskId":null,"cursor":null})),
        empty
    );
    assert_eq!(
        call("pa_upload_cancel", json!({"uploadId":upload}))["state"],
        "cancelled"
    );
    assert_eq!(std::fs::read(&paths[0]).unwrap(), b"synthetic");
    let request = json!({"v":1,"requestId":"logout","epoch":epoch,"body":{}});
    assert_eq!(invoke(&main, "pa_logout", request).unwrap()["ok"], true);
    tauri::async_runtime::block_on(super::files::send_drop(
        handle,
        epoch_string,
        paths.to_vec(),
        id,
    ));
    assert!(events.try_recv().is_err());
    assert!(denied.try_recv().is_err());
}
