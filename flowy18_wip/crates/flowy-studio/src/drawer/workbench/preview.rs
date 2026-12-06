//! Asynchronous file preview lifecycle hosted on [`WorkbenchDrawer`].

use std::path::PathBuf;

use gpui::Context;

use super::WorkbenchDrawer;
use crate::drawer::{
    DrawerTabId, PreviewBody, PreviewMode, load_file_preview_with_fingerprint,
    probe_file_fingerprint,
};
use crate::panel::StudioSurface;

impl WorkbenchDrawer {
    pub fn open_drawer_file_preview(
        &mut self,
        path: String,
        cx: &mut Context<'_, Self>,
    ) {
        if path.trim().is_empty() {
            return;
        }
        self.drawer_open = true;
        self.set_preview_file(Some(path), cx);
    }

    pub fn pick_drawer_workspace_file(&self, cx: &Context<'_, Self>) {
        let generation = self.generation;
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.t("drawer.quick_open_file").into()),
        });
        cx.spawn(async move |weak, cx| {
            let result = picked.await;
            let _ = weak.update(cx, |drawer, cx| {
                if drawer.generation != generation {
                    return;
                }
                let Ok(Ok(Some(paths))) = result else {
                    return;
                };
                if let Some(first) = paths.into_iter().next() {
                    drawer.open_drawer_file_preview(
                        first.to_string_lossy().into_owned(),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub(super) fn is_preview_path_failed(
        &self,
        path: &str,
        cx: &Context<'_, Self>,
    ) -> bool {
        if self.host.surface == StudioSurface::Board {
            let target_key = crate::ports::canonical_path_key(path);
            return self.host.board_failed_paths.contains(&target_key);
        }
        self.feed.read(cx).is_path_failed(path)
    }

    pub(super) fn start_preview_load(
        &mut self,
        target: String,
        cx: &Context<'_, Self>,
    ) {
        self.preview_state.clear();
        let preview_gen = self.preview_state.generation;
        let drawer_gen = self.generation;
        self.preview_state.file = Some(target.clone());
        self.preview_state.mode = PreviewMode::Rendered;
        self.preview_state.set_body(Some(PreviewBody::Loading));
        let load_path = target;
        let job = cx.background_executor().spawn(async move {
            load_file_preview_with_fingerprint(&load_path)
        });
        self.preview_state.task = Some(cx.spawn(async move |weak, cx| {
            let (loaded, fingerprint) = job.await;
            let _ = weak.update(cx, |drawer, cx| {
                if drawer.generation != drawer_gen
                    || drawer.preview_state.generation != preview_gen
                {
                    return;
                }
                if let Some(failed_path) = drawer
                    .preview_state
                    .file
                    .clone()
                    .filter(|p| drawer.is_preview_path_failed(p, cx))
                {
                    drawer.preview_state.clear();
                    if drawer.host.surface != StudioSurface::Board {
                        drawer.drawer_deck.close(&DrawerTabId::FilePreview(
                            PathBuf::from(failed_path),
                        ));
                        drawer.sync_active_drawer_tab(cx);
                    }
                    cx.emit(super::DrawerEvent::Notice(Some(
                        "verify.card.failed",
                    )));
                    return;
                }
                drawer.preview_state.set_body(Some(loaded));
                drawer.preview_state.fingerprint = fingerprint;
                drawer.preview_state.task = None;
                cx.notify();
            });
        }));
    }

    /// Re-checks `(modified, len)` metadata for the active preview file off the
    /// UI thread: performs 0 file reads if unchanged, seamlessly reloads if
    /// modified on disk, or transitions to `chat.preview_missing` if deleted.
    pub fn check_active_preview_freshness(&mut self, cx: &Context<'_, Self>) {
        if self.preview_state.task.is_some() {
            return;
        }
        let Some(target) = self.preview_state.file.clone() else {
            return;
        };
        let preview_gen = self.preview_state.generation;
        let drawer_gen = self.generation;
        let expected_fp = self.preview_state.fingerprint;
        let was_missing = matches!(
            self.preview_state.body(),
            Some(PreviewBody::Notice("chat.preview_missing"))
        );
        let job = cx.background_executor().spawn(async move {
            let live_fp = probe_file_fingerprint(&target);
            if live_fp == expected_fp && (live_fp.is_some() || was_missing) {
                return None;
            }
            if live_fp.is_none() {
                return Some((
                    PreviewBody::Notice("chat.preview_missing"),
                    None,
                ));
            }
            Some(load_file_preview_with_fingerprint(&target))
        });
        self.preview_state.refresh_task =
            Some(cx.spawn(async move |weak, cx| {
                let updated = job.await;
                let _ = weak.update(cx, |drawer, cx| {
                    if drawer.generation != drawer_gen
                        || drawer.preview_state.generation != preview_gen
                    {
                        return;
                    }
                    drawer.preview_state.refresh_task = None;
                    let Some((body, fingerprint)) = updated else {
                        return;
                    };
                    if let Some(failed_path) = drawer
                        .preview_state
                        .file
                        .clone()
                        .filter(|p| drawer.is_preview_path_failed(p, cx))
                    {
                        drawer.preview_state.clear();
                        if drawer.host.surface != StudioSurface::Board {
                            drawer.drawer_deck.close(
                                &DrawerTabId::FilePreview(PathBuf::from(
                                    failed_path,
                                )),
                            );
                            drawer.sync_active_drawer_tab(cx);
                        }
                        cx.emit(super::DrawerEvent::Notice(Some(
                            "verify.card.failed",
                        )));
                        return;
                    }
                    match &body {
                        PreviewBody::Workbook { sheets, .. } => {
                            drawer.preview_state.active_sheet = drawer
                                .preview_state
                                .active_sheet
                                .min(sheets.len().saturating_sub(1));
                        }
                        _ => {
                            drawer.preview_state.active_sheet = 0;
                        }
                    }
                    drawer.preview_state.set_body(Some(body));
                    drawer.preview_state.fingerprint = fingerprint;
                    cx.notify();
                });
            }));
    }

    /// Picks a file to preview asynchronously inside the drawer without
    /// emitting upward events; returns `(notice, refresh_trace, needs_ctx)`.
    pub fn set_preview_file_local(
        &mut self,
        path: Option<String>,
        cx: &mut Context<'_, Self>,
    ) -> (Option<&'static str>, bool, bool) {
        let was_open = self.drawer_open;
        let prev_ix = self.drawer_deck.active_index();
        let prev_tab = self.drawer_deck.active().clone();
        if let Some(target) = path.as_deref()
            && self.is_preview_path_failed(target, cx)
        {
            self.preview_state.clear();
            let (refresh_trace, needs_ctx) = if self.host.surface
                == StudioSurface::Board
            {
                (false, false)
            } else {
                self.drawer_deck
                    .close(&DrawerTabId::FilePreview(PathBuf::from(target)));
                self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
                (true, self.sync_active_drawer_tab_local(true, cx))
            };
            return (Some("verify.card.failed"), refresh_trace, needs_ctx);
        }
        let Some(target) = path else {
            self.preview_state.clear();
            if self.host.surface == StudioSurface::Board {
                cx.notify();
                return (None, false, false);
            }
            if let DrawerTabId::FilePreview(active_path) =
                self.drawer_deck.active().clone()
            {
                self.drawer_deck
                    .close(&DrawerTabId::FilePreview(active_path));
            }
            if matches!(self.drawer_deck.active(), DrawerTabId::FilePreview(_))
            {
                self.drawer_deck.set_active(&DrawerTabId::Deliverables);
            }
            self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
            let needs_ctx = self.sync_active_drawer_tab_local(true, cx);
            return (None, true, needs_ctx);
        };
        if self.host.surface != StudioSurface::Board {
            self.inspected_work = None;
            self.drawer_deck.open_or_focus(DrawerTabId::FilePreview(
                PathBuf::from(&target),
            ));
            self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
        }
        self.start_preview_load(target, cx);
        cx.notify();
        (None, false, false)
    }

    /// Picks a file to preview asynchronously inside the drawer; `None` closes
    /// the active file preview tab (or clears Board preview).
    pub fn set_preview_file(
        &mut self,
        path: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        let (notice, refresh_trace, needs_ctx) =
            self.set_preview_file_local(path, cx);
        if needs_ctx {
            cx.emit(super::DrawerEvent::RefreshActiveContextReports);
        }
        if refresh_trace {
            cx.emit(super::DrawerEvent::RefreshTraceCache);
        }
        if let Some(notice) = notice {
            cx.emit(super::DrawerEvent::Notice(Some(notice)));
        }
    }

    pub fn set_preview_state_mode(
        &mut self,
        mode: PreviewMode,
        cx: &mut Context<'_, Self>,
    ) {
        if self.preview_state.mode != mode {
            self.preview_state.mode = mode;
            cx.notify();
        }
    }

    pub fn set_preview_active_sheet(
        &mut self,
        sheet_idx: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let max_idx = match self.preview_state.body() {
            Some(PreviewBody::Workbook { sheets, .. }) => {
                sheets.len().saturating_sub(1)
            }
            _ => 0,
        };
        let clamped = sheet_idx.min(max_idx);
        if self.preview_state.active_sheet != clamped {
            self.preview_state.active_sheet = clamped;
            self.preview_state.copied_generation = None;
            self.preview_state.copy_task = None;
            cx.notify();
        }
    }

    pub fn copy_preview_state(
        &mut self,
        generation: u64,
        text: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.preview_state.generation != generation {
            return;
        }
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        let drawer_gen = self.generation;
        self.preview_state.copied_generation = Some(generation);
        self.preview_state.copy_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(crate::motion::DRAWER_COPY_FEEDBACK)
                .await;
            let _ = weak.update(cx, |drawer, cx| {
                if drawer.generation == drawer_gen
                    && drawer.preview_state.copied_generation
                        == Some(generation)
                {
                    drawer.preview_state.copied_generation = None;
                    drawer.preview_state.copy_task = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use crate::panel::StudioPanel;

    #[gpui::test]
    fn reset_local_bumps_generation_and_fences_inflight_preview_load(
        cx: &mut TestAppContext,
    ) {
        let root =
            crate::test_support::temp_test_path("workbench-drawer-reset-fence");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create test root");
        let md_path = root.join("report.md");
        std::fs::write(&md_path, "# Quarterly Summary\n\nAll green.")
            .expect("write markdown fixture");
        let md_str = md_path.to_string_lossy().into_owned();

        let (panel, vcx) = cx.add_window_view(|window, cx| {
            let ui = flowy_ui::UiContext::new(
                flowy_ui::ThemeOptions::default(),
                false,
                cx,
            );
            StudioPanel::new(
                crate::test_support::test_studio_config(root.clone()),
                ui,
                window,
                cx,
            )
        });

        let gen_before = panel.update(vcx, |panel, cx| {
            panel.set_preview_file(Some(md_str.clone()), cx);
            let drawer = panel.drawer.read(cx);
            assert_eq!(
                drawer.preview_state.file.as_deref(),
                Some(md_str.as_str())
            );
            assert!(drawer.preview_state.task.is_some());
            let before = drawer.generation;
            let meta_before = drawer.drawer_meta_generation;
            panel.reset_drawer(cx);
            let after = panel.drawer.read(cx);
            assert_ne!(
                after.generation, before,
                "reset_local must bump generation"
            );
            assert_ne!(
                after.drawer_meta_generation, meta_before,
                "reset_local must bump drawer_meta_generation"
            );
            assert!(after.preview_state.file.is_none());
            assert!(after.preview_state.body().is_none());
            assert!(after.preview_state.task.is_none());
            assert!(!after.drawer_open);
            after.generation
        });

        // Drain background executors: stale preview load must not repopulate state.
        vcx.run_until_parked();

        panel.read_with(vcx, |panel, cx| {
            let drawer = panel.drawer.read(cx);
            assert_eq!(drawer.generation, gen_before);
            assert!(
                drawer.preview_state.file.is_none()
                    && drawer.preview_state.body().is_none(),
                "stale in-flight preview load must be fenced after reset_local"
            );
            assert!(!drawer.drawer_open);
        });

        drop(panel);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn toggle_deliverables_closing_drawer_clears_drawer_popovers_and_step_copy(
        cx: &mut TestAppContext,
    ) {
        let root = crate::test_support::temp_test_path(
            "workbench-drawer-toggle-close",
        );
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create test root");

        let (panel, vcx) = cx.add_window_view(|window, cx| {
            let ui = flowy_ui::UiContext::new(
                flowy_ui::ThemeOptions::default(),
                false,
                cx,
            );
            StudioPanel::new(
                crate::test_support::test_studio_config(root.clone()),
                ui,
                window,
                cx,
            )
        });

        panel.update(vcx, |panel, cx| {
            panel.toggle_deliverables(cx);
            assert!(panel.drawer.read(cx).drawer_open);
            panel.open_popover(crate::panel::ActivePopover::DrawerAddTab);
            panel.drawer.update(cx, |drawer, cx| {
                drawer.copy_drawer_step_text(
                    "t0-s0".to_owned(),
                    "step payload".to_owned(),
                    cx,
                );
                assert!(drawer.steps_drawer.copied.is_some());
            });

            panel.toggle_deliverables(cx);
            assert!(!panel.drawer.read(cx).drawer_open);
            assert_eq!(
                panel.popover,
                crate::panel::ActivePopover::None,
                "closing drawer via toggle_deliverables must dismiss drawer popovers"
            );
            assert!(
                panel.drawer.read(cx).steps_drawer.copied.is_none(),
                "reset_local must clear steps_drawer.copied so bumped generation never orphans Copied"
            );
        });

        drop(panel);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn inspect_diagnostics_focuses_span_while_trace_modal_open_on_chat(
        cx: &mut TestAppContext,
    ) {
        let root =
            crate::test_support::temp_test_path("workbench-drawer-trace-focus");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create test root");

        let (panel, vcx) = cx.add_window_view(|window, cx| {
            let ui = flowy_ui::UiContext::new(
                flowy_ui::ThemeOptions::default(),
                false,
                cx,
            );
            StudioPanel::new(
                crate::test_support::test_studio_config(root.clone()),
                ui,
                window,
                cx,
            )
        });

        panel.update(vcx, |panel, cx| {
            let sid = panel.agent.create_session().expect("create session");
            panel.open_session(&sid, cx);
            panel.status = flowy_agent::TurnStatus::Error {
                message: "upstream 502 error".into(),
            };
            panel.open_board_agent_trace(
                crate::board::state::ROUTER_AGENT_ID.to_owned(),
                sid.clone(),
                "Lead".to_owned(),
                crate::ports::AgentPersonaRole::Lead,
                cx,
            );
            assert!(panel.board_state(cx).active_modal.is_some());

            panel.handle_inspect(
                crate::ports::InspectRequest::Diagnostics {
                    session_id: Some(sid.clone()),
                    sub_view: crate::ports::DiagnosticsSubView::Calls,
                    filter: Some(crate::ports::TraceFilter::WarnAndError),
                    focus: Some(crate::ports::InspectFocus::TurnError),
                },
                cx,
            );
            let drawer = panel.drawer.read(cx);
            assert!(
                drawer.host.cached_diagnostics.is_some(),
                "refresh_trace_cache must push fresh diagnostics into drawer host even while AgentTrace modal is open on Chat"
            );
            assert!(
                drawer.diagnostics_drawer.focused_span_id.is_some(),
                "apply_diagnostics_focus must resolve LatestError against freshly synced spans"
            );
        });

        drop(panel);
        let _ = std::fs::remove_dir_all(root);
    }
}
