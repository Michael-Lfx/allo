---
id: sf2
title: 学习页错误态——首载失败不再伪装成「还没有课程」
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

后端不可达或断网时，学习页显示「还没有课程。请选择知识库自动生成，或
导入课程包。」（报告 G24，allo 独有，高危误导——用户会以为数据丢失）：

- `load()` 失败只 `Message.error`，`finally` 置 `loading=false`，四片
  state 仍空（`ui/src/renderer/pages/learning/index.tsx:130-136`）。
- `courses.length === 0` 直接渲染空态（`:508-510`，`zh-CN/learning.json:293`）。
- 带 `id` 进入时 `Promise.all` 整体拒绝 → `detail` 保持 null → 落列表
  分支，URL 仍是 `/learn/:id`。
- 再点同一张卡不重取：`load` 依赖（`:139`）里没有任何能因重试而变化的项。

## 上游参考

- #241 `c884e35`（设置页查询失败出错误态 + 重试，替代永久无声骨架）。
- #241 `aa01363`（`SectionErrorBoundary`，本票不用；sf6 用）。

## R

- **R-a 列表级错误态**：`load()` 失败且四片 state 皆空 → 置 `loadError`，
  渲染错误态卡 + 重试钮（重试 = 再次 `load()`）；`Empty` 只在「成功且
  `courses.length === 0`」时渲染。
- **R-b 课程级错误态**：带 `id` 进入而 `getCourse` 失败 → 课程位渲染
  错误态 + 返回列表，不落列表分支。
- **R-c 有旧数据时不清场**：重取失败保留旧值（现行已是，钉测试）。

## Acceptance

- 渲染测试：`listCourses` reject → 渲染错误态而非 `noCourses`；点重试成功
  后正常；`getCourse` reject → 不显示课程列表。
- `bun run typecheck`、`check:i18n`。

## 回退条件

- 无（纯增分支，不改成功路径）。

## 影响面复核订正（2026-11-29）

- **必须是 state 分支，不能靠 throw**：`RouteErrorFallback`
  （`ui/src/renderer/components/layout/RouteErrorBoundary.tsx:83/:100-105`）
  把原始 `error.message` 与 `error.stack` 直出，违反 o1；`handleReset`
  （`:184-202`）清错即整页重挂并丢全部页面 state。
- **`Promise.all` 全有全无**（`index.tsx:104-113`）：现在分不清是
  `getCourse` 失败还是 `listDueReviews` 失败。R-b 需要拆成逐请求 settle。
- **「四片皆空」把两种情况混在一起**：「从未成功」与「成功且为空后重取
  失败」都会命中，后者会从空态翻成错误态。判据用「本次失败 ∧ 从未成功」
  标记（默认裁决，可复议）。
- **重试时不能再置 `loading`**：`:324` 的全屏 Spin 会卸载整棵子树（含
  复习弹窗，见 `:99` 注释）。
- **`load()` 无并发序号**：先发后到会用旧筛选结果覆盖（sf3 R-c、sf4 R-b
  同根）——与 sf3 的「单调序号、后发者胜」一并做。
- **`load()` 调用点**：页内 8 处（`:143/:299/:319/:387/:414/:434/:523/:540`），
  经 hook 9 处（`useCourseLearning.ts:85/108/128/157`、
  `useReviewSession.ts:80/98/121/145/175`）。
- **错误卡范围（需裁决）**：只替换课程页签，还是整页。只替换页签时，复习
  横幅、导入、生成钮在后端不可达时仍可点。默认裁决：整页错误卡。
- **首测成本**：`index.tsx`（654 行）没有任何直接测试；页面依赖
  `useParams`、lazy、`ipcBridge`、`useConfig`。建议把 `load` 抽成 hook 再
  测——本票量从「小」变「小到中」。
- **闸门**：`check:i18n`（新键 3–4 个；`learning.back` 是「返回课程」，需
  新键）；`check:dead-css` 条件触发——勿照抄
  `SettingsSiderErrorBoundary.tsx` 的 `border-border-2`（该文件在
  BASELINE）。实际管到新错误面的是单测 `errorSurface.test.ts`
  （`:184-188` 键集一致；`:193-235` 扫学习域源面禁式）。

## Resolution

**结论速览**：首载失败改为 state 分支错误态，页面级回归钉住（集成分支合并
提交 `f8bf10677`；票分支 `fcfce7e98` … `8825975c9` 九个小步提交）。生产改动
只在 `index.tsx` 与双语词典两键。红→绿 13 例（新测试
`index.load-failure.test.tsx` 共 20 例，另 7 例写时即绿、钉现状）；学习页
`bun test --isolate src/renderer/pages/learning` **560 pass / 0 fail**（基线
540）；typecheck、i18n 服务 49 / 0、check:i18n 12591 键（+2）、check:motion
82/82、dead-css / button-layout-contract / error-surface-contract / theme 全过。

- **R-a**：`loadError { scope, message }`，scope 记失败时的路由目标；列表路由
  出整页错误卡 + 重试；重试在途钮显示加载态但不置 `loading`（不卸载复习
  弹窗）；`Empty` 只在课程列表取到后才渲染。
- **R-b**：`Promise.allSettled` 逐片落位；`getCourse` 失败出课程位错误态 +
  重试 + 返回课程列表（新键 `backToCourseList`），判定排在 `detail` 之前。
- **R-c**：判据「主片失败 ∧ 本路由目标从未成功」（R8 默认裁决）；有旧值只
  toast，保留旧数据。
- **守卫**：保留 sf3 的 `loadSeqRef`、三处 `wins()`、`latestLoadRef` 转交；失败
  呈现收口在 `surfacePrimaryFailure`——**sf4 / sf6 拆 `load()` 时须保留**。
- 错误文案一律经 `errorMessage` 词典单源；错误卡容器带 `role="alert"`
  （Arco `Result` 不收 `role`）。

**落定与偏离（均可复议）**：

1. 判据取「主片」而非「任一片」：到期队列、标签等次片首载失败只 toast、
   不出错误卡——即 R-b「分清失败片」的落定。
2. 出错误卡时不再叠 toast。
3. `allSettled` 等四片全部落定：一片速败而另一片慢时，报错比原先晚。
4. A 切 B 而 B 失败：显示 B 的错误态（原先顶着显示 A 的详情）。
5. 课程位错误态除「返回」外加了重试钮。
6. 同步段抛出同走错误态（`8825975c9`）。

**留给 code-review**：新测试的 jsdom 装置与 `index.course-switch.test.tsx`
重复约 300 行（沿用各文件自带装置的惯例），可抽共享模块。
