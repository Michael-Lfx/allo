---
id: sf24
title: 探针工具 `learning-smoke prompt-replay`——模型可见改动在实现前测候选文本
type: task
status: closed
assignee: zhangyj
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

## Resolution

**结论速览**：R-a ~ R-d 落地（集成分支合并提交 `f2c72c91c`；票分支
`6d4b6d4e4` → `b50112dbd` → `a5a4bcbb9` → `641740945` → `7bb357a73`）。相对
基线只改 4 个文件（`nomifun-app/src/cli.rs`、`commands/learning_smoke.rs`、
`nomifun-learning/src/learning_graph/mod.rs`、`lib.rs`）；提示词文本、机械门、
生产开关缺省零改动。红→绿 22 条（learning 8 + app 14）。learning 全量
**1165 / 0**（基线 1157 + 8）；app `--lib`：`prompt_replay` 14 / 0、`cli::`
20 / 0、`learning_smoke::` 36 / 0。探针二进制已冻结：
`C:\Users\test\Desktop\work\sf-probe\bin\nomicore-sf24.exe`（sha256 前 16 位
`3a81f75a9c9c7fd7`，2026-11-30 03:15，默认 features）。

**真模型验证未做**（提供方令牌过期，401）——票面 Acceptance 的真模型一项待
凭据恢复后补：`json --calls 1` 自检 → `prompt-replay --channel review --rows
<一条> --runs 1` 应出 1 行 `ok=true`。

- **R-b 两处提取逐字节相等**：`coach_redraft_user_text_stays_pinned_byte_for_byte`
  在提取前落下（3445 字节 / `953ee0fe…`；2845 字节 / `d970aa06…`），提取后
  原样绿；`coach_redraft_sends_exactly_what_redraft_user_renders` 与
  `coach_render_carries_exactly_what_concept_gap_block_renders` 钉住调用点。
- **用法**：`prompt-replay --replay-archive F --rows N[,N] [--channel coach|review]
  [--system-file F | --insert-file F --insert-before 锚 | --problems-file F]
  [--runs 5] --db <快照> --provider <id> --model <名>`。每采样一行
  `[prompt-replay] arm=… archive_row=N run i/N: ok= elapsed_ms= in= out=
  reasoning= model=`；全灭才 EXIT 2；回包原文落观测档案。

**偏离票面（均可复议）**：

- `--rows` 设为必填（没有行号的回放没有意义）。
- `--problems-file` 的替换范围**含段头**（「【打回问题，逐条修复】」到
  「【修订纪律】」整段）——对照臂的文件须自带段头行。
- 未给 `--model` 时，读数行回印按 completer 同一解析得到的缺省模型名。
- 新增 `RawCallChannel::system_switch_envs()`（首行回印「相关开关」的清单）——
  **sf14 加 `NOMI_LEARNING_NO_REFERENCE_SWAP` 时须同步此清单**，否则读数首行
  漏印该开关。

**未做**：R-e（离线分类器）、R-f（`review-replay` 首行加印新开关）——按票面
「可后补」。sf14 收票时需要 R-e / R-f。

**票外发现（未动）**：

- `cargo test -p nomifun-app` **全目标在本机 worktree 编不过**：集成测试
  `local_mode` 报 `sherpa_onnx_sys` 缺 rlib 格式，另见一次性 rustc ICE。本票
  闸门因此用 `--lib`。未在基线提交上复现验证——是既有环境问题还是 worktree /
  共享产物槽的问题，待查。**不要再尝试编全目标**：每次约 +10G 磁盘（本票把
  C: 从 50G 吃到 40G）。
- 覆盖文件逐字节使用、不剥 BOM；sf16 用 `--insert-file` 时块前后换行需与
  生产渲染对齐。

### 真模型冒烟（补录 2026-12-01）

- 前置：凭据自检 `learning-smoke json --calls 1` → **1/1 valid，EXIT 0**
  （提供方令牌 11-30 02:38 UTC 重新登录后仍有效；库快照同日重做，
  integrity ok）。
- 冻结探针 `sf-probe/bin/nomicore-sf24.exe`（`3a81f75a9c9c7fd7`）：
  `prompt-replay --channel review --replay-archive
  Flowy/Nomi-dev/observation/learning-live/2026-11-24/calls.jsonl --rows 2
  --runs 1 --db <快照> --provider 0190f5fe-7c00-7a00-8000-000000000201
  --model AIPC-deepseek-v4-flash` → **1 行 `ok=true`**，票面 Acceptance 的
  真模型一项达成：
  - `archive_row=2 run 1/1: ok=true elapsed_ms=277646 in=11639 out=44943
    reasoning=41083 model=AIPC-deepseek-v4-flash`
  - 收尾 `OK prompt-replay … rows=1 runs=1 samples=1 ok=1/1`，EXIT 0
    （约 4.6 分钟）。首行回印开关清单正常（arm=review:
    REVIEW_PROVENANCE / REVIEW_V2 / REVIEW_FRAGMENTS / REVIEW_CONTEXT_V2
    均未设，system=process insert=none problems=none）。
- 日志 `sf-probe/logs/sf24-prompt-replay-smoke.log`（仓外）。
