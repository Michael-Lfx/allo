use flowy_http::safe_http::{
    IpPolicy, SafeHttpClient, SafeHttpPolicy, StrictPublicIpPolicy, Url,
};
use std::net::IpAddr;

/// Only a complete address from the original user message may grant a read.
/// The transport still checks DNS and pins public addresses on every hop.
pub(crate) fn explicit_url(text: &str) -> Option<Url> {
    let text = text.trim();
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
    let host = url.host_str()?.trim_matches(['[', ']']);
    if let Ok(ip) = host.parse::<IpAddr>() {
        StrictPublicIpPolicy.check(ip).ok()?;
    }
    if !public_query(&url) {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}

pub(super) fn public_query(url: &Url) -> bool {
    !url.query_pairs().any(|(key, value)| {
        credential_parameter(&key)
            || key.contains("://")
            || value.contains("://")
    })
}

fn ambiguous_character(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(c,
            '\\' | '<' | '>' | '"' |
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' |
            '\u{2066}'..='\u{2069}' | '\u{feff}'
        )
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
    use super::explicit_url;

    #[test]
    fn a_standalone_web_address_keeps_the_resource_but_not_the_fragment() {
        for (input, expected) in [
            (
                "  HTTPS://EXAMPLE.ORG/report?page=2#section  ",
                "https://example.org/report?page=2",
            ),
            (
                "http://example.org/path%20name",
                "http://example.org/path%20name",
            ),
            ("https://93.184.216.34/news", "https://93.184.216.34/news"),
        ] {
            assert_eq!(
                explicit_url(input).as_ref().map(|url| url.as_str()),
                Some(expected)
            );
        }
    }

    #[test]
    fn prose_more_than_one_link_or_a_repaired_address_cannot_authorize_a_read()
    {
        for input in [
            "",
            "public meeting",
            "Read https://example.org/article",
            "https://example.org/article 请概括",
            "https://example.org/article\nprivate",
            "https://example.org/a https://example.org/b",
            "https://example.org/a,https://example.org/b",
            "https://example.org/?next=https%3A%2F%2Fexample.org%2Fb",
            "https:example.org",
            "https:///example.org",
            "https://example.org\\note",
            "https://example.org/\u{200b}note",
            "file:///not-a-page",
        ] {
            assert!(explicit_url(input).is_none(), "{input:?}");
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
            assert!(explicit_url(input).is_none(), "{input}");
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
            assert!(explicit_url(input).is_none(), "{input}");
        }
    }
}
