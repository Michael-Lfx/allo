---
id: sf17
title: 评审终局节点级部分落位——先修孤儿铸名与读数，拆分后置待数据
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

（R-1 / R-2 / R-3 无阻塞可先做；仅 R-4 拆分依赖 sf16 的缺口落账接口。）

## Question

预算耗尽终局一律整批作废（报告 G15）：`service/learning_graph.rs:3122-3139`。
上游 #305 把它改成「被退节点退回、合格节点先落库」。

**影响面复核把这张票从「做，开关兜底」降为「读数先行，拆分后置」**，四条
理由（均读码确证）：

1. **票面的拆分条件与评审契约结构性互斥**。R-a 要求「末轮 problems 全部
   精确命中节点标题才拆」，但 `ADVICE_SCOPE_CLAUSE`（`mod.rs:1071-1076`）
   规定只动 mints / new_aliases 的批级意见填空串 node——批级意见是合法
   常态。凡评审对提名定义本身有意见的终局都拆不了。可拆面有多窄没有数据。
2. **终局时 problems 拿不到**。`review`、`rulings`、`outcome` 都是
   `growth_body` 循环体局部变量；`stop_reason` 分不清「门错耗尽」与「评审
   打回耗尽」。拆分要先加循环外变量和终局种类判别位。
3. **级联判据没有机械依据**。上游靠 `debts.downstream` 门，allo 没有；
   assumes 层已由结构门保证任意子集就绪（`mod.rs:433-447`），剩下的定义
   文本层依赖判不了。
4. **返工成本量级未测**。本仓没有「终局时未点名节点数」读数；上游 #305
   也没有真机读数入档，只有单测矩阵。

**但复核顺带确证了一个可独立先修的真缺陷**：三条既有节点级部分落位都
不过滤铸名——t9「移出本批」（`:2885-2923`）、门级兄弟剪枝
（`:3862-3911`）、标题重复摘除（`mod.rs:320-345`）——只动 nodes。被摘
节点独有的 mints 与 new_aliases 仍全量入册（`apply_batch` `:4113-4188`）。
实证：`tests.rs:10479` 里被摘节点独有的铸名「展开对照」仍入册，测试没
断言登记表。pg0 读数「纸面提名 0/64 次评审」说明正常路径几乎无行为变化。

## 上游参考（先读实码再动）

- #305 `ecb4e6a`，ADR-0044（`LH/docs/adr/0044-batch-proposes-node-commits.md`）；
  实码 `LH/src-tauri/src/engine/node_growth/partial.rs`（`:105` 归属、
  `:151/:185` 共享概念闸与欠账级联、`:333` 只铸落位子集、`:354` 被退节点
  写 gap）。上游对批级意见从严整批。

## R（按落地顺序；前三步零行为变化）

- **R-1 孤儿铸名过滤（独立小修，先做）**：`apply_batch` 只铸存活节点引用
  的 mints / new_aliases；三条摘节点路径同时受益。单测钉 t9 例的登记表。
- **R-2 终局留痕**：循环外保留末轮 problems 与 rulings；加终局种类判别位。
- **R-3 读数**：`GrowthRunStats` 增「终局时未点名节点数」「批级 problems
  占比」；smoke 行跟进。攒 ≥3 轮真机读数。
- **R-4 拆分（后置，数据闸）**：仅当 R-3 显示「评审打回耗尽」终局里可拆
  占比显著才做。约束：末轮 problems **全部**精确命中节点标题才拆；含空
  node 或对不上即整批；落位集与被退集共享 teaches → 整批；只拆评审打回
  的终局（门错 / 预算到点 / 早停不拆）；开关 `NOMI_LEARNING_PARTIAL_COMMIT`
  缺省 off；被退节点所教概念落缺口 findings（接 sf16，三条既有摘节点路径
  同制）。
- 级联核对先降为「assumes ∩ 被退 teaches = ∅」（机械可判）。

## 默认裁决（2026-11-29 问询未获回答；可复议）

原推荐「做，开关兜底」→ **改为读数先行**。若用户仍要直接做拆分，按 R-4
的约束执行，并先补 R-2。

## Acceptance

- R-1：三条摘节点路径的单测断言登记表只多出被引用铸名；
  `cargo test -p nomifun-learning` 全量绿。
- R-2 / R-3：smoke grow 臂读数行可见两个新字段；零行为变化（stop_reason、
  Err 文案、零写逐字节同基线）。
- R-4（若做）：单测矩阵照上游 `partial.rs`；严格加法断言——拆分后落位
  节点与评审稿逐字节相同、teaches / assumes 全可解析、被退节点零落库；
  回放臂方向锚不翻转。

## 回退条件

- R-1 无回退面（只过滤本不该入册的铸名）。
- R-4 隐式放行致质量回归 → 关开关。

## Resolution（R-1，2026-11-30；R-2 / R-3 / R-4 后置，票保持 open）

**结论速览（R-1）**：孤儿铸名过滤已落（票分支 `468869526`，合并 `70e06e52f`）。
`apply_batch` 在事务开始之前按「存活节点引用集」过滤 mints / new_aliases，
三条摘节点路径（t9 / 门级兄弟剪枝 / 标题重复摘除）同时受益；孤儿跳过并
`tracing::warn` 留痕（无现成计数位，未加读数）；零迁移。红→绿 7 例，全量
`cargo test -p nomifun-learning` **1157 / 0**（基线 1151 + 6 新例），合并后
主仓三次连跑 22–26s 全绿。

- **引用键**：存活节点 teaches **∪ assumes** 名（trim + 小写），命中 mint 的
  canonical ∪ 别名、或 new_aliases 的提名名才算被引用。
- **偏离 ①（已裁决接受）——并入 assumes**：只认 teaches 会把「存活节点只
  假定、没人教」的铸名当孤儿跳过 → assumes 落库解析失败、本可落位的批整批
  失败，违反 map §七。第 7 例
  `mint_referenced_only_by_a_surviving_nodes_assumes_still_lands` 钉住。
- **偏离 ②（已裁决接受）——口径是「存活节点引用」而非「被摘节点独有」**：
  这正是票面 R-1 的字面写法；没有任何节点引用的纸面提名同样跳过，即使本批
  没有摘节点——所以「无摘节点的批逐字节不变」在这一角不成立（pg0 读数
  0/64 次评审，正常批无可见变化）。严格版要把被摘节点的引用经三条摘除路径
  带到落位点（含改 `validate_batch` 签名），超出单点纯计算的设计，未做。
  第 6 例 `mint_no_node_references_is_not_registered_even_without_removal`
  显式钉住，可按裁决翻转。
- **索引核实**：`rulings`（评审复用裁决）按提名名键控、不过滤——存活铸名的
  复用裁决照常生效（第 5 例）；`nominations` 按位置对齐 mints，只经评审消费、
  先于本步结束，故不改写 `batch.mints` / `batch.new_aliases`。
- **红→绿 7 例**（对未修实现 6 红；第 7 例在只按 teaches 过滤时红）：
  `review_removal_advice_drops_the_node_instead_of_redrafting`（t9 例加登记表
  断言）、`sibling_pruned_node_leaves_no_orphan_mint_in_the_registry`、
  `title_pruned_node_leaves_no_orphan_mint_in_the_registry`、
  `review_removal_leaves_no_orphan_new_alias_in_the_registry`、
  `review_removal_keeps_the_reuse_ruling_on_the_surviving_mint`、
  `mint_no_node_references_is_not_registered_even_without_removal`、
  `mint_referenced_only_by_a_surviving_nodes_assumes_still_lands`。

**随行测试基建小修**（票分支 `f94c6ffd4`）：`service/mod.rs` 的
`wait_for_growth_batch` 上限 2.5s → 10s（500 → 2000 次 × 5ms），零生产代码。
起因 = sf7 合并后首跑的一次间歇失败（见 sf7 Resolution）。落地后票分支 3 跑
+ 合并后主仓 3 跑共 6 次全绿，未复现——**未复现不等于已消除**（这 6 次都
不在合并后首次冷启动的条件下）。

> **2026-11-30 勘误**：该小修所依据的归因（并行冷启动下 2.5s 偏紧）**不
> 成立**——根因是进程级 env `NOMI_LEARNING_READY_TARGET` 竞争，与等待时长
> 无关（见 sf7 Resolution 的勘误；放宽后仍出现 5 跑 2 红、5 跑 1 红）。10s
> 上限保留作鲁棒性（无害），函数注释里的归因随 sf5 更正。

**票外发现（未动）**：
- `wait_for_batch_status` 与 `growth_idle_batch_leaves_no_batch_row` 的内联
  轮询同为 2.5s 上限——同类隐患。
- 门级兄弟剪枝此前没有任何服务级用例，第 2 例是它第一条端到端覆盖。
- `validate_batch` 的批内重名分支经服务路径不可达——形状契约
  `ng.title.batch_unique` 先拒。
- 教练提示词仍写「铸名≠教」，与偏离 ② 有措辞张力（模型可见改动，归 sf14
  的开关实验，不在本票动）。

**后置**：R-2（终局留痕）/ R-3（读数）排在后端链 sf18 之后；R-4（拆分）
数据闸，默认不做。

## Resolution（R-2 / R-3，2026-12-01；R-4 拆分为数据闸候选留 map 演进线）

**结论速览**：终局留痕与读数落地（集成分支合并提交 `4544b1a77`；票提交
`4f1b053ba`，4 文件 +407/−1）。红→绿 3 例；合并后主仓 learning 三跑
**1233 / 0**（基线 1230 + 3）、app `--lib learning_smoke::` **38 / 0**。
纯留痕零行为变化：`stop_reason` 字符串、Err 文案、零写、重试次数逐字节
同基线。

- **R-2 终局留痕**：循环外 `TerminalTrace` 每轮覆盖只留末轮（problems 原文
  + rulings 索引 = R-4 拆分的输入面，届时直接可用）；终局种类判别位按
  **既有分支逐一对号**扩到 11 值（票面 7 + `draft_*`×2 + `alias_early_stop`
  + `success`）。
- **R-3 读数**：`GrowthRunStats` 增 `terminal_kind`、
  `terminal_named_problem_count`（末轮 problems node 精确命中候选稿标题，
  同 t9 口径）、`terminal_unnamed_problem_count`（批级 / 对不上）；smoke
  grow 行扩列。计数在 early_stop 终局也填（末轮 problems 在场）。这三个
  读数就是 rs9 数据闸与 R-4 拆分决策的判据——注释写明用途。
- **诚实发现**：旧「烧满预算」夹具（`growth_burns_the_full_budget_when_
  violations_differ`）实为**起草契约**耗尽——门错耗尽此前无服务级覆盖；
  实现者用 `ng.assumes.uncovered` 三轮互异重建夹具（旧测试未动，如实注）。
- **未做**：learning-tasks finish 行无 growth stats 通道（按票面「若已有
  则跟随」→ 不动）；门后取消与传输失败两路本就不记 stats（既有缺口保持）；
  「被退节点转欠账 findings」属 R-4 拆分接口，不做。
- **判读指引**：攒 ≥3 轮真机读数后——若「评审打回耗尽」终局里可拆占比
  显著，按票面 R-4 约束开工（开关缺省 off）；否则数据闸关闭，票面归档。
