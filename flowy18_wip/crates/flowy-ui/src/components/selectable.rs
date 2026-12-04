//! Read-only selectable / copyable text for Flowy surfaces.
//!
//! Plain `div().child("…")` paints through GPUI's internal `StyledText` without
//! exposing hit-testing, so the user cannot select or copy. Wrap display text
//! with [`text`] (or [`label`] when a call-site id is enough). Interactive
//! controls that already own the click gesture should keep bare string children.
//!
//! Requires a window-scoped [`gpui_kit::base::TextSelectionLayer`] (installed by
//! the desktop shell root) and `gpui_kit::base::init` at startup.

use gpui::{ElementId, IntoElement, ParentElement, SharedString, Styled, div};
use gpui_kit::base::SelectableText;

/// Drag-selectable text with an explicit element id (required inside loops).
#[must_use]
pub fn text(
    id: impl Into<ElementId>,
    content: impl Into<SharedString>,
) -> impl IntoElement {
    div().cursor_text().child(SelectableText::new(id, content))
}

/// Drag-selectable text whose id is the call site.
///
/// Unique wherever one call builds one label. Inside a loop, use [`text`] with
/// a per-iteration id instead.
#[must_use]
#[track_caller]
pub fn label(content: impl Into<SharedString>) -> impl IntoElement {
    text(
        ElementId::CodeLocation(*std::panic::Location::caller()),
        content,
    )
}
