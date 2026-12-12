//! Report-bound explicit user override staging and delivery enforcement (§8.3).

use std::io;
use std::path::Path;

use super::exemption_policy::contract_revision_mismatched;
use super::{
    BlockReason, DeliveryOutcome, DeliveryResult, DeliveryStore, hash_bytes,
    next_id, read_regular_file_bounded,
};

impl DeliveryStore {
    /// Phase-1 staging gate for an explicit user override bound to one verified
    /// report and its exact file hash. Refuses empty or stale
    /// `expected_report_id`, missing reports, and modified files.
    pub fn stage_override_for_report<T, F>(
        &self,
        artifact: &Path,
        expected_report_id: &str,
        now_ms: u64,
        stage: F,
    ) -> io::Result<DeliveryResult<T>>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        self.stage_override_for_report_with_revision(
            artifact,
            expected_report_id,
            None,
            now_ms,
            stage,
        )
    }

    /// Revision-aware variant of [`Self::stage_override_for_report`].
    pub fn stage_override_for_report_with_revision<T, F>(
        &self,
        artifact: &Path,
        expected_report_id: &str,
        expected_contract_revision: Option<u32>,
        now_ms: u64,
        stage: F,
    ) -> io::Result<DeliveryResult<T>>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        Ok(self
            .stage_override_for_report_with_hash(
                artifact,
                expected_report_id,
                expected_contract_revision,
                now_ms,
                true,
                stage,
            )?
            .0)
    }

    fn stage_override_for_report_with_hash<T, F>(
        &self,
        artifact: &Path,
        expected_report_id: &str,
        expected_contract_revision: Option<u32>,
        now_ms: u64,
        abort_on_stage_error: bool,
        stage: F,
    ) -> io::Result<(DeliveryResult<T>, String)>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        let delivery_id = format!("delivery-{}-{}", now_ms, next_id());
        let bytes =
            read_regular_file_bounded(artifact, crate::MAX_ARTIFACT_BYTES)?;
        let artifact_hash = hash_bytes(&bytes);
        let path_display = artifact.display().to_string();
        let report = match self.latest_report(artifact)? {
            Some(r)
                if !expected_report_id.trim().is_empty()
                    && r.id == expected_report_id
                    && r.artifact_hash == artifact_hash =>
            {
                r
            }
            other => {
                let (reason, issues, report_id) = match other {
                    None => (BlockReason::MissingReport, Vec::new(), None),
                    Some(r) => {
                        (BlockReason::HashMismatch, r.issues, Some(r.id))
                    }
                };
                self.append_blocked_event(
                    &delivery_id,
                    &path_display,
                    &artifact_hash,
                    reason.code(),
                    issues,
                    now_ms,
                )?;
                tracing::info!(
                    target: "flowy.delivery",
                    delivery_id = %delivery_id,
                    artifact_hash = %artifact_hash,
                    outcome = "blocked",
                    code = reason.code(),
                    "override delivery rejected: report missing, empty, or artifact changed"
                );
                return Ok((
                    DeliveryResult {
                        outcome: DeliveryOutcome {
                            delivery_id,
                            delivered: false,
                            blocked: Some(reason),
                            report_id,
                            override_used: false,
                            exemption_code: None,
                        },
                        value: None,
                    },
                    artifact_hash,
                ));
            }
        };
        let issues = report.issues;
        let report_id = Some(report.id);
        let blocked = if !report.ok {
            Some(BlockReason::VerificationFailed)
        } else if contract_revision_mismatched(
            report.contract_revision,
            expected_contract_revision,
        ) {
            Some(BlockReason::ContractRevisionMismatch)
        } else {
            None
        };
        let override_used = blocked.is_some();
        if let Some(reason) = blocked {
            self.append_blocked_event(
                &delivery_id,
                &path_display,
                &artifact_hash,
                reason.code(),
                issues,
                now_ms,
            )?;
            self.append_override_event(
                &delivery_id,
                report_id.as_deref().unwrap_or(""),
                &path_display,
                &artifact_hash,
                reason.code(),
                now_ms,
            )?;
        }
        let value = self.run_intent_and_send(
            &delivery_id,
            &path_display,
            &artifact_hash,
            now_ms,
            abort_on_stage_error,
            &bytes,
            stage,
        )?;
        Ok((
            DeliveryResult {
                outcome: DeliveryOutcome {
                    delivery_id,
                    delivered: false,
                    blocked,
                    report_id,
                    override_used,
                    exemption_code: None,
                },
                value: Some(value),
            },
            artifact_hash,
        ))
    }

    /// Explicit user override bound to one verified report and its exact file
    /// hash (§8.3).
    pub fn deliver_override_for_report<T, F>(
        &self,
        artifact: &Path,
        expected_report_id: &str,
        now_ms: u64,
        send: F,
    ) -> io::Result<DeliveryResult<T>>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        let (mut result, artifact_hash) = self
            .stage_override_for_report_with_hash(
                artifact,
                expected_report_id,
                None,
                now_ms,
                false,
                send,
            )?;
        self.finalize_delivered(artifact, &mut result, &artifact_hash, now_ms)?;
        Ok(result)
    }
}
