//! WAL-bound verification report binding, 1-byte stale re-verification, and
//! host-only `done` verdict gating integrated with `verify::report_binding`.

use std::io;
use std::path::{Path, PathBuf};

use flowy_agent_store::{
    ContentDigest, ReportStaleReason, RunId, RuntimeStore, TaskId,
    VerifyReportRecord, WalSeq,
};

use crate::verify::four_state_engine::{
    EXEMPT_NO_BUSINESS_MUTATIONS, business_mutated_files,
};
use crate::verify::ooxml_spreadsheet_checks::run_xlsx_four_state_checks;
use crate::verify::report_binding::{
    FreshnessVerdict, ReportBindingError, bind_and_persist_report,
    read_host_verified_bytes, verify_report_freshness,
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

/// Request inputs for [`DeliveryStore::evaluate_host_done_gate`].
#[derive(Clone, Copy, Debug)]
pub struct HostDoneGateRequest<'a> {
    pub report_root: Option<&'a Path>,
    pub run_id: Option<&'a RunId>,
    pub mutated_files: &'a [PathBuf],
    pub managed_plan_root: Option<&'a Path>,
    pub artifact: Option<&'a Path>,
    pub now_ms: u64,
}

/// Host-owned terminal `done` verdict: an agent's self-reported text can never
/// mint `DoneVerified`; only fresh deterministic reports or explicit exemptions pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostDoneVerdict {
    /// Deterministic verification report is fresh and every check passed.
    DoneVerified { report: VerifyReportRecord },
    /// Explicitly exempt (no business files mutated, or V0 non-verifier extension).
    DoneExempt { reason: &'static str },
    /// Blocked because the bound verification report became stale.
    BlockedStale {
        report: VerifyReportRecord,
        reason: ReportStaleReason,
    },
    /// Blocked because verification is missing or did not fully pass.
    Blocked {
        reason: BlockReason,
        report: Option<VerifyReportRecord>,
    },
}

impl HostDoneVerdict {
    /// Returns `true` strictly for explicit allowlisted done states.
    #[must_use]
    pub const fn is_done(&self) -> bool {
        matches!(self, Self::DoneVerified { .. } | Self::DoneExempt { .. })
    }
}

fn binding_error_to_io(error: ReportBindingError) -> io::Error {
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

    /// Host-only `done` verdict gate combining mutation-scope exemption,
    /// `report_binding` 1-byte stale re-verification, and audit logging.
    pub fn evaluate_host_done_gate(
        &self,
        runtime_store: &RuntimeStore,
        request: HostDoneGateRequest<'_>,
    ) -> io::Result<HostDoneVerdict> {
        if runtime_store
            .config()
            .verification()
            .allow_self_report_pass()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "host policy forbids allow_self_report_pass",
            ));
        }

        let business_files = business_mutated_files(
            request.mutated_files,
            request.managed_plan_root,
        );
        if business_files.is_empty() {
            return Ok(HostDoneVerdict::DoneExempt {
                reason: EXEMPT_NO_BUSINESS_MUTATIONS,
            });
        }

        let (Some(run_id), Some(artifact)) = (request.run_id, request.artifact)
        else {
            let delivery_id =
                format!("delivery-{}-{}", request.now_ms, next_id());
            let path_display = request
                .artifact
                .map_or_else(String::new, |p| p.display().to_string());
            self.append_blocked_event(
                &delivery_id,
                &path_display,
                "",
                BlockReason::MissingReport.code(),
                Vec::new(),
                request.now_ms,
            )?;
            return Ok(HostDoneVerdict::Blocked {
                reason: BlockReason::MissingReport,
                report: None,
            });
        };

        let verdict = self.check_bound_report(
            runtime_store,
            request.report_root,
            run_id,
            artifact,
        )?;
        let delivery_id = format!("delivery-{}-{}", request.now_ms, next_id());
        let path_display = artifact.display().to_string();

        match verdict {
            BoundDeliveryGateVerdict::Clear { report } => {
                Ok(HostDoneVerdict::DoneVerified { report })
            }
            BoundDeliveryGateVerdict::Exempt { exemption_code } => {
                let bytes = read_host_verified_bytes(
                    artifact,
                    crate::MAX_ARTIFACT_BYTES,
                )
                .map_err(binding_error_to_io)?;
                Self::append_json(
                    &self.events_path(),
                    &build_exemption_audit_event(
                        delivery_id,
                        path_display,
                        hash_bytes(&bytes),
                        exemption_code,
                        request.now_ms,
                    ),
                )?;
                Ok(HostDoneVerdict::DoneExempt {
                    reason: exemption_code,
                })
            }
            BoundDeliveryGateVerdict::Stale { report, reason } => {
                self.append_blocked_event(
                    &delivery_id,
                    &path_display,
                    &report.artifact_sha256.to_hex(),
                    DELIVERY_REPORT_STALE,
                    Vec::new(),
                    request.now_ms,
                )?;
                Ok(HostDoneVerdict::BlockedStale { report, reason })
            }
            BoundDeliveryGateVerdict::Blocked { reason, report } => {
                let artifact_hash = report
                    .as_ref()
                    .map_or_else(String::new, |r| r.artifact_sha256.to_hex());
                self.append_blocked_event(
                    &delivery_id,
                    &path_display,
                    &artifact_hash,
                    reason.code(),
                    Vec::new(),
                    request.now_ms,
                )?;
                Ok(HostDoneVerdict::Blocked { reason, report })
            }
        }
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
                let bytes = read_host_verified_bytes(
                    artifact,
                    crate::MAX_ARTIFACT_BYTES,
                )
                .map_err(binding_error_to_io)?;
                let hash_hex = hash_bytes(&bytes);
                Self::append_json(
                    &self.events_path(),
                    &build_exemption_audit_event(
                        delivery_id.clone(),
                        path_display.clone(),
                        hash_hex.clone(),
                        exemption_code,
                        now_ms,
                    ),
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
