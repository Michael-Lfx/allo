//! Artifact preview lightbox, library catalog loading, export, and
//! send-to-composer orchestration owned by [`ArtifactLibraryCoordinator`].
//!
//! Does not own top-level dialog arbitration, section navigation, or Studio
//! composer mutation; host side effects are returned synchronously on
//! host-driven calls (via `sync_event_sink`) and emitted via `EventEmitter`
//! on async completions or preview panel events.

mod actions;
mod preview;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use flowy_agent::{AgentHandle, AttachmentReference};
use flowy_library::{
    LibraryItem, LibraryPanel, MAX_LOCAL_PREVIEW_BYTES, PreviewPanel,
};
use flowy_studio::StudioPanel;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Subscription,
};

use crate::app::{Screen, Section, state::ActiveDialog};

pub(in crate::app) use actions::LibraryEventContext;
pub(in crate::app) use preview::render_artifact_preview_layer;

#[derive(Clone, Debug, PartialEq, Eq)]
enum PreviewSource {
    Artifact(String),
    LocalFile { path: PathBuf, display_name: String },
}

/// Owned lightbox entity, focus-restoration handle, and retired views awaiting
/// window-bound GPU texture release.
#[derive(Default)]
struct ArtifactPreviewState {
    view: Option<Entity<PreviewPanel>>,
    source: Option<PreviewSource>,
    request_id: u64,
    return_focus: Option<FocusHandle>,
    focus_pending: bool,
    dialog_open: bool,
    retired: Vec<Entity<PreviewPanel>>,
    subscriptions: Vec<Subscription>,
}

impl ArtifactPreviewState {
    const fn has_view(&self) -> bool {
        self.view.is_some()
    }

    const fn artifact_id(&self) -> Option<&str> {
        match &self.source {
            Some(PreviewSource::Artifact(id)) => Some(id.as_str()),
            _ => None,
        }
    }
}

/// Correlates an async artifact action with the preview request active when it
/// started so errors only update matching preview state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct ArtifactFeedback {
    artifact_id: String,
    request_id: Option<u64>,
}

/// Payload delivered from Library or Artifact Preview into the Studio composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum ComposerDeliverablePayload {
    DeliverableReference {
        artifact_id: String,
        display_name: String,
    },
    LocalFile(PathBuf),
    StagedAttachment(AttachmentReference),
}

/// Host-level side effects emitted by [`ArtifactLibraryCoordinator`].
#[derive(Clone, Debug)]
pub(in crate::app) enum ArtifactLibraryEvent {
    /// Activate `ActiveDialog::ArtifactPreview`.
    OpenPreviewDialog,
    /// Close `ActiveDialog::ArtifactPreview` if still showing `request_id`.
    ClosePreviewDialog(u64),
    /// Surface a host notice unconditionally.
    Notice(&'static str),
    /// Surface a host notice only when `active_dialog == ActiveDialog::None`.
    NoticeIfNoDialog(&'static str),
    /// Library catalog loaded; mirror items into `StudioPanel::set_artifacts`.
    ArtifactsLoaded(Vec<LibraryItem>),
    /// Lightbox requested locating source session; fenced by `request_id`.
    PreviewLocateSourceRequested {
        request_id: u64,
        session_id: String,
        artifact_id: String,
    },
    /// Lightbox requested Send-to-Composer; fenced by `request_id`.
    PreviewSendToComposerRequested(u64),
    /// Synchronous send-to-composer commit; host updates `StudioPanel`.
    CommitSendToComposer(ComposerDeliverablePayload),
    /// Async image staging finished; host validates staleness before attach.
    ImageStagedForComposer {
        generation: u64,
        origin_section: Section,
        origin_dialog: ActiveDialog,
        origin_session: Option<String>,
        feedback: Option<ArtifactFeedback>,
        result: Result<AttachmentReference, &'static str>,
    },
    /// Async source navigation finished; host validates generation & section.
    NavigateToArtifactFinished {
        generation: u64,
        origin_section: Section,
        target_root: String,
        artifact_id: String,
        feedback: ArtifactFeedback,
        ok: bool,
    },
    /// Opus shelf projected for the library and the `@` menu.
    OpusShelfReady(Vec<OpusMentionRow>),
    /// Async new-home conversation finished; host validates generation.
    StartLibraryConversationFinished {
        generation: u64,
        origin_section: Section,
        result: Result<(), &'static str>,
    },
    /// Async open of an opus project session finished.
    ContinueOpusFinished {
        generation: u64,
        origin_section: Section,
        result: Result<String, &'static str>,
    },
}

struct StageImageSpec {
    dedup_key: String,
    mime: &'static str,
    display_name: String,
    origin_section: Section,
    origin_dialog: ActiveDialog,
    feedback: Option<ArtifactFeedback>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct OpusMentionRow {
    pub opus_id: String,
    pub title: String,
    pub logline: String,
}

fn preview_error(error: io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::NotFound => "library.error.missing",
        io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => {
            "library.availability.corrupt"
        }
        _ => "library.error.read",
    }
}

fn read_local_preview_bytes(path: &Path) -> Result<Vec<u8>, &'static str> {
    use flowy_studio::ports::BoundedReadError as Err;
    flowy_studio::ports::read_safe_local_regular_file_bounded(
        path,
        MAX_LOCAL_PREVIEW_BYTES,
    )
    .map_err(|error| match error {
        Err::NotFound => "library.error.missing",
        Err::TooLarge => "library.error.large",
        Err::Io => "library.error.read",
    })
}

/// Standalone GPUI coordinator owning artifact preview state and all
/// generation-fenced library/artifact async workflows.
pub(in crate::app) struct ArtifactLibraryCoordinator {
    agent: AgentHandle,
    store_root: PathBuf,
    library: Entity<LibraryPanel>,
    preview: ArtifactPreviewState,
    library_generation: u64,
    artifact_navigation_generation: u64,
    send_to_composer_generation: u64,
    send_to_composer_in_flight_key: Option<String>,
    action_generation: u64,
    adopt_generation: u64,
    adopt_in_flight: bool,
    sync_event_sink: Option<Vec<ArtifactLibraryEvent>>,
}

impl EventEmitter<ArtifactLibraryEvent> for ArtifactLibraryCoordinator {}

impl fmt::Debug for ArtifactLibraryCoordinator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArtifactLibraryCoordinator")
            .field("has_preview_view", &self.preview.has_view())
            .field("preview_dialog_open", &self.preview.dialog_open)
            .field("preview_request_id", &self.preview.request_id)
            .field("library_generation", &self.library_generation)
            .field("nav_generation", &self.artifact_navigation_generation)
            .field("send_generation", &self.send_to_composer_generation)
            .field("action_generation", &self.action_generation)
            .finish_non_exhaustive()
    }
}

impl ArtifactLibraryCoordinator {
    pub(in crate::app) fn new(
        agent: AgentHandle,
        store_root: PathBuf,
        library: Entity<LibraryPanel>,
    ) -> Self {
        Self {
            agent,
            store_root,
            library,
            preview: ArtifactPreviewState::default(),
            library_generation: 0,
            artifact_navigation_generation: 0,
            send_to_composer_generation: 0,
            send_to_composer_in_flight_key: None,
            action_generation: 0,
            adopt_generation: 0,
            adopt_in_flight: false,
            sync_event_sink: None,
        }
    }

    /// Invalidates all in-flight generations and retires any live preview view
    /// for release on the next frame's `reconcile_preview`.
    pub(in crate::app) fn reset_for_sign_out(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.library_generation = self.library_generation.wrapping_add(1);
        self.artifact_navigation_generation =
            self.artifact_navigation_generation.wrapping_add(1);
        self.send_to_composer_generation =
            self.send_to_composer_generation.wrapping_add(1);
        self.send_to_composer_in_flight_key = None;
        self.action_generation = self.action_generation.wrapping_add(1);
        self.adopt_generation = self.adopt_generation.wrapping_add(1);
        self.adopt_in_flight = false;
        self.preview.request_id = self.preview.request_id.wrapping_add(1);
        self.preview.dialog_open = false;
        if let Some(view) = self.preview.view.take() {
            self.preview.retired.push(view);
        }
        self.preview.subscriptions.clear();
        self.preview.source = None;
        self.preview.return_focus = None;
        self.preview.focus_pending = false;
        cx.notify();
    }

    pub(in crate::app) const fn has_view(&self) -> bool {
        self.preview.has_view()
    }

    const fn preview_request_id(&self) -> u64 {
        self.preview.request_id
    }

    pub(in crate::app) fn return_focus(&self) -> Option<FocusHandle> {
        self.preview.return_focus.clone()
    }

    pub(in crate::app) const fn artifact_navigation_generation(&self) -> u64 {
        self.artifact_navigation_generation
    }

    pub(in crate::app) const fn send_to_composer_generation(&self) -> u64 {
        self.send_to_composer_generation
    }

    /// Marks the preview closed immediately when dismissed externally while
    /// retaining `view` & `return_focus` until `reconcile_preview`.
    pub(in crate::app) const fn mark_preview_closed(&mut self) {
        self.preview.dialog_open = false;
    }

    /// Redirects preview focus restoration onto the Studio composer prompt when
    /// Send-to-Composer closes an open lightbox.
    pub(in crate::app) fn set_return_focus_and_close_preview(
        &mut self,
        prompt_focus: FocusHandle,
    ) {
        self.preview.return_focus = Some(prompt_focus);
        self.preview.dialog_open = false;
    }

    pub(in crate::app) fn report_feedback(
        &mut self,
        feedback: &ArtifactFeedback,
        status: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) -> Vec<ArtifactLibraryEvent> {
        self.with_sync_events(|c| {
            c.report_artifact_feedback_inner(feedback, status, cx);
        })
    }

    pub(in crate::app) fn report_stage_image_error(
        &mut self,
        feedback: Option<&ArtifactFeedback>,
        notice: &'static str,
        cx: &mut Context<'_, Self>,
    ) -> Vec<ArtifactLibraryEvent> {
        self.with_sync_events(|c| {
            if let Some(feedback) = feedback {
                c.report_artifact_feedback_inner(feedback, Some(notice), cx);
            } else if !(c.preview.dialog_open
                && c.set_preview_status(Some(notice), cx))
            {
                c.emit_or_collect(ArtifactLibraryEvent::Notice(notice), cx);
            }
        })
    }

    #[cfg(test)]
    pub(in crate::app) fn preview_title(
        &self,
        cx: &gpui::App,
    ) -> Option<String> {
        self.preview
            .view
            .as_ref()
            .map(|view| view.read(cx).item_title().to_owned())
    }

    #[cfg(test)]
    pub(in crate::app) const fn preview_view(
        &self,
    ) -> Option<&Entity<PreviewPanel>> {
        self.preview.view.as_ref()
    }

    #[cfg(test)]
    pub(in crate::app) const fn has_preview_source(&self) -> bool {
        self.preview.source.is_some()
    }

    fn set_preview_status(
        &self,
        status: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(view) = &self.preview.view else {
            return false;
        };
        view.update(cx, |preview, cx| preview.set_status(status, cx));
        true
    }

    fn artifact_feedback(&self, artifact_id: &str) -> ArtifactFeedback {
        ArtifactFeedback {
            artifact_id: artifact_id.to_owned(),
            request_id: (self.preview.dialog_open
                && self.preview.artifact_id() == Some(artifact_id))
            .then_some(self.preview.request_id),
        }
    }

    fn report_artifact_feedback_inner(
        &mut self,
        feedback: &ArtifactFeedback,
        status: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        self.library
            .update(cx, |library, cx| library.set_status(status, cx));
        if feedback.request_id == Some(self.preview.request_id)
            && self.preview.artifact_id() == Some(feedback.artifact_id.as_str())
            && self.preview.dialog_open
        {
            let _ = self.set_preview_status(status, cx);
        } else if let Some(status) = status {
            self.emit_or_collect(
                ArtifactLibraryEvent::NoticeIfNoDialog(status),
                cx,
            );
        }
    }

    fn invalidate_in_flight_send_to_composer(&mut self) {
        self.send_to_composer_generation =
            self.send_to_composer_generation.wrapping_add(1);
        self.send_to_composer_in_flight_key = None;
    }

    fn stage_image_to_composer(
        &mut self,
        spec: StageImageSpec,
        read_bytes: impl FnOnce() -> Result<Vec<u8>, &'static str> + Send + 'static,
        cx: &Context<'_, Self>,
    ) {
        if self.send_to_composer_in_flight_key.as_deref()
            == Some(spec.dedup_key.as_str())
        {
            return;
        }
        let ext = match spec.mime {
            "image/jpeg" => "jpg",
            "image/webp" => "webp",
            _ => "png",
        };
        let store_root = self.store_root.clone();
        let job = cx.background_executor().spawn(async move {
            let bytes = read_bytes()?;
            flowy_studio::stage_composer_image_bytes(&store_root, &bytes, ext)
                .map_err(|_| "library.error.read")
        });
        self.send_to_composer_generation =
            self.send_to_composer_generation.wrapping_add(1);
        let generation = self.send_to_composer_generation;
        self.send_to_composer_in_flight_key = Some(spec.dedup_key);
        let origin_session = self.agent.active_session_id();
        let mime_owned = spec.mime.to_owned();
        let StageImageSpec {
            display_name,
            origin_section,
            origin_dialog,
            feedback,
            ..
        } = spec;
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let staged_path =
                result.as_ref().ok().map(|(path, _)| path.clone());
            let updated = weak.update(cx, |coord, cx| {
                if generation == coord.send_to_composer_generation {
                    coord.send_to_composer_in_flight_key = None;
                }
                if generation != coord.send_to_composer_generation
                    || coord.agent.active_session_id() != origin_session
                {
                    if let Ok((path, _)) = result {
                        let _ = flowy_core::fs::remove_file(&path);
                    }
                    return;
                }
                let mapped =
                    result.map(|(path, byte_len)| AttachmentReference {
                        path,
                        mime: mime_owned,
                        display_name,
                        byte_len,
                        staged: true,
                    });
                coord.emit_or_collect(
                    ArtifactLibraryEvent::ImageStagedForComposer {
                        generation,
                        origin_section,
                        origin_dialog,
                        origin_session,
                        feedback,
                        result: mapped,
                    },
                    cx,
                );
            });
            if updated.is_err()
                && let Some(path) = staged_path
            {
                let _ = flowy_core::fs::remove_file(path);
            }
        })
        .detach();
    }

    fn with_sync_events(
        &mut self,
        f: impl FnOnce(&mut Self),
    ) -> Vec<ArtifactLibraryEvent> {
        let is_outer = self.sync_event_sink.is_none();
        if is_outer {
            self.sync_event_sink = Some(Vec::new());
        }
        f(self);
        if is_outer {
            self.sync_event_sink.take().unwrap_or_default()
        } else {
            Vec::new()
        }
    }

    fn emit_or_collect(
        &mut self,
        event: ArtifactLibraryEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(sink) = self.sync_event_sink.as_mut() {
            sink.push(event);
        } else {
            cx.emit(event);
        }
    }
}

/// Host handles borrowed while applying [`ArtifactLibraryEvent`] side effects
/// without coupling this module to `FlowyApp`.
pub(in crate::app) struct ArtifactHostContext<'a> {
    pub(in crate::app) coordinator: &'a Entity<ArtifactLibraryCoordinator>,
    pub(in crate::app) studio: &'a Entity<StudioPanel>,
    pub(in crate::app) screen: Screen,
    pub(in crate::app) section: Section,
    pub(in crate::app) active_dialog: &'a mut ActiveDialog,
    pub(in crate::app) opus_prompt: &'a mut Option<String>,
}

/// Narrow host-level follow-up actions that still require `FlowyApp`
/// orchestration (dialog activation, section push, notices, repaint).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum ArtifactHostFollowUp {
    ActivatePreviewDialog,
    Notice(&'static str),
    PushStudioSection,
    Notify,
}

/// Applies one or more [`ArtifactLibraryEvent`]s to `studio` and `coordinator`,
/// draining any synchronous follow-up events internally.
pub(in crate::app) fn apply_artifact_library_events_to_host(
    host: &mut ArtifactHostContext<'_>,
    initial: &[ArtifactLibraryEvent],
    cx: &mut App,
) -> Vec<ArtifactHostFollowUp> {
    let mut queue: std::collections::VecDeque<ArtifactLibraryEvent> =
        initial.iter().cloned().collect();
    let mut follow_ups = Vec::new();
    while let Some(event) = queue.pop_front() {
        apply_one_artifact_event(host, &event, &mut queue, &mut follow_ups, cx);
    }
    follow_ups
}

fn apply_one_artifact_event(
    host: &mut ArtifactHostContext<'_>,
    event: &ArtifactLibraryEvent,
    queue: &mut std::collections::VecDeque<ArtifactLibraryEvent>,
    follow_ups: &mut Vec<ArtifactHostFollowUp>,
    cx: &mut App,
) {
    use ArtifactLibraryEvent as E;
    match event {
        E::OpenPreviewDialog => {
            follow_ups.push(ArtifactHostFollowUp::ActivatePreviewDialog);
        }
        E::ClosePreviewDialog(request_id) => {
            if *request_id == host.coordinator.read(cx).preview_request_id()
                && *host.active_dialog == ActiveDialog::ArtifactPreview
            {
                *host.active_dialog = ActiveDialog::None;
                host.coordinator
                    .update(cx, |coord, _| coord.mark_preview_closed());
                follow_ups.push(ArtifactHostFollowUp::Notify);
            }
        }
        E::Notice(key) => follow_ups.push(ArtifactHostFollowUp::Notice(key)),
        E::NoticeIfNoDialog(key) => {
            if *host.active_dialog == ActiveDialog::None {
                follow_ups.push(ArtifactHostFollowUp::Notice(key));
            }
        }
        E::OpusShelfReady(rows) => {
            let seeds: std::sync::Arc<[_]> = rows
                .iter()
                .map(|row| flowy_studio::OpusMentionSeed {
                    opus_id: row.opus_id.clone(),
                    title: row.title.clone(),
                    logline: row.logline.clone(),
                })
                .collect::<Vec<_>>()
                .into();
            host.studio
                .update(cx, |panel, cx| panel.set_opus_mentions(seeds, cx));
        }
        E::ArtifactsLoaded(items) => {
            let items = items.clone();
            host.studio.update(cx, |panel, cx| {
                panel.set_artifacts(items, cx);
            });
        }
        E::PreviewLocateSourceRequested {
            request_id,
            session_id,
            artifact_id,
        } => {
            if *request_id != host.coordinator.read(cx).preview_request_id()
                || host.screen != Screen::Main
                || *host.active_dialog != ActiveDialog::ArtifactPreview
            {
                return;
            }
            let section = host.section;
            host.coordinator.update(cx, |coord, cx| {
                coord.navigate_to_artifact(
                    session_id,
                    artifact_id,
                    section,
                    cx,
                );
            });
        }
        E::PreviewSendToComposerRequested(request_id) => {
            if *request_id != host.coordinator.read(cx).preview_request_id()
                || host.screen != Screen::Main
                || *host.active_dialog != ActiveDialog::ArtifactPreview
            {
                return;
            }
            let (section, dialog) = (host.section, *host.active_dialog);
            let next = host.coordinator.update(cx, |coord, cx| {
                coord.send_active_preview_to_composer(section, dialog, cx)
            });
            queue.extend(next);
        }
        E::CommitSendToComposer(payload) => {
            commit_deliverable_to_host(host, payload, follow_ups, cx);
        }
        E::ImageStagedForComposer {
            generation,
            origin_section,
            origin_dialog,
            origin_session,
            feedback,
            result,
        } => {
            let stale = *generation
                != host.coordinator.read(cx).send_to_composer_generation()
                || host.screen != Screen::Main
                || host.section != *origin_section
                || *host.active_dialog != *origin_dialog
                || host.studio.read(cx).agent.active_session_id()
                    != *origin_session;
            if stale {
                if let Ok(attachment) = result {
                    let _ = flowy_core::fs::remove_file(&attachment.path);
                }
                return;
            }
            match result {
                Ok(attachment) => commit_deliverable_to_host(
                    host,
                    &ComposerDeliverablePayload::StagedAttachment(
                        attachment.clone(),
                    ),
                    follow_ups,
                    cx,
                ),
                Err(notice) => {
                    let next = host.coordinator.update(cx, |coord, cx| {
                        coord.report_stage_image_error(
                            feedback.as_ref(),
                            notice,
                            cx,
                        )
                    });
                    queue.extend(next);
                }
            }
        }
        E::NavigateToArtifactFinished {
            generation,
            origin_section,
            target_root,
            artifact_id,
            feedback,
            ok,
        } => {
            if *generation
                != host.coordinator.read(cx).artifact_navigation_generation()
                || host.section != *origin_section
            {
                return;
            }
            if *ok
                && host.studio.read(cx).agent.active_session_id().as_deref()
                    == Some(target_root.as_str())
            {
                let focused = host.studio.update(cx, |panel, cx| {
                    panel.show_selected_artifact(artifact_id, cx)
                });
                if focused.is_ok() {
                    if *host.active_dialog == ActiveDialog::ArtifactPreview {
                        host.coordinator
                            .update(cx, |coord, _| coord.mark_preview_closed());
                        *host.active_dialog = ActiveDialog::None;
                    }
                    follow_ups.push(ArtifactHostFollowUp::PushStudioSection);
                    return;
                }
            }
            let next = host.coordinator.update(cx, |coord, cx| {
                coord.report_feedback(
                    feedback,
                    Some("library.source.unavailable"),
                    cx,
                )
            });
            queue.extend(next);
        }
        E::StartLibraryConversationFinished {
            generation,
            origin_section,
            result,
        } => {
            if *generation
                != host.coordinator.read(cx).artifact_navigation_generation()
                || host.section != *origin_section
            {
                return;
            }
            match result {
                Ok(()) => {
                    host.studio
                        .update(cx, flowy_studio::StudioPanel::show_new_home);
                    follow_ups.push(ArtifactHostFollowUp::PushStudioSection);
                }
                Err(error) => {
                    follow_ups.push(ArtifactHostFollowUp::Notice(error));
                }
            }
        }
        E::ContinueOpusFinished {
            generation,
            origin_section,
            result,
        } => {
            if *generation
                != host.coordinator.read(cx).artifact_navigation_generation()
                || host.section != *origin_section
            {
                return;
            }
            match result {
                Ok(session_id) => {
                    let session_id = session_id.clone();
                    let seed = host.opus_prompt.take();
                    host.studio.update(cx, |panel, cx| {
                        panel.open_session(&session_id, cx);
                        if let Some(seed) = seed {
                            panel.seed_prompt_if_empty(&seed, cx);
                        }
                    });
                    follow_ups.push(ArtifactHostFollowUp::PushStudioSection);
                }
                Err(error) => {
                    follow_ups.push(ArtifactHostFollowUp::Notice(error));
                }
            }
        }
    }
}

fn commit_deliverable_to_host(
    host: &mut ArtifactHostContext<'_>,
    payload: &ComposerDeliverablePayload,
    follow_ups: &mut Vec<ArtifactHostFollowUp>,
    cx: &mut App,
) {
    if *host.active_dialog == ActiveDialog::ArtifactPreview {
        let prompt_fh = host.studio.read(cx).prompt.read(cx).focus_handle(cx);
        host.coordinator.update(cx, |coord, _| {
            coord.set_return_focus_and_close_preview(prompt_fh);
        });
        *host.active_dialog = ActiveDialog::None;
    }
    host.studio.update(cx, |panel, cx| match payload {
        ComposerDeliverablePayload::DeliverableReference {
            artifact_id,
            display_name,
        } => panel.insert_deliverable_reference(
            artifact_id.clone(),
            display_name.clone(),
            cx,
        ),
        ComposerDeliverablePayload::LocalFile(path) => {
            panel.insert_local_file_and_focus(path.clone(), cx);
        }
        ComposerDeliverablePayload::StagedAttachment(attachment) => {
            panel.attach_staged_file(attachment.clone(), cx);
        }
    });
    if host.section == Section::Studio {
        follow_ups.push(ArtifactHostFollowUp::Notify);
    } else {
        follow_ups.push(ArtifactHostFollowUp::PushStudioSection);
    }
}

#[cfg(test)]
mod tests;
