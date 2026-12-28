//! Notification Center popover UI, multi-source unread synchronization, and
//! cross-process OS toast deduplication.

mod center;
mod popover_view;
#[cfg(test)]
mod tests;
mod toast_ledger;

pub(in crate::app) use center::{
    NotificationCenter, NotificationNavEffect, NotificationSyncContext,
};
pub(in crate::app) use popover_view::{
    NotificationsPopover, NotificationsPopoverAction,
    NotificationsPopoverActionHandler,
};
pub(in crate::app) use toast_ledger::{
    AUTO_RUN_TAG_PREFIX, automation_toast_copy, format_automation_run_tag,
    parse_automation_run_tag,
};
