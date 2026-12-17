//! Unified Home/Chat composer entity, completion popover, inline tokens,
//! persistent drafts, attachments, and asynchronous media thumbnails.

mod add_menu;
mod attachment_tray;
mod banners;
mod completion;
pub mod context_chips;
mod editor_events;
mod input;
pub mod media;
mod memory_preview;
#[cfg(test)]
mod memory_preview_tests;
mod persistence;
pub mod quote;
mod state;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
mod toolbar;
mod view;

pub use add_menu::{
    AddMenuAction, AddMenuActionHandler, AddMenuPage, AddMenuPopover,
};
pub use banners::{
    ActiveRevisionTarget, DraftRecoveryBannerSpec, QueuedFollowupBannerItem,
};
pub use completion::{
    DeliverableMentionSeed, KnowledgeMentionSeed, OpusMentionSeed,
    ThreadMentionSeed,
};
pub use memory_preview::{
    MemoryPreviewAddOutcome, MemoryPreviewDraft, MemoryPreviewEntry,
    MemoryPreviewRevalidationReport, MemoryPreviewState, MemoryPreviewToken,
};
pub use persistence::draft_staging::stage_composer_image_bytes;
pub use persistence::submission_compiler::{
    find_missing_knowledge_references, normalize_post_token_body,
};
pub use state::{
    ComposerEvent, ComposerSurfaceMode, ComposerViewState, ContextRingSnapshot,
    SubmitCommitDisposition,
};
pub use view::{ComposerView, SubmitComposer};

#[cfg(any(test, feature = "test-support"))]
pub use attachment_tray::{AttachmentTrayItem, AttachmentTrayState};
#[cfg(any(test, feature = "test-support"))]
pub use input::inline_tokens::{ComposerTokenCatalog, ComposerTokenMetadata};
#[cfg(any(test, feature = "test-support"))]
pub use persistence::draft_store::{
    ComposerDraftSnapshot, ComposerDraftStore, DraftAttachmentRecord,
    HOME_DRAFT_KEY,
};
#[cfg(any(test, feature = "test-support"))]
pub use state::ComposerHost;
