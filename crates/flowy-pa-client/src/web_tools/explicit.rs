use flowy_http::safe_http::{
    IpPolicy, SafeHttpClient, SafeHttpPolicy, StrictPublicIpPolicy, Url,
};
use std::collections::HashSet;
use std::net::IpAddr;

/// Validate a single explicit public URL candidate.
/// Transport-level DNS resolution and public-IP pinning still run on every hop.
pub(crate) fn validate_url(raw: &str, strict_public_ip: bool) -> Option<Url> {
    let text = raw.trim();
    let (scheme, rest) = text.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    // URL parsing can repair missing hosts and encode prose as part of a path.
    if !(scheme.eq_ignore_ascii_case("https")
        || scheme.eq_ignore_ascii_case("http"))
        || authority.is_empty()
        || authority.contains('@')
        || rest.contains("://")
        || text.chars().any(ambiguous_character)
    {
        return None;
    }
    let mut url = Url::parse(text).ok()?;
    SafeHttpClient::new(SafeHttpPolicy::default())
        .precheck_url(&url)
        .ok()?;
    if strict_public_ip {
        let host = url.host_str()?.trim_matches(['[', ']']);
        if let Ok(ip) = host.parse::<IpAddr>() {
            StrictPublicIpPolicy.check(ip).ok()?;
        }
    }
    if !public_query(&url) {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}

/// Extract all valid explicit public http/https URLs from a user message,
/// preserving order and removing fragments and duplicates.
pub(crate) fn extract_urls(text: &str, strict_public_ip: bool) -> Vec<Url> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for segment in text.split(url_delimiter) {
        let trimmed = segment.trim_end_matches(['.', ',', ';', '!', '?', ':']);
        if !trimmed.contains("://") {
            continue;
        }
        if let Some(url) = validate_url(trimmed, strict_public_ip)
            && seen.insert(url.as_str().to_owned())
        {
            out.push(url);
        }
    }
    out
}

/// Production explicit URL extraction with strict public-IP literal filtering.
pub(crate) fn explicit_urls(text: &str) -> Vec<Url> {
    extract_urls(text, true)
}

/// True when the entire message is a single URL-shaped token (valid or rejected),
/// so a bare address never triggers web discovery.
pub(crate) fn is_only_url_like(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty()
        && trimmed.is_ascii()
        && !trimmed.chars().any(char::is_whitespace)
        && trimmed.contains("://")
}

pub(super) fn public_query(url: &Url) -> bool {
    !url.query_pairs().any(|(key, value)| {
        credential_parameter(&key)
            || key.contains("://")
            || value.contains("://")
    })
}

pub(super) fn ambiguous_character(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(
            c,
            '\\' | '<'
                | '>'
                | '"'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
        )
}

fn url_delimiter(c: char) -> bool {
    if ambiguous_character(c) {
        // Keep control, backslash, angle brackets, quotes, and bidi/zero-width
        // markers attached to any neighboring token so malformed/spoofed URLs fail
        // validation rather than being silently truncated into a valid prefix.
        return c.is_whitespace();
    }
    !c.is_ascii() || matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '\'')
}

fn credential_parameter(key: &str) -> bool {
    let name = key.trim().to_ascii_lowercase().replace(['-', '_'], "");
    matches!(
        name.as_str(),
        "key"
            | "auth"
            | "authorization"
            | "code"
            | "password"
            | "pwd"
            | "sig"
            | "session"
            | "sessionid"
    ) || ["token", "apikey", "signature", "secret", "credential"]
        .into_iter()
        .any(|suffix| name.ends_with(suffix))
}

#[cfg(test)]
mod tests {
    use super::{explicit_urls, is_only_url_like, validate_url};

    #[test]
    fn standalone_and_embedded_public_urls_keep_resource_without_fragment() {
        for (input, expected) in [
            (
                "  HTTPS://EXAMPLE.ORG/report?page=2#section  ",
                vec!["https://example.org/report?page=2"],
            ),
            (
                "http://example.org/path%20name",
                vec!["http://example.org/path%20name"],
            ),
            (
                "https://93.184.216.34/news",
                vec!["https://93.184.216.34/news"],
            ),
            (
                "帮我看看 https://example.org/article 讲了什么",
                vec!["https://example.org/article"],
            ),
            (
                "看看https://example.org/article。",
                vec!["https://example.org/article"],
            ),
            (
                "对比 [甲](https://example.org/a) 和 https://example.org/b.",
                vec!["https://example.org/a", "https://example.org/b"],
            ),
        ] {
            let actual: Vec<String> =
                explicit_urls(input).into_iter().map(String::from).collect();
            assert_eq!(actual, expected, "{input:?}");
        }
        assert!(is_only_url_like("https://example.org/article"));
        assert!(is_only_url_like("https://example.org/?api_key=dummy"));
        assert!(!is_only_url_like("帮我看看 https://example.org/article"));
    }

    #[test]
    fn malformed_glued_or_repaired_addresses_are_rejected() {
        for input in [
            "",
            "public meeting",
            "https://example.org/a,https://example.org/b",
            "https://example.org/?next=https%3A%2F%2Fexample.org%2Fb",
            "https:example.org",
            "https:///example.org",
            "https://example.org\\note",
            "https://example.org/\u{200b}note",
            "file:///not-a-page",
        ] {
            assert!(explicit_urls(input).is_empty(), "{input:?}");
            assert!(validate_url(input, true).is_none(), "{input:?}");
        }
    }

    #[test]
    fn non_public_literals_and_local_names_are_rejected_before_dispatch() {
        for input in [
            "http://localhost/",
            "http://printer.local/status",
            "https://10.1.2.3/",
            "http://127.0.0.1/",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[fd00::1]/",
        ] {
            assert!(explicit_urls(input).is_empty(), "{input}");
        }
    }

    #[test]
    fn userinfo_and_credential_parameters_do_not_become_evidence() {
        for input in [
            "https://reader@example.org/",
            "https://reader:dummy@example.org/",
            "https://example.org/?token=dummy",
            "https://example.org/?page=2&ACCESS_TOKEN=dummy",
            "https://example.org/?api%5Fkey=dummy",
            "https://example.org/?X-Amz-Signature=dummy",
        ] {
            assert!(explicit_urls(input).is_empty(), "{input}");
        }
    }
}
