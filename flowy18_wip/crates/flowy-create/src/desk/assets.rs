//! Studio view pieces. [`super::StudioDesk`] keeps state and events.

use flowy_ui::prelude::*;
use flowy_ui::{
    InteractiveDiv, PillTone, Text, TextRole, filter_chip, interactive,
    loading_status,
};
use gpui::{
    ClickEvent, Context, Div, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

use super::{StudioDesk, is_busy};
use crate::model::{AssetCard, StudioAction};

impl StudioDesk {
    pub(super) fn asset_filters(&self, cx: &Context<'_, Self>) -> Div {
        let filters = [
            ("all", self.labels.filter_all.clone()),
            ("character", self.labels.kind_character.clone()),
            ("scene", self.labels.kind_scene.clone()),
            ("prop", self.labels.kind_prop.clone()),
        ];
        let mut chips = Vec::with_capacity(4);
        for (id, label) in filters {
            let selected = self.asset_filter.as_ref() == id;
            let pick = id.to_string();
            chips.push(
                filter_chip(
                    SharedString::from(format!("studio-asset-filter-{id}")),
                    label,
                    selected,
                    &self.theme,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.asset_filter = pick.clone().into();
                    cx.notify();
                }))
                .into_any_element(),
            );
        }
        match chips.try_into() {
            Ok(chips) => super::chrome::chip_grid(chips),
            Err(_) => div(),
        }
    }

    pub(super) fn asset_add_row(&self, cx: &Context<'_, Self>) -> Div {
        let kind = if self.asset_filter.as_ref() == "all" {
            "character"
        } else {
            self.asset_filter.as_ref()
        };
        self.desk_fold(
            "asset-add".into(),
            self.labels.add_asset.clone(),
            v_flex()
                .w_full()
                .min_w_0()
                .gap(px(8.))
                .overflow_hidden()
                .child(self.field_block(
                    self.labels.name_hint.clone(),
                    "studio-asset-name",
                    self.name_field.clone(),
                ))
                .child(self.action_button(
                    "studio-add-asset",
                    self.labels.add_asset.clone(),
                    false,
                    cx,
                    StudioAction::AddAsset(kind.to_string()),
                )),
            cx,
        )
    }

    pub(super) fn asset_fill_button(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let missing = self.missing_asset_count();
        if missing == 0 {
            return div().into_any_element();
        }
        let ready = self
            .snapshot
            .assets
            .iter()
            .any(|asset| asset.image_rel.is_some());
        let label = if ready {
            self.labels.fill_assets.clone()
        } else {
            self.labels.generate_all_assets.clone()
        };
        self.action_button(
            "studio-fill-assets",
            label,
            true,
            cx,
            StudioAction::BatchImages,
        )
        .into_any_element()
    }

    pub(super) fn missing_asset_count(&self) -> usize {
        self.snapshot
            .assets
            .iter()
            .filter(|asset| {
                asset.image_rel.is_none()
                    && !is_busy(&asset.state)
                    && asset.state.as_ref() != "queued"
            })
            .count()
    }

    pub(super) fn asset_tile(
        &self,
        asset: &AssetCard,
        cx: &Context<'_, Self>,
    ) -> InteractiveDiv {
        let id = asset.id.to_string();
        let selected = self.selected_asset.as_deref()
            == Some(asset.id.as_ref())
            || (self.selected_asset.is_none()
                && self.snapshot.assets.first().map(|first| first.id.as_ref())
                    == Some(asset.id.as_ref()));
        let (label, _) = self.asset_state_view(asset);
        let kind = self.kind_label(&asset.kind);
        let theme = self.theme;
        let pick = id.clone();
        let mut line = format!("{kind} · {label}");
        if !asset.stylings.is_empty() {
            line =
                format!("{line} · {}", asset.stylings.len().saturating_add(1));
        }
        if asset.voice_rel.is_some() {
            line = format!("{line} · {}", self.labels.voice_title);
        }
        interactive(
            SharedString::from(format!("asset-card-{id}")),
            asset.name.clone(),
            &theme,
        )
        .w(px(168.))
        .max_w(px(168.))
        .min_w(px(168.))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(8.))
        .overflow_hidden()
        .cursor_pointer()
        .child(self.asset_media(asset, &kind, &id, selected, cx))
        .child(
            Text::new(TextRole::Body, asset.name.clone())
                .id(SharedString::from(format!("asset-name-{id}")))
                .theme(self.theme)
                .truncate(),
        )
        .child(
            Text::new(TextRole::Caption, line)
                .id(SharedString::from(format!("asset-meta-{id}")))
                .theme(self.theme)
                .truncate(),
        )
        .on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| {
                this.selected_asset = Some(pick.clone());
                this.selected_styling = None;
                this.note_asset = None;
                this.picture_asset = None;
                this.sync_asset_fields(window, cx);
                cx.notify();
            },
        ))
    }

    pub(super) fn asset_media(
        &self,
        asset: &AssetCard,
        kind: &str,
        id: &str,
        selected: bool,
        cx: &Context<'_, Self>,
    ) -> InteractiveDiv {
        let theme = self.theme;
        let preview = asset.image_rel.clone();
        let busy = is_busy(&asset.state);
        let mut frame = interactive(
            SharedString::from(format!("asset-media-{id}")),
            asset.name.clone(),
            &theme,
        )
        .w(px(168.))
        .max_w(px(168.))
        .min_w(px(168.))
        .h(px(220.))
        .max_h(px(220.))
        .min_h(px(220.))
        .flex_none()
        .rounded(theme.radius_card())
        .overflow_hidden()
        .border_1()
        .border_color(if selected {
            theme.selected_ink()
        } else {
            theme.hairline()
        })
        .bg(theme.soft())
        .flex()
        .items_center()
        .justify_center();
        if let Some(rel) = asset.image_rel.as_deref()
            && let Some(image) = self.cached(rel)
        {
            frame = frame.child(super::chrome::fitted_image(
                image,
                166.,
                218.,
                gpui::ObjectFit::Contain,
            ));
        } else {
            frame = frame.child(
                Text::new(TextRole::Caption, kind.to_string())
                    .id(SharedString::from(format!("asset-kind-{id}")))
                    .theme(self.theme),
            );
        }
        if busy {
            frame = frame.child(loading_status(
                SharedString::from(format!("asset-draw-{id}")),
                self.labels.state_drawing.clone(),
                &theme,
            ));
        } else if asset.state.as_ref() == "failed" {
            frame = frame.child(
                self.pill(self.labels.fail_picture.clone(), PillTone::Danger),
            );
        }
        frame.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if let Some(rel) = preview.clone() {
                this.preview_rel = Some(rel);
                cx.notify();
            }
        }))
    }

    pub(super) fn inspector_still(
        &self,
        asset: &AssetCard,
        kind: &str,
        id: &str,
        cx: &Context<'_, Self>,
    ) -> InteractiveDiv {
        let theme = self.theme;
        let preview = asset.image_rel.clone();
        let mut frame = interactive(
            SharedString::from(format!("asset-still-{id}")),
            asset.name.clone(),
            &theme,
        )
        .w_full()
        .max_w(px(240.))
        .min_w_0()
        .h(px(160.))
        .max_h(px(160.))
        .min_h(px(160.))
        .flex_none()
        .rounded(theme.radius_card())
        .overflow_hidden()
        .bg(theme.soft())
        .flex()
        .items_center()
        .justify_center();
        if let Some(rel) = asset.image_rel.as_deref()
            && let Some(image) = self.cached(rel)
        {
            frame = frame.child(super::chrome::fitted_image(
                image,
                240.,
                160.,
                gpui::ObjectFit::Contain,
            ));
        } else {
            frame = frame.child(
                Text::new(TextRole::Body, kind.to_string())
                    .id(SharedString::from(format!("asset-still-kind-{id}")))
                    .theme(self.theme),
            );
        }
        frame.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if let Some(rel) = preview.clone() {
                this.preview_rel = Some(rel);
                cx.notify();
            }
        }))
    }

    pub(super) fn media_caption(&self, id: String, label: SharedString) -> Div {
        h_flex()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .bg(self.theme.scrim())
            .child(loading_status(SharedString::from(id), label, &self.theme))
    }
}
