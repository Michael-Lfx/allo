---
id: sf15
title: 别名打回带近邻与三条出路
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

两条别名打回消息只有一条出路、无近邻（报告 G14）：候选集其实已在手
（`outcome.nominations[].candidates`），但只渲染给评审、不进打回反馈，
教练看不到被比的是谁（`service/learning_graph.rs:3013-3018, 6875-6884`）。

## 上游参考

- #314 `ba765fb`（铸名门别名裁新铸的死因带近邻与三条出路；实战 Git 课
  3 批耗尽，修后一次过）。

## R

- 两条打回消息带：(1) 被比的近邻名（候选集 top-N + 宿主显示名）；
  (2) 三条出路——改走复用（提名该 concept_id）/ 换名重铸 / 单列提名。
- 机器面零改动，只改打回反馈的装配。

## Acceptance

- 单测：命中别名打回时消息含近邻名与三条出路。
- `cargo test -p nomifun-learning` 全量绿。

## 回退条件

- 无。

## 影响面复核订正（2026-11-29）

- **第二条消息无近邻可带**：`ng.aliases.no_neighbor`（`:6875-6884`）的触发
  条件就是 `plan.candidates.is_empty()`，候选集按定义为空。只有第一条
  `ng.aliases.not_reuse`（`:3013-3018`，评审放行后、别名提名既无 reuse
  裁决也无直定宿主）能带近邻。
- **出路必须改成教练能表达的动作**：票面写的「改走复用（提名该
  concept_id）」教练做不到——教练输出 JSON 没有 concept_id / reuse 字段，
  未知键即违约（`mod.rs:5949` 节点键白名单）；t4 机械转化也只认 field 为
  teaches 或 mints（`advice_alias.rs:35`）。改为：照抄近邻正名直接引用 /
  改走 mints 铸名 / 删掉该提名改用登记表已有名。
- **候选集数据**：`NeighborCandidate { concept_id, canonical, reason }`
  （`defnear.rs:31-35`），无定义字段、无相似度分值；候选强度序里混有零分
  补位的词面 top-3，top-N 可能带噪声——只取定义近邻（≥0.55）以上。
- **两个行为副作用（超出票面「机器面零改动」，需认可）**：
  1. 别名臂的同指纹早停指纹是 `normalize_report(&report)`（`:3029`），含
     消息全文。近邻名进消息后，教练改写提名定义会让候选集跟着变 → 指纹
     变 → 早停不触发，多烧到第 3 轮。建议：**指纹只取提名名**。
  2. 别名臂 `point_names=None`（`:2997`），点修守卫走散文子串口径
     （`growth_retry.rs:251-262`）——近邻正名进报告后，标题含该正名子串的
     节点会被当成「已点名」而豁免早停。建议：**守卫的点名文本剔除近邻段**。
- **测试面**：无逐字断言；`tests.rs:10639`
  `new_alias_without_reuse_ruling_returns_the_batch_with_pointer` 只断言 4 次
  调用与 early_stop——改指纹后须保住。j04 实施记录 `:93-94` 把这条消息
  记为「固定文案」，需追加同步注记。
- 码的消费方：`not_reuse` 全仓只有 `:3014` 一处；`no_neighbor` 有 `:6877`
  与单测 `:6951/:6964`；UI / MCP / smoke / api-types 都不消费。下游是
  `coach_redraft` 的 problems → `last` → 终局错误 → 任务 detail → 失败 Pill
  的 Tooltip（`GrowthTaskPill.tsx:67-70`）。

## Resolution

**结论速览**：三条全落地（集成分支合并提交 `7c033b95c`；票提交 `9876b7176`
R-a 消息升级、`eea6d3e88` R-b 指纹收窄、`febf8e6bb` R-c 守卫剔除近邻段）。
红→绿 4 例；合并后主仓验证：learning 两跑 **1213 / 0**（基线 1209 + 4）；
零前端 / 零 nomifun-app 改动。

- **R-a 消息升级**：`ng.aliases.not_reuse` 打回消息带定义近邻正名（top-3，
  按 defnear reason 前缀「定义近邻」过滤——词面补位 / 名字近形零分候选
  不进）+ 三条出路（候选臂验证过的措辞：照抄近邻正名直接引用 / 改走 mints
  铸名 / 删提名改用登记表已有名）；零定义近邻保持现行消息；
  `ng.aliases.no_neighbor` 未动（无近邻可带）。消息只进打回反馈
  （coach_redraft → 终局错误 → 任务 detail），机器面裁决 / 转化零改动。
- **R-b 指纹收窄（R10）**：别名臂早停指纹 = 仅被拒提名名
  （`normalize_report(&names.join("\n"))`）——近邻段进消息后指纹不再漂移。
- **R-c 守卫剔除（R10）**：点修守卫的点名探针钉「剔除近邻段的报告」——
  标题含近邻正名的节点不再被误当「已点名」。
- **实现注**：候选臂「`mints[].aliases` 即兴形状」疑点经核实为**合法契约
  键**（`growth_contract.rs:29` MINT_KEYS + `ConceptMint` 字段 + 提示词
  模板）——无异常，无需处理。指纹红测须在 R-a 之后写（升级前指纹不可能
  漂移）——垂直切片真红；守卫红测用「整节点移除」（缺省开的点修回填会在
  守卫前静默回填未点名改动）。多近邻连接形「A」「B」「C」探针未验（仅单
  近邻案，如实注）。
- **计量**：首编 1m51s；磁盘 59G → 58G。
