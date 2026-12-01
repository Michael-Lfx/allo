//! Settings → MCP servers: list with live status, enable/disable, add,
//! remove, and "edit mcp.json" for the fields the form does not cover
//! (`env`, `cwd`, `auto_approve`, timeouts).

use flowy_agent::{McpConfig, McpServerConfig, McpServerStatus, McpTransport};
use flowy_ui as theme;
use gpui::{Context, Entity, div, prelude::*};
use gpui_kit::base::input::InputState;

use super::FlowyApp;

impl FlowyApp {
    /// Read `mcp.json` into the page cache. A broken file leaves the cache
    /// empty (`None`) so the page cannot overwrite the user's file.
    pub(super) fn reload_mcp(&mut self, cx: &mut Context<'_, Self>) {
        let loaded = self.studio.read(cx).agent.mcp_config();
        self.set_mcp_cache(loaded, cx);
    }

    fn refresh_mcp(&mut self, cx: &mut Context<'_, Self>) {
        let loaded = self.studio.read(cx).agent.reload_mcp_config();
        self.set_mcp_cache(loaded, cx);
    }

    fn set_mcp_cache(
        &mut self,
        loaded: Result<McpConfig, flowy_agent::McpConfigError>,
        cx: &mut Context<'_, Self>,
    ) {
        match loaded {
            Ok(config) => {
                self.settings.mcp_config = Some(config);
                self.settings.mcp_error = None;
            }
            Err(error) => {
                self.settings.mcp_config = None;
                self.settings.mcp_error = Some(self.tf(
                    "settings.mcp_load_failed",
                    &[("message", &error.to_string())],
                ));
            }
        }
        cx.notify();
    }

    /// Validate, persist and apply. Returns whether it was saved.
    pub(super) fn save_mcp(
        &mut self,
        config: McpConfig,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let result = self.studio.read(cx).agent.apply_mcp_config(&config);
        let saved = match result {
            Ok(()) => {
                self.settings.mcp_config = Some(config);
                self.settings.mcp_error = None;
                true
            }
            Err(error) => {
                self.settings.mcp_error = Some(self.tf(
                    "settings.mcp_invalid",
                    &[("message", &error.to_string())],
                ));
                false
            }
        };
        cx.notify();
        saved
    }

    pub(super) fn toggle_mcp_server(
        &mut self,
        name: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(mut config) = self.settings.mcp_config.clone() else {
            return;
        };
        if let Some(server) =
            config.servers.iter_mut().find(|server| server.name == name)
        {
            server.enabled = !server.enabled;
        }
        self.save_mcp(config, cx);
    }

    pub(super) fn remove_mcp_server(
        &mut self,
        name: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(mut config) = self.settings.mcp_config.clone() else {
            return;
        };
        config.servers.retain(|server| server.name != name);
        self.save_mcp(config, cx);
    }

    fn add_mcp_server(&mut self, cx: &mut Context<'_, Self>) {
        let Some(mut config) = self.settings.mcp_config.clone() else {
            return;
        };
        let name = self.settings.mcp_name.read(cx).value().trim().to_owned();
        let command =
            self.settings.mcp_command.read(cx).value().trim().to_owned();
        // Plain whitespace split; quoted arguments go through mcp.json.
        let args: Vec<String> = self
            .settings
            .mcp_args
            .read(cx)
            .value()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let auto_approve = self
            .settings
            .mcp_auto_approve
            .read(cx)
            .value()
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect();
        let transport = McpTransport::Stdio {
            command,
            args,
            env: std::collections::BTreeMap::new(),
            cwd: None,
        };
        if let Some(editing_name) = self.settings.mcp_editing_name.clone() {
            if let Some(server) = config
                .servers
                .iter_mut()
                .find(|server| server.name == editing_name)
            {
                server.name = name;
                server.transport = transport;
                server.auto_approve = auto_approve;
            }
        } else {
            config.servers.push(McpServerConfig {
                name,
                enabled: true,
                transport,
                auto_approve,
                call_timeout_secs: None,
            });
        }
        if self.save_mcp(config, cx) {
            self.settings.mcp_editing_name = None;
            self.set_input_text(&self.settings.mcp_name, "", cx);
            self.set_input_text(&self.settings.mcp_command, "", cx);
            self.set_input_text(&self.settings.mcp_args, "", cx);
            self.set_input_text(&self.settings.mcp_auto_approve, "", cx);
        }
    }

    fn edit_mcp_server(&mut self, name: &str, cx: &mut Context<'_, Self>) {
        let Some(config) = self.settings.mcp_config.as_ref() else {
            return;
        };
        let Some(server) =
            config.servers.iter().find(|server| server.name == name)
        else {
            return;
        };
        let McpTransport::Stdio { command, args, .. } = &server.transport;
        self.settings.mcp_editing_name = Some(server.name.clone());
        self.set_input_text(&self.settings.mcp_name, &server.name, cx);
        self.set_input_text(&self.settings.mcp_command, command, cx);
        self.set_input_text(&self.settings.mcp_args, &args.join(" "), cx);
        self.set_input_text(
            &self.settings.mcp_auto_approve,
            &server.auto_approve.join(", "),
            cx,
        );
        cx.notify();
    }

    fn cancel_edit_mcp(&mut self, cx: &mut Context<'_, Self>) {
        self.settings.mcp_editing_name = None;
        self.set_input_text(&self.settings.mcp_name, "", cx);
        self.set_input_text(&self.settings.mcp_command, "", cx);
        self.set_input_text(&self.settings.mcp_args, "", cx);
        self.set_input_text(&self.settings.mcp_auto_approve, "", cx);
        cx.notify();
    }

    fn open_mcp_file(&mut self, cx: &mut Context<'_, Self>) {
        let agent = self.studio.read(cx).agent.clone();
        let path = agent.mcp_config_path();
        if !path.exists() && self.settings.mcp_config.is_some() {
            let _ = self.save_mcp(McpConfig::default(), cx);
        }
        cx.open_with_system(&path);
    }

    pub(super) fn mcp_body(&self, cx: &Context<'_, Self>) -> gpui::Div {
        let editable = self.settings.mcp_config.is_some();
        let mut area = theme::scroll_area("settings-mcp", &self.theme)
            .a11y_label(self.t("a11y.scroll_settings_mcp"))
            .flex_1()
            .min_h_0()
            .viewport_style(|s| {
                s.px_8().pt_4().pb_8().flex().flex_col().gap_5()
            })
            .child(
                div()
                    .text_size(self.theme.body_size())
                    .text_color(self.theme.muted())
                    .child(self.t("settings.mcp_help")),
            );
        area = area.child(
            div()
                .text_size(self.theme.caption_size())
                .text_color(self.theme.status_attention())
                .child(self.t("settings.mcp_warning")),
        );
        if let Some(error) = &self.settings.mcp_error {
            area = area.child(
                div()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.danger())
                    .child(error.clone()),
            );
        }
        let servers = self
            .settings
            .mcp_config
            .as_ref()
            .map_or(&[][..], |config| config.servers.as_slice());
        if servers.is_empty() && editable {
            area = area.child(
                div()
                    .text_size(self.theme.body_size())
                    .text_color(self.theme.muted())
                    .child(self.t("settings.mcp_empty")),
            );
        }
        let statuses = self.studio.read(cx).agent.mcp_statuses();
        for (index, server) in servers.iter().enumerate() {
            let status = statuses
                .iter()
                .find(|(name, _)| *name == server.name)
                .map(|(_, status)| status);
            area = area.child(self.mcp_server_row(index, server, status, cx));
        }
        area = area
            .child(self.mcp_add_form(editable, cx))
            .child(self.mcp_actions(cx));
        div().flex_1().min_h_0().flex().flex_col().child(area)
    }

    fn mcp_status_text(&self, status: Option<&McpServerStatus>) -> String {
        match status {
            None | Some(McpServerStatus::Stopped) => {
                self.t("settings.mcp_status_stopped")
            }
            Some(McpServerStatus::Connecting) => {
                self.t("settings.mcp_status_connecting")
            }
            Some(McpServerStatus::Ready { tool_count }) => self.tf(
                "settings.mcp_status_ready",
                &[("count", &tool_count.to_string())],
            ),
            Some(McpServerStatus::Failed { message }) => {
                self.tf("settings.mcp_status_failed", &[("message", message)])
            }
        }
    }

    fn mcp_server_row(
        &self,
        index: usize,
        server: &McpServerConfig,
        status: Option<&McpServerStatus>,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let McpTransport::Stdio { command, args, .. } = &server.transport;
        let launch = std::iter::once(command.as_str())
            .chain(args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        let failed = matches!(status, Some(McpServerStatus::Failed { .. }));
        let status_text = if server.enabled {
            self.mcp_status_text(status)
        } else {
            self.t("settings.mcp_status_stopped")
        };
        let toggle_name = server.name.clone();
        let remove_name = server.name.clone();
        let edit_name = server.name.clone();
        div()
            .flex()
            .items_center()
            .gap_4()
            .pt_4()
            .border_t_1()
            .border_color(self.theme.line())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(self.theme.body_size())
                            .child(server.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(launch),
                    )
                    .child(
                        div()
                            .text_size(self.theme.caption_size())
                            .text_color(if failed && server.enabled {
                                self.theme.danger()
                            } else {
                                self.theme.muted()
                            })
                            .child(status_text),
                    ),
            )
            .child(
                theme::Switch::new(
                    format!("mcp-enabled-{index}"),
                    self.tf("settings.mcp_enable", &[("name", &server.name)]),
                    server.enabled,
                )
                .render(
                    &self.theme,
                    cx.listener(move |app, _event, _window, cx| {
                        app.toggle_mcp_server(&toggle_name, cx);
                    }),
                ),
            )
            .child(
                theme::Button::new(
                    format!("mcp-edit-{index}"),
                    self.t("settings.mcp_edit"),
                )
                .size(theme::ControlSize::Small)
                .render(
                    &self.theme,
                    cx.listener(move |app, _event, _window, cx| {
                        app.edit_mcp_server(&edit_name, cx);
                    }),
                ),
            )
            .child(
                theme::Button::new(
                    format!("mcp-remove-{index}"),
                    self.t("settings.mcp_remove"),
                )
                .variant(theme::ControlVariant::Danger)
                .size(theme::ControlSize::Small)
                .render(
                    &self.theme,
                    cx.listener(move |app, _event, _window, cx| {
                        app.remove_mcp_server(&remove_name, cx);
                    }),
                ),
            )
    }

    fn mcp_add_form(
        &self,
        editable: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let field = |id: &'static str,
                     key: &'static str,
                     state: &Entity<InputState>| {
            theme::TextField::new(id, self.t(key), state.clone())
                .placeholder(self.t(key))
                .render(&self.theme, cx)
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_4()
            .border_t_1()
            .border_color(self.theme.line())
            .child(
                div()
                    .text_size(self.theme.body_size())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(if self.settings.mcp_editing_name.is_some() {
                        self.t("settings.mcp_edit_title")
                    } else {
                        self.t("settings.mcp_add")
                    }),
            )
            .child(field(
                "mcp-name",
                "settings.mcp_name",
                &self.settings.mcp_name,
            ))
            .child(field(
                "mcp-command",
                "settings.mcp_command",
                &self.settings.mcp_command,
            ))
            .child(field(
                "mcp-args",
                "settings.mcp_args",
                &self.settings.mcp_args,
            ))
            .child(field(
                "mcp-auto-approve",
                "settings.mcp_auto_approve",
                &self.settings.mcp_auto_approve,
            ))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        theme::Button::new(
                            "mcp-save",
                            if self.settings.mcp_editing_name.is_some() {
                                self.t("settings.mcp_save")
                            } else {
                                self.t("settings.mcp_add")
                            },
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .disabled(!editable)
                        .render(
                            &self.theme,
                            cx.listener(|app, _event, _window, cx| {
                                app.add_mcp_server(cx);
                            }),
                        ),
                    )
                    .when(self.settings.mcp_editing_name.is_some(), |el| {
                        el.child(
                            theme::Button::new(
                                "mcp-cancel-edit",
                                self.t("settings.mcp_cancel"),
                            )
                            .size(theme::ControlSize::Small)
                            .render(
                                &self.theme,
                                cx.listener(|app, _event, _window, cx| {
                                    app.cancel_edit_mcp(cx);
                                }),
                            ),
                        )
                    }),
            )
    }

    fn mcp_actions(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        div()
            .flex()
            .gap_2()
            .pt_4()
            .border_t_1()
            .border_color(self.theme.line())
            .child(
                theme::Button::new(
                    "mcp-refresh",
                    self.t("settings.mcp_refresh"),
                )
                .size(theme::ControlSize::Small)
                .render(
                    &self.theme,
                    cx.listener(|app, _event, _window, cx| {
                        app.refresh_mcp(cx);
                    }),
                ),
            )
            .child(
                theme::Button::new(
                    "mcp-open-file",
                    self.t("settings.mcp_open_file"),
                )
                .size(theme::ControlSize::Small)
                .render(
                    &self.theme,
                    cx.listener(|app, _event, _window, cx| {
                        app.open_mcp_file(cx);
                    }),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::super::settings::Page;
    use crate::app::{FlowyApp, Screen, SessionStore};
    use flowy_agent::{McpConfig, McpServerConfig, McpTransport};
    use gpui::TestAppContext;

    fn server(name: &str) -> McpServerConfig {
        McpServerConfig {
            name: name.into(),
            enabled: false,
            transport: McpTransport::Stdio {
                command: "flowy-mcp-settings-missing-binary".into(),
                args: vec!["--stdio".into()],
                env: std::collections::BTreeMap::new(),
                cwd: None,
            },
            auto_approve: Vec::new(),
            call_timeout_secs: None,
        }
    }

    #[gpui::test]
    fn mcp_page_saves_toggles_and_removes_servers(cx: &mut TestAppContext) {
        let root = std::env::temp_dir()
            .join(format!("flowy-settings-mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (app, cx) = cx.add_window_view(|window, cx| {
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
        });
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.screen = Screen::Main;
                app.open_settings_page(Page::Mcp, cx);
                assert!(app.save_mcp(
                    McpConfig {
                        servers: vec![server("demo")],
                    },
                    cx,
                ));
                assert!(!app.save_mcp(
                    McpConfig {
                        servers: vec![server("bad name")],
                    },
                    cx,
                ));
                assert!(app.settings.mcp_error.is_some());
            });
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.reload_mcp(cx);
                assert_eq!(app.settings.mcp_error, None);
                let disk = app.studio.read(cx).agent.mcp_config().unwrap();
                assert_eq!(disk.servers.len(), 1);
                assert!(!disk.servers[0].enabled);

                app.toggle_mcp_server("demo", cx);
                assert!(
                    app.settings.mcp_config.as_ref().unwrap().servers[0]
                        .enabled
                );
                app.toggle_mcp_server("demo", cx);
                app.remove_mcp_server("demo", cx);
                let disk = app.studio.read(cx).agent.mcp_config().unwrap();
                assert_eq!(disk, McpConfig::default());
            });
        });
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
