---
id: sf13
title: 挂号表循环自证行作废——一行过度执行不再连坐整表（概念另有合法行才放行）
type: task
status: open
assignee:
blocked_by: []
part_of: map.md
---

## Question

评审回包的挂号表里，一行坏 → 整表 `Err` → 带死因重试一次 → 仍败 →
Degraded 放行且 problems 清零——这一批评审实际没做（报告 G12）。

**病历形态（2026-11-29 影响面复核时读原始回包订正；立票时「提名名自身
落行」的推断不成立）**。真机 `learning-smoke grow`（咖啡课，enforce 2 批）
run `1795744325191` 第 1 批评审回包 24 行里：

| 行 | 内容 | 性质 |
| --- | --- | --- |
| 0 | 总水量 / 一次冲煮中注入的全部水 / 自教 / ref=总水量 | 循环自证，term ≠ concept |
| 2 | 总水量 / 而非某一段注水的量 / 自教 / ref=总水量 | 同上 |
| 9 | 比例反求基准量 / 目标总水量 / 已教 / ref=总水量 | 伪已教（本批新铸当已教） |

完整表、提名定义与两次回包见
`assets/sf13-pg1-batch1-provenance-fixture.json`。

- **带死因重试救不回**：第 2 次回包原样保留第 0 行（死因反馈明确点名
  「自教行…ref 指向提名概念自身」），只把其余行大改成「缺失」。
- **病根在输入面**：user 消息「挂号表候选词（逐字照抄面）」把定义切成的
  描述性长片段列为候选词，模型逐词凑行；同一回包的碎片裁决却把该词裁
  「噪声」，note 还引用自己凑出的那行。
- **与 rs2 方向锚机械同形**：滤杯（`mod.rs:4198`）、借用/所有权
  （`mod.rs:4096`）、三角形折叠（`provenance.rs:927`）三个夹具都是
  「自教行、ref == concept、term 在定义里、term ≠ concept」——区别只在
  语义，机器分不开。
- **唯一机械可分的差别**：三个夹具里循环自证行是该概念**唯一**一行；
  pg1 里「总水量」还有「以克计 / 常识」行。

代码事实：`provenance.rs:657-662` 一律 Err；`:503`
`covered_nominees.insert` 在 source 分支**之前**；`:713-720` 只查「每提名
至少一行到达 `:503`」；`mod.rs:2086-2101` 表坏两次 → Degraded。

## 上游参考（先读实码再动）

- #309 `3487fc9` `7d0d36d`、#315 `dbd774b`；实码
  `LH/src-tauri/src/engine/node_growth/validator.rs:1266-1348`。
- **allo 的形态上游没有完全对应**：#315 的自落行是 term == concept；本票
  是 term ≠ concept 的循环自证。原则相通——过度执行的一行不是假声明，
  不该让整表作废。本票顺带让 term == concept 的自落行走同一出口。

## 与既有裁决的关系

rs2 R-c「ref 指向本条提名（循环自证）→ 维持 Err 走死因重试恰一次」。
本票是其**子情形**放宽：循环自证行作废后，该概念仍有其他有效行 → 不
Err；概念已无有效行 → 仍返回原 Err（文案逐字不变）。三个方向锚夹具全走
后者，不翻。

「实质守恒」通则成立：作废 = 该行不算数，不声称该 term 有着落；概念覆盖
由其余行决定；真缺口检测仍在碎片面（判名词必须打回）。**默认裁决
（2026-11-29 问询未获回答）：改裁，可复议。**

## R

- **R-a 行级作废**：SelfTaught 分支 `ref_key == concept_identity` 时不再
  `return Err`，记入 `voided_circular` 并跳过该行。循环结束后，被作废行
  所属概念若不在 `covered_nominees` → 返回原「循环自证」Err。
- **R-b 实现约束**：
  - `covered_nominees.insert` 从 `:503` 移到行校验通过之后（循环体末尾）。
  - 签名是 `&mut [TermProvenance]`，删不了行——由 `TableOutcome` 回传被
    作废行的下标/term，调用方过滤后再用；`provenance.rs:901` 的 `&mut []`
    调用点随之调整。
  - term == concept 的自落行在进入 SelfTaught 分支前先判，同样走作废。
- **R-c 读数**：`ProvenanceReadout` 增 `voided_circular`；`GrowthRunStats`
  与 smoke `[provenance: …]` 行跟进。pg0 脚本解析的是原始表，不改但语义
  会漂移，在脚本头注里记一笔。
- **R-d 留痕**：作废行经 `record_review_findings` 通道（`mod.rs:2052-2085`，
  与 rs2 `normalization_findings` 同缝）落 findings，field 用独立机器名
  `provenance_voided`；**issue / advice 避开缺席词与依赖词表**
  （`concept_gaps.rs:56-94`），否则会被 m3 当缺口回灌教练。前端
  `StructureFindingsSection.tsx` 标签表 + 双语词典 +
  `structureFindingsLocales.test.ts` 同步，否则裸机器名上屏。
- **R-e 开关**：`NOMI_LEARNING_PROVENANCE_VOID_CIRCULAR`，缺省 on（机械
  必然项）；off = 基线逐字节。执法档改动，留可回退面。
- **R-f 头注**：`provenance.rs:16-28`「校验失败 = 结论不可用」补一句行级
  作废。

## 范围外（如实记录）

- **enforce-all 档仍会死**：第 9 行伪已教属 pg1 Stage 1 直接出处规则，
  不在本票范围；本票之后该档仍 Err → Degraded。缺省 staged 档（直出/同
  节点 report-only）下本票即可过。
- **输入面减法**（候选词清单瘦身：描述性长短语不进候选，或标注「描述
  短语填常识或不填」）是伴生候选——模型可见改动须挂开关 + 真机 A/B，
  并入 sf14 的开关实验，不在本票做。
- 修补回合会读全部 source 的未消费 findings（`SVC:1078-1103`，不封顶）
  ——本票新增的 `provenance_voided` 行会进结构修补 LLM 输入。处置与
  sf16 同一裁决（见 sf16）。

## Acceptance

- **夹具回放**：用 `assets/sf13-pg1-batch1-provenance-fixture.json` 建
  Scripted 单测——staged 档下 `voided_circular == 2`、`degraded == false`、
  该批 5 节点带有效表落图；enforce-all 档下仍 Err 且死因不再是循环自证。
- 三个 rs2 方向锚夹具不动仍绿（`normalized == 0`、`retried == 1`、反馈含
  「循环自证」）。
- 新增：term == concept 的自落行走作废；被作废行为该概念唯一行 → Err；
  开关 off 逐字节基线。
- `cargo test -p nomifun-learning` 全量绿；双臂 smoke 对照读数进 Resolution。

## 回退条件

- 出现「该打不打」的放行（回放臂方向锚翻转）→ 关开关。
