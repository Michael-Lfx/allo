//! Asynchronous file preview lifecycle for the right-hand workbench drawer.
//!
//! Owns preview loading, failed-verification eviction guards, metadata
//! freshness polling, workbook sheet switching, and clipboard copy feedback
//! backed by `StudioPanel::preview_state`. Does not manage tab deck shell
//! layout, workspace deliverable sync, or diagnostics state.

use std::path::PathBuf;

use gpui::Context;

use super::super::{StudioPanel, StudioSurface};
use crate::drawer::{
    DrawerTabId, PreviewBody, PreviewMode, load_file_preview_with_fingerprint,
    probe_file_fingerprint,
};

impl StudioPanel {
    pub(crate) fn open_drawer_file_preview(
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

    pub(crate) fn pick_drawer_workspace_file(&self, cx: &Context<'_, Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.t("drawer.quick_open_file").into()),
        });
        cx.spawn(async move |weak, cx| {
            let result = picked.await;
            let _ = weak.update(cx, |panel, cx| {
                let Ok(Ok(Some(paths))) = result else {
                    return;
                };
                if let Some(first) = paths.into_iter().next() {
                    panel.open_drawer_file_preview(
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
        if self.surface == StudioSurface::Board {
            let target_key = crate::ports::canonical_path_key(path);
            return self.active_board_session_group(cx).is_some_and(|group| {
                group.branches.iter().any(|branch| {
                    matches!(
                        &branch.phase,
                        crate::ports::BranchPhase::NeedsApproval {
                            artifact_path,
                            ..
                        } if crate::ports::canonical_path_key(artifact_path)
                            == target_key
                            || branch
                                .deliverable_path
                                .as_deref()
                                .is_some_and(|p| {
                                    crate::ports::canonical_path_key(p)
                                        == target_key
                                })
                    )
                })
            });
        }
        self.feed.read(cx).is_path_failed(path)
    }

    pub(super) fn start_preview_load(
        &mut self,
        target: String,
        cx: &Context<'_, Self>,
    ) {
        self.preview_state.clear();
        let generation = self.preview_state.generation;
        self.preview_state.file = Some(target.clone());
        self.preview_state.mode = PreviewMode::Rendered;
        self.preview_state.set_body(Some(PreviewBody::Loading));
        let load_path = target;
        let job = cx.background_executor().spawn(async move {
            load_file_preview_with_fingerprint(&load_path)
        });
        self.preview_state.task = Some(cx.spawn(async move |weak, cx| {
            let (loaded, fingerprint) = job.await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.preview_state.generation != generation {
                    return;
                }
                if let Some(failed_path) = panel
                    .preview_state
                    .file
                    .clone()
                    .filter(|p| panel.is_preview_path_failed(p, cx))
                {
                    panel.preview_state.clear();
                    if panel.surface != StudioSurface::Board {
                        panel.drawer_deck.close(&DrawerTabId::FilePreview(
                            PathBuf::from(failed_path),
                        ));
                        panel.sync_active_drawer_tab(cx);
                    }
                    panel.emit_notice(Some("verify.card.failed"), cx);
                    return;
                }
                panel.preview_state.set_body(Some(loaded));
                panel.preview_state.fingerprint = fingerprint;
                panel.preview_state.task = None;
                cx.notify();
            });
        }));
    }

    /// Re-checks `(modified, len)` metadata for the active preview file off the
    /// UI thread: performs 0 file reads if unchanged, seamlessly reloads if
    /// modified on disk, or transitions to `chat.preview_missing` if deleted.
    pub(crate) fn check_active_preview_freshness(
        &mut self,
        cx: &Context<'_, Self>,
    ) {
        if self.preview_state.task.is_some() {
            return;
        }
        let Some(target) = self.preview_state.file.clone() else {
            return;
        };
        let generation = self.preview_state.generation;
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
                let _ = weak.update(cx, |panel, cx| {
                    if panel.preview_state.generation != generation {
                        return;
                    }
                    panel.preview_state.refresh_task = None;
                    let Some((body, fingerprint)) = updated else {
                        return;
                    };
                    if let Some(failed_path) = panel
                        .preview_state
                        .file
                        .clone()
                        .filter(|p| panel.is_preview_path_failed(p, cx))
                    {
                        panel.preview_state.clear();
                        if panel.surface != StudioSurface::Board {
                            panel.drawer_deck.close(&DrawerTabId::FilePreview(
                                PathBuf::from(failed_path),
                            ));
                            panel.sync_active_drawer_tab(cx);
                        }
                        panel.emit_notice(Some("verify.card.failed"), cx);
                        return;
                    }
                    match &body {
                        PreviewBody::Workbook { sheets, .. } => {
                            panel.preview_state.active_sheet = panel
                                .preview_state
                                .active_sheet
                                .min(sheets.len().saturating_sub(1));
                        }
                        _ => {
                            panel.preview_state.active_sheet = 0;
                        }
                    }
                    panel.preview_state.set_body(Some(body));
                    panel.preview_state.fingerprint = fingerprint;
                    cx.notify();
                });
            }));
    }

    /// Picks a file to preview asynchronously inside the drawer; `None` closes
    /// the active file preview tab (or clears Board preview).
    pub(crate) fn set_preview_file(
        &mut self,
        path: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        let was_open = self.drawer_open;
        let prev_ix = self.drawer_deck.active_index();
        let prev_tab = self.drawer_deck.active().clone();
        if let Some(target) = path.as_deref()
            && self.is_preview_path_failed(target, cx)
        {
            self.preview_state.clear();
            if self.surface != StudioSurface::Board {
                self.drawer_deck
                    .close(&DrawerTabId::FilePreview(PathBuf::from(target)));
                self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
                self.sync_active_drawer_tab(cx);
            }
            self.emit_notice(Some("verify.card.failed"), cx);
            return;
        }
        let Some(target) = path else {
            self.preview_state.clear();
            if self.surface == StudioSurface::Board {
                cx.notify();
            } else {
                if let DrawerTabId::FilePreview(active_path) =
                    self.drawer_deck.active().clone()
                {
                    self.drawer_deck
                        .close(&DrawerTabId::FilePreview(active_path));
                }
                if matches!(
                    self.drawer_deck.active(),
                    DrawerTabId::FilePreview(_)
                ) {
                    self.drawer_deck.set_active(&DrawerTabId::Deliverables);
                }
                self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
                self.sync_active_drawer_tab(cx);
            }
            return;
        };
        if self.surface != StudioSurface::Board {
            self.inspected_work = None;
            self.drawer_deck.open_or_focus(DrawerTabId::FilePreview(
                PathBuf::from(&target),
            ));
            self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
        }
        self.start_preview_load(target, cx);
        cx.notify();
    }

    pub(crate) fn set_preview_state_mode(
        &mut self,
        mode: PreviewMode,
        cx: &mut Context<'_, Self>,
    ) {
        if self.preview_state.mode != mode {
            self.preview_state.mode = mode;
            cx.notify();
        }
    }

    pub(crate) fn set_preview_active_sheet(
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

    pub(crate) fn copy_preview_state(
        &mut self,
        generation: u64,
        text: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.preview_state.generation != generation {
            return;
        }
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.preview_state.copied_generation = Some(generation);
        self.preview_state.copy_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(crate::motion::DRAWER_COPY_FEEDBACK)
                .await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.preview_state.copied_generation == Some(generation) {
                    panel.preview_state.copied_generation = None;
                    panel.preview_state.copy_task = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
}
