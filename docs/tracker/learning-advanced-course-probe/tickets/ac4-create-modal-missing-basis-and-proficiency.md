---
id: ac4
title: 建课弹窗缺失基础声明/程度声明输入口与前后端契约断层
type: research
status: closed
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

## 核查报告（2026-12-03，结案标准 1）

**前端——d5 删除，不是从未接线。** 建课弹窗是
`ui/src/renderer/pages/learning/components/CreateCourseDialog.tsx`（学习图页签只有
目标 TextArea 与模型选择器）。`c2a92e037`（2026-11-10，d5）删掉了 `graphBasis` /
`graphProficiency` 两个输入、对应 props/state，以及 `coursePlan.ts` 的
`buildPlanRequest` 图分支里的两个字段（理由是后端 DTO 三者皆 `#[serde(default)]`）。
`coursePlan.test.ts:71-72` 现在反过来钉死缺席；`types.ts:67-69` 的 TS 镜像字段仍在
但从不赋值。读侧能呈现回执（`types.ts:752` 程度声明、`:839` 假定起点）。

**后端——链路完整，但声明没有存放处。**

- DTO `models.rs:58-64` 两个 `#[serde(default)]` 可选字段 → `routes.rs:38`
  `POST /api/learning/courses/generate` → `service/learning_graph.rs:325`
  `generate_learning_graph_course` → 校验 `optional_statement`（trim、空即 None、
  超 500 字 400）→ 课程行 INSERT 只存 `course_kind` 与 `learning_goal`，声明随
  `StructureInput` 进后台任务。
- 结构生成 `structure_gen.rs:226-300`：先 `prerequisite-terrain`（基础声明缺席 →
  占位「未提供——按纯零基础处理」），再 `goal-decomposition`（程度声明缺席 →
  「请依据目标扩写」），≤3 次尝试。
- 持久化只靠 `structure_json` 回执：程度声明 = `structure.proficiency_statement`，
  基础声明 = `terrain.learner_basis_assumed`。
- 消费面：`COACH_SYSTEM`（`mod.rs:538/564`，每轮生长从回执拼 `CoachContext`）、
  `structure-mount`、`structure-repair`、`basis/declare` 都从回执读。

**五个断层**

1. 前端入口被 d5 删除；native agent 建课工具路径也硬编码 `None`
   （`nomifun-ai-agent/src/learning_course.rs:73-74`，传统课专用）。
2. 没有专用列，声明只活在 `structure_json` 里。
3. 首次结构生成失败或写前取消 → 声明永久丢失（只存在于任务入参）。
4. 回执「纯零基础（未声明）」非空，重生成时被当成已提供的基础声明回灌。
5. **`learner_basis` 从不进课时正文生成**：`service/lesson.rs:9-21`
   `structure_degree_statement()` 只取程度声明，`GraphLessonContext` 无基础声明
   字段；学习者的基础只能经教练生长出的 `assumes` 边间接传到课时。

**处置**：断层 1–4 → 施工票 `ac10`；断层 5 → `ac6` 线 C 探针（是否把基础声明注入
课时上下文以切换语域）。

## Resolution

**本票作为研究票关闭**：三项结案标准全部满足——核查报告（上节）、真模型三阶段
探针（[探针报告](../assets/ac4-learner-basis-probe-2026-12-03.md)，结构 5 臂 + 首生长
2 臂，共 16 次 LLM 调用）、最小交互方案（grill Q8–Q11，落在施工票 `ac10`）。

### 探针结论（冻结改动前二进制 + 隔离快照，输入文本逐字为批准稿）

1. **基础声明真的抬高了地形地板，且抬到声明水平。** 零基线的矢量分解 / 一元求导
   两道地板门，在工科本科与研究生两档双双消失；研究生档的门口清单逐项镜像了
   声明里「没学过」的清单（G1 斜激波/膨胀波正反算、G2 可压缩边界层方程、G5
   纹影/PIV/PSP 实验示意图识读）。中间态目标同样成立（B2 砍掉了整段代数/三角
   前梯子，58 → 45 块）。后端链路确实吃得进 `learner_basis`。
2. **`basic` 块与 `door_refs` 同步上移，但档位语义变成了「离地板的距离」。**
   正/斜激波关系从 advanced 整体降入 basic 并获得 `door_refs`；门位标签块
   14 → 28/30。代价：`expert` 档塌到 1 块，A2 总块数反涨（65 → 72）——抬地板没有
   让课变短，改变的是入口台阶从哪一格铺起。
3. **高基础 + 空概念账的首生长不再撞死，但墙还在原地开火，语域纹丝不动。**
   两臂各触发一次机械门（跨词脏片 / 挂号表逐字核对），都被「恰一次带死因重试」
   吸收，无降级放行；A2 的打回只点名一个真跳步节点（纹影图），其余干净落库——
   评审在声明在场时**更准**而非放水。机械点名清单未变小（84–136 行）；研究生档
   思考 token 反超基线（92k vs 80k）；教练五个节点的 `purpose` 仍全部是日常经验
   切口（「手伸出车窗」「柏油路热浪」）。

### 方法学勘误

- **网关对相同 prompt 有确定性缓存**：零基线臂 A1 与晨间输入逐字相同，返回了
  字节级一致的结果（92s → 5s）。单发调用类 A/B 探针须让输入至少有一字之差。
  课时工具循环的各轮输出在 before/after 各跑次间互不相同，未观察到整跑回放。
- `generated_by` 是模型自述，五臂自报各不相同，不可当实际模型证据。

### 下游去向

- `ac10`（施工票）：已实现并合入 `feat/learn1202`（`3a2f7a3b2` 迁移 073 + 课程行、
  `7685730a9` 前端折叠输入口）；真机核验待含 Q21/Q22 的二进制就绪后进行。
- `ac5`：地板以下的硬前置门在结构层被大幅削掉；`basic` 档变成「入门梯段」清单
  （门位标签块翻倍）——路线 1（结构块级声明）的操作面变大，但须先裁决档位语义
  重排后的产品含义（`basic` ≠ 已会可跳）。
- `ac6`：线 C（教练语域条件化）实证必要、未被现链路自愈；线 B（评审语义）在声明
  在场时更准，样本 = 1，配对负例未测；线 A（切词压缩）需求不减。
- 断层 5（基础声明进课时正文）未做，归 `ac6` 线 C。
