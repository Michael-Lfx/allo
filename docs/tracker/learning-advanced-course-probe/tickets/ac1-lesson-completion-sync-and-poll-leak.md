---
id: ac1
title: 切页往返后课时完成不刷新、卸载僵尸轮询与 completed 早于落库竞态
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

2026-12-03 真机测试 SWBLI 课《边界层：无滑移与黏性主导的贴壁薄层》（`01a23994-5284-7a10-9a33-ce71829b8fa2`）时，课时已在后台完成落库（`09:56:41.5`，`content_generated=1`，5 节正文 + 5 道题），但用户界面转圈结束后直接变回「生成内容 / 生成课时内容」，表现为「静默失败」，直到 `10:04:41` 手动重进页面才加载出正文。

### 已核验的现场证据

1. **新工作区收终态帧只消忙不刷数据**：
   - 位置：`ui/src/renderer/pages/learning/components/LearningGraphWorkspace.tsx:658-676`。
   - `09:54:34` 用户点进概念详情页（`/learn/concepts/...`）卸载原 `LearningPage`，`09:54:39` 返回课程页重挂新实例。
   - `09:56:41.5` 收到 WS `completed` 帧后，`resyncLesson(lessonId)` 只调用 `refreshRegistryBusy()` 清掉 `registryBusy.lessons` 让按钮停转，**从未调用 `onRefresh()` 重拉课程详情**，导致界面 `lesson.generated` 永久停留在 `false`。
2. **已卸载旧页面的僵尸轮询泄漏**：
   - 位置：`ui/src/renderer/pages/learning/hooks/useCourseLearning.ts:60-78`（`pollLessonTask`）。
   - `pollLessonTask` 无组件卸载中止机制（无 `AbortController` / `mountedRef`）。旧 `LearningPage` 虽于 `09:54:34` 卸载，其轮询循环仍在后台每 2 秒打 `GET /api/learning/generation-tasks`，并于 `09:56:42.021` 轮到 `done` 后向已卸载组件发了一整套 `GET /tags` + `GET /courses` + `GET /reviews/due` + `GET /courses/:id`，结果被丢进空气。
3. **后端 `completed` 事件早于 SQLite 落库**：
   - 位置：`crates/backend/nomifun-learning/src/service/lesson.rs:1272-1290`（`generate_graph_lesson_content`）。
   - 第 `1273` 行先 `emit_lesson_event(COMPLETED)`，第 `1289` 行才执行 `self.persist_lesson_output(lesson_id, &output).await?`。若前端收到 `COMPLETED` 立刻重拉详情，存在读到 `content_generated=0` 旧态的竞态窗口。

### 待深入分析与验证项

1. **全消费面普查**：
   - 检查传统课程工作区 `CourseWorkspace` 是否存在同样的「切页往返后课时完成只消忙不刷新」问题。
   - 检查后端传统课时生成路径（`generate_traditional_lesson_content`）及大纲/生长/结构事件是否存在同类「先发 `completed` 后落库」顺序问题。
2. **刷新时机与防重复请求设计**：
   - 当页面**未卸载**时，`pollLessonTask` 完成后会调 `load()`；若 `LearningGraphWorkspace` 的 `resyncLesson` 在 `event.phase === 'completed'` 时也调 `onRefresh()`，会否触发双刷新？如何按单调序号或 in-flight 合并避免重复拉取？
   - `resyncLesson` 若在确认 `!busy.lessons.has(lessonId)` 后再调 `onRefresh()`，加上后端将 `emit_lesson_event(COMPLETED)` 移至 `persist_lesson_output` 之后，能否彻底消除落库竞态？
3. **卸载中止后的副作用核对**：
   - `useCourseLearning.ts:60-132` 的 `pollLessonTask` 与 `prefetchLesson` 加上卸载中止后，需确认：`setBusyId(null)` / `Message.error` 不再对已卸载组件触发，且不会打断后台已入队的生成任务（后台任务脱离请求生命周期）。
4. **验证方式（机械先写红测试）**：
   - 前端补切页往返（卸载→重挂→收到 WS `completed` 帧）的渲染测试，验证可见工作区自动调用 `onRefresh()` 且旧实例轮询被清理。
   - 后端补顺序断言测试，验证 `COMPLETED` 事件发出时 DB 中 `content_generated` 已为 `1`。

### 结案标准

输出清晰的影响面清单（图课 + 传统课 + 前后端时序图）与最小修复方案，确认无边界副作用后转 `task` 票施工。

## Grill 定案（2026-12-03，Q3 / Q7）

- **范围（Q3）**：图课 + 传统课 + 后端两条路径一次统一收口——
  1. 后端 `crates/backend/nomifun-learning/src/service/lesson.rs`：`generate_graph_lesson_content`（`:1273`）与 `generate_traditional_lesson_content`（`:1047` / `:1102`）均改为**先 `persist_lesson_output` 落库，再 emit `COMPLETED` 事件**。
  2. 前端 `ui/src/renderer/pages/learning/hooks/useCourseLearning.ts`：`pollLessonTask` 与 `prefetchLesson` 补齐组件卸载中止（停止轮询与状态写入，不中断后台任务）。
  3. 前端 `LearningGraphWorkspace.tsx` + `CourseWorkspace.tsx`：统一接上 `registryBusy` + WS 终态重同步，收到 `completed` 且确认任务出队后调用 `onRefresh()`（与 `load()` 合并防双刷）。
- **切页卸载边界（Q7）**：切页离开即中止前端轮询与下一课自动预生成（不引入全局轮询单例）；当前课时后台照常完成，返回课程页由工作区自动承接转圈并在完成后刷新。
- **施工纪律**：先写红测试（后端 `persist → COMPLETED` 顺序断言；前端切页卸载→重挂→收 WS `completed` 自动刷新 + 卸载中止轮询断言），再实施。

## Resolution

**结论速览**：已完成并在 `feat/learn1202` 合并收口（`d585ef276` + `d28a322eb` + 合并 `0d961103e` + 评审修复 `0a68daac4`）。

- **后端**：`service/lesson.rs` 图课与传统课（agent + legacy 两条路径）统一经 `persist_and_emit_lesson_completion` 落库提交后再发 `COMPLETED`（落库失败发 `FAILED`）。
- **前端**：`useCourseLearning.ts` 接入 `AbortController` 并在组件卸载或跨课切换（`courseId` 变化）时中止轮询与下一课预生成；抽离共享 hook `useLessonCompletionResync.ts` 供 `LearningGraphWorkspace` 与 `CourseWorkspace` 复用，收 `completed` 终态出队后（含 1.5s 重检超时兜底）调用 `onRefresh()`，并与 `index.tsx` 的 `coalesceInFlight` 合并防双刷。
- **验证**：`cargo test -p nomifun-learning` **1,301 passed / 0 failed**；前端学习页相关测试 **50 passed / 0 failed**；`typecheck` / `check:i18n` / `check:theme` 全绿。


