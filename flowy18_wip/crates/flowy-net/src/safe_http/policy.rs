//! Limits, proxy modes and content rules for the safe HTTP transport.

use std::time::Duration;

use reqwest::header::HeaderValue;

use super::error::SafeHttpError;

/// Full `User-Agent` sent on every request.
pub const USER_AGENT: &str = "FlowyBot/1.8 (+https://flowy.app/bot)";
/// Product token used when matching `robots.txt` groups.
pub const ROBOTS_PRODUCT_TOKEN: &str = "FlowyBot";

pub(super) const ACCEPT_VALUE: &str = "text/html, application/xhtml+xml, text/markdown, text/plain, application/json, application/xml;q=0.9, */*;q=0.1";
pub(super) const ACCEPT_ENCODING_VALUE: &str = "gzip, br, deflate";

const MAX_ENCODING_LAYERS: usize = 2;

/// How the transport treats proxies and fake-ip answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProxyMode {
    /// Always direct, full local DNS and IP validation. Default.
    #[default]
    DirectOnly,
    /// Direct, but accepts `198.18.0.0/15` answers (TUN fake-ip users).
    DirectAllowFakeIp,
    /// Use the system proxy; only host-level checks are possible locally.
    SystemProxyHostChecked,
    /// Refuse every request while a system proxy is active.
    DenyWhenProxied,
}

/// Limits applied to every hop.
#[derive(Debug, Clone)]
pub struct SafeHttpPolicy {
    pub proxy_mode: ProxyMode,
    pub connect_timeout: Duration,
    /// Whole-hop budget: DNS, connect, headers and body.
    pub hop_timeout: Duration,
    pub max_compressed_bytes: u64,
    pub max_decompressed_bytes: u64,
    pub max_url_bytes: usize,
    pub max_query_bytes: usize,
    pub robots_timeout: Duration,
    pub robots_max_bytes: u64,
    pub user_agent: String,
}

impl Default for SafeHttpPolicy {
    fn default() -> Self {
        Self {
            proxy_mode: ProxyMode::default(),
            connect_timeout: Duration::from_secs(5),
            hop_timeout: Duration::from_secs(15),
            max_compressed_bytes: 2 * 1024 * 1024,
            max_decompressed_bytes: 4 * 1024 * 1024,
            max_url_bytes: 2_048,
            max_query_bytes: 512,
            robots_timeout: Duration::from_secs(3),
            robots_max_bytes: 512 * 1024,
            user_agent: USER_AGENT.to_owned(),
        }
    }
}

/// Per-call limits for [`super::SafeHttpClient::fetch_once`].
#[derive(Debug, Clone, Copy)]
pub struct FetchOptions {
    pub timeout: Duration,
    /// Reject missing or unsupported `Content-Type` before reading the body.
    pub enforce_content_type: bool,
    /// Cap for bytes on the wire when the body is compressed.
    pub max_compressed_bytes: u64,
    /// Cap for bytes after decoding; also the cap for identity bodies.
    pub max_decompressed_bytes: u64,
}

impl SafeHttpPolicy {
    /// Options for fetching a page.
    #[must_use]
    pub const fn page_options(&self) -> FetchOptions {
        FetchOptions {
            timeout: self.hop_timeout,
            enforce_content_type: true,
            max_compressed_bytes: self.max_compressed_bytes,
            max_decompressed_bytes: self.max_decompressed_bytes,
        }
    }

    /// Options for fetching `/robots.txt`: short, small, any content type.
    #[must_use]
    pub const fn robots_options(&self) -> FetchOptions {
        FetchOptions {
            timeout: self.robots_timeout,
            enforce_content_type: false,
            max_compressed_bytes: self.robots_max_bytes,
            max_decompressed_bytes: self.robots_max_bytes,
        }
    }
}

/// What the body can be turned into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentKind {
    /// `text/html`, `application/xhtml+xml`.
    Html,
    /// Plain, markdown, CSV, JSON, XML, RSS and Atom, `+json` and `+xml`.
    Text,
    Unsupported,
}

/// Parsed `Content-Type`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedContentType {
    pub mime: String,
    pub charset: Option<String>,
}

#[must_use]
pub fn parse_content_type(value: &str) -> ParsedContentType {
    let mut parts = value.split(';');
    let mime = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    let charset = parts
        .find_map(|param| {
            let (name, val) = param.split_once('=')?;
            name.trim()
                .eq_ignore_ascii_case("charset")
                .then(|| val.trim().trim_matches('"').to_owned())
        })
        .filter(|charset| !charset.is_empty());
    ParsedContentType { mime, charset }
}

#[must_use]
pub fn classify_mime(mime: &str) -> ContentKind {
    match mime {
        "text/html" | "application/xhtml+xml" => ContentKind::Html,
        "text/plain"
        | "text/markdown"
        | "text/csv"
        | "application/json"
        | "application/xml"
        | "text/xml"
        | "application/rss+xml"
        | "application/atom+xml" => ContentKind::Text,
        other
            if other.starts_with("application/")
                && (other.ends_with("+json") || other.ends_with("+xml")) =>
        {
            ContentKind::Text
        }
        _ => ContentKind::Unsupported,
    }
}

/// A supported `Content-Encoding`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentEncoding {
    Gzip,
    Brotli,
    /// HTTP `deflate` is the zlib wrapper format.
    Deflate,
}

/// Parse all `Content-Encoding` header values in application order.
///
/// # Errors
///
/// `UnsupportedEncoding` for an unknown coding, a non-text header value or
/// more than two layers.
pub fn parse_encodings<'a>(
    values: impl Iterator<Item = &'a HeaderValue>,
) -> Result<Vec<ContentEncoding>, SafeHttpError> {
    let mut out = Vec::new();
    for value in values {
        let text = value
            .to_str()
            .map_err(|_| SafeHttpError::UnsupportedEncoding)?;
        for token in text.split(',') {
            match token.trim().to_ascii_lowercase().as_str() {
                "" | "identity" => {}
                "gzip" | "x-gzip" => out.push(ContentEncoding::Gzip),
                "br" => out.push(ContentEncoding::Brotli),
                "deflate" => out.push(ContentEncoding::Deflate),
                _ => return Err(SafeHttpError::UnsupportedEncoding),
            }
        }
    }
    if out.len() > MAX_ENCODING_LAYERS {
        return Err(SafeHttpError::UnsupportedEncoding);
    }
    Ok(out)
}
