//! Remote market skill detail modal, metadata formatting, and shared installed/saved skill actions.

use super::catalog::{InstallPhase, SKILLS, ShelfCard};
use crate::app::FlowyApp;
use flowy_ui as theme;
use gpui::{Context, Window, div, prelude::*, px};

impl FlowyApp {
    pub(super) fn open_shelf_card(
        &mut self,
        card: ShelfCard,
        cx: &mut Context<'_, Self>,
    ) {
        self.skills.opened = Some(card);
        self.activate_dialog(crate::app::state::ActiveDialog::RemoteSkill, cx);
    }

    pub(in crate::app) fn skill_shelf_layer(
        &self,
        _window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let Some(skill) = self.skills.opened.clone() else {
            return div().into_any_element();
        };
        let has_body = !skill.summary.trim().is_empty();
        let share_action = shelf_page_url(&skill).map(|page| {
            theme::IconButton::new(
                "skill-shelf-share",
                self.t("skills.share"),
                theme::icons::arrow_up_right(),
            )
            .size(theme::ControlSize::Small)
            .render(
                &self.theme,
                cx.listener(move |_app, _event, _window, cx| {
                    cx.stop_propagation();
                    cx.open_url(&page);
                }),
            )
        });
        let (footer_leading, footer_primary) =
            self.shelf_dialog_footer(&skill, cx);
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_3()
            .when(!skill.categories.is_empty(), |col| {
                col.child(self.shelf_header_chips(&skill))
            })
            .child(self.shelf_dialog_meta(&skill))
            .when(has_body, |col| {
                col.child(theme::h_divider(&self.theme)).child(
                    div()
                        .font(theme::ui_font())
                        .text_size(self.theme.body_size())
                        .line_height(self.theme.multiline_line_height())
                        .text_color(self.theme.ink())
                        .whitespace_normal()
                        .child(skill.summary.clone()),
                )
            });

        let mut shell = with_shelf_title(
            theme::ModalShell::new("skill-shelf-dialog", skill.title.clone())
                .layer_id("skill-shelf-layer")
                .size(theme::ModalSize::Medium)
                .debug_selector("skill-shelf-dialog"),
            skill.title,
        )
        .close_button(
            self.t("ui.close"),
            cx.listener(|app, _event, _window, cx| {
                cx.stop_propagation();
                app.active_dialog = crate::app::state::ActiveDialog::None;
                cx.notify();
            }),
        )
        .scroll_a11y_label(self.t("a11y.scroll_skill_shelf_dialog"))
        .body_max_height(px(420.))
        .body(body)
        .footer_leading(footer_leading)
        .footer(footer_primary);
        if let Some(share) = share_action {
            shell = shell.header_actions(share);
        }
        shell.render(&self.theme, &self.ui, cx)
    }

    fn shelf_dialog_footer(
        &self,
        skill: &ShelfCard,
        cx: &Context<'_, Self>,
    ) -> (impl IntoElement + use<>, impl IntoElement + use<>) {
        let static_id = shelf_static_id(skill);
        let saved_key = shelf_saved_key(skill);
        let installed =
            self.installed_skill_for(&skill.owner, &skill.slug).cloned();
        let needs_update = installed.as_ref().is_some_and(|installed| {
            installed
                .latest_version
                .as_ref()
                .is_some_and(|latest| latest != &installed.id.version)
        });
        let progress = self
            .skills
            .install
            .as_ref()
            .filter(|install| install.key == saved_key)
            .map(|install| &install.phase);
        let busy = self.skills.install.as_ref().is_some_and(|install| {
            !matches!(install.phase, InstallPhase::Failed(_))
        });
        let loading = progress
            .is_some_and(|phase| !matches!(phase, InstallPhase::Failed(_)));
        let failed = progress
            .is_some_and(|phase| matches!(phase, InstallPhase::Failed(_)));
        let can_try =
            installed.as_ref().is_some_and(|item| item.user_invocable);
        let installed_non_invocable =
            installed.is_some() && !needs_update && !can_try;
        let install_label = progress.map_or_else(
            || {
                if needs_update {
                    self.t("skills.update")
                } else if can_try {
                    self.t("skills.try_out")
                } else if installed.is_some() {
                    self.t("skills.library_installed")
                } else {
                    self.t("skills.install")
                }
            },
            |phase| self.install_phase_label(phase),
        );
        let slug = skill.slug.clone();
        let version = skill.version.clone();
        let target_version = installed
            .as_ref()
            .and_then(|installed| installed.latest_version.clone())
            .unwrap_or_else(|| version.clone());
        let page = shelf_page_url(skill);
        let owner = skill.owner.clone();
        let install_key = saved_key.clone();
        let mut primary = theme::Button::new("skill-shelf-add", install_label)
            .variant(theme::ControlVariant::Primary)
            .size(theme::ControlSize::Medium)
            .loading(loading)
            .disabled((busy && !loading) || installed_non_invocable);
        if (installed.is_none() || needs_update) && !loading && !failed {
            primary = primary.icon(theme::icons::plus().size(px(14.)));
        }
        let primary_el = primary.render(
            &self.theme,
            cx.listener(move |app, _event, _window, cx| {
                cx.stop_propagation();
                if needs_update {
                    app.install_shelf_skill(
                        &owner,
                        &slug,
                        &target_version,
                        &install_key,
                        cx,
                    );
                } else if let Some(skill) =
                    app.installed_skill_for(&owner, &slug).cloned()
                {
                    app.try_installed_skill(&skill, cx);
                } else {
                    app.install_shelf_skill(
                        &owner,
                        &slug,
                        &version,
                        &install_key,
                        cx,
                    );
                }
            }),
        );
        let save_label = if self.shelf_is_saved(&saved_key) {
            self.t("skills.saved")
        } else {
            self.t("skills.save")
        };
        let save_key = saved_key;
        let mut secondary = div().flex().items_center().gap_2().child(
            theme::Button::new("skill-shelf-save", save_label)
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Medium)
                .icon(theme::icons::book().size(px(14.)))
                .render(
                    &self.theme,
                    cx.listener(move |app, _event, _window, cx| {
                        cx.stop_propagation();
                        app.toggle_saved_skill(save_key.clone(), cx);
                    }),
                ),
        );
        if static_id.is_some() || page.is_some() {
            secondary = secondary.child(
                theme::Button::new(
                    "skill-shelf-details",
                    self.t("skills.details"),
                )
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Medium)
                .icon(theme::icons::book().size(px(14.)))
                .render(
                    &self.theme,
                    cx.listener(move |app, _event, _window, cx| {
                        cx.stop_propagation();
                        if let Some(id) = static_id {
                            app.open_skill_details(id, cx);
                        } else if let Some(page) = page.clone() {
                            cx.open_url(&page);
                        }
                    }),
                ),
            );
        }
        (secondary, primary_el)
    }

    fn shelf_header_chips(&self, skill: &ShelfCard) -> impl IntoElement {
        let mut row = div().w_full().flex().gap_1().flex_wrap().items_center();
        for category in &skill.categories {
            row = row.child(
                div()
                    .px_2()
                    .py(px(2.))
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.soft())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .font(theme::ui_font())
                    .text_size(self.theme.helper_size())
                    .text_color(self.theme.ink())
                    .child(self.market_category_label(category)),
            );
        }
        row
    }

    fn shelf_dialog_meta(&self, skill: &ShelfCard) -> impl IntoElement {
        let author = if skill.official {
            self.t("skills.author_official")
        } else {
            skill.owner.clone()
        };
        let mut facts = vec![author];
        if skill.version != flowy_skills::UNVERSIONED {
            facts.push(skill.version.clone());
        }
        if let Some(date) = skill.updated_at_ms.and_then(format_unix_date) {
            facts.push(self.tf("skills.updated", &[("date", &date)]));
        }
        if let Some(label) = self.shelf_count_label(skill) {
            facts.push(label);
        }
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_size(self.theme.caption_size())
            .text_color(self.theme.muted())
            .child(
                theme::icons::user()
                    .size(px(12.))
                    .text_color(self.theme.toolbar_icon()),
            );
        for (index, fact) in facts.into_iter().enumerate() {
            if index > 0 {
                row = row.child(
                    div().text_color(self.theme.toolbar_icon()).child("·"),
                );
            }
            row = row.child(fact);
        }
        row
    }

    fn shelf_count_label(&self, skill: &ShelfCard) -> Option<String> {
        if let Some(count) = skill.downloads {
            let count = format_count(count);
            return Some(self.tf("skills.downloads", &[("count", &count)]));
        }
        let count = format_count(skill.installs?);
        Some(self.tf("skills.installs", &[("count", &count)]))
    }

    fn shelf_is_saved(&self, key: &str) -> bool {
        self.prefs.skills.iter().any(|skill| skill == key)
    }

    pub(super) fn installed_skill_for(
        &self,
        owner: &str,
        slug: &str,
    ) -> Option<&flowy_agent::InstalledSkill> {
        self.skills.installed.iter().find(|skill| {
            skill.id.owner_handle == owner && skill.id.slug == slug
        })
    }

    pub(super) fn toggle_saved_skill(
        &mut self,
        key: String,
        cx: &mut Context<'_, Self>,
    ) {
        if key.is_empty() {
            return;
        }
        if let Some(index) =
            self.prefs.skills.iter().position(|skill| skill == &key)
        {
            self.prefs.skills.remove(index);
        } else {
            self.prefs.skills.push(key);
        }
        let _ = self.prefs.save_checked(self.store.root());
        cx.notify();
    }

    pub(super) fn install_phase_label(&self, phase: &InstallPhase) -> String {
        match phase {
            InstallPhase::Downloading => self.t("skills.downloading"),
            InstallPhase::Installing => self.t("skills.installing"),
            InstallPhase::Failed(_) => self.t("skills.install_failed"),
        }
    }

    pub(super) fn try_installed_skill(
        &mut self,
        skill: &flowy_agent::InstalledSkill,
        cx: &mut Context<'_, Self>,
    ) {
        if !skill.user_invocable {
            return;
        }
        self.active_dialog = crate::app::state::ActiveDialog::None;
        let id = format!("{}/{}", skill.id.owner_handle, skill.id.slug);
        self.studio.update(cx, |panel, cx| {
            panel.new_task_with_installed_skill(&id, cx);
        });
        self.push_section(crate::app::Section::Studio, cx);
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static LAST_SHELF_MODAL_TITLE: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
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
    if !skill.official {
        return None;
    }
    SKILLS
        .iter()
        .find(|item| item.id == skill.slug)
        .map(|item| item.id)
}

fn shelf_public_url(skill: &ShelfCard) -> Option<String> {
    if skill.owner.is_empty() || skill.slug.is_empty() {
        return None;
    }
    Some(format!(
        "https://clawhub.ai/{}/skills/{}",
        flowy_skills::percent_encode(&skill.owner),
        flowy_skills::percent_encode(&skill.slug),
    ))
}

pub(super) fn shelf_page_url(skill: &ShelfCard) -> Option<String> {
    if skill.official {
        return None;
    }
    shelf_public_url(skill)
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
