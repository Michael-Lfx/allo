//! Developer "Local inference" settings page: engine executable, model, and
//! launch-argument template for on-device engines (Strata, Gufo, …).

use flowy_local_engine::LocalEngineSettings;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{App, Context, Entity, Subscription, Window, prelude::*, px};
use gpui_kit::base::input::{InputEvent, InputState};

use super::controller::{SettingsController, SettingsEvent};
use crate::i18n::I18n;

const FIELD_WIDTH: f32 = 320.;

/// Text inputs backing the local-engine page, owned by [`SettingsController`].
#[derive(Clone)]
pub(super) struct LocalEngineFields {
    executable: Entity<InputState>,
    model: Entity<InputState>,
    launch_args: Entity<InputState>,
}

impl LocalEngineFields {
    pub(super) fn new(
        settings: &LocalEngineSettings,
        window: &mut Window,
        cx: &mut Context<'_, SettingsController>,
    ) -> (Self, Vec<Subscription>) {
        let fields = Self {
            executable: seeded_input(&settings.executable, window, cx),
            model: seeded_input(&settings.model, window, cx),
            launch_args: seeded_input(&settings.launch_args, window, cx),
        };
        let subscriptions =
            [&fields.executable, &fields.model, &fields.launch_args]
                .into_iter()
                .map(|input| {
                    cx.subscribe(input, |ctrl, _, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            let settings =
                                ctrl.local_engine_fields().current(cx);
                            cx.emit(SettingsEvent::LocalEngineChanged(
                                settings,
                            ));
                        }
                    })
                })
                .collect();
        (fields, subscriptions)
    }

    fn current(&self, cx: &App) -> LocalEngineSettings {
        LocalEngineSettings {
            executable: self.executable.read(cx).value().trim().to_owned(),
            model: self.model.read(cx).value().trim().to_owned(),
            launch_args: self.launch_args.read(cx).value().trim().to_owned(),
        }
    }
}

fn seeded_input(
    value: &str,
    window: &mut Window,
    cx: &mut Context<'_, SettingsController>,
) -> Entity<InputState> {
    let input = cx.new(|cx| InputState::new(window, cx));
    let value = value.to_owned();
    input.update(cx, |state, cx| state.set_value(value, window, cx));
    input
}

pub(super) fn render_local_engine_body(
    fields: &LocalEngineFields,
    i18n: &I18n,
) -> gpui::Div {
    let row = |id: &'static str,
               label: String,
               help: String,
               input: &Entity<InputState>| {
        let field = theme::TextField::new(id, label.clone(), input.clone())
            .w(px(FIELD_WIDTH));
        theme::SettingRow::new(label, field).description(help)
    };
    v_flex().w_full().child(
        theme::SettingSection::new("")
            .description(i18n.t("settings.local_engine_help"))
            .child(row(
                "local-engine-exec",
                i18n.t("settings.local_engine_exec"),
                i18n.t("settings.local_engine_exec_help"),
                &fields.executable,
            ))
            .child(row(
                "local-engine-model",
                i18n.t("settings.local_engine_model"),
                i18n.t("settings.local_engine_model_help"),
                &fields.model,
            ))
            .child(row(
                "local-engine-args",
                i18n.t("settings.local_engine_args"),
                i18n.t("settings.local_engine_args_help"),
                &fields.launch_args,
            )),
    )
}
