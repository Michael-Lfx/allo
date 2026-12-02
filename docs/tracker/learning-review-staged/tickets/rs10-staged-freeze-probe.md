---
id: rs10
title: 分块冻结探针——多轮编排落在探针侧，真模型量守恒率 / 泄漏率 / 成本
type: task
status: closed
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

**结论速览：三闸门 1 过 2 不过——rs11 不开，方向按票面回退条件留档关闭；
探针同时产出三个独立于分块方向的发现（§D）。**

- 真模型矩阵：2026-12-01 18:05 → 12-02 00:23，六批全绿（EXIT 0），
  ~6.3h 串行。冻结二进制
  `rs-probe-run/bin/nomicore-rs10.exe`（sha256 `218649cb7717ae95…b23752`），
  快照库 `rs-probe-run/db/flowy-backend-snapshot.db`（integrity ok，VACUUM
  INTO 制作），provider `0190f5fe-7c00-7a00-8000-000000000201` /
  `AIPC-deepseek-v4-flash`（与 13 条留档同源）。日志
  `rs-probe-run/logs/*.log`（仓外）。
- 单测：`cargo test -p nomifun-learning` **1251/0**（基线 1242 + 9）；
  `cargo test -p nomifun-app --lib -- cli:: learning_smoke::` **72/0**。
  生产路径零改动经 diff 验证（机械核三件零改动、`mod.rs` 687/0 纯加法）。
  实现提交 R-a `f20ab24d0` + R-b..R-e `67e0506fb`（评审修复批线性化历史后无合并提交）。

### A. 三闸门实测（map §五.2）

| 闸门 | 判据 | 实测 | 判定 |
| --- | --- | --- | --- |
| 守恒率 | <10% | single 臂两两一致率 **0.142–0.453**（四行），frozen **0.000**（聚合轮被禁止重输出表——改写在机制上不可能发生） | ✅ 过 |
| 泄漏率 | staged ≥ single −5pp | reject 锚三行打回命中率：single **5/5, 3/5, 3/5**（均值 73%）vs staged **2/5, 1/5, 1/5**（均值 27%）——**差 −46pp** | ❌ 不过 |
| 成本 | ≤1.5× | 分块臂净成本（扣掉 SINGLE 行后）：每样本 **2–7 次调用 / 122–1032s / 9–110k 思考**，对配对单回合基线 **~2–4×（中位 ~2.5×）**——成本闸门仍不过（1.5× 线） | ❌ 不过 |

**判定：rs11 不开。** 本票照回退条件关票；rs11/rs12 置 `closed`（方向留档
关闭，待用户裁决换法方向，见 map §八）。

### B. 泄漏劣化的机制解释（探针取证，非推测）

1. **reject 方向在翻译中丢失**：锚病历的打回理由（出处造假/在册未教）在
   分块形态下被 stage A **诚实转写为「缺失」行**（缺失是合法 source 值，
   行行机械核通过）。聚合轮 system 明令「不得改写已核定行、禁止输出
   `term_provenance`」，却没有携带单回合契约的「标缺失必须 pass=false 并
   指名」条款——聚合轮对 4+ 缺失行回了 `pass/problems=0`（冒烟 + 锚批多
   样本实测）。打回的理由从「表里的行」变成了「表的缺席结论」，聚合轮无权
   也无据执行。
2. **freeze 路径触发率低**：全矩阵 stage A 机械违规仅 4 轮
   （11-23r1×1、11-24r2×2、11-24r9×1）——锚病历「机械违规→整份重发」的
   病灶在分块形态下被缺失诚实化绕开了，冻结重裁只修到 4 次形态。
3. **单回合臂自身就不稳**：同一档案输入 5 采样，表两两一致率仅
   14–45%；原档 reject 方向复现率仅 3/5–5/5；freeze-off 臂 SINGLE 基线
   撞 600s 超时 NONJSON 一次。下游机械门是真正的安全网——本波之前的
   结论（机械门兜底）再次成立。

### C. 成本解剖（哪里烧的）

- **分块臂净成本（扣掉 SINGLE 行后）**：每样本 **2–7 次调用 / 122–1032s /
  9–110k 思考**，对配对单回合基线 **~2–4×（中位 ~2.5×）**——仍远超 1.5×
  成本闸门，判定不变（初版 ≥10× 系 TOTAL 读数含基线的实现缺陷，评审发现后
  修正）。
- **碎片轮是成本怪兽**：单次调用 300–430s、输出 36–43k（97 行裁决 ×
  一句 note）、思考 30–39k——接近原单回合评审全量的思考预算。
- by-nomination 挂号表轮每样本 1–3 轮、每轮 30–250s；聚合轮 60–380s。
- `cache_ratio=absent`（o2 档案行无 cached 字段——既有遗留，非本票缺陷）；
  共享前缀缓存红利未能量化，但即便打对折也远够不到 1.5× 线。

### D. 探针外发现（独立于分块方向，各值一张小票候选）

- **D1（2026-12-02 关票后对码勘误：候选撤销）**：初判「机械核未见『缺失行
  + 放行』检查」有误——provenance.rs:789 已有该机械强制（缺失行 + pass =
  Err「缺口未打回」）。泄漏闸失败的精确机理由此改写：该不变量是整份结论
  级的，分块后 stage A 无 verdict、stage C 不重输出表，**分块形态在结构
  上挂不上这个检查点**。若未来分块形态复活：缺失↔pass 交叉检查须以机械
  后检形式挂在聚合边界（stage C 回包后核冻结表含缺失行而 pass → 判无
  效）。
- **D2（rs 波演进线「重试 surgery」的量化前提）**：单回合契约违约重试
  = 整份重发 ≈ +300s/次（p01 留痕 + 本波冻结二进制复测同量级）；
  archive 13 行中 3 行（23%）走过该路径。surgery 的触发面存在且可量化。
- **D3（碎片清单瘦身的成本论据）**：碎片轮 300–430s 的 97 行清单里大量
  切词噪声——v3c 清单瘦身演进线（rs 波已定稿的开闸条件）现在有了直接
  成本读数支撑。

### E. 与票面的偏离

- `--table-blocks` 取值命令行拼 kebab（`by-nomination`），票面写的是
  snake（`by_nomination`）——clap ValueEnum 惯例，读数行沿用票面拼写。
- 矩阵实际 6 批（票面矩阵 4 行 ×1 + freeze-off 分离臂 1 + 冒烟 1）；
  freeze-off 分离臂只跑了锚行（票面 R-b 未规定其 reject 行覆盖）。
- freeze-off 臂 SINGLE 基线 1 样本 600s 超时 NONJSON（ok=0/1）——照实
  计入 ok 分母，未重跑。
- CONSERVATION 的 `single=` 口径为**两两集合一致率**（Jaccard 型，全对
  组合均值）；票面 R-d 未写死公式，实现取保守口径。
- （实现者报告另有 7 项实现级偏离，见其工单回报；本 Resolution 覆盖的
  读数与判定不受其影响。）
- 票面 R-e 的 rs5 三角形折叠夹具未接入（`staged-replay` 仅支持
  `--replay-archive`）——三 reject 留档行已覆盖泄漏判定，夹具方向翻转断言
  未跑，票已关不再补跑。
- `freeze=off` 聚合轮仍携带【未核定块】（行为保留、代码注释已修为实情：
  未核定块两臂都带，两臂差异仅在已核定回灌）。
- `SINGLE` verdict 口径缺陷（修复前合法 JSON 缺表或传输失败 `ok=0/1` 均误报
  `NONJSON`——锚批 `freeze=off` run1 的 `ok=0/1` 样本受此影响，评审修复批已
  修正为按回包 `verdict` 字段分类，`NONJSON` 仅限解析失败）。

### F. 遗留

- `unparseable_advice_stays_a_rejection` 既有 sleep 时序 flaky（实现者
  确认与本票无关）。
- 观测档案 `cached` 字段缺失 → cache_ratio 读数 absent（o2 范畴）。
- 原始回包与逐轮传输文本：`rs-probe-run/data/observation/learning-smoke/
  run-*/calls.jsonl`（冻结语义 wire 审计已做，聚合轮输入含逐字冻结回灌）。
