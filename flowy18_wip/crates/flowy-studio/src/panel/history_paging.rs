//! Windowed history loading, pagination event handling, cross-page `Around`
//! jumps, and stale-response cancellation for the chat panel.

use flowy_agent::{
    AgentHandle, ChatHistory, ChatHistoryAnchor, ChatHistoryDirection,
    ChatHistoryWindow, ChatHistoryWindowOutcome, ChatHistoryWindowRequest,
    ChatLine, TurnStatus,
};
#[cfg(test)]
use gpui::Task;
use gpui::{Context, Entity};

use crate::feed::{
    ChatFeed, HistoryPageKind, HistoryPageRequest, HistoryWindowController,
    QuoteReturnAnchor,
};

/// Test-only interceptor letting native GPUI tests hold paginated loads at a
/// deterministic barrier (for `H-04` `A -> B -> A`, out-of-order `Around`, and
/// error-retry recovery assertions).
#[cfg(test)]
pub type HistoryPageObserver = std::sync::Arc<
    dyn Fn(
            HistoryPageKind,
            ChatHistoryWindowRequest,
        ) -> Task<Result<ChatHistoryWindow, &'static str>>
        + Send
        + Sync,
>;

/// Narrow host contract implemented by the panel in `panel/mod.rs` so this
/// pagination helper never couples directly to the panel struct (required by
/// `check-ui-contracts.mjs`, which forbids referencing `StudioPanel` outside
/// core panel modules).
pub(super) trait HistoryPagingHost: Sized + 'static {
    fn agent(&self) -> &AgentHandle;
    fn feed(&self) -> &Entity<ChatFeed>;
    fn history_window(&self) -> &HistoryWindowController;
    fn history_window_mut(&mut self) -> &mut HistoryWindowController;
    fn refresh_sent_prompts(
        &mut self,
        session: Option<&str>,
        lines: &[ChatLine],
    );
    fn emit_paging_notice(
        &mut self,
        notice: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    );
    #[cfg(test)]
    fn history_page_observer(&self) -> Option<HistoryPageObserver>;
}

#[derive(Clone)]
enum PendingJumpCompletion {
    Quote {
        source_message_id: String,
        return_anchor: Option<QuoteReturnAnchor>,
    },
    Turn {
        turn_index: usize,
        return_anchor: Option<QuoteReturnAnchor>,
    },
    Verification {
        report_id: String,
        artifact_path: String,
    },
    ReturnQuote {
        anchor: QuoteReturnAnchor,
    },
    JumpLatest,
}

struct PageReplyMeta<'a> {
    kind: HistoryPageKind,
    sid: &'a str,
    view_instance: u64,
    seq: u64,
}

const fn build_page_request(
    hw: &HistoryWindowController,
    session_id: String,
    view_instance: u64,
    request_seq: u64,
    direction: ChatHistoryDirection,
    known_revision: Option<u64>,
    known_summary_revision: Option<u64>,
) -> ChatHistoryWindowRequest {
    ChatHistoryWindowRequest {
        session_id,
        view_instance,
        request_seq,
        direction,
        max_turns: hw.page_turns,
        max_bytes: hw.page_max_bytes,
        known_revision,
        known_summary_revision,
    }
}

/// Refreshes the active session's windowed history without reading the full
/// timeline when only a single window is visible or nothing changed.
pub(super) fn fetch_active_history_window<P: HistoryPagingHost>(
    host: &mut P,
    session: Option<&str>,
    cx: &mut Context<'_, P>,
) -> TurnStatus {
    let Some(sid) = session else {
        host.history_window_mut().ensure_session(None);
        host.refresh_sent_prompts(None, &[]);
        host.feed().clone().update(cx, |feed, cx| {
            feed.sync_history(None, ChatHistory::default(), cx);
        });
        return TurnStatus::default();
    };
    let switched = host.history_window_mut().ensure_session(Some(sid));
    let (follow_bottom, saved_anchor) =
        host.feed().read(cx).saved_reading_anchor_for(sid);
    let direction = host
        .history_window()
        .desired_refresh_direction(follow_bottom, saved_anchor.as_ref());
    let seq = host.history_window_mut().next_seq();
    let hw = host.history_window();
    let req = build_page_request(
        hw,
        sid.to_owned(),
        hw.view_instance,
        seq,
        direction,
        (!switched).then_some(hw.last_revision).flatten(),
        (!switched).then_some(hw.last_summary_revision).flatten(),
    );
    let mut window = host.agent().chat_history_window(&req);
    if matches!(
        window.outcome,
        ChatHistoryWindowOutcome::TargetMissing
            | ChatHistoryWindowOutcome::AnchorMissing
    ) {
        // Saved anchor was deleted since last visit; clear the stale anchor so
        // later visits do not loop, then fall back cleanly to Latest.
        host.feed().clone().update(cx, |feed, _| {
            feed.clear_saved_anchor(sid);
        });
        let fallback = ChatHistoryWindowRequest {
            direction: ChatHistoryDirection::Latest,
            known_revision: None,
            ..req
        };
        window = host.agent().chat_history_window(&fallback);
    }
    match window.outcome {
        ChatHistoryWindowOutcome::Unchanged => {
            host.history_window_mut().record_unchanged(&window);
            host.feed().clone().update(cx, |feed, cx| {
                feed.sync_window_unchanged(&window, cx);
            });
            host.agent().turn_status()
        }
        ChatHistoryWindowOutcome::Loaded => {
            let status = window.history.status.clone();
            if let Some(ref summary) = window.summary {
                host.refresh_sent_prompts(
                    Some(sid),
                    &summary.recent_sent_prompts,
                );
            }
            host.history_window_mut().record_loaded(&window);
            sync_feed_window_load_status(host, cx);
            host.feed().clone().update(cx, |feed, cx| {
                feed.sync_window(window, switched, cx);
            });
            status
        }
        ChatHistoryWindowOutcome::SessionMissing
        | ChatHistoryWindowOutcome::AnchorMissing
        | ChatHistoryWindowOutcome::TargetMissing => {
            host.history_window_mut().clear_for_deleted_session(sid);
            host.feed().clone().update(cx, |feed, cx| {
                feed.forget_session_state(sid);
                feed.sync_history(None, ChatHistory::default(), cx);
            });
            TurnStatus::default()
        }
    }
}

pub(super) fn sync_feed_window_load_status<P: HistoryPagingHost>(
    host: &P,
    cx: &mut Context<'_, P>,
) {
    let hw = host.history_window();
    let older = (hw.is_loading_older(), hw.error_older);
    let newer = (hw.is_loading_newer(), hw.error_newer);
    host.feed().clone().update(cx, |feed, cx| {
        feed.set_window_load_status(older, newer, cx);
    });
}

/// Synchronously focuses an artifact in the active session, loading an
/// `Around(Artifact)` window directly when the target lies off-page.
pub(super) fn focus_artifact_windowed<P: HistoryPagingHost>(
    host: &mut P,
    artifact_id: &str,
    cx: &mut Context<'_, P>,
) -> bool {
    if host
        .feed()
        .clone()
        .update(cx, |feed, cx| feed.focus_artifact(artifact_id, cx))
    {
        return true;
    }
    let Some(sid) = host.agent().active_session_id() else {
        return false;
    };
    let _ = host.history_window_mut().ensure_session(Some(&sid));
    let (view_instance, seq) = host.history_window_mut().begin_around();
    let hw = host.history_window();
    let req = build_page_request(
        hw,
        sid.clone(),
        view_instance,
        seq,
        ChatHistoryDirection::Around(ChatHistoryAnchor::Artifact(
            artifact_id.to_owned(),
        )),
        None,
        hw.last_summary_revision,
    );
    let window = host.agent().chat_history_window(&req);
    if !host.history_window_mut().accept_response(
        HistoryPageKind::Around,
        &sid,
        view_instance,
        seq,
    ) || window.outcome != ChatHistoryWindowOutcome::Loaded
    {
        sync_feed_window_load_status(host, cx);
        return false;
    }
    if let Some(ref summary) = window.summary {
        host.refresh_sent_prompts(Some(&sid), &summary.recent_sent_prompts);
    }
    host.history_window_mut().record_loaded(&window);
    sync_feed_window_load_status(host, cx);
    host.feed().clone().update(cx, |feed, cx| {
        feed.sync_window(window, true, cx);
        feed.focus_artifact(artifact_id, cx)
    })
}

pub(super) fn handle_history_page_request<P: HistoryPagingHost>(
    host: &mut P,
    request: HistoryPageRequest,
    cx: &mut Context<'_, P>,
) {
    let Some(sid) = host.agent().active_session_id() else {
        host.feed().clone().update(cx, |feed, cx| {
            feed.set_window_load_status((false, false), (false, false), cx);
        });
        return;
    };
    let _ = host.history_window_mut().ensure_session(Some(&sid));
    let (kind, view_instance, seq, direction, completion) = match request {
        HistoryPageRequest::LoadOlder { anchor } => {
            let Some((vi, seq)) = host.history_window_mut().begin_older()
            else {
                return;
            };
            (
                HistoryPageKind::Older,
                vi,
                seq,
                ChatHistoryDirection::Before(anchor),
                None,
            )
        }
        HistoryPageRequest::LoadNewer { anchor } => {
            let Some((vi, seq)) = host.history_window_mut().begin_newer()
            else {
                return;
            };
            (
                HistoryPageKind::Newer,
                vi,
                seq,
                ChatHistoryDirection::After(anchor),
                None,
            )
        }
        HistoryPageRequest::JumpToLatest => {
            let (vi, seq) = host.history_window_mut().begin_latest();
            (
                HistoryPageKind::Latest,
                vi,
                seq,
                ChatHistoryDirection::Latest,
                Some(PendingJumpCompletion::JumpLatest),
            )
        }
        HistoryPageRequest::LocateQuote {
            source_message_id,
            return_anchor,
        } => {
            let (vi, seq) = host.history_window_mut().begin_around();
            (
                HistoryPageKind::Around,
                vi,
                seq,
                ChatHistoryDirection::Around(ChatHistoryAnchor::Message {
                    kind: None,
                    id: source_message_id.clone(),
                }),
                Some(PendingJumpCompletion::Quote {
                    source_message_id,
                    return_anchor,
                }),
            )
        }
        HistoryPageRequest::LocateTurn {
            turn_index,
            return_anchor,
        } => {
            let (vi, seq) = host.history_window_mut().begin_around();
            (
                HistoryPageKind::Around,
                vi,
                seq,
                ChatHistoryDirection::Around(ChatHistoryAnchor::TurnIndex(
                    turn_index,
                )),
                Some(PendingJumpCompletion::Turn {
                    turn_index,
                    return_anchor,
                }),
            )
        }
        HistoryPageRequest::LocateVerification {
            report_id,
            artifact_path,
        } => {
            let (vi, seq) = host.history_window_mut().begin_around();
            (
                HistoryPageKind::Around,
                vi,
                seq,
                ChatHistoryDirection::Around(ChatHistoryAnchor::Verification {
                    report_id: report_id.clone(),
                    artifact_path: artifact_path.clone(),
                }),
                Some(PendingJumpCompletion::Verification {
                    report_id,
                    artifact_path,
                }),
            )
        }
        HistoryPageRequest::ReturnToQuoteOrigin { anchor } => {
            let direction = if let Some(id) = anchor.message_id.clone() {
                ChatHistoryDirection::Around(ChatHistoryAnchor::Message {
                    kind: anchor.row_kind,
                    id,
                })
            } else if let Some(turn) = anchor.turn_index {
                ChatHistoryDirection::Around(ChatHistoryAnchor::TurnIndex(turn))
            } else {
                host.emit_paging_notice(
                    Some("notice.quote_target_missing"),
                    cx,
                );
                return;
            };
            let (vi, seq) = host.history_window_mut().begin_around();
            (
                HistoryPageKind::Around,
                vi,
                seq,
                direction,
                Some(PendingJumpCompletion::ReturnQuote { anchor }),
            )
        }
    };
    let hw = host.history_window();
    let req = build_page_request(
        hw,
        sid,
        view_instance,
        seq,
        direction,
        None,
        hw.last_summary_revision,
    );
    dispatch_history_page(host, kind, req, completion, cx);
}

fn dispatch_history_page<P: HistoryPagingHost>(
    host: &mut P,
    kind: HistoryPageKind,
    req: ChatHistoryWindowRequest,
    completion: Option<PendingJumpCompletion>,
    cx: &mut Context<'_, P>,
) {
    sync_feed_window_load_status(host, cx);
    #[cfg(test)]
    if let Some(observer) = host.history_page_observer() {
        let sid = req.session_id.clone();
        let view_instance = req.view_instance;
        let seq = req.request_seq;
        let task = observer(kind, req);
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |host, cx| {
                finish_history_page(
                    host,
                    &PageReplyMeta {
                        kind,
                        sid: &sid,
                        view_instance,
                        seq,
                    },
                    result,
                    completion,
                    cx,
                );
            });
        })
        .detach();
        return;
    }
    let sid = req.session_id.clone();
    let view_instance = req.view_instance;
    let seq = req.request_seq;
    let window = host.agent().chat_history_window(&req);
    finish_history_page(
        host,
        &PageReplyMeta {
            kind,
            sid: &sid,
            view_instance,
            seq,
        },
        Ok(window),
        completion,
        cx,
    );
}

fn finish_history_page<P: HistoryPagingHost>(
    host: &mut P,
    meta: &PageReplyMeta<'_>,
    result: Result<ChatHistoryWindow, &'static str>,
    completion: Option<PendingJumpCompletion>,
    cx: &mut Context<'_, P>,
) {
    let (kind, sid, view_instance, seq) =
        (meta.kind, meta.sid, meta.view_instance, meta.seq);
    if host.agent().active_session_id().as_deref() != Some(sid) {
        return;
    }
    let Ok(page) = result else {
        host.history_window_mut()
            .mark_error(kind, view_instance, seq);
        sync_feed_window_load_status(host, cx);
        return;
    };
    if !host
        .history_window_mut()
        .accept_response(kind, sid, view_instance, seq)
    {
        return;
    }
    match page.outcome {
        ChatHistoryWindowOutcome::Loaded => {
            // Merge older/newer pages with the existing window up to
            // `retained_max_turns`, evicting farthest from the anchor turn.
            let final_window = match kind {
                HistoryPageKind::Older | HistoryPageKind::Newer => {
                    if page.first_turn_index >= page.end_turn_index {
                        let hw = host.history_window_mut();
                        if kind == HistoryPageKind::Older {
                            hw.has_older = false;
                        } else {
                            hw.has_newer = false;
                        }
                        let (has_older, has_newer) =
                            (hw.has_older, hw.has_newer);
                        host.feed().clone().update(cx, |feed, cx| {
                            feed.set_window_edges(has_older, has_newer, cx);
                        });
                        sync_feed_window_load_status(host, cx);
                        return;
                    }
                    let hw = host.history_window();
                    let (merged_first, merged_end) =
                        if hw.end_turn > hw.first_turn {
                            (
                                page.first_turn_index.min(hw.first_turn),
                                page.end_turn_index.max(hw.end_turn),
                            )
                        } else {
                            (page.first_turn_index, page.end_turn_index)
                        };
                    let anchor_turn =
                        host.feed().read(cx).active_anchor_turn().or_else(
                            || {
                                (kind == HistoryPageKind::Newer)
                                    .then(|| merged_end.saturating_sub(1))
                            },
                        );
                    let (lo, hi) = hw.clamp_merged_range(
                        merged_first,
                        merged_end,
                        anchor_turn,
                    );
                    load_range_window(host, sid, lo, hi, view_instance, seq)
                }
                HistoryPageKind::Around | HistoryPageKind::Latest => page,
            };
            if final_window.outcome != ChatHistoryWindowOutcome::Loaded {
                let hw = host.history_window_mut();
                match kind {
                    HistoryPageKind::Older => hw.error_older = true,
                    HistoryPageKind::Newer | HistoryPageKind::Latest => {
                        hw.error_newer = true;
                    }
                    HistoryPageKind::Around => {}
                }
                sync_feed_window_load_status(host, cx);
                return;
            }
            if let Some(ref summary) = final_window.summary {
                host.refresh_sent_prompts(
                    Some(sid),
                    &summary.recent_sent_prompts,
                );
            }
            host.history_window_mut().record_loaded(&final_window);
            sync_feed_window_load_status(host, cx);
            let is_jump_latest =
                matches!(completion, Some(PendingJumpCompletion::JumpLatest));
            host.feed().clone().update(cx, |feed, cx| {
                feed.sync_window(final_window, !is_jump_latest, cx);
            });
            apply_jump_completion(host.feed(), completion, cx);
        }
        ChatHistoryWindowOutcome::Unchanged => {
            host.history_window_mut().record_unchanged(&page);
            sync_feed_window_load_status(host, cx);
        }
        ChatHistoryWindowOutcome::TargetMissing => {
            sync_feed_window_load_status(host, cx);
            host.emit_paging_notice(Some("notice.quote_target_missing"), cx);
        }
        ChatHistoryWindowOutcome::AnchorMissing => {
            // Anchor vanished while in flight (e.g. concurrent revision);
            // preserve current window and offer retry.
            match kind {
                HistoryPageKind::Older => {
                    host.history_window_mut().error_older = true;
                }
                HistoryPageKind::Newer => {
                    host.history_window_mut().error_newer = true;
                }
                _ => {}
            }
            sync_feed_window_load_status(host, cx);
        }
        ChatHistoryWindowOutcome::SessionMissing => {
            host.history_window_mut().clear_for_deleted_session(sid);
            host.feed().clone().update(cx, |feed, cx| {
                feed.forget_session_state(sid);
                feed.sync_history(None, ChatHistory::default(), cx);
            });
        }
    }
}

fn apply_jump_completion<P: HistoryPagingHost>(
    feed: &Entity<ChatFeed>,
    completion: Option<PendingJumpCompletion>,
    cx: &mut Context<'_, P>,
) {
    match completion {
        Some(PendingJumpCompletion::Quote {
            source_message_id,
            return_anchor,
        }) => {
            feed.clone().update(cx, |feed, cx| {
                let _ = feed.focus_loaded_quote_target(
                    &source_message_id,
                    return_anchor,
                    cx,
                );
            });
        }
        Some(PendingJumpCompletion::Turn {
            turn_index,
            return_anchor,
        }) => {
            feed.clone().update(cx, |feed, cx| {
                let _ = feed.focus_loaded_turn(turn_index, return_anchor, cx);
            });
        }
        Some(PendingJumpCompletion::Verification {
            report_id,
            artifact_path,
        }) => {
            feed.clone().update(cx, |feed, cx| {
                let _ = feed.focus_loaded_verification_row(
                    &report_id,
                    &artifact_path,
                    cx,
                );
            });
        }
        Some(PendingJumpCompletion::ReturnQuote { anchor }) => {
            feed.clone().update(cx, |feed, cx| {
                let _ = feed.restore_loaded_quote_return_anchor(anchor, cx);
            });
        }
        Some(PendingJumpCompletion::JumpLatest) => {
            feed.clone().update(cx, |feed, cx| {
                feed.jump_to_latest(cx);
            });
        }
        None => {}
    }
}

fn load_range_window<P: HistoryPagingHost>(
    host: &P,
    sid: &str,
    first_turn: usize,
    end_turn: usize,
    view_instance: u64,
    seq: u64,
) -> ChatHistoryWindow {
    host.agent().chat_history_window(&ChatHistoryWindowRequest {
        session_id: sid.to_owned(),
        view_instance,
        request_seq: seq,
        direction: ChatHistoryDirection::Range {
            first_turn,
            end_turn,
        },
        max_turns: end_turn.saturating_sub(first_turn).max(1),
        max_bytes: usize::MAX,
        known_revision: None,
        known_summary_revision: host.history_window().last_summary_revision,
    })
}
