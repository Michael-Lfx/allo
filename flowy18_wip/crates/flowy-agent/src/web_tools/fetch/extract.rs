//! Turns a fetched body into sanitized Markdown.
//!
//! Fixed order, with a cancellation check between stages:
//!
//! 1. decode (header charset, then `<meta charset>`, then UTF-8);
//! 2. parse and enforce the element and depth limits;
//! 3. collect [`DomStats`] while everything is still in the tree;
//! 4. drop hidden nodes;
//! 5. make links absolute and cap attribute lengths;
//! 6. Readability, then HTML to Markdown, with the cleaned `<body>` as fallback;
//! 7. JavaScript-shell detection.
//!
//! Cleaning is best effort defence in depth, not a security boundary. The real
//! boundary is the untrusted-content envelope added later.

use dom_smoothie::dom_query::Document;
use dom_smoothie::{Config, Readability};
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};
use flowy_net::safe_http::ContentKind;
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{
    BufferQueue, EndTag, StartTag, Token, TokenSink, TokenSinkResult,
    Tokenizer, TokenizerOpts,
};
use std::cell::{Cell, RefCell};
use url::Url;

use super::shell_detect::{count_visible_chars, detect_js_shell};
use super::types::{
    DomStats, ExtractError, ExtractedPage, Extractor, MetaRefresh,
};

/// Decoded text cap.
pub const MAX_DECODED_BYTES: usize = 4 * 1024 * 1024;
/// Element count cap, also passed to Readability.
pub const MAX_ELEMENTS: usize = 50_000;
/// Nesting depth cap.
pub const MAX_DEPTH: usize = 128;

const META_SNIFF_BYTES: usize = 1_024;
const MAX_ATTR_CHARS: usize = 120;
const APP_ROOTS: [&str; 4] = ["#root", "#app", "#__next", "#__nuxt"];
const HIDDEN_NODES: &str = "script, style, template, noscript, iframe, svg, canvas, [hidden], [aria-hidden=\"true\"]";

/// Limits for one extraction.
#[derive(Debug, Clone, Copy)]
pub struct ExtractLimits {
    pub max_decoded_bytes: usize,
    pub max_elements: usize,
    pub max_depth: usize,
}

impl Default for ExtractLimits {
    fn default() -> Self {
        Self {
            max_decoded_bytes: MAX_DECODED_BYTES,
            max_elements: MAX_ELEMENTS,
            max_depth: MAX_DEPTH,
        }
    }
}

/// A body ready for extraction. `Debug` is hand-written: the fields hold a URL
/// and page bytes.
pub struct ExtractInput<'a> {
    pub body: &'a [u8],
    pub kind: ContentKind,
    /// `charset` from the `Content-Type` header.
    pub charset: Option<&'a str>,
    /// Where the body came from; relative links resolve against it.
    pub final_url: &'a Url,
}

impl std::fmt::Debug for ExtractInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtractInput")
            .field("bytes", &self.body.len())
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// Run the whole pipeline.
///
/// # Errors
///
/// [`ExtractError::TooLarge`] when a limit is crossed,
/// [`ExtractError::Cancelled`] when `cancelled` returns true between stages.
pub fn extract_page(
    input: &ExtractInput<'_>,
    limits: &ExtractLimits,
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractedPage, ExtractError> {
    match input.kind {
        ContentKind::Html => extract_html(input, limits, cancelled),
        ContentKind::Text => extract_text(input, limits),
        ContentKind::Unsupported => Err(ExtractError::Unsupported),
    }
}

fn checkpoint(cancelled: &dyn Fn() -> bool) -> Result<(), ExtractError> {
    if cancelled() {
        Err(ExtractError::Cancelled)
    } else {
        Ok(())
    }
}

fn extract_text(
    input: &ExtractInput<'_>,
    limits: &ExtractLimits,
) -> Result<ExtractedPage, ExtractError> {
    let text =
        decode(input.body, input.charset, false, limits.max_decoded_bytes)?;
    Ok(ExtractedPage {
        title: None,
        markdown: text.replace("\r\n", "\n"),
        extractor: Extractor::RawText,
        stats: DomStats::default(),
        shell: None,
    })
}

fn extract_html(
    input: &ExtractInput<'_>,
    limits: &ExtractLimits,
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractedPage, ExtractError> {
    let text =
        decode(input.body, input.charset, true, limits.max_decoded_bytes)?;
    checkpoint(cancelled)?;
    preflight_html_limits(&text, limits)?;
    checkpoint(cancelled)?;
    let doc = Document::from(text.as_str());
    drop(text);
    check_dom_limits(&doc, limits)?;
    checkpoint(cancelled)?;

    let stats = collect_stats(&doc, input.final_url);
    let page_title = doc.select("title").text().trim().to_owned();

    strip_hidden(&doc);
    let base = base_url(&doc, input.final_url);
    absolutize_links(&doc, &base);
    limit_attr_lengths(&doc);
    checkpoint(cancelled)?;

    let body_html = doc.select("body").html().to_string();
    let (markdown, title, extractor) =
        extract_markdown(doc, &base, &body_html, limits)?;
    let markdown = collapse_blank_lines(&markdown);
    let title = if title.trim().is_empty() {
        page_title
    } else {
        title
    };
    let shell = detect_js_shell(&stats, &markdown);
    Ok(ExtractedPage {
        title: Some(title.trim().to_owned()).filter(|t| !t.is_empty()),
        markdown,
        extractor,
        stats,
        shell,
    })
}

/// Readability first; the cleaned `<body>` when it finds nothing.
fn extract_markdown(
    doc: Document,
    base: &Url,
    body_html: &str,
    limits: &ExtractLimits,
) -> Result<(String, String, Extractor), ExtractError> {
    let config = Config {
        max_elements_to_parse: limits.max_elements,
        strict_visibility: true,
        ..Config::default()
    };
    let extracted =
        Readability::with_document(doc, Some(base.as_str()), Some(config))
            .and_then(Readability::extract);
    if let Ok(extracted) = extracted {
        let html = extracted.root().html().to_string();
        let markdown = to_markdown(&html)?;
        if !markdown.trim().is_empty() {
            return Ok((
                markdown,
                extracted.metadata.title,
                Extractor::Readability,
            ));
        }
    }
    Ok((to_markdown(body_html)?, String::new(), Extractor::Body))
}

fn to_markdown(html: &str) -> Result<String, ExtractError> {
    htmd::convert(html).map_err(|_| ExtractError::Convert)
}

// ---- stage 1: decoding -------------------------------------------------

fn decode(
    bytes: &[u8],
    header_charset: Option<&str>,
    sniff_meta: bool,
    max_bytes: usize,
) -> Result<String, ExtractError> {
    let encoding = header_charset
        .and_then(|label| Encoding::for_label(label.trim().as_bytes()))
        .or_else(|| sniff_meta.then(|| sniff_meta_charset(bytes)).flatten())
        .unwrap_or(UTF_8);
    let (text, _, _) = encoding.decode(bytes);
    if text.len() > max_bytes {
        return Err(ExtractError::TooLarge);
    }
    Ok(text.into_owned())
}

/// `charset=` inside the first kilobyte. A UTF-16 label there is read as
/// UTF-8, as browsers do.
fn sniff_meta_charset(bytes: &[u8]) -> Option<&'static Encoding> {
    let head = &bytes[..bytes.len().min(META_SNIFF_BYTES)];
    let text = String::from_utf8_lossy(head).to_ascii_lowercase();
    let at = text.find("charset")? + "charset".len();
    let rest = text[at..]
        .trim_start()
        .strip_prefix('=')?
        .trim_start()
        .trim_start_matches(['"', '\'']);
    let end = rest
        .find(|c: char| {
            !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
        })
        .unwrap_or(rest.len());
    Encoding::for_label(&rest.as_bytes()[..end]).map(|encoding| {
        if encoding == UTF_16LE || encoding == UTF_16BE {
            UTF_8
        } else {
            encoding
        }
    })
}

// ---- stage 2: limits ---------------------------------------------------

fn check_dom_limits(
    doc: &Document,
    limits: &ExtractLimits,
) -> Result<(), ExtractError> {
    let mut stack = vec![(doc.root(), 0_usize)];
    let mut elements = 0_usize;
    while let Some((node, depth)) = stack.pop() {
        if node.is_element() {
            elements += 1;
            if elements > limits.max_elements || depth > limits.max_depth {
                return Err(ExtractError::TooLarge);
            }
        }
        for child in node.children() {
            stack.push((child, depth + 1));
        }
    }
    Ok(())
}

// ---- stage 3: statistics -----------------------------------------------

fn collect_stats(doc: &Document, final_url: &Url) -> DomStats {
    let script_bytes = doc
        .select("script")
        .nodes()
        .iter()
        .map(|node| node.text().len())
        .sum();
    let noscript_mentions_js =
        doc.select("noscript").nodes().iter().any(|node| {
            node.text().to_ascii_lowercase().contains("javascript")
        });
    let app_root_chars = APP_ROOTS.iter().find_map(|selector| {
        let found = doc.select(selector);
        found.exists().then(|| count_visible_chars(&found.text()))
    });
    let meta_refresh =
        doc.select("meta[http-equiv]")
            .nodes()
            .iter()
            .find_map(|node| {
                let equiv = node.attr("http-equiv")?;
                if !equiv.trim().eq_ignore_ascii_case("refresh")
                    || inside_noscript(node)
                {
                    return None;
                }
                parse_refresh(&node.attr("content")?, final_url)
            });
    DomStats {
        script_bytes,
        noscript_mentions_js,
        app_root_chars,
        meta_refresh,
    }
}

fn inside_noscript(node: &dom_smoothie::dom_query::NodeRef<'_>) -> bool {
    node.ancestors(None).iter().any(|ancestor| {
        ancestor
            .node_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("noscript"))
    })
}

/// `"5; url=/next"` or `"0;URL='/next'"`. Refreshes without a target, or
/// with a non-http target, are ignored.
fn parse_refresh(content: &str, base: &Url) -> Option<MetaRefresh> {
    let (delay, rest) = content.split_once([';', ','])?;
    let (delay_secs, delay_nanos) = parse_delay(delay.trim())?;
    let rest = rest.trim();
    let at = rest.to_ascii_lowercase().find("url")? + "url".len();
    let target = rest[at..]
        .trim_start()
        .strip_prefix('=')?
        .trim()
        .trim_matches(['"', '\'']);
    let target = resolve_http(base, target)?;
    Some(MetaRefresh {
        delay_secs,
        delay_nanos,
        target,
    })
}

/// Parse a non-negative decimal delay without truncating its fractional part.
///
/// HTML refresh delays are normally short, so nanosecond precision is more than
/// sufficient. Extra non-zero digits are rounded up, which is conservative for
/// the five-second follow policy.
fn parse_delay(value: &str) -> Option<(u64, u32)> {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let seconds = whole.parse::<u64>().ok()?;
    if !fraction.is_empty()
        && !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let mut nanos = 0_u32;
    let mut rounded_up = false;
    for (index, byte) in fraction.bytes().enumerate() {
        if index < 9 {
            nanos = nanos
                .saturating_mul(10)
                .saturating_add(u32::from(byte - b'0'));
        } else if byte != b'0' {
            rounded_up = true;
        }
    }
    for _ in fraction.len()..9 {
        nanos = nanos.saturating_mul(10);
    }
    if rounded_up {
        nanos = nanos.saturating_add(1);
    }
    Some((seconds, nanos))
}

fn is_void_element(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Tokenizes with the same HTML5 tokenizer family as the DOM parser before
/// allocating a tree. The stack is intentionally conservative for optional end
/// tags: common HTML implied closures are modeled, and explicit end tags only
/// close a matching open element. The full DOM walk remains the final check.
fn preflight_html_limits(
    html: &str,
    limits: &ExtractLimits,
) -> Result<(), ExtractError> {
    let sink = LimitSink::new(limits);
    let queue = BufferQueue::default();
    queue.push_back(StrTendril::from_slice(html));
    let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    match tokenizer.sink.result.get() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

struct LimitSink<'a> {
    limits: &'a ExtractLimits,
    elements: Cell<usize>,
    open: RefCell<Vec<String>>,
    result: Cell<Option<ExtractError>>,
}

impl<'a> LimitSink<'a> {
    const fn new(limits: &'a ExtractLimits) -> Self {
        Self {
            limits,
            elements: Cell::new(0),
            open: RefCell::new(Vec::new()),
            result: Cell::new(None),
        }
    }

    fn start(&self, name: &str, self_closing: bool) -> bool {
        let mut open = self.open.borrow_mut();
        close_implied_before_start(&mut open, name);
        let elements = self.elements.get().saturating_add(1);
        self.elements.set(elements);
        if elements > self.limits.max_elements
            || open.len().saturating_add(1) > self.limits.max_depth
        {
            self.result.set(Some(ExtractError::TooLarge));
            return false;
        }
        if !self_closing && !is_void_element(name) {
            open.push(name.to_owned());
        }
        true
    }

    fn end(&self, name: &str) {
        let mut open = self.open.borrow_mut();
        if let Some(index) =
            open.iter().rposition(|candidate| candidate == name)
        {
            open.truncate(index);
        }
    }
}

impl TokenSink for LimitSink<'_> {
    type Handle = ();

    fn process_token(
        &self,
        token: Token,
        _line_number: u64,
    ) -> TokenSinkResult<()> {
        let Token::TagToken(tag) = token else {
            return TokenSinkResult::Continue;
        };
        let name = tag.name.as_ref();
        match tag.kind {
            StartTag => {
                if !self.start(name, tag.self_closing) {
                    return TokenSinkResult::Plaintext;
                }
                if tag.self_closing {
                    return TokenSinkResult::Continue;
                }
                match name {
                    "script" => TokenSinkResult::RawData(RawKind::ScriptData),
                    "style" | "xmp" | "iframe" | "noembed" | "noframes" => {
                        TokenSinkResult::RawData(RawKind::Rawtext)
                    }
                    "title" | "textarea" => {
                        TokenSinkResult::RawData(RawKind::Rcdata)
                    }
                    "plaintext" => TokenSinkResult::Plaintext,
                    _ => TokenSinkResult::Continue,
                }
            }
            EndTag => {
                self.end(name);
                TokenSinkResult::Continue
            }
        }
    }
}

fn close_implied_before_start(open: &mut Vec<String>, incoming: &str) {
    let close = match incoming {
        "address" | "article" | "aside" | "blockquote" | "div" | "dl"
        | "fieldset" | "footer" | "form" | "h1" | "h2" | "h3" | "h4" | "h5"
        | "h6" | "header" | "hr" | "main" | "menu" | "nav" | "ol" | "p"
        | "pre" | "section" | "table" | "ul" => {
            close_topmost(open, &["p"]);
            None
        }
        "li" => Some(&["li"][..]),
        "dd" | "dt" => Some(&["dd", "dt"][..]),
        "rt" | "rp" => Some(&["rt", "rp"][..]),
        "option" => Some(&["option"][..]),
        "optgroup" => Some(&["option", "optgroup"][..]),
        "thead" | "tbody" | "tfoot" => Some(&["thead", "tbody", "tfoot"][..]),
        "tr" => Some(&["td", "th", "tr"][..]),
        "td" | "th" => Some(&["td", "th"][..]),
        _ => None,
    };
    if let Some(candidates) = close {
        close_topmost(open, candidates);
    }
}

fn close_topmost(open: &mut Vec<String>, candidates: &[&str]) {
    if let Some(index) = open
        .iter()
        .rposition(|name| candidates.contains(&name.as_str()))
    {
        open.truncate(index);
    }
}

// ---- stage 4: hidden nodes ---------------------------------------------

fn strip_hidden(doc: &Document) {
    doc.select(HIDDEN_NODES).remove();
    for node in doc.select("[style]").nodes() {
        if node.attr("style").is_some_and(|style| style_hides(&style)) {
            node.remove_from_parent();
        }
    }
}

/// Exact property match on the inline style: `display:none`,
/// `visibility:hidden`, `opacity:0`, `font-size:0` (any unit). A value such as
/// `0.875rem` is not zero.
fn style_hides(style: &str) -> bool {
    style.split(';').any(|declaration| {
        let Some((property, value)) = declaration.split_once(':') else {
            return false;
        };
        let property = property.trim().to_ascii_lowercase();
        let value = value.trim().to_ascii_lowercase();
        let value = value.trim_end_matches("!important").trim();
        match property.as_str() {
            "display" => value == "none",
            "visibility" => value == "hidden",
            "opacity" => is_zero(value.trim_end_matches('%')),
            "font-size" => is_zero(strip_unit(value)),
            _ => false,
        }
    })
}

fn strip_unit(value: &str) -> &str {
    for unit in ["px", "rem", "em", "pt", "%"] {
        if let Some(number) = value.strip_suffix(unit) {
            return number.trim();
        }
    }
    value
}

fn is_zero(number: &str) -> bool {
    !number.is_empty()
        && number.matches('.').count() <= 1
        && number.contains('0')
        && number.chars().all(|c| c == '0' || c == '.')
}

// ---- stage 5: links and attributes -------------------------------------

fn base_url(doc: &Document, final_url: &Url) -> Url {
    doc.select("base[href]")
        .nodes()
        .first()
        .and_then(|node| node.attr("href"))
        .and_then(|href| resolve_http(final_url, &href))
        .unwrap_or_else(|| final_url.clone())
}

fn resolve_http(base: &Url, raw: &str) -> Option<Url> {
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with('#') {
        return None;
    }
    base.join(raw)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
}

/// Links become absolute http(s) URLs or lose their `href`; images that are
/// not http(s) (including `data:` URIs) are dropped.
fn absolutize_links(doc: &Document, base: &Url) {
    for node in doc.select("a[href]").nodes() {
        match node.attr("href").and_then(|raw| resolve_http(base, &raw)) {
            Some(url) => node.set_attr("href", url.as_str()),
            None => node.remove_attr("href"),
        }
    }
    for node in doc.select("img[src]").nodes() {
        match node.attr("src").and_then(|raw| resolve_http(base, &raw)) {
            Some(url) => node.set_attr("src", url.as_str()),
            None => node.remove_from_parent(),
        }
    }
}

fn limit_attr_lengths(doc: &Document) {
    for node in doc.select("[alt], [title], [aria-label]").nodes() {
        for name in ["alt", "title", "aria-label"] {
            if let Some(value) = node
                .attr(name)
                .filter(|value| value.chars().count() > MAX_ATTR_CHARS)
            {
                let short: String =
                    value.chars().take(MAX_ATTR_CHARS).collect();
                node.set_attr(name, &short);
            }
        }
    }
}

// ---- output tidy-up ----------------------------------------------------

fn collapse_blank_lines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut blank_run = 0_usize;
    for line in input.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim().to_owned()
}
