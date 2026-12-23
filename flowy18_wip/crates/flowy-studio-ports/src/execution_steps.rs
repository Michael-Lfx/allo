//! Pure, zero-GPUI turn-grouped execution step projection for the right-hand
//! Steps drawer tab and Work Inspector.
//!
//! Boundary invariant: projects `ChatLine` slices into structured `StepTurnGroup`
//! read models only — never imports `gpui`, `flowy_ui`, or `flowy_i18n`.

use flowy_agent::{ChatLine, FileEntry, TurnStatus, VerificationIssue};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepKind {
    Thinking {
        duration_secs: u64,
        live: bool,
        text: String,
    },
    ToolCall {
        name: String,
        target: String,
        call_id: String,
        running: bool,
        result: Option<(bool, String)>,
    },
    ToolResult {
        text: String,
        is_error: bool,
    },
    LegacyTool {
        text: String,
    },
    Status {
        text: String,
    },
    FileChanges {
        files: Vec<FileEntry>,
    },
    Verification {
        report_id: String,
        artifact_path: String,
        ok: bool,
        override_used: bool,
        issues: Vec<VerificationIssue>,
    },
    Artifact {
        artifact_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepItem {
    pub id: String,
    pub kind: StepKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepTurnGroup {
    pub turn_ix: usize,
    pub turn_number: usize,
    pub user_prompt: String,
    pub steps: Vec<StepItem>,
    pub has_error: bool,
    pub running: bool,
    pub file_count: usize,
}

/// Projects chat history lines into turn-grouped structured steps, folding each
/// `ToolCall` with its immediately following `ToolResult` inside the same turn.
#[must_use]
pub fn collect_step_turns(
    lines: &[ChatLine],
    status: &TurnStatus,
) -> Vec<StepTurnGroup> {
    if lines.is_empty() {
        return Vec::new();
    }
    let mut turn_starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(ix, line)| {
            matches!(line, ChatLine::User { .. }).then_some(ix)
        })
        .collect();
    if turn_starts.first().copied() != Some(0) {
        turn_starts.insert(0, 0);
    }
    turn_starts.push(lines.len());

    let last_slice_ix = turn_starts.len().saturating_sub(2);
    let mut groups = Vec::new();
    for (turn_ix, bounds) in turn_starts.windows(2).enumerate() {
        let mut user_prompt = String::new();
        let mut steps: Vec<StepItem> = Vec::new();
        let mut has_error = false;
        let mut file_count = 0usize;
        let mut last_status: Option<String> = None;

        for line in &lines[bounds[0]..bounds[1]] {
            match line {
                ChatLine::User { text, .. } => {
                    if user_prompt.is_empty() {
                        user_prompt = crate::quote::truncate_quote_excerpt(
                            &crate::redact_trace_text(text),
                            72,
                        );
                    }
                }
                ChatLine::Assistant { .. }
                | ChatLine::AutomationResult { .. }
                | ChatLine::ArtifactText { .. }
                | ChatLine::Reminder { .. }
                | ChatLine::TaskReceipt { .. } => {}
                ChatLine::Reasoning {
                    text,
                    duration_secs,
                    live,
                } => {
                    if text.trim().is_empty() && !*live {
                        continue;
                    }
                    last_status = None;
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::Thinking {
                            duration_secs: *duration_secs,
                            live: *live,
                            text: text.clone(),
                        },
                    });
                }
                ChatLine::ToolCall {
                    name,
                    target,
                    call_id,
                    running,
                } => {
                    last_status = None;
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::ToolCall {
                            name: name.clone(),
                            target: target.clone(),
                            call_id: call_id.clone(),
                            running: *running,
                            result: None,
                        },
                    });
                }
                ChatLine::ToolResult { text, is_error, .. } => {
                    last_status = None;
                    if *is_error {
                        has_error = true;
                    }
                    if let Some(StepItem {
                        kind:
                            StepKind::ToolCall {
                                running,
                                result: slot @ None,
                                ..
                            },
                        ..
                    }) = steps.last_mut()
                    {
                        *running = false;
                        *slot = Some((*is_error, text.clone()));
                    } else {
                        let id = format!("t{turn_ix}-s{}", steps.len());
                        steps.push(StepItem {
                            id,
                            kind: StepKind::ToolResult {
                                text: text.clone(),
                                is_error: *is_error,
                            },
                        });
                    }
                }
                ChatLine::Tool { text } => {
                    if text.trim().is_empty() {
                        continue;
                    }
                    last_status = None;
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::LegacyTool { text: text.clone() },
                    });
                }
                ChatLine::Status { text } => {
                    let trimmed = text.trim();
                    if trimmed.is_empty()
                        || last_status.as_deref() == Some(trimmed)
                    {
                        continue;
                    }
                    last_status = Some(trimmed.to_owned());
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::Status { text: text.clone() },
                    });
                }
                ChatLine::FileChange {
                    path,
                    change,
                    added,
                    removed,
                    binary,
                } => {
                    last_status = None;
                    file_count += 1;
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::FileChanges {
                            files: vec![FileEntry {
                                path: path.clone(),
                                change: *change,
                                added: *added,
                                removed: *removed,
                                binary: *binary,
                            }],
                        },
                    });
                }
                ChatLine::FileChanges { files } => {
                    if files.is_empty() {
                        continue;
                    }
                    last_status = None;
                    file_count += files.len();
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::FileChanges {
                            files: files.clone(),
                        },
                    });
                }
                ChatLine::Verification {
                    report_id,
                    artifact_path,
                    ok,
                    issues,
                    override_used,
                    ..
                } => {
                    last_status = None;
                    if !*ok && !*override_used {
                        has_error = true;
                    }
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::Verification {
                            report_id: report_id.clone(),
                            artifact_path: artifact_path.clone(),
                            ok: *ok,
                            override_used: *override_used,
                            issues: issues.clone(),
                        },
                    });
                }
                ChatLine::Artifact { artifact_id } => {
                    last_status = None;
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::Artifact {
                            artifact_id: artifact_id.clone(),
                        },
                    });
                }
            }
        }

        let is_active_tail = turn_ix == last_slice_ix && status.is_busy();
        if steps.is_empty() && !is_active_tail {
            continue;
        }
        let turn_number = groups.len() + 1;
        groups.push(StepTurnGroup {
            turn_ix,
            turn_number,
            user_prompt,
            steps,
            has_error,
            running: is_active_tail,
            file_count,
        });
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_step_turns_folds_tool_pairs_and_marks_running_tail() {
        assert_eq!(collect_step_turns(&[], &TurnStatus::Idle), Vec::new());
        let lines = vec![
            ChatLine::User {
                text: "Run check".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::ToolCall {
                name: "shell".into(),
                target: "cargo test".into(),
                call_id: "c1".into(),
                running: true,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "ok".into(),
                is_error: false,
            },
        ];
        let turns = collect_step_turns(&lines, &TurnStatus::Running);
        assert_eq!(turns.len(), 1);
        assert!(turns[0].running);
        assert!(!turns[0].has_error);
        assert_eq!(turns[0].steps.len(), 1);
        assert!(matches!(
            &turns[0].steps[0].kind,
            StepKind::ToolCall { running: false, result: Some((false, out)), .. }
                if out == "ok"
        ));
    }
}
