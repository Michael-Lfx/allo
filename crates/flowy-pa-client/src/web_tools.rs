//! Authorized public sources. Neither page content nor the model supplies a new target.
mod bind;
mod explicit;
mod search;
pub(crate) use explicit::explicit_url;
pub(crate) use search::{discovery, topic};

use flowy_http::safe_http::{
    ContentKind, HopOutcome, SafeHttpClient, SafeHttpError, SafeHttpResponse,
    Url,
};
use serde::Serialize;
use std::{future::Future, pin::Pin, sync::Arc};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio_util::sync::CancellationToken;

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

type SearchFuture =
    Pin<Box<dyn Future<Output = Result<Option<Url>, WebError>> + Send>>;

/// The authorized provider sees only the approved query. A hit alone is not evidence.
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

    fn address(&self, input: &str) -> Result<Option<Url>, WebError> {
        if input.is_empty() || input.chars().any(char::is_control) {
            return Err(WebError::InvalidInput);
        }
        if let Ok(url) = Url::parse(input) {
            self.http.precheck_url(&url)?;
            return Ok(Some(url));
        }
        if input.contains("://")
            || input.starts_with("//")
            || input.contains('\\')
            || input.len() > self.http.policy().max_query_bytes
        {
            return Err(WebError::InvalidInput);
        }
        Ok(None)
    }

    /// The caller supplies a single approved public address or a minimal query.
    /// Instructions and context never form a query here.
    /// Use bind for model turns so repeated calls share the outcome.
    pub async fn read(
        &self,
        input: &str,
        cancel: &CancellationToken,
    ) -> Result<Evidence, WebError> {
        self.read_staged(input, cancel, &mut Stage::Page).await
    }

    async fn read_staged(
        &self,
        input: &str,
        cancel: &CancellationToken,
        stage: &mut Stage,
    ) -> Result<Evidence, WebError> {
        let input = input.trim();
        let direct = self.address(input)?;
        let search = direct.is_none();
        let task = self.read_checked(input, direct, cancel, stage);
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(WebError::Cancelled),
            result = tokio::time::timeout(self.http.policy().hop_timeout,task) => {
                result.unwrap_or(Err(WebError::Timeout))
            }
        };
        if cancel.is_cancelled() {
            return Err(WebError::Cancelled);
        }
        self.authorize(search)?;
        result
    }

    async fn read_checked(
        &self,
        query: &str,
        direct: Option<Url>,
        cancel: &CancellationToken,
        stage: &mut Stage,
    ) -> Result<Evidence, WebError> {
        let search = direct.is_none();
        self.authorize(search)?;
        let mut url = match direct {
            Some(url) => url,
            None => {
                *stage = Stage::Search;
                let discover =
                    self.search.as_ref().ok_or(WebError::Unavailable)?;
                discover(query.to_owned())
                    .await?
                    .ok_or(WebError::EmptyResults)?
            }
        };
        *stage = Stage::Page;
        url.set_fragment(None);
        let original = url.clone();
        let options = self.http.policy().page_options();
        for _ in 0..=5 {
            self.authorize(search)?;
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
                    self.authorize(search)?;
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
