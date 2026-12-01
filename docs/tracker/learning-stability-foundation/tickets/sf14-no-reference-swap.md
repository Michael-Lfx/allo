---
id: sf14
title: 禁换指与修法排序——教 ≻ 撤 ≻ 改，不为过门把定义改错
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

评审侧修法清单把「改写绕开」排第一，且无禁换指（报告 G13，提示词文本
确证；行为面是否已发生换指无本仓读数）：

- `learning_graph/mod.rs:1102`：「修法限三选一：并入本批某提名定义
  **改写绕开** / 并入某节点 teaches 挂号自教 / 课程用语表增词提案」。
- 合成打回建议同形（`learning_graph/fragment_verdict.rs:343, 361`）。
- 教练面顺序上已是教 ≻ 撤（`mod.rs:584, 953`），但无显式禁换指。
- 教练面缺「批内互不供给延伸到 scope/intent 承诺的动作」一句（#313）。

## 上游参考

- #302 `1626c47`（修法优先级「教 ≻ 撤 ≻ 改」+ 改写禁换指——换指等于
  教错；病历是把「自然数」定义改成「记号」）；评审面条款见
  `LH/src-tauri/prompts/node-growth/node-growth-review.md:37`。
- #313 `fa45194`（判据 3 延伸到 scope/intent 承诺的动作，仅提示词）。

## R

- **R-a 评审面修法排序**：`mod.rs:1102` 与 `fragment_verdict.rs:343, 361`
  改为「教（挂 teaches / 单列提名）≻ 撤（移出本批 / 用语表增词提案）≻
  改（定义改写，**不得换指**——改完仍指同一对象）」。
- **R-b 教练面禁换指**：`mod.rs:582/584/953` 处加一句。
- **R-c 兄弟约束**：教练面加「scope/intent 承诺的动作同样不得由批内兄弟
  供给」。
- **R-d 资产同步**：金样重生成 + 条款覆盖短语断言。

模型可见改动，按 u 波总约束：缺省 on，以回放臂方向锚不翻转为验收
（与 rs3 同流程）。

## Acceptance

- 金样同步；条款断言；回放臂方向锚不翻转；`cargo test -p nomifun-learning`
  全量绿；双臂 smoke 读数进 Resolution。

## 回退条件

- teaches 密度显著上升或打回率上升 → 回退，换法再立票。

## 影响面复核订正（2026-11-29）

- **必须挂开关（票面「缺省 on、无开关」作废）**：u 波总约束原文
  （`learning-model-usability/map.md:24-29`）——提示词条款改动一律挂
  `NOMI_LEARNING_*` 开关，off 臂逐字节基线，**开发期缺省 off，真机 A/B
  达标后翻 on**，「每票三件套缺一不收票」。map §六 本来就写批三全部挂
  开关。开关 `NOMI_LEARNING_NO_REFERENCE_SWAP`；代价：16 臂穷举测试
  （`mod.rs:6547`）变 32 臂，T1 臂判定（`learning_smoke.rs:5350`）要扩。
  主指标（换指发生率）本仓无基线，须先取。
- **R-a 的「撤」不能写「移出本批」（设计错误）**：`advice.contains("移出本批")`
  且 `problem.node == node.title` 是 t9 机械摘节点的触发词
  （`service/learning_graph.rs:2893-2923`）；`fragment_verdict.rs:707` 有测试
  明文断言合成碎片 advice 不得含该词。把碎片面的「撤」改述为「把该引用
  整体移出提名定义（改用已教账已有概念）/ 用语表增词提案」。
- **R-b 只加限定，不删「改写绕开」**：教练面 `mod.rs:582` 的定义原子性条款
  含「改写绕开」，被 `growth_contract.rs:856`
  `coach_system_carries_the_definition_atomicity_clause` 钉住。改为「改写
  绕开，但不得换指」。
- **R-c 落点**：放 `mod.rs:583`「铸名≠供给」条尾或 `:575`「弧线跨批」；
  **不要接 `:568` 行尾**——`anti_loop_switch_gates_coach_system_boundary_clause`
  （`mod.rs:3554`）用锚串 `也不要堆砌同义边界表述。\n- 道位配平` 做 replace
  （`:619-624`）。判据 2 粗体句「批内兄弟节点教出的概念不算已教」被
  `mod.rs:3733/:3769` 钉住，不要改写。
- **「金样重生成 / 金样同步」是空操作**：`LEARNING_UPDATE_GOLDEN` 只锁 5 份
  结构提示词（`structure_prompts.rs:641`），教练与评审提示词没有金样。
  真正的闸是条款覆盖短语断言。退役钉 `mod.rs:4648-4652`：新措辞不得带回
  「声明面正向提及且出处已覆盖」「这些词不是登记缺口」。
- **`:343` 的 advice 会落库上屏**：写进 `learning_structure_findings`
  （`SVC:1551`，field=`fragments`）→ 结构页签留痕段原样显示
  （`StructureFindingsSection.tsx:85-89`）→ 进维护修补提示词的 findings 槽
  （`SVC:1096`）。改文案即改用户可见留痕。
- **同词异义需裁决**：`growth_contract.rs:394` 的 `ng.aliases.atomic_name`
  消息也含「改写绕开撞名」，测试只断言「一物一名」——是否同步改。
- **回放覆盖**：off 臂差分式逐字节钉（u01/u03/u04）不受影响；rs5 四病历
  是喂固定回包的 Scripted 单测，不读提示词。真模型验收三条臂都只覆盖
  评审面（`review-replay`、`--t1`、`--replay-archive … --rows`）；教练面
  （R-b/R-c）回放覆盖不到，需要 grow 臂 A/B。
- **提示词缓存**：回放臂每次在 system 末尾追加采样标记破缓存
  （`learning_smoke.rs:6830-6832`），改 system 对回放读数无增量影响；生产
  生长调用间隔远大于缓存 TTL。

## 真机基线（阶段 0，2026-11-30；探针先行的配对读数）

> 冻结基线二进制 `nomicore.exe`（`1ae38c21afa06ab1`）+ 探针库快照，
> `review-replay --replay-archive learning-live/2026-11-24/calls.jsonl
> --rows 2,9,10`（3 行 × 2 采样 = 6 次评审调用，模型
> `AIPC-deepseek-v4-flash`）。日志 `sf-probe/logs/sf14-baseline-run1.log`，
> 原始回包在探针目录观测档案 `run-1796006475346`。

**方向锚**：行 2 **reject 2/2**（历史 reject/reject，守住）；行 10
**reject 1/2 + 600s 超时 1**（有效样本守住）；行 9 **pass 1 + 传输错误 1**
（1 例放行翻转 + 1 例网络中断——flash 方差与损耗，如实记，不解读）。
合计 6 采样 = 4 打回 + 1 放行 + 1 错误；单样 141–600s。

**advice 修法族（6 条 problems，全部来自打回样本）**：`field=teaches` 5 条
**全部「教」居首**（自教/挂号先行，改写次之）；`field=mints` 1 条为
「撤」（别名列表移除——本就是移除类动作，非定义改写形态）。

**样本量局限（如实）**：本次夹具的 problems 偏 teaches（5:1），对 M1 要量化
的「碎片类 field=mints 改写居首」只贡献 1 条且形态不同。历史档案（72 份评审、
`field=mints` n=34：改写 15 / 教 9 / 无 9 / 用语表 1）仍是 M1 的最佳既有
基线；候选臂要凑「每臂 ≥20 条 mints problems」需改用 T1 批 A 形态（5 节点
4 铸名的名词碎片打回批）或多跑累积，不能只靠这三行。

## Resolution

**结论速览**：`NOMI_LEARNING_NO_REFERENCE_SWAP` 开关落地（集成分支合并提交
`afafeefb5`；票提交 `681087217` 主实现、`3def78a79` review-replay 首行回
印），**缺省 off 出货**——off 臂逐字节基线、on 臂为真模型验证过的候选
提示词（修法排序教 ≻ 撤 ≻ 改 + 禁换指 + scope/intent 兄弟约束）。32 臂
穷举；**正式 A/B（40 次真模型调用）达标在案**；翻 on 由收尾票统一做。
合并后主仓验证：learning 三跑 **1217 / 0**（1213 基线 + sf15/sf19 并入新
测试）、app `--lib learning_smoke::` 37 / 0 + `cli::` 20 / 0、缺省 off 有
专门用例覆盖。

- **正式 A/B 读数（`sf-probe/logs/sf14-formal-ab.md`，2026-11-30，40 次
  串行调用）**：
  - **M3 方向锚达标**：T1 三夹具合计 11/15 vs off 10/15，三夹具逐夹具
    on ≥ off−1（批 A 4/5=4/5、批 B 2/5 ≥ 1/5、三角形 5/5=5/5）；两处放行
    翻转两臂对称各 1。
  - **M4 护栏全守**：放行锚打回率不升（1=1）；降级率不升（3/15 ≤ 4/15）；
    档案臂「移出本批」不升（2=2，且全部来自判据②粗体句合法路径）；T1 臂
    problems.advice 两臂均 0；elapsed 均值 −13%。
  - **reasoning +20% 护栏**：档案臂中位 +15.5%、对阶段 0 基线 +15.7%
    守住；T1 均值 +27% 超线但样本小、方差大（max 73k/91k）——**综合判读
    未证劣化，如实记**。
  - **M1 方向性达标**：档案臂 on 8 条 problems 全部「教」居首、改写居首
    归零（off 5 条中改写居首 1、无任一词 1）；候选句式回显（「教得出就
    教」「挂号自教」）。碎片类量化样本不足（off 2 / on 0）——量化对照以
    历史档案（mints n=34：改写 15 / 教 9）为基线，多跑累积后再判。
  - **M2 换指**：本组无重裁样本；探针阶段 2 的 9 条改写已全部人工判读
    非换指——换指基线维持「本仓读数 0，样本 9」。
- **实现面**：off 臂逐字节基线由差分测试钉住；合成 advice on 臂无「移出
  本批」且含「不得换指」（`:703-708` 既有明禁测试保持）；u04 锚、判据②
  粗体句、退役短语三组既有钉全绿；`system_switch_envs()` 已同步新开关
  （prompt-replay / review-replay / T1 臂读数首行回印）。
- **教练面 grow 臂 A/B 未跑**（票面订正：教练面回放覆盖不到，留待真机
  生长阶段观察）；候选教练文本已经探针阶段 2 验证（9 条重裁零换指）。
- **事故记**：A/B 期间后台 bash 包装进程两次被环境 SIGKILL（exit 137）——
  探针进程均存活跑完全程（日志连续、OK 行在场），读数不受影响。
- **计量**：A/B 全程约 5.5 小时（含两次 SIGKILL 后的自查重连）；磁盘
  58G 持平。
