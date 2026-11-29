---
id: sf4
title: 任务门重同步 + 重连重取——按钮不再转到重挂、重连后数据面自愈
type: task
status: open
assignee:
blocked_by: []
part_of: map.md
---

## Question

任务门本身已有同构（会话级在途 ∪ 服务端快照，queued 也认），但重算触发
不全，且重连约定未落实到学习页（报告 G27 G29）：

- `refreshRegistryBusy` 只在 `detail.course.id` 变化时重算
  （`LearningGraphWorkspace.tsx:571-573`）+ 结构读数终态（`:598`）+ 两处
  显式调用。**课时生成终态**（`components/LessonStudy.tsx:850-875` 只更
  新进度行）、**`ws.reconnected`**、**吃到 409 之后**
  （`hooks/useCourseLearning.ts:114-115`、`LearningGraphWorkspace.tsx:418-419`）
  都不重算。
- 卡死路径：课时生成在跑时离开再返回，挂载时记为忙、按钮转圈；任务终态
  后无人重算，失败/取消时一直转圈到重挂。
- 学习域只有 `hooks/useGrowthTaskPills.ts:80` 订阅 `ws.reconnected`；页面
  `load()`、`registryBusy`、结构/basis 均未订阅，而课程通道 WS 帧不重放。
  桥层约定见 `ui/src/common/adapter/httpBridge.ts:1019-1022, 1181-1191`。

## 上游参考

- #243 `1137b94`（任务起跑时点失效快照族：queued/begin running 帧到达即
  失效，步级进度事件不失效防风暴）、`147d399`（恢复认排队态）。
- #243 `1b90b8c`（`useSessionTaskLocked` 上提单一来源）。

## R

- **R-a 补三个重算触发**：课时通道终态帧、`ws.reconnected`、任一 409 之后。
- **R-b 重连重取**：页面 `load()`、结构/basis 读数订阅 `ws.reconnected`，
  in-flight 合并防抖。
- **R-c 单一快照源（可裁）**：抽 `useGenerationTaskSnapshot`（单轮询器 +
  订阅）替代五处各自轮询；须保住 2s 快轮询与 35 分钟封顶语义。

## Acceptance

- 课时生成 failed/cancelled 后按钮不再转圈（渲染测试或真机走查）。
- 模拟 `ws.reconnected` 后 `load()` 与 `registryBusy` 重取。
- `bun run typecheck`。

## 回退条件

- R-c 改变轮询节奏引起读数抖动 → 只留 R-a/R-b。

## 影响面复核订正（2026-11-29）

- **`generationTasks()` 六个消费方与节奏**：

  | 消费方 | 节奏 | 位置 |
  | --- | --- | --- |
  | 生长 Pill（全局常驻） | 活跃 2s / 空闲 15s，永不停；带 in-flight 合并 | `hooks/useGrowthTaskPills.ts:42-89` |
  | 课时任务轮询 | 2s，封顶 35 分钟，按 key 等终态 | `hooks/useCourseLearning.ts:52-70` |
  | 结构读数 | 5s，首拍延迟，终态即停 | `structureReadout.ts:106-149` |
  | 恢复态收敛 | 5s | `hooks/useCourseCreation.ts:59/111/344` |
  | 结构 Pill watch | 5s，首拍立即 | `structurePillWatch.ts:194-237` |
  | 注册表重算 | 单次，按触发 | `components/LearningGraphWorkspace.tsx:533-573` |

- **R-c 建议本波不做**：合并为单轮询器会把结构读数与 Pill watch 从 5s 改到
  2s；35 分钟封顶是消费方语义，单轮询器接不住；宿主只能放
  `components/layout/Router.tsx:237` 的全局位（`GrowthTaskPillHost`），波及
  约 110 例测试。退一步只做**同刻请求合并**，不动节奏。默认裁决（可复议）。
- **`:641` 的闭包陷阱**：该 effect 只依赖 `[detail.course.id]`（`:648`）却
  调 `refreshRegistryBusy`。R-a 一旦给它加依赖就会读到旧值——改用 ref 持
  最新函数。
- **终态帧要含 cancelled**：`components/LessonStudy.tsx:861` 只认
  completed/failed；后端有 `phase::CANCELLED`（`events.rs:37`）。课时流是否
  真发未核实——R-a 接终态帧时把 cancelled 一并纳入。
- **重连在双宿主安全**：`ws.reconnected` 是桥层合成本地事件
  （`ui/src/common/adapter/httpBridge.ts:1019-1033`、`:1189-1191`），只在
  重连成功且有投递缺口时发；`ipcBridge.conversation.reconnected`
  （`ipcBridge.ts:932`）web 与桌面同一路径。`dev:web` 下订阅安全。
- **「任一 409 之后重算」的已知边界**：槽锁被孤儿请求占住、注册表又无行
  时，会重启用按钮，再点再 409。可接受，需知情。
- **现有去重**：Pill 有 `rerun`；`QuizEntryCard`、`QuizOverviewBanner` 有
  last-wins 序号；页面 `load()` 没有。
- **测试面**：无必红；工作区测试用真 `ipcBridge` 加哑 WebSocket，新增订阅
  无需改桩。零文案、无闸。
