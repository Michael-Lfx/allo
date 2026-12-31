//! Shared outbound HTTP transport for Flowy.
//!
//! Product URLs and update policy do not live here. Callers configure timeouts
//! and headers on the builder after [`configure`] / [`configure_async`].
//!
//! The async client is for tool calls running inside a Tokio runtime (the
//! blocking client must not be used there). Callers own their deadlines: set
//! `connect_timeout` on the builder and a per-request `timeout` so a shrinking
//! overall budget can be passed down.

mod proxy;
pub mod safe_http;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

pub use proxy::{apply_proxy, apply_proxy_async, effective_proxy_fingerprint};

use reqwest::blocking::{Client, ClientBuilder};

/// Apply system proxy detection to a blocking reqwest builder.
pub fn configure(builder: ClientBuilder) -> ClientBuilder {
    apply_proxy(builder)
}

/// Build a blocking client with system proxy detection.
pub fn blocking_client() -> Result<Client, reqwest::Error> {
    configure(Client::builder()).build()
}

/// Build a blocking client that ignores process and OS proxies.
pub fn blocking_client_direct() -> Result<Client, reqwest::Error> {
    Client::builder().no_proxy().build()
}

/// Apply system proxy detection to an async reqwest builder.
pub fn configure_async(
    builder: reqwest::ClientBuilder,
) -> reqwest::ClientBuilder {
    apply_proxy_async(builder)
}

/// Build an async client with system proxy detection and no timeouts set.
pub fn async_client() -> Result<reqwest::Client, reqwest::Error> {
    configure_async(reqwest::Client::builder()).build()
}

/// Sanitize a URL for structured logging by stripping credentials, query
/// strings, and fragments (`scheme://host[:port]/path`).
#[must_use]
pub fn sanitize_url_for_log(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(mut parsed) = url::Url::parse(trimmed) {
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
        parsed.set_query(None);
        parsed.set_fragment(None);
        return parsed.to_string();
    }
    let without_query = trimmed.split(['?', '#']).next().unwrap_or("");
    if let Some((scheme, rest)) = without_query.split_once("://") {
        let (authority, path) = rest
            .split_once('/')
            .map_or((rest, ""), |(auth, tail)| (auth, tail));
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        if path.is_empty() {
            return format!("{scheme}://{host}");
        }
        return format!("{scheme}://{host}/{path}");
    }
    without_query.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    /// One-shot local HTTP server. `respond == false` accepts the connection
    /// and then stalls, to exercise timeouts.
    fn spawn_server(respond: bool) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("local addr");
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                if respond {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    );
                } else {
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
        });
        format!("http://{addr}/")
    }

    #[test]
    fn blocking_client_builds() {
        assert!(blocking_client().is_ok());
    }

    #[test]
    fn blocking_client_direct_builds() {
        assert!(blocking_client_direct().is_ok());
    }

    #[test]
    fn async_client_builds() {
        assert!(async_client().is_ok());
    }

    #[test]
    fn sanitize_url_for_log_strips_credentials_query_and_fragment() {
        assert_eq!(
            sanitize_url_for_log(
                "https://user:secret@api.example.com:8443/v1/chat?api_key=123#frag"
            ),
            "https://api.example.com:8443/v1/chat"
        );
        assert_eq!(
            sanitize_url_for_log("http://127.0.0.1:7890"),
            "http://127.0.0.1:7890/"
        );
    }

    // These two bypass proxies on purpose: the fixture is on 127.0.0.1 and a
    // developer machine's proxy env must not change the result.
    #[tokio::test]
    async fn async_request_completes_against_local_server() {
        let url = spawn_server(true);
        let client = configure_async(reqwest::Client::builder())
            .no_proxy()
            .build()
            .expect("client");
        let body = client
            .get(url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .expect("response")
            .text()
            .await
            .expect("body");
        assert_eq!(body, "ok");
    }

    #[tokio::test]
    async fn per_request_deadline_triggers() {
        let url = spawn_server(false);
        let client = configure_async(reqwest::Client::builder())
            .no_proxy()
            .build()
            .expect("client");
        let error = client
            .get(url)
            .timeout(Duration::from_millis(200))
            .send()
            .await
            .expect_err("must time out");
        assert!(error.is_timeout());
    }
}
