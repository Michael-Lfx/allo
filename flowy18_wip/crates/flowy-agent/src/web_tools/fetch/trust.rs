//! Which URLs `web_fetch` may open.
//!
//! A page the model fetches can try to talk it into opening
//! `https://evil.example/?q=<local secret>`. The defence is a trusted set:
//! a URL is opened only when it came from the user, from a `web_search`
//! result of this session, or from a link on an already fetched page that
//! points to that page's own origin.
//!
//! Matching is done on parsed parts (scheme, lower-case host, port, path,
//! query), never on string prefixes, so `trusted.com.evil.com` or a longer
//! path does not inherit the trust of `trusted.com`. Fragments are ignored.

use std::collections::HashSet;
use std::fmt;

use serde_json::Value;
use url::Url;

/// URLs read from one piece of text.
const MAX_URLS_PER_TEXT: usize = 256;
/// Trusted keys kept per set; the oldest information is simply not added once
/// the cap is reached.
pub const MAX_TRUSTED_URLS: usize = 4_096;

/// Comparison key: `scheme://host:port/path?query`.
#[must_use]
pub fn url_key(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    Some(format!(
        "{}://{}:{}{}?{}",
        url.scheme(),
        host,
        url.port_or_known_default()?,
        url.path(),
        url.query().unwrap_or_default()
    ))
}

/// Same scheme, host and port.
#[must_use]
pub fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str().map(str::to_ascii_lowercase)
            == b.host_str().map(str::to_ascii_lowercase)
        && a.port_or_known_default() == b.port_or_known_default()
}

/// Characters that end a URL inside prose or Markdown.
const fn ends_url(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '<' | '>'
                | '"'
                | '\''
                | '`'
                | '['
                | ']'
                | '|'
                | '\\'
                | '，'
                | '。'
                | '；'
                | '！'
                | '？'
                | '）'
                | '」'
        )
}

/// Drop sentence punctuation after a URL. A closing `)` stays when the URL
/// itself contains the matching `(`.
fn trim_trailing(mut text: &str) -> &str {
    while let Some(last) = text.chars().next_back() {
        let strip = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '*' | '}' => true,
            ')' => text.matches(')').count() > text.matches('(').count(),
            _ => false,
        };
        if !strip {
            break;
        }
        text = &text[..text.len() - last.len_utf8()];
    }
    text
}

/// Every absolute `http(s)` URL in `text`: bare, `<url>` and Markdown links.
#[must_use]
pub fn extract_urls(text: &str) -> Vec<Url> {
    let lower = text.to_ascii_lowercase();
    let mut urls = Vec::new();
    let mut from = 0_usize;
    while urls.len() < MAX_URLS_PER_TEXT {
        let Some(at) = ["http://", "https://"]
            .iter()
            .filter_map(|prefix| lower[from..].find(prefix))
            .min()
            .map(|offset| from + offset)
        else {
            break;
        };
        let rest = &text[at..];
        let end = rest.find(ends_url).unwrap_or(rest.len());
        let candidate = trim_trailing(&rest[..end]);
        if let Ok(url) = Url::parse(candidate)
            && matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
        {
            urls.push(url);
        }
        from = at + end.max("http://".len());
        if from >= text.len() {
            break;
        }
    }
    urls
}

/// Links in `markdown` that stay on the origin of `page`.
#[must_use]
pub fn same_origin_links(page: &Url, markdown: &str) -> Vec<Url> {
    extract_urls(markdown)
        .into_iter()
        .filter(|link| same_origin(page, link))
        .collect()
}

/// A set of trusted URL keys. `Debug` never prints them.
#[derive(Default, Clone)]
pub struct TrustedUrls {
    keys: HashSet<String>,
}

impl fmt::Debug for TrustedUrls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrustedUrls")
            .field("count", &self.keys.len())
            .finish()
    }
}

impl TrustedUrls {
    pub fn add(&mut self, url: &Url) {
        if self.keys.len() >= MAX_TRUSTED_URLS {
            return;
        }
        if let Some(key) = url_key(url) {
            self.keys.insert(key);
        }
    }

    /// Trust every URL written in `text` (a message the user typed).
    pub fn add_text(&mut self, text: &str) {
        for url in extract_urls(text) {
            self.add(&url);
        }
    }

    /// Trust the `url` of every entry in a wrapped `web_search` result.
    pub fn add_search_results(&mut self, value: &Value) {
        let Some(results) = value.get("results").and_then(Value::as_array)
        else {
            return;
        };
        for url in results
            .iter()
            .filter_map(|entry| entry.get("url").and_then(Value::as_str))
            .filter_map(|raw| Url::parse(raw).ok())
        {
            self.add(&url);
        }
    }

    #[must_use]
    pub fn contains(&self, url: &Url) -> bool {
        url_key(url).is_some_and(|key| self.keys.contains(&key))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).expect("test url")
    }

    fn found(text: &str) -> Vec<String> {
        extract_urls(text)
            .iter()
            .map(|u| u.as_str().to_owned())
            .collect()
    }

    #[test]
    fn markdown_angle_and_bare_urls_are_found() {
        let text = "see [doc](https://a.example/x?y=1). then <https://b.example/p> \
                    and https://en.wikipedia.org/wiki/Rust_(language).";
        assert_eq!(
            found(text),
            [
                "https://a.example/x?y=1",
                "https://b.example/p",
                "https://en.wikipedia.org/wiki/Rust_(language)",
            ]
        );
    }

    #[test]
    fn urls_next_to_cjk_punctuation_stop_at_it() {
        assert_eq!(
            found("请看https://a.example/x，然后（https://b.example/y）。"),
            ["https://a.example/x", "https://b.example/y"]
        );
    }

    #[test]
    fn non_http_schemes_and_junk_are_ignored() {
        assert_eq!(
            found("ftp://a.example/ javascript:alert(1) httpx://a"),
            Vec::<String>::new()
        );
        assert_eq!(found("https:// "), Vec::<String>::new());
    }

    #[test]
    fn key_ignores_case_default_port_and_fragment() {
        assert_eq!(
            url_key(&url("HTTPS://Example.COM:443/a?b=1#frag")),
            url_key(&url("https://example.com/a?b=1"))
        );
        assert_ne!(
            url_key(&url("https://example.com/a")),
            url_key(&url("http://example.com/a"))
        );
        assert_ne!(
            url_key(&url("https://example.com:8443/a")),
            url_key(&url("https://example.com/a"))
        );
    }

    #[test]
    fn trust_is_exact_not_a_prefix_match() {
        let mut trusted = TrustedUrls::default();
        trusted.add_text("open https://trusted.example/docs please");
        assert!(trusted.contains(&url("https://trusted.example/docs#intro")));
        assert!(
            !trusted.contains(&url("https://trusted.example.evil.test/docs"))
        );
        assert!(!trusted.contains(&url("https://trusted.example/docs/more")));
        assert!(
            !trusted.contains(&url("https://trusted.example/docs?q=secret"))
        );
        assert!(!trusted.contains(&url(
            "https://evil.test/?u=https://trusted.example/docs"
        )));
    }

    #[test]
    fn search_result_urls_are_trusted() {
        let mut trusted = TrustedUrls::default();
        trusted.add_search_results(&json!({
            "status": "parsed",
            "results": [
                {"title": "t", "url": "https://a.example/1"},
                {"title": "t", "url": 7},
                {"title": "t"},
            ],
        }));
        assert_eq!(trusted.len(), 1);
        assert!(trusted.contains(&url("https://a.example/1")));
        trusted.add_search_results(&json!({"content": "https://x.example/"}));
        assert_eq!(trusted.len(), 1);
    }

    #[test]
    fn only_same_origin_links_of_a_page_qualify() {
        let page = url("https://docs.example/guide/");
        let markdown = "[a](https://docs.example/guide/a) [b](https://docs.example:8443/b) \
                        [c](http://docs.example/c) [d](https://other.example/d)";
        let links = same_origin_links(&page, markdown);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].as_str(), "https://docs.example/guide/a");
    }

    #[test]
    fn the_set_is_bounded_and_its_debug_hides_urls() {
        let mut trusted = TrustedUrls::default();
        for index in 0..MAX_TRUSTED_URLS + 10 {
            trusted.add(&url(&format!("https://a.example/{index}")));
        }
        assert_eq!(trusted.len(), MAX_TRUSTED_URLS);
        assert!(!format!("{trusted:?}").contains("a.example"));
    }
}
