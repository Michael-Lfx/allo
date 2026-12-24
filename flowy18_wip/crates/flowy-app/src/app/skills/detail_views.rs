//! Built-in skill definitions and detail/unlock/docs/script-confirm modals.

use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, ClickEvent, Div, Entity, FontWeight, SharedString, Window,
    div, prelude::*, px, rgb,
};

use super::controller::{SkillsController, SkillsEvent};
use super::market_view::skill_text_tag;
use crate::app::state::ActiveDialog;
use crate::i18n::I18n;
use crate::prefs::Plan;

const OFFICIAL: &str = "skills.author_official";
const COMMUNITY: &str = "skills.author_community";
const CAT_CODING: &str = "skills.cat_coding";
const CAT_DATA: &str = "skills.cat_data";
const CAT_AUTO: &str = "skills.cat_automation";
const CAT_BIZ: &str = "skills.cat_business";
const CAT_DESIGN: &str = "skills.cat_design";
const CAT_MEDIA: &str = "skills.cat_media";
const CAT_CONTENT: &str = "skills.cat_content";
const CAT_APP: &str = "skills.cat_app";

pub(super) struct Skill {
    pub(super) id: &'static str,
    pub(super) command: &'static str,
    pub(super) title: &'static str,
    pub(super) body: &'static str,
    pub(super) summary: &'static str,
    pub(super) categories: &'static [&'static str],
    pub(super) author: &'static str,
    pub(super) uses: &'static str,
    pub(super) date: &'static str,
    pub(super) tint: u32,
    pub(super) mark: &'static str,
    pub(super) prompts: &'static [&'static str],
    pub(super) required_plan: Plan,
    pub(super) details_url: Option<&'static str>,
}

macro_rules! builtin_skill {
    ($id:literal, $cmd:literal, $cats:expr, $auth:expr, $uses:literal,
     $tint:literal, $mark:literal, $plan:expr) => {
        Skill {
            id: $id,
            command: $cmd,
            title: concat!("skills.", $id),
            body: concat!("skills.", $id, "_body"),
            summary: concat!("skills.", $id, "_summary"),
            categories: $cats,
            author: $auth,
            uses: $uses,
            date: concat!("skills.", $id, "_date"),
            tint: $tint,
            mark: $mark,
            prompts: &[
                concat!("skills.", $id, "_p1"),
                concat!("skills.", $id, "_p2"),
                concat!("skills.", $id, "_p3"),
            ],
            required_plan: $plan,
            details_url: None,
        }
    };
}

pub(super) const SKILLS: &[Skill] = &[
    builtin_skill!(
        "excel",
        "excel",
        &[CAT_DATA, CAT_APP],
        OFFICIAL,
        "9.8k",
        0x001e_7a46,
        "X",
        Plan::Free
    ),
    builtin_skill!(
        "traffic",
        "traffic",
        &[CAT_DATA],
        OFFICIAL,
        "4.8k",
        0x001a_2744,
        "TR",
        Plan::Free
    ),
    builtin_skill!(
        "slides",
        "slides",
        &[CAT_CONTENT],
        OFFICIAL,
        "13.6k",
        0x00c4_5c26,
        "SD",
        Plan::Free
    ),
    builtin_skill!(
        "research",
        "research",
        &[CAT_CONTENT],
        OFFICIAL,
        "4.7k",
        0x00e8_e4dc,
        "Aa",
        Plan::Free
    ),
    builtin_skill!(
        "nano",
        "nano-banana",
        &[CAT_DESIGN],
        COMMUNITY,
        "3.3k",
        0x00f2_c94c,
        "NB",
        Plan::Pro
    ),
    builtin_skill!(
        "flux",
        "flux",
        &[CAT_DESIGN],
        COMMUNITY,
        "2.8k",
        0x00d4_5a2a,
        "FX",
        Plan::Pro
    ),
    builtin_skill!(
        "script",
        "script",
        &[CAT_CODING, CAT_AUTO],
        OFFICIAL,
        "6.1k",
        0x0024_3b55,
        "</>",
        Plan::Free
    ),
    builtin_skill!(
        "pipeline",
        "ops-pipeline",
        &[CAT_AUTO, CAT_BIZ],
        COMMUNITY,
        "2.1k",
        0x003a_2f5c,
        ">>",
        Plan::Pro
    ),
    builtin_skill!(
        "clip",
        "highlight-clip",
        &[CAT_MEDIA],
        OFFICIAL,
        "5.4k",
        0x0011_1a28,
        "AV",
        Plan::Ultra
    ),
];

pub(super) fn skill_by_id(id: &str) -> Option<&'static Skill> {
    SKILLS.iter().find(|s| s.id == id)
}

pub(super) fn open_builtin_details(
    skills: &Entity<SkillsController>,
    id: &'static str,
    cx: &mut App,
) {
    let Some(skill) = skill_by_id(id) else {
        return;
    };
    if let Some(url) = skill.details_url {
        cx.open_url(url);
        return;
    }
    let ev = SkillsEvent::OpenDialog(ActiveDialog::SkillDocs(id));
    skills.update(cx, |_, cx| cx.emit(ev));
}

/// Shared read-only inputs for built-in skill detail, unlock, docs, and script
/// confirmation modal layers.
pub(in crate::app) struct SkillDetailProps<'a> {
    pub(in crate::app) skills: &'a Entity<SkillsController>,
    pub(in crate::app) active_dialog: ActiveDialog,
    pub(in crate::app) plan: Plan,
    pub(in crate::app) i18n: &'a I18n,
    pub(in crate::app) ui: &'a UiContext,
    pub(in crate::app) theme: ResolvedTheme,
}

/// Renders all active built-in skill dialog layers (including stacked Unlock /
/// Docs overlays and script-permission confirmation).
pub(in crate::app) fn render_skill_dialog_layers(
    props: &SkillDetailProps<'_>,
    cx: &App,
) -> Vec<AnyElement> {
    match props.active_dialog {
        ActiveDialog::Skill(_) => vec![render_skill_layer(props, cx)],
        ActiveDialog::SkillUnlock(_) => vec![
            render_skill_layer(props, cx),
            render_skill_unlock_layer(props, cx),
        ],
        ActiveDialog::SkillDocs(_) => vec![
            render_skill_layer(props, cx),
            render_skill_docs_layer(props, cx),
        ],
        ActiveDialog::SkillScriptConfirm => {
            vec![render_skill_script_confirm_layer(props, cx)]
        }
        _ => Vec::new(),
    }
}

fn render_skill_layer(props: &SkillDetailProps<'_>, cx: &App) -> AnyElement {
    let id = props.active_dialog.skill().unwrap_or("");
    if let Some(skill) = skill_by_id(id) {
        skill_dialog(props, skill, cx)
    } else {
        skill_stub_dialog(props, id, cx)
    }
}

fn render_skill_script_confirm_layer(
    props: &SkillDetailProps<'_>,
    cx: &App,
) -> AnyElement {
    if props.active_dialog != ActiveDialog::SkillScriptConfirm {
        return div().into_any_element();
    }
    let ctrl = props.skills.read(cx);
    let Some(id) = ctrl.script_confirm.as_ref() else {
        return div().into_any_element();
    };
    let Some(skill) = ctrl.installed.iter().find(|s| &s.id == id).cloned()
    else {
        return div().into_any_element();
    };
    let confirm_id = id.clone();
    let (close_t, cancel_t, ok_t) = (
        props.skills.clone(),
        props.skills.clone(),
        props.skills.clone(),
    );
    let (i18n, theme) = (props.i18n, props.theme);
    let title = i18n.t("skills.scripts_confirm_title");
    let body = i18n.tf("skills.scripts_confirm_body", &[("name", &skill.name)]);
    let cancel = footer_btn(
        "skill-script-cancel",
        i18n.t("more.cancel"),
        false,
        move |_e, _w, cx| cancel_script_confirm(&cancel_t, cx),
    );
    let ok = footer_btn(
        "skill-script-confirm",
        i18n.t("skills.enable"),
        true,
        move |_e, _w, cx| {
            let id = confirm_id.clone();
            ok_t.update(cx, |ctrl, cx| {
                ctrl.set_scripts_enabled(id, true, cx);
                ctrl.script_confirm = None;
                cx.emit(SkillsEvent::CloseDialog);
                cx.notify();
            });
        },
    );
    let shell = theme::ModalShell::new("skill-script-confirm", title.clone())
        .layer_id("skill-script-confirm-layer")
        .size(theme::ModalSize::Compact)
        .debug_selector("skill-script-confirm")
        .title(title)
        .close_button(i18n.t("ui.close"), move |_e, _w, cx| {
            cancel_script_confirm(&close_t, cx);
        });
    let shell = shell.scrollable(false).body(modal_copy(theme, body, true));
    shell
        .footer_leading(cancel)
        .footer(ok)
        .render(&theme, props.ui, cx)
}

fn render_skill_unlock_layer(
    props: &SkillDetailProps<'_>,
    cx: &App,
) -> AnyElement {
    let id = props.active_dialog.skill().unwrap_or("");
    let (close_t, cancel_t, up_t) = (
        props.skills.clone(),
        props.skills.clone(),
        props.skills.clone(),
    );
    let (i18n, theme) = (props.i18n, props.theme);
    let title = i18n.t("skills.unlock_title");
    let cancel = footer_btn(
        "cancel-skill-unlock",
        i18n.t("more.cancel"),
        false,
        move |_e, _w, cx| close_stacked_skill(&cancel_t, id, cx),
    );
    let upgrade = footer_btn(
        "upgrade-skill-unlock",
        i18n.t("model.upgrade"),
        true,
        move |_e, _w, cx| {
            close_stacked_skill(&up_t, id, cx);
            let ev = SkillsEvent::Notice("notice.upgrade_later");
            up_t.update(cx, |_, cx| cx.emit(ev));
        },
    );
    let shell = theme::ModalShell::new("skill-unlock-card", title.clone())
        .layer_id("skill-unlock-layer")
        .stacked(true)
        .size(theme::ModalSize::Compact)
        .debug_selector("skill-unlock-card")
        .title(title)
        .close_button(i18n.t("ui.close"), move |_e, _w, cx| {
            close_stacked_skill(&close_t, id, cx);
        });
    let body = modal_copy(theme, i18n.t("skills.unlock_body"), true);
    let shell = shell.scrollable(false).body(body);
    shell
        .footer_leading(cancel)
        .footer(upgrade)
        .render(&theme, props.ui, cx)
}

fn render_skill_docs_layer(
    props: &SkillDetailProps<'_>,
    cx: &App,
) -> AnyElement {
    let id = props.active_dialog.skill().unwrap_or("");
    let (i18n, theme) = (props.i18n, props.theme);
    let skill = skill_by_id(id);
    let title =
        skill.map_or_else(|| i18n.t("skills.details"), |s| i18n.t(s.title));
    let body = skill.map_or_else(String::new, |s| {
        let detail = i18n.t(s.body);
        let hint = i18n.tf("skills.details_body", &[("command", s.command)]);
        format!("{detail}\n\n{hint}")
    });
    let close_t = props.skills.clone();
    let shell = theme::ModalShell::new("skill-docs-card", title.clone())
        .layer_id("skill-docs-layer")
        .stacked(true)
        .size(theme::ModalSize::Compact)
        .debug_selector("skill-docs-card")
        .title(title)
        .close_button(i18n.t("ui.close"), move |_e, _w, cx| {
            close_stacked_skill(&close_t, id, cx);
        });
    shell
        .scroll_a11y_label(i18n.t("a11y.scroll_skill_dialog"))
        .body_max_height(px(420.))
        .body(modal_copy(theme, body, true))
        .render(&theme, props.ui, cx)
}

fn footer_btn(
    id: &'static str,
    label: String,
    primary: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> theme::Button {
    let btn = theme::Button::new(id, label)
        .size(theme::ControlSize::Medium)
        .min_width(px(72.))
        .on_click(on_click);
    if primary {
        btn.primary()
    } else {
        btn.secondary()
    }
}

fn emit_close_dialog(skills: &Entity<SkillsController>, cx: &mut App) {
    cx.stop_propagation();
    skills.update(cx, |_, cx| cx.emit(SkillsEvent::CloseDialog));
}
fn cancel_script_confirm(skills: &Entity<SkillsController>, cx: &mut App) {
    skills.update(cx, |ctrl, cx| {
        ctrl.script_confirm = None;
        cx.emit(SkillsEvent::CloseDialog);
        cx.notify();
    });
}
fn close_stacked_skill(
    skills: &Entity<SkillsController>,
    id: &'static str,
    cx: &mut App,
) {
    let ev = if id.is_empty() {
        SkillsEvent::CloseDialog
    } else {
        SkillsEvent::OpenDialog(ActiveDialog::Skill(id))
    };
    skills.update(cx, |_, cx| cx.emit(ev));
}
fn modal_copy(theme: ResolvedTheme, text: String, muted: bool) -> Div {
    let color = if muted { theme.muted() } else { theme.ink() };
    let el = div().font(theme::ui_font()).text_size(theme.body_size());
    let el = el
        .line_height(theme.multiline_line_height())
        .text_color(color);
    el.whitespace_normal().child(text)
}

fn skill_dialog(
    props: &SkillDetailProps<'_>,
    skill: &Skill,
    cx: &App,
) -> AnyElement {
    let (i18n, theme) = (props.i18n, props.theme);
    let mut cats = div().flex().gap_1().flex_wrap();
    for key in skill.categories {
        cats = cats.child(skill_text_tag(theme, i18n.t(key)));
    }
    let left = v_flex().flex_1().min_w_0().gap_2().child(cats);
    let left = left
        .child(skill_dialog_meta(skill, i18n, theme))
        .child(modal_copy(theme, i18n.t(skill.summary), false));
    let overview = div().w_full().flex().items_start().gap_4();
    let overview = overview.child(left).child(skill_hero(skill, theme));
    let mut body = v_flex()
        .w_full()
        .gap_4()
        .child(overview)
        .child(theme::h_divider());
    for (index, prompt) in skill.prompts.iter().enumerate() {
        body = body.child(skill_prompt_row(
            props.skills,
            index,
            prompt,
            i18n,
            theme,
        ));
    }
    let (details_btn, primary_btn) = skill_dialog_actions(props, skill, cx);
    let close_t = props.skills.clone();
    let title = i18n.t(skill.title);
    let shell = theme::ModalShell::new("skill-dialog", title.clone())
        .layer_id("skill-layer")
        .size(theme::ModalSize::Medium)
        .debug_selector("skill-dialog")
        .title(title)
        .close_button(i18n.t("ui.close"), move |_e, _w, cx| {
            emit_close_dialog(&close_t, cx);
        });
    shell
        .scroll_a11y_label(i18n.t("a11y.scroll_skill_dialog"))
        .body_max_height(px(480.))
        .body(body)
        .footer_leading(details_btn)
        .footer(primary_btn)
        .render(&theme, props.ui, cx)
}

fn skill_stub_dialog(
    props: &SkillDetailProps<'_>,
    id: &str,
    cx: &App,
) -> AnyElement {
    let (i18n, theme) = (props.i18n, props.theme);
    let key = if id == "create" {
        "skills.create"
    } else {
        "more.skills"
    };
    let title = i18n.t(key);
    let close_t = props.skills.clone();
    let shell = theme::ModalShell::new("skill-stub-dialog", title.clone())
        .layer_id("skill-layer")
        .size(theme::ModalSize::Compact)
        .debug_selector("skill-stub-dialog")
        .title(title)
        .close_button(i18n.t("ui.close"), move |_e, _w, cx| {
            emit_close_dialog(&close_t, cx);
        });
    let body = modal_copy(theme, i18n.t("skills.placeholder_body"), true);
    shell
        .scrollable(false)
        .body(body)
        .render(&theme, props.ui, cx)
}

fn skill_dialog_meta(
    skill: &Skill,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement + use<> {
    let date = i18n.t(skill.date);
    let spark = theme::icons::sparkles()
        .size(px(12.))
        .text_color(theme.muted());
    let user = theme::icons::user().size(px(12.)).text_color(theme.muted());
    let author = h_flex().gap_1().child(spark).child(i18n.t(skill.author));
    let used_lbl = i18n.tf("skills.used_short", &[("count", skill.uses)]);
    let used = h_flex().gap_1().child(user).child(used_lbl);
    let row = h_flex().flex_wrap().gap_3().text_size(theme.caption_size());
    row.text_color(theme.muted())
        .child(author)
        .child(i18n.tf("skills.updated", &[("date", &date)]))
        .child(used)
}

fn skill_is_added(
    installed: &[flowy_skills::InstalledSkill],
    id: &str,
) -> bool {
    installed.iter().any(|s| s.id.slug == id || s.name == id)
}
fn skill_dialog_actions(
    props: &SkillDetailProps<'_>,
    skill: &Skill,
    cx: &App,
) -> (impl IntoElement + use<>, impl IntoElement + use<>) {
    let id = skill.id;
    let ctrl = props.skills.read(cx);
    let added = skill_is_added(&ctrl.installed, id);
    let can_try = ctrl.installed.iter().any(|item| {
        item.id.owner_handle == "flowy"
            && item.id.slug == id
            && item.user_invocable
    });
    let key = if can_try {
        "skills.try_out"
    } else if added {
        "skills.library_installed"
    } else {
        "skills.add"
    };
    let mut primary = theme::Button::new("skill-add", props.i18n.t(key))
        .primary()
        .size(theme::ControlSize::Medium)
        .disabled(added && !can_try);
    if !added {
        primary = primary.icon(theme::icons::plus().size(px(14.)));
    }
    let (primary_t, details_t, plan) =
        (props.skills.clone(), props.skills.clone(), props.plan);
    let primary_el = primary.on_click(move |_e, _w, cx| {
        cx.stop_propagation();
        primary_t.update(cx, |ctrl, cx| {
            if !skill_is_added(&ctrl.installed, id) {
                let Some(s) = skill_by_id(id) else {
                    return;
                };
                if s.required_plan.level() > plan.level() {
                    let ev =
                        SkillsEvent::OpenDialog(ActiveDialog::SkillUnlock(id));
                    cx.emit(ev);
                    return;
                }
            }
            if let Some(inst) = ctrl.installed_skill_for("flowy", id).cloned() {
                let _ = SkillsController::try_installed_skill(&inst, cx);
            }
        });
    });
    let details_el =
        theme::Button::new("skill-details", props.i18n.t("skills.details"))
            .secondary()
            .size(theme::ControlSize::Medium)
            .icon(theme::icons::book().size(px(14.)))
            .on_click(move |_e, _w, cx| {
                cx.stop_propagation();
                open_builtin_details(&details_t, id, cx);
            });
    (details_el, primary_el)
}

fn skill_prompt_row(
    skills: &Entity<SkillsController>,
    index: usize,
    prompt: &'static str,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement + use<> {
    let id = SharedString::from(format!("skill-prompt-{index}"));
    let (hover_border, hover_bg) =
        (theme.control_border_hover(), theme.hover_bg());
    let (target, label) = (skills.clone(), i18n.t(prompt));
    let pen = theme::icons::square_pen()
        .size(px(16.))
        .text_color(theme.muted());
    let text = div().flex_1().min_w_0().font(theme::ui_font());
    let text = text.text_size(theme.body_size()).text_color(theme.ink());
    let text = text.whitespace_normal().child(label.clone());
    let row = theme::interactive(id, label, &theme).w_full().px_4().py_3();
    let row = row.rounded(theme.radius_card()).border_1();
    row.border_color(theme.hairline())
        .bg(theme.card())
        .hover(move |r| r.border_color(hover_border).bg(hover_bg))
        .h_flex()
        .gap_3()
        .child(pen)
        .child(text)
        .on_click(move |_e, _w, cx| {
            cx.stop_propagation();
            let ev = SkillsEvent::FillPromptKey(prompt);
            target.update(cx, |_, cx| cx.emit(ev));
        })
}

fn skill_hero(skill: &Skill, theme: ResolvedTheme) -> impl IntoElement + use<> {
    let el = h_flex()
        .size(px(112.))
        .rounded(theme.radius_card())
        .shadow_md();
    el.bg(rgb(skill.tint))
        .justify_center()
        .flex_shrink_0()
        .child(skill_mark(skill, theme, 28.))
}

fn skill_mark(
    skill: &Skill,
    theme: ResolvedTheme,
    size: f32,
) -> impl IntoElement + use<> {
    let light = matches!(skill.tint, 0x00e8_e4dc | 0x00f2_c94c);
    let color = if light {
        theme.ink()
    } else {
        theme.library_on_file()
    };
    let el = div().text_size(px(size)).font_weight(FontWeight::BOLD);
    el.text_color(color).child(skill.mark.to_string())
}
