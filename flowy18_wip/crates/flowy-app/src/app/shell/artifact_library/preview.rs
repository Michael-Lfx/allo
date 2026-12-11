//! Artifact & local-file preview lightbox lifecycle, background byte loading,
//! focus reconciliation, and pass-through preview overlay slot.

use std::path::Path;

use flowy_library::{
    ArtifactAvailability, LibraryItem, PreviewEvent, PreviewPanel,
};
use flowy_ui::UiContext;
use gpui::{
    App, Context, Div, Entity, FocusHandle, Focusable, Stateful, Window, div,
    prelude::*,
};

use super::actions::ArtifactAction;
use super::{
    ArtifactLibraryCoordinator, ArtifactLibraryEvent as E,
    ComposerDeliverablePayload, PreviewSource, StageImageSpec, preview_error,
    read_local_preview_bytes,
};
use crate::app::{Section, state::ActiveDialog};
use crate::i18n::I18n;

type PreviewReadJob = gpui::Task<
    Result<(PreviewSource, Result<Vec<u8>, &'static str>), &'static str>,
>;

pub(in crate::app) fn render_artifact_preview_layer(
    coordinator: &Entity<ArtifactLibraryCoordinator>,
    cx: &App,
) -> Stateful<Div> {
    // PreviewPanel owns the single ModalShell overlay (including
    // modal_layer + outside-click OverlayHost close), so keep this host as
    // a pass-through full-window slot matching library/view.rs to avoid
    // double scrims or flex-item shrink quirks.
    div()
        .id("artifact-preview-layer")
        .occlude()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .children(coordinator.read(cx).preview.view.clone())
}

fn local_preview_item(
    safe_path: &Path,
    display_name: Option<&str>,
) -> (LibraryItem, String) {
    let fallback = safe_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_owned();
    let file_name = display_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or(fallback, str::to_owned);
    let extension = safe_path
        .extension()
        .and_then(|ext| ext.to_str())
        .map_or_default(str::to_ascii_lowercase);
    let size_bytes = flowy_core::fs::symlink_metadata(safe_path)
        .ok()
        .filter(|meta| {
            meta.is_file()
                && !flowy_studio::ports::is_link_or_unsafe_reparse(
                    safe_path, meta,
                )
        })
        .map(|meta| meta.len());
    let item = LibraryItem {
        id: String::new(),
        title: file_name.clone(),
        original_name: file_name.clone(),
        description: String::new(),
        category: crate::library::category_for_extension(&extension),
        date: String::new(),
        time: String::new(),
        pending: false,
        preview: None,
        size_bytes,
        extension,
        media_type: None,
        delivered_at_ms: 0,
        delivered_date: String::new(),
        delivered_time: String::new(),
        source_session_id: String::new(),
        source_title: flowy_studio::ports::display_path(safe_path),
        source_deleted: false,
        source_unavailable: false,
        favorite: false,
        availability: ArtifactAvailability::Available,
        override_used: false,
    };
    (item, file_name)
}

impl ArtifactLibraryCoordinator {
    pub(in crate::app) fn sync_artifact_preview(
        &self,
        items: &[LibraryItem],
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(view) = &self.preview.view
            && let Some(active_id) = self.preview.artifact_id()
            && let Some(item) = items.iter().find(|item| item.id == active_id)
        {
            view.update(cx, |preview, cx| preview.set_item(item.clone(), cx));
        }
    }

    pub(in crate::app) fn sync_artifact_preview_locale(
        &self,
        i18n: &I18n,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(view) = &self.preview.view {
            view.update(cx, |preview, cx| preview.set_i18n(i18n.clone(), cx));
        }
    }

    pub(in crate::app) fn open_artifact_preview(
        &mut self,
        artifact_id: &str,
        return_focus: Option<FocusHandle>,
        i18n: &I18n,
        ui: &UiContext,
        cx: &mut Context<'_, Self>,
    ) -> Vec<E> {
        self.with_sync_events(|c| {
            c.open_artifact_preview_inner(
                artifact_id,
                return_focus,
                i18n,
                ui,
                cx,
            );
        })
    }

    pub(in crate::app) fn open_local_file_preview(
        &mut self,
        request: &flowy_studio::LocalFilePreviewRequest,
        i18n: &I18n,
        ui: &UiContext,
        cx: &mut Context<'_, Self>,
    ) -> Vec<E> {
        self.with_sync_events(|c| {
            let Some(safe_path) =
                flowy_studio::ports::resolve_safe_local_file(&request.path)
            else {
                c.emit_or_collect(E::Notice("library.error.missing"), cx);
                return;
            };
            let (item, display_name) =
                local_preview_item(&safe_path, request.display_name.as_deref());
            let managed = flowy_agent::is_under_managed_attachment_dir(
                &c.store_root,
                &safe_path,
            );
            let allow_send = request.allow_send_to_composer
                && (!managed
                    || flowy_agent::normalize_vision_image_mime(
                        "",
                        Some(&safe_path),
                    )
                    .is_some());
            let source = PreviewSource::LocalFile {
                path: safe_path,
                display_name,
            };
            c.open_preview_panel(
                item,
                source,
                None,
                allow_send,
                (i18n, ui),
                cx,
            );
        })
    }

    pub(in crate::app) fn send_active_preview_to_composer(
        &mut self,
        origin_section: Section,
        origin_dialog: ActiveDialog,
        cx: &mut Context<'_, Self>,
    ) -> Vec<E> {
        let source = self.preview.source.clone();
        self.with_sync_events(|c| match source {
            Some(PreviewSource::Artifact(id)) => {
                c.send_artifact_to_composer_inner(
                    &id,
                    origin_section,
                    origin_dialog,
                    cx,
                );
            }
            Some(PreviewSource::LocalFile { path, display_name }) => {
                if !flowy_agent::is_under_managed_attachment_dir(
                    &c.store_root,
                    &path,
                ) {
                    c.invalidate_in_flight_send_to_composer();
                    c.emit_or_collect(
                        E::CommitSendToComposer(
                            ComposerDeliverablePayload::LocalFile(path),
                        ),
                        cx,
                    );
                    return;
                }
                let Some(mime) =
                    flowy_agent::normalize_vision_image_mime("", Some(&path))
                else {
                    let _ = c.set_preview_status(
                        Some("library.preview.unavailable"),
                        cx,
                    );
                    return;
                };
                let dedup_key = format!("local:{}", path.display());
                c.stage_image_to_composer(
                    StageImageSpec {
                        dedup_key,
                        mime,
                        display_name,
                        origin_section,
                        origin_dialog,
                        feedback: None,
                    },
                    move || read_local_preview_bytes(&path),
                    cx,
                );
            }
            None => {}
        })
    }

    pub(in crate::app) fn reconcile_preview(
        &mut self,
        dialog_active: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.preview.dialog_open = dialog_active;
        for retired in self.preview.retired.drain(..) {
            retired.update(cx, |preview, cx| preview.release(window, cx));
        }
        if !dialog_active {
            if let Some(view) = self.preview.view.take() {
                view.update(cx, |preview, cx| preview.release(window, cx));
                self.preview.subscriptions.clear();
                self.preview.source = None;
                self.preview.return_focus = None;
                self.preview.focus_pending = false;
            }
        } else if self.preview.focus_pending {
            self.preview.focus_pending = false;
            if let Some(view) = &self.preview.view {
                view.read(cx).focus_handle(cx).focus(window, cx);
            }
        }
    }

    #[cfg(test)]
    pub(in crate::app) fn dispatch_preview_event_for_test(
        &mut self,
        event: &PreviewEvent,
        cx: &mut Context<'_, Self>,
    ) -> Vec<E> {
        self.with_sync_events(|c| c.on_preview_event(event, cx))
    }

    pub(super) fn open_artifact_preview_inner(
        &mut self,
        artifact_id: &str,
        return_focus: Option<FocusHandle>,
        i18n: &I18n,
        ui: &UiContext,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(item) = self
            .library
            .read(cx)
            .model
            .items
            .iter()
            .find(|item| item.id == artifact_id)
            .cloned()
        else {
            self.emit_or_collect(E::Notice("library.preview.unavailable"), cx);
            return;
        };
        let source = PreviewSource::Artifact(artifact_id.to_owned());
        self.open_preview_panel(
            item,
            source,
            return_focus,
            true,
            (i18n, ui),
            cx,
        );
    }

    fn open_preview_panel(
        &mut self,
        item: LibraryItem,
        source: PreviewSource,
        return_focus: Option<FocusHandle>,
        allow_send: bool,
        (i18n, ui): (&I18n, &UiContext),
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(previous) = self.preview.view.take() {
            self.preview.retired.push(previous);
        }
        self.preview.request_id = self.preview.request_id.wrapping_add(1);
        let request_id = self.preview.request_id;
        let view = cx.new(|cx| {
            PreviewPanel::new(item, request_id, i18n.clone(), ui.clone(), cx)
                .with_send_to_composer(allow_send)
        });
        let sub = cx.subscribe(&view, |c, _, event: &PreviewEvent, cx| {
            c.on_preview_event(event, cx);
        });
        let obs = cx.observe(&view, |_, _, cx| cx.notify());
        self.preview.view = Some(view.clone());
        self.preview.source = Some(source);
        self.preview.return_focus = return_focus;
        self.preview.focus_pending = true;
        self.preview.dialog_open = true;
        self.preview.subscriptions = vec![sub, obs];
        self.emit_or_collect(E::OpenPreviewDialog, cx);
        view.update(cx, |preview, cx| preview.request_bytes(request_id, cx));
        cx.notify();
    }

    fn on_preview_event(
        &mut self,
        event: &PreviewEvent,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            PreviewEvent::Close => {
                let request_id = self.preview.request_id;
                self.preview.dialog_open = false;
                self.emit_or_collect(E::ClosePreviewDialog(request_id), cx);
                cx.notify();
            }
            PreviewEvent::ReadRequested {
                artifact_id,
                request_id,
            } => self.start_preview_read(artifact_id, *request_id, cx),
            PreviewEvent::Retry => {
                self.preview.request_id =
                    self.preview.request_id.wrapping_add(1);
                let id = self.preview.request_id;
                if let Some(view) = &self.preview.view {
                    view.update(cx, |p, cx| p.request_bytes(id, cx));
                }
            }
            PreviewEvent::SaveAs(id) if !id.is_empty() => {
                self.save_artifact_as(id, cx);
            }
            PreviewEvent::SaveAs(_) => {}
            PreviewEvent::OpenDefault => match self.preview.source.clone() {
                Some(PreviewSource::Artifact(id)) => {
                    self.artifact_action(&id, ArtifactAction::Open, cx);
                }
                Some(PreviewSource::LocalFile { path, .. }) => {
                    let res = path
                        .to_str()
                        .ok_or("library.error.open")
                        .and_then(flowy_studio::open_safe_local_file);
                    if let Err(notice) = res
                        && !self.set_preview_status(Some(notice), cx)
                    {
                        self.emit_or_collect(E::Notice(notice), cx);
                    }
                }
                None => {}
            },
            PreviewEvent::LocateSource {
                session_id,
                artifact_id,
            } => self.emit_or_collect(
                E::PreviewLocateSourceRequested {
                    request_id: self.preview.request_id,
                    session_id: session_id.clone(),
                    artifact_id: artifact_id.clone(),
                },
                cx,
            ),
            PreviewEvent::SendToComposer => {
                self.emit_or_collect(
                    E::PreviewSendToComposerRequested(self.preview.request_id),
                    cx,
                );
            }
        }
    }

    fn start_preview_read(
        &self,
        artifact_id: &str,
        request_id: u64,
        cx: &Context<'_, Self>,
    ) {
        if !self.preview.dialog_open {
            return;
        }
        let job: PreviewReadJob = match self.preview.source.clone() {
            Some(PreviewSource::Artifact(expected_id))
                if expected_id == artifact_id =>
            {
                let store = self.agent.artifact_store();
                let id = artifact_id.to_owned();
                let expected = PreviewSource::Artifact(expected_id);
                cx.background_executor().spawn(async move {
                    let res = store
                        .map_err(|_| "library.error.catalog")?
                        .read_payload(&id)
                        .map_err(preview_error);
                    Ok((expected, res))
                })
            }
            Some(PreviewSource::LocalFile { path, display_name })
                if artifact_id.is_empty() =>
            {
                let expected = PreviewSource::LocalFile {
                    path: path.clone(),
                    display_name,
                };
                cx.background_executor().spawn(async move {
                    Ok((expected, read_local_preview_bytes(&path)))
                })
            }
            _ => return,
        };
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |coord, cx| {
                if coord.preview.request_id != request_id
                    || !coord.preview.dialog_open
                {
                    return;
                }
                let Some(preview) = &coord.preview.view else {
                    return;
                };
                let bytes = match result {
                    Ok((src, res))
                        if coord.preview.source.as_ref() == Some(&src) =>
                    {
                        res
                    }
                    Ok(_) => return,
                    Err(error) => Err(error),
                };
                preview.update(cx, |p, cx| p.set_bytes(request_id, bytes, cx));
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod unit_tests {
    use std::path::Path;

    use super::read_local_preview_bytes;

    #[test]
    fn read_local_preview_bytes_revalidates_paths_and_rejects_swaps() {
        let root = std::env::temp_dir()
            .join(format!("flowy-app-retry-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        let file_path = root.join("draft.md");
        std::fs::write(&file_path, b"# OK").expect("write draft");

        assert_eq!(
            read_local_preview_bytes(&file_path).expect("read draft"),
            b"# OK"
        );
        assert_eq!(
            read_local_preview_bytes(Path::new("relative/draft.md")),
            Err("library.error.missing")
        );
        assert_eq!(
            read_local_preview_bytes(Path::new(r"\\attacker\share\draft.md")),
            Err("library.error.missing")
        );

        let target_dir = root.join("target_dir");
        std::fs::create_dir_all(&target_dir).expect("create target dir");
        std::fs::remove_file(&file_path).expect("remove draft");
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&file_path)
                .arg(&target_dir)
                .output()
                .expect("invoke mklink /J");
            assert!(status.status.success());
            assert_eq!(
                read_local_preview_bytes(&file_path),
                Err("library.error.missing")
            );
            let _ = std::fs::remove_dir(&file_path);
        }
        #[cfg(unix)]
        {
            let real_other = root.join("real_other.md");
            std::fs::write(&real_other, b"swapped").expect("write swapped");
            std::os::unix::fs::symlink(&real_other, &file_path)
                .expect("create symlink");
            assert_eq!(
                read_local_preview_bytes(&file_path),
                Err("library.error.missing")
            );
            let _ = std::fs::remove_file(&file_path);
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
