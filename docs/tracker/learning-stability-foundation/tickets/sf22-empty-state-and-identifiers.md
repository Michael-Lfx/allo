---
id: sf22
title: 空态分叉 + 时长轻注 + 机器标识清尾
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

三处用户面如实性缺口（报告 G21；另见代理 E 清单）：

- **空态一句兜三种情况**：「暂无可学的节点」（`zh-CN/learning.json:658`，
  渲染 `components/LearningGraphWorkspace.tsx:1161`）——新课零节点、全部
  学完、等前置，同一句、无出路。
- **时长无「估」标注**：「{{min}} 分钟」（`learning.json:652`）；该行的
  `?? 10` 是数据不一致时才可达的潜伏兜底。
- **机器标识残余**：`components/structure/BlockDetail.tsx:98-105` 的 slug
  行与裸 door id；`pages/settings/LearningSettings.tsx:139-144` 的裸
  `{{algo}}` 枚举。

## 上游参考

- #264 `b358a78`（`no_nodes` 分叉，如实话术指向动作）、#266 `5ad9968`
  （「约 N 分钟（估）」轻注三面落位）、#272 `b358a78`（机器标识下屏）。

## R

- **R-a 空态三分叉**：零节点 → 指向上方「补充节点」；全部学完 → 「本课
  已学完」；等前置 → 指向被挡原因（复用 sf20 的 `prerequisite_gaps`）。
- **R-b 时长轻注**：「约 {{min}} 分钟（估）」；`?? 10` 兜底不上屏。
- **R-c 机器标识**：删 slug 行；`{{algo}}` 映射人话或收进 Tooltip；door id
  Tooltip 改摘要句（可保留作诊断，默认裁决：保留）。

## Acceptance

- 三分叉渲染测试；`bun run typecheck`、`check:i18n`。

## 回退条件

- 无。

## 影响面复核订正（2026-11-29）

- **R-a 第三分叉的数据源错了**：票面写「等前置 → 复用 sf20 的
  `prerequisite_gaps`」，但 sf20 的 gap 只提示不挡，永远不会导致推荐集
  为空。能造成「非空但无推荐」的是 `blocked`（R 软闸）——第三分叉改用
  `graph.blocked`，文案指向薄弱供给节点（「建议先复习 X」）。
- **R-c 的 slug 行与 sf18 同文件**（`BlockDetail.tsx:98-105`）：sf18 是
  slug 消费方、本票删 slug 行——串行施工。
- **455–462 定义检查族移出本票**（与报告「#270 暂缓」一致）。
- **「零节点」前提有误**：零节点走 `LearningGraphWorkspace.tsx:1102` 的
  `DeclarationWindow`，根本不渲染 `learningGraphReadyEmpty`（`:1161` 在
  else 分支）。该键实际只兜两种情况：全部已满足，或全部被软闸挡。R-a
  实际是两分叉 + 「全部跳过」。
- **存在第三种情况：全部跳过**——`satisfies = Completed ∨ Skipped`
  （`models.rs:2009-2011`）。说「本课已学完」不实，需单独文案或中性兜底。
- **解除对 sf20 的依赖**：数据都在视图模型里——
  `detail.modules[].lessons[].status` 与 `graph.blocked`（`types.ts:598`；
  `recommended = ready − blocked_ids`，`learning_graph.rs:4809-4841`）。零
  后端改动，不必加 `blocked_by`。
- **真正的「无出路」在折叠头部里**：软闸建议条（`:995`）位于可折叠头部
  （`:840-1033`，a 波）。头部折叠时「等前置」的用户只看到一句空态——分叉
  的行动入口应放在内容区，不依赖头部可见。
- **BlockDetail 还有裸 door id 行**（`components/structure/BlockDetail.tsx:93-104`
  的 Tag；`:105` 的 `slug: {block.slug}` 是硬编码字面量）——票面只提了 slug
  行。删行还是改摘要句需裁决；`GateCoverage.tsx:141` 的 Tooltip 与 `:109`
  的 aria 也含 id。
- **「（估）」只改一个键会不一致**：`LessonStudy.tsx:987` 的 `{est} 分钟`
  与 `xpGaugeRemaining`（`learning.json:265`，sf21 A 类）不在 R-b 范围——
  一并改。
- **`{{algo}}`**：`learning.json:425` 在嵌套 `settings` 段，值是后端开放
  字符串（`pages/settings/LearningSettings.tsx:50-51`）；settings 测试零引用。
- **测试面**：无必红。`plainLanguageDictionary.test.ts:71` 钉了
  `learningGraphStructDoorRefsLabel` 文案，不要顺手删键。BlockDetail 现有
  测试不点开块详情。闸门：`check:i18n`。

## Resolution

**结论速览**：三 R 全落位，零后端改动（集成分支合并提交 `9ab7d5441`；票提交
`a3c4e246b`，18 文件）。红→绿 15 例新测试；学习页
`bun test --isolate src/renderer/pages/learning` **640 pass / 0 fail**
（合并后主仓连跑 2 遍同读数；基线 625）；typecheck、i18n 服务 49 / 0、
check:i18n 12605 键（+4 新增 −1 死键 + 3 改写）、check:motion 82/82、
dead-css / button-layout-contract / error-surface-contract / theme 全过。

- **R-a 空态分诊（按订正节用 `graph.blocked`，未用 sf20 gap）**：全部
  completed → 「本课已学完」；satisfied 含 skipped → 中性「部分节点已跳过」
  （不说学完）；就绪空 + `graph.blocked` 非空 → 列薄弱供给 + 「复习薄弱
  节点」行动钮——**放内容区，折叠头部藏不住**（订正节的真无出路问题）；
  残局兜底旧句。
- **R-b 时长轻注**：`learningGraphNodeMinutes` → 「约 {{min}} 分钟（估）」
  （LessonStudy 同键复用、死键 `minutes` 删）；`xpGaugeRemaining` →
  「预计还需约 {{count}} 分钟」（内部词 `est` 清除）；`?? 10` 兜底不上屏
  （分支判据改 primaryLesson）。
- **R-c 机器标识（R11 默认）**：`BlockDetail` slug 行删；裸 door id 的 Tag
  与 `GateCoverage` Tooltip / aria 改 terrain 判据摘要句；settings 裸
  `{{algo}}` 改人话句、算法码收进 Tooltip（诊断不丢）。
- **实现注**：`BlockDetail` 出判据需 terrain——经 `StructureGraphTab` →
  Mindmap / RelationNet / RouteMap 加可缺席 `terrain?` prop 透传（票面未写
  通路，取最小接线）；sf3 两用例因 aria 契约变化同步（改值即红类，票内一并
  修）；455–462 定义检查族按订正节移出未动。
