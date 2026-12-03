---
id: ac4
title: 建课弹窗缺失基础声明/程度声明输入口与前后端契约断层
type: research
status: open
assignee:
blocked_by: []
part_of: map.md
---

## Question

后端学习图建课接口（`GenerateCourseRequest` / `StructureInput`）已完整支持 `learner_basis`（基础声明）与 `proficiency_statement`（程度声明），并贯穿 `prerequisite-terrain`、`goal-decomposition`、`COACH_SYSTEM`、`structure-mount`、`structure-repair` 全链路；但当前前端「创建课程 → 学习图 Beta」弹窗仅提供「学习目标」和「AI 模型」两项输入。

### 已核验的现场证据

1. **前端建课弹窗现状**：2026-12-03 实机截图确认，「学习图 Beta」Tab 无任何基础声明或程度声明入口。
2. **后端真实收到的 prompt**：
   - `calls.jsonl` Call 0（`prerequisite-terrain`）：`学习者基础声明：（未提供——按纯零基础处理）`。
   - `calls.jsonl` Call 1（`goal-decomposition`）：`程度声明：（未提供——请依据目标扩写一句可检验的程度声明）`。
   - 由此导致所有学习图课程（包括研究生级 SWBLI）从第一步起就被强制按「纯零基础」画前置地形与入口台阶。
3. **反向亮点**：Call 1 在未提供 `proficiency_statement` 时自动扩写的程度声明成色相当高，说明「程度声明可选（留空由模型扩写）」是合理默认，真正致命缺失的是 **`learner_basis` 无法告知系统学习者的真实起点**。

### 待深入分析与验证项

1. **代码与历史考古**：
   - 核查 `ui/src/renderer/pages/learning/` 建课弹窗组件及 `api.ts` / `types.ts`：`learner_basis` 与 `proficiency_statement` 是在哪次简化（如 d5 建课简化）中被移除，还是前端从未接线？
   - 核查后端 `service/learning_graph.rs` 是否已持久化 `learner_basis`（注意检查：`structure_json` 里 `terrain.learner_basis_assumed` 存了，但重生成结构或二次生长时读的是哪一列？若结构生成失败，`learner_basis` 会不会丢失？）。
2. **真模型探针（先验证后端链路本身是否真吃得进 `learner_basis`！）**：
   - 在不动生产代码的前提下，拿同一 SWBLI 目标（及一个中间态空气动力学目标），分别跑「无 `learner_basis`」与「显式传入 `learner_basis`（工科本科 / 气动研究生两档）」的 `prerequisite-terrain` + `goal-decomposition` + 首生长探针。
   - 核心验证问题：
     - 填了高起点 `learner_basis` 后，`prerequisite-terrain` 是否真的把地板抬高到声明水平（不再出矢量分解、一元求导）？
     - `goal-decomposition` 的 `basic` 块与 `door_refs` 是否同步上移？
     - 首生长教练与评审在「有高起点 `learner_basis` 但概念账为空」时，会不会依然撞死在 `term_provenance` / `fragments` 上？（直接为 `ac5`、`ac6` 提供实证输入。）
3. **产品交互形态评估**：
   - 如何在不增加零基础用户建课门槛的前提下暴露这两个字段？（例如：默认折叠的「高级选项 / 补充我的当前基础与目标程度」，或零基础 / 有基础两档快捷切换 + 自由文本。）
   - 建课后是否允许在首次生长前修改 `learner_basis` 并重生成结构？

### 结案标准

产出：(1) 前端缺失与后端持久化链路核查报告；(2) 带 `learner_basis` 的真模型三阶段探针对比记录（零基础 vs 中间态 vs 专家态）；(3) 前端最小交互方案，随后拆出 `task` 票并解锁 `ac5`/`ac6`/`ac7`。
