//! Top composer attachment tray (`AttachmentTrayState`) with `auto_height_reveal`,
//! `horizontal_flip_row` gap closure, and missing/unsafe attachment guards.

use flowy_agent::AttachmentReference;
use flowy_ui as theme;
use gpui::{
    AnyElement, Context, ElementId, FontWeight, SharedString, Window, div,
    prelude::*, px,
};

use crate::media::{
    ThumbnailFallbackTone, ThumbnailState, ThumbnailTileSpec,
    is_image_attachment, render_thumbnail_tile, supports_raster_thumbnail,
};
use crate::persistence::draft_store::DraftAttachmentRecord;
use crate::state::ComposerEvent;
use crate::view::ComposerView;

const TRAY_CARD_PITCH_PX: f32 = 180.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentTrayItem {
    pub id: String,
    pub attachment: AttachmentReference,
    pub missing_or_unsafe: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AttachmentTrayState {
    items: Vec<AttachmentTrayItem>,
    flip: theme::motion::FlipState,
}

impl AttachmentTrayState {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[must_use]
    pub fn items(&self) -> &[AttachmentTrayItem] {
        &self.items
    }

    #[must_use]
    pub fn has_invalid(&self) -> bool {
        self.items.iter().any(|item| item.missing_or_unsafe)
    }

    /// Whether the tray contains at least one valid raster image that the
    /// multimodal vision pipeline will send as an image block (`png`/`jpeg`/`webp`).
    #[must_use]
    pub fn has_vision_image(&self) -> bool {
        self.items.iter().any(|entry| {
            !entry.missing_or_unsafe
                && flowy_agent::normalize_vision_image_mime(
                    &entry.attachment.mime,
                    Some(&entry.attachment.path),
                )
                .is_some()
        })
    }

    #[must_use]
    pub fn valid_attachments(&self) -> Vec<AttachmentReference> {
        self.items
            .iter()
            .filter(|item| !item.missing_or_unsafe)
            .map(|item| item.attachment.clone())
            .collect()
    }

    pub fn add_verified(&mut self, attachment: AttachmentReference) -> bool {
        let key = flowy_studio_ports::canonical_path_key(
            &attachment.path.to_string_lossy(),
        );
        if key.is_empty() || self.items.iter().any(|item| item.id == key) {
            return false;
        }
        self.items.push(AttachmentTrayItem {
            id: key,
            attachment,
            missing_or_unsafe: false,
        });
        self.reconcile_flip();
        true
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|item| item.id != id);
        if self.items.len() == before {
            false
        } else {
            self.reconcile_flip();
            true
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.reconcile_flip();
    }

    /// Rehydrates saved attachments from `composer_drafts.json`, marking any
    /// deleted, symlinked, or reparse-point files as invalid (`missing_or_unsafe`).
    pub fn restore_records(&mut self, records: &[DraftAttachmentRecord]) {
        self.items.clear();
        for rec in records {
            let key = flowy_studio_ports::canonical_path_key(
                &rec.path.to_string_lossy(),
            );
            if key.is_empty() || self.items.iter().any(|item| item.id == key) {
                continue;
            }
            let safe = flowy_studio_ports::resolve_safe_local_file(
                &rec.path.to_string_lossy(),
            )
            .and_then(|p| {
                let meta = flowy_core::fs::symlink_metadata(&p).ok()?;
                (meta.is_file()
                    && !meta.file_type().is_symlink()
                    && !flowy_studio_ports::is_link_or_unsafe_reparse(
                        &p, &meta,
                    ))
                .then_some((p, meta.len()))
            });
            let (attachment, missing_or_unsafe) = match safe {
                Some((safe_path, byte_len)) => (
                    AttachmentReference {
                        path: safe_path,
                        mime: rec.mime.clone(),
                        display_name: rec.display_name.clone(),
                        byte_len,
                        staged: rec.staged,
                    },
                    false,
                ),
                None => (
                    AttachmentReference {
                        path: rec.path.clone(),
                        mime: rec.mime.clone(),
                        display_name: rec.display_name.clone(),
                        byte_len: rec.byte_len,
                        staged: rec.staged,
                    },
                    true,
                ),
            };
            self.items.push(AttachmentTrayItem {
                id: key,
                attachment,
                missing_or_unsafe,
            });
        }
        self.reconcile_flip();
    }

    #[must_use]
    pub fn to_draft_records(&self) -> Vec<DraftAttachmentRecord> {
        self.items
            .iter()
            .filter(|item| !item.missing_or_unsafe)
            .map(|item| DraftAttachmentRecord {
                path: item.attachment.path.clone(),
                mime: item.attachment.mime.clone(),
                display_name: item.attachment.display_name.clone(),
                byte_len: item.attachment.byte_len,
                staged: item.attachment.staged,
            })
            .collect()
    }

    #[must_use]
    pub fn flip_offset_for(&self, id: &str) -> Option<(u64, f32)> {
        self.flip.offset_for(id)
    }

    fn reconcile_flip(&mut self) {
        let order: Vec<String> =
            self.items.iter().map(|item| item.id.clone()).collect();
        self.flip.reconcile(&order, TRAY_CARD_PITCH_PX);
    }
}

pub use crate::media::format_attachment_size;

#[must_use]
pub fn mime_from_path(path: &std::path::Path) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("bmp") => "image/bmp",
        Some("pdf") => "application/pdf",
        Some("csv") => "text/csv",
        Some("json") => "application/json",
        Some("md" | "markdown") => "text/markdown",
        Some("txt" | "log") => "text/plain",
        _ => "application/octet-stream",
    }
    .to_owned()
}

impl ComposerView {
    pub(crate) fn attachment_tray_strip(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let items = self.host.attachment_tray().items();
        if items.is_empty() {
            return None;
        }
        let policy = self.theme.motion_policy();
        let measured = window.use_keyed_state(
            "composer-attachment-tray-height",
            cx,
            |_, _| 0.0_f32,
        );
        let measured_height = *measured.read(cx);

        let mut row = div()
            .id("composer-attachment-tray")
            .debug_selector(|| "composer-attachment-tray".to_owned())
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.));

        for (idx, item) in items.iter().enumerate() {
            let item_id = item.id.clone();
            let remove_id = item.id.clone();
            let invalid = item.missing_or_unsafe;
            let is_image = is_image_attachment(&item.attachment);
            let thumb_state = if is_image && !invalid {
                supports_raster_thumbnail(
                    &item.attachment.path,
                    &item.attachment.mime,
                )
                .then(|| {
                    self.thumbnails.update(cx, |cache, cx| {
                        cache.request_thumbnail(&item.attachment.path, cx)
                    })
                })
            } else {
                None
            };
            // Reserve red error styling strictly for `item.missing_or_unsafe`.
            // Valid non-raster (`.svg`, `.avif`) or oversized images render a
            // calm neutral image tile and keep the modal preview trigger active.
            let leading_visual = if is_image && invalid {
                render_thumbnail_tile(
                    ThumbnailTileSpec {
                        id: ElementId::from(("composer-att-thumb", idx as u64)),
                        debug_selector: Some(format!(
                            "composer-att-thumb-{idx}"
                        )),
                        width: px(36.),
                        height: px(36.),
                        radius: px(6.),
                        aria_label: SharedString::from(
                            item.attachment.display_name.clone(),
                        ),
                        fallback_label: SharedString::from(
                            self.t("composer.attachment_invalid"),
                        ),
                        fallback_tone: ThumbnailFallbackTone::Danger,
                        state: ThumbnailState::Unavailable,
                    },
                    self.theme,
                    None,
                )
            } else if let Some(state) =
                thumb_state.filter(|s| !s.is_unavailable())
            {
                render_thumbnail_tile(
                    ThumbnailTileSpec {
                        id: ElementId::from(("composer-att-thumb", idx as u64)),
                        debug_selector: Some(format!(
                            "composer-att-thumb-{idx}"
                        )),
                        width: px(36.),
                        height: px(36.),
                        radius: px(6.),
                        aria_label: SharedString::from(
                            item.attachment.display_name.clone(),
                        ),
                        fallback_label: SharedString::from(
                            item.attachment.display_name.clone(),
                        ),
                        fallback_tone: ThumbnailFallbackTone::Calm,
                        state,
                    },
                    self.theme,
                    None,
                )
            } else if is_image {
                div()
                    .id(("composer-att-thumb", idx as u64))
                    .debug_selector(move || format!("composer-att-thumb-{idx}"))
                    .size(px(36.))
                    .flex_none()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.card())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(theme::icons::jpg_file().size(px(16.)))
                    .into_any_element()
            } else if invalid {
                theme::icons::circle_alert()
                    .size(px(12.))
                    .text_color(self.theme.danger())
                    .into_any_element()
            } else {
                theme::icons::file_text()
                    .size(px(12.))
                    .text_color(self.theme.status_active())
                    .into_any_element()
            };
            let meta_text = if invalid {
                self.t("composer.attachment_invalid")
            } else {
                format_attachment_size(item.attachment.byte_len)
            };
            let title_text = item.attachment.display_name.clone();
            let title_block = div()
                .id(("composer-att-label", idx as u64))
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .font(theme::ui_font())
                        .text_size(self.theme.helper_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if invalid {
                            self.theme.danger()
                        } else {
                            self.theme.ink()
                        })
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(title_text),
                )
                .child(
                    div()
                        .font(theme::ui_font())
                        .text_size(self.theme.caption_size())
                        .text_color(if invalid {
                            self.theme.danger()
                        } else {
                            self.theme.muted()
                        })
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(meta_text),
                );
            let label_area = if invalid {
                let tip = format!(
                    "{}: {}",
                    self.t("composer.attachment_invalid"),
                    item.attachment.path.display()
                );
                theme::tooltip_trigger(
                    SharedString::from(format!("composer-att-tip-{idx}")),
                    title_block,
                    tip,
                    &self.ui,
                    window,
                    cx,
                    self.i18n.locale().is_rtl(),
                )
                .min_w_0()
                .flex_1()
                .into_any_element()
            } else {
                title_block.into_any_element()
            };
            let hover_bg = self.theme.dock_hover();
            let ink = self.theme.ink();
            let remove_label = SharedString::from(format!(
                "{}: {}",
                self.t("composer.attachment_remove"),
                item.attachment.display_name
            ));
            // Image attachments wrap `[thumbnail + label]` in a dedicated
            // interactive preview button kept strictly as a sibling of the
            // remove button (ZERO nested `Role::Button`).
            let content_region = if is_image && !invalid {
                let preview_path =
                    item.attachment.path.to_string_lossy().into_owned();
                let preview_display_name = item.attachment.display_name.clone();
                let preview_label = SharedString::from(format!(
                    "{}: {}",
                    self.t("library.preview"),
                    item.attachment.display_name
                ));
                theme::interactive(
                    ("composer-att-preview", idx as u64),
                    preview_label,
                    &self.theme,
                )
                .debug_selector(move || format!("composer-att-preview-{idx}"))
                .flex_1()
                .min_w_0()
                .rounded(px(6.))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .hover(move |style| style.bg(hover_bg))
                .child(div().flex_none().child(leading_visual))
                .child(label_area)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(ComposerEvent::PreviewLocalFile(
                        flowy_studio_ports::LocalFilePreviewRequest {
                            path: preview_path.clone(),
                            display_name: Some(preview_display_name.clone()),
                            allow_send_to_composer: false,
                        },
                    ));
                }))
                .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_none().child(leading_visual))
                    .child(label_area)
                    .into_any_element()
            };
            let card = div()
                .id(("composer-att-card", idx as u64))
                .debug_selector(move || format!("composer-att-card-{idx}"))
                .min_w(px(if is_image { 164. } else { 136. }))
                .max_w(px(if is_image { 224. } else { 196. }))
                .px(self.theme.space(8.))
                .py(px(if is_image { 4. } else { 5. }))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(if invalid {
                    self.theme.danger().opacity(0.45)
                } else {
                    self.theme.hairline()
                })
                .bg(if invalid {
                    self.theme.danger_bg()
                } else {
                    self.theme.soft()
                })
                .when(invalid, |el| el.opacity(0.72))
                .flex()
                .items_center()
                .gap(px(6.))
                .child(content_region)
                .child(
                    theme::interactive(
                        ("composer-att-remove", idx as u64),
                        remove_label,
                        &self.theme,
                    )
                    .debug_selector(move || {
                        format!("composer-att-remove-{idx}")
                    })
                    .size(px(18.))
                    .flex_none()
                    .rounded(self.theme.radius_pill())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(self.theme.muted())
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover_bg).text_color(ink))
                    .child(theme::icons::x().size(px(11.)))
                    .on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.remove_attachment(&remove_id, cx);
                        },
                    )),
                );
            let animated_card = theme::motion::horizontal_flip_row(
                ("composer-att-flip", idx as u64),
                self.host.attachment_tray().flip_offset_for(&item_id),
                policy,
                card,
            );
            row = row.child(animated_card);
        }

        let measured_box = theme::motion::measure_height(row, measured);
        Some(theme::motion::auto_height_reveal(
            "composer-attachment-tray-reveal",
            measured_height,
            policy,
            measured_box,
        ))
    }
}
