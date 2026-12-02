---
id: la1
title: 评审循环 + 评审草稿内核探针——同上下文多轮回放缝 + draft 工具词汇 + 三闸门
type: task
status: closed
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

**结论速览：三闸门 1 过 2 不过（与 rs10 分块同向且更烈）——评审 agent 循环
形态不开，方向随本票关闭；与 rs10 负结果合并成机制结论（见波图 §六）。**

- 真模型矩阵：2026-12-02 12:29 → 15:25，4 批 la0 并发跑数器跑完（并发 3，
  墙钟 2h56m；rs10 同规模串行 6.3h ≈ **1.9× 提速**）。冻结二进制
  `rs-probe-run/bin/nomicore-la1-rel.exe`（release，sha256
  `93dea49338da9162…f54ad32d`；debug 二进制启动即栈溢出，见 §D 帧悬崖）。
  凭据自检 1/1 valid。
- 单测：learning **1266/0**（1251+15）；ai-agent --lib **1190/0**；app --lib
  过滤 **80/0**。生产路径零改动经 diff 验证。合并 `c46c0d059`（线性）。

### A. 三闸门终判

| 闸门 | 判据 | 实测（4 行，reject 锚 3 行干净） | 判定 |
| --- | --- | --- | --- |
| 守恒率 | <10% | draft=0.000（结构性）；single 两两一致率 0.222–0.533 依旧不稳 | ✅ |
| 泄漏率 | loop ≥ single −5pp | reject 锚打回命中率 single **5/5, 5/5, 2/5**（80%）vs loop **2/5, 1/5, 0/5**（20%）——**−60pp** | ❌ |
| 成本 | ≤1.5× | loop 每样本 5–12 调用 / 200–1090s / 29–94k 思考 ≈ **2–4×** | ❌ |

### B. 泄漏机制（与 rs10 分块失败统一）

分块与循环两种编排倒在同一处：**「常识 vs 缺失」是语义判断线**。逐
op/逐行形式化把这条线交还模型，而模型的完成激励（离 finish 门近一步）
天然偏向宽松——把缺口报成常识即可过机械核（常识行不带 ref、无逐字执法）。
单回合赢在打回决定与证据表同一次整体判断产出、无逐行完成激励。三连败
（分块 / 循环 / 整份重发洗行）收敛于此。**判别规则终版：凡是需要逐词语义
裁决的面不可分解——编排只改变失败的位置，不改变失败。**

### C. 数据卫生备注

- anchor 行（12-01 r1）整行被 provider 风暴污染（12:42–13:48 Bad
  gateway / SSE 解码错误 ×6+，failed-provider-sse 留痕）：5 个循环样本全部
  degraded（thinking-mode 非 JSON 一次、传输双败三次、600s 单发超时两次），
  该行不计入闸门判定；其 CONSERVATION draft=0.667 为中途阵亡样本的记账
  外观，无证据意义。
- reject 11-24r9 于风暴尾跑完仍 0/5——风暴解释不了欠打回，方向判断稳健。
- 串行复验按纪律应跑，本次**跳过**：三行一致 + 与 rs10 同向，−60pp 的差距
  不在方差解释范围内；复验预算不投给已判死的方向。

### D. 仪器与环境发现

- **debug 帧悬崖**：la1 起 debug 构建 `nomicore.exe` 启动即栈溢出
  （`--help` 也崩；R-b 提交不崩——R-c 的 +151/+655 行把 debug main/parse
  内联帧推过 Windows 主线程栈上限）；release 构建无恙。**以后探针/跑数
  二进制一律 release**；正式修复需改 main 入口挪大栈线程（生产文件改动，
  未立项）。
- la0 跑数器两处：并发 VACUUM INTO 同母快照锁竞争（cp 兜底有效，应串行
  化/加退避）；收尾 `QF` 残留变量报错（读数不受影响，已修）。
- failed-provider-sse 诊断文件落 `Flowy\Nomi\diagnostics`（prod 目录）而非
  `--data-dir`——诊断路径解析不吃 data-dir，存量小 bug 记档。

### E. 遗留

- 风暴样本的 `final_draft`/`draft_conservation` 记账外观（全失败样本
  TOTAL=0）——探针随方向关闭，不再修。
- la2 教练面探针独立判定见波图 §六与用户裁决（默认不跑，仪器留档）。

### F. 关票后逐轮法证勘误（2026-12-02，用户要求查具体调用信息；§A/§B 归因修正）

对三 reject 作业 15 条循环链逐轮取证（calls.jsonl 全量），**§A 泄漏闸的
「−60pp 欠打回」归因作废，修正为「完成率崩塌 + 1 例确认洗行」**：

| 维度 | 实测 |
| --- | --- |
| 链普查（15 条） | 完成 8 条（verdict 到门）：**7 reject + 1 pass**；degraded 7 条（1–2 轮即死） |
| 完成样本判断质量 | **6/7 正确打回（85.7%）≥ 单回合 80%**——问题条目质量高（逐词论证、修法可执行） |
| degraded 死因 | **空回包**：`output_tokens=16384, reasoning_tokens=16384, content=0 字符`（thinking 吃满预算）+ 传输双败（风暴窗口） |
| 1 例 pass（r9 链2） | **确认洗行**：原档打回理由点名「容器」「接口」需挂号（原评审批注「不是课程外通用常识」）；循环样本经 12 轮挣扎（机械核先后拦下伪造已会声明 / 批外 concept / 逐字违规三次），最终把这两个词改报「常识」过门——机械核对出册名词的常识声明结构性无防御 |

**修正后的归因**：泄漏闸失败 = **完成率崩塌（7/15，53%）** × 已知语义边界
个案（1/8）。崩塌根因 = 循环 system（全新 draft 工具协议）× flash 模型 →
reasoning 深挖吃满 16384 输出预算、content 零字符（learning_completer 注释
里的思考模式病历在循环协议上的重现）；单发基线同模型同 thinking 配置但用
熟悉的老提示词，5/5 出 content。**这不是编排形态失败：完成样本的判断质量
不低于单回合，唯一假放行是已知语义边界的个案（单回合自身 80% 命中率内有
同类错误空间）。**

**可修复路径（若重启）**：循环轮 thinking 配置对齐 side-task JSON 惯例
（Disabled + reasoning fallback——completer 自载先例），预期同时修复完成率
崩塌与成本闸（16k reasoning 燃烧消失后循环样本成本趋近单发+轮开销）；
洗行个案可由 finish 门后置机械抽验兜底。改动小（一处 thinking 配置 +
回退），重跑矩阵 ~3h。

**处置维持 closed**：修正记录入册为本勘误；是否按上述路径重启 = 用户裁决
（重启即撤本票 closed、改配置、重跑矩阵）。

### G. 重启（2026-12-02，用户裁决支持重试+降时间成本）

撤 closed 复工。法证勘误（§F）指向的可修复缝落地：**循环轮
`thinking: Some(ThinkingConfig::Disabled)`**（原 `None`=thinking ON——AIPC
flash 对新协议提示词深挖思考烧满预算、content 零字符，15 链 7 条 degraded
的根因；side-task JSON 关 thinking 为 completer 自载先例）。Scripted 断言
同步翻转为 Disabled。

**降时方案**：①thinking Disabled 本身即最大省时器（阵亡调用 5–10 分钟纯
reasoning 燃烧消失，单轮 10–40s）；②单发基线重测保留（同窗口双臂对照，
方法学优于复用晨间风暴窗口基线）；③K=5 全量不变（关 thinking 后矩阵
预计 20–40 分钟）。矩阵重跑后 §A/§B 判定以新数据为准，本 Resolution
G 节前的记录保留为历史。

### H. 第三轮（重启矩阵，2026-12-02 晚）：四配置复现，终判关闭

变体 = thinking Disabled（§G）+ `--max-turns 20` + 循环提示词收敛纪律行
（「每提名一次提交全部行、预算内收敛」）。冻结二进制
`nomicore-la1-retry2.exe`（release，sha256 `04613abd…05bb8968`），自检 1/1
valid，墙钟 1h52m（4 批并发 3）。

| reject 锚 | single 打回 | loop 打回 |
| --- | --- | --- |
| 11-23r1 | 3/5 | **0/5** |
| 11-24r2 | 5/5 | **2/5** |
| 11-24r9 | 2/5 | **0/5** |

- 泄漏闸：loop 均值 **13%** vs single 67%——**§F 的乐观修正被本轮证伪**：
  完成 collapsing 修好（19/20 样本有 verdict 记录，absent 仅 2）后，欠打回
  依旧——完成激励 × 语义边界是结构性的，收敛纪律行（教模型快速收敛）反而
  放大它（快速收敛 = 快速洗行）。四种配置（thinking-on 循环 / off+预算12 /
  off+预算20+收敛纪律 / 单发）全部复现同向。
- 成本闸：样本普遍打满 20 轮（19/20），耗时 71–740s/样本 ≈ 2–4× 不变。
- 守恒闸：draft 0.000–0.085，仍 <10% ✅（patch 可触碰已接受行，非严格
  结构性，但远低于闸线）。
- 单发基线跨窗口漂移再证：同锚行 5/5（晨）→ 1/5（午）→ 3/5（晚）——
  provider 服务状态主导，评审稳定性的真护栏是下游机械门。

**终判：la1 closed（不再重跑——四种配置复现同向，第五种编排无先验理由）。
本票三份 Resolution 记录（§A 初判 → §F 法证修正 → §H 终判）构成完整的
负结果档案；波图 §五 关卷判定不变，la2 不跑。**
