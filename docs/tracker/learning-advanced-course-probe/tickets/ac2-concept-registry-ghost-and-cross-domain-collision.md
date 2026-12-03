---
id: ac2
title: 概念登记表幽灵词条复活与跨学科命名复用错并
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

2026-12-03 在 SWBLI 空气动力学课程点击「已会声明（G1–G3）」后，SWBLI 课程的概念账第一条变成了一句化学定义：
> `质量守恒`（id=`01a1cef0-304e-7f5a-b487-e0ef7b6fd66a`）：「化学反应前后各元素原子数目与总质量保持不变的定律。」

而模型原本在 Call 2 正确提名的两条流体力学概念（`控制体积分形式质量守恒方程`、`定常质量守恒`）被合并成了这条化学概念的别名，原定义丢失于主定义之外。

### 已核验的现场证据

1. **幽灵词条来源**：
   - 该概念创建于 `2026-11-12T08:46:49.860Z`，来自 `launch-sim 图课程触发数据`（`01a1cef0-304b-721c-a3bb-6f8c123ccd9f`）种入的 7 条假测试概念（#15–#21）。
   - 该课已于 `2026-11-13` 删除（`deleted_at` 已打墓碑）。
2. **删课后为何仍在池中**：
   - 位置：`crates/backend/nomifun-learning/src/service/course.rs:944-997`（`purge_course_content`）。
   - 删课清掉了 `learning_lesson_concepts` 和 `learning_basis_declarations`（所以删课不污染「已教供给」，符合 ADR-0017），但刻意保留 `learning_concept_registry` 行（「概念登记表用户级留池，070 后无 course_id 可按」）。
   - 当前 dev 库中 112 条登记概念里存在大量零引用幽灵词条（无任何活跃/归档课程引用）。
3. **如何复活并劫持新课**：
   - 位置：`crates/backend/nomifun-learning/src/learning_graph/basis_declaration.rs:92-96`（`REUSE_RULING_SYSTEM`）及命名门 `defnear` 检索。
   - 命名门在**全表** `learning_concept_registry` 搜索近形候选（不筛零引用孤儿、不带领域边界），将化学 `质量守恒` 送入 Call 3 复用裁决；`REUSE_RULING_SYSTEM` 写有「宁可复用也不重铸同义概念」单向偏置，模型遂将两条流体力学控制体方程全部裁决为 `reuse`。
   - 随后锚行写入 `learning_basis_declarations`，幽灵词条原地复活成为 SWBLI 的已掌握前置。

### 待深入分析与验证项

本问题由**两个独立缺陷叠加**而成，须分别分析验证：

1. **缺陷 A：零引用幽灵词条的生命周期与候选检索隔离**
   - 核查全仓所有 `learning_concept_registry` 检索入口（`defnear`、教练 `registry_excerpt`、概念总览页、`basis_declaration` 复用门、`concept_review` 候选集）是否过滤 `deprecated = 0` 以及是否区分「有现存/归档课引用 vs 零引用孤儿」。
   - 对比两种治理策略的利弊与 ADR-0017 /「声明可撤、概念不灭」契约兼容性：
     - 策略 1：**检索面隔离**——命名门候选检索与教练词典切片只纳入「被至少一门未删课程（含归档课）的 `learning_lesson_concepts` 或 `learning_basis_declarations` 引用的概念」；零引用词条留在表里只供历史日志/审计反查，永不参与新课复用。
     - 策略 2：**删课/撤声明孤儿自动退役**——在删课事务尾把变为零引用的概念标 `deprecated = 1`（按既有「退役名不占名池」语义），并评估是否允许再次同名重铸或复活。
   - 同步核查 `launch-sim` / 造数清理路径（`--fresh`）是否存在同类残留。

2. **缺陷 B：跨学科同名/近形概念错并（即使两门课都活着也会撞）**
   - 检查 `REUSE_RULING_SYSTEM`（声明面）与 `CONCEPT_REVIEW_TAIL` 判据 3（生长面）两处复用裁决的输入格式：当前 Call 3 的 user prompt 里**甚至没有把候选概念 `质量守恒` 的原定义喂给模型**（见 `calls.jsonl` Call 3：`USER HEAD` 只有 `- 质量守恒（id）— 名字近形（互包含）`，连原定义都没印！）。
   - **重点核实**：请先查 `service/learning_graph.rs` 中构造 Call 3 候选清单的代码，确认是否真的漏传了候选概念的 `definition`！（如果是漏传，模型根本看不见那是「化学反应原子守恒」，几乎必错并！）
   - 设计小样本真模型探针（典型跨学科碰撞对：化学质量守恒 vs 流体控制体质量守恒、数学域 vs 网络域、物理场 vs 数据库字段、数据结构栈 vs 硬件调用栈），验证「补全候选定义 + 修正单向复用偏置为领域/对象一致性判据」后的错并率与正当复用召回率。

### 结案标准

1. 核实 Call 3 候选清单是否漏传原定义（给精确源码行号）。
2. 给出缺陷 A（孤儿隔离 vs 自动退役）的明确推荐方案及契约影响评估。
3. 给出缺陷 B 的探针验证结果（真模型对照数据），之后转 `task` 票落地。

## Grill 定案（2026-12-03，Q1 / Q2 / Q5 / Q6）

- **已查实的源码元凶**：`NeighborCandidate` 结构体本身缺少 `definition` 字段，导致**声明面**（`service/learning_graph.rs:6828-6833`）与**生长面**（`service/learning_graph.rs:3439-3443`）两条复用裁决通道均未向模型传候选概念定义；同时 `070_learning_domain_rebuild.sql:182-201` 确认 `canonical` 无 `UNIQUE` 约束，退役行（`deprecated=1`）不阻塞后续同名干净铸名。
- **孤儿退役与 ADR-0017 对齐（Q1）**：概念命名池有效宽度对齐未删课程（含归档课）引用——在 `delete_course` 与 `revoke_basis` 事务尾，将全库已无任何未删课 `learning_lesson_concepts` 或 `learning_basis_declarations` 引用的概念置 `deprecated=1`（保留行供历史审计）；命名门检索、教练词典切片、概念总览只扫活跃且有活引用的概念。已同步落册 `GLOSSARY.md` 与 `docs/adr/0017-delete-retention-policy-forward-filter-backward-keep.md`（2026-12-03 修正案）。
- **存量背填（Q5，已获迁移高风险区显式授权）**：新增一条轻量 append-only 迁移，将存量库中当前零活引用的 `deprecated=0` 行一次性置 `deprecated=1`（不动活课已绑定概念）。
- **跨学科复用口径与精确同名防线（Q2 / Q6）**：
  1. `NeighborCandidate` 补 `definition`，声明面（Call 3）与生长面（`concept_review`）双边渲染候选定义。
  2. `REUSE_RULING_SYSTEM` 与 `CONCEPT_REVIEW_TAIL` 判据 3 去除「宁可复用」单向偏置，明确「仅同一学科语境与核心定义对象的投影可复用；跨学科异义不得复用」。
  3. 保持活跃正名全局唯一不变量；精确同名（`exact`）命中但新旧定义低相似（跨学科异义）时，不再跳过语义核静默绑定——声明面送裁并在裁决新铸时改用限定正名，生长面由评审打回要求教练改用限定正名。
- **探针纪律**：提示词改动前先跑跨学科碰撞对（化学质量守恒 vs 流体控制体守恒、数学域 vs 作用域、物理场 vs 数据库字段、正例同义复用）真模型探针验证误并率与召回率。

## Resolution

**结论速览**：已完成、通过双轴评审修复与真实库/真模型验证（`62ab60255` + 合并 `6311a2f03` + 评审修复 `0a68daac4`）。

- **孤儿退役与背填**：新增幂等迁移 `072_learning_concept_orphan_retire_backfill.sql`；`delete_course` / `delete_courses_by_title` / `revoke_basis` 事务尾调用 `retire_orphaned_concepts_tx`；`registry_entries` / `registry_entries_bounded` / `render_registry_excerpt` / `concepts_overview` 全部落齐 `deprecated = 0` + 活引用双保险，`lesson.rs` `active_aliases_for` 补齐 `reg.deprecated = 0` 根治退役别名泄漏。
- **跨学科防错并**：`NeighborCandidate` 补 `definition` 并经单源 `format_line` 在声明面与生长面双边透传；`REUSE_RULING_SYSTEM` 与 `CONCEPT_REVIEW_TAIL` 去除单向复用偏置并明禁跨学科硬并；精确同名低定义相似度不再静默并错（声明面走 Call 3 裁决 + `disambiguate_homonym_name`，生长面 `gate_batch` / `coach_draft_kernel` 共享 `resolve_exact_name_collisions`）。
- **验证**：`cargo test -p nomifun-db` **947/0**、`cargo test -p nomifun-learning` **1,301/0**；真实 `Nomi-dev` 快照执行迁移 `072` 精准退役 8 条零引用孤儿（112→104，活课零误伤）；`AIPC-deepseek-v4.1-flash` 3 轮真模型跨学科探针 **18/18 满分通过**（跨学科异义 12/12 `mint`，同域同义 6/6 `reuse`）。


