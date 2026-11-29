---
id: sf23
title: 票面校正：rs9 规格参照 / Ready 词条措辞 / 口径注记
type: task
status: closed
assignee: zhangyj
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

## Resolution

**结论速览**：三处文档已与实码对齐，集成分支 `feat/learning-stability-foundation`
直接提交（纯文档，无代码无测试，未开 worktree）。

- **R-a** `rs9-linker-absorption.md` 末尾追加「规格参照校正注记」：注明本票
  从未开工；「上游史」引用的 #253 回退形态已被上游 #292 改写为「补源只补
  assumes、停止 = 可见失败不落位」（`LH/.../facade.rs:795-808` 返回
  `GrowthError::Exhausted`；ADR-0041 第 4 条），已对上游实码核实。原文零改动。
- **R-b** `CONTEXT.md` Ready 词条：「任何不满足就绪的节点被整批打回」改为
  区分两道门——assumes 的概念既往批次与本批都无人以足够档位教过 → 整批
  打回（结构门 `ng.assumes.uncovered`，`mod.rs:433-447`）；只由同批兄弟供给
  → 该节点本批移除、其余照常落库（兄弟剪枝 `SVC:3862-3911`，只在结构门
  通过后运行）。「发布即就绪是硬不变量」原句保留。
- **R-c** review-subtraction `map.md` 时间解剖段追加注记：「28.6k 思考
  token = 逐词落行程序」是因果推断，已被同文件 T1 证伪；原句保留。
- **撤销项**：立票时的「rs8 票面勘误」经复核不成立（rs8 Resolution 早已
  如实记「缺省改关」），未做。
- **未做·另记**：`NOMI_LEARNING_AUTO_REFILL_BUDGET_SECS` 未进
  `docs/reference/configuration.md`——运维开关缺用户面文档，留作顺手小件。
