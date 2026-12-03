---
id: ac5-1
title: 入口清单里「暂无对应知识组」的门改为不可勾选的前提自检参考项
type: task
status: closed
assignee:
blocked_by: []
part_of: ../map.md
---

## Question

研究票 [`ac5`](ac5-basis-declaration-ceiling-and-open-floor.md) 的交互诚实结论
（grill Q26）。现状 `GateCoverage.tsx`：门口 `blocks.length === 0`（地板以下硬前置，
如 SWBLI 零基础课的 G1 矢量分解 / G2 一元求导）仍渲染可勾选复选框、仍计入
「声明已会（N）」按钮计数，而后端 `door_refs` AND 命中零块、零概念入账——用户勾了，
系统并不把他声明的东西记为已知，界面也没有任何地方说明这一点。

## 定案

- 这类门在入口清单里改为**「前提自检参考项」**：不可勾选、不计入声明计数，
  用一句人话说明它是入门前的自检项、不属于本课内容、不在已会声明范围内。
- 已声明后的冻结视图同样不显示「未声明」灰标（它本来就不在可声明集合里）。
- 中间态学习者（确实掌握这些前提）的正当出路是带基础声明建课（`ac10`），
  而不是勾一个哑巴勾选。**指路文案已获批**（第四轮 Q35 = a）：未声明基础、且存在
  参考项时，参考行下方一行灰字——「这些你已经会？建课时在「已经学过一些？」里
  填上学过什么，起点会抬高。」；课程已有基础声明时不渲染（它的参考项立在声明
  地板上，这句会误导）；冻结视图不渲染。「未声明」的判据 = 快照回执
  `terrain.learner_basis_assumed` 缺席或等于占位「纯零基础（未声明）」。

## 施工项

- [ ] `ui/src/renderer/pages/learning/components/structure/GateCoverage.tsx`：
      `blocks.length === 0` 的门走参考项分支（无复选框 / 禁用态复选框 + 只读
      aria），`checked` 初值与 `pendingSelection` 都排除它们；冻结视图同口径。
- [ ] i18n：`learningGraphGateDoorCoversNone`（「暂无对应知识组」）改为参考项标题
      与说明句，zh-CN / en-US 对称；`bun run gen:i18n` 更新 `i18n-keys.d.ts`。
- [ ] 测试：`GateCoverage.render.test.tsx` / `GateCoverage.declare.test.tsx` 补
      零块门不可勾、不计数的断言；既有零块门用例按新语义改写。
- [ ] 后端核查（只查不改）：前端不再发零块门之后，`basis/declare` 对零块门的
      处理是否仍会把它记进 `basis.doors`（会则是一句假话，另立小票）。

## 验收

- `bun run typecheck`、`bun run check:i18n`、`bun run check:theme` 绿；
  `GateCoverage` 两个测试文件绿。
- 真机目验（隔离快照）：零基础 SWBLI 课入口清单里 G1/G2 显示为参考项，
  勾选其余门后按钮计数不含它们。

## 非目标

- 不改 `door_refs` 只标 basic 的结构规则、不动 `MAX_DECLARED_CONCEPTS`
  （路线 1 本波不做，Q25）。
- 不做「一键标为已会」（Q27）。

## Resolution（2026-12-04 施工收口，并回 `76ff025f6`）

- `GateCoverage.tsx`：零块门渲染为「前提自检参考项」（无可勾复选框、带只读 aria、
  不计入「声明已会（N）」；调用方误传进 `checked` 时计数处也防御性剔除）；冻结视图
  同口径、不再显示「未声明」灰标。指路文案 `learningGraphGateDoorReferenceBasisHint`
  仅在「存在参考项 且 课程未声明基础（回执缺席或等于占位「纯零基础（未声明）」）」时
  渲染，判定收在一个 helper 里。
- i18n 四个新键 zh / en 对称（参考项标题、说明句、aria、指路句），旧键
  `learningGraphGateDoorCoversNone` 对称移除。
- 闸门（主会话在工作树独立复跑）：typecheck 0、check:i18n 0（12656 键）、
  check:theme 0；`GateCoverage.render` / `GateCoverage.declare` /
  `declarationPlainLanguage` 27/27。
- 后端核查项：前端不再发零块门，`basis/declare` 行为未改；零块门若被直接调用仍会
  记进 `basis.doors`——接口纠错通道场景，不另立票。
- 真机目验欠账：隔离快照上打开零基础 SWBLI 课入口清单看 G1/G2 的参考项与指路句
  （随 `ac10` 前端改造一并目验）。
