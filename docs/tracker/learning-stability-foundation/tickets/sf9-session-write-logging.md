---
id: sf9
title: 会话写口结构化日志——置位 / 判分 / 结算 / 开测 / 放弃各有入口出口行
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

会话写口零 tracing：`service/progress.rs`、`service/review.rs`、`routes.rs`
零命中；`service/xp.rs` 只有桥失败 warn（`:216`）；`service/quiz.rs` 只有
变式生成有日志；5xx 只留一行通用 error（`nomifun-common/src/error.rs:304-311`）。
半结算发生时无法定位断在哪一步（报告 G7）。

上游病历 B 正是因为 `set_node_learned` 零日志、靠 learner-state 文件 mtime
三重取证才定因，随后补齐写口日志。

## 上游参考

- #244 `d0b789e`（`set_node_learned` 与 est 复议写口补入口 + 出口结构化行：
  幂等空转与失败出口皆有行）、`a5410e7`（start 在簿预检判定行 + 出口行）、
  `52db8dd`（grade_answer 轨别入口行）。

## R

各写口补一行结构化 info（幂等空转与失败出口走 warn），字段含
course/lesson/round/user（脱敏）、结果、耗时：

- 置位：完成 / 跳过 / 撤销跳过（`service/progress.rs`）。
- quiz：start / grade / complete / abandon（`service/quiz.rs`）。
- 复习：提交推进（`service/review.rs`）。
- 结算：`record_settlement` 入账与锚吸收（`service/xp.rs`）。

## Acceptance

- `capture_logs` 留痕断言（沿既有 io::sink 路线，`service/tests.rs` 已有
  范式）；每个写口至少一条入口行 + 一条出口行。
- `cargo test -p nomifun-learning` 全量绿。

## 回退条件

- 无（纯观测面）。

## 影响面复核订正（2026-11-29）

- **名实订正**：allo 没有 `capture_logs`，也没有 `register_redact`
  （`nomi-redact` 只有 `redact_secrets`，未接 tracing 层、本 crate 不依赖）。
  实际范式是 `capture_thread_logs()`（`tests.rs:16500-16525`，线程局部订阅，
  需 `#[serial]` + 单线程 `#[tokio::test]`），配 `captured_log_text`
  （`:16527`）与 `pad_global_tracing_subscriber`（`:18347`），12 处在用。
- **既有断言全按消息子串计数**（`:16532/:18360/:18477/:17476`），新增 INFO
  不打红；唯一整文本断言在 `:17482`（`reason="stale"`），新行避开该片段。
- **user_id**：学习域现有日志一律不打 user_id。默认裁决（可复议）：**不打**
  ——本地单用户，course/lesson/round 已足够定位。
- 生产订阅未压制 `nomifun_learning`（`nomifun-app/src/bootstrap/tracing_init.rs:14-32`），
  新行会落日志。全 crate 仅 11 处带该 target，纪律不统一——本票统一用
  `target: "nomifun_learning"`。
- quiz 判分是纯读零落账、每题一行，建议 `debug` 而非 info。
- 写点清单：置位 `progress.rs:54`；quiz 开测 `quiz.rs:220` / 结算 `:540` /
  放弃 `:129`（调用方 `:461` 与 `course.rs:810`，无独立端点）；复习
  `review.rs:1356/:1525/:1198/:1094`；结算 `xp.rs:160`。
- 与 sf7 耦合：入账行在事务内，桥结果行在 commit 后。

## Resolution

**结论速览**：八个写口全部落位（集成分支合并提交 `2e7fe84e8`；票提交
`ec362d3b4` 置位 + 结算 + 桥、`1eb9747ed` quiz 四口、`7c37af02f` 复习四口）。
统一 `target: "nomifun_learning"`；入口 / 出口成对；幂等空转与失败出口 warn；
失败行带 sf5 的 `details.kind`；**零 user_id**；quiz 判分 `debug` 每题一行；
新行避开 `reason="stale"` 既有整文本断言。红→绿 6 例（捕获范式
`capture_thread_logs_at(DEBUG)` 新档，原 `capture_thread_logs` 改委托行为
不变）。合并后主仓验证：learning 两跑 **1196 / 0**（基线 1190 + 6）、
app `--lib learning_smoke::` 36 / 0（读数行未触及）、零前端改动。

- **逐口**：置位（result=completed/skipped/unskipped/reset、seeded、
  settlement、elapsed；冲突 warn）；quiz 开测（questions/variants/superseded）
  + not-due 等失败 warn；判分 debug 每题一行；结算（nodes/recorded/absorbed/
  earned_total/transition/`phase="post_commit"`）；放弃（scope、rows_affected）；
  复习四口（rating/rating_source/advanced/settlement；门拦 warn
  gate_blocked）；结算（`phase="in_tx"`、**锚吸收为 info**）；桥（既有 warn
  保留 + 成功补 info `phase="post_commit"`）。
- **协调者接受的偏离**：①settle_* 返回类型对齐 sf7 的 `SettlementOutcome`
  （0 值入账不再误标「锚吸收」——4 调用点机械适配）；②`ensure_review_item`
  改返 `Result<bool>` 给置位出口 seeded 计数（行为零变化）；③桥成功行是
  新增（订正只要求统一既有 warn——为满足「每口出口行」验收，删一行即回退）。
- **票外（未动）**：全 crate 5 处旧日志行用字面量 target（lesson.rs /
  lesson_draft.rs / generation/lesson.rs / switches.rs 等）；`INSERT OR
  IGNORE` 吞 CHECK 违约（sf7 已记）。
- **计量**：首编 1m44s、增量 27–47s；磁盘 60G → 59G。
