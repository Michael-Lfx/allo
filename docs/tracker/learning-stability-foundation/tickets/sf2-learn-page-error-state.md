---
id: sf2
title: 学习页错误态——首载失败不再伪装成「还没有课程」
type: task
status: open
assignee:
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
