---
id: sf3
title: 课程级状态隔离 + 迟到 load 守卫——勾选集不跨课提交、结构图不串课
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

`/learn/:id` 同实例跨课，部分状态手工重置、三处漏网（报告 G25 G26）：

- **已会声明勾选集跨课被提交**：`basisDraftChecked` 唯一清除点 = 声明成功
  后（`LearningGraphWorkspace.tsx:618, 656`）；作为受控值下传
  （`:1108/:1271`）；提交 = `checked.filter(!declaredDoors.has)`
  （`structure/GateCoverage.tsx:64,77`）——**课程 A 勾的已会声明切到
  课程 B 后会被提交到 B**。与上游 #241 R3「入门自检勾选集跨课残留」
  完全同构。
- **结构图串课**：`structure` 的 `.catch` 只 `setStructureError` 不清旧值
  （`:373-378`）→ 课程 B 取数失败时结构图 Tab 显示课程 A 的图。
- **迟到 `load` 跨课覆盖**：`pollLessonTask` 轮询最长 35 分钟后
  `await load()`（`hooks/useCourseLearning.ts:52-70, 107`），`load` 是发起
  时捕获的闭包、内含旧 `id`；期间切课 → 旧 id 的结果覆盖 `detail`。
- `activeTab` 跨课保留（`:150`）。

## 上游参考

- #241 R3（同路由换参不重挂 → `remountDeps`）；#240 `1b2d609`（迟到
  回调守卫）。

## R

- **R-a 课程级重挂**：`CourseWorkspace` / `LearningGraphWorkspace` 加
  `key={detail.course.id}`——一并清勾选集、结构、页签。复习弹窗与测验
  容器挂在工作区之外，不受影响。
- **R-b 提交防御**：`GateCoverage` 的 `pendingSelection` 过滤为 ⊆ 当前
  候选门口集（即便上游状态残留也不外发）。
- **R-c 迟到守卫**：`load` 内比对当前 `id`（ref 持最新值）再写 state；
  `pollLessonTask` 之后的刷新经 ref 取最新 `load`。
- **R-d 结构失败清旧值**：`.catch` 里 `setStructure(null)`。

## Acceptance

- 渲染测试：A 课勾选后切 B，`basisChecked` 为空；B 结构取数 reject → 不
  显示 A 的图；迟到 `load` 不覆盖当前 `detail`。
- `bun run typecheck`。

## 回退条件

- 重挂导致不可接受的滚动/页签复位 → R-a 改为切课 effect 精确清四项。

## 影响面复核订正（2026-11-29）

- **重挂面核查通过**：「同实例跨课」前提成立（`RouteFallback`
  `ui/src/renderer/components/layout/Router.tsx:116-139` 对组件不加 key）。
  工作区内 7 处订阅 cleanup 全齐（`LearningGraphWorkspace.tsx:388/:636/:1317/
  :1428/:1544`、`hooks/useGraphGenerationEvents.ts:28`、
  `components/LessonStudy.tsx:851`），无泄漏；挂载即请求的 6 处
  （`:174/:360/:571/:620/:272`、`LessonStudy.tsx:805`）全部已按
  `detail.course.id` 重建，重挂不增加请求；轮询有清理（`:587-602`、
  `LessonStudy.tsx:835-842`）。复习弹窗（`index.tsx:364-392`）、测验容器
  （`:343-358`）、建课进度与 Pill（`:566-631`）都在工作区之外。
  `CourseWorkspace` 自身无请求无订阅。
- **R-d 删除（多余且轻微有害）**：重挂后 `structure` 本来就是 null；R-d
  唯一生效的场景是语言切换重取（`:402` 依赖含 `t`），失败时会把有效结构
  图清成错误态。
- **R-c 漏了两条迟到路径**：`declareBasis`（分钟级）与 `grow` 完成后调的
  `onRefresh()`（`:676/:708/:712`）是 A 课渲染时捕获的闭包，`load` 内含旧
  `id`——用户已切到 B 或回列表时会把页面翻回 A 的详情。建议 `load` 内用
  **单调序号「后发者胜」**，一次覆盖旧 id、旧筛选、并发重叠（sf2、sf4 同
  根，共用）。
- **回退形态「精确清四项」列少了**：至少 7 项——`basisDraftChecked`、
  `structure`/`structureError`、`basis`、`activeTab`、`selectedLessonId`、
  两个呈现 ref、`GraphHistory`/`SystemActionsSection` 的 error。
- **R-a 的两处附带修复**：`GraphHistory` 成功后不清 error（`:1300-1329`）；
  `structurePresentingRef` 从不复位，而水位先于 ref 判定落盘
  （`:454-455`）——同实例下后续课程永不自动呈现。重挂顺带修掉；若回退到
  effect 方案要显式处理。
- **测试面**：回归面 GateCoverage 6 例 + 工作区 5 文件 45 例（已把
  `generationTasks` 打成空桩）。`header-collapse.structure.test.ts` 是源码
  文本断言，改头部区要留神。`pollLessonTask`/`generateLesson` 现为零覆盖。
  无闸触发。

## Resolution

**结论速览**：三处缺陷已修并由页面级回归钉住（集成分支合并提交
`c09476ca0`；票分支 `30ce2f08b` R-b → `c2b7b64a7` R-a → `277bfba4e` R-c，4 文件
全在 `ui/src/renderer/pages/learning/`）。红→绿 11 例；学习页
`bun test --isolate src/renderer/pages/learning` **540 pass / 0 fail**（基线
529）；typecheck、check:i18n / motion（82/82）/ dead-css /
button-layout-contract / error-surface-contract / icons 全过。

- **R-a**：两个工作区加 `key={detail.course.id}`（`index.tsx:423/:447`）。
- **R-b**：`GateCoverage` 的 `pendingSelection` 过滤为「本课候选门口 ∩ 未声明」
  （`GateCoverage.tsx:68-69`）。
- **R-c**：`load` 内单调序号「后发者胜」——`loadSeqRef` + `wins()` 三处（成功
  写 state 前、错误 toast、finally 加载态），落败者不写 state、不弹错、不动
  加载态；`latestLoadRef` 把迟到的旧闭包转交最新闭包（旧 id 不再取数），盖住
  `pollLessonTask` 后的刷新与 `declareBasis` / `grow` 完成后的 `onRefresh()`。
  守卫四处各一条用例，逐个去掉都会打红。
- **R-d 未做**（按订正节删除）。未抽 hook：新建页面级测试装置
  `index.course-switch.test.tsx`（挂真实 `LearningPage`），`index.tsx` 不再
  零测试。
- **后续票须保留**：sf2 / sf4 拆 `load()` 时保留三处 `wins()` 与
  `latestLoadRef` 转交。

**票外（未修）**：同课内 `GraphHistory` / `SystemActionsSection`「成功后不清
error」仍在（切课已由 key 清掉）；`courseGrid` 的 memo 漏依赖 `load`，现由
转交兜住。**工具坑**：Bun 1.3.14 下测试变量名 `declare` 在嵌套箭头函数中
作用域错乱致假绿——已改名；后续页面级测试避开。
