//! Shared types for `web_fetch`.
//!
//! Nothing here may expose a URL, host name or page text through `Debug` or
//! `Display`; the types that carry such data have hand-written `Debug`.

use std::fmt;

use url::Url;

use super::shell_detect::ShellReason;

/// Terminal status reported to the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchStatus {
    Ok,
    NeedsRender,
    RobotsDisallowed,
    Disabled,
    Blocked,
    UnsupportedContentType,
    UnsupportedEncoding,
    TooLarge,
    HttpError,
    Timeout,
    Cancelled,
    TransportError,
}

impl FetchStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NeedsRender => "needs_render",
            Self::RobotsDisallowed => "robots_disallowed",
            Self::Disabled => "disabled",
            Self::Blocked => "blocked",
            Self::UnsupportedContentType => "unsupported_content_type",
            Self::UnsupportedEncoding => "unsupported_encoding",
            Self::TooLarge => "too_large",
            Self::HttpError => "http_error",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::TransportError => "transport_error",
        }
    }
}

/// Why a URL was refused. Transport reasons come from `flowy-net`;
/// [`Self::RedirectLimit`] is decided by the fetch service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockReason {
    PrivateAddress,
    FakeIpDetected,
    InvalidScheme,
    UserinfoNotAllowed,
    UrlTooLong,
    HostNotAllowed,
    /// More than the allowed number of redirect or meta-refresh hops.
    RedirectLimit,
}

impl BlockReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PrivateAddress => "private_address",
            Self::FakeIpDetected => "fake_ip_detected",
            Self::InvalidScheme => "invalid_scheme",
            Self::UserinfoNotAllowed => "userinfo_not_allowed",
            Self::UrlTooLong => "url_too_long",
            Self::HostNotAllowed => "host_not_allowed",
            Self::RedirectLimit => "redirect_limit",
        }
    }
}

impl From<flowy_net::safe_http::BlockReason> for BlockReason {
    fn from(reason: flowy_net::safe_http::BlockReason) -> Self {
        use flowy_net::safe_http::BlockReason as Net;
        match reason {
            Net::PrivateAddress => Self::PrivateAddress,
            Net::FakeIpDetected => Self::FakeIpDetected,
            Net::InvalidScheme => Self::InvalidScheme,
            Net::UserinfoNotAllowed => Self::UserinfoNotAllowed,
            Net::UrlTooLong => Self::UrlTooLong,
            Net::HostNotAllowed => Self::HostNotAllowed,
        }
    }
}

/// Failure of the extraction pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractError {
    /// Decoded text, element count or nesting depth over the limit.
    TooLarge,
    Cancelled,
    /// The content kind cannot be turned into text.
    Unsupported,
    /// HTML to Markdown conversion failed.
    Convert,
}

impl fmt::Display for ExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooLarge => "page too large",
            Self::Cancelled => "cancelled",
            Self::Unsupported => "unsupported content",
            Self::Convert => "conversion failed",
        })
    }
}

impl std::error::Error for ExtractError {}

/// Which path produced the Markdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extractor {
    Readability,
    Body,
    RawText,
    Parallel,
    Exa,
    You,
}

impl Extractor {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Readability => "readability",
            Self::Body => "body",
            Self::RawText => "raw_text",
            Self::Parallel => "parallel",
            Self::Exa => "exa",
            Self::You => "you",
        }
    }

    #[must_use]
    pub const fn provider(self) -> &'static str {
        match self {
            Self::Parallel => "parallel",
            Self::Exa => "exa",
            Self::You => "you",
            Self::Readability | Self::Body | Self::RawText => "local",
        }
    }
}

/// A `<meta http-equiv="refresh">` that points somewhere else.
#[derive(Clone, PartialEq, Eq)]
pub struct MetaRefresh {
    pub delay_secs: u64,
    /// Fractional seconds, rounded up to nanosecond precision.
    ///
    /// Keeping the integral and fractional parts separate preserves the
    /// existing public field while allowing the redirect policy to reject
    /// values such as `5.9` instead of truncating them to `5`.
    pub delay_nanos: u32,
    pub target: Url,
}

impl fmt::Debug for MetaRefresh {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MetaRefresh")
            .field("delay_secs", &self.delay_secs)
            .field("delay_nanos", &self.delay_nanos)
            .finish_non_exhaustive()
    }
}

/// Facts about the page collected before any cleaning removes them.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct DomStats {
    /// Total text bytes inside `<script>` elements.
    pub script_bytes: usize,
    /// A `<noscript>` block that asks for JavaScript.
    pub noscript_mentions_js: bool,
    /// Visible characters inside the first of `#root`, `#app`, `#__next`,
    /// `#__nuxt` that exists.
    pub app_root_chars: Option<usize>,
    /// Refresh outside `<noscript>`.
    pub meta_refresh: Option<MetaRefresh>,
}

impl fmt::Debug for DomStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DomStats")
            .field("script_bytes", &self.script_bytes)
            .field("noscript_mentions_js", &self.noscript_mentions_js)
            .field("app_root_chars", &self.app_root_chars)
            .field("has_meta_refresh", &self.meta_refresh.is_some())
            .finish()
    }
}

/// Sanitized page content.
#[derive(Clone)]
pub struct ExtractedPage {
    pub title: Option<String>,
    pub markdown: String,
    pub extractor: Extractor,
    pub stats: DomStats,
    /// Set when the page looks like an empty JavaScript shell. The caller
    /// decides whether a meta refresh should be followed first.
    pub shell: Option<ShellReason>,
}

impl fmt::Debug for ExtractedPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtractedPage")
            .field(
                "title_chars",
                &self.title.as_ref().map(|t| t.chars().count()),
            )
            .field("markdown_bytes", &self.markdown.len())
            .field("extractor", &self.extractor)
            .field("stats", &self.stats)
            .field("shell", &self.shell)
            .finish()
    }
}
