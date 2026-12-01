# Map: 评审分块冻结波（rs10–rs12）

<!-- wayfinder:map -->
<!-- 状态：开图（2026-12-01）。触发=用户「多回合可以解决模型的注意力问题，
      知识没有想好多回合怎么适配现在的模式」→ 对码 + 13 条评审留档取证 →
      锚病历（2026-12-01 row 1→2）同时证实注意力假说与否定「按判据横切」
      的天真解法 → 用户裁决探针起点 = 分块冻结探针。
      施工纪律 = 探针先行（feedback-probe-before-build）：rs10 零生产路径改动，
      真模型读数达标才开 rs11；rs11 开工前按 rs10 读数重审切面。
      车道：worktree allo-review-probe / feat/learning-review-multiturn-probe，
      基点 47b138f9a（feat/learn1116 快照）。与 rs1–rs9 票号同域不重叠——
      本波是 rs 波地图「演进线 · 重试 surgery」留案项的正式开票，其触发条件
      「死因重试再现 ≥2 次且有留存回包样本」已由本波取证满足。 -->

## 一、问题（取证，全部有留档）

### 锚病历：2026-12-01 calls.jsonl row 1 → row 2

同一批、同一评审输入、死因只点名挂号表 **1 行**，整份评审被重做两遍：

| | 首轮 row 1 | 死因重试 row 2 |
| --- | --- | --- |
| 思考 token | 3,550 | **58** |
| 输出 token | 7,907 | 2,957 |
| 墙钟 | 65s | 23s |
| verdict | pass | pass |
| 死因 | — | 「已教行『调用』的 ref『函数调用』在登记表在册但不在已教账/已会声明」 |

重试纪律原文：「逐条修正被点名的挂号表行；problems/reuse/findings 等其余
裁决**保持稳定**」。实测**不守恒**（9 行表，按 concept|term|source|ref 四元
组比对）：

- **稳定 3 行，被改写 6 行**：首轮的 5 条「已教」+ 1 条「自教」出处，重试
  后全部改成「常识」（`容器|编号: 自教→常识`、`返回类型|函数声明: 已教→常识`
  …），另新增 1 行「容器|整体|常识」。
- `reuse` 从空变成 1 条裁决；`note` 字段从 9/9 掉到 0/10；`fragments` 75 行
  两侧都在。
- 思考 token 3,550 → 58 即原因：第二轮几乎没想，把有争议的行**洗成常识**
  绕过机械核——正是 `TABLE_OUTPUT_CONTRACT` 自己警告的「绝不要把查无出处
  的缺口洗成常识」。机械核只核形状（ref 在册/已教/逐字），核不了「出处
  判定的实质是否被改写」。

### 13 条评审留档的读数面（learning-live 2026-11-23 → 12-01）

- 思考占输出 **91–97%**；4 条 reject 平均 ≈33k 思考、82–393s。
- 3 条 RETRY 行（整份重发税的实例；本波对照基线）。
- 评审单次调用同时承担的职责（`concept_review_system` 一份 system）：判据
  ① 挂号充分 → `term_provenance` 表；判据② 前提足够；判据③ 命名一致 +
  复用裁决 → `reuse`；判据④ 难度诚实；机械点名清单逐条裁决 → `fragments`
  （单批 75 行）；数据缺陷 → `findings`；最终 `verdict` + `problems`。六个
  输出键彼此交叉约束（判名词必配 problems 指名、标缺失必 pass=false、reuse
  优先于打回）。

### 与前波结论的关系

- rs 波地图 §演进线「重试 surgery：死因重试时机器已核行照抄、只重裁被点名
  行」当时留案，触发条件 = 死因重试再现 ≥2 次 + 有留存回包样本 → **已满足**
  （11-23 row 2 / 11-24 row 10、13 / 12-01 row 2 共 4 条，回包原文全在）。
- rs 波 §两条梯度：法官/书记员**分离**机制被「聚合即判断成本」否决——本波
  不重提分离；分块冻结保留同一评审员身份，改的是**产出的时序与冻结**，
  不是拆角色。
- T1（表义务卸载）：正交。本波不碰表义务在不在，只改表产出后怎么被保护。

## 二、意图（一句话）

> 把评审的「整份重发」契约改成「分块产出 + 机械核冻结 + 只重裁被点名
> 块」：被机械核接受的块不再回到模型手里，重试只看见被点名的块。

**判别规则**（本波方法论沉淀）：多回合赢在「回合间有可检对象」的面。
挂号表按提名分块、碎片按词——每块可被现有机械核独立核定 = 可检对象；
verdict/problems/reuse 是跨块聚合判断，无独立可检对象 → 放最后一轮，输入
是**已核定的表**。

## 三、影响面（2026-12-01 对码）

| 面 | 影响 | 说明 |
| --- | --- | --- |
| `learning_graph/mod.rs::concept_review`（:1697–2252，625 行） | rs11 改 / rs10 不动 | 单循环 → 分轮状态机；机械核 `validate_term_provenance_domain` / `validate_fragments` / `validate_review` / `verify_reuse_rulings` **零改动复用**（均纯函数） |
| 评审提示词常量（:1049–1194） | rs11 严格加法 | 现行 `concept_review_system()` 整份保留为单回合臂；分轮 system 片段新增，不删不改既有常量 |
| `ReviewOutcome` 及六个字段 | 不变 | 多轮聚合成同一形状 |
| 唯一调用点 `service/learning_graph.rs:2910` | 不变 | 外层只读 provenance / fragments / degraded / findings / reuse / problems |
| 死因重试 / 降级 / rs4 退避 / u02 分账 | 语义保留 | 轮内各自恰一次；轮级失败降级路径同形（degraded 信号 + findings 留痕） |
| rs8 预算判定点 | 不变 | 评审仍是一次 `concept_review` 调用；多轮总墙钟进 rs8 读数 |
| 回放缝 `replay_*` / `prompt-replay` 探针 | rs10 加一条缝 | 多轮编排先落在探针侧（`nomifun-app` smoke 臂），不进生产路径 |
| switches | rs11 加 1 个 | `NOMI_LEARNING_REVIEW_STAGED` 缺省 off；与现有 5 个评审开关正交，探针须量组合交互 |
| 账本 / attempt / WS 帧 / system_actions / findings 表 | **零触碰** | 返回形状不变 |
| `RawCallChannel::Review::system_switch_envs`（:2467） | rs11 同步加名 | 否则探针首行回印漏新开关（sf24 Resolution 偏离项的既定要求） |

**范围外**：教练起草面、生长批契约（D 档——单调用 + 机械门是 A/B 赢出来
的形态）、T1 表义务卸载、碎片清单瘦身、法官/书记员分离。

## 四、票表

| id | 票 | 严重度 | 类别 |
| --- | --- | --- | --- |
| rs10 | 分块冻结探针：多轮编排落在探针侧，真模型量守恒率/泄漏率/成本 | 高（rs11 的开工闸门；零生产改动） | 测试基建 |
| rs11 | 评审分块冻结实现：开关缺省 off，`concept_review` 分轮状态机 | 高（数据闸票——rs10 达标才开） | 评审契约 |
| rs12 | 正式 A/B 定缺省：冻结二进制 × 夹具批 × N 跑 | 中（u 波协议同流程） | 节奏常数 |

## 五、施工顺序与闸门

1. **rs10 → （读数闸门）→ rs11 → rs12**。rs11 开工前对照 rs10 Resolution
   重审切面：若守恒率增益不显著或泄漏率劣化，停线换法（候选：只对挂号表
   一表做行级重裁 surgery，碎片面不动），不承诺全做。
2. **rs10 闸门判据**（三条同时成立才开 rs11）：
   - 守恒率：分块臂被机械核接受的行，在后续轮与重试中被改写的比例
     **< 10%**（锚病历单回合基线 = 6/9 ≈ 67%）。
   - 泄漏率：分块臂对 reject 锚批的打回命中率**不低于**单回合臂 − 5 个
     百分点（用 rs5 的 reject 夹具 + 11-23/11-24 三条 reject 留档）。
   - 成本：分块臂总思考 token 与墙钟**不超过**单回合臂的 1.5 倍（含服务端
     提示词缓存命中读数；共享大前缀的缓存红利在此项内对冲）。
3. **rs11 回退条件**：开关缺省 off，`cargo test -p nomifun-learning` 全量绿
   即可合；任何一条 A/B 读数劣化即保持 off。
4. **rs12 回退条件**：正式 A/B 任一读数不达 rs10 闸门 → 缺省留 off，方向
   关闭留档，本波关波。

## 六、仪器（现成，不新建）

- `learning-smoke prompt-replay`（sf24）：`--replay-archive` + `--rows` +
  `--system-file`（候选分轮 system）+ `--runs N`（每采样带采样标记，防服务
  端缓存回放）；读数行 `ok= elapsed_ms= in= out= reasoning= model=`。
- `learning-smoke review-replay`（rs5）：reject=三角形折叠 / pass=干净三节点
  两夹具，泄漏率对照臂。
- `learning-smoke json --calls 1`：凭据自检。
- 机械核纯函数三件：`validate_term_provenance_domain`（provenance.rs:400）、
  `validate_fragments`（fragment_verdict.rs:351）、`validate_review`
  （growth_contract.rs:408）。
- 留档：`%LOCALAPPDATA%\Flowy\Nomi-dev\observation\learning-live\<日>\calls.jsonl`
  （13 条评审行，system/user/response 原文 + token 级 usage 全在）。

## 七、风险与反权重

1. **调用数上涨**：分块臂 ≈ 3–6 次调用/评审（按提名数）。靠闸门第 3 条硬
   封顶；缓存命中是唯一对冲。
2. **传输窗口翻倍**：每轮各有传输额度（rs4 退避 + 恰一次重试）——降级概率
   随轮数累乘。rs10 须记「任一轮降级」的次数，rs11 设计轮级降级不连坐。
3. **多轮间上下文丢失**：聚合轮拿不到首轮的完整思考过程。聚合轮输入 =
   已核定表 + 原批材料（共享前缀），是否够用是 rs10 的观测项不是假设。
4. **冻结被绕过**：若分轮 system 仍让模型「重新输出完整表」，冻结失效——
   rs10 的分轮 system 必须显式只索取被点名块，并以机械核行数为读数验证。
5. **表义务本身该不该在**（T1）是另一个问题：本波无论 T1 结论如何都有
   效——碎片面即使表义务卸载也仍有 75 行点名清单要处置。
