//! Quote draft transitions, programmatic prompt resolution, follow-up pull-back
//! attachment verification, and pending composer input application.

use std::collections::HashMap;

use flowy_agent::AgentHandle;
use gpui::{Entity, Focusable as _, Window};

use super::super::PendingComposerInput;
use crate::composer::{ActiveRevisionTarget, ComposerView};
use crate::feed::QuoteMessage;
use crate::quote::{ActiveQuote, make_quote_excerpt};

pub(super) fn sync_session_quote(
    current: Option<String>,
    quote_session: &mut Option<String>,
    active_quote: &mut Option<ActiveQuote>,
    draft_quotes: &mut HashMap<String, ActiveQuote>,
) {
    if current != *quote_session {
        let previous = quote_session.take();
        stash_session_quote(previous, active_quote, draft_quotes);
        *active_quote =
            current.as_deref().and_then(|id| draft_quotes.remove(id));
        *quote_session = current;
    }
}

fn stash_session_quote(
    session_id: Option<String>,
    active_quote: &mut Option<ActiveQuote>,
    draft_quotes: &mut HashMap<String, ActiveQuote>,
) {
    if let Some(id) = session_id {
        if let Some(quote) = active_quote.take() {
            draft_quotes.insert(id, quote);
        } else {
            draft_quotes.remove(&id);
        }
    } else {
        *active_quote = None;
    }
}

#[cfg(test)]
pub(super) fn build_plain_quote(
    role: crate::quote::QuoteRole,
    raw_text: &str,
) -> Option<ActiveQuote> {
    let excerpt = make_quote_excerpt(raw_text);
    (!excerpt.is_empty()).then(|| ActiveQuote::plain(role, excerpt))
}

pub(super) fn build_message_quote(msg: &QuoteMessage) -> Option<ActiveQuote> {
    let excerpt = make_quote_excerpt(&msg.text);
    (!excerpt.is_empty()).then(|| ActiveQuote {
        role: msg.role,
        excerpt,
        source_message_id: msg.source_message_id.clone(),
        attachment_summary: msg.attachment_summary.clone(),
        preview_image: msg.preview_image.clone(),
    })
}

pub(super) fn build_revision_target(
    root_session_id: &str,
    work_id: &str,
    title: &str,
    fallback_label: String,
) -> ActiveRevisionTarget {
    let cleaned = crate::ports::redact_trace_text(title.trim());
    ActiveRevisionTarget {
        root_session_id: root_session_id.to_owned(),
        work_id: work_id.to_owned(),
        label: if cleaned.is_empty() {
            fallback_label
        } else {
            cleaned
        },
    }
}

pub(super) fn resolve_prompt_text(
    prompt_pending: Option<&str>,
    prompt_pending_content: Option<&flowy_ui::InputContent>,
    prompt: &Entity<gpui_kit::base::input::TextareaState>,
    cx: &gpui::App,
) -> String {
    if let Some(pending) = prompt_pending {
        return pending.to_owned();
    }
    if let Some(content) = prompt_pending_content {
        return content.text().to_string();
    }
    prompt.read(cx).value().to_string()
}

pub(super) fn apply_programmatic_prompt(
    composer: &Entity<ComposerView>,
    pending_content: &mut Option<flowy_ui::InputContent>,
    pending_text: &mut Option<String>,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let Some(content) = pending_content
        .take()
        .or_else(|| pending_text.take().map(flowy_ui::InputContent::new))
    else {
        return;
    };
    composer.update(cx, |composer, cx| {
        composer.apply_programmatic_content(content, window, cx);
    });
}

pub(super) fn is_pull_back_buffer_empty(
    composer: &Entity<ComposerView>,
    prompt_pending: Option<&str>,
    prompt_pending_content: Option<&flowy_ui::InputContent>,
    pending_inputs_empty: bool,
    cx: &gpui::App,
) -> bool {
    composer.read(cx).is_editor_empty(cx)
        && prompt_pending.is_none_or(|t| t.trim().is_empty())
        && prompt_pending_content
            .is_none_or(|c| c.text().trim().is_empty() && c.tokens().is_empty())
        && pending_inputs_empty
}

pub(super) struct RestoredFollowup {
    pub active_session_id: String,
    pub content: flowy_ui::InputContent,
    pub quote: Option<ActiveQuote>,
    pub verified_attachments: Vec<PendingComposerInput>,
    pub skipped_invalid_attachment: bool,
}

pub(super) enum PullBackAttempt {
    NoActiveSession,
    AlreadyDispatched,
    Restored(RestoredFollowup),
    Error(&'static str),
}

pub(super) fn try_pull_back_followup(
    agent: &AgentHandle,
    composer: &Entity<ComposerView>,
    submission_id: &str,
    cx: &mut gpui::App,
) -> PullBackAttempt {
    let Some(active_id) = agent.active_session_id() else {
        return PullBackAttempt::NoActiveSession;
    };
    let removed = match agent.cancel_router_followup(&active_id, submission_id)
    {
        Ok(Some(removed)) => removed,
        Ok(None) => return PullBackAttempt::AlreadyDispatched,
        Err(key) => return PullBackAttempt::Error(key),
    };
    let restored_quote = removed
        .submission
        .as_ref()
        .and_then(|sub| sub.quote.as_ref())
        .map(ActiveQuote::from_prompt_quote);
    let content = composer.update(cx, |composer, _| {
        composer.prepare_submission_prefill_content(
            &removed.text,
            removed.submission.as_ref(),
            restored_quote.clone(),
        )
    });
    let mut verified_attachments = Vec::new();
    let mut skipped_invalid_attachment = false;
    if let Some(sub) = removed.submission.as_ref() {
        for att in &sub.attachments {
            let safe = crate::ports::resolve_safe_local_file(
                &att.path.to_string_lossy(),
            )
            .and_then(|p| {
                let meta = flowy_core::fs::symlink_metadata(&p).ok()?;
                (meta.is_file()
                    && !meta.file_type().is_symlink()
                    && !crate::ports::is_link_or_unsafe_reparse(&p, &meta))
                .then_some((p, meta.len()))
            });
            if let Some((safe_path, byte_len)) = safe {
                let mut verified = att.clone();
                verified.path = safe_path;
                verified.byte_len = byte_len;
                verified_attachments
                    .push(PendingComposerInput::StagedAttachment(verified));
            } else {
                skipped_invalid_attachment = true;
            }
        }
    }
    PullBackAttempt::Restored(RestoredFollowup {
        active_session_id: active_id,
        content,
        quote: restored_quote,
        verified_attachments,
        skipped_invalid_attachment,
    })
}

pub(super) fn trigger_composer_mention_with_focus_restore(
    prompt: &Entity<gpui_kit::base::input::TextareaState>,
    overlays: &Entity<flowy_ui::OverlayHost>,
    composer: &Entity<ComposerView>,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let prompt_fh = prompt.read(cx).focus_handle(cx);
    overlays.update(cx, |host, _| host.set_popup_restore_focus(&prompt_fh));
    composer.update(cx, |composer, cx| composer.trigger_at_mention(window, cx));
}

pub(super) fn apply_pending_inputs(
    composer: &Entity<ComposerView>,
    inputs: Vec<PendingComposerInput>,
    wants_focus: bool,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    if inputs.is_empty() && !wants_focus {
        return;
    }
    composer.update(cx, |composer, cx| {
        let mut focused = false;
        for input in inputs {
            match input {
                PendingComposerInput::LocalFiles(paths) => {
                    composer.insert_local_files(paths, window, cx);
                }
                PendingComposerInput::StagedAttachment(attachment) => {
                    composer.insert_staged_attachment(attachment, window, cx);
                    focused = true;
                }
                PendingComposerInput::DeliverableRef {
                    artifact_id,
                    display_name,
                } => {
                    composer.insert_deliverable_token(
                        &artifact_id,
                        &display_name,
                        window,
                        cx,
                    );
                    focused = true;
                }
            }
        }
        if wants_focus && !focused {
            composer.focus_prompt(window, cx);
        }
    });
}
