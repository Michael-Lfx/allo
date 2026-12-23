use std::collections::{HashMap, HashSet};

use flowy_agent::{ChatLine, ChatLineRole};

pub mod progress;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fold {
    /// Source index of the first collapsible row.
    pub key: usize,
    pub expanded: bool,
}

/// Aggregated summary metadata for a collapsed or expandable turn process block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldMeta {
    pub(crate) progress: progress::Progress,
    pub step_count: usize,
    pub live: bool,
    pub active_step: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Projection {
    pub source_rows: Vec<usize>,
    pub folds: HashMap<usize, Fold>,
    pub fold_meta: HashMap<usize, FoldMeta>,
    pub hidden: HashMap<usize, usize>,
    /// Display row indices of opening acknowledgements placed above a fold pill.
    pub ack_rows: HashSet<usize>,
    /// Display row indices belonging to an expanded process block.
    pub process_rows: HashSet<usize>,
    pub streaming: Option<usize>,
}

impl Projection {
    /// Completed-turn projection kept intact for legacy folding invariants.
    #[cfg(test)]
    pub fn build(
        lines: &[ChatLine],
        streaming: Option<usize>,
        latest_completed: bool,
        expanded: Option<&HashSet<usize>>,
    ) -> Self {
        Self::build_with_mode(
            lines,
            &[],
            streaming,
            latest_completed,
            0,
            expanded,
            false,
        )
    }

    #[cfg(test)]
    pub fn build_live(
        lines: &[ChatLine],
        streaming: Option<usize>,
        latest_completed: bool,
        pending_user_rows: usize,
        expanded: Option<&HashSet<usize>>,
    ) -> Self {
        Self::build_with_mode(
            lines,
            &[],
            streaming,
            latest_completed,
            pending_user_rows,
            expanded,
            true,
        )
    }

    /// Role-aware live-collapsed projection driven by host [`ChatLineRole`]
    /// tags, falling back to [`ChatLineRole::Legacy`] row heuristics only
    /// where `roles` is omitted (old fixtures or pre-role persisted history).
    pub fn build_live_with_roles(
        lines: &[ChatLine],
        roles: &[ChatLineRole],
        streaming: Option<usize>,
        latest_completed: bool,
        pending_user_rows: usize,
        expanded: Option<&HashSet<usize>>,
    ) -> Self {
        Self::build_with_mode(
            lines,
            roles,
            streaming,
            latest_completed,
            pending_user_rows,
            expanded,
            true,
        )
    }

    fn build_with_mode(
        lines: &[ChatLine],
        roles: &[ChatLineRole],
        streaming: Option<usize>,
        latest_completed: bool,
        pending_user_rows: usize,
        expanded: Option<&HashSet<usize>>,
        live_collapse: bool,
    ) -> Self {
        let mut result = Self::default();
        let mut starts: Vec<_> = lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| {
                matches!(line, ChatLine::User { .. }).then_some(index)
            })
            .collect();
        starts.push(lines.len());
        let active_turn_end = lines.len().saturating_sub(pending_user_rows);
        for source in 0..starts[0] {
            result.push(source, streaming);
        }
        let role_at = |ix: usize| -> ChatLineRole {
            roles.get(ix).copied().unwrap_or(ChatLineRole::Legacy)
        };
        let is_process_at = |source: usize| -> bool {
            match role_at(source) {
                ChatLineRole::Process => true,
                ChatLineRole::User
                | ChatLineRole::PublicReply
                | ChatLineRole::HostFact => false,
                ChatLineRole::Legacy => {
                    is_process_row(&lines[source], live_collapse)
                }
            }
        };
        for turn in starts.windows(2) {
            let (start, end) = (turn[0], turn[1]);
            let is_active_turn = end == active_turn_end && !latest_completed;
            let last_turn_row = lines[start..end].iter().rfind(|line| {
                !matches!(
                    line,
                    ChatLine::TaskReceipt { .. }
                        | ChatLine::Artifact { .. }
                        | ChatLine::Verification { .. }
                        | ChatLine::AutomationResult { .. }
                        | ChatLine::ArtifactText { .. }
                )
            });
            let turn_settled = !is_active_turn;
            let complete = turn_settled
                && matches!(last_turn_row, Some(ChatLine::Assistant { .. }));
            let should_fold = live_collapse || complete;
            let first_tool = if live_collapse {
                (start + 1..end).find(|&row| is_tool_row(&lines[row]))
            } else {
                None
            };
            let opening_ack = first_tool.and_then(|tool_row| {
                (start + 1..tool_row).find(|&row| {
                    role_at(row) == ChatLineRole::Legacy
                        && matches!(
                            &lines[row],
                            ChatLine::Assistant { text, .. } if !text.trim().is_empty()
                        )
                })
            });
            let last_process =
                (start + 1..end).rfind(|&row| is_process_at(row));
            let explicit_public = (start + 1..end)
                .rfind(|&row| role_at(row) == ChatLineRole::PublicReply);
            let final_reply = if explicit_public.is_some() {
                explicit_public
            } else if !live_collapse || turn_settled {
                last_process.and_then(|lp| {
                    (lp + 1..end).rfind(|&row| {
                        matches!(lines[row], ChatLine::Assistant { .. })
                    })
                })
            } else {
                None
            };
            let marker = if should_fold {
                if opening_ack.is_some() {
                    first_tool
                } else {
                    (start + 1..end).find(|&row| is_process_at(row))
                }
            } else {
                None
            };
            let Some(marker) = marker else {
                for source in start..end {
                    result.push(source, streaming);
                }
                continue;
            };
            let expanded =
                expanded.is_some_and(|state| state.contains(&marker));
            let meta = summarize_turn_process(
                lines,
                roles,
                start + 1..end,
                is_active_turn,
                live_collapse,
                opening_ack,
                final_reply,
            );
            let is_folded = |source: usize| -> bool {
                match role_at(source) {
                    ChatLineRole::Process => true,
                    ChatLineRole::User
                    | ChatLineRole::PublicReply
                    | ChatLineRole::HostFact => false,
                    ChatLineRole::Legacy => {
                        let line = &lines[source];
                        is_process_row(line, live_collapse)
                            || (live_collapse
                                && matches!(line, ChatLine::Assistant { .. })
                                && Some(source) != opening_ack
                                && Some(source) != final_reply)
                    }
                }
            };

            result.push(start, streaming);
            let mut deferred_folded = Vec::new();
            for source in start + 1..marker {
                if is_folded(source) {
                    deferred_folded.push(source);
                } else {
                    let display_row = result.source_rows.len();
                    if Some(source) == opening_ack {
                        result.ack_rows.insert(display_row);
                    }
                    result.push(source, streaming);
                }
            }

            let button_row = result.source_rows.len();
            result.folds.insert(
                button_row,
                Fold {
                    key: marker,
                    expanded,
                },
            );
            result.fold_meta.insert(button_row, meta);
            if matches!(lines[marker], ChatLine::Assistant { .. })
                && is_folded(marker)
            {
                result.process_rows.insert(button_row);
            }
            result.push(marker, streaming);

            for source in deferred_folded {
                if expanded {
                    let display_row = result.source_rows.len();
                    result.process_rows.insert(display_row);
                    result.push(source, streaming);
                } else {
                    result.hidden.insert(source, button_row);
                }
            }

            for source in marker + 1..end {
                if !expanded && is_folded(source) {
                    result.hidden.insert(source, button_row);
                    continue;
                }
                let display_row = result.source_rows.len();
                if is_folded(source) {
                    result.process_rows.insert(display_row);
                }
                result.push(source, streaming);
            }
        }
        result
    }

    fn push(&mut self, source: usize, streaming: Option<usize>) {
        if streaming == Some(source) {
            self.streaming = Some(self.source_rows.len());
        }
        self.source_rows.push(source);
    }
}

const fn is_tool_row(line: &ChatLine) -> bool {
    matches!(
        line,
        ChatLine::ToolCall { .. }
            | ChatLine::Tool { .. }
            | ChatLine::ToolResult {
                is_error: false,
                ..
            }
    )
}

const fn is_process_row(line: &ChatLine, include_live: bool) -> bool {
    match line {
        ChatLine::Reasoning { live, .. } => include_live || !*live,
        ChatLine::ToolCall { running, .. } => include_live || !*running,
        ChatLine::Tool { .. }
        | ChatLine::ToolResult {
            is_error: false, ..
        } => true,
        _ => false,
    }
}

fn summarize_turn_process(
    lines: &[ChatLine],
    roles: &[ChatLineRole],
    range: std::ops::Range<usize>,
    turn_still_running: bool,
    include_live: bool,
    opening_ack: Option<usize>,
    final_reply: Option<usize>,
) -> FoldMeta {
    let mut primary_steps = 0usize;
    let mut fallback_results = 0usize;
    // Keep the fold live for the entire busy turn even after intermediate
    // assistant prose has flushed between tool calls; once the turn settles,
    // stale `live`/`running` flags on interrupted rows must never pin it live.
    let live = turn_still_running;
    let mut active_step: Option<String> = None;

    let progress = progress::Progress::project(&lines[range.clone()], live);
    for source in range {
        let line = &lines[source];
        let role = roles.get(source).copied().unwrap_or(ChatLineRole::Legacy);
        if (role == ChatLineRole::Process
            || (role == ChatLineRole::Legacy && include_live))
            && matches!(line, ChatLine::Assistant { .. })
            && Some(source) != opening_ack
            && Some(source) != final_reply
        {
            primary_steps += 1;
            continue;
        }
        if role != ChatLineRole::Process && !is_process_row(line, include_live)
        {
            continue;
        }
        match line {
            ChatLine::Reasoning { .. } => {
                primary_steps += 1;
            }
            ChatLine::ToolCall { name, running, .. } => {
                primary_steps += 1;
                if turn_still_running && *running {
                    active_step = Some(name.clone());
                }
            }
            ChatLine::Tool { .. } => primary_steps += 1,
            ChatLine::ToolResult {
                is_error: false, ..
            } => {
                fallback_results += 1;
            }
            _ => {}
        }
    }
    let step_count = if primary_steps > 0 {
        primary_steps
    } else {
        fallback_results.max(1)
    };
    FoldMeta {
        progress,
        step_count,
        live,
        active_step,
    }
}

pub fn clip_words(text: &str, max_chars: usize) -> Option<String> {
    let collapsed: String =
        text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    Some(if chars.next().is_some() {
        format!("{head}\u{2026}")
    } else {
        head
    })
}

pub fn last_line_snippet(text: &str, max_chars: usize) -> Option<String> {
    let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty())?;
    clip_words(line, max_chars)
}

#[cfg(test)]
mod tests {
    use super::{ChatLine, HashSet, Projection};

    #[test]
    fn completed_turn_folds_successful_details_but_keeps_errors_and_live_rows()
    {
        let lines = [
            ChatLine::User {
                text: "first".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "ok".into(),
                is_error: false,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "error".into(),
                is_error: true,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "more".into(),
                is_error: false,
            },
            ChatLine::Assistant {
                text: "previous result".into(),
                message_id: None,
            },
            ChatLine::TaskReceipt {
                task_id: "inventory-test".into(),
                goal: "list files".into(),
            },
            ChatLine::User {
                text: "second".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Reasoning {
                text: "live".into(),
                duration_secs: 0,
                live: true,
            },
            ChatLine::Assistant {
                text: "incomplete".into(),
                message_id: None,
            },
        ];
        let folded = Projection::build(&lines, Some(8), false, None);
        assert_eq!(folded.source_rows, [0, 1, 2, 4, 5, 6, 7, 8]);
        assert_eq!(folded.hidden[&3], 1);
        assert_eq!(folded.streaming, Some(7));
        assert!(!folded.folds[&1].expanded);
        let expanded = Projection::build(
            &lines,
            Some(8),
            false,
            Some(&HashSet::from([1])),
        );
        assert!(expanded.folds[&1].expanded);
        assert_eq!(expanded.source_rows, (0..lines.len()).collect::<Vec<_>>());

        let latest = Projection::build(&lines[..6], None, true, None);
        assert_eq!(latest.source_rows, [0, 1, 2, 4, 5]);
        assert_eq!(latest.hidden[&3], 1);
    }

    #[test]
    fn automation_result_after_a_settled_turn_is_never_folded() {
        let lines = [
            ChatLine::User {
                text: "schedule a report".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "saved".into(),
                is_error: false,
            },
            ChatLine::Assistant {
                text: "Scheduled.".into(),
                message_id: None,
            },
            ChatLine::AutomationResult {
                text: "test run succeeded".into(),
                meta: None,
            },
        ];
        let live = Projection::build_live(&lines, None, true, 0, None);
        // The run result stays a visible row and the turn's own reply is not
        // swallowed into the process block because of it.
        assert_eq!(live.source_rows, [0, 1, 2, 3]);
        assert!(live.hidden.is_empty());
        assert!(!live.process_rows.contains(&3));

        let latest = Projection::build(&lines, None, true, None);
        assert!(latest.source_rows.contains(&2));
        assert!(latest.source_rows.contains(&3));
        assert!(!latest.hidden.contains_key(&2));
        assert!(!latest.hidden.contains_key(&3));
    }

    #[test]
    fn artifacts_after_assistant_remain_visible_when_tools_fold() {
        let lines = [
            ChatLine::User {
                text: "make a report".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "generated".into(),
                is_error: false,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "published".into(),
                is_error: false,
            },
            ChatLine::Assistant {
                text: "Here is the report.".into(),
                message_id: None,
            },
            ChatLine::Artifact {
                artifact_id: "artifact-report".into(),
            },
        ];
        let projection = Projection::build(&lines, None, true, None);
        assert_eq!(projection.source_rows, [0, 1, 3, 4]);
        assert_eq!(projection.hidden[&2], 1);
        assert!(!projection.hidden.contains_key(&4));
    }

    #[test]
    fn live_collapse_aggregates_running_reasoning_and_tools_into_one_fold() {
        let lines = [
            ChatLine::User {
                text: "build q3 deck".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Reasoning {
                text: "Planning 3 slides".into(),
                duration_secs: 2,
                live: false,
            },
            ChatLine::ToolCall {
                name: "create_deck".into(),
                target: "q3.pptx".into(),
                call_id: "c1".into(),
                running: false,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "created 3 slides".into(),
                is_error: false,
            },
            ChatLine::ToolCall {
                name: "verify_deck".into(),
                target: "q3.pptx".into(),
                call_id: "c2".into(),
                running: true,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "warning error".into(),
                is_error: true,
            },
        ];
        let live = Projection::build_live(&lines, None, false, 0, None);
        // Only User (0), single fold anchor (1), and error row (5) are shown!
        assert_eq!(live.source_rows, [0, 1, 5]);
        assert!(!live.folds[&1].expanded);
        assert_eq!(live.hidden[&2], 1);
        assert_eq!(live.hidden[&3], 1);
        assert_eq!(live.hidden[&4], 1);
        let meta = &live.fold_meta[&1];
        assert!(meta.live);
        assert_eq!(meta.step_count, 3);
        assert_eq!(meta.active_step.as_deref(), Some("verify_deck"));
    }

    #[test]
    fn live_collapse_stays_live_after_intermediate_assistant_and_hides_cot_glimpse()
     {
        let lines = [
            ChatLine::User {
                text: "build landing page".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Reasoning {
                text: "I'll do a quick glob\n- Section A: unified".into(),
                duration_secs: 4,
                live: true,
            },
            ChatLine::ToolCall {
                name: "glob".into(),
                target: "*.html".into(),
                call_id: "c1".into(),
                running: false,
            },
            ChatLine::Assistant {
                text: "我先了解一下现有项目结构。".into(),
                message_id: None,
            },
        ];
        // Turn is still running (`latest_completed == false`), even though an
        // intermediate Assistant line flushed between tool steps.
        let live = Projection::build_live(&lines, None, false, 0, None);
        let meta = &live.fold_meta[&1];
        assert!(meta.live);
        assert_eq!(meta.active_step, None);
        // Once the turn settles (`latest_completed == true`), fold settles too.
        let settled = Projection::build_live(&lines, None, true, 0, None);
        assert!(!settled.fold_meta[&1].live);
    }

    #[test]
    fn dot_style_keeps_opening_ack_above_fold_and_hides_mid_loop_prose() {
        let lines = [
            ChatLine::User {
                text: "查一下深圳天气".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Reasoning {
                text: "需要先派发后台命令任务".into(),
                duration_secs: 2,
                live: false,
            },
            ChatLine::Assistant {
                text: "我派个后台任务帮你查一下深圳天气。".into(),
                message_id: None,
            },
            ChatLine::ToolCall {
                name: "dispatch_work".into(),
                target: "weather".into(),
                call_id: "c1".into(),
                running: false,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "{\"work_id\":\"w1\"}".into(),
                is_error: false,
            },
            ChatLine::Assistant {
                text: "已派发任务，我看一下执行结果：".into(),
                message_id: None,
            },
            ChatLine::ToolCall {
                name: "query_work_status".into(),
                target: "w1".into(),
                call_id: "c2".into(),
                running: false,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "running".into(),
                is_error: false,
            },
            ChatLine::Assistant {
                text: "先拿到一条过程状态，继续整理中…".into(),
                message_id: None,
            },
            ChatLine::Assistant {
                text: "深圳今天多云转晴，22°C–27°C。".into(),
                message_id: None,
            },
        ];

        // Collapsed view: User(0) -> OpeningAck(2) -> FoldPill(3) -> FinalReply(9).
        let collapsed = Projection::build_live(&lines, Some(9), true, 0, None);
        assert_eq!(collapsed.source_rows, [0, 2, 3, 9]);
        assert_eq!(collapsed.streaming, Some(3));
        assert_eq!(collapsed.folds[&2].key, 3);
        assert!(!collapsed.folds[&2].expanded);
        assert_eq!(collapsed.hidden[&1], 2);
        assert_eq!(collapsed.hidden[&4], 2);
        assert_eq!(collapsed.hidden[&5], 2);
        assert_eq!(collapsed.hidden[&6], 2);
        assert_eq!(collapsed.hidden[&7], 2);
        assert_eq!(collapsed.hidden[&8], 2);
        assert_eq!(collapsed.fold_meta[&2].step_count, 5);

        // Expanding keeps OpeningAck above and groups deferred Reasoning inside the drawer.
        let expanded = Projection::build_live(
            &lines,
            Some(9),
            true,
            0,
            Some(&HashSet::from([3])),
        );
        assert!(expanded.folds[&2].expanded);
        assert_eq!(expanded.source_rows, [0, 2, 3, 1, 4, 5, 6, 7, 8, 9]);
        assert!(expanded.hidden.is_empty());
        // Display indices: 1=ack(src 2), 2=fold_pill(src 3), 3..=8=expanded process rows, 9=final.
        assert_eq!(collapsed.ack_rows, HashSet::from([1]));
        assert!(collapsed.process_rows.is_empty());
        assert_eq!(expanded.ack_rows, HashSet::from([1]));
        assert_eq!(expanded.process_rows, HashSet::from([3, 4, 5, 6, 7, 8]));
    }

    #[test]
    fn multi_turn_ack_and_process_rows_preserve_standalone_final_replies() {
        let lines = [
            ChatLine::User {
                text: "查一下天气".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Assistant {
                text: "我先派后台去查一下。".into(),
                message_id: None,
            },
            ChatLine::ToolCall {
                name: "dispatch_work".into(),
                target: "weather".into(),
                call_id: "c1".into(),
                running: false,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "{\"work_id\":\"w1\"}".into(),
                is_error: false,
            },
            ChatLine::Assistant {
                text: "中间播报：拿到初步天气。".into(),
                message_id: None,
            },
            ChatLine::Assistant {
                text: "深圳晴，26°C。".into(),
                message_id: None,
            },
            ChatLine::User {
                text: "谢谢".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Assistant {
                text: "不客气！".into(),
                message_id: None,
            },
        ];

        let expanded = Projection::build_live(
            &lines,
            None,
            true,
            0,
            Some(&HashSet::from([2])),
        );
        assert_eq!(expanded.source_rows, [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(expanded.ack_rows, HashSet::from([1]));
        assert_eq!(expanded.process_rows, HashSet::from([3, 4]));
        assert!(!expanded.process_rows.contains(&5));
        assert!(!expanded.ack_rows.contains(&5));
        assert!(!expanded.ack_rows.contains(&7));
        assert!(!expanded.process_rows.contains(&7));
    }

    #[test]
    fn settled_worker_dispatch_without_final_reply_keeps_only_ack_and_fold() {
        let lines = [
            ChatLine::User {
                text: "查一下今天新闻".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Assistant {
                text: "好，我立即查今天的新闻要点。".into(),
                message_id: None,
            },
            ChatLine::ToolCall {
                name: "dispatch_work".into(),
                target: "news".into(),
                call_id: "c1".into(),
                running: false,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "{\"work_id\":\"w2\"}".into(),
                is_error: false,
            },
        ];
        let folded = Projection::build_live(&lines, None, true, 0, None);
        assert_eq!(folded.source_rows, [0, 1, 2]);
        assert_eq!(folded.hidden[&3], 2);
        assert_eq!(folded.fold_meta[&2].step_count, 1);
        assert_eq!(folded.ack_rows, HashSet::from([1]));
        assert!(folded.process_rows.is_empty());
    }

    #[test]
    fn pending_followup_does_not_settle_the_active_public_reply() {
        let mut lines = vec![
            ChatLine::User {
                text: "A".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Assistant {
                text: "I will check A.".into(),
                message_id: None,
            },
            ChatLine::ToolCall {
                name: "query_work_status".into(),
                target: "A".into(),
                call_id: "c1".into(),
                running: false,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "first step".into(),
                is_error: false,
            },
            ChatLine::Assistant {
                text: "temporary output".into(),
                message_id: None,
            },
        ];
        let before = Projection::build_live(&lines, Some(4), false, 0, None);
        assert!(!before.source_rows.contains(&4));
        lines.extend([
            ChatLine::User {
                text: "B".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::User {
                text: "C".into(),
                message_id: None,
                submission: None,
            },
        ]);
        // Check both while a delta is streaming and between tool/text events.
        for streaming in [Some(4), None] {
            let queued =
                Projection::build_live(&lines, streaming, false, 2, None);
            assert!(!queued.source_rows.contains(&4));
            assert!(queued.source_rows.ends_with(&[5, 6]));
        }
        let settled = Projection::build_live(&lines, None, true, 2, None);
        assert!(settled.source_rows.contains(&4));
    }

    #[test]
    fn stage5_dot_bubbles_never_flash_or_withdraw_across_progressive_frames() {
        // Progressive frames of one busy turn (`latest_completed = false`)
        // must never expose temporary post-tool prose as a public bubble and
        // then yank it back into the fold when the next tool call starts.
        let frame0 = [
            ChatLine::User {
                text: "帮我查一下深圳天气".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Assistant {
                text: "好的，我来为你查一下深圳天气。".into(),
                message_id: None,
            },
        ];
        let f0 = Projection::build_live(&frame0, Some(1), false, 0, None);
        assert_eq!(f0.source_rows, [0, 1]);

        let frame1 = [
            frame0[0].clone(),
            frame0[1].clone(),
            ChatLine::ToolCall {
                name: "dispatch_work".into(),
                target: "weather".into(),
                call_id: "c1".into(),
                running: true,
            },
        ];
        let f1 = Projection::build_live(&frame1, None, false, 0, None);
        assert_eq!(f1.source_rows, [0, 1, 2]);
        assert_eq!(f1.ack_rows, HashSet::from([1]));

        let frame2 = [
            frame1[0].clone(),
            frame1[1].clone(),
            ChatLine::ToolCall {
                name: "dispatch_work".into(),
                target: "weather".into(),
                call_id: "c1".into(),
                running: false,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "ok".into(),
                is_error: false,
            },
            ChatLine::Assistant {
                text: "临时过程文字：正在整理数据源，马上就好".into(),
                message_id: None,
            },
        ];
        let f2 = Projection::build_live(&frame2, Some(4), false, 0, None);
        // Opening ack stays visible, temporary post-tool prose stays folded
        // into the live fold pill rather than flashing in public chat.
        assert_eq!(
            f2.source_rows,
            [0, 1, 2],
            "busy intermediate assistant prose must not flash publicly before turn settles: {f2:?}"
        );
        assert_eq!(f2.hidden.get(&4), Some(&2));
        assert!(f2.fold_meta[&2].live);

        let frame3 = [
            frame2[0].clone(),
            frame2[1].clone(),
            frame2[2].clone(),
            frame2[3].clone(),
            frame2[4].clone(),
            ChatLine::ToolCall {
                name: "query_work_status".into(),
                target: "weather".into(),
                call_id: "c2".into(),
                running: true,
            },
        ];
        let f3 = Projection::build_live(&frame3, None, false, 0, None);
        // Public rows remain strictly monotonic across Frame 1 -> Frame 2 -> Frame 3.
        assert_eq!(f3.source_rows, [0, 1, 2]);
        assert_eq!(f3.ack_rows, HashSet::from([1]));

        let frame4 = [
            frame3[0].clone(),
            frame3[1].clone(),
            frame3[2].clone(),
            frame3[3].clone(),
            frame3[4].clone(),
            ChatLine::ToolCall {
                name: "query_work_status".into(),
                target: "weather".into(),
                call_id: "c2".into(),
                running: false,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "ok".into(),
                is_error: false,
            },
            ChatLine::Assistant {
                text: "深圳今天多云转晴，22°C–27°C。".into(),
                message_id: None,
            },
        ];
        let f4 = Projection::build_live(&frame4, None, true, 0, None);
        assert_eq!(f4.source_rows, [0, 1, 2, 7]);
        assert_eq!(f4.ack_rows, HashSet::from([1]));
        assert!(!f4.process_rows.contains(&7));
        assert!(!f4.fold_meta[&2].live);
    }

    #[test]
    fn s2_t1_role_aware_projection_folds_unconfirmed_process_and_keeps_legacy_fallback()
     {
        use flowy_agent::ChatLineRole;

        let f0 = [
            ChatLine::User {
                text: "帮我查一下深圳天气".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Assistant {
                text: "深圳今天多云转晴，22 到 27 度，适合出门。".into(),
                message_id: None,
            },
        ];
        let r0 = [ChatLineRole::User, ChatLineRole::Process];
        let collapsed = Projection::build_live_with_roles(
            &f0,
            &r0,
            Some(1),
            false,
            0,
            None,
        );
        assert_eq!(collapsed.source_rows, [0, 1]);
        assert!(collapsed.folds.contains_key(&1));
        assert!(collapsed.process_rows.contains(&1));
        assert!(collapsed.ack_rows.is_empty());

        let expanded = Projection::build_live_with_roles(
            &f0,
            &r0,
            Some(1),
            false,
            0,
            Some(&HashSet::from([1])),
        );
        assert!(expanded.folds[&1].expanded);
        assert!(expanded.process_rows.contains(&1));

        let f_settled = [
            f0[0].clone(),
            f0[1].clone(),
            ChatLine::ToolCall {
                name: "dispatch_work".into(),
                target: "weather".into(),
                call_id: "c1".into(),
                running: false,
            },
            ChatLine::ToolResult {
                call_id: String::new(),
                text: "ok".into(),
                is_error: false,
            },
            ChatLine::Assistant {
                text: "已核实：深圳晴。".into(),
                message_id: None,
            },
        ];
        let r_settled = [
            ChatLineRole::User,
            ChatLineRole::Process,
            ChatLineRole::Process,
            ChatLineRole::Process,
            ChatLineRole::PublicReply,
        ];
        let settled = Projection::build_live_with_roles(
            &f_settled, &r_settled, None, true, 0, None,
        );
        assert_eq!(settled.source_rows, [0, 1, 4]);
        assert!(settled.ack_rows.is_empty());
        assert!(settled.process_rows.contains(&1));
        assert!(!settled.process_rows.contains(&2));
    }
}
