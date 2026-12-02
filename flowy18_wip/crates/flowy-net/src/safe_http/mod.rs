//! Single-hop HTTP fetch with SSRF, size and encoding guards.
//!
//! [`SafeHttpClient::fetch_once`] performs exactly one request and never
//! follows a redirect: a 3xx answer is returned as [`HopOutcome::Redirect`] so
//! the caller can re-run its own checks (URL rules, `robots.txt`, hop budget)
//! before the next hop.
//!
//! Per hop:
//!
//! * the URL is checked (scheme, credentials, length, local host names);
//! * an IP-literal host is checked directly, because `reqwest` never asks a
//!   resolver about those;
//! * a domain is resolved once, every non-public answer is dropped, and the
//!   connection is pinned to the surviving addresses, so there is no second
//!   lookup an attacker could answer differently;
//! * the body is read through a byte limit on the wire and another one on every
//!   decoded layer. Crossing a limit is an error, never a silent truncation.
//!
//! No error or response type here can carry a URL, host name or response text
//! in its `Display` or `Debug` output.

mod bounded;
mod dns;
mod error;
mod ip_policy;
mod policy;
#[cfg(test)]
mod tests;

use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use async_compression::tokio::bufread::{
    BrotliDecoder, GzipDecoder, ZlibDecoder,
};
use futures_util::TryStreamExt;
use reqwest::header::{
    ACCEPT, ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_TYPE, HeaderMap,
    HeaderValue, LOCATION,
};
use tokio::io::{AsyncRead, AsyncReadExt, BufReader};
use tokio_util::io::StreamReader;
use tokio_util::sync::CancellationToken;
use url::Host;

pub use bounded::{BoundedReader, LimitFlag};
#[cfg(any(test, feature = "test-support"))]
pub use dns::FakeDnsResolver;
pub use dns::{HostLookup, LookupFuture, SafeDnsResolver, SystemLookup};
pub use error::{BlockReason, SafeHttpError, TransportKind};
#[cfg(any(test, feature = "test-support"))]
pub use ip_policy::AllowLoopbackIpPolicy;
pub use ip_policy::{AllowFakeIpPolicy, IpPolicy, StrictPublicIpPolicy};
pub use policy::{
    ContentEncoding, ContentKind, FetchOptions, ParsedContentType, ProxyMode,
    ROBOTS_PRODUCT_TOKEN, SafeHttpPolicy, USER_AGENT, classify_mime,
    parse_content_type, parse_encodings,
};
pub use url::Url;

use crate::{ProxyDetector, SystemProxyDetector};

type BoxedRead = Pin<Box<dyn AsyncRead + Send>>;

const READ_CHUNK_BYTES: usize = 16 * 1024;

/// A finished response. HTTP error statuses carry no body.
pub struct SafeHttpResponse {
    pub status: u16,
    pub content_type: Option<ParsedContentType>,
    pub kind: ContentKind,
    pub body: Vec<u8>,
}

impl fmt::Debug for SafeHttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SafeHttpResponse")
            .field("status", &self.status)
            .field("kind", &self.kind)
            .field("bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// Result of one hop.
pub enum HopOutcome {
    Response(SafeHttpResponse),
    /// A redirect with its absolute target. The target is not validated yet.
    Redirect {
        status: u16,
        location: Url,
    },
}

impl fmt::Debug for HopOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Response(response) => {
                f.debug_tuple("Response").field(response).finish()
            }
            Self::Redirect { status, .. } => f
                .debug_struct("Redirect")
                .field("status", status)
                .finish_non_exhaustive(),
        }
    }
}

/// Safe single-hop HTTP client.
#[derive(Debug, Clone)]
pub struct SafeHttpClient {
    policy: SafeHttpPolicy,
    resolver: SafeDnsResolver,
    ip_policy: Arc<dyn IpPolicy>,
    literal_policy: Arc<dyn IpPolicy>,
    lookup: Arc<dyn HostLookup>,
    proxy_detector: Arc<dyn ProxyDetector>,
}

impl SafeHttpClient {
    /// Production client: OS resolver, real proxy detection, public addresses
    /// only. IP-literal hosts always use the strict policy.
    #[must_use]
    pub fn new(policy: SafeHttpPolicy) -> Self {
        let ip_policy: Arc<dyn IpPolicy> = match policy.proxy_mode {
            ProxyMode::DirectAllowFakeIp
            | ProxyMode::SystemProxyHostChecked => Arc::new(AllowFakeIpPolicy),
            ProxyMode::DirectOnly | ProxyMode::DenyWhenProxied => {
                Arc::new(StrictPublicIpPolicy)
            }
        };
        Self::build(
            policy,
            ip_policy,
            Arc::new(StrictPublicIpPolicy),
            Arc::new(SystemLookup),
            Arc::new(SystemProxyDetector),
        )
    }

    /// Test-only: inject every collaborator. `ip_policy` is used for both
    /// resolved addresses and IP-literal hosts.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_parts(
        policy: SafeHttpPolicy,
        ip_policy: Arc<dyn IpPolicy>,
        lookup: Arc<dyn HostLookup>,
        proxy_detector: Arc<dyn ProxyDetector>,
    ) -> Self {
        Self::build(
            policy,
            Arc::clone(&ip_policy),
            ip_policy,
            lookup,
            proxy_detector,
        )
    }

    fn build(
        policy: SafeHttpPolicy,
        ip_policy: Arc<dyn IpPolicy>,
        literal_policy: Arc<dyn IpPolicy>,
        lookup: Arc<dyn HostLookup>,
        proxy_detector: Arc<dyn ProxyDetector>,
    ) -> Self {
        Self {
            resolver: SafeDnsResolver::new(
                Arc::clone(&lookup),
                Arc::clone(&ip_policy),
            ),
            policy,
            ip_policy,
            literal_policy,
            lookup,
            proxy_detector,
        }
    }

    #[must_use]
    pub const fn policy(&self) -> &SafeHttpPolicy {
        &self.policy
    }

    /// Static URL rules, run before any network activity. Callers run it on
    /// every redirect target too.
    ///
    /// # Errors
    ///
    /// `Blocked(..)` with the rule that failed.
    pub fn precheck_url(&self, url: &Url) -> Result<(), SafeHttpError> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(SafeHttpError::Blocked(BlockReason::InvalidScheme));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(SafeHttpError::Blocked(
                BlockReason::UserinfoNotAllowed,
            ));
        }
        if url.as_str().len() > self.policy.max_url_bytes
            || url.query().map_or(0, str::len) > self.policy.max_query_bytes
        {
            return Err(SafeHttpError::Blocked(BlockReason::UrlTooLong));
        }
        match url.host() {
            None => Err(SafeHttpError::Blocked(BlockReason::HostNotAllowed)),
            Some(Host::Domain(name)) if !host_name_allowed(name) => {
                Err(SafeHttpError::Blocked(BlockReason::HostNotAllowed))
            }
            Some(_) => Ok(()),
        }
    }

    /// Fetch one hop. The deadline in `options.timeout` covers DNS, connect,
    /// headers and body.
    ///
    /// # Errors
    ///
    /// See [`SafeHttpError`]. `Cancelled` when `cancel` fires, `Timeout` when
    /// the hop deadline passes.
    pub async fn fetch_once(
        &self,
        url: &Url,
        options: &FetchOptions,
        cancel: &CancellationToken,
    ) -> Result<HopOutcome, SafeHttpError> {
        self.precheck_url(url)?;
        if cancel.is_cancelled() {
            return Err(SafeHttpError::Cancelled);
        }
        let work = self.fetch_checked(url, options, cancel);
        tokio::time::timeout(options.timeout, work)
            .await
            .unwrap_or(Err(SafeHttpError::Timeout))
    }

    async fn fetch_checked(
        &self,
        url: &Url,
        options: &FetchOptions,
        cancel: &CancellationToken,
    ) -> Result<HopOutcome, SafeHttpError> {
        let client = self.prepare_client(url).await?;
        let response = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(SafeHttpError::Cancelled),
            sent = client.get(url.clone()).send() => {
                sent.map_err(|error| map_reqwest(&error))?
            }
        };
        let status = response.status();
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            let target = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| url.join(value).ok())
                .ok_or(SafeHttpError::InvalidRedirect)?;
            return Ok(HopOutcome::Redirect {
                status: status.as_u16(),
                location: target,
            });
        }
        if !status.is_success() {
            return Ok(HopOutcome::Response(SafeHttpResponse {
                status: status.as_u16(),
                content_type: None,
                kind: ContentKind::Unsupported,
                body: Vec::new(),
            }));
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(parse_content_type);
        let kind = content_type
            .as_ref()
            .map_or(ContentKind::Unsupported, |parsed| {
                classify_mime(&parsed.mime)
            });
        if options.enforce_content_type && kind == ContentKind::Unsupported {
            return Err(SafeHttpError::UnsupportedContentType);
        }
        let encodings = parse_encodings(
            response.headers().get_all(CONTENT_ENCODING).iter(),
        )?;
        let wire_limit = if encodings.is_empty() {
            options.max_decompressed_bytes
        } else {
            options.max_compressed_bytes
        };
        if response
            .content_length()
            .is_some_and(|len| len > wire_limit)
        {
            return Err(SafeHttpError::ResponseTooLarge);
        }
        let body = read_body(
            response,
            &encodings,
            wire_limit,
            options.max_decompressed_bytes,
            cancel,
        )
        .await?;
        Ok(HopOutcome::Response(SafeHttpResponse {
            status: status.as_u16(),
            content_type,
            kind,
            body,
        }))
    }

    /// Build the per-hop client: proxy mode, IP checks and address pinning.
    async fn prepare_client(
        &self,
        url: &Url,
    ) -> Result<reqwest::Client, SafeHttpError> {
        let mode = self.policy.proxy_mode;
        if mode == ProxyMode::DenyWhenProxied
            && self.proxy_detector.has_effective_proxy()
        {
            return Err(SafeHttpError::Blocked(BlockReason::ProxyPolicy));
        }
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static(policy::ACCEPT_VALUE));
        headers.insert(
            ACCEPT_ENCODING,
            HeaderValue::from_static(policy::ACCEPT_ENCODING_VALUE),
        );
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(self.policy.connect_timeout)
            .user_agent(self.policy.user_agent.as_str())
            .default_headers(headers);
        builder = if mode == ProxyMode::SystemProxyHostChecked {
            crate::apply_proxy_async(builder)
        } else {
            builder.no_proxy()
        };
        match url.host() {
            Some(Host::Ipv4(ip)) => self
                .literal_policy
                .check(IpAddr::V4(ip))
                .map_err(SafeHttpError::Blocked)?,
            Some(Host::Ipv6(ip)) => self
                .literal_policy
                .check(IpAddr::V6(ip))
                .map_err(SafeHttpError::Blocked)?,
            Some(Host::Domain(name)) => {
                if mode == ProxyMode::SystemProxyHostChecked {
                    self.check_proxied_host(name).await?;
                } else {
                    let ips = self.resolver.resolve_checked(name).await?;
                    let port = url.port_or_known_default().unwrap_or(80);
                    let addrs: Vec<SocketAddr> = ips
                        .into_iter()
                        .map(|ip| SocketAddr::new(ip, port))
                        .collect();
                    builder = builder.resolve_to_addrs(name, &addrs);
                }
            }
            None => {
                return Err(SafeHttpError::Blocked(
                    BlockReason::HostNotAllowed,
                ));
            }
        }
        builder
            .build()
            .map_err(|_| SafeHttpError::Transport(TransportKind::Other))
    }

    /// Best-effort check when a proxy will do the real resolution: any local
    /// answer in a private range refuses the request. Fake-ip answers are
    /// expected here, and a failed local lookup is not an error.
    async fn check_proxied_host(
        &self,
        name: &str,
    ) -> Result<(), SafeHttpError> {
        let Ok(ips) = self.lookup.lookup(name).await else {
            return Ok(());
        };
        for ip in ips {
            match self.ip_policy.check(ip) {
                Ok(()) | Err(BlockReason::FakeIpDetected) => {}
                Err(reason) => return Err(SafeHttpError::Blocked(reason)),
            }
        }
        Ok(())
    }
}

fn host_name_allowed(name: &str) -> bool {
    let name = name.trim_end_matches('.');
    if name.is_empty() || name == "localhost" {
        return false;
    }
    ![".localhost", ".local", ".localdomain", ".internal"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

/// Map a `reqwest` failure to a category. The error itself is dropped: its
/// `Display` contains the full URL.
fn map_reqwest(error: &reqwest::Error) -> SafeHttpError {
    if error.is_timeout() {
        SafeHttpError::Timeout
    } else if error.is_connect() {
        SafeHttpError::Transport(TransportKind::Connect)
    } else if error.is_body() || error.is_decode() {
        SafeHttpError::Transport(TransportKind::Body)
    } else if error.is_request() {
        SafeHttpError::Transport(TransportKind::Request)
    } else {
        SafeHttpError::Transport(TransportKind::Other)
    }
}

/// Read the whole body through the wire limit and one decoder per encoding
/// layer, each with its own output limit.
async fn read_body(
    response: reqwest::Response,
    encodings: &[ContentEncoding],
    wire_limit: u64,
    output_limit: u64,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, SafeHttpError> {
    let flag = LimitFlag::default();
    let stream = Box::pin(
        response
            .bytes_stream()
            .map_err(|_| io::Error::other("body read failed")),
    );
    let mut reader: BoxedRead = Box::pin(BoundedReader::new(
        StreamReader::new(stream),
        wire_limit,
        LimitFlag::clone(&flag),
    ));
    // Encodings are listed in the order they were applied, so undo the last
    // one first.
    for encoding in encodings.iter().rev() {
        let buffered = BufReader::new(reader);
        let limit_flag = LimitFlag::clone(&flag);
        reader = match encoding {
            ContentEncoding::Gzip => Box::pin(BoundedReader::new(
                GzipDecoder::new(buffered),
                output_limit,
                limit_flag,
            )),
            ContentEncoding::Brotli => Box::pin(BoundedReader::new(
                BrotliDecoder::new(buffered),
                output_limit,
                limit_flag,
            )),
            ContentEncoding::Deflate => Box::pin(BoundedReader::new(
                ZlibDecoder::new(buffered),
                output_limit,
                limit_flag,
            )),
        };
    }
    let mut body = Vec::new();
    let mut chunk = vec![0_u8; READ_CHUNK_BYTES];
    loop {
        let read = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(SafeHttpError::Cancelled),
            read = reader.read(&mut chunk) => read,
        };
        match read {
            Ok(0) => return Ok(body),
            Ok(count) => body.extend_from_slice(&chunk[..count]),
            Err(_) if flag.load(Ordering::Acquire) => {
                return Err(SafeHttpError::ResponseTooLarge);
            }
            Err(_) => {
                return Err(SafeHttpError::Transport(TransportKind::Body));
            }
        }
    }
}
