//! Anchored dropdown picker menus (`ContactScope`, `EditorSubject`, `EditorScope`)
//! for Memory Management and the Add Memory Item modal.

use flowy_memory::MemorySubject;
use flowy_ui as ui;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, Entity, FontWeight, SharedString, div, prelude::*, px,
};

use super::local_memory_controller::LocalMemoryController;
use super::local_memory_state::{
    MemoryEditorTargetKind, MemoryPicker, subject_disambiguation_suffix,
};
use crate::i18n::I18n;

/// Renders the active anchored picker menu (`ContactScope`, `EditorSubject`, or `EditorScope`).
pub(in crate::app) fn render_memory_picker_menu(
    picker: MemoryPicker,
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui_ctx: &UiContext,
    cx: &App,
) -> Option<(&'static str, &'static str, AnyElement)> {
    let scope = picker.scope()?;
    let anchor = picker.anchor_id()?;
    let ctrl = controller.read(cx);
    let mut list = ui::scroll_area("memory-picker-scroll", &theme)
        .a11y_label(i18n.t("a11y.scroll_memory_picker"))
        .w_full()
        .max_h_viewport(px(280.))
        .scrollbar_inset(px(6.))
        .viewport_style(|s| s.p_1().v_flex().gap(px(2.)));

    match picker {
        MemoryPicker::None => return None,
        MemoryPicker::ContactScope => {
            let current = ctrl.contact_scope_matter_id.as_deref();
            let t_global = controller.clone();
            list = list.child(picker_menu_row(
                "memory-scope-opt-global",
                i18n.t("memory.scope_global"),
                current.is_none(),
                theme,
                move |_, _, cx| {
                    t_global.update(cx, |c, cx| {
                        c.set_contact_scope_matter(None, cx);
                    });
                },
            ));
            let matters = ctrl.active_matters();
            for matter in &matters {
                let mid = matter.id.clone();
                let t = controller.clone();
                let name = format_subject_option_label(matter, &matters);
                let label = i18n.tf(
                    "memory.scope_matter_named",
                    &[("name", name.as_str())],
                );
                list = list.child(picker_menu_row(
                    SharedString::from(format!(
                        "memory-scope-opt-{}",
                        matter.id
                    )),
                    label,
                    current == Some(matter.id.as_str()),
                    theme,
                    move |_, _, cx| {
                        let id = mid.clone();
                        t.update(cx, |c, cx| {
                            c.set_contact_scope_matter(Some(id), cx);
                        });
                    },
                ));
            }
        }
        MemoryPicker::EditorSubject => {
            let editor = ctrl.editor.as_ref()?;
            if editor.target_kind == MemoryEditorTargetKind::Matter
                && editor.chat_source.is_some()
            {
                return None;
            }
            let current = editor.subject_id.as_deref();
            let subjects = match editor.target_kind {
                MemoryEditorTargetKind::Matter => ctrl.active_matters(),
                MemoryEditorTargetKind::Contact => ctrl.active_contacts(),
                MemoryEditorTargetKind::SelfSubject => Vec::new(),
            };
            for subject in &subjects {
                let sid = subject.id.clone();
                let t = controller.clone();
                let label = format_subject_option_label(subject, &subjects);
                list = list.child(picker_menu_row(
                    SharedString::from(format!(
                        "memory-editor-subj-opt-{}",
                        subject.id
                    )),
                    label,
                    current == Some(subject.id.as_str()),
                    theme,
                    move |_, _, cx| {
                        let id = sid.clone();
                        t.update(cx, |c, cx| c.set_editor_subject(id, cx));
                    },
                ));
            }
        }
        MemoryPicker::EditorScope => {
            let editor = ctrl.editor.as_ref()?;
            if editor.chat_source.is_some() {
                return None;
            }
            let current = editor.matter_id.as_deref();
            let t_global = controller.clone();
            list = list.child(picker_menu_row(
                "memory-editor-scope-global",
                i18n.t("memory.scope_global"),
                current.is_none(),
                theme,
                move |_, _, cx| {
                    t_global.update(cx, |c, cx| {
                        c.set_editor_contact_matter_scope(None, cx);
                    });
                },
            ));
            let matters = ctrl.active_matters();
            for matter in &matters {
                let mid = matter.id.clone();
                let t = controller.clone();
                let name = format_subject_option_label(matter, &matters);
                let label = i18n.tf(
                    "memory.scope_matter_named",
                    &[("name", name.as_str())],
                );
                list = list.child(picker_menu_row(
                    SharedString::from(format!(
                        "memory-editor-scope-opt-{}",
                        matter.id
                    )),
                    label,
                    current == Some(matter.id.as_str()),
                    theme,
                    move |_, _, cx| {
                        let id = mid.clone();
                        t.update(cx, |c, cx| {
                            c.set_editor_contact_matter_scope(Some(id), cx);
                        });
                    },
                ));
            }
        }
    }

    let menu_label = match picker {
        MemoryPicker::EditorSubject => i18n.t("memory.field_who"),
        MemoryPicker::None
        | MemoryPicker::ContactScope
        | MemoryPicker::EditorScope => i18n.t("memory.field_scope"),
    };
    let menu = ui::menu(scope, menu_label, &theme, ui_ctx, cx)
        .w(px(260.))
        .p_0()
        .overflow_hidden()
        .child(list)
        .into_any_element();
    Some((scope, anchor, menu))
}

fn picker_menu_row(
    id: impl Into<gpui::ElementId>,
    label: String,
    selected: bool,
    theme: ResolvedTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut App) + 'static,
) -> ui::InteractiveDiv {
    let hover_bg = theme.soft();
    let row_h = theme.control_height(ui::ControlSize::Medium);
    ui::button(id, label.clone(), false, &theme, on_click)
        .role(gpui::Role::MenuItem)
        .text_color(theme.ink())
        .w_full()
        .h(row_h)
        .px(px(10.))
        .rounded(theme.radius_control())
        .font(ui::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .font_weight(if selected {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .h_flex()
        .justify_between()
        .gap(px(8.))
        .bg(if selected {
            theme.dock_selected()
        } else {
            theme.card()
        })
        .when(!selected, move |item| item.hover(move |s| s.bg(hover_bg)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_nowrap()
                .truncate()
                .child(label),
        )
        .when(selected, |item| {
            item.child(
                ui::icons::check()
                    .size(px(14.))
                    .flex_none()
                    .text_color(theme.accent()),
            )
        })
}

pub(super) fn format_subject_option_label(
    subject: &MemorySubject,
    pool: &[&MemorySubject],
) -> String {
    let mut label = match subject.contact_org.as_deref() {
        Some(org) if !org.is_empty() => format!("{} ({org})", subject.name),
        _ => subject.name.clone(),
    };
    if let Some(suffix) = subject_disambiguation_suffix(subject, pool) {
        label.push_str(" · ");
        label.push_str(&suffix);
    }
    label
}
