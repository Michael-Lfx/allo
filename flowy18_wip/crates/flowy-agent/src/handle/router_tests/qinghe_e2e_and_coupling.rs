use super::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_idle, wait_until,
};
use flowy_agent_core::{
    FactEntry, FactStatus, ObjectVerifyState, PendingCard, SessionRole,
    TrackedObject, TrackedObjectKind,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::super::*;

// =========================================================================
// Test 15: Unified "Qinghe Project" E2E Scenario (5 steps):
// 1. Quote sheet (parks on ToolApproval) + 3-slide PPT (proceeds in parallel);
// 2. Interject "会上提了 35 万，先记下来暂不改" -> 35万 preserved as Record /
//    PendingProposal while confirmed facts on Quote & PPT stay 30万;
// 3. Ask "现在能发给客户了吗？" -> query_work_status reports exact honest status;
// 4. Ambiguous edit triggers ask_user_choice (0 writes), resolve -> PPT v2,
//    delayed v1 completion event cannot overwrite v2 authoritative state;
// 5. Restart host -> approve Quote ToolApproval card strictly once, all objects
//    and versions accurately queryable!
// =========================================================================
#[test]
fn qinghe_e2e_approval_isolation_record_preservation_disambiguation_revision_gate_and_restart()
 {
    let root = temp_dir("qinghe-e2e");
    let gate = PromptGate::new();
    let ppt_work_slot = Arc::new(Mutex::new(String::new()));
    let ppt_work_c = Arc::clone(&ppt_work_slot);
    let quote_tool_execs = Arc::new(AtomicUsize::new(0));
    let qte_c = Arc::clone(&quote_tool_execs);
    let seen_work_batches = Arc::new(Mutex::new(Vec::<String>::new()));
    let swb_c = Arc::clone(&seen_work_batches);
    let status_snapshot = Arc::new(Mutex::new(String::new()));
    let ss_c = Arc::clone(&status_snapshot);

    let shell_tool_name = if cfg!(windows) { "powershell" } else { "bash" };
    let risky_cmd = if cfg!(windows) {
        "Remove-Item -Recurse -Force ./old_quotes"
    } else {
        "rm -rf ./old_quotes"
    };

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    swb_c.lock().unwrap().push(req.last_user.clone());
                    if req.last_user.contains("stale=true") {
                        g.record_arrival("stale-batch-seen");
                    }
                    return MockReply::Text("收到后台任务进度更新".into());
                }
                // Step 1: Dispatch Quote worker + PPT worker.
                if req.last_user.contains("青禾项目")
                    && req.last_user.contains("30万")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "qh-1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "生成青禾项目报价表 qinghe_quote.xlsx，报价30万",
                                "mode": "read_write",
                                "request_id": "qh-quote-1"
                            }),
                        ),
                        (
                            "qh-2".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "生成青禾项目3页汇报PPT qinghe_formal.pptx，报价30万，日期2026-11-20",
                                "mode": "read_write",
                                "request_id": "qh-ppt-1"
                            }),
                        ),
                    ]);
                }
                // Step 2: Interjection recording 35万 proposal without modifying confirmed deliverables.
                if req.last_user.contains("35 万")
                    || req.last_user.contains("35万")
                {
                    return MockReply::Text(
                        "已记录待确认提案：会上提到 35 万，暂不修改正式报价表和汇报 PPT（当前已确认报价仍为 30 万）。"
                            .into(),
                    );
                }
                // Step 3: "现在能发给客户了吗？" -> must query authoritative status.
                if req.last_user.contains("现在能发给客户了吗") {
                    if let Some(tr) = &req.last_tool_result {
                        *ss_c.lock().unwrap() = tr.clone();
                        return MockReply::Text(
                            "还不能全部发送：报价表正在等待审批（0 核验文件），汇报 PPT 已完成。".into(),
                        );
                    }
                    return MockReply::ToolCalls(vec![(
                        "qh-status".into(),
                        "query_work_status".into(),
                        json!({}),
                    )]);
                }
                // Step 4a: Ambiguous edit -> ask_user_choice (0 writes).
                if req.last_user.contains("把那份的日期改成 11 月 30 日")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "qh-choice".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "要把哪份文件的日期改成 11 月 30 日？",
                            "impact_boundary": "仅修改所选文件，报价表与30万已确认报价保持原样",
                            "options": [
                                {"object_id": "obj-xlsx-1", "label": "qinghe_quote.xlsx", "extension": "xlsx"},
                                {"object_id": "obj-pptx-1", "label": "qinghe_formal.pptx", "extension": "pptx"}
                            ],
                            "allow_multi": false
                        }),
                    )]);
                }
                // Step 4b: Choice confirmed -> dispatch revision v2 to PPT worker.
                if req.last_user.contains("[CardChoiceConfirmed]") {
                    if req.last_tool_result.is_none() {
                        let ppt_wid = ppt_work_c.lock().unwrap().clone();
                        return MockReply::ToolCalls(vec![(
                            "qh-rev-ppt".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "仅将 qinghe_formal.pptx 日期更新为 2026-11-30，保持3页与报价30万不变",
                                "target_work_id": ppt_wid,
                                "request_id": "qh-ppt-v2"
                            }),
                        )]);
                    }
                    g.record_arrival("ppt-v2-dispatched");
                    return MockReply::Text(
                        "已派工更新正式汇报 PPT 日期为 11 月 30 日".into(),
                    );
                }
                return MockReply::Text("已收到".into());
            }

            // Worker 1 (Quote): hits medium-risk shell command -> parks on ToolApproval!
            if req.last_user.contains("qinghe_quote.xlsx") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "qh-shell".into(),
                        shell_tool_name.to_owned(),
                        json!({"command": risky_cmd}),
                    )]);
                }
                return MockReply::Text("报价表已恢复并完成".into());
            }
            if req.last_user.contains("[ToolApproved]") {
                qte_c.fetch_add(1, Ordering::SeqCst);
                g.record_arrival("quote-approved-resumed");
                return MockReply::Text("报价表审批通过，已完成生成".into());
            }
            // Worker 2 (PPT): v1 and v2 use fixture files and real verify_deck -> publish_file.
            if req.last_user.contains("qinghe_formal.pptx")
                && req.last_user.contains("2026-11-20")
            {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "qh-ppt1-create".into(),
                        "fixture_office_output".into(),
                        json!({
                            "path": "qinghe_formal.pptx",
                            "title": "青禾项目汇报",
                            "slides": [
                                "青禾项目汇报 报价30万 日期2026-11-20",
                                "核心方案与报价30万明细",
                                "交付排期与里程碑 2026-11-20"
                            ]
                        }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::ToolCalls(vec![(
                            "qh-ppt1-pub".into(),
                            "publish_file".into(),
                            json!({
                                "path": "qinghe_formal.pptx",
                                "delivery_key": "qinghe_formal.pptx",
                                "display_name": "qinghe_formal.pptx"
                            }),
                        )])
                    }
                    Some(res)
                        if res.contains("artifact_id")
                            || res.contains("staged") =>
                    {
                        g.record_arrival("ppt-v1-done");
                        MockReply::Text("qinghe_formal.pptx v1 已完成".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "qh-ppt1-verify".into(),
                        "verify_deck".into(),
                        json!({
                            "path": "qinghe_formal.pptx",
                            "slides": 3,
                            "anchors": [
                                {"anchor": "S0-title", "value": "青禾项目汇报"},
                                {"anchor": "S0-body", "value": "青禾项目汇报 报价30万 日期2026-11-20"},
                                {"anchor": "S1-title", "value": "青禾项目汇报 · 2"},
                                {"anchor": "S1-body", "value": "核心方案与报价30万明细"},
                                {"anchor": "S2-title", "value": "青禾项目汇报 · 3"},
                                {"anchor": "S2-body", "value": "交付排期与里程碑 2026-11-20"}
                            ]
                        }),
                    )]),
                };
            }
            if req.last_user.contains("2026-11-30") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "qh-ppt2-create".into(),
                        "fixture_office_output".into(),
                        json!({
                            "path": "qinghe_formal.pptx",
                            "title": "青禾项目汇报",
                            "slides": [
                                "青禾项目汇报 报价30万 日期2026-11-30",
                                "核心方案与报价30万明细",
                                "交付排期与里程碑 2026-11-30"
                            ]
                        }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::ToolCalls(vec![(
                            "qh-ppt2-pub".into(),
                            "publish_file".into(),
                            json!({
                                "path": "qinghe_formal.pptx",
                                "delivery_key": "qinghe_formal.pptx",
                                "display_name": "qinghe_formal.pptx"
                            }),
                        )])
                    }
                    Some(res)
                        if res.contains("artifact_id")
                            || res.contains("staged") =>
                    {
                        g.record_arrival("ppt-v2-done");
                        MockReply::Text(
                            "qinghe_formal.pptx v2 (11月30日) 已完成".into(),
                        )
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "qh-ppt2-verify".into(),
                        "verify_deck".into(),
                        json!({
                            "path": "qinghe_formal.pptx",
                            "slides": 3,
                            "anchors": [
                                {"anchor": "S0-title", "value": "青禾项目汇报"},
                                {"anchor": "S0-body", "value": "青禾项目汇报 报价30万 日期2026-11-30"},
                                {"anchor": "S1-title", "value": "青禾项目汇报 · 2"},
                                {"anchor": "S1-body", "value": "核心方案与报价30万明细"},
                                {"anchor": "S2-title", "value": "青禾项目汇报 · 3"},
                                {"anchor": "S2-body", "value": "交付排期与里程碑 2026-11-30"}
                            ]
                        }),
                    )]),
                };
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    #[cfg(all(windows, target_arch = "x86_64"))]
    handle.bind_managed_runtime(flowy_runtime::Environment::for_shell_test(
        &handle.inner.state.root,
    ));
    handle.register_tool_provider(std::sync::Arc::new(
        super::common::office_fixture::OfficeFixture,
    ));
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    // --- Step 1: Dispatch Quote (blocks on ToolApproval) + PPT (completes) ---
    handle
        .submit_router_message(
            &router_id,
            15001,
            "帮我做青禾项目的30万报价表和三页汇报PPT",
        )
        .unwrap();
    gate.wait_for_key("ppt-v1-done", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            let works = handle.child_works(&router_id);
            works.len() == 2
                && works
                    .iter()
                    .any(|w| w.state == ChildWorkState::AwaitingApproval)
                && works.iter().any(|w| {
                    w.state == ChildWorkState::Delivered
                        && !w.delivered_artifact_ids.is_empty()
                })
        },
        "quote waiting for approval while ppt delivered",
    );
    let works = handle.child_works(&router_id);
    let quote_wid = works
        .iter()
        .find(|w| w.state == ChildWorkState::AwaitingApproval)
        .unwrap()
        .work_id
        .clone();
    let ppt_wid = works
        .iter()
        .find(|w| w.state == ChildWorkState::Delivered)
        .unwrap()
        .work_id
        .clone();
    *ppt_work_slot.lock().unwrap() = ppt_wid.clone();

    // Wait for any initial announcement to settle before Step 2.
    wait_idle(&handle, &router_id, "router idle after step 1");

    // --- Step 2: Interject "会上提了 35 万，先记下来暂不改" ---
    // Persist the 35万 meeting note as a Record (PendingProposal) on ppt worker
    // alongside the confirmed 30万 deliverable (verifying contract isolation).
    {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let mut ppt_wc = engine
            .session(&ppt_wid)
            .unwrap()
            .work_contract
            .unwrap_or_default();
        ppt_wc.objects.push(TrackedObject {
            object_id: "record-meeting-35w".into(),
            kind: TrackedObjectKind::Record,
            filename: None,
            extension: "md".into(),
            anchor_summary: "会上提了35万（待确认）".into(),
            overrides: BTreeMap::from([(
                "quote".to_owned(),
                FactEntry {
                    value: "35万".to_owned(),
                    status: FactStatus::PendingProposal,
                    updated_at_ms: now_ms(),
                },
            )]),
            verify_state: ObjectVerifyState::Unverified,
        });
        engine
            .set_session_work_contract(&ppt_wid, ppt_wc, None)
            .unwrap();
    }
    handle
        .submit_router_message(
            &router_id,
            15002,
            "会上提了 35 万，先记下来暂不改",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !handle.session_status(&router_id).is_busy()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("35 万"))
                })
        },
        "step 2 interjection answered",
    );
    // Verify confirmed facts on BOTH Quote & PPT remain 30万 while 35万 is preserved in Record!
    {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let q_wc = engine.session(&quote_wid).unwrap().work_contract.unwrap();
        assert_eq!(
            q_wc.pinned_facts.get("quote").map(String::as_str),
            Some("30万")
        );
        let p_wc = engine.session(&ppt_wid).unwrap().work_contract.unwrap();
        assert_eq!(
            p_wc.confirmed_facts_for("obj-pptx-1")
                .get("quote")
                .map(String::as_str),
            Some("30万")
        );
        let rec_obj = p_wc.find_object("record-meeting-35w").unwrap();
        assert_eq!(rec_obj.kind, TrackedObjectKind::Record);
        assert_eq!(
            rec_obj.overrides.get("quote").unwrap().status,
            FactStatus::PendingProposal
        );
        assert_eq!(rec_obj.overrides.get("quote").unwrap().value, "35万");
    }

    // --- Step 3: Ask "现在能发给客户了吗？" ---
    handle
        .submit_router_message(&router_id, 15003, "现在能发给客户了吗？")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !handle.session_status(&router_id).is_busy()
                && !status_snapshot.lock().unwrap().is_empty()
        },
        "step 3 status query completed",
    );
    let status_json: Value =
        serde_json::from_str(&status_snapshot.lock().unwrap()).unwrap();
    let queried_works = status_json["works"].as_array().unwrap();
    assert!(
        queried_works
            .iter()
            .any(|w| w["work_id"] == quote_wid
                && w["state"] == "awaiting_approval"),
        "query_work_status must report quote as awaiting_approval: {status_json}"
    );
    assert!(
        queried_works
            .iter()
            .any(|w| w["work_id"] == ppt_wid && w["state"] == "delivered"),
        "query_work_status must report ppt state honestly: {status_json}"
    );

    // --- Step 4: Ambiguous edit -> choice card -> resolve -> PPT v2 -> delayed v1 event ---
    handle
        .submit_router_message(
            &router_id,
            15004,
            "把那份的日期改成 11 月 30 日",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || handle.session_status(&router_id) == TurnStatus::WaitingForUser,
        "step 4 choice card parked on router",
    );
    let router_card = handle
        .root_pending_cards(&router_id)
        .into_iter()
        .find(|c| c.owner_session_id == router_id)
        .expect("router choice card");
    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: router_card.card.card_id().to_owned(),
            selection: CardSelection::Disambiguate {
                object_ids: vec!["obj-pptx-1".into()],
            },
        })
        .expect("resolve qinghe disambiguation");
    gate.wait_for_key("ppt-v2-dispatched", Duration::from_secs(5));
    gate.wait_for_key("ppt-v2-done", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            !handle.session_status(&router_id).is_busy()
                && handle
                    .child_works(&router_id)
                    .iter()
                    .find(|w| w.work_id == ppt_wid)
                    .is_some_and(|w| {
                        w.contract_revision.unwrap_or(0) >= 2
                            && w.state == ChildWorkState::Delivered
                    })
        },
        "ppt v2 settled at contract_revision >= 2",
    );

    // Inject delayed old-revision (v1) completion event -> MUST be flagged stale
    // and NEVER overwrite v2 authoritative state!
    handle.inject_work_event_for_test(
        &router_id,
        &ppt_wid,
        Some("submission-delayed-v1".into()),
        Some(1),
    );
    gate.wait_for_key("stale-batch-seen", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "stale batch announcement settled");
    assert!(
        seen_work_batches.lock().unwrap().iter().any(|b| b
            .contains("stale_event_superseded(event_rev=v1,current_rev=v2)")),
        "delayed v1 event must be marked superseded by v2: {:?}",
        *seen_work_batches.lock().unwrap()
    );
    let ppt_after_stale = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id == ppt_wid)
        .unwrap();
    assert_eq!(ppt_after_stale.contract_revision, Some(2));

    // --- Step 5: Restart host, approve Quote ToolApproval card strictly once ---
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    #[cfg(all(windows, target_arch = "x86_64"))]
    reopened.bind_managed_runtime(flowy_runtime::Environment::for_shell_test(
        &reopened.inner.state.root,
    ));
    reopened.set_autonomous_drain(true);

    let routed_cards = reopened.root_pending_cards(&router_id);
    assert_eq!(routed_cards.len(), 1);
    assert_eq!(routed_cards[0].owner_session_id, quote_wid);
    assert_eq!(routed_cards[0].owner_role, SessionRole::Worker);
    let (approval_card_id, approval_hash) = match &routed_cards[0].card {
        PendingCard::ToolApproval {
            card_id, args_hash, ..
        } => (card_id.clone(), args_hash.clone()),
        other @ (PendingCard::Disambiguation { .. }
        | PendingCard::ScopeConfirm { .. }) => {
            panic!("expected ToolApproval card on quote worker, got {other:?}")
        }
    };

    reopened
        .apply_card_action(CardAction::ResolveCard {
            session_id: quote_wid.clone(),
            card_id: approval_card_id.clone(),
            selection: CardSelection::ApproveTool {
                args_hash: approval_hash.clone(),
            },
        })
        .expect("approve quote tool card after restart");
    gate.wait_for_key(
        "quote-approved-resumed",
        super::common::shell_resume_timeout(Duration::from_secs(5)),
    );
    wait_until(
        Duration::from_secs(5),
        || {
            reopened
                .child_works(&router_id)
                .iter()
                .find(|w| w.work_id == quote_wid)
                .is_some_and(|w| {
                    matches!(
                        w.state,
                        ChildWorkState::Completed
                            | ChildWorkState::Partial
                            | ChildWorkState::Delivered
                    ) && w.pending_cards.is_empty()
                })
        },
        "quote worker settled after approval",
    );
    assert_eq!(
        quote_tool_execs.load(Ordering::SeqCst),
        1,
        "approved quote worker must resume strictly once"
    );
    assert_eq!(
        reopened.apply_card_action(CardAction::ResolveCard {
            session_id: quote_wid,
            card_id: approval_card_id,
            selection: CardSelection::ApproveTool {
                args_hash: approval_hash,
            },
        }),
        Err("notice.card_not_found")
    );

    // Final cross-restart check of all objects, versions, and records.
    let final_works = reopened.child_works(&router_id);
    assert_eq!(final_works.len(), 2);
    let final_ppt = final_works.iter().find(|w| w.work_id == ppt_wid).unwrap();
    assert_eq!(final_ppt.contract_revision, Some(2));
    assert!(
        final_ppt
            .objects
            .iter()
            .any(|o| o.object_id == "record-meeting-35w"
                && o.kind == TrackedObjectKind::Record),
        "35万 meeting record must survive restart intact"
    );

    assert!(
        server.recorded().iter().any(|r| {
            is_router_req(r)
                && !r.system_prompt.contains("[ChildWorksReadOnlySnapshot]")
                && r.dynamic_context_tail
                    .as_deref()
                    .is_some_and(|t| t.contains("[ChildWorksReadOnlySnapshot]"))
        }),
        "Router turns must inject bounded [ChildWorksReadOnlySnapshot] in dynamic_context_tail while keeping L0 system_prompt stable"
    );
}

// =========================================================================
// Test 16: PR #495 x PR-2A coupling guards:
// - `search_sessions` hides Workers on empty query, folds redacted Worker hits
//   into parent Router deduplicated by `root_session_id`, and skips
//   `SystemEvent` / `CardResume` control rows;
// - `set_session_archived` fails closed with `notice.agent_busy` while ANY
//   child Worker is running, holds active_claims, or has a queued strict receipt;
// - Direct `rename_session` / `set_session_pinned` / `set_session_archived` on
//   `SessionRole::Worker` are explicitly rejected;
// - `SessionRole::Worker` and `SystemEvent`/`CardResume` never trigger sidecar
//   `generate_title`;
// - `busy_session_ids()` continues reflecting active Workers when Router is idle;
// - `delete_session(router_id)` rejects when `pending_router_followups` is
//   non-empty and cleans `router_inboxes` on delete.
// =========================================================================
#[test]
fn pr495_coupling_search_folds_workers_skips_system_events_archive_checks_children_and_worker_skips_auto_title()
 {
    let root = temp_dir("pr495-coupling");
    let gate = PromptGate::new();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req, g| {
            if is_router_req(req) {
                if req.last_user == "launch-nebula-research"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-neb".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-nebula-brief",
                                "mode": "read_only",
                                "request_id": "req-neb-1"
                            }),
                        ),
                        (
                            "c-neb-pair".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-nebula-helper",
                                "mode": "read_only",
                                "request_id": "req-neb-2"
                            }),
                        ),
                    ]);
                }
                if req.last_user == "launch-queued-only"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-qonly".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "worker-queued-only-brief",
                            "mode": "read_only",
                            "request_id": "req-qonly-1"
                        }),
                    )]);
                }
                if req.last_user == "hold-router-for-del" {
                    g.enter_and_wait("hold-router-for-del");
                    return MockReply::Text("router-del-done".into());
                }
                if req.last_user == "queued-followup-blocks-del" {
                    g.record_arrival("queued-followup-del-ran");
                    return MockReply::Text("followup-del-done".into());
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    g.record_arrival("announce-nebula-done");
                    return MockReply::Text("后台研究已完成".into());
                }
                return MockReply::Text("已派工".into());
            }
            if req.last_user == "worker-nebula-brief" {
                g.enter_and_wait("worker-nebula-running");
                return MockReply::Text(
                    "Found nebula-quartz-9942 with api_key=sk-secret-worker-leak"
                        .into(),
                );
            }
            if req.last_user == "worker-nebula-helper" {
                g.enter_and_wait("worker-nebula-helper-running");
                return MockReply::Text("worker-ok".into());
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();

    // Part A: With autonomous drain OFF, dispatch a queued-only strict worker ->
    // archiving parent Router MUST return `notice.agent_busy`!
    handle
        .submit_router_message(&router_id, 16001, "launch-queued-only")
        .unwrap();
    wait_idle(&handle, &router_id, "router queued-only turn settled");
    let queued_wid = handle.child_works(&router_id)[0].work_id.clone();
    assert_eq!(
        handle.set_session_archived(&router_id, true),
        Err("notice.agent_busy"),
        "archiving parent Router must fail closed while a child strict receipt is queued"
    );
    // Cancel the queued-only worker before testing the running worker path.
    handle.cancel_work(&router_id, &queued_wid).unwrap();

    // Part B: Enable autonomous drain and launch running Worker.
    handle.set_autonomous_drain(true);
    handle
        .submit_router_message(&router_id, 16002, "launch-nebula-research")
        .unwrap();
    gate.wait_for_key("worker-nebula-running", Duration::from_secs(5));
    gate.wait_for_key("worker-nebula-helper-running", Duration::from_secs(5));
    wait_idle(
        &handle,
        &router_id,
        "router turn 2 idle while worker still running",
    );
    let worker_id = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.state == ChildWorkState::Running)
        .expect("running nebula worker")
        .work_id;

    // P2-2: `busy_session_ids()` still reflects active child Worker even when parent Router is Idle!
    assert!(
        handle.busy_session_ids().contains(&worker_id),
        "busy_session_ids must continue reflecting active child Workers for dock activity signal"
    );
    // P1-3: Archiving parent Router while child Worker is Running MUST fail with `notice.agent_busy`.
    assert_eq!(
        handle.set_session_archived(&router_id, true),
        Err("notice.agent_busy"),
        "archiving parent Router must fail closed while child Worker is running"
    );
    // P1-3: Direct metadata mutations on Worker are strictly rejected.
    assert_eq!(
        handle.rename_session(&worker_id, "Illegal Worker Rename"),
        Err("notice.agent_failed")
    );
    assert_eq!(
        handle.set_session_pinned(&worker_id, true),
        Err("notice.agent_failed")
    );
    assert_eq!(
        handle.set_session_archived(&worker_id, true),
        Err("notice.agent_failed")
    );
    assert_eq!(
        handle.delete_session(&worker_id),
        Err("notice.agent_failed")
    );

    // Release Workers -> complete with searchable keyword + secret -> Router gets WorkEventBatch.
    gate.release("worker-nebula-running");
    gate.release("worker-nebula-helper-running");
    gate.wait_for_key("announce-nebula-done", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            let inbox_idle = lock(&handle.inner.state.router_inboxes)
                .get(&router_id)
                .is_none_or(|inbox| {
                    !inbox.announcement_in_flight
                        && !inbox.flush_scheduled
                        && inbox.events.is_empty()
                });
            let no_claims =
                lock(&handle.inner.state.active_claims).values().all(|c| {
                    handle.inner.root_session_id_for(&c.session_id) != router_id
                });
            inbox_idle
                && no_claims
                && !handle.has_busy_session()
                && !handle.session_status(&router_id).is_busy()
                && handle.child_works(&router_id).iter().all(|w| {
                    w.state != ChildWorkState::Running
                        && w.state != ChildWorkState::Queued
                })
        },
        "worker and announcement settled",
    );

    // P1-4: Sidecar `generate_title` NEVER receives Worker prompts or `[WorkEventBatch]`!
    let titles = server.title_prompts();
    assert!(
        !titles.iter().any(|p| p.contains("worker-nebula-brief")
            || p.contains("worker-queued-only-brief")
            || p.contains("[WorkEventBatch]")),
        "Worker sessions and SystemEvent turns must never trigger sidecar generate_title: {titles:?}"
    );

    // P1-2: `search_sessions` hides Workers on empty query, folds redacted Worker hits into parent Router,
    // and skips `[WorkEventBatch]` / secrets!
    let recent = handle.search_sessions("", 20);
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].session_id, router_id);

    let folded = handle.search_sessions("nebula-quartz-9942", 20);
    assert_eq!(
        folded.len(),
        1,
        "Worker match must fold deduplicated into parent Router: {folded:?}"
    );
    assert_eq!(folded[0].session_id, router_id);
    let snippet = folded[0].snippet.as_deref().unwrap_or("");
    assert!(
        snippet.contains("nebula-quartz-9942"),
        "folded snippet must include matched keyword: {snippet}"
    );
    assert!(
        !snippet.contains("sk-secret-worker-leak")
            && snippet.contains("[REDACTED]"),
        "folded Worker snippet must redact secrets: {snippet}"
    );
    assert_eq!(
        handle.search_sessions("sk-secret-worker-leak", 20).len(),
        0,
        "redacted secrets inside Worker must never be searchable"
    );
    assert_eq!(
        handle.search_sessions("WorkEventBatch", 20).len(),
        0,
        "SystemEvent announcements must never appear in search hits"
    );

    // Once all children settled, archiving & unarchiving parent Router succeeds cleanly!
    handle
        .set_session_archived(&router_id, true)
        .expect("archive settled router");
    handle
        .set_session_archived(&router_id, false)
        .expect("unarchive settled router");

    // P2-1: `delete_session(router_id)` rejects when `pending_router_followups` is non-empty,
    // and removes `router_inboxes` entry cleanly on deletion.
    handle
        .submit_router_message(&router_id, 16003, "hold-router-for-del")
        .unwrap();
    gate.wait_for_key("hold-router-for-del", Duration::from_secs(5));
    handle
        .submit_router_message(&router_id, 16004, "queued-followup-blocks-del")
        .unwrap();
    assert_eq!(
        handle.delete_session(&router_id),
        Err("notice.agent_busy"),
        "delete_session must refuse Router with active turn / pending_router_followups"
    );
    gate.release("hold-router-for-del");
    gate.wait_for_key("queued-followup-del-ran", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            handle.pending_router_followups(&router_id).is_empty()
                && !handle.inner.is_session_busy_or_active(&router_id)
        },
        "queued followup drained before delete",
    );
    handle.delete_session(&router_id).unwrap();
    assert!(
        !lock(&handle.inner.state.router_inboxes).contains_key(&router_id),
        "delete_session must clean router_inboxes entry"
    );
}

// =========================================================================
// Test 17: Deep code-review hardening guards:
// - `submit_router_message` rejects hidden `Worker` and `Standard` sessions;
// - `dispatch_work` and `control_work(action="revise")` without caller-supplied
//   `request_id` never pollute `SessionRecord::dispatch_requests`.
// =========================================================================
#[test]
fn review_hardening_guards_reject_non_router_submit_and_skip_auto_id_pollution()
{
    let root = temp_dir("review-guards");
    let gate = PromptGate::new();
    let seen_wid = Arc::new(Mutex::new(None::<String>));
    let seen_wid_c = Arc::clone(&seen_wid);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user == "dispatch-without-req-id" {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-no-id".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "ephemeral worker without request_id",
                                "mode": "read_only"
                            }),
                        )]);
                    }
                    if let Some(res) = &req.last_tool_result
                        && let Ok(val) = serde_json::from_str::<Value>(res)
                        && let Some(wid) = val["work_id"].as_str()
                    {
                        *seen_wid_c.lock().unwrap() = Some(wid.to_owned());
                    }
                    return MockReply::Text("dispatched-no-id".into());
                }
                if req.last_user == "revise-without-req-id" {
                    if req.last_tool_result.is_none() {
                        let wid = seen_wid_c
                            .lock()
                            .unwrap()
                            .clone()
                            .expect("worker id captured");
                        return MockReply::ToolCalls(vec![(
                            "c-rev-no-id".into(),
                            "control_work".into(),
                            json!({
                                "work_id": wid,
                                "action": "revise",
                                "revision_brief": "revised without request_id"
                            }),
                        )]);
                    }
                    return MockReply::Text("revised-no-id".into());
                }
                return MockReply::Text("ok".into());
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let standard_id = handle.create_home_session().unwrap();
    let router_id = handle.create_router_session().unwrap();

    // `submit_router_message` strictly rejects Standard sessions.
    assert_eq!(
        handle.submit_router_message(&standard_id, 17001, "nope"),
        Err("notice.agent_failed"),
        "submit_router_message must reject Standard sessions"
    );

    // Dispatch and revise WITHOUT `request_id` (spawn_blocking path exercised).
    handle
        .submit_router_message(&router_id, 17002, "dispatch-without-req-id")
        .unwrap();
    wait_idle(&handle, &router_id, "dispatch without request_id settled");
    let worker_id = seen_wid
        .lock()
        .unwrap()
        .clone()
        .expect("worker created without request_id");

    // `submit_router_message` strictly rejects hidden child Worker sessions.
    assert_eq!(
        handle.submit_router_message(&worker_id, 17003, "bypass router"),
        Err("notice.agent_failed"),
        "submit_router_message must reject hidden Worker sessions"
    );

    handle
        .submit_router_message(&router_id, 17004, "revise-without-req-id")
        .unwrap();
    wait_idle(&handle, &router_id, "revise without request_id settled");

    // Neither auto-generated dispatch nor revise may pollute `dispatch_requests`.
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let persisted = engine.session(&router_id).unwrap();
    assert!(
        persisted.dispatch_requests.is_empty(),
        "omitting request_id must not pollute SessionRecord::dispatch_requests: {:?}",
        persisted.dispatch_requests
    );
}
