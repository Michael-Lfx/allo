---
id: sf12
title: 到期读数单源片段 + quiz 选题活性过滤——徽章与队列口径一致
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

allo 悬空卡处理主体已有同构（删题同事务删卡 `service/lesson.rs:2482-2507`、
归档/待修/墓碑课的卡出队 `service/review.rs:56-70`、过期卡作答 404
`review.rs:1377, 1548`），差两个消费面（报告 G10 G11）：

- **quiz 选题不看题目活性**：`service/quiz.rs:300-311` 只按题型取题
  （`WHERE a.lesson_id = ? AND a.kind IN (...)`）——已归档或待修的题照出；
  白名单含退役的 matching（`service/generation_tasks.rs:58-60`）。
- **到期读数口径漂移**：`due_today`（`service/course.rs:245-249, 307-311`）
  与记忆负荷（`service/memory.rs:95-99, 132-142`）既不过滤题型也不连题目
  行；退役题型存量卡「保留只是不出队」（`models.rs:1583-1588`）会计入徽章
  却永不出现；软闸 due 数只过滤归档（`service/learning_graph.rs:4777-4800`）。

## 上游参考

- #239 `7d43041`（到期投影按题库活性过筛：活性是到期投影的**必备入参**，
  不是逐面各写一份）；设计定案 `d13a8f2`。

## R

- **R-a 可服务卡片段**：比照 `COURSE_ARRANGEMENT_JOIN` 立一个「可服务卡」
  SQL 片段（未归档、题型在白名单、题目行存在、课时未墓碑），队列 /
  徽章 / 记忆负荷 / 软闸四处共用。
- **R-b quiz 活性过滤**：选题加同一活性条件；白名单剔退役 matching。

## Acceptance

- 改前改后逐处对拍（队列 due 数 == 徽章 == 记忆负荷口径），差异逐行解释。
- `cargo test -p nomifun-learning` 全量绿；smoke quiz 臂 EXIT=0。

## 回退条件

- 片段带来可见查询延迟 → 只留 R-b。

## 影响面复核订正（2026-11-29）

- **漏列一处**：`course.rs:459-465` 详情 `due_review_count`。完整对照：

  | 位置 | 读数 | 题型过滤 | 连题目行 |
  | --- | --- | --- | --- |
  | `review.rs:56-70` | 队列 | 排退役 | 是 |
  | `course.rs:245-249 / 307-311 / 459-465` | due_today / due_review_count | 无 | 否 |
  | `memory.rs:95-99 / 132-142` | 逾期、预报、分布 | 无 | 否 |
  | `learning_graph.rs:4784-4800` | 软闸 due | 无（仅未归档） | 是 |

- **会算错数的陷阱（确证）**：`list_courses` / `course_detail` 的子查询靠
  **外层**别名 `c` 关联（`course.rs:245-249`）。片段若自带
  `JOIN learning_courses c`，内层 `c` 遮蔽外层，`e.course_id = c.course_id`
  变恒真，每门课都数到全用户的到期卡。必须用 `m.course_id = c.course_id`
  关联。
- **片段不能是 const**：题型清单在运行时从注册表派生（`review.rs:50-55`）。
  照 `SKIPPED_LESSON_FILTER` 先例做 FROM/JOIN 骨架，谓词另给。
- **R-b 不能原地改 `OBJECTIVE_KIND_SQL_LIST`**：它被教新 XP 比例
  （`xp.rs:68/80/91`）、题目管理列表（`review.rs:304`）、quiz 选题
  （`quiz.rs:311`）共用——原地删 matching 会改变含 matching 题课时的 XP
  金额、让存量 matching 题从题目管理消失。用 **quiz 专用清单**。
  `classify` 缺席是既有漂移（种卡清单含 classify、此处不含），是否补入
  决定 classify 题能否进 quiz（含变式）——单独裁决。
- **「同一活性条件」对 quiz 不能逐字套用**：选题是题级、卡状态是卡级。
  quiz 谓词：题型未退役，且本报名下无卡或卡未归档未待修。
- **软闸接片段会改语义**：目前软闸不滤课程启用态、不滤待修、不滤题型；
  接入后归档供给课的 due 归 0（前端转早练文案）。
- **与 map §七「不动队列出队规则」的关系**：建议片段逐字取队列现规则，
  其余三处向它收敛。队列对手工加的开放题是否服务（`lesson.rs:2412-2415`
  的种卡条件与队列条件不一致）是既有疑点，更严口径另立票。
- **验收订正**：「队列 == 徽章 == 记忆负荷」做不到数值相等（队列受
  `reviewSessionLimit` 截断；记忆负荷含自建题与 7 日预报）→ 改为「过滤
  口径一致，差异逐行解释」。
- **仓外镜像**：`scripts/seed-learning-triggers.mjs:965-968`（due 计数）需
  同步。
- 零迁移；现有索引够用（推测：每张到期卡多 3 次主键查找）。

## Resolution

**结论速览**：可服务卡骨架片段统一四处 due 聚合口径（course×3 徽章 / 详情、
memory×2、learning_graph 软闸）——连题目行 + 注册表白名单 + 归档 / 待修
过滤；quiz 选题改专用清单（去退役 matching）+ 题级活性谓词（本报名下无卡
或卡活）；**复习队列出队规则逐字未动**（收敛目标口径）。红→绿 7 例（含
别名遮蔽护栏）；合并后主仓 learning **1224 / 0**（两遍，第二遍首跑 1 例
tutorial 既有抖动重跑即绿——观察清单已在案）、app `--lib learning_smoke::`
37 / 0 守卫。零迁移、零 i18n。

- **片段形态**：`SERVED_CARD_FROM`（FROM/JOIN 骨架，**不带 learning_courses
  join**——站点用 `m.course_id = c.course_id` 连外层别名，避免遮蔽）+
  `served_kind_sql_list()`（运行时注册表派生，非 const）；course×3 /
  memory×2 / 软闸换用。
- **口径变化**：course 徽章改前 = 卡活性 + 课程启用（不连题目行、matching /
  孤儿卡计入）→ 改后只降不升；软闸改前仅滤归档 → 改后加未待修 + 白名单 +
  供给课现存启用（**归档供给课 due 归 0，前端转早练文案——已裁可接受**；
  R 面全宽不动、被挡条目保留）。
- **quiz**：专用清单 `quiz_kind_sql_list()`（客观 7 类 − matching，运行时
  派生；**共享 `OBJECTIVE_KIND_SQL_LIST` 未动**——教新 XP / 题目管理共用）+
  选题 SQL 加活性谓词；空计划面扩大走既有 sf5 `quiz.no_questions` 通道，
  零新文案。
- **协调者勘误的两处（均已核实）**：①任务书所指 seed 脚本 `:978/:1107`
  实为 xp 事件 quiz 触发计数镜像（非选题谓词），无需改；due readout 镜像
  在 `:965-968`，已同步。②票面红测「归档 / 待修卡计入徽章」在 course /
  memory 侧已是绿（ADR-0017 t1 已滤）——真红在软闸（只滤归档），探针钉
  软闸臂、徽章臂作一致守卫。
- **票外（未动，另记）**：seed 脚本传统模式 CARD_PLANS 第 9 张绑
  `undefined` 系既有疑点。
- **计量**：首编约 3 分钟；磁盘 48G → 47G。
