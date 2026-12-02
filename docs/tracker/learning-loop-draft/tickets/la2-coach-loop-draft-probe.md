---
id: la2
title: 教练循环 + 批草稿内核探针——起草/重裁面同形态（draft 工具操作批草稿）
type: task
status: open
assignee: zhangyj
blocked_by: [la1]
part_of: map.md
---

## Question

用户裁决（2026-12-02）：agent loop + 持久化中间产物不止评审——教练同样
适用。教练面现状：`coach_draft`/`coach_redraft` 单发产出整个批次 JSON
（≤7 节点 + mints + aliases + 挂号触发面），结构门机械核整体打回 → 整批
重裁（u 波 ANTI_LOOP 已限次）。本票把 la1 验证过的形态平移到教练面：
**批草稿内核 + draft 工具词汇**——教练逐节点起草（add_node / set_teaches
/ nominate / set_difficulty…），每 op 过对应机械子核（批量/标题/起点假设/
档位合法等现有 gate 子检查的逐操作化），finish 门跑完整 `validate_batch`
+ 提名候选装配。重裁（redraft）= 在既有草稿上定向 patch，不重发全批。

**数据闸票**：la1 三闸门达标 + 其 Resolution 认定形态可平移才开工；若 la1
判定评审面专属（如教练面固定形状小输出的 A/B 历史结论仍成立），本票不开。

## R（开工前按 la1 Resolution 重审，以下是候选形状）

- **R-a 批草稿内核**（`nomifun-learning` 新模块）：提名→节点草稿（title/
  intent/scope/teaches/assumes/difficulty/est），op = 增/改/删节点字段，
  每 op 过对应 gate 子检查（`validate_batch` 的逐操作拆用——只拆不改既有
  整批函数）。
- **R-b 循环缝**（`nomifun-ai-agent`）：`replay_coach_loop` 同 la1 R-b
  形态，system = `coach_system` 语义收窄 + draft 工具用法；finish 门 =
  完整 `validate_batch` + `GateOutcome` 装配。
- **R-c smoke 臂 + 读数**：同 la1 R-c；对照基线 = 现行 `coach_draft` 单发
  （历史留档有 coach 调用 usage 可参照）。
- **闸门**：守恒（草稿下结构性）/ 泄漏或质量（结构门拒收率不劣化 +
  真机 grow 双臂对照）/ 成本 ≤1.5×；负优化即回退。

## 不变量

- `coach_draft`/`coach_redraft`/`coach_system`/`validate_batch` 一字不动；
  零生产路径改动；草稿内核纯内存零 DB。

## Acceptance

- 同 la1 模式：Scripted 单测全链 + 三 crate 测试绿 + 真模型探针三闸门
  Resolution。

## 回退条件

- 闸门不过即不开，形态留档关票。

## Resolution

（待施工；blocked_by la1）
