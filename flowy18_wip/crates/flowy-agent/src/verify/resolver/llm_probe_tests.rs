//! Test-only LLM contract-resolver probe (`complete_structured` validation and
//! opt-in live cloud verification). Kept out of production exports because
//! `resolve_contract_sync` already settles disambiguation at 0ms without
//! risking model hallucination or holding dispatch locks across HTTP calls.

use std::collections::BTreeSet;
use std::time::Duration;

use flowy_agent_core::{
    CancelToken, ModelRoute, PendingCard, StructuredRequest, TrackedObjectKind,
    WorkContract, complete_structured_with_telemetry,
};
use serde_json::{Value, json};

use super::super::contract::{
    BriefContract, extract_date_fact, extract_quote_fact,
};
use super::{
    ResolveOutcome, apply_object_fact_updates, apply_record_proposal,
    build_disambiguation_card, ensure_objects_seeded, record_object_ids,
    resolve_contract_sync,
};

const PROPOSE_CONTRACT_DELTA_TOOL: &str = "propose_contract_delta";
const RESOLVER_TIMEOUT: Duration = Duration::from_secs(20);

const RESOLVER_SYSTEM_PROMPT: &str = "\
你是工作契约消歧解析器。你只接收当前会话已存在的对象列表和用户新消息。\
规则：\
1. 只能引用对象列表中真实存在的 object_id，禁止编造对象，禁止修改 kind=record 的归档记录。\
2. 若用户只是记录会议纪要、口头提议或含「尚待确认 / 先别改正式文件 / 可考虑」，则 action 必须为 record_proposal，不得修改任何 deliverable 的已确认事实。\
3. 若会话存在多个可写 deliverable 且用户未明确指明修改哪一份（如「把刚才那份的报价改成 32 万」），action 必须为 disambiguate，由宿主弹出消歧卡让用户选择。\
4. 仅当用户明确指明唯一目标对象（或明确要求修改全部交付物）时，才返回 action=update 并列出目标 object_ids。\
请调用 propose_contract_delta 提交结构化结果。";

#[derive(Clone, Debug)]
struct ResolverLlmConfig {
    route: ModelRoute,
    api_key: String,
}

fn contract_delta_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": ["update", "disambiguate", "record_proposal", "noop"]
            },
            "target_object_ids": {
                "type": "array",
                "items": { "type": "string" }
            },
            "quote": { "type": "string" },
            "date": { "type": "string" },
            "fact_status": {
                "type": "string",
                "enum": ["confirmed", "pending_proposal"]
            },
            "reason": { "type": "string" }
        },
        "required": ["action"],
        "additionalProperties": false
    })
}

/// Strictly fail-closed validator: rejects mixed valid+invalid/Record IDs,
/// deduplicates IDs, seeds legacy contracts, and blocks `"noop"` when the
/// prompt carries a concrete fact mutation.
fn validate_structured_proposal(
    previous: &WorkContract,
    prompt: &str,
    proposal: &Value,
    now_ms: u64,
) -> ResolveOutcome {
    let mut seeded = previous.clone();
    seeded.objects = ensure_objects_seeded(previous);
    let fallback = || ResolveOutcome::Ambiguous {
        card: build_disambiguation_card(&seeded, prompt, now_ms),
        used_llm: true,
    };
    let Some(action) = proposal.get("action").and_then(Value::as_str) else {
        return fallback();
    };
    match action {
        "record_proposal" => {
            let contract = apply_record_proposal(&seeded, prompt, now_ms);
            let record_ids = record_object_ids(&contract.objects);
            ResolveOutcome::Resolved {
                contract,
                target_object_ids: record_ids,
                used_llm: true,
            }
        }
        "update" => {
            let fact_status = proposal
                .get("fact_status")
                .and_then(Value::as_str)
                .unwrap_or("confirmed");
            if fact_status == "pending_proposal" {
                let contract = apply_record_proposal(&seeded, prompt, now_ms);
                let record_ids = record_object_ids(&contract.objects);
                return ResolveOutcome::Resolved {
                    contract,
                    target_object_ids: record_ids,
                    used_llm: true,
                };
            }
            let Some(raw_ids) =
                proposal.get("target_object_ids").and_then(Value::as_array)
            else {
                return fallback();
            };
            let mut dedup: BTreeSet<String> = BTreeSet::new();
            for entry in raw_ids {
                let Some(id) = entry.as_str() else {
                    return fallback();
                };
                let valid = seeded.objects.iter().any(|obj| {
                    obj.object_id == id
                        && obj.kind == TrackedObjectKind::Deliverable
                });
                if !valid {
                    return fallback();
                }
                dedup.insert(id.to_owned());
            }
            if dedup.is_empty() {
                return fallback();
            }
            let valid_ids: Vec<String> = dedup.into_iter().collect();
            let quote = proposal
                .get("quote")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|raw| {
                    extract_quote_fact(raw).unwrap_or_else(|| raw.to_owned())
                })
                .or_else(|| extract_quote_fact(prompt));
            let date = proposal
                .get("date")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|raw| {
                    extract_date_fact(raw).unwrap_or_else(|| raw.to_owned())
                })
                .or_else(|| extract_date_fact(prompt));
            match apply_object_fact_updates(
                &seeded, &valid_ids, quote, date, now_ms,
            ) {
                Ok(contract) => ResolveOutcome::Resolved {
                    contract,
                    target_object_ids: valid_ids,
                    used_llm: true,
                },
                Err(_) => fallback(),
            }
        }
        "noop" => {
            if extract_quote_fact(prompt).is_some()
                || extract_date_fact(prompt).is_some()
            {
                return fallback();
            }
            ResolveOutcome::Resolved {
                contract: BriefContract::from_work_contract(&seeded),
                target_object_ids: Vec::new(),
                used_llm: true,
            }
        }
        _ => fallback(),
    }
}

async fn resolve_contract_async(
    previous: Option<&WorkContract>,
    prompt: &str,
    reply_to_object_id: Option<&str>,
    llm: Option<&ResolverLlmConfig>,
    signal: &CancelToken,
    now_ms: u64,
) -> ResolveOutcome {
    let deterministic =
        resolve_contract_sync(previous, prompt, reply_to_object_id, now_ms);
    let ResolveOutcome::Ambiguous { card, .. } = &deterministic else {
        return deterministic;
    };
    let (Some(prev), Some(llm_cfg)) = (previous, llm) else {
        return deterministic;
    };
    if llm_cfg.api_key.trim().is_empty() {
        return deterministic;
    }
    let mut seeded = prev.clone();
    seeded.objects = ensure_objects_seeded(prev);
    let mut body = String::from("【当前会话对象表】\n");
    for obj in &seeded.objects {
        use std::fmt::Write as _;
        let kind = match obj.kind {
            TrackedObjectKind::Deliverable => "deliverable",
            TrackedObjectKind::Record => "record",
        };
        let facts = seeded.confirmed_facts_for(&obj.object_id);
        let _ = writeln!(
            body,
            "- object_id={} kind={} file={} ext={} anchor=\"{}\" facts={facts:?}",
            obj.object_id,
            kind,
            obj.filename.as_deref().unwrap_or("(unnamed)"),
            obj.extension,
            obj.anchor_summary,
        );
    }
    body.push_str("\n【用户新消息】\n");
    body.push_str(prompt);

    let call_signal = signal.child_token();
    let call = complete_structured_with_telemetry(
        StructuredRequest {
            session_id: Some("contract-resolver".to_owned()),
            system: RESOLVER_SYSTEM_PROMPT.to_owned(),
            prompt: body,
            tool_name: PROPOSE_CONTRACT_DELTA_TOOL.to_owned(),
            tool_description:
                "Propose a validated multi-object contract delta or request disambiguation."
                    .to_owned(),
            schema: contract_delta_schema(),
            route: llm_cfg.route.clone(),
            signal: call_signal.clone(),
        },
        Some(llm_cfg.api_key.clone()),
        0,
    );
    match tokio::time::timeout(RESOLVER_TIMEOUT, call).await {
        Ok((Ok(value), _)) => {
            validate_structured_proposal(&seeded, prompt, &value, now_ms)
        }
        Ok((Err(_), _)) => ResolveOutcome::Ambiguous {
            card: card.clone(),
            used_llm: false,
        },
        Err(_) => {
            call_signal.cancel();
            ResolveOutcome::Ambiguous {
                card: card.clone(),
                used_llm: false,
            }
        }
    }
}

#[test]
fn host_validation_rejects_hallucinated_mixed_record_and_noop_on_mutations() {
    let base = BriefContract::from_brief(
        "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期是 2026 年 11 月 27 日",
    );
    let with_record = BriefContract::evolve(
        Some(&base.to_work_contract()),
        "会议记录：客户希望报价调整为 35 万元，尚待确认。",
    );
    let wc = with_record.to_work_contract();
    let record_id = wc
        .objects
        .iter()
        .find(|o| o.kind == TrackedObjectKind::Record)
        .unwrap()
        .object_id
        .clone();
    let ppt_id = wc
        .objects
        .iter()
        .find(|o| o.extension == "pptx")
        .unwrap()
        .object_id
        .clone();

    let fake = validate_structured_proposal(
        &wc,
        "把刚才那份的报价改成 32 万元。",
        &json!({"action": "update", "target_object_ids": ["nonexistent-id"], "quote": "32万"}),
        500,
    );
    let ResolveOutcome::Ambiguous {
        card:
            PendingCard::Disambiguation {
                options,
                impact_boundary,
                allow_multi,
                ..
            },
        used_llm,
    } = fake
    else {
        panic!("hallucinated target must fall back to Ambiguous: {fake:?}");
    };
    assert!(used_llm);
    assert!(allow_multi);
    assert!(impact_boundary.contains("只改所选"));
    assert!(options.iter().all(|opt| opt.object_id != record_id));

    let mixed = validate_structured_proposal(
        &wc,
        "把刚才那份的报价改成 32 万元。",
        &json!({"action": "update", "target_object_ids": [ppt_id, record_id], "quote": "32万"}),
        501,
    );
    assert!(matches!(mixed, ResolveOutcome::Ambiguous { .. }));

    let noop = validate_structured_proposal(
        &wc,
        "把刚才那份的报价改成 32 万元。",
        &json!({"action": "noop"}),
        502,
    );
    assert!(matches!(noop, ResolveOutcome::Ambiguous { .. }));
}

#[tokio::test]
#[ignore = "hits live cloud gateway server.flowyaipc.com using local Flowy auth session"]
async fn live_cloud_contract_resolver_disambiguates() {
    let appdata =
        std::env::var("APPDATA").expect("APPDATA env var must be set");
    let session_path = std::path::PathBuf::from(appdata)
        .join("Flowy")
        .join("Flowy")
        .join("data")
        .join("auth")
        .join("session.json");
    let raw = std::fs::read_to_string(&session_path)
        .expect("read local Flowy auth session.json");
    let session: Value =
        serde_json::from_str(&raw).expect("parse auth session.json");
    let api_key = session
        .get("access_token")
        .and_then(Value::as_str)
        .expect("access_token in session.json")
        .to_owned();
    let llm = ResolverLlmConfig {
        route: ModelRoute {
            provider: "flowy".to_owned(),
            model: "AIPC-qwen3.8-flash".to_owned(),
            base_url: "https://server.flowyaipc.com/claw/v1".to_owned(),
            ..ModelRoute::default()
        },
        api_key,
    };

    let base = BriefContract::from_brief(
        "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期是 2026 年 11 月 27 日",
    );
    let c_rec = BriefContract::evolve(
        Some(&base.to_work_contract()),
        "会议记录：客户希望报价调整为 35 万元，尚待确认。",
    );
    let c_twin = BriefContract::evolve(
        Some(&c_rec.to_work_contract()),
        "保留青禾项目报价汇报.pptx，另做一份三页的青禾项目内部讨论稿.pptx",
    );
    let c_split = BriefContract::evolve(
        Some(&c_twin.to_work_contract()),
        "仅把青禾项目报价汇报.pptx 的汇报日期改为 2026-12-02，青禾项目内部讨论稿.pptx 仍保持 2026-11-30",
    );
    let wc = c_split.to_work_contract();
    let outcome = resolve_contract_async(
        Some(&wc),
        "把刚才那份的报价改成 32 万元。",
        None,
        Some(&llm),
        &CancelToken::new(),
        1_000,
    )
    .await;
    println!("live cloud contract resolver outcome: {outcome:?}");
    let ResolveOutcome::Ambiguous {
        card:
            PendingCard::Disambiguation {
                options,
                impact_boundary,
                ..
            },
        used_llm,
    } = outcome
    else {
        panic!("ambiguous quote prompt must trigger Disambiguation card");
    };
    assert!(used_llm);
    assert_eq!(options.len(), 3);
    assert!(impact_boundary.contains("只改所选"));
}
