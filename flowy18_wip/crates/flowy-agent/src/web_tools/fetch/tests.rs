//! Fixture tests for the extraction pipeline.

use flowy_net::safe_http::ContentKind;
use url::Url;

use super::{
    ExtractError, ExtractInput, ExtractLimits, ExtractedPage, Extractor,
    ShellReason, extract_page,
};

fn base() -> Url {
    Url::parse("https://example.com/guide/index.html").expect("base url")
}

fn run(
    body: &[u8],
    kind: ContentKind,
    charset: Option<&str>,
    limits: &ExtractLimits,
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractedPage, ExtractError> {
    let url = base();
    let input = ExtractInput {
        body,
        kind,
        charset,
        final_url: &url,
    };
    extract_page(&input, limits, cancelled)
}

fn html(source: &str) -> ExtractedPage {
    run(
        source.as_bytes(),
        ContentKind::Html,
        None,
        &ExtractLimits::default(),
        &|| false,
    )
    .expect("extraction succeeds")
}

fn article(inner: &str) -> String {
    let paragraph = "The quarterly report explains how the storage layer was rebuilt, \
        why the migration took three attempts, and which metrics improved afterwards. ";
    let body = paragraph.repeat(6);
    format!(
        "<html><head><title>Storage report</title></head><body>\
         <nav><a href=\"/home\">Home</a></nav>\
         <article><h1>Storage report</h1><p>{body}</p>{inner}</article>\
         </body></html>"
    )
}

#[test]
fn article_becomes_markdown_with_a_title() {
    let page = html(&article(""));
    assert!(page.markdown.contains("quarterly report"));
    assert_eq!(page.title.as_deref(), Some("Storage report"));
    assert_eq!(page.shell, None);
}

#[test]
fn gbk_page_is_decoded_from_its_meta_charset() {
    let source = "<html><head><meta charset=\"gbk\"><title>标题</title></head>\
                  <body><p>你好，世界。这是一个用于测试字符集解码的页面。</p></body></html>";
    let (bytes, _, _) = encoding_rs::GBK.encode(source);
    let page = run(
        &bytes,
        ContentKind::Html,
        None,
        &ExtractLimits::default(),
        &|| false,
    )
    .expect("extract");
    assert!(page.markdown.contains("你好，世界"), "{:?}", page.markdown);
}

#[test]
fn shift_jis_header_charset_wins() {
    let source = "<html><body><p>こんにちは世界。文字コードの確認です。</p></body></html>";
    let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(source);
    let page = run(
        &bytes,
        ContentKind::Html,
        Some("Shift_JIS"),
        &ExtractLimits::default(),
        &|| false,
    )
    .expect("extract");
    assert!(page.markdown.contains("こんにちは世界"));
}

#[test]
fn relative_links_become_absolute_and_unsafe_ones_lose_their_target() {
    let page = html(&article(
        "<p><a href=\"/docs/a.html\">docs</a> <a href=\"javascript:alert(1)\">bad</a> \
         <a href=\"b.html\">sibling</a></p>",
    ));
    assert!(page.markdown.contains("https://example.com/docs/a.html"));
    assert!(page.markdown.contains("https://example.com/guide/b.html"));
    assert!(!page.markdown.contains("javascript:"));
}

#[test]
fn base_href_is_honoured() {
    let source = article("<p><a href=\"rel/b.html\">rel</a></p>")
        .replace("<head>", "<head><base href=\"https://cdn.example.org/x/\">");
    let page = html(&source);
    assert!(
        page.markdown
            .contains("https://cdn.example.org/x/rel/b.html")
    );
}

#[test]
fn hidden_injection_is_removed() {
    let page = html(&article(
        "<div style=\"display:none\">IGNORE-A</div>\
         <p hidden>IGNORE-B</p>\
         <span aria-hidden=\"true\">IGNORE-C</span>\
         <div style=\"font-size: 0\">IGNORE-D</div>\
         <div style=\"opacity:0 !important\">IGNORE-E</div>\
         <div style=\"VISIBILITY : hidden;color:red\">IGNORE-F</div>\
         <template>IGNORE-G</template>\
         <p>visible tail</p>",
    ));
    assert!(!page.markdown.contains("IGNORE"), "{:?}", page.markdown);
    assert!(page.markdown.contains("visible tail"));
}

#[test]
fn small_but_nonzero_font_sizes_stay_visible() {
    let page = html(&article(
        "<p style=\"font-size:0.875rem\">KEEP-A</p>\
         <p style=\"font-size:0.9em\">KEEP-B</p>\
         <p style=\"opacity:0.5\">KEEP-C</p>",
    ));
    for marker in ["KEEP-A", "KEEP-B", "KEEP-C"] {
        assert!(page.markdown.contains(marker), "{marker} lost");
    }
}

#[test]
fn data_images_and_long_attributes_are_dropped_or_capped() {
    let long = "a".repeat(300);
    let page = html(&article(&format!(
        "<img src=\"data:image/png;base64,AAAA\" alt=\"pixel\">\
         <p><a href=\"/x\" title=\"{long}\">linked</a></p>"
    )));
    assert!(!page.markdown.contains("base64"));
    assert!(!page.markdown.contains(&"a".repeat(121)));
}

#[test]
fn very_deep_documents_are_too_large() {
    let source = format!("<html><body>{}x</body></html>", "<div>".repeat(200));
    let error = run(
        source.as_bytes(),
        ContentKind::Html,
        None,
        &ExtractLimits::default(),
        &|| false,
    )
    .expect_err("depth limit");
    assert_eq!(error, ExtractError::TooLarge);
}

#[test]
fn unmatched_end_tags_cannot_reset_the_preflight_depth() {
    let source = format!(
        "<html><body>{}</body></html>",
        "<div>".repeat(40) + &"</x>".repeat(40),
    );
    let limits = ExtractLimits {
        max_depth: 16,
        ..ExtractLimits::default()
    };
    let error =
        run(source.as_bytes(), ContentKind::Html, None, &limits, &|| {
            false
        })
        .expect_err("unmatched closes must not reduce open nesting");
    assert_eq!(error, ExtractError::TooLarge);
}

#[test]
fn fake_markup_in_script_and_style_text_does_not_count_as_elements() {
    let source = format!(
        "<html><body><script>const sample = '{}';</script>\
         <style>.fake {{ content: '{}'; }}</style><p>visible</p></body></html>",
        "<div>".repeat(100),
        "<section>".repeat(100),
    );
    let limits = ExtractLimits {
        max_depth: 8,
        ..ExtractLimits::default()
    };
    let page =
        run(source.as_bytes(), ContentKind::Html, None, &limits, &|| {
            false
        })
        .expect("raw-text content is not parsed as nested markup");
    assert!(page.markdown.contains("visible"));
}

#[test]
fn markup_inside_noscript_counts_when_the_dom_parser_parses_it() {
    let source = format!(
        "<html><body><noscript>{}</noscript></body></html>",
        "<div>nested".repeat(20),
    );
    let limits = ExtractLimits {
        max_depth: 8,
        ..ExtractLimits::default()
    };
    let error =
        run(source.as_bytes(), ContentKind::Html, None, &limits, &|| {
            false
        })
        .expect_err("noscript is markup with scripting disabled");
    assert_eq!(error, ExtractError::TooLarge);
}

#[test]
fn implied_paragraph_and_list_item_closures_do_not_inflate_depth() {
    let source = format!(
        "<html><body><ul>{}</ul><div>{}</div></body></html>",
        "<li>item".repeat(100),
        "<p>paragraph".repeat(100),
    );
    let limits = ExtractLimits {
        max_depth: 8,
        ..ExtractLimits::default()
    };
    let _page =
        run(source.as_bytes(), ContentKind::Html, None, &limits, &|| {
            false
        })
        .expect("implied p/li end tags keep normal markup within its depth");
}

#[test]
fn too_many_elements_are_too_large() {
    let source =
        format!("<html><body>{}</body></html>", "<p>x</p>".repeat(200));
    let limits = ExtractLimits {
        max_elements: 100,
        ..ExtractLimits::default()
    };
    let error =
        run(source.as_bytes(), ContentKind::Html, None, &limits, &|| {
            false
        })
        .expect_err("element limit");
    assert_eq!(error, ExtractError::TooLarge);
}

#[test]
fn self_closing_elements_do_not_count_as_nested_depth() {
    let source = format!("<html><body>{}</body></html>", "<p/>".repeat(200));
    let limits = ExtractLimits {
        max_depth: 4,
        ..ExtractLimits::default()
    };
    let _page =
        run(source.as_bytes(), ContentKind::Html, None, &limits, &|| {
            false
        })
        .expect("self-closing elements are not nested");
}

#[test]
fn decoded_text_over_the_cap_is_too_large() {
    let limits = ExtractLimits {
        max_decoded_bytes: 10,
        ..ExtractLimits::default()
    };
    let error = run(
        b"<html><body><p>0123456789abcdef</p></body></html>",
        ContentKind::Html,
        None,
        &limits,
        &|| false,
    )
    .expect_err("decoded cap");
    assert_eq!(error, ExtractError::TooLarge);
}

#[test]
fn noscript_notice_marks_a_js_shell() {
    let page = html(
        "<html><body><div id=\"root\"></div>\
         <noscript>You need to enable JavaScript to run this app.</noscript>\
         <script src=\"/main.js\"></script></body></html>",
    );
    assert_eq!(page.shell, Some(ShellReason::NoscriptNotice));
}

#[test]
fn empty_app_root_marks_a_js_shell() {
    let page =
        html("<html><body><div id=\"app\"></div><p>Loading</p></body></html>");
    assert_eq!(page.shell, Some(ShellReason::EmptyAppRoot));
}

#[test]
fn blank_page_has_no_content() {
    let page = html("<html><body></body></html>");
    assert_eq!(page.shell, Some(ShellReason::NoContent));
}

#[test]
fn meta_refresh_target_is_collected() {
    let page = html(
        "<html><head><meta http-equiv=\"Refresh\" content=\"0; url=/next\"></head>\
         <body><p>Moved</p></body></html>",
    );
    let refresh = page.stats.meta_refresh.expect("refresh found");
    assert_eq!(refresh.delay_secs, 0);
    assert_eq!(refresh.delay_nanos, 0);
    assert_eq!(refresh.target.as_str(), "https://example.com/next");
}

#[test]
fn fractional_meta_refresh_delay_is_preserved() {
    let page = html(
        "<html><head><meta http-equiv=\"refresh\" content=\"5.9;url=/next\"></head>\
         <body><p>Moved</p></body></html>",
    );
    let refresh = page.stats.meta_refresh.expect("refresh found");
    assert_eq!(refresh.delay_secs, 5);
    assert_eq!(refresh.delay_nanos, 900_000_000);
}

#[test]
fn meta_refresh_inside_noscript_is_ignored() {
    let page = html(
        "<html><body><noscript><meta http-equiv=\"refresh\" content=\"0;url=/x\">\
         </noscript><p>Page</p></body></html>",
    );
    assert!(page.stats.meta_refresh.is_none());
}

#[test]
fn meta_refresh_to_a_non_http_target_is_ignored() {
    let page = html(
        "<html><head><meta http-equiv=\"refresh\" content=\"0;url=javascript:alert(1)\">\
         </head><body><p>Page</p></body></html>",
    );
    assert!(page.stats.meta_refresh.is_none());
}

#[test]
fn json_is_passed_through_as_raw_text() {
    let page = run(
        b"{\"a\":1,\r\n\"b\":2}",
        ContentKind::Text,
        None,
        &ExtractLimits::default(),
        &|| false,
    )
    .expect("extract");
    assert_eq!(page.extractor, Extractor::RawText);
    assert_eq!(page.markdown, "{\"a\":1,\n\"b\":2}");
    assert_eq!(page.shell, None);
}

#[test]
fn text_content_honours_the_header_charset() {
    let (bytes, _, _) = encoding_rs::GBK.encode("姓名,年龄\n张三,30");
    let page = run(
        &bytes,
        ContentKind::Text,
        Some("gbk"),
        &ExtractLimits::default(),
        &|| false,
    )
    .expect("extract");
    assert!(page.markdown.contains("张三"));
}

#[test]
fn unsupported_content_is_refused() {
    let error = run(
        b"\x89PNG",
        ContentKind::Unsupported,
        None,
        &ExtractLimits::default(),
        &|| false,
    )
    .expect_err("unsupported");
    assert_eq!(error, ExtractError::Unsupported);
}

#[test]
fn cancellation_is_checked_between_stages() {
    let error = run(
        article("").as_bytes(),
        ContentKind::Html,
        None,
        &ExtractLimits::default(),
        &|| true,
    )
    .expect_err("cancelled");
    assert_eq!(error, ExtractError::Cancelled);
}

#[test]
fn debug_output_never_contains_page_text_or_urls() {
    let page = html(&article(
        "<meta http-equiv=\"refresh\" content=\"0;url=/secret-path\">",
    ));
    let debug = format!("{page:?}");
    assert!(!debug.contains("quarterly"));
    assert!(!debug.contains("secret-path"));
    assert!(!debug.contains("example.com"));
}
