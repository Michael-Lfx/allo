---
id: sf8
title: 任务注册表残余收尾——排队等待者被弃即回收、后台建课 panic 兜底
type: task
status: open
assignee:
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
