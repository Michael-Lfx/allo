---
id: sf16
title: 缺失行落账为可消费缺口——被拒批的缺口不再随批丢失
type: task
status: open
assignee:
blocked_by: []
part_of: map.md
---

## Question

打回时的 problems 与缺失行不持久，缺口随被拒批丢失（报告 G16）：

- `record_review_findings` 只落 `review.findings`（`service/learning_graph.rs:1469-1489`）。
- `learning_graph/concept_gaps.rs:101-116` 是散文标记分类、封顶 5、无年龄、
  无下游门。

## 上游参考

- #304 `5b5e4eb`（欠账队列 + 前沿选料：缺失行变可消费债务，前置欠账不许
  延后）；实码 `LH/src-tauri/src/engine/node_growth/term_admissions.rs:222, 399`。

## R（最小面，**不做硬门**）

- **R-a 落账**：打回时 problems 与缺失行经 `record_review_findings` 落
  findings（field 区分 `missing-row` / `problem`），带首现时间。
- **R-b 识别**：`concept_gaps.rs` 对 `missing-row` 类用结构化标记识别
  （散文启发式保留作兜底）。
- **R-c 注入**：缺口注入装箱，限量。

硬门 `debts.downstream` 拿走教练对前置欠账的裁量（`CONTEXT.md:148`
Growth「缺口块供它决定」），**另裁**。触发条件：sf16 落账后读数显示同一
缺口连续 ≥3 批未被教练消费。

## Acceptance

- 打回后缺口在结构 Tab findings 可见；下一批教练上下文含该缺口。
- `cargo test -p nomifun-learning` 全量绿。

## 回退条件

- 无（纯落账与读面）。

## 影响面复核订正（2026-11-29）

- **口径校正**：「problems 不持久」准确说是正常打回路径不入 findings。
  末轮报告以字符串存在于动作簿 Failed 行的 reason（`SVC:2219-2230`）与
  `growth_failed` 事件里；Degraded 路径已由 u02 落 `field=review_problems`
  （`mod.rs:1834-1844`）。
- **缺失行只能在 `mod.rs:2052-2085` 落**：`ReviewOutcome`（`mod.rs:1323-1336`）
  不含 term_provenance，缺失行只在 `concept_review` 循环体内可见，校验通过
  后随 `verdict_outcome` 丢弃——service 层拿不到。落账位置与 rs2
  `normalization_findings` 同缝。problems 在打回分支 `SVC:2953-2992` 拿得到；
  建议按「每轮打回即落」实现，这样能覆盖 sf17 不拆的预算终局与早停终局。
- **表与契约（确证）**：`learning_structure_findings`（`070:510-533`）列
  id/ts/course_id/seq/source/node/field/issue/advice，CHECK 只在 course_id
  格式、`seq>0`、`trim(issue)<>''`——source 与 field 无 CHECK，v3 契约不登记
  取值。首现时间用现成的 `ts` 列。**零迁移。**
- **修补回合会误消费新行（需裁决）**：`SVC:1078-1103` 的修补回合读**全部
  source** 的未消费行、不分类型、不封顶，进修补 LLM 输入。被退节点 /
  缺失行的留痕会进结构修补提示词，而修补只会结构 op——每个自动维护 tick
  多一次 LLM 调用。替代：修补输入按 field 排除「给教练看的类别」；代价是
  这些行会显示「修补已读」但实际没被读过。
- **m3 回灌的三个机制约束**：
  1. `is_concept_gap`（`concept_gaps.rs:101-116`）对 `concept-review` 且
     field 不在 {review, fragments} 的行跑散文启发式——新行只要 issue 含
     缺席词和依赖词现在就会被判缺口。
  2. 封顶 `COACH_CONCEPT_GAP_LINES = 5`（`:52`）是共享池——3 轮 × 8 条
     problems 加缺失行可占满，挤掉老缺口。
  3. `gap_resolved`（`:181-187`）靠 issue 里的「」概念名对照已教账——新行
     issue 必须用「」引概念名，否则永不退休；`same_gap`（`:200-206`）靠
     issue 近似或共享「」概念名并组。
  建议 field 用独立机器名、node 填被退节点标题、issue 用「」引概念名，m3
  按结构化标记识别。
- **触发判定与水位**：任一新行即 `needs_repair`（`SVC:1653-1661`、`:1727`）；
  水位只升不降、修补成功才推（`:1580-1613`）。`growth_wake` /
  `repair_followup` 不读内容。
- **前端**：m1 读接口全量透出（`routes.rs:99`、`SVC:4532-4603`）；结构 Tab
  对未知 field 原样透出机器名（`StructureFindingsSection.tsx:15-38`）——
  必须补标签表 + 双语 + `structureFindingsLocales.test.ts`。
- **与 sf13 的约束**：缺失行落账必须取丢行后的存活行，否则被作废的循环
  自证行会变成欠账（上游 `validator.rs:1255` 注释同义）。
