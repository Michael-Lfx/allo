---
id: sf8
title: 任务注册表残余收尾——排队等待者被弃即回收、后台建课 panic 兜底
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

任务注册表主体已有同构（守卫 Drop 即 failed + panic 测试，
`service/generation_tasks.rs:240-254, 1242-1294`），两处残余（报告 G9）：

- **排队等待者被弃**：等闸循环（`generation_tasks.rs:441-495`）无 Drop
  守卫，守卫在 `Ok(...)` 返回后才构造。等待者 future 被弃（HTTP 客户端
  断开）时记录停在 `queued` → 同键永久 409，只能手动取消或重启。同步臂
  调用点：`service/generate.rs:99-102`、`service/learning_graph.rs:321-322,
  6090-6097`、`service/lesson.rs:608-613`。
- **后台建课闭包 panic**：`service/mod.rs:413-432`，panic 后作业状态恒
  `running`。

## 上游参考

- #246 B5（内层任务 panic 无兜底，任务永久「运行中」）。

## R

- **R-a 等待期守卫**：进入等闸循环前构造一个 Drop 守卫——被弃时把 `queued`
  记录迁 `cancelled` 并回收排队读数；正常准入后交接给既有 `GenerationTaskGuard`。
- **R-b 建课闭包兜底**：后台建课闭包加守卫/catch_unwind，panic 后作业标
  `failed`，一行 error 留痕。

## Acceptance

- 测试：等待者在拿到许可前被 drop → 记录终态、同键可重新发起。
- 测试：建课闭包 panic → 作业不恒 `running`。
- `cargo test -p nomifun-learning` 全量绿。

## 回退条件

- 无。

## 影响面复核订正（2026-11-29）

- **同步臂清单不全**：除票面四处，还有 mount（`learning_graph.rs:661`）、
  repair（`:1015`），以及 outline 被后台建课闭包（`service/mod.rs:414`）
  调用。守卫放在 `begin_registered` 内则六类全覆盖，票面清单只影响测试
  取样。
- **R-a 实现要点**：等闸期 Drop 守卫直接调 `registry.cancel(&key)`——它首
  写即定、已终态返回 None，不重复回收 `gate_queued`。**守卫必须在交接点
  解除武装**，否则会取消刚迁 running 的任务。`finish` 只对 RUNNING 生效
  （`:553-555`），无双重终态写入。既有用例 `:1383` 末尾正好覆盖「取消后
  再弃等待者不重复回收」。
- **R-b 对象是另一张注册表**：`service/mod.rs:413-432` 的作业表是独立的
  `agent_course_jobs`（`mod.rs:150/:620-629`），不是 `GenerationTaskRegistry`，
  票面引用的 panic 范式不能直接照搬。该注册表**零测试**，本票验收是第一例。
  实现二选一：Drop 守卫（拿不到 panic 载荷）或 spawn 边界 `catch_unwind`
  （能带出原因、复用现有 failed 分支——倾向后者）。消费方
  `nomifun-ai-agent/src/learning_course.rs:77-107` → `nomi-agent/src/
  learning_tools.rs:104-121` 已按状态串认 failed，无需改。
- **同类残余（不在原票面）**：关闸臂两段式登记后、spawn 任务首次 poll 前
  被弃，记录会永留 running——并入本票。
- 附带：queued → cancelled 不发 finish 观测行，`learning-tasks.jsonl`
  会留孤 begin（现状已如此，是否补另议）。

## Resolution

**结论速览**：三处弃窗一并收口（集成分支合并提交 `a74b16e90`；票提交
`778ebe9d5`，5 文件 +376/−43）。红→绿 3 例；learning 全量 **1178 / 0**
（基线 1175 + 3，合并后主仓三跑同值，22–24s）；app `--lib` 50 / 0；下游
`cargo check` 过。零前端、零迁移。

- **R-a / R-c 合一机制——武装凭证**：`pre_register` 改发
  `PreRegisteredTask`（武装凭证），**Drop 即 abandon**：queued → cancelled +
  排队读数回收（与排队取消同款落账）；off 臂的 running 行是「登记未起跑」
  形态，直迁 cancelled、绕开 lesson 在跑拒绝面（该窗内无任务体）。
  `begin_registered` 消费凭证，在交接点（迁移 running 与守卫构造之间无
  await）解除武装——凭证永不取消已接续的任务。附带修掉一个新窗口：
  `cancel_agent_course_job` abort 掉等闸的 outline 任务时记录滞 queued。
- **R-b 建课闭包兜底**：spawn 边界 `catch_unwind`（`AssertUnwindSafe` +
  `FutureExt`，倾向项采纳）——panic 载荷转一行 error，复用既有 failed 分支
  （同 nomi-agent tool_execution 范式）。`agent_course_jobs` 注册表首个测试。
  消费方 `learning_course` / `learning_tools` 按状态串透传，核实无需改。
- **红→绿 3 例**：`aborted_gate_waiter_lands_cancelled_and_frees_the_key`、
  `panicking_course_generation_lands_a_failed_job_status`、
  `abandoned_off_gate_registration_lands_cancelled_not_running`。
- **不变量**：终态首写即定、取消先 abort 再置 cancelled 的顺序、queued →
  cancelled 不发 finish 行（「另议」未动）。
- **偏离**：①票面「等闸循环前构造守卫」实化为凭证贯穿登记 → 等闸 → 交接
  全程，覆盖严格更大；②4 个既有用例适配凭证 API（绑定保活，语义不变）；
  ③`abandon` 是 Drop 路径，用宽锁面防 unwind 双 panic（`set_step` 同款）。
- **计量**：首编 1m51s；磁盘 75G → 60G（共享槽新增学习 / app / ai-agent 的
  check + test 代际）。
