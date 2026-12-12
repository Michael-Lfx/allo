//! Invite modal presentation and local invite-record persistence.

use flowy_core::fs;
use std::io;
use std::path::Path;

use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{AnyElement, App, Entity, SharedString, div, prelude::*, px, rgb};
use gpui_kit::base::input::InputState;
use serde::{Deserialize, Serialize};

use super::controller::SettingsController;
use crate::i18n::I18n;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InviteTab {
    Share,
    Terms,
    History,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InviteRecord {
    pub code: String,
    pub emails: Vec<String>,
    pub persist_blocked: bool,
}

#[derive(Serialize, Deserialize)]
struct InviteFile {
    version: u32,
    #[serde(default = "default_min_reader_version")]
    min_reader_version: u32,
    code: String,
    #[serde(default)]
    emails: Vec<String>,
}

const VERSION: u32 = 1;

const fn default_min_reader_version() -> u32 {
    VERSION
}
const SOCIAL: &[(&str, &str)] = &[
    ("wa", "W"),
    ("fb", "f"),
    ("x", "X"),
    ("in", "in"),
    ("rd", "r"),
];

pub(in crate::app) fn render_invite_layer(
    settings: &Entity<SettingsController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> AnyElement {
    let ctrl = settings.read(cx);
    let panel = ctrl.invite_panel();
    let status = ctrl.invite_status();
    let inbound_code = ctrl.invite_inbound_code().map(str::to_owned);
    let emails = ctrl.invite_emails().to_vec();
    let email_field = ctrl.invite_email().clone();

    let title = match panel {
        InviteTab::Share => i18n.t("invite.title"),
        InviteTab::Terms => i18n.t("invite.terms"),
        InviteTab::History => i18n.t("invite.history"),
    };
    let status_notice = status.map(|key| {
        let text = if key == "invite.deep_link_received"
            && let Some(code) = inbound_code.as_deref()
        {
            i18n.tf(key, &[("code", code)])
        } else {
            i18n.t(key)
        };
        div()
            .font(theme::ui_font())
            .text_size(theme.helper_size())
            .line_height(theme.helper_size() * 1.5)
            .text_color(theme.muted())
            .whitespace_normal()
            .child(text)
    });
    let panel_body = match panel {
        InviteTab::Share => {
            share_body(settings, email_field, i18n, theme).into_any_element()
        }
        InviteTab::Terms => terms_body(i18n, theme).into_any_element(),
        InviteTab::History => {
            history_body(&emails, i18n, theme).into_any_element()
        }
    };
    let body = div()
        .w_full()
        .flex()
        .flex_col()
        .gap_3()
        .child(panel_body)
        .children(status_notice);

    let close_target = settings.clone();
    let mut shell = theme::ModalShell::new("invite-card", title.clone())
        .layer_id("invite-layer")
        .size(theme::ModalSize::Compact)
        .debug_selector("invite-card")
        .title(title)
        .close_button(i18n.t("ui.close"), move |_event, _window, cx| {
            cx.stop_propagation();
            close_target.update(cx, SettingsController::close_invite);
        })
        .scroll_a11y_label(i18n.t("a11y.scroll_invite_dialog"))
        .body_max_height(px(520.))
        .body(body);

    if panel == InviteTab::Share {
        shell = shell.footer_leading(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(tab_button(
                    settings,
                    i18n,
                    "invite-terms",
                    "invite.terms",
                    InviteTab::Terms,
                ))
                .child(tab_button(
                    settings,
                    i18n,
                    "invite-history",
                    "invite.history",
                    InviteTab::History,
                )),
        );
    } else {
        shell = shell.footer(tab_button(
            settings,
            i18n,
            "invite-back",
            "invite.back",
            InviteTab::Share,
        ));
    }

    shell.render(&theme, ui, cx)
}

fn share_body(
    settings: &Entity<SettingsController>,
    email_field: Entity<InputState>,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> gpui::Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap_3()
        .child(envelope(theme))
        .child(invite_copy(i18n, theme, "invite.body", true))
        .child(invite_copy(i18n, theme, "invite.footnote", true))
        .child(share_row(settings, i18n))
        .child(div().w_full().child(invite_action_button(
            settings,
            i18n,
            "copy-invite",
            "invite.copy",
            true,
        )))
        .child(social_row(settings, i18n, theme))
        .child(email_block(settings, email_field, i18n, theme))
}

fn terms_body(i18n: &I18n, theme: ResolvedTheme) -> gpui::Div {
    div().w_full().flex().flex_col().gap_3().child(invite_copy(
        i18n,
        theme,
        "invite.terms_body",
        false,
    ))
}

fn history_body(
    emails: &[String],
    i18n: &I18n,
    theme: ResolvedTheme,
) -> gpui::Div {
    let mut column = div().w_full().flex().flex_col().gap_2();
    if emails.is_empty() {
        column = column.child(invite_copy(
            i18n,
            theme,
            "invite.history_empty",
            false,
        ));
    }
    for (index, email) in emails.iter().enumerate() {
        if index > 0 {
            column = column.child(theme::h_divider());
        }
        column = column.child(
            div()
                .py_1()
                .font(theme::ui_font())
                .text_size(theme.body_size())
                .text_color(theme.ink())
                .child(email.clone()),
        );
    }
    column
}

fn share_row(
    settings: &Entity<SettingsController>,
    i18n: &I18n,
) -> impl IntoElement {
    div()
        .w_full()
        .flex()
        .gap_2()
        .child(quiet_button(
            settings,
            i18n,
            "share-web",
            "invite.share_web",
        ))
        .child(quiet_button(
            settings,
            i18n,
            "share-phone",
            "invite.share_phone",
        ))
}

fn social_row(
    settings: &Entity<SettingsController>,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement {
    let mut row = div().flex().items_center().justify_center().gap_3();
    for (id, mark) in SOCIAL {
        let element_id = SharedString::from(format!("share-{id}"));
        let target = settings.clone();
        row = row.child(
            theme::IconButton::new(
                element_id,
                i18n.t("invite.share_web"),
                div().text_size(theme.caption_size()).child(*mark),
            )
            .variant(theme::ControlVariant::Ghost)
            .size(theme::ControlSize::Medium)
            .on_click(move |_event, _window, cx| {
                cx.stop_propagation();
                target.update(cx, SettingsController::share_invite);
            }),
        );
    }
    row
}

fn email_block(
    settings: &Entity<SettingsController>,
    email_field: Entity<InputState>,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement {
    let field = theme::TextField::new(
        "invite-email",
        i18n.t("invite.email_title"),
        email_field,
    )
    .placeholder(i18n.t("invite.email_placeholder"));
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .font(theme::ui_font())
                .text_size(theme.body_size())
                .text_color(theme.muted())
                .child(i18n.t("invite.email_title")),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().min_w_0().child(field))
                .child(invite_action_button(
                    settings,
                    i18n,
                    "send-invite",
                    "invite.send",
                    false,
                )),
        )
}

fn quiet_button(
    settings: &Entity<SettingsController>,
    i18n: &I18n,
    id: &'static str,
    key: &'static str,
) -> impl IntoElement {
    let target = settings.clone();
    // The row share lives on this shell and the button fills it.
    div().flex_1().min_w_0().child(
        theme::Button::new(id, i18n.t(key))
            .secondary()
            .size(theme::ControlSize::Medium)
            .full_width()
            .on_click(move |_event, _window, cx| {
                cx.stop_propagation();
                target.update(cx, SettingsController::share_invite);
            }),
    )
}

fn invite_action_button(
    settings: &Entity<SettingsController>,
    i18n: &I18n,
    id: &'static str,
    key: &'static str,
    copy: bool,
) -> impl IntoElement {
    let target = settings.clone();
    let button = theme::Button::new(id, i18n.t(key))
        .variant(if copy {
            theme::ControlVariant::Secondary
        } else {
            theme::ControlVariant::Primary
        })
        .size(theme::ControlSize::Medium);
    let button = if copy {
        button.full_width()
    } else {
        button.min_width(px(72.))
    };
    button.on_click(move |_event, _window, cx| {
        cx.stop_propagation();
        if copy {
            target.update(cx, SettingsController::copy_invite);
        } else {
            target.update(cx, SettingsController::send_invite);
        }
    })
}

fn tab_button(
    settings: &Entity<SettingsController>,
    i18n: &I18n,
    id: &'static str,
    key: &'static str,
    panel: InviteTab,
) -> impl IntoElement {
    let target = settings.clone();
    theme::Button::new(id, i18n.t(key))
        .ghost()
        .size(theme::ControlSize::Small)
        .on_click(move |_event, _window, cx| {
            cx.stop_propagation();
            target.update(cx, |ctrl, cx| ctrl.show_invite_panel(panel, cx));
        })
}

fn invite_copy(
    i18n: &I18n,
    theme: ResolvedTheme,
    key: &str,
    centered: bool,
) -> impl IntoElement {
    div()
        .font(theme::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.multiline_line_height())
        .text_color(theme.muted())
        .when(centered, gpui::Styled::text_center)
        .whitespace_normal()
        .child(i18n.t(key))
}

fn envelope(theme: ResolvedTheme) -> impl IntoElement {
    div()
        .size(px(72.))
        .rounded(px(20.))
        .bg(rgb(0x00f6_e7c4))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w(px(40.))
                .h(px(28.))
                .rounded(px(4.))
                .bg(theme.card())
                .border_1()
                .border_color(rgb(0x00e4_c98a))
                .relative()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(12.))
                        .bg(rgb(0x00fa_f3de)),
                ),
        )
}

fn path_chain_is_unsafe(root: &Path, path: &Path) -> bool {
    crate::disk::path_is_link_or_reparse(root)
        || crate::disk::path_is_link_or_reparse(path)
}

pub(super) fn load(root: &Path) -> InviteRecord {
    let path = root.join("invite.json");
    if path_chain_is_unsafe(root, &path) {
        tracing::warn!(
            target: "flowy.settings",
            path = %path.display(),
            "refusing symlink or reparse point for invite store"
        );
        return InviteRecord {
            code: fresh_code(),
            emails: Vec::new(),
            persist_blocked: true,
        };
    }
    match fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice::<InviteFile>(&bytes) {
            Ok(file)
                if file.version >= VERSION
                    && file.min_reader_version <= VERSION
                    && !file.code.is_empty() =>
            {
                InviteRecord {
                    code: file.code,
                    emails: file.emails,
                    persist_blocked: file.version > VERSION,
                }
            }
            Ok(file) => {
                tracing::warn!(
                    target: "flowy.settings",
                    version = file.version,
                    min_reader_version = file.min_reader_version,
                    path = %path.display(),
                    "incompatible or empty invite store; failing closed without overwriting"
                );
                InviteRecord {
                    code: fresh_code(),
                    emails: Vec::new(),
                    persist_blocked: true,
                }
            }
            Err(error) => {
                tracing::warn!(
                    target: "flowy.settings",
                    %error,
                    path = %path.display(),
                    "corrupt invite store; failing closed without overwriting"
                );
                InviteRecord {
                    code: fresh_code(),
                    emails: Vec::new(),
                    persist_blocked: true,
                }
            }
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let book = InviteRecord {
                code: fresh_code(),
                emails: Vec::new(),
                persist_blocked: false,
            };
            save(root, &book.code, &book.emails);
            book
        }
        Err(error) => {
            tracing::warn!(
                target: "flowy.settings",
                %error,
                path = %path.display(),
                "could not read invite store; failing closed without overwriting"
            );
            InviteRecord {
                code: fresh_code(),
                emails: Vec::new(),
                persist_blocked: true,
            }
        }
    }
}

pub(super) fn save(root: &Path, code: &str, emails: &[String]) {
    let path = root.join("invite.json");
    if path_chain_is_unsafe(root, &path) {
        tracing::warn!(
            target: "flowy.settings",
            path = %path.display(),
            "refusing to write invite store through symlink/reparse point"
        );
        return;
    }
    let file = InviteFile {
        version: VERSION,
        min_reader_version: VERSION,
        code: code.to_string(),
        emails: emails.to_vec(),
    };
    let Ok(bytes) = serde_json::to_vec_pretty(&file) else {
        return;
    };
    let _ = crate::disk::commit(&path, &bytes);
}

fn fresh_code() -> String {
    let mut bytes = [0_u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return "local".to_string();
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

pub(super) fn remember(emails: &mut Vec<String>, email: &str) -> bool {
    let email = email.trim().to_lowercase();
    if !crate::session::valid_email(&email) {
        return false;
    }
    if !emails.iter().any(|saved| saved == &email) {
        emails.push(email);
    }
    true
}

pub(super) fn invite_link(code: &str) -> String {
    format!("{}://invite/{code}", crate::brand::url_scheme())
}

#[cfg(test)]
mod tests {
    use super::{load, save};
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn code_stays_and_email_is_saved_once() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("flowy-invite-{nanos}-{id}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let first = load(&dir);
        let second = load(&dir);
        assert_eq!(first.code, second.code);
        let mut emails = Vec::new();
        assert!(super::remember(&mut emails, "A@B.com"));
        assert!(super::remember(&mut emails, "a@b.com"));
        assert!(!super::remember(&mut emails, "nope"));
        assert_eq!(emails, vec!["a@b.com".to_string()]);
        save(&dir, &first.code, &emails);
        let stored = load(&dir);
        assert_eq!(stored.code, first.code);
        assert_eq!(stored.emails, emails);
        assert!(!stored.persist_blocked);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn load_never_overwrites_corrupt_future_or_unreadable_invite_file() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        static NEXT: AtomicU64 = AtomicU64::new(100);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join(format!("flowy-invite-fail-{nanos}-{id}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("invite.json");

        // 1. Corrupt JSON must stay untouched and set persist_blocked.
        let corrupt = b"{corrupt-invite";
        fs::write(&path, corrupt).unwrap();
        let loaded = load(&dir);
        assert!(loaded.persist_blocked);
        assert_eq!(fs::read(&path).unwrap(), corrupt);

        // 2. Incompatible future schema must stay untouched and set persist_blocked.
        let future = br#"{"version":3,"min_reader_version":2,"code":"future123","emails":[]}"#;
        fs::write(&path, future).unwrap();
        let loaded = load(&dir);
        assert!(loaded.persist_blocked);
        assert_eq!(fs::read(&path).unwrap(), future);

        // 3. Forward-compatible future schema loads code+emails read-only without overwriting.
        let compat = br#"{"version":2,"min_reader_version":1,"code":"compat99","emails":["a@b.com"],"extra":1}"#;
        fs::write(&path, compat).unwrap();
        let loaded = load(&dir);
        assert!(loaded.persist_blocked);
        assert_eq!(loaded.code, "compat99");
        assert_eq!(loaded.emails, vec!["a@b.com".to_string()]);
        assert_eq!(fs::read(&path).unwrap(), compat);

        // 4. Non-NotFound IO error (directory occupying invite.json) must not panic or clobber.
        fs::remove_file(&path).unwrap();
        fs::create_dir_all(&path).unwrap();
        let loaded = load(&dir);
        assert!(loaded.persist_blocked);
        assert!(flowy_core::fs::is_dir(&path));

        let _ = fs::remove_dir_all(dir);
    }
}
