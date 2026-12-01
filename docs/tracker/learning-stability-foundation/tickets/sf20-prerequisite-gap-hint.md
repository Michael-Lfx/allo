---
id: sf20
title: 情形 A 前置错位提示位——「建议先学 X」，零 LLM 零重排
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

一个节点的 assumes 是否就绪，完全不看学习者有没有真学过那个供给节点
（报告 G19）：

- 就绪账 `taught_ledger()`（`service/learning_graph.rs:4309-4363`）取
  `learning_lesson_concepts WHERE role='teaches'`——课时**声明**教什么；
  `ready_candidates`（`:4366-4430`）的 `satisfied` 只用来把已学完的节点移出
  就绪集。
- 薄弱软闸 `supplier_r.get(supplier).copied().unwrap_or(1.0)`（`:4816`）：
  没有记忆卡的供给节点 = 满血保留率，从不被挡。
- 结果：用户跳过推荐序直接点下游课时时，系统零提示。allo 推荐序 =
  花名册序，正常按序学习不触发；暴露条件 = 用户主动跳（含跳过、跨课程
  供给）。

## 上游参考

- #229 `898ac44`（情形 A 前置错位检测：读侧提示位 + 今日安排「建议先学」
  提示行，零 LLM、零重排）；实码 `LH/src-tauri/src/domain/scheduling_gap.rs:1-60`；
  ADR-0042:64（不进任何调度输入）。

## R

- **R-a 读侧**：`GraphBlockedView` 旁加 `prerequisite_gaps: Vec<{lesson,
  supplier_lesson, supplier_title}>`——候选的 assumes 里「教它的节点该
  学习者未学完也未跳过」。
- **R-b 前端**：课时卡 / 就绪徽标处显示「建议先学 X」（可点跳转），复用
  薄弱条样式。
- **R-c 不变量**：零 LLM、零重排、**不进就绪谓词、不挡**。

## 默认裁决（可复议）

只出提示，不让软闸把「未学供给」并入被挡。理由：上游 #224 A/B 教训——
机器裁决当阻断用会失败（「红是真缺口，修复动作空间缺失」）；铁律：检测
面与处置面分离。

## Acceptance

- 读侧测试：跳过供给节点后下游候选带 `prerequisite_gaps`；按序学完则无。
- `cargo test -p nomifun-learning`、`bun run typecheck`、`check:i18n`。

## 回退条件

- 无（纯读侧提示）。

## 影响面复核订正（2026-11-29）

- **承载方式定为 (ii)**：新结构 `GraphPrerequisiteGapView` + `LearningGraphView`
  新字段（`models.rs:2506` 一带）。不要扩展 `GraphBlockedView`
  （`models.rs:2333-2344`）——它语义是「被 R 软闸挡」，前端 `weakNodes`
  （`LearningGraphWorkspace.tsx:323-337`）按 `supplier_lesson_id` 聚合会把
  两类混进同一条「去复习」建议，而未学节点没有卡。也不要新端点（要加路由、
  客户端、轮询接线，与 sf3/sf4/sf6 重叠）。零新路由、零新请求、Rust 构造
  点 1 处（`SVC:4631` 附近）、夹具零改。
- **DTO 镜像是手工维护的** `ui/src/renderer/pages/learning/types.ts`
  （`GraphBlockedView` 在 `:580-605`），不由脚本生成——须手改。TS 侧 4 个
  测试文件各有 1 处图夹具，全部 `as unknown as CourseDetail` 强转，不受
  影响。
- **落点**：`ready_partition`（唯一调用点 `:4625`）；`:4665`、`:4709` 两处
  早退要带上空 gaps。就绪谓词有两份（`mod.rs:2424` 的 `ready_set` 与
  `ready_partition` 里 `:4657-4661` 的内联副本）——都不碰。
- **数据来源与三个坑**：
  1. 「已学/已跳过」= `LessonStatus::satisfies()`（`models.rs:2009`）。
  2. `ready_candidates` 只加载本课课时进度（`:4371-4378`）；**跨课程供给**
     节点的进度在另一门课的报名名下，需新加一条按 user 关联的进度查询。
     前端 `openNode`（`:309-316`）对不在本课的 id 直接 no-op——跨课提示
     需给课程名或只显示标题。
  3. 已会声明的概念按满档并入账（`:4331-4353`）——须用
     `declared_concept_ids()`（`:6030`）排除，否则对学习者已声明「会」的
     概念报「建议先学」。
  4. `user_id` 为 None 时沿 `:4626` 的 `blocked` 先例返回空。
- **触发频率被票面低估（需裁决位置与上限）**：票面说「正常按序学习不
  触发」只对「下游节点发布之前供给节点已学完」成立。自动补批恰在就绪数低
  时生长，新下游节点常与未学的供给节点同时在推荐集里——提示会在常规流
  里频繁出现（推测，基于读码）。裁决：课时级行内标签（参照 `:1210-1214`
  的「推荐」Tag，设上限）还是头部条。
- **薄弱条不能复用**：头部薄弱条是一条聚合 `<Alert type='warning'>`
  （`:995-1031`），主行动是开 scoped 复习会话，对未学节点不成立。复用
  Alert 样式可以，另起派生列表与 i18n 键，不并入 `weakNodes`。
- **i18n**：新键同时进 zh-CN 与 en-US 的 `learning.json`（现有弱闸键在两边
  的 `:469-473` 可作命名参照），然后 `bun run gen:i18n`。
- **CONTEXT.md**：Ready 词条措辞不需要改（就绪语义不变，提示是建议）；
  建议新增一条词条，参照 `:167-169` Soft Gate 的写法。
- **与 sf22**：sf22 第三分叉原写「复用 sf20 的 `prerequisite_gaps`」是错
  的——gap 只提示不挡，不会导致推荐集为空。sf22 已订正改用 `blocked`。

## Resolution

**结论速览**：情形 A 落地为纯读侧提示（集成分支合并提交 `6b21b91f6`；票提
交 `302811084` 后端读侧、`9d19ee527` 前端渲染 + i18n、`0ea1de328` CONTEXT.md
词条）。红→绿 9 例（后端 5 + 前端 4）；合并后主仓验证：learning 两跑
**1238 / 0**（基线 1233 + 5）、app `--lib learning_smoke::` 38 / 0；前端
typecheck、学习页 **652 / 0**（基线 648 + 4）、i18n 服务 49 / 0、
check:i18n 12611 键（+3）、motion 82/82、dead-css / error-surface 全过。
CONTEXT.md diff 纯新增一条词条。

- **承载方式 (ii)**：新结构 `GraphPrerequisiteGapView` + `LearningGraphView.
  prerequisite_gaps`；`ready_partition` 旁路产出（候选, 供给）缺口行（三元
  返回），`:4665/:4709` 两处早退带空 gaps。**零 LLM、零重排、两份就绪谓词
  副本均未动、不挡**。
- **四个数据坑全避**：①「已学/已跳过」= `LessonStatus::satisfies()`；②跨
  课程供给带课程名（前端点击 no-op 不跳）；③已会声明概念经
  `declared_concept_ids()` 排除；④`user_id = None` 恒空。
- **R6 默认裁决**：课时级行内标签「建议先学 X」上限 3 条 + 「还有 N 条」
  余量计数；未并入薄弱条（未学节点没有卡，「去复习」行动不成立）；点击
  原位跳转（课内）/ 显示课程名不跳转（跨课）。
- **前端**：types.ts 手工镜像、行内标签组件、双语 3 键
  （`learningGraphGapLead/CrossCourse/More`）、jsdom 渲染测试 + 2 个强类型
  夹具同步（`index.course-switch` / `index.task-gate-resync` 各加一行
  `prerequisite_gaps: []`——机械改动断言零变化）。
- **CONTEXT.md**：新增「Prerequisite Gap（前置缺口）」词条（读侧提示位，
  不挡不排；Avoid：前置锁定、就绪缺口）。
- **实现注**：夹具强转面比订正节预估多两处（`index.course-switch` /
  `index.task-gate-resync` 的 graphDetail 直接标注类型）——机械同步。
- **计量**：首编约 3 分钟、实现后重编 1m06s；磁盘 41G 持平。
