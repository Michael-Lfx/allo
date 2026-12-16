//! Shared semantic context chip kinds, click actions, Light/Dark styling, and
//! pure-visual pill renderer shared by `flowy-composer` and `flowy-studio`.

use std::path::PathBuf;

use flowy_agent::ContextReference;
use flowy_ui::{InlineTokenAppearance, ResolvedTheme, icons};
use gpui::{
    AnyElement, Div, FontWeight, IntoElement as _, ParentElement, Pixels, Rgba,
    SharedString, Styled, div, px,
};
use serde::{Deserialize, Serialize};

/// Semantic category of a context chip across composer inline tokens and sent
/// chat bubbles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextChipKind {
    Skill,
    WorkspaceFile,
    DeliverableArtifact,
    ConversationThread,
    ExternalUrl,
    PastedSnippet,
    ConnectorResource,
    KnowledgeEntry,
    Opus,
}

/// Domain action dispatched when a user clicks a context chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextChipAction {
    RevealWorkspaceFile(PathBuf),
    PreviewArtifact(String),
    OpenConversation(String),
    OpenExternalUrl(String),
    InspectSkill(String),
    InspectPastedSnippet(String),
}

/// Visual layout and color parameters for [`render_context_chip`].
#[derive(Clone, Copy, Debug)]
pub struct ContextChipStyle {
    pub height: Pixels,
    pub horizontal_padding: Pixels,
    pub corner_radius: Pixels,
    pub background: Rgba,
    pub foreground: Rgba,
    pub border: Rgba,
    pub max_width: Pixels,
    pub disabled: bool,
}

impl ContextChipStyle {
    #[must_use]
    pub fn from_inline_appearance(
        appearance: InlineTokenAppearance,
        selected: bool,
        disabled: bool,
        theme: ResolvedTheme,
    ) -> Self {
        Self {
            height: appearance.pill_height(theme.multiline_line_height()),
            horizontal_padding: appearance.horizontal_padding,
            corner_radius: appearance.corner_radius,
            background: appearance.background,
            foreground: appearance.foreground,
            border: if selected {
                appearance.selected_border
            } else {
                appearance.border
            },
            max_width: px(220.),
            disabled,
        }
    }

    /// Compact context chip styling used inside sent user chat bubbles.
    #[must_use]
    pub fn bubble_chip(theme: ResolvedTheme) -> Self {
        Self {
            height: px(22.),
            horizontal_padding: px(8.),
            corner_radius: px(6.),
            background: theme.card(),
            foreground: theme.ink(),
            border: theme.hairline(),
            max_width: px(216.),
            disabled: false,
        }
    }
}

/// Maps a [`ContextReference`] to its shared chip kind, directory flag, and
/// optional path string for file-kind icon tinting.
#[must_use]
pub fn context_reference_chip_parts(
    reference: &ContextReference,
) -> (ContextChipKind, bool, Option<String>) {
    match reference {
        ContextReference::WorkspaceFile { path, is_dir, .. } => (
            ContextChipKind::WorkspaceFile,
            *is_dir,
            Some(path.to_string_lossy().into_owned()),
        ),
        ContextReference::DeliverableArtifact { .. } => {
            (ContextChipKind::DeliverableArtifact, false, None)
        }
        ContextReference::ConversationThread { .. } => {
            (ContextChipKind::ConversationThread, false, None)
        }
        ContextReference::ExternalUrl { .. } => {
            (ContextChipKind::ExternalUrl, false, None)
        }
        ContextReference::PastedSnippet { .. } => {
            (ContextChipKind::PastedSnippet, false, None)
        }
        ContextReference::ConnectorResource { .. } => {
            (ContextChipKind::ConnectorResource, false, None)
        }
        ContextReference::KnowledgeEntry { .. } => {
            (ContextChipKind::KnowledgeEntry, false, None)
        }
        ContextReference::Opus { .. } => (ContextChipKind::Opus, false, None),
    }
}

/// Resolves semantic accent tint for a workspace file path.
#[must_use]
pub fn file_kind_tint(path: &str, theme: ResolvedTheme) -> Rgba {
    match flowy_studio_ports::file_kind::from_path(path) {
        Some(flowy_studio_ports::file_kind::FileKind::Spreadsheet) => {
            theme.file_kind_sheet()
        }
        Some(flowy_studio_ports::file_kind::FileKind::Presentation) => {
            theme.file_kind_slides()
        }
        Some(flowy_studio_ports::file_kind::FileKind::Document) => {
            theme.file_kind_doc()
        }
        Some(flowy_studio_ports::file_kind::FileKind::Pdf) => {
            theme.file_kind_pdf()
        }
        Some(
            flowy_studio_ports::file_kind::FileKind::Code
            | flowy_studio_ports::file_kind::FileKind::Java,
        ) => theme.file_kind_code(),
        _ => theme.status_active(),
    }
}

/// Renders the leading 11px vector icon tinted with its semantic category color.
#[must_use]
pub fn render_chip_icon(
    kind: ContextChipKind,
    is_dir: bool,
    file_path: Option<&str>,
    theme: ResolvedTheme,
) -> AnyElement {
    let (icon, icon_color) = match kind {
        ContextChipKind::Skill => {
            (icons::sparkles().size(px(11.)), theme.status_active())
        }
        ContextChipKind::WorkspaceFile if is_dir => {
            (icons::folder().size(px(11.)), theme.status_active())
        }
        ContextChipKind::WorkspaceFile => {
            let tint = file_path.map_or_else(
                || theme.status_active(),
                |path| file_kind_tint(path, theme),
            );
            (icons::file_text().size(px(11.)), tint)
        }
        ContextChipKind::DeliverableArtifact => {
            (icons::file_text().size(px(11.)), theme.status_verified())
        }
        ContextChipKind::ConversationThread => {
            (icons::quote().size(px(11.)), theme.muted())
        }
        ContextChipKind::ExternalUrl => {
            (icons::external_link().size(px(11.)), theme.status_active())
        }
        ContextChipKind::PastedSnippet => {
            (icons::file_text().size(px(11.)), theme.status_attention())
        }
        ContextChipKind::ConnectorResource => {
            (icons::plug().size(px(11.)), theme.muted())
        }
        ContextChipKind::KnowledgeEntry | ContextChipKind::Opus => {
            (icons::book().size(px(11.)), theme.status_active())
        }
    };
    icon.flex_none().text_color(icon_color).into_any_element()
}

/// Pure-visual context pill container shared by inline editor tokens and chat
/// bubble chips.
///
/// Enforces:
/// - Uniform warm-ink surface background; semantic identity color ONLY on the
///   leading 11px icon
/// - ZERO nested `theme::interactive`, `Button`, `Role::Button`, or
///   `.aria_expanded(...)` so callers own hit/accessibility roles cleanly
#[must_use]
pub fn render_context_chip(
    kind: ContextChipKind,
    is_dir: bool,
    file_path: Option<&str>,
    label: SharedString,
    style: ContextChipStyle,
    theme: ResolvedTheme,
) -> Div {
    let icon = render_chip_icon(kind, is_dir, file_path, theme);
    let mut pill = div()
        .h(style.height)
        .px(style.horizontal_padding)
        .rounded(style.corner_radius)
        .border_1()
        .border_color(style.border)
        .bg(style.background)
        .text_color(style.foreground)
        .font(flowy_ui::ui_font())
        .text_size(theme.helper_size())
        .font_weight(FontWeight::MEDIUM)
        .flex()
        .items_center()
        .gap(px(4.))
        .max_w(style.max_width)
        .child(icon)
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .child(label),
        );
    if style.disabled {
        pill = pill.opacity(0.5);
    }
    pill
}

/// Maps a structured [`ContextReference`] to its click action.
#[must_use]
pub fn resolve_context_reference_action(
    reference: &ContextReference,
) -> Option<ContextChipAction> {
    match reference {
        ContextReference::WorkspaceFile { path, .. } => {
            Some(ContextChipAction::RevealWorkspaceFile(path.clone()))
        }
        ContextReference::DeliverableArtifact { artifact_id, .. } => {
            Some(ContextChipAction::PreviewArtifact(artifact_id.clone()))
        }
        ContextReference::ConversationThread { session_id, .. } => {
            Some(ContextChipAction::OpenConversation(session_id.clone()))
        }
        ContextReference::ExternalUrl { url, .. } => {
            Some(ContextChipAction::OpenExternalUrl(url.clone()))
        }
        ContextReference::PastedSnippet { staging_id, .. } => {
            Some(ContextChipAction::InspectPastedSnippet(staging_id.clone()))
        }
        ContextReference::ConnectorResource { .. }
        | ContextReference::KnowledgeEntry { .. }
        | ContextReference::Opus { .. } => None,
    }
}

/// Formats the hover tooltip string for a structured [`ContextReference`].
#[must_use]
pub fn resolve_context_reference_tooltip(
    reference: &ContextReference,
) -> String {
    match reference {
        ContextReference::WorkspaceFile { path, .. } => {
            path.display().to_string()
        }
        ContextReference::DeliverableArtifact {
            artifact_id,
            display_name,
        } => display_name.as_deref().map_or_else(
            || artifact_id.clone(),
            |name| format!("{name} ({artifact_id})"),
        ),
        ContextReference::ConversationThread { session_id, title } => {
            title.clone().unwrap_or_else(|| session_id.clone())
        }
        ContextReference::ExternalUrl { url, .. } => url.clone(),
        ContextReference::PastedSnippet {
            line_count,
            byte_len,
            ..
        } => format!("{line_count} lines · {byte_len} B"),
        ContextReference::ConnectorResource { resource_id, .. } => {
            resource_id.clone()
        }
        ContextReference::KnowledgeEntry {
            entry_id,
            name,
            usage,
            excerpt,
            ..
        } => {
            fn non_empty(opt: Option<&str>) -> Option<&str> {
                opt.map(str::trim).filter(|s| !s.is_empty())
            }
            let title = non_empty(name.as_deref()).unwrap_or(entry_id.as_str());
            match non_empty(usage.as_deref())
                .or_else(|| non_empty(excerpt.as_deref()))
            {
                Some(sub) => format!("{title} · {sub}"),
                None => title.to_owned(),
            }
        }
        ContextReference::Opus { opus_id, title } => title
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or(opus_id.as_str())
            .to_owned(),
    }
}

/// Validates an external URL clicked from a context chip before OS launch.
///
/// Permits strictly `http`/`https` URLs with a host and rejects control
/// characters, whitespace, and shell metacharacters before passing to
/// `open::that`.
#[must_use]
pub fn validated_external_http_url(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\'' | '`' | '|' | ';' | '<' | '>' | '^' | '\\'
                )
        })
    {
        return None;
    }
    let parsed = url::Url::parse(raw).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host() {
        return None;
    }
    Some(parsed.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use super::validated_external_http_url;

    #[test]
    fn validated_external_http_url_allows_clean_http_and_blocks_hostile() {
        assert_eq!(
            validated_external_http_url("https://example.com/docs?a=1&b=2#top")
                .as_deref(),
            Some("https://example.com/docs?a=1&b=2#top")
        );
        assert_eq!(
            validated_external_http_url("http://example.org/path").as_deref(),
            Some("http://example.org/path")
        );

        for hostile in [
            "",
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "cmd:/c calc",
            "https://",
            "http://",
            " https://example.com",
            "https://example.com/a b",
            "https://example.com/\nfoo",
            "https://example.com/\0bar",
            "https://example.com\" | calc",
            "https://example.com'&calc",
            "https://example.com/`id`",
            "https://example.com;id",
            "https://example.com/<tag>",
            "https://example.com/^foo",
            r"https://example.com\bar",
        ] {
            assert_eq!(
                validated_external_http_url(hostile),
                None,
                "hostile URL must fail closed: {hostile:?}"
            );
        }
    }
}
