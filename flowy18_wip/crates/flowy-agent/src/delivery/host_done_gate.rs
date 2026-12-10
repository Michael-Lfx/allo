//! Host-only `done` verdict gate: enforces mutation-scope coverage, V0
//! exemption allowlist, and WAL-bound 1-byte stale re-verification.

use std::io;
use std::path::{Path, PathBuf};

use flowy_agent_store::{
    ReportStaleReason, RunId, RuntimeStore, VerifyReportRecord,
};

use crate::verify::four_state_engine::{
    EXEMPT_NO_BUSINESS_MUTATIONS, business_mutated_files,
};
use crate::verify::report_binding::paths_match_normalized;

use super::bound_verdict_gate::{
    BoundDeliveryGateVerdict, DELIVERY_REPORT_STALE,
};
use super::exemption_policy::{EXEMPT_NO_VERIFIER_V0, exemption_code_for_path};
use super::{BlockReason, DeliveryStore, next_id};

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

impl DeliveryStore {
    fn block_missing_report(
        &self,
        artifact: Option<&Path>,
        now_ms: u64,
    ) -> io::Result<HostDoneVerdict> {
        let delivery_id = format!("delivery-{now_ms}-{}", next_id());
        let path_display =
            artifact.map_or_else(String::new, |p| p.display().to_string());
        self.append_blocked_event(
            &delivery_id,
            &path_display,
            "",
            BlockReason::MissingReport.code(),
            Vec::new(),
            now_ms,
        )?;
        Ok(HostDoneVerdict::Blocked {
            reason: BlockReason::MissingReport,
            report: None,
        })
    }

    fn audit_bound_done_verdict(
        &self,
        delivery_id: &str,
        path_display: &str,
        verdict: BoundDeliveryGateVerdict,
        now_ms: u64,
    ) -> io::Result<HostDoneVerdict> {
        match verdict {
            BoundDeliveryGateVerdict::Clear { report } => {
                Ok(HostDoneVerdict::DoneVerified { report })
            }
            BoundDeliveryGateVerdict::Stale { report, reason } => {
                self.append_blocked_event(
                    delivery_id,
                    path_display,
                    &report.artifact_sha256.to_hex(),
                    DELIVERY_REPORT_STALE,
                    Vec::new(),
                    now_ms,
                )?;
                Ok(HostDoneVerdict::BlockedStale { report, reason })
            }
            BoundDeliveryGateVerdict::Blocked { reason, report } => {
                let hash = report
                    .as_ref()
                    .map_or_else(String::new, |r| r.artifact_sha256.to_hex());
                self.append_blocked_event(
                    delivery_id,
                    path_display,
                    &hash,
                    reason.code(),
                    Vec::new(),
                    now_ms,
                )?;
                Ok(HostDoneVerdict::Blocked { reason, report })
            }
            BoundDeliveryGateVerdict::Exempt { .. } => {
                self.block_missing_report(Some(Path::new(path_display)), now_ms)
            }
        }
    }

    /// Host-only `done` verdict gate combining mutation-scope exemption,
    /// multi-file coverage, `report_binding` 1-byte stale re-verification, and
    /// audit logging.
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

        // Reject mismatched-artifact spoofing: any named artifact MUST belong
        // to the actual mutated business files.
        if let Some(artifact) = request.artifact
            && !business_files
                .iter()
                .any(|bf| paths_match_normalized(bf, artifact))
        {
            return self.block_missing_report(Some(artifact), request.now_ms);
        }

        let non_exempt: Vec<&PathBuf> = business_files
            .iter()
            .filter(|path| exemption_code_for_path(path).is_none())
            .collect();

        if non_exempt.is_empty() {
            // Every mutated business file is in EXEMPT_NO_VERIFIER_V0.
            // Honor any explicit bound report first so a stale/failed report
            // is never masked by an exemption.
            if let (Some(run_id), Some(artifact)) =
                (request.run_id, request.artifact)
            {
                let verdict = self.check_bound_report(
                    runtime_store,
                    request.report_root,
                    run_id,
                    artifact,
                )?;
                if !matches!(verdict, BoundDeliveryGateVerdict::Exempt { .. }) {
                    let delivery_id =
                        format!("delivery-{}-{}", request.now_ms, next_id());
                    return self.audit_bound_done_verdict(
                        &delivery_id,
                        &artifact.display().to_string(),
                        verdict,
                        request.now_ms,
                    );
                }
            }
            for file in &business_files {
                let code = exemption_code_for_path(file)
                    .unwrap_or(EXEMPT_NO_VERIFIER_V0);
                let delivery_id =
                    format!("delivery-{}-{}", request.now_ms, next_id());
                let _ = self.audit_exempt_file(
                    delivery_id,
                    file,
                    code,
                    request.now_ms,
                )?;
            }
            return Ok(HostDoneVerdict::DoneExempt {
                reason: EXEMPT_NO_VERIFIER_V0,
            });
        }

        // At least one non-exempt business file exists: `artifact` must be
        // present and cover every non-exempt business file (fail-closed if any
        // other non-exempt file lacks verification).
        let (Some(run_id), Some(artifact)) = (request.run_id, request.artifact)
        else {
            return self.block_missing_report(request.artifact, request.now_ms);
        };
        if !non_exempt
            .iter()
            .all(|file| paths_match_normalized(file, artifact))
        {
            return self.block_missing_report(Some(artifact), request.now_ms);
        }

        let verdict = self.check_bound_report(
            runtime_store,
            request.report_root,
            run_id,
            artifact,
        )?;
        let delivery_id = format!("delivery-{}-{}", request.now_ms, next_id());
        self.audit_bound_done_verdict(
            &delivery_id,
            &artifact.display().to_string(),
            verdict,
            request.now_ms,
        )
    }
}
