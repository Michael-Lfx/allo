# Map: 进阶复杂课程实测发现与待验证问题（ac1–ac8）

<!-- wayfinder:map -->
<!-- 状态：**2026-12-04 晚用户新方向——复杂内容的核心是接资料、尤其是联网搜索：两轮 grill
     （Q47–Q57）定案，新研究票 ac16「图课课时接联网参考来源（参考锚定）」探针在施工
     （[ADR-0021](../../adr/0021-graph-lesson-reference-sources-web-search-reference-anchoring.md)）；
     ac7 样本集 2 改线关票、ac8 改依赖 ac16。其余施工与真机验证已完成，等用户两件事——
     翻缺省逐张裁决、并回 main（一次 PR）。**
     A 组 ac1 / ac2 / ac3 / ac9 / ac13 / ac12 / ac14 关闭；ac4 / ac5 / ac6 研究票拆出的施工票里
     ac10 / ac5-1 关闭，ac5-2 / ac6-1 / ac6-2 施工并回且两轮真机 A/B 达标（缺省未翻，建议表见
     「下一步入口」）；ac7 两批样本 + 第二遍模型复核 + Q34 两域配对复审完成（适用域条款缺省
     保持 off）后关票；ac11 / ac15 留下一波。整体 code-review 0 P0/P1/P2；广谱闸在代码尖端全绿。
     本波源自 2026-12-03 针对学习模块「进阶/复杂场景」的讨论与真机实测
     （测试课程：`01a23988-5fd5-7dc0-a306-f544e4d4f464`《空气动力学-跨声速
     激波-边界层干扰（SWBLI）机理分析与流动控制》，模型 `AIPC-deepseek-v4.1-flash`，
     数据目录 `%LOCALAPPDATA%\Flowy\Nomi-dev`）。
     研究票验证结案后按结论转 `task` 票施工。 -->

## 一、背景与真机实测现场摘要（2026-12-03）

本次测试针对两个进阶核心问题展开：
1. **高起点直入矛盾**：学习者创建自己熟悉领域里的复杂专题，系统概念账为空，预期直接学习复杂内容；核心目标仍是「防止跳步」，但零基础封闭世界假设与概念表在「中间态 / 熟手直入」场景下反成阻力。
2. **复杂内容有效性边界**：模型对复杂内容能否生成有效学习资料，以及在边缘场景、隐含前提与试题建立上的真实短板。

### 实测全链路观测事实（课程 `01a23988-5fd5-7dc0-a306-f544e4d4f464`）

| 环节 | 时间（北京） | 耗时 / 规模 | 实测结果与关键异常 | 归属票 |
| --- | --- | --- | --- | --- |
| 建课弹窗 | `09:32:48` | — | 前端「学习图 Beta」弹窗仅暴露学习目标与模型，无 `learner_basis` / `proficiency_statement` 输入，后端被迫按「纯零基础（未声明）」起步 | `ac4` |
| 知识结构生成 | `09:32:48 → 09:34:20` | 92.2s · 2 calls | 产 8 主线 / 65 块（`basic:14 / advanced:33 / expert:18`）+ 6 条门口（G1–G6）；自动扩写的程度声明质量较高 | `ac4` / `ac5` |
| 已会声明（勾选 G1–G3） | `09:35:03 → 09:35:48` | 45.5s · 2 calls | G1（矢量）/G2（微积分）在地板以下「暂无对应知识组」零概念入账；仅 G3 命中 3 块铸 21 条；**Call 3 命名门把两条流体控制体质量守恒方程错并进已删 `launch-sim` 课残留的化学「质量守恒」幽灵词条** | `ac2` / `ac5` |
| 首批生长（5 节点） | `09:37:21 → 09:45:51` | **510.5s（8.5m）** · 3 calls | Call 4 教练 59.5s 产 5 节点（硬套风扇/水龙头/打气筒/股票涨幅日常切口）；Call 5（249.4s / 41k 思考）与 Call 6（200.3s / 32k 思考）面对 **130 碎片**均判 `reject`（缺工科基础词），但因自身两度触碰挂号表/脏切词格式门被迫 **`degraded pass` 降级放行**才落库 | `ac6` |
| 课时正文生成（《边界层》） | `09:52:42 → 09:56:41` | **239.0s（4.0m）** · **71 calls / 227 万输入字符** | 前 32s/9 轮已写完 5 节正文（4,632 字 + 3 SVG）；第 10 轮 `ls_patch_activities` 打包 5 题（7,477+ 字符）连吐两次损坏 JSON，随后陷入 41 轮短调用打穿 `GENERATE_MAX_ROUNDS=50` → 自动 `resumed: true` 再跑 21 轮落库；生产无轮次落盘日志 | `ac3` |
| 前端完成态同步 | `09:54:34 → 10:04:41` | 切页后永久停滞直至手动重进 | 等待期间进概念详情页卸载旧 `LearningPage`；返回后新工作区收到 WS `completed` 只清转圈未调 `onRefresh()`，按钮变回「生成内容」伪装静默失败；旧页面 `pollLessonTask` 卸载未中止形成僵尸轮询；后端 `COMPLETED` 事件早于 `persist_lesson_output` 落库 | `ac1` |
| 落库正文与 5 道题抽检 | `10:04:41` | 5 节 + 5 题 | SVG 与速度梯度核心思想较清晰，但低龄语域明显；单选第 3 题标答为「u **恰好**回升到外部值 6.0」，为迁就零基础离散读数偏离工程 $\delta_{99}$ 渐近定义 | `ac7` / `ac8` |

---

## 二、票据总览（分三组；A 组已施工收口，B/C 组为 `research` 待深入分析验证）

### A 组：确定性工程缺陷（已有精确日志与代码锚点，优先验证收口）

| ID | 票名 | 类型 | 依赖 | 状态 | 文件 |
| --- | --- | --- | --- | --- | --- |
| `ac1` | 切页往返后课时完成不刷新、卸载僵尸轮询与 `completed` 早于落库竞态 | task | — | closed | [tickets/ac1-lesson-completion-sync-and-poll-leak.md](tickets/ac1-lesson-completion-sync-and-poll-leak.md) |
| `ac2` | 概念登记表幽灵词条复活与跨学科命名复用错并 | task | — | closed | [tickets/ac2-concept-registry-ghost-and-cross-domain-collision.md](tickets/ac2-concept-registry-ghost-and-cross-domain-collision.md) |
| `ac3` | 课时生成 `ls_patch_activities` 大 JSON 损坏、71 轮滚雪球失控与生产观测盲区 | task | — | closed | [tickets/ac3-lesson-loop-malformed-json-and-71-round-spin.md](tickets/ac3-lesson-loop-malformed-json-and-71-round-spin.md) |
| `ac9` | `scope_boundary_hit` 闸门在硬学科课程上死磕（排除词是不可回避的近邻概念） | task | — | closed（after-r3 最终验收 PASS，见 [报告](assets/ac9-final-acceptance-r3-2026-12-04.md)） | [tickets/ac9-scope-boundary-hit-hard-discipline-deadlock.md](tickets/ac9-scope-boundary-hit-hard-discipline-deadlock.md) |
| `ac11` | 教学范围排除词漏提取（顿号吞并 / 标记词缺口 / 括注垃圾词，加重拦截面） | task | `ac9` | open | [tickets/ac11-scope-exclusion-under-extraction.md](tickets/ac11-scope-exclusion-under-extraction.md) |
| `ac12` | 课时生成「开写前核算自旋」：连打数十次 verify_math、revision 恒 0、既有熔断全盲 | task | — | closed（`7279b539e`；探针完成：五样本连击最长 3、提示句未触发、零回归；缺省 off，复测条件在票面） | [tickets/ac12-verify-math-prewrite-spin.md](tickets/ac12-verify-math-prewrite-spin.md) |
| `ac13` | 结构生成排期红线按子串扫「计划」，「执行计划」等数据库/工程领域词被整份击穿（同目标 9 轮 5 败） | task | — | closed（`518d417d8`：「计划」只在排期语境算命中 + 豁免源扩到基础声明；r4 真机复验达标——同目标结构首试即过、`gd.no_schedule` 0 拒绝） | [tickets/ac13-schedule-redline-domain-words.md](tickets/ac13-schedule-redline-domain-words.md) |
| `ac14` | 课时产物面卫生：内部规则编号泄漏、「旧称」别名直出、约束类核算缺口与图意一致性 | research | — | closed（(1) `ad60bc7da`、(2) `0a3bc334d`；探针：旧称伪影 3→0、泄漏门零假阳性；缺省未翻；(3)(4) 已写入 ac8） | [tickets/ac14-output-hygiene.md](tickets/ac14-output-hygiene.md) |
| `ac15` | 「计划视觉未交付」连续拒收 → 连续 2 次后自动降级计划视觉（只立票） | research | — | open（归 ac8 线探针） | [tickets/ac15-planned-visual-downgrade.md](tickets/ac15-planned-visual-downgrade.md) |

### B 组：高起点 / 中间态场景架构瓶颈（问题一核心线）

| ID | 票名 | 类型 | 依赖 | 状态 | 文件 |
| --- | --- | --- | --- | --- | --- |
| `ac4` | 建课弹窗缺失基础声明/程度声明输入口与前后端契约断层 | research | — | closed | [tickets/ac4-create-modal-missing-basis-and-proficiency.md](tickets/ac4-create-modal-missing-basis-and-proficiency.md) |
| `ac10` | 基础声明课程行持久化 + 重生成补传 + 建课弹窗文字链输入口（Q35 = a） | task | — | closed（后端真机九项 PASS；前端静态闸绿，目验欠账） | [tickets/ac10-learner-basis-input-and-course-row-persistence.md](tickets/ac10-learner-basis-input-and-course-row-persistence.md) |
| `ac5` | 已会声明在进阶与中间态场景下的覆盖天花板与地板以下失灵 | research | `ac4` | closed | [tickets/ac5-basis-declaration-ceiling-and-open-floor.md](tickets/ac5-basis-declaration-ceiling-and-open-floor.md) |
| `ac5-1` | 入口清单里「暂无对应知识组」的门改为不可勾选的前提自检参考项（Q26） | task | — | closed | [tickets/ac5-1-gate-reference-items.md](tickets/ac5-1-gate-reference-items.md) |
| `ac5-2` | goal-decomposition 的「从零基础起排」措辞按起点地板条件化（Q24，挂开关） | task | `ac10` | open（`3e156235a`；两轮 + 研究生输入补验达标——无回归、入门档抬到地板以上；建议翻 on，待用户） | [tickets/ac5-2-goal-decomposition-floor-wording.md](tickets/ac5-2-goal-decomposition-floor-wording.md) |
| `ac6` | 进阶课程首批生长撞死零基础封闭评审门（130 碎片 / 7.3 万思考 / 降级放行） | research | `ac4` | closed | [tickets/ac6-advanced-growth-review-closed-world-clash.md](tickets/ac6-advanced-growth-review-closed-world-clash.md) |
| `ac6-1` | 基础声明在场时教练语域与课时语域条件化 + 基础声明进课时上下文 + scope 自洽条款（Q28/Q31，开关缺省 off） | task | `ac10` | open（`42ffaa6e4`；两轮达标——两门课语域 5/5 翻领域、零基础字节级不回归；建议两开关翻 on，待用户） | [tickets/ac6-1-basis-conditional-register.md](tickets/ac6-1-basis-conditional-register.md) |
| `ac6-2` | 评审机械层：点名清单切词压缩与两类格式死因的提取侧修复（Q30） | task | — | open（`07423b71e`；两轮达标——同草案下降级放行变干净 pass；建议两开关翻 on，待用户） | [tickets/ac6-2-review-mechanical-layer.md](tickets/ac6-2-review-mechanical-layer.md) |

### C 组：复杂内容教学有效性与出题质量（问题二核心线）

| ID | 票名 | 类型 | 依赖 | 状态 | 文件 |
| --- | --- | --- | --- | --- | --- |
| `ac7` | 复杂高阶内容正文的隐性降维、前提省略与边缘场景失真验证（本波只做样本集 1，Q33） | research | `ac4` | closed（样本集 1 两批 + 第二遍模型复核 + Q34 两域配对完成，适用域条款缺省保持 off；2026-12-04 晚样本集 2 改线 `ac16` 后关票） | [tickets/ac7-complex-content-accuracy-and-edge-cases.md](tickets/ac7-complex-content-accuracy-and-edge-cases.md) |
| `ac8` | 复杂内容试题设计质量瓶颈、机械验证缺口与高阶练习形态探索 | research | `ac16` | open（2026-12-04 晚改依赖 `ac16`；层 2 锚定对象改指 `ac16` 的资料通道） | [tickets/ac8-complex-quiz-quality-and-higher-order-formats.md](tickets/ac8-complex-quiz-quality-and-higher-order-formats.md) |
| `ac16` | 图课课时接联网参考来源（参考锚定）——探针（2026-12-04 晚新方向，Q47–Q57） | research | — | open（两轮真机 + 两轮复审完成：**机制成立（12 处改对全可归属、0 反写），但达标线未过、缺省保持 off**；通道事故与产品裁决见票面） | [tickets/ac16-graph-lesson-web-source-grounding.md](tickets/ac16-graph-lesson-web-source-grounding.md) |

---

## 三、推荐验证顺序（前沿与依赖）

```
第一批（零依赖，可并行验证）：
  ac1（前端完成态刷新 + 僵尸轮询 + 落库竞态）  ── 最小闭环、影响所有课程
  ac2（幽灵词条隔离 + 跨学科错并）            ── 污染概念账真相源
  ac3（课时 71 轮死磕 + 生产轮次观测补洞）     ── 直接影响耗时与 token 成本
  ac4（恢复/设计高起点输入口 + 真模型探针）    ── 解锁进阶实测的前置条件

第二批（依赖 ac4 有真实高起点样本后并行深挖）：
  ac5（已会声明天花板 vs 开放基线 / 路径分流）
  ac6（碎片脏切词 + 评审格式自绊 + 高起点免证区与语域）
  ac7（复杂正文前提/边缘场景抽样评审 + KB 锚定对照）

第三批（依赖 ac7 样本沉淀）：
  ac8（复杂出题内行盲审 + 外部验证器 / 找茬纠错题型 / 学习者质疑闭环）

第四批（2026-12-04 晚新方向）：
  ac16（图课课时联网参考来源 + 参考锚定探针；ac7 样本集 2 改线至此，ac8 改依赖它）
```

## 四、Decisions so far

- **2026-12-03 A 组 Grill 收口（Q1–Q8 全定，分支 `feat/learn1202`）**：
  - **Q1 & Q5（`ac2` 概念命名池 + ADR-0017 修正案）**：概念命名池有效宽度 = 未删课程（含归档课）引用；无活引用概念随 `delete_course`/`revoke_basis` 自动置 `deprecated=1` 退出活跃池（保留行供历史审计）；存量孤儿走一条轻量 append-only 背填迁移（已显式确认）；已更新 [`GLOSSARY.md`](../../../GLOSSARY.md) 与 [`ADR-0017`](../../adr/0017-delete-retention-policy-forward-filter-backward-keep.md)。
  - **Q2 & Q6（`ac2` 跨学科概念复用）**：复用 = 同一学科语境与核心定义对象的别名投影，跨学科不同义不得复用；`NeighborCandidate` 补齐 `definition` 并在声明面（Call 3）与生长面（`concept_review`）双边透传，去除单向复用偏置；精确同名命中若定义相似度低亦走语义核与限定名消歧（保持活跃正名唯一不变量）。
  - **Q3 & Q7（`ac1` 课时完成态同步）**：一次收口后端图课 + 传统课两条路径的 `persist_lesson_output → emit COMPLETED` 顺序、`useCourseLearning` 卸载中止（切页离开停前端轮询与下一课预生成，当前课后台照常完成），以及 `LearningGraphWorkspace` + `CourseWorkspace` 双工作区 WS 终态重同步刷新。
  - **Q4 & Q8（`ac3` 71 轮死磕排查）**：先补轻量常开轮次日志（`observation/learning-live/<date>/lesson-rounds.jsonl`，仅元数据零正文）+ `failed-provider-sse` 坏 JSON 出错列 ±500 字符摘要，跑 2 次《边界层》实机复现抓出第 13–53 轮真实死因后，再定拆批与无进展熔断改法。
- **2026-12-03 A 组收口（`feat/learn1202`）**：
  - [`ac1`](tickets/ac1-lesson-completion-sync-and-poll-leak.md) **已关闭**：后端双路径落库后再发 `COMPLETED` + 前端卸载/切课中止轮询 + 图课/传统课统一 `useLessonCompletionResync` 刷新（评审修复后 Rust 1301/0、UI 50/0、typecheck/i18n/theme 全绿）。
  - [`ac2`](tickets/ac2-concept-registry-ghost-and-cross-domain-collision.md) **已关闭**：迁移 `072` 实库验证精准退役 8 孤儿（112→104）+ 活引用读面双保险 + 候选 `原定义` 双边透传 + 精确同名防线；真模型跨学科探针 **18/18 满分通过**。
  - [`ac3`](tickets/ac3-lesson-loop-malformed-json-and-71-round-spin.md) **Step 1 完成并拿到实机铁证**（[`assets/ac3-step1-live-repro-2026-12-03.md`](assets/ac3-step1-live-repro-2026-12-03.md)）：坏 JSON 100% 为 `ls_patch_activities` 双层嵌套漏闭合 `}`（甚至 1 题 435 字符也漏）+ `round_retry` 100% 撞服务端缓存 + 45–71 轮死磕主因是 `scope_boundary_hit` 与 7 次重复 `ls_set_section_manifest`。
  - [`ac3`](tickets/ac3-lesson-loop-malformed-json-and-71-round-spin.md) **已关闭（Step 2，`ccb5bfedd` / `78483b524`）**：扁平化 `ls_patch_activities` 后坏 JSON 由 3/3 降至 **0/2**；坏 JSON 直走 `round_feedback` 根治缓存重试；常开轮次观测保留。**`scope_boundary_hit` 死磕未解并拆至 `ac9`**——Fix 1B 无进展检测以 `revision` 为代理，Fix 1A 放行重写后每轮推进 `revision`，检测永不触发；Step 2 后对照 Run 1 仍烧满 50 轮（287s / 59 calls / 3.11M chars），Run 2 正常（88s / 19 calls）。
  - [`ac9`](tickets/ac9-scope-boundary-hit-hard-discipline-deadlock.md) **已开票**：根因在闸门判据而非循环层。历史归因——该门于 `e742e7b02`（2026-11-19，`sq2`）由报告级升 danger，此后真实课时生成仅跑过 1 次未命中；`sq2` 夹具的排除词可绕开，从未覆盖「排除词是本主题不可回避的近邻概念」这一硬学科课程普遍形态。验收必须用真实硬学科课程。
- **2026-12-03 grill 第一、二轮定案（Q1–Q20，详见 `ac9` / `ac10` 票面）**：
  - **`ac9`**：限定排除采用**限定语分布**（「不教 A 与 B 的 Q」每个并列项都带限定语，「A 与 B 之分」整串不拆），不再拦裸词、不新增拦截面；只在「两项 + 连词」时分布；finding 附命中行摘录。与 `ac6` 不同源。验收 = 边界层 3 轮 + 雷诺数 2 轮 + 编程课《递归调用》2 轮，无一撞满 50 轮。
  - **取证修正**：《边界层》被提取的 5 个词里只有 `分离`、`逆压梯度` 是真·裸排除近邻，`层流` 来自解析缺陷；活库 40 条 `scope` 普查另发现三类反向漏提取，拆至 **`ac11`**（顿号吞并 / 标记词缺口 / 括注垃圾词，加重拦截面须独立对照）。
  - **`ac4` → 施工票 `ac10`**：建课弹窗只加默认折叠的单一「我的基础（可选）」文本域（程度声明不暴露）；基础声明与程度声明落课程行两列作单一真相源（[`ADR-0020`](../../adr/0020-learner-basis-course-row-single-source.md)），地形回执降为纯回执不回灌；重生成接口可补传；存量课不做补录界面；基础声明进课时正文归 `ac6` 线 C。探针 = 结构 5 臂（SWBLI × 零基础/工科本科/气动研究生 + 中间态目标 × 零基础/工科本科）+ 首生长 2 臂（本科、研究生）。
  - **执行编排**：主树冻结为 before 臂源码；开发工作树 `feat/learn1202-ac` 承载全部代码改动；真机臂由专职子代理严格串行；具体执行交子代理。
  - **领域术语落册**（[`GLOSSARY.md`](../../../GLOSSARY.md)）：教学范围、裸排除、限定排除、边界句、基础声明、假定起点、程度声明、已会声明。
- **2026-12-03 晚施工与取证**：
  - [`ac9`](tickets/ac9-scope-boundary-hit-hard-discipline-deadlock.md) 主体修复合入 `e36b3c138`（限定语分布 + 命中句摘录；`nomifun-learning` 1310/0）。[before 臂分类账](assets/ac9-before-ledger-2026-12-03.md)推翻票面根因：死磕弹药 **100% 是闸门假阳性**——粘滞命中是跨词界子串「那**层流**体」（48 次）而非概念泄漏，另 1 次是对诚实边界句「不分」的误伤；全程零真越界；盲改期轮次日志 danger 码恒空。[after 早期读数](assets/ac9-after-early-reading-2026-12-03.md)（仅主体修复）60s / 16 轮 / 0 命中，干净过闸，题干原样出现「那层流体」不再被打回。
  - [`ac10`](tickets/ac10-learner-basis-input-and-course-row-persistence.md) 合入 `3a2f7a3b2` + `7685730a9`（迁移 073、课程行单源、重生成补传、前端折叠输入口）；合并后闸门：`nomifun-db` 950/0、`nomifun-learning` 1316/0、typecheck / i18n / theme 全绿。
  - [`ac4` 关闭](tickets/ac4-create-modal-missing-basis-and-proficiency.md)，[探针报告](assets/ac4-learner-basis-probe-2026-12-03.md)：基础声明**真的抬高了地形地板**且抬到声明水平；`basic` 档变成「离地板的距离」（`expert` 塌到 1 块、课不变短）；高基础首生长不再撞死但机械墙与教练语域原样（`ac6` 线 A/C 需求成立）。网关对相同 prompt 有确定性缓存（A1 5s 回放）。
  - **第三轮 grill 定案（Q21–Q23，详见 `ac9` 票面）**：正文面豁免词表六项（`不分 / 不区分 / 不作区分 / 不定义 / 不讨论 / 不在本节`，只扩 `MENTION_NEGATIONS_EXTRA`，不动 `BOUNDARY_MARKERS`）；熔断判据 = 同一 danger（kind + 节）在连续 5 次 patch 报告中原样复现 → 既有提前移交（保留 revision 停滞判据，轮次日志加 `patch_danger_codes`）；两项并入 `ac9` 后重建二进制一次性 7 轮验收。
- **2026-12-04 凌晨 ac9 首次最终验收（after-r2 二进制，[报告](assets/ac9-final-acceptance-2026-12-03.md)）**：Q19 判据 **PASS**——7/7 发布、0 撞满 50 轮、0 坏 JSON；171 轮 / 616s / 265 万输入字符。**Q21 真机实证**：《雷诺数》写出「……都不在本节点内」诚实边界句（`转捩判据` 是排除词，唯一命中的豁免标记是 Q21 新增的 `不在本节`）并零命中通过；跨词「那层流体」与裸 `递归`（26 次 / 15 次）照常出现不再被打回；Run 2 修复段的 4 次 `scope_boundary_hit` 4 轮自愈。**但暴露两件事**：① **Q22 第一版系统性误触发**——6/7 轮在 generate 第 5 次 patch 就移交修复段，粘滞的是 `section_body_missing` / `activities_too_few`（逐节写作期天然连续「缺正文」），自主裁决修订为只认内容闸门类 finding（`scope_boundary_hit` / `activity_scope_boundary_hit`），施工中，修订后须重建二进制重跑 7 轮；② **第三种烧轮形态**《雷诺数》Run 5 开写前连打 38 次 `verify_math`（revision 恒 0，两道熔断全盲），16 次存档生成里 1 次，立票 `ac12` 只记不施工。观测缺口：`agent_loop_end` 行不落 `reason`，随 Q22 修订一并补。
- **2026-12-04 凌晨 ac10 后端真机核验（after-r2，[报告](assets/ac10-live-check-2026-12-04.md)）**：九项全 PASS（落行即持久、prompt 逐字携带、重生成保留 / 更新 / 清空、501 字 400）。顺带两件事：① 内行课 MVCC 在「程度声明省略」下结构 **9 轮 5 败**，死因是排期红线子串扫「计划」命中「执行计划」→ 新票 `ac13`（闸门语义，待用户裁决，不施工）；内行课 `01a23ccd-…` 在结构缺席下长出首批 5 节点（难度 2–3，评审 pass）。② Q22 修订已并回（`d6148c4d9`），`-r3` 二进制就绪，最终 7 轮验收重跑中。
- **2026-12-04 第五轮 grill 定案（Q39–Q47，用户「按推荐」）**：
  - **`ac13` 本波修，C + A**：「计划」只在排期语境（两字内有周/月/天/小时/阶段/步/安排/表/学习/课/复习/备考/教学/训练/练习）算命中，其余 11 个 marker 不动；主题词豁免源扩到课程行基础声明（新入口，旧签名保留为包装）。回放夹具 = 这次归档的 5 条被击穿产物。
  - **`ac12` 本波修 A，K = 6**：连续 6 轮「只调 verify_math、无写入」后工具结果追加批量提示；开关 `NOMI_LEARNING_VERIFY_SPIN_HINT` 缺省 off，探针先行。
  - **Q34 条款**：原定等用户内行复核；**用户随后把复核委托给主会话**——改为第二遍独立模型复核（换代理、逐条按第一性原理裁决），以其结论定条款形态。性质如实标注：不是人类内行评审。
  - **`ac14` 开研究票**：(1) 内部标记泄漏门直接施工（开关缺省 off）；(2)「旧称」别名直出先查标签源；(3)(4) 约束类核算 / 图意一致写成 `ac8` 的设计问题。
  - **熟手直入路径**：先修 `ac13`，再在 MVCC 课重跑建课 + 首批生长看选点；仍偏低才给 `ac6-1` 开关族加「声明在场首批不从最基础的通用概念起手」。
  - **`ac11` 下波做**（加重拦截面，需独立前后对照）；**`ac15` 开票不施工**（计划视觉未交付连续 2 次拒收后自动降级，归 `ac8` 线探针）。
  - **开关缺省**：A/B 达标一张翻一张，翻前逐张报用户。**并回 main**：A/B + 整体 code-review 跑完后通知用户，一次 PR。
- **2026-12-03 晚第三轮续 grill（Q24–Q34，`ac5` / `ac6` 研究票关闭，详见各票定案段）**：
  - **`ac5`**：熟手直入以**基础声明为主入口**（探针证明抬地板消化掉了地板以下硬前置，不引入结构化「已声明基线域」）；路线 1 / 路线 3 / 「一键标为已会」本波不做。「暂无对应知识组」门改为不可勾选的**前提自检参考项**（`ac5-1`）；术语**起点地板**、**难度档位**（语义 = 离地板的距离，不对学习者做判定）落册；`goal-decomposition` 第 33 行「从零基础起排」措辞挂开关条件化（`ac5-2`，与 `ac6-1` 同批 A/B）。
  - **`ac6`**：线 C → `ac6-1`（基础声明非空时教练语域 + 课时 R11 同时条件化 + 基础声明进课时上下文；scope 自洽条款并入同开关族；缺省 off；配对 A/B = 零基础课 × 2 不回归 + 研究生课 × 2 改善）；线 B → 降观察项不立项（声明在场时评审更准而非放水，样本 = 1）；线 A → `ac6-2`（切词压缩用真实点名清单回放夹具 + 两类格式死因在提取侧修，不放宽整份作废纪律）。
  - **`ac7`**：本波只做样本集 1（A3 课首批五节点）的四维缺陷打分，模型初审、用户内行复核；KB 对照（样本集 2）与「成立前提与失效边界」条款后置。~~Q32 待指定~~ → 第四轮已答。
  - **d3 / d5 约束浮现**：知识结构「重新生成」入口已被用户以「遗留问题太多」移除（`LearningGraphWorkspace.tsx:1082` 注释），建课表单已在 d5 收敛为只填目标——基础声明只能在建课那一刻拿到，建完后按水平重画的路走不通。`ac10` 已合入的折叠输入口因此重开 grill（Q35）。
- **2026-12-03 晚第四轮 grill 定案（Q35–Q38，详见 `ac10` / `ac5-1` / `ac7` 票面）**：
  - **Q35 = a**：输入口留在建课弹窗，做成目标框下方的安静灰色文字链（默认收起、点开一行输入）；零基础路径一字不变。否决零输入与重开 d3。配套 `ac5-1` 参考项旁加一句指路。
  - **Q36 文案**：链接「已经学过一些？（可选）」+ 示例占位；不用「我的基础」。
  - **Q37 快捷项先探针 → 不做**：[探针报告](assets/ac10-chip-level-basis-probe-2026-12-03.md)——仅水平词声明把地板抬到 A1 与 A2 之间（门位标签块 14 = A1，A2 是 28），且模型把「本专业基础课」默认成「气体动力学基础也会了」，目标最需要的可压缩入门梯段既没教也没立门。省的是打字，赌的是模型猜领域 → 维持一句话输入（Q36）。
  - **Q38 = Q32**：内行课从通用软件开发选——数据库事务隔离级别与 MVCC（快照隔离 → 可串行化）。
- **2026-12-04 午间施工收口与勘误**（主干 `feat/learn1202` 尖端 `511fa4631`，集成工作树 `work/allo-learn1202`）：
  - **P3 评审修复并回**（`ec4638078` CR-01..05 / `42cdbe5e2` CR-06 / `5a199ac53` 补审）：整体 code-review 0 P0/P1/P2，6 条 P3 全部处置；`nomifun-learning` 1357/0、`nomifun-ai-agent` 1271/0（含 CR-03 错误轮不清零钉）。
  - **主树分支被外部切走**：11:44:28 主树被切到 `main`（非本波操作），当时 r4 发布构建在跑。处置 = 主树不动，集成改在专用工作树；r4 二进制以「逐 crate 分支独有字面指纹」核验为 `195eedc7f` 的干净构建（五个有差异的 crate 全命中），读数可托付。
  - [`ac13`](tickets/ac13-schedule-redline-domain-words.md) **r4 真机复验达标**：同目标结构首试即过（83.8s / 2 调用，`gd.no_schedule` 0 拒绝）；首批生长选点由通用概念罗列变为朝目标走的机理原语，「隔离级别设置」一节对声明起点偏低（Q43 待 `ac6-1` 开关臂读数一并裁）。
  - [`ac14`](tickets/ac14-output-hygiene.md) (2) 别名改措辞已落地（`0a3bc334d`，并回 `195eedc7f`；CR-06 off 臂整段全等钉）。
  - [`ac7`](tickets/ac7-complex-content-accuracy-and-edge-cases.md) **Q34 门槛勘误**（修于 `511fa4631`）：施工把「`difficulty ≥ 3`」接到了 teaches 档位（= 只限能教档），只读普查 MVCC 课程 0 / 15 命中、全快照 2 / 55——催生条款的五节样本一节都够不到；改读节点行 `difficulty` 列（MVCC 9 / 15，五节全中），回归钉「行难度而非 teaches 档位」。行难度是深度水位执法面、带批次先后成分——记入雾区。
- **2026-12-04 午后两轮开关批与 Q34 两域配对（主干代码尖端 `511fa4631`；建议表见「下一步入口」）**：
  - 两轮开关批（[第一轮](assets/ac-switch-ab-batch-2026-12-04.md) 154 次调用 / [第二轮](assets/ac-switch-ab-round2-2026-12-04.md) 74 次调用，冻结 after-r4）：[`ac6-1`](tickets/ac6-1-basis-conditional-register.md) / [`ac6-2`](tickets/ac6-2-review-mechanical-layer.md) / [`ac5-2`](tickets/ac5-2-goal-decomposition-floor-wording.md) 两轮达标（`ac5-2` 另补研究生输入结构对：入门档从重教已会的激波关系抬到地板以上）；[`ac12`](tickets/ac12-verify-math-prewrite-spin.md) 五个数值样本连击最长 3、提示句未触发，缺省 off 关票。
  - Q34 门槛勘误后重建 r5：MVCC 配对（前提省略 69% → 42%、边缘自洽 43% → 82%、跳步微升、新出失真域声明 3 处）与编程语言课配对（60% → 53%、97% → 79%、失真域声明 4 处）读数相反——**适用域条款缺省保持 off**（[`ac7`](tickets/ac7-complex-content-accuracy-and-edge-cases.md) 票留后续候选）；别名措辞与内部标记门两联一致有效，[`ac14`](tickets/ac14-output-hygiene.md) 关票，(3)(4) 写入 `ac8`。
  - 内部标记门假阳性检查：四个公式密集课时零误报。
  - 广谱闸在代码尖端全绿；P3 评审修复并回。**九个开关的缺省一个未翻**（票面：建议单列、翻前逐张报用户）。
- **2026-12-04 晚新方向两轮 grill 定案（Q47–Q57，用户「按推荐」；详见 [`ac16`](tickets/ac16-graph-lesson-web-source-grounding.md) 票面与 [ADR-0021](../../adr/0021-graph-lesson-reference-sources-web-search-reference-anchoring.md)）**：
  - **方向**：用户裁决「复杂内容的核心应该是更好地支持使用资料，尤其是使用网络搜索」。对码盘点：出问题的课全是图课课时，代码写死零资料（`service/lesson.rs:1218`）、建课校验明拒绑库（`models.rs:219`）、写作循环十个工具无一能查资料；Q34 没修好的恰是查得到的事实（引擎差异 / 版本语义 / 语言语义）。
  - **第一轮（Q47–Q51）**：先接联网搜索、自带资料后置（图课不绑库的校验不动）；全部图课课时都检索 + 严格相关性门（无贴切命中即与今天逐字节一致）；动笔前预检索、不给模型搜索工具；**参考锚定**（资料覆盖处以资料为准，窄声明须有资料支撑、没资料不写死，其余照常）；来源可见性分两步（探针只留痕，通过后做「本节参考」与零命中的节级标记）。
  - **第二轮（Q52–Q57）**：搜索纪律（每课一次、查询词机械拼、本地缓存、挑战页算不可用并冷却、30 s / 40 KB 封顶、不耗模型额度）；取全文按查询词截段；来源严格三级、第一版只注入官方文档与百科（百科直查）；资料缺席三级处理；五条达标线（已知查证类错误改对 ≥ 一半且可归属、不新增硬错、对冲每课平均 ≤ 5 处、轮数耗时 ≤ 1.2 倍、浅课时逐字节不变）；票面改线（新票 `ac16`、`ac7` 样本集 2 取消并关票、`ac8` 改依赖 `ac16`、雾区悬案按第三条路结案、词表三词条、ADR-0021）。
  - **搜索实测（决定第二轮推荐的事实）**：DuckDuckGo 顺序连发即触人机验证（间隔 5–7 s 被封、20 s 连发 4 次安全、解封约 5–8 分钟），且 `DuckDuckGoSearchProvider` 把 HTTP 202 当成功解析成零结果；结果以博客为主并带与课时同款的过度概括；维基 API 可直查；postgresql.org 全文可取，dev.mysql.com 403、docs.oracle.com 超时、mariadb.com 可取；PDF 本地不抽。脚本与存档 `%LOCALAPPDATA%/Temp/ac-live-probe/ac16-search-probe/`。

### 下一步入口（新会话接手用）

- **分支与车道**：波主干 `feat/learn1202`（已推送；代码尖端 `511fa4631`，文档尖端见 git log）。
  **主树 `work/allo` 被外部切到 `main`，不要动它**——集成工作树是 `work/allo-learn1202`
  （`git worktree add ../allo-learn1202 feat/learn1202`，已 `bun install`）。广谱闸在代码尖端
  全绿（`cargo check --workspace` / `bun run check` 均 EXIT 0）。并回 main 前 `origin/main`
  已前进 164 个提交、与本波 88 个提交零文件重叠，rebase 应无文本冲突，并后须复验。
- **冻结二进制**（`%LOCALAPPDATA%/Temp/ac-live-probe/bin/`）：`nomicore-after-r4.exe` =
  `195eedc7f`（两轮开关批用它）；`nomicore-after-r5.exe` = `511fa4631`（Q34 探针与假阳性检查
  用它）。完整性用 `scripts/fingerprint-r4.mjs` 核验。探针临时目录共 12G，并回 main 后可清。
- **等用户两件事**：① 下表逐张裁决翻缺省（票面：建议单列、翻前逐张报用户；翻 = 两张
  `switches.rs` 缺省值 + 对应「缺省 off」单测的小提交，ac6-1 与 ac6-2 须同批）；② 并回 main
  （一次 PR，等通知）。

#### 翻缺省建议表（2026-12-04，两轮开关批 + Q34 两域配对）

| 开关 | 票 | 证据 | 建议 | 置信 |
| --- | --- | --- | --- | --- |
| `NOMI_LEARNING_BASIS_REGISTER` | `ac6-1` | 两门独立课（研究生 / 工科本科）purpose 切口 日常 5/5 → 领域 5/5；教练 system 跨课程跨轮字节稳定；两门零基础课字节级不回归；组合臂干净 pass | **翻 on** | 高 |
| `NOMI_LEARNING_SCOPE_SELF_CONSISTENT` | `ac6-1` | on 臂五批排除全为真侧面；off 臂两批里一批把兄弟概念写进排除；零基础课独立织入 ×2 无回归 | **翻 on**（与上一行同批） | 中 |
| `NOMI_LEARNING_REVIEW_FRAGMENT_COMPACT` | `ac6-2` | 同一份教练稿（缓存回放逐字节证明）：降级放行 → 有效打回 → 点修 → 干净 pass；on 臂四批零降级 | **翻 on**（须与 ac6-1 同批：「无降级放行」要两族同开） | 中高 |
| `NOMI_LEARNING_REVIEW_CANDIDATE_NOUNS` | `ac6-2` | 候选词由整句切片变原子名词；挂号表逐字死因减而不灭；只在 `REVIEW_CONTEXT_V2` on 时生效（V2 现缺省 on） | **翻 on**（与上一行同批） | 中 |
| `NOMI_LEARNING_STRUCTURE_FLOOR_WORDING` | `ac5-2` | 七跑零拒绝零告警无回归；terrain 相与门数组逐字节不随开关移动；研究生输入上入门档从「重教已会的激波关系」抬到地板以上（2/2） | **翻 on** | 中 |
| `NOMI_LEARNING_ALIAS_WORDING` | `ac14(2)` | 「旧称」伪影两联 3 + 6 → 0；「亦称」括注自然 | **翻 on**，配套两改（「别处也叫」进门词表、每概念仅首现括注一次） | 高 |
| `NOMI_LEARNING_INTERNAL_MARKER_GATE` | `ac14(1)` | 机械门零模型可见；九课真机零假阳性（含四个公式密集课）；拦截面只有单测钉，真机上没被真阳性检验过 | **翻 on** | 中高（无副作用）/ 低（拦截有效性） |
| `NOMI_LEARNING_APPLICABILITY_CLAUSE` | `ac7` Q34 | 两域配对读数相反：MVCC 前提省略 69% → 42%、边缘自洽 43% → 82%；编程语言课 60% → 53%、97% → 79%；两联都新出「格式正确内容错误的适用域声明」（3 / 4 处） | **保持 off**（后续候选见 `ac7` 票） | — |
| `NOMI_LEARNING_VERIFY_SPIN_HINT` | `ac12` | 五个数值样本连击最长 3，提示句一次未触发 | **保持 off**（票已关，复测条件在票面） | — |

- **读数索引**：开关两轮批 [第一轮](assets/ac-switch-ab-batch-2026-12-04.md) /
  [第二轮](assets/ac-switch-ab-round2-2026-12-04.md)；Q34 两域配对
  [MVCC](assets/ac7-q34-applicability-probe-2026-12-04.md) /
  [编程语言机制](assets/ac7-q34-pair2-programming-review-2026-12-04.md)；[整体 code-review](assets/code-review-2026-12-04.md)。
- **留下不立票的候选**（记录在案）：① 修复环收尾不决断——《压强系数》审计已清后仍逐轮润色
  十轮不调用收尾，打满 20 轮预算后靠三轮收尾段发布（两轮真机同一课复现两次）；② 课时语域
  开关不翻已存节点正文（语域在生长时定）；③ 适用域条款的「声明域抽查」闸与「声明须带例子」
  形态（`ac7` 票）；④ 约束类核算 / 图文一致（已写入 `ac8`）。
- **当前在做（2026-12-07）**：[`ac16`](tickets/ac16-graph-lesson-web-source-grounding.md) **两轮完成、缺省
  保持 off**。第一轮 3/12 覆盖、7 处改对（全有依据、0 反写）；第二轮 9/12 覆盖、官方文档首次命中
  （MS Learn ×2、Rust By Example ×1）、5 处改对、但新增矛盾 5 处、达标线 1/2 未过。**同轮修掉两处产品
  缺陷**：搜索失败不连坐百科（`87a8f8f2f`）、同文重复注入（`2bdca99d7`）。**待用户裁决（产品层）**：
  免密钥搜索通道可被整段挑战（2026-12-07 实测，600 s 冷却后自行恢复）——带密钥服务 / 国内可达引擎 /
  退回自带资料，三者取一。**下一波候选**（复审按杠杆排序）：URL 去重 + 丢桩页、修相关性门对百科的
  误杀（最大覆盖杠杆）、直查须标题匹配、概念课优先概念页并压 8 KB、参考锚定条款加「点名实现 / 版本
  的规则须归属或对冲」。
- **下一波**：`ac11`（排除词漏提取，需独立前后对照）、`ac8`（复杂出题线，改依赖 `ac16` 探针
  结论）、`ac15`（计划视觉降级，归 `ac8` 线探针）。
- **接手须知**：
  - 实机复现用隔离快照，勿动活库 `Nomi-dev`：`VACUUM INTO` 出 DB + 复制 `encryption_key` / `config.yaml` / `storage-generation` + 改写三份工作根绑定（`.nomifun-work-root-binding.json` / `.nomifun-work-root-owner.json` / `dataset-v3.json`），启动须带 `--data-dir` 与 `--work-dir` 同指向快照目录。
  - 真机二进制用 `NOMI_CHANNEL=dev cargo build --release -p nomifun-app --bin nomicore`（渠道是编译期的；debug 二进制有栈溢水线）。课时生成没有 smoke 子命令，走 `POST /api/learning/lessons/{id}/generate?wait=true`（对 `content_generated` 幂等，先复位标志）。
  - 课时生成的逐轮真相在 `<data-dir>/observation/learning-live/<date>/lesson-rounds.jsonl`（`ac3` Step 1 新增，常开）；坏 JSON 现场在 `diagnostics/failed-provider-sse/*.json` 的 `malformed_args_excerpt`。**课时面的 prompt 全文在现行二进制不落盘**（两个 ArchivingCompleter 都只包生长 completer）。
  - 网关对相同 prompt 有确定性缓存：生长面 / 结构面的单发调用类 A/B 两臂输入至少一字之差；同一份教练稿可借缓存重放做干净对照。
  - 迁移 073 之前的快照里课程行 `learner_basis` 为 NULL——语域开关读课程行（无回执兜底），不播种就退化成字节级缓存回放。
  - 测试课程 `01a23988-5fd5-7dc0-a306-f544e4d4f464`（SWBLI）仍在活库中：《边界层》`01a23994-5284-7a10-9a33-ce71829b8fa2` 与《雷诺数》`01a23994-5288-7323-8872-6682d76539fd` 是 `ac9` 的现成复现对象；编程课《递归调用》`01a1e3b1-082e-74f0-bc91-611341b88946` 是另一门课的第三形态。`ac4` 探针 A3 课 `01a23b83-d5c6-7273-95bf-b963589e0c02` 在 `ac4-probe/growth-A3/snap`。

## 五、Not yet specified（雾区）

- 进阶/熟手用户的产品边界定位：学习图是否要原生支持「专家直入免证区」，还是把带一手论文/教材的深水专题明确引导至 `traditional` v2 知识库模式？探针已证明基础声明能抬地板（路线 2 胜出），路线 1（结构块级声明）与路线 3（产品分流）本波不做。**2026-12-04 晚部分结案（Q47 / Q57）**：深水专题走第三条路——图课自己联网找参考来源（[`ac16`](tickets/ac16-graph-lesson-web-source-grounding.md)，[ADR-0021](../../adr/0021-graph-lesson-reference-sources-web-search-reference-anchoring.md)）；「专家直入免证区」与产品分流仍不做。
- 联网参考来源的开放问题（`ac16` 探针读数后议）：学习者自带资料要不要进图课；社区权威来源（cppreference / MDN / Stack Overflow）注不注入；论文 PDF 抽取；带密钥搜索服务；来源的界面呈现与零命中节级标记。
- DuckDuckGo 反爬是运行约束：起名门的并行扇出在本波日志里成功过（一批 10 次），但图课课时「每课一次搜索」上线后搜索量上升，是否换提供方等 `ac16` 读数。
- `expert` 档在有基础声明时塌缩到 1 块是否可接受——等 `ac6-1` / `ac5-2` 的结构臂 A/B 数据。
- 「一键标为已会」建议入口（`ac5` Q27 不做）。
- 存量课在界面上补录基础声明的入口（`ac10` 只做接口补传，不做补录界面）。
- 《边界层》课时为迁就「不教厚度的定量定义」自造「u 恰好回升到外部值 6.0」判据——闸门过宽与教学失真的因果链，作为 `ac7` 的输入。
- `ac7` 样本集 2（KB 权威资料锚定对照）与「成立前提与失效边界」写作条款（Q34）——等样本集 1 结果。**2026-12-04 晚**：Q34 已探针（缺省不翻）；样本集 2 取消，「纯生成 vs 资料锚定」对照改由 `ac16` 的 off / on 两臂承担。
- **Q34 条款门槛的尺子**：节点行 `difficulty` 是教练生长批的深度水位执法面（首批缺省 2，带批次先后成分），不是纯主题深度——首批深水节点多落在 2 档、够不到「≥ 3」的门槛（SWBLI 样本 2/2/2/2/3 只覆盖一节）。更合适的触发面（声明在场？teaches 档位 ∪ 行难度？）等 Q34 探针读数与档位语义（`ac5-2`）再议。
- 适用域声明条款的形态：泛泛条款两域读数相反、且逼出「格式正确内容错误的声明」——「声明域抽查」机械闸（点名的引擎 / 级别 / 语言须各配成立例与失效例）与「声明须带例子背书」是两个候选，立票前先探针（`ac7` 票）。
- 修复环收尾不决断：《压强系数》审计已清后仍逐轮润色十轮不调用收尾、打满 20 轮预算后靠三轮收尾段发布（两轮真机同一课复现两次）——候选小票，未立项。
- 课时语域开关对已存节点正文无效：语域在生长时随 `purpose` 定下（`ac6-1` 课时语域臂实证）；既有课语域翻新需配合生长侧或 `purpose` 重写。
- 评审线 B（声明基线放行）：声明在场时评审更准（样本 = 1、负例未测），不立项，留观察。
- ~~建课输入口加水平预设快捷项~~：2026-12-03 晚已探针否决（见 Q37），除非将来有「按领域定制预设词」的新证据，不再重开。
