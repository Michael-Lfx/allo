---
id: la1
title: 评审循环 + 评审草稿内核探针——同上下文多轮回放缝 + draft 工具词汇 + 三闸门
type: task
status: open
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

用户裁决（2026-12-02）：多回合不必分块——agent loop 模式 + 持久化中间产物
（模型经工具操作草稿）才是正形态，教练评审通用。分块冻结波（rs10）已证：
①单回合产出不守恒（一致率 14–45%）；②无上下文分块泄漏 −46pp（缺失×pass
不变量无处挂点）；③冻结回灌模型零改写。本票把三个结论合成一个探针：
**同上下文评审循环，模型经 draft 工具操作一台内存评审草稿内核，finish 门
整份审计**。三闸门全过才谈评审面生产化（另票数据闸）。

与 cg_* 的关系：同一形态（草稿内核 + 工具词汇 + 每步机械校验 + finish 硬
门 + 禁止空手结束），三处新意——同上下文循环、缺失×pass 挂 finish 门、
机械核校验器复用 rs10 薄封装（真机已验）。

## R

### R-a 评审草稿内核（`nomifun-learning`，pub 新模块 `learning_graph/review_draft.rs`）

纯内存、零 DB、零生产路径改动（`concept_review` 等一字不动）：

```rust
pub struct ReviewDraft {
    // 提名名（小写键）→ 该提名的挂号行集 + 行状态（accepted/violated）
    pub(crate) provenance: BTreeMap<String, Vec<DraftRow>>,
    pub(crate) fragments: Vec<DraftFragmentRow>,   // 逐词裁决，同形状
    pub(crate) verdict: Option<DraftVerdict>,       // pass|reject + problems
    pub(crate) version: u64,                        // 每 op +1（读数面）
}
pub enum DraftOp { PatchProvenance {..}, PatchFragments {..}, SetVerdict {..} }
impl ReviewDraft {
    pub fn new(batch: &ProposedBatch) -> Self;                    // 起草：提名全裸、无行
    pub fn apply(&mut self, op: DraftOp, kernel: &DraftKernel) -> DraftOpResult; // 每 op 过机械核
    pub fn finish_audit(&self, kernel: &DraftKernel) -> Result<DraftFinal, String>; // 门
}
```

- **每 op 机械核**：`PatchProvenance` 内新/改行走
  `provenance_table_check`（rs10 R-a 薄封装，逐块）；`PatchFragments` 走
  `fragments_check`。violations 只记账不炸轮——违规行留在草稿标 violated，
  finish 门才拦截（与 cg_*「每步校验引用、批后重跑审计」同款：步内校验
  保引用合法，批后审计保整份结论）。
- **finish_audit 门**（泄漏闸的挂点）：整表核对（含 rs2 归一/sf13 作废/
  sf16 缺失行留痕语义）+ **缺失×pass 整份不变量**（草稿含缺失行而
  verdict=pass → Err「缺口未打回」措辞逐字对齐 provenance.rs:793）+
  `validate_review` 形状核 + 提名全覆盖（818 同款）。过门产出
  `DraftFinal { problems, reuse, findings, provenance_readout, fragments_readout }`
  ——形状对齐 `ReviewOutcome` 六字段，调用方无感（rs10 已证形状不变则
  外层零触碰）。
- **禁止空手结束**：finish 前无任何 patch op → 门直接 Err。
- 全部配单测（Scripted，零真模型）：起草态、逐 op 校验、违规记账、finish
  四类拒绝（违规未清/缺失+pass/提名缺行/空手）、过门形状。

### R-b 同上下文循环回放缝（`nomifun-ai-agent`，pub `replay_review_loop`）

`nomifun-app` 够不着 learning 内核的循环（`LearningCompleter` 是单发），循
环落在本 crate（依赖方向已成立，且 loop 外壳同住此处）：

```rust
pub struct LoopReplayReadout {   // 单样本读数（逐轮明细 + TOTAL + 结论）
    pub turns: Vec<TurnStat>,    // 每 turn: elapsed_ms/in/out/reasoning/op 名/op 结果
    pub total: TotalStat, pub final_verdict: String, pub degraded: bool,
}
pub async fn replay_review_loop(
    provider: &dyn LlmProvider, model_override: Option<(&ProviderId, &str)>,
    batch: &ProposedBatch, context: &CoachContext,
    known_names: &[String],
    max_turns: u32,             // 初值 12（map §四.2，常量可调）
) -> Result<LoopReplayReadout, nomifun_common::AppError>;
```

- **一条会话历史**：system（新常量 `REVIEW_LOOP_SYSTEM`，语义从
  `concept_review_system` 相应段收窄 + draft 工具用法 + 禁止空手结束；
  既有 9 份常量一字不动）→ user（`render_for_review` + 批 JSON，照生产
  形状）→ 模型回工具调用 → 工具结果作为**同一会话的下一条消息**回灌
  （历史手工穿线，形态参照本 crate `learning_loop.rs` 的 provider 直驱；
  thinking ON、超时与生产同缝）。
- **工具协议**（不做 function-calling 协议绑定，用既有 OneShotTool 文本
  形态）：模型每轮回包必须是单个 JSON 指令
  `{ "op": "draft_patch_provenance" | "draft_patch_fragments" | "draft_set_verdict" | "draft_finish", ... }`，
  非法 op / 非法 JSON = 该轮记违规并回灌死因（恰一次宽恕，二次违规记
  degraded 结束——照 r01 死因重试纪律）。
- **finish 后**：过门 → 读数带 `DraftFinal`；拒门 → 死因回灌继续轮（预算
  内）；预算耗尽 → degraded 结束。
- **不重试整轮调用**（传输失败照 rs4 退避 + 恰一次）；不跑真实 DB、无凭据
  依赖（provider 由 smoke 注入）。
- pub 于 `lib.rs` 再导出清单。

### R-c smoke 臂（`nomifun-app`）

`cli.rs` `LearningSmokeCommand::LoopReplay`：
`--replay-archive F --rows N[,N] --runs K [--db] [--provider --model]
[--max-turns 12]`。每样本一行读数（rs10 格式平移）：

```
[loop-replay] arm=loop rows=[1] run i/K: turns=<n> calls_ok=x/y elapsed_ms=… in=… out=… reasoning=… verdict=… problems=… versions=<内核版本数>
[loop-replay] CONSERVATION single=<同 rs10 基线口径> draft=<0 期望>
[loop-replay] LEAK single=<…> loop=<…>
[loop-replay] TOTAL calls=… elapsed_ms=… reasoning=… last_turn_in=<末轮输入 tokens>
```

- 单回合基线复用既有单发路径（同 rs10 口径）；ArchivingCompleter 挂载照常
  （逐轮回包落观测档案）。clap 解析测试照 `cli.rs:853`。

### R-d 夹具与判据（全部复用 rs10）

- 守恒锚：12-01 row 1；reject 锚：11-23 r1 / 11-24 r2、r9；单回合基线：
  prompt-replay 同款单发。
- 三闸门 = map §三；Resolution 须逐闸写实测值 + 开/不开 la2 的判定。

## 不变量

- **零生产路径改动**：`concept_review`/`concept_review_system`/既有 9 份
  常量/机械核三件实现体/`ReviewOutcome`/唯一调用点 `:2910` 一字不动。
- 草稿内核纯内存零 DB；循环缝零凭据依赖（provider 注入）。
- 既有 `prompt-replay`/`review-replay`/`staged-replay` 臂行为不变。

## Acceptance

- 单测（Scripted 零真模型）：内核 R-a 全矩阵；循环缝 Scripted provider 下
  按脚本走通「起草→patch→违规记账→finish 拒门→死因修复→过门」全链 +
  预算耗尽 + 禁止空手；clap 解析；smoke 臂读数行格式。
- `cargo test -p nomifun-learning` 全量绿（1251+ 只增不减）；
  `cargo test -p nomifun-ai-agent` 相关模块绿；
  `cargo test -p nomifun-app --lib -- cli:: learning_smoke::` 绿。
- 真模型探针（冻结二进制 + 库快照，凭据自检先行）：四行锚批 × K=5，
  三闸门读数齐全，Resolution 给出开/不开 la2 判定。

## 回退条件

- 纯探针 + 纯仪器（不进生产路径），无回退面。闸门不过 = la2 不开、形态
  留档关票（rs10 纪律）。

## Resolution

（待施工）
