//! In-memory-only local dialogue memory preview state and strip renderer.
//!
//! **DM-16 invariant**: none of these types derive `Serialize` or `Deserialize`,
//! and none of their contents are ever written into `composer_drafts.json`,
//! `PromptSubmission`, history JSONL, clipboard payloads, or tracing logs.

use std::rc::Rc;

use flowy_i18n::I18n;
use flowy_memory::{
    MAX_DIALOGUE_PREVIEW_ITEMS, PreviewItemStatus, PreviewSelectionRef,
};
use flowy_ui as theme;
use gpui::{
    AnyElement, App, FontWeight, IntoElement, Window, div, prelude::*, px,
};

/// Monotonic token pinned when a user selects a local memory preview item.
///
/// Never resets on `clear()` so removing `S1` and re-selecting `S1` while a
/// send is in flight yields a distinct token.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MemoryPreviewToken {
    pub item_id: String,
    pub instance_token: u64,
}

/// Input snapshot supplied when adding one verified full-body memory item to
/// the local preview strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryPreviewDraft {
    pub item_id: String,
    pub row_rev: i64,
    pub scope_label: String,
    pub is_matter_scoped: bool,
    pub title: String,
    pub body: String,
}

/// One currently selected local-only memory preview entry (never serialized).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryPreviewEntry {
    pub item_id: String,
    pub row_rev: i64,
    pub instance_token: u64,
    pub scope_label: String,
    pub is_matter_scoped: bool,
    pub title: String,
    pub body: String,
}

/// Outcome of attempting to add one memory item to [`MemoryPreviewState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryPreviewAddOutcome {
    Added { instance_token: u64 },
    Duplicate,
    LimitReached,
}

/// Summary of applying one `resolve_dialogue_preview` snapshot against the
/// live in-memory selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryPreviewRevalidationReport {
    pub updated_count: usize,
    pub removed_count: usize,
    pub changed: bool,
}

/// Pure in-memory container holding up to [`MAX_DIALOGUE_PREVIEW_ITEMS`] (5)
/// deduplicated local preview entries with monotonic per-add instance tokens.
#[derive(Debug)]
pub struct MemoryPreviewState {
    entries: Vec<MemoryPreviewEntry>,
    next_instance_token: u64,
}

impl Default for MemoryPreviewState {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            next_instance_token: 1,
        }
    }
}

impl MemoryPreviewState {
    #[must_use]
    pub fn entries(&self) -> &[MemoryPreviewEntry] {
        &self.entries
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn contains(&self, item_id: &str) -> bool {
        self.entries.iter().any(|entry| entry.item_id == item_id)
    }

    pub fn add(
        &mut self,
        draft: MemoryPreviewDraft,
    ) -> MemoryPreviewAddOutcome {
        if self.contains(&draft.item_id) {
            return MemoryPreviewAddOutcome::Duplicate;
        }
        if self.entries.len() >= MAX_DIALOGUE_PREVIEW_ITEMS {
            return MemoryPreviewAddOutcome::LimitReached;
        }
        let token = self.next_instance_token;
        self.next_instance_token =
            self.next_instance_token.wrapping_add(1).max(1);
        self.entries.push(MemoryPreviewEntry {
            item_id: draft.item_id,
            row_rev: draft.row_rev,
            instance_token: token,
            scope_label: draft.scope_label,
            is_matter_scoped: draft.is_matter_scoped,
            title: draft.title,
            body: draft.body,
        });
        MemoryPreviewAddOutcome::Added {
            instance_token: token,
        }
    }

    pub fn remove(&mut self, item_id: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.item_id != item_id);
        self.entries.len() != before
    }

    /// Clears all selected entries without resetting the monotonic token
    /// counter, so later re-selections can never collide with prior tokens.
    pub fn clear(&mut self) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        self.entries.clear();
        true
    }

    #[must_use]
    pub fn snapshot_tokens(&self) -> Vec<MemoryPreviewToken> {
        self.entries
            .iter()
            .map(|entry| MemoryPreviewToken {
                item_id: entry.item_id.clone(),
                instance_token: entry.instance_token,
            })
            .collect()
    }

    #[must_use]
    pub fn selection_refs(&self) -> Vec<PreviewSelectionRef> {
        self.entries
            .iter()
            .map(|entry| PreviewSelectionRef {
                item_id: entry.item_id.clone(),
                expected_rev: entry.row_rev,
            })
            .collect()
    }

    /// Removes ONLY entries whose exact `(item_id, instance_token)` appears in
    /// `snapshotted`. Newly added or remove-then-reselected entries survive.
    pub fn retain_not_in_tokens(
        &mut self,
        snapshotted: &[MemoryPreviewToken],
    ) -> bool {
        if snapshotted.is_empty() || self.entries.is_empty() {
            return false;
        }
        let before = self.entries.len();
        self.entries.retain(|entry| {
            !snapshotted.iter().any(|token| {
                token.item_id == entry.item_id
                    && token.instance_token == entry.instance_token
            })
        });
        self.entries.len() != before
    }

    /// Reconciles live entries against a `resolve_dialogue_preview` result,
    /// fenced strictly to the `checked` `(item_id, instance_token)` snapshot so
    /// a freshly re-selected entry is never dropped by a stale resolution.
    pub fn apply_revalidation(
        &mut self,
        checked: &[MemoryPreviewToken],
        resolutions: &[PreviewItemStatus],
    ) -> MemoryPreviewRevalidationReport {
        if checked.is_empty() || self.entries.is_empty() {
            return MemoryPreviewRevalidationReport::default();
        }
        let mut updated_count = 0usize;
        let mut removed_count = 0usize;
        let before = self.entries.len();
        self.entries.retain(|entry| {
            let was_checked = checked.iter().any(|token| {
                token.item_id == entry.item_id
                    && token.instance_token == entry.instance_token
            });
            if !was_checked {
                return true;
            }
            let status = resolutions.iter().find(|status| match status {
                PreviewItemStatus::Valid(item) => item.id == entry.item_id,
                PreviewItemStatus::Updated { item_id, .. }
                | PreviewItemStatus::Unavailable { item_id } => {
                    item_id == &entry.item_id
                }
            });
            match status {
                Some(PreviewItemStatus::Valid(item))
                    if item.row_rev == entry.row_rev =>
                {
                    true
                }
                Some(
                    PreviewItemStatus::Valid(_)
                    | PreviewItemStatus::Updated { .. },
                ) => {
                    updated_count += 1;
                    false
                }
                Some(PreviewItemStatus::Unavailable { .. }) => {
                    removed_count += 1;
                    false
                }
                None => true,
            }
        });
        MemoryPreviewRevalidationReport {
            updated_count,
            removed_count,
            changed: self.entries.len() != before,
        }
    }
}

pub type OnRemoveMemoryPreview = Rc<dyn Fn(&str, &mut Window, &mut App)>;
pub type OnDismissMemoryPreviewNotice = Rc<dyn Fn(&mut Window, &mut App)>;
pub type OnSendWithMemory = Rc<dyn Fn(&mut Window, &mut App)>;

/// Renders the local-only memory preview strip inside `composer-card`.
///
/// Shows explicit `仅本机预览，模型看不到` framing, removable chips, optional
/// inline notice, an optional explicit `本次附带并发送` button (keeping the main
/// send path 100% zero-memory), and a scrollable full-body list (never truncated).
pub fn memory_preview_strip(
    entries: &[MemoryPreviewEntry],
    notice_key: Option<&'static str>,
    palette: theme::ResolvedTheme,
    i18n: &I18n,
    on_remove: OnRemoveMemoryPreview,
    on_dismiss_notice: OnDismissMemoryPreviewNotice,
    send_with_memory: Option<(bool, OnSendWithMemory)>,
) -> Option<AnyElement> {
    if entries.is_empty() && notice_key.is_none() {
        return None;
    }

    let mut container = div()
        .id("composer-memory-preview")
        .debug_selector(|| "composer-memory-preview".to_owned())
        .w_full()
        .min_w_0()
        .rounded(palette.radius_control())
        .border_1()
        .border_color(palette.control_border())
        .bg(palette.soft().opacity(0.55))
        .p(palette.space(8.))
        .flex()
        .flex_col()
        .gap(palette.space(6.));

    if let Some(key) = notice_key {
        let message = i18n.t(key);
        let dismiss_label = i18n.t("ui.close");
        let dismiss_cb = Rc::clone(&on_dismiss_notice);
        container = container.child(
            theme::Notice::new(
                "composer-memory-preview-notice",
                message.clone(),
            )
            .bordered()
            .aria_label(message)
            .debug_selector("composer-memory-preview-notice")
            .icon(
                theme::icons::info()
                    .size(px(13.))
                    .text_color(palette.muted()),
            )
            .trailing(
                theme::interactive(
                    "composer-memory-preview-notice-dismiss",
                    dismiss_label,
                    &palette,
                )
                .size(px(20.))
                .rounded(palette.radius_pill())
                .flex()
                .items_center()
                .justify_center()
                .text_color(palette.muted())
                .cursor_pointer()
                .hover(move |s| {
                    s.bg(palette.dock_hover()).text_color(palette.ink())
                })
                .child(theme::icons::x().size(px(11.)))
                .on_click(move |_, window, cx| {
                    dismiss_cb(window, cx);
                }),
            )
            .theme(palette),
        );
    }

    if entries.is_empty() {
        return Some(container.into_any_element());
    }

    let count_str = entries.len().to_string();
    let max_str = MAX_DIALOGUE_PREVIEW_ITEMS.to_string();
    let count_label = i18n.tf(
        "memory.preview_count",
        &[("count", count_str.as_str()), ("max", max_str.as_str())],
    );
    let local_only_label = i18n.t("memory.preview_local_only");

    let header = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(palette.space(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(5.))
                .font(theme::ui_font())
                .text_size(palette.caption_size())
                .text_color(palette.muted())
                .child(
                    theme::icons::eye_off()
                        .size(px(12.))
                        .flex_none()
                        .text_color(palette.muted()),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(local_only_label),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .font(theme::ui_font())
                        .text_size(palette.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.muted())
                        .child(count_label),
                )
                .when_some(send_with_memory, |row, (disabled, on_send)| {
                    let label = i18n.t("memory.qa_send_with_memory");
                    let colors = palette
                        .control_colors(theme::ControlVariant::Secondary);
                    let hover = colors.hover;
                    let hover_border = colors.hover_border;
                    row.child(
                        theme::button(
                            "composer-send-with-memory",
                            label.clone(),
                            disabled,
                            &palette,
                            move |_, window, cx| {
                                cx.stop_propagation();
                                on_send(window, cx);
                            },
                        )
                        .debug_selector(|| {
                            "composer-send-with-memory".to_owned()
                        })
                        .h(px(22.))
                        .px(px(8.))
                        .rounded(palette.radius_control())
                        .border_1()
                        .border_color(colors.border)
                        .bg(colors.background)
                        .font(theme::ui_font())
                        .text_size(palette.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colors.foreground)
                        .flex()
                        .items_center()
                        .justify_center()
                        .whitespace_nowrap()
                        .when(disabled, |el| el.opacity(0.5))
                        .when(!disabled, move |el| {
                            el.hover(move |s| {
                                s.bg(hover).border_color(hover_border)
                            })
                        })
                        .child(label),
                    )
                }),
        );

    let mut chips = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(5.));
    for entry in entries {
        let remove_cb = Rc::clone(&on_remove);
        let item_id = entry.item_id.clone();
        let chip_label = if entry.title.is_empty() {
            entry.scope_label.clone()
        } else {
            format!("{} · {}", entry.scope_label, entry.title)
        };
        let remove_a11y = i18n.tf(
            "memory.preview_remove_item",
            &[("title", chip_label.as_str())],
        );
        chips = chips.child(
            div()
                .id(("composer-memory-chip", entry.instance_token))
                .debug_selector({
                    let id = entry.item_id.clone();
                    move || format!("composer-memory-chip-{id}")
                })
                .max_w(px(260.))
                .h(px(24.))
                .pl(px(8.))
                .pr(px(3.))
                .rounded(palette.radius_control())
                .border_1()
                .border_color(palette.control_border())
                .bg(palette.card())
                .flex()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .font(theme::ui_font())
                        .text_size(palette.caption_size())
                        .text_color(palette.ink())
                        .child(chip_label),
                )
                .child(
                    theme::interactive(
                        ("composer-memory-chip-rm", entry.instance_token),
                        remove_a11y,
                        &palette,
                    )
                    .size(px(18.))
                    .flex_none()
                    .rounded(palette.radius_pill())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(palette.muted())
                    .cursor_pointer()
                    .hover(move |s| {
                        s.bg(palette.dock_hover()).text_color(palette.ink())
                    })
                    .child(theme::icons::x().size(px(10.)))
                    .on_click(move |_, window, cx| {
                        remove_cb(&item_id, window, cx);
                    }),
                ),
        );
    }

    let mut body_list =
        theme::scroll_area("composer-memory-preview-scroll", &palette)
            .a11y_label(i18n.t("a11y.scroll_composer_memory_preview"))
            .debug_selector(|| "composer-memory-preview-scroll".to_owned())
            .max_h_viewport(px(160.))
            .contain_scroll()
            .viewport_style(move |vp| vp.flex().flex_col().gap(px(6.)));

    for entry in entries {
        let remove_cb = Rc::clone(&on_remove);
        let item_id = entry.item_id.clone();
        let display_title = if entry.title.is_empty() {
            i18n.t("memory.untitled_item")
        } else {
            entry.title.clone()
        };
        let remove_a11y = i18n.tf(
            "memory.preview_remove_item",
            &[("title", display_title.as_str())],
        );
        body_list = body_list.child(
            div()
                .id(("composer-memory-card", entry.instance_token))
                .debug_selector({
                    let id = entry.item_id.clone();
                    move || format!("composer-memory-card-{id}")
                })
                .w_full()
                .min_w_0()
                .rounded(palette.radius_control())
                .border_1()
                .border_color(palette.control_border())
                .bg(palette.card())
                .px(palette.space(10.))
                .py(palette.space(8.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex_none()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(if entry.is_matter_scoped {
                                            palette.status_active_bg()
                                        } else {
                                            palette.soft()
                                        })
                                        .font(theme::ui_font())
                                        .text_size(palette.caption_size())
                                        .text_color(if entry.is_matter_scoped {
                                            palette.status_active()
                                        } else {
                                            palette.muted()
                                        })
                                        .child(entry.scope_label.clone()),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .font(theme::ui_font())
                                        .text_size(palette.helper_size())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.ink())
                                        .child(display_title),
                                ),
                        )
                        .child(
                            theme::interactive(
                                (
                                    "composer-memory-card-rm",
                                    entry.instance_token,
                                ),
                                remove_a11y,
                                &palette,
                            )
                            .size(px(20.))
                            .flex_none()
                            .rounded(palette.radius_pill())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(palette.muted())
                            .cursor_pointer()
                            .hover(move |s| {
                                s.bg(palette.dock_hover())
                                    .text_color(palette.ink())
                            })
                            .child(theme::icons::x().size(px(11.)))
                            .on_click(
                                move |_, window, cx| {
                                    remove_cb(&item_id, window, cx);
                                },
                            ),
                        ),
                )
                .child(
                    // Full, untruncated body inside the scrollable viewport.
                    div()
                        .w_full()
                        .min_w_0()
                        .font(theme::ui_font())
                        .text_size(palette.helper_size())
                        .line_height(palette.multiline_line_height())
                        .text_color(palette.ink())
                        .whitespace_normal()
                        .child(entry.body.clone()),
                ),
        );
    }

    Some(
        container
            .child(header)
            .child(chips)
            .child(body_list)
            .into_any_element(),
    )
}
