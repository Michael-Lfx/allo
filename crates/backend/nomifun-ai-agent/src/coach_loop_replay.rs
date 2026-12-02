//! 教练循环回放缝（la2 R-b）：同上下文多轮教练循环的探针驱动器——模型经
//! draft 工具词汇（文本 JSON 协议，不做 function-calling 绑定）逐节点操作
//! nomifun-learning 的批草稿内核（[`CoachBatchDraft`]），`draft_finish` 过
//! 结构门整批复核，拒门死因回灌继续轮，预算耗尽 degraded 结束。
//!
//! 形态 = la1 R-b（评审循环回放缝）的教练面平移；外壳与
//! [`crate::learning_loop`] 的 provider 直驱同缝（`open_stream_with_retry`
//! 复用单源：传输失败照 rs4 退避 + 恰一次），每轮 json_object + thinking
//! 不禁用 + [`COACH_LOOP_TURN_TIMEOUT_SECS`] 超时——与生产教练单发
//! （nomifun-learning `complete_json_coach`）同一调用面。零凭据依赖：
//! provider 由调用方注入（真模型探针经
//! [`resolve_loop_provider`] 装配，单测经脚本化 provider 直驱）。
//!
//! 与生产循环的关系：本模块是**探针缝**（纯加法），生产教练路径
//! （`coach_draft`/`coach_redraft` 单发 + 整批重裁）一字不动——la2 三闸门
//! 读数达标后生产化另票。

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;

use nomi_providers::LlmProvider;
use nomi_types::llm::{LlmEvent, LlmRequest};
use nomi_types::message::{ContentBlock, Message, Role, TokenUsage};
use nomifun_common::AppError;
use nomifun_learning::{
    CoachBatchDraft, CoachContext, CoachDraftOp, CoachDraftOpOutcome, CoachGateFacts,
    ProposedBatch, ProposedNode, render_coach_context,
};
use nomifun_db::{IProviderModelRepository, IProviderRepository};

/// 循环缝消费方的 `LlmProvider` 引用缝（nomifun-app 不直依 nomi-providers，
/// 经本模块引用）。
pub use nomi_providers::LlmProvider as LoopLlmProvider;

/// 循环缝消费方的 `ProviderError` 引用缝（实现 [`LoopLlmProvider`] 的替身
/// 需要指名错误类型；nomi-types 经 crate 根再导出，provider 错误随行）。
pub use nomi_providers::ProviderError;

/// 每轮输出预算：语义锚 = nomifun-learning `generation::COACH_MAX_TOKENS`
/// （pub(crate) 常量跨 crate 不可见，按锚值钉死；漂移会在探针读数里显形）。
pub const COACH_LOOP_MAX_TOKENS: u32 = 32768;

/// 每轮超时（生产同缝）：语义锚 = nomifun-learning
/// `generation::COACH_CALL_TIMEOUT_SECS`。
pub const COACH_LOOP_TURN_TIMEOUT_SECS: u64 = 600;

/// 轮次预算初值（map §四.2 纪律：可调常量防无界尾巴；教练逐节点起草的 op
/// 数多于评审，初值 16 = 首批 ≤5 节点 × 2–3 op + 铸名/点修/finish 余量）。
pub const COACH_LOOP_MAX_TURNS: u32 = 16;

/// 协议违约宽恕预算（la1 R-b 同款纪律）：恰一次宽恕，二次违规 degraded
/// 结束。违约 = parse 级无法执行的指令（非 JSON / 未知 op / 形状违约）；
/// 寻址失败（内核拒收）走机械死因回灌、不烧预算——可就地修复的指令失误
/// 不该把整跑打成 degraded；机械红条是记账不是违约。
pub const COACH_LOOP_PROTOCOL_FORGIVENESS: usize = 1;

/// 教练循环的系统提示词（新常量，语义源 = nomifun-learning `coach_system`
/// 相应段收窄 + draft 工具协议 + 禁止空手结束；既有提示词常量一字不动）。
pub const COACH_LOOP_SYSTEM: &str = r#"你是一名学习图教练，正在逐节点起草一个生长批次草稿（draft）。你每轮只发一条 JSON 工具指令来操作草稿；draft_finish 时草稿投影成完整批次过结构门整批复核，过门才算起草完成。
【草稿工具（每轮恰一条 JSON 指令；不要 Markdown 代码块，不要任何解释）】
- {"op":"draft_add_node","node":{...}} 新增节点。node 形状：title（动作句标题，主题+动作/角度命名，类比句式不进标题）、purpose（日常经验切口，必填）、intent（一句话：为何有这个学习点）、scope（一两句：教什么/教到哪/不碰什么）、est（1-60 整数）、difficulty（1-5 整数）、teaches（[{ "name": 概念名, "tier": know|apply|teach }]）、assumes（同形状；只能假定已教账里已有的概念，首批空账则全空）
- {"op":"draft_patch_node","title":"既有标题","patch":{...}} 点改该节点的任意字段（键与 node 相同；只写要改的键；点修不是重写）
- {"op":"draft_remove_node","title":"既有标题"} 从草稿移除该节点
- {"op":"draft_add_mint","mint":{"canonical":"新概念名","aliases":["别名"],"definition":"一句话定义","source":"教练提名：……"}} 随批铸名（铸名≠教：teaches 该概念才算教）
- {"op":"draft_add_alias","alias":{"name":"既有概念的新名字","definition":"该名字下的意义","source":"哪个角度需要它"}} 给既有概念提名新名
- {"op":"draft_set_note","note":"一句话批注"} 本批为什么长这些节点
- {"op":"draft_finish"} 提交复核
【机制】
- 每步操作有机械记账（批容量红线、标题唯一、起点假设、引用可解析、档位词表、est/difficulty 范围……）：违规留在草稿里不中断起草，每步工具结果把当前红条清单回给你——随时用 draft_patch_node / draft_remove_node 修复。
- teaches/assumes 引用的每个概念：已教账、登记表、或随批 draft_add_mint 三者其一必须有——引用悬空是红条。
- 本批节点至多 5 个；同批兄弟互不供给（A 教的概念 B 不能 assume）；assumes 的档位必须被已教账覆盖。
- draft_finish 拒门时死因逐条回灌，逐条修复后重新 draft_finish。禁止空手结束：只回文字不调工具 = 拒绝起草。
【输出】每轮只输出一条工具指令 JSON；note/purpose/intent/scope 用中文。"#;

/// draft 工具协议的 wire 形状（`{"op": ...}` 标签；内核 [`CoachDraftOp`]
/// 的循环面映射）。
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op")]
pub enum CoachLoopWireOp {
    #[serde(rename = "draft_add_node")]
    AddNode { node: ProposedNode },
    #[serde(rename = "draft_patch_node")]
    PatchNode {
        title: String,
        patch: nomifun_learning::CoachNodePatch,
    },
    #[serde(rename = "draft_remove_node")]
    RemoveNode { title: String },
    #[serde(rename = "draft_add_mint")]
    AddMint { mint: nomifun_learning::ConceptMint },
    #[serde(rename = "draft_add_alias")]
    AddAlias { alias: nomifun_learning::ConceptNewAlias },
    #[serde(rename = "draft_set_note")]
    SetNote { note: String },
    #[serde(rename = "draft_finish")]
    Finish,
}

/// 一轮的读数行（la1 LoopReplayReadout 的逐轮明细，教练版字段）。
#[derive(Debug, Clone)]
pub struct CoachTurnStat {
    pub turn: usize,
    pub elapsed_ms: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    /// wire op 名（违约轮记 `unparsed`）。
    pub op: String,
    /// ok（无红条）/ recorded（有红条记账）/ rejected（寻址失败）/
    /// finish_pass / finish_rejected / protocol_violation。
    pub outcome: String,
    pub version: u64,
    pub violations: usize,
}

/// 一次循环回放的读数（la1 LoopReplayReadout 形状的教练面平移）。
#[derive(Debug, Clone, Default)]
pub struct CoachLoopReplayReadout {
    pub turns: Vec<CoachTurnStat>,
    pub elapsed_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    /// 任一轮的 provider 用量缺席 = true（读数如实标 absent，不造数）。
    pub usage_absent: bool,
    pub last_turn_input_tokens: Option<u64>,
    pub degraded: bool,
    /// pass / budget_exhausted / protocol_violations。
    pub verdict: String,
    pub versions: u64,
    /// 最近一次拒门的死因行（过门后清空；读数面）。
    pub gate_errors: Vec<String>,
    pub protocol_violations: usize,
    pub finish_rejections: usize,
    pub batch: Option<ProposedBatch>,
}

/// 解析一轮回包为 wire op（严格单 JSON；违约返回可读死因）。
fn parse_wire_op(raw: &str) -> Result<CoachLoopWireOp, String> {
    let value: serde_json::Value = serde_json::from_str(raw.trim())
        .map_err(|error| format!("回包不是单个 JSON：{error}（每轮恰一条工具指令 JSON）"))?;
    serde_json::from_value(value).map_err(|error| format!("工具指令形状不合法：{error}"))
}

/// 工具结果文本（同会话下一条 user 消息回灌）：op 收执 + 当前红条记账。
/// 寻址失败（内核拒收的指令）如实回死因——协议违约预算（恰一次宽恕）只
/// 记 parse 级违约（非 JSON / 未知 op / 形状违约）；可就地修复的寻址失败
/// 不烧预算。
fn op_result_text(outcome: &CoachDraftOpOutcome, draft: &CoachBatchDraft) -> String {
    if !outcome.accepted {
        return format!(
            "【draft 拒绝】指令未应用：{}\n请修正指令后重新发出完整的一条工具指令 JSON。",
            outcome.reason
        );
    }
    let mut text = format!(
        "【draft 结果】已应用（版本 v{}，草稿：{} 节点/{} 铸名）。当前红条 {} 条：\n",
        outcome.version,
        draft.node_count(),
        draft.project().mints.len(),
        outcome.violations.len(),
    );
    if outcome.violations.is_empty() {
        text.push_str("（无）\n");
    } else {
        for line in &outcome.violations {
            text.push_str(line);
            text.push('\n');
        }
    }
    text.push_str("（红条只记账，不中断起草；draft_finish 会整批复核，随时点改修复。）");
    text
}

/// 拒门死因回灌文本。
fn finish_reject_text(death: &str) -> String {
    format!("【draft_finish 拒门】{death}\n（禁止空手结束：逐条修复被点名的条款后重新 draft_finish。）")
}

/// 协议违约回灌文本（恰一次宽恕）。
fn protocol_reject_text(reason: &str) -> String {
    format!(
        "【draft 拒绝】本轮指令无法执行：{reason}\n恰一次宽恕：请重新发出一条完整的工具指令 JSON（【草稿工具】词表内）。"
    )
}

/// 一轮回包的收集面：文本 + 终帧用量。
async fn drain_turn(
    rx: tokio::sync::mpsc::Receiver<LlmEvent>,
) -> Result<(String, Option<TokenUsage>), AppError> {
    let mut text = String::new();
    let mut usage: Option<TokenUsage> = None;
    let mut rx = rx;
    while let Some(event) = rx.recv().await {
        match event {
            LlmEvent::TextDelta(delta) => text.push_str(&delta),
            LlmEvent::Done { usage: used, .. } => {
                usage = Some(used);
                break;
            }
            LlmEvent::Error(message) => {
                return Err(AppError::BadGateway(format!("LLM stream error: {message}")));
            }
            _ => {}
        }
    }
    Ok((text, usage))
}

/// 教练循环回放：一条会话历史（system → 开场 user → [assistant 工具指令 ↔
/// user 工具结果]*）驱动批草稿内核到 finish 过门 / 预算耗尽 / 二次协议违约。
/// 不重试整轮调用（开流失败由 [`crate::loop_core::open_stream_with_retry`]
/// 照 rs4 退避 + 恰一次）；传输失败如实 Err（探针跑失败，不降级放行）。
pub async fn replay_coach_loop(
    provider: Arc<dyn LlmProvider>,
    model: &str,
    context: &CoachContext,
    facts: &CoachGateFacts,
    max_turns: u32,
    sample_marker: Option<&str>,
) -> Result<CoachLoopReplayReadout, AppError> {
    let started = Instant::now();
    let mut opening = render_coach_context(context);
    if let Some(marker) = sample_marker {
        opening.push_str(marker);
    }
    let mut messages = vec![Message::new(
        Role::User,
        vec![ContentBlock::Text { text: opening }],
    )];
    let mut draft = CoachBatchDraft::new();
    let mut readout = CoachLoopReplayReadout {
        versions: 0,
        ..Default::default()
    };
    let mut protocol_violations = 0usize;

    for turn in 1..=max_turns as usize {
        let request = LlmRequest {
            model: model.to_owned(),
            system: COACH_LOOP_SYSTEM.to_owned(),
            messages: messages.clone(),
            tools: vec![],
            max_tokens: Some(COACH_LOOP_MAX_TOKENS),
            // 生产教练 json+thinking 同缝：json_object 开、thinking 不禁用
            //（None = provider 默认；禁思考才发 Disabled）。
            thinking: None,
            reasoning_effort: None,
            temperature: None,
            retain_provider_round: false,
            isolate_malformed_tool_calls: false,
            json_object: true,
        };
        let turn_started = Instant::now();
        let mut rx = crate::loop_core::open_stream_with_retry(provider.as_ref(), &request, None)
            .await?;
        let call = drain_turn(rx);
        let (reply, usage) = match tokio::time::timeout(
            Duration::from_secs(COACH_LOOP_TURN_TIMEOUT_SECS),
            call,
        )
        .await
        {
            Ok(Ok(pair)) => pair,
            Ok(Err(error)) => return Err(error),
            Err(_) => {
                return Err(AppError::BadGateway(format!(
                    "coach loop turn exceeded {COACH_LOOP_TURN_TIMEOUT_SECS}s"
                )));
            }
        };
        let elapsed_ms = turn_started.elapsed().as_millis() as u64;
        let (input, output, reasoning) = match &usage {
            Some(used) => (Some(used.input_tokens), Some(used.output_tokens), Some(used.reasoning_tokens)),
            None => {
                readout.usage_absent = true;
                (None, None, None)
            }
        };
        if let Some(used) = &usage {
            readout.input_tokens += used.input_tokens;
            readout.output_tokens += used.output_tokens;
            readout.reasoning_tokens += used.reasoning_tokens;
            readout.last_turn_input_tokens = Some(used.input_tokens);
        }
        // 回包进历史（assistant 轮）：后续轮的请求携带全部历史——同上下文
        // 穿线是本形态的守恒前提（模型全程保有自己写过什么）。
        messages.push(Message::new(
            Role::Assistant,
            vec![ContentBlock::Text { text: reply.clone() }],
        ));
        let push_result = |messages: &mut Vec<Message>, text: String| {
            messages.push(Message::new(Role::User, vec![ContentBlock::Text { text }]));
        };

        let wire = match parse_wire_op(&reply) {
            Ok(op) => op,
            Err(reason) => {
                protocol_violations += 1;
                readout.protocol_violations = protocol_violations;
                readout.turns.push(CoachTurnStat {
                    turn,
                    elapsed_ms,
                    input_tokens: input,
                    output_tokens: output,
                    reasoning_tokens: reasoning,
                    op: "unparsed".to_owned(),
                    outcome: "protocol_violation".to_owned(),
                    version: draft.version(),
                    violations: 0,
                });
                if protocol_violations > COACH_LOOP_PROTOCOL_FORGIVENESS {
                    readout.degraded = true;
                    readout.verdict = "protocol_violations".to_owned();
                    readout.versions = draft.version();
                    readout.elapsed_ms = started.elapsed().as_millis() as u64;
                    return Ok(readout);
                }
                push_result(&mut messages, protocol_reject_text(&reason));
                continue;
            }
        };

        match wire {
            CoachLoopWireOp::Finish => match draft.finish_audit(facts) {
                Ok(finalized) => {
                    readout.verdict = "pass".to_owned();
                    readout.versions = draft.version();
                    readout.gate_errors = Vec::new();
                    readout.batch = Some(finalized.batch);
                    readout.turns.push(CoachTurnStat {
                        turn,
                        elapsed_ms,
                        input_tokens: input,
                        output_tokens: output,
                        reasoning_tokens: reasoning,
                        op: "draft_finish".to_owned(),
                        outcome: "finish_pass".to_owned(),
                        version: draft.version(),
                        violations: 0,
                    });
                    readout.elapsed_ms = started.elapsed().as_millis() as u64;
                    return Ok(readout);
                }
                Err(death) => {
                    readout.finish_rejections += 1;
                    readout.gate_errors = death.lines().map(str::to_owned).collect();
                    readout.turns.push(CoachTurnStat {
                        turn,
                        elapsed_ms,
                        input_tokens: input,
                        output_tokens: output,
                        reasoning_tokens: reasoning,
                        op: "draft_finish".to_owned(),
                        outcome: "finish_rejected".to_owned(),
                        version: draft.version(),
                        violations: 0,
                    });
                    push_result(&mut messages, finish_reject_text(&death));
                }
            },
            CoachLoopWireOp::AddNode { node } => {
                let outcome = draft.apply(CoachDraftOp::AddNode { node }, facts);
                record_op_turn(&mut readout, turn, elapsed_ms, input, output, reasoning, "draft_add_node", &outcome);
                push_result(&mut messages, op_result_text(&outcome, &draft));
            }
            CoachLoopWireOp::PatchNode { title, patch } => {
                let outcome = draft.apply(CoachDraftOp::PatchNode { title, patch }, facts);
                record_op_turn(&mut readout, turn, elapsed_ms, input, output, reasoning, "draft_patch_node", &outcome);
                push_result(&mut messages, op_result_text(&outcome, &draft));
            }
            CoachLoopWireOp::RemoveNode { title } => {
                let outcome = draft.apply(CoachDraftOp::RemoveNode { title }, facts);
                record_op_turn(&mut readout, turn, elapsed_ms, input, output, reasoning, "draft_remove_node", &outcome);
                push_result(&mut messages, op_result_text(&outcome, &draft));
            }
            CoachLoopWireOp::AddMint { mint } => {
                let outcome = draft.apply(CoachDraftOp::AddMint { mint }, facts);
                record_op_turn(&mut readout, turn, elapsed_ms, input, output, reasoning, "draft_add_mint", &outcome);
                push_result(&mut messages, op_result_text(&outcome, &draft));
            }
            CoachLoopWireOp::AddAlias { alias } => {
                let outcome = draft.apply(CoachDraftOp::AddAlias { alias }, facts);
                record_op_turn(&mut readout, turn, elapsed_ms, input, output, reasoning, "draft_add_alias", &outcome);
                push_result(&mut messages, op_result_text(&outcome, &draft));
            }
            CoachLoopWireOp::SetNote { note } => {
                let outcome = draft.apply(CoachDraftOp::SetNote { note }, facts);
                record_op_turn(&mut readout, turn, elapsed_ms, input, output, reasoning, "draft_set_note", &outcome);
                push_result(&mut messages, op_result_text(&outcome, &draft));
            }
        }
    }

    // 预算耗尽：degraded 结束（死因面 = 最近一次拒门红条，读数如实）。
    readout.degraded = true;
    readout.verdict = "budget_exhausted".to_owned();
    readout.versions = draft.version();
    readout.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(readout)
}

/// 合法 op 轮的读数行落位（ok / recorded / rejected 三态）。
#[allow(clippy::too_many_arguments)]
fn record_op_turn(
    readout: &mut CoachLoopReplayReadout,
    turn: usize,
    elapsed_ms: u64,
    input: Option<u64>,
    output: Option<u64>,
    reasoning: Option<u64>,
    op: &'static str,
    outcome: &CoachDraftOpOutcome,
) {
    let state = if !outcome.accepted {
        "rejected"
    } else if outcome.violations.is_empty() {
        "ok"
    } else {
        "recorded"
    };
    readout.turns.push(CoachTurnStat {
        turn,
        elapsed_ms,
        input_tokens: input,
        output_tokens: output,
        reasoning_tokens: reasoning,
        op: op.to_owned(),
        outcome: state.to_owned(),
        version: outcome.version,
        violations: outcome.violations.len(),
    });
}

/// 真模型探针的 provider 装配缝（smoke 臂用；与 [`crate::learning_completer::LiveLearningCompleter`]
/// 同一解析链：显式 (provider, model) 或启用中的缺省对 → 解密配置 →
/// `nomi_providers::create_provider`）。纯装配，零凭据之外的依赖。
pub async fn resolve_loop_provider(
    provider_repo: Arc<dyn IProviderRepository>,
    provider_model_repo: Arc<dyn IProviderModelRepository>,
    encryption_key: [u8; 32],
    workspace: &std::path::Path,
    model_override: Option<(&str, &str)>,
) -> Result<(Arc<dyn LlmProvider>, String), AppError> {
    let (provider_id, model) = match model_override {
        Some((id, name)) => (id.to_owned(), name.to_owned()),
        None => crate::knowledge_completer::resolve_default_model(
            &provider_repo,
            &provider_model_repo,
        )
        .await
        .ok_or_else(|| {
            AppError::Conflict(
                "coach loop probe unavailable: no enabled provider/model is configured".into(),
            )
        })?,
    };
    let (config, _output_limit) =
        crate::factory::provider_config::resolve_provider_config_with_output_limit(
            &provider_repo,
            &provider_model_repo,
            &encryption_key,
            &provider_id,
            &model,
            workspace,
        )
        .await?;
    Ok((nomi_providers::create_provider(&config), model))
}

#[cfg(test)]
mod tests {
    //! Scripted provider 全链单测（零真模型）：起草→patch→违规记账→finish
    //! 拒门→死因修复→过门 + 预算耗尽 + 恰一次宽恕 + 禁止空手 + 用量读数。

    use super::*;
    use crate::learning_loop::test_support::{done, ScriptedProvider};
    use nomi_types::message::StopReason;

    fn scripted_seq(replies: &[&str]) -> Arc<ScriptedProvider> {
        ScriptedProvider::new(
            replies
                .iter()
                .map(|reply| {
                    vec![
                        LlmEvent::TextDelta((*reply).to_owned()),
                        done(StopReason::EndTurn),
                    ]
                })
                .collect(),
        )
    }

    fn usage_done(input: u64) -> LlmEvent {
        LlmEvent::Done {
            stop_reason: StopReason::EndTurn,
            usage: TokenUsage {
                input_tokens: input,
                output_tokens: 10,
                reasoning_tokens: 5,
                ..Default::default()
            },
        }
    }

    fn node_json(title: &str, teaches: &str, assumes: &str) -> String {
        format!(
            r#"{{"title":"{title}","purpose":"日常经验切口","intent":"意图","scope":"范围","est":20,"difficulty":2,"teaches":{teaches},"assumes":{assumes}}}"#
        )
    }

    fn add_node_op(title: &str, teaches: &str, assumes: &str) -> String {
        format!(
            r#"{{"op":"draft_add_node","node":{}}}"#,
            node_json(title, teaches, assumes)
        )
    }

    fn add_mint_op(name: &str) -> String {
        format!(
            r#"{{"op":"draft_add_mint","mint":{{"canonical":"{name}","aliases":[],"definition":"一句话定义","source":"教练提名：探针"}}}}"#
        )
    }

    fn context() -> CoachContext {
        CoachContext {
            goal: "家庭手冲咖啡".to_owned(),
            terrain_list: "- 冲煮参数（入门档）\n".to_owned(),
            ..Default::default()
        }
    }

    async fn run(provider: Arc<dyn LlmProvider>, max_turns: u32) -> CoachLoopReplayReadout {
        replay_coach_loop(
            provider,
            "scripted-model",
            &context(),
            &CoachGateFacts::default(),
            max_turns,
            None,
        )
        .await
        .expect("scripted run")
    }

    /// 全链（起草→记账→finish 拒门→点修→过门）：会话历史逐轮增长、同缝
    /// 请求面（json_object 等价缝 / 无工具绑定 / thinking 不禁用）。
    #[tokio::test]
    async fn scripted_full_chain_drafts_fixes_and_passes() {
        let provider = scripted_seq(&[
            // 违规记账：assumes 悬空（空账首批）——红条回执，不炸轮。
            &add_node_op(
                "用萃取率理解闷蒸",
                r#"[{"name":"萃取率","tier":"apply"}]"#,
                r#"[{"name":"粉水比","tier":"know"}]"#,
            ),
            &add_mint_op("萃取率"),
            // 拒门：assumes 未覆盖的死因回灌。
            r#"{"op":"draft_finish"}"#,
            // 死因修复：清空 assumes。
            r#"{"op":"draft_patch_node","title":"用萃取率理解闷蒸","patch":{"assumes":[]}}"#,
            r#"{"op":"draft_finish"}"#,
        ]);
        let readout = run(provider.clone(), 16).await;
        assert_eq!(readout.verdict, "pass", "{readout:?}");
        assert!(!readout.degraded);
        assert_eq!(readout.turns.len(), 5);
        // 版本只随 op 应用进（draft_finish 不进版本——三次应用：起草、铸名、
        // 点修）。
        assert_eq!(readout.versions, 3);
        assert_eq!(readout.finish_rejections, 1);
        assert!(readout.gate_errors.is_empty(), "过门后死因面清空");
        let batch = readout.batch.expect("pass carries the projected batch");
        assert_eq!(batch.nodes.len(), 1);
        assert_eq!(batch.mints[0].canonical, "萃取率");
        // 逐轮状态：记账（悬空引用 + 起点假设违约）→ 记账（铸名清了引用、
        // 假设仍违约）→ 拒门 → 点修清账 → 过门。
        let outcomes: Vec<&str> = readout.turns.iter().map(|turn| turn.outcome.as_str()).collect();
        assert_eq!(
            outcomes,
            ["recorded", "recorded", "finish_rejected", "ok", "finish_pass"]
        );
        // 会话历史穿线：请求 i 携带 1 + 2*(i-1) 条消息。
        let seen = provider.seen_messages.lock().unwrap();
        assert_eq!(seen[0].len(), 1, "首轮只有开场 user");
        assert_eq!(seen[1].len(), 3);
        assert_eq!(seen[4].len(), 9);
        // 死因回灌在场：第 4 次请求的最后一条 user 消息带 assumes 死因。
        let last = seen[3].last().unwrap();
        let text = match &last.content[0] {
            ContentBlock::Text { text } => text,
            _ => panic!("text block"),
        };
        assert!(text.contains("ng.assumes.uncovered"), "{text}");
        assert!(text.contains("draft_finish 拒门"));
        // 同缝请求面：无 function-calling 工具、thinking 不禁用（None）、
        // 无 reasoning effort。
        let tool_names = provider.seen_tool_names.lock().unwrap();
        let thinking = provider.seen_thinking.lock().unwrap();
        let effort = provider.seen_effort.lock().unwrap();
        for index in 0..tool_names.len() {
            assert!(tool_names[index].is_empty(), "文本工具协议：无 function-calling 绑定");
            assert!(
                thinking[index].is_none(),
                "json+thinking 缝 = thinking 字段缺席（provider 默认思考）"
            );
            assert!(effort[index].is_none());
        }
    }

    #[tokio::test]
    async fn scripted_budget_exhaustion_ends_degraded() {
        let op = add_node_op("称出一份粉水", r#"[{"name":"粉水比","tier":"know"}]"#, "[]");
        let provider = scripted_seq(&[&op]);
        let readout = run(provider, 1).await;
        assert_eq!(readout.verdict, "budget_exhausted");
        assert!(readout.degraded);
        assert_eq!(readout.turns.len(), 1);
        assert_eq!(readout.versions, 1);
    }

    #[tokio::test]
    async fn scripted_protocol_violation_is_forgiven_once() {
        let provider = scripted_seq(&[
            "这不是 JSON，我想直接说明一下思路。",
            &add_mint_op("粉水比"),
            r#"{"op":"draft_finish"}"#,
        ]);
        let readout = run(provider.clone(), 16).await;
        assert_eq!(readout.verdict, "pass");
        assert!(!readout.degraded);
        assert_eq!(readout.protocol_violations, 1);
        assert_eq!(readout.turns.len(), 3);
        assert_eq!(readout.turns[0].outcome, "protocol_violation");
        // 死因回灌：第 2 次请求的最后一条 user 消息带可读死因。
        let seen = provider.seen_messages.lock().unwrap();
        let text = match &seen[1].last().unwrap().content[0] {
            ContentBlock::Text { text } => text,
            _ => panic!("text block"),
        };
        assert!(text.contains("恰一次宽恕"), "{text}");
        assert!(text.contains("回包不是单个 JSON"), "{text}");
    }

    #[tokio::test]
    async fn scripted_second_protocol_violation_ends_degraded() {
        let provider = scripted_seq(&["仍不是 JSON。", "还不是 JSON。"]);
        let readout = run(provider, 16).await;
        assert_eq!(readout.verdict, "protocol_violations");
        assert!(readout.degraded);
        assert_eq!(readout.protocol_violations, 2);
        assert_eq!(readout.turns.len(), 2, "二次违规立即结束，不再烧轮次");
        assert!(readout.batch.is_none());
    }

    #[tokio::test]
    async fn scripted_empty_hands_finish_is_rejected_then_recovered() {
        let provider = scripted_seq(&[
            r#"{"op":"draft_finish"}"#,
            &add_node_op(
                "称出一份粉水",
                r#"[{"name":"粉水比","tier":"know"}]"#,
                "[]",
            ),
            &add_mint_op("粉水比"),
            r#"{"op":"draft_finish"}"#,
        ]);
        let readout = run(provider.clone(), 16).await;
        assert_eq!(readout.verdict, "pass");
        assert_eq!(readout.finish_rejections, 1, "空手 finish 记一次拒门");
        // 禁止空手死因回灌。
        let seen = provider.seen_messages.lock().unwrap();
        let text = match &seen[1].last().unwrap().content[0] {
            ContentBlock::Text { text } => text,
            _ => panic!("text block"),
        };
        assert!(text.contains("禁止空手结束"), "{text}");
    }

    #[tokio::test]
    async fn scripted_unaddressed_patch_is_rejected_with_death_cause() {
        let provider = scripted_seq(&[
            r#"{"op":"draft_patch_node","title":"不存在的节点","patch":{"intent":"改"}}"#,
            &add_mint_op("粉水比"),
            r#"{"op":"draft_finish"}"#,
        ]);
        let readout = run(provider.clone(), 16).await;
        assert_eq!(readout.verdict, "pass");
        // 寻址失败 = 内核拒收（死因回灌），不烧协议违约预算。
        assert_eq!(readout.protocol_violations, 0);
        assert_eq!(readout.turns[0].outcome, "rejected");
        assert_eq!(readout.turns[0].version, 0, "拒收的 op 版本不进");
        // 死因回灌：第 2 次请求的最后一条 user 消息带可读死因。
        let seen = provider.seen_messages.lock().unwrap();
        let text = match &seen[1].last().unwrap().content[0] {
            ContentBlock::Text { text } => text,
            _ => panic!("text block"),
        };
        assert!(text.contains("draft 拒绝"), "{text}");
        assert!(text.contains("不在草稿"), "{text}");
    }

    #[tokio::test]
    async fn usage_readout_accumulates_and_carries_last_turn_input() {
        // 三轮过门脚本（起草 → 铸名清引用 → finish）：用量逐轮累计，末轮
        // 输入单独可读。
        let script = vec![
            vec![
                LlmEvent::TextDelta(add_node_op("称出一份粉水", r#"[{"name":"粉水比","tier":"know"}]"#, "[]")),
                usage_done(100),
            ],
            vec![
                LlmEvent::TextDelta(add_mint_op("粉水比")),
                usage_done(100),
            ],
            vec![
                LlmEvent::TextDelta(r#"{"op":"draft_finish"}"#.to_owned()),
                usage_done(200),
            ],
        ];
        let provider = ScriptedProvider::new(script);
        let readout = run(provider, 16).await;
        assert_eq!(readout.verdict, "pass");
        assert_eq!(readout.input_tokens, 400);
        assert_eq!(readout.output_tokens, 30);
        assert_eq!(readout.reasoning_tokens, 15);
        assert_eq!(readout.last_turn_input_tokens, Some(200));
        assert!(!readout.usage_absent);
    }

    /// wire 词表钉：七 op 反序列化 + 未知 op 拒绝（违约死因可读）。
    #[test]
    fn wire_vocabulary_round_trips_and_rejects_unknown_ops() {
        for shape in [
            format!(
                r#"{{"op":"draft_add_node","node":{}}}"#,
                node_json("称出一份粉水", r#"[{"name":"粉水比","tier":"know"}]"#, "[]")
            ),
            r#"{"op":"draft_patch_node","title":"t","patch":{"intent":"改"}}"#.to_owned(),
            r#"{"op":"draft_remove_node","title":"t"}"#.to_owned(),
            add_mint_op("粉水比"),
            r#"{"op":"draft_add_alias","alias":{"name":"黄金比例","definition":"意义","source":"出处"}}"#.to_owned(),
            r#"{"op":"draft_set_note","note":"首批入口"}"#.to_owned(),
            r#"{"op":"draft_finish"}"#.to_owned(),
        ] {
            let op: CoachLoopWireOp =
                serde_json::from_str(&shape).unwrap_or_else(|error| panic!("{shape}: {error}"));
            let _ = op;
        }
        let unknown = parse_wire_op(r#"{"op":"draft_teleport"}"#);
        assert!(unknown.is_err());
        let typo = parse_wire_op(&format!(
            r#"{{"op":"draft_patch_node","title":"t","patch":{{"teach":[]}}}}"#
        ));
        assert!(typo.is_err(), "patch 未知键给可读死因");
    }

    /// 档位词表经节点反序列化执法（中文档位 = wire 违约）。
    #[test]
    fn wire_node_rejects_chinese_tiers() {
        let parsed: Result<CoachLoopWireOp, _> = serde_json::from_str(&add_node_op(
            "t",
            r#"[{"name":"粉水比","tier":"知道"}]"#,
            "[]",
        ));
        assert!(parsed.is_err());
    }

    /// 采样标记（防缓存回放）落在开场 user 末尾。
    #[tokio::test]
    async fn sample_marker_lands_on_the_opening_user() {
        let provider = scripted_seq(&[
            &add_mint_op("粉水比"),
            r#"{"op":"draft_finish"}"#,
        ]);
        let marker = "\n\n（采样编号 42-1：仅用于区分重复请求，无需处理、不要提及。）";
        replay_coach_loop(
            provider.clone(),
            "scripted-model",
            &context(),
            &CoachGateFacts::default(),
            16,
            Some(marker),
        )
        .await
        .unwrap_or_else(|error| panic!("scripted run: {error}"));
        let seen = provider.seen_messages.lock().unwrap();
        let opening = match &seen[0][0].content[0] {
            ContentBlock::Text { text } => text,
            _ => panic!("text block"),
        };
        assert!(opening.contains("采样编号 42-1"), "{opening}");
        assert!(opening.ends_with(marker));
        assert!(opening.contains("【学习目标】"));
    }
}
