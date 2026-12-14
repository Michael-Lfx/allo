//! Persona role classification, tool activity grouping, stage tracking,
//! and live agent activity projection from conversation `ChatLine`s.

use std::collections::HashSet;

use flowy_agent::{ChatLine, SubmissionOutcome, WorkAccessMode};

use super::{BranchPhase, WorkBranchSummary, WorkContractProgress};
use crate::{clip_label, display_path_str, redact_trace_text};

/// Extensible persona role inferred from real task/work intent (compound roles
/// matched before broad `Engineer` so teammates stay visually distinct).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentPersonaRole {
    Lead,
    Data,
    Researcher,
    Qa,
    Security,
    Designer,
    Docs,
    Engineer,
    Operator,
    #[default]
    Helper,
}

/// Coarse real-time tool activity group derived from `ChatLine::ToolCall`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolActivityGroup {
    WebSearch,
    WorkspaceRead,
    WorkspaceWrite,
    Shell,
    SkillMcp,
    #[default]
    Generic,
}

/// Live action state driving corner badges and single-line speech utterances.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentActionKind {
    Thinking {
        duration_secs: u64,
    },
    ActingTool(ToolActivityGroup),
    Verifying,
    NeedsApproval,
    Error,
    Completed,
    #[default]
    Idle,
}

/// Honest 4/5-step stage track (`has_verify_stage == false` for pure direct Q&A).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AgentStageTrack {
    pub received: bool,
    pub thought: bool,
    pub acted: bool,
    pub has_verify_stage: bool,
    pub verified_ok: bool,
    pub verified_warn: bool,
    pub delivered: bool,
}

/// Single authoritative read-only telemetry projection for Router & Child Work.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentLiveActivity {
    pub role: AgentPersonaRole,
    pub action: AgentActionKind,
    pub stages: AgentStageTrack,
    /// Latest redacted, single-line real reasoning excerpt or tool target.
    pub live_excerpt: Option<String>,
    pub tool_call_count: usize,
    pub provenance_warning_count: usize,
}

fn has_ascii_token(lower: &str, candidates: &[&str]) -> bool {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .any(|tok| {
            candidates.iter().any(|cand| {
                tok == *cand || (cand.len() >= 4 && tok.starts_with(cand))
            })
        })
}

fn has_any_cjk(text: &str, keywords: &[&str]) -> bool {
    keywords.iter().any(|kw| text.contains(kw))
}

const PERSONA_ROLE_RULES: &[(AgentPersonaRole, &[&str], &[&str])] = &[
    (
        AgentPersonaRole::Security,
        &["安全", "审计", "风控", "漏洞", "合规", "鉴权", "加密"],
        &[
            "security",
            "secops",
            "audit",
            "vuln",
            "cve",
            "compliance",
            "pentest",
            "auth",
        ],
    ),
    (
        AgentPersonaRole::Qa,
        &["测试", "核验", "验收", "质检", "校验", "回归", "单测"],
        &[
            "qa",
            "test",
            "verify",
            "verification",
            "e2e",
            "regression",
            "assert",
            "lint",
            "quality",
        ],
    ),
    (
        AgentPersonaRole::Data,
        &[
            "数据", "报表", "表格", "财务", "财报", "统计", "指标", "分析",
        ],
        &[
            "data",
            "excel",
            "xlsx",
            "csv",
            "sql",
            "analytics",
            "sheet",
            "spreadsheet",
            "finance",
            "metric",
            "chart",
            "kpi",
            "bi",
        ],
    ),
    (
        AgentPersonaRole::Researcher,
        &[
            "调研", "情报", "检索", "搜索", "研究", "竞品", "文献", "资料",
            "排查", "探索",
        ],
        &[
            "research",
            "search",
            "explore",
            "investigate",
            "survey",
            "intel",
            "crawl",
            "fetch",
            "benchmark",
            "scout",
        ],
    ),
    (
        AgentPersonaRole::Designer,
        &[
            "设计",
            "排版",
            "视觉",
            "界面",
            "原型",
            "海报",
            "幻灯片",
            "演示",
        ],
        &[
            "design", "ui", "ux", "layout", "style", "theme", "css", "visual",
            "figma", "pptx", "slide", "slides", "deck",
        ],
    ),
    (
        AgentPersonaRole::Docs,
        &[
            "文档", "档案", "撰写", "写作", "总结", "纪要", "方案", "手册",
            "报告",
        ],
        &[
            "doc",
            "docs",
            "docx",
            "pdf",
            "markdown",
            "readme",
            "write",
            "summary",
            "spec",
            "prd",
            "guide",
            "manual",
            "notes",
            "changelog",
            "report",
        ],
    ),
    (
        AgentPersonaRole::Operator,
        &[
            "运维",
            "部署",
            "发布",
            "上线",
            "流水线",
            "监控",
            "日志",
            "定时",
            "自动化",
            "脚本",
        ],
        &[
            "ops",
            "devops",
            "deploy",
            "release",
            "ci",
            "cd",
            "docker",
            "k8s",
            "infra",
            "monitor",
            "cron",
            "pipeline",
            "automation",
            "script",
        ],
    ),
    (
        AgentPersonaRole::Engineer,
        &[
            "工程", "开发", "代码", "编程", "重构", "修复", "实现", "接口",
            "前端", "后端", "架构", "编译", "构建",
        ],
        &[
            "code", "dev", "engineer", "build", "impl", "fix", "refactor",
            "rust", "ts", "js", "py", "python", "api", "backend", "frontend",
            "bug", "patch", "crate", "cli",
        ],
    ),
];

/// Priority role classifier matching compound roles (Security / QA / Data /
/// Researcher / Designer / Docs / Operator) before broad `Engineer`.
#[must_use]
pub fn classify_persona_role(
    title: &str,
    access_mode: WorkAccessMode,
) -> AgentPersonaRole {
    let lower = title.to_ascii_lowercase();
    for &(role, cjk, ascii) in PERSONA_ROLE_RULES {
        if has_any_cjk(&lower, cjk) || has_ascii_token(&lower, ascii) {
            return role;
        }
    }
    if access_mode == WorkAccessMode::ReadOnly
        && (has_any_cjk(&lower, &["查看", "读取", "只读", "审阅", "巡检"])
            || has_ascii_token(&lower, &["read", "inspect", "browse", "check"]))
    {
        return AgentPersonaRole::Researcher;
    }
    AgentPersonaRole::Helper
}

fn classify_tool_group(name: &str) -> ToolActivityGroup {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.starts_with("mcp__")
        || trimmed.contains(':')
        || lower.contains("skill")
    {
        ToolActivityGroup::SkillMcp
    } else if lower.contains("web")
        || lower.contains("fetch")
        || lower.contains("curl")
        || lower.contains("http")
        || lower.contains("browser")
    {
        ToolActivityGroup::WebSearch
    } else if matches!(
        lower.as_str(),
        "powershell" | "bash" | "shell" | "sh" | "cmd" | "exec" | "run_command"
    ) || lower.contains("shell")
        || lower.contains("terminal")
        || lower.contains("command")
    {
        ToolActivityGroup::Shell
    } else if lower.contains("write")
        || lower.contains("edit")
        || lower.contains("patch")
        || lower.contains("create")
        || lower.contains("delete")
        || lower.contains("save")
        || lower.contains("apply")
        || lower.contains("mkdir")
    {
        ToolActivityGroup::WorkspaceWrite
    } else if lower.contains("read")
        || lower.contains("glob")
        || lower.contains("grep")
        || lower.contains("list")
        || lower.contains("find")
        || lower.contains("stat")
        || lower.contains("view")
        || lower.contains("search")
    {
        ToolActivityGroup::WorkspaceRead
    } else {
        ToolActivityGroup::Generic
    }
}

fn sanitize_single_line_excerpt(raw: &str, max_chars: usize) -> Option<String> {
    let last_line = raw
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    if last_line.is_empty() {
        return None;
    }
    let stripped = flowy_agent::strip_markdown_inline(last_line);
    let redacted = redact_trace_text(stripped.trim());
    let clipped = clip_label(&redacted, max_chars);
    (!clipped.is_empty()).then_some(clipped)
}

/// Pure telemetry projection deriving live persona activity, stage completion,
/// redacted excerpt, and provenance warnings strictly from real session state.
#[must_use]
pub fn project_agent_live_activity(
    role: AgentPersonaRole,
    lines: &[ChatLine],
    is_running: bool,
    has_blocker: bool,
    has_error: bool,
    contract: Option<&WorkContractProgress>,
    branches: &[WorkBranchSummary],
) -> AgentLiveActivity {
    let tool_call_count = lines
        .iter()
        .filter(|line| {
            matches!(line, ChatLine::ToolCall { .. } | ChatLine::Tool { .. })
        })
        .count();

    let branch_warnings: usize = branches
        .iter()
        .map(|branch| match &branch.phase {
            BranchPhase::Delivered {
                provenance_warnings,
                ..
            }
            | BranchPhase::NeedsApproval {
                provenance_warnings,
                ..
            } => flowy_agent::provenance_warning_count(provenance_warnings),
            _ => 0,
        })
        .sum();
    let provenance_warning_count = if branch_warnings > 0 {
        branch_warnings
    } else {
        let mut seen_paths = HashSet::new();
        let mut count = 0_usize;
        for line in lines.iter().rev() {
            if let ChatLine::Verification {
                artifact_path,
                provenance_warnings,
                ..
            } = line
            {
                let norm = display_path_str(artifact_path);
                if seen_paths.insert(norm) {
                    count += flowy_agent::provenance_warning_count(
                        provenance_warnings,
                    );
                }
            }
        }
        count
    };

    let last_user = lines
        .iter()
        .rposition(|line| matches!(line, ChatLine::User { .. }))
        .unwrap_or(0);
    let turn_lines = &lines[last_user..];

    let running_tool = turn_lines.iter().rev().find_map(|line| match line {
        ChatLine::ToolCall {
            name,
            target,
            running: true,
            ..
        } => Some((name.as_str(), target.as_str())),
        _ => None,
    });
    let live_reasoning = turn_lines.iter().rev().find_map(|line| match line {
        ChatLine::Reasoning {
            text,
            duration_secs,
            live: true,
        } => Some((text.as_str(), *duration_secs)),
        _ => None,
    });
    let latest_reasoning =
        turn_lines.iter().rev().find_map(|line| match line {
            ChatLine::Reasoning {
                text,
                duration_secs,
                ..
            } if !text.trim().is_empty() => {
                Some((text.as_str(), *duration_secs))
            }
            _ => None,
        });

    let has_delivered_branch = branches
        .iter()
        .any(|branch| matches!(branch.phase, BranchPhase::Delivered { .. }));
    let has_contract_delivered = contract.is_some_and(|c| {
        c.delivered_count > 0
            || matches!(c.outcome, Some(SubmissionOutcome::Completed))
    });
    let has_assistant_text = lines.iter().any(|line| {
        matches!(
            line,
            ChatLine::Assistant { text, .. } | ChatLine::ArtifactText { text }
                if !text.trim().is_empty()
        )
    });

    let action = if has_error {
        AgentActionKind::Error
    } else if has_blocker {
        AgentActionKind::NeedsApproval
    } else if is_running {
        if let Some((name, _)) = running_tool {
            if name.to_ascii_lowercase().contains("verify") {
                AgentActionKind::Verifying
            } else {
                AgentActionKind::ActingTool(classify_tool_group(name))
            }
        } else if let Some((_, secs)) = live_reasoning {
            AgentActionKind::Thinking {
                duration_secs: secs,
            }
        } else if branches.iter().any(|b| {
            matches!(
                &b.phase,
                BranchPhase::Running { step_label, .. }
                    if step_label.to_ascii_lowercase().contains("verif")
            )
        }) {
            AgentActionKind::Verifying
        } else {
            let secs = latest_reasoning.map_or(0, |(_, s)| s);
            AgentActionKind::Thinking {
                duration_secs: secs,
            }
        }
    } else if has_delivered_branch
        || has_contract_delivered
        || has_assistant_text
    {
        AgentActionKind::Completed
    } else {
        AgentActionKind::Idle
    };

    let has_verify_stage = contract.is_some()
        || lines
            .iter()
            .any(|line| matches!(line, ChatLine::Verification { .. }))
        || branches.iter().any(|branch| {
            matches!(branch.phase, BranchPhase::NeedsApproval { .. })
                || matches!(
                    &branch.phase,
                    BranchPhase::Delivered {
                        hash_short,
                        override_used,
                        provenance_warnings,
                    } if !hash_short.is_empty()
                        || *override_used
                        || flowy_agent::provenance_warning_count(provenance_warnings) > 0
                )
        });
    let verified_warn = has_verify_stage
        && (provenance_warning_count > 0
            || has_blocker
            || branches.iter().any(|branch| {
                matches!(
                    branch.phase,
                    BranchPhase::Delivered {
                        override_used: true,
                        ..
                    }
                )
            }));
    let verified_ok = has_verify_stage
        && !verified_warn
        && !has_error
        && (lines.iter().any(|line| {
            matches!(line, ChatLine::Verification { ok: true, .. })
        }) || branches.iter().any(|branch| {
            matches!(
                &branch.phase,
                BranchPhase::Delivered {
                    override_used: false,
                    hash_short,
                    provenance_warnings,
                } if !hash_short.is_empty() && flowy_agent::provenance_warning_count(provenance_warnings) == 0
            )
        }) || contract.is_some_and(|c| {
            matches!(c.outcome, Some(SubmissionOutcome::Completed))
        }));
    let received = !lines.is_empty()
        || is_running
        || has_blocker
        || has_error
        || contract.is_some()
        || branches
            .iter()
            .any(|branch| !matches!(branch.phase, BranchPhase::Idle));
    let acted = tool_call_count > 0
        || lines.iter().any(|line| {
            matches!(
                line,
                ChatLine::FileChange { .. }
                    | ChatLine::FileChanges { .. }
                    | ChatLine::ToolResult { .. }
                    | ChatLine::Artifact { .. }
            )
        });
    let thought = acted
        || has_assistant_text
        || lines
            .iter()
            .any(|line| matches!(line, ChatLine::Reasoning { .. }));
    let delivered = !is_running
        && !has_error
        && !has_blocker
        && (has_delivered_branch
            || has_contract_delivered
            || has_assistant_text);

    let stages = AgentStageTrack {
        received,
        thought,
        acted,
        has_verify_stage,
        verified_ok,
        verified_warn,
        delivered,
    };

    let live_excerpt = if is_running {
        if let Some((name, target)) = running_tool {
            let raw = if target.trim().is_empty() {
                name.to_owned()
            } else {
                display_path_str(target)
            };
            sanitize_single_line_excerpt(&raw, 64)
        } else if let Some((text, _)) = live_reasoning {
            sanitize_single_line_excerpt(text, 72)
        } else {
            None
        }
    } else {
        turn_lines.iter().rev().find_map(|line| match line {
            ChatLine::Assistant { text, .. } if !text.trim().is_empty() => {
                sanitize_single_line_excerpt(text, 72)
            }
            _ => None,
        })
    };

    AgentLiveActivity {
        role,
        action,
        stages,
        live_excerpt,
        tool_call_count,
        provenance_warning_count,
    }
}
