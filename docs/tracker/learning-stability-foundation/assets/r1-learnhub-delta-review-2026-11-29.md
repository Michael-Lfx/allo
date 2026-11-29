# learnhub 增量复核报告：学习稳定性地基（2026-11-29）

> **触发**：用户「再次检索隔壁项目的提交，应该能够提升本项目学习模块的稳定性」。
>
> **方法**：差集圈定未对照区间 → 五个只读代理分组深读上游 diff/ADR 与 allo
> 实码 → 主会话对将进报告的指控逐条读原文核验。全程零代码改动、零构建、
> 零 GitHub 调用。两仓工作区核验干净。
>
> **核验级别**：★★★ 主会话读原文确证；★★ 代理读原文确证、主会话未复核；
> ★ 推测或需真机/多标签才能触发。

路径缩写：`L/` = `crates/backend/nomifun-learning/src/`；`LG/` = `L/learning_graph/`；
`SVC` = `L/service/learning_graph.rs`；`UI/` = `ui/src/renderer/pages/learning/`；
`zh` = `ui/src/renderer/services/i18n/locales/zh-CN/learning.json`；`LH` =
`C:\Users\test\Desktop\my\learnhub`（上游提交用短 sha）。

## 0. 结论速览

1. **用户的判断成立，但收益不在「上游修了什么 allo 就缺什么」。** 上游
   #238–#246 稳定性战役的四条会话死路（开场小测死端 / 检测退出自毁 /
   作答后无法退出 / 零题会话崩）在 allo **大多不成立**——allo 会话状态在
   SQLite，没有内存会话簿，零题两端都有闸。真正同病的是三条横向机制：
   **拒绝不分因、结算链非原子、写口零日志**。
2. **对照过程中查出四处 allo 独有缺口**，上游没有对应票，但都是用户可感的
   稳定性问题：quiz 组卷期间被困、零题检测死环（徽章永挂）、陈旧开测意图
   （对错误课程自动开测并支付 LLM 成本）、409 一刀切文案。
3. **生长/评审链上有一处确证的真机病灶**：挂号表「自落行」（提名名自身
   落行）被当循环自证整表作废，重试仍败后走 Degraded 放行——pg1 真机第 1
   批 `rows=0 invalid=2 degraded=true`，这一批评审实际没做。上游 #315 已
   定性为过度执行、改为丢弃留痕。
4. **三条既有记忆/票面需要校正**：rs8 墙钟预算缺省现为**关**（不是偏紧）；
   rs9 链接器票面引用的是上游已被 #292 改写的旧形态；rs9 从未开工。
5. **刷新地基这一组的前提变了**：allo 学习模块不用查询库（`useState +
   load()` + WS + 闭包内轮询），上游 R1 缓存死锁在 allo 不存在，上游 #242
   自己也没落地。真正的同病是三套机制混用（WS 事件 / 闭包内轮询 / 写后
   `load()`）没有统一的「数据已变」信号，照出五条 allo 独有卡死路径：
   **首载失败伪装成「还没有课程」**、已会声明勾选集跨课被提交、迟到 `load`
   跨课覆盖、任务门不重同步、重连后主数据面不重取（G24–G32）。
6. **allo 领先上游的面不必动**：呈现契约（七值 visual 枚举 + 硬门 + 降级
   出口）、任务注册表（真取消、终态首写、panic 守卫）、悬空卡处理（删题
   同事务删卡、归档/待修/墓碑出队）、置位互斥（pg4）。

## 1. 范围：对照基线与未对照区间

| 项 | 值 |
| --- | --- |
| 上游区间 | `main@20f1dcf`（2026-11-05）→ `main@6f5cf93`（2026-11-29），213 提交、86 个票号 |
| 已对照 | `learning-review-subtraction`（rs1–rs8：#213/#218/#252/#253/#257/#283/#284 口径）、`learning-provenance-alignment`（pg0–pg5：#275–#293 逐票） |
| 从未对照 | #209 #212 #214–#217 #220–#223 #226 #229–#232 #236–#246 #251 #254–#256 #259–#273 #302–#309 #313–#315 |
| 本次裁决覆盖 | 上述全部（逐票总表见 §3） |

差集口径：上游提交标题里的票号 ∩ allo `docs/tracker|architecture|adr|contracts`
出现的票号取补集，再剔除 provenance-alignment 表中以无 `#` 形式逐票裁决过的
276/279/281/283/284/285。

## 2. 确证缺口（allo 侧，按稳定性影响排序）

### 2.1 会话出口与错误真话

**G1 quiz 组卷期间无法退出**（allo 独有）★★★

- 现象：点「开始检测」后模态进入 loading 相。组卷是至多 15 个节点串行、
  每节点至多两次变式 LLM 调用。期间关闭钮、ESC、遮罩点击全部无效。
- 证据：`UI/components/QuizSession.tsx:368-372`（`cancel` 在 `state.busy`
  时直接返回）+ `:377` `maskClosable={false}`；`UI/api.ts:403-408`
  `quizStart` 无 deadline（全文件零 `timeoutMs`），注释自述「调用方需容忍
  慢响应」；`L/service/quiz.rs:299-428`。
- 上游对应：#238 S1（`1b0344f`）——不同构但同形：长等待相位没有出口。
- 修法：loading 相允许关闭（关闭即弃权，后端 supersede 语义已在
  `quiz.rs:458-461`）；`quizStart` 设 deadline。

**G2 陈旧开测意图：对错误课程自动开测**（allo 独有）★★★

- 现象：点到期横幅 → 置 `quizSessionCourseId` 并跳课程页。若详情加载失败
  或用户提前离开，该状态位残留；之后打开**任意**课程都会对**旧**课程自动
  开测，并支付组卷 LLM 成本。
- 证据：`UI/index.tsx:500-501`（置位 + 导航）；清除点只有
  `:347/:351/:353` 三处会话回调；两个课程分支 `:417/:436` 以
  `{quizSessionCourseId && renderQuizSession(...)}` 无条件挂载。
- 上游对应：#240 S5（`1b2d609` 迟到 `onStarted` 守卫）——同族：意图态
  没有与当前上下文对账。
- 修法：挂载时校验意图态的课程等于当前课程，不等即清位。

**G3 所有 409 一律显示「当前有任务正在进行，请稍后再试」** ★★★

- 现象：把永久性条件说成瞬时忙。归档课点操作、未配置生成通道、课时已
  学完再跳过、检测无题可出，全部显示同一句。
- 证据：`UI/utils.ts:135-149`（`errorMessage` 只按 status 映射，409 →
  `conflictBusy`）；`zh:398`；后端 `AppError::Conflict` 承载的语义包括
  `课程已归档`、`课程还没有知识结构快照——先生成结构再修补`、
  `learning graph growth is not configured`、`quiz due but no covered
  node has objective questions`。
- 结构化通道其实已在：错误体有 `code` + `details`
  （`crates/backend/nomifun-common/src/error.rs:146-154`），学习域只用裸
  `Conflict(String)`，前端靠正则猜（`UI/utils.ts:159-174`
  `/quiz not due:\s*\d+\/(\d+)/`、`message.includes('already running')`）。
- 上游对应：#244 `df35ea8`（窗口拒绝分因）；病历 B「报错说了次级原因，
  掩盖真实原因」。
- 根因：o1 波「后端原文一律不上 UI」矫枉过正——需要的是**原因码 →
  词典句**，不是按 status 一刀切。

**G4 零题检测死环：徽章永挂**（allo 独有）★★★（代码面；真实数据是否命中
未核实）

- 因果链，每一环都在代码里：
  1. 零客观题的课时完成即全额 XP（`L/settle.rs:133-141`），计入检测触发
     计数（`L/service/xp.rs:526-530`：`node-completed` 且其后无
     `quiz-completed`）。
  2. 满 6 个 → due → 开测 → 零客观题节点直接跳过（`quiz.rs:334-337`
     `continue`；变式必须先有 bank 旧题做模板）→ plan 为空 →
     `Conflict("quiz due but no covered node has objective questions")`
     （`quiz.rs:433-437`）。
  3. 前端 409 分支正则匹配不上 → 落 `conflictBusy` → **自动关窗**
     （`UI/hooks/useQuizSession.ts:148-158`）。
  4. 只有 `quiz-completed` 事件能让计数复位，而 start 永远 409 → 永远
     无法 complete。
- 命中条件：due 时刻全部候选节点都零客观题（纯阅读类课程）。
- 与 G3 叠加：用户看到的是「有任务在进行」+ 窗口自己关了。
- 需拍板：处置有三条路（见 map §二）。

**G5 quiz 作答无退出确认，关闭/刷新即丢** ★★

- 代理读 `UI/hooks/useQuizSession.ts` 确证：作答只在客户端内存，ESC 直接
  关，无 beforeunload。课时作答是逐题落库（`L/service/progress.rs:290-315`），
  不受影响。
- 上游对应：#238 S3（`4d3b0fd` 退出语义四型 × 有无作答矩阵）。allo 方向
  相反：上游是退不出，allo 是退得太容易。

**G6 已会声明是分钟级任务但没有取消出口** ★★★

- 证据：`SVC:6049-6545` `declare_basis` 函数体内零 token/取消检查；同文件
  其他长任务都有 `let token = task.token()`（`:397/:667/:1021/:2120/:7084`）。
  前端 `UI/components/structure/GateCoverage.tsx:195-206` 无取消钮（★★）。
- 上游对应：#268（`132fe4e` 声明入门基础任务补取消出口）。
- 需拍板：取消粒度（整单取消，还是跑完当前概念）。

**G7 会话写口零结构化日志** ★★

- 代理读 `progress.rs`/`review.rs`/`routes.rs` 零 tracing；`xp.rs` 只有桥
  失败 warn；5xx 只留一行通用 error（`error.rs:304-311`）。半结算发生时
  无法定位断在哪一步。
- 上游对应：#244 `d0b789e`/`52db8dd`/`a5410e7`（置位、判分、start 的
  入口/出口结构化行）。上游病历 B 就是靠 `set_node_learned` 零日志定不了
  因才补的。

### 2.2 账本原子性与任务收尾

**G8 课时完成三段分立** ★★★（结构性；触发需中途 DB 错或请求被弃）

- 证据：`L/service/progress.rs:138-154`（进度行 upsert 独立执行）→
  `:160-170`（种卡独立 `begin/commit`）→ `:173`（`settle_node_completed`
  第三段）。中途失败留「已完成但无卡无 XP」。
- 同族 ★★：quiz 逐节点落账后才改回合行（`quiz.rs:623-693`）；复习 FSRS
  提交后才落 XP（`review.rs:1452-1466, 1688-1703`）。
- 重试幂等成立（`xp.rs:174-198` anchor + `INSERT OR IGNORE`）。
- 上游对应：#246 B2（上游自己也没修）。
- 约束：companion 桥必须留在事务外（桥失败不回滚学习账，现行语义）。

**G9 任务注册表两处残余** ★★

- 满闸排队时，等待者 future 被弃（HTTP 客户端断开）→ 记录永留 `queued`
  → 同键永久 409，只能手动取消或重启。证据
  `L/service/generation_tasks.rs:441-495`（等闸循环无 Drop 守卫，守卫在
  `Ok(...)` 返回后才构造）★★★。同步臂调用点四处 ★★：
  `L/service/generate.rs:99-102`、`SVC:321-322, 6090-6097`、
  `L/service/lesson.rs:608-613`。
- 后台建课闭包 panic 后作业状态恒 `running`（`L/service/mod.rs:413-432`）★★。
- 上游对应：#246 B5。allo 主体已有同构（守卫 Drop 即 failed +
  panic 测试，`generation_tasks.rs:240-254, 1242-1294`），只差这两处。

### 2.3 检测与到期读数

**G10 quiz 选题不看题目活性** ★★★

- `quiz.rs:300-311`：`WHERE a.lesson_id = ? AND a.kind IN (...)`——已归档
  或待修的题照出。白名单还含退役的 matching（
  `L/service/generation_tasks.rs:58-60`）★★。
- 上游对应：#239 卡随题走（`7d43041`）。allo 主体已有同构（删题同事务删
  卡 `lesson.rs:2482-2507`、归档/待修/墓碑课的卡出队 `review.rs:56-70`、
  过期卡作答 404 `review.rs:1377, 1548`），差的是 quiz 这一消费面。

**G11 到期读数口径漂移** ★★

- `due_today`（`L/service/course.rs:245-249, 307-311`）与记忆负荷
  （`L/service/memory.rs:95-99, 132-142`）既不过滤题型也不连题目行；队列
  两者都过滤。退役题型的存量卡「保留只是不出队」（`L/models.rs:1583-1588`）
  会计入徽章却永不出现。存量里有没有这类卡未核实。
- 上游对应：#239「到期投影按题库活性过筛」——把活性做成到期投影的必备
  入参，而不是逐面各写一份。

### 2.4 生长/评审链

**G12 挂号表过度执行行整表作废 → Degraded 放行** ★★★（有真机病历）

> **2026-11-29 影响面复核勘误（读了原始回包）**——下面「提名名自身落行」
> 是立票时的推断，**不成立**。原始档案（learning-smoke 观测目录
> `run-1795744325191/calls.jsonl` 第 2/3 行，已抽成仓内夹具
> `assets/sf13-pg1-batch1-provenance-fixture.json`）显示：
>
> - 死因行是 `{concept: 总水量, term: 一次冲煮中注入的全部水, source: 自教,
>   ref: 总水量}`——**term ≠ concept**。它是「定义里的描述性片段被凑成
>   自教并指回自身」的循环自证，不是上游 #315 的自落行（term == concept）。
> - 同表 24 行里有 **3 处**违规：两条循环自证 + 一条伪已教
>   （`比例反求基准量 / 目标总水量 / 已教 / ref=总水量`，「总水量」是本批
>   新铸）。enforce-all 档下只处理循环自证仍会死在伪已教行。
> - 带死因重试后模型**没有改那一行**（第 3 次调用回包原样保留），只把
>   其余行大改成「缺失」。「重试救不回」是实证。
> - 病根在输入面：user 消息的「挂号表候选词（逐字照抄面）」把定义切成的
>   描述性长片段列为候选词，模型逐词凑行；同一回包的碎片裁决却把该词
>   裁「噪声」，note 写「已由提名总水量自教挂号」。
> - 与 rs2 的三个方向锚夹具（滤杯 `mod.rs:4198`、借用/所有权
>   `mod.rs:4096`、三角形折叠 `provenance.rs:927`）**机械同形**；唯一可分
>   的差别是那些夹具里循环自证行是该概念唯一一行。
> - 处置与设计见 sf13 票面（已按此重写）。

- 现象：评审把提名名自身落了一行自教（过度执行，不是假声明），allo 判
  「循环自证」→ 整表 `Err` → 带死因重试一次 → 仍败 → Degraded 放行且
  problems 清零。（措辞以上方勘误为准。）
- 证据：`LG/provenance.rs:657-662`（一律 Err，无分类）；
  `LG/mod.rs:2086-2101`（`provenance table unusable twice — degraded
  pass`）；真机 `docs/tracker/learning-provenance-alignment/tickets/pg1-known-set-two-faces.md:285-289`
  ——第 1 批 `rows=0 invalid=2 retried=1 degraded=true review_degraded=true`，
  死因两次都是「自教行…的 ref 指向提名概念自身」，5 节点无有效表落图。
- 上游对应：#309（`3487fc9` 等：机械丢行——词不在定义里的无关行、已教
  概念冗余真行，零 LLM 丢弃留痕）+ #315（`dbd774b`：自落行是过度执行，
  单独计数后丢弃；乐理课批 2「9 行丢 3，全是自落行」）。
- 方向守恒：丢行不改 verdict 的 pass 位；被丢的行与定义无关，不构成声明。
  比现状严——现状下打回稿表坏两次会经 Degraded 变放行。
- 冲突：rs2 R-c 明文「未逐字落地、循环自证维持 Err」，本条是放宽其中的
  子类，需改裁（见 §4）。

**G13 评审侧修法把「改写绕开」排第一，无禁换指** ★★★（提示词文本；行为面
是否已发生换指无本仓读数）

- 证据：`LG/mod.rs:1102`：「修法限三选一：并入本批某提名定义**改写绕开**
  / 并入某节点 teaches 挂号自教 / 课程用语表增词提案」；合成打回建议同形
  （`LG/fragment_verdict.rs:343, 361`）★★。教练面顺序上已是教 ≻ 撤
  （`mod.rs:584, 953`），但没有显式禁换指 ★★。
- 上游对应：#302（`1626c47`）：修法优先级「教 ≻ 撤 ≻ 改」+ 改写禁换指——
  「换指等于教错」，病历是把「自然数」定义改成「记号」。
- 顺带：#313（`fa45194`）把「批内互不供给」延伸到 scope/intent 承诺的
  动作，allo 评审四入口已覆盖 intent/scope，教练面缺这一句 ★★。

**G14 别名打回缺近邻与出路** ★★

- `SVC:3013-3018, 6875-6884`：两条别名打回消息只有一条出路、无近邻。
  候选集其实已在手（`outcome.nominations[].candidates`），但只渲染给评审、
  不进打回反馈。
- 上游对应：#314（`ba765fb`）：打回消息带被比近邻与三条出路；实战 Git 课
  3 批耗尽，修后一次过。

**G15 预算耗尽终局整批作废** ★★★（机制同构确证；返工成本量级未测）

- 证据：`SVC:3122-3139`（`batch else { … UnprocessableEntity }`，
  `GROWTH_MAX_ATTEMPTS=3` `SVC:96`）。
- **任务前提修正**：「落一半会让批内供给断裂」不成立为阻断理由——结构门
  `ng.assumes.uncovered`（`LG/mod.rs:438-443`）已保证每条 assumes 只由
  既往批次供给，任意子集都就绪；`CONTEXT.md:139-141` Sibling Non-supply
  词条本身就是「摘节点、其余照常落库」的先例。
- allo 已有两种节点级部分落位：门级兄弟剪枝 `SVC:3862-3911`、t9「移出本
  批」`SVC:2885-2923`。两者都不做子集重校验。
- 顺带缺陷：被摘节点独有的 mints 仍全量铸名入册——`apply_batch`
  `for mint in &batch.mints`（`SVC:4113`）不按存活节点过滤，剪枝只
  `batch.nodes.retain(...)`。登记表留下没人教的孤儿概念 ★★★。
- 上游对应：#305（`ecb4e6a`，ADR-0044 批=提议/节点=提交）。上游拆分时机
  钉在点修耗尽处、按 `problems.node` 精确归属、共享 teaches 概念整批不拆。
- 需拍板：是否做、级联核对是否含 purpose、预算到点终局是否也拆。

**G16 被拒批的缺口随批丢失** ★★★

- `record_review_findings` 只落 `review.findings`（`SVC:1469-1489`）；打回时
  的 problems 与缺失行不持久。`LG/concept_gaps.rs:101-116` 是散文标记分类、
  封顶 5、无年龄、无下游门 ★★。
- 上游对应：#304（`5b5e4eb`）：缺失行落 gap 账本（带年龄）并注入装箱；
  硬门 `ng.debts.downstream`。
- 与 rs9 的关系：上游 v1.27 起链接器收窄到 assumes 面，定义词缺口改走欠账
  队列。rs9 票面引用的是旧形态。
- 需拍板：只做落账，还是同时上硬门（后者拿走教练对前置欠账的裁量，
  与 `CONTEXT.md:148` Growth「缺口块供它决定」有张力）。

**G17 结构块 slug 撞名 = 整份结构重生成** ★★（代码面确证，无真机读数）

- `LG/structure_contract.rs:659-660`：slug 重复 → `red`。块 slug 由模型自写
  （25–80 块），落位后才被挂载消费。
- 上游对应：#255（`4a1cd52`）：首现保留、后者加 `-2/-3`，提示不违规。
- allo 生长批面不同病（批内标题/铸名/别名重名整批红带报告重裁，上游同样
  保留名字唯一为违规）。

**G18 自动补批无墙钟上界（缺省）** ★★★

- `L/switches.rs:348` `AUTO_REFILL_BUDGET_DEFAULT_SECS = None`，注释「曾为
  600，2026-11-24 真机读数后改关」。产线上自动补批的 18 分钟尾巴缺省存在。
- 机制与上游 #257/#284 同构（四处判定点 `SVC:2409/2436/2771/3094` ★★；
  已过门批带留痕落位 `:3091-3102`；未过门失败点名缺口 `:3130-3135`）。
- 这是已知待议项而非新发现；挂 ADR-0018 后的新数据再定。

### 2.5 学习效果提示

**G19 前置未学仍就绪且零提示；软闸把未学当满血** ★★★

- 就绪账 `taught_ledger()`（`SVC:4309-4363`）取 `learning_lesson_concepts
  WHERE role='teaches'`——课时**声明**教什么，跨课程，不看学习者是否学完；
  `ready_candidates`（`:4366-4430`）的 `satisfied` 只用来把学习者已学完的
  节点移出就绪集。
- 薄弱软闸 `supplier_r.get(supplier).copied().unwrap_or(1.0)`
  （`SVC:4816`）：没有记忆卡的供给节点 = 满血保留率，从不被挡。
- 结果：用户跳过推荐序直接点下游课时时，系统零提示。
- 上游对应：#229（`898ac44`，ADR-0042 情形 A）：读侧「建议先学」提示位，
  零 LLM、零重排、不进任何调度输入。
- allo 推荐序 = 花名册序，正常按序学习不会触发；暴露条件 = 用户主动跳。
- 需拍板：只出提示，还是同时让软闸把「未学供给」并入被挡（上游 #224 的
  教训是机器裁决当阻断用会失败）。

### 2.6 文案与词表

**G20 禁词闸只扫 19 个固定键，内部词直出** ★★★

- `UI/settingsCopyPlain.test.ts:23-47`：`TOP_LEVEL_KEYS` 13 个 +
  `SETTINGS_KEYS` 6 个，注释「只断 o5 域内 key（其他 key 归邻票）」——邻票
  从未开。`check:i18n` 是类型同步检查；agent 词表闸已退役为空操作
  （`scripts/check-agent-vocabulary.mjs:1-12`）。
- 越线样例：`zh:265`「剩余 {{count}} est 分钟」（内部字段名）、`zh:533`
  「评审留痕」、`zh:538`「修补回合读过这条留痕」、`zh:694`「生成时自报」、
  `zh:738`「{{settled}}/{{trigger}} 次学新结算」、`zh:95-100` 同一任务
  「生长/补充节点」交替。en-US 同病。
- 上游对应：#273（`12f8521`/`f52644f`/`0def2ea`）+ `LH/docs/ui-vocabulary.md`
  单源词表。

**G21 「暂无可学的节点」一句兜三种情况** ★★★

- `zh:658`，渲染 `UI/components/LearningGraphWorkspace.tsx:1161`：新课零
  节点、全部学完、等前置，同一句、无出路。时长读数 `zh:652`「{{min}} 分钟」
  无「估」标注。
- 上游对应：#264（`b358a78` `no_nodes` 分叉，如实话术指向动作）+ #266
  （`5ad9968` 「约 N 分钟（估）」）。

**G22 失败面板「错误详情」空心** ★★

- `UI/components/CourseGenerationProgress.tsx:478-501`：展开和复制的
  `error` 已是 `errorMessage` 的通用句。与 G3 同根。

**G23 引用块标签：契约要求生成、渲染不映射** ★★

- `L/generation/lesson.rs:956` 要求「粗体首词标签引用块」；
  `ui/src/renderer/components/Markdown/index.tsx:118-127` 只有长度折叠。
- 上游对应：#236 二期（`3a66dda` 六标签白名单卡片）。allo 标签是开放
  的，不能照搬白名单；建议 prop 限定学习页启用。

### 2.7 刷新地基（#241/#242/#243）

**前置事实** ★★★：allo 学习模块**不用查询库**（`UI/` 零
`QueryClient/useQuery/SWR`；videoCanvas 之外无 QueryClient）。模型是
`useState + load()` + WS 事件 + 闭包内轮询。上游 R1「路由重试无效 / 缓存
错误重抛死锁」与 R2 networkMode 在 allo **不存在**；上游 #242 自己也未落地。

**G24 首载失败伪装成空态**（allo 独有）★★★

- `UI/index.tsx:130-136`：`load()` 失败只 `Message.error`，`finally` 置
  `loading=false`，四片 state 仍空。
- `UI/index.tsx:508-510`：`courses.length === 0` → `<Empty description=
  {t('learning.noCourses')} />`「还没有课程。请选择知识库自动生成，或导入
  课程包。」（`zh:293`）。**后端不可达时用户看到「还没有课程」**——误以为
  数据丢失。
- 带 `id` 进入时 `Promise.all` 整体拒绝 → `detail` 保持 null → 落列表分支，
  URL 仍是 `/learn/:id`。
- 再点同一张卡不重取：`load` 依赖 `[id, reviewCourseFilter, reviewTagFilter,
  reviewSessionLimit, t]`（`:139`），没有任何能因重试而变化的项。
- 上游对应：#241 `c884e35`（设置页查询失败出错误态 + 重试）。

**G25 跨课状态残留** ★★★

- 同实例跨课（`UI/components/LearningGraphWorkspace.tsx:219-224` 自注
  「useState 初始化只在挂载跑一次」），切课只重置 `headerCollapsed/scrollAuto`。
- `basisDraftChecked`（`:618`）唯一清除点 = 声明成功后（`:656`）；作为受控
  值下传（`:1108/:1271`）；提交 = `checked.filter(!declaredDoors.has)`
  （`UI/components/structure/GateCoverage.tsx:64,77`）——**课程 A 勾的已会
  声明切到课程 B 后会被提交到 B**。与上游 #241 R3「入门自检勾选集跨课
  残留」完全同构。
- `structure` 的 `.catch` 只 `setStructureError` 不清旧值（`:373-378`）→
  课程 B 取数失败时结构图 Tab 显示课程 A 的图。
- `activeTab` 跨课保留（`:150`）★★。

**G26 迟到 `load` 跨课覆盖** ★★★

- `UI/hooks/useCourseLearning.ts:52-70` `pollLessonTask` 轮询最长 35 分钟；
  `generateLesson` 在其后 `await load()`（`:107`），`load` 是发起时捕获的
  闭包、内含旧 `id`。期间切课 → 旧 id 的 `getCourse` 结果覆盖 `detail`
  （工作区内有跳他课入口 `LearningGraphWorkspace.tsx:1766` ★★）。
- 上游对应：#240 `1b2d609`（begin 返回后先核挂载 ∧ 槽内无异场再交付）。

**G27 任务门不重同步** ★★★

- `refreshRegistryBusy` 只在 `detail.course.id` 变化时重算
  （`LearningGraphWorkspace.tsx:571-573`）+ 结构读数终态（`:598`）+ 两处
  显式调用（`:641/:695` ★★）。课时生成监听
  （`UI/components/LessonStudy.tsx:850-875` ★★）、`ws.reconnected`、吃到 409
  之后（`useCourseLearning.ts:114-115`、`LearningGraphWorkspace.tsx:418-419`
  ★★）都不重算。
- 卡死路径：课时生成在跑时离开再返回，挂载时记为忙、按钮转圈；任务终态
  后无人重算，失败/取消时一直转圈到重挂（依赖「Arco `loading` 态按钮
  不可点」，未读 Arco 源码）。
- 上游对应：#243 `1137b94`（任务起跑时点失效快照族）。
- 不同病：门本身已有同构（会话级在途 ∪ 服务端快照，queued 也认 `:550`）；
  本页刚发起的任务靠本地态同步关门（仅 `autoPreparing` 未进 grow 按钮
  disabled ★★）。

**G28 快速写后三处读数不更新** ★★

- `load()` 只写 `courses/reviews/detail/allTags`（`UI/index.tsx:114-117`）。
- Xp 面板只在挂载和 visibilitychange 时重拉（`UI/components/XpPanel.tsx:90-114`
  ★★★）；复习关闭只刷新 checkin → 今日 XP 不更新。
- 题目管理页签常驻，但从复习弹窗归档/跳过/删除不重拉。
- 检测横幅只挂载取一次（`UI/components/QuizOverviewBanner.tsx:50-63` ★★★）
  → 删课/改名后仍列旧课名与已删课程；点已删课程 →
  `setQuizSessionCourseId(已删 id)` + 导航失败 → 与 G2 陈旧意图态串联。
- 上游对应：#242（未落地）；上游审计建议「轻量『数据已变』事件」而非
  逐面裱糊。

**G29 重连后主数据面不重取**（allo 独有）★★★

- 学习域只有 `UI/hooks/useGrowthTaskPills.ts:80` 订阅 `ws.reconnected`；
  页面 `load()`、`registryBusy`、结构/basis 均未订阅，而课程通道 WS 帧
  不重放。桥层约定见 `ui/src/common/adapter/httpBridge.ts:1019-1022,
  1181-1191` ★★。
- 多标签页：`ui/src` 无 BroadcastChannel（`storage` 事件只用于主题）；任务
  事件按用户广播到所有连接，快速写无事件 ★★。

**G30 同一数据多份取数** ★★

- 今日 XP 两源（`checkinToday` 与 `getXpReading`，节奏不同）；`listCourses`
  两处、`listDueReviews` 三处；任务快照端点五个消费方各自轮询。
- 上游对应：#243 `1b90b8c`（`useSessionTaskLocked` 上提单一来源）。

**G31 学习页零局部错误边界** ★★

- 数据失败走 toast 不抛；只有渲染期异常整页陪葬。上游 #241 `aa01363`
  `SectionErrorBoundary` 段级降级。

**G32 课时生成失败原因被吞** ★★★

- `useCourseLearning.ts:61` 抛 `task.detail` → `errorMessage` 对普通
  `Error` 返回 `actionFailed`「操作失败，请稍后再试」；`lessonGenTaskFailed`
  等三个专属文案不可达。与 G3 同根。

**本组不同病 / 不搬**：R1-a 路由重试（无缓存，重挂即重跑 `load()`）；R2
networkMode；S9 `course_id="-"` 通配（allo 各类任务用真实 course_id）；S9
只认 running（allo 已 `running || queued`）；忙拒人面化（已有词典）。

## 3. 逐票对照总表

| 票 | 上游机制 | allo 现状 | 同病 | 裁决 |
| --- | --- | --- | --- | --- |
| #238 | 会话死路 S1–S4 | S2/S4 不同病；S1 同形缺口 G1；S3 反向缺口 G5 | 部分 | 改造后吸收 |
| #239 | 卡随题走 | 主体已有；G10/G11 | 疑似 | 改造后吸收 |
| #240 | 会话槽竞态 S5–S7 | S7 不同病；S5 同族 G2；S6 多标签 ★ | 疑似 | 改造后吸收 |
| #244 | 置位调和/拒绝分因/写口日志 | pg4 部分；G3/G7 | 确证 | 优先吸收 |
| #246 | B2/B3/B5/A6/A10–A17 | B2 G8；B5 残余 G9；其余不同病 | 确证 | 改造后吸收 |
| #241 | 刷新地基/错误恢复 | R1-a 不同构；R1-c G24；R3 G25；边界 G31 | 确证 | 优先吸收 |
| #242 | 快速写失效缺口（上游未落地） | G28 | 确证 | 改造后吸收 |
| #243 | 任务门重同步/单一来源 | 门已有；重同步 G27；单一来源 G30 | 确证 | 优先吸收 |
| #302 | 教≻撤≻改 + 禁换指；矛盾升档 | G13；升档不同病 | 确证 | 优先吸收（升档不搬） |
| #303 | 判据表化 20k→12k 字 | 评审提示词 ~7.6k 字，「批内互不供给」6 处 ★★ | 有冗余 | 另票评估 |
| #304 | 欠账队列 | G16 | 确证 | 改造后吸收（先落账） |
| #305 | 批=提议/节点=提交 | G15 | 确证 | 改造后吸收（需拍板） |
| #306 | 作者表 + 零 LLM 预检 | 全缺；= #172 翻案 | 不适用 | 暂缓（T2 测量实验） |
| #307 | 评审转审计 | 全缺 | 不适用 | 暂缓 |
| #308 | 掩码抽样读漏放率 | 无作者掩码 | 不适用 | 暂缓 |
| #309 | 机械丢行 | G12 | 确证 | 优先吸收 |
| #313 | 互不供给延伸 scope/intent | 教练面缺一句 ★★ | 疑似 | 优先吸收（一句话） |
| #314 | 别名打回带近邻出路 | G14 | 疑似 | 优先吸收 |
| #315 | 丢行分类 | G12 | 确证 | 优先吸收 |
| #229 | 情形 A 前置错位提示 | G19 | 确证 | 改造后吸收（优先） |
| #230 | 补救接线 | 归因面未建（`quiz.rs:30`） | 确证缺口 | 暂缓（新机制三件） |
| #231 | 需要路由表 | 不同构 | — | 暂缓 |
| #232 | 加深确认件 + 答疑 | 功能缺失 | — | 产品裁决 |
| #253 | 链接器封顶回退 | 上游已自退役；allo 无链接器 | 不同病 | 不搬；rs9 换参照 |
| #254 | 自检腿越权重试 | 无自检腿；重裁腿已有同款 | 不同病 | 不搬 |
| #255 | slug 撞名消歧 | G17 | 疑似 | 改造后吸收（结构面） |
| #256 | 父概念构件词判噪声 | 与 rs3/定义原子性/pg1 三口径冲突 | 疑似 | 不搬 |
| #223 | 内容面已知集取进度 | 与 `CONTEXT.md:244-246` 冲突 | 确证 | 需用户改裁决 |
| #220 | 内容检查同口径 | 随 #223 | 部分 | 随 #223 |
| #221 | search 强弱分栏 | 四通道已分级；fulltext 混入 hits ★★ | 疑似 | 改造后吸收（小） |
| #222 | JSON 形状示例前移 | 教练已前移；结构面有「契约后置」测试闸 ★★ | 部分 | 改造后吸收（小） |
| #224 | L1 默认 enforce→回退 | allo 缺省 report-only | 已有同构 | 不搬 |
| #226 | 可引用条目清单 | 变式锚点由代码传入真实旧题 | 不同病 | 不搬 |
| #251 | finish 行 elapsed_ms | 已有 | 已有同构 | 不搬 |
| #259 | 门口判据单一主题 | 无此条款；示例自带「求解并代回验证」★★ | 疑似 | 改造后吸收（小） |
| #234 | 单字预滤/名词覆盖核放宽 | 声明面已滤；definition 源未滤 ★★ | 疑似 | 改造后吸收（小，须 A/B） |
| #213 余 | 三值分布读数 | `FragmentReadout` 无分布/分源 ★★ | 确证缺 | 并入读数票 |
| #217 | 术语检查器独立 L1 调用 | 单调用两表；「拆两次调用」已裁 park | 不同构 | 不搬 |
| #219 | 薄概念层 | 评审无整表注入 | 已有同构 | 不搬 |
| #209 | 铸造记账下沉 | 单入口单落位点 | 不同病 | 不搬 |
| #210 | 忙拒人面化 + 全局门 | `growth_running` 服务端门已在 | 已有同构 | 不搬 |
| #211 | 会话槽 + 续学条 | 回合落库 | 不同构 | 暂缓 |
| #212 | settings BOM 容忍 | 无 settings.json | 不同病 | 不搬 |
| #214 | 双模板前置指令守卫 | R11 已是双态守卫 | 已有同构 | 不搬 |
| #215 | 排期词三层执法 | 仅结构面纯词表命中即红 | 不同病 | 暂缓观察 |
| #216 | replay 断言批级归属 | 回放臂只断方向 | 不同构 | 不搬 |
| #236/#237 | 节级 visual 声明槽 | allo 领先（七值枚举+硬门+降级出口） | 不同病 | 仅吸收引用块标签 G23 |
| #245 | 概念面解释 | 入口在侧栏；空态 G21 | 部分 | 改造后吸收 |
| #261 | 会话内跳过逃生口 | 课时头部常驻「跳过此节点」 | 已有同构 | 不搬 |
| #262 | 删「生成计划」中间步 | d5 已删 | 已有同构 | 不搬 |
| #263/#267 | 导航撤项/超载卡标签 | 无对应物/已有如实句 | 不同病 | 不搬 |
| #264 | 零节点空态分叉 | G21 | 确证 | 优先吸收 |
| #265 | 「已跳过 K 个」拆读数 | 分子分母都剔 skipped、零披露 ★★ | 确证全缺 | 改造后吸收 |
| #266 | 「约 N 分钟（估）」 | G21 | 确证 | 优先吸收 |
| #268 | 声明任务补取消 | G6 | 确证 | 优先吸收 |
| #269 | 结构图去图论读数 | 仍留「枢纽 Top10」「N 条边」★★ | 轻度 | 改造后吸收 |
| #270 | 定义审计移开发者面 | 「定义检查」列在两张概念表 ★★ | 确证 | 暂缓（需拍板） |
| #271 | 校验改行内即时 | InputNumber 改动即写，无保存钮 | 不同病 | 不搬 |
| #272 | 机器标识下屏 | o4 收大半；残余 slug 行/裸 door id/裸 algo ★★ | 残余 | 优先吸收 |
| #273 | 词表清零 + 词表机制 | G20 | 确证 | 优先吸收 |

## 4. 与既有裁决 / 铁律的冲突点（需用户裁决）

1. **G12 vs rs2 R-c**：rs2 Resolution 明文「未逐字落地、循环自证维持 Err」。
   G12 是放宽其中的子类（自落行、与定义无关的行）。与「实质守恒」通则
   不冲突（丢行不改 verdict 方向），但需改裁。
2. **G16 硬门 vs `CONTEXT.md:148` Growth**：缺口块「供它决定」。上硬门
   是执法档变更。
3. **#223 vs `CONTEXT.md:244-246` Known Names**：词条明文「不是学习者进度
   口径」，Avoid 列含「已教名单（暗示进度过滤）」。且 allo 课时内容是
   课程级落库，按进度生成会变成用户相关。三选一：维持 / 只改取材池 /
   全面对齐。
4. **#306/#307 vs #172 拒绝**：拒绝理由之一「上游无先例」已失效。但 allo
   T1 实测卸表不降思考（`t1-training-wheels-retest.md:110-112`），且 allo
   是单调用两表（上游拆 review + disposition 两次调用），19k→4k 的输出
   目标不可平移。建议改立 T2 测量实验而非直接搬。
5. **G19「挡不挡」**：上游 #224 A/B 的教训——机器裁决当阻断用会失败
   （「红是真缺口，修复动作空间缺失」）。铁律：检测面与处置面分离。
6. **「生长」主词**：allo 用户裁决保留「生长」为产品隐喻
   （`docs/tracker/learning-plain-language/map.md:19-22`），上游全清为
   「生成学习节点」。不搬替换词，只做同动作同名；但词典主力其实是
   「补充节点」（`zh:466,467,474,619`），裁决与现状已漂移。
7. **G23 vs SVG 画布波裁决**：不冲突。SVG 裁决管渲染端可机械保证的属性；
   引用块标签只改渲染端、不新增提示词面，同向。
8. **`CONTEXT.md:128` Ready**：「整批打回」措辞与 `:140` Sibling Non-supply
   已不一致，G15 落地时顺手同步。

## 5. 既有票面 / 记忆校正

- **rs8**：票面与记忆写「600s 缺省偏紧待议」，现行 `switches.rs:348` 缺省
  `None`（关）。产线自动补批无墙钟上界。
- **rs9**：票面 `status: open` 无 Resolution，从未开工（记忆「rs1–rs9 全
  落地」对 rs9 不成立）。票面引用的上游「#253 停止 = 同尝试回退落位」
  已被 #292 改写（补源只补 assumes，停止 = 可见失败，
  `LH/src-tauri/src/engine/node_growth/facade.rs:795-808`）；闸门重审时须
  按 v1.27 形态重读。
- **口径更正**：「誊写占 91% 思考 token」不成立。11-20 数据是 reasoning
  占输出 91%（`review-subtraction/map.md:16-19`），T1 已证明卸表不降思考。

## 6. 上游两处自身状态（防止照搬未落地的东西）

- **#245 概念面**：上游零落地提交（`git log --all | grep "#245"` 只命中审计
  自引）。HEAD 学习页头仍只有一句解释。
- **#242 失效缺口**：审计标 needs-triage，**上游未落地**（213 提交零 242
  字样；`LH/src/pages/courses/ui/courses-page.tsx:154,263` 仍只失效 lists；
  上游 R3 同样未修）。allo 侧的同病（G28）是独立核验的，不是照搬。
- **#246 B2 结算链非原子**：上游自己也没修，范围内无修复提交。

## 7. 未核实项与局限

- 全部结论来自静态读码，无真机复现。G4 死环的真实数据命中率、G11 的存量
  卡、G17 的撞名率都没有本仓读数。
- 多标签页场景（S6 同族：另一页开测静默取代在途回合）需真机验证 ★。
- A14–A17、B9、B10 只读了上游总纲，未逐条对码。
- 代理只读纪律：C、D 两个代理各自披露一次越界（把临时 diff 写进 `/tmp`
  / allo 根目录，均已删除）；主会话核验两仓 `git status` 干净。

## 8. 影响面复核勘误汇总（2026-11-29，施工前影响面调查后追加）

用户要求「仔细检查一下影响面」后，六组只读代理逐票调查 + 主会话读原文
核验。以下条目订正本报告 §0–§4 的失实之处；**原文保留在上，以本节为准**。
逐票细节见各票面末尾的「影响面复核订正」节。

### 8.1 前提被推翻（三张票重写）

| 条目 | 报告原说法 | 复核事实 | 证据 |
| --- | --- | --- | --- |
| §0-3、G12 | pg1 病历是上游 #315 的「自落行（提名名自身落行）」 | **term ≠ concept** 的循环自证：`{concept: 总水量, term: 一次冲煮中注入的全部水, source: 自教, ref: 总水量}`；同表 24 行另有 1 条伪已教；带死因重试后模型没改那一行。与 rs2 三个方向锚夹具机械同形，唯一可分差别是「该概念是否另有合法行」 | 原始档案 `run-1795744325191` 第 2/3 行，已抽成 `assets/sf13-pg1-batch1-provenance-fixture.json` |
| G6 | 已会声明「没有取消出口」 | 现状是**假取消**：取消端点只拒 `KIND_LESSON`，`basis_declare` 能在注册表层被置 cancelled，任务体不认 token 照跑到底 | `generation_tasks.rs:601`；`SVC:6049-6545` 零 token |
| sf10 前提 | 声明逐概念处理、可停在已完成概念 | 1–2 次 LLM + **单事务**（`SVC:6380-6504`，毫秒级），只能是整单零写入 | 同上 |
| G15 / sf17 | 终局可按 `problems.node` 拆分，开关兜底 | 批级意见 node 空串是评审契约的合法常态（`ADVICE_SCOPE_CLAUSE` `mod.rs:1071-1076`）；终局时 `review`/`rulings` 是循环体局部变量拿不到；级联无机械判据 → 降为读数先行 | 同左 |

### 8.2 设计订正

| 条目 | 订正 |
| --- | --- |
| G3 / sf5 | 「结构化通道其实已在」不准确：`details` 对 `Conflict(_)` 恒 `None`（`error.rs:244`），需新增变体，Display 须保持 `Conflict: {message}`。八个原因码只覆盖 67 个构造点里的 30 个，漏「已取消」18 处；两处 409 旁路不走 `errorMessage` |
| G10 / G11 / sf12 | `due_today` 子查询靠外层别名 `c` 关联，片段自带 `JOIN learning_courses c` 会遮蔽、每门课数到全用户的卡；`OBJECTIVE_KIND_SQL_LIST` 被教新 XP、题目管理、quiz 选题共用，不能原地改 |
| G4 / sf11 | clamp 先于逐节点取题过滤，混合课有 ≥15 个零题节点排前时同样 409；due 若并入「候选有题」则 `quiz_start` 短路、顺延写不进 |
| G13 / sf14 | 修法清单里不能写「移出本批」——是 t9 机械摘节点的触发词（`SVC:2893`），`fragment_verdict.rs:707` 有测试明禁；提示词条款改动按 u 波总约束必须挂开关、缺省 off |
| G14 / sf15 | 第二条消息（候选集为空）无近邻可带；「提名 concept_id」教练输出表达不了；近邻名进报告会影响早停指纹与点修守卫 |
| G17 / sf18 | 校验器红条不能降级——`validate_structure` 的两条修补调用点不消歧；只在生成门前消歧 |
| G19 / sf20 | 触发频率被低估：自动补批时新下游节点常与未学供给节点同在推荐集；承载用新结构 + `LearningGraphView` 新字段，TS 镜像手工维护 |
| G21 / sf22 | 「暂无可学的节点」**并不兜零节点**——零节点走 `DeclarationWindow`（`LearningGraphWorkspace.tsx:1102`），该键在 else 分支，只兜「全部已满足 / 全部被软闸挡」；另有「全部跳过」第三种情况（`satisfies = Completed ∨ Skipped`） |
| G20 / sf21 | 全词典闸会立刻抓到 A 类 29 对 + 待裁决「结算」族 17 对；须先清零再上闸；主词裁决与「不换隐喻」矛盾，撤回待裁决 |
| G21 / sf22 | 空态第三分叉的数据源应为 `blocked`（软闸），不是 sf20 的 gap |
| §4-1 | 「G12 放宽 rs2 R-c 的子类（自落行、与定义无关的行）」→ 实为「循环自证行作废，概念另有合法行才放行」 |
| §5 | rs8 票面 Resolution 早已如实记「缺省改关」，过时的只是会话记忆；sf23 撤销该项 |

### 8.3 名实订正

- **error-surface 闸不扫学习页**：`check-error-surface-contract.mjs` 只读探针
  自己的源文本；探针测的是 `/test/error-surface` 的会话错误卡夹具，且不在
  `check` 链。§2.1 G3、§三 Q 表里关于「新增错误卡会落入探针检查范围」的
  担心不成立。
- **allo 没有 `capture_logs` 与 `register_redact`**：日志测试范式是
  `capture_thread_logs()`（`tests.rs:16500-16525`）；`nomi-redact` 未接
  tracing 层。§2.1 G7 的验收写法按 sf9 订正节。
- **companion 桥写的是另一个库**（`companion/shared/memory.db`），不是学习库
  （§2.2 G8「桥必须留在事务外」结论不变，理由改为「回滚后 companion 已
  入账会双记」）。
- **节点级部分落位有三条不是两条**（§2.4 G15）：t9、门级兄弟剪枝、标题重复
  摘除（`mod.rs:320-345`），都不过滤铸名。
- **G16 口径**：「problems 不持久」准确说是正常打回路径不入 findings；末轮
  报告以字符串存在于动作簿 Failed 行与 `growth_failed` 事件。
- **金样机制**（§三 #303 行及 sf14/sf18 票面）：`LEARNING_UPDATE_GOLDEN` 只
  锁 5 份结构提示词，教练与评审提示词没有金样——「金样同步」对 sf14/sf18
  是空操作。
- **`0289797` 归属**：是 #273（sessionKindLabel 下沉），不是 #241。

### 8.4 顺带确证的既有缺陷（原 23 票未覆盖）

1. `declare_basis` 假取消（并入 sf10）。
2. 三条摘节点路径留孤儿铸名（并入 sf17 R-1）。
3. `progress.rs:160-161` 事务内经 pool 读时区（并入 sf7；测试池单连接下
   是否每次空等 30s 待核）。
4. 关闸臂两段式登记后、spawn 首次 poll 前被弃，任务永留 running（并入 sf8）。
5. `OBJECTIVE_KIND_SQL_LIST` 与种卡清单漂移：前者含 matching 不含 classify，
   后者相反，无 parity 测试（另记）。
6. 桥失败无补发通道——`xp.rs:159` 注释「由下次结算自然补偿」不成立；
   全仓零处 `set_companion_xp_sink` 测试（sf7 补）。
7. `NOMI_LEARNING_AUTO_REFILL_BUDGET_SECS` 未进
   `docs/reference/configuration.md`。

### 8.5 影响面调查的方法注记

- 本轮六组代理（前端 / 分因与词表 / 后端结算任务 / 检测 / 评审链核心 /
  提示词结构 DTO）均未落盘（任务书明令禁止）；主会话对将进票面的结论逐条
  读原文核验，并读了 pg1 病历的原始回包。
- **23 张票零迁移**（逐一确认）：sf11 新事件形态落在无 CHECK 的 `kind`
  列；sf16 复用 findings 表的 `field` 约定；其余不触碰 schema。

### 8.6 前端组（sf1–sf4 / sf6 / sf22）要点

- **sf6 令牌按票面写法会重拉风暴**：每张复习卡评级 / 跳过 / 归档 / 删除后
  都会 `load()`（`useReviewSession.ts:80/98/121/145/175`）——「`load()`
  成功即自增」会让常驻的题目管理每卡重拉。改为写点显式 bump。
- **sf2 的错误态必须是 state 分支**：`RouteErrorFallback`
  （`RouteErrorBoundary.tsx:83/:100-105`）把原始 `error.message` 与
  `error.stack` 直出，违反 o1。
- **sf1 关闭后需要迟到守卫**，且不能用永久 disposed 旗——
  `useQuizSession.ts:300-303` 是「挂载即 start、卸载即 close」，StrictMode
  双挂载为 start → close → start。后端断连 DB 零副作用（唯一写库在 LLM 循环
  之后），但 LLM 成本照付。
- **sf3 R-d 删除**（重挂后 `structure` 本来就是 null；唯一生效场景是语言
  切换重取失败，会把有效结构图清成错误态）；R-c 漏了 `declareBasis` 与
  `grow` 完成后 `onRefresh()` 两条迟到路径。重挂面核查通过：工作区 7 处
  订阅 cleanup 全齐、6 处挂载请求已按课程 id 重建。
- **sf4 R-c 单轮询器本波不做**：会把结构读数与 Pill watch 从 5s 改到 2s，
  35 分钟封顶是消费方语义。
- **闸门实况**：`check:theme` 只校验 `DisplaySettings/presets/*.css`；
  `check:button-layout` 是运行时 Edge 矩阵且不在 `check` 链；实际管到新
  错误面的是单测 `errorSurface.test.ts`（`:184-188` 键集一致、`:193-235`
  扫学习域源面禁式）。
- **学习页测试面**：54 个文件（29 `.test.ts` + 25 `.test.tsx`）约 510 例；
  `index.tsx`（654 行）零直接测试。
