use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_compression::tokio::bufread::{
    BrotliEncoder, GzipEncoder, ZlibEncoder,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::ProxyDetector;

#[derive(Debug)]
struct FixedProxy(bool);

impl ProxyDetector for FixedProxy {
    fn has_effective_proxy(&self) -> bool {
        self.0
    }
}

fn ip(text: &str) -> IpAddr {
    text.parse().expect("ip literal")
}

fn url(text: &str) -> Url {
    Url::parse(text).expect("url")
}

/// Loopback allowed, no proxy, OS lookup.
fn local_client(policy: SafeHttpPolicy) -> SafeHttpClient {
    SafeHttpClient::with_parts(
        policy,
        Arc::new(AllowLoopbackIpPolicy),
        Arc::new(SystemLookup),
        Arc::new(FixedProxy(false)),
    )
}

fn fake_lookup(answers: Vec<Vec<&str>>) -> Arc<FakeDnsResolver> {
    Arc::new(FakeDnsResolver::new(
        answers
            .into_iter()
            .map(|set| set.into_iter().map(ip).collect())
            .collect(),
    ))
}

fn options(limit: u64) -> FetchOptions {
    FetchOptions {
        timeout: Duration::from_secs(5),
        enforce_content_type: false,
        max_compressed_bytes: limit,
        max_decompressed_bytes: limit,
    }
}

fn page_options() -> FetchOptions {
    SafeHttpPolicy::default().page_options()
}

fn response_bytes(
    status: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    content_length: bool,
) -> Vec<u8> {
    let mut head = format!("HTTP/1.1 {status}\r\n");
    for (name, value) in headers {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    if content_length {
        let _ = write!(head, "Content-Length: {}\r\n", body.len());
    }
    head.push_str("Connection: close\r\n\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

fn ok_html(body: &[u8]) -> Vec<u8> {
    response_bytes(
        "200 OK",
        &[("Content-Type", "text/html; charset=utf-8")],
        body,
        false,
    )
}

struct Server {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    fn url(&self, path: &str) -> Url {
        url(&format!("http://{}{path}", self.addr))
    }

    fn last_request(&self) -> String {
        self.requests
            .lock()
            .expect("requests lock")
            .last()
            .cloned()
            .unwrap_or_default()
    }
}

/// Answers every connection with `response`; with `stall` it then keeps the
/// connection open without sending more.
async fn serve(response: Vec<u8>, stall: bool) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&requests);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let response = response.clone();
            let log = Arc::clone(&log);
            tokio::spawn(async move {
                let mut seen = Vec::new();
                let mut buf = [0_u8; 4096];
                loop {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(count) => {
                            seen.extend_from_slice(&buf[..count]);
                            if seen.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                log.lock()
                    .expect("log lock")
                    .push(String::from_utf8_lossy(&seen).to_ascii_lowercase());
                let _ = stream.write_all(&response).await;
                if stall {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
                let _ = stream.shutdown().await;
            });
        }
    });
    Server {
        addr,
        requests,
        task,
    }
}

async fn encode<E: AsyncRead + Unpin>(mut encoder: E) -> Vec<u8> {
    let mut out = Vec::new();
    encoder.read_to_end(&mut out).await.expect("encode");
    out
}

async fn gzip(data: &[u8]) -> Vec<u8> {
    encode(GzipEncoder::new(data)).await
}

async fn zlib(data: &[u8]) -> Vec<u8> {
    encode(ZlibEncoder::new(data)).await
}

async fn brotli(data: &[u8]) -> Vec<u8> {
    encode(BrotliEncoder::new(data)).await
}

fn body_of(outcome: Result<HopOutcome, SafeHttpError>) -> Vec<u8> {
    match outcome.expect("fetch ok") {
        HopOutcome::Response(response) => response.body,
        other @ HopOutcome::Redirect { .. } => {
            panic!("expected a response, got {other:?}")
        }
    }
}

async fn fetch(
    client: &SafeHttpClient,
    target: &Url,
    options: &FetchOptions,
) -> Result<HopOutcome, SafeHttpError> {
    client
        .fetch_once(target, options, &CancellationToken::new())
        .await
}

// --- IP policy ---------------------------------------------------------

#[test]
fn ip_policy_classifies_every_documented_range() {
    let public = ["8.8.8.8", "1.1.1.1", "198.20.0.1", "2606:4700:4700::1111"];
    let private = [
        "0.0.0.0",
        "10.0.0.1",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.255",
        "192.0.0.1",
        "192.0.2.1",
        "192.88.99.1",
        "192.168.1.1",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "fc00::1",
        "fe80::1",
        "fec0::1",
        "ff02::1",
        "64:ff9b::7f00:1",
        "2002:7f00:1::1",
        "2001::1",
        "2001:db8::1",
        "::ffff:127.0.0.1",
        "::ffff:169.254.169.254",
    ];
    for text in public {
        assert_eq!(StrictPublicIpPolicy.check(ip(text)), Ok(()), "{text}");
    }
    for text in private {
        assert_eq!(
            StrictPublicIpPolicy.check(ip(text)),
            Err(BlockReason::PrivateAddress),
            "{text}"
        );
        assert_eq!(
            AllowFakeIpPolicy.check(ip(text)),
            Err(BlockReason::PrivateAddress),
            "{text}"
        );
    }
    for text in ["198.18.0.1", "198.19.255.255", "::ffff:198.18.0.1"] {
        assert_eq!(
            StrictPublicIpPolicy.check(ip(text)),
            Err(BlockReason::FakeIpDetected),
            "{text}"
        );
        assert_eq!(AllowFakeIpPolicy.check(ip(text)), Ok(()), "{text}");
    }
}

// --- URL rules and IP literals -------------------------------------------

#[tokio::test]
async fn ip_literal_hosts_are_blocked_before_any_request() {
    let client = SafeHttpClient::new(SafeHttpPolicy::default());
    for text in [
        "http://127.0.0.1/",
        "http://[::1]/",
        "http://169.254.169.254/latest/meta-data",
        "http://2130706433/",
        "http://0x7f000001/",
        "http://[::ffff:127.0.0.1]/",
        "http://10.0.0.1:8080/",
        "http://[64:ff9b::7f00:1]/",
    ] {
        assert_eq!(
            fetch(&client, &url(text), &page_options()).await.err(),
            Some(SafeHttpError::Blocked(BlockReason::PrivateAddress)),
            "{text}"
        );
    }
}

#[test]
fn url_rules_reject_unsafe_urls() {
    let client = SafeHttpClient::new(SafeHttpPolicy::default());
    let long_query = format!("https://example.com/?{}", "a".repeat(513));
    let long_url = format!("https://example.com/{}", "a".repeat(2_100));
    let cases = [
        ("ftp://example.com/", BlockReason::InvalidScheme),
        ("file:///etc/passwd", BlockReason::InvalidScheme),
        (
            "https://user:pw@example.com/",
            BlockReason::UserinfoNotAllowed,
        ),
        ("https://user@example.com/", BlockReason::UserinfoNotAllowed),
        (long_query.as_str(), BlockReason::UrlTooLong),
        (long_url.as_str(), BlockReason::UrlTooLong),
        ("http://localhost/", BlockReason::HostNotAllowed),
        ("http://app.localhost/", BlockReason::HostNotAllowed),
        ("http://printer.local/", BlockReason::HostNotAllowed),
        ("http://db.internal/", BlockReason::HostNotAllowed),
        ("http://nas.localdomain/", BlockReason::HostNotAllowed),
        ("http://localhost./", BlockReason::HostNotAllowed),
    ];
    for (text, reason) in cases {
        assert_eq!(
            client.precheck_url(&url(text)),
            Err(SafeHttpError::Blocked(reason)),
            "{text}"
        );
    }
    assert_eq!(
        client.precheck_url(&url("https://example.com/a?b=c")),
        Ok(())
    );
}

// --- DNS ---------------------------------------------------------------

#[tokio::test]
async fn resolver_drops_private_answers_and_rejects_empty_results() {
    let mixed = SafeDnsResolver::new(
        fake_lookup(vec![vec!["8.8.8.8", "10.0.0.1", "::1"]]),
        Arc::new(StrictPublicIpPolicy),
    );
    assert_eq!(
        mixed.resolve_checked("a.test").await,
        Ok(vec![ip("8.8.8.8")])
    );
    let private_only = SafeDnsResolver::new(
        fake_lookup(vec![vec!["10.0.0.1"]]),
        Arc::new(StrictPublicIpPolicy),
    );
    assert_eq!(
        private_only.resolve_checked("a.test").await,
        Err(SafeHttpError::Blocked(BlockReason::PrivateAddress))
    );
    let empty = SafeDnsResolver::new(
        fake_lookup(vec![vec![]]),
        Arc::new(StrictPublicIpPolicy),
    );
    assert_eq!(
        empty.resolve_checked("a.test").await,
        Err(SafeHttpError::Transport(TransportKind::Dns))
    );
}

#[tokio::test]
async fn rebinding_answer_is_caught_on_the_second_lookup() {
    let resolver = SafeDnsResolver::new(
        fake_lookup(vec![vec!["8.8.8.8"], vec!["127.0.0.1"]]),
        Arc::new(StrictPublicIpPolicy),
    );
    assert!(resolver.resolve_checked("a.test").await.is_ok());
    assert_eq!(
        resolver.resolve_checked("a.test").await,
        Err(SafeHttpError::Blocked(BlockReason::PrivateAddress))
    );
}

#[tokio::test]
async fn fake_ip_range_is_reported_and_can_be_allowed() {
    let strict = SafeDnsResolver::new(
        fake_lookup(vec![vec!["198.18.0.5"]]),
        Arc::new(StrictPublicIpPolicy),
    );
    assert_eq!(
        strict.resolve_checked("a.test").await,
        Err(SafeHttpError::Blocked(BlockReason::FakeIpDetected))
    );
    let relaxed = SafeDnsResolver::new(
        fake_lookup(vec![vec!["198.18.0.5"]]),
        Arc::new(AllowFakeIpPolicy),
    );
    assert_eq!(
        relaxed.resolve_checked("a.test").await,
        Ok(vec![ip("198.18.0.5")])
    );
}

#[tokio::test]
async fn connection_is_pinned_to_the_validated_address() {
    let server = serve(ok_html(b"pinned"), false).await;
    // The name resolves only inside the fake lookup, so a successful request
    // proves the connection used the pinned address and no second lookup.
    let client = SafeHttpClient::with_parts(
        SafeHttpPolicy::default(),
        Arc::new(AllowLoopbackIpPolicy),
        fake_lookup(vec![vec!["127.0.0.1"], vec!["10.0.0.1"]]),
        Arc::new(FixedProxy(false)),
    );
    let target = url(&format!("http://pinned.test:{}/", server.addr.port()));
    let outcome = fetch(&client, &target, &page_options()).await;
    assert_eq!(body_of(outcome), b"pinned");
}

// --- Proxy modes ---------------------------------------------------------

#[tokio::test]
async fn deny_when_proxied_blocks_only_while_a_proxy_is_active() {
    let server = serve(ok_html(b"hi"), false).await;
    let policy = SafeHttpPolicy {
        proxy_mode: ProxyMode::DenyWhenProxied,
        ..SafeHttpPolicy::default()
    };
    let proxied = SafeHttpClient::with_parts(
        policy.clone(),
        Arc::new(AllowLoopbackIpPolicy),
        Arc::new(SystemLookup),
        Arc::new(FixedProxy(true)),
    );
    assert_eq!(
        fetch(&proxied, &server.url("/"), &page_options())
            .await
            .err(),
        Some(SafeHttpError::Blocked(BlockReason::ProxyPolicy))
    );
    let direct = SafeHttpClient::with_parts(
        policy,
        Arc::new(AllowLoopbackIpPolicy),
        Arc::new(SystemLookup),
        Arc::new(FixedProxy(false)),
    );
    assert_eq!(
        body_of(fetch(&direct, &server.url("/"), &page_options()).await),
        b"hi"
    );
}

#[tokio::test]
async fn system_proxy_mode_still_refuses_hosts_that_resolve_privately() {
    let client = SafeHttpClient::with_parts(
        SafeHttpPolicy {
            proxy_mode: ProxyMode::SystemProxyHostChecked,
            ..SafeHttpPolicy::default()
        },
        Arc::new(StrictPublicIpPolicy),
        fake_lookup(vec![vec!["10.0.0.1"]]),
        Arc::new(FixedProxy(true)),
    );
    assert_eq!(
        fetch(&client, &url("http://intranet.example/"), &page_options())
            .await
            .err(),
        Some(SafeHttpError::Blocked(BlockReason::PrivateAddress))
    );
}

// --- Bodies, limits and encodings ---------------------------------------

#[tokio::test]
async fn plain_body_is_returned_with_the_expected_request_headers() {
    let server = serve(ok_html(b"<p>hello</p>"), false).await;
    let client = local_client(SafeHttpPolicy::default());
    let outcome = client
        .fetch_once(
            &server.url("/"),
            &page_options(),
            &CancellationToken::new(),
        )
        .await;
    match outcome.expect("ok") {
        HopOutcome::Response(response) => {
            assert_eq!(response.status, 200);
            assert_eq!(response.kind, ContentKind::Html);
            assert_eq!(
                response.content_type.and_then(|ct| ct.charset).as_deref(),
                Some("utf-8")
            );
            assert_eq!(response.body, b"<p>hello</p>");
        }
        other @ HopOutcome::Redirect { .. } => panic!("{other:?}"),
    }
    let request = server.last_request();
    assert!(
        request.contains("accept-encoding: gzip, br, deflate"),
        "{request}"
    );
    assert!(request.contains("user-agent: flowybot/"), "{request}");
    assert!(request.contains("accept: text/html"), "{request}");
}

#[tokio::test]
async fn gzip_zlib_and_brotli_bodies_are_decoded() {
    let data = b"decoded text ".repeat(100);
    let client = local_client(SafeHttpPolicy::default());
    for (name, compressed) in [
        ("gzip", gzip(&data).await),
        ("deflate", zlib(&data).await),
        ("br", brotli(&data).await),
    ] {
        let server = serve(
            response_bytes(
                "200 OK",
                &[("Content-Type", "text/plain"), ("Content-Encoding", name)],
                &compressed,
                true,
            ),
            false,
        )
        .await;
        let outcome = fetch(&client, &server.url("/"), &page_options()).await;
        assert_eq!(body_of(outcome), data, "{name}");
    }
}

#[tokio::test]
async fn two_encoding_layers_are_undone_in_reverse_order() {
    let data = b"layered ".repeat(50);
    let compressed = gzip(&zlib(&data).await).await;
    let server = serve(
        response_bytes(
            "200 OK",
            &[
                ("Content-Type", "text/plain"),
                ("Content-Encoding", "deflate, gzip"),
            ],
            &compressed,
            true,
        ),
        false,
    )
    .await;
    let client = local_client(SafeHttpPolicy::default());
    let outcome = fetch(&client, &server.url("/"), &page_options()).await;
    assert_eq!(body_of(outcome), data);
}

#[tokio::test]
async fn compression_bomb_is_rejected_not_truncated() {
    let bomb = gzip(&vec![0_u8; 5 * 1024 * 1024]).await;
    assert!(
        bomb.len() < 50 * 1024,
        "fixture must stay small: {}",
        bomb.len()
    );
    let server = serve(
        response_bytes(
            "200 OK",
            &[("Content-Type", "text/plain"), ("Content-Encoding", "gzip")],
            &bomb,
            true,
        ),
        false,
    )
    .await;
    let client = local_client(SafeHttpPolicy::default());
    assert_eq!(
        fetch(&client, &server.url("/"), &page_options())
            .await
            .err(),
        Some(SafeHttpError::ResponseTooLarge)
    );
}

#[tokio::test]
async fn exactly_the_limit_passes_and_one_byte_more_fails() {
    let client = local_client(SafeHttpPolicy::default());
    let limit = 1_000_u64;
    let at_limit = serve(
        response_bytes("200 OK", &[], &vec![b'a'; 1_000], false),
        false,
    )
    .await;
    assert_eq!(
        body_of(fetch(&client, &at_limit.url("/"), &options(limit)).await)
            .len(),
        1_000
    );
    // No Content-Length: only the streaming counter can catch this.
    let over = serve(
        response_bytes("200 OK", &[], &vec![b'a'; 1_001], false),
        false,
    )
    .await;
    assert_eq!(
        fetch(&client, &over.url("/"), &options(limit)).await.err(),
        Some(SafeHttpError::ResponseTooLarge)
    );
}

#[tokio::test]
async fn oversized_content_length_is_refused_before_reading() {
    // Headers announce 5000 bytes; the server never sends them.
    let server = serve(
        response_bytes("200 OK", &[("Content-Length", "5000")], b"", false),
        true,
    )
    .await;
    let client = local_client(SafeHttpPolicy::default());
    assert_eq!(
        fetch(&client, &server.url("/"), &options(1_000))
            .await
            .err(),
        Some(SafeHttpError::ResponseTooLarge)
    );
}

#[tokio::test]
async fn identity_bodies_use_the_decoded_limit_not_the_compressed_one() {
    let client = local_client(SafeHttpPolicy::default());
    let server = serve(
        response_bytes("200 OK", &[], &vec![b'a'; 3_000], true),
        false,
    )
    .await;
    let relaxed = FetchOptions {
        max_compressed_bytes: 1_000,
        max_decompressed_bytes: 4_000,
        ..options(0)
    };
    assert_eq!(
        body_of(fetch(&client, &server.url("/"), &relaxed).await).len(),
        3_000
    );
}

#[tokio::test]
async fn unknown_and_stacked_encodings_are_refused() {
    let client = local_client(SafeHttpPolicy::default());
    for value in ["zstd", "gzip, gzip, gzip", "compress"] {
        let server = serve(
            response_bytes(
                "200 OK",
                &[("Content-Type", "text/plain"), ("Content-Encoding", value)],
                b"x",
                true,
            ),
            false,
        )
        .await;
        assert_eq!(
            fetch(&client, &server.url("/"), &page_options())
                .await
                .err(),
            Some(SafeHttpError::UnsupportedEncoding),
            "{value}"
        );
    }
}

#[tokio::test]
async fn content_type_rules_for_pages_and_robots() {
    let client = local_client(SafeHttpPolicy::default());
    for header in [None, Some("image/png"), Some("application/pdf")] {
        let headers: Vec<(&str, &str)> = header
            .map(|value| ("Content-Type", value))
            .into_iter()
            .collect();
        let server =
            serve(response_bytes("200 OK", &headers, b"x", true), false).await;
        assert_eq!(
            fetch(&client, &server.url("/"), &page_options())
                .await
                .err(),
            Some(SafeHttpError::UnsupportedContentType),
            "{header:?}"
        );
    }
    for mime in [
        "application/json",
        "application/rss+xml",
        "application/ld+json",
        "text/csv",
    ] {
        let server = serve(
            response_bytes("200 OK", &[("Content-Type", mime)], b"x", true),
            false,
        )
        .await;
        let outcome = fetch(&client, &server.url("/"), &page_options()).await;
        assert_eq!(body_of(outcome), b"x", "{mime}");
    }
    // robots.txt is fetched without a content-type requirement.
    let robots =
        serve(response_bytes("200 OK", &[], b"User-agent: *", true), false)
            .await;
    let policy = SafeHttpPolicy::default();
    let outcome = fetch(
        &client,
        &robots.url("/robots.txt"),
        &policy.robots_options(),
    )
    .await;
    assert_eq!(body_of(outcome), b"User-agent: *");
}

// --- Redirects and statuses ---------------------------------------------

#[tokio::test]
async fn redirects_are_returned_not_followed() {
    let server = serve(
        response_bytes("302 Found", &[("Location", "/next?a=1")], b"", true),
        false,
    )
    .await;
    let client = local_client(SafeHttpPolicy::default());
    let outcome = fetch(&client, &server.url("/start"), &page_options()).await;
    match outcome.expect("ok") {
        HopOutcome::Redirect { status, location } => {
            assert_eq!(status, 302);
            assert_eq!(location, server.url("/next?a=1"));
        }
        other @ HopOutcome::Response(_) => panic!("{other:?}"),
    }
    assert_eq!(server.requests.lock().expect("lock").len(), 1);
}

#[tokio::test]
async fn redirect_without_a_usable_location_is_invalid() {
    let client = local_client(SafeHttpPolicy::default());
    let missing = serve(
        response_bytes("301 Moved Permanently", &[], b"", true),
        false,
    )
    .await;
    assert_eq!(
        fetch(&client, &missing.url("/"), &page_options())
            .await
            .err(),
        Some(SafeHttpError::InvalidRedirect)
    );
}

#[tokio::test]
async fn http_errors_return_the_status_and_no_body() {
    let server = serve(
        response_bytes(
            "404 Not Found",
            &[("Content-Type", "text/html")],
            b"secret error page",
            true,
        ),
        false,
    )
    .await;
    let client = local_client(SafeHttpPolicy::default());
    match fetch(&client, &server.url("/"), &page_options())
        .await
        .expect("ok")
    {
        HopOutcome::Response(response) => {
            assert_eq!(response.status, 404);
            assert_eq!(response.body, Vec::<u8>::new());
        }
        other @ HopOutcome::Redirect { .. } => panic!("{other:?}"),
    }
}

// --- Time and cancellation ----------------------------------------------

#[tokio::test]
async fn a_stalled_body_hits_the_hop_deadline() {
    // Promises 10 bytes, sends 2, then stalls.
    let server = serve(
        response_bytes(
            "200 OK",
            &[("Content-Type", "text/plain"), ("Content-Length", "10")],
            b"ab",
            false,
        ),
        true,
    )
    .await;
    let client = local_client(SafeHttpPolicy::default());
    let quick = FetchOptions {
        timeout: Duration::from_millis(300),
        ..page_options()
    };
    assert_eq!(
        fetch(&client, &server.url("/"), &quick).await.err(),
        Some(SafeHttpError::Timeout)
    );
}

#[tokio::test]
async fn cancellation_stops_a_stalled_transfer() {
    let server = serve(
        response_bytes(
            "200 OK",
            &[("Content-Type", "text/plain"), ("Content-Length", "10")],
            b"ab",
            false,
        ),
        true,
    )
    .await;
    let client = local_client(SafeHttpPolicy::default());
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        trigger.cancel();
    });
    let started = std::time::Instant::now();
    let outcome = client
        .fetch_once(&server.url("/"), &page_options(), &cancel)
        .await;
    assert_eq!(outcome.err(), Some(SafeHttpError::Cancelled));
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn an_already_cancelled_token_makes_no_request() {
    let server = serve(ok_html(b"x"), false).await;
    let client = local_client(SafeHttpPolicy::default());
    let cancel = CancellationToken::new();
    cancel.cancel();
    let outcome = client
        .fetch_once(&server.url("/"), &page_options(), &cancel)
        .await;
    assert_eq!(outcome.err(), Some(SafeHttpError::Cancelled));
    assert!(server.requests.lock().expect("lock").is_empty());
}

// --- Pieces ------------------------------------------------------------

#[tokio::test]
async fn bounded_reader_errors_one_byte_past_the_limit_and_sets_the_flag() {
    let flag = LimitFlag::default();
    let mut ok =
        BoundedReader::new(&[1_u8; 10][..], 10, LimitFlag::clone(&flag));
    let mut sink = Vec::new();
    ok.read_to_end(&mut sink).await.expect("exactly the limit");
    assert_eq!(sink.len(), 10);
    assert!(!flag.load(Ordering::Acquire));
    let mut over =
        BoundedReader::new(&[1_u8; 11][..], 10, LimitFlag::clone(&flag));
    assert!(over.read_to_end(&mut Vec::new()).await.is_err());
    assert!(flag.load(Ordering::Acquire));
}

#[test]
fn content_type_and_encoding_parsing() {
    let parsed = parse_content_type("Text/HTML; Charset=\"GBK\"; x=y");
    assert_eq!(parsed.mime, "text/html");
    assert_eq!(parsed.charset.as_deref(), Some("GBK"));
    assert_eq!(parse_content_type("text/plain").charset, None);
    assert_eq!(classify_mime("application/vnd.api+json"), ContentKind::Text);
    assert_eq!(classify_mime("text/css"), ContentKind::Unsupported);
    let values = [HeaderValue::from_static("gzip, br")];
    assert_eq!(
        parse_encodings(values.iter()),
        Ok(vec![ContentEncoding::Gzip, ContentEncoding::Brotli])
    );
    let identity = [HeaderValue::from_static("identity")];
    assert_eq!(parse_encodings(identity.iter()), Ok(Vec::new()));
}

#[test]
fn errors_and_responses_never_mention_a_url_or_body() {
    let errors = [
        SafeHttpError::Blocked(BlockReason::PrivateAddress),
        SafeHttpError::Timeout,
        SafeHttpError::Cancelled,
        SafeHttpError::ResponseTooLarge,
        SafeHttpError::UnsupportedEncoding,
        SafeHttpError::UnsupportedContentType,
        SafeHttpError::InvalidRedirect,
        SafeHttpError::Transport(TransportKind::Dns),
    ];
    for error in errors {
        for text in [
            format!("{error}"),
            format!("{error:?}"),
            format!("{error:#?}"),
        ] {
            assert!(!text.contains("http") && !text.contains("://"), "{text}");
        }
    }
    let response = SafeHttpResponse {
        status: 200,
        content_type: None,
        kind: ContentKind::Html,
        body: b"https://secret.example/?token=1".to_vec(),
    };
    let redirect = HopOutcome::Redirect {
        status: 302,
        location: url("https://secret.example/?token=1"),
    };
    for text in [
        format!("{response:?}"),
        format!("{response:#?}"),
        format!("{redirect:?}"),
        format!("{redirect:#?}"),
    ] {
        assert!(
            !text.contains("secret") && !text.contains("token"),
            "{text}"
        );
    }
}
