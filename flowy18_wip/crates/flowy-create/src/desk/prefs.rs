//! Studio view pieces. [`super::StudioDesk`] keeps state and events.

use flowy_ui::prelude::*;
use flowy_ui::{
    ControlSize, InteractiveDiv, SegmentedControl, SegmentedOption,
    SelectField, Switch, anchor_trigger, h_divider, interactive, menu, popover,
    scroll_area,
};
use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder, px,
};

use super::{
    ModelOption, OpenModelMenu, PREF_RATIOS, RatioButton, STUDIO_MODEL_MENU,
    StudioDesk, choice_name, frame_icon, model_option, ratio_box,
};
use crate::model::{ModelChoice, StudioAction};

impl StudioDesk {
    pub(super) fn model_bar(&self, cx: &Context<'_, Self>) -> Div {
        let summary = SharedString::from(self.prefs_summary());
        let title = SharedString::from(self.prefs_title());
        let open = self.prefs_open;
        let theme = self.theme;
        let icon_ink = if open { theme.ink() } else { theme.muted() };
        let trigger = interactive("studio-prefs", title, &theme)
            .h(px(32.))
            .px(px(12.))
            .rounded(theme.radius_pill())
            .flex()
            .items_center()
            .gap(px(6.))
            .bg(theme.soft())
            .text_color(icon_ink)
            .cursor_pointer()
            .hover(move |style| style.text_color(theme.ink()))
            .child(
                flowy_ui::icons::sliders_horizontal()
                    .size(px(12.))
                    .flex_none()
                    .text_color(icon_ink),
            )
            .child(
                div()
                    .max_w(px(220.))
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(theme.caption_size())
                    .font_weight(FontWeight::MEDIUM)
                    .child(summary),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.prefs_open = !this.prefs_open;
                if !this.prefs_open {
                    this.open_model_menu = None;
                }
                cx.emit(StudioAction::ModelMenuChanged);
                cx.notify();
            }));
        h_flex().flex_none().items_center().child(anchor_trigger(
            trigger,
            "studio-prefs-anchor",
            &self.ui,
        ))
    }

    pub(super) fn model_popover(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.prefs_open {
            return None;
        }
        let theme = self.theme;
        let caption = self.labels.prefs_customize.clone();
        let body = scroll_area("studio-prefs-scroll", &theme)
            .a11y_label(caption.clone())
            .w_full()
            .max_h_viewport(px(560.))
            .child(self.prefs_body(cx));
        let panel = menu(STUDIO_MODEL_MENU, caption, &theme, &self.ui, cx)
            .w(px(448.))
            .p_0()
            .gap_0()
            .overflow_hidden()
            .child(body);
        Some(popover(
            STUDIO_MODEL_MENU,
            "studio-prefs-anchor",
            panel,
            &self.ui,
            window,
            cx,
            false,
        ))
    }

    pub(super) fn prefs_body(&self, cx: &Context<'_, Self>) -> Div {
        let mut body = v_flex()
            .w_full()
            .px(px(16.))
            .pt(px(16.))
            .pb(px(16.))
            .child(self.prefs_header(cx))
            .child(self.media_tabs(cx));
        if self.snapshot.automatic {
            body = body.child(self.auto_hint());
        }
        body.child(self.ratio_section(cx))
            .child(self.style_section(cx))
            .child(self.model_section(cx))
            .child(self.image_size_section(cx))
            .child(self.planning_section(cx))
    }

    fn style_section(&self, cx: &Context<'_, Self>) -> Div {
        v_flex()
            .w_full()
            .mt(px(16.))
            .gap(px(8.))
            .child(self.prefs_caption(self.labels.style.clone()))
            .child(self.style_control(cx))
    }

    fn image_size_section(&self, cx: &Context<'_, Self>) -> Div {
        self.dim_when_locked(
            v_flex()
                .w_full()
                .mt(px(16.))
                .gap(px(8.))
                .child(self.prefs_caption(self.labels.image_size.clone()))
                .child(self.image_size_row(cx)),
        )
    }

    fn image_size_row(&self, cx: &Context<'_, Self>) -> Div {
        let current = self.snapshot.image_size.to_string();
        let mut row = h_flex().w_full().gap(px(8.)).flex_wrap();
        for size in ["1K", "2K", "4K"] {
            let value = size.to_string();
            let active = current == size;
            row = row.child(
                flowy_ui::filter_chip(
                    SharedString::from(format!("studio-image-size-{size}")),
                    size,
                    active,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        if this.snapshot.automatic {
                            return;
                        }
                        cx.emit(StudioAction::PickImageSize(value.clone()));
                    },
                )),
            );
        }
        row
    }

    pub(super) fn prefs_summary(&self) -> String {
        if self.snapshot.automatic {
            return self.labels.prefs_auto.to_string();
        }
        let ratio = self.ratio_text();
        if self.image_kind() {
            format!("{ratio} · {}", self.short_model(OpenModelMenu::Image))
        } else {
            format!("{ratio} · {}", self.resolution_label())
        }
    }

    pub(super) fn prefs_title(&self) -> String {
        if self.snapshot.automatic {
            return self.labels.prefs_auto.to_string();
        }
        let kind = if self.image_kind() {
            self.labels.prefs_image.to_string()
        } else {
            self.labels.prefs_video.to_string()
        };
        let tail = if self.image_kind() {
            self.short_model(OpenModelMenu::Image)
        } else {
            self.resolution_label()
        };
        format!("{kind} · {} · {tail}", self.ratio_text())
    }

    pub(super) fn image_kind(&self) -> bool {
        self.snapshot.media_kind.as_ref() == "image"
    }

    pub(super) fn ratio_text(&self) -> String {
        if self.snapshot.smart_aspect {
            self.labels.prefs_smart.to_string()
        } else {
            self.snapshot.aspect.to_string()
        }
    }

    pub(super) fn resolution_label(&self) -> String {
        self.snapshot.video_resolution.to_string().to_uppercase()
    }

    pub(super) fn short_model(&self, menu: OpenModelMenu) -> String {
        let (choices, selected) = self.model_rows(menu);
        let Some(choice) = choices
            .iter()
            .find(|choice| choice.id.as_ref() == selected.as_ref())
        else {
            return self.labels.prefs_none.to_string();
        };
        let name = choice_name(choice);
        let mut chars = name.chars();
        let head: String = chars.by_ref().take(12).collect();
        if name.chars().count() > 14 {
            format!("{head}…")
        } else if name.is_empty() {
            self.labels.prefs_none.to_string()
        } else {
            name
        }
    }

    pub(super) fn prefs_header(&self, cx: &Context<'_, Self>) -> Div {
        let on = self.snapshot.automatic;
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .text_size(self.theme.helper_size())
                    .text_color(self.theme.muted())
                    .child(self.labels.prefs_auto.clone()),
            )
            .child(
                Switch::new(
                    "studio-prefs-auto",
                    self.labels.prefs_auto.clone(),
                    on,
                )
                .theme(self.theme)
                .on_change(cx.listener(
                    |_this, value: &bool, _, cx| {
                        cx.emit(StudioAction::SetAutomatic(*value));
                    },
                )),
            )
    }

    pub(super) fn media_tabs(&self, cx: &Context<'_, Self>) -> Div {
        let image = self.image_kind();
        h_flex().w_full().mt(px(16.)).child(
            SegmentedControl::new("studio-media-kind", &self.theme)
                .option(
                    SegmentedOption::new(
                        "studio-media-image",
                        self.labels.prefs_image.clone(),
                    )
                    .selected(image)
                    .on_click(cx.listener(
                        |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::PickMediaKind(
                                "image".to_string(),
                            ));
                        },
                    )),
                )
                .option(
                    SegmentedOption::new(
                        "studio-media-video",
                        self.labels.prefs_video.clone(),
                    )
                    .selected(!image)
                    .on_click(cx.listener(
                        |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::PickMediaKind(
                                "video".to_string(),
                            ));
                        },
                    )),
                ),
        )
    }

    pub(super) fn auto_hint(&self) -> Div {
        div()
            .mt(px(12.))
            .px(px(12.))
            .py(px(8.))
            .rounded(self.theme.radius_card())
            .bg(self.theme.soft())
            .text_size(self.theme.helper_size())
            .line_height(px(18.))
            .text_color(self.theme.muted())
            .child(self.labels.prefs_hint.clone())
    }

    pub(super) fn ratio_section(&self, cx: &Context<'_, Self>) -> Div {
        self.dim_when_locked(
            v_flex()
                .w_full()
                .mt(px(16.))
                .gap(px(8.))
                .child(self.prefs_caption(self.labels.prefs_aspect.clone()))
                .child(self.ratio_grid(cx)),
        )
    }

    pub(super) fn model_section(&self, cx: &Context<'_, Self>) -> Div {
        let image = self.image_kind();
        let menu = if image {
            OpenModelMenu::Image
        } else {
            OpenModelMenu::Video
        };
        let caption = if image {
            self.labels.image_model.clone()
        } else {
            self.labels.prefs_model_resolution.clone()
        };
        self.dim_when_locked(
            v_flex()
                .w_full()
                .mt(px(16.))
                .gap(px(8.))
                .child(h_divider().theme(self.theme))
                .child(self.prefs_caption(caption))
                .child(self.model_stack(menu, cx)),
        )
    }

    pub(super) fn planning_section(&self, cx: &Context<'_, Self>) -> Div {
        let open = self.open_model_menu == Some(OpenModelMenu::Text);
        self.dim_when_locked(
            v_flex()
                .w_full()
                .mt(px(16.))
                .gap(px(8.))
                .child(h_divider().theme(self.theme))
                .child(self.prefs_caption(self.labels.prefs_planning.clone()))
                .child(self.model_select(OpenModelMenu::Text, cx))
                .when(open, |column| {
                    column.child(self.model_menu_rows(OpenModelMenu::Text, cx))
                }),
        )
    }

    pub(super) fn prefs_caption(&self, text: SharedString) -> Div {
        div()
            .text_size(self.theme.helper_size())
            .font_weight(FontWeight::MEDIUM)
            .text_color(self.theme.muted())
            .child(text)
    }

    pub(super) fn dim_when_locked(&self, section: Div) -> Div {
        if self.snapshot.automatic {
            section.opacity(0.55)
        } else {
            section
        }
    }

    pub(super) fn ratio_grid(&self, cx: &Context<'_, Self>) -> Div {
        let smart = !self.snapshot.automatic && self.snapshot.smart_aspect;
        let mut grid = h_flex()
            .w_full()
            .p(px(4.))
            .gap(px(2.))
            .rounded(self.theme.radius_card())
            .bg(self.theme.soft())
            .child(self.ratio_button(
                RatioButton {
                    id: "studio-ratio-smart".into(),
                    label: self.labels.prefs_smart.clone(),
                    width: 18.0,
                    height: 18.0,
                    active: smart,
                    pick: StudioAction::PickSmartAspect,
                },
                cx,
            ));
        for ratio in PREF_RATIOS {
            let active = !self.snapshot.automatic
                && !self.snapshot.smart_aspect
                && self.snapshot.aspect.as_ref() == ratio;
            let (width, height) = ratio_box(ratio);
            let id = ratio.replace(':', "x");
            grid = grid.child(self.ratio_button(
                RatioButton {
                    id: SharedString::from(format!("studio-ratio-{id}")),
                    label: ratio.into(),
                    width,
                    height,
                    active,
                    pick: StudioAction::PickAspect(ratio.to_string()),
                },
                cx,
            ));
        }
        grid
    }

    pub(super) fn ratio_button(
        &self,
        button: RatioButton,
        cx: &Context<'_, Self>,
    ) -> InteractiveDiv {
        let RatioButton {
            id,
            label,
            width,
            height,
            active,
            pick,
        } = button;
        let theme = self.theme;
        let ink = if active {
            theme.selected_ink()
        } else {
            theme.muted()
        };
        let locked = self.snapshot.automatic;
        interactive(id, label.clone(), &theme)
            .flex_1()
            .min_w_0()
            .h(px(60.))
            .px(px(2.))
            .rounded(self.theme.radius_card())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .font(flowy_ui::ui_font())
            .text_size(self.theme.helper_size())
            .text_color(ink)
            .when(active, |button| button.bg(theme.selected_bg()))
            .when(!locked, |button| {
                let hover = if active {
                    theme.selected_bg()
                } else {
                    theme.hover_bg()
                };
                button.cursor_pointer().hover(move |style| style.bg(hover))
            })
            .child(frame_icon(width, height, ink))
            .child(
                div()
                    .max_w_full()
                    .whitespace_nowrap()
                    .truncate()
                    .child(label),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if this.snapshot.automatic {
                    return;
                }
                cx.emit(pick.clone());
            }))
    }

    pub(super) fn model_stack(
        &self,
        menu: OpenModelMenu,
        cx: &Context<'_, Self>,
    ) -> Div {
        let open = self.open_model_menu == Some(menu);
        v_flex()
            .w_full()
            .gap(px(8.))
            .p(px(8.))
            .rounded(self.theme.radius_card())
            .bg(self.theme.soft())
            .child(self.model_select(menu, cx))
            .when(open, |stack| stack.child(self.model_menu_rows(menu, cx)))
            .when(menu == OpenModelMenu::Video, |stack| {
                stack.child(self.resolution_row(cx))
            })
    }

    pub(super) fn model_select(
        &self,
        menu: OpenModelMenu,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let (value, empty) = self.model_value(menu);
        SelectField::new(
            SharedString::from(format!("studio-{}-model", menu.key())),
            self.model_caption(menu),
            value,
        )
        .full_width()
        .size(ControlSize::Small)
        .expanded(self.open_model_menu == Some(menu))
        .disabled(self.snapshot.automatic || empty)
        .theme(self.theme)
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if this.snapshot.automatic || this.model_rows(menu).0.is_empty() {
                return;
            }
            this.open_model_menu = if this.open_model_menu == Some(menu) {
                None
            } else {
                Some(menu)
            };
            cx.notify();
        }))
    }

    const fn model_rows(
        &self,
        menu: OpenModelMenu,
    ) -> (&[ModelChoice], &SharedString) {
        let account = &self.snapshot.account;
        match menu {
            OpenModelMenu::Text => {
                (account.text_choices.as_slice(), &account.text_model)
            }
            OpenModelMenu::Image => {
                (account.image_choices.as_slice(), &account.image_model)
            }
            OpenModelMenu::Video => {
                (account.video_choices.as_slice(), &account.video_model)
            }
        }
    }

    pub(super) fn model_caption(&self, menu: OpenModelMenu) -> SharedString {
        match menu {
            OpenModelMenu::Text => self.labels.prefs_planning.clone(),
            OpenModelMenu::Image => self.labels.image_model.clone(),
            OpenModelMenu::Video => self.labels.video_model.clone(),
        }
    }

    pub(super) fn model_value(
        &self,
        menu: OpenModelMenu,
    ) -> (SharedString, bool) {
        let (choices, selected) = self.model_rows(menu);
        let empty = choices.is_empty();
        let value = choices
            .iter()
            .find(|choice| choice.id.as_ref() == selected.as_ref())
            .map_or_else(
                || {
                    if empty {
                        if self.snapshot.account.signed_in {
                            self.labels.model_empty.clone()
                        } else {
                            self.labels.sign_in.clone()
                        }
                    } else {
                        self.labels.model_pick.clone()
                    }
                },
                |choice| choice_name(choice).into(),
            );
        (value, empty)
    }

    pub(super) fn model_menu_rows(
        &self,
        menu: OpenModelMenu,
        cx: &Context<'_, Self>,
    ) -> Div {
        let (choices, selected) = self.model_rows(menu);
        let theme = self.theme;
        let mut rows = v_flex().w_full().gap(px(2.));
        for (index, choice) in choices.iter().enumerate() {
            let id = choice.id.to_string();
            let locked = choice.locked;
            let current = choice.id.as_ref() == selected.as_ref();
            rows = rows.child(model_option(
                ModelOption {
                    id: SharedString::from(format!(
                        "studio-{}-model-option-{index}",
                        menu.key()
                    )),
                    name: choice_name(choice).into(),
                    detail: choice.detail.clone(),
                    badge: choice.badge.clone(),
                    current,
                    muted: locked,
                },
                theme,
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_model_menu = None;
                    if locked && menu != OpenModelMenu::Text {
                        cx.notify();
                        return;
                    }
                    match menu {
                        OpenModelMenu::Text => {
                            cx.emit(StudioAction::PickTextModel(id.clone()));
                        }
                        OpenModelMenu::Image => {
                            cx.emit(StudioAction::PickImageModel(id.clone()));
                        }
                        OpenModelMenu::Video => {
                            cx.emit(StudioAction::PickVideoModel(id.clone()));
                        }
                    }
                }),
            ));
        }
        rows
    }

    pub(super) fn resolution_row(&self, cx: &Context<'_, Self>) -> Div {
        let current = self.snapshot.video_resolution.to_string();
        let mut row = h_flex().w_full().gap(px(6.)).flex_wrap();
        for choice in &self.snapshot.video_resolutions {
            let value = choice.to_string();
            let active = value == current;
            let label = SharedString::from(value.to_uppercase());
            row = row.child(self.resolution_pill(value, label, active, cx));
        }
        row
    }

    pub(super) fn resolution_pill(
        &self,
        value: String,
        label: SharedString,
        active: bool,
        cx: &Context<'_, Self>,
    ) -> InteractiveDiv {
        let theme = self.theme;
        let locked = self.snapshot.automatic;
        let border = if active {
            theme.status_active().opacity(0.45)
        } else {
            theme.card()
        };
        let fill = if active {
            theme.status_active().opacity(0.1)
        } else {
            theme.card()
        };
        let ink = if active {
            theme.status_active()
        } else {
            theme.muted()
        };
        interactive(
            SharedString::from(format!("studio-resolution-{value}")),
            label.clone(),
            &theme,
        )
        .min_w(px(64.))
        .h(px(32.))
        .px(px(12.))
        .rounded(theme.radius_control())
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(border)
        .bg(fill)
        .text_color(ink)
        .font(flowy_ui::ui_font())
        .text_size(theme.helper_size())
        .font_weight(FontWeight::MEDIUM)
        .when(!locked && !active, |pill| {
            let hover = theme.ink();
            let line = theme.control_border();
            pill.cursor_pointer()
                .hover(move |style| style.border_color(line).text_color(hover))
        })
        .when(!locked && active, Styled::cursor_pointer)
        .child(label)
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if this.snapshot.automatic
                || this.snapshot.video_resolution.as_ref() == value
            {
                return;
            }
            cx.emit(StudioAction::PickVideoResolution(value.clone()));
        }))
    }
}
