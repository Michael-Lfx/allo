---
id: rs11
title: 评审分块冻结实现——开关缺省 off，`concept_review` 分轮状态机
type: task
status: closed
assignee: zhangyj
blocked_by: [rs10]
part_of: map.md
---

<!-- 2026-12-02：rs10 三闸门 1 过 2 不过（守恒 ✅ / 泄漏 −46pp ❌ / 成本 ~2–4× ❌），
     本票按数据闸条件不开，置 parked 待用户裁决换法方向（map §八）；终态 closed：数据闸未过，方向留档关闭。 -->

## Question

rs10 探针若三闸门读数达标（map §五.2：守恒率 < 10% / 泄漏率不劣于单回合
−5pp / 成本 ≤ 1.5 倍），则把探针侧验证过的编排落进生产 `concept_review`
（`learning_graph/mod.rs:1697–2252`）：单循环 → 分轮状态机，开关缺省 off。

**本票是数据闸票**：开工前必须对照 rs10 Resolution 重审切面，以下是候选
切面与重审规则，不是预设计。

## R

### R-a 开关

`switches.rs` 新增 `REVIEW_STAGED_SWITCH_ENV = "NOMI_LEARNING_REVIEW_STAGED"`，
`review_staged_enabled_value(Option<&str>) -> bool` 缺省 **off**（未设 = off，
与其它评审开关「未设 = on」**相反**——新机制上线前不翻缺省）。纯函数面 +
env 面双测（写 env 的测试 `#[serial]`，prompt-context-fixes 波的测试卫生
实锤）。`RawCallChannel::Review::system_switch_envs`（`:2467`）同步加名。

### R-b `concept_review` 分轮臂

开关 off = 现行代码路径**逐字节不变**（`:1709–2251` 整段不动，早期
`if !review_staged_enabled()` 分叉）。开关 on = 走新函数
`concept_review_staged(...)`，同签名同返回类型：

```
轮 A（表）  → validate_term_provenance_domain → Ok: 冻结 rows；Err: 恰一次
              带死因只重裁被点名行（冻结行以逐字已核定形式回灌，不重发）
轮 B（碎片）→ validate_fragments → 同形
轮 C（聚合）→ user = render_for_review + 【已核定表】+ 【未核定块】
              → validate_review 形状核 → Verdict 解析
              → verdict_outcome(...)（复用现有闭包，ReviewOutcome 同形）
```

- rs2 归一 findings / sf13 行级作废 / sf16 缺失行留痕 / Stage 1 报告模式：
  随轮 A 的机械核同缝落账（薄封装内已有，零改动）。
- **轮级降级不连坐**：轮 A 降级（两连败）≠ 整体降级——轮 B/C 照跑，轮 A
  的行以「未核定」如实进轮 C；只有轮 C 失败才置 `degraded=true`。
  rs10 观测项「多轮间上下文丢失」若证明聚合轮需要未核定块的模型原判，
  则轮 A 降级时保留模型末次回包的行（标未核定）进轮 C。
- 翻案锁（u04 `prior_review`）只在轮 C 注入（聚合判断面）。

### R-c 提示词

rs10 已落地的 `STAGED_*` 四段常量按探针读数定稿（可能微调措辞），既有
`CONCEPT_REVIEW_*` 常量一字不动。差分钉测试：off 臂 system 逐字节等于
基线（照 `review_context_v2_switch_gates_candidates_block_and_clauses`
的做法）。

### R-d 读数

`GrowthRunStats` / `provenance_readout` 增 `staged_calls`（本次评审实际
调用数）与 `frozen_rows`（被冻结的行数）；smoke grow 读数行透出。WS 帧
零改动。

## 不变量

- 开关 off：评审行为、提示词、机械核、`ReviewOutcome` 逐字节不变。
- 机械核三件零改动（只加薄封装）。
- 唯一调用点 `service/learning_graph.rs:2910` 签名不变；外层六字段消费
  不变；账本 / attempt / WS 帧 / system_actions / findings 表零触碰。
- rs4 退避、u02 传输/契约分账、u02 降级保全（`last_parsed_problems`
  → findings）在每轮内各自保留。

## Acceptance

- 单测（Scripted）：off 臂逐字节差分钉；on 臂三轮各自「首发通过 / 死因
  重试恰一次 / 两连败降级」矩阵；轮 A 降级不连坐轮 B/C；冻结行不被重发
  （断言第 2 轮 user 不含已核定行）；`staged_calls` / `frozen_rows` 读数。
- `cargo test -p nomifun-learning` 全量绿。
- 真机 smoke：`grow --rounds 1` 双臂对照（off / on），archiving usage 读
  数可查；rs5 夹具双臂方向不翻转。

## 回退条件

- 开关缺省 off，合入即安全。正式 A/B（rs12）任一读数劣化 → 保持 off，
  方向关闭留档。

## Resolution

（待施工；blocked_by rs10）
