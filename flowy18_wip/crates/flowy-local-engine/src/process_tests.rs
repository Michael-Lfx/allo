use std::io::{Read, Write};
use std::net::TcpListener;

#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::time::{Duration, Instant};

use super::{API_KEY_PREFIX, fetch_served_model, parse_models_response};
#[cfg(unix)]
use crate::{LocalEngineError, LocalEngineProcess, LocalEngineSettings};

#[test]
fn models_response_yields_first_model_or_fallback() {
    let ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n\
               {\"object\":\"list\",\"data\":[{\"id\":\"qwen4-35b-a3b\"},{\"id\":\"b\"}]}";
    assert_eq!(parse_models_response(ok).as_deref(), Some("qwen4-35b-a3b"));

    let unparsable = b"HTTP/1.0 200 OK\r\n\r\nnot json";
    assert_eq!(parse_models_response(unparsable).as_deref(), Some("local"));

    let empty_list = b"HTTP/1.0 200 OK\r\n\r\n{\"data\":[]}";
    assert_eq!(parse_models_response(empty_list).as_deref(), Some("local"));

    assert_eq!(
        parse_models_response(b"HTTP/1.1 401 Unauthorized\r\n\r\n{}"),
        None
    );
    assert_eq!(parse_models_response(b"HTTP/1.1 503 Loading\r\n\r\n"), None);
    assert_eq!(parse_models_response(b"garbage"), None);
}

#[test]
fn probe_sends_bearer_key_and_reads_served_model() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 1024];
        let read = stream.read(&mut request).unwrap();
        let request = String::from_utf8_lossy(&request[..read]).into_owned();
        stream
            .write_all(
                b"HTTP/1.0 200 OK\r\n\r\n{\"data\":[{\"id\":\"served\"}]}",
            )
            .unwrap();
        request
    });
    assert_eq!(
        fetch_served_model(port, "local-abc").as_deref(),
        Some("served")
    );
    let request = server.join().unwrap();
    assert!(request.starts_with("GET /v1/models HTTP/1.0\r\n"));
    assert!(request.contains("Authorization: Bearer local-abc\r\n"));
}

#[test]
fn probe_reports_nothing_when_no_engine_listens() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    assert_eq!(fetch_served_model(port, "k"), None);
}

#[test]
fn per_launch_key_never_looks_like_a_flowy_credential() {
    let key = super::random_api_key().unwrap();
    assert!(key.starts_with(API_KEY_PREFIX));
    assert!(!key.starts_with("flowy-") && !key.starts_with("sk-"));
    assert_ne!(key, super::random_api_key().unwrap());
}

#[cfg(unix)]
fn temp_log(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join(format!("flowy-local-engine-{name}-{}", std::process::id()));
    flowy_core::fs::create_dir_all(&dir).unwrap();
    dir.join("engine.log")
}

#[cfg(unix)]
fn first_existing(candidates: &[&str]) -> String {
    candidates
        .iter()
        .find(|path| flowy_core::fs::is_file(path))
        .map(|path| (*path).to_owned())
        .expect("test binary present")
}

#[cfg(unix)]
#[test]
fn engine_that_exits_early_is_reported_and_dropping_a_live_one_stops_it() {
    let exits = LocalEngineSettings {
        executable: first_existing(&["/usr/bin/false", "/bin/false"]),
        model: String::new(),
        launch_args: "--ignored".into(),
    };
    let process =
        LocalEngineProcess::spawn(&exits, &temp_log("exits")).unwrap();
    let error = process
        .readiness_probe()
        .wait_until_ready(Duration::from_secs(10))
        .unwrap_err();
    assert!(matches!(error, LocalEngineError::Exited(_)), "{error}");

    let hangs = LocalEngineSettings {
        executable: first_existing(&["/bin/sleep", "/usr/bin/sleep"]),
        model: String::new(),
        launch_args: "30".into(),
    };
    let process =
        LocalEngineProcess::spawn(&hangs, &temp_log("hangs")).unwrap();
    assert!(process.base_url().starts_with("http://127.0.0.1:"));
    assert!(process.base_url().ends_with("/v1"));
    let probe = process.readiness_probe();
    let error = probe
        .wait_until_ready(Duration::from_millis(200))
        .unwrap_err();
    assert!(matches!(error, LocalEngineError::Timeout(_)), "{error}");

    let pid = rustix::process::Pid::from_raw(
        i32::try_from(super::lock(&probe.shared.child).id()).unwrap(),
    )
    .unwrap();
    drop(process);
    assert!(matches!(
        probe.wait_until_ready(Duration::from_secs(1)),
        Err(LocalEngineError::Stopped)
    ));
    let deadline = Instant::now() + Duration::from_secs(5);
    while rustix::process::test_kill_process(pid).is_ok() {
        assert!(Instant::now() < deadline, "engine survived shutdown");
        std::thread::sleep(Duration::from_millis(50));
    }
}
