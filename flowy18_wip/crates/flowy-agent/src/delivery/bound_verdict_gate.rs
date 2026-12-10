//! WAL-bound verification report binding, 1-byte stale re-verification, and
//! bound delivery execution integrated with `verify::report_binding`.

use std::io;
use std::path::{Path, PathBuf};

use flowy_agent_store::{
    ContentDigest, ReportStaleReason, RunId, RuntimeStore, TaskId,
    VerifyReportRecord, WalSeq,
};

use crate::verify::ooxml_spreadsheet_checks::run_xlsx_four_state_checks;
use crate::verify::report_binding::{
    FreshnessVerdict, ReportBindingError, bind_and_persist_report,
    read_host_verified_bytes, sync_stale_report_mirror,
    verify_report_freshness,
};

use super::exemption_policy::{
    build_exemption_audit_event, exemption_code_for_path,
};
use super::{BlockReason, DeliveryStore, hash_bytes, next_id};

/// Audit block code emitted when a WAL-bound verification report is invalidated
/// by a post-verify byte change or subsequent WAL write.
pub const DELIVERY_REPORT_STALE: &str = "DELIVERY_REPORT_STALE";

/// Verdict of checking a `RuntimeStore`-bound [`VerifyReportRecord`] against
/// live disk bytes through the independent host read-only verification handle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoundDeliveryGateVerdict {
    /// Fresh report whose exact `SHA-256` and `WalSeq` match and all checks passed.
    Clear { report: VerifyReportRecord },
    /// No report exists, but the file extension matches the explicit V0 exemption table.
    Exempt { exemption_code: &'static str },
    /// Report was invalidated (even 1 byte modified or a newer WAL write landed).
    Stale {
        report: VerifyReportRecord,
        reason: ReportStaleReason,
    },
    /// Blocked due to missing report or non-passing (`Fail`/`Unknown`/`Skipped`) check.
    Blocked {
        reason: BlockReason,
        report: Option<VerifyReportRecord>,
    },
}

/// Identifiers binding a persisted verification report to one run and WAL entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundReportBinding {
    pub run_id: RunId,
    pub task_id: TaskId,
    pub wal_seq: WalSeq,
    pub now_ms: i64,
}

pub(super) fn binding_error_to_io(error: ReportBindingError) -> io::Error {
    match error {
        ReportBindingError::Io(io_err) => io_err,
        other => io::Error::other(other.to_string()),
    }
}

impl DeliveryStore {
    /// Runs four-state deterministic OOXML spreadsheet verification via the
    /// independent host read-only handle and binds the resulting report to
    /// `WAL.last_committed.after_sha256` inside `RuntimeStore` and `.flowy/reports/`.
    pub fn verify_and_bind_xlsx_report(
        &self,
        runtime_store: &RuntimeStore,
        report_root: &Path,
        artifact: &Path,
        binding: BoundReportBinding,
    ) -> io::Result<(VerifyReportRecord, PathBuf)> {
        let bytes =
            read_host_verified_bytes(artifact, crate::MAX_ARTIFACT_BYTES)
                .map_err(binding_error_to_io)?;
        let digest = ContentDigest::from_bytes(&bytes);
        let run = run_xlsx_four_state_checks(artifact, &bytes);
        let record = run.into_report_record(
            binding.run_id,
            binding.task_id,
            digest,
            binding.wal_seq,
        );
        self.record_bound_report(
            runtime_store,
            report_root,
            artifact,
            &record,
            binding.now_ms,
        )
    }

    /// Binds a four-state [`VerifyReportRecord`] to `WAL.last_committed.after_sha256`
    /// and live disk bytes, persisting to `RuntimeStore` and `.flowy/reports/<task_id>/`.
    pub fn record_bound_report(
        &self,
        runtime_store: &RuntimeStore,
        report_root: &Path,
        artifact: &Path,
        report: &VerifyReportRecord,
        now_ms: i64,
    ) -> io::Result<(VerifyReportRecord, PathBuf)> {
        let _ = self;
        bind_and_persist_report(
            runtime_store,
            report_root,
            artifact,
            report,
            now_ms,
        )
        .map_err(binding_error_to_io)
    }

    /// Re-verifies a WAL-bound [`VerifyReportRecord`] via `verify::report_binding`
    /// using an independent host read-only handle. Any 1-byte modification or
    /// post-verify WAL write marks the report stale and blocks delivery.
    pub fn check_bound_report(
        &self,
        runtime_store: &RuntimeStore,
        report_root: Option<&Path>,
        run_id: &RunId,
        artifact: &Path,
    ) -> io::Result<BoundDeliveryGateVerdict> {
        let _ = self;
        match verify_report_freshness(
            runtime_store,
            report_root,
            run_id,
            artifact,
        ) {
            Ok(FreshnessVerdict::FreshPassed(report)) => {
                Ok(BoundDeliveryGateVerdict::Clear { report })
            }
            Ok(FreshnessVerdict::FreshNotPassed(report)) => {
                Ok(BoundDeliveryGateVerdict::Blocked {
                    reason: BlockReason::VerificationFailed,
                    report: Some(report),
                })
            }
            Ok(FreshnessVerdict::Stale { report, reason }) => {
                Ok(BoundDeliveryGateVerdict::Stale { report, reason })
            }
            Err(ReportBindingError::ReportNotFound { .. }) => {
                if let Some(exemption_code) = exemption_code_for_path(artifact)
                {
                    Ok(BoundDeliveryGateVerdict::Exempt { exemption_code })
                } else {
                    Ok(BoundDeliveryGateVerdict::Blocked {
                        reason: BlockReason::MissingReport,
                        report: None,
                    })
                }
            }
            Err(error) => Err(binding_error_to_io(error)),
        }
    }

    pub(super) fn audit_exempt_file(
        &self,
        delivery_id: String,
        artifact: &Path,
        exemption_code: &'static str,
        now_ms: u64,
    ) -> io::Result<(Vec<u8>, String)> {
        let bytes =
            read_host_verified_bytes(artifact, crate::MAX_ARTIFACT_BYTES)
                .map_err(binding_error_to_io)?;
        let hash_hex = hash_bytes(&bytes);
        Self::append_json(
            &self.events_path(),
            &build_exemption_audit_event(
                delivery_id,
                artifact.display().to_string(),
                hash_hex.clone(),
                exemption_code,
                now_ms,
            ),
        )?;
        Ok((bytes, hash_hex))
    }

    /// Delivers `artifact` through `send` strictly after passing the WAL-bound
    /// 1-byte stale verification gate; blocked or stale reports never invoke `send`.
    pub fn deliver_bound_with<T, F>(
        &self,
        runtime_store: &RuntimeStore,
        report_root: Option<&Path>,
        run_id: &RunId,
        artifact: &Path,
        now_ms: u64,
        send: F,
    ) -> io::Result<(BoundDeliveryGateVerdict, Option<T>)>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        let verdict = self.check_bound_report(
            runtime_store,
            report_root,
            run_id,
            artifact,
        )?;
        let delivery_id = format!("delivery-{}-{}", now_ms, next_id());
        let path_display = artifact.display().to_string();

        match verdict {
            BoundDeliveryGateVerdict::Clear { mut report } => {
                let bytes = read_host_verified_bytes(
                    artifact,
                    crate::MAX_ARTIFACT_BYTES,
                )
                .map_err(binding_error_to_io)?;
                let observed = ContentDigest::from_bytes(&bytes);
                if observed != report.artifact_sha256 {
                    let reason =
                        ReportStaleReason::ArtifactModifiedAfterVerify {
                            expected: report.artifact_sha256,
                            observed,
                        };
                    report.stale_reason = Some(reason.clone());
                    let _ = runtime_store.with_short_write_tx(|tx| {
                        tx.mark_verify_report_stale(run_id, &reason)
                    });
                    sync_stale_report_mirror(report_root, artifact, &report);
                    self.append_blocked_event(
                        &delivery_id,
                        &path_display,
                        &observed.to_hex(),
                        DELIVERY_REPORT_STALE,
                        Vec::new(),
                        now_ms,
                    )?;
                    return Ok((
                        BoundDeliveryGateVerdict::Stale { report, reason },
                        None,
                    ));
                }
                let hash_hex = observed.to_hex();
                let value = self.run_intent_and_send(
                    &delivery_id,
                    &path_display,
                    &hash_hex,
                    now_ms,
                    false,
                    &bytes,
                    send,
                )?;
                self.confirm_delivered(
                    &delivery_id,
                    &path_display,
                    &hash_hex,
                    now_ms,
                )?;
                Ok((BoundDeliveryGateVerdict::Clear { report }, Some(value)))
            }
            BoundDeliveryGateVerdict::Exempt { exemption_code } => {
                let (bytes, hash_hex) = self.audit_exempt_file(
                    delivery_id.clone(),
                    artifact,
                    exemption_code,
                    now_ms,
                )?;
                let value = self.run_intent_and_send(
                    &delivery_id,
                    &path_display,
                    &hash_hex,
                    now_ms,
                    false,
                    &bytes,
                    send,
                )?;
                self.confirm_delivered(
                    &delivery_id,
                    &path_display,
                    &hash_hex,
                    now_ms,
                )?;
                Ok((
                    BoundDeliveryGateVerdict::Exempt { exemption_code },
                    Some(value),
                ))
            }
            BoundDeliveryGateVerdict::Stale { report, reason } => {
                self.append_blocked_event(
                    &delivery_id,
                    &path_display,
                    &report.artifact_sha256.to_hex(),
                    DELIVERY_REPORT_STALE,
                    Vec::new(),
                    now_ms,
                )?;
                Ok((BoundDeliveryGateVerdict::Stale { report, reason }, None))
            }
            BoundDeliveryGateVerdict::Blocked { reason, report } => {
                let hash_hex = report
                    .as_ref()
                    .map_or_else(String::new, |r| r.artifact_sha256.to_hex());
                self.append_blocked_event(
                    &delivery_id,
                    &path_display,
                    &hash_hex,
                    reason.code(),
                    Vec::new(),
                    now_ms,
                )?;
                Ok((BoundDeliveryGateVerdict::Blocked { reason, report }, None))
            }
        }
    }
}
