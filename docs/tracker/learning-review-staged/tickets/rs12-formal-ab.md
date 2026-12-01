---
id: rs12
title: 正式 A/B 定缺省——冻结二进制 × 夹具批 × N 跑，决定 `REVIEW_STAGED` 翻不翻 on
type: task
status: closed
assignee: zhangyj
blocked_by: [rs11]
part_of: map.md
---

<!-- 2026-12-02：rs11 parked，本票随之 parked（无实现可 A/B）；终态 closed：数据闸未过，方向留档关闭。 -->

## Question

rs11 落地后开关缺省 off。是否翻 on 由正式 A/B 决定（u 波协议、
NO_REFERENCE_SWAP 翻缺省的同款流程，sf14 三段式的第三段）。

rs10 的探针读数是「探针侧编排」的读数；rs11 是「生产路径」的实现——两者
之间有实现落差（提示词定稿措辞、轮级降级语义、翻案锁注入位置），必须用
生产二进制复验，不能拿 rs10 读数直接翻缺省。

## R

### R-a 协议

- **冻结二进制**：rs11 合入后的 `nomicore.exe`，`CARGO_INCREMENTAL=0` 构建，
  sha256 前 16 位记入 Resolution（模型可用性波的「二进制劫持」教训）。
- **臂**：off（现行单回合）/ on（分块冻结），由
  `NOMI_LEARNING_REVIEW_STAGED` 进程环境变量判定。
- **样本**：
  - rs5 夹具：reject=三角形折叠 / pass=干净三节点。
  - 真批留档：11-23 row 1 / 11-24 row 2、9（reject 锚）、12-01 row 1
    （守恒锚）、11-24 row 7（pass 锚）。
  - `grow --rounds 1` 真机臂 × 每臂 N 跑（N 待定，u 波 NO_REFERENCE_SWAP
    用了 40 次达标；本波按 rs10 读数的效应量定 N，**先估效应量再定 N**）。
- **串行**：真机臂严格串行（quality-fixes 波教训），每跑记
  sha256 + 臂名 + 开关全量取值。

### R-b 读数（每跑）

| 读数 | 来源 | 判据 |
| --- | --- | --- |
| 守恒率 | 探针 R-d 同款离线计算（on 臂 `frozen_rows` 中被改写比例） | < 10% |
| 泄漏率 | rs5 reject 夹具打回命中率 + reject 留档行 `hit` | on ≥ off − 5pp |
| 成本 | archiving usage：总思考 token / 墙钟 / `staged_calls` / cache_ratio | on ≤ off × 1.5 |
| 返工率 | `grow` attempts 分布（调用数 > 2 的比例） | on ≤ off |
| 降级率 | `review_degraded=true` 比例 | on ≤ off |
| 通过率 | 首轮 pass 比例 | 记录，不设闸 |

### R-c 翻缺省判据

六读数**全部**达标 → `review_staged_enabled_value` 缺省改 on（独立提交，
照 `84d5e20a1` 的做法）+ `RawCallChannel` 清单同步。任一不达 → 缺省留
off，方向关闭留档，map §八记教训。

## 不变量

- 本票不动代码逻辑，只可能翻一个缺省值（独立提交）。
- 既有 5 个评审开关在两臂取值必须一致（`prompt-replay` 首行回印核）。

## Acceptance

- 每跑一行读数（臂名 / sha256 / 六读数）落 `sf-probe/logs/rs12-*.log`。
- Resolution 汇总两臂均值与方差，写明翻/不翻的决定与依据。

## 回退条件

- 翻 on 后 CI 或下一波任一 A/B 出现 reject 方向翻转 / 该打不打的放行 →
  缺省回 off（独立提交），方向关闭留档。

## Resolution

（待施工；blocked_by rs11）
