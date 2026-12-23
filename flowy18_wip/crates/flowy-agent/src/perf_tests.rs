//! Offline, opt-in measurements for the agent boundary.
//!
//! Run with `cargo test -p flowy-agent offline_agent_baseline -- --ignored --nocapture`.
//! These numbers do not include GPUI layout, rendering, or system idle wakeups.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::index::{SessionIndex, SessionRecord};
use crate::{AgentHandle, ChatLine, LlmConfig, TurnStatus};

struct ScratchRoot(PathBuf);

impl ScratchRoot {
    fn new(size: usize, sample: usize) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        Self(std::env::temp_dir().join(format!(
            "flowy-agent-perf-{}-{size}-{sample}-{stamp}-{seq}",
            std::process::id()
        )))
    }
}

impl Drop for ScratchRoot {
    fn drop(&mut self) {
        if flowy_core::fs::exists(&self.0).unwrap_or(false) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn mock_config() -> LlmConfig {
    LlmConfig {
        api_key: None,
        base_url: String::new(),
        model: String::new(),
        provider: String::new(),
        ..LlmConfig::default()
    }
}

fn report(label: &str, samples: &mut [Duration]) {
    samples.sort_unstable();
    let percentile = |percent: usize| {
        let index = (samples.len() * percent).div_ceil(100) - 1;
        samples[index].as_secs_f64() * 1000.0
    };
    println!(
        "{label}: n={} p50={:.3}ms p95={:.3}ms max={:.3}ms",
        samples.len(),
        percentile(50),
        percentile(95),
        samples.last().expect("nonempty samples").as_secs_f64() * 1000.0,
    );
}

fn save_pretty_control(
    path: &std::path::Path,
    value: &impl serde::Serialize,
) -> usize {
    use std::io::Write as _;
    static NEXT: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    let dir = path.parent().expect("control parent");
    std::fs::create_dir_all(dir).expect("create control dir");
    let bytes = serde_json::to_vec_pretty(value).expect("serialize pretty");
    let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp =
        dir.join(format!(".bench-pretty.{}.{seq}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .expect("create pretty control tmp");
    file.write_all(&bytes).expect("write pretty control");
    file.sync_all().expect("sync pretty control");
    drop(file);
    std::fs::rename(&tmp, path).expect("rename pretty control");
    bytes.len()
}

#[test]
#[ignore = "manual offline performance baseline"]
fn offline_agent_baseline() {
    // Three independent boots per scale are intentionally few: this is a
    // diagnostic baseline, not a statistically rigorous benchmark.
    const BOOTS: usize = 3;
    const SNAPSHOTS: usize = 20;
    const TEXT: &str = "A representative offline message with enough text to make cloning visible.";

    println!(
        "offline Agent baseline; OS={}, arch={}, text={} bytes, boots={BOOTS}, snapshots per boot={SNAPSHOTS}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        TEXT.len(),
    );
    println!(
        "Construct time excludes fixture setup; first load includes boot and replay. No GPUI rendering is measured."
    );

    for size in [0, 100, 1_000, 10_000] {
        let mut constructs = Vec::new();
        let mut loads = Vec::new();
        let mut snapshots = Vec::new();
        for sample in 0..BOOTS {
            let root = ScratchRoot::new(size, sample);
            if size != 0 {
                let lines = (0..size)
                    .map(|index| {
                        if index % 2 == 0 {
                            ChatLine::User {
                                text: TEXT.into(),
                                message_id: None,
                                submission: None,
                            }
                        } else {
                            ChatLine::Assistant {
                                text: TEXT.into(),
                                message_id: None,
                            }
                        }
                    })
                    .collect();
                SessionIndex {
                    active: Some("perf-session".into()),
                    sessions: vec![SessionRecord {
                        id: "perf-session".into(),
                        title: "Offline performance fixture".into(),
                        updated_at: 1,
                        lines,
                        status: TurnStatus::Completed,
                        titled: true,
                        workspace: None,
                        origin: flowy_agent_core::SessionOrigin::default(),
                        session_workspace: None,
                        pinned: false,
                        archived: false,
                        ..SessionRecord::default()
                    }],
                    ..SessionIndex::default()
                }
                .save(&root.0)
                .expect("write fixture");
            }

            let start = Instant::now();
            let handle =
                AgentHandle::with_config(root.0.clone(), mock_config());
            constructs.push(start.elapsed());

            let start = Instant::now();
            let lines = handle.lines();
            loads.push(start.elapsed());
            assert_eq!(lines.len(), size, "fixture gained or lost messages");
            for (index, line) in lines.iter().take(size).enumerate() {
                let expected = if index % 2 == 0 {
                    ChatLine::User {
                        text: TEXT.into(),
                        message_id: None,
                        submission: None,
                    }
                } else {
                    ChatLine::Assistant {
                        text: TEXT.into(),
                        message_id: None,
                    }
                };
                assert_eq!(*line, expected, "fixture changed at line {index}");
            }
            drop(lines);

            // One warm-up call before taking repeated snapshot samples.
            std::hint::black_box(handle.lines());
            for _ in 0..SNAPSHOTS {
                let start = Instant::now();
                let lines = handle.lines();
                snapshots.push(start.elapsed());
                std::hint::black_box(lines);
            }
            drop(handle);
        }
        report(&format!("lines={size} construct"), &mut constructs);
        report(&format!("lines={size} first load"), &mut loads);
        report(&format!("lines={size} snapshot"), &mut snapshots);
    }
}

struct MultiSessionFixture {
    core_index: flowy_agent_core::SessionIndex,
    ui_index: SessionIndex,
    sample_root_id: String,
    root_count: usize,
    worker_count: usize,
    expected_router_workers: usize,
}

fn build_realistic_session_payload(
    session_id: &str,
    base_ts_ms: u64,
    session_ordinal: usize,
    heavy_body: bool,
) -> (
    Vec<flowy_agent_core::Message>,
    Vec<flowy_agent_core::InvocationTelemetryRecord>,
    Vec<ChatLine>,
) {
    use flowy_agent_core::{
        AutomationResultMetadata, AutomationRunOutcome, ContentBlock,
        InvocationTelemetryKind, InvocationTelemetryStatus, Message,
        MessageSource, Role,
    };

    const TOOL_NAMES: [&str; 3] = ["read_file", "shell", "write_file"];
    let mut messages = Vec::with_capacity(40);
    let mut telemetry = Vec::with_capacity(19);
    let mut lines = Vec::with_capacity(44);

    // 9 tool-using turns x 4 messages = 36 messages.
    for turn_idx in 0..9_usize {
        let tool_name = TOOL_NAMES[(session_ordinal + turn_idx) % 3];
        let turn_ts = base_ts_ms + (turn_idx as u64) * 15_000;
        let call_id = format!("call-{session_id}-{turn_idx}");
        let target_path =
            format!("workspace/reports/q4-section-{turn_idx:02}.md");
        let user_text = format!(
            "Review section {turn_idx} in {target_path}, verify totals against the prior quarter ledger, and prepare the updated executive bullet points for session {session_id}."
        );
        let plan_text = format!(
            "Inspecting {target_path} with {tool_name} to cross-check figures and capture line-level deltas before summarizing."
        );
        let tool_args = format!(
            "{{\"path\":\"{target_path}\",\"mode\":\"verify\",\"session\":\"{session_id}\",\"section\":{turn_idx},\"include_deltas\":true,\"strict_schema\":true}}"
        );
        // ~560 bytes standard tool output; ~11 KiB realistic read_file / log
        // dump in heavy-body mode (well within engine.rs's 64 KiB cap).
        let mut tool_output = format!(
            "status=ok tool={tool_name} path={target_path} rows_scanned=148 warnings=0\n\
             summary: verified revenue_q4=1428500.00 variance_pct=+6.42 headcount=38 burn_rate=184200.00\n\
             checks: [checksum:sha256:9f84c210e3b7a9184450d12a7c0e31bf, formula_audit:pass, currency_norm:USD]\n\
             excerpts: line 12: EMEA pipeline expanded by 14% QoQ; line 29: APAC renewal rate reached 94.8%; \
             line 44: cloud infrastructure spend decreased by 8.3% after batching snapshots and compacting cache writes; \
             line 61: all quarterly sign-off milestones confirmed for {session_id} turn {turn_idx}."
        );
        let mut reply_text = format!(
            "Section {turn_idx} verified cleanly via {tool_name}. Revenue variance is +6.42% QoQ with zero formula warnings, and the updated executive summary for {target_path} is ready for final consolidation."
        );
        if heavy_body {
            use std::fmt::Write as _;
            for row in 0..80_usize {
                let _ = writeln!(
                    tool_output,
                    "row={row:03} region=region-{} sku=SKU-{:04} gross={}.40 net={}.15 delta=+{}.2% note=\"audited line item for {session_id} turn {turn_idx}\"",
                    row % 6,
                    session_ordinal * 100 + row,
                    12_000 + row * 37,
                    9_800 + row * 29,
                    (row % 9) + 1
                );
            }
            for para in 0..16_usize {
                let _ = writeln!(
                    reply_text,
                    "\n- Finding #{para:02}: Cross-checked `{target_path}` against quarterly ledger slice {para} for `{session_id}`; reconciliation matched checksum `9f84c210e3b7a918` with zero schema drift or unattributed variance."
                );
            }
        }

        messages.push(Message {
            id: format!("msg-{session_id}-u{turn_idx}"),
            role: Role::User,
            content: vec![ContentBlock::text(user_text.clone())],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: Some(format!("turn-{session_id}-{turn_idx}")),
            submission: None,
        });
        lines.push(ChatLine::User {
            text: user_text,
            message_id: Some(format!("msg-{session_id}-u{turn_idx}")),
            submission: None,
        });

        messages.push(Message {
            id: format!("msg-{session_id}-ac{turn_idx}"),
            role: Role::Assistant,
            content: vec![
                ContentBlock::text(plan_text),
                ContentBlock::ToolCall {
                    id: call_id.clone(),
                    name: tool_name.to_owned(),
                    arguments: tool_args,
                },
            ],
            source: MessageSource::Model {
                provider: "openai".into(),
                model: "deepseek-v4".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        lines.push(ChatLine::ToolCall {
            name: tool_name.to_owned(),
            target: target_path,
            call_id: call_id.clone(),
            running: false,
        });

        messages.push(Message {
            id: format!("msg-{session_id}-tr{turn_idx}"),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: call_id.clone(),
                content: vec![ContentBlock::text(tool_output.clone())],
                is_error: Some(false),
                artifact: None,
            }],
            source: MessageSource::Tool {
                tool: tool_name.to_owned(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        lines.push(ChatLine::ToolResult {
            call_id: String::new(),
            text: tool_output,
            is_error: false,
        });

        messages.push(Message {
            id: format!("msg-{session_id}-a{turn_idx}"),
            role: Role::Assistant,
            content: vec![ContentBlock::text(reply_text.clone())],
            source: MessageSource::Model {
                provider: "openai".into(),
                model: "deepseek-v4".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        lines.push(ChatLine::Assistant {
            text: reply_text,
            message_id: Some(format!("msg-{session_id}-a{turn_idx}")),
        });

        telemetry.push(flowy_agent_core::InvocationTelemetryRecord {
            kind: InvocationTelemetryKind::LlmCall,
            status: InvocationTelemetryStatus::Ok,
            turn_index: turn_idx,
            turn_id: Some(format!("turn-{session_id}-{turn_idx}")),
            tool_call_id: None,
            tool_name: None,
            started_at_ms: turn_ts,
            duration_ms: Some(1_150 + ((turn_idx as u64) * 90)),
            ttft_ms: Some(320),
            model_id: Some("deepseek-v4".into()),
            provider: Some("openai".into()),
            request_id: Some(format!("req-{session_id}-{turn_idx}")),
            http_status: Some(200),
            error_code: None,
            stop_reason: Some("stop".into()),
            input_tokens: Some(4_200 + ((turn_idx as u64) * 950)),
            output_tokens: Some(380 + ((turn_idx as u64) * 25)),
            cache_read_tokens: Some(2_400 + ((turn_idx as u64) * 500)),
            cache_write_tokens: Some(320),
            is_sidecar: false,
        });
        telemetry.push(flowy_agent_core::InvocationTelemetryRecord {
            kind: InvocationTelemetryKind::ToolCall,
            status: InvocationTelemetryStatus::Ok,
            turn_index: turn_idx,
            turn_id: Some(format!("turn-{session_id}-{turn_idx}")),
            tool_call_id: Some(call_id),
            tool_name: Some(tool_name.to_owned()),
            started_at_ms: turn_ts + 1_300,
            duration_ms: Some(42),
            ttft_ms: None,
            model_id: None,
            provider: None,
            request_id: None,
            http_status: None,
            error_code: None,
            stop_reason: None,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            is_sidecar: false,
        });
    }

    // 1 final direct Q&A exchange = 2 messages (38 total).
    let final_user = format!(
        "Consolidate all 9 sections for {session_id} into a three-point release readiness brief."
    );
    let final_reply = format!(
        "Release readiness brief for {session_id}: 1) All 9 sections passed numeric verification. 2) No unresolved blockers remain. 3) Scheduled monitors continue tracking daily KPI deltas."
    );
    messages.push(Message {
        id: format!("msg-{session_id}-ufinal"),
        role: Role::User,
        content: vec![ContentBlock::text(final_user.clone())],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: Some(format!("turn-{session_id}-final")),
        submission: None,
    });
    lines.push(ChatLine::User {
        text: final_user,
        message_id: Some(format!("msg-{session_id}-ufinal")),
        submission: None,
    });
    messages.push(Message {
        id: format!("msg-{session_id}-afinal"),
        role: Role::Assistant,
        content: vec![ContentBlock::text(final_reply.clone())],
        source: MessageSource::Model {
            provider: "openai".into(),
            model: "deepseek-v4".into(),
        },
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    });
    lines.push(ChatLine::Assistant {
        text: final_reply,
        message_id: Some(format!("msg-{session_id}-afinal")),
    });
    telemetry.push(flowy_agent_core::InvocationTelemetryRecord {
        kind: InvocationTelemetryKind::LlmCall,
        status: InvocationTelemetryStatus::Ok,
        turn_index: 9,
        turn_id: Some(format!("turn-{session_id}-final")),
        tool_call_id: None,
        tool_name: None,
        started_at_ms: base_ts_ms + 140_000,
        duration_ms: Some(980),
        ttft_ms: Some(290),
        model_id: Some("deepseek-v4".into()),
        provider: Some("openai".into()),
        request_id: Some(format!("req-{session_id}-final")),
        http_status: Some(200),
        error_code: None,
        stop_reason: Some("stop".into()),
        input_tokens: Some(13_800),
        output_tokens: Some(410),
        cache_read_tokens: Some(8_600),
        cache_write_tokens: Some(240),
        is_sidecar: false,
    });

    // 2 AutomationResult entries with structured metadata = 40 total messages.
    for auto_idx in 0..2_usize {
        let outcome = if auto_idx == 0 {
            AutomationRunOutcome::Succeeded
        } else {
            AutomationRunOutcome::Failed
        };
        let body = format!(
            "Scheduled check #{auto_idx} for {session_id}: inspected 42 workspace records, latency p95=18.4ms, delta_alerts={auto_idx}."
        );
        let meta = AutomationResultMetadata {
            automation_id: format!("auto-{session_id}-{auto_idx}"),
            run_id: format!("run-{session_id}-{auto_idx}"),
            title: format!("Daily KPI digest #{auto_idx}"),
            outcome,
            started_at_ms: Some(
                (base_ts_ms + 160_000 + (auto_idx as u64) * 60_000)
                    .cast_signed(),
            ),
            duration_secs: Some(14 + auto_idx as u64),
            prompt: "Summarize overnight KPI deltas and flag regressions."
                .into(),
            full_body: Some(body.clone()),
        };
        let rendered =
            format!("[Scheduled automation result]\n{}\n\n{body}", meta.title);
        messages.push(Message {
            id: format!("msg-{session_id}-auto{auto_idx}"),
            role: Role::User,
            content: vec![ContentBlock::text(rendered)],
            source: MessageSource::AutomationResult(Box::new(meta.clone())),
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        lines.push(ChatLine::AutomationResult {
            text: body,
            meta: Some(Box::new(meta)),
        });
    }

    (messages, telemetry, lines)
}

fn build_multi_session_fixture(
    scale: usize,
    heavy_body: bool,
) -> MultiSessionFixture {
    use flowy_agent_core::{
        SessionOrigin, SessionRole, TurnState, WorkAccessMode,
    };

    let worker_count = scale / 5;
    let root_count = scale - worker_count;
    let router_count = (worker_count / 2).max(1);
    let base_epoch_ms: u64 = 1_765_000_000_000;
    let router_ids: Vec<String> = (0..router_count)
        .map(|idx| format!("bench-router-{idx:03}"))
        .collect();

    let mut core_sessions = Vec::with_capacity(scale);
    let mut ui_sessions = Vec::with_capacity(scale);

    for idx in 0..scale {
        let is_worker = idx >= root_count;
        let is_router = idx < router_count;
        let worker_idx = idx.saturating_sub(root_count);
        let id = if is_router {
            router_ids[idx].clone()
        } else if is_worker {
            format!("bench-worker-{worker_idx:03}")
        } else {
            format!("bench-direct-{idx:03}")
        };
        let archived = (idx + 1).is_multiple_of(5);
        let pinned = idx == 0;
        let role = if is_worker {
            SessionRole::Worker
        } else if is_router {
            SessionRole::Router
        } else {
            SessionRole::Standard
        };
        let root_session_id = is_worker
            .then(|| router_ids[worker_idx % router_ids.len()].clone());
        let access_mode = if is_worker && worker_idx.is_multiple_of(2) {
            WorkAccessMode::ReadOnly
        } else {
            WorkAccessMode::ReadWrite
        };
        let updated_at = if is_worker {
            base_epoch_ms + ((worker_idx + 1) as u64) * 45_000
        } else {
            base_epoch_ms + ((scale - idx) as u64) * 60_000
        };
        let title = if is_worker {
            format!("Worker Audit Task #{worker_idx:03}")
        } else if is_router {
            format!("Router Workspace Plan #{idx:03}")
        } else {
            format!("Direct Analysis Session #{idx:03}")
        };
        let (messages, telemetry, lines) =
            build_realistic_session_payload(&id, updated_at, idx, heavy_body);

        core_sessions.push(flowy_agent_core::SessionRecord {
            id: id.clone(),
            title: title.clone(),
            titled: true,
            updated_at,
            status: TurnState::Completed,
            messages,
            origin: SessionOrigin::Home,
            pinned,
            archived,
            role,
            root_session_id: root_session_id.clone(),
            access_mode,
            telemetry,
            ..flowy_agent_core::SessionRecord::default()
        });
        ui_sessions.push(SessionRecord {
            id,
            title,
            updated_at,
            lines,
            status: TurnStatus::Completed,
            titled: true,
            workspace: None,
            origin: SessionOrigin::Home,
            session_workspace: None,
            pinned,
            archived,
            role,
            root_session_id,
            access_mode,
            ..SessionRecord::default()
        });
    }

    let sample_root_id = router_ids[0].clone();
    let expected_router_workers = (0..worker_count)
        .filter(|worker_idx| {
            router_ids[*worker_idx % router_ids.len()] == sample_root_id
        })
        .count();

    MultiSessionFixture {
        core_index: flowy_agent_core::SessionIndex {
            active: Some(sample_root_id.clone()),
            sessions: core_sessions,
            ..flowy_agent_core::SessionIndex::default()
        },
        ui_index: SessionIndex {
            active: Some(sample_root_id.clone()),
            sessions: ui_sessions,
            ..SessionIndex::default()
        },
        sample_root_id,
        root_count,
        worker_count,
        expected_router_workers,
    }
}

#[test]
#[ignore = "manual offline 100-session persistence & boot baseline"]
fn offline_100_session_persistence_and_boot_baseline() {
    const SAVES: usize = 20;
    const LOADS: usize = 5;
    const BOOTS: usize = 3;
    const SNAPSHOTS: usize = 20;

    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!(
        "offline 100-session persistence & boot baseline; profile={profile}, OS={}, arch={}, saves={SAVES}, loads={LOADS}, boots={BOOTS}, snapshots={SNAPSHOTS} (skills pre-seeded in fixture setup)",
        std::env::consts::OS,
        std::env::consts::ARCH,
    );

    for scale in [10_usize, 50, 100, 200] {
        let fixture = build_multi_session_fixture(scale, false);
        assert_eq!(fixture.core_index.sessions.len(), scale);
        assert_eq!(fixture.ui_index.sessions.len(), scale);
        assert!(
            fixture
                .core_index
                .sessions
                .iter()
                .all(|rec| rec.messages.len() == 40)
        );

        let root = ScratchRoot::new(scale, 100);
        // Pre-seed official skills once so warm/cold boot timings reflect real
        // returning-user startup rather than first-install skill extraction.
        flowy_skills::seed_official(&root.0).expect("seed official skills");

        // 1. CPU-only serialization: pretty vs compact.
        let mut pretty_ser = Vec::with_capacity(SAVES);
        let mut pretty_bytes = 0_usize;
        for _ in 0..SAVES {
            let start = Instant::now();
            let encoded = serde_json::to_vec_pretty(&fixture.core_index)
                .expect("serialize history pretty");
            pretty_ser.push(start.elapsed());
            pretty_bytes = encoded.len();
            std::hint::black_box(encoded);
        }

        let mut compact_ser = Vec::with_capacity(SAVES);
        let mut compact_bytes = 0_usize;
        for _ in 0..SAVES {
            let start = Instant::now();
            let encoded = serde_json::to_vec(&fixture.core_index)
                .expect("serialize history compact");
            compact_ser.push(start.elapsed());
            compact_bytes = encoded.len();
            std::hint::black_box(encoded);
        }

        // 2. Full history.json save (interleaved compact production path vs pretty control).
        let pretty_history_control =
            root.0.join("sessions/.bench-pretty-history.json");
        let mut history_saves = Vec::with_capacity(SAVES);
        let mut history_pretty_saves = Vec::with_capacity(SAVES);
        for _ in 0..SAVES {
            let start = Instant::now();
            fixture.core_index.save(&root.0).expect("save history.json");
            history_saves.push(start.elapsed());

            let start = Instant::now();
            let written = save_pretty_control(
                &pretty_history_control,
                &fixture.core_index,
            );
            history_pretty_saves.push(start.elapsed());
            assert_eq!(written, pretty_bytes);
        }
        let _ = std::fs::remove_file(&pretty_history_control);
        let history_path = flowy_agent_core::SessionIndex::path(&root.0);
        let history_disk_bytes = std::fs::metadata(&history_path)
            .expect("history.json metadata")
            .len();
        assert_eq!(history_disk_bytes as usize, compact_bytes);

        // 3. history.json load.
        let mut history_loads = Vec::with_capacity(LOADS);
        for _ in 0..LOADS {
            let start = Instant::now();
            let loaded = flowy_agent_core::SessionIndex::load(&root.0)
                .expect("load history.json");
            history_loads.push(start.elapsed());
            assert_eq!(loaded.sessions.len(), scale);
            assert_eq!(loaded.sessions[0].messages.len(), 40);
            std::hint::black_box(loaded);
        }

        // 4. Full index.json save (interleaved compact production path vs pretty control) & load.
        let index_pretty_bytes = serde_json::to_vec_pretty(&fixture.ui_index)
            .expect("serialize index pretty")
            .len();
        let index_compact_bytes = serde_json::to_vec(&fixture.ui_index)
            .expect("serialize index compact")
            .len();
        let pretty_index_control =
            root.0.join("sessions/.bench-pretty-index.json");
        let mut index_saves = Vec::with_capacity(SAVES);
        let mut index_pretty_saves = Vec::with_capacity(SAVES);
        for _ in 0..SAVES {
            let start = Instant::now();
            fixture.ui_index.save(&root.0).expect("save index.json");
            index_saves.push(start.elapsed());

            let start = Instant::now();
            let written =
                save_pretty_control(&pretty_index_control, &fixture.ui_index);
            index_pretty_saves.push(start.elapsed());
            assert_eq!(written, index_pretty_bytes);
        }
        let _ = std::fs::remove_file(&pretty_index_control);
        let index_disk_bytes = std::fs::metadata(SessionIndex::path(&root.0))
            .expect("index.json metadata")
            .len();
        assert_eq!(index_disk_bytes as usize, index_compact_bytes);

        let mut index_loads = Vec::with_capacity(LOADS);
        for _ in 0..LOADS {
            let start = Instant::now();
            let loaded = SessionIndex::load(&root.0).expect("load index.json");
            index_loads.push(start.elapsed());
            assert_eq!(loaded.sessions.len(), scale);
            std::hint::black_box(loaded);
        }

        // 5. Warm boot (history.json + index.json present).
        let mut warm_boots = Vec::with_capacity(BOOTS);
        for _ in 0..BOOTS {
            fixture.ui_index.save(&root.0).expect("reset index.json");
            let start = Instant::now();
            let handle =
                AgentHandle::with_config(root.0.clone(), mock_config());
            let listed = handle.list_sessions();
            warm_boots.push(start.elapsed());
            assert!(!handle.is_initializing());
            assert_eq!(listed.len(), fixture.root_count);
            assert_eq!(
                handle.session_lines(&fixture.sample_root_id).len(),
                fixture.ui_index.sessions[0].lines.len()
            );
            drop(handle);
        }

        // 6. Cold rebuild boot (delete index.json, keep history.json).
        let mut cold_boots = Vec::with_capacity(BOOTS);
        for _ in 0..BOOTS {
            let index_path = SessionIndex::path(&root.0);
            if flowy_core::fs::exists(&index_path).unwrap_or(false) {
                std::fs::remove_file(&index_path)
                    .expect("remove index.json for cold rebuild");
            }
            assert!(!flowy_core::fs::exists(&index_path).unwrap_or(false));
            let start = Instant::now();
            let handle =
                AgentHandle::with_config(root.0.clone(), mock_config());
            let listed = handle.list_sessions();
            cold_boots.push(start.elapsed());
            assert!(!handle.is_initializing());
            assert_eq!(listed.len(), fixture.root_count);
            assert!(flowy_core::fs::exists(&index_path).unwrap_or(false));
            let rebuilt =
                SessionIndex::load(&root.0).expect("load rebuilt index");
            assert_eq!(rebuilt.sessions.len(), scale);
            assert!(
                rebuilt.sessions.iter().all(|s| !s.lines.is_empty()),
                "cold rebuild must recover lines for every session"
            );
            let sample_lines = handle.session_lines(&fixture.sample_root_id);
            assert!(
                sample_lines.iter().any(|line| matches!(
                    line,
                    ChatLine::AutomationResult { meta: Some(_), .. }
                )),
                "cold rebuild must preserve structured AutomationResult metadata"
            );
            drop(handle);
        }

        // 7. Board snapshot inputs (full & single-session) on warm booted handle.
        fixture.ui_index.save(&root.0).expect("restore index.json");
        let handle = AgentHandle::with_config(root.0.clone(), mock_config());
        assert!(!handle.is_initializing());

        std::hint::black_box(handle.board_snapshot_inputs(&[]));
        let mut full_snapshots = Vec::with_capacity(SNAPSHOTS);
        for _ in 0..SNAPSHOTS {
            let start = Instant::now();
            let inputs = handle.board_snapshot_inputs(&[]);
            full_snapshots.push(start.elapsed());
            assert_eq!(inputs.sessions.len(), fixture.root_count);
            let child_total: usize =
                inputs.sessions.iter().map(|s| s.child_works.len()).sum();
            assert_eq!(child_total, fixture.worker_count);
            std::hint::black_box(inputs);
        }

        std::hint::black_box(
            handle.session_board_snapshot_inputs(&fixture.sample_root_id, &[]),
        );
        let mut single_snapshots = Vec::with_capacity(SNAPSHOTS);
        for _ in 0..SNAPSHOTS {
            let start = Instant::now();
            let single = handle
                .session_board_snapshot_inputs(&fixture.sample_root_id, &[]);
            single_snapshots.push(start.elapsed());
            assert_eq!(single.sessions.len(), 1);
            assert_eq!(single.sessions[0].summary.id, fixture.sample_root_id);
            assert_eq!(
                single.sessions[0].child_works.len(),
                fixture.expected_router_workers
            );
            std::hint::black_box(single);
        }
        let second_root_id = &fixture.ui_index.sessions[1].id;
        let mut select_persists = Vec::with_capacity(10);
        for step in 0..10_usize {
            let target_id = if step % 2 == 0 {
                second_root_id.as_str()
            } else {
                fixture.sample_root_id.as_str()
            };
            let start = Instant::now();
            handle
                .select_session(target_id)
                .expect("select session (persist_index only)");
            select_persists.push(start.elapsed());
            assert_eq!(handle.active_session_id().as_deref(), Some(target_id));
        }

        let mut pin_persists = Vec::with_capacity(10);
        for step in 0..10_usize {
            // `sample_root_id` (idx == 0) starts pinned == true; toggle
            // false -> true -> ... -> true so every step mutates state.
            let target_pinned = step % 2 == 1;
            let start = Instant::now();
            handle
                .set_session_pinned(&fixture.sample_root_id, target_pinned)
                .expect("persist pinned metadata");
            pin_persists.push(start.elapsed());
            assert_eq!(
                handle
                    .list_sessions()
                    .iter()
                    .find(|s| s.id == fixture.sample_root_id)
                    .expect("sample root listed")
                    .pinned,
                target_pinned
            );
        }
        drop(handle);

        let pretty_kb = (pretty_bytes as f64) / 1024.0;
        let pretty_mb = pretty_kb / 1024.0;
        let compact_kb = (compact_bytes as f64) / 1024.0;
        let compact_mb = compact_kb / 1024.0;
        let savings_pct =
            (1.0 - (compact_bytes as f64) / (pretty_bytes as f64)) * 100.0;
        let index_pretty_kb = (index_pretty_bytes as f64) / 1024.0;
        let index_pretty_mb = index_pretty_kb / 1024.0;
        let index_kb = (index_disk_bytes as f64) / 1024.0;
        let index_mb = index_kb / 1024.0;
        let index_savings_pct = (1.0
            - (index_compact_bytes as f64) / (index_pretty_bytes as f64))
            * 100.0;

        println!(
            "\n=== scale={scale} (roots={}, workers={}) profile={profile} ===",
            fixture.root_count, fixture.worker_count
        );
        println!(
            "scale={scale} history.json size: pretty={pretty_bytes} B ({pretty_kb:.1} KB / {pretty_mb:.2} MB), compact={compact_bytes} B ({compact_kb:.1} KB / {compact_mb:.2} MB, -{savings_pct:.1}%)"
        );
        println!(
            "scale={scale} index.json size: pretty={index_pretty_bytes} B ({index_pretty_kb:.1} KB / {index_pretty_mb:.2} MB), compact={index_disk_bytes} B ({index_kb:.1} KB / {index_mb:.2} MB, -{index_savings_pct:.1}%)"
        );
        for (metric, samples) in [
            ("history to_vec_pretty (cpu)", &mut pretty_ser[..]),
            ("history to_vec compact (cpu)", &mut compact_ser[..]),
            (
                "history.json save pretty (control disk)",
                &mut history_pretty_saves[..],
            ),
            (
                "history.json save compact (full disk)",
                &mut history_saves[..],
            ),
            ("history.json load", &mut history_loads[..]),
            (
                "index.json save pretty (control disk)",
                &mut index_pretty_saves[..],
            ),
            ("index.json save compact (full disk)", &mut index_saves[..]),
            ("index.json load", &mut index_loads[..]),
            (
                "live select_session (persist_index only)",
                &mut select_persists[..],
            ),
            (
                "live set_session_pinned (history+index+clone)",
                &mut pin_persists[..],
            ),
            ("warm boot (with index.json)", &mut warm_boots[..]),
            ("cold rebuild boot (no index.json)", &mut cold_boots[..]),
            ("board_snapshot_inputs (all)", &mut full_snapshots[..]),
            (
                "session_board_snapshot_inputs (1 router)",
                &mut single_snapshots[..],
            ),
        ] {
            report(&format!("scale={scale} {metric}"), samples);
        }
    }
}

#[test]
#[ignore = "manual offline 100-session heavy-body persistence baseline"]
fn offline_100_session_heavy_body_persistence_baseline() {
    const SCALE: usize = 100;
    const SAVES: usize = 15;
    const BURSTS: usize = 5;
    const BURST_WRITES: usize = 5;
    const LOADS: usize = 5;
    const BOOTS: usize = 3;
    const PIN_TOGGLES: usize = 10;

    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let fixture = build_multi_session_fixture(SCALE, true);
    let root = ScratchRoot::new(SCALE, 999);
    flowy_skills::seed_official(&root.0).expect("seed official skills");

    let history_pretty_bytes = serde_json::to_vec_pretty(&fixture.core_index)
        .expect("serialize heavy history pretty")
        .len();
    let history_compact_bytes = serde_json::to_vec(&fixture.core_index)
        .expect("serialize heavy history compact")
        .len();
    assert!(
        history_compact_bytes >= 11 * 1024 * 1024,
        "heavy-body fixture must exercise >=11 MiB compact history.json, got {history_compact_bytes} B"
    );

    let index_pretty_bytes = serde_json::to_vec_pretty(&fixture.ui_index)
        .expect("serialize heavy index pretty")
        .len();
    let index_compact_bytes = serde_json::to_vec(&fixture.ui_index)
        .expect("serialize heavy index compact")
        .len();

    let pretty_history_control =
        root.0.join("sessions/.bench-pretty-heavy-history.json");
    let mut history_saves = Vec::with_capacity(SAVES);
    let mut history_pretty_saves = Vec::with_capacity(SAVES);
    for _ in 0..SAVES {
        let start = Instant::now();
        fixture
            .core_index
            .save(&root.0)
            .expect("save heavy history.json");
        history_saves.push(start.elapsed());

        let start = Instant::now();
        let written =
            save_pretty_control(&pretty_history_control, &fixture.core_index);
        history_pretty_saves.push(start.elapsed());
        assert_eq!(written, history_pretty_bytes);
    }
    let _ = std::fs::remove_file(&pretty_history_control);
    let history_disk_bytes =
        std::fs::metadata(flowy_agent_core::SessionIndex::path(&root.0))
            .expect("heavy history.json metadata")
            .len();
    assert_eq!(history_disk_bytes as usize, history_compact_bytes);

    let mut history_bursts = Vec::with_capacity(BURSTS);
    for _ in 0..BURSTS {
        let start = Instant::now();
        for _ in 0..BURST_WRITES {
            fixture
                .core_index
                .save(&root.0)
                .expect("save heavy history burst");
        }
        history_bursts.push(start.elapsed());
    }

    let mut history_loads = Vec::with_capacity(LOADS);
    for _ in 0..LOADS {
        let start = Instant::now();
        let loaded = flowy_agent_core::SessionIndex::load(&root.0)
            .expect("load heavy history.json");
        history_loads.push(start.elapsed());
        assert_eq!(loaded.sessions.len(), SCALE);
        std::hint::black_box(loaded);
    }

    let pretty_index_control =
        root.0.join("sessions/.bench-pretty-heavy-index.json");
    let mut index_saves = Vec::with_capacity(SAVES);
    let mut index_pretty_saves = Vec::with_capacity(SAVES);
    for _ in 0..SAVES {
        let start = Instant::now();
        fixture
            .ui_index
            .save(&root.0)
            .expect("save heavy index.json");
        index_saves.push(start.elapsed());

        let start = Instant::now();
        let written =
            save_pretty_control(&pretty_index_control, &fixture.ui_index);
        index_pretty_saves.push(start.elapsed());
        assert_eq!(written, index_pretty_bytes);
    }
    let _ = std::fs::remove_file(&pretty_index_control);
    let index_disk_bytes = std::fs::metadata(SessionIndex::path(&root.0))
        .expect("heavy index.json metadata")
        .len();
    assert_eq!(index_disk_bytes as usize, index_compact_bytes);

    let mut index_loads = Vec::with_capacity(LOADS);
    for _ in 0..LOADS {
        let start = Instant::now();
        let loaded =
            SessionIndex::load(&root.0).expect("load heavy index.json");
        index_loads.push(start.elapsed());
        assert_eq!(loaded.sessions.len(), SCALE);
        std::hint::black_box(loaded);
    }

    let mut warm_boots = Vec::with_capacity(BOOTS);
    for _ in 0..BOOTS {
        fixture
            .ui_index
            .save(&root.0)
            .expect("reset heavy index.json");
        let start = Instant::now();
        let handle = AgentHandle::with_config(root.0.clone(), mock_config());
        let listed = handle.list_sessions();
        warm_boots.push(start.elapsed());
        assert_eq!(listed.len(), fixture.root_count);
        drop(handle);
    }

    let mut cold_boots = Vec::with_capacity(BOOTS);
    for _ in 0..BOOTS {
        let index_path = SessionIndex::path(&root.0);
        if flowy_core::fs::exists(&index_path).unwrap_or(false) {
            std::fs::remove_file(&index_path).expect("remove heavy index.json");
        }
        let start = Instant::now();
        let handle = AgentHandle::with_config(root.0.clone(), mock_config());
        let listed = handle.list_sessions();
        cold_boots.push(start.elapsed());
        assert_eq!(listed.len(), fixture.root_count);
        assert!(flowy_core::fs::exists(&index_path).unwrap_or(false));
        drop(handle);
    }

    fixture
        .ui_index
        .save(&root.0)
        .expect("restore heavy index.json");
    let handle = AgentHandle::with_config(root.0.clone(), mock_config());
    let second_root_id = &fixture.ui_index.sessions[1].id;
    let mut select_persists = Vec::with_capacity(PIN_TOGGLES);
    for step in 0..PIN_TOGGLES {
        let target_id = if step % 2 == 0 {
            second_root_id.as_str()
        } else {
            fixture.sample_root_id.as_str()
        };
        let start = Instant::now();
        handle
            .select_session(target_id)
            .expect("select heavy session (persist_index only)");
        select_persists.push(start.elapsed());
        assert_eq!(handle.active_session_id().as_deref(), Some(target_id));
    }

    let mut pin_persists = Vec::with_capacity(PIN_TOGGLES);
    for step in 0..PIN_TOGGLES {
        // `sample_root_id` (idx == 0) starts pinned == true; toggle
        // false -> true -> ... -> true so every step mutates state.
        let target_pinned = step % 2 == 1;
        let start = Instant::now();
        handle
            .set_session_pinned(&fixture.sample_root_id, target_pinned)
            .expect("persist heavy pinned metadata");
        pin_persists.push(start.elapsed());
        assert_eq!(
            handle
                .list_sessions()
                .iter()
                .find(|s| s.id == fixture.sample_root_id)
                .expect("sample root listed")
                .pinned,
            target_pinned
        );
    }
    drop(handle);

    let history_savings_pct = (1.0
        - (history_compact_bytes as f64) / (history_pretty_bytes as f64))
        * 100.0;
    let index_savings_pct = (1.0
        - (index_compact_bytes as f64) / (index_pretty_bytes as f64))
        * 100.0;
    println!(
        "\n=== heavy-body scale={SCALE} (roots={}, workers={}) profile={profile} ===",
        fixture.root_count, fixture.worker_count
    );
    println!(
        "heavy history.json size: pretty={history_pretty_bytes} B ({:.2} MB), compact={history_compact_bytes} B ({:.2} MB, -{history_savings_pct:.1}%)",
        (history_pretty_bytes as f64) / (1024.0 * 1024.0),
        (history_compact_bytes as f64) / (1024.0 * 1024.0),
    );
    println!(
        "heavy index.json size: pretty={index_pretty_bytes} B ({:.2} MB), compact={index_compact_bytes} B ({:.2} MB, -{index_savings_pct:.1}%)",
        (index_pretty_bytes as f64) / (1024.0 * 1024.0),
        (index_compact_bytes as f64) / (1024.0 * 1024.0),
    );
    for (metric, samples) in [
        (
            "history.json save pretty (control disk)",
            &mut history_pretty_saves[..],
        ),
        (
            "history.json save compact (full disk)",
            &mut history_saves[..],
        ),
        (
            "history.json 5-save burst (compact)",
            &mut history_bursts[..],
        ),
        ("history.json load", &mut history_loads[..]),
        (
            "index.json save pretty (control disk)",
            &mut index_pretty_saves[..],
        ),
        ("index.json save compact (full disk)", &mut index_saves[..]),
        ("index.json load", &mut index_loads[..]),
        (
            "live select_session (persist_index only)",
            &mut select_persists[..],
        ),
        (
            "live set_session_pinned (history+index+clone)",
            &mut pin_persists[..],
        ),
        ("warm boot (with index.json)", &mut warm_boots[..]),
        ("cold rebuild boot (no index.json)", &mut cold_boots[..]),
    ] {
        report(&format!("heavy {metric}"), samples);
    }
}
