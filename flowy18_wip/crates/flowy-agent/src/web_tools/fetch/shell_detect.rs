//! Detects pages that only work after JavaScript has run.
//!
//! A pure function over the statistics gathered *before* cleaning (the
//! cleaning step removes `<script>` and `<noscript>`) and the final Markdown.

use super::types::DomStats;

/// Below this many visible characters a page may be an empty shell.
pub const SHELL_TEXT_CHARS: usize = 200;
/// An app container with fewer visible characters than this counts as empty.
pub const EMPTY_ROOT_CHARS: usize = 20;
/// Inline script volume that suggests a client-side bundle.
pub const SCRIPT_HEAVY_BYTES: usize = 50_000;

/// Why a page was classified as a JavaScript shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellReason {
    /// Nothing readable at all.
    NoContent,
    /// `<noscript>` asks the visitor to enable JavaScript.
    NoscriptNotice,
    /// `#root`, `#app`, `#__next` or `#__nuxt` is empty.
    EmptyAppRoot,
    /// Little text, a lot of inline script.
    ScriptHeavy,
}

impl ShellReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoContent => "no_content",
            Self::NoscriptNotice => "noscript_notice",
            Self::EmptyAppRoot => "empty_app_root",
            Self::ScriptHeavy => "script_heavy",
        }
    }
}

/// Number of non-whitespace characters.
#[must_use]
pub fn count_visible_chars(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

/// `Some(reason)` when the page is probably an empty JavaScript shell.
#[must_use]
pub fn detect_js_shell(
    stats: &DomStats,
    markdown: &str,
) -> Option<ShellReason> {
    let visible = count_visible_chars(markdown);
    if visible >= SHELL_TEXT_CHARS {
        return None;
    }
    // Specific reasons first, so an empty page that also carries a
    // `<noscript>` notice reports the more useful cause.
    if stats.noscript_mentions_js {
        Some(ShellReason::NoscriptNotice)
    } else if stats
        .app_root_chars
        .is_some_and(|chars| chars < EMPTY_ROOT_CHARS)
    {
        Some(ShellReason::EmptyAppRoot)
    } else if stats.script_bytes >= SCRIPT_HEAVY_BYTES {
        Some(ShellReason::ScriptHeavy)
    } else if visible == 0 {
        Some(ShellReason::NoContent)
    } else {
        None
    }
}
