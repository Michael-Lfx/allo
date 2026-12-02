//! Error categories for the safe HTTP transport.
//!
//! Every type here is `Copy` data made of fixed categories. None of them can
//! hold a URL, host name, query string or response text, so `Display` and
//! `Debug` are safe to log by construction. Never wrap a `reqwest::Error` here:
//! its `Display` contains the full URL.

use std::fmt;

/// Why a request was refused before or while connecting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockReason {
    /// Private, loopback, link-local, reserved or otherwise non-public address.
    PrivateAddress,
    /// Resolved into `198.18.0.0/15`, typical for TUN fake-ip modes.
    FakeIpDetected,
    /// A system proxy is active and the policy forbids proxied requests.
    ProxyPolicy,
    /// Scheme other than `http` or `https`.
    InvalidScheme,
    /// URL carries `user:password@`.
    UserinfoNotAllowed,
    /// URL or query string over the length cap.
    UrlTooLong,
    /// Local-only or missing host name (`localhost`, `*.local`, ...).
    HostNotAllowed,
}

impl BlockReason {
    /// Stable `snake_case` name, also used in the model-facing envelope.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PrivateAddress => "private_address",
            Self::FakeIpDetected => "fake_ip_detected",
            Self::ProxyPolicy => "proxy_policy",
            Self::InvalidScheme => "invalid_scheme",
            Self::UserinfoNotAllowed => "userinfo_not_allowed",
            Self::UrlTooLong => "url_too_long",
            Self::HostNotAllowed => "host_not_allowed",
        }
    }
}

/// Coarse class of a network failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    Dns,
    Connect,
    Request,
    Body,
    Other,
}

impl TransportKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dns => "dns",
            Self::Connect => "connect",
            Self::Request => "request",
            Self::Body => "body",
            Self::Other => "other",
        }
    }
}

/// Failure of one transport hop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafeHttpError {
    Blocked(BlockReason),
    Timeout,
    Cancelled,
    ResponseTooLarge,
    UnsupportedEncoding,
    UnsupportedContentType,
    InvalidRedirect,
    Transport(TransportKind),
}

impl fmt::Display for SafeHttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Blocked(reason) => write!(f, "blocked: {}", reason.as_str()),
            Self::Timeout => f.write_str("timeout"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::ResponseTooLarge => f.write_str("response too large"),
            Self::UnsupportedEncoding => f.write_str("unsupported encoding"),
            Self::UnsupportedContentType => {
                f.write_str("unsupported content type")
            }
            Self::InvalidRedirect => f.write_str("invalid redirect"),
            Self::Transport(kind) => {
                write!(f, "transport error: {}", kind.as_str())
            }
        }
    }
}

impl std::error::Error for SafeHttpError {}
