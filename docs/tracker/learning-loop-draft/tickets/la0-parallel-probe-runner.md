---
id: la0
title: 探针并发跑数器——N 路并发、每路独立 data-dir + 独立快照、df 护栏、读数汇总
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

「真机臂必须严格串行」的老纪律根源是数据目录竞争与观测互相覆盖（quality-
fixes 波立案）。rs10 实测隔离零件已齐：每调用独立 `--data-dir`、独立快照
库、per-run observation 目录、采样标记带运行前缀（防服务端缓存回放）。缺
的只是并发编排器。本票补一个仓外跑数脚本，把探针矩阵墙钟压到 LLM 延迟的
理论下限（并发 2–3 路 ≈ 2–4× 提速），并永久消灭串行约束类。用户裁决
（2026-12-02）：可以现在做，服务 la1/la2 探针。

**诚实边界**：并发放大云端方差（同形同模型 20s→215s 案底）且可能触发
provider 限流——所以纪律定为「探索性读数并发、定闸门读数并发后串行复验
关键臂」；本票交付能力，是否并发由每张探针票自己声明。

## R（仓外脚本，零仓库代码改动）

`C:/Users/test/Desktop/work/rs-probe-run/run-parallel.sh`：

- **输入**：jobs 清单文件（每行一段完整 smoke 参数 + 作业名），`--concurrency N`（缺省 2，硬上限 3）。
- **每路隔离**：作业启动时从母快照 `VACUUM INTO` 出独立快照副本
  `db/snapshot-<job>.db`（3MB 级，秒出）；`--data-dir` 指向
  `data-<job>/`；observation 天然 per-run 不冲突；采样标记由 smoke 臂自带
  run 前缀。
- **护栏**：每作业启动前 `df -h /c` 核查，可用 < 8G 则暂停等位（轮询），
  恢复后继续；单作业 EXIT 照 smoke 语义落 `logs/<job>.EXIT`。
- **汇总**：全部作业结束后合并各路读数行（CONSERVATION/LEAK/TOTAL/stage）
  输出总表 + 每路 EXIT 摘要；任一路全灭不影响他路（rs10 EXIT 语义逐路独立）。
- **复验模式**：`--rerun-serial job1,job2` 把指定作业串行重跑一遍（定闸门
  复验用），结果标 `serial-verify` 写独立日志。

## 不变量

- 仓外脚本，不进仓库、不碰 crates/、不碰主树；母快照只读（VACUUM INTO
  是 readonly 连接）；不删任何既有证据（rs10 logs/archives 原样）。

## Acceptance

- Scripted 级自测：用 `--runs 0` 形态或假二进制路径干跑编排逻辑（并发度、
  快照副本生成、护栏暂停、汇总合并），不调真模型。
- 真模型首用：la1 矩阵（主会话执行）以并发模式跑通，墙钟对比 rs10 同规模
  串行矩阵（6.3h）记录实际提速比进 Resolution。

## 回退条件

- 无（纯仓外仪器）。并发读数与串行复验出现方向矛盾时，以串行为准（纪律
  已定），脚本不用改。

## Resolution

（待施工）

## Resolution

（la0）**首用达成（2026-12-02）**：la1 矩阵 4 批并发 3，墙钟 2h56m vs
rs10 同规模串行 ~5.5h ≈ **1.9×**；每路独立快照（integrity ok）+ 独立
data-dir + EXIT 逐路留痕全部按设计工作。两处修缮入册：①并发 VACUUM INTO
同母快照锁竞争 → cp 兜底有效（后续应串行化/加退避）；②收尾 `QF` 残留
变量报错（已修）。**纪律首次实战**：探索读数并发、定闸门读数免复验（本
轮 −60pp 差距不在方差范围）——速度与读数质量各拿各的成立。
