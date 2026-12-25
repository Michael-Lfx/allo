//! Stateless Personalization ("More") page canvas, tab bar, and panel router.

use flowy_ui as ui;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{AnyElement, App, Entity, FontWeight, Window, div, prelude::*, px};

use super::controller::{PersonalizationController, Tab};
use super::{memory, memory_view, profile_view};
use crate::i18n::I18n;

const CONTENT_WIDTH: f32 = 768.;
const CONTENT_INSET: f32 = 32.;

/// Inputs required to render the Personalization ("More") canvas shell.
pub(in crate::app) struct PersonalizationPageProps<'a> {
    pub(in crate::app) top_bar: AnyElement,
    pub(in crate::app) controller: &'a Entity<PersonalizationController>,
    pub(in crate::app) i18n: &'a I18n,
    pub(in crate::app) ui: &'a UiContext,
    pub(in crate::app) theme: ResolvedTheme,
}

pub(in crate::app) fn render_personalization_page(
    props: PersonalizationPageProps<'_>,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    if props.controller.read(cx).is_memory_management_open() {
        let local_memory = props.controller.read(cx).local_memory().clone();
        return memory::render_local_memory_page(
            props.top_bar,
            &local_memory,
            props.i18n,
            props.ui,
            props.theme,
            window,
            cx,
        );
    }
    let selected = props.controller.read(cx).tab();
    let tabs = render_tabs(&props, selected, window, cx);

    let panel = div()
        .id(match selected {
            Tab::Profile => "personal-profile-panel",
            Tab::Knowledge => "personal-knowledge-panel",
        })
        .role(gpui::Role::TabPanel)
        .pt_6();
    let panel = match selected {
        Tab::Profile => panel
            .aria_label(props.i18n.t("more.profile"))
            .flex()
            .flex_col()
            .gap_6()
            .child(memory_view::import_card(
                props.controller,
                props.i18n,
                props.theme,
            ))
            .child(profile_view::render_profile_form(
                props.controller,
                props.i18n,
                props.theme,
                cx,
            )),
        Tab::Knowledge => panel
            .aria_label(props.i18n.t("more.knowledge"))
            .child(memory_view::render_knowledge_pane(
                props.controller,
                props.i18n,
                props.theme,
                cx,
            )),
    };

    let local_notice = ui::Notice::new(
        "personalization-local-only-notice",
        props.i18n.t("more.local_only_notice"),
    )
    .bordered()
    .aria_label(props.i18n.t("more.local_only_notice"))
    .debug_selector("personalization-local-only-notice");

    let inner = div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .child(props.top_bar)
        .child(
            ui::scroll_area("more-scroll", &props.theme)
                .a11y_label(props.i18n.t("a11y.scroll_personalization"))
                .flex_1()
                .min_h_0()
                .child(
                    content_column()
                        .pt_4()
                        .pb_6()
                        .child(div().pb_4().child(local_notice))
                        .child(tabs)
                        .child(panel),
                ),
        )
        .when(selected == Tab::Profile, |page| {
            page.child(content_column().flex_shrink_0().pb_6().child(
                memory_view::import_footer(props.controller, props.i18n),
            ))
        });

    div()
        .id("more-page")
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .child(inner)
}

fn render_tabs(
    props: &PersonalizationPageProps<'_>,
    active_tab: Tab,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Div {
    let (i18n, theme) = (props.i18n, props.theme);
    let help = ui::tooltip_trigger(
        "personal-knowledge-help-tooltip",
        ui::interactive(
            "personal-knowledge-help",
            i18n.t("more.knowledge"),
            &theme,
        )
        .size(px(24.))
        .rounded(theme.radius_control())
        .flex()
        .items_center()
        .justify_center()
        .child(
            ui::icons::circle_help()
                .size(px(16.))
                .text_color(theme.muted()),
        ),
        i18n.t("more.knowledge_help"),
        props.ui,
        window,
        cx,
        i18n.locale().is_rtl(),
    );
    let manage_target = props.controller.clone();
    let manage_memory_btn = ui::Button::new(
        "open-local-memory-management",
        i18n.t("memory.manage_entry"),
    )
    .secondary()
    .size(ui::ControlSize::Small)
    .icon(ui::icons::book().size(px(14.)))
    .on_click(move |_event, _window, cx| {
        manage_target.update(cx, |_, cx| {
            PersonalizationController::request_open_memory_management(cx);
        });
    });
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(4.))
                        .child(
                            ui::FilterTabs::new(
                                "personal-tabs",
                                i18n.t("more.personal"),
                            )
                            .child(
                                tab_button(
                                    props,
                                    active_tab,
                                    Tab::Profile,
                                    "more-tab-profile",
                                    "more.profile",
                                )
                                .mr(px(20.)),
                            )
                            .child(tab_button(
                                props,
                                active_tab,
                                Tab::Knowledge,
                                "more-tab-knowledge",
                                "more.knowledge",
                            ))
                            .w_auto(),
                        )
                        .child(help.mt(px(2.))),
                )
                .child(div().pb(px(6.)).child(manage_memory_btn)),
        )
        .child(ui::h_divider())
}

fn tab_button(
    props: &PersonalizationPageProps<'_>,
    active_tab: Tab,
    tab: Tab,
    id: &'static str,
    label_key: &'static str,
) -> ui::InteractiveDiv {
    let selected = active_tab == tab;
    let label = props.i18n.t(label_key);
    let theme = props.theme;
    let target = props.controller.clone();
    ui::interactive(id, label.clone(), &theme)
        .role(gpui::Role::Tab)
        .aria_selected(selected)
        .border_0()
        .border_b_2()
        .border_color(if selected {
            theme.selected_ink()
        } else {
            theme.canvas().opacity(0.)
        })
        .pb(px(8.))
        .font(ui::ui_font())
        .text_size(theme.section_title_size())
        .line_height(theme.control_line_height())
        .font_weight(if selected {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .text_color(if selected {
            theme.selected_ink()
        } else {
            theme.muted()
        })
        .hover(move |style| style.text_color(theme.ink()))
        .on_click(move |_event, _window, cx| {
            target.update(cx, |ctrl, cx| ctrl.select_tab(tab, cx));
        })
        .child(label)
}

fn content_column() -> gpui::Div {
    div()
        .w_full()
        .min_w_0()
        .max_w(px(CONTENT_INSET.mul_add(2., CONTENT_WIDTH)))
        .mx_auto()
        .px(px(CONTENT_INSET))
}
