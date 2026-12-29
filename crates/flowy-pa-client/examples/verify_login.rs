//! Isolated login and optional read-only balance check. Never invokes a model.
use flowy_account::{
    AuthClient, Config, DEFAULT_APP, DEFAULT_BASE_URL, DEFAULT_CHANNEL,
    SessionStore, normalize_email, valid_email,
};
use flowy_pa_client::ipc::PaIpc;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::PathBuf,
};

type Check<T> = Result<T, &'static str>;
fn line() -> Check<String> {
    let mut text = String::new();
    if io::stdin().read_line(&mut text).map_err(|_| "INPUT")? == 0 {
        return Err("CANCELLED");
    }
    Ok(text.trim().to_owned())
}
fn req(epoch: &Value, body: Value) -> Value {
    json!({"v":1,"requestId":uuid::Uuid::now_v7().to_string(),"epoch":epoch,"body":body})
}
fn data(reply: Result<Value, String>, stage: &'static str) -> Check<Value> {
    let mut reply = reply.map_err(|_| stage)?;
    if reply["ok"] != true {
        return Err(stage);
    }
    Ok(reply["data"].take())
}
async fn login(
    root: PathBuf,
    auth: AuthClient,
    email: &str,
    balance: bool,
    code: impl FnOnce() -> Check<String>,
) -> Check<&'static str> {
    if !valid_email(email) {
        return Err("EMAIL");
    }
    let store = SessionStore::for_config(root.clone(), auth.config());
    let ipc = PaIpc::with_auth(root, auth);
    let previous = data(
        ipc.pa_session_get(req(&Value::Null, json!({}))).await,
        "SESSION",
    )?;
    let resumed = previous["state"] == "signedIn";
    let current = if resumed {
        previous
    } else {
        if balance {
            return Err("REVALIDATE");
        }
        if previous["state"] != "signedOut" {
            return Err("REVALIDATE");
        }
        let epoch = &previous["epoch"];
        let challenge = data(
            ipc.pa_login_begin(req(epoch, json!({"email":email}))).await,
            "SEND",
        )?;
        let input = code()?;
        let answer =
            json!({"challengeId":challenge["challengeId"],"code":input});
        data(ipc.pa_login_finish(req(epoch, answer)).await, "VERIFY")?
    };
    if current["state"] != "signedIn" {
        return Err("VERIFY");
    }
    let session = store.load().ok_or("STORE")?;
    if !session.user_id.is_some_and(|id| id > 0)
        || normalize_email(&session.email) != email
    {
        if !resumed {
            let _ = ipc.pa_logout(req(&current["epoch"], json!({}))).await;
        }
        return Err("IDENTITY");
    }
    if balance {
        let usage = data(
            ipc.pa_usage_get(req(&current["epoch"], json!({"period":"month"})))
                .await,
            "BALANCE",
        )?;
        let points = usage["balance"]["value"]
            .as_str()
            .and_then(|v| v.parse::<i64>().ok())
            .ok_or("BALANCE")?;
        println!("BALANCE {points}");
    }
    Ok(if resumed { "RESUMED" } else { "SIGNED_IN" })
}
async fn run() -> Check<&'static str> {
    let email = normalize_email(&line()?);
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("ROOT")?)
        .join("FlowyPA-Verification")
        .join("backend-v1");
    if !root.is_absolute() {
        return Err("ROOT");
    }
    flowy_platform::persistence::ensure_no_symlink_components(&root)
        .map_err(|_| "ROOT")?;
    flowy_platform::fs::create_dir_all_private(&root).map_err(|_| "ROOT")?;
    let auth = AuthClient::new(Config {
        base_url: DEFAULT_BASE_URL.into(),
        channel: DEFAULT_CHANNEL.into(),
        app: DEFAULT_APP.into(),
        invite_code: String::new(),
    });
    let balance = match std::env::args().nth(1).as_deref() {
        None => false,
        Some("--balance") => true,
        _ => return Err("INPUT"),
    };
    login(root, auth, &email, balance, || {
        println!("ENTER_CODE");
        io::stdout().flush().map_err(|_| "CANCELLED")?;
        line()
    })
    .await
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    match run().await {
        Ok(status) => println!("{status}"),
        Err(stage) => {
            println!("FAILED_{stage}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::TcpListener,
        time::{Duration, Instant},
    };

    const LOCAL: &str = "verify@example.test";

    fn local() -> (TcpListener, AuthClient) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let auth = AuthClient::new(Config {
            base_url: format!("http://{}", listener.local_addr().unwrap()),
            channel: String::new(),
            app: String::new(),
            invite_code: String::new(),
        });
        (listener, auth)
    }

    fn no_code() -> Check<String> {
        panic!("no verification challenge expected")
    }

    #[tokio::test]
    async fn an_empty_balance_lookup_never_starts_login() {
        let dir = tempfile::tempdir().unwrap();
        let (listener, auth) = local();
        assert_eq!(
            login(dir.path().to_owned(), auth.clone(), LOCAL, true, no_code)
                .await,
            Err("REVALIDATE")
        );
        assert_eq!(
            login(dir.path().to_owned(), auth, "invalid", false, no_code).await,
            Err("EMAIL")
        );
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[tokio::test]
    async fn isolated_login_revalidates_before_resuming_and_reading_a_balance()
    {
        let dir = tempfile::tempdir().unwrap();
        let (listener, auth) = local();
        let server = tokio::task::spawn_blocking(move || {
            for (route, data) in [
                (
                    "POST /user/getEmailRegisterValidCode ",
                    json!("local-reference"),
                ),
                ("POST /user/doLoginByEmail ", json!("local-session")),
                ("GET /user/me ", json!({"id":7})),
                ("GET /user/me ", json!({"id":7})),
                ("GET /user/me ", json!({"id":7})),
                ("GET /credits/balance ", json!({"balance":0})),
                ("GET /credits/consumptionStats?dim=day ", json!({})),
            ] {
                let deadline = Instant::now() + Duration::from_secs(6);
                let mut client = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(e)
                            if e.kind() == io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(4))
                        }
                        _ => panic!("missing request"),
                    }
                };
                client.set_nonblocking(false).unwrap();
                client
                    .set_read_timeout(Some(Duration::from_secs(4)))
                    .unwrap();
                let mut prefix = vec![0; route.len()];
                io::Read::read_exact(&mut client, &mut prefix).unwrap();
                assert_eq!(prefix, route.as_bytes());
                flowy_http::test_support::drain_request(&client).unwrap();
                let body = json!({"code":200,"data":data}).to_string();
                write!(client,"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",body.len(),body).unwrap();
            }
            listener
        });
        let path = || dir.path().to_owned();
        assert_eq!(
            login(path(), auth.clone(), LOCAL, false, || Ok("123456".into()))
                .await,
            Ok("SIGNED_IN")
        );
        assert_eq!(
            login(path(), auth.clone(), "another@example.test", true, no_code)
                .await,
            Err("IDENTITY")
        );
        assert_eq!(
            login(path(), auth, LOCAL, true, no_code).await,
            Ok("RESUMED")
        );
        assert_eq!(
            server.await.unwrap().accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
}
