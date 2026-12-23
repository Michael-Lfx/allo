//! Studio view pieces. [`super::StudioDesk`] keeps state and events.

use flowy_ui::prelude::*;
use flowy_ui::{
    Button, ControlSize, EmptyState, ModalShell, ModalSize, Title, TitleLevel,
    scroll_area,
};
use gpui::{
    ClickEvent, Context, Div, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window,
    prelude::FluentBuilder, px,
};

use super::StudioDesk;
use crate::model::StudioAction;

impl StudioDesk {
    pub(super) fn shelf(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        let mut body = v_flex()
            .w_full()
            .max_w(px(flowy_ui::PAGE_MAX_WIDTH))
            .p(flowy_ui::PAGE_INSET)
            .gap(px(24.))
            .child(self.shelf_header(cx));
        if let Some(notice) = self.notice_banner() {
            body = body.child(notice);
        }
        body = body.child(self.project_gallery(cx));
        scroll_area("studio-shelf", &self.theme)
            .size_full()
            .child(v_flex().w_full().items_center().child(body))
            .into_any_element()
    }

    fn shelf_header(&self, cx: &Context<'_, Self>) -> Div {
        h_flex()
            .w_full()
            .items_end()
            .justify_between()
            .gap(px(16.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.))
                    .child(
                        Title::new(TitleLevel::Page, self.labels.lead.clone())
                            .id("studio-shelf-title")
                            .theme(self.theme),
                    )
                    .child(
                        flowy_ui::Text::new(
                            flowy_ui::TextRole::Meta,
                            self.labels.guide_shelf.clone(),
                        )
                        .id("studio-shelf-lead")
                        .theme(self.theme),
                    ),
            )
            .when(!self.snapshot.projects.is_empty(), |row| {
                row.child(
                    Button::new(
                        "studio-new-project",
                        self.labels.new_project.clone(),
                    )
                    .primary()
                    .theme(self.theme)
                    .on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.create_open = true;
                            cx.notify();
                        },
                    )),
                )
            })
    }

    fn project_gallery(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        if self.snapshot.projects.is_empty() {
            return v_flex()
                .w_full()
                .items_center()
                .py(px(32.))
                .gap(px(16.))
                .child(
                    EmptyState::new(
                        self.labels.empty_title.clone(),
                        self.labels.empty_body.clone(),
                    )
                    .theme(self.theme),
                )
                .child(
                    Button::new(
                        "studio-new-project-empty",
                        self.labels.new_project.clone(),
                    )
                    .primary()
                    .theme(self.theme)
                    .on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.create_open = true;
                            cx.notify();
                        },
                    )),
                )
                .into_any_element();
        }
        let mut grid = h_flex().w_full().flex_wrap().gap(px(16.)).items_start();
        for project in &self.snapshot.projects {
            grid = grid.child(self.project_cover_card(project, cx));
        }
        grid.into_any_element()
    }

    fn project_cover_card(
        &self,
        project: &crate::model::ProjectCard,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let id = project.id.to_string();
        let open_id = id.clone();
        let talk_id = id.clone();
        let delete_id = id.clone();
        let mut meta = format!(
            "{} · {} · {} {}",
            project.aspect,
            self.style_label(&project.style),
            self.labels.episodes,
            project.episodes,
        );
        if !project.progress.is_empty() {
            meta = format!("{meta} · {}", project.progress);
        }
        if !project.updated.is_empty() {
            meta =
                format!("{meta} · {} {}", self.labels.updated, project.updated);
        }
        let theme = self.theme;
        flowy_ui::interactive(
            SharedString::from(format!("project-{id}")),
            project.title.clone(),
            &theme,
        )
        .w(px(220.))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(8.))
        .overflow_hidden()
        .rounded(theme.radius_card())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.card())
        .cursor_pointer()
        .items_center()
        .child({
            let (width, height) =
                super::chrome::portrait_box(&project.aspect, 280.);
            self.cover_frame(
                &project.cover,
                &project.aspect,
                width.min(204.),
                height,
            )
        })
        .child(
            flowy_ui::Text::new(
                flowy_ui::TextRole::Body,
                project.title.clone(),
            )
            .id(SharedString::from(format!("project-title-{id}")))
            .theme(self.theme)
            .truncate(),
        )
        .child(
            flowy_ui::Text::new(flowy_ui::TextRole::Caption, meta)
                .id(SharedString::from(format!("project-meta-{id}")))
                .theme(self.theme)
                .truncate(),
        )
        .child(self.pill(
            self.status_label(&project.status),
            Self::status_tone(&project.status),
        ))
        .child(
            h_flex()
                .w_full()
                .justify_end()
                .gap(px(8.))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    Button::new(
                        SharedString::from(format!(
                            "studio-project-talk-{talk_id}"
                        )),
                        self.labels.talk.clone(),
                    )
                    .size(ControlSize::Small)
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::Talk(talk_id.clone()));
                        },
                    )),
                )
                .child(
                    Button::new(
                        SharedString::from(format!(
                            "studio-project-delete-{delete_id}"
                        )),
                        self.labels.delete_project.clone(),
                    )
                    .ghost()
                    .size(ControlSize::Small)
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::DeleteProject(
                                delete_id.clone(),
                            ));
                        },
                    )),
                ),
        )
        .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
            cx.emit(StudioAction::OpenProject(open_id.clone()));
        }))
    }

    pub(super) fn create_modal(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.create_open {
            return None;
        }
        let _ = window;
        Some(
            ModalShell::new(
                "studio-create-modal",
                self.labels.new_project.clone(),
            )
            .size(ModalSize::Compact)
            .title(self.labels.new_project.clone())
            .close_button(
                self.labels.cancel.clone(),
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.create_open = false;
                    cx.notify();
                }),
            )
            .body(
                v_flex()
                    .w_full()
                    .gap(px(16.))
                    .child(self.field_block(
                        self.labels.title_hint.clone(),
                        "studio-new-title",
                        self.title.clone(),
                    ))
                    .child(self.choice_block(
                        self.labels.aspect.clone(),
                        "studio-aspect-label",
                        self.aspect_control(cx),
                    )),
            )
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new(
                            "studio-create-cancel",
                            self.labels.cancel.clone(),
                        )
                        .theme(self.theme)
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.create_open = false;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        Button::new(
                            "studio-create-confirm",
                            self.labels.new_project.clone(),
                        )
                        .primary()
                        .theme(self.theme)
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.create_open = false;
                                cx.emit(StudioAction::NewProject);
                                cx.notify();
                            },
                        )),
                    ),
            )
            .render(&self.theme, &self.ui, cx),
        )
    }
}
