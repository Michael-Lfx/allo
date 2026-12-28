//! Asynchronous file preview lifecycle hosted on [`WorkbenchDrawer`].

use std::path::PathBuf;

use gpui::Context;

use super::WorkbenchDrawer;
use crate::drawer::{
    DrawerTabId, PreviewBody, PreviewMode, PreviewSourceMeta,
    load_file_preview_with_fingerprint, probe_file_fingerprint,
};
use crate::panel::StudioSurface;

impl WorkbenchDrawer {
    /// Resolves source-work provenance for a local workspace file strictly by
    /// canonical full path inside the active Work scope or by an explicit
    /// `task_id == work_id` match (never by basename/filename).
    #[must_use]
    pub fn resolve_workspace_file_source(
        &self,
        path: &str,
        undo_task_id: Option<&str>,
    ) -> PreviewSourceMeta {
        let target_key = crate::ports::canonical_path_key(path);
        let active_session = self.cached_active_session_id();
        if !target_key.is_empty()
            && let Some(work) = self.active_scope.as_work()
            && self
                .active_scope
                .matches_active_session(active_session.as_deref())
            && work.workspace_files.iter().any(|item| {
                crate::ports::canonical_path_key(&item.entry.path) == target_key
            })
        {
            return PreviewSourceMeta {
                artifact_id: None,
                source_root_session_id: Some(work.root_session_id.clone()),
                source_work_id: Some(work.work_id.clone()),
                source_work_title: Some(work.title.clone()),
            };
        }
        if let Some(task_id) = undo_task_id.filter(|id| !id.trim().is_empty()) {
            let child_works = self.active_session_child_works_shared();
            if let Some(work) = child_works.iter().find(|work| {
                work.work_id == task_id && work.work_id != work.root_session_id
            }) {
                return PreviewSourceMeta {
                    artifact_id: None,
                    source_root_session_id: Some(work.root_session_id.clone()),
                    source_work_id: Some(work.work_id.clone()),
                    source_work_title: Some(work.title.clone()),
                };
            }
        }
        PreviewSourceMeta::default()
    }

    pub fn open_drawer_file_preview(
        &mut self,
        path: String,
        cx: &mut Context<'_, Self>,
    ) {
        if path.trim().is_empty() {
            return;
        }
        let source = self.resolve_workspace_file_source(&path, None);
        self.open_drawer_file_preview_with_source(path, source, cx);
    }

    /// Opens a read-only inline file preview annotated with optional source
    /// work provenance (`artifact_id` / `work_id`) without changing the active
    /// composer input target.
    pub fn open_drawer_file_preview_with_source(
        &mut self,
        path: String,
        source: PreviewSourceMeta,
        cx: &mut Context<'_, Self>,
    ) {
        if path.trim().is_empty() {
            return;
        }
        self.drawer_open = true;
        let (notice, refresh_trace, needs_ctx) =
            self.set_preview_file_local_with_source(Some(path), source, cx);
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

    pub(super) fn is_preview_callback_current(
        &self,
        drawer_gen: u64,
        preview_gen: u64,
        expected_file: &str,
        expected_artifact_id: Option<&str>,
        expected_work_id: Option<&str>,
    ) -> bool {
        if self.generation != drawer_gen
            || self.preview_state.generation != preview_gen
            || self.preview_state.file.as_deref() != Some(expected_file)
            || self.preview_state.artifact_id.as_deref() != expected_artifact_id
        {
            return false;
        }
        self.active_scope.work_id() == expected_work_id
    }

    pub fn pick_drawer_workspace_file(&self, cx: &Context<'_, Self>) {
        let generation = self.generation;
        let access = self.agent.context_generation();
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.t("drawer.quick_open_file").into()),
        });
        cx.spawn(async move |weak, cx| {
            let result = picked.await;
            let _ = weak.update(cx, |drawer, cx| {
                if drawer.generation != generation
                    || drawer.agent.context_generation() != access
                {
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

    pub(in crate::drawer) fn is_preview_path_failed(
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

    fn discard_revoked_artifact(
        &mut self,
        path: &str,
        cx: &Context<'_, Self>,
    ) -> bool {
        if self.host.surface == StudioSurface::Board
            || !self.preview_sources.get(path).is_some_and(|source| {
                source.artifact_id.is_some()
                    && !self.recent_source_available(path, source, cx)
            })
        {
            return false;
        }
        self.evict_preview_path(path);
        true
    }

    pub(super) fn evict_preview_path(&mut self, path: &str) {
        let removed = self.preview_sources.remove(path);
        self.recent_files.retain(|(file, _)| file != path);
        if self.pending_keep_preview.as_ref().is_some_and(|keep| {
            keep.path.as_deref() == Some(path)
                || keep.artifact_id.is_some()
                    && keep.artifact_id.as_ref()
                        == removed
                            .as_ref()
                            .and_then(|meta| meta.artifact_id.as_ref())
        }) {
            self.pending_keep_preview = None;
        }
        self.drawer_deck
            .close(&DrawerTabId::FilePreview(PathBuf::from(path)));
        if self.preview_state.file.as_deref() == Some(path) {
            self.preview_state.clear();
        }
    }

    pub(super) fn start_preview_load(
        &mut self,
        target: String,
        cx: &Context<'_, Self>,
    ) {
        let source = self
            .preview_sources
            .get(&target)
            .cloned()
            .unwrap_or_default();
        self.start_preview_load_with_source(target, source, cx);
    }

    pub(super) fn start_preview_load_with_source(
        &mut self,
        target: String,
        source: PreviewSourceMeta,
        cx: &Context<'_, Self>,
    ) {
        self.preview_state.clear();
        let preview_gen = self.preview_state.generation;
        let drawer_gen = self.generation;
        let access = self.agent.context_generation();
        if self.host.surface != StudioSurface::Board {
            self.preview_sources.insert(target.clone(), source.clone());
            if self.discard_revoked_artifact(&target, cx) {
                return;
            }
        }
        self.preview_state.file = Some(target.clone());
        self.preview_state.artifact_id = source.artifact_id;
        self.preview_state.source_root_session_id =
            source.source_root_session_id;
        self.preview_state.source_work_id = source.source_work_id;
        self.preview_state.source_work_title = source.source_work_title;
        self.preview_state.mode = PreviewMode::Rendered;
        self.preview_state.set_body(Some(PreviewBody::Loading));
        let expected_file = target.clone();
        let expected_artifact_id = self.preview_state.artifact_id.clone();
        let expected_work_id = self.active_scope.work_id().map(str::to_owned);
        let load_path = target;
        let job = cx.background_executor().spawn(async move {
            load_file_preview_with_fingerprint(&load_path)
        });
        self.preview_state.task = Some(cx.spawn(async move |weak, cx| {
            let (loaded, fingerprint) = job.await;
            let _ = weak.update(cx, |drawer, cx| {
                if drawer.agent.context_generation() != access
                    || !drawer.is_preview_callback_current(
                        drawer_gen,
                        preview_gen,
                        &expected_file,
                        expected_artifact_id.as_deref(),
                        expected_work_id.as_deref(),
                    )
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
                if drawer.discard_revoked_artifact(&expected_file, cx) {
                    cx.notify();
                    return;
                }
                drawer.record_preview_result(&expected_file, &loaded, cx);
                drawer.preview_state.set_body(Some(loaded));
                drawer.preview_state.fingerprint = fingerprint;
                drawer.preview_state.task = None;
                cx.notify();
            });
        }));
    }

    // The catalog can change without a context-generation bump. Never infer
    // continued access from a cached path or a matching filename.
    pub(crate) fn recent_source_available(
        &self,
        path: &str,
        source: &PreviewSourceMeta,
        cx: &Context<'_, Self>,
    ) -> bool {
        if self.is_preview_path_failed(path, cx) {
            return false;
        }
        let (Some(root), Some(work)) = (
            source.source_root_session_id.as_deref(),
            source.source_work_id.as_deref(),
        ) else {
            return source == &PreviewSourceMeta::default();
        };
        if self.cached_active_session_id().as_deref() != Some(root)
            || self.active_scope.work_id().is_some_and(|id| id != work)
            || !self.active_session_child_works_shared().iter().any(|item| {
                item.work_id == work && item.root_session_id == root
            })
        {
            return false;
        }
        if let Some(id) = source.artifact_id.as_deref() {
            return self.feed.read(cx).preview_artifact_available(id, work);
        }
        if let Some(scope) = self.active_scope.as_work() {
            let key = crate::ports::canonical_path_key(path);
            return !key.is_empty()
                && scope.workspace_files.iter().any(|item| {
                    crate::ports::canonical_path_key(&item.entry.path) == key
                });
        }
        self.feed.read(cx).contains_workspace_file(path)
    }

    pub(in crate::drawer) fn reopen_recent_file(
        &mut self,
        path: &str,
        source: &PreviewSourceMeta,
        cx: &mut Context<'_, Self>,
    ) {
        if !self
            .recent_files
            .iter()
            .any(|(file, meta)| file == path && meta == source)
        {
            return;
        }
        if !self.recent_source_available(path, source, cx) {
            self.discard_revoked_artifact(path, cx);
            self.recent_files.retain(|(file, _)| file != path);
            cx.emit(super::DrawerEvent::Notice(Some(
                "library.source.unavailable",
            )));
            cx.notify();
            return;
        }
        if let Some(id) = &source.artifact_id {
            // Re-resolve the manifest and the workspace boundary in the host.
            cx.emit(super::DrawerEvent::PreviewArtifact(id.clone()));
        } else {
            self.open_drawer_file_preview_with_source(
                path.to_owned(),
                source.clone(),
                cx,
            );
        }
    }

    pub(in crate::drawer) fn clear_recent_files(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.recent_files.clear();
        cx.notify();
    }

    fn record_preview_result(
        &mut self,
        path: &str,
        body: &PreviewBody,
        cx: &Context<'_, Self>,
    ) {
        if self.host.surface == StudioSurface::Board
            || self.drawer_deck.active()
                != &DrawerTabId::FilePreview(PathBuf::from(path))
        {
            return;
        }
        self.recent_files.retain(|(file, _)| file != path);
        if !matches!(body, PreviewBody::Notice(_) | PreviewBody::Loading)
            && let Some(source) = self.preview_sources.get(path)
            && self.recent_source_available(path, source, cx)
        {
            self.recent_files
                .insert(0, (path.to_owned(), source.clone()));
            self.recent_files.truncate(12);
        }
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
        if self.discard_revoked_artifact(&target, cx) {
            return;
        }
        let preview_gen = self.preview_state.generation;
        let drawer_gen = self.generation;
        let access = self.agent.context_generation();
        let expected_file = target.clone();
        let expected_artifact_id = self.preview_state.artifact_id.clone();
        let expected_work_id = self.active_scope.work_id().map(str::to_owned);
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
                    if drawer.agent.context_generation() != access
                        || !drawer.is_preview_callback_current(
                            drawer_gen,
                            preview_gen,
                            &expected_file,
                            expected_artifact_id.as_deref(),
                            expected_work_id.as_deref(),
                        )
                    {
                        return;
                    }
                    if drawer.discard_revoked_artifact(&expected_file, cx) {
                        cx.notify();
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
                    drawer.record_preview_result(&expected_file, &body, cx);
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
        self.set_preview_file_local_with_source(
            path,
            PreviewSourceMeta::default(),
            cx,
        )
    }

    fn set_preview_file_local_with_source(
        &mut self,
        path: Option<String>,
        source: PreviewSourceMeta,
        cx: &mut Context<'_, Self>,
    ) -> (Option<&'static str>, bool, bool) {
        self.pending_keep_preview = None;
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
        self.start_preview_load_with_source(target, source, cx);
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
            panel.open_popover(crate::panel::ActivePopover::DrawerDiagCopy);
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

    #[gpui::test]
    fn d06_drawer_transitions_keep_preview_and_late_callback_fence(
        cx: &mut TestAppContext,
    ) {
        let root =
            crate::test_support::temp_test_path("workbench-drawer-d06-scope");
        let _ = std::fs::remove_dir_all(&root);
        let sessions = root.join("sessions");
        let dir_a = root.join("a");
        std::fs::create_dir_all(&sessions).expect("create sessions dir");
        std::fs::create_dir_all(&dir_a).expect("create dir a");
        let file_a = dir_a.join("quote.md");
        std::fs::write(&file_a, "# Quote A").expect("write quote A");
        let file_a_str = file_a.to_string_lossy().into_owned();
        std::fs::write(
            sessions.join("history.json"),
            serde_json::json!({
                "active": "r-main",
                "sessions": [
                    {
                        "id": "r-main",
                        "title": "Main Router",
                        "titled": true,
                        "updated_at": 100,
                        "role": "router",
                        "status": {"kind": "idle"},
                        "messages": [
                            {
                                "id": "rm-u1",
                                "role": "user",
                                "content": [{"type": "text", "text": "Prepare Work A and Work B"}],
                                "source": {"kind": "user"}
                            }
                        ]
                    },
                    {
                        "id": "w-a",
                        "title": "Work A",
                        "titled": true,
                        "updated_at": 110,
                        "role": "worker",
                        "root_session_id": "r-main",
                        "access_mode": "read_write",
                        "status": {"kind": "completed"},
                        "messages": [
                            {
                                "id": "wa-u1",
                                "role": "user",
                                "content": [{"type": "text", "text": "Draft quote A"}],
                                "source": {"kind": "user"}
                            }
                        ]
                    },
                    {
                        "id": "w-b",
                        "title": "Work B",
                        "titled": true,
                        "updated_at": 120,
                        "role": "worker",
                        "root_session_id": "r-main",
                        "access_mode": "read_write",
                        "status": {"kind": "running"},
                        "messages": [
                            {
                                "id": "wb-u1",
                                "role": "user",
                                "content": [{"type": "text", "text": "Review quote B"}],
                                "source": {"kind": "user"}
                            }
                        ]
                    }
                ]
            })
            .to_string(),
        )
        .expect("write history.json");

        let store_root = root.clone();
        let (panel, vcx) = cx.add_window_view(move |window, cx| {
            let ui = flowy_ui::UiContext::new(
                flowy_ui::ThemeOptions::default(),
                false,
                cx,
            );
            StudioPanel::new(
                crate::test_support::test_studio_config(store_root),
                ui,
                window,
                cx,
            )
        });
        vcx.run_until_parked();
        panel.update(vcx, |panel, _| {
            let init_deadline =
                std::time::Instant::now() + std::time::Duration::from_secs(20);
            while panel.agent.is_initializing() {
                assert!(
                    std::time::Instant::now() < init_deadline,
                    "panel agent initialization did not finish within 20s"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        });
        vcx.run_until_parked();

        // 1. Closed stays closed on work switch; read-only preview leaves composer target intact.
        let (gen_a, pgen_a) = panel.update(vcx, |panel, cx| {
            panel.workspace_width_px = 1280.0;
            panel.agent.bind_opus_for_test("r-main").unwrap();
            assert!(panel.agent.is_opus_session("r-main"));
            panel.open_session("r-main", cx);
            // Opening a session updates the live agent before the drawer's
            // read snapshot. Publish the matching root and its workers first.
            panel.refresh_board_now(cx);
            let snapshot = panel.read_snapshot();
            assert_eq!(snapshot.active_session_id.as_deref(), Some("r-main"));
            assert!(snapshot.sessions.iter().any(|s| s.summary.id == "r-main"
                && s.child_works.iter().any(|w| w.work_id == "w-a")));
            assert!(!panel.open_drawer_work_file_preview(
                file_a_str.clone(), Some("art-a".into()), Some("r-main".into()),
                Some("w-a".into()), Some("Work A".into()), cx,
            ), "until catalog publication, let the host display the committed artifact");
            assert!(!panel.is_drawer_open(cx));
            panel.set_artifacts(
                vec![
                    serde_json::from_value(serde_json::json!({
                        "id":"art-a","title":"Quote","source_session_id":"w-a"
                    }))
                    .unwrap(),
                ],
                cx,
            );
            assert!(!panel.drawer.read(cx).is_open());
            assert!(panel.open_work_in_main_stage(
                "r-main",
                "w-a",
                "Work A".into(),
                cx,
            ));
            assert!(
                !panel.drawer.read(cx).is_open(),
                "D06: switching work while drawer is closed must keep it closed"
            );
            assert_eq!(
                panel.drawer.read(cx).active_scope.work_id(),
                Some("w-a")
            );

            let revision = panel
                .revision_target
                .clone()
                .expect("explicit Work A revision");
            assert_eq!(revision.root_session_id, "r-main");
            assert_eq!(revision.work_id, "w-a");
            panel.open_drawer_work_file_preview(
                file_a_str.clone(),
                Some("art-a".into()),
                Some("r-main".into()),
                Some("w-a".into()),
                Some("Work A".into()),
                cx,
            );
            assert_eq!(panel.revision_target.as_ref(), Some(&revision));
            assert_eq!(panel.active_work_stage_ids(), Some(("r-main", "w-a")));
            let drawer = panel.drawer.read(cx);
            assert!(drawer.is_open());
            assert!(drawer.preview_state.task.is_some());
            (drawer.generation, drawer.preview_state.generation)
        });

        // 2. Wide switch from w-a to w-b stays open, clears preview, and drops late load.
        panel.update(vcx, |panel, cx| {
            assert!(panel.open_work_in_main_stage(
                "r-main",
                "w-b",
                "Work B".into(),
                cx,
            ));
            let drawer = panel.drawer.read(cx);
            assert!(drawer.is_open());
            assert_eq!(drawer.active_scope.work_id(), Some("w-b"));
            assert_ne!(drawer.generation, gen_a);
            assert!(drawer.preview_state.file.is_none());
            assert_eq!(
                drawer.drawer_deck.active(),
                &crate::drawer::DrawerTabId::Blank
            );
            assert!(!drawer.is_preview_callback_current(
                gen_a,
                pgen_a,
                &file_a_str,
                Some("art-a"),
                Some("w-a"),
            ));
        });
        vcx.run_until_parked();
        panel.read_with(vcx, |panel, cx| {
            let drawer = panel.drawer.read(cx);
            assert!(
                drawer.preview_state.file.is_none()
                    && drawer.preview_state.body().is_none(),
                "D06: late async preview from Work A must be dropped after switching to Work B"
            );
        });

        // 3. Explicit keep-preview rejects mismatched artifact_id (same filename/path)
        //    and preserves preview only when artifact_id matches exactly.
        panel.update(vcx, |panel, cx| {
            panel.return_to_router_stage(cx);
            assert!(panel.revision_target.is_none());
            panel.open_drawer_work_file_preview(
                file_a_str.clone(),
                Some("art-a".into()),
                Some("r-main".into()),
                Some("w-a".into()),
                Some("Work A".into()),
                cx,
            );
            assert!(panel.revision_target.is_none(), "read-only preview from the Router must not arm revision");
            assert!(panel.active_work_stage_ids().is_none());
            assert!(panel.drawer.read(cx).preview_state.task.is_some());
            panel.drawer.update(cx, |drawer, _| {
                drawer.arm_keep_preview_for_revision(
                    crate::drawer::PreviewKeepTarget {
                        root_session_id: "r-main".into(),
                        work_id: "w-a".into(),
                        artifact_id: Some("art-b".into()),
                        path: Some(file_a_str.clone()),
                    },
                );
            });
            assert!(panel.open_work_in_main_stage(
                "r-main",
                "w-a",
                "Work A".into(),
                cx,
            ));
            assert!(
                panel.drawer.read(cx).preview_state.file.is_none(),
                "mismatched artifact_id must not retain preview on work switch"
            );

            panel.return_to_router_stage(cx);
            let other_file = dir_a.join("sibling.md");
            std::fs::write(&other_file, "# Sibling")
                .expect("write sibling fixture");
            let other_str = other_file.to_string_lossy().into_owned();
            let (gen_before_keep, pgen_before_keep) =
                panel.drawer.update(cx, |drawer, cx| {
                    drawer.open_drawer_file_preview(other_str.clone(), cx);
                    drawer.open_work_inspector_local(
                        crate::drawer::InspectedWork::Session {
                            id: "w-b".into(),
                            title: "Work B".into(),
                        },
                        cx,
                    );
                    drawer.open_drawer_file_preview_with_source(
                        file_a_str.clone(),
                        crate::drawer::PreviewSourceMeta {
                            artifact_id: Some("art-a".into()),
                            source_root_session_id: Some("r-main".into()),
                            source_work_id: Some("w-a".into()),
                            source_work_title: Some("Work A".into()),
                        },
                        cx,
                    );
                    drawer.deliverables =
                        Some(crate::drawer::DeliverablesSource::Latest(vec![
                            flowy_agent::FileEntry {
                                path: other_str.clone(),
                                change: flowy_agent::FileChangeKind::Add,
                                added: 1,
                                removed: 0,
                                binary: false,
                            },
                        ]));
                    drawer.deliverable_statuses.insert(
                        crate::ports::canonical_path_key(&other_str),
                        crate::drawer::FileIndexStatus::MissingOrMoved,
                    );
                    drawer.stale_verify_artifact_path = Some(other_str.clone());
                    drawer.arm_keep_preview_for_revision(
                        crate::drawer::PreviewKeepTarget {
                            root_session_id: "r-main".into(),
                            work_id: "w-a".into(),
                            artifact_id: Some("art-a".into()),
                            path: Some(file_a_str.clone()),
                        },
                    );
                    (drawer.generation, drawer.preview_state.generation)
                });
            assert!(panel.open_work_in_main_stage(
                "r-main",
                "w-a",
                "Work A".into(),
                cx,
            ));
            let drawer = panel.drawer.read(cx);
            assert!(drawer.is_open());
            assert_ne!(
                drawer.generation, gen_before_keep,
                "R-6: keep_preview must still bump generation to fence old work tasks"
            );
            assert!(!drawer.is_preview_callback_current(
                gen_before_keep,
                pgen_before_keep,
                &file_a_str,
                Some("art-a"),
                None,
            ));
            assert!(drawer.inspected_work.is_none());
            assert!(drawer.inspected_work_cache.is_empty());
            assert!(drawer.deliverables.is_none());
            assert!(drawer.deliverable_statuses.is_empty());
            assert!(drawer.stale_verify_artifact_path.is_none());
            assert!(
                !drawer.drawer_deck.contains(
                    &crate::drawer::DrawerTabId::FilePreview(
                        std::path::PathBuf::from(&other_str),
                    )
                ),
                "R-6: sibling FilePreview tab must close when keeping matched preview"
            );
            assert!(
                !drawer.drawer_deck.contains(
                    &crate::drawer::DrawerTabId::WorkInspector("w-b".into())
                ),
                "R-6: sibling WorkInspector tab must close when keeping matched preview"
            );
            assert_eq!(
                drawer.drawer_deck.active(),
                &crate::drawer::DrawerTabId::FilePreview(
                    std::path::PathBuf::from(&file_a_str),
                )
            );
            assert_eq!(
                drawer.preview_state.file.as_deref(),
                Some(file_a_str.as_str())
            );
            assert_eq!(
                drawer.preview_state.artifact_id.as_deref(),
                Some("art-a")
            );
            assert!(drawer.is_preview_callback_current(
                drawer.generation,
                drawer.preview_state.generation,
                &file_a_str,
                Some("art-a"),
                Some("w-a"),
            ));
            assert!(!drawer.is_preview_callback_current(
                drawer.generation,
                drawer.preview_state.generation,
                &file_a_str,
                Some("art-a"),
                None,
            ));
            assert!(!drawer.is_preview_callback_current(
                drawer.generation,
                drawer.preview_state.generation,
                &file_a_str,
                Some("art-b"),
                Some("w-a"),
            ));
        });
        vcx.run_until_parked();
        panel.read_with(vcx, |panel, cx| {
            let drawer = panel.drawer.read(cx);
            assert!(
                matches!(
                    drawer.preview_state.body(),
                    Some(crate::drawer::PreviewBody::Markdown(_))
                ),
                "retained preview should finish loading after Router -> source Work switch"
            );
        });

        // Removing A from the catalog must evict its inactive tab and stale
        // click target without disturbing B, even if both files still exist.
        let file_b = root.join("still-visible.md");
        std::fs::write(&file_b, "# Still here").unwrap();
        let path_b = file_b.to_string_lossy().into_owned();
        let source = panel.update(vcx, |panel, cx| {
            panel.drawer.update(cx, |drawer, cx| {
                let source = drawer
                    .recent_files
                    .iter()
                    .find(|(path, _)| path == &file_a_str)
                    .expect("successful preview enters history")
                    .1
                    .clone();
                assert!(drawer.recent_source_available(
                    &file_a_str,
                    &source,
                    cx
                ));
                drawer.open_drawer_file_preview(path_b.clone(), cx);
                source
            })
        });
        vcx.run_until_parked();
        panel.update(vcx, |panel, cx| {
            use crate::drawer::DrawerTabId;
            let tab_a = DrawerTabId::FilePreview(file_a.clone());
            let tab_b = DrawerTabId::FilePreview(file_b.clone());
            let before = panel.drawer.read(cx);
            assert!(before.drawer_deck.contains(&tab_a));
            assert_eq!(before.drawer_deck.active(), &tab_b);
            let generation = before.generation;
            let preview_gen = before.preview_state.generation;
            panel.set_artifacts(Vec::new(), cx);
            panel.drawer.update(cx, |drawer, cx| {
                assert!(flowy_core::fs::exists(&file_a).unwrap());
                assert_eq!(generation, drawer.generation);
                assert!(!drawer.recent_source_available(
                    &file_a_str,
                    &source,
                    cx
                ));
                assert!(!drawer.drawer_deck.contains(&tab_a));
                assert!(!drawer.preview_sources.contains_key(&file_a_str));
                assert_eq!(drawer.recent_files.len(), 1);
                assert_eq!(drawer.recent_files[0].0, path_b);
                drawer.reopen_recent_file(&file_a_str, &source, cx);
                assert_eq!(drawer.drawer_deck.active(), &tab_b);
                assert_eq!(drawer.preview_state.generation, preview_gen);
                assert_eq!(
                    drawer.preview_state.file.as_deref(),
                    Some(path_b.as_str())
                );
                assert!(drawer.preview_sources.contains_key(&path_b));
                assert!(drawer.preview_state.task.is_none());
                assert!(matches!(
                    drawer.preview_state.body(),
                    Some(crate::drawer::PreviewBody::Markdown(_))
                ));
            });
        });

        // 4. Narrow/overlay mode closes drawer on work switch.
        panel.update(vcx, |panel, cx| {
            panel.workspace_width_px = 919.0;
            assert!(panel.drawer.read(cx).is_open());
            assert!(panel.open_work_in_main_stage(
                "r-main",
                "w-b",
                "Work B".into(),
                cx,
            ));
            let drawer = panel.drawer.read(cx);
            assert!(
                !drawer.is_open(),
                "D06: switching work in narrow/overlay mode must close drawer"
            );
            assert_eq!(drawer.active_scope.work_id(), Some("w-b"));
        });

        // 5. R-5 deliverable_count cache hits under unchanged scope/feed and
        //    invalidates on scope/session change; R-6 reset_local restores Router
        //    and resolve_workspace_file_source matches only by full path / task_id.
        panel.update(vcx, |panel, cx| {
            let shared_works: std::sync::Arc<[flowy_agent::ChildWorkSummary]> =
                std::sync::Arc::from(panel.agent.child_works("r-main"));
            panel.drawer.update(cx, |drawer, cx| {
                drawer.sync_read_context_quiet(
                    Some("r-main".into()),
                    None,
                    std::sync::Arc::clone(&shared_works),
                );
                let got_shared = drawer.active_session_child_works_shared();
                assert!(std::sync::Arc::ptr_eq(&shared_works, &got_shared));

                let mut delivered = std::collections::HashSet::new();
                delivered.insert("art-a".to_owned());
                drawer.active_scope = crate::drawer::DrawerScope::Work(
                    Box::new(crate::drawer::WorkDrawerScope {
                        root_session_id: "r-main".into(),
                        work_id: "w-a".into(),
                        title: "Work A".into(),
                        delivered_artifact_ids: delivered,
                        authorized_artifact_ids:
                            std::collections::HashSet::new(),
                        workspace_files: vec![crate::feed::DeliverableItem {
                            entry: flowy_agent::FileEntry {
                                path: file_a_str.clone(),
                                change: flowy_agent::FileChangeKind::Add,
                                added: 1,
                                removed: 0,
                                binary: false,
                            },
                            badge: None,
                        }],
                    }),
                );
                drawer.bump_scope_rev();
                drawer.deliverable_count_recomputes.set(0);

                assert_eq!(drawer.deliverable_count(cx), 1);
                assert_eq!(drawer.deliverable_count(cx), 1);
                assert_eq!(
                    drawer.deliverable_count_recomputes.get(),
                    1,
                    "R-5: repeated deliverable_count calls must hit cache"
                );

                let resolved =
                    drawer.resolve_workspace_file_source(&file_a_str, None);
                assert_eq!(resolved.source_work_id.as_deref(), Some("w-a"));
                let wrong_dir = root.join("other").join("quote.md");
                let wrong_resolved = drawer.resolve_workspace_file_source(
                    &wrong_dir.to_string_lossy(),
                    None,
                );
                assert!(
                    wrong_resolved.source_work_id.is_none(),
                    "same filename in a different directory must never match"
                );
                let by_task_id = drawer.resolve_workspace_file_source(
                    &wrong_dir.to_string_lossy(),
                    Some("w-b"),
                );
                assert_eq!(by_task_id.source_work_id.as_deref(), Some("w-b"));

                drawer.bump_scope_rev();
                assert_eq!(drawer.deliverable_count(cx), 1);
                assert_eq!(drawer.deliverable_count_recomputes.get(), 2);

                let _ = drawer.reset_local();
                assert_eq!(
                    drawer.active_scope,
                    crate::drawer::DrawerScope::Router,
                    "R-6: reset_local must explicitly reset active_scope to Router"
                );
            });
        });

        drop(panel);
        let _ = std::fs::remove_dir_all(root);
    }
}
