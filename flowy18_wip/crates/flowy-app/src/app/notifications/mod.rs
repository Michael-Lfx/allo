//! Notification Center popover UI and multi-source unread synchronization.

mod center;
mod popover_view;
#[cfg(test)]
mod tests;

pub(in crate::app) use center::{
    NotificationCenter, NotificationNavEffect, NotificationSyncContext,
};
pub(in crate::app) use popover_view::{
    NotificationsPopover, NotificationsPopoverAction,
    NotificationsPopoverActionHandler,
};
