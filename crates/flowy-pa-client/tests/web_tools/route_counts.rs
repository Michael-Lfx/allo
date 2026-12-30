use super::{Site, http};
use flowy_pa_client::web_tools::{WebAccess, WebError, WebTools};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn source_route_counts_are_from_an_enabled_transport() {
    let site = Site::serve().await;
    let granted = Arc::new(AtomicBool::new(true));
    let active = granted.clone();
    let tools = WebTools::new(
        http(),
        Arc::new(move || {
            Some(WebAccess {
                fetch: true,
                search: active.load(Ordering::Acquire),
            })
        }),
        Some(site.search_service()),
    );
    let log = || site.requests.lock().unwrap().clone();
    let searches = |rows: &[String]| {
        rows.iter()
            .filter(|row| row.starts_with("GET /search?"))
            .count()
    };
    let pages = |rows: &[String]| {
        rows.iter()
            .filter(|row| row.starts_with("GET /article "))
            .count()
    };
    let url = site.base.join("article").unwrap();
    let key = uuid::Uuid::now_v7().to_string();
    let bound = tools.bind(key.clone(), None, url.to_string());
    let caps = bound(&key, None).unwrap();
    assert!(caps.search.is_none());
    let fetch = caps.fetch.unwrap();
    let evidence: serde_json::Value = serde_json::from_str(
        &fetch(url.to_string(), CancellationToken::new())
            .await
            .unwrap(),
    )
    .unwrap();
    let known = log();
    assert_eq!(evidence["source"]["finalUrl"], url.as_str());
    assert_eq!(evidence["source"]["text"], "Report 2026-12-01");
    assert_eq!(known.len(), 1);
    assert_eq!(pages(&known), 1);

    let query = "public meeting";
    let next = uuid::Uuid::now_v7().to_string();
    let pending = tools.bind(next.clone(), None, query.to_owned());
    let earlier = pending(&next, None).unwrap().search.unwrap();
    granted.store(false, Ordering::Release);
    assert!(pending(&next, None).is_none());
    assert!(
        earlier(query.to_owned(), CancellationToken::new())
            .await
            .is_err()
    );
    let denied = tools
        .search(query, &CancellationToken::new())
        .await
        .err()
        .unwrap();
    assert_eq!(denied, WebError::Forbidden);
    let after_denial = log();
    let ungranted = &after_denial[known.len()..];

    granted.store(true, Ordering::Release);
    let hits = tools
        .search(query, &CancellationToken::new())
        .await
        .unwrap();
    assert!(!hits.is_empty());
    let discovered = tools
        .fetch(&hits[0].url, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        discovered.text,
        evidence["source"]["text"].as_str().unwrap()
    );
    let all = log();
    let positive = &all[after_denial.len()..];
    assert_eq!(positive.len(), 2);
    assert!(positive[0].starts_with("GET /search?q=public+meeting "));
    assert!(positive[1].starts_with("GET /article "));
    println!(
        "source_route_counts {}",
        serde_json::json!({
            "knownSearches": searches(&known),
            "knownFetches": pages(&known),
            "ungrantedSearches": searches(ungranted),
            "ungrantedTotal": ungranted.len(),
            "denial": denied,
            "positiveSearches": searches(positive),
            "positiveFetches": pages(positive),
        })
    );
    assert!(ungranted.is_empty());
}
