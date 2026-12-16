//! One wake for an idle router turn.
//!
//! A busy router, or one waiting on the user, keeps the event in the outbox.
//! The in-memory inbox keeps the newest 32.

use serde::{Deserialize, Serialize};

pub const INBOX_LIMIT: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductionWake {
    pub event_id: String,
    pub plan_id: String,
    pub ready: u32,
    pub attention: u32,
}

#[must_use]
pub fn next_wake(
    busy: bool,
    waiting_for_user: bool,
    pending: &[ProductionWake],
) -> Option<ProductionWake> {
    if busy || waiting_for_user {
        None
    } else {
        pending.first().cloned()
    }
}

pub fn trim_inbox(pending: &mut Vec<ProductionWake>) {
    let overflow = pending.len().saturating_sub(INBOX_LIMIT);
    if overflow > 0 {
        pending.drain(0..overflow);
    }
}
