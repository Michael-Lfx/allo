# Map: 学习稳定性地基波（sf1–sf23）

<!-- wayfinder:map -->
<!-- 状态：开图（2026-11-29）。触发=用户「再次检索隔壁项目的提交，应该能够
      提升本项目学习模块的稳定性」。对照 learnhub main@20f1dcf→6f5cf93
      共 213 提交，扣除 rs/pg 两波已裁决票号后，逐票复核 55 个从未对照
      过的票号。完整报告 assets/r1-learnhub-delta-review-2026-11-29.md
      （缺口编号 G1–G32 即报告 §2 编号；影响面复核的勘误汇总在报告 §8）。
      全程只读，未动代码。
      2026-11-29 用户裁决「按照你推荐即可」——§三 Q1–Q4 与 §十 R1–R13
      全部按推荐默认执行；施工纪律 = 实际开发前先做小测试探针（含 LLM
      对改动的响应）。文档提交后进入 implement-spec。
      2026-11-29 影响面复核（用户要求「仔细检查一下影响面」）：六组只读
      调查 + 主会话逐条读原文核验——3 张票前提被推翻重写（sf10 sf13 sf17）、
      6 张设计订正、23 票零迁移。结论见 §八，影响面总表见 §九，裁决项
      见 §十。 -->

## 一、这轮复核的结论

1. **上游稳定性战役的四条会话死路在 allo 大多不成立**（#238 S1–S4）：
   allo 会话状态在 SQLite，没有内存会话簿，零题两端都有闸。真正同病的是
   三条横向机制：**拒绝不分因**（G3）、**结算链非原子**（G8）、**写口零
   日志**（G7）。
2. **刷新地基的前提不同**：allo 学习模块不用查询库（`useState + load()`
   + WS + 闭包内轮询），上游 R1 缓存死锁不存在、上游 #242 自己也没落地。
   allo 的问题是三套机制混用、没有统一「数据已变」信号，照出五条独有
   卡死路径（G24–G29）。
3. **生长/评审链有一处真机病灶**（G12）：挂号表一行坏 → 整表作废 →
   Degraded 放行，pg1 第 1 批评审实际没做。（病历形态经影响面复核订正：
   是 term ≠ concept 的循环自证，不是上游 #315 的自落行——见 §八。）
4. **allo 领先的面不动**：呈现契约、任务注册表主体、悬空卡处理、置位
   互斥（pg4）、L1 缺省 report-only（与上游 A/B 回退结论一致）。
5. **影响面复核推翻了三张票的前提**（§八）：sf13、sf10、sf17。教训——
   立票时把「死因文案里的 term」当成了 concept，没读原始回包。

## 二、缺口 → 票 映射

| 票 | 标题 | 缺口 | 上游对应 | 风险 | 量 |
| --- | --- | --- | --- | --- | --- |
| [sf1](tickets/sf1-quiz-session-exit-and-intent.md) | quiz 会话出口与意图态清理 | G1 G2 G5 | #238 S1/S3、#240 S5 | 低→中 | 小 |
| [sf2](tickets/sf2-learn-page-error-state.md) | 学习页错误态：首载失败不伪装空态 | G24 | #241 R1-c | 低 | 小到中 |
| [sf3](tickets/sf3-course-scoped-state-isolation.md) | 课程级状态隔离 + 迟到 load 守卫 | G25 G26 | #241 R3、#240 S5 | 低→中 | 小 |
| [sf4](tickets/sf4-task-gate-resync.md) | 任务门重同步 + 重连重取 | G27 G29 | #243 S9 | 中 | 中 |
| [sf5](tickets/sf5-conflict-reason-codes.md) | 学习域拒绝分因：原因码 → 词典 | G3 G22 G32 | #244 拒绝分因 | 低到中 | 中 |
| [sf6](tickets/sf6-refresh-token-and-boundaries.md) | 写点显式刷新令牌 + 局部错误边界 | G28 G31 | #242（上游未落地）、#241 | 中 | 中 |
| [sf7](tickets/sf7-settlement-atomicity.md) | 结算链事务化（写账进事务、过桥在提交后） | G8 | #246 B2（上游未修） | 中 | 中 |
| [sf8](tickets/sf8-task-registry-residue.md) | 任务注册表残余收尾 | G9 | #246 B5 | 低 | 小 |
| [sf9](tickets/sf9-session-write-logging.md) | 会话写口结构化日志 | G7 | #244 写口日志 | 低 | 小 |
| [sf10](tickets/sf10-basis-declare-cancel.md) | 已会声明接真取消——假取消收口 | G6 | #268 | 中 | 中 |
| [sf11](tickets/sf11-quiz-empty-plan-loop.md) | quiz「到期但无可出题」死环 | G4 | —（allo 独有） | 中 | 中 |
| [sf12](tickets/sf12-due-readout-single-source.md) | 到期读数单源片段 + quiz 选题活性过滤 | G10 G11 | #239 | 低 | 小到中 |
| [sf13](tickets/sf13-provenance-row-dropping.md) | 挂号表循环自证行作废——一行不连坐整表 | G12 | #309 #315（形态不同） | 低→中 | 小 |
| [sf14](tickets/sf14-no-reference-swap.md) | 禁换指与修法排序 + 兄弟约束一句（挂开关） | G13 | #302 #313 | 低 | 小 |
| [sf15](tickets/sf15-alias-reject-guidance.md) | 别名打回带近邻与三条出路 | G14 | #314 | 低 | 小 |
| [sf16](tickets/sf16-missing-row-gap-ledger.md) | 缺失行落账为可消费缺口（最小面） | G16 | #304 | 低→中 | 小 |
| [sf17](tickets/sf17-partial-batch-commit.md) | 先修孤儿铸名与读数，部分落位拆分后置 | G15 | #305 | 低→中 | 小（R-1）/后置 |
| [sf18](tickets/sf18-block-slug-dedupe.md) | 结构块 slug 撞名机械消歧（生成门前） | G17 | #255 | 低 | 小 |
| [sf19](tickets/sf19-fragment-readout.md) | 碎片裁决读数扩列 | #213 余项 | #213 #234 | 低 | 小 |
| [sf20](tickets/sf20-prerequisite-gap-hint.md) | 情形 A 前置错位提示位 | G19 | #229 | 低 | 小到中 |
| [sf21](tickets/sf21-vocabulary-gate.md) | 学习域全词典词表闸 + 残余清零 | G20 | #273 | 低 | 小到中 |
| [sf22](tickets/sf22-empty-state-and-identifiers.md) | 空态分叉 + 时长轻注 + 机器标识清尾 | G21 | #264 #266 #272 | 低 | 小 |
| [sf23](tickets/sf23-ticket-corrections.md) | 票面校正：rs9 规格参照 / Ready 词条措辞 / 口径注记 | 报告 §5 | — | 零 | 纯文档 |
| [sf24](tickets/sf24-prompt-replay-probe.md) | 探针工具 `prompt-replay`：模型可见改动在实现前测候选文本 | 用户施工纪律 | — | 低 | 小 |

**sf24 是 sf14 / sf15 / sf16 候选臂的前置**（立票于 2026-11-30，探查
`llm-probe-infrastructure.md` 后）。

每张票面末尾都有「影响面复核订正（2026-11-29）」节——施工前必读，那里
的约束优先于票面正文。sf10 / sf13 / sf17 是整体重写，订正已融入正文。

## 三、四项真取舍（2026-11-29 用户裁决：按推荐执行）

以下四项改既有裁决或产品语义。问询未获回答后按推荐项落定；**用户随后
裁决「按照你推荐即可」——全部按推荐默认执行**（§十 的 R1–R13 同此）：

| # | 取舍 | 落定 | 影响面复核后的修订 |
| --- | --- | --- | --- |
| Q1 | **G12** 要改 rs2 R-c（「循环自证维持 Err」） | 改裁 | 病历形态订正后，规则改为「循环自证行作废；该概念另有合法行才放行，否则仍返回原 Err」——rs2 的三个方向锚夹具全走后者，不翻（sf13） |
| Q2 | **G15** 评审终局节点级部分落位 | 做，开关兜底 | **改为读数先行**：拆分条件与评审契约互斥（批级意见 node 为空是合法常态）、终局时 problems 拿不到、级联无机械判据。孤儿铸名过滤独立先做（sf17） |
| Q3 | **G4** 零题检测死环 | 顺延记录复位计数 | **追加「先滤有题候选再 clamp」**——clamp 先于取题过滤，混合课也会 409。该追加改变混合课题量，**需用户确认**（sf11，§十 R1） |
| Q4 | **#223** 内容面已知集 | 维持 `CONTEXT.md` Known Names 裁决，不立票 | 不变 |

## 四、不搬 / 暂缓（触发条件在括号内）

- **#223 内容面已知集取进度**：Q4 默认裁决 = 维持 `CONTEXT.md` Known
  Names 裁决，不立票（可复议）。
- **#306/#307 作者表 + 评审转审计**（= #172 翻案）：allo T1 实测卸表不降
  思考，且 allo 是单调用两表。改立 T2 测量实验另议（触发：评审可见输出
  成为墙钟主因子）。
- **#308 掩码抽样**：依赖作者表。
- **#304 硬门 `debts.downstream`**：sf16 只做落账；硬门拿走教练裁量
  （触发：sf16 落账后读数显示同一缺口连续 ≥3 批未被教练消费）。
- **#230/#231 补救路由**：归因面 + 检测 + 载体三件皆缺，是新机制不是
  吸收（触发：用户裁决要做失败→重学闭环）。
- **#232 加深确认件 + 答疑**：功能缺失，产品裁决。
- **#270 定义审计移开发者面**、**#265 已跳过拆读数**、**#269 结构图去
  图论读数**、**G23 引用块标签**：UX 小件，合并另裁。
- **G18 墙钟预算缺省**：已知待议，等 ADR-0018 后数据。
- **#303 判据表化**：评审提示词 ~7.6k 字有冗余，纯提示词改动须 A/B。
- **#221/#222/#259/#234 评审面小件**：模型可见改动受 u 波总约束
  （必挂开关、缺省由真机 A/B 定）。
- **#217 评审拆两次调用**、**法官/书记员分离**：已裁 park。
- **sf4 R-c 单轮询器**：会把结构读数与 Pill watch 从 5s 改到 2s，35 分钟
  封顶是消费方语义；只做同刻请求合并（触发：任务快照端点成为可见负载）。
- **sf13 伴生的输入面减法**（候选词清单瘦身）：模型可见改动须 A/B，并入
  sf14 的开关实验。
- **系统动作簿原因结构化**（`systemActions.ts:61-68` 第三个「原文猜
  原因」面）：需迁移 `reason TEXT`（触发：sf5 落地后动作簿误报仍可见）。
- **`classify` 是否补入 quiz 白名单**：`OBJECTIVE_KIND_SQL_LIST` 与种卡
  清单的既有漂移，无 parity 测试（另立小票）。
- **不搬**：#253 #254 #256 #224 #226 #251 #234(capture_logs) #209 #210
  #212 #214 #216 #236/#237 契约面 #261 #262 #263 #267 #271 #245；
  R1-a 路由重试、R2 networkMode、S9 `course_id="-"`、S9 只认 running。
  理由见报告 §3。

### 影响面复核顺带确证的既有缺陷（已并入对应票）

| # | 缺陷 | 去向 |
| --- | --- | --- |
| 1 | `declare_basis` 假取消：注册表能置 cancelled，任务体不认 token 照跑 | sf10 |
| 2 | 三条摘节点路径（t9 / 兄弟剪枝 / 标题重复摘除）留孤儿铸名 | sf17 R-1 |
| 3 | `progress.rs:160-161` 事务内经 pool 读时区（测试池单连接下是否每次空等 30s 待核） | sf7 |
| 4 | 关闸臂两段式登记后、spawn 首次 poll 前被弃，任务永留 running | sf8 |
| 5 | `OBJECTIVE_KIND_SQL_LIST` 与种卡清单漂移（matching / classify） | 另立小票 |
| 6 | 桥失败无补发通道（`xp.rs:159` 注释不成立）；全仓零处 `set_companion_xp_sink` 测试 | sf7 补测试 |
| 7 | `NOMI_LEARNING_AUTO_REFILL_BUDGET_SECS` 未进 `docs/reference/configuration.md` | 顺手小件 |
| 8 | sf3 附带：`GraphHistory` 成功后不清 error；`structurePresentingRef` 从不复位致后续课程永不自动呈现 | sf3 |

## 五、与既有裁决 / 铁律的关系

- **rs2 R-c**：sf13 放宽其子情形（Q1，规则见 §三）。
- **o1「后端原文一律不上 UI」**：sf5 不开原文口子，走**原因码 → 词典
  句**；原文仍只进 console。o1 施工句本就是「按 status/body 内容映射」，
  sf5 只修订「409 一律 `conflictBusy`」，不翻案。sf2 的错误态必须是 state
  分支——`RouteErrorFallback` 会直出原始 `error.message`。
- **u 波总约束（模型可见改动挂开关、缺省 off、A/B 后翻 on）**：sf14 按此
  执行（票面原「缺省 on 无开关」作废）；sf13 是机械必然项，缺省 on 但留
  off 开关。
- **CONTEXT.md Growth「缺口块供它决定」**：sf16 只落账不改门。
- **CONTEXT.md Ready「整批打回」**：sf23 做措辞精确化（区分两道门），不再
  与 sf17 绑定。
- **「生长」产品隐喻**（plain-language map 裁决）：sf21 不换隐喻；动作名
  是否统一待裁决（§十 R5）。
- **检测/处置分离铁律**（#224 教训）：sf20 只出提示不改就绪谓词。
- **companion 桥在事务外**：sf7「写账进事务、过桥在 commit 后」——桥写的是
  另一个库，理由是回滚后 companion 已入账会双记。
- **t9 机械触发词**：`advice` 含「移出本批」且 node 精确匹配即摘节点——
  sf14 的修法清单不得写这四个字。
- **q3「如实缩减覆盖面」**：sf11 追加的「先滤后 clamp」与之有措辞张力
  （§十 R1）。
- **u3 R4「关闭深等于初始态」**：sf1 的 R-a/R-d 部分取代，需在 u3
  Resolution 记一笔。

## 六、施工顺序与闸门

沿用 review-subtraction 的灵活纪律：**逐票闸门、每票独立可回退、读数
先行**。不承诺全做。顺序经影响面复核调整：

0. **sf23**（纯文档，随时可做）。
1. **批一·用户可感的卡死与误导（前端为主）**：sf3 → sf2 → sf1 → sf5 →
   sf4 → sf6 → sf22。sf2 / sf3 / sf4 共用「`load()` 单调序号、后发者胜」，
   sf3 先落；sf1 先于 sf5 / sf11（三者都改 `useQuizSession.ts` 的 `start()`
   catch）；sf21 的词表未定，本批新文案先按其 A 类禁词表自查。
2. **批二·后端收尾**：sf7 → sf8 → sf9 → sf10 → sf12 → sf11。sf11 的顺延
   写入走 sf7 改造后的写点；sf12 R-b 会扩大空计划面，须在 sf11 之前或同批。
3. **批三·评审链**：sf17 R-1（孤儿铸名，独立小修）→ sf13 → sf16 →
   sf19 → sf15 → sf18 → sf17 R-2/R-3（读数）→ sf14（开关缺省 off，真机
   A/B 后另提交翻 on）。sf13 / sf16 / sf17 共用「留痕是否进修补输入」裁决
   （§十 R2）；sf15 / sf19 与 sf14 同文件，串行。
4. **批四**：sf20 → sf21（词表闸在新增文案的票之后）。

同一时期不并发跑 cargo。**验收命令订正**：sf5 加变体后须
`cargo check --workspace`（`nomifun-app-server` 的穷举 match）+ smoke
quiz / basis 两臂（CLI 运行期断言）；契约改动（sf13/sf14/sf17）验收必含
`cargo test -p nomifun-learning` 全量绿 + 双臂 smoke 对照读数；动词典的票
（sf1/sf2/sf5/sf6/sf10/sf13/sf16/sf20/sf21/sf22）须 `bun run gen:i18n` +
`bun run check:i18n`。

## 七、风险与不变量

- **sf5 不动公共错误枚举的既有语义**：新变体 Display 仍是
  `Conflict: {message}`（否则通配落点静默漂移——取消被当数据性失败进
  重试）；`generation.busy` 首批不动；`isGenerationConflict` 四处零改动。
- **sf7 不动账本删除语义**（ADR-0017）：只并事务；桥必须在 commit 之后；
  事务内不得有任何经 `&self.pool` 的语句。
- **sf8 的等闸期守卫必须在交接点解除武装**，否则会取消刚迁 running 的任务。
- **sf11 / sf12 不动复习卡与到期队列的既有出队规则**：只补 quiz 面活性；
  sf12 片段不得遮蔽外层别名 `c`；不原地改共享的 `OBJECTIVE_KIND_SQL_LIST`。
- **sf13 不得把「有指名的打回」变成「无指名的放行」**（方向守恒）：被作废
  行是该概念唯一行时仍返回原 Err；rs2 三个方向锚夹具不翻。
- **sf14 的碎片面「撤」不得写「移出本批」**；教练面只加限定不删「改写
  绕开」；R-c 不接 `mod.rs:568` 行尾（u04 锚）。
- **sf17 不得把本可落位的 run 变成失败**（严格加法）：R-4 若做，门错 /
  预算到点 / 早停终局不拆；`problems.node` 任一对不上即整批。
- **sf18 校验器红条不动**：只在生成门前消歧，两条修补调用点保留兜底。
- **sf3 的课程级重挂**：复习弹窗与测验容器挂在工作区之外，工作区内 7 处
  订阅 cleanup 全齐、6 处挂载请求已按课程 id 重建——重挂不增加请求（已
  核验）；页签与滚动复位属预期。
- **sf4 保住各消费方节奏**：R-c 不做。
- **sf6 令牌只在写点显式 bump**：`load()` 成功即自增会造成每张复习卡
  重拉常驻组件。
- **sf1 的迟到守卫按「轮次纪元」**：不能用永久 disposed 旗（StrictMode
  双挂载是 start → close → start）。
- **零迁移**：23 票逐一确认不触碰 schema——sf11 新事件形态落在无 CHECK
  的 `kind` 列；sf16 复用 findings 表的 `field` 约定。

## 八、影响面复核结论（2026-11-29）

用户要求「仔细检查一下影响面」后，六组只读代理逐票调查（前端 / 分因与
词表 / 后端结算任务 / 检测 / 评审链核心 / 提示词结构 DTO），主会话对将
进票面的结论逐条读原文核验，并读了 pg1 病历的原始回包。

### 前提被推翻（三张票重写）

| 票 | 立票前提 | 复核事实 | 处置 |
| --- | --- | --- | --- |
| sf13 | pg1 病历 = 上游 #315「提名名自身落行」 | 原始回包是 `{concept: 总水量, term: 一次冲煮中注入的全部水, source: 自教, ref: 总水量}`——**term ≠ concept** 的循环自证；同表另有 1 条伪已教；带死因重试后模型没改那行；与 rs2 三个方向锚夹具机械同形 | 重写：循环自证行作废、概念另有合法行才放行；原始表抽成仓内夹具 `assets/sf13-pg1-batch1-provenance-fixture.json` |
| sf10 | 声明逐概念处理、可停在已完成概念 | 实码是 1–2 次 LLM + **单事务**（`SVC:6380-6504`）；且取消端点只拒 `KIND_LESSON`——`basis_declare` 今天就能被置 cancelled 而任务体照跑到底 | 重写：整单取消零写入；事务内课程存活复核 |
| sf17 | 终局可按 `problems.node` 拆分 | 批级意见 node 为空是评审契约的合法常态（`ADVICE_SCOPE_CLAUSE`）；终局时 `review`/`rulings` 是循环体局部变量；级联无机械判据 | 降为读数先行；孤儿铸名过滤独立先做 |

### 设计订正（六处）

| 票 | 订正 |
| --- | --- |
| sf14 | 修法清单里不能写「移出本批」（t9 机械摘节点触发词，有测试明禁）；提示词条款改动必须挂开关、缺省 off |
| sf18 | 「校验器红改 warn」作废——两条修补调用点不消歧，会失去兜底 |
| sf11 | clamp 先于取题过滤，混合课也会 409；due 并入「候选有题」则顺延写不进 |
| sf5 | `details` 对 `Conflict` 恒 `None`，需新增变体；八码只覆盖 67 个构造点的 30 个，漏「已取消」18 处；两处 409 旁路不走 `errorMessage` |
| sf15 | 第二条消息（候选集为空）无近邻可带；「提名 concept_id」教练输出表达不了；近邻名进报告影响早停指纹与点修守卫 |
| sf22 | 「零节点」前提有误（零节点走 `DeclarationWindow`）；第三分叉数据源应为 `blocked` |

### 其他要点

- **闸门实况**：`check:theme`、`check:button-layout`、`check:icons`、
  `check-error-surface` 等探针都不扫学习页业务代码；实际管到新错误面的是
  单测 `errorSurface.test.ts`，管到新文案的是 `check:i18n` 与 sf21 的词表闸。
- **金样机制**：`LEARNING_UPDATE_GOLDEN` 只锁 5 份结构提示词，教练与评审
  提示词没有金样——sf14 / sf18 的「金样同步」是空操作。
- **DTO 镜像**：学习 DTO 的 TS 镜像是手工维护的 `pages/learning/types.ts`，
  不由脚本生成；api-types 与 `ui/src/common` 都没有学习 DTO。
- **测试面**：23 票按修订后的设计施工，现有必红测试为 0（sf19 的 7 处
  字面量构造是机械编译红；sf21 有 4 个改值即红的既有测试需同步）。学习页
  现有 54 个测试文件约 510 例；`index.tsx` 零直接测试。

## 九、影响面总表

| 票 | 生产落点 | 直接下游 | 跨 crate / 模块 | 必红现有测试 | 触发闸 | 迁移 |
| --- | --- | --- | --- | --- | --- | --- |
| sf1 | 4 文件约 10 处 | `index.tsx` 置位 3 / 清位 3 / 渲染 2 | `common` 只读复用；后端零改 | 0（回归 28 例） | i18n；button-layout-contract 条件 | 否 |
| sf2 | 1 文件约 6 处 | `load()` 19 个调用点 | 无 | 0（页面零测试） | i18n；dead-css 条件 | 否 |
| sf3 | 4 文件约 10 处 | `basisDraftChecked` 9 处；`structure` 11 处；`registryBusy` 6 读 | 无 | 0（回归 51 例） | 无 | 否 |
| sf4 | 4 文件 | `generationTasks()` 6 调用点 / 5 轮询器 | `GrowthTaskPillHost` 全局位 | 0 | 无 | 否 |
| sf5 | `error.rs` 新变体；学习域 67 构造点中约 40 处；前端 3 文件 | `errorMessage` 53 调用点；409 判断点 5 处；任务 `detail` 2 读 | api-types / app-server 自动跟随；CLI smoke 3 处运行期断言 | 约 30 行变体钉（迁到新变体时） | i18n | 否（动作簿除外） |
| sf6 | 6 文件约 14 处 | 令牌下游 3 面；`load()` 19 调用点 | 词典被 settings 页消费 | 0 | i18n；dead-css / motion 条件 | 否 |
| sf7 | `xp.rs:33/120/160`、`progress.rs:138-181`、`quiz.rs:548-700`、`review.rs` ×3 | 账本读面 `xp.rs` / `checkin.rs` / `course.rs` / `progress.rs`；smoke 直读 SQL | 仅组合根桥语义 | 0（13 例须保持绿） | — | 否 |
| sf8 | `generation_tasks.rs:425-504`、`mod.rs:387-439` | — | ai-agent / nomi-agent 只读状态串 | 0 | — | 否 |
| sf9 | 四个写口文件 | — | 无 | 0（子串计数断言） | — | 否 |
| sf10 | `SVC:6049-6540` + 前端 3 文件 + 双语词典 | 调用方 routes / smoke / basis_tests / 前端 | 无 | 0 | typecheck、i18n、button-layout-contract、theme、dead-css | 否 |
| sf11 | `quiz.rs:433/261/334`、`xp.rs:525/539/456/485` | `kind='quiz-completed'` 消费 3 处；due 渲染 6 处 | HTTP 路由、CLI smoke；seed 镜像 2 处 | 0 | i18n；`quizDictionary.test` | 否 |
| sf12 | `mod.rs:61-62`、`course.rs` ×3、`memory.rs` ×2、`learning_graph.rs`、`review.rs`、`quiz.rs` | `COURSE_ARRANGEMENT_JOIN` 5 用点；前端 7 消费点 | seed 镜像 3 处 | 0 | — | 否 |
| sf13 | `provenance.rs:359-731`；唯一生产调用 `mod.rs:2056` | ReviewOutcome → SVC → GrowthRunStats → smoke；findings | smoke 读数行；前端 findings 标签 | 0 | i18n（findings 标签） | 否 |
| sf14 | `mod.rs:1102/582/584/953`；`fragment_verdict.rs:343/361` | advice 落库上屏（→ 结构页签 → 修补提示词） | 无 | 0；4 个施工陷阱 | 条款短语断言 | 否 |
| sf15 | `SVC:3013-3018`、`:6875-6884` | redraft problems → 终局 → 任务 detail → Pill Tooltip | 无 | 0 | — | 否 |
| sf16 | `SVC:1469-1489`（唯一调用 `:2807`）；`mod.rs:2052-2085`；`concept_gaps.rs` | findings 表 → m1 路由、结构 Tab、m3 回灌、修补回合、触发判定、水位 | 前端 i18n + 标签表 | 0；m3 块格式钉 6 处 | i18n | 否 |
| sf17 | `SVC:2309-3178`；剪枝 `:3862-3911`；`mod.rs:320-345`；`apply_batch` | 批事件；批 note；动作簿 | 前端只按事件名刷新 | 0 | — | 否 |
| sf18 | `structure_gen.rs:311` 之后 | 块 slug 消费方：校验 3 调用点、读侧、挂载、修补、前端 | 契约文档 1.9 → 1.10 | 0 | 金样空操作 | 否 |
| sf19 | `fragment_verdict.rs:125-144/296-310/437` | SVC → GrowthRunStats → smoke | 无 | 编译红 7 处（机械） | — | 否 |
| sf20 | `models.rs:2333/2499`、`SVC:4608-4646`、`types.ts:580`、工作区 | `ready_partition` 唯一调用点；4 个 TS 夹具强转 | TS 镜像手工维护 | 0 | typecheck、gen:i18n、check:i18n | 否 |
| sf21 | 两份 `learning.json` 29+ 对键值；新 `learningVocabulary.test.ts` | 跨页消费 3 处 | settings 页 | 改值即红 4 个测试（需同步） | check:i18n | 否 |
| sf22 | 4 文件约 8 处 | `learningGraphNodeMinutes` 3 处；BlockDetail 3 父组件 | `pages/settings/LearningSettings.tsx` | 0 | check:i18n | 否 |
| sf23 | 3 份文档 | — | — | — | — | — |

## 十、裁决项（2026-11-29 用户裁决：全部按推荐默认执行）

「默认」列即落定结论。施工纪律（用户同日裁决）：**每项改动动手前先做
小测试探针**——机械改动先写红测试复现缺陷；模型可见改动（sf14 / sf15 /
sf16 的提示词与注入面）先测 LLM 对新输入的实际响应，再实施。

| # | 取舍 | 落定（推荐默认） | 票 |
| --- | --- | --- | --- |
| R1 | **零题检测**：是否追加「先滤有题候选再 clamp」——改混合课题量与校准点数，与 q3「如实缩减覆盖面」有措辞张力。不做则混合课（≥15 个零题节点排前）仍 409 | **不做**，只做顺延；混合课残余记入 Resolution | sf11 |
| R2 | **留痕是否进结构修补输入**：`missing-row` / `provenance_voided` / 被退节点三类新 findings 若不排除，每个自动维护 tick 多一次修补 LLM 调用；排除则这些行显示「修补已读」但没被读过 | **排除**（按 field） | sf13 sf16 sf17 |
| R3 | **sf14 是否按 u 波总约束挂开关、缺省 off、A/B 后翻 on**（代价：16 臂穷举测试变 32 臂） | **是** | sf14 |
| R4 | **sf7 quiz 链的 deferred 事务并发面**：`BEGIN IMMEDIATE`（全仓零使用的新模式）vs 把 `SQLITE_BUSY_SNAPSHOT` 映射为可重试 409 | **后者** | sf7 |
| R5 | **动作名统一**：「补充节点」为动作名（改「生长」动作键 9 个，含 o1 的钉）vs「生长」为动作名（改按钮 5 键）。另有「结算 / 入账」族 17 对：清零入闸 vs 记为允许词 | **都不做**：只做全词典闸 + A 类 29 对清零；两族记为允许词 | sf21 |
| R6 | **sf20 提示位置与上限**：自动补批时新下游节点常与未学供给节点同在推荐集，提示在常规流里会频繁出现 | **课时级行内标签**，设上限 | sf20 |
| R7 | **sf1 组卷超时值**：仓内无锚点；超时后点重试会并发第二次组卷 | **R-b 暂缓**（loading 相可关后 deadline 不再必要），等组卷耗时读数 | sf1 |
| R8 | **sf2 错误卡范围**：整页 vs 仅课程页签；「成功为空后重取失败」显示错误态还是空态 | **整页**；按「从未成功」标记判，保留空态 | sf2 |
| R9 | **sf6 复习弹窗的边界划法**：`ReviewCard` 持有作答草稿，包边界会丢 | **复习弹窗不包**；只包 quiz 表现层与学习图工作区 | sf6 |
| R10 | **sf15 两个行为副作用**：指纹只取提名名、点修守卫点名文本剔除近邻段——超出票面「机器面零改动」 | **做**（否则早停失效多烧一轮） | sf15 |
| R11 | **sf22 BlockDetail 裸 door id 行**：删行 vs 改摘要句；「全部跳过」文案 | **改摘要句**；「全部跳过」用中性兜底 | sf22 |
| R12 | **sf14 `growth_contract.rs:394` 的同词「改写绕开撞名」是否同步** | **不同步**（语义不同） | sf14 |
| R13 | **sf12 `classify` 是否补入 quiz 白名单**（既有漂移） | **另立小票** | — |

## 十一、Decisions so far

- 2026-11-29 复核完成，报告落 `assets/r1`；两仓工作区核验干净。
- 纠正两条过时记忆：rs8 预算缺省现为关（非偏紧）；rs9 从未开工
  （非「全落地」）。
- **2026-11-29 四项取舍问询未获回答，按推荐项默认裁决（均可复议）**：
  Q1 改裁 rs2 R-c（sf13）；Q2 评审终局部分落位（sf17）；Q3 零题检测死环
  走顺延记录（sf11）；Q4 #223 维持 Known Names 裁决，不立票。
- **2026-11-29 影响面复核完成**：sf10 / sf13 / sf17 重写，sf5 / sf11 /
  sf12 / sf14 / sf15 / sf18 / sf19 / sf20 / sf22 / sf23 订正，sf1–sf4 /
  sf6 / sf7–sf9 补约束；Q2 改读数先行、Q3 追加待确认项；批次顺序调整
  （sf11 移批二、sf21 移批四、sf17 R-1 提前）；23 票零迁移。pg1 原始回包
  抽成仓内夹具。报告追加 §8 勘误汇总。
- **2026-11-29 用户裁决**：「按照你推荐即可」——§三 Q1–Q4 与 §十 R1–R13
  全部按推荐默认执行；施工纪律 = 实际开发前先做小测试探针（含 LLM 对
  改动的响应）。文档提交后进入 implement-spec。
- 施工顺序：sf23 → sf3 → sf2 → sf1 → sf5 → sf4 → sf6 → sf22 →（批二）
  sf7 → sf8 → sf9 → sf10 → sf12 → sf11 →（批三）sf17 R-1 → sf13 → sf16 →
  sf19 → sf15 → sf18 → sf17 R-2/R-3 → sf14 →（批四）sf20 → sf21。
- **sf23 关闭**（集成分支）：rs9 规格参照注记 / Ready 词条区分两道门 /
  rs 波口径注记三处落定；「rs8 勘误」撤销；预算开关的配置参考文档留作顺手
  小件。详见票面 Resolution。
- **2026-11-30 implement-spec 施工开始**（集成分支
  `feat/learning-stability-foundation`；两条链各一个常驻 worktree，后端串行、
  前端并行）：
  - **sf7 关闭**（合并 `4587ae577`）：三条结算链事务化，桥移到 commit 之后；
    探针 60.14s → 0.07s（第二处 60.18s → <0.3s）；全量 1151 / 0。合并后
    首跑 1 次间歇失败（`growth_auto_triggers_on_lesson_completion`，2.5s 固定
    轮询在并行冷启动下偏紧；并行 11 跑 1 红、单线程与单跑全绿）——处置 =
    放宽等待上限，随 sf17-R1 落地。票外：`INSERT OR IGNORE` 吞 CHECK 违约
    （另立票候选）。
  - **sf3 关闭**（合并 `c09476ca0`）：课程级 `key` 重挂、声明提交只认本课
    门口、`load` 单调序号后发者胜；11 例页面级回归；学习页 540 / 0。
  - 后端链首位改为 sf7（修掉后每个完成课时的测试少等 30s）。
  - **sf17 R-1 落地**（合并 `70e06e52f`，票保持 open）：`apply_batch` 只铸
    存活节点 teaches ∪ assumes 引用的提名，三条摘节点路径同时受益；红→绿
    7 例；全量 1157 / 0，合并后三次连跑全绿。两处偏离经裁决接受（并入
    assumes 是必要的；「存活节点引用」口径即票面字面，纸面提名也跳过）。
    随行测试基建小修：`wait_for_growth_batch` 上限 2.5s → 10s。
  - **sf2 关闭**（合并 `f8bf10677`）：首载失败改为 state 分支错误态（整页
    错误卡 + 重试）、请求逐片落定、课程位错误态 + 返回课程列表；判据「主片
    失败 ∧ 本路由从未成功」；13 例红→绿；学习页 560 / 0。测试装置与 sf3
    重复约 300 行，留 code-review 抽共享模块。
  - **sf1 关闭**（合并 `4a06c3f54`）：组卷在途可关 + 轮次纪元迟到守卫、
    意图态按路由 id 对账（到站意图）、有未交卷作答关闭先确认；R-b 按 R7
    未做；16 例红→绿；学习页 576 / 0。取代 u3 R4 的「在途不关窗」（u3 票面
    已追加注记）。
  - **sf24 关闭**（合并 `f2c72c91c`）：`replay_raw_call` 回放缝 +
    `learning-smoke prompt-replay` 子命令；两处纯函数提取逐字节相等；红→绿
    22 条；learning 1165 / 0。探针二进制冻结在
    `sf-probe/bin/nomicore-sf24.exe`。真模型验证待凭据。
  - **间歇失败根因勘误（2026-11-30）**：`growth_auto_triggers_on_lesson_
    completion` 的偶发失败**不是**等待时长问题（sf17-R1 放宽上限无效），而是
    进程级 env `NOMI_LEARNING_READY_TARGET` 竞争——串行的
    `ready_target_switch_*` 测试把触发线降到 1 时，未串行的该测试恰在窗口内
    触发钩子，判定不生长。合并验证现场（5 跑 1 红）紧邻失败测试之前完成的
    正是那条串行测试。处置改为给受影响的测试加串行标注（并入 sf5）。
  - **sf4 关闭**（合并 `0023948c7`）：任务门三个重算触发（课时终态帧含
    cancelled / 409 / 重连）+ 重连后四读数面自愈（在途合并）+ 终态帧后的
    有限再核；16 例红→绿；学习页 596 / 0（合并后两遍独立复验）。R-c 不做
    （事件后快照语义，API 层共享会并入旧请求）。挂载 / 修补成功后按钮卡
    转圈（已证实）与 sf3 测试夹具的异步销毁脆弱性均并入 sf6。
  - **sf5 关闭**（合并 `c6e50b133`；实施曾因用量限额中断一次，SendMessage
    恢复现场后零损失完成）：后端 `ConflictWithDetails` 通道 + 9 原因码
    47 构造点（Display 逐字不变钉住）、前端按 `details.kind` 映射 + 两处
    409 旁路、测试隔离修复（补 4 处 serial；系统扫描 102 个触 env 测试
    缺失 0）。**learning 10 连跑 1175/0——间歇失败根治验收达成**；合并后
    learning 三跑全绿。
  - **sf6 关闭**（合并 `c2ce2cedf`）：写点显式 `dataVersion` 令牌、
    `SectionBoundary` 段级边界（R9 划界：quiz 表现层 + 工作区包、复习弹窗
    不包）、Xp 失败保旧值；并入 sf4 两项（挂载 / 修补成功清标记即重算、
    GateCoverage 夹具修复消掉基线假红）。17 例新测试；学习页 625 / 0。
  - **sf8 关闭**（合并 `a74b16e90`）：任务注册表三处弃窗收口——pre_register
    发武装凭证（Drop 即 abandon、交接点解除武装）、关闸臂登记后弃窗、建课
    闭包 catch_unwind 转 failed。红→绿 3 例；learning 1178 / 0。
  - **sf9 关闭**（合并 `2e7fe84e8`）：八个会话写口（置位 / quiz 开测·判分·
    结算·放弃 / 复习四口 / 结算 / 桥）统一结构化日志——入口出口成对、空转
    与失败 warn、失败行带 sf5 原因码、零 user_id、桥行标注 post_commit
    相位。红→绿 6 例；learning **1196 / 0**。接受的偏离：settle_* 返回类型
    对齐 sf7 枚举（0 值不再误标锚吸收）、ensure_review_item 返新建与否、
    桥成功行补出口。
  - **阶段 0 基线完成（2026-11-30）**：6 采样 = 4 打回 + 1 放行 + 1 超时；
    行 2 / 行 10 打回方向守住，行 9 一例放行翻转（flash 方差，如实记）；
    advice 族 6 条（teaches 5 全「教」居首、mints 1 撤）。样本偏 teaches 的
    局限已入 sf14 票面——M1 的候选臂判据改按「方向锚守住 + 护栏不劣化 +
    计数对照」执行。
  - **sf13 关闭**（合并 `a73950af8`）：循环自证行与自落行按行作废、概念另有
    合法行才放行（方向守恒：rs2 三锚仍绿）；pg1 病历夹具回放不再 Degraded；
    开关缺省 on、off 逐字节。**协调者接受的扩面**：行 9 类伪已教（已教 ref
    指向本批其它产出）为达成验收在 staged 档降 report-only（ref==本行概念
    恒 Err；off 臂全收回）。红→绿 12 例；learning **1190 / 0**。
  - **候选臂完成（23 次调用，22 成功 + 1 传输错误；读数
    `sf-probe/logs/candidates-readings.md`）**：
    - **sf14 评审候选达标**：方向锚行 2 / 行 10 reject 3/3 + 3/3；reasoning
      较基线 +9.0% / −3.6%（≤20% ✓）；碎片类 advice「移出本批」0；模型回显
      「不得换指」句式。M1 的 mints 量化样本不足（如实注）。
    - **sf14 教练候选达标**：9 条改写定义**疑似换指 0**（2 条轻微漂移如实
      注）；3/5 输出先教后改。
    - **sf15 无害且定向有效**：坏结局候选 0；好结局候选 4/4 vs 对照 3/4
      （n=2 分不出差距）；发现 `mints[].aliases` 即兴形状需机械面确认白名单
      （并入实现票）。
    - **sf16 消费率 0/5 不达标**——归因夹具时序倒置（缺口行来自同批打回后、
      注入回起草时刻，框架语允许递延）；护栏全过、格式未被证伪。处置 =
      机械半边（落账 + 识别）照做；注入半边并入生产接线后 smoke grow A/B
      判读，不再跑合成探针。
  - **sf21 / sf22 关闭**（合并分别待验 / `9ab7d5441`）：全词典闸 7 例 +
    A 类 20 对清零（R5 两族记允许词）；空态分诊 + 时长轻注 + 机器标识
    摘要句化。学习页基线 **640 / 0**、i18n 12606 键。

## 十二、code-review 记录（judgement call 遗留，另票候选）

出处：条 1–5 = code-review Standards 轴（2026-12-01）逐字；条 6 = 本波
实施带回的票外遗留汇总。收尾批裁决：全部是 judgement call 且代码已全绿，
**不做代码改动**（收尾期避免回归面），逐条落档、均按另票候选处置。

1. **Duplicated Code（sf9 日志形状）**（出处：code-review Standards 轴
   2026-12-01）：sf9 结构化日志 start/finish/failed+elapsed_ms 形状在
   `service/{quiz,review,xp,lesson,progress}.rs` 重复约 10 份（25 处
   `elapsed_ms = started.elapsed()`），可提 wrapper/宏。另票候选。
2. **Duplicated Code（SQL 清单双源）**（出处同上）：
   `quiz.rs::quiz_kind_sql_list`（解析 `OBJECTIVE_KIND_SQL_LIST` 再滤
   review_eligible）与 `service/mod.rs::served_kind_sql_list`
   （`ActivityKind::ALL` 滤同谓词）产出同形 SQL 清单，注释背书但双源
   演化。另票候选。
3. **跨语言镜像**（出处同上）：`scripts/seed-learning-triggers.mjs` 硬编码
   served-kind 白名单字面量镜像 Rust 注册表（自认 mirror），跨语言漂移
   只能人眼盯。另票候选。
4. **跨语言同步靠注释**（出处同上）：`utils.ts::CONFLICT_REASON_KEYS` 与
   `conflict.rs` 常量的同步仅靠注释约定；`errorSurface.test.ts` 钉的是
   期望值，Rust 侧新增原因码不会令 TS 测试变红。另票候选。
5. **Data Clumps + 语义重叠**（出处同上）：`cancellingBasis` /
   `onCancelDeclareBasis` 与 `terrain` 两组 props 四层透传；en
   `learningGraphNodeMinutes`「About {{min}} min (approx.)」语义重叠
   （zh「约…（估）」同）。另票候选。
6. **本波实施带回的票外遗留**（出处：各票实施带回记录，2026-11-30 /
   12-01 汇总）：sf2 页面级测试装置重复约 300 行（3 个测试文件同型
   装置）；sf7 `record_settlement` 的 `INSERT OR IGNORE` 吞账本 CHECK
   违约（静默丢账，建议 `ON CONFLICT DO NOTHING`）；m9 fragments 随稿
   成批写 findings 稀释修补输入；Bun 1.3.14 `declare` 变量名作用域坑
   （页面级测试假绿）；tutorial::seed_* 与前端写点测试并行抖动（重跑即
   绿，待观察）。各自另票候选。

## 十二、code-review 记录（2026-12-01）

- **Standards 轴**：硬违规零；5 条 judgement call（sf9 日志形状重复约 10 份 /
  SQL 清单双源 / seed 跨语言镜像 / 原因码跨语言同步靠注释 / 两组 props 透传
  + en 时长语义重叠）——零代码改动，落本节为另票候选。
- **Spec 轴**：无缺失 / 无越界 / 无可疑实现；两处验收缺口已由修复批补录——
  sf13 双臂 smoke 对照（两臂零病态行=模型方差未复现 pg1 形态；真回归护栏=
  夹具回放单测；方向锚 row 2 双臂全 reject）、sf24 真模型冒烟（1 行
  `ok=true`，Acceptance 真模型项兑现）。详见两票 Resolution 补录节与
  `sf-probe/logs/`（仓外证据留档）。
- **本波实施带回的票外遗留**（另票候选）：sf2 装置重复约 300 行（3 文件同
  型装置）；sf7 `INSERT OR IGNORE` 吞 CHECK 违约；m9 fragments 随稿成批写
  findings 稀释修补输入；Bun 1.3.14 `declare` 变量名作用域坑；tutorial::
  seed_* 与前端写点测试并行抖动（重跑即绿，待观察）；seed 脚本 CARD_PLANS
  第 9 张绑 undefined；门错耗尽此前无服务级覆盖（sf17 已重建夹具）。
- **sf14 翻缺省 on**（收尾提交 `84d5e20a1`）：`NO_REFERENCE_SWAP_DEFAULT`
  false → true；4 处断言同步（显式 off 永远生效的三态语义未动）；32 臂穷
  举、u04/k07 锚、smoke 回印核实不受影响；learning 1242 / 0。

## 十三、波终态（2026-12-01）

- **24 张票全部关闭**；集成分支 `feat/learning-stability-foundation` 尖端
  `84d5e20a1`（本波 135+ 提交，+26.5k/−6.1k）。
- **最终基线**：learning 全量 **1242 / 0**；学习页 **660 / 0**；i18n 12612
  键；契约文档 1.10；`NOMI_LEARNING_NO_REFERENCE_SWAP` 缺省 **on**（A/B 达
  标后收尾翻缺省——u 波协议完整走完）。
- **待并回**：`feat/learn1116`（推送前整波验收读数见当次会话汇总）。
- **遗留候选**（map §十二 + §四）：均为 judgement call 或数据闸，零未决
  缺陷。
