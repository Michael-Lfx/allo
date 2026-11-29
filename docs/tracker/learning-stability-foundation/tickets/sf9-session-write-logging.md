---
id: sf9
title: 会话写口结构化日志——置位 / 判分 / 结算 / 开测 / 放弃各有入口出口行
type: task
status: open
assignee:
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
