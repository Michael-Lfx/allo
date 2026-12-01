---
id: sf11
title: quiz「到期但无可出题」死环——徽章永挂、提示误导、窗口自关
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

纯阅读类课程（全部候选节点零客观题）的检测徽章会永挂（报告 G4，allo
独有；代码面确证，真实数据命中率未核实）。因果链每一环都在代码里：

1. 零客观题的课时完成即全额 XP（`settle.rs:133-141`），计入检测触发
   计数（`service/xp.rs:526-530`：`node-completed` 且其后无
   `quiz-completed`）。
2. 满 6 个 → due → 开测 → 零客观题节点直接跳过（`service/quiz.rs:334-337`
   `continue`；变式必须先有 bank 旧题做模板）→ plan 为空 →
   `Conflict("quiz due but no covered node has objective questions")`
   （`:433-437`）。
3. 前端 409 分支正则匹配不上 → 落 `conflictBusy`「当前有任务正在进行」
   → **自动关窗**（`hooks/useQuizSession.ts:148-158`）。
4. 只有 `quiz-completed` 事件能让计数复位，而 start 永远 409。

## R（Q3，三选一；默认裁决 (a)，可复议）

- **(a) 顺延记录**：空计划时落一笔 `quiz-skipped` 事件（或等价标记）让
  计数复位，徽章消隐；文案如实「本课暂无可检测的题目」。最小、不动 N/K
  读面与校准数据。
- (b) 无客观题课时不计入触发：改触发口径，影响 N/K 读面与校准。
- (c) 候选装填越过无题节点扩面取题：改选题面，可能考未学内容。

(a) 的衍生问题在票内解决：徽章是否每 6 个零题课时闪一次——若 due 计算
能知道「该课程全部候选无客观题」，直接不亮。

## Acceptance

- 测试：构造 6 个零客观题课时已完成的课程 → 开测后徽章消隐、文案不显示
  「任务进行中」、窗口不自动关（或关前有可见提示）。
- `cargo test -p nomifun-learning` 全量绿；`check:i18n`。

## 回退条件

- (a) 引入新事件形态触碰到账本不变式测试（d1）→ 退回 (b)。

## 影响面复核订正（2026-11-29）

**命中面比票面宽（确证）**：`quiz.rs:246-265` 先按弱先序
`take(QUIZ_QUESTION_BUDGET)` 截断，逐节点取题过滤在 `:299-337` 之后——
零题节点占了名额又被 `continue` 跳过、不补位；零题节点 `touch_ms` 为空在
弱先序里排最前。混合课只要有 ≥15 个零题节点排前，有题节点进不了候选，
同样 409。只做顺延会把本可考的题一起清零。

**默认裁决修订（Q3 未获回答；可复议）**：(a) → **(a) + 「先滤有题候选再
clamp」**（原 (c) 的最小形态，只动 `quiz.rs:261-265`，不碰未学内容）。
后者改变混合课题量（有题节点补满预算，上限仍 15）与校准点数，与 q3
「如实缩减覆盖面」的措辞有张力——需用户确认；不确认则只做 (a)，并在
Resolution 记录混合课残余。上面的回退条件（d1）实测不会触发。

- **事件形态**：不复用 `quiz-completed`（追加只增账本会把「没考」记成
  「考了」）；用新 kind `quiz-skipped` + `SettlementBasis::Trimmed`（恰 0，
  `validate_settlement` 放行、0 值不过桥）。anchor 不能用课程级
  `{course}:{day}`（同日第二次顺延会被 `INSERT OR IGNORE` 静默吞掉）；
  用 `quiz-skip:{course}:{末位已结算节点}`，天然唯一。
- **`QUIZ_SETTLED_SINCE_LAST_QUIZ`**（`xp.rs:525-528`，用点 `:442/:495`）
  改 `kind IN ('quiz-completed','quiz-skipped')`。其余读面无需显式处理：
  `xp_reading` SUM 加 0、节点面只认 `node-completed`；84 格日历 0 值不显色；
  校准读回合表不读账本。
- **due 不并入「候选有题」**：due 为假后 `quiz_start` 在 `:238-244` 即短路，
  顺延永远写不进去，纯阅读课 N 无界增长且入口卡「N/K」与「尚未到期」
  自相矛盾。保留 due 原样，徽章在纯阅读课每 K 个课时出现一次、点开即消。
- **传输形态**：保留 409 + 原因码 `quiz.no_questions`（sf5），前端按码走
  独立分支显示「本课暂无可检测的题目」、不自动关窗。不改为 200 + 空题面
  （会撞 `useQuizSession.ts:139-143` 的「空回合 = 契约外」门，
  `useQuizSession.test.ts:407` 正钉着）。
- **仓外镜像**：`scripts/seed-learning-triggers.mjs:978`、`:1107` 的 quiz
  谓词必须同步，否则真机走查读数与后端不一致。
- **d1 与 v3 契约不打红（确证）**：d1 只断言行数与两类 kind 各 1 行；v3
  契约按表/列注册。迁移 `070` 的「kind 三线」注释会过时——不改迁移文件
  （校验和），在别处记录。
- **顺序**：本票的顺延写入要走 sf7 改造后的结算写点 → 排在 sf7 之后；
  sf12 R-b 会缩小可出题池、把更多课推进空计划路径 → sf12 与本票同批或
  在本票之前（map 原把 sf12 排批二、sf11 排批四，需对调）。
- 空计划分支目前零测试覆盖。

## Resolution

**结论速览**：顺延事件 + 计数复位 + 前端按码分支落地（集成分支合并提交
`b9ff52135`；票提交 `3ab73b788` 后端、`0fd421521` 前端 + seed 镜像）。红→
绿 5 例（第 4 例 Trimmed 形态钉修前即绿——印证 `validate_settlement` 放行）。
合并后主仓验证：learning 三跑 **1228 / 0**（基线 1224 + 4）、前端 **648 / 0**
（基线 647 + 1）、typecheck、i18n 12608 键（零新增——复用 sf5 词典句）、
各 check 全过。**纯阅读课徽章点开即消、不再永挂。**

- **后端**：`quiz_start` 空计划经 sf7 `record_settlement(executor)` 落
  `kind='quiz-skipped'` + `SettlementBasis::Trimmed`（恰 0、不过桥）、
  anchor = `quiz-skip:{course_id}:{末位已结算节点}`（同日多次不撞——测试
  钉）、node_id 空；`QUIZ_SETTLED_SINCE_LAST_QUIZ` 改
  `kind IN ('quiz-completed','quiz-skipped')`；`xp.rs` 常量注释补迁移 070
  「kind 三线」过时注记（迁移文件不动）；settle.rs 条款钉。
- **前端**：`start()` catch 在纪元守卫后、409 分支内按 `quiz.no_questions`
  分流——词典句 toast + error 相留窗可关可重试，**不调 onRequestClose**；
  `onConflict` 照走（语义核实 = bump quizProgressToken 重拉 N/K，服务端
  已归零故徽章即消隐）。
- **各读面核实清单**（R-b）：xp_reading SUM 加 0；进度尺只认
  node-completed；84 格日历 0 值不显色；打卡 SUM 加 0；课程卡 total_xp
  SUM 加 0、settled_nodes 不变；跳过置位守卫按 node_id 精确匹配（顺延行
  node_id 空不误伤）；校准读回合表不读账本；smoke quiz 臂按
  `kind='quiz-completed'` 过滤且夹具有题——顺延 kind 不入镜。
- **混合课残余（R1 裁决如实确证）**：clamp 先于取题过滤——15 零题节点占
  满预算时空计划仍会发生，但走顺延不挂死；重排不做。
- **seed 镜像**：`seed-learning-triggers.mjs` 两处同步（实际 `:987/:1116`
  ——sf12 勘误的行号又偏移，同一对）。
- **计量**：首编 1m43s（build-dir 路径键控命中，同哈希）；磁盘 47G → 46G。
