//! Stateless My Skills canvas, detail view, and `skills-create-menu` popover.

use flowy_agent::InstalledSkill;
use flowy_skills::InstallOrigin;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, Entity, FontWeight,
    SharedString, Stateful, Window, div, prelude::*, px,
};
use gpui_kit::base::input::InputState;

use super::controller::{
    InstallPhase, MySkillsTab, SkillsController, SkillsEvent,
};
use super::market_view::{
    shelf_card_height, shelf_tag_row_height, skill_text_tag,
};
use super::shelf_modal::install_phase_label;
use crate::app::Section;
use crate::app::state::ActiveDialog;
use crate::i18n::I18n;
use crate::prefs::Preferences;

const CARDS_PER_ROW: usize = 3;

/// Read-only inputs and top-bar slot for the My Skills canvas.
pub(in crate::app) struct MineViewProps<'a> {
    pub(in crate::app) skills: &'a Entity<SkillsController>,
    pub(in crate::app) prefs: &'a Preferences,
    pub(in crate::app) i18n: &'a I18n,
    pub(in crate::app) theme: ResolvedTheme,
    pub(in crate::app) top_bar: AnyElement,
}

/// Optional top-bar trailing control (`Explore`) when browsing My Skills.
pub(in crate::app) fn render_mine_top_bar_actions(
    skills: &Entity<SkillsController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    cx: &App,
) -> Option<AnyElement> {
    if skills.read(cx).selected_mine_skill().is_some() {
        return None;
    }
    let t = skills.clone();
    let label = i18n.t("skills.library_explore");
    let btn = theme::Button::new("my-skills-explore", label)
        .framed()
        .size(theme::ControlSize::Small)
        .height(theme::top_bar_control_height(&theme))
        .trailing_icon(theme::icons::arrow_right().size(px(14.)))
        .on_click(move |_e, _w, cx| {
            let ev = SkillsEvent::OpenSection(Section::Skills);
            t.update(cx, |_, cx| cx.emit(ev));
        });
    Some(btn.into_any_element())
}

pub(in crate::app) fn render_mine_canvas(
    props: MineViewProps<'_>,
    cx: &App,
) -> AnyElement {
    let selected = props.skills.read(cx).selected_mine_skill().cloned();
    let body = if let Some(skill) = selected {
        let d = my_skill_details(&props, &skill, cx);
        let w = v_flex().w_full().max_w(px(theme::PAGE_MAX_WIDTH)).mx_auto();
        let w = w.flex_1().min_h_0().px(theme::PAGE_INSET).pt_4();
        w.child(d).into_any_element()
    } else {
        my_skills_collection(&props, cx)
    };
    let page = v_flex().id("my-skills-page").flex_1().min_w_0().min_h_0();
    page.h_full()
        .child(props.top_bar)
        .child(body)
        .into_any_element()
}

pub(in crate::app) fn render_skills_create_menu(
    skills: &Entity<SkillsController>,
    i18n: &I18n,
    ui: &UiContext,
    theme: ResolvedTheme,
    cx: &App,
) -> Stateful<Div> {
    let importing = skills.read(cx).jobs.importing;
    let (create_t, import_t) = (skills.clone(), skills.clone());
    let spark = theme::icons::sparkles()
        .size(px(16.))
        .text_color(theme.ink());
    let new_row = theme::menu_item_with_icon(
        "skills-create-new",
        i18n.t("skills.new_skill"),
        spark,
        false,
        &theme,
        move |_e, _w, cx| {
            cx.stop_propagation();
            create_t.update(cx, |c, cx| {
                c.create_menu = false;
                let id = "flowy/skill-creator".to_owned();
                cx.emit(SkillsEvent::TryInstalledSkill(id));
                cx.notify();
            });
        },
    );
    let new_item = style_menu_row(new_row, false, theme);
    let new_item = new_item.text_color(theme.ink());
    let prompt_lbl = SharedString::from(i18n.t("skills.import_prompt"));
    let imp_key = if importing {
        "skills.installing"
    } else {
        "skills.import"
    };
    let imp_fg = if importing {
        theme.muted()
    } else {
        theme.ink()
    };
    let imp_icon = theme::icons::download().size(px(16.)).text_color(imp_fg);
    let imp_row = theme::menu_item_with_icon(
        "skills-import",
        i18n.t(imp_key),
        imp_icon,
        importing,
        &theme,
        move |_e, _w, cx| {
            cx.stop_propagation();
            let p = prompt_lbl.clone();
            import_t.update(cx, |c, cx| c.prompt_import_skill(p, cx));
        },
    );
    let import_item = style_menu_row(imp_row, importing, theme);
    let sep = div().my(px(4.)).mx(px(4.)).child(theme::h_divider());
    let title = i18n.t("skills.create");
    let menu = theme::menu("skills-create-menu-content", title, &theme, ui, cx);
    menu.w(px(220.))
        .p(px(6.))
        .when(
            skills
                .read(cx)
                .installed_skill_for("flowy", "skill-creator")
                .is_some(),
            |menu| menu.child(new_item).child(sep),
        )
        .child(import_item)
}

fn style_menu_row(
    row: theme::InteractiveDiv,
    disabled: bool,
    theme: ResolvedTheme,
) -> theme::InteractiveDiv {
    let hover = theme.dock_hover();
    let h = theme.control_height(theme::ControlSize::Medium);
    let r = row
        .h(h)
        .px(px(10.))
        .border_0()
        .rounded(theme.radius_control());
    let r = r
        .overflow_hidden()
        .h_flex()
        .gap(px(10.))
        .font(theme::ui_font());
    let r = r
        .text_size(theme.body_size())
        .font_weight(FontWeight::NORMAL);
    let r = r.line_height(theme.control_line_height());
    r.when(!disabled, move |el| el.hover(move |s| s.bg(hover)))
}
fn small_ghost(
    id: impl Into<ElementId>,
    label: String,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> theme::Button {
    let btn = theme::Button::new(id, label).ghost();
    btn.size(theme::ControlSize::Small).on_click(on_click)
}
fn my_skills_filter_strip(
    props: &MineViewProps<'_>,
    query: Entity<InputState>,
    tab: MySkillsTab,
    has_inst: bool,
) -> Div {
    let (i18n, theme) = (props.i18n, props.theme);
    let clear_t = props.skills.clone();
    let lbl = i18n.t("skills.library_search");
    let clear = i18n.t("library.clear_search");
    let field = theme::SearchField::new("my-skills-search", lbl.clone(), query)
        .placeholder(lbl)
        .clear_button(clear, move |_e, w, cx| {
            clear_t.update(cx, |c, cx| {
                c.mine_query.update(cx, |i, cx| i.set_value("", w, cx));
                cx.notify();
            });
        })
        .debug_selector("my-skills-search");
    let search = div().flex_1().min_w_0().max_w(px(440.)).flex().child(field);
    let updates = (tab == MySkillsTab::Installed && has_inst).then(|| {
        let t = props.skills.clone();
        let lbl = i18n.t("skills.check_updates");
        let btn = theme::Button::new("my-skills-updates", lbl).ghost();
        btn.icon(theme::icons::refresh_cw().size(px(14.)))
            .size(theme::ControlSize::Medium)
            .on_click(move |_e, _w, cx| {
                t.update(cx, SkillsController::check_skill_updates);
            })
    });
    let row = h_flex().w_full().min_w_0().flex_wrap().gap(theme.space(8.));
    row.child(search).children(updates)
}
fn my_skills_collection(props: &MineViewProps<'_>, cx: &App) -> AnyElement {
    let ctrl = props.skills.read(cx);
    let query_entity = ctrl.mine_query.clone();
    let query = query_entity.read(cx).value().trim().to_lowercase();
    let (tab, has_inst) = (
        ctrl.mine_tab,
        ctrl.installed
            .iter()
            .any(|s| s.origin == InstallOrigin::Community),
    );
    let (theme, i18n) = (props.theme, props.i18n);
    let mut builtins = Vec::new();
    let mut cards = Vec::new();
    match tab {
        MySkillsTab::Installed => {
            for s in &ctrl.installed {
                let fs = [
                    s.name.as_str(),
                    s.description.as_str(),
                    s.id.slug.as_str(),
                    s.id.owner_handle.as_str(),
                ];
                if matches_query(&query, &fs) {
                    let group = if s.origin == InstallOrigin::Official {
                        &mut builtins
                    } else {
                        &mut cards
                    };
                    group.push(my_installed_card(props, s));
                }
            }
        }
        MySkillsTab::Saved => {
            for k in &props.prefs.skills {
                if matches_query(&query, &[k]) {
                    cards.push(my_saved_card(props, k, cx));
                }
            }
        }
    }
    let mut tabs =
        theme::FilterTabs::new("my-skills-tabs", i18n.t("skills.mine"));
    let specs = [
        (
            MySkillsTab::Installed,
            "my-skills-installed",
            "skills.library_installed",
        ),
        (MySkillsTab::Saved, "my-skills-saved", "skills.saved"),
    ];
    for (val, id, key) in specs {
        let t = props.skills.clone();
        let chip = theme::filter_chip(id, i18n.t(key), tab == val, &theme);
        tabs = tabs.child(chip.on_click(move |_e, _w, cx| {
            t.update(cx, |c, cx| {
                c.mine_tab = val;
                c.mine_selected = None;
                cx.notify();
            });
        }));
    }
    let body = if !builtins.is_empty() {
        let heading = |key: &'static str| {
            div().text_color(theme.muted()).child(i18n.t(key))
        };
        v_flex()
            .w_full()
            .gap_3()
            .child(heading("skills.built_in"))
            .child(my_skills_grid(builtins))
            .when(!cards.is_empty(), |col| {
                col.child(heading("skills.library_installed"))
                    .child(my_skills_grid(cards))
            })
    } else if cards.is_empty() {
        my_skills_empty(tab, !query.is_empty(), i18n, theme)
    } else {
        my_skills_grid(cards)
    };
    let filter = my_skills_filter_strip(props, query_entity, tab, has_inst);
    let strip = v_flex().w_full().min_w_0().gap(theme.space(12.));
    let strip = strip.child(filter).child(tabs);
    let page = theme::PageColumn::new().child(strip).child(body);
    let sid = if tab == MySkillsTab::Saved {
        "my-skills-saved-scroll"
    } else {
        "my-skills-installed-scroll"
    };
    let inner = div().w_full().min_h_full().min_w_0().child(page);
    let area = theme::scroll_area(sid, &theme)
        .a11y_label(i18n.t("a11y.scroll_my_skills_list"));
    area.flex_1()
        .min_w_0()
        .min_h_0()
        .child(inner)
        .into_any_element()
}
fn my_skills_grid(cards: Vec<AnyElement>) -> Div {
    let mut col = v_flex().gap_4();
    let mut it = cards.into_iter();
    while let Some(first) = it.next() {
        let mut row = div().flex().gap_4().items_stretch().child(first);
        let mut n = 1;
        for card in it.by_ref().take(CARDS_PER_ROW - 1) {
            row = row.child(card);
            n += 1;
        }
        for _ in n..CARDS_PER_ROW {
            row = row.child(div().flex_1().min_w_0());
        }
        col = col.child(row);
    }
    col
}
fn my_skills_empty(
    tab: MySkillsTab,
    searching: bool,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> Div {
    let (key, icon) = if searching {
        ("skills.empty", theme::icons::search())
    } else if tab == MySkillsTab::Saved {
        ("skills.library_no_saved", theme::icons::star())
    } else {
        ("skills.no_installed", theme::icons::puzzle())
    };
    let col = v_flex()
        .w_full()
        .min_h(px(240.))
        .items_center()
        .justify_center();
    let txt = div().text_size(theme.body_size()).text_color(theme.muted());
    let mark = my_skill_mark(theme, icon);
    col.gap_3()
        .text_center()
        .child(mark)
        .child(txt.child(i18n.t(key)))
}
fn my_skill_mark(theme: ResolvedTheme, icon: theme::icons::Icon) -> Div {
    let el = h_flex().size(px(42.)).rounded(theme.radius_tile());
    let icon = icon.size(px(21.)).text_color(theme.ink());
    el.flex_shrink_0()
        .justify_center()
        .bg(theme.tab_selected_bg())
        .child(icon)
}
fn my_installed_card(
    props: &MineViewProps<'_>,
    skill: &InstalledSkill,
) -> AnyElement {
    let (i18n, theme) = (props.i18n, props.theme);
    let (owner, slug) = (&skill.id.owner_handle, &skill.id.slug);
    let id = (owner.clone(), slug.clone());
    let (use_id, manage_t) = (id.clone(), props.skills.clone());
    let manage = theme::IconButton::new(
        "my-skill-manage",
        i18n.t("settings.manage"),
        theme::icons::ellipsis(),
    )
    .size(theme::ControlSize::Small)
    .on_click(move |_e, _w, cx| {
        let sel = id.clone();
        manage_t.update(cx, |c, cx| {
            c.mine_selected = Some(sel);
            cx.notify();
        });
    });
    let try_action = skill.user_invocable.then(|| {
        let t = props.skills.clone();
        let btn = theme::Button::new("my-skill-use", i18n.t("skills.try_out"));
        let btn = btn.secondary().size(theme::ControlSize::Small);
        btn.trailing_icon(theme::icons::arrow_right().size(px(14.)))
            .on_click(move |_e, _w, cx| {
                t.update(cx, |c, cx| {
                    if let Some(s) =
                        c.installed_skill_for(&use_id.0, &use_id.1).cloned()
                    {
                        let _ = SkillsController::try_installed_skill(&s, cx);
                    }
                });
            })
    });
    let origin = skill_text_tag(theme, i18n.t(origin_key(skill)));
    let tag_wrap = div().flex_1().min_w_0().max_h(shelf_tag_row_height(theme));
    let tag_wrap = tag_wrap.overflow_hidden().child(div().flex().child(origin));
    let footer = h_flex().w_full().justify_between().gap_2();
    let footer = footer.child(tag_wrap).children(try_action);
    let card_id = SharedString::from(format!("my-skill-{owner}/{slug}"));
    let card = theme::ObjectCard::new(skill.name.clone())
        .icon(installed_icon(skill).size(px(18.)))
        .icon_bg(theme.tab_selected_bg())
        .description(skill.description.replace(['\n', '\r'], " "));
    let card = card.trailing(manage).footer(footer).id(card_id);
    card.flex_1()
        .min_w_0()
        .min_h(shelf_card_height(theme) + px(8.))
        .into_any_element()
}
fn my_saved_card(props: &MineViewProps<'_>, key: &str, cx: &App) -> AnyElement {
    let (i18n, theme) = (props.i18n, props.theme);
    let addr = key.split_once('/');
    let name = addr.map_or(key, |(_, slug)| slug);
    let owner_or = addr.map_or("flowy", |(o, _)| o);
    let inst = props
        .skills
        .read(cx)
        .installed_skill_for(owner_or, name)
        .is_some();
    let mut actions = h_flex().w_full().flex_wrap().gap_2().justify_end();
    if let Some((owner, slug)) = addr.filter(|_| !inst) {
        let tgt = (key, owner, slug, flowy_skills::UNVERSIONED);
        let btn = my_install_action(props, tgt, "skills.install", cx);
        actions = actions.child(btn);
    }
    let (remove, remove_t) = (key.to_owned(), props.skills.clone());
    let rm_id = SharedString::from(format!("my-skill-remove-{key}"));
    let rm_lbl = i18n.t("skills.remove_saved");
    let rm_btn = small_ghost(rm_id, rm_lbl, move |_e, _w, cx| {
        if !remove.is_empty() {
            let ev = SkillsEvent::ToggleSaved(remove.clone());
            remove_t.update(cx, |_, cx| cx.emit(ev));
        }
    });
    actions = actions.child(rm_btn);
    let mut tags = h_flex().gap_1().flex_wrap();
    if let Some((owner, _)) = addr {
        tags = tags.child(skill_text_tag(theme, owner.to_owned()));
    }
    if inst {
        let lbl = i18n.t("skills.library_installed");
        tags = tags.child(skill_text_tag(theme, lbl));
    }
    let footer = v_flex()
        .w_full()
        .gap_2()
        .when(addr.is_some() || inst, |col| {
            let wrap = div().w_full().max_h(shelf_tag_row_height(theme));
            col.child(wrap.overflow_hidden().child(tags))
        })
        .child(actions);
    #[cfg(test)]
    let footer = footer.debug_selector({
        let key = key.to_owned();
        move || format!("my-saved-actions-{key}")
    });
    let card_id = SharedString::from(format!("my-saved-skill-{key}"));
    let card = theme::ObjectCard::new(name.to_owned())
        .icon(theme::icons::star().size(px(18.)))
        .icon_bg(theme.tab_selected_bg());
    let card = card.footer(footer).id(card_id).flex_1().min_w_0();
    let card = card.min_h(shelf_card_height(theme));
    #[cfg(test)]
    let card = card.debug_selector(format!("my-saved-card-{key}"));
    card.into_any_element()
}
fn my_install_action(
    props: &MineViewProps<'_>,
    target: (&str, &str, &str, &str),
    label_key: &'static str,
    cx: &App,
) -> impl IntoElement + use<> {
    let (i18n, theme) = (props.i18n, props.theme);
    let (key, owner, slug, version) = target;
    let ctrl = props.skills.read(cx);
    let prog = ctrl.install_phase_for(key).cloned();
    let busy = ctrl.is_install_busy();
    let loading = prog
        .as_ref()
        .is_some_and(|p| !matches!(p, InstallPhase::Failed(_)));
    let label = prog
        .as_ref()
        .filter(|_| loading)
        .map_or_else(|| i18n.t(label_key), |p| install_phase_label(i18n, p));
    let btn_id = SharedString::from(format!("my-skills-install-{key}"));
    let (k, o) = (key.to_owned(), owner.to_owned());
    let (s, v) = (slug.to_owned(), version.to_owned());
    let tgt = props.skills.clone();
    let err_el = prog
        .as_ref()
        .filter(|p| matches!(p, InstallPhase::Failed(_)))
        .map(|p| {
            let el = div().min_w_0().font(theme::ui_font()).whitespace_normal();
            let el = el.text_size(theme.caption_size());
            el.line_height(theme.caption_size() * 1.5)
                .text_color(theme.danger())
                .child(install_phase_label(i18n, p))
        });
    let btn = theme::Button::new(btn_id, label).primary();
    let btn = btn.size(theme::ControlSize::Small).loading(loading);
    let btn = btn.disabled(busy && !loading).on_click(move |_e, _w, cx| {
        tgt.update(cx, |c, cx| c.install_shelf_skill(&o, &s, &v, &k, cx));
    });
    h_flex().flex_wrap().gap_2().children(err_el).child(btn)
}
fn my_skill_details(
    props: &MineViewProps<'_>,
    skill: &InstalledSkill,
    cx: &App,
) -> impl IntoElement + use<> {
    let (skills, i18n, theme) = (props.skills, props.i18n, props.theme);
    let key = format!("{}/{}", skill.id.owner_handle, skill.id.slug);
    let newer = skill
        .latest_version
        .as_deref()
        .filter(|v| *v != skill.id.version);
    let auto_on = skill.model_auto_invocable();
    let auto_lbl = i18n.t(if auto_on {
        "skills.auto_on"
    } else {
        "skills.auto_off"
    });
    let scr_lbl = i18n.t(if skill.scripts_enabled {
        "skills.scripts_on"
    } else {
        "skills.scripts_off"
    });
    let (back_t, auto_t, scr_t) =
        (skills.clone(), skills.clone(), skills.clone());
    let back_lbl = i18n.t("skills.mine");
    let back = small_ghost("my-skill-back", back_lbl, move |_e, _w, cx| {
        back_t.update(cx, |c, cx| {
            c.mine_selected = None;
            cx.notify();
        });
    })
    .icon(theme::icons::arrow_left().size(px(14.)));
    let auto_id = skill.id.clone();
    let auto = theme::Switch::new("my-skill-auto", auto_lbl.clone(), auto_on)
        .disabled(skill.disable_model_invocation)
        .on_change(move |on, _w, cx| {
            let (id, val) = (auto_id.clone(), *on);
            auto_t.update(cx, |c, cx| c.set_auto_invoke(id, val, cx));
        });
    let scr_id = skill.id.clone();
    let scr_on = skill.scripts_enabled;
    let sw = theme::Switch::new("my-skill-scripts", scr_lbl.clone(), scr_on);
    let scripts = sw.on_change(move |on, _w, cx| {
        let id = scr_id.clone();
        if *on {
            scr_t.update(cx, |c, cx| {
                c.script_confirm = Some(id);
                let dlg = ActiveDialog::SkillScriptConfirm;
                cx.emit(SkillsEvent::OpenDialog(dlg));
                cx.notify();
            });
        } else {
            scr_t.update(cx, |c, cx| c.set_scripts_enabled(id, false, cx));
        }
    });
    let update_el = newer.map(|ver| {
        let tgt = (&*key, &*skill.id.owner_handle, &*skill.id.slug, ver);
        my_install_action(props, tgt, "skills.update", cx)
    });
    let uninstall_el = (skill.origin != InstallOrigin::Official).then(|| {
        let (id, t) = (skill.id.clone(), skills.clone());
        let lbl = i18n.t("skills.uninstall");
        small_ghost("my-skill-uninstall", lbl, move |_e, _w, cx| {
            let id = id.clone();
            t.update(cx, |c, cx| c.uninstall_skill(id, cx));
        })
    });
    let title = div().min_w_0().truncate().font(theme::ui_font());
    let title = title.text_size(theme.body_size() + px(4.));
    let title = title
        .text_color(theme.ink())
        .font_weight(FontWeight::SEMIBOLD);
    let title = title.child(skill.name.clone());
    let sub_txt =
        format!("{} · {}", i18n.t(origin_key(skill)), skill.id.version);
    let sub = div()
        .text_size(theme.caption_size())
        .text_color(theme.muted());
    let head = v_flex().flex_1().min_w_0().gap_1().child(title);
    let head = head.child(sub.child(sub_txt));
    let mark = my_skill_mark(theme, installed_icon(skill));
    let heading = h_flex().gap_3().child(mark).child(head);
    let desc = div().text_size(theme.body_size()).whitespace_normal();
    let desc = desc
        .text_color(theme.muted())
        .child(skill.description.clone());
    let acts = div().flex().flex_wrap().gap_2();
    let acts = acts.children(update_el).children(uninstall_el);
    let col = v_flex().w_full().max_w(px(540.)).gap_4().pb_8();
    let col = col
        .child(div().flex().child(back))
        .child(heading)
        .child(desc);
    let col = col.child(theme::SettingRow::new(auto_lbl, auto).top_divider());
    let col = col.child(theme::SettingRow::new(scr_lbl, scripts).top_divider());
    let area = theme::scroll_area("my-skill-details-scroll", &theme)
        .a11y_label(i18n.t("a11y.scroll_my_skill_details"));
    area.flex_1().min_h_0().child(col.child(acts))
}
fn matches_query(query: &str, fields: &[&str]) -> bool {
    query.is_empty() || fields.iter().any(|f| f.to_lowercase().contains(query))
}
const fn origin_key(skill: &InstalledSkill) -> &'static str {
    match skill.origin {
        InstallOrigin::Official => "skills.built_in",
        InstallOrigin::Community => "skills.community",
        InstallOrigin::Local => "skills.local",
    }
}
fn installed_icon(skill: &InstalledSkill) -> theme::icons::Icon {
    match (skill.id.owner_handle.as_str(), skill.id.slug.as_str()) {
        ("flowy", "excel") => theme::icons::layout_grid(),
        ("flowy", "pdf") => theme::icons::book(),
        ("flowy", "skill-creator") => theme::icons::sparkles(),
        _ => theme::icons::puzzle(),
    }
}
