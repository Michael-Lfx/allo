//! Stateless remote market skill detail modal and metadata formatting.

#[cfg(test)]
use std::cell::RefCell;

use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{AnyElement, App, Entity, div, prelude::*, px};

use super::controller::{
    InstallPhase, ShelfCard, SkillsController, SkillsEvent,
};
use super::detail_views::{open_builtin_details, skill_by_id};
use super::market_view::market_category_label;
use crate::i18n::I18n;
use crate::prefs::Preferences;

/// Read-only inputs for rendering the remote market skill detail modal.
pub(in crate::app) struct ShelfModalProps<'a> {
    pub(in crate::app) skills: &'a Entity<SkillsController>,
    pub(in crate::app) prefs: &'a Preferences,
    pub(in crate::app) i18n: &'a I18n,
    pub(in crate::app) ui: &'a UiContext,
    pub(in crate::app) theme: ResolvedTheme,
}

pub(in crate::app) fn render_skill_shelf_layer(
    props: &ShelfModalProps<'_>,
    cx: &App,
) -> AnyElement {
    let Some(skill) = props.skills.read(cx).opened.clone() else {
        return div().into_any_element();
    };
    let (i18n, theme) = (props.i18n, props.theme);
    let has_body = !skill.summary.trim().is_empty();
    let share_action = shelf_page_url(&skill).map(|page| {
        theme::IconButton::new(
            "skill-shelf-share",
            i18n.t("skills.share"),
            theme::icons::arrow_up_right(),
        )
        .size(theme::ControlSize::Small)
        .on_click(move |_e, _w, cx| {
            cx.stop_propagation();
            cx.open_url(&page);
        })
    });
    let (footer_leading, footer_primary) =
        shelf_dialog_footer(props, &skill, cx);
    let body = v_flex()
        .w_full()
        .gap_3()
        .when(!skill.categories.is_empty(), |col| {
            col.child(shelf_header_chips(&skill, i18n, theme))
        })
        .child(shelf_dialog_meta(&skill, i18n, theme))
        .when(has_body, |col| {
            let copy =
                div().font(theme::ui_font()).text_size(theme.body_size());
            col.child(theme::h_divider()).child(
                copy.line_height(theme.multiline_line_height())
                    .text_color(theme.ink())
                    .whitespace_normal()
                    .child(skill.summary.clone()),
            )
        });

    let close_t = props.skills.clone();
    let mut shell = with_shelf_title(
        theme::ModalShell::new("skill-shelf-dialog", skill.title.clone())
            .layer_id("skill-shelf-layer")
            .size(theme::ModalSize::Medium)
            .debug_selector("skill-shelf-dialog"),
        skill.title,
    )
    .close_button(i18n.t("ui.close"), move |_e, _w, cx| {
        cx.stop_propagation();
        close_t.update(cx, |_, cx| cx.emit(SkillsEvent::CloseDialog));
    })
    .scroll_a11y_label(i18n.t("a11y.scroll_skill_shelf_dialog"))
    .body_max_height(px(420.))
    .body(body)
    .footer_leading(footer_leading)
    .footer(footer_primary);
    if let Some(share) = share_action {
        shell = shell.header_actions(share);
    }
    shell.render(&theme, props.ui, cx)
}

fn shelf_dialog_footer(
    props: &ShelfModalProps<'_>,
    skill: &ShelfCard,
    cx: &App,
) -> (impl IntoElement + use<>, impl IntoElement + use<>) {
    let i18n = props.i18n;
    let ctrl = props.skills.read(cx);
    let static_id = shelf_static_id(skill);
    let saved_key = shelf_saved_key(skill);
    let installed =
        ctrl.installed_skill_for(&skill.owner, &skill.slug).cloned();
    let needs_update = installed.as_ref().is_some_and(|item| {
        item.latest_version
            .as_ref()
            .is_some_and(|latest| latest != &item.id.version)
    });
    let progress = ctrl.install_phase_for(&saved_key);
    let busy = ctrl.is_install_busy();
    let loading =
        progress.is_some_and(|p| !matches!(p, InstallPhase::Failed(_)));
    let failed = progress.is_some_and(|p| matches!(p, InstallPhase::Failed(_)));
    let can_try = installed.as_ref().is_some_and(|item| item.user_invocable);
    let non_invocable = installed.is_some() && !needs_update && !can_try;
    let install_label = progress.map_or_else(
        || {
            let key = if needs_update {
                "skills.update"
            } else if can_try {
                "skills.try_out"
            } else if installed.is_some() {
                "skills.library_installed"
            } else {
                "skills.install"
            };
            i18n.t(key)
        },
        |phase| install_phase_label(i18n, phase),
    );
    let (owner, slug, version) = (
        skill.owner.clone(),
        skill.slug.clone(),
        skill.version.clone(),
    );
    let target_ver = installed
        .as_ref()
        .and_then(|item| item.latest_version.clone())
        .unwrap_or_else(|| version.clone());
    let (page, install_key) = (shelf_page_url(skill), saved_key.clone());
    let mut primary = theme::Button::new("skill-shelf-add", install_label)
        .primary()
        .size(theme::ControlSize::Medium)
        .loading(loading)
        .disabled((busy && !loading) || non_invocable);
    if (installed.is_none() || needs_update) && !loading && !failed {
        primary = primary.icon(theme::icons::plus().size(px(14.)));
    }
    let primary_t = props.skills.clone();
    let primary_el = primary.on_click(move |_e, _w, cx| {
        cx.stop_propagation();
        primary_t.update(cx, |ctrl, cx| {
            if needs_update {
                ctrl.install_shelf_skill(
                    &owner,
                    &slug,
                    &target_ver,
                    &install_key,
                    cx,
                );
            } else if let Some(item) =
                ctrl.installed_skill_for(&owner, &slug).cloned()
            {
                let _ = SkillsController::try_installed_skill(&item, cx);
            } else {
                ctrl.install_shelf_skill(
                    &owner,
                    &slug,
                    &version,
                    &install_key,
                    cx,
                );
            }
        });
    });

    let is_saved = props.prefs.skills.contains(&saved_key);
    let save_label = i18n.t(if is_saved {
        "skills.saved"
    } else {
        "skills.save"
    });
    let save_t = props.skills.clone();
    let save_btn = theme::Button::new("skill-shelf-save", save_label)
        .secondary()
        .size(theme::ControlSize::Medium)
        .icon(theme::icons::book().size(px(14.)))
        .on_click(move |_e, _w, cx| {
            cx.stop_propagation();
            if !saved_key.is_empty() {
                let ev = SkillsEvent::ToggleSaved(saved_key.clone());
                save_t.update(cx, |_, cx| cx.emit(ev));
            }
        });
    let mut secondary = h_flex().gap_2().child(save_btn);
    if static_id.is_some() || page.is_some() {
        let details_t = props.skills.clone();
        secondary = secondary.child(
            theme::Button::new("skill-shelf-details", i18n.t("skills.details"))
                .secondary()
                .size(theme::ControlSize::Medium)
                .icon(theme::icons::book().size(px(14.)))
                .on_click(move |_e, _w, cx| {
                    cx.stop_propagation();
                    if let Some(id) = static_id {
                        open_builtin_details(&details_t, id, cx);
                    } else if let Some(page) = page.clone() {
                        cx.open_url(&page);
                    }
                }),
        );
    }
    (secondary, primary_el)
}

fn shelf_header_chips(
    skill: &ShelfCard,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement + use<> {
    let mut row = h_flex().w_full().gap_1().flex_wrap();
    for category in &skill.categories {
        let chip = div().px_2().py(px(2.)).rounded(theme.radius_control());
        let chip = chip
            .bg(theme.soft())
            .border_1()
            .border_color(theme.hairline());
        row = row.child(
            chip.font(theme::ui_font())
                .text_size(theme.helper_size())
                .text_color(theme.ink())
                .child(market_category_label(i18n, category)),
        );
    }
    row
}

fn shelf_dialog_meta(
    skill: &ShelfCard,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement + use<> {
    let author = if skill.official {
        i18n.t("skills.author_official")
    } else {
        skill.owner.clone()
    };
    let mut facts = vec![author];
    if skill.version != flowy_skills::UNVERSIONED {
        facts.push(skill.version.clone());
    }
    if let Some(date) = skill.updated_at_ms.and_then(format_unix_date) {
        facts.push(i18n.tf("skills.updated", &[("date", &date)]));
    }
    if let Some(label) = shelf_count_label(skill, i18n) {
        facts.push(label);
    }
    let user_icon = theme::icons::user()
        .size(px(12.))
        .text_color(theme.toolbar_icon());
    let mut row = h_flex()
        .flex_wrap()
        .gap_2()
        .text_size(theme.caption_size())
        .text_color(theme.muted())
        .child(user_icon);
    for (index, fact) in facts.into_iter().enumerate() {
        if index > 0 {
            row = row.child(div().text_color(theme.toolbar_icon()).child("·"));
        }
        row = row.child(fact);
    }
    row
}

fn shelf_count_label(skill: &ShelfCard, i18n: &I18n) -> Option<String> {
    if let Some(count) = skill.downloads {
        let count = format_count(count);
        return Some(i18n.tf("skills.downloads", &[("count", &count)]));
    }
    let count = format_count(skill.installs?);
    Some(i18n.tf("skills.installs", &[("count", &count)]))
}

pub(super) fn install_phase_label(i18n: &I18n, phase: &InstallPhase) -> String {
    match phase {
        InstallPhase::Downloading => i18n.t("skills.downloading"),
        InstallPhase::Installing => i18n.t("skills.installing"),
        InstallPhase::Failed(_) => i18n.t("skills.install_failed"),
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static LAST_SHELF_MODAL_TITLE: RefCell<Option<String>> =
        const { RefCell::new(None) };
}

fn with_shelf_title(
    shell: theme::ModalShell,
    title: String,
) -> theme::ModalShell {
    #[cfg(test)]
    LAST_SHELF_MODAL_TITLE
        .with(|slot| *slot.borrow_mut() = Some(title.clone()));
    shell.title(title)
}

fn shelf_saved_key(skill: &ShelfCard) -> String {
    format!("{}/{}", skill.owner, skill.slug)
}

fn shelf_static_id(skill: &ShelfCard) -> Option<&'static str> {
    skill
        .official
        .then(|| skill_by_id(&skill.slug).map(|item| item.id))
        .flatten()
}

pub(super) fn shelf_page_url(skill: &ShelfCard) -> Option<String> {
    if skill.official || skill.owner.is_empty() || skill.slug.is_empty() {
        return None;
    }
    Some(format!(
        "https://clawhub.ai/{}/skills/{}",
        flowy_skills::percent_encode(&skill.owner),
        flowy_skills::percent_encode(&skill.slug),
    ))
}

pub(super) fn format_unix_date(ms: i64) -> Option<String> {
    if ms < 0 {
        return None;
    }
    chrono::DateTime::from_timestamp(ms.div_euclid(1000), 0)
        .map(|time| time.format("%Y-%m-%d").to_string())
}

pub(super) fn format_count(count: u64) -> String {
    const THOUSAND: u64 = 1_000;
    const MILLION: u64 = 1_000_000;
    const BILLION: u64 = 1_000_000_000;
    if count >= BILLION {
        format_scaled(count, BILLION, 'b')
    } else if count >= MILLION {
        format_scaled(count, MILLION, 'm')
    } else if count >= THOUSAND {
        format_scaled(count, THOUSAND, 'k')
    } else {
        count.to_string()
    }
}

fn format_scaled(count: u64, unit: u64, suffix: char) -> String {
    let whole = count / unit;
    let tenth = (count % unit) / (unit / 10);
    if tenth == 0 {
        format!("{whole}{suffix}")
    } else {
        format!("{whole}.{tenth}{suffix}")
    }
}
