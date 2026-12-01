---
id: rs10
title: 分块冻结探针——多轮编排落在探针侧，真模型量守恒率 / 泄漏率 / 成本
type: task
status: open
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

用户裁决（2026-12-01）：多回合解决注意力问题的方向成立，但「多回合怎么
适配现在的模式」要先把切面想清楚再动代码。锚病历（12-01 row 1→2）证明：
单回合契约下死因重试**不守恒**（1 行被点名 → 6/9 行被改写、reuse 翻转、
note 全丢），根因是「整份重发」把已核定的行又交回模型手里重写。

候选解法「分块冻结」（挂号表按提名分块 → 机械核 → 冻结接受行 → 只重裁被
点名行 → 聚合轮拿已核定表出 verdict/problems/reuse/findings）**在实现前
必须真模型量三件事**：

1. 守恒率是否真的上去了（被冻结的行是否不再被改写）；
2. 分块后聚合轮的判断是否变差（泄漏率——该打回却 pass）；
3. 成本结构变成什么样（调用数 1→N，总思考 token / 墙钟 / 缓存命中）。

现有 `prompt-replay`（sf24）只能单发：一行档案 × 一份 system × N 采样。
多轮编排（第 2 轮的 user 要带第 1 轮机械核的结果）它做不到。本票补一个
**探针侧**的多轮编排臂——**零生产路径改动**，`concept_review` 一字不动。

## R

### R-a 公开缝（`nomifun-learning`，纯导出，零行为变化）

`learning_graph/mod.rs` 在 `replay_raw_call`（`:2494`）旁新增并在 `lib.rs`
再导出里加上：

- `pub fn staged_review_system(stage: StagedReviewStage, blocks: &[&str]) -> String`
  ——分轮 system 装配。`StagedReviewStage { Table, Fragments, Verdict }`。
  三段都是**新增常量**（`STAGED_REVIEW_HEAD` / `STAGED_TABLE_BODY` /
  `STAGED_FRAGMENTS_BODY` / `STAGED_VERDICT_BODY`），既有
  `CONCEPT_REVIEW_HEAD` 等 9 份常量**一字不动**（严格加法；单回合臂 = 现
  行 `concept_review_system()`）。`blocks` = 本轮要索取的块（提名名列表 /
  被点名片段列表 / 被点名行），用于只索取局部而不是整表。
- `pub fn provenance_table_check(batch_json, domain_known, anchors, rows_json) -> ProvenanceCheck`
  ——`validate_term_provenance_domain`（provenance.rs:400，`pub(crate)`）的
  公开薄封装，返回 `{ accepted: Vec<usize>, violations: Vec<String> }`。
  域/锚的装配与 `replay_concept_review`（`:2323`）同源：`known_names` 小
  写折叠 + `lexicon::grounded_words`。
- `pub fn fragments_check(naming_json, rows_json, batch_json) -> FragmentsCheck`
  ——`validate_fragments`（fragment_verdict.rs:351）同款薄封装，返回
  `{ accepted, unhandled }`。

三条都配「薄封装前后逐字段相等」测试（Scripted，零真模型；照 sf24 R-b
的「提取前后逐字节相等」做法）。

### R-b 探针子命令（`nomifun-app`）

`cli.rs` `LearningSmokeCommand::StagedReplay`：

```
staged-replay --replay-archive F --rows N[,N] --runs K
              [--db <快照>] [--provider <id> --model <名>]
              [--freeze on|off] [--table-blocks by_nomination|whole]
```

- `--freeze off` = 对照臂：同样分轮编排但**不冻结**（每轮重发全部块，等价
  于把单回合拆成多次调用）——用于把「分轮」和「冻结」两个变量分开量。
- `--table-blocks whole` = 挂号表整表一轮（不分提名）；`by_nomination` =
  每条提名一轮。用于量「块粒度」对守恒率与成本的影响。
- 配 clap 解析测试（仿 `cli.rs:853`）。

### R-c 编排（`commands/learning_smoke.rs::run_staged_replay`）

对每条档案行 × 每次采样：

```
wire(…, true) → SampleMarker（每轮独立标记，防缓存回放）
system0 = concept_review_system()（当前进程开关）
u0      = 档案 user 原文

轮 A（表）：system_A = staged_review_system(Table, 本轮索取块)
           user_A   = u0 + 【本轮只索取】块清单
           → parse → provenance_table_check
           若 violations 非空：冻结 accepted，重发**只带 violations 块**
           （恰一次，带死因，照生产 feedback 文本形态）
轮 B（碎片）：同形，fragments_check
轮 C（聚合）：system_C = staged_review_system(Verdict, [])
           user_C   = u0 + 【已核定挂号表】accepted rows（逐字）+
                      【已核定碎片裁决】accepted rows +
                      【未核定块】violations（如实，不洗）
           → parse → validate_review（growth_contract.rs:408）形状核
           → 读 verdict / problems / reuse / findings
```

每轮各一行读数（照 `prompt-replay` 的格式）：

```
[staged-replay] arm=freeze=<on|off>,blocks=<whole|by_nomination> archive_row=N run i/K
  stage=A calls=1 ok= elapsed_ms= in= out= reasoning= rows_in= rows_ok= rows_viol=
  stage=B calls=1 ok= ... rows_in= rows_ok= rows_viol=
  stage=C calls=1 ok= verdict=<pass|reject|NONJSON> problems= reuse= findings=
  TOTAL calls=<n> elapsed_ms=<Σ> reasoning=<Σ> cache_ratio=<in_cached/in>
```

首行回印 `NOMI_LEARNING_REVIEW_*` 全部开关取值 + 模型名（仿 sf24 R-d）。
原始回包照常落观测档案（ArchivingCompleter 已挂）。

### R-d 守恒率计算（探针内，离线）

- **单回合基线**：同一档案行用 `prompt-replay`（现行 system）跑 K 次 →
  K 个回包的表两两比对，四元组（concept|term|source|ref）一致率 = 单回合
  采样守恒率 `S`。
- **分块臂**：轮 A 首发被 `accepted` 的行集 `F`；轮 C 回包若带表（模型
  可能仍重输出）→ `F` 中被改写的比例 = `V_frozen`。轮 A 重试后 `F` 的改
  写比例 = `V_retry`。
- 读数行：`CONSERVATION single=S frozen=V_frozen retry=V_retry`。

### R-e 对照臂读数（泄漏率）

对 rs5 的 reject 夹具（三角形折叠）与 11-23 row 1 / 11-24 row 2、9 三条
reject 留档行：单回合臂 vs 分块臂各 K 跑，打回命中率 `hit=<打回次数>/K`
进读数行 `LEAK single= staged=`。

## 不变量

- **零生产路径改动**：`concept_review`、`concept_review_system`、9 份既有
  提示词常量、机械核三件、`ReviewOutcome`、唯一调用点 `:2910` 一字不动。
- R-a 两条薄封装与原函数逐字段相等（测试钉）。
- `prompt-replay` / `review-replay` 既有臂行为不变（sf24 的 14 条
  `prompt_replay` 单测保持绿）。
- 不碰任何生产开关缺省（本票**不加** `REVIEW_STAGED` 开关——那是 rs11）。

## Acceptance

- 单测（Scripted，零真模型）：clap 解析；三条薄封装逐字段相等；
  `staged-replay` 在 Scripted 下按档案行产出三轮读数行 + TOTAL 行；
  `--freeze off` / `--table-blocks whole` 各自改变发出的 system/user 文本
  （断言文本）；全灭才 EXIT 2 的语义。
- `cargo test -p nomifun-learning` 全量绿；`cargo test -p nomifun-app --lib`
  按 `cli` 与 `learning_smoke` 过滤的用例绿（**不编全目标**，sf24 票外发现
  的 +10G 磁盘坑）。
- 真模型探针（冻结二进制，凭据自检 `json --calls 1` 先过）：
  - 锚病历 12-01 row 1：K=5，三臂（单回合 / freeze=off / freeze=on）→
    `CONSERVATION` 与 `LEAK` 读数行齐全。
  - 三条 reject 留档行：K=5，`LEAK` 读数行齐全。
  - 每条读数带臂名与模型名；日志落 `sf-probe/logs/rs10-*.log`（仓外）。
- Resolution 写明三闸门读数（map §五.2）的实测值与开/不开 rs11 的判定。

## 回退条件

- 无（纯仪器 + 探针；不进生产路径，不加开关）。读数不达标 = rs11 不开，
  方向留档关闭，本票照常关票。

## Resolution

（待施工）
