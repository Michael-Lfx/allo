---
id: sf24
title: 探针工具 `learning-smoke prompt-replay`——模型可见改动在实现前测候选文本
type: task
status: open
assignee:
blocked_by: []
part_of: map.md
---

## Question

用户施工纪律（2026-11-29）：模型可见的改动要先测 LLM 对新输入的实际响应，
再实施。涉及三张票：sf14（评审 / 教练提示词）、sf15（别名打回反馈）、
sf16（缺口行注入教练上下文）。

现有冒烟工具做不到（探查笔记
`C:\Users\test\Desktop\work\allo-sf-notes\llm-probe-infrastructure.md` §0、§5.0）：

- 只有评审回放臂（`review-replay`），**没有教练回放臂**；system 由代码按
  进程开关生成、**不可覆盖**；没有「换一份反馈文本 / 插入一段内容」的入口。
- 教练面 `coach_draft` / `coach_redraft` / `coach_system` 都是 `pub(crate)`
  （`learning_graph/mod.rs:899/:936/:611`），冒烟所在的 `nomifun-app` 够不着。
- `grow` / `loop` 臂不挂采样标记——同臂重跑会被服务端提示词缓存回放，
  取不到独立样本（同臂只算 1 个样本）。

⇒ 候选文本今天无法在实现前测。本票补一个通用探针子命令；它同时就是
sf14 收票时要用的 A/B 仪器。

**状态（2026-11-30）**：提供方令牌过期（401），真模型探针暂不可跑——本票的
代码与单测不依赖真模型（Scripted completer），照常做；真模型验证等凭据恢复。

## R（探查笔记 §5.0 的函数签名级设计）

- **R-a 公开回放缝**：`learning_graph/mod.rs` 在 `replay_review_with_raw_user`
  （`:2310`）旁新增并在 `lib.rs:109` 的再导出里加上：
  `pub async fn replay_raw_call(completer, model_override, channel:
  RawCallChannel { Coach, Review }, system_override: Option<&str>, raw_user:
  &str) -> Result<String, AppError>`——user 原文逐字节发出；system_override
  给了就用给的，没给按通道取当前进程开关生成的正式提示词；只调一次、返回
  原始回包文本，不解析、不过门、不重试。Coach 用 `COACH_MAX_TOKENS`，Review
  用 `CONCEPT_REVIEW_MAX_TOKENS`。
- **R-b 两处提取纯函数（零行为变化）**，各配「提取前后逐字节相等」测试：
  从 `coach_redraft` 的 `format!`（`:953`）提出 `pub fn redraft_user(...)`
  （rendered_context / previous_json / problems / prior_review / splice_sentence）；
  从 `render_on`（`:806-813`）提出 `pub fn concept_gap_block(lines: &str)`。
- **R-c 子命令** `cli.rs` `LearningSmokeCommand::PromptReplay`：
  `--replay-archive`、`--rows`（逗号分隔）、`--channel coach|review`（缺省按
  档案行 system 头自动判）、`--system-file`（缺省 = 当前进程开关生成的正式
  提示词）、`--insert-file` + `--insert-before`（在 user 的锚串之前插入文件
  内容）、`--problems-file`（整体替换「【打回问题，逐条修复】」到「【修订
  纪律】」之间的段）、`--runs`（缺省 5）、`--db`、`--provider`、`--model`
  （后两者必须成对，沿既有校验）。配一条 clap 解析测试（仿 `cli.rs:796-869`）。
- **R-d `smoke.rs` `run_prompt_replay`**：`wire(…, true)` → 逐行 × 逐采样：
  `SampleMarker::new(pipeline, sample)` → `replay_raw_call` → 一行读数
  `[prompt-replay] arm=<相关开关取值> archive_row=… run i/N: ok=|error=…
  elapsed_ms=… in=… out=… reasoning=… model=<名>`；EXIT 沿「全灭才 2」。
  首行回印本次涉及的 `NOMI_LEARNING_*` 取值与模型名（仿 `:5197-5203`、
  `:5900-5910`）。原始回包照常落观测档案（ArchivingCompleter 已挂）。
- **R-e（可后补）离线分类器** `assets/sf14-advice-order-dryrun.mjs`：读
  calls.jsonl、不调模型，按 problem 来源分桶统计 advice 首提修法族（照
  `learning-provenance-alignment/assets/pg0-provenance-dryrun.mjs` 的样子）。
- **R-f（sf14 收票用，可后补）**：`review-replay` 三条臂的读数首行加印
  `NOMI_LEARNING_NO_REFERENCE_SWAP` 取值。

## 不变量

- **不碰任何提示词文本、不碰机械门、不碰生产开关缺省**——本票只加仪器。
- R-b 的两个提取必须逐字节相等（测试钉）。
- `smoke.rs:6991`（默认模式夹具表不变）与既有 `cli.rs` 解析测试保持绿。

## Acceptance

- 单测（Scripted completer，零真模型）：clap 解析；两个提取逐字节相等；
  `prompt-replay` 在 Scripted 下产出读数行、`--system-file` / `--insert-file`
  / `--problems-file` 各自生效（断言发出的 system / user 文本）、EXIT 语义。
- `cargo test -p nomifun-learning` 全量绿；`cargo test -p nomifun-app`
  按 `cli` 与 `learning_smoke` 过滤的用例绿。
- 真模型冒烟（**等凭据恢复**）：`json --calls 1` 自检通过后，
  `prompt-replay --channel review --rows <一条> --runs 1` 产出 1 行 `ok=` 读数。

## 回退条件

- 无（纯仪器；不进生产路径）。
