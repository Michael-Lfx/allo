---
id: sf23
title: 票面校正：rs9 规格参照 / Ready 词条措辞 / 口径注记
type: task
status: open
assignee:
blocked_by: []
part_of: map.md
---

## Question

本轮对照与影响面复核发现三处文档与实码不一致。纯文档票，零代码。
（立票时列的第四项「rs8 票面勘误」经复核**撤销**，见下。）

## R

- **R-a rs9 规格参照**：`learning-review-subtraction/tickets/rs9-linker-absorption.md`
  规格参照从「#253 停止 = 同尝试回退落位」换为 #292 形态（补源只补
  assumes，停止 = 可见失败，`LH/src-tauri/src/engine/node_growth/facade.rs:795-808`）；
  注明票面从未开工；闸门重审时按 v1.27 形态重读。定义词缺口已由上游改走
  欠账队列（对应本波 sf16）。纯追加注记，不改原文。
- **R-b CONTEXT.md Ready 词条措辞精确化**：`:129`「任何不满足就绪的节点被
  整批打回」笼统盖住了两道不同的门——assumes 指向全图无人供给的概念
  （结构门，只能整批打回）；依赖同批兄弟供给（Sibling Non-supply，节点级
  移除、其余照常落库，`:140`）。改为区分两道门并交叉引用，**保留「发布即
  就绪是硬不变量」原句**。sf17 拆分若日后落地，再补第三种形态。
- **R-c 口径注记**：review-subtraction `map.md:16-19`「评审的 28.6k 思考
  token = 逐词落行程序真正在执行」是因果推断，已被同文件 T1 结论（卸表
  不降思考）证伪。**追加注记**说明 91% 是 reasoning 占输出的份额、不等于
  誊写成本；不改写原句。

## 影响面自查（2026-11-29）

| 项 | 结论 |
| --- | --- |
| R-a 对象 | rs9 票面 `status: open` 无 Resolution，确未开工 |
| 原「rs8 勘误」 | **撤销**：rs8 票面 `status: closed`，Resolution `:64-65` 早已写明「缺省按回退条件改关；开关保留为运维面」，`:98-101` 连测试面同步都记了。过时的只是会话记忆（已更正），票面不需勘误 |
| R-b 闸与测试 | 无脚本闸检查 `CONTEXT.md` 措辞；三个 `.rs` 对它的引用都是 `///` 注释，无 `include_str!`——零测试、零闸影响 |
| R-b 时机 | 不再与 sf17 绑定：sf17 已降为读数先行，拆分后置。现在只做两道门的措辞精确化 |
| R-c 性质 | 是追加注记而非勘误他人笔误；零内容删除 |
| 顺手小件（不在本票） | `NOMI_LEARNING_AUTO_REFILL_BUDGET_SECS` 未进 `docs/reference/configuration.md`（`configuration.md` 与 `learning.zh.md` 均零命中）；ADR-0018 未写缺省值，无需同步 |

## Acceptance

- 三处文档与实码一致；`git diff` 零内容删除（技术方案规范）。

## 回退条件

- 无。
