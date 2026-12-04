---
id: ac12
title: 课时生成「开写前核算自旋」：连打数十次 verify_math、revision 恒 0、既有熔断全盲
type: research
status: closed
assignee:
blocked_by: []
part_of: ../map.md
---

## Question

ac9 最终验收（after-r2 二进制）Run 5《雷诺数》暴露的第三种烧轮形态，与教学范围
闸门无关：generate 段 46 轮里，**第 3–40 轮连打 38 次 `verify_math`**，一次只验
一个 claim，全部成功（仅第 4 轮一次格式错 `missing field kind`），期间 revision
恒为 0、一个字没写；第 42 轮才落 manifest，第 46 轮被粘滞 finding 熔断移交修复
段（见 [验收报告](../assets/ac9-final-acceptance-2026-12-03.md)）。离 50 轮上限只差
4 轮——多几个候选数字就会撞满。

### 已核验的现场证据

1. **轮次日志**（`ac9-final/run-5/rounds.jsonl`）：R3–R40 `tool_names=["verify_math"]`
   ×38，`revision_before=0`、`revision_after=0`、`tool_errors=[]`、
   `patch_danger_codes=[]`；R41 `ls_inspect`，R42 manifest（rev 0→1）。
2. **既有两道熔断都看不见它**：revision 停滞判据要求 `revision_before > 0`
   （`lesson_content_loop.rs` 停滞跟踪：`revision_before.is_some_and(|rev| rev > 0)`，
   为允许开写前的规划期而设）；粘滞 finding 判据只看 patch 报告（自旋期零 patch）。
3. **普查（零 LLM，脚本 `%TEMP%/ac-live-probe/scripts/verify-spin-census.mjs`）**：
   存档 16 次课时生成里只出现 1 次（38 连击），其余最长连击 ≤2；同课《雷诺数》另
   一轮（Run 2）连击 1。罕见（约 6%）但一旦发生就贴着上限。数值计算类课时（雷诺
   数实算）更易触发。
4. 根因侧：`verify_math` 的 `claims` 是数组，模型却一次只提交一个 claim，逐个验算
   38 次；R14 核算义务 + 数值例题把「先算完再写」放大成自旋。

### 候选修法（探针先行，均为模型可见改动）

- **A 批量提示（最小）**：连续 K 次（如 6）单 claim `verify_math` 且 revision 未动
  → 工具返回值附带一句机械提示「claims 是数组：剩余待验算的 claim 请一次批量提交；
  先落 manifest 再继续」。不改提示词、不加新工具。
- **B 开写前停滞判据**：revision 恒 0 且连续 N 轮（如 12）只调非写入类工具
  （verify_math / search_concepts / ls_inspect）→ `round_feedback` 点名「尚未写入任
  何内容」；不提前移交（空草稿移交修复段无意义）。
- **C 工具描述加一句**：「claims 支持批量，一次提交全部待验算项」。最便宜但覆盖
  面最不确定（模型是否读进去）。

### 结案标准

真模型 A/B（冻结二进制 + 隔离快照，《雷诺数》×3 + 数值类节点 ×2）：自旋连击长
度、总轮数、是否撞满；零回归面 = 非数值课时轮数不变。再决定转 task 与缺省。

### 本波处置

2026-12-04 自主裁决：**只立票不施工**——ac9 验收的主线（scope 闸门）已达标，这是
独立机制，按探针先行纪律单独立项；候选 A 为推荐起点。

## 定案（2026-12-04 grill Q40：本波修 A，K = 6）

- 连续 **6 轮**「只调 `verify_math`、草稿无写入（revision 自连击起点未变且无 patch 报告）」
  后，`verify_math` 的工具结果末尾追加一句机械提示：「claims 是数组：剩余待验算的
  claim 请一次批量提交（单次至多 12 条）；先落 manifest 再继续」。R14 行尾的批量句
  （u05）已在且没拦住「开写前逐条验算」这个形态，所以要动工具结果。
- 模型可见 → 挂开关 `NOMI_LEARNING_VERIFY_SPIN_HINT` **缺省 off**，探针先行：
  《雷诺数》×3 + 两个数值类节点 ×1，判据 = 最长连击 ≤6、总轮数不升、非数值课时轮数
  不变。施工：工作树 `allo-ac12`，分支 `feat/learn1202-ac12`（与 ac14(1) 同工作树
  顺带施工）。

## 施工收口（2026-12-04，并回 `7279b539e`）

- `RoundTraceState.verify_only_streak`：在 `agent_round` 结算处与 ac3 停滞跟踪同一锁块内更新（第 N 轮 handler 之后、第 N+1 轮 handler 之前），所以提示恰好落在连击第 6、12…轮的 `verify_math` 工具结果上（Ok / Err 两种结果都追加）。计数口径 = 只调 `verify_math` 且无 patch 报告且 revision 未变（工具错误不重置——真实 38 连击里夹着一次格式错）。只在生成段计数。轮次行新增 `verify_streak`（开关 off 也记，纯观测）。
- 开关 `NOMI_LEARNING_VERIFY_SPIN_HINT` 缺省 off，off 臂工具结果逐字节一致。红测试证据：`verify_spin_hint` 过滤集 0 过 / 4 败（提示计数 0 vs 1/2、`verify_streak` 缺席）。`nomifun-ai-agent` lib 1221 → 1225/0。
- 待办：探针（《雷诺数》×3 + 数值节点），随下一轮二进制。

## Resolution（2026-12-04，探针跑完：[第一轮 §6](../assets/ac-switch-ab-batch-2026-12-04.md) / [第二轮 §4](../assets/ac-switch-ab-round2-2026-12-04.md)）

冻结 after-r4，`NOMI_LEARNING_VERIFY_SPIN_HINT=on`，五个样本严格串行：《雷诺数》×3、
《等熵关系式》《压强系数》各 1。

| 样本 | 生成 / 修复轮数 | verify-only 最长连击 | 发布 |
| --- | --- | --- | --- |
| 雷诺数 run1 / run2 / run3 | 9 / 12、34 / 1、10 / 17 | 1 / 3 / 2 | 3/3 |
| 等熵关系式 | 8 / 12 | 3 | 是 |
| 压强系数 | 12 / 20（+收尾干净段 3 轮） | 1 | 是 |

- **提示句机制未被真模型检验**：触发条件（连击 ≥ 6）五个样本一次未达——按机制定义提示句
  一次都不会追加。观测面 `verify_streak` 逐轮正常（含连击中断后清零的形态）。
- **零回归面**：5/5 发布、生成环零 `max_rounds`、scope 命中 0、移交全是既有的停滞判据，
  轮数与 off 臂同量级。
- **留观**：《压强系数》修复环第 20 轮打满轮次预算后，由 3 轮干净生成段收尾并正常发布
  （HTTP 200、`ok=true`）——移交形态，不判优劣、不立项。
- 观测缺口：`verify_math` 工具结果全文在现行二进制不落盘，提示句出现与否只能由连击读数
  反证。

**判定：探针完成，缺省保持 off，票关闭。** 开写前自旋（ac9 验收 16 次存档里 1 次、38 连击）
在五个样本里没有复现。复测条件：真机再出现 ≥ 6 连击的样本时，开开关验证模型是否照提示
批量提交并转去落 manifest——那时再决定是否翻缺省。
