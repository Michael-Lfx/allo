//! `ComposerHost` draft persistence, prompt submission compilation, atomic
//! submit/commit/rollback transactions, and post-send stop guard.

use std::time::Instant;

use flowy_agent::PromptSubmission;
use flowy_ui::InputContent;

use crate::persistence::draft_store::{ComposerDraftSnapshot, HOME_DRAFT_KEY};
use crate::persistence::submission_compiler::compile_prompt_submission;
use crate::quote::ActiveQuote;

use super::{ComposerHost, PendingSubmitTransaction, SubmitCommitDisposition};

impl ComposerHost {
    /// Compiles current [`InputContent`] and valid tray attachments into a
    /// structured [`PromptSubmission`].
    #[must_use]
    pub fn compile_submission(
        &self,
        content: &InputContent,
        active_quote: Option<&ActiveQuote>,
    ) -> PromptSubmission {
        let valid_attachments = self.attachment_tray.valid_attachments();
        compile_prompt_submission(
            content,
            &self.token_catalog,
            active_quote,
            &valid_attachments,
        )
    }

    /// Records a draft edit in memory and marks the store dirty for debounced
    /// persistence (`300ms`).
    pub fn record_draft_edit(
        &mut self,
        content: &InputContent,
        active_quote: Option<ActiveQuote>,
    ) {
        self.token_catalog.prune_for_content(content, 64);
        let snapshot = ComposerDraftSnapshot::from_parts(
            content,
            &self.token_catalog,
            active_quote,
            self.attachment_tray.to_draft_records(),
        );
        self.draft_store
            .upsert(self.active_draft_key.clone(), snapshot);
        self.edited_under_active_key = true;
        self.draft_dirty = true;
    }

    /// Flushes pending draft changes atomically to disk if dirty.
    pub fn flush_drafts(&mut self) {
        if !self.draft_dirty {
            return;
        }
        if let Err(err) = self.draft_store.save() {
            tracing::warn!(
                target: "flowy.composer",
                error = %err,
                "failed saving composer_drafts.json"
            );
        } else {
            self.draft_dirty = false;
        }
    }

    /// Returns the persisted Chat draft for `session_id` (if non-empty) and
    /// restores its token metadata and attachments into the host.
    #[must_use]
    pub fn restore_chat_draft(
        &mut self,
        session_id: &str,
    ) -> Option<(InputContent, Option<ActiveQuote>)> {
        let snapshot = self.draft_store.chat_draft_for(session_id)?.clone();
        let content = snapshot.restore_into_content(&mut self.token_catalog);
        self.attachment_tray.restore_records(&snapshot.attachments);
        Some((content, snapshot.active_quote))
    }

    #[must_use]
    pub fn recoverable_home_draft(&self) -> Option<&ComposerDraftSnapshot> {
        self.draft_store.recoverable_home_draft()
    }

    pub fn restore_home_draft(
        &mut self,
    ) -> Option<(InputContent, Option<ActiveQuote>)> {
        let snapshot = self.draft_store.recoverable_home_draft()?.clone();
        let content = snapshot.restore_into_content(&mut self.token_catalog);
        self.attachment_tray.restore_records(&snapshot.attachments);
        Some((content, snapshot.active_quote))
    }

    pub fn dismiss_home_draft(&mut self) {
        self.draft_store.remove(HOME_DRAFT_KEY);
        self.draft_dirty = true;
        self.flush_drafts();
    }

    /// Clears persisted draft, live attachment tray, and popup state for the
    /// currently active draft key (explicit `/clear`).
    pub fn clear_active_draft(&mut self) {
        self.draft_store.remove(&self.active_draft_key);
        self.attachment_tray.clear();
        self.memory_preview.clear();
        self.draft_dirty = true;
        self.trigger_machine.reset();
        self.close_popup();
    }

    /// Begins a submission transaction so a failed handoff can roll back exact
    /// content + tokens + quote + attachments cleanly.
    pub fn begin_submit_transaction(
        &mut self,
        content: InputContent,
        active_quote: Option<ActiveQuote>,
    ) {
        self.send_launch_epoch = self.send_launch_epoch.wrapping_add(1);
        self.last_sent_at = Some(Instant::now());
        self.transaction = Some(PendingSubmitTransaction {
            content,
            active_quote,
            attachments: self.attachment_tray.to_draft_records(),
            memory_tokens: self.memory_preview.snapshot_tokens(),
            draft_key: self.active_draft_key.clone(),
        });
    }

    /// Commits the in-flight submission transaction according to `disposition`.
    pub fn commit_submit_transaction(
        &mut self,
        disposition: SubmitCommitDisposition<'_>,
    ) {
        let Some(tx) = self.transaction.take() else {
            return;
        };
        let submitted_keys: Vec<String> = tx
            .attachments
            .iter()
            .map(|rec| {
                flowy_studio_ports::canonical_path_key(
                    &rec.path.to_string_lossy(),
                )
            })
            .filter(|k| !k.is_empty())
            .collect();
        match disposition {
            SubmitCommitDisposition::ClearActiveSession => {
                self.draft_store.remove(&tx.draft_key);
                self.draft_store.remove(&self.active_draft_key);
                for key in &submitted_keys {
                    self.attachment_tray.remove(key);
                }
                self.memory_preview.retain_not_in_tokens(&tx.memory_tokens);
                if !self.attachment_tray.is_empty() {
                    let snapshot = ComposerDraftSnapshot::from_parts(
                        &InputContent::new(""),
                        &self.token_catalog,
                        None,
                        self.attachment_tray.to_draft_records(),
                    );
                    self.draft_store
                        .upsert(self.active_draft_key.clone(), snapshot);
                }
                self.draft_dirty = true;
                self.trigger_machine.reset();
                self.close_popup();
            }
            SubmitCommitDisposition::PreserveFollowUp => {
                for key in &submitted_keys {
                    self.attachment_tray.remove(key);
                }
                self.memory_preview.retain_not_in_tokens(&tx.memory_tokens);
                if tx.draft_key == HOME_DRAFT_KEY
                    && self.active_draft_key != HOME_DRAFT_KEY
                    && let Some(home_snap) =
                        self.draft_store.take(HOME_DRAFT_KEY)
                {
                    if !self.edited_under_active_key
                        && self
                            .draft_store
                            .chat_draft_for(&self.active_draft_key)
                            .is_none()
                        && (home_snap.text.trim() != tx.content.text().trim()
                            || home_snap.active_quote != tx.active_quote)
                    {
                        self.draft_store
                            .upsert(self.active_draft_key.clone(), home_snap);
                    }
                    self.draft_dirty = true;
                }
                if !submitted_keys.is_empty()
                    && self.draft_store.prune_attachments(
                        &self.active_draft_key,
                        &submitted_keys,
                    )
                {
                    self.draft_dirty = true;
                }
            }
            SubmitCommitDisposition::ClearBackgroundSession {
                submitted_session_id,
                active_session_id,
            } => {
                let keep_key = active_session_id
                    .filter(|id| !id.is_empty())
                    .unwrap_or(HOME_DRAFT_KEY);
                if tx.draft_key != keep_key {
                    self.draft_store.remove(&tx.draft_key);
                }
                if !submitted_session_id.is_empty()
                    && submitted_session_id != keep_key
                {
                    self.draft_store.remove(submitted_session_id);
                }
                self.draft_dirty = true;
            }
        }
        if self.draft_dirty {
            self.flush_drafts();
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub const fn has_pending_transaction(&self) -> bool {
        self.transaction.is_some()
    }

    /// Rolls back a failed submission transaction on the active context,
    /// restoring its saved attachments into the live tray.
    pub fn rollback_submit_transaction(
        &mut self,
    ) -> Option<PendingSubmitTransaction> {
        let tx = self.transaction.take()?;
        self.attachment_tray.restore_records(&tx.attachments);
        Some(tx)
    }

    /// Discards an invalidated or superseded submission transaction without
    /// touching the current session's live attachment tray.
    pub const fn discard_submit_transaction(
        &mut self,
    ) -> Option<PendingSubmitTransaction> {
        self.transaction.take()
    }

    /// Whether the `STOP_AFTER_SEND_GUARD` (`400ms`) window is still active.
    #[must_use]
    pub fn within_stop_after_send_guard(&self) -> bool {
        self.last_sent_at.is_some_and(|sent| {
            sent.elapsed() < flowy_ui::motion::STOP_AFTER_SEND_GUARD
        })
    }
}
