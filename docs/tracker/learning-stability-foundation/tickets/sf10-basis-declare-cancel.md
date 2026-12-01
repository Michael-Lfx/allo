---
id: sf10
title: 已会声明接真取消——「注册表能取消而任务体不认 token」的假取消收口
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

已会声明是分钟级任务（`service/learning_graph.rs:6086-6089` 注释），
函数体（`:6049-6545`）零 token / 取消检查；同文件其他长任务都有
`let token = task.token()`（`:397/:667/:1021/:2120/:7084`）。前端声明按钮旁
无取消钮（`components/structure/GateCoverage.tsx:195-206`）（报告 G6）。

**影响面复核发现：现状比「没有出口」更糟——是一个静默的假取消。**
取消端点只拒 `KIND_LESSON`（`service/generation_tasks.rs:601`），所以
`basis_declare` 任务今天就能在注册表层被置 `cancelled`；但任务体不认
token，照跑到底、落库并发 `basis_declared`。pg3 删课走的
`cancel_for_course`（`service/course.rs:786`）对它同样只改表不停任务。

**函数体真实结构（立票时的「逐概念可停」模型不成立）**：

| 段 | 行 | 性质 |
| --- | --- | --- |
| 一次结构化 LLM | `:6239-6248` | 分钟级 |
| 提名分类循环 | `:6276-6312` | 纯内存 |
| 歧义时再一次 LLM | `:6329-6338` | 可选 |
| 单事务 | `:6380` begin → `:6385-6483` 落库循环 → `:6491` 锚行 → `:6504` commit | 毫秒级 |

落库在一个事务里，不存在「停在已完成概念、保留已写声明」——只能是整单
零写入。若拆成逐概念提交，会出现「概念已入册、锚行缺失」，破坏「锚表即
铸造出处」（迁移 070 `:611-620`）。

## 上游参考

- #268 `132fe4e`（声明入门基础任务补取消出口：cancelled 死代码激活，
  中性终态可重发）。

## R

- **R-a 后端接 token**：四处可插检查点——登记后（`:6199` 前）、二次 LLM
  前（`:6315`）、事务前（`:6380`）、commit 前（`:6504`）。两次 LLM 调用
  用 `CancellationCompleter` 竞速（先例 `:2326-2334`）。取消 = 整单零写入。
- **R-b 事务内课程存活复核**：`declare_basis` 事务首句复核课程未墓碑
  （pg3 四条迟到写守卫未覆盖声明路径）。
- **R-c 前端取消钮**：声明进行中显示取消，复用按任务键取消端点；显隐挂
  `basisDeclareBusy`（`LearningGraphWorkspace.tsx:612-615`），同时处理
  queued 与 running。原 declare 请求会以 409「生成已被用户取消」收尾，
  现有 catch（`:677-691`）只认 `already running` → 会弹红色「已会声明
  失败」，须加取消分支。
- **R-d WS 帧**：新增 `basis_declare_cancelled`（既有 `phase: cancelled`
  形制），不动 x12 互钉；前端 `:636-643` 对任意课程帧都会重拉读数并重算
  `registryBusy`。
- **R-e 文案**：「已取消，本次未写入，可重新发起」。

## 默认裁决（可复议）

取消粒度 = **整单取消、零写入、中性终态可重发**。重发不重复由门口级
幂等保证（pending 剔除已声明门口，`:6151-6158`）。取消若落在 commit
之后（毫秒竞态），注册表记 cancelled 而声明已落库，文案以读数为准。

## Acceptance

- 测试：LLM 阶段取消 → 零锚行、零新概念、任务终态 cancelled、零
  `basis_declared` 帧；事务前取消同上；重发一次成功且不重复；墓碑课
  调用 → 零写入。
- 前端：取消钮渲染测试；取消后不弹红色失败；双语断言。
- `cargo test -p nomifun-learning`、`bun run typecheck`、`check:i18n`、
  `check:button-layout`、`check:theme`。

## 回退条件

- 无。

## Resolution

**结论速览**：假取消收口为整单零写入（集成分支合并提交 `6a4d2f37e`；票提
交 `c6fe2f307` 后端、`c6455be1d` 前端，11 文件 +1063/−10）。红→绿 12 例
（后端 4 + 前端 8）。合并后主仓验证：learning 两跑 **1242 / 0**（基线
1238 + 4）、app `--lib learning_smoke::` 38 / 0；前端 typecheck、学习页
**660 / 0**（基线 652 + 8）、i18n 服务 49 / 0、check:i18n 12612 键（+1）、
motion 82/82、button-layout（1064 TSX）、error-surface 全过。学习页一次
通过零抖动。

- **R-a 四处检查点**：登记后（`set_step` 后）、二次 LLM 前、事务前、
  commit 前——共享 `declare_cancelled_outcome` 收尾 helper（对端点先置终
  态无操作 + 取消帧 + 409 `generation.cancelled` 原因码——sf5 通道复用）。
- **两次 LLM**：`CancellationCompleter` 竞速（先例 `:2326-2334` 形态）。
- **R-b 事务内课程存活复核**：事务首句墓碑检查 → NotFound 零写入（分钟
  级删课窗口实测）。
- **竞态窗口处置（缺省裁决）**：LLM 竞速丢回稿、事务窗取消 = Err 回滚零
  写入、commit 后毫秒竞态 = 注册表 cancelled 而声明已落库 → **读数为准**
  （前端重拉后如实显示已声明态）。
- **重发幂等**：门口级 pending 剔除已声明门口（`:6151-6158`）——实测取消
  后重发成功、恰 1 锚行 2 概念、终态被替换为 done。
- **R-c 前端取消钮**：declaring 显 / cancelling 转圈 / 非声明隐；queued
  与 running 同钮（queued 走 sf8 凭证 abandon、running 走 token）；409
  取消分支走 `generation.cancelled` 原因码——中性提示不弹红。
- **R-d WS 帧**：`basis_declare_cancelled` 沿 `phase: cancelled` 形制，
  x12 清单 23 值未动、无枚举测试需同步。
- **实现注（诚实两处）**：①「事务前取消」经二次 LLM 竞速确定性实现（一
  次 LLM 与事务间无用户可驻留 await 点）；commit 前检查点由收尾 helper 语
  义覆盖、无独立探针（内存库事务窗微秒级无法确定性驻留）；②LLM 错误臂非
  取消错误仍走守卫 Drop → failed（保持既有 detail 行为）。
- **pg3 `cancel_for_course`**：未改未测——本票后任务体认 token，自然修复。
- **计量**：首编约 4 分钟；磁盘 425G→424G 已用（共享 build-dir，增量约
  1G 内）。
