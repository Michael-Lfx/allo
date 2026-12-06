//! Shared zero-GPUI Studio request and attention navigation data types.

use flowy_agent::AttentionItem;

/// Structured request to open a local file in the modal Lightbox preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalFilePreviewRequest {
    pub path: String,
    pub display_name: Option<String>,
    /// True when opened from a sent bubble or drawer preview (safe to send
    /// into composer); false when opened from the composer attachment tray.
    pub allow_send_to_composer: bool,
}

impl LocalFilePreviewRequest {
    #[must_use]
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            display_name: None,
            allow_send_to_composer: true,
        }
    }
}

/// Target specification used identically by all 4 attention entry points
/// (original chat question, background queue, sidebar dock, and Progress Board).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttentionNavTarget {
    pub root_session_id: String,
    pub owner_session_id: Option<String>,
    pub card_id: Option<String>,
    pub receipt_id: Option<String>,
    pub event_key: Option<String>,
    pub fallback_title: Option<String>,
}

impl AttentionNavTarget {
    #[must_use]
    pub fn from_item(item: &AttentionItem) -> Self {
        Self {
            root_session_id: item.root_session_id.clone(),
            owner_session_id: Some(item.owner_session_id.clone()),
            card_id: item.card_id.clone(),
            receipt_id: item.receipt_id.clone(),
            event_key: Some(item.event_key.clone()),
            fallback_title: (!item.title.trim().is_empty())
                .then(|| item.title.clone()),
        }
    }
}

/// Inline status banner shown when a targeted card or task is already resolved,
/// superseded, archived, or missing — preventing blind fallback to card #1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaleAttentionNotice {
    pub root_session_id: String,
    pub owner_session_id: Option<String>,
    pub title: String,
    pub detail_key: &'static str,
}
