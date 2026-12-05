use crate::app::{FlowyApp, Screen, Section, state::ActiveDialog};
use flowy_studio::library::{
    ArtifactAvailability, Category, LibraryEvent, LibraryItem,
    MAX_LOCAL_PREVIEW_BYTES, PreviewEvent, PreviewPanel,
};
use gpui::{
    Context, Entity, FocusHandle, Focusable, IntoElement, ParentElement,
    Subscription, Window, div, prelude::*,
};
use std::io::Read;
use std::path::{Path, PathBuf};

type PreviewReadJob = gpui::Task<
    Result<(PreviewSource, Result<Vec<u8>, &'static str>), &'static str>,
>;

#[derive(Clone, Debug, PartialEq, Eq)]
enum PreviewSource {
    Artifact(String),
    LocalFile { path: PathBuf, display_name: String },
}

#[derive(Default)]
pub(in crate::app) struct ArtifactPreviewState {
    view: Option<Entity<PreviewPanel>>,
    source: Option<PreviewSource>,
    request_id: u64,
    return_focus: Option<FocusHandle>,
    focus_pending: bool,
    retired: Vec<Entity<PreviewPanel>>,
    subscriptions: Vec<Subscription>,
}

impl ArtifactPreviewState {
    pub(in crate::app) const fn has_view(&self) -> bool {
        self.view.is_some()
    }

    pub(in crate::app) const fn return_focus(&self) -> Option<&FocusHandle> {
        self.return_focus.as_ref()
    }

    const fn artifact_id(&self) -> Option<&str> {
        match &self.source {
            Some(PreviewSource::Artifact(id)) => Some(id.as_str()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(in crate::app) fn preview_title(
        &self,
        cx: &gpui::App,
    ) -> Option<String> {
        self.view
            .as_ref()
            .map(|view| view.read(cx).item_title().to_owned())
    }
}

pub(in crate::app) struct ArtifactFeedback {
    artifact_id: String,
    request_id: Option<u64>,
}

fn category_for_local_ext(ext: &str) -> Category {
    match ext {
        "pdf" | "md" | "markdown" | "txt" | "log" | "json" | "yaml" | "yml"
        | "toml" | "xml" | "html" | "htm" => Category::Document,
        "pptx" => Category::Slides,
        "csv" | "tsv" => Category::Table,
        "png" | "jpg" | "jpeg" | "webp" => Category::Image,
        _ => Category::Other,
    }
}

fn read_local_preview_bytes(path: &Path) -> Result<Vec<u8>, &'static str> {
    let (_safe_path, file, meta) =
        flowy_studio::ports::open_safe_local_regular_file(path).map_err(
            |error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    "library.error.missing"
                } else {
                    "library.error.read"
                }
            },
        )?;
    if meta.len() > MAX_LOCAL_PREVIEW_BYTES {
        return Err("library.error.large");
    }
    let mut bytes = Vec::with_capacity(
        usize::try_from(meta.len().min(MAX_LOCAL_PREVIEW_BYTES)).unwrap_or(0),
    );
    file.take(MAX_LOCAL_PREVIEW_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| "library.error.read")?;
    if bytes.len() as u64 > MAX_LOCAL_PREVIEW_BYTES {
        return Err("library.error.large");
    }
    Ok(bytes)
}

impl FlowyApp {
    pub(in crate::app) fn artifact_feedback(
        &self,
        artifact_id: &str,
    ) -> ArtifactFeedback {
        ArtifactFeedback {
            artifact_id: artifact_id.to_owned(),
            request_id: (self.active_dialog == ActiveDialog::ArtifactPreview
                && self.artifact_preview.artifact_id() == Some(artifact_id))
            .then_some(self.artifact_preview.request_id),
        }
    }

    pub(in crate::app) fn report_artifact_feedback(
        &mut self,
        feedback: &ArtifactFeedback,
        status: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        self.library
            .update(cx, |library, cx| library.set_status(status, cx));
        if feedback.request_id == Some(self.artifact_preview.request_id)
            && self.artifact_preview.artifact_id()
                == Some(feedback.artifact_id.as_str())
            && self.active_dialog == ActiveDialog::ArtifactPreview
        {
            if let Some(view) = &self.artifact_preview.view {
                view.update(cx, |preview, cx| preview.set_status(status, cx));
            }
        } else if self.active_dialog == ActiveDialog::None
            && let Some(status) = status
        {
            self.note(status, cx);
        }
    }
    pub(in crate::app) fn sync_artifact_preview(
        &self,
        items: &[LibraryItem],
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(view) = &self.artifact_preview.view
            && let Some(active_id) = self.artifact_preview.artifact_id()
            && let Some(item) = items.iter().find(|item| item.id == active_id)
        {
            view.update(cx, |preview, cx| {
                preview.set_item(item.clone(), cx);
            });
        }
    }

    pub(in crate::app) fn sync_artifact_preview_locale(
        &self,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(view) = &self.artifact_preview.view {
            view.update(cx, |preview, cx| {
                preview.set_i18n(self.i18n.clone(), cx);
            });
        }
    }

    fn open_preview_panel(
        &mut self,
        item: LibraryItem,
        source: PreviewSource,
        return_focus: Option<FocusHandle>,
        allow_send_to_composer: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(previous) = self.artifact_preview.view.take() {
            self.artifact_preview.retired.push(previous);
        }
        self.artifact_preview.request_id =
            self.artifact_preview.request_id.wrapping_add(1);
        let request_id = self.artifact_preview.request_id;
        let view = cx.new(|cx| {
            PreviewPanel::new(
                item,
                request_id,
                self.i18n.clone(),
                self.ui.clone(),
                cx,
            )
            .with_send_to_composer(allow_send_to_composer)
        });
        let subscription =
            cx.subscribe(&view, |app, _, event: &PreviewEvent, cx| {
                app.on_artifact_preview_event(event, cx);
            });
        let observer = cx.observe(&view, |_, _, cx| cx.notify());
        self.artifact_preview.view = Some(view.clone());
        self.artifact_preview.source = Some(source);
        self.artifact_preview.return_focus = return_focus;
        self.artifact_preview.focus_pending = true;
        self.artifact_preview.subscriptions = vec![subscription, observer];
        self.activate_dialog(ActiveDialog::ArtifactPreview, cx);
        view.update(cx, |preview, cx| preview.request_bytes(request_id, cx));
    }

    pub(in crate::app) fn open_artifact_preview(
        &mut self,
        artifact_id: &str,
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
            self.note("library.preview.unavailable", cx);
            return;
        };
        let return_focus = if self.section == Section::Library {
            self.library.read(cx).artifact_focus(artifact_id)
        } else {
            self.studio.read(cx).artifact_focus(artifact_id, cx)
        };
        self.open_preview_panel(
            item,
            PreviewSource::Artifact(artifact_id.to_owned()),
            return_focus,
            true,
            cx,
        );
    }

    pub(in crate::app) fn open_local_file_preview(
        &mut self,
        request: &flowy_studio::LocalFilePreviewRequest,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(safe_path) =
            flowy_studio::ports::resolve_safe_local_file(&request.path)
        else {
            self.note("library.error.missing", cx);
            return;
        };
        let fallback_name = safe_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_owned();
        let file_name = request
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map_or(fallback_name, str::to_owned);
        let extension = safe_path
            .extension()
            .and_then(|ext| ext.to_str())
            .map_or_default(str::to_ascii_lowercase);
        let size_bytes = std::fs::symlink_metadata(&safe_path)
            .ok()
            .filter(|meta| {
                meta.is_file()
                    && !flowy_studio::ports::is_link_or_unsafe_reparse(
                        &safe_path, meta,
                    )
            })
            .map(|meta| meta.len());
        let store_root = self.studio.read(cx).store_root.clone();
        let is_managed = flowy_agent::is_under_managed_attachment_dir(
            &store_root,
            &safe_path,
        );
        let allow_send = request.allow_send_to_composer
            && (!is_managed
                || flowy_agent::normalize_vision_image_mime(
                    "",
                    Some(&safe_path),
                )
                .is_some());
        let item = LibraryItem {
            id: String::new(),
            title: file_name.clone(),
            original_name: file_name.clone(),
            description: String::new(),
            category: category_for_local_ext(&extension),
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
            source_title: flowy_studio::ports::display_path(&safe_path),
            source_deleted: false,
            source_unavailable: false,
            favorite: false,
            availability: ArtifactAvailability::Available,
            override_used: false,
        };
        self.open_preview_panel(
            item,
            PreviewSource::LocalFile {
                path: safe_path,
                display_name: file_name,
            },
            None,
            allow_send,
            cx,
        );
    }

    pub(in crate::app) fn close_artifact_preview_to_composer(
        &mut self,
        cx: &Context<'_, Self>,
    ) {
        if self.active_dialog == ActiveDialog::ArtifactPreview {
            let prompt_fh =
                self.studio.read(cx).prompt.read(cx).focus_handle(cx);
            self.artifact_preview.return_focus = Some(prompt_fh);
            self.active_dialog = ActiveDialog::None;
        }
    }

    pub(in crate::app) fn finish_staged_image_to_composer(
        &mut self,
        dedup_key: String,
        mime: &'static str,
        display_name: String,
        feedback: Option<ArtifactFeedback>,
        job: gpui::Task<Result<(PathBuf, u64), &'static str>>,
        cx: &Context<'_, Self>,
    ) {
        self.send_to_composer_generation =
            self.send_to_composer_generation.wrapping_add(1);
        let generation = self.send_to_composer_generation;
        self.send_to_composer_in_flight_key = Some(dedup_key);
        let origin_section = self.section;
        let origin_session = self.studio.read(cx).agent.active_session_id();
        let origin_dialog = self.active_dialog;
        let mime_owned = mime.to_owned();
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |app, cx| {
                if generation == app.send_to_composer_generation {
                    app.send_to_composer_in_flight_key = None;
                }
                let stale = generation != app.send_to_composer_generation
                    || app.screen != Screen::Main
                    || app.section != origin_section
                    || app.active_dialog != origin_dialog
                    || app.studio.read(cx).agent.active_session_id()
                        != origin_session;
                if stale {
                    if let Ok((staged_path, _)) = result {
                        let _ = std::fs::remove_file(&staged_path);
                    }
                    return;
                }
                match result {
                    Ok((staged_path, byte_len)) => {
                        let attachment = flowy_agent::AttachmentReference {
                            path: staged_path,
                            mime: mime_owned,
                            display_name,
                            byte_len,
                            staged: true,
                        };
                        app.close_artifact_preview_to_composer(cx);
                        app.studio.update(cx, |panel, cx| {
                            panel.attach_staged_file(attachment, cx);
                        });
                        if app.section != Section::Studio {
                            app.push_section(Section::Studio, cx);
                        }
                        cx.notify();
                    }
                    Err(notice) => {
                        if let Some(feedback) = feedback.as_ref() {
                            app.report_artifact_feedback(
                                feedback,
                                Some(notice),
                                cx,
                            );
                        } else if app.active_dialog
                            == ActiveDialog::ArtifactPreview
                            && let Some(view) = &app.artifact_preview.view
                        {
                            view.update(cx, |preview, cx| {
                                preview.set_status(Some(notice), cx);
                            });
                        } else {
                            app.note(notice, cx);
                        }
                    }
                }
            });
        })
        .detach();
    }

    fn on_artifact_preview_event(
        &mut self,
        event: &PreviewEvent,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            PreviewEvent::Close => {
                self.active_dialog = ActiveDialog::None;
                cx.notify();
            }
            PreviewEvent::ReadRequested {
                artifact_id,
                request_id,
            } => {
                if self.active_dialog != ActiveDialog::ArtifactPreview {
                    return;
                }
                let request_id = *request_id;
                match self.artifact_preview.source.clone() {
                    Some(PreviewSource::Artifact(expected_id))
                        if expected_id == *artifact_id =>
                    {
                        let store = self.studio.read(cx).agent.artifact_store();
                        let expected = PreviewSource::Artifact(expected_id);
                        let id = artifact_id.clone();
                        let job = cx.background_executor().spawn(async move {
                            let result = store
                                .map_err(|_| "library.error.catalog")?
                                .read_payload(&id)
                                .map_err(|error| match error.kind() {
                                    std::io::ErrorKind::NotFound => {
                                        "library.error.missing"
                                    }
                                    std::io::ErrorKind::InvalidData
                                    | std::io::ErrorKind::InvalidInput => {
                                        "library.availability.corrupt"
                                    }
                                    _ => "library.error.read",
                                });
                            Ok::<_, &'static str>((expected, result))
                        });
                        Self::finish_preview_read(request_id, job, cx);
                    }
                    Some(PreviewSource::LocalFile { path, display_name })
                        if artifact_id.is_empty() =>
                    {
                        let expected = PreviewSource::LocalFile {
                            path: path.clone(),
                            display_name,
                        };
                        let job = cx.background_executor().spawn(async move {
                            let result = read_local_preview_bytes(&path);
                            Ok::<_, &'static str>((expected, result))
                        });
                        Self::finish_preview_read(request_id, job, cx);
                    }
                    _ => {}
                }
            }
            PreviewEvent::Retry => {
                self.artifact_preview.request_id =
                    self.artifact_preview.request_id.wrapping_add(1);
                let request_id = self.artifact_preview.request_id;
                if let Some(preview) = &self.artifact_preview.view {
                    preview.update(cx, |preview, cx| {
                        preview.request_bytes(request_id, cx);
                    });
                }
            }
            PreviewEvent::SaveAs(id) => {
                if !id.is_empty() {
                    self.save_artifact_as(id, cx);
                }
            }
            PreviewEvent::OpenDefault => match &self.artifact_preview.source {
                Some(PreviewSource::Artifact(id)) => {
                    let id = id.clone();
                    self.library_event(
                        &LibraryEvent::OpenWithDefaultRequested(id),
                        cx,
                    );
                }
                Some(PreviewSource::LocalFile { path, .. }) => {
                    let result = path
                        .to_str()
                        .ok_or("library.error.open")
                        .and_then(flowy_studio::open_safe_local_file);
                    if let Err(notice) = result {
                        if let Some(view) = &self.artifact_preview.view {
                            view.update(cx, |preview, cx| {
                                preview.set_status(Some(notice), cx);
                            });
                        } else {
                            self.note(notice, cx);
                        }
                    }
                }
                None => {}
            },
            PreviewEvent::LocateSource {
                session_id,
                artifact_id,
            } => {
                self.library_event(
                    &LibraryEvent::LocateSourceRequested {
                        session_id: session_id.clone(),
                        artifact_id: artifact_id.clone(),
                    },
                    cx,
                );
            }
            PreviewEvent::SendToComposer => {
                match self.artifact_preview.source.clone() {
                    Some(PreviewSource::Artifact(id)) => {
                        self.send_artifact_to_composer(&id, cx);
                    }
                    Some(PreviewSource::LocalFile { path, display_name }) => {
                        let store_root =
                            self.studio.read(cx).store_root.clone();
                        if flowy_agent::is_under_managed_attachment_dir(
                            &store_root,
                            &path,
                        ) {
                            let Some(mime) =
                                flowy_agent::normalize_vision_image_mime(
                                    "",
                                    Some(&path),
                                )
                            else {
                                if let Some(view) = &self.artifact_preview.view
                                {
                                    view.update(cx, |preview, cx| {
                                        preview.set_status(
                                            Some("library.preview.unavailable"),
                                            cx,
                                        );
                                    });
                                }
                                return;
                            };
                            let dedup_key = format!("local:{}", path.display());
                            if self.send_to_composer_in_flight_key.as_deref()
                                == Some(dedup_key.as_str())
                            {
                                return;
                            }
                            let ext = match mime {
                                "image/jpeg" => "jpg",
                                "image/webp" => "webp",
                                _ => "png",
                            };
                            let job =
                                cx.background_executor().spawn(async move {
                                    let bytes =
                                        read_local_preview_bytes(&path)?;
                                    flowy_studio::stage_composer_image_bytes(
                                        &store_root,
                                        &bytes,
                                        ext,
                                    )
                                    .map_err(|_| "library.error.read")
                                });
                            self.finish_staged_image_to_composer(
                                dedup_key,
                                mime,
                                display_name,
                                None,
                                job,
                                cx,
                            );
                        } else {
                            self.send_to_composer_generation = self
                                .send_to_composer_generation
                                .wrapping_add(1);
                            self.send_to_composer_in_flight_key = None;
                            self.close_artifact_preview_to_composer(cx);
                            self.studio.update(cx, |panel, cx| {
                                panel.insert_local_file_and_focus(path, cx);
                            });
                            if self.section != Section::Studio {
                                self.push_section(Section::Studio, cx);
                            }
                            cx.notify();
                        }
                    }
                    None => {}
                }
            }
        }
    }

    fn finish_preview_read(
        request_id: u64,
        job: PreviewReadJob,
        cx: &Context<'_, Self>,
    ) {
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |app, cx| {
                if app.artifact_preview.request_id != request_id
                    || app.active_dialog != ActiveDialog::ArtifactPreview
                {
                    return;
                }
                let Some(preview) = &app.artifact_preview.view else {
                    return;
                };
                let result = match result {
                    Ok((source, result))
                        if app.artifact_preview.source.as_ref()
                            == Some(&source) =>
                    {
                        result
                    }
                    Ok(_) => return,
                    Err(error) => Err(error),
                };
                preview.update(cx, |preview, cx| {
                    preview.set_bytes(request_id, result, cx);
                });
            });
        })
        .detach();
    }

    pub(in crate::app) fn reconcile_artifact_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        for retired in self.artifact_preview.retired.drain(..) {
            retired.update(cx, |preview, cx| preview.release(window, cx));
        }
        if self.active_dialog != ActiveDialog::ArtifactPreview {
            if let Some(view) = self.artifact_preview.view.take() {
                view.update(cx, |preview, cx| preview.release(window, cx));
                self.artifact_preview.subscriptions.clear();
                self.artifact_preview.source = None;
                self.artifact_preview.return_focus = None;
            }
        } else if self.artifact_preview.focus_pending {
            self.artifact_preview.focus_pending = false;
            if let Some(view) = &self.artifact_preview.view {
                view.read(cx).focus_handle(cx).focus(window, cx);
            }
        }
    }

    pub(in crate::app) fn artifact_preview_layer(
        &self,
        _cx: &Context<'_, Self>,
    ) -> impl IntoElement {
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
            .children(self.artifact_preview.view.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Screen;
    use crate::session::SessionStore;
    use gpui::TestAppContext;

    #[gpui::test]
    fn local_file_fullscreen_preview_loads_md_and_pdf_and_releases_cleanly(
        cx: &mut TestAppContext,
    ) {
        let root = std::env::temp_dir()
            .join(format!("flowy-app-local-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let md_path = root.join("notes.md");
        let pdf_path = root.join("sample.pdf");
        std::fs::write(&md_path, "# Release Notes\n\nAll green.").unwrap();
        std::fs::write(
            &pdf_path,
            include_bytes!(
                "../../../../flowy-studio/examples/fixtures/preview/sample.pdf"
            ),
        )
        .unwrap();

        let (app, cx) = cx.add_window_view(|window, cx| {
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
        });
        cx.run_until_parked();

        // Missing file reports an error notice without opening modal preview.
        app.update(cx, |app, cx| {
            app.screen = Screen::Main;
            app.open_local_file_preview(
                &flowy_studio::LocalFilePreviewRequest {
                    path: root
                        .join("missing.md")
                        .to_string_lossy()
                        .into_owned(),
                    display_name: None,
                    allow_send_to_composer: true,
                },
                cx,
            );
            assert_eq!(app.active_dialog, ActiveDialog::None);
            assert_eq!(app.notice, Some("library.error.missing"));

            app.open_local_file_preview(
                &flowy_studio::LocalFilePreviewRequest {
                    path: md_path.to_string_lossy().into_owned(),
                    display_name: None,
                    allow_send_to_composer: true,
                },
                cx,
            );
            assert_eq!(app.active_dialog, ActiveDialog::ArtifactPreview);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        app.update(cx, |app, cx| {
            let view = app.artifact_preview.view.as_ref().expect("md view");
            assert!(view.read(cx).is_loaded());
            assert_eq!(view.read(cx).load_error(), None);
        });
        assert!(
            cx.debug_bounds("preview-open-default").is_some(),
            "local preview must paint default-open control"
        );
        assert!(
            cx.debug_bounds("preview-save-as").is_none(),
            "local preview must hide artifact-only Save As button"
        );
        let dialog_bounds = cx.debug_bounds("library-preview-dialog").expect(
            "PreviewPanel ModalShell bounds via artifact_preview_layer",
        );
        let viewport = cx.update(|window, _| window.viewport_size());
        assert!(
            dialog_bounds.left()
                >= flowy_ui::MODAL_VIEWPORT_INSET - gpui::px(0.5)
                && viewport.width - dialog_bounds.right()
                    >= flowy_ui::MODAL_VIEWPORT_INSET - gpui::px(0.5)
                && (dialog_bounds.left()
                    - (viewport.width - dialog_bounds.right()))
                .abs()
                    <= gpui::px(2.),
            "artifact preview modal must stay centered with 24px inset: bounds={dialog_bounds:?}, viewport={viewport:?}"
        );
        assert!(
            dialog_bounds.size.width <= gpui::px(960.)
                && dialog_bounds.size.height > gpui::px(200.),
            "artifact preview modal dimensions out of range: {dialog_bounds:?}"
        );

        // Open local PDF full-screen, ensure document loads cleanly, then close.
        app.update(cx, |app, cx| {
            app.open_local_file_preview(
                &flowy_studio::LocalFilePreviewRequest {
                    path: pdf_path.to_string_lossy().into_owned(),
                    display_name: None,
                    allow_send_to_composer: true,
                },
                cx,
            );
            assert_eq!(app.active_dialog, ActiveDialog::ArtifactPreview);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        app.update(cx, |app, cx| {
            let view = app.artifact_preview.view.as_ref().expect("pdf view");
            assert!(view.read(cx).is_loaded());
            assert_eq!(view.read(cx).load_error(), None);
            app.on_artifact_preview_event(&PreviewEvent::Close, cx);
            assert_eq!(app.active_dialog, ActiveDialog::None);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        app.update(cx, |app, _| {
            assert!(app.artifact_preview.view.is_none());
            assert!(app.artifact_preview.source.is_none());
        });

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn read_local_preview_bytes_revalidates_paths_and_rejects_swaps() {
        let root = std::env::temp_dir()
            .join(format!("flowy-app-retry-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file_path = root.join("draft.md");
        std::fs::write(&file_path, b"# OK").unwrap();

        assert_eq!(read_local_preview_bytes(&file_path).unwrap(), b"# OK");
        assert_eq!(
            read_local_preview_bytes(Path::new("relative/draft.md")),
            Err("library.error.missing")
        );
        assert_eq!(
            read_local_preview_bytes(Path::new(r"\\attacker\share\draft.md")),
            Err("library.error.missing")
        );

        // Simulate path swapped into a non-regular entry before Retry.
        let target_dir = root.join("target_dir");
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::remove_file(&file_path).unwrap();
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
            std::fs::write(&real_other, b"swapped").unwrap();
            std::os::unix::fs::symlink(&real_other, &file_path).unwrap();
            assert_eq!(
                read_local_preview_bytes(&file_path),
                Err("library.error.missing")
            );
            let _ = std::fs::remove_file(&file_path);
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
