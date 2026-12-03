---
id: ac5-1
title: 入口清单里「暂无对应知识组」的门改为不可勾选的前提自检参考项
type: task
status: open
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
  而不是勾一个哑巴勾选。是否在参考项旁加一句指路文案，取决于 grill Q35
  （建课弹窗输入口的去留）——Q35 落定后补。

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
