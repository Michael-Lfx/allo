//! Orchestration of one `web_fetch` call.
//!
//! [`FetchService::fetch`] drives the hop loop. Per hop, in order:
//! URL pre-check, `robots.txt`, one transport hop, then either a redirect, a
//! meta refresh or the extracted page. HTTP redirects and meta refreshes share
//! one budget of [`MAX_HOPS`].
//!
//! Limits: a global slot count, a per-host slot count, a separate slot count
//! for the blocking parser, one total deadline for the whole chain, and a
//! per-session result cache. Nothing here can print a URL or page text.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use flowy_agent_core::CancelToken;
use flowy_net::safe_http::{
    HopOutcome, SafeHttpClient, SafeHttpError, SafeHttpResponse, Url,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};

use super::cache::TtlCache;
use super::extract::{ExtractInput, ExtractLimits, extract_page};
use super::providers::FetchProvider;
use super::robots::{
    HostLimiter, HostPermitError, RobotsChecker, RobotsVerdict,
};
use super::routing::FetchRouter;
use super::shell_detect::{SHELL_TEXT_CHARS, ShellReason, count_visible_chars};
use super::types::{
    BlockReason, ExtractError, ExtractedPage, Extractor, FetchStatus,
};

/// Redirects and meta refreshes followed per call.
pub const MAX_HOPS: usize = 5;
/// Longest meta refresh delay that is followed.
pub const MAX_REFRESH_DELAY_SECS: u64 = 5;

/// How long a task remains blocked after its DNS resolver returns fake-IP space.
const FAKE_IP_CIRCUIT_TTL: Duration = Duration::from_mins(30);
/// Bound the number of remembered task IDs in the circuit breaker.
const FAKE_IP_CIRCUIT_CAPACITY: usize = 1_024;

/// Tunables of [`FetchService`].
#[derive(Debug, Clone)]
pub struct FetchConfig {
    /// Covers the whole hop chain, once a global slot is held.
    pub total_deadline: Duration,
    pub max_concurrent: usize,
    pub max_per_host: usize,
    /// Pages being parsed on the blocking pool at the same time.
    pub max_parsing: usize,
    pub cache_capacity: usize,
    pub cache_ttl: Duration,
    pub limits: ExtractLimits,
}

impl Default for FetchConfig {
    fn default() -> Self {
        Self {
            total_deadline: Duration::from_secs(15),
            max_concurrent: 4,
            max_per_host: 2,
            max_parsing: 2,
            cache_capacity: 64,
            cache_ttl: Duration::from_mins(10),
            limits: ExtractLimits::default(),
        }
    }
}

/// One call. `Debug` is hand-written: the URL must not reach logs.
pub struct FetchRequest {
    pub session_id: String,
    pub url: Url,
}

impl fmt::Debug for FetchRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FetchRequest").finish_non_exhaustive()
    }
}

/// A fetched and sanitized page.
#[derive(Clone)]
pub struct FetchedPage {
    pub requested_url: Url,
    pub final_url: Url,
    pub title: Option<String>,
    pub markdown: String,
    pub extractor: Extractor,
}

impl fmt::Debug for FetchedPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FetchedPage")
            .field("markdown_bytes", &self.markdown.len())
            .field("extractor", &self.extractor)
            .finish_non_exhaustive()
    }
}

/// Why a call produced no page. Only fixed categories and numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchFailure {
    pub status: FetchStatus,
    pub block: Option<BlockReason>,
    pub http_status: Option<u16>,
    pub error_kind: Option<&'static str>,
}

impl FetchFailure {
    #[must_use]
    pub const fn with_status(status: FetchStatus) -> Self {
        Self {
            status,
            block: None,
            http_status: None,
            error_kind: None,
        }
    }

    #[must_use]
    pub const fn blocked(reason: BlockReason) -> Self {
        Self {
            block: Some(reason),
            ..Self::with_status(FetchStatus::Blocked)
        }
    }

    #[must_use]
    pub const fn http(status: u16) -> Self {
        Self {
            http_status: Some(status),
            ..Self::with_status(FetchStatus::HttpError)
        }
    }

    #[must_use]
    pub const fn transport(kind: &'static str) -> Self {
        Self {
            error_kind: Some(kind),
            ..Self::with_status(FetchStatus::TransportError)
        }
    }
}

/// Result of one call.
#[derive(Clone)]
pub enum FetchOutcome {
    Page(Arc<FetchedPage>),
    /// The page only works with a JavaScript runtime.
    NeedsRender(ShellReason),
    Failed(FetchFailure),
}

impl FetchOutcome {
    #[must_use]
    pub const fn status(&self) -> FetchStatus {
        match self {
            Self::Page(_) => FetchStatus::Ok,
            Self::NeedsRender(_) => FetchStatus::NeedsRender,
            Self::Failed(failure) => failure.status,
        }
    }
}

impl fmt::Debug for FetchOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Page(page) => f.debug_tuple("Page").field(page).finish(),
            Self::NeedsRender(reason) => {
                f.debug_tuple("NeedsRender").field(reason).finish()
            }
            Self::Failed(failure) => {
                f.debug_tuple("Failed").field(failure).finish()
            }
        }
    }
}

/// Safe page retrieval with limits, `robots.txt` and a result cache.
pub struct FetchService {
    client: SafeHttpClient,
    providers: Option<FetchRouter>,
    robots: RobotsChecker,
    config: FetchConfig,
    global: Arc<Semaphore>,
    parsing: Arc<Semaphore>,
    hosts: Arc<HostLimiter>,
    cache: TtlCache<(String, String), Arc<FetchedPage>>,
    /// Session/task IDs whose DNS lookup hit the fake-IP range.
    ///
    /// This is deliberately separate from the page cache: a cached page can
    /// still be served without network access, but no new network fetch is
    /// started for a tripped task until the entry expires.
    fake_ip_blocked_sessions: TtlCache<String, ()>,
}

impl fmt::Debug for FetchService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FetchService").finish_non_exhaustive()
    }
}

impl FetchService {
    #[must_use]
    pub fn new(client: SafeHttpClient, config: FetchConfig) -> Self {
        let hosts = Arc::new(HostLimiter::new(config.max_per_host));
        Self {
            robots: RobotsChecker::new(client.clone(), Arc::clone(&hosts)),
            providers: None,
            global: Arc::new(Semaphore::new(config.max_concurrent.max(1))),
            parsing: Arc::new(Semaphore::new(config.max_parsing.max(1))),
            hosts,
            cache: TtlCache::new(config.cache_capacity, config.cache_ttl),
            fake_ip_blocked_sessions: TtlCache::new(
                FAKE_IP_CIRCUIT_CAPACITY,
                FAKE_IP_CIRCUIT_TTL,
            ),
            client,
            config,
        }
    }

    /// Production uses providers first; local-only construction stays useful
    /// for direct transport tests and callers that need no cloud extraction.
    pub(super) fn with_providers(
        mut self,
        providers: Vec<Arc<dyn FetchProvider>>,
    ) -> Self {
        self.providers = Some(FetchRouter::new(providers));
        self
    }

    /// Fetch `request.url`, following redirects and short meta refreshes.
    pub async fn fetch(
        &self,
        request: &FetchRequest,
        cancel: &CancelToken,
    ) -> FetchOutcome {
        if cancel.is_cancelled() {
            return cancelled();
        }
        let cache_key =
            (request.session_id.clone(), normalize_url(&request.url));

        // A cache hit does not perform network I/O, so it remains safe to
        // return a previously fetched page even while this task's circuit is
        // open.
        if let Some(page) = self.cache.get(&cache_key) {
            return FetchOutcome::Page(page);
        }

        // Fake-IP DNS answers indicate a local proxy/TUN interception mode,
        // not a bad individual URL. Stop all subsequent URL attempts for this
        // task/session rather than letting a model retry different domains.
        if self
            .fake_ip_blocked_sessions
            .get(&request.session_id)
            .is_some()
        {
            return FetchOutcome::Failed(FetchFailure {
                error_kind: Some("fake_ip_circuit_open"),
                ..FetchFailure::blocked(BlockReason::FakeIpDetected)
            });
        }

        let _slot = match acquire(&self.global, cancel).await {
            Ok(permit) => permit,
            Err(failure) => return FetchOutcome::Failed(failure),
        };
        let deadline_cancel = cancel.child_token();
        let run = self.run(request, &deadline_cancel);
        tokio::pin!(run);
        let outcome = tokio::select! {
            biased;
            result = &mut run => result,
            () = tokio::time::sleep(self.config.total_deadline) => {
                // The extraction task has its own drainer and releases its
                // parsing permit after observing cancellation. Return at the
                // deadline instead of waiting for a blocking task to finish.
                deadline_cancel.cancel();
                FetchOutcome::Failed(FetchFailure::with_status(
                    FetchStatus::Timeout,
                ))
            }
        };

        if let FetchOutcome::Page(page) = &outcome {
            self.cache.insert(cache_key, Arc::clone(page));
        } else if matches!(
            &outcome,
            FetchOutcome::Failed(failure)
                if failure.block == Some(BlockReason::FakeIpDetected)
        ) {
            self.fake_ip_blocked_sessions
                .insert(request.session_id.clone(), ());
        }
        outcome
    }

    async fn run(
        &self,
        request: &FetchRequest,
        cancel: &CancelToken,
    ) -> FetchOutcome {
        if let Err(error) = self.client.precheck_url(&request.url) {
            return FetchOutcome::Failed(failure_from(error));
        }
        if let Some(providers) = &self.providers
            && let Some(outcome) = providers
                .fetch(
                    &request.url,
                    Instant::now() + self.config.total_deadline,
                    cancel,
                )
                .await
        {
            return outcome;
        }
        let token = cancel.inner();
        let options = self.client.policy().page_options();
        let mut current = request.url.clone();
        let mut hops = 0_usize;
        loop {
            if let Err(error) = self.client.precheck_url(&current) {
                return FetchOutcome::Failed(failure_from(error));
            }
            match self.robots.check(&current, cancel).await {
                RobotsVerdict::Allowed => {}
                RobotsVerdict::Disallowed => {
                    return FetchOutcome::Failed(FetchFailure::with_status(
                        FetchStatus::RobotsDisallowed,
                    ));
                }
                RobotsVerdict::Blocked(reason) => {
                    return FetchOutcome::Failed(FetchFailure::blocked(
                        reason.into(),
                    ));
                }
                RobotsVerdict::Cancelled => return cancelled(),
            }
            let hop = {
                let _host = match self.host_permit(&current, cancel).await {
                    Ok(permit) => permit,
                    Err(failure) => return FetchOutcome::Failed(failure),
                };
                self.client.fetch_once(&current, &options, &token).await
            };
            let next = match hop {
                Err(error) => {
                    return FetchOutcome::Failed(failure_from(error));
                }
                Ok(HopOutcome::Redirect { location, .. }) => location,
                Ok(HopOutcome::Response(response)) => {
                    if !(200..300).contains(&response.status) {
                        return FetchOutcome::Failed(FetchFailure::http(
                            response.status,
                        ));
                    }
                    let page =
                        match self.extract(response, &current, cancel).await {
                            Ok(page) => page,
                            Err(failure) => {
                                return FetchOutcome::Failed(failure);
                            }
                        };
                    match meta_refresh_target(&page) {
                        Some(target) => target,
                        None => return finish(request, &current, page),
                    }
                }
            };
            hops += 1;
            if hops > MAX_HOPS {
                return FetchOutcome::Failed(FetchFailure::blocked(
                    BlockReason::RedirectLimit,
                ));
            }
            current = next;
        }
    }

    async fn host_permit(
        &self,
        url: &Url,
        cancel: &CancelToken,
    ) -> Result<OwnedSemaphorePermit, FetchFailure> {
        self.hosts
            .acquire(url, cancel)
            .await
            .map_err(|error| match error {
                HostPermitError::Cancelled => {
                    FetchFailure::with_status(FetchStatus::Cancelled)
                }
                HostPermitError::Closed => FetchFailure::transport("closed"),
            })
    }

    /// Decode, sanitize and convert on the blocking pool.
    async fn extract(
        &self,
        response: SafeHttpResponse,
        url: &Url,
        cancel: &CancelToken,
    ) -> Result<ExtractedPage, FetchFailure> {
        let permit = acquire(&self.parsing, cancel).await?;
        let url = url.clone();
        let limits = self.config.limits;
        let token = cancel.inner();
        let (result_tx, result_rx) = oneshot::channel();
        tokio::spawn(async move {
            let joined = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let charset = response
                    .content_type
                    .as_ref()
                    .and_then(|parsed| parsed.charset.clone());
                let input = ExtractInput {
                    body: &response.body,
                    kind: response.kind,
                    charset: charset.as_deref(),
                    final_url: &url,
                };
                extract_page(&input, &limits, &|| token.is_cancelled())
            })
            .await;
            let result = match joined {
                Ok(Ok(page)) => Ok(page),
                Ok(Err(error)) => Err(extract_failure(error)),
                Err(_) => Err(FetchFailure::transport("extract")),
            };
            let _ = result_tx.send(result);
        });
        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                Err(FetchFailure::with_status(FetchStatus::Cancelled))
            }
            result = result_rx => match result {
                Ok(result) => result,
                Err(_) => Err(FetchFailure::transport("extract")),
            },
        }
    }
}

async fn acquire(
    semaphore: &Arc<Semaphore>,
    cancel: &CancelToken,
) -> Result<OwnedSemaphorePermit, FetchFailure> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => {
            Err(FetchFailure::with_status(FetchStatus::Cancelled))
        }
        permit = Arc::clone(semaphore).acquire_owned() => {
            permit.map_err(|_| FetchFailure::transport("closed"))
        }
    }
}

const fn cancelled() -> FetchOutcome {
    FetchOutcome::Failed(FetchFailure::with_status(FetchStatus::Cancelled))
}

fn finish(
    request: &FetchRequest,
    final_url: &Url,
    page: ExtractedPage,
) -> FetchOutcome {
    if let Some(reason) = page.shell {
        return FetchOutcome::NeedsRender(reason);
    }
    FetchOutcome::Page(Arc::new(FetchedPage {
        requested_url: request.url.clone(),
        final_url: final_url.clone(),
        title: page.title,
        markdown: page.markdown,
        extractor: page.extractor,
    }))
}

/// A short, near-empty page that only forwards the visitor elsewhere.
fn meta_refresh_target(page: &ExtractedPage) -> Option<Url> {
    let refresh = page.stats.meta_refresh.as_ref()?;
    ((refresh.delay_secs < MAX_REFRESH_DELAY_SECS
        || (refresh.delay_secs == MAX_REFRESH_DELAY_SECS
            && refresh.delay_nanos == 0))
        && count_visible_chars(&page.markdown) < SHELL_TEXT_CHARS)
        .then(|| refresh.target.clone())
}

fn failure_from(error: SafeHttpError) -> FetchFailure {
    match error {
        SafeHttpError::Blocked(reason) => FetchFailure::blocked(reason.into()),
        SafeHttpError::Timeout => {
            FetchFailure::with_status(FetchStatus::Timeout)
        }
        SafeHttpError::Cancelled => {
            FetchFailure::with_status(FetchStatus::Cancelled)
        }
        SafeHttpError::ResponseTooLarge => {
            FetchFailure::with_status(FetchStatus::TooLarge)
        }
        SafeHttpError::UnsupportedEncoding => {
            FetchFailure::with_status(FetchStatus::UnsupportedEncoding)
        }
        SafeHttpError::UnsupportedContentType => {
            FetchFailure::with_status(FetchStatus::UnsupportedContentType)
        }
        SafeHttpError::InvalidRedirect => {
            FetchFailure::transport("invalid_redirect")
        }
        SafeHttpError::Transport(kind) => {
            FetchFailure::transport(kind.as_str())
        }
    }
}

const fn extract_failure(error: ExtractError) -> FetchFailure {
    match error {
        ExtractError::TooLarge => {
            FetchFailure::with_status(FetchStatus::TooLarge)
        }
        ExtractError::Cancelled => {
            FetchFailure::with_status(FetchStatus::Cancelled)
        }
        ExtractError::Unsupported => {
            FetchFailure::with_status(FetchStatus::UnsupportedContentType)
        }
        ExtractError::Convert => FetchFailure::transport("extract"),
    }
}

/// Cache key part: the URL without its fragment.
fn normalize_url(url: &Url) -> String {
    let mut url = url.clone();
    url.set_fragment(None);
    url.to_string()
}
