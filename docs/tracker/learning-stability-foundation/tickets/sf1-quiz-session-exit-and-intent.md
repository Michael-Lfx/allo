---
id: sf1
title: quiz 会话出口与意图态清理——组卷可关、意图态对账、有作答先确认
type: task
status: closed
assignee: zhangyj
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

## Resolution

**结论速览**：G1 / G2 / G5 已修，后端零改动（集成分支合并提交 `4a06c3f54`；
票分支 `5a37acdd3` → `9b9b16f13` → `91bf96ba3` → `01c4e67f2`）。R-b（组卷
deadline）按 R7 未做。红→绿 16 例；学习页
`bun test --isolate src/renderer/pages/learning` **576 pass / 0 fail**（基线
560）；typecheck、i18n 服务 49 / 0、check:i18n 12594 键（+3）、check:motion
82/82、button-layout-contract / dead-css / error-surface-contract 全过。

- **R-a 组卷在途可关**：`QuizSession.tsx` 的 `cancel` 只放开 loading 相
  （`if (state.busy && state.phase !== 'loading') return;`）；判分 / 结算请求面
  保持单飞、在途不可关。**取代 u3 R4 时期「在途请求期不关窗」的口径**
  （已在 u3 票面追加注记）。
- **R-a 的迟到守卫（轮次纪元）**：`close()` 自增 `epoch`，`start()` 在 await
  之后与 catch 首行比对——被弃权的那一轮迟到回包（成功 / 409 / 其它）静默
  失效，不写态、不 notify、不 bump 令牌、不回调。不用永久 disposed 旗：
  `useQuizSession.ts` 的挂载效应是「挂载即 start、卸载即 close」，StrictMode
  双挂载为 start → close → start（有用例钉住）。**catch 的次序「纪元守卫 →
  409 分支 → 其它错误」是契约**——sf5 / sf11 的原因码分支应落在 409 之内。
- **R-c 意图态对账**：挂载门比对**路由 `id`**（不是 `detail.course.id`）。
- **R-d 有未交卷作答先确认**：只在作答 / 判分 / 待交卷三相、且收集器非空或
  当前题有草稿时才确认；report 相与空白直接关。新键
  `quizAbandonConfirmTitle` / `…Content` / `…Ok`，取消复用 `common.cancel`。
  `beforeunload` 已加。

**落定与偏离（均可复议）**：

1. **横幅点击改「到站意图」**（记 ref，路由到站那一帧才落成
   `quizSessionCourseId`，`index.tsx:111-129`）：HashRouter 的 location 更新走
   `startTransition`，直接置位会多出一帧「意图已置、路由未到」——朴素对账会
   让合法的横幅开测被清掉（实施时对照用例打红）。
2. 检测开着时换课或回列表，会话随之关闭（原先悬在别的页面上）。
3. `beforeunload` 挡不住 HashRouter 的站内后退；桌面关闭走
   `ipcBridge.windowControls.close`，是否触发未核实——注释已写明局限。

**局限（票外，未修）**：

- 判分 / 结算在途时经路由离开，迟到的失败回包仍会 toast（只有 `start` 有
  纪元守卫）。
- 换课在途窗口里上一课详情还顶着显示时，点它的「开始检测」现在是空点。
- 新的页面级测试装置与 sf2 / sf3 的重复约 250 行，留 code-review 抽共享。
- 工具坑：jsdom 30 + React 19 下原生 input 事件到不了 `onChange`，测试按仓内
  先例直接调 input 的 `onChange` prop。

**红→绿 16 例**：容器 +7（loading 相点关闭即关；关闭后迟到的 409 不 toast /
不 onConflict / 不 onClose；已判分关闭先确认；report 相直接关；草稿未判分
也确认；空白直接关；beforeunload 有作答拦、交卷后不拦）；控制器 +4（迟到成功
不写态；迟到 409 静默；迟到网络故障不落 error 相；StrictMode start → close →
start 不被拦死）；页面级 +2（横幅点击后提前离开、详情加载失败，意图均不
残留）。另 3 例写时即绿（判分在途不可关、en-US 确认框零中文、横幅到站对照）。
