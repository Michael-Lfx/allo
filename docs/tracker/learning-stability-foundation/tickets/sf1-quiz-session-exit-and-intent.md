---
id: sf1
title: quiz 会话出口与意图态清理——组卷可关、意图态对账、有作答先确认
type: task
status: open
assignee:
blocked_by: []
part_of: map.md
---

## Question

quiz 会话有三处用户可感的卡死/误触发（报告 G1 G2 G5，均 allo 独有）：

- **G1 组卷期间被困**：loading 相 `busy` 恒真，`cancel` 直接返回
  （`ui/src/renderer/pages/learning/components/QuizSession.tsx:368-372`）
  + `maskClosable={false}`；组卷 = 至多 15 节点串行、每节点至多两次变式
  LLM 调用（`service/quiz.rs:299-428`）；`quizStart` 无 deadline
  （`ui/src/renderer/pages/learning/api.ts:403-408`）。
- **G2 陈旧开测意图**：横幅点击置 `quizSessionCourseId` 后导航
  （`index.tsx:500-501`），清除点只有会话回调（`:347/:351/:353`）；详情
  加载失败或提前离开即残留，之后打开任意课程对**旧**课程自动开测并支付
  组卷成本（`:417/:436` 无条件挂载）。
- **G5 作答无退出确认**：作答只在客户端内存，ESC 即关，刷新即丢。

## 上游参考（先读实码再动）

- #238 `1b0344f`（S1 探测相位反馈上提 + 跳过出口）、`4d3b0fd`（S3 退出
  语义四型 × 有无作答矩阵）：`LH/src/pages/learn/ui/session-runner.tsx`。
- #240 `1b2d609`（迟到 `onStarted` 守卫：先核挂载 ∧ 槽内无异场再交付）、
  `a24f54c`（弃权败者收尾）。

## R

- **R-a loading 相可关**：`cancel` 不再因 busy 早退（仅判分/结算请求面
  保持单飞）；关闭即弃权——后端 supersede 语义已在（`quiz.rs:458-461`），
  零后端改动。
- **R-b deadline**：`quizStart` 设与后端组卷最坏路径对齐的上界；超时走
  `networkUnstable` 文案 + 错误相。
- **R-c 意图态对账**：`renderQuizSession` 挂载前校验意图态课程 === 当前
  `detail.course.id`，不等即清位不挂载。
- **R-d 有作答先确认**：`state.index > 0` 或已有作答时关闭弹确认；补
  `beforeunload`。zh-CN / en-US 对称。

## Acceptance

- 渲染测试：loading 相点关闭即关；意图态课程 ≠ 当前课程时不挂载 quiz；
  有作答关闭弹确认、无作答直接关。
- `bun run typecheck`、`bun run check:i18n`、学习页 `bun test` 绿。

## 回退条件

- R-d 确认弹窗被判为打断 → 降为仅 `beforeunload`。

## 影响面复核订正（2026-11-29）

- **行号漂移**：`maskClosable={false}` 实际在 `QuizSession.tsx:379`（票面写 `:377`）。
- **R-b 已有基建**：`ui/src/common/adapter/httpBridge.ts:480-490` 的
  `timeoutMs` 已支持，`:627-638` 真的 abort fetch 并抛
  `BackendRequestError('timeout')`；`utils.ts:144-147` 已映射
  `networkUnstable`。只需给 `quizStart` 加一个选项，零新文案。
- **后端断连的副作用（确证）**：`routes.rs:941-950` 无取消令牌；
  `service/quiz.rs` 全函数唯一写库是 `:467` 的回合行 INSERT（在 LLM 循环
  之后），变式只进内存 plan。结论：DB 零副作用，但 **LLM 成本照付**。
- **R-a 需要迟到守卫（票面未写）**：关闭后 `quizStart` 仍会 resolve。成功
  路径只写已卸载组件的 state，无害；409 路径会 `notify` + `onConflict` +
  `onRequestClose`（`useQuizSession.ts:149-159`）——关窗后弹「未到期」
  toast 并 bump 令牌。守卫**不能用永久 disposed 旗**：`:300-303` 是
  「挂载即 start、卸载即 close」，StrictMode 双挂载为 start → close → start。
  按「轮次纪元」做（`close()` 自增，await 后比对）。
- **R-d 判据要按相限定**：`report` 相 `index` 仍大于 0（`:234-239` 不复位），
  按票面「`state.index > 0` 或已有作答」会在已结算后弹「放弃」。第一题已填
  未判分时 `answers` 为空，会静默丢草稿——把容器的 `response`
  （`QuizSession.tsx:361`）纳入判据；report 相不确认。
- **R-c 应比对路由 `id`**（`index.tsx:58`），不是 `detail.course.id`：详情
  加载失败时 detail 不到达，按票面写法意图态仍残留（与 sf2、sf6 的已删
  课程路径串联）。
- **R-b 超时值没有仓内锚点**：`completer.rs` 零 timeout；预算 15 节点 ×
  每节点 2 次尝试（`generation/activities.rs:428`）。超时后点重试会并发第二次
  组卷，后到者吃唯一索引 409（`quiz.rs:480-489`）。需裁决超时值。
- **`beforeunload` 覆盖面有限**：路由是 `HashRouter`（`Router.tsx:403`），
  用不了 `useBlocker`，站内后退丢作答拦不住；桌面关闭走
  `ipcBridge.windowControls.close`（`WindowControls.tsx:68`），是否触发
  `beforeunload` 为推测（倾向不触发）。仓内先例只有 videoCanvas
  （`canvas-director-workbench.tsx:292`）。
- **改写既有语义**：R-a/R-d 取代 u3 R4「关闭深等于初始态」与容器注释
  「在途请求期不关窗」——需在 u3 Resolution 记一笔被取代。
- **`busy` 覆盖三类请求**：`start`（`:126`）、`grade`（`:176`）、
  `complete`（`:217`）——R-a 只放开 start，判分/结算仍单飞。
- **测试面**：回归面 `useQuizSession.test.ts` 24 例、
  `QuizSession.container.render.test.tsx` 4 例、`api.quiz.test.ts:60`。需
  新增约 5 例：loading 可关、迟到结果不回写、有/无作答关闭、report 相不
  确认、StrictMode 双挂载。
- **闸门**：`check:i18n`（新键约 3 个，须 `bun run gen:i18n`）；
  `check:button-layout-contract` 条件触发（Arco `Button` 同时有 `icon` 与
  可见文字时须带 `flowy-icon-text-btn`）。
- **跨票**：sf5 / sf11 都改 `useQuizSession.ts` 的 `start()` catch 块——
  本票先落，后续注意 rebase。
