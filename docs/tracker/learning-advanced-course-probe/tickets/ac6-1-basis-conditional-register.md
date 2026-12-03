---
id: ac6-1
title: 基础声明在场时教练语域与课时语域条件化（含基础声明进课时上下文、scope 自洽条款）
type: task
status: open
assignee:
blocked_by: [ac10]
part_of: ../map.md
---

## Question

研究票 [`ac6`](ac6-advanced-growth-review-closed-world-clash.md) 线 C 的施工票（grill
Q28 + Q31）。探针实证：研究生起点的 SWBLI 课首批五节点 `purpose` 仍全部是「手伸出
车窗 / 柏油路热浪 / 水管压力表」式日常切口；课时正文生成根本收不到基础声明
（`ac4` 断层 5：`GraphLessonContext` 无基础声明字段，`structure_degree_statement()`
只取程度声明）。零基础的「日常经验切口」纪律在有专业基础时是语域错配。

## 定案

- 基础声明非空时，**教练语域**（`COACH_SYSTEM` 的「每个节点 purpose 必须点出
  从哪段日常经验引入…找不到日常经验切口的节点不合格」）与**课时 R11 受众语域**
  （`lesson_content_loop.rs` R11，现行以「课程声明面向成人、职场等非低龄受众」为
  条件）**同时**条件化：已声明专业基础 → 从学习者已熟悉的本领域现象、公式、
  工程场景或实验事实切入，直接用领域语言，不要求课程外日常经验；未声明 → 文案
  逐字不变。
- 基础声明**注入课时上下文**（课程行 `learner_basis` → `GraphLessonContext` →
  课时上下文一行「学习者基础声明：…」；未声明不渲染该行）。
- **Q31 scope 自洽条款**：教练生成 `scope` 时的排除项不得是本节点正面内容绕不开
  的近邻概念；绕不开的概念写进正向范围，排除只写真正不教的侧面（`ac9` 死磕的
  上游回写）。
- 开关缺省 **off**。语域三处（教练 / R11 / 课时上下文注入）必须同开同关，共用
  一个开关；scope 自洽条款单独一个开关（便于归因）。命名沿用 `NOMI_LEARNING_*`
  惯例（如 `NOMI_LEARNING_BASIS_REGISTER` / `NOMI_LEARNING_SCOPE_SELF_CONSISTENT`，
  施工时按现有开关宏的写法对齐）。

## 施工项

- [ ] 课程行基础声明读入课时链路：`service/lesson.rs` 组装 `GraphLessonContext`
      时带 `learner_basis`（`ac10` 的 `declaration_column` 已有读法）；`prompts`
      里课时上下文加条件行。
- [ ] R11 条件化 + `COACH_SYSTEM` 条件化（模板按开关与基础声明有无分支；
      off 或未声明路径**逐字节**等于现行文本——这是零基础不回归的机械保证）。
- [ ] scope 自洽条款（独立开关）写进教练提示词的 scope 规则处。
- [ ] 红测试先行：① 基础声明在场 + 开关 on → 三处文案含专业语域条款、课时上下文
      含基础声明行；② 开关 off → 提示词与现行逐字节一致；③ 未声明 + 开关 on →
      与 off 逐字节一致；④ scope 条款开关独立生效。

## 验收（探针先行：模型可见改动先跑真模型）

- 配对 A/B，冻结二进制 + 隔离快照，严格串行：
  - **零基础课 × 2**（SWBLI 未声明基础）：off / on 各跑一次首批生长。on 臂提示词
    与 off 逐字节相同 → 预期网关缓存回放，读数一致即「不回归」（并以单测 ③ 为
    机械保证）。
  - **研究生课 × 2**（`ac4` 探针 A3 课程，在 `growth-A3` 快照副本上再长一批）：
    off / on 对比教练 `purpose` 切口语法（日常 vs 领域）、评审打回数、思考 token、
    机械点名清单行数。改善判据 = 首批 `purpose` 不再出现课程外日常经验切口，且
    无降级放行、落库节点数不少于 off 臂。
  - 课时语域：on 臂对 A3 的一个节点生成课时，R11 读数（正文是否仍「小明说…」）。
- 静态闸：`cargo test -p nomifun-learning`、`cargo test -p nomifun-ai-agent` 全绿。
- A/B 结论回填票面；达标则翻缺省的建议单列，不在本票直接翻。

## 非目标

- 不动评审 `term_provenance` 合法出处（线 B 已降观察项，Q29）。
- 不动 `ac6-2` 的机械层（切词 / 挂号表）。
- 零基础课程的行为零变化（机械保证，不靠采样）。
