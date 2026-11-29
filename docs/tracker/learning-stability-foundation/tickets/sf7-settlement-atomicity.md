---
id: sf7
title: 结算链事务化——课时完成 / quiz 落账 / 复习推进不再留半态
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

三条结算链都跨语句，中途失败（DB 错或请求被弃）会留半态（报告 G8）：

- **课时完成三段分立**：进度行 upsert 独立执行（`service/progress.rs:138-154`）
  → 种卡独立 `begin/commit`（`:160-170`）→ `settle_node_completed` 第三段
  （`:173`）。中途失败留「已完成但无卡无 XP」。
- quiz 逐节点落账后才改回合行（`service/quiz.rs:623-693`）：半卷落账后
  触发计数按最后一次检测事件清零，未覆盖节点不再进候选。
- 复习 FSRS 提交后才落 XP（`service/review.rs:1452-1466, 1688-1703`）。

重试幂等成立（`service/xp.rs:174-198` anchor + `INSERT OR IGNORE`），所以
问题只在半态窗口。上游 #246 B2 同病，上游自己也没修——无参考实码，本票
自定规格。

## R

- **R-a 课时完成**：进度行 + 种卡并入同一事务；`settle_node_completed`
  的账本写入接受执行器，同事务提交。
- **R-b quiz**：逐节点落账与回合行 `UPDATE WHERE status='active'` 同事务。
- **R-c 复习**：FSRS 提交与 XP 落账同事务。
- **不变量**：companion 桥留事务外——「桥失败不回滚学习账」是现行语义；
  账本不删（ADR-0017）。

## Acceptance

- 「中途失败零半态」测试：在三段之间逐处注入失败，断言三段皆未写。
- 既有重试幂等测试不动仍绿；`cargo test -p nomifun-learning` 全量绿。

## 回退条件

- 事务化引入锁竞争或超时（smoke xp/review 臂耗时显著上升）→ 分段回退，
  保留注入测试作已知缺口。

## 影响面复核订正（2026-11-29）

- **桥写的是另一个库**（companion `memory.db`，非学习库）——事务内过桥不会
  锁冲突，但事务回滚后 companion 已入账、重试用新 `generate_id()` 会双记。
  「过桥必在 commit 后」与是否同库无关。
- **R 必须拆成「写账进事务、过桥在提交后」**：`record_settlement` 改为接受
  执行器并返回 `Option<PendingGrant>`（新入账且非零才返回；锚吸收返回
  None、不过桥）；两个 `settle_*` 增参 `tx`。先例 `record_review_log`
  （`review.rs:1798`）与 `abandon_active_rounds`（`quiz.rs:129`）。
- **五处调用方**：`progress.rs:160-173` 并为一个事务；`review.rs` 三处
  （`:1292/:1455/:1692`）结算移到 commit 前、commit 后过桥；`quiz.rs:639`
  一个事务、逐节点以 `rows_affected()` 代替 pool 预检、回合行 UPDATE 后
  commit 再逐笔过桥。
- **既有的坑**：`progress.rs:160-161` 先 `begin()` 再调 `tz_offset_minutes()`
  （`checkin.rs:58-66`，经 `&self.pool`、无缓存）——事务内 pool 读。生产
  5 连接读旧快照无害；测试池全是 `max_connections(1)`（`database.rs:112/136/…`），
  推测每次课时完成空等 `acquire_timeout`（默认 30s）后回默认值【待核：单独
  计时 `xp_node_settlement_is_priced_by_est_and_idempotent` 是否 ≥60s】。
  本票把这行提到 begin 之前。
- **事务内经 `&self.pool` 的实际后果**（sqlx 0.8.6 `pool.begin()` 发裸
  `BEGIN`，占住一条连接）：不是嵌套失败也不是死锁——生产读到旧快照、写等
  写锁 5s 后 `database is locked`；单连接测试池等到 `PoolTimedOut`。
- **deferred 事务并发面【推测】**：quiz 链首句必是读，先读后写遇并发提交
  可能得 `SQLITE_BUSY_SNAPSHOT`（即时 500）。课时完成与复习链可靠「首句即
  写」规避；quiz 可选 `BEGIN IMMEDIATE`（全仓零使用，新模式）或把该错误
  映射成可重试 409——需裁决。
- **验收订正**：回退条件「smoke xp/review 臂耗时上升」不可测（`run_xp`
  无计时读数）→ 改为全量绿 + 上述失败注入测试。不变量里「桥失败由下次
  结算自然补偿」不成立（全仓无补发通道，失败那笔在 companion 永久缺失；
  本票不恶化它）→ 删去。
- **测试缺口**：全仓零处 `set_companion_xp_sink`——「桥失败不回滚学习账」
  与「先落账后桥」目前没有任何测试；本票补。
- 须保持绿的既有用例：`tests.rs:10765/10820/10905/11054/11108/2035/2181/
  5086/5244/12204/11883/12019`；d1 账本保留 `:4172/:4307` 等。

## 施工前探针与环境订正（2026-11-30）

- **「待核」已确证——会等**：sqlx 在单连接测试池里，事务持有的连接不放回，
  事务内 `fetch_optional(&self.pool)` 再 acquire 会等满默认 `acquire_timeout`
  30s 后 `PoolTimedOut`；全仓零处覆盖 `acquire_timeout`、`nomifun-learning`
  零处 `start_paused`。该错误被 `checkin.rs:59-66` 的 `let Ok(row) = … else`
  吞掉、回默认时区——所以测试仍是绿的，只是慢。
- **同类第二处（票面原未列）**：`service/lesson.rs:2418`——同一形态，本票
  一并修。
- **本票的探针 = 计时**（先红后绿，不是新单测）：
  `cargo test -p nomifun-learning xp_node_settlement_is_priced_by_est_and_idempotent -- --nocapture`
  两次完成课时，**修前应 `finished in ≈60s`**，修后应 <1s。把两个读数记进
  Resolution。这是本票被提到后端链首位的原因：修掉后每个「完成课时」的
  测试用例少等 30s，对后续所有后端票的验证有乘数效应。
- **worktree 构建纪律**（见 `allo-sf-notes/build-environment.md`）：每条
  cargo 命令内联 `CARGO_BUILD_BUILD_DIR='C:/Users/test/Desktop/work/allo/build.noindex'`
  （`CARGO_BUILD_DIR` 无效；`config.local.toml` 覆写 `build-dir` 也无效）。

## Resolution

**结论速览**：三条结算链事务化落地（集成分支合并提交 `4587ae577`；票分支
`149cefd9b` 单提交，7 文件全在 `nomifun-learning`，零前端、零迁移）。探针达标：
指定用例 **60.14s → 0.07s**；第二处（`lesson.rs:2418`）**60.18s → <0.3s**。
全量 `cargo test -p nomifun-learning` **1151 passed / 0 failed**（含新增 13 例）。

- **形态**：`record_settlement` 接受执行器、不过桥，返回 `SettlementOutcome`
  （枚举而非票面的 `Option<PendingGrant>`——quiz 报告须区分「锚吸收」与「新
  入账 0 值」）；两个 `settle_*` 增参事务、返回 `Option<PendingGrant>`；五处
  调用方按订正节改造，桥一律在 commit 之后；`lesson.rs:2418` 同修。全 crate
  事务内零 pool 读（扫描器以修前两处病灶验证过）。
- **R4**：扩展码 517（`SQLITE_BUSY_SNAPSHOT`）→ `Conflict`（409），挂在账本
  INSERT 与回合行 UPDATE；未引入 `BEGIN IMMEDIATE`。三链首句皆写，映射只是
  安全网。
- **测试**：失败注入零半态 ×6（课时 3、复习 3）、quiz ×3（半卷、落败方零
  过桥、过桥时回合已提交）、桥契约 ×3（修前即正确，属特征测试；变异核验
  「桥提前 / 桥错误上抛 / 锚吸收过桥」均变红）、R4 ×1。课时注入第 1 臂（进度
  行自身写失败）修前修后皆绿。票面既有 13 个用例与 d1 账本保留用例全绿。
- **套件耗时**：修后并行 22–42s、单线程 38.75s。修前全量未测（每个完成课时
  的用例多等 30–60s，不可比）。

**间歇失败（如实记录）**：合并后首跑全量 1150 / 1——
`service::tests::growth_auto_triggers_on_lesson_completion` panic
「growth batch did not land in time」（`service/mod.rs` 的
`wait_for_growth_batch`，固定 500×5ms = 2.5s 轮询等后台生长批次落库）。
读数：并行全量 **11 跑 1 红**（唯一一次红是合并后首次冷启动）；单线程全量
1151 / 0（38.75s）；该测试单跑 15 / 15。归因 = 并行冷启动下的时序 flake：
sf7 未改该测试与等待函数，但把套件从「长而稀疏」压成「短而密集」——该测试
的钩子从「套件开始约 30s 后触发」变成「开头约 0.1s 触发」，撞上冷启动高
负载。**sf7 之前是否也偶发未判定**（未在基线跑全量对比）。处置：
`wait_for_growth_batch` 上限放宽（2.5s → 10s），零生产代码，随 sf17-R1 以
测试基建小修落地。

**票外发现（未修，另立票候选）**：`record_settlement` 的 `INSERT OR IGNORE`
会把账本表的 CHECK 违约也吞成「锚吸收」——静默丢账。建议改
`ON CONFLICT(user_id, anchor) DO NOTHING`。

**环境实测回填**：worktree 首编 3m07s、增量 22–42s/次、磁盘 53G → 50.1G；
cargo 按工作区 crate 的相对路径取哈希，worktree 与主仓共用产物槽（互相顶
产物，不逐路径堆孤儿）。

**2026-11-30 勘误（间歇失败的归因）**：上面「归因 = 并行冷启动下的时序
flake」**不成立**。根因已确证——进程级 env `NOMI_LEARNING_READY_TARGET` 竞争：
`service::tests::ready_target_switch_flows_through_verdict_view_and_auto_arm`
等**串行**测试把它设成 3（触发线降到 1）时，**未串行**的
`growth_auto_triggers_on_lesson_completion` 若恰在窗口内触发钩子，判定为
「就绪 1 ≥ 触发线 1」不生长，等多久都超时。`serial_test` 只保证串行测试
彼此互斥，普通测试与它们并发。现场证据（sf24 合并验证第 3 跑，5 跑 1 红）：
按完成顺序紧邻该失败测试之前完成的正是那条串行测试，失败测试成为全场最后
完成者（等满上限）。与等待时长无关；sf7 只是让该测试的钩子从「套件开始约
30s 后」提前到「开头」，撞上了开头集中运行的串行测试。处置改为：给受影响
的测试加串行标注（并入 sf5）。原文保留作历史记录。
