//! 同上下文评审循环回放缝（la1 R-b，纯探针）：`nomifun-app` 够不着 learning
//! 内核的循环（[`LearningCompleter`](nomifun_learning::LearningCompleter) 是
//! 单发），循环落在本 crate——依赖方向已成立（learning_completer 即证），
//! 循环外壳同住此处（learning_loop / one_shot 先例）。
//!
//! 形态：一条会话历史的手工穿线——system（[`nomifun_learning::REVIEW_LOOP_SYSTEM`]）
//! → user（[`nomifun_learning::DraftKernel::opening_user`]，生产评审 user 同
//! 形状）→ 模型回单个 JSON 指令 → 草稿内核机械核 → 工具结果作为同一会话的
//! 下一条 user 消息回灌（[`LlmProvider::stream`] 直驱，learning_loop 的
//! provider 直驱形态；thinking ON、json 缝、600s 超时与生产评审调用同缝）。
//! 不做 function-calling 协议绑定（one_shot 的文本工具协议形态：指令即
//! 回包文本）。
//!
//! 纪律（票面 R-b）：不重试整轮调用——传输失败照 rs4 退避 + 恰一次；非法
//! op / 非法 JSON 记协议违规并回灌死因，恰一次宽恕、二次违规记 degraded
//! 结束（r01 死因重试纪律）；finish 拒门死因回灌继续轮（预算内）；预算耗
//! 尽 degraded 结束。零凭据依赖（provider 由调用方注入——smoke 臂
//! [`resolve_loop_provider`] / 测试 Scripted）、零 DB、零生产路径改动。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nomi_providers::{LlmProvider, ProviderError, create_provider};
use nomi_types::llm::{LlmEvent, LlmRequest, ThinkingConfig};
use nomi_types::message::{ContentBlock, Message, Role, TokenUsage};
use nomifun_common::AppError;
use nomifun_db::{IProviderModelRepository, IProviderRepository};
use tokio::sync::mpsc;

use crate::factory::provider_config::resolve_provider_config;

/// 每轮输出上限：`nomifun-learning` generation::CONCEPT_REVIEW_MAX_TOKENS
/// （16384）的跨 crate 同值镜像——thinking 与 JSON 回包共享该天花板（生产
/// 评审同缝）；单源在 learning（pub(crate)），本镜像由本注释维护。
const REVIEW_LOOP_MAX_TOKENS: u32 = 16384;

/// 每轮墙钟上限（生产评审调用同缝）：`nomifun-learning`
/// generation::COACH_CALL_TIMEOUT_SECS（600s）的跨 crate 同值镜像——单源在
/// learning（pub(crate)），本镜像由本注释维护。
const REVIEW_LOOP_TIMEOUT_SECS: u64 = 600;

/// 传输重试退避（rs4）：SSE 掉线等传输故障多为瞬时，0s 瞬时重发大概率撞
/// 同一故障。cfg(test) 置 0——Scripted 测试零减速；生产恒 1.5s（编译期
/// 断言锁 >0，learning 的 REVIEW_TRANSPORT_RETRY_BACKOFF 同款纪律）。
#[cfg(not(test))]
const REVIEW_LOOP_TRANSPORT_BACKOFF: Duration = Duration::from_millis(1500);
#[cfg(test)]
const REVIEW_LOOP_TRANSPORT_BACKOFF: Duration = Duration::ZERO;
#[cfg(not(test))]
const _: () = assert!(
    REVIEW_LOOP_TRANSPORT_BACKOFF.as_nanos() > 0,
    "生产构建传输重试退避必须为正"
);

/// 一轮循环的读数（la1 R-b）：op 名 + op 结果 + 该轮耗时与三类 token
/// （逐轮 usage 从 LlmEvent::Done 汇总；providers 不回传 usage = 全零，
/// 如实落数不造数）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnStat {
    pub elapsed_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    /// 该轮指令的 wire op 名（协议违规轮 = "nonjson" / "badop"）。
    pub op: String,
    /// 该轮拿到合法指令（协议违规 = false；finish 拒门仍算 ok——指令合法，
    /// 是门拦了它）。
    pub op_ok: bool,
}

/// 整跑合计（la1 R-b）：`last_turn_in` = 末轮输入 tokens——同上下文累积
/// 观测项（map §四.3：N 轮后上下文随历史增长，击穿预算时 u06 压缩兜底）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TotalStat {
    pub calls: usize,
    pub elapsed_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub last_turn_in: u64,
}

/// 单样本读数（la1 R-b）：逐轮明细 + TOTAL + 结论。`final_draft` = finish
/// 过门产物（拒门 / 预算耗尽 = None）；`final_version` = 内核版本数（smoke
/// 臂 versions= 读数）；`draft_conservation` = 守恒账（已接受键数, 被成功
/// patch 改写次数）——CONSERVATION draft=0 期望的读数源。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoopReplayReadout {
    pub turns: Vec<TurnStat>,
    pub total: TotalStat,
    pub final_verdict: String,
    pub degraded: bool,
    pub final_draft: Option<nomifun_learning::DraftFinal>,
    pub final_version: u64,
    pub draft_conservation: (usize, usize),
}

/// 同上下文评审循环（la1 R-b 票面签名）：`max_turns` 初值 12（map §四.2，
/// 常量可调）。`model_override` = (provider id, model 名)；None 时 model 字段
/// 以空串发出（live 调用方——smoke 臂——恒给 Some；None 仅供脚本假件）。
pub async fn replay_review_loop(
    provider: &dyn LlmProvider,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    batch: &nomifun_learning::ProposedBatch,
    context: &nomifun_learning::CoachContext,
    known_names: &[String],
    max_turns: u32,
) -> Result<LoopReplayReadout, AppError> {
    // 机械核装配单源：已知域/点名清单按真实 context 同源推导（u04 课程语境
    // 词随 goal 进已知面——生产评审已知面同缝）。
    let kernel = nomifun_learning::DraftKernel::assemble(batch, context, known_names)?;
    let opening_user = kernel.opening_user().to_owned();
    run_review_loop(
        provider,
        model_override,
        batch,
        kernel,
        &opening_user,
        max_turns,
    )
    .await
}

/// 档案回放变体（la1 R-c）：`raw_user` 逐字节作为开场 user（档案里当时评审
/// 实际收到的 user 原文——rs10/T1 探针「原样重发」同律），机械核输入仍由
/// [`nomifun_learning::DraftKernel`] 按批 + 已知面同源装配。system 恒取
/// [`nomifun_learning::REVIEW_LOOP_SYSTEM`]（探针不提供覆盖面）。
pub async fn replay_review_loop_with_raw_user(
    provider: &dyn LlmProvider,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    batch: &nomifun_learning::ProposedBatch,
    raw_user: &str,
    known_names: &[String],
    max_turns: u32,
) -> Result<LoopReplayReadout, AppError> {
    // 机械核装配面：context 用空 CoachContext（课程语境词面 = off 臂空表，
    // 与档案回放的已知面由调用方经 known_names 注入同律——rs10 臂的 row.known
    // 已含 grounded/taught 面）。
    let kernel = nomifun_learning::DraftKernel::assemble(
        batch,
        &nomifun_learning::CoachContext::default(),
        known_names,
    )?;
    run_review_loop(provider, model_override, batch, kernel, raw_user, max_turns).await
}

/// 循环本体（两条入口共用）：`opening_user` 由入口装配（票面签名 = kernel
/// 渲染的生产评审形状；档案回放 = raw_user 逐字节），机械核统一走传入的
/// `kernel`（装配一次，两个入口各按自己的 context 面）。
async fn run_review_loop(
    provider: &dyn LlmProvider,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    batch: &nomifun_learning::ProposedBatch,
    kernel: nomifun_learning::DraftKernel,
    opening_user: &str,
    max_turns: u32,
) -> Result<LoopReplayReadout, AppError> {
    let mut draft = nomifun_learning::ReviewDraft::new(batch);
    let system = nomifun_learning::REVIEW_LOOP_SYSTEM;
    let model = model_override
        .map(|(_, model)| model.to_owned())
        .unwrap_or_default();

    // 会话历史（手工穿线）：u0 = 开场 user（票面签名 = 生产评审形状；档案
    // 回放 = raw_user 逐字节）。
    let mut messages = vec![text_message(Role::User, opening_user)];
    let mut readout = LoopReplayReadout::default();
    let mut protocol_violations = 0usize;

    for _turn in 0..max_turns {
        let request = LlmRequest {
            model: model.clone(),
            system: system.to_owned(),
            messages: messages.clone(),
            tools: vec![],
            max_tokens: Some(REVIEW_LOOP_MAX_TOKENS),
            // thinking Disabled（la1 矩阵法证勘误：AIPC flash 对全新 draft 协议
            // 提示词会深挖思考、把 16384 输出预算整个烧在 reasoning_content 上
            // 且 content 零字符——15 链 7 条 degraded 的根因；side-task JSON
            // 关 thinking 是 completer 自载先例）+ json 缝（json_object: true）。
            thinking: Some(ThinkingConfig::Disabled),
            reasoning_effort: None,
            temperature: None,
            retain_provider_round: false,
            isolate_malformed_tool_calls: false,
            json_object: true,
        };
        let started = Instant::now();
        // 每轮调用（含传输恰一次重发）包在生产同缝的 600s 墙钟里。
        let call = tokio::time::timeout(
            Duration::from_secs(REVIEW_LOOP_TIMEOUT_SECS),
            call_with_one_transport_retry(provider, &request),
        )
        .await;
        let (reply_text, usage) = match call {
            Ok(Ok(pair)) => pair,
            Ok(Err(error)) => {
                // 传输两连败：degraded 结束（r01 保守放行的探针镜像——读数
                // 如实；失败尝试不记轮——没有回包可记）。
                tracing::warn!(%error, "review loop transport failed twice — degrading");
                readout.degraded = true;
                return Ok(finalize(readout, &draft));
            }
            Err(_) => {
                tracing::warn!(
                    timeout_secs = REVIEW_LOOP_TIMEOUT_SECS,
                    "review loop turn timed out — degrading"
                );
                readout.degraded = true;
                return Ok(finalize(readout, &draft));
            }
        };
        let elapsed_ms = started.elapsed().as_millis() as u64;
        readout.total.calls += 1;
        readout.total.elapsed_ms += elapsed_ms;
        readout.total.input_tokens += usage.input_tokens;
        readout.total.output_tokens += usage.output_tokens;
        readout.total.reasoning_tokens += usage.reasoning_tokens;
        readout.total.last_turn_in = usage.input_tokens;

        // 历史穿线：模型回包原文（含非法形状）逐字进 assistant 轮。
        messages.push(text_message(Role::Assistant, &reply_text));

        // 协议解析（严格单对象；围栏宽容面与探针 parse_reply_value 同款）。
        let instruction = parse_reply_object(&reply_text);
        match instruction {
            Some(value) if is_finish_instruction(&value) => {
                // draft_finish：过门 → 读数带 DraftFinal；拒门 → 死因回灌
                // 继续轮（预算内）。
                readout.turns.push(TurnStat {
                    elapsed_ms,
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                    reasoning_tokens: usage.reasoning_tokens,
                    op: nomifun_learning::DRAFT_OP_FINISH.to_owned(),
                    op_ok: true,
                });
                let outcome = draft.finish_audit(&kernel);
                messages.push(text_message(
                    Role::User,
                    &finish_tool_result(draft.version(), &outcome),
                ));
                if let Ok(final_draft) = outcome {
                    readout.final_draft = Some(final_draft);
                    readout.final_version = draft.version();
                    readout.draft_conservation = draft.conservation();
                    readout.final_verdict = draft.verdict_word().to_owned();
                    return Ok(readout);
                }
                // 拒门：死因已作为工具结果回灌，继续轮。
                continue;
            }
            Some(value) => match nomifun_learning::DraftOp::from_instruction(&value) {
                Ok(op) => {
                    let result = draft.apply(op, &kernel);
                    readout.turns.push(TurnStat {
                        elapsed_ms,
                        input_tokens: usage.input_tokens,
                        output_tokens: usage.output_tokens,
                        reasoning_tokens: usage.reasoning_tokens,
                        op: result.op.to_owned(),
                        op_ok: true,
                    });
                    messages.push(text_message(
                        Role::User,
                        &draft_tool_result_line(draft.version(), &result),
                    ));
                    continue;
                }
                Err(death) => {
                    protocol_violations += 1;
                    readout.turns.push(TurnStat {
                        elapsed_ms,
                        input_tokens: usage.input_tokens,
                        output_tokens: usage.output_tokens,
                        reasoning_tokens: usage.reasoning_tokens,
                        op: "badop".to_owned(),
                        op_ok: false,
                    });
                    if protocol_violations >= 2 {
                        // 二次协议违规：degraded 结束（恰一次宽恕用尽）。
                        tracing::warn!(%death, "review loop second protocol violation — degrading");
                        readout.degraded = true;
                        return Ok(finalize(readout, &draft));
                    }
                    messages.push(text_message(
                        Role::User,
                        &protocol_violation_notice(&death),
                    ));
                    continue;
                }
            },
            None => {
                protocol_violations += 1;
                readout.turns.push(TurnStat {
                    elapsed_ms,
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                    reasoning_tokens: usage.reasoning_tokens,
                    op: "nonjson".to_owned(),
                    op_ok: false,
                });
                if protocol_violations >= 2 {
                    tracing::warn!("review loop second non-JSON reply — degrading");
                    readout.degraded = true;
                    return Ok(finalize(readout, &draft));
                }
                messages.push(text_message(
                    Role::User,
                    &protocol_violation_notice("回包不是单个 JSON 对象"),
                ));
                continue;
            }
        }
    }

    // 预算耗尽：degraded 结束（读数如实——无过门产物）。
    readout.degraded = true;
    Ok(finalize(readout, &draft))
}

/// 收尾读数：verdict 词与守恒账按内核现值落列（过门路径已先行 return）。
fn finalize(mut readout: LoopReplayReadout, draft: &nomifun_learning::ReviewDraft) -> LoopReplayReadout {
    readout.final_version = draft.version();
    readout.draft_conservation = draft.conservation();
    readout.final_verdict = draft.verdict_word().to_owned();
    readout
}

/// 模型回包 → 严格单 JSON 对象（探针纪律：剥一层代码围栏后整份解析——
/// 生产主路 parse_json_object 的转义修复/截断补全不复制，那些是机器替模型
/// 补的结论）。learning_smoke::parse_reply_value 的跨 crate 同职能镜像。
fn parse_reply_object(raw: &str) -> Option<serde_json::Value> {
    let trimmed = raw.trim();
    let body = if let Some(stripped) = trimmed.strip_prefix("```") {
        let stripped = stripped.trim_start_matches(|ch: char| ch.is_ascii_alphabetic());
        let stripped = stripped.trim_start();
        stripped
            .strip_suffix("```")
            .map(str::trim)
            .unwrap_or_else(|| stripped.trim_end())
    } else {
        trimmed
    };
    serde_json::from_str::<serde_json::Value>(body).ok().filter(|value| value.is_object())
}

fn is_finish_instruction(value: &serde_json::Value) -> bool {
    value.get("op").and_then(serde_json::Value::as_str)
        == Some(nomifun_learning::DRAFT_OP_FINISH)
}

fn text_message(role: Role, text: &str) -> Message {
    Message::new(role, vec![ContentBlock::Text { text: text.to_owned() }])
}

/// 工具结果行（la1 R-b 票面格式）：「【draft 工具结果】op=… 版本=N 已接受=x
/// 违规=[逐条死因]」。违规空表如实写「无」。
fn draft_tool_result_line(version: u64, result: &nomifun_learning::DraftOpResult) -> String {
    let violations = if result.violations.is_empty() {
        "无".to_owned()
    } else {
        result.violations.join("；")
    };
    format!(
        "【draft 工具结果】op={} 版本={version} 已接受={} 违规=[{violations}]",
        result.op, result.accepted,
    )
}

/// finish 的工具结果行：过门 = 通过告示；拒门 = 票面同格式死因 + 重试纪律。
fn finish_tool_result(
    version: u64,
    outcome: &Result<nomifun_learning::DraftFinal, String>,
) -> String {
    match outcome {
        Ok(_) => format!("【draft 工具结果】op=draft_finish 版本={version} 已过门：整份审计通过。"),
        Err(death) => format!(
            "【draft 工具结果】op=draft_finish 版本={version} 已接受=0 违规=[{death}]\n\
             【重试纪律】逐条修复死因后重新 draft_finish；其余裁决保持稳定。"
        ),
    }
}

/// 协议违规回灌（恰一次宽恕的死因话术）。
fn protocol_violation_notice(death: &str) -> String {
    format!(
        "【draft 协议违规】上一轮回包不是合法的 draft 指令：{death}\n\
         恰一次宽恕：请重新输出单个 JSON 指令对象（op + 载荷）；再次违规评审终止（degraded）。"
    )
}

/// 一次轮调用（rs4 传输臂）：stream 打开失败或流内 Error / 无终态 Done =
/// 传输类失败 → 退避后恰一次重发；仍败返回 Err（调用方 degraded）。返回
/// (回包原文, Done usage)。
async fn call_with_one_transport_retry(
    provider: &dyn LlmProvider,
    request: &LlmRequest,
) -> Result<(String, TokenUsage), AppError> {
    let rx = match provider.stream(request).await {
        Ok(rx) => rx,
        Err(_) => {
            tokio::time::sleep(REVIEW_LOOP_TRANSPORT_BACKOFF).await;
            provider
                .stream(request)
                .await
                .map_err(|error| AppError::BadGateway(format!("LLM provider error: {error}")))?
        }
    };
    drain_turn(rx).await
}

/// 流事件 → (文本, usage)：TextDelta 累积、Done 取 usage 终止；流内 Error /
/// 无 Done 终态 = 传输类失败（AppError::BadGateway）。
async fn drain_turn(mut rx: mpsc::Receiver<LlmEvent>) -> Result<(String, TokenUsage), AppError> {
    let mut text = String::new();
    let mut usage = TokenUsage::default();
    let mut saw_done = false;
    while let Some(event) = rx.recv().await {
        match event {
            LlmEvent::TextDelta(delta) => text.push_str(&delta),
            LlmEvent::Done { usage: done_usage, .. } => {
                usage = done_usage;
                saw_done = true;
                break;
            }
            LlmEvent::Error(message) => {
                return Err(AppError::BadGateway(format!("LLM stream error: {message}")));
            }
            _ => {}
        }
    }
    if !saw_done {
        return Err(AppError::BadGateway(
            "LLM stream ended without a terminal Done event".into(),
        ));
    }
    Ok((text, usage))
}

// ── smoke 臂的 provider 装配（la1 R-c）─────────────────────────────────────

/// 为 smoke 臂解析 live provider（OneShotDeps 自解析形态）：凭据来自库行
/// （--provider/--model 或缺省模型由调用方先经 `resolve_default_model` 解出
/// 再传入）。`nomifun-app` 直依赖里没有 nomi-providers（边界：provider 构造
/// 全住本 crate），本构造器是 smoke 臂触达 [`LlmProvider`] 的唯一公开缝。
pub async fn resolve_loop_provider(
    provider_repo: &Arc<dyn IProviderRepository>,
    provider_model_repo: &Arc<dyn IProviderModelRepository>,
    encryption_key: [u8; 32],
    workspace: &std::path::Path,
    provider_id: &str,
    model: &str,
) -> Result<Arc<dyn LlmProvider>, AppError> {
    let config = resolve_provider_config(
        provider_repo,
        provider_model_repo,
        &encryption_key,
        provider_id,
        model,
        workspace,
    )
    .await?;
    Ok(create_provider(&config))
}

/// 采样标记 + 观测档案的 provider 装饰器（la1 R-c；rs10 SampleMarker /
/// ArchivingCompleter 的 provider 直驱跨 crate 同职能双实现——单源意图：
/// 彼处是一次式 complete 接缝，此处是流接缝）。每次 `stream()` 在 system
/// 末尾追加**逐轮递增**的采样标记（同一样本内各轮请求互不相同；跨采样由
/// sample 序号区分——重跑换 run_prefix，同 rs10 防缓存回放纪律），并把每轮
/// 请求/回包落一行 JSONL（ArchivingCompleter 行形状同款：usage 三类 +
/// system/user/response 全文）——loop 轮与单发基线同住 calls.jsonl。
pub struct LoopReplayProbeProvider {
    inner: Arc<dyn LlmProvider>,
    marker_prefix: String,
    turn: std::sync::atomic::AtomicU32,
    archive: Option<Mutex<std::fs::File>>,
}

impl LoopReplayProbeProvider {
    /// 包住 inner：`archive` 缺席 = 不落档（读数面照走）。
    pub fn new(
        inner: Arc<dyn LlmProvider>,
        run_prefix: &str,
        sample: u32,
        archive: Option<std::fs::File>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner,
            marker_prefix: format!("（采样编号 {run_prefix}-{sample}-"),
            turn: std::sync::atomic::AtomicU32::new(0),
            archive: archive.map(Mutex::new),
        })
    }

    fn archive_record(&self, record: serde_json::Value) {
        if let Some(log) = self.archive.as_ref() {
            if let Ok(mut log) = log.lock() {
                use std::io::Write;
                let _ = writeln!(log, "{record}");
                let _ = log.flush();
            }
        }
    }
}

#[async_trait::async_trait]
impl LlmProvider for LoopReplayProbeProvider {
    fn input_tokens_include_cache(&self) -> bool {
        self.inner.input_tokens_include_cache()
    }

    async fn stream(&self, request: &LlmRequest) -> Result<mpsc::Receiver<LlmEvent>, ProviderError> {
        // 逐轮独立采样标记（rs10 纪律）：system 末尾追加，材料面一字不动。
        let turn = self
            .turn
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut request = request.clone();
        request.system = format!(
            "{}{}{}：仅用于区分重复请求，无需处理、不要提及。）",
            request.system, self.marker_prefix, turn
        );
        let started = Instant::now();
        let mut rx = match self.inner.stream(&request).await {
            Ok(rx) => rx,
            Err(error) => {
                self.archive_record(serde_json::json!({
                    "ts": now_ms(),
                    "method": "loop_replay",
                    "ok": false,
                    "elapsed_ms": started.elapsed().as_millis() as u64,
                    "system": request.system,
                    "user": last_user_text(&request),
                    "error": error.to_string(),
                }));
                return Err(error);
            }
        };
        let (tx, out) = mpsc::channel(64);
        let archive_file = self
            .archive
            .as_ref()
            .and_then(|log| log.lock().ok())
            .and_then(|log| log.try_clone().ok());
        let archive_system = request.system.clone();
        let archive_user = last_user_text(&request);
        tokio::spawn(async move {
            let mut text = String::new();
            let mut usage = TokenUsage::default();
            let mut ok = false;
            let mut error: Option<String> = None;
            while let Some(event) = rx.recv().await {
                match &event {
                    LlmEvent::TextDelta(delta) => text.push_str(delta),
                    LlmEvent::Done { usage: done, .. } => {
                        usage = done.clone();
                        ok = true;
                    }
                    LlmEvent::Error(message) => {
                        error = Some(message.clone());
                    }
                    _ => {}
                }
                if tx.send(event).await.is_err() {
                    break;
                }
            }
            if let Some(mut log) = archive_file {
                use std::io::Write;
                let elapsed_ms = started.elapsed().as_millis() as u64;
                let record = if ok {
                    serde_json::json!({
                        "ts": now_ms(),
                        "method": "loop_replay",
                        "ok": true,
                        "elapsed_ms": elapsed_ms,
                        "usage": {
                            "input_tokens": usage.input_tokens,
                            "output_tokens": usage.output_tokens,
                            "reasoning_tokens": usage.reasoning_tokens,
                        },
                        "system": archive_system,
                        "user": archive_user,
                        "response": text,
                    })
                } else {
                    serde_json::json!({
                        "ts": now_ms(),
                        "method": "loop_replay",
                        "ok": false,
                        "elapsed_ms": elapsed_ms,
                        "system": archive_system,
                        "user": archive_user,
                        "error": error.unwrap_or_else(|| "stream ended without Done".into()),
                    })
                };
                let _ = writeln!(log, "{record}");
                let _ = log.flush();
            }
        });
        Ok(out)
    }
}

fn last_user_text(request: &LlmRequest) -> String {
    request
        .messages
        .last()
        .map(|message| {
            message
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// Scripted 假件（la1 循环缝与 smoke 臂测试共用）：按调用序弹出预置事件流，
/// 捕获每次请求的 messages / system / model / thinking / json_object；可注入
/// 开流失败（LIFO，发生在记录与脚本消费之前——传输臂测试面）。本 crate 单测
/// 经 `cfg(test)` 取用；`nomifun-app` 的 smoke 臂测试经 test-support 门跨 crate
/// 取用（MockAgentRuntime 同门的集成测试逃生口）。
#[cfg(any(test, feature = "test-support"))]
pub mod scripted {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use nomi_providers::{LlmProvider, ProviderError};
    use nomi_types::llm::{LlmEvent, LlmRequest, ThinkingConfig};
    use nomi_types::message::Message;
    use tokio::sync::mpsc;

    pub struct ScriptedLoopProvider {
        script: Mutex<VecDeque<Vec<LlmEvent>>>,
        open_failures: Mutex<Vec<ProviderError>>,
        pub(crate) seen_messages: Mutex<Vec<Vec<Message>>>,
        pub(crate) seen_systems: Mutex<Vec<String>>,
        pub(crate) seen_models: Mutex<Vec<String>>,
        pub(crate) seen_thinking: Mutex<Vec<Option<nomi_types::llm::ThinkingConfig>>>,
        pub(crate) seen_json_object: Mutex<Vec<bool>>,
    }

    impl ScriptedLoopProvider {
        pub fn new(script: Vec<Vec<LlmEvent>>) -> Arc<Self> {
            Arc::new(Self {
                script: Mutex::new(script.into()),
                open_failures: Mutex::new(Vec::new()),
                seen_messages: Mutex::new(Vec::new()),
                seen_systems: Mutex::new(Vec::new()),
                seen_models: Mutex::new(Vec::new()),
                seen_thinking: Mutex::new(Vec::new()),
                seen_json_object: Mutex::new(Vec::new()),
            })
        }

        /// 注入一次开流失败（传输臂测试面；恰一次重发机制的目标）。
        pub fn with_open_failure(self: &Arc<Self>, error: ProviderError) -> Arc<Self> {
            self.open_failures.lock().unwrap().push(error);
            Arc::clone(self)
        }

        pub fn messages(&self) -> Vec<Vec<Message>> {
            self.seen_messages.lock().unwrap().clone()
        }

        pub fn systems(&self) -> Vec<String> {
            self.seen_systems.lock().unwrap().clone()
        }

        pub fn models(&self) -> Vec<String> {
            self.seen_models.lock().unwrap().clone()
        }
    }

    #[async_trait::async_trait]
    impl LlmProvider for ScriptedLoopProvider {
        async fn stream(
            &self,
            request: &LlmRequest,
        ) -> Result<mpsc::Receiver<LlmEvent>, ProviderError> {
            if let Some(error) = self.open_failures.lock().unwrap().pop() {
                return Err(error);
            }
            self.seen_messages.lock().unwrap().push(request.messages.clone());
            self.seen_systems.lock().unwrap().push(request.system.clone());
            self.seen_models.lock().unwrap().push(request.model.clone());
            self.seen_thinking.lock().unwrap().push(request.thinking.clone());
            self.seen_json_object.lock().unwrap().push(request.json_object);
            let mut script = self.script.lock().unwrap();
            if script.is_empty() {
                return Err(ProviderError::Connection("script exhausted".into()));
            }
            let events = script.pop_front().unwrap();
            let (tx, rx) = mpsc::channel(events.len().max(1));
            tokio::spawn(async move {
                for event in events {
                    if tx.send(event).await.is_err() {
                        break;
                    }
                }
            });
            Ok(rx)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::scripted::ScriptedLoopProvider as ScriptedLoop;
    use super::*;
    use nomifun_learning::{CoachContext, ConceptMint, ProposedBatch};

    /// la1 夹具批（learning 侧 review_draft 测试同款）：一铸名「滤杯」。
    fn probe_batch() -> ProposedBatch {
        ProposedBatch {
            nodes: Vec::new(),
            mints: vec![ConceptMint {
                canonical: "滤杯".into(),
                aliases: Vec::new(),
                definition: "承接咖啡粉、让热水穿过粉层萃取的器具。".into(),
                source: None,
            }],
            new_aliases: Vec::new(),
            note: String::new(),
        }
    }

    fn probe_context() -> CoachContext {
        CoachContext { goal: "系统学习「手冲咖啡」".into(), ..CoachContext::default() }
    }

    fn probe_known() -> Vec<String> {
        vec!["手冲入门".into(), "滤杯".into(), "水温".into()]
    }

    fn clean_rows_json() -> String {
        r#"[{"concept":"滤杯","term":"器具","source":"常识"},{"concept":"滤杯","term":"水温","source":"已教","ref":"水温"}]"#
            .to_owned()
    }

    fn probe_kernel() -> nomifun_learning::DraftKernel {
        nomifun_learning::DraftKernel::assemble(&probe_batch(), &probe_context(), &probe_known())
            .unwrap()
    }

    fn fragments_payload() -> String {
        let kernel = probe_kernel();
        let rows: Vec<serde_json::Value> = kernel
            .naming_terms()
            .iter()
            .map(|term| {
                serde_json::json!({"term": term, "verdict": "噪声", "source": "definition", "note": "铸名核心词"})
            })
            .collect();
        serde_json::json!({"op": "draft_patch_fragments", "fragments": rows, "problems": []}).to_string()
    }

    fn reject_verdict_json() -> String {
        serde_json::json!({
            "op": "draft_set_verdict",
            "verdict": "reject",
            "problems": [
                {"node": "", "field": "mints", "issue": "萃取无出处", "advice": "补挂号"}
            ],
        })
        .to_string()
    }

    /// Scripted 假件已在 [`scripted`] 模块（test-support 共用面）；本测试
    /// 模块只留夹具与断言。

    fn instruction_reply(payload: &str, usage: (u64, u64, u64)) -> Vec<LlmEvent> {
        vec![
            LlmEvent::TextDelta(payload.to_owned()),
            done(usage),
        ]
    }

    fn done(usage: (u64, u64, u64)) -> LlmEvent {
        LlmEvent::Done {
            stop_reason: nomi_types::message::StopReason::EndTurn,
            usage: TokenUsage {
                input_tokens: usage.0,
                output_tokens: usage.1,
                reasoning_tokens: usage.2,
                ..TokenUsage::default()
            },
        }
    }

    fn provider_id() -> nomifun_common::ProviderId {
        nomifun_common::ProviderId::parse("0190f5fe-7c00-7a00-8000-000000000201").unwrap()
    }

    async fn run(
        provider: &Arc<ScriptedLoop>,
        max_turns: u32,
    ) -> LoopReplayReadout {
        replay_review_loop(
            provider.as_ref(),
            Some((&provider_id(), "probe-model")),
            &probe_batch(),
            &probe_context(),
            &probe_known(),
            max_turns,
        )
        .await
        .unwrap()
    }

    /// la1 R-b 全链（Scripted）：起草 → patch 碎片 → 落结论 → finish 过门。
    /// 断言历史手工穿线（每轮 +2 条消息）、op 序列、verdict/版本/守恒、
    /// usage 合计、调用面（system/model/thinking/json_object）。
    #[tokio::test]
    async fn loop_replay_threads_history_through_patch_verdict_finish() {
        let provider = ScriptedLoop::new(vec![
            instruction_reply(
                &format!(
                    r#"{{"op":"draft_patch_provenance","term_provenance":{}}}"#,
                    clean_rows_json()
                ),
                (100, 10, 5),
            ),
            instruction_reply(&fragments_payload(), (200, 20, 6)),
            instruction_reply(&reject_verdict_json(), (300, 30, 7)),
            instruction_reply(r#"{"op":"draft_finish"}"#, (400, 40, 8)),
        ]);
        let readout = run(&provider, 12).await;

        // 调用面：system = REVIEW_LOOP_SYSTEM、thinking Disabled（la1 法证
        // 勘误）、json 缝、model 取 override。
        let systems = provider.systems();
        assert_eq!(systems.len(), 4);
        assert!(systems.iter().all(|system| system == nomifun_learning::REVIEW_LOOP_SYSTEM));
        let seen_models = provider.seen_models.lock().unwrap().clone();
        assert!(seen_models.iter().all(|model| model == "probe-model"));
        let thinking = provider.seen_thinking.lock().unwrap().clone();
        assert!(
            thinking.iter().all(|thinking| matches!(thinking, Some(ThinkingConfig::Disabled))),
            "thinking Disabled",
        );
        let json_object = provider.seen_json_object.lock().unwrap().clone();
        assert!(json_object.iter().all(|flag| *flag), "json 缝");

        // 历史手工穿线：第 i 次请求的消息数 = 1 + 2i；工具结果逐轮回灌。
        let messages = provider.messages();
        assert_eq!(messages[0].len(), 1, "首请求只带开场 user");
        assert!(
            messages[0][0].content.iter().any(|block| matches!(block,
                ContentBlock::Text { text } if text.contains("【待审批次】") && text.contains("滤杯")
            )),
            "开场 user = 生产评审形状"
        );
        for (turn, request) in messages.iter().enumerate().skip(1) {
            assert_eq!(request.len(), 1 + 2 * turn, "第 {turn} 轮历史长度");
            let last = request.last().unwrap();
            let text = match &last.content[0] {
                ContentBlock::Text { text } => text,
                other => panic!("unexpected block: {other:?}"),
            };
            assert!(text.contains("【draft 工具结果】"), "第 {turn} 轮回灌工具结果：{text}");
        }
        let third = match &messages[3].last().unwrap().content[0] {
            ContentBlock::Text { text } => text.clone(),
            other => panic!("unexpected block: {other:?}"),
        };
        assert!(third.contains("op=draft_set_verdict"), "{third}");
        assert!(third.contains("版本=3"), "{third}");

        // 读数：op 序列、全 ok、TOTAL、verdict、版本、守恒、final。
        assert_eq!(readout.total.calls, 4);
        let ops: Vec<&str> = readout.turns.iter().map(|turn| turn.op.as_str()).collect();
        assert_eq!(
            ops,
            vec!["draft_patch_provenance", "draft_patch_fragments", "draft_set_verdict", "draft_finish"]
        );
        assert!(readout.turns.iter().all(|turn| turn.op_ok), "全链零协议违规");
        assert!(!readout.degraded);
        assert_eq!(readout.final_verdict, "reject");
        assert_eq!(readout.final_version, 3, "版本数 = patch op 数（finish 不计数）");
        assert_eq!(readout.draft_conservation, (2, 0), "两键入账零改写");
        let outcome = readout.final_draft.expect("过门产物在列");
        assert_eq!(outcome.problems.len(), 1);
        // 逐轮 usage 从 LlmEvent 汇总。
        assert_eq!(readout.total.input_tokens, 100 + 200 + 300 + 400);
        assert_eq!(readout.total.output_tokens, 10 + 20 + 30 + 40);
        assert_eq!(readout.total.reasoning_tokens, 5 + 6 + 7 + 8);
        assert_eq!(readout.total.last_turn_in, 400, "末轮输入 tokens 单列");
        assert_eq!(readout.turns[2].input_tokens, 300);
    }

    /// la1 R-b 违规记账 + 恰一次宽恕 + 死因修复：非法 op → 宽恕回灌 → 起草
    /// → 落结论 → finish 过门；协议违规轮 op_ok=false。
    #[tokio::test]
    async fn loop_replay_forgives_one_protocol_violation_and_repairs() {
        let provider = ScriptedLoop::new(vec![
            instruction_reply(r#"{"op":"draft_wave","stuff":1}"#, (10, 1, 1)),
            instruction_reply(
                &format!(
                    r#"{{"op":"draft_patch_provenance","term_provenance":{}}}"#,
                    clean_rows_json()
                ),
                (20, 2, 2),
            ),
            instruction_reply(&fragments_payload(), (30, 3, 3)),
            instruction_reply(&reject_verdict_json(), (40, 4, 4)),
            instruction_reply(r#"{"op":"draft_finish"}"#, (50, 5, 5)),
        ]);
        let readout = run(&provider, 12).await;

        assert_eq!(readout.total.calls, 5);
        assert_eq!(readout.turns[0].op, "badop");
        assert!(!readout.turns[0].op_ok, "协议违规轮 op_ok=false");
        assert!(readout.turns[1..].iter().all(|turn| turn.op_ok));
        assert!(!readout.degraded);
        assert_eq!(readout.final_verdict, "reject");
        assert!(readout.final_draft.is_some(), "宽恕后修复链走完过门");
        // 宽恕话术回灌（第二次请求的最后一条 user）。
        let messages = provider.messages();
        let second = match &messages[1].last().unwrap().content[0] {
            ContentBlock::Text { text } => text.clone(),
            other => panic!("unexpected block: {other:?}"),
        };
        assert!(second.contains("【draft 协议违规】"), "{second}");
        assert!(second.contains("恰一次宽恕"), "{second}");
        assert!(second.contains("draft_wave"), "死因点名非法 op：{second}");
    }

    /// la1 R-b 二次协议违规：degraded 结束，不再消耗脚本。
    #[tokio::test]
    async fn loop_replay_ends_degraded_after_a_second_protocol_violation() {
        let provider = ScriptedLoop::new(vec![
            instruction_reply(r#"{"op":"draft_wave"}"#, (10, 1, 1)),
            instruction_reply("这不是 JSON", (20, 2, 2)),
            instruction_reply(r#"{"op":"draft_finish"}"#, (999, 999, 999)),
        ]);
        let readout = run(&provider, 12).await;

        assert_eq!(readout.total.calls, 2, "二次违规即止——第三轮不发生");
        assert_eq!(readout.turns[0].op, "badop");
        assert_eq!(readout.turns[1].op, "nonjson");
        assert!(readout.degraded);
        assert!(readout.final_draft.is_none());
        assert_eq!(readout.total.input_tokens, 30, "usage 只记发生过的两轮");
    }

    /// la1 R-b finish 拒门 → 死因回灌 → 修复 → 过门：违规行未清的死因逐字
    /// 回灌；修复后同轮预算内过门。
    #[tokio::test]
    async fn loop_replay_feeds_back_a_gate_rejection_then_repairs_and_passes() {
        let bad_rows = r#"[{"concept":"滤杯","term":"水","source":"已教","ref":"不在册"}]"#;
        let fixed_row = r#"[{"concept":"滤杯","term":"水","source":"常识"}]"#;
        let provider = ScriptedLoop::new(vec![
            // 起草违规行 + 全量碎片裁决 + 落 reject 结论。
            instruction_reply(
                &format!(r#"{{"op":"draft_patch_provenance","term_provenance":{bad_rows}}}"#),
                (10, 1, 1),
            ),
            instruction_reply(&fragments_payload(), (20, 2, 2)),
            instruction_reply(&reject_verdict_json(), (30, 3, 3)),
            // finish → 拒门「违规行未修复」。
            instruction_reply(r#"{"op":"draft_finish"}"#, (40, 4, 4)),
            // 死因修复：同键改正行 → 再 finish → 过门。
            instruction_reply(
                &format!(r#"{{"op":"draft_patch_provenance","term_provenance":{fixed_row}}}"#),
                (50, 5, 5),
            ),
            instruction_reply(r#"{"op":"draft_finish"}"#, (60, 6, 6)),
        ]);
        let readout = run(&provider, 12).await;

        assert_eq!(readout.total.calls, 6);
        // 拒门死因逐字回灌（第五次请求的最后一条 user）。
        let messages = provider.messages();
        let rejection = match &messages[4].last().unwrap().content[0] {
            ContentBlock::Text { text } => text.clone(),
            other => panic!("unexpected block: {other:?}"),
        };
        assert!(rejection.contains("违规行未修复"), "{rejection}");
        assert!(rejection.contains("不在册"), "死因逐字：{rejection}");
        assert!(rejection.contains("重试纪律"), "{rejection}");
        // 修复后过门。
        assert!(!readout.degraded);
        assert_eq!(readout.final_verdict, "reject");
        assert!(readout.final_draft.is_some());
        assert_eq!(readout.final_version, 4, "版本数 = patch op 数（两次 patch + 碎片 + 结论）");
    }

    /// la1 R-b 禁止空手结束 + 缺失×pass 拒门：finish 直接拒（无 patch）；
    /// 缺失行 + pass verdict 拒门（措辞逐字）；改落 reject 后过门。
    #[tokio::test]
    async fn loop_replay_enforces_the_empty_handed_and_missing_x_pass_gates() {
        let missing_rows =
            r#"[{"concept":"滤杯","term":"器具","source":"常识"},{"concept":"滤杯","term":"萃取","source":"缺失"}]"#;
        let pass_verdict =
            r#"{"op":"draft_set_verdict","verdict":"pass"}"#;
        let reject_verdict = serde_json::json!({
            "op": "draft_set_verdict",
            "verdict": "reject",
            "problems": [
                {"node": "", "field": "mints", "issue": "萃取无出处", "advice": "补挂号"}
            ],
        })
        .to_string();
        let provider = ScriptedLoop::new(vec![
            // 轮 1：空手 finish → 拒门「禁止空手结束」。
            instruction_reply(r#"{"op":"draft_finish"}"#, (10, 1, 1)),
            // 轮 2：起草（含缺失行）+ 碎片全裁。
            instruction_reply(
                &format!(r#"{{"op":"draft_patch_provenance","term_provenance":{missing_rows}}}"#),
                (20, 2, 2),
            ),
            instruction_reply(&fragments_payload(), (30, 3, 3)),
            // 轮 4：pass → 拒门「缺口未打回」。
            instruction_reply(pass_verdict, (40, 4, 4)),
            instruction_reply(r#"{"op":"draft_finish"}"#, (50, 5, 5)),
            // 轮 6：改落 reject（problems 指名）→ 过门。
            instruction_reply(&reject_verdict, (60, 6, 6)),
            instruction_reply(r#"{"op":"draft_finish"}"#, (70, 7, 7)),
        ]);
        let readout = run(&provider, 12).await;

        assert!(!readout.degraded, "全链预算内走完：{readout:?}");
        assert_eq!(readout.final_verdict, "reject");
        assert!(readout.final_draft.is_some());
        // 空手拒门死因回灌。
        let messages = provider.messages();
        let first_feedback = match &messages[1].last().unwrap().content[0] {
            ContentBlock::Text { text } => text.clone(),
            other => panic!("unexpected block: {other:?}"),
        };
        assert!(first_feedback.contains("禁止空手结束"), "{first_feedback}");
        // 缺失×pass 拒门死因逐字（第五次请求的最后一条 user）。
        let missing_feedback = match &messages[5].last().unwrap().content[0] {
            ContentBlock::Text { text } => text.clone(),
            other => panic!("unexpected block: {other:?}"),
        };
        assert!(
            missing_feedback
                .contains("挂号表自认「滤杯/萃取」无出处，结论却放行（缺口未打回）"),
            "缺失×pass 死因逐字对齐：{missing_feedback}"
        );
    }

    /// la1 R-b 预算耗尽：max_turns=2、模型只落 verdict 不 finish → degraded
    /// 结束，读数如实。
    #[tokio::test]
    async fn loop_replay_ends_degraded_when_the_turn_budget_exhausts() {
        let provider = ScriptedLoop::new(vec![
            instruction_reply(&reject_verdict_json(), (10, 1, 1)),
            instruction_reply(&reject_verdict_json(), (20, 2, 2)),
            instruction_reply(r#"{"op":"draft_finish"}"#, (999, 9, 9)),
        ]);
        let readout = run(&provider, 2).await;

        assert_eq!(readout.total.calls, 2, "预算耗尽即止");
        assert!(readout.degraded);
        assert!(readout.final_draft.is_none());
        assert_eq!(readout.final_verdict, "reject", "verdict 词按内核现值如实落列");
    }

    /// la1 R-b 传输纪律：首败退避后恰一次重发，恢复后循环照走（脚本第一格
    /// 被传输失败消耗，第二格才是轮 1 的回包）。
    #[tokio::test]
    async fn loop_replay_retries_a_transport_failure_exactly_once() {
        let provider = ScriptedLoop::new(vec![
            instruction_reply(
                &format!(
                    r#"{{"op":"draft_patch_provenance","term_provenance":{}}}"#,
                    clean_rows_json()
                ),
                (10, 1, 1),
            ),
            instruction_reply(&fragments_payload(), (20, 2, 2)),
            instruction_reply(&reject_verdict_json(), (30, 3, 3)),
            instruction_reply(r#"{"op":"draft_finish"}"#, (40, 4, 4)),
        ]);
        let provider =
            provider.with_open_failure(ProviderError::Connection("transient".into()));
        let readout = run(&provider, 12).await;

        assert!(!readout.degraded, "传输首败恢复：{readout:?}");
        assert_eq!(readout.total.calls, 4, "失败尝试不记轮");
        assert!(readout.final_draft.is_some());
        assert_eq!(readout.total.input_tokens, 100);
    }

    /// la1 R-b 传输两连败：degraded 结束。
    #[tokio::test]
    async fn loop_replay_degrades_after_two_transport_failures() {
        let provider = ScriptedLoop::new(vec![instruction_reply(
            r#"{"op":"draft_finish"}"#,
            (10, 1, 1),
        )]);
        let provider = provider
            .with_open_failure(ProviderError::Connection("first".into()))
            .with_open_failure(ProviderError::Connection("second".into()));
        let readout = run(&provider, 12).await;

        assert!(readout.degraded);
        assert_eq!(readout.total.calls, 0, "没有回包就没有轮读数");
        assert!(readout.final_draft.is_none());
    }
}
