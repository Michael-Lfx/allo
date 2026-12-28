use gpui::{App, SharedString, SystemNotification, SystemNotificationAction};

const MAX_TITLE_CHARS: usize = 120;
const MAX_BODY_CHARS: usize = 240;
const MAX_LABEL_CHARS: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyKind {
    Available,
    Ready,
}

fn system_notifications_muted() -> bool {
    std::env::var("FLOWY_SYSTEM_NOTIFICATIONS_MUTED")
        .ok()
        .as_deref()
        .is_some_and(|value| crate::parse_isolated_flag(Some(value)))
}

const fn should_suppress_os_notification(
    isolated_e2e: bool,
    system_muted: bool,
) -> Option<&'static str> {
    if isolated_e2e {
        Some("isolated_e2e")
    } else if system_muted {
        Some("system_muted")
    } else {
        None
    }
}

/// Normalizes OS toast text so control characters, stray newlines, or
/// oversized strings cannot corrupt platform toast templates (e.g. `WinRT` XML).
fn sanitize_toast_text(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn build_open_notification(
    tag: &str,
    title: &str,
    body: &str,
    open_label: &str,
) -> Option<SystemNotification> {
    let tag = tag.trim();
    if tag.is_empty() || tag.chars().any(char::is_control) {
        return None;
    }
    let title = sanitize_toast_text(title, MAX_TITLE_CHARS);
    if title.is_empty() {
        return None;
    }
    let body = sanitize_toast_text(body, MAX_BODY_CHARS);
    let label = sanitize_toast_text(open_label, MAX_LABEL_CHARS);
    let actions = if label.is_empty() {
        Vec::new()
    } else {
        vec![SystemNotificationAction {
            id: SharedString::from("open"),
            label: SharedString::from(label),
        }]
    };
    Some(SystemNotification {
        tag: SharedString::from(tag.to_owned()),
        title: SharedString::from(title),
        body: SharedString::from(body),
        actions,
    })
}

fn send_open_notification(
    cx: &App,
    tag: &str,
    title: &str,
    body: &str,
    open_label: &str,
) {
    // Isolated E2E instances and explicitly muted system environments must
    // degrade silently while keeping the in-app Notification Center intact.
    if let Some(reason) = should_suppress_os_notification(
        crate::is_isolated_e2e(),
        system_notifications_muted(),
    ) {
        tracing::debug!(
            target: "flowy.notify",
            reason,
            tag,
            "suppressed system notification"
        );
        return;
    }
    let Some(notification) =
        build_open_notification(tag, title, body, open_label)
    else {
        tracing::warn!(
            target: "flowy.notify",
            "skipped malformed system notification payload"
        );
        return;
    };
    cx.show_system_notification(notification);
}

pub fn show_update_notification(
    cx: &App,
    kind: NotifyKind,
    title: &str,
    body: &str,
    open_label: &str,
) {
    let tag = match kind {
        NotifyKind::Available => "ota-available",
        NotifyKind::Ready => "ota-ready",
    };
    send_open_notification(cx, tag, title, body, open_label);
}

/// Show a desktop toast with an "open" action when an asynchronous task or
/// scheduled automation event requires attention.
pub fn show_task_notification(
    cx: &App,
    tag: &str,
    title: &str,
    body: &str,
    open_label: &str,
) {
    send_open_notification(cx, tag, title, body, open_label);
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_BODY_CHARS, MAX_TITLE_CHARS, build_open_notification,
        sanitize_toast_text, should_suppress_os_notification,
    };

    #[test]
    fn suppression_policy_covers_isolated_e2e_and_system_mute() {
        assert_eq!(should_suppress_os_notification(false, false), None);
        assert_eq!(
            should_suppress_os_notification(true, false),
            Some("isolated_e2e")
        );
        assert_eq!(
            should_suppress_os_notification(false, true),
            Some("system_muted")
        );
        assert_eq!(
            should_suppress_os_notification(true, true),
            Some("isolated_e2e")
        );
    }

    #[test]
    fn sanitize_toast_text_strips_controls_and_clamps_length() {
        assert_eq!(
            sanitize_toast_text("  Hello\r\n\0\tWorld  ", 40),
            "Hello World"
        );
        let long = "x".repeat(MAX_TITLE_CHARS + 20);
        let clamped = sanitize_toast_text(&long, MAX_TITLE_CHARS);
        assert_eq!(clamped.chars().count(), MAX_TITLE_CHARS + 1);
        assert!(clamped.ends_with('…'));

        let long_body = "b".repeat(MAX_BODY_CHARS + 10);
        let clamped_body = sanitize_toast_text(&long_body, MAX_BODY_CHARS);
        assert_eq!(clamped_body.chars().count(), MAX_BODY_CHARS + 1);
        assert!(clamped_body.ends_with('…'));
    }

    #[test]
    fn build_open_notification_rejects_empty_or_control_tags_and_preserves_xml_chars()
     {
        assert!(build_open_notification("", "Title", "Body", "Open").is_none());
        assert!(
            build_open_notification("bad\ntag", "Title", "Body", "Open")
                .is_none()
        );
        assert!(
            build_open_notification("ok-tag", "  \t\n ", "Body", "Open")
                .is_none()
        );

        let built = build_open_notification(
            "auto-run:0123456789abcdef:0193a5b6-7c8d-7e9f-a0b1-c2d3e4f56789",
            "Reminder <due> & ready",
            "Open \"Flowy\" to inspect.",
            "Open",
        )
        .expect("valid notification");
        assert_eq!(built.title.as_ref(), "Reminder <due> & ready");
        assert_eq!(built.body.as_ref(), "Open \"Flowy\" to inspect.");
        assert_eq!(built.actions.len(), 1);
        assert_eq!(built.actions[0].id.as_ref(), "open");
        assert_eq!(built.actions[0].label.as_ref(), "Open");
    }
}
