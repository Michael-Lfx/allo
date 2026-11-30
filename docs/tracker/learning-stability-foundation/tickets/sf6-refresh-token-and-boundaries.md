---
id: sf6
title: 页面级刷新令牌 + 局部错误边界——快速写后读数同步、一段失败不整页陪葬
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

`load()` 只写 `courses/reviews/detail/allTags` 四片 state，三处读数在快速
写后不更新；学习页零局部错误边界（报告 G28 G31）：

- Xp 面板只在挂载和 visibilitychange 时重拉（`components/XpPanel.tsx:90-114`）
  → 复习关闭后今日 XP 不更新；重取失败置 null 清场。
- 题目管理页签常驻，但从复习弹窗归档/跳过/删除不重拉。
- 检测横幅只挂载取一次（`components/QuizOverviewBanner.tsx:50-63`）→
  删课/改名后仍列旧课名与已删课程；点已删课程与 sf1 的 G2 串联。
- 数据失败走 toast 不抛，渲染期异常整页陪葬。

## 上游参考

- #242（上游**未落地**；审计建议「轻量『数据已变』事件」而非逐面裱糊）。
- #241 `aa01363`（`SectionErrorBoundary`：段级降级不整页陪葬，重试先清
  query 侧错误——allo 无 query，只需重挂）、`58f8bf7`、`b91c0c4`。

## R

- **R-a 刷新令牌**：`load()` 成功后自增 `dataVersion`；XpPanel /
  QuizOverviewBanner / QuestionManager 依赖它重拉。
- **R-b 局部边界**：学习图工作区、复习弹窗、测验容器各包一层错误边界
  （重试 = 重挂）；**会话作答态不包**（边界吞错会丢已答内容）。
- **R-c 有旧数据不清场**：Xp/basis 重取失败保留旧值（B9 同族）。

## Acceptance

- 复习关闭后今日 XP 更新；删课后检测横幅不列已删课程；注入渲染期异常
  只降级一段。
- `bun run typecheck`。

## 回退条件

- 令牌导致重拉风暴 → 改为写点显式 invalidate。

## 影响面复核订正（2026-11-29）

- **R-a 按票面写法会造成重拉风暴**：「`load()` 成功即自增」——而每张复习卡
  评级/跳过/归档/删除后都会 `load()`
  （`hooks/useReviewSession.ts:80/98/121/145/175`）。常驻的题目管理会每卡
  重拉 `listQuestions` + `listCourses`，外加 `quizOverview`、XP 两请求。
  **改为写点显式 bump**（会话关闭、课程增删改名、题目管理写点）——这正是
  票面原来的回退形态，提升为首选。默认裁决（可复议）。
- **题目管理每次写会双拉**：`components/QuestionManager.tsx:107-108`（另
  `:125-126`、`:154-155`）先 `await load()` 再 `onMutated()`，令牌会再触发
  一次，且带 `setLoading(true)` 闪一下；进页首载同样双拉（挂载拉一次，
  令牌 0→1 再拉一次）。消费方跳过首次 bump，或删掉冗余的一跳。
- **令牌新建、不复用 `quizProgressToken`**：语义不同（「检测 N/K 已变」对
  「页面数据已重载」）；合并会让每次 `load()` 多一次 quizProgress，并扰动
  u 波的 quiz-entry 测试。现有 `quizProgressToken`：写 3 处
  （`index.tsx:348/350/354`）、读 2 处（`:405/:428`）、下游
  `LearningGraphWorkspace.tsx:198/1081`、`CourseWorkspace.tsx:294`、
  `QuizEntryCard.tsx:81`。
- **无通用段级错误边界可复用**：只有 `RouteErrorBoundary` 与
  `SettingsSiderErrorBoundary`，都是带原始报文与堆栈的诊断面板；叶子级
  `InlineRenderBoundary` 已有（`ui/src/renderer/components/Markdown/InlineMarkdown.tsx:114`）。
  本票要新建。
- **边界必须对动态 import 失败重新抛出**（复用 `routeErrorRecovery.ts` 的
  判定）：否则 lazy 弹窗分片加载失败会陷入「重试—再失败」死循环。
- **「会话作答态不包」的精确划法（票面自相矛盾，需裁决）**：quiz 的草稿
  `response` 在容器（`QuizSession.tsx:361`）、`answers` 在控制器 hook——
  边界可以包 `QuizCard`/`QuizReport`（表现层）而不丢作答。复习的 `response`
  在 `ReviewCard`（`ReviewSession.tsx:61`）——**不能包它**。默认裁决：
  复习弹窗不包，只包 quiz 表现层与学习图工作区。
- **闸门**：`check:i18n`（新键约 2 个）；`check:dead-css`、`check:motion`
  （`transition-all` 计数上限 82）条件触发；`errorSurface.test.ts:193-235`
  扫源面禁式。

## Resolution

**结论速览**：三段 + 两个并入项落地（集成分支合并提交 `c2ce2cedf`；票提交
`e19b28b49` 并入项 1 → `4db2a22eb` 并入项 2 → `801642af2` 主范围 →
`c427790b9` 测试 shim，15 文件全在 `ui/`）。红→绿 + 接线契约共 17 例新测试；
学习页 `bun test --isolate src/renderer/pages/learning` **625 pass / 0 fail**
（合并后主仓连跑 2 遍同读数；基线 608 含 1 例夹具假红，已被并入项 2 消除）；
typecheck、i18n 服务 49 / 0、check:i18n 12602 键（+2）、check:motion 82/82、
dead-css / button-layout-contract / error-surface-contract / theme 全过。

- **R-a 刷新令牌**：`dataVersion` 只在高后写点显式 bump（复习关闭、删课 /
  改名 / 归档恢复、题目管理写点）——未复用 `quizProgressToken`（语义不同）；
  题目管理删掉自拉一跳（onMutated → bump → dataVersion effect 恰一次重拉），
  进页首载无双拉（令牌不在 `load()` 成功时自增——影响面复核订正的首选形态）。
- **R-b 局部边界**：新建 `SectionBoundary.tsx`——Result 降级 + `role="alert"`、
  词典整句（原文只进 console）、重试 = 重挂、resetKey 换代自动清错、动态
  import 失败经 `isDynamicImportFailure` 判定原样上抛（不死循环）。按 R9
  划界：包 `QuizCard`（resetKey=activity_id）/ `QuizReport` / 学习图工作区
  （resetKey=course id）；**复习弹窗不包**（`ReviewCard` 持有作答草稿）。
- **R-c 有旧数据不清场**：XpPanel 重取失败保留旧值 + `Message.warning` 一条
  （`xpReadoutStale`）；首拉失败保持静默空态（既有口径）。
- **并入项 1（sf4 带回）**：挂载 / 修补成功但终态帧先于 HTTP 响应——落定清
  标记后重算任务门，按钮不再卡转圈。实现把 409 臂的条件刷新折进 `finally`
  无条件重算（行为等价、少一个标志位；409 既有用例 16 / 16 仍绿）。先红：
  `registryReads=1` 证实无人重算。
- **并入项 2（sf4 带回）**：`GateCoverage.declare` 夹具修复——每例后等 Arco
  弹层退场；基线里那例假红消除。
- 「重试成功后 sf2 错误卡退场」由 sf2 / sf4 既有机制覆盖（错误卡是整页
  state 分支，与段级边界不同时挂载）。

**票外 / 工具坑回填**：jsdom `visibilityState` 需 `pretendToBeVisual: true`
才报 visible（新测试文件已处理）；`afterAll` 需走 bun-types 陈旧类型 shim
（与 sf3 Resolution 同源）；数据刷新测试用 `waitFor` 轮询助手（lazy 弹层
异步上屏，单次 flush 偶发赶不上）。票面「上游 #241 重试先清 query 侧错误」
在 allo 无对应物（无 query 库），票面已注。
