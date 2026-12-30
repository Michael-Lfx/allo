//! Authorized public web discovery and page fetching.
//! Neither page content nor model output can expand authorized origins or leak
//! private context.
mod bind;
mod explicit;
mod search;
pub(crate) use explicit::{explicit_urls, is_only_url_like};
pub(crate) use search::{discovery, web_opted_out};

use flowy_http::safe_http::{
    ContentKind, HopOutcome, SafeHttpClient, SafeHttpError, SafeHttpResponse,
    Url,
};
use serde::Serialize;
use std::{collections::HashSet, future::Future, pin::Pin, sync::Arc};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio_util::sync::CancellationToken;

const MAX_CANDIDATE_HITS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WebAccess {
    pub fetch: bool,
    pub search: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WebError {
    InvalidInput,
    Forbidden,
    Unavailable,
    RateLimited,
    AccessRequired,
    Unreachable,
    EmptyResults,
    NoBody,
    Unsupported,
    TooLarge,
    RedirectLimit,
    Timeout,
    Cancelled,
    Revoked,
}

impl From<SafeHttpError> for WebError {
    fn from(error: SafeHttpError) -> Self {
        match error {
            SafeHttpError::Blocked(_) => Self::Forbidden,
            SafeHttpError::Timeout => Self::Timeout,
            SafeHttpError::Cancelled => Self::Cancelled,
            SafeHttpError::ResponseTooLarge => Self::TooLarge,
            SafeHttpError::UnsupportedEncoding
            | SafeHttpError::UnsupportedContentType => Self::Unsupported,
            SafeHttpError::InvalidRedirect | SafeHttpError::Transport(_) => {
                Self::Unreachable
            }
        }
    }
}

/// One candidate URL discovered by `WebSearch`. Discovery metadata alone is
/// never read page content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
}

type SearchFuture =
    Pin<Box<dyn Future<Output = Result<Vec<SearchHit>, WebError>> + Send>>;

/// The authorized provider sees only the approved minimal public query.
/// Returned hits are candidate metadata only, never read page evidence.
pub type SearchService = Arc<dyn Fn(String) -> SearchFuture + Send + Sync>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum Stage {
    Search,
    Page,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    pub original_url: String,
    pub final_url: String,
    pub fetched_at: String,
    pub text: String,
    pub truncated: bool,
}

#[derive(Clone)]
pub struct WebTools {
    http: SafeHttpClient,
    current: Arc<dyn Fn() -> Option<WebAccess> + Send + Sync>,
    search: Option<SearchService>,
}

impl WebTools {
    /// The authority must return None permanently once the issuing epoch ends.
    /// A configured service includes its own transport and independent credentials.
    pub fn new(
        http: SafeHttpClient,
        current: Arc<dyn Fn() -> Option<WebAccess> + Send + Sync>,
        search: Option<SearchService>,
    ) -> Self {
        Self {
            http,
            current,
            search,
        }
    }

    /// Expose only operations with both an account grant and a usable provider.
    pub fn access(&self) -> Option<WebAccess> {
        let mut access = (self.current)()?;
        access.search &= access.fetch && self.search.is_some();
        Some(access)
    }

    fn authorize(&self, search: bool) -> Result<(), WebError> {
        let access = (self.current)().ok_or(WebError::Revoked)?;
        if !access.fetch || (search && !access.search) {
            return Err(WebError::Forbidden);
        }
        if search && self.search.is_none() {
            return Err(WebError::Unavailable);
        }
        Ok(())
    }

    pub(super) fn parse_fetch_url(&self, raw: &str) -> Result<Url, WebError> {
        let text = raw.trim();
        if text.is_empty() || text.chars().any(explicit::ambiguous_character) {
            return Err(WebError::InvalidInput);
        }
        let Some((scheme, rest)) = text.split_once("://") else {
            return Err(WebError::InvalidInput);
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if authority.is_empty() || rest.contains("://") {
            return Err(WebError::InvalidInput);
        }
        let mut url = Url::parse(text).map_err(|_| WebError::InvalidInput)?;
        self.http.precheck_url(&url)?;
        if !(scheme.eq_ignore_ascii_case("http")
            || scheme.eq_ignore_ascii_case("https"))
            || !explicit::public_query(&url)
        {
            return Err(WebError::Forbidden);
        }
        url.set_fragment(None);
        Ok(url)
    }

    /// Discover candidate public URLs using a minimal public keyword query.
    /// Does not fetch any page body. Use `bind` for model turns so repeated
    /// calls share results and discovered URLs populate the fetch allowlist.
    pub async fn search(
        &self,
        query: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<SearchHit>, WebError> {
        if cancel.is_cancelled() {
            return Err(WebError::Cancelled);
        }
        self.authorize(true)?;
        let normalized = search::normalize_public_query(
            query,
            self.http.policy().max_query_bytes,
        )?;
        let discover = self.search.as_ref().ok_or(WebError::Unavailable)?;
        let raw_hits = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(WebError::Cancelled),
            result = tokio::time::timeout(
                self.http.policy().hop_timeout,
                discover(normalized),
            ) => result.unwrap_or(Err(WebError::Timeout))?,
        };
        if cancel.is_cancelled() {
            return Err(WebError::Cancelled);
        }
        self.authorize(true)?;
        if raw_hits.is_empty() {
            return Err(WebError::EmptyResults);
        }
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for mut hit in raw_hits {
            let Ok(url) = self.parse_fetch_url(&hit.url) else {
                continue;
            };
            let canonical = url.as_str().to_owned();
            if !seen.insert(canonical.clone()) {
                continue;
            }
            hit.url = canonical;
            out.push(hit);
            if out.len() >= MAX_CANDIDATE_HITS {
                break;
            }
        }
        if out.is_empty() {
            return Err(WebError::Forbidden);
        }
        Ok(out)
    }

    /// Fetch and extract inert text from one approved public URL without
    /// invoking search discovery.
    pub async fn fetch(
        &self,
        raw_url: &str,
        cancel: &CancellationToken,
    ) -> Result<Evidence, WebError> {
        if cancel.is_cancelled() {
            return Err(WebError::Cancelled);
        }
        self.authorize(false)?;
        let url = self.parse_fetch_url(raw_url)?;
        let task = self.fetch_checked(url, cancel);
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(WebError::Cancelled),
            result = tokio::time::timeout(self.http.policy().hop_timeout, task) => {
                result.unwrap_or(Err(WebError::Timeout))
            }
        };
        if cancel.is_cancelled() {
            return Err(WebError::Cancelled);
        }
        self.authorize(false)?;
        result
    }

    async fn fetch_checked(
        &self,
        mut url: Url,
        cancel: &CancellationToken,
    ) -> Result<Evidence, WebError> {
        url.set_fragment(None);
        let original = url.clone();
        let options = self.http.policy().page_options();
        for _ in 0..=5 {
            self.authorize(false)?;
            if !explicit::public_query(&url) {
                return Err(WebError::Forbidden);
            }
            let hop = self.http.fetch_once(&url, &options, cancel).await?;
            match hop {
                HopOutcome::Redirect { mut location, .. } => {
                    location.set_fragment(None);
                    if location == url
                        || (url.scheme() == "https"
                            && location.scheme() != "https")
                    {
                        return Err(WebError::Forbidden);
                    }
                    url = location;
                }
                HopOutcome::Response(response) => {
                    self.authorize(false)?;
                    return tokio::task::spawn_blocking(move || {
                        extract(original, url, response)
                    })
                    .await
                    .map_err(|_| WebError::Unavailable)?;
                }
            }
        }
        Err(WebError::RedirectLimit)
    }
}

fn extract(
    original: Url,
    final_url: Url,
    response: SafeHttpResponse,
) -> Result<Evidence, WebError> {
    match response.status {
        200..=299 => (),
        401 | 403 => return Err(WebError::AccessRequired),
        429 => return Err(WebError::RateLimited),
        _ => return Err(WebError::Unreachable),
    }
    let body = std::str::from_utf8(&response.body)
        .map_err(|_| WebError::Unsupported)?;
    let mut text = match response.kind {
        ContentKind::Html => {
            crate::client::static_html(body).map_err(|_| WebError::NoBody)?
        }
        ContentKind::Text => body.trim().to_owned(),
        ContentKind::Unsupported => return Err(WebError::Unsupported),
    };
    if text.is_empty() {
        return Err(WebError::NoBody);
    }
    let length = text.floor_char_boundary(16 * 1024);
    let truncated = length < text.len();
    text.truncate(length);
    Ok(Evidence {
        original_url: original.into(),
        final_url: final_url.into(),
        fetched_at: OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .map_err(|_| WebError::Unavailable)?,
        text,
        truncated,
    })
}
