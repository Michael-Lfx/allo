---
id: sf19
title: 碎片裁决读数扩列——三值分布、分源计数、名词臂覆盖核放宽
type: task
status: open
assignee:
blocked_by: []
part_of: map.md
---

## Question

`FragmentReadout` 只有 total/rows/unhandled/degraded，没有三值分布和分源
计数（`learning_graph/fragment_verdict.rs:125-144`）。review-subtraction
map「v3c 清单瘦身逐类开闸」要的噪声占比基线正缺这个。另：名词臂只认
issue 与片段或治理行互含（`:296-310`），缺上游 #234 的「与任一已被指名
的清单片段互含」。

## 上游参考

- #213 `aaf54ee`（闸位出口读数扩列：fragment_verdict 三值分布随各源片段
  计数同行落列）；#234 `76feafe`（评审面单字预滤 + 名词覆盖核放宽
  relates）。

## R

- **R-a 读数**：`FragmentReadout` 增 `verdicts: {noise, noun, out_of_scope}`、
  `by_source`、`single_char_filtered`；smoke 读数与 GrowthRunStats 跟进。
- **R-b 名词臂**：覆盖核加「与任一已被指名的清单片段互含」——只放宽
  机器读法，不把 reject 变 pass。
- **R-c（须 A/B，默认不做）**：definition 源单字预滤——改评审输入，
  挂开关、真机 A/B 定缺省。

## Acceptance

- 读数非门禁；smoke grow 臂读数行可见三值分布。
- 名词臂放宽有正反两向单测（仍打回 / 不误打）。
- `cargo test -p nomifun-learning` 全量绿。

## 回退条件

- 名词臂放宽致 reject → pass 翻转 → 回退 R-b。

## 影响面复核订正（2026-11-29）

- **扩列会编译红 7 处（机械）**：`FragmentReadout`（`fragment_verdict.rs:124-144`，
  derive Copy/Default/Serialize，4 字段）有 7 处字面量构造不带
  `..Default::default()`——`fragment_verdict.rs:715/716/719`、`mod.rs:4757/
  4965/5361/5410`；`ReplayFragmentReadout`（`mod.rs:2175`）在 `:2270` 逐字段
  拷贝。
- **读数行无逐字解析方（确证）**：仓内没有脚本、测试或闸门解析
  `[fragments: …]`；逐字出现处全是历史对照卡和票面，扩列不改它们。消费
  链：`mod.rs:1867` → `:2132-2134` → `SVC:2798` → `GrowthRunStats`
  （`SVC:3285-3288`）→ `learning_smoke.rs:1559`。金样、文档、快照都不变。
- **`single_char_filtered` 的代价比票面写的大**：`derive_naming_list`
  （`:437-470`）现在只在声明源滤单字、不回数；取数要改返回形状，调用点
  13 处（生产 2：`mod.rs:2229`、`SVC:4033`；测试 11）。建议单列小票或
  本票只做三值分布与分源计数。
- **名词臂 R-b**：闭包现为 {片段 term} ∪ {治理名词行 term} 的子串互含
  （`:148-150`）；既有钉 `:587/:598/:606/:652/:672` 加 rs6 golden 三例
  （`:1283/:1309/:1326/:1337`）。需新增正例「射线张开」被「射线」覆盖；反例
  三条——部分重叠不算、独立点名的「边」不被「内角和」覆盖、pass 臂不动
  （上游 #234 裁决 2）。
