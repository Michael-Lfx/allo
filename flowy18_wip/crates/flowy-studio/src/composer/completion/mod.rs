//! Caret completion trigger parser, fuzzy mention/slash search, and floating
//! candidate popover.

pub(super) mod mention_search;
pub(super) mod popover;
pub(super) mod trigger_machine;

pub use mention_search::{
    DeliverableMentionSeed, KnowledgeMentionSeed, ThreadMentionSeed,
};
