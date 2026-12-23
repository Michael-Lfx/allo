//! Library catalog loading, `LibraryEvent` dispatch, native Save-As export,
//! source-session navigation, and artifact send-to-composer actions.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use flowy_agent::AgentHandle;
use flowy_creation::OpusAvailability;
use flowy_library::{ArtifactAvailability, LibraryEvent};
use flowy_ui::UiContext;
use gpui::{Context, FocusHandle};

use super::{
    ArtifactLibraryCoordinator, ArtifactLibraryEvent as E,
    ComposerDeliverablePayload, OpusMentionRow, StageImageSpec, preview_error,
};
use crate::app::{Section, state::ActiveDialog};
use crate::i18n::I18n;

fn can_locate_in_active_root(
    active: Option<&str>,
    target: &str,
    has_anchor: impl FnOnce() -> bool,
) -> bool {
    active == Some(target) && has_anchor()
}

#[cfg(test)]
#[test]
fn locating_a_library_receipt_never_reads_or_selects_another_root() {
    assert!(can_locate_in_active_root(Some("a"), "a", || true));
    assert!(!can_locate_in_active_root(Some("a"), "a", || false));
    for root in [None, Some("b")] {
        assert!(!can_locate_in_active_root(root, "a", || panic!(
            "foreign history read"
        )));
    }
}

#[derive(Clone, Copy)]
pub(super) enum ArtifactAction {
    Favorite(bool),
    Open,
}

/// Host snapshot supplied when handling a [`LibraryEvent`].
pub(in crate::app) struct LibraryEventContext<'a> {
    pub(in crate::app) section: Section,
    pub(in crate::app) active_dialog: ActiveDialog,
    pub(in crate::app) fallback_return_focus: Option<FocusHandle>,
    pub(in crate::app) i18n: &'a I18n,
    pub(in crate::app) ui: &'a UiContext,
}

impl ArtifactLibraryCoordinator {
    pub(in crate::app) fn load_library(&mut self, cx: &mut Context<'_, Self>) {
        self.library_generation = self.library_generation.wrapping_add(1);
        let generation = self.library_generation;
        let agent = self.agent.clone();
        // Only show the loading skeleton when there is nothing to display;
        // background reloads keep the current list in place.
        self.library.update(cx, |panel, cx| {
            panel.set_loading(panel.items().is_empty(), cx);
        });
        if agent.is_initializing() {
            return;
        }
        let store = agent.artifact_store();
        let job = cx.background_executor().spawn(async move {
            let store = store.map_err(|_| "library.error.catalog")?;
            let records = store.list().map_err(|_| "library.error.catalog")?;
            let sessions = agent.list_sessions();
            let (mut deleted, mut unavailable) =
                (HashSet::new(), HashSet::new());
            for rec in &records {
                let sid = &rec.manifest.receipt.session_id;
                if !deleted.contains(sid) && !unavailable.contains(sid) {
                    if agent.source_deleted(sid) {
                        deleted.insert(sid.clone());
                    } else if !agent.source_available(sid) {
                        unavailable.insert(sid.clone());
                    }
                }
            }
            let overridden = agent.overridden_artifact_hashes();
            let overridden_ids: HashSet<String> = records
                .iter()
                .filter(|r| overridden.contains(&r.manifest.receipt.sha256))
                .map(|r| r.manifest.receipt.artifact_id.clone())
                .collect();
            let mut items = crate::library::items(records, &sessions, &deleted);
            for item in &mut items {
                // Worker sessions are deliberately omitted from the conversation list.
                let sid = &item.source_session_id;
                item.source_unavailable = !item.source_deleted
                    && (unavailable.contains(sid)
                        || (item.source_unavailable
                            && agent.session_role(sid)
                                != flowy_agent::SessionRole::Worker));
                item.override_used |= overridden_ids.contains(&item.id);
            }
            let has_issues =
                !store.diagnostics().is_ok_and(|issues| issues.is_empty());
            let (show_opuses, opuses, mentions) = project_opus_shelf(&agent);
            Ok::<_, &'static str>((
                items,
                has_issues,
                show_opuses,
                opuses,
                mentions,
            ))
        });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |coord, cx| {
                if generation != coord.library_generation {
                    return;
                }
                if let Ok((items, _, _, _, mentions)) = &result {
                    coord
                        .emit_or_collect(E::ArtifactsLoaded(items.clone()), cx);
                    coord.emit_or_collect(
                        E::OpusShelfReady(mentions.clone()),
                        cx,
                    );
                    coord.sync_artifact_preview(items, cx);
                }
                coord.library.update(cx, |panel, cx| {
                    panel.set_loading(false, cx);
                    match result {
                        Ok((items, issues, show_opuses, opuses, _)) => {
                            panel.set_items(items, cx);
                            panel.set_opuses(opuses, show_opuses, cx);
                            panel.set_status(
                                issues.then_some("library.error.catalog"),
                                cx,
                            );
                        }
                        Err(error) => panel.set_status(Some(error), cx),
                    }
                });
            });
        })
        .detach();
    }

    pub(in crate::app) fn handle_library_event(
        &mut self,
        event: &LibraryEvent,
        ctx: &LibraryEventContext<'_>,
        cx: &mut Context<'_, Self>,
    ) -> Vec<E> {
        self.with_sync_events(|c| match event {
            LibraryEvent::PreviewRequested(id) => {
                let focus = if ctx.section == Section::Library {
                    c.library.read(cx).artifact_focus(id)
                } else {
                    ctx.fallback_return_focus.clone()
                };
                c.open_artifact_preview_inner(id, focus, ctx.i18n, ctx.ui, cx);
            }
            LibraryEvent::ReadPreviewRequested {
                artifact_id,
                request_id,
            } => c.read_library_preview(artifact_id, *request_id, cx),
            LibraryEvent::SaveAsRequested(id) => c.save_artifact_as(id, cx),
            LibraryEvent::OpenWithDefaultRequested(id) => {
                c.artifact_action(id, ArtifactAction::Open, cx);
            }
            LibraryEvent::SetFavoriteRequested {
                artifact_id,
                favorite,
            } => {
                c.artifact_action(
                    artifact_id,
                    ArtifactAction::Favorite(*favorite),
                    cx,
                );
            }
            LibraryEvent::LocateSourceRequested {
                session_id,
                artifact_id,
            } => {
                c.navigate_to_artifact(
                    session_id,
                    artifact_id,
                    ctx.section,
                    cx,
                );
            }
            LibraryEvent::SendToComposerRequested(id) => {
                c.send_artifact_to_composer_inner(
                    id,
                    ctx.section,
                    ctx.active_dialog,
                    cx,
                );
            }
            LibraryEvent::StartConversationRequested => {
                c.start_library_conversation(ctx.section, cx);
            }
            LibraryEvent::ContinueOpusRequested(opus_id) => {
                c.continue_opus(opus_id, ctx.section, cx);
            }
            LibraryEvent::ProduceOpusRequested(_)
            | LibraryEvent::DeleteOpusRequested(_)
            | LibraryEvent::ClearFiltersRequested => {}
            LibraryEvent::AdoptAsOpusRequested(artifact_id) => {
                c.adopt_artifact_as_opus(artifact_id, cx);
            }
            LibraryEvent::RetryLoadRequested => c.load_library(cx),
        })
    }

    fn read_library_preview(
        &self,
        artifact_id: &str,
        request_id: u64,
        cx: &Context<'_, Self>,
    ) {
        let (id, out_id) = (artifact_id.to_owned(), artifact_id.to_owned());
        let (store, gen_id) =
            (self.agent.artifact_store(), self.action_generation);
        let job = cx.background_executor().spawn(async move {
            store
                .map_err(|_| "library.error.catalog")?
                .read_payload(&id)
                .map_err(preview_error)
        });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |c, cx| {
                if gen_id == c.action_generation {
                    c.library.update(cx, |p, cx| {
                        p.set_preview_bytes(&out_id, request_id, result, cx);
                    });
                }
            });
        })
        .detach();
    }

    pub(in crate::app) fn navigate_to_artifact(
        &mut self,
        session_id: &str,
        artifact_id: &str,
        origin_section: Section,
        cx: &Context<'_, Self>,
    ) {
        self.artifact_navigation_generation =
            self.artifact_navigation_generation.wrapping_add(1);
        let generation = self.artifact_navigation_generation;
        let feedback = self.artifact_feedback(artifact_id);
        let agent = self.agent.clone();
        let target_root = agent.root_session_id(session_id);
        let (target, anchor, out_id) = (
            target_root.clone(),
            artifact_id.to_owned(),
            artifact_id.to_owned(),
        );
        let job = cx.background_executor().spawn(async move {
            // Locating a receipt must never switch the active conversation.
            can_locate_in_active_root(
                agent.active_session_id().as_deref(),
                &target,
                || {
                    agent.source_available(&target)
                        && agent.session_contains_artifact(&target, &anchor)
                },
            )
        });
        cx.spawn(async move |weak, cx| {
            let ok = job.await;
            let _ = weak.update(cx, |coord, cx| {
                if generation != coord.artifact_navigation_generation {
                    return;
                }
                coord.emit_or_collect(
                    E::NavigateToArtifactFinished {
                        generation,
                        origin_section,
                        target_root,
                        artifact_id: out_id,
                        feedback,
                        ok,
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    pub(in crate::app) fn start_library_conversation(
        &mut self,
        origin_section: Section,
        cx: &Context<'_, Self>,
    ) {
        self.artifact_navigation_generation =
            self.artifact_navigation_generation.wrapping_add(1);
        let generation = self.artifact_navigation_generation;
        let agent = self.agent.clone();
        let previous = agent.active_session_id();
        let job = cx.background_executor().spawn(async move {
            agent.begin_home_conversation_if_active(previous.as_deref())
        });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |coord, cx| {
                if generation == coord.artifact_navigation_generation {
                    coord.emit_or_collect(
                        E::StartLibraryConversationFinished {
                            generation,
                            origin_section,
                            result,
                        },
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub(in crate::app) fn continue_opus(
        &mut self,
        opus_id: &str,
        origin_section: Section,
        cx: &Context<'_, Self>,
    ) {
        self.artifact_navigation_generation =
            self.artifact_navigation_generation.wrapping_add(1);
        let generation = self.artifact_navigation_generation;
        let agent = self.agent.clone();
        let opus_id = opus_id.to_string();
        let job = cx
            .background_executor()
            .spawn(async move { agent.open_opus_project_session(&opus_id) });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |coord, cx| {
                if generation == coord.artifact_navigation_generation {
                    coord.emit_or_collect(
                        E::ContinueOpusFinished {
                            generation,
                            origin_section,
                            result,
                        },
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub(in crate::app) fn adopt_artifact_as_opus(
        &mut self,
        artifact_id: &str,
        cx: &Context<'_, Self>,
    ) {
        if self.adopt_in_flight {
            return;
        }
        self.adopt_in_flight = true;
        let generation = self.adopt_generation;
        let agent = self.agent.clone();
        let artifact_id = artifact_id.to_owned();
        let job = cx
            .background_executor()
            .spawn(async move { agent.adopt_artifact_as_opus(&artifact_id) });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |coord, cx| {
                if generation != coord.adopt_generation {
                    coord.adopt_in_flight = false;
                    return;
                }
                coord.adopt_in_flight = false;
                match result {
                    Ok(()) => {
                        coord.refresh_opuses(cx);
                        coord.emit_or_collect(
                            E::Notice("library.opus.adopted"),
                            cx,
                        );
                    }
                    Err(key) => {
                        coord.emit_or_collect(E::Notice(key), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(in crate::app) fn refresh_opuses(&self, cx: &Context<'_, Self>) {
        let agent = self.agent.clone();
        let job = cx
            .background_executor()
            .spawn(async move { project_opus_shelf(&agent) });
        cx.spawn(async move |weak, cx| {
            let (show_opuses, opuses, mentions) = job.await;
            let _ = weak.update(cx, |coord, cx| {
                coord.library.update(cx, |panel, cx| {
                    panel.set_opuses(opuses, show_opuses, cx);
                });
                coord.emit_or_collect(E::OpusShelfReady(mentions), cx);
            });
        })
        .detach();
    }

    pub(in crate::app) fn save_artifact_as(
        &self,
        artifact_id: &str,
        cx: &Context<'_, Self>,
    ) {
        let Some(name) = self
            .library
            .read(cx)
            .model
            .items
            .iter()
            .find(|item| {
                item.id == artifact_id
                    && item.availability == ArtifactAvailability::Available
            })
            .map(|item| item.title.clone())
        else {
            return;
        };
        let suggested = Path::new(&name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_owned();
        let dir = directories::UserDirs::new()
            .and_then(|d| d.document_dir().map(Path::to_path_buf))
            .unwrap_or_default();
        let selected = cx.prompt_for_new_path(&dir, Some(&suggested));
        let (store, id) = (self.agent.artifact_store(), artifact_id.to_owned());
        let (feedback, generation) =
            (self.artifact_feedback(artifact_id), self.action_generation);
        cx.spawn(async move |weak, cx| {
            let outcome = match selected.await {
                Ok(Ok(Some(dest))) => {
                    let current = weak
                        .update(cx, |c, _| c.action_generation == generation)
                        .unwrap_or(false);
                    if !current {
                        return;
                    }
                    cx.background_executor()
                        .spawn(async move {
                            store.map_err(io::Error::other)?.copy_to(&id, &dest)
                        })
                        .await
                        .err()
                        .map(|_| "library.error.export")
                }
                Ok(Ok(None)) => return,
                _ => Some("library.error.export"),
            };
            let _ = weak.update(cx, |c, cx| {
                if generation == c.action_generation {
                    c.report_artifact_feedback_inner(&feedback, outcome, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn artifact_action(
        &self,
        artifact_id: &str,
        action: ArtifactAction,
        cx: &Context<'_, Self>,
    ) {
        let (feedback, job_id) =
            (self.artifact_feedback(artifact_id), artifact_id.to_owned());
        let (store, generation) =
            (self.agent.artifact_store(), self.action_generation);
        let job = cx.background_executor().spawn(async move {
            let store = store.map_err(io::Error::other)?;
            match action {
                ArtifactAction::Favorite(fav) => {
                    store.set_favorite(&job_id, fav)
                }
                ArtifactAction::Open => {
                    let copy = store.create_view_copy(&job_id)?;
                    // Launching an external app does not prove when it releases
                    // the file. Keep its copy until release is confirmed.
                    open::that(copy.path).map_err(io::Error::other)
                }
            }
        });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |coord, cx| {
                if generation != coord.action_generation {
                    return;
                }
                match result {
                    Ok(()) => coord.load_library(cx),
                    Err(_) => coord.report_artifact_feedback_inner(
                        &feedback,
                        Some(match action {
                            ArtifactAction::Open => "library.error.open",
                            ArtifactAction::Favorite(_) => "library.error.save",
                        }),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    pub(super) fn send_artifact_to_composer_inner(
        &mut self,
        artifact_id: &str,
        origin_section: Section,
        origin_dialog: ActiveDialog,
        cx: &mut Context<'_, Self>,
    ) {
        let feedback = self.artifact_feedback(artifact_id);
        let Some(item) = self
            .library
            .read(cx)
            .model
            .items
            .iter()
            .find(|entry| {
                entry.id == artifact_id
                    && entry.availability == ArtifactAvailability::Available
            })
            .cloned()
        else {
            self.report_artifact_feedback_inner(
                &feedback,
                Some("library.preview.unavailable"),
                cx,
            );
            return;
        };
        let display_name = if !item.title.trim().is_empty() {
            item.title
        } else if !item.original_name.trim().is_empty() {
            item.original_name
        } else {
            item.id.clone()
        };
        let ext = item.extension.trim().trim_start_matches('.');
        let ext_probe = if ext.is_empty() {
            PathBuf::from(&display_name)
        } else {
            PathBuf::from(format!("artifact.{ext}"))
        };
        let mime = flowy_agent::normalize_vision_image_mime(
            item.media_type.as_deref().unwrap_or(""),
            Some(&ext_probe),
        );
        if let Some(mime) = mime {
            let (dedup_key, id) = (format!("artifact:{}", item.id), item.id);
            let store = self.agent.artifact_store();
            let spec = StageImageSpec {
                dedup_key,
                mime,
                display_name,
                origin_section,
                origin_dialog,
                feedback: Some(feedback),
            };
            self.stage_image_to_composer(
                spec,
                move || {
                    store
                        .map_err(|_| "library.error.catalog")?
                        .read_payload(&id)
                        .map_err(preview_error)
                },
                cx,
            );
            return;
        }
        self.invalidate_in_flight_send_to_composer();
        self.emit_or_collect(
            E::CommitSendToComposer(
                ComposerDeliverablePayload::DeliverableReference {
                    artifact_id: item.id,
                    display_name,
                },
            ),
            cx,
        );
    }
}

fn project_opus_shelf(
    agent: &AgentHandle,
) -> (
    bool,
    Vec<flowy_creation::OpusLibraryEntry>,
    Vec<OpusMentionRow>,
) {
    if !agent.creation_enabled() {
        return (false, Vec::new(), Vec::new());
    }
    let entries =
        flowy_creation::project_opus_library(&agent.creation_catalog_path())
            .unwrap_or_default();
    let mentions = entries
        .iter()
        .filter(|entry| {
            entry.availability == OpusAvailability::Present
                && entry.library_listed
        })
        .map(|entry| OpusMentionRow {
            opus_id: entry.opus_id.clone(),
            title: entry.title.clone(),
            logline: entry.logline.clone(),
        })
        .collect();
    (true, entries, mentions)
}
