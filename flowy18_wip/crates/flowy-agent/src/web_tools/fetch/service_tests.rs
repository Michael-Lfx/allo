//! End-to-end tests of the hop loop against a scripted local HTTP server.
//!
//! The server answers on loopback, so these tests use `AllowLoopbackIpPolicy`
//! from `flowy-net`'s `test-support` feature. One test uses the production
//! policy to prove loopback is refused there.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use flowy_agent_core::CancelToken;
use flowy_net::safe_http::{
    AllowLoopbackIpPolicy, FakeDnsResolver, SafeHttpClient, SafeHttpPolicy, Url,
};

use super::{
    BlockReason, FetchConfig, FetchFailure, FetchOutcome, FetchRequest,
    FetchService, FetchStatus, FetchedPage, ShellReason,
};

// ---- scripted server ---------------------------------------------------

struct Server {
    port: u16,
    hits: Arc<Mutex<Vec<String>>>,
    peak: Arc<AtomicUsize>,
}

impl Server {
    fn count(&self, path: &str) -> usize {
        self.hits
            .lock()
            .expect("hits lock")
            .iter()
            .filter(|hit| hit.as_str() == path)
            .count()
    }

    fn url(&self, path: &str) -> Url {
        Url::parse(&format!("http://127.0.0.1:{}{path}", self.port))
            .expect("test url")
    }

    fn request(&self, session: &str, path: &str) -> FetchRequest {
        FetchRequest {
            session_id: session.to_owned(),
            url: self.url(path),
        }
    }
}

type Routes = HashMap<String, (String, u64)>;

/// `(path, raw response, delay in ms)`. Unknown paths answer `404`. Only
/// delayed routes count towards `peak`, the highest number of them in flight.
fn serve(routes: Vec<(&str, String, u64)>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let routes: Arc<Routes> = Arc::new(
        routes
            .into_iter()
            .map(|(path, response, delay)| (path.to_owned(), (response, delay)))
            .collect(),
    );
    let hits = Arc::new(Mutex::new(Vec::new()));
    let current = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (shared_hits, shared_peak) = (Arc::clone(&hits), Arc::clone(&peak));
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let routes = Arc::clone(&routes);
            let hits = Arc::clone(&shared_hits);
            let current = Arc::clone(&current);
            let peak = Arc::clone(&shared_peak);
            thread::spawn(move || {
                handle(stream, &routes, &hits, &current, &peak);
            });
        }
    });
    Server { port, hits, peak }
}

fn handle(
    mut stream: TcpStream,
    routes: &Routes,
    hits: &Mutex<Vec<String>>,
    current: &AtomicUsize,
    peak: &AtomicUsize,
) {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 1024];
    while !buffer.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
        }
    }
    let head = String::from_utf8_lossy(&buffer).into_owned();
    let path = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_owned();
    hits.lock().expect("hits lock").push(path.clone());
    let (response, delay) = routes
        .get(&path)
        .cloned()
        .unwrap_or_else(|| (status("404 Not Found"), 0));
    if delay > 0 {
        let now = current.fetch_add(1, Ordering::SeqCst) + 1;
        peak.fetch_max(now, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(delay));
        current.fetch_sub(1, Ordering::SeqCst);
    }
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn http(status_line: &str, content_type: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn html(body: &str) -> String {
    http("200 OK", "text/html; charset=utf-8", body)
}

fn text(body: &str) -> String {
    http("200 OK", "text/plain", body)
}

fn status(line: &str) -> String {
    http(line, "text/plain", "")
}

fn redirect(line: &str, to: &str) -> String {
    format!(
        "HTTP/1.1 {line}\r\nLocation: {to}\r\nContent-Length: 0\r\n\
         Connection: close\r\n\r\n"
    )
}

fn article() -> String {
    let paragraph = "The quarterly report explains how the storage layer was rebuilt, \
        why the migration took three attempts, and which metrics improved afterwards. ";
    format!(
        "<html><head><title>Storage report</title></head><body>\
         <article><h1>Storage report</h1><p>{}</p></article></body></html>",
        paragraph.repeat(6)
    )
}

// ---- helpers -----------------------------------------------------------

fn service_with(config: FetchConfig) -> FetchService {
    let client = SafeHttpClient::with_parts(
        SafeHttpPolicy::default(),
        Arc::new(AllowLoopbackIpPolicy),
        Arc::new(FakeDnsResolver::new(vec![Vec::new()])),
    );
    FetchService::new(client, config)
}

fn service() -> FetchService {
    service_with(FetchConfig::default())
}

async fn get(service: &FetchService, request: &FetchRequest) -> FetchOutcome {
    service.fetch(request, &CancelToken::new()).await
}

fn page(outcome: &FetchOutcome) -> &FetchedPage {
    match outcome {
        FetchOutcome::Page(page) => page,
        other => panic!("expected a page, got {other:?}"),
    }
}

fn failure(outcome: &FetchOutcome) -> FetchFailure {
    match outcome {
        FetchOutcome::Failed(failure) => *failure,
        other => panic!("expected a failure, got {other:?}"),
    }
}

// ---- pages and redirects -----------------------------------------------

#[tokio::test]
async fn a_page_comes_back_as_markdown() {
    let server = serve(vec![("/a", html(&article()), 0)]);
    let outcome = get(&service(), &server.request("s", "/a")).await;
    let fetched = page(&outcome);
    assert!(fetched.markdown.contains("quarterly report"));
    assert_eq!(fetched.final_url.path(), "/a");
    assert_eq!(outcome.status(), FetchStatus::Ok);
}

#[tokio::test]
async fn redirects_are_followed_and_the_final_url_is_reported() {
    let server = serve(vec![
        ("/a", redirect("302 Found", "/b"), 0),
        ("/b", html(&article()), 0),
    ]);
    let outcome = get(&service(), &server.request("s", "/a")).await;
    let fetched = page(&outcome);
    assert_eq!(fetched.requested_url.path(), "/a");
    assert_eq!(fetched.final_url.path(), "/b");
}

#[tokio::test]
async fn a_redirect_loop_stops_at_the_hop_limit() {
    let server = serve(vec![("/loop", redirect("302 Found", "/loop"), 0)]);
    let outcome = get(&service(), &server.request("s", "/loop")).await;
    assert_eq!(
        failure(&outcome),
        FetchFailure::blocked(BlockReason::RedirectLimit)
    );
    assert_eq!(
        server.count("/loop"),
        6,
        "first request plus five redirects"
    );
}

#[tokio::test]
async fn http_errors_report_the_status_and_nothing_else() {
    let server = serve(Vec::new());
    let outcome = get(&service(), &server.request("s", "/missing")).await;
    assert_eq!(failure(&outcome), FetchFailure::http(404));
}

#[tokio::test]
async fn a_short_meta_refresh_is_followed() {
    let forward = "<html><head><meta http-equiv=\"refresh\" content=\"0;url=/n\">\
                   </head><body><p>Moved</p></body></html>";
    let server =
        serve(vec![("/m", html(forward), 0), ("/n", html(&article()), 0)]);
    let outcome = get(&service(), &server.request("s", "/m")).await;
    assert_eq!(page(&outcome).final_url.path(), "/n");
}

#[tokio::test]
async fn a_slow_meta_refresh_is_not_followed() {
    let forward = "<html><head><meta http-equiv=\"refresh\" content=\"30;url=/n\">\
                   </head><body><p>Moved</p></body></html>";
    let server = serve(vec![
        ("/slow", html(forward), 0),
        ("/n", html(&article()), 0),
    ]);
    let outcome = get(&service(), &server.request("s", "/slow")).await;
    assert_eq!(page(&outcome).final_url.path(), "/slow");
    assert_eq!(server.count("/n"), 0);
}

#[tokio::test]
async fn a_fractional_meta_refresh_over_five_seconds_is_not_followed() {
    let forward = "<html><head><meta http-equiv=\"refresh\" content=\"5.9;url=/n\">\
                   </head><body><p>Moved</p></body></html>";
    let server = serve(vec![
        ("/fractional", html(forward), 0),
        ("/n", html(&article()), 0),
    ]);
    let outcome = get(&service(), &server.request("s", "/fractional")).await;
    assert_eq!(page(&outcome).final_url.path(), "/fractional");
    assert_eq!(server.count("/n"), 0);
}

#[tokio::test]
async fn a_javascript_shell_asks_for_rendering() {
    let shell = "<html><body><div id=\"root\"></div>\
                 <noscript>Please enable JavaScript.</noscript></body></html>";
    let server = serve(vec![("/spa", html(shell), 0)]);
    let outcome = get(&service(), &server.request("s", "/spa")).await;
    match outcome {
        FetchOutcome::NeedsRender(reason) => {
            assert_eq!(reason, ShellReason::NoscriptNotice);
        }
        other => panic!("expected needs_render, got {other:?}"),
    }
}

// ---- robots.txt --------------------------------------------------------

#[tokio::test]
async fn robots_rules_are_enforced_and_cached_per_origin() {
    let server = serve(vec![
        ("/robots.txt", text("User-agent: *\nDisallow: /private"), 0),
        ("/private", html(&article()), 0),
        ("/public", html(&article()), 0),
        ("/public2", html(&article()), 0),
    ]);
    let service = service();
    let denied = get(&service, &server.request("s", "/private")).await;
    assert_eq!(failure(&denied).status, FetchStatus::RobotsDisallowed);
    assert_eq!(server.count("/private"), 0, "the page is never requested");
    page(&get(&service, &server.request("s", "/public")).await);
    page(&get(&service, &server.request("s", "/public2")).await);
    assert_eq!(server.count("/robots.txt"), 1);
}

#[tokio::test]
async fn a_group_for_the_product_token_applies() {
    let server = serve(vec![
        (
            "/robots.txt",
            text(
                "User-agent: FlowyBot\nDisallow: /\n\nUser-agent: *\nAllow: /",
            ),
            0,
        ),
        ("/a", html(&article()), 0),
    ]);
    let outcome = get(&service(), &server.request("s", "/a")).await;
    assert_eq!(failure(&outcome).status, FetchStatus::RobotsDisallowed);
}

#[tokio::test]
async fn a_missing_or_forbidden_robots_file_allows() {
    for line in [
        "404 Not Found",
        "410 Gone",
        "401 Unauthorized",
        "403 Forbidden",
    ] {
        let server = serve(vec![
            ("/robots.txt", status(line), 0),
            ("/a", html(&article()), 0),
        ]);
        let outcome = get(&service(), &server.request("s", "/a")).await;
        assert_eq!(outcome.status(), FetchStatus::Ok, "{line}");
    }
}

#[tokio::test]
async fn an_unhandled_redirect_status_on_robots_denies_conservatively() {
    let server = serve(vec![
        ("/robots.txt", status("300 Multiple Choices"), 0),
        ("/a", html(&article()), 0),
    ]);
    let outcome = get(&service(), &server.request("s", "/a")).await;
    assert_eq!(failure(&outcome).status, FetchStatus::RobotsDisallowed);
    assert_eq!(server.count("/a"), 0);
}

#[tokio::test]
async fn a_server_error_on_robots_denies_and_is_cached() {
    let server = serve(vec![
        ("/robots.txt", status("503 Service Unavailable"), 0),
        ("/p", html(&article()), 0),
        ("/q", html(&article()), 0),
    ]);
    let service = service();
    let first = get(&service, &server.request("s", "/p")).await;
    let second = get(&service, &server.request("s", "/q")).await;
    assert_eq!(failure(&first).status, FetchStatus::RobotsDisallowed);
    assert_eq!(failure(&second).status, FetchStatus::RobotsDisallowed);
    assert_eq!(server.count("/robots.txt"), 1);
    assert_eq!(server.count("/p") + server.count("/q"), 0);
}

#[tokio::test]
async fn a_redirected_robots_file_is_followed_without_a_second_robots_lookup() {
    let server = serve(vec![
        (
            "/robots.txt",
            redirect("301 Moved Permanently", "/real-robots"),
            0,
        ),
        ("/real-robots", text("User-agent: *\nDisallow: /x"), 0),
        ("/x", html(&article()), 0),
    ]);
    let outcome = get(&service(), &server.request("s", "/x")).await;
    assert_eq!(failure(&outcome).status, FetchStatus::RobotsDisallowed);
    assert_eq!(server.count("/robots.txt"), 1);
    assert_eq!(server.count("/real-robots"), 1);
}

#[tokio::test]
async fn a_robots_redirect_loop_denies_after_five_hops() {
    let server = serve(vec![
        ("/robots.txt", redirect("302 Found", "/robots.txt"), 0),
        ("/a", html(&article()), 0),
    ]);
    let outcome = get(&service(), &server.request("s", "/a")).await;
    assert_eq!(failure(&outcome).status, FetchStatus::RobotsDisallowed);
    assert_eq!(server.count("/robots.txt"), 6);
}

#[tokio::test]
async fn robots_requests_share_the_per_host_limit_with_pages() {
    let routes: Vec<(&str, String, u64)> = ["/a", "/b", "/c", "/d"]
        .into_iter()
        .map(|path| (path, html(&article()), 0))
        .chain(std::iter::once((
            "/robots.txt",
            text("User-agent: *\nAllow: /"),
            150,
        )))
        .collect();
    let server = serve(routes);
    let service = Arc::new(service_with(FetchConfig {
        max_per_host: 1,
        ..FetchConfig::default()
    }));
    let mut tasks = Vec::new();
    for path in ["/a", "/b", "/c", "/d"] {
        let service = Arc::clone(&service);
        let request = server.request("s", path);
        tasks.push(tokio::spawn(async move {
            service.fetch(&request, &CancelToken::new()).await.status()
        }));
    }
    for task in tasks {
        assert_eq!(task.await.expect("task joins"), FetchStatus::Ok);
    }
    assert!(server.peak.load(Ordering::SeqCst) <= 1);
}

// ---- cache, cancellation, deadline, limits -----------------------------

#[tokio::test]
async fn results_are_cached_per_session_only() {
    let server = serve(vec![("/a", html(&article()), 0)]);
    let service = service();
    page(&get(&service, &server.request("one", "/a")).await);
    page(&get(&service, &server.request("one", "/a")).await);
    assert_eq!(server.count("/a"), 1);
    page(&get(&service, &server.request("two", "/a")).await);
    assert_eq!(server.count("/a"), 2);
}

#[tokio::test]
async fn a_fragment_does_not_defeat_the_cache() {
    let server = serve(vec![("/a", html(&article()), 0)]);
    let service = service();
    page(&get(&service, &server.request("s", "/a")).await);
    page(&get(&service, &server.request("s", "/a#section")).await);
    assert_eq!(server.count("/a"), 1);
}

#[tokio::test]
async fn failures_are_not_cached() {
    let server = serve(vec![("/robots.txt", status("404 Not Found"), 0)]);
    let service = service();
    get(&service, &server.request("s", "/gone")).await;
    get(&service, &server.request("s", "/gone")).await;
    assert_eq!(server.count("/gone"), 2);
}

#[tokio::test]
async fn an_already_cancelled_call_makes_no_request() {
    let server = serve(vec![("/a", html(&article()), 0)]);
    let cancel = CancelToken::new();
    cancel.cancel();
    let outcome = service().fetch(&server.request("s", "/a"), &cancel).await;
    assert_eq!(failure(&outcome).status, FetchStatus::Cancelled);
    assert_eq!(server.count("/a") + server.count("/robots.txt"), 0);
}

#[tokio::test]
async fn cancelling_during_the_transfer_ends_the_call() {
    let server = serve(vec![("/slow", html(&article()), 5_000)]);
    let service = Arc::new(service());
    let cancel = CancelToken::new();
    let request = server.request("s", "/slow");
    let task = {
        let (service, cancel) = (Arc::clone(&service), cancel.clone());
        tokio::spawn(async move { service.fetch(&request, &cancel).await })
    };
    let arrived_deadline = std::time::Instant::now()
        + flowy_core::test_wait_timeout(Duration::from_secs(5));
    while server.count("/slow") == 0
        && std::time::Instant::now() < arrived_deadline
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        server.count("/slow") >= 1,
        "fetch must reach mock server before cancellation"
    );
    cancel.cancel();
    let outcome = task.await.expect("task joins");
    assert_eq!(failure(&outcome).status, FetchStatus::Cancelled);
}

#[tokio::test]
async fn the_total_deadline_covers_the_whole_call() {
    let server = serve(vec![("/slow", html(&article()), 600)]);
    let service = service_with(FetchConfig {
        total_deadline: Duration::from_millis(150),
        ..FetchConfig::default()
    });
    let outcome = get(&service, &server.request("s", "/slow")).await;
    assert_eq!(failure(&outcome).status, FetchStatus::Timeout);
}

#[tokio::test]
async fn a_deadline_returns_without_waiting_for_blocking_extraction() {
    let large = format!(
        "<html><body>{}</body></html>",
        "<p>bounded parser work</p>".repeat(100_000),
    );
    let server = serve(vec![
        ("/large", html(&large), 0),
        ("/small", html(&article()), 0),
    ]);
    let service = service_with(FetchConfig {
        total_deadline: Duration::from_millis(100),
        max_parsing: 1,
        limits: super::ExtractLimits {
            max_elements: 120_000,
            ..super::ExtractLimits::default()
        },
        ..FetchConfig::default()
    });
    let started = std::time::Instant::now();
    let first_request = server.request("s", "/large");
    let first_cancel = CancelToken::new();
    let first = service.fetch(&first_request, &first_cancel);
    assert_eq!(first.await.status(), FetchStatus::Timeout);
    let max_return = if cfg!(debug_assertions) {
        Duration::from_millis(2_000)
    } else {
        Duration::from_millis(500)
    };
    assert!(
        started.elapsed() < max_return,
        "timed-out fetch took {:?} (limit {max_return:?})",
        started.elapsed()
    );

    // Wait for the detached `-O0` HTML parser to finish and release the single
    // `max_parsing = 1` permit without hardcoding an `-O2` parse duration.
    let permit_deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut recovered = false;
    while std::time::Instant::now() < permit_deadline {
        let second_request = server.request("s", "/small");
        let second_cancel = CancelToken::new();
        let second = service.fetch(&second_request, &second_cancel).await;
        if second.status() == FetchStatus::Ok {
            recovered = true;
            break;
        }
        assert_eq!(second.status(), FetchStatus::Timeout);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        recovered,
        "the detached parser failed to release its permit within 20s"
    );
}

#[tokio::test]
async fn no_more_than_two_requests_run_against_one_host() {
    let routes: Vec<(&str, String, u64)> =
        ["/p1", "/p2", "/p3", "/p4", "/p5", "/p6"]
            .into_iter()
            .map(|path| (path, html(&article()), 150))
            .collect();
    let server = serve(routes);
    let service = Arc::new(service());
    let mut tasks = Vec::new();
    for index in 1..=6 {
        let service = Arc::clone(&service);
        let request = server.request("s", &format!("/p{index}"));
        tasks.push(tokio::spawn(async move {
            service.fetch(&request, &CancelToken::new()).await.status()
        }));
    }
    for task in tasks {
        assert_eq!(task.await.expect("task joins"), FetchStatus::Ok);
    }
    assert!(server.peak.load(Ordering::SeqCst) <= 2);
}

// ---- transport refusals ------------------------------------------------

#[tokio::test]
async fn the_production_policy_refuses_loopback_without_calling_it_robots() {
    let service = FetchService::new(
        SafeHttpClient::new(SafeHttpPolicy::default()),
        FetchConfig::default(),
    );
    let request = FetchRequest {
        session_id: "s".to_owned(),
        url: Url::parse("http://127.0.0.1:9/").expect("url"),
    };
    let outcome = get(&service, &request).await;
    assert_eq!(
        failure(&outcome),
        FetchFailure::blocked(BlockReason::PrivateAddress)
    );
}

#[tokio::test]
async fn url_rules_are_checked_before_any_request() {
    let service = service();
    for raw in [
        "ftp://example.com/",
        "file:///etc/hosts",
        "http://localhost/",
    ] {
        let request = FetchRequest {
            session_id: "s".to_owned(),
            url: Url::parse(raw).expect("url"),
        };
        let outcome = get(&service, &request).await;
        assert_eq!(outcome.status(), FetchStatus::Blocked, "{raw}");
    }
}

#[tokio::test]
async fn debug_output_carries_no_url_or_page_text() {
    let server = serve(vec![("/secret-path", html(&article()), 0)]);
    let outcome = get(&service(), &server.request("s", "/secret-path")).await;
    let debug =
        format!("{outcome:?} {:?}", server.request("s", "/secret-path"));
    assert!(!debug.contains("secret-path"));
    assert!(!debug.contains("127.0.0.1"));
    assert!(!debug.contains("quarterly"));
}
#[tokio::test]
async fn credentials_in_a_url_are_refused() {
    let mut url = Url::parse("http://example.com/").expect("url");
    url.set_username("user").expect("username");
    url.set_password(Some("pw")).expect("password");
    let request = FetchRequest {
        session_id: "s".to_owned(),
        url,
    };
    let outcome = get(&service(), &request).await;
    assert_eq!(
        failure(&outcome),
        FetchFailure::blocked(BlockReason::UserinfoNotAllowed)
    );
}
