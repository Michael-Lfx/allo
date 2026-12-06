//! Per-session work branch projection, deliverable filename disambiguation,
//! redundant preview filtering, and skill label inference.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use flowy_agent::{
    AcceptedMessage, ChatLine, ReceiptState, SessionSummary, WorkStatus,
};

use super::{
    BranchPhase, DeliverableFormat, SkillLabel, WorkBranchSummary,
    WorkContractProgress,
};
use crate::{basename, clip_label, display_path_str, redact_trace_text};

pub(super) const fn receipt_progress_pct(state: ReceiptState) -> f32 {
    match state {
        ReceiptState::Queued => 15.0,
        ReceiptState::Retrying => 25.0,
        ReceiptState::Running => 45.0,
        ReceiptState::Quarantined | ReceiptState::Dead => 10.0,
        ReceiptState::Completed => 100.0,
        ReceiptState::Cancelled => 0.0,
    }
}

pub(super) const fn branch_sort_rank(phase: &BranchPhase) -> u8 {
    if phase.is_blocker() {
        0
    } else if phase.is_running() {
        1
    } else if matches!(phase, BranchPhase::Delivered { .. }) {
        2
    } else {
        3
    }
}

fn matches_required_label(
    file_name: &str,
    contract: Option<&WorkContractProgress>,
) -> bool {
    let Some(contract) = contract else {
        return false;
    };
    contract.required_labels.iter().any(|label| {
        let label = label.trim();
        if label.is_empty() {
            return false;
        }
        if let Some(ext) = label.strip_prefix("*.") {
            Path::new(file_name)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        } else {
            basename(label).eq_ignore_ascii_case(file_name)
        }
    })
}

pub(super) fn build_idle_branch(
    summary: &SessionSummary,
    lines: &[ChatLine],
) -> WorkBranchSummary {
    let preview = lines
        .iter()
        .rev()
        .find_map(|line| match line {
            ChatLine::Assistant { text, .. } | ChatLine::User { text, .. } => {
                let stripped = flowy_agent::strip_markdown_inline(text);
                let trimmed = stripped.trim();
                (!trimmed.is_empty()).then(|| {
                    let safe = redact_trace_text(trimmed);
                    clip_label(&safe, 48)
                })
            }
            _ => None,
        })
        .unwrap_or_else(|| redact_trace_text(&summary.title));
    WorkBranchSummary {
        id: format!("{}-idle", summary.id),
        owner_session_id: None,
        skill_label: SkillLabel::Key("chat.router_name"),
        phase: BranchPhase::Idle,
        deliverable_name: clip_label(&redact_trace_text(&summary.title), 24),
        deliverable_path: None,
        format: DeliverableFormat::Other,
        is_workspace_change: false,
        progress_pct: 100.0,
        detail: preview,
        work_progress: None,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "pure snapshot projection helper keeping BoardDataSource testable"
)]
pub fn project_session_branches<F>(
    summary: &SessionSummary,
    lines: &[ChatLine],
    is_busy: bool,
    delivery_failed: bool,
    live_heartbeat: Option<&flowy_agent::BranchHeartbeat>,
    queued_receipts: &[(AcceptedMessage, ReceiptState)],
    overridden_hashes: &std::collections::BTreeSet<String>,
    session_contract: Option<WorkContractProgress>,
    localize: &dyn Fn(&str) -> String,
    work_status_fn: F,
) -> Vec<WorkBranchSummary>
where
    F: Fn(&str) -> Option<WorkStatus>,
{
    let mut branches = Vec::new();
    let mut seen_paths = HashSet::new();

    // 1. Collect explicit verification & delivery artifacts (newest first, dedup by normalized path).
    for (idx, line) in lines.iter().enumerate().rev() {
        if let ChatLine::Verification {
            report_id,
            artifact_path,
            artifact_hash,
            ok,
            issues,
            semantic_hint,
            override_used,
            provenance_warnings,
            ..
        } = line
        {
            let norm_path = display_path_str(artifact_path);
            if !seen_paths.insert(norm_path.clone()) {
                continue;
            }
            let overridden =
                *override_used || overridden_hashes.contains(artifact_hash);
            let name = basename(artifact_path);
            let format = DeliverableFormat::from_path(artifact_path);
            let hash_short: String = artifact_hash.chars().take(8).collect();
            let safe_path = redact_trace_text(&norm_path);
            let safe_hint = semantic_hint.as_deref().map(redact_trace_text);
            let safe_warnings: Vec<String> = provenance_warnings
                .iter()
                .map(|w| redact_trace_text(w))
                .collect();
            let (phase, progress_pct, detail) = if *ok || overridden {
                (
                    BranchPhase::Delivered {
                        override_used: overridden,
                        hash_short,
                        provenance_warnings: safe_warnings,
                    },
                    100.0,
                    safe_hint.unwrap_or_else(|| safe_path.clone()),
                )
            } else {
                let issue_count = issues.len();
                let detail_msg = format!("{safe_path} ({issue_count})");
                (
                    BranchPhase::NeedsApproval {
                        report_id: report_id.clone(),
                        artifact_path: artifact_path.clone(),
                        summary: detail_msg.clone(),
                        issues: issues.clone(),
                        semantic_hint: safe_hint,
                        provenance_warnings: safe_warnings,
                    },
                    85.0,
                    detail_msg,
                )
            };
            branches.push(WorkBranchSummary {
                id: format!("{}-v-{idx}", summary.id),
                owner_session_id: None,
                skill_label: infer_skill_label(format, None),
                phase,
                deliverable_name: name,
                deliverable_path: Some(artifact_path.clone()),
                format,
                is_workspace_change: false,
                progress_pct,
                detail,
                work_progress: None,
            });
        }
    }

    // 2. Include file changes not already covered by Verification rows.
    for (idx, line) in lines.iter().enumerate().rev() {
        match line {
            ChatLine::FileChanges { files } => {
                for (f_ix, file) in files.iter().enumerate() {
                    let norm_path = display_path_str(&file.path);
                    if !seen_paths.insert(norm_path.clone()) {
                        continue;
                    }
                    let file_name = basename(&file.path);
                    let format = DeliverableFormat::from_path(&file.path);
                    let is_workspace_change = matches!(
                        format,
                        DeliverableFormat::CodeWeb | DeliverableFormat::Other
                    ) && !matches_required_label(
                        &file_name,
                        session_contract.as_ref(),
                    );
                    branches.push(WorkBranchSummary {
                        id: format!("{}-fc-{idx}-{f_ix}", summary.id),
                        owner_session_id: None,
                        skill_label: infer_skill_label(format, None),
                        phase: BranchPhase::Delivered {
                            override_used: false,
                            hash_short: String::new(),
                            provenance_warnings: Vec::new(),
                        },
                        deliverable_name: file_name,
                        deliverable_path: Some(file.path.clone()),
                        format,
                        is_workspace_change,
                        progress_pct: 100.0,
                        detail: redact_trace_text(&norm_path),
                        work_progress: None,
                    });
                }
            }
            ChatLine::FileChange { path, .. } => {
                let norm_path = display_path_str(path);
                if seen_paths.insert(norm_path.clone()) {
                    let file_name = basename(path);
                    let format = DeliverableFormat::from_path(path);
                    let is_workspace_change = matches!(
                        format,
                        DeliverableFormat::CodeWeb | DeliverableFormat::Other
                    ) && !matches_required_label(
                        &file_name,
                        session_contract.as_ref(),
                    );
                    branches.push(WorkBranchSummary {
                        id: format!("{}-f-{idx}", summary.id),
                        owner_session_id: None,
                        skill_label: infer_skill_label(format, None),
                        phase: BranchPhase::Delivered {
                            override_used: false,
                            hash_short: String::new(),
                            provenance_warnings: Vec::new(),
                        },
                        deliverable_name: file_name,
                        deliverable_path: Some(path.clone()),
                        format,
                        is_workspace_change,
                        progress_pct: 100.0,
                        detail: redact_trace_text(&norm_path),
                        work_progress: None,
                    });
                }
            }
            _ => {}
        }
    }

    disambiguate_deliverable_names(&mut branches);

    // 2.5 Durable delivery commit failed after turn completion.
    if delivery_failed {
        let safe_title = redact_trace_text(&summary.title);
        branches.insert(
            0,
            WorkBranchSummary {
                id: format!("{}-delivery-failed", summary.id),
                owner_session_id: None,
                skill_label: SkillLabel::Key("chat.status_delivery_failed"),
                phase: BranchPhase::DeliveryFailed,
                deliverable_name: clip_label(&safe_title, 28),
                deliverable_path: None,
                format: DeliverableFormat::Other,
                is_workspace_change: false,
                progress_pct: 90.0,
                detail: clip_label(&safe_title, 96),
                work_progress: None,
            },
        );
    }

    // 3. Running live turn (surface latest tool call / reasoning step).
    // Also absorb any ReceiptState::Running receipt's work_progress onto `-live`
    // so busy queued runs never emit duplicate running branches (P0-4).
    if is_busy {
        let last_user = lines
            .iter()
            .rposition(|line| matches!(line, ChatLine::User { .. }))
            .unwrap_or(0);
        let turn_lines = &lines[last_user..];
        let total_tools = turn_lines
            .iter()
            .filter(|line| matches!(line, ChatLine::ToolCall { .. }))
            .count();
        let done_tools = turn_lines
            .iter()
            .filter(|line| {
                matches!(line, ChatLine::ToolCall { running: false, .. })
            })
            .count();
        let active_tool = turn_lines.iter().rev().find_map(|line| match line {
            ChatLine::ToolCall {
                name,
                target,
                running: true,
                ..
            } => Some((name.as_str(), target.as_str())),
            _ => None,
        });
        let pct = if total_tools == 0 {
            35.0
        } else {
            ((done_tools as f32 / (total_tools as f32 + 0.5)) * 90.0)
                .clamp(20.0, 92.0)
        };
        let safe_title = redact_trace_text(&summary.title);
        let heartbeat_detail = live_heartbeat.and_then(|hb| {
            crate::sanitize::format_heartbeat_line_localized(hb, localize)
                .map(|text| redact_trace_text(&text))
        });
        let (skill_label, step_label, detail) =
            if let Some((name, target)) = active_tool {
                let stage_key = if target.trim().is_empty() {
                    crate::sanitize::public_tool_stage_key(name)
                } else {
                    crate::sanitize::public_tool_stage_key(&format!(
                        "{name}: {target}"
                    ))
                    .or_else(|| crate::sanitize::public_tool_stage_key(name))
                };
                let step = stage_key.map_or_else(
                    || localize("chat.progress_running_task"),
                    &localize,
                );
                let fallback_detail = if matches!(
                    name.to_ascii_lowercase().as_str(),
                    "powershell" | "bash" | "shell" | "curl"
                ) {
                    safe_title.clone()
                } else {
                    crate::sanitize::sanitize_public_progress_segment(
                        &display_path_str(target),
                        &localize,
                    )
                    .unwrap_or_else(|| safe_title.clone())
                };
                (
                    infer_skill_label(DeliverableFormat::Other, Some(name)),
                    step,
                    heartbeat_detail.unwrap_or(fallback_detail),
                )
            } else {
                (
                    SkillLabel::Key("chat.router_name"),
                    String::new(),
                    heartbeat_detail.unwrap_or_else(|| safe_title.clone()),
                )
            };
        let absorbed_work_progress = queued_receipts
            .iter()
            .filter(|(_, state)| *state == ReceiptState::Running)
            .find_map(|(receipt, _)| {
                work_status_fn(&receipt.id)
                    .and_then(|s| WorkContractProgress::from_status(&s))
            });
        branches.insert(
            0,
            WorkBranchSummary {
                id: format!("{}-live", summary.id),
                owner_session_id: None,
                skill_label,
                phase: BranchPhase::Running {
                    step_label: step_label.clone(),
                    percent: pct,
                },
                deliverable_name: if step_label.is_empty() {
                    clip_label(&safe_title, 24)
                } else {
                    step_label
                },
                deliverable_path: None,
                format: DeliverableFormat::Other,
                is_workspace_change: false,
                progress_pct: pct,
                detail,
                work_progress: absorbed_work_progress,
            },
        );
    }

    // 4. Deferred / retrying / dead receipts associated with this session.
    for (receipt, state) in queued_receipts {
        if is_busy && *state == ReceiptState::Running {
            continue;
        }
        let work_progress = work_status_fn(&receipt.id)
            .and_then(|s| WorkContractProgress::from_status(&s));
        let safe_text = redact_trace_text(&receipt.text);
        branches.push(WorkBranchSummary {
            id: format!("{}-q-{}", summary.id, receipt.id),
            owner_session_id: None,
            skill_label: SkillLabel::Key("board.skill_queue"),
            phase: BranchPhase::Queued {
                receipt_id: receipt.id.clone(),
                state: *state,
            },
            deliverable_name: clip_label(&safe_text, 24),
            deliverable_path: None,
            format: DeliverableFormat::Other,
            is_workspace_change: false,
            progress_pct: receipt_progress_pct(*state),
            detail: clip_label(&safe_text, 96),
            work_progress,
        });
    }

    // 5. Fallback single idle branch if the session had pure Q&A without files.
    if branches.is_empty() {
        branches.push(build_idle_branch(summary, lines));
    }

    if let Some(contract) = session_contract {
        let target_idx = branches
            .iter()
            .position(|b| matches!(b.phase, BranchPhase::NeedsApproval { .. }))
            .or_else(|| {
                branches.iter().position(|b| {
                    matches!(b.phase, BranchPhase::Running { .. })
                })
            })
            .or_else(|| {
                branches.iter().position(|b| {
                    !matches!(b.phase, BranchPhase::Queued { .. })
                })
            });
        if let Some(idx) = target_idx
            && branches[idx].work_progress.is_none()
        {
            branches[idx].work_progress = Some(contract);
        }
    }

    branches
}

/// Progressively disambiguates colliding deliverable basenames across all file
/// branches (including monorepo `crates/a/src/lib.rs` vs `crates/b/src/lib.rs`,
/// cross-drive `C:\report.xlsx` vs `D:\report.xlsx`, and blocker+delivered
/// pairs) without ever dropping distinct real deliverables before KPI totals.
pub(super) fn disambiguate_deliverable_names(
    branches: &mut [WorkBranchSummary],
) {
    let mut depth: usize = 1;
    loop {
        let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, branch) in branches.iter().enumerate() {
            if branch.deliverable_path.is_some() {
                groups
                    .entry(branch.deliverable_name.to_ascii_lowercase())
                    .or_default()
                    .push(idx);
            }
        }
        let mut widened_any = false;
        for indices in groups.into_values() {
            if indices.len() <= 1 {
                continue;
            }
            for idx in indices {
                if let Some(path) = branches[idx].deliverable_path.as_deref()
                    && let Some(wider) = path_suffix_label(path, depth + 1)
                    && wider != branches[idx].deliverable_name
                {
                    branches[idx].deliverable_name = wider;
                    widened_any = true;
                }
            }
        }
        depth += 1;
        if !widened_any || depth >= 6 {
            break;
        }
    }
}

pub(super) fn is_redundant_preview(title: &str, preview: &str) -> bool {
    let t = title.trim_end_matches(['…', '.', ' ']);
    let p = preview.trim_end_matches(['…', '.', ' ']);
    if t.is_empty() || p.is_empty() || t == p {
        return true;
    }
    if p.starts_with(t) || t.starts_with(p) {
        return true;
    }
    let prefix_len = t.chars().count().min(p.chars().count()).min(12);
    prefix_len >= 8 && t.chars().take(prefix_len).eq(p.chars().take(prefix_len))
}

fn path_suffix_label(path: &str, segments: usize) -> Option<String> {
    let clean = display_path_str(path);
    let trimmed = clean.trim_end_matches(['/', '\\']);
    let parts: Vec<&str> = trimmed
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() <= 1 {
        return None;
    }
    let take = segments.min(parts.len());
    let formatted: Vec<String> = parts[parts.len() - take..]
        .iter()
        .map(|part| shorten_internal_segment(part))
        .collect();
    Some(formatted.join("/"))
}

fn shorten_internal_segment(part: &str) -> String {
    if let Some(rest) = part.strip_prefix("submission-")
        && rest.len() > 8
    {
        let short: String = rest.chars().take(6).collect();
        return format!("sub-{short}");
    }
    part.to_owned()
}

pub(super) fn infer_skill_label(
    format: DeliverableFormat,
    tool: Option<&str>,
) -> SkillLabel {
    if let Some(name) = tool {
        return match name {
            "create_deck" | "verify_deck" => {
                SkillLabel::Key("library.category.slides")
            }
            "read_file" | "write_file" | "edit_file" => {
                SkillLabel::Key("deliverables.kind_file")
            }
            "glob" | "grep" => SkillLabel::Key("dock.search"),
            "powershell" | "bash" | "shell" => {
                SkillLabel::Key("board.skill_shell")
            }
            "curl" | "web_search" | "fetch_url" => {
                SkillLabel::Key("chat.progress_fetching_web")
            }
            _ => SkillLabel::Key("board.skill_work"),
        };
    }
    match format {
        DeliverableFormat::Sheet => SkillLabel::Key("deliverables.kind_data"),
        DeliverableFormat::Slides => SkillLabel::Key("library.category.slides"),
        DeliverableFormat::Doc
        | DeliverableFormat::Pdf
        | DeliverableFormat::Markdown => {
            SkillLabel::Key("deliverables.kind_document")
        }
        DeliverableFormat::CodeWeb => SkillLabel::Key("deliverables.kind_code"),
        DeliverableFormat::Other => SkillLabel::Key("board.skill_work"),
    }
}
