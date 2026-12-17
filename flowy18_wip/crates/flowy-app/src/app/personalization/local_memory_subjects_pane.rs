//! Stateless Matters & Contacts responsive split/step-in pane for Memory Management.

use flowy_memory::{MemorySubject, SubjectKind};
use flowy_ui as ui;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{App, Div, Entity, FontWeight, SharedString, div, prelude::*, px};

use super::local_memory_controller::LocalMemoryController;
use super::local_memory_state::{
    MemoryLoadState, MemoryPicker, disambiguated_matter_name_by_id,
    subject_disambiguation_suffix, subject_subtitle,
};
use super::local_memory_view::render_item_card;
use crate::i18n::I18n;

const SUBJECT_RAIL_WIDTH: f32 = 236.0;

pub(super) fn render_subject_split_view(
    controller: &Entity<LocalMemoryController>,
    kind: SubjectKind,
    i18n: &I18n,
    ui_ctx: &UiContext,
    theme: ResolvedTheme,
    cx: &App,
) -> gpui::Stateful<Div> {
    let ctrl = controller.read(cx);
    let is_narrow = ctrl.is_narrow;
    let narrow_pane_open = ctrl.narrow_pane_open;
    let has_selection = match kind {
        SubjectKind::Matter => ctrl.selected_matter().is_some(),
        SubjectKind::Contact => ctrl.selected_contact().is_some(),
        SubjectKind::SelfSubject => false,
    };

    if is_narrow {
        if narrow_pane_open && has_selection {
            return div()
                .id("memory-narrow-content-pane")
                .debug_selector(|| "memory-narrow-content-pane".to_owned())
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(render_subject_content_pane(
                    controller, kind, true, i18n, ui_ctx, theme, cx,
                ));
        }
        return div()
            .id("memory-narrow-subject-list")
            .debug_selector(|| "memory-narrow-subject-list".to_owned())
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(render_subject_list_rail(
                controller, kind, true, i18n, theme, cx,
            ));
    }

    div()
        .id("memory-wide-split-pane")
        .debug_selector(|| "memory-wide-split-pane".to_owned())
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .flex_row()
        .gap(px(16.))
        .child(render_subject_list_rail(
            controller, kind, false, i18n, theme, cx,
        ))
        .child(ui::v_divider())
        .child(render_subject_content_pane(
            controller, kind, false, i18n, ui_ctx, theme, cx,
        ))
}

fn render_subject_list_rail(
    controller: &Entity<LocalMemoryController>,
    kind: SubjectKind,
    full_width: bool,
    i18n: &I18n,
    theme: ResolvedTheme,
    cx: &App,
) -> Div {
    let ctrl = controller.read(cx);
    let (heading_key, new_key, new_id, active, archived, selected_id) =
        match kind {
            SubjectKind::Matter => (
                "memory.matters_list",
                "memory.new_matter",
                "memory-new-matter",
                ctrl.active_matters(),
                ctrl.archived_matters(),
                ctrl.selected_matter_id.as_deref(),
            ),
            SubjectKind::Contact => (
                "memory.contacts_list",
                "memory.new_contact",
                "memory-new-contact",
                ctrl.active_contacts(),
                ctrl.archived_contacts(),
                ctrl.selected_contact_id.as_deref(),
            ),
            SubjectKind::SelfSubject => return div(),
        };
    let show_archived = ctrl.show_archived;
    let create_target = controller.clone();
    let header = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(
            ui::Title::new(ui::TitleLevel::Section, i18n.t(heading_key))
                .theme(theme),
        )
        .child(
            ui::Button::new(new_id, i18n.t(new_key))
                .secondary()
                .size(ui::ControlSize::Small)
                .icon(ui::icons::plus().size(px(12.)))
                .on_click(move |_, _, cx| {
                    create_target.update(cx, |c, cx| {
                        c.open_create_subject_editor(kind, cx);
                    });
                }),
        );

    let mut list_col = div().w_full().flex().flex_col().gap(px(4.));
    if active.is_empty() && (!show_archived || archived.is_empty()) {
        let (empty_title, empty_body) = match kind {
            SubjectKind::Matter => {
                ("memory.empty_matters_title", "memory.empty_matters_body")
            }
            SubjectKind::Contact => {
                ("memory.empty_contacts_title", "memory.empty_contacts_body")
            }
            SubjectKind::SelfSubject => {
                ("memory.empty_initial_title", "memory.empty_initial_body")
            }
        };
        list_col = list_col.child(
            div()
                .p(px(12.))
                .rounded(theme.radius_card())
                .border_1()
                .border_color(theme.hairline())
                .bg(theme.card())
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .font(ui::ui_font())
                        .text_size(theme.body_size())
                        .line_height(theme.control_line_height())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.ink())
                        .child(i18n.t(empty_title)),
                )
                .child(
                    div()
                        .font(ui::ui_font())
                        .text_size(theme.helper_size())
                        .line_height(theme.helper_size() * 1.5)
                        .text_color(theme.muted())
                        .whitespace_normal()
                        .child(i18n.t(empty_body)),
                ),
        );
    } else {
        let mut visible = active.clone();
        if show_archived {
            visible.extend_from_slice(&archived);
        }
        for subject in active {
            let suffix = subject_disambiguation_suffix(subject, &visible);
            list_col = list_col.child(render_subject_row(
                controller,
                subject,
                selected_id == Some(subject.id.as_str()),
                suffix.as_deref(),
                i18n,
                theme,
            ));
        }
        if show_archived && !archived.is_empty() {
            list_col = list_col.child(
                div()
                    .pt(px(8.))
                    .pb(px(2.))
                    .font(ui::ui_font())
                    .text_size(theme.helper_size())
                    .line_height(theme.helper_size() * 1.4)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted())
                    .child(i18n.t("memory.archived_section")),
            );
            for subject in archived {
                let suffix = subject_disambiguation_suffix(subject, &visible);
                list_col = list_col.child(render_subject_row(
                    controller,
                    subject,
                    selected_id == Some(subject.id.as_str()),
                    suffix.as_deref(),
                    i18n,
                    theme,
                ));
            }
        }
    }

    let archived_target = controller.clone();
    let archived_label = i18n.t("memory.view_archived");
    let archived_footer = div()
        .w_full()
        .pt(px(8.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .font(ui::ui_font())
                .text_size(theme.helper_size())
                .line_height(theme.helper_size() * 1.4)
                .text_color(theme.muted())
                .child(archived_label.clone()),
        )
        .child(
            ui::Switch::new(
                "memory-toggle-archived",
                archived_label,
                show_archived,
            )
            .theme(theme)
            .on_change(move |checked, _, cx| {
                let value = *checked;
                archived_target
                    .update(cx, |c, cx| c.set_show_archived(value, cx));
            }),
        );

    let mut rail = div().h_full().min_h_0().flex().flex_col().gap(px(10.));
    rail = if full_width {
        rail.w_full().flex_1()
    } else {
        rail.w(px(SUBJECT_RAIL_WIDTH)).flex_none()
    };
    rail.child(header)
        .child(
            ui::scroll_area("memory-subjects-scroll", &theme)
                .a11y_label(i18n.t("a11y.scroll_memory_subjects"))
                .flex_1()
                .min_h_0()
                .child(list_col),
        )
        .child(ui::h_divider())
        .child(archived_footer)
}

fn render_subject_row(
    controller: &Entity<LocalMemoryController>,
    subject: &MemorySubject,
    selected: bool,
    disambiguation_suffix: Option<&str>,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> ui::InteractiveDiv {
    let id = SharedString::from(format!("memory-subject-row-{}", subject.id));
    let subject_id = subject.id.clone();
    let kind = subject.kind;
    let target = controller.clone();
    let subtitle = subject_subtitle(subject, disambiguation_suffix);
    let a11y_label = match subtitle.as_deref() {
        Some(sub) => format!("{} · {sub}", subject.name),
        None => subject.name.clone(),
    };
    let hover_bg = theme.dock_hover();

    ui::interactive(id, a11y_label, &theme)
        .w_full()
        .px(px(10.))
        .py(px(8.))
        .rounded(theme.radius_control())
        .bg(if selected {
            theme.dock_selected()
        } else {
            theme.canvas().opacity(0.)
        })
        .when(!selected, move |el| el.hover(move |s| s.bg(hover_bg)))
        .flex()
        .flex_col()
        .gap(px(2.))
        .on_click(move |_, _, cx| {
            let sid = subject_id.clone();
            target.update(cx, |c, cx| match kind {
                SubjectKind::Matter => c.select_matter(sid, cx),
                SubjectKind::Contact => c.select_contact(sid, cx),
                SubjectKind::SelfSubject => {}
            });
        })
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font(ui::ui_font())
                        .text_size(theme.body_size())
                        .line_height(theme.control_line_height())
                        .font_weight(if selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(theme.ink())
                        .whitespace_nowrap()
                        .truncate()
                        .child(subject.name.clone()),
                )
                .when(subject.archived, |row| {
                    row.child(
                        ui::StatusPill::new(i18n.t("memory.archived_badge"))
                            .warning()
                            .compact()
                            .theme(theme),
                    )
                }),
        )
        .when_some(subtitle, |row, sub| {
            row.child(
                div()
                    .w_full()
                    .font(ui::ui_font())
                    .text_size(theme.helper_size())
                    .line_height(theme.helper_size() * 1.4)
                    .text_color(theme.muted())
                    .whitespace_nowrap()
                    .truncate()
                    .child(sub),
            )
        })
}

fn render_subject_content_pane(
    controller: &Entity<LocalMemoryController>,
    kind: SubjectKind,
    show_narrow_back: bool,
    i18n: &I18n,
    ui_ctx: &UiContext,
    theme: ResolvedTheme,
    cx: &App,
) -> Div {
    let ctrl = controller.read(cx);
    let subject = match kind {
        SubjectKind::Matter => ctrl.selected_matter().cloned(),
        SubjectKind::Contact => ctrl.selected_contact().cloned(),
        SubjectKind::SelfSubject => None,
    };

    let Some(subject) = subject else {
        let prompt_key = match kind {
            SubjectKind::Matter => "memory.select_matter_prompt",
            SubjectKind::Contact => "memory.select_contact_prompt",
            SubjectKind::SelfSubject => "memory.empty_initial_body",
        };
        return div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.))
            .child(
                div()
                    .font(ui::ui_font())
                    .text_size(theme.body_size())
                    .line_height(theme.control_line_height())
                    .text_color(theme.muted())
                    .child(i18n.t(prompt_key)),
            );
    };

    let mut pane = div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .h_full()
        .flex()
        .flex_col()
        .gap(px(12.));

    if show_narrow_back {
        let back_target = controller.clone();
        let back_key = match kind {
            SubjectKind::Matter => "memory.back_to_matters",
            SubjectKind::Contact => "memory.back_to_contacts",
            SubjectKind::SelfSubject => "memory.back",
        };
        pane = pane.child(
            div().flex().child(
                ui::Button::new("memory-narrow-back", i18n.t(back_key))
                    .ghost()
                    .size(ui::ControlSize::Small)
                    .icon(ui::icons::arrow_left().size(px(14.)))
                    .on_click(move |_, _, cx| {
                        back_target.update(
                            cx,
                            LocalMemoryController::leave_narrow_pane,
                        );
                    }),
            ),
        );
    }

    pane = pane.child(render_subject_header(
        controller, &subject, i18n, ui_ctx, theme, cx,
    ));

    if subject.archived {
        pane = pane.child(
            ui::Notice::new(
                "memory-archived-subject-notice",
                i18n.t("memory.archived_readonly_hint"),
            )
            .bordered()
            .aria_label(i18n.t("memory.archived_readonly_hint")),
        );
    }

    let body = match ctrl.load_state {
        MemoryLoadState::Idle | MemoryLoadState::Loading => div()
            .py(px(24.))
            .flex()
            .justify_center()
            .child(ui::loading_status(
                "memory-scope-loading",
                i18n.t("memory.loading"),
                &theme,
            )),
        MemoryLoadState::Ready => {
            if ctrl.items.is_empty() {
                div().w_full().child(render_empty_items_state(
                    controller,
                    !ctrl.search_text.trim().is_empty(),
                    subject.archived,
                    i18n,
                    theme,
                ))
            } else {
                let mut list = div().w_full().flex().flex_col().gap(px(8.));
                for item in &ctrl.items {
                    list = list
                        .child(render_item_card(item, controller, i18n, theme));
                }
                if ctrl.has_more {
                    list = list.child(render_load_more_button(
                        controller,
                        ctrl.loading_more,
                        i18n,
                    ));
                }
                list
            }
        }
        MemoryLoadState::Error(_) => div(),
    };

    pane.child(
        ui::scroll_area("memory-items-scroll", &theme)
            .a11y_label(i18n.t("a11y.scroll_memory_main"))
            .flex_1()
            .min_h_0()
            .viewport_style(|s| s.pb(px(16.)).flex().flex_col())
            .child(body),
    )
}

fn render_subject_header(
    controller: &Entity<LocalMemoryController>,
    subject: &MemorySubject,
    i18n: &I18n,
    ui_ctx: &UiContext,
    theme: ResolvedTheme,
    cx: &App,
) -> Div {
    let ctrl = controller.read(cx);
    let scope_badge = match subject.kind {
        SubjectKind::Matter => i18n.t("memory.scope_matter_only"),
        SubjectKind::Contact => match ctrl.contact_scope_matter_id.as_deref() {
            None => i18n.t("memory.scope_global"),
            Some(mid) => {
                let name = disambiguated_matter_name_by_id(&ctrl.matters, mid)
                    .unwrap_or_else(|| mid.to_owned());
                i18n.tf("memory.scope_matter_named", &[("name", name.as_str())])
            }
        },
        SubjectKind::SelfSubject => i18n.t("memory.scope_self_global"),
    };

    let mut actions = div().flex_none().flex().items_center().gap(px(6.));
    let busy = ctrl.subject_mutation_busy;
    if subject.archived {
        let restore_target = controller.clone();
        let sid = subject.id.clone();
        let rev = subject.row_rev;
        actions = actions.child(
            ui::Button::new("memory-restore-subject", i18n.t("memory.restore"))
                .secondary()
                .size(ui::ControlSize::Small)
                .loading(busy)
                .on_click(move |_, _, cx| {
                    let id = sid.clone();
                    restore_target.update(cx, |c, cx| {
                        c.archive_or_restore_subject(id, rev, false, cx);
                    });
                }),
        );
    } else {
        let edit_target = controller.clone();
        let edit_subject = subject.clone();
        let edit_key = if subject.kind == SubjectKind::Contact {
            "memory.edit_contact"
        } else {
            "memory.rename"
        };
        let archive_target = controller.clone();
        let archive_id = subject.id.clone();
        let archive_rev = subject.row_rev;
        actions = actions
            .child(
                ui::Button::new("memory-edit-subject", i18n.t(edit_key))
                    .secondary()
                    .size(ui::ControlSize::Small)
                    .disabled(busy)
                    .on_click(move |_, _, cx| {
                        let subj = edit_subject.clone();
                        edit_target.update(cx, |c, cx| {
                            c.open_edit_subject_editor(subj, cx);
                        });
                    }),
            )
            .child(
                ui::Button::new(
                    "memory-archive-subject",
                    i18n.t("memory.archive"),
                )
                .secondary()
                .size(ui::ControlSize::Small)
                .icon(ui::icons::archive().size(px(12.)))
                .loading(busy)
                .on_click(move |_, _, cx| {
                    let id = archive_id.clone();
                    archive_target.update(cx, |c, cx| {
                        c.archive_or_restore_subject(id, archive_rev, true, cx);
                    });
                }),
            );
    }

    let mut title_block =
        div().flex_1().min_w_0().flex().flex_col().gap(px(4.));
    title_block = title_block.child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                ui::Title::new(ui::TitleLevel::Section, subject.name.clone())
                    .theme(theme),
            )
            .child(
                ui::StatusPill::new(scope_badge.clone())
                    .compact()
                    .theme(theme),
            )
            .when(subject.archived, |row| {
                row.child(
                    ui::StatusPill::new(i18n.t("memory.archived_badge"))
                        .warning()
                        .compact()
                        .theme(theme),
                )
            }),
    );
    let mut visible_pool = match subject.kind {
        SubjectKind::Matter => ctrl.active_matters(),
        SubjectKind::Contact => ctrl.active_contacts(),
        SubjectKind::SelfSubject => Vec::new(),
    };
    if ctrl.show_archived {
        match subject.kind {
            SubjectKind::Matter => {
                visible_pool.extend(ctrl.archived_matters());
            }
            SubjectKind::Contact => {
                visible_pool.extend(ctrl.archived_contacts());
            }
            SubjectKind::SelfSubject => {}
        }
    }
    let header_suffix = subject_disambiguation_suffix(subject, &visible_pool);
    if let Some(sub) = subject_subtitle(subject, header_suffix.as_deref()) {
        title_block = title_block.child(
            div()
                .font(ui::ui_font())
                .text_size(theme.helper_size())
                .line_height(theme.helper_size() * 1.4)
                .text_color(theme.muted())
                .child(sub),
        );
    }

    let mut header = div().w_full().flex().flex_col().gap(px(8.)).child(
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap(px(8.))
            .child(title_block)
            .child(actions),
    );

    if subject.kind == SubjectKind::Contact {
        let picker_target = controller.clone();
        let expanded = ctrl.picker == MemoryPicker::ContactScope;
        let select = ui::SelectField::new(
            "memory-contact-scope-select",
            i18n.t("memory.contact_scope_label"),
            scope_badge,
        )
        .size(ui::ControlSize::Small)
        .width(px(220.))
        .expanded(expanded)
        .anchor("memory-contact-scope-select", ui_ctx)
        .theme(theme)
        .on_click(move |_, _, cx| {
            picker_target.update(cx, |c, cx| {
                c.toggle_picker(MemoryPicker::ContactScope, cx);
            });
        });
        header = header.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .font(ui::ui_font())
                        .text_size(theme.helper_size())
                        .line_height(theme.helper_size() * 1.4)
                        .text_color(theme.muted())
                        .child(i18n.t("memory.contact_scope_label")),
                )
                .child(select),
        );
    }

    header.child(ui::h_divider())
}

pub(super) fn render_empty_items_state(
    controller: &Entity<LocalMemoryController>,
    has_search: bool,
    subject_archived: bool,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> gpui::Stateful<Div> {
    let empty_id = if has_search {
        "memory-empty-no-match"
    } else {
        "memory-empty-initial"
    };
    let mut box_el = div()
        .id(empty_id)
        .w_full()
        .py(px(24.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.));

    if has_search {
        let clear_target = controller.clone();
        let no_match_title = i18n.t("memory.empty_no_match_title");
        box_el = box_el
            .aria_label(no_match_title.clone())
            .child(
                ui::EmptyState::new(
                    no_match_title,
                    i18n.t("memory.empty_no_match_body"),
                )
                .icon(ui::icons::search().size(px(24.)))
                .theme(theme),
            )
            .child(
                ui::Button::new(
                    "memory-clear-filter",
                    i18n.t("memory.clear_filter"),
                )
                .secondary()
                .on_click(move |_, _, cx| {
                    clear_target
                        .update(cx, LocalMemoryController::clear_filters);
                }),
            );
    } else if subject_archived {
        let archived_title = i18n.t("memory.archived_badge");
        box_el = box_el.aria_label(archived_title.clone()).child(
            ui::EmptyState::new(
                archived_title,
                i18n.t("memory.empty_archived_body"),
            )
            .icon(ui::icons::archive().size(px(24.)))
            .theme(theme),
        );
    } else {
        let add_target = controller.clone();
        let initial_title = i18n.t("memory.empty_initial_title");
        box_el = box_el
            .aria_label(initial_title.clone())
            .child(
                ui::EmptyState::new(
                    initial_title,
                    i18n.t("memory.empty_initial_body"),
                )
                .icon(ui::icons::book().size(px(24.)))
                .theme(theme),
            )
            .child(
                ui::Button::new(
                    "memory-empty-add",
                    i18n.t("memory.add_first_item"),
                )
                .secondary()
                .icon(ui::icons::plus().size(px(14.)))
                .on_click(move |_, _, cx| {
                    add_target.update(
                        cx,
                        LocalMemoryController::open_add_item_editor,
                    );
                }),
            );
    }
    #[cfg(test)]
    let box_el = box_el.debug_selector(move || empty_id.to_owned());
    box_el
}

pub(super) fn render_load_more_button(
    controller: &Entity<LocalMemoryController>,
    loading: bool,
    i18n: &I18n,
) -> Div {
    let target = controller.clone();
    div().w_full().pt(px(4.)).flex().justify_center().child(
        ui::Button::new("memory-load-more", i18n.t("memory.load_more"))
            .secondary()
            .size(ui::ControlSize::Small)
            .loading(loading)
            .on_click(move |_, _, cx| {
                target.update(cx, LocalMemoryController::load_more_items);
            }),
    )
}
