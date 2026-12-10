//! Core delivery receipt gate: check/stage/deliver enforcement and shared audit helpers.

use std::io;
use std::path::Path;

use super::exemption_policy::{
    build_exemption_audit_event, contract_revision_mismatched,
    exemption_code_for_path,
};
use super::{
    AuditEvent, BlockReason, DeliveryOutcome, DeliveryResult, DeliveryStore,
    Issue, hash_bytes, next_id, read_regular_file_bounded,
};

impl DeliveryStore {
    /// Check a report without sending anything. `None` means the artifact is
    /// clear to leave; `Some(reason)` must block it.
    pub fn check(&self, artifact: &Path) -> io::Result<Option<BlockReason>> {
        self.check_for_revision(artifact, None)
    }

    /// Check a report against both artifact bytes and an optional expected
    /// `WorkContract` revision.
    pub fn check_for_revision(
        &self,
        artifact: &Path,
        expected_revision: Option<u32>,
    ) -> io::Result<Option<BlockReason>> {
        let bytes =
            read_regular_file_bounded(artifact, crate::MAX_ARTIFACT_BYTES)?;
        let artifact_hash = hash_bytes(&bytes);
        Ok(match self.latest_report(artifact)? {
            None if exemption_code_for_path(artifact).is_some() => None,
            None => Some(BlockReason::MissingReport),
            Some(report) if !report.ok => Some(BlockReason::VerificationFailed),
            Some(report) if report.artifact_hash != artifact_hash => {
                Some(BlockReason::HashMismatch)
            }
            Some(report)
                if contract_revision_mismatched(
                    report.contract_revision,
                    expected_revision,
                ) =>
            {
                Some(BlockReason::ContractRevisionMismatch)
            }
            Some(_) => None,
        })
    }

    /// Phase-1 staging gate: verify report/hash/exemption, persist `deliver_intent`.
    pub fn stage_with<T, F>(
        &self,
        artifact: &Path,
        allow_override: bool,
        now_ms: u64,
        stage: F,
    ) -> io::Result<DeliveryResult<T>>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        self.stage_with_revision(artifact, allow_override, None, now_ms, stage)
    }

    /// Phase-1 staging gate enforcing `expected_contract_revision` when set.
    pub fn stage_with_revision<T, F>(
        &self,
        artifact: &Path,
        allow_override: bool,
        expected_contract_revision: Option<u32>,
        now_ms: u64,
        stage: F,
    ) -> io::Result<DeliveryResult<T>>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        Ok(self
            .stage_with_hash(
                artifact,
                allow_override,
                expected_contract_revision,
                now_ms,
                true,
                stage,
            )?
            .0)
    }

    fn stage_with_hash<T, F>(
        &self,
        artifact: &Path,
        allow_override: bool,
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
        let report = self.latest_report(artifact)?;
        let exemption = if report.is_none() {
            exemption_code_for_path(artifact)
        } else {
            None
        };
        let blocked = match &report {
            None if exemption.is_some() => None,
            None => Some(BlockReason::MissingReport),
            Some(r) if !r.ok => Some(BlockReason::VerificationFailed),
            Some(r) if r.artifact_hash != artifact_hash => {
                Some(BlockReason::HashMismatch)
            }
            Some(r)
                if contract_revision_mismatched(
                    r.contract_revision,
                    expected_contract_revision,
                ) =>
            {
                Some(BlockReason::ContractRevisionMismatch)
            }
            Some(_) => None,
        };
        let issues =
            report.as_ref().map_or_else(Vec::new, |r| r.issues.clone());
        let report_id = report.as_ref().map(|r| r.id.clone());
        let path_display = artifact.display().to_string();
        if let Some(reason) = blocked {
            self.append_blocked_event(
                &delivery_id,
                &path_display,
                &artifact_hash,
                reason.code(),
                issues,
                now_ms,
            )?;
            if !allow_override {
                tracing::info!(
                    target: "flowy.delivery",
                    delivery_id = %delivery_id,
                    artifact_hash = %artifact_hash,
                    outcome = "blocked",
                    code = reason.code(),
                    "delivery blocked"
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
            self.append_override_event(
                &delivery_id,
                report_id.as_deref().unwrap_or(""),
                &path_display,
                &artifact_hash,
                reason.code(),
                now_ms,
            )?;
        } else if let Some(exemption_code) = exemption {
            Self::append_json(
                &self.events_path(),
                &build_exemption_audit_event(
                    delivery_id.clone(),
                    path_display.clone(),
                    artifact_hash.clone(),
                    exemption_code,
                    now_ms,
                ),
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
                    override_used: blocked.is_some(),
                    exemption_code: exemption,
                },
                value: Some(value),
            },
            artifact_hash,
        ))
    }

    /// Deliver `artifact` through `send` after checking report, hash, or V0 exemption.
    pub fn deliver_with<T, F>(
        &self,
        artifact: &Path,
        allow_override: bool,
        now_ms: u64,
        send: F,
    ) -> io::Result<DeliveryResult<T>>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        let (mut result, artifact_hash) = self.stage_with_hash(
            artifact,
            allow_override,
            None,
            now_ms,
            false,
            send,
        )?;
        self.finalize_delivered(artifact, &mut result, &artifact_hash, now_ms)?;
        Ok(result)
    }

    pub(super) fn append_blocked_event(
        &self,
        delivery_id: &str,
        path_display: &str,
        artifact_hash: &str,
        code: &str,
        issues: Vec<Issue>,
        now_ms: u64,
    ) -> io::Result<()> {
        Self::append_json(
            &self.events_path(),
            &AuditEvent::DeliverBlocked {
                delivery_id: delivery_id.to_owned(),
                artifact_path: path_display.to_owned(),
                artifact_hash: artifact_hash.to_owned(),
                code: code.to_owned(),
                issues,
                at_ms: now_ms,
            },
        )
    }

    pub(super) fn append_override_event(
        &self,
        delivery_id: &str,
        report_id: &str,
        path_display: &str,
        artifact_hash: &str,
        code: &str,
        now_ms: u64,
    ) -> io::Result<()> {
        Self::append_json(
            &self.events_path(),
            &AuditEvent::DeliverOverride {
                delivery_id: delivery_id.to_owned(),
                report_id: report_id.to_owned(),
                artifact_path: path_display.to_owned(),
                artifact_hash: artifact_hash.to_owned(),
                code: code.to_owned(),
                at_ms: now_ms,
            },
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared internal delivery intent + abort envelope"
    )]
    pub(super) fn run_intent_and_send<T, F>(
        &self,
        delivery_id: &str,
        path_display: &str,
        artifact_hash: &str,
        now_ms: u64,
        abort_on_stage_error: bool,
        bytes: &[u8],
        stage: F,
    ) -> io::Result<T>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        Self::append_json(
            &self.events_path(),
            &AuditEvent::DeliverIntent {
                delivery_id: delivery_id.to_owned(),
                artifact_path: path_display.to_owned(),
                artifact_hash: artifact_hash.to_owned(),
                at_ms: now_ms,
            },
        )?;
        match stage(bytes) {
            Ok(value) => Ok(value),
            Err(error) => {
                if abort_on_stage_error {
                    let _ = Self::append_json(
                        &self.events_path(),
                        &AuditEvent::DeliverAborted {
                            delivery_id: delivery_id.to_owned(),
                            artifact_path: path_display.to_owned(),
                            artifact_hash: artifact_hash.to_owned(),
                            reason: error.to_string(),
                            at_ms: now_ms,
                        },
                    );
                }
                Err(error)
            }
        }
    }

    pub(super) fn finalize_delivered<T>(
        &self,
        artifact: &Path,
        result: &mut DeliveryResult<T>,
        artifact_hash: &str,
        now_ms: u64,
    ) -> io::Result<()> {
        if result.value.is_some() {
            let path_display = artifact.display().to_string();
            self.confirm_delivered(
                &result.outcome.delivery_id,
                &path_display,
                artifact_hash,
                now_ms,
            )?;
            result.outcome.delivered = true;
            tracing::info!(
                target: "flowy.delivery",
                delivery_id = %result.outcome.delivery_id,
                artifact_hash = %artifact_hash,
                outcome = "delivered",
                override_used = result.outcome.override_used,
                exemption_code = result.outcome.exemption_code.unwrap_or(""),
                "delivery sent"
            );
        }
        Ok(())
    }
}
