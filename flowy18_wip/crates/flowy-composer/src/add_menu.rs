//! Unified `+` composer popover with a fixed scrollbar-free Root menu
//! and an in-place `Skills` sub-page (`AddMenuPage::Root | Skills`).

use std::sync::Arc;

use flowy_agent::{MAX_SKILL_INVOCATIONS, SkillInvocationRef};
use flowy_i18n::I18n;
use flowy_studio_ports::SkillChip;
use flowy_ui as ui;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, ElementId, FontWeight, IntoElement, Rgba,
    Window, div, prelude::*, px,
};

const ADD_MENU_WIDTH_PX: f32 = 256.0;

/// Active sub-page inside [`AddMenuPopover`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AddMenuPage {
    #[default]
    Root,
    Skills,
}

/// Action dispatched when the user activates an entry in [`AddMenuPopover`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddMenuAction {
    PickLocalFiles,
    OpenWorkspacePicker,
    OpenMentionContext,
    OpenMemoryPicker,
    CloseMemoryPicker,
    OpenSkillsPage,
    BackToRoot,
    MountSkill(SkillInvocationRef),
    ToggleSemanticVerify,
}

struct AddMenuRowSpec {
    id: ElementId,
    icon: ui::icons::Icon,
    icon_color: Rgba,
    title: String,
    subtitle: Option<String>,
    a11y_label: Option<String>,
    selected: bool,
    trailing: Option<AnyElement>,
}

/// Shared callback type emitted when an item in [`AddMenuPopover`] is activated.
pub type AddMenuActionHandler =
    Arc<dyn Fn(AddMenuAction, &mut Window, &mut App)>;

/// Pure declarative `+` popover component for the unified composer.
#[derive(IntoElement)]
pub struct AddMenuPopover {
    page: AddMenuPage,
    max_height_px: f32,
    i18n: I18n,
    installed_skills: Vec<SkillChip>,
    mounted_skill_ids: Vec<String>,
    verify_enabled: bool,
    memory_count: Option<usize>,
    memory_open: bool,
    workspace_picker: bool,
    on_action: AddMenuActionHandler,
}

impl std::fmt::Debug for AddMenuPopover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddMenuPopover")
            .field("page", &self.page)
            .field("max_height_px", &self.max_height_px)
            .field("installed_skills_len", &self.installed_skills.len())
            .field("mounted_skill_ids_len", &self.mounted_skill_ids.len())
            .field("verify_enabled", &self.verify_enabled)
            .finish_non_exhaustive()
    }
}

impl AddMenuPopover {
    #[must_use]
    pub const fn new(
        page: AddMenuPage,
        max_height_px: f32,
        i18n: I18n,
        installed_skills: Vec<SkillChip>,
        mounted_skill_ids: Vec<String>,
        verify_enabled: bool,
        on_action: AddMenuActionHandler,
    ) -> Self {
        Self {
            page,
            max_height_px,
            i18n,
            installed_skills,
            mounted_skill_ids,
            verify_enabled,
            memory_count: None,
            memory_open: false,
            workspace_picker: false,
            on_action,
        }
    }

    #[must_use]
    pub const fn with_memory_picker(
        mut self,
        count: Option<usize>,
        open: bool,
    ) -> Self {
        self.memory_count = count;
        self.memory_open = open;
        self
    }

    #[must_use]
    pub const fn with_workspace_picker(mut self, visible: bool) -> Self {
        self.workspace_picker = visible;
        self
    }

    fn workspace_row(
        &self,
        theme: ui::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        let on_action = Arc::clone(&self.on_action);
        div()
            .id("composer-workspace-entry")
            .debug_selector(|| "composer-add-workspace".to_owned())
            .child(choice_row(
                theme,
                AddMenuRowSpec {
                    id: "composer-add-workspace".into(),
                    icon: ui::icons::folder_plus(),
                    icon_color: theme.muted(),
                    title: self.i18n.t("composer.choose_folder"),
                    subtitle: None,
                    a11y_label: None,
                    selected: false,
                    trailing: None,
                },
                move |_, window, cx| {
                    on_action(AddMenuAction::OpenWorkspacePicker, window, cx);
                },
            ))
    }

    fn memory_row(
        &self,
        theme: ui::ResolvedTheme,
        count: usize,
    ) -> impl IntoElement + use<> {
        let on_memory = Arc::clone(&self.on_action);
        let mut title = self.i18n.t("memory.pick_button");
        if count > 0 {
            title = format!(
                "{title} ({count}/{})",
                flowy_memory::MAX_DIALOGUE_PREVIEW_ITEMS
            );
        }
        let on_hover = Arc::clone(&self.on_action);
        div()
            .id("composer-memory-entry")
            .rounded(theme.radius_control())
            .when(self.memory_open, |row| row.bg(theme.selected_bg()))
            .on_hover(move |hovered, window, cx| {
                if *hovered {
                    on_hover(AddMenuAction::OpenMemoryPicker, window, cx);
                }
            })
            .debug_selector(|| "composer-memory-trigger".to_owned())
            .child(choice_row(
                theme,
                AddMenuRowSpec {
                    id: "composer-add-memory".into(),
                    icon: ui::icons::book(),
                    icon_color: theme.muted(),
                    title,
                    subtitle: None,
                    a11y_label: None,
                    selected: false,
                    trailing: Some(
                        ui::icons::chevron_right()
                            .size(px(12.))
                            .text_color(theme.muted())
                            .into_any_element(),
                    ),
                },
                move |_, window, cx| {
                    (on_memory)(AddMenuAction::OpenMemoryPicker, window, cx);
                },
            ))
    }

    fn root_page(&self, theme: ui::ResolvedTheme) -> impl IntoElement + use<> {
        let pad = theme.space(6.0);
        let on_files = Arc::clone(&self.on_action);
        let files_row = choice_row(
            theme,
            AddMenuRowSpec {
                id: "composer-add-local-files".into(),
                icon: ui::icons::paperclip(),
                icon_color: theme.muted(),
                title: self.i18n.t("composer.add_local_files"),
                subtitle: None,
                a11y_label: None,
                selected: false,
                trailing: None,
            },
            move |_, window, cx| {
                (on_files)(AddMenuAction::PickLocalFiles, window, cx);
            },
        );
        let on_mention = Arc::clone(&self.on_action);
        let mention_row = choice_row(
            theme,
            AddMenuRowSpec {
                id: "composer-add-mention-context".into(),
                icon: ui::icons::file_text(),
                icon_color: theme.muted(),
                title: self.i18n.t("composer.add_mention_context"),
                subtitle: None,
                a11y_label: None,
                selected: false,
                trailing: Some(key_hint("@", theme).into_any_element()),
            },
            move |_, window, cx| {
                (on_mention)(AddMenuAction::OpenMentionContext, window, cx);
            },
        );

        let mounted_count = self.mounted_skill_ids.len();
        let skills_trailing = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(key_hint("/", theme))
            .child(
                div()
                    .font(ui::ui_font())
                    .text_size(theme.caption_size())
                    .text_color(if mounted_count > 0 {
                        theme.status_active()
                    } else {
                        theme.muted()
                    })
                    .child(format!("{mounted_count}/{MAX_SKILL_INVOCATIONS}")),
            )
            .child(
                ui::icons::chevron_right()
                    .size(px(12.))
                    .text_color(theme.muted()),
            )
            .into_any_element();
        let on_skills = Arc::clone(&self.on_action);
        let skills_row = choice_row(
            theme,
            AddMenuRowSpec {
                id: "composer-add-skills-entry".into(),
                icon: ui::icons::sparkles(),
                icon_color: if mounted_count > 0 {
                    theme.status_active()
                } else {
                    theme.muted()
                },
                title: self.i18n.t("composer.add_skills_entry"),
                subtitle: None,
                a11y_label: None,
                selected: false,
                trailing: Some(skills_trailing),
            },
            move |_, window, cx| {
                (on_skills)(AddMenuAction::OpenSkillsPage, window, cx);
            },
        );

        let connectors_row = self.connectors_placeholder_row(theme);
        let verify_row = self.semantic_verify_row(theme);
        let siblings = |id: &'static str| {
            let on_action = Arc::clone(&self.on_action);
            div().id(id).flex().flex_col().gap(px(2.)).on_hover(
                move |hovered, window, cx| {
                    if *hovered {
                        on_action(AddMenuAction::CloseMemoryPicker, window, cx);
                    }
                },
            )
        };

        div()
            .id("composer-add-menu-root")
            .debug_selector(|| "composer-add-menu-root".to_owned())
            .w_full()
            .p(pad)
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                siblings("add-context-rows")
                    .child(files_row)
                    .when(self.workspace_picker, |rows| {
                        rows.child(self.workspace_row(theme))
                    })
                    .child(mention_row),
            )
            .children(
                self.memory_count.map(|count| self.memory_row(theme, count)),
            )
            .child(
                siblings("add-tool-rows")
                    .child(skills_row)
                    .child(connectors_row)
                    .child(div().my(px(2.)).child(ui::h_divider()))
                    .child(verify_row),
            )
    }

    fn skills_page(
        &self,
        theme: ui::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        let pad = theme.space(6.0);
        let soft_bg = theme.hover_bg();
        let mounted_count = self.mounted_skill_ids.len();
        let on_back = Arc::clone(&self.on_action);
        let back_btn = ui::interactive(
            "composer-add-skills-back",
            format!(
                "{} \u{00b7} {}",
                self.i18n.t("chat.back"),
                self.i18n.t("composer.add_skills_entry")
            ),
            &theme,
        )
        .debug_selector(|| "composer-add-skills-back".to_owned())
        .px(px(6.))
        .py(px(4.))
        .rounded(theme.radius_control())
        .cursor_pointer()
        .hover(move |style| style.bg(soft_bg))
        .flex()
        .items_center()
        .gap(px(4.))
        .font(ui::ui_font())
        .text_size(theme.helper_size())
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.ink())
        .child(
            ui::icons::chevron_left()
                .size(px(13.))
                .text_color(theme.muted()),
        )
        .child(self.i18n.t("chat.back"))
        .on_click(move |_, window, cx| {
            (on_back)(AddMenuAction::BackToRoot, window, cx);
        });

        let header = div()
            .w_full()
            .px(pad)
            .py(px(6.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .child(back_btn)
            .child(
                div()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(theme.radius_pill())
                    .bg(theme.soft())
                    .font(ui::ui_font())
                    .text_size(theme.caption_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if mounted_count > 0 {
                        theme.status_active()
                    } else {
                        theme.muted()
                    })
                    .child(format!("{mounted_count}/{MAX_SKILL_INVOCATIONS}")),
            );

        let mut list = div().w_full().flex().flex_col().gap(px(2.));
        if self.installed_skills.is_empty() {
            list = list.child(
                div()
                    .px(theme.space(8.))
                    .py(px(8.))
                    .font(ui::ui_font())
                    .text_size(theme.helper_size())
                    .text_color(theme.muted())
                    .child(ui::selectable::label(
                        self.i18n.t("composer.skill_empty"),
                    )),
            );
        } else {
            for (idx, skill) in self.installed_skills.iter().enumerate() {
                let skill_ref = SkillInvocationRef {
                    skill_id: skill.id.clone(),
                    display_label: skill.title.clone(),
                };
                let selected =
                    self.mounted_skill_ids.iter().any(|id| id == &skill.id);
                let on_mount = Arc::clone(&self.on_action);
                let row = choice_row(
                    theme,
                    AddMenuRowSpec {
                        id: ("skill-opt-item", idx as u64).into(),
                        icon: ui::icons::sparkles(),
                        icon_color: if selected {
                            theme.status_active()
                        } else {
                            theme.muted()
                        },
                        title: skill.title.clone(),
                        subtitle: Some(skill.summary.clone()),
                        a11y_label: None,
                        selected,
                        trailing: None,
                    },
                    move |_, window, cx| {
                        (on_mount)(
                            AddMenuAction::MountSkill(skill_ref.clone()),
                            window,
                            cx,
                        );
                    },
                );
                list = list.child(row);
            }
        }

        let scroll_cap = (self.max_height_px - 44.0).max(96.0);
        div()
            .id("composer-add-menu-skills")
            .debug_selector(|| "composer-add-menu-skills".to_owned())
            .w_full()
            .flex()
            .flex_col()
            .child(header)
            .child(ui::h_divider())
            .child(
                ui::scroll_area("composer-add-menu-scroll", &theme)
                    .a11y_label(self.i18n.t("a11y.scroll_composer_add_menu"))
                    .debug_selector(|| "composer-add-menu-scroll".to_owned())
                    .w_full()
                    .max_h_viewport(px(scroll_cap))
                    .scrollbar_inset(px(6.))
                    .viewport_style(move |s| s.p(pad))
                    .child(list),
            )
    }

    fn connectors_placeholder_row(
        &self,
        theme: ui::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        div()
            .id("composer-add-connectors-row")
            .w_full()
            .px(theme.space(8.))
            .py(px(6.))
            .rounded(theme.radius_control())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .font(ui::ui_font())
            .text_size(theme.helper_size())
            .text_color(theme.muted())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        ui::icons::plug()
                            .size(px(13.))
                            .flex_none()
                            .text_color(theme.muted()),
                    )
                    .child(ui::selectable::label(
                        self.i18n.t("composer.add_connectors_heading"),
                    )),
            )
            .child(
                div()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(theme.radius_pill())
                    .bg(theme.soft())
                    .font(ui::ui_font())
                    .text_size(theme.caption_size())
                    .text_color(theme.muted())
                    .child(ui::selectable::label(
                        self.i18n.t("composer.add_connectors_soon"),
                    )),
            )
    }

    fn semantic_verify_row(&self, theme: ui::ResolvedTheme) -> AnyElement {
        let verify_on = self.verify_enabled;
        let verify_label = self.i18n.t("env.toggle_l3_label");
        let verify_state = if verify_on {
            self.i18n.t("env.state_on")
        } else {
            self.i18n.t("env.state_off")
        };
        let a11y_label = format!("{verify_label} \u{00b7} {verify_state}");
        let status_pill = ui::StatusPill::new(verify_state)
            .tone(if verify_on {
                ui::PillTone::Success
            } else {
                ui::PillTone::Neutral
            })
            .bordered(if verify_on {
                theme.status_verified().opacity(0.45)
            } else {
                theme.control_border()
            })
            .when(verify_on, |pill| {
                pill.leading(
                    ui::icons::check()
                        .size(px(10.))
                        .flex_none()
                        .text_color(theme.status_verified()),
                )
            })
            .gap(px(3.))
            .into_any_element();

        let on_verify = Arc::clone(&self.on_action);
        choice_row(
            theme,
            AddMenuRowSpec {
                id: "composer-add-verify-toggle".into(),
                icon: ui::icons::shield_check(),
                icon_color: if verify_on {
                    theme.status_verified()
                } else {
                    theme.muted()
                },
                a11y_label: Some(a11y_label),
                title: verify_label,
                subtitle: None,
                selected: false,
                trailing: Some(status_pill),
            },
            move |_, window, cx| {
                (on_verify)(AddMenuAction::ToggleSemanticVerify, window, cx);
            },
        )
        .into_any_element()
    }
}

impl RenderOnce for AddMenuPopover {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let body = match self.page {
            AddMenuPage::Root => self.root_page(theme).into_any_element(),
            AddMenuPage::Skills => self.skills_page(theme).into_any_element(),
        };
        div()
            .id("composer-add-menu-panel")
            .w(px(ADD_MENU_WIDTH_PX))
            .rounded(theme.radius_card())
            .bg(theme.card())
            .border_1()
            .border_color(theme.modal_border())
            .shadow_md()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p_0()
            .overflow_hidden()
            .child(body)
    }
}

fn key_hint(
    symbol: &'static str,
    theme: ui::ResolvedTheme,
) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.))
        .rounded(theme.radius_control())
        .bg(theme.soft())
        .font(ui::mono_font())
        .text_size(theme.caption_size())
        .text_color(theme.muted())
        .child(symbol)
}

fn choice_row<T: Fn(&ClickEvent, &mut Window, &mut App) + 'static>(
    theme: ui::ResolvedTheme,
    spec: AddMenuRowSpec,
    on_click: T,
) -> impl IntoElement + use<T> {
    let subtitle = spec.subtitle.filter(|s| !s.is_empty());
    let has_subtitle = subtitle.is_some();
    let a11y_label =
        spec.a11y_label
            .unwrap_or_else(|| match subtitle.as_deref() {
                Some(sub) => format!("{} \u{00b7} {sub}", spec.title),
                None => spec.title.clone(),
            });
    let icon = spec
        .icon
        .size(px(13.))
        .flex_none()
        .text_color(spec.icon_color);
    let soft_bg = theme.hover_bg();

    ui::interactive(spec.id, a11y_label, &theme)
        .w_full()
        .px(theme.space(8.))
        .py(px(6.))
        .rounded(theme.radius_control())
        .cursor_pointer()
        .hover(move |style| style.bg(soft_bg))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon)
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .font(ui::ui_font())
                                .text_size(theme.helper_size())
                                .when(has_subtitle, |el| {
                                    el.font_weight(FontWeight::MEDIUM)
                                })
                                .text_color(theme.ink())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(spec.title),
                        )
                        .when_some(subtitle, |col, sub| {
                            col.child(
                                div()
                                    .font(ui::ui_font())
                                    .text_size(theme.caption_size())
                                    .text_color(theme.muted())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(sub),
                            )
                        }),
                ),
        )
        .when_some(spec.trailing, gpui::ParentElement::child)
        .when(spec.selected, |row| {
            row.child(
                ui::icons::check()
                    .size(px(13.))
                    .flex_none()
                    .text_color(theme.status_active()),
            )
        })
        .on_click(on_click)
}
