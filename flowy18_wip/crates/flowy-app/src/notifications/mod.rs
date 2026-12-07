//! Result-oriented Notification Center domain model, inbox state machine,
//! and per-account atomic persistence (zero GPUI dependency).
//!
//! Boundary of responsibilities:
//! - **Progress Board** owns live running work and active blockers.
//! - **Notification Center** owns settled results (`TaskMessages`) and
//!   system/official updates (`SystemNotices`).

mod inbox;
mod store;

#[cfg(test)]
pub use inbox::NotificationState;
#[expect(
    clippy::redundant_pub_crate,
    reason = "explicitly crate-private re-export matching pub(crate) session_unread_summary"
)]
pub(crate) use inbox::SessionUnreadSummary;
pub use inbox::{
    NotificationAction, NotificationInbox, NotificationItem, NotificationKind,
    NotificationTab,
};
#[cfg(test)]
pub use store::MAX_NOTIFICATION_ITEMS;
pub use store::{NotificationStore, account_storage_key};
#[expect(
    clippy::redundant_pub_crate,
    reason = "crate-private re-export of shared storage security/hash helpers for TurnUsageStore"
)]
pub(crate) use store::{
    fnv1a_hex16, path_is_link_or_reparse, unique_quarantine_path,
};

#[cfg(test)]
mod tests;
