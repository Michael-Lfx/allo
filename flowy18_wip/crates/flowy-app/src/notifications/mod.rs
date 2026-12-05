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
pub use inbox::{
    NotificationAction, NotificationInbox, NotificationItem, NotificationKind,
    NotificationTab, SessionUnreadSummary,
};
#[cfg(test)]
pub use store::MAX_NOTIFICATION_ITEMS;
pub use store::{NotificationStore, account_storage_key};

#[cfg(test)]
mod tests;
