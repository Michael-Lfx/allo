//! Studio view pieces. [`super::StudioDesk`] keeps state and events.

use flowy_ui::prelude::*;
use flowy_ui::{
    Button, PillTone, Text, TextRole, Title, TitleLevel, disclosure,
    filter_chip,
};
use gpui::{
    ClickEvent, Context, Div, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, px,
};

use super::{StudioDesk, is_busy};
use crate::model::{AssetCard, StudioAction};

impl StudioDesk {
    pub(super) fn asset_inspector(
        &self,
        asset: &AssetCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        let id = asset.id.to_string();
        let gen_id = id.clone();
        let upload_id = id.clone();
        let delete_id = id.clone();
        let (label, _) = self.asset_state_view(asset);
        let kind = self.kind_label(&asset.kind);
        let mut card = v_flex()
            .w_full()
            .min_w_0()
            .flex_none()
            .overflow_hidden()
            .gap(px(16.))
            .child(self.inspector_still(asset, &kind, &id, cx))
            .child(
                v_flex()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        Title::new(TitleLevel::Card, asset.name.clone())
                            .id(SharedString::from(format!(
                                "asset-inspect-title-{id}"
                            )))
                            .theme(self.theme),
                    )
                    .child(
                        Text::new(
                            TextRole::Caption,
                            format!("{kind} · {label}"),
                        )
                        .id(SharedString::from(format!(
                            "asset-inspect-meta-{id}"
                        )))
                        .theme(self.theme),
                    ),
            );
        if is_busy(&asset.state) && asset.image_rel.is_some() {
            card = card.child(
                self.pill(self.labels.prev_picture.clone(), PillTone::Neutral),
            );
        }
        if !asset.appearance.is_empty()
            && !asset.picture_prompt.trim().is_empty()
        {
            card = card.child(
                Text::new(TextRole::Meta, asset.appearance.clone())
                    .id(SharedString::from(format!("asset-look-{id}")))
                    .theme(self.theme)
                    .whitespace_normal(),
            );
        }
        if !asset.error.is_empty() {
            card = card.child(self.fail_block(
                format!("asset-error-{id}"),
                self.human_card_error(&asset.error, true),
                asset.error.clone(),
                cx,
            ));
        }
        if let Some(task) = self.asset_task(&id) {
            card = card.child(self.task_actions(task, cx));
        }
        card = card.child(
            Button::new(
                SharedString::from(format!("gen-{id}")),
                if is_busy(&asset.state) {
                    self.labels.state_drawing.clone()
                } else {
                    self.labels.generate_image.clone()
                },
            )
            .disabled(is_busy(&asset.state))
            .theme(self.theme)
            .on_click(cx.listener(
                move |_this, _: &ClickEvent, _, cx| {
                    cx.emit(StudioAction::GenerateImage(gen_id.clone()));
                },
            )),
        );
        card = card.child(
            self.desk_fold(
                format!("asset-more-{id}"),
                self.labels.pick_file.clone(),
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap(px(8.))
                    .child(
                        Button::new(
                            SharedString::from(format!("up-{upload_id}")),
                            self.labels.pick_file.clone(),
                        )
                        .ghost()
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                if let Some(styling) =
                                    this.selected_styling.clone()
                                {
                                    cx.emit(StudioAction::BrowseStyling(
                                        format!("{upload_id}|{styling}"),
                                    ));
                                } else {
                                    cx.emit(StudioAction::BrowseImage(
                                        upload_id.clone(),
                                    ));
                                }
                            },
                        )),
                    )
                    .child(self.action_button(
                        "studio-delete-asset",
                        self.labels.delete_asset.clone(),
                        false,
                        cx,
                        StudioAction::DeleteAsset(delete_id),
                    )),
                cx,
            ),
        );
        card = card.child(self.asset_notes_fold(asset, cx));
        card = card.child(self.asset_prompt_fold(asset, cx));
        if asset.kind.as_ref() == "character" {
            card = card.child(self.asset_styling_fold(asset, cx));
            card = card.child(self.asset_voice_fold(asset, cx));
        }
        card
    }

    fn asset_fold(
        &self,
        key: String,
        title: SharedString,
        body: Div,
        cx: &Context<'_, Self>,
    ) -> Div {
        let expanded = self.fold_open(&key, false);
        let toggle = key.clone();
        let mut column =
            v_flex().w_full().min_w_0().gap(px(8.)).child(disclosure(
                SharedString::from(format!("fold-{key}")),
                title,
                expanded,
                &self.theme,
                cx.listener(move |this, open: &bool, _, cx| {
                    this.set_fold(&toggle, *open, false);
                    cx.notify();
                }),
            ));
        if expanded {
            column = column.child(body);
        }
        column
    }

    fn asset_notes_fold(
        &self,
        asset: &AssetCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        let id = asset.id.to_string();
        let mut body =
            v_flex()
                .w_full()
                .min_w_0()
                .gap(px(8.))
                .child(self.field_block(
                    self.labels.notes_hint.clone(),
                    "studio-asset-notes",
                    self.note_field.clone(),
                ));
        if asset.kind.as_ref() != "prop" && self.selected_styling.is_none() {
            body = body.child(self.field_block(
                self.labels.look_hint.clone(),
                "studio-asset-look",
                self.look_field.clone(),
            ));
        }
        body = body.child(self.action_button(
            "studio-save-notes",
            self.labels.save_notes.clone(),
            false,
            cx,
            StudioAction::SaveAssetNotes(id.clone()),
        ));
        self.asset_fold(
            format!("asset-notes-{id}"),
            self.labels.notes_hint.clone(),
            body,
            cx,
        )
    }

    fn asset_prompt_fold(
        &self,
        asset: &AssetCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        let id = asset.id.to_string();
        let prompt_id = id.clone();
        let regen_id = id.clone();
        let mut body = v_flex().w_full().min_w_0().gap(px(8.));
        if let Some(editor) = &self.picture_editor {
            body = body.child(
                gpui::div()
                    .w_full()
                    .h(px(180.))
                    .min_h(px(180.))
                    .max_h(px(180.))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .child(editor.clone()),
            );
        }
        body = body.child(
            v_flex()
                .w_full()
                .gap(px(8.))
                .child(
                    Button::new(
                        SharedString::from(format!("asset-prompt-save-{id}")),
                        self.labels.picture_save.clone(),
                    )
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::SavePicturePrompt(
                                prompt_id.clone(),
                            ));
                        },
                    )),
                )
                .child(
                    Button::new(
                        SharedString::from(format!("asset-prompt-regen-{id}")),
                        self.labels.picture_regen.clone(),
                    )
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::GenerateAssetPrompt(
                                regen_id.clone(),
                            ));
                        },
                    )),
                ),
        );
        self.asset_fold(
            format!("asset-prompt-{id}"),
            self.labels.picture_note.clone(),
            body,
            cx,
        )
    }

    fn asset_styling_fold(
        &self,
        asset: &AssetCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        self.asset_fold(
            format!("asset-styling-{}", asset.id),
            self.labels.styling_name.clone(),
            self.styling_strip(asset, cx),
            cx,
        )
    }

    fn asset_voice_fold(
        &self,
        asset: &AssetCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        self.asset_fold(
            format!("asset-voice-{}", asset.id),
            self.labels.voice_title.clone(),
            self.voice_block(asset, cx),
            cx,
        )
    }

    pub(super) fn library_inspector(
        &self,
        asset: &AssetCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        let id = asset.id.to_string();
        let upload_id = id.clone();
        let delete_id = id.clone();
        let (label, _) = self.asset_state_view(asset);
        let kind = self.kind_label(&asset.kind);
        let gen_id = id.clone();
        v_flex()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .gap(px(12.))
            .child(self.inspector_still(asset, &kind, &id, cx))
            .child(
                Title::new(TitleLevel::Card, asset.name.clone())
                    .id(SharedString::from(format!(
                        "library-inspect-title-{id}"
                    )))
                    .theme(self.theme),
            )
            .child(
                Text::new(TextRole::Caption, format!("{kind} · {label}"))
                    .id(SharedString::from(format!(
                        "library-inspect-meta-{id}"
                    )))
                    .theme(self.theme),
            )
            .child(
                Button::new(
                    SharedString::from(format!("library-gen-{id}")),
                    if is_busy(&asset.state) {
                        self.labels.state_drawing.clone()
                    } else {
                        self.labels.generate_image.clone()
                    },
                )
                .disabled(is_busy(&asset.state))
                .theme(self.theme)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::GenerateImage(gen_id.clone()));
                    },
                )),
            )
            .child(
                self.desk_fold(
                    format!("library-more-{id}"),
                    self.labels.pick_file.clone(),
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap(px(8.))
                        .child(
                            Button::new(
                                SharedString::from(format!(
                                    "library-up-{upload_id}"
                                )),
                                self.labels.pick_file.clone(),
                            )
                            .ghost()
                            .theme(self.theme)
                            .on_click(cx.listener(
                                move |_this, _: &ClickEvent, _, cx| {
                                    cx.emit(StudioAction::BrowseImage(
                                        upload_id.clone(),
                                    ));
                                },
                            )),
                        )
                        .child(self.action_button(
                            "library-delete-asset",
                            self.labels.delete_asset.clone(),
                            false,
                            cx,
                            StudioAction::DeleteAsset(delete_id),
                        )),
                    cx,
                ),
            )
    }

    pub(super) fn styling_strip(
        &self,
        asset: &AssetCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        let bible = asset.id.to_string();
        let mut row = h_flex().w_full().gap(px(6.)).flex_wrap();
        let default_on = self.selected_styling.is_none();
        row = row.child(
            filter_chip(
                SharedString::from(format!("styling-default-{bible}")),
                self.labels.styling_default.clone(),
                default_on,
                &self.theme,
            )
            .on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| {
                    this.selected_styling = None;
                    this.note_asset = None;
                    this.sync_asset_fields(window, cx);
                    cx.notify();
                },
            )),
        );
        for styling in &asset.stylings {
            let id = styling.id.to_string();
            let selected =
                self.selected_styling.as_deref() == Some(id.as_str());
            let pick = id.clone();
            row = row.child(
                filter_chip(
                    SharedString::from(format!("styling-{id}")),
                    styling.name.clone(),
                    selected,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        this.selected_styling = Some(pick.clone());
                        this.note_asset = None;
                        this.sync_asset_fields(window, cx);
                        cx.notify();
                    },
                )),
            );
        }
        let mut column = v_flex().w_full().gap(px(8.)).child(row);
        column = column.child(self.field_block(
            self.labels.styling_name.clone(),
            "studio-styling-name",
            self.styling_field.clone(),
        ));
        column = column.child(self.field_block(
            self.labels.styling_look.clone(),
            "studio-styling-look",
            self.look_field.clone(),
        ));
        column = column.child(
            h_flex()
                .gap(px(8.))
                .flex_wrap()
                .child(self.action_button(
                    "studio-add-styling",
                    self.labels.styling_add.clone(),
                    false,
                    cx,
                    StudioAction::AddStyling(bible.clone()),
                ))
                .child(self.action_button(
                    "studio-save-styling",
                    self.labels.save_styling.clone(),
                    false,
                    cx,
                    StudioAction::SaveStyling(bible.clone()),
                ))
                .children(self.selected_styling.as_ref().map(|styling| {
                    let payload = format!("{bible}|{styling}");
                    let generate = payload.clone();
                    h_flex()
                        .gap(px(8.))
                        .child(
                            Button::new(
                                "studio-gen-styling",
                                self.labels.generate_image.clone(),
                            )
                            .theme(self.theme)
                            .on_click(cx.listener(
                                move |_this, _: &ClickEvent, _, cx| {
                                    cx.emit(StudioAction::GenerateStyling(
                                        generate.clone(),
                                    ));
                                },
                            )),
                        )
                        .child(
                            Button::new(
                                "studio-del-styling",
                                self.labels.delete_asset.clone(),
                            )
                            .ghost()
                            .theme(self.theme)
                            .on_click(cx.listener(
                                move |_this, _: &ClickEvent, _, cx| {
                                    cx.emit(StudioAction::DeleteStyling(
                                        payload.clone(),
                                    ));
                                },
                            )),
                        )
                })),
        );
        if let Some(styling) = self.selected_styling.as_deref()
            && let Some(card) = asset
                .stylings
                .iter()
                .find(|card| card.id.as_ref() == styling)
        {
            column = column.child(
                Text::new(
                    TextRole::Meta,
                    if asset.image_rel.is_some() {
                        self.labels.styling_anchor_ready.clone()
                    } else {
                        self.labels.styling_anchor_pending.clone()
                    },
                )
                .id(SharedString::from(format!("styling-anchor-{styling}")))
                .theme(self.theme)
                .whitespace_normal(),
            );
            if let Some(rel) = card.image_rel.as_deref()
                && let Some(image) = self.cached(rel)
            {
                column = column.child(
                    gpui::div()
                        .w(px(240.))
                        .h(px(160.))
                        .max_w(px(240.))
                        .max_h(px(160.))
                        .min_w(px(240.))
                        .min_h(px(160.))
                        .flex_none()
                        .overflow_hidden()
                        .rounded(self.theme.radius_card())
                        .child(super::chrome::fitted_image(
                            image,
                            240.,
                            160.,
                            gpui::ObjectFit::Cover,
                        )),
                );
            }
        }
        column
    }

    pub(super) fn voice_block(
        &self,
        asset: &AssetCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        let id = asset.id.to_string();
        let upload_id = id.clone();
        let mut column = v_flex().w_full().gap(px(8.)).child(
            Text::new(TextRole::Caption, self.labels.voice_title.clone())
                .id(SharedString::from(format!("voice-title-{id}")))
                .theme(self.theme),
        );
        if let Some(rel) = asset.voice_rel.clone() {
            let play = rel;
            column = column.child(
                h_flex()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(
                        Button::new(
                            SharedString::from(format!("voice-play-{id}")),
                            self.labels.voice_play.clone(),
                        )
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_this, _: &ClickEvent, _, cx| {
                                cx.emit(StudioAction::Play(play.clone()));
                            },
                        )),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("voice-remove-{id}")),
                            self.labels.voice_remove.clone(),
                        )
                        .ghost()
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_this, _: &ClickEvent, _, cx| {
                                cx.emit(StudioAction::RemoveVoice(id.clone()));
                            },
                        )),
                    ),
            );
        } else {
            column = column.child(
                Text::new(TextRole::Meta, self.labels.voice_hint.clone())
                    .id(SharedString::from(format!("voice-hint-{upload_id}")))
                    .theme(self.theme)
                    .whitespace_normal(),
            );
        }
        column.child(
            Button::new(
                SharedString::from(format!("voice-upload-{upload_id}")),
                self.labels.voice_upload.clone(),
            )
            .ghost()
            .theme(self.theme)
            .on_click(cx.listener(
                move |_this, _: &ClickEvent, _, cx| {
                    cx.emit(StudioAction::BrowseVoice(upload_id.clone()));
                },
            )),
        )
    }
}
