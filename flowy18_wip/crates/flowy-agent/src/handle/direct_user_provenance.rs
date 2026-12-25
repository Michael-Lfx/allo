//! In-memory attestation for direct plain-text user submissions on root Router sessions.
//!
//! Stores ONLY a bounded mapping `(session_id, message_id) -> (sha256, service_epoch)`
//! so PR-7 ("Save as memory") can verify that a persisted message came from a real
//! Composer submission in the current process with byte-identical text, without
//! duplicating message text or writing anything to `runtime.sqlite` or session JSONL.

use std::collections::{HashMap, VecDeque};
use std::fmt;

use flowy_agent_core::{
    Engine, PromptSubmission, SessionRole,
    types::{ContentBlock, Message, MessageSource, Role},
};
use sha2::{Digest, Sha256};

use super::{AgentHandle, AgentRuntime, lock, observer};

const MAX_ATTESTATIONS: usize = 2_048;

/// Verified direct plain-text user message eligible for optional read-only source excerpt saving.
#[derive(Clone, PartialEq, Eq)]
pub struct VerifiedDirectUserMessage {
    pub session_id: String,
    pub message_id: String,
    pub raw_text: String,
    pub sha256: [u8; 32],
    pub service_epoch: u64,
    pub bound_matter_id: Option<String>,
}

impl fmt::Debug for VerifiedDirectUserMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifiedDirectUserMessage")
            .field("session_id", &self.session_id)
            .field("message_id", &self.message_id)
            .field("raw_text_len", &self.raw_text.len())
            .field("service_epoch", &self.service_epoch)
            .field("bound_matter_id", &self.bound_matter_id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AttestationEntry {
    digest: [u8; 32],
    service_epoch: u64,
}

/// Bounded in-memory provenance ledger keyed by `(session_id, message_id)`.
#[derive(Default, Debug)]
pub(super) struct DirectUserProvenanceStore {
    entries: HashMap<(String, String), AttestationEntry>,
    order: VecDeque<(String, String)>,
}

impl DirectUserProvenanceStore {
    pub(super) fn record(
        &mut self,
        session_id: String,
        message_id: String,
        digest: [u8; 32],
        service_epoch: u64,
    ) {
        let key = (session_id, message_id);
        let is_new = self
            .entries
            .insert(
                key.clone(),
                AttestationEntry {
                    digest,
                    service_epoch,
                },
            )
            .is_none();
        if is_new {
            self.order.push_back(key);
            while self.entries.len() > MAX_ATTESTATIONS {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                } else {
                    break;
                }
            }
        }
    }

    #[must_use]
    pub(super) fn verify(
        &self,
        session_id: &str,
        message_id: &str,
        persisted_bytes: &[u8],
        current_service_epoch: u64,
    ) -> Option<[u8; 32]> {
        let entry = self
            .entries
            .get(&(session_id.to_owned(), message_id.to_owned()))?;
        if entry.service_epoch != current_service_epoch {
            return None;
        }
        let actual = sha256_bytes(persisted_bytes);
        (actual == entry.digest).then_some(actual)
    }

    pub(super) fn remove_session(&mut self, session_id: &str) {
        self.entries.retain(|(sid, _), _| sid != session_id);
        self.order.retain(|(sid, _)| sid != session_id);
    }

    pub(super) fn clear_all(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    #[cfg(test)]
    pub(super) fn is_empty_for_session_test(&self, session_id: &str) -> bool {
        !self.entries.keys().any(|(sid, _)| sid == session_id)
    }
}

/// Computes raw SHA-256 digest bytes for exact UTF-8 byte-equality attestation.
#[must_use]
pub fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(bytes);
    let mut out = [0_u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Verified user intent attestation for Guardian independent review.
///
/// Unlike [`is_plain_text_submission`] (which stays strict plain-text for
/// "Save as memory"), this attestation covers real Composer submissions that
/// carry explicit attachments, `@` references, or skill chips, binding the
/// digest to the active `service_epoch` while excluding any model-generated text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserIntentAttestation {
    pub session_id: String,
    pub message_id: String,
    pub user_text: String,
    pub explicit_attachment_paths: Vec<String>,
    pub explicit_reference_labels: Vec<String>,
    pub explicit_skill_ids: Vec<String>,
    pub digest: [u8; 32],
    pub service_epoch: u64,
}

impl UserIntentAttestation {
    /// Builds a deterministic host attestation from one real Composer
    /// [`PromptSubmission`] on a root session.
    #[must_use]
    pub fn from_submission(
        session_id: impl Into<String>,
        message_id: impl Into<String>,
        submission: &PromptSubmission,
        service_epoch: u64,
    ) -> Option<Self> {
        let trimmed = submission.text.trim();
        if trimmed.is_empty() {
            return None;
        }
        let explicit_attachment_paths: Vec<String> = submission
            .attachments
            .iter()
            .map(|a| a.path.to_string_lossy().replace('\\', "/"))
            .collect();
        let explicit_reference_labels: Vec<String> = submission
            .references
            .iter()
            .map(|r| format!("{r:?}"))
            .collect();
        let explicit_skill_ids: Vec<String> = submission
            .skills
            .iter()
            .map(|s| format!("{}/{}", s.skill_id, s.display_label))
            .collect();
        let mut hasher = Sha256::new();
        hasher.update(service_epoch.to_le_bytes());
        hasher.update(b"\0text\0");
        hasher.update(submission.text.as_bytes());
        for p in &explicit_attachment_paths {
            hasher.update(b"\0att\0");
            hasher.update(p.as_bytes());
        }
        for r in &explicit_reference_labels {
            hasher.update(b"\0ref\0");
            hasher.update(r.as_bytes());
        }
        for s in &explicit_skill_ids {
            hasher.update(b"\0skill\0");
            hasher.update(s.as_bytes());
        }
        let raw = hasher.finalize();
        let mut digest = [0_u8; 32];
        digest.copy_from_slice(&raw);
        Some(Self {
            session_id: session_id.into(),
            message_id: message_id.into(),
            user_text: submission.text.clone(),
            explicit_attachment_paths,
            explicit_reference_labels,
            explicit_skill_ids,
            digest,
            service_epoch,
        })
    }
}

/// Returns `true` only when `submission` carries no skills, references, attachments,
/// active quote, or rewritten `display_text`.
#[must_use]
pub fn is_plain_text_submission(submission: &PromptSubmission) -> bool {
    submission.skills.is_empty()
        && submission.references.is_empty()
        && submission.attachments.is_empty()
        && submission.quote.is_none()
        && submission.display_text.is_none()
        && !submission.text.trim().is_empty()
}

/// Returns the single plain-text payload of a persisted `Message` ONLY when it is
/// a non-resume, non-card, non-dispatched `Role::User` / `MessageSource::User` entry
/// with no rewritten `display_text`, no structured tokens/quotes/attachments, and a
/// single `ContentBlock::Text` block.
#[must_use]
pub(super) fn message_plain_text_for_attestation(
    msg: &Message,
) -> Option<&str> {
    if msg.role != Role::User
        || !matches!(msg.source, MessageSource::User)
        || msg.display_text.is_some()
        || msg.dispatch_receipt_id.is_some()
        || observer::is_internal_resume_message(msg)
        || msg
            .submission
            .as_ref()
            .is_some_and(|sub| !is_plain_text_submission(sub))
        || msg.content.len() != 1
    {
        return None;
    }
    match msg.content.first() {
        Some(ContentBlock::Text { text }) if !text.trim().is_empty() => {
            Some(text.as_str())
        }
        _ => None,
    }
}

impl AgentRuntime {
    pub(super) fn attest_persisted_user_message(
        &self,
        engine: &Engine,
        id: &str,
        sub_val: u128,
        expected_digest: [u8; 32],
        submit_service_epoch: u64,
    ) {
        let expected_msg_id = format!("submission-{sub_val:032x}");
        let bytes_match = engine
            .with_session(id, |rec| {
                rec.role == SessionRole::Router
                    && rec.messages.iter().any(|msg| {
                        msg.id == expected_msg_id
                            && message_plain_text_for_attestation(msg)
                                .is_some_and(|raw| {
                                    sha256_bytes(raw.as_bytes())
                                        == expected_digest
                                })
                    })
            })
            .unwrap_or(false);
        if bytes_match {
            lock(&self.state.direct_user_provenance).record(
                id.to_owned(),
                expected_msg_id,
                expected_digest,
                submit_service_epoch,
            );
        }
    }
}

impl AgentHandle {
    /// Re-verifies that `(session_id, message_id)` is a persisted plain-text user
    /// message on an active, route-allowed, non-archived, non-deleting root `Router`
    /// session with a live in-memory direct-submission attestation whose SHA-256
    /// digest and `service_epoch` still match.
    #[must_use]
    pub fn verify_direct_user_message(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Option<VerifiedDirectUserMessage> {
        if session_id.trim().is_empty() || message_id.trim().is_empty() {
            return None;
        }
        let session_eligible = || {
            self.inner.is_session_route_allowed(session_id)
                && !self.inner.is_session_archived(session_id)
                && !self.inner.state.artifact_store.get().is_some_and(|store| {
                    store.active_deletion_plan_ids().contains(session_id)
                })
        };
        let current_epoch = self.service_epoch();
        if !session_eligible() {
            return None;
        }
        let engine = lock(&self.inner.engine).clone()?;
        let (raw_text, bound_matter_id) =
            engine.with_session(session_id, |rec| {
                if rec.role != SessionRole::Router || rec.archived {
                    return None;
                }
                let msg = rec.messages.iter().find(|m| m.id == message_id)?;
                let text = message_plain_text_for_attestation(msg)?;
                Some((text.to_owned(), rec.matter_id.clone()))
            })??;
        let sha256 = lock(&self.inner.state.direct_user_provenance).verify(
            session_id,
            message_id,
            raw_text.as_bytes(),
            current_epoch,
        )?;
        if self.service_epoch() != current_epoch || !session_eligible() {
            return None;
        }
        Some(VerifiedDirectUserMessage {
            session_id: session_id.to_owned(),
            message_id: message_id.to_owned(),
            raw_text,
            sha256,
            service_epoch: current_epoch,
            bound_matter_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_text_distinguishes_attested_message_id_and_epoch() {
        let mut store = DirectUserProvenanceStore::default();
        let digest = sha256_bytes("继续".as_bytes());
        store.record(
            "router-1".to_owned(),
            "submission-user".to_owned(),
            digest,
            7,
        );

        assert_eq!(
            store.verify("router-1", "submission-user", "继续".as_bytes(), 7),
            Some(digest)
        );
        // Same text "继续" from a Worker/resume message ID must NOT verify.
        assert_eq!(
            store.verify("router-1", "submission-worker", "继续".as_bytes(), 7),
            None
        );
        // Same message ID in a different session must NOT verify.
        assert_eq!(
            store.verify("router-2", "submission-user", "继续".as_bytes(), 7),
            None
        );
        // Service epoch change (sign-out / route switch) invalidates attestation.
        assert_eq!(
            store.verify("router-1", "submission-user", "继续".as_bytes(), 8),
            None
        );
        // Whitespace-collapsed text must NOT verify against original digest.
        let raw = "32万  只供试算";
        let raw_digest = sha256_bytes(raw.as_bytes());
        store.record(
            "router-1".to_owned(),
            "submission-raw".to_owned(),
            raw_digest,
            7,
        );
        assert_eq!(
            store.verify(
                "router-1",
                "submission-raw",
                "32万 只供试算".as_bytes(),
                7
            ),
            None
        );
        assert_eq!(
            store.verify("router-1", "submission-raw", raw.as_bytes(), 7),
            Some(raw_digest)
        );

        store.remove_session("router-1");
        assert_eq!(
            store.verify("router-1", "submission-user", "继续".as_bytes(), 7),
            None
        );
    }
}
