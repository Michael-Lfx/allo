//! Caret completion trigger parser, fuzzy mention/slash search, and floating
//! candidate popover.

pub mod mention_search;
pub mod popover;
pub mod trigger_machine;

pub use mention_search::{
    DeliverableMentionSeed, KnowledgeMentionSeed, OpusMentionSeed,
    ThreadMentionSeed,
};
