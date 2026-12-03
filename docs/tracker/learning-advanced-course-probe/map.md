# Map: 进阶复杂课程实测发现与待验证问题（ac1–ac8）

<!-- wayfinder:map -->
<!-- 状态：**A 组已收口（ac1/ac2/ac3 关闭、ac9 待取证），B/C 组待深入分析验证**（2026-12-03）。
     本波源自 2026-12-03 针对学习模块「进阶/复杂场景」的讨论与真机实测
     （测试课程：`01a23988-5fd5-7dc0-a306-f544e4d4f464`《空气动力学-跨声速
     激波-边界层干扰（SWBLI）机理分析与流动控制》，模型 `AIPC-deepseek-v4.1-flash`，
     数据目录 `%LOCALAPPDATA%\Flowy\Nomi-dev`）。
     所有票面当前均为 `type: research`（待深入分析与探针验证），不预先锁死
     实现方案；验证结案后再按结论转 `task` 票施工。 -->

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
| `ac9` | `scope_boundary_hit` 闸门在硬学科课程上死磕（排除词是不可回避的近邻概念） | research | — | open | [tickets/ac9-scope-boundary-hit-hard-discipline-deadlock.md](tickets/ac9-scope-boundary-hit-hard-discipline-deadlock.md) |

### B 组：高起点 / 中间态场景架构瓶颈（问题一核心线）

| ID | 票名 | 类型 | 依赖 | 状态 | 文件 |
| --- | --- | --- | --- | --- | --- |
| `ac4` | 建课弹窗缺失基础声明/程度声明输入口与前后端契约断层 | research | — | open | [tickets/ac4-create-modal-missing-basis-and-proficiency.md](tickets/ac4-create-modal-missing-basis-and-proficiency.md) |
| `ac5` | 已会声明在进阶与中间态场景下的覆盖天花板与地板以下失灵 | research | `ac4` | open | [tickets/ac5-basis-declaration-ceiling-and-open-floor.md](tickets/ac5-basis-declaration-ceiling-and-open-floor.md) |
| `ac6` | 进阶课程首批生长撞死零基础封闭评审门（130 碎片 / 7.3 万思考 / 降级放行） | research | `ac4` | open | [tickets/ac6-advanced-growth-review-closed-world-clash.md](tickets/ac6-advanced-growth-review-closed-world-clash.md) |

### C 组：复杂内容教学有效性与出题质量（问题二核心线）

| ID | 票名 | 类型 | 依赖 | 状态 | 文件 |
| --- | --- | --- | --- | --- | --- |
| `ac7` | 复杂高阶内容正文的隐性降维、前提省略与边缘场景失真验证 | research | `ac4` | open | [tickets/ac7-complex-content-accuracy-and-edge-cases.md](tickets/ac7-complex-content-accuracy-and-edge-cases.md) |
| `ac8` | 复杂内容试题设计质量瓶颈、机械验证缺口与高阶练习形态探索 | research | `ac7` | open | [tickets/ac8-complex-quiz-quality-and-higher-order-formats.md](tickets/ac8-complex-quiz-quality-and-higher-order-formats.md) |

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

### 下一步入口（新会话接手用）

- **分支**：`feat/learn1202`（已推送至 `origin/feat/learn1202`，`main` 零改动；临时 worktree 已清理，直接从主仓库切该分支或按需新建 worktree）。
- **零依赖可立即开工**：`ac4`（建课弹窗缺 `learner_basis`/`proficiency_statement` 输入口，B/C 组的前置）、`ac9`（`scope_boundary_hit` 死磕，先做 finding 分类账取证）。
- **依赖 `ac4`**：`ac5`、`ac6`、`ac7` → `ac8`。
- **接手须知**：
  - 实机复现用隔离快照，勿动活库 `Nomi-dev`：`VACUUM INTO` 出 DB + 复制 `encryption_key` / `config.yaml` / `storage-generation` + 改写三份工作根绑定（`.nomifun-work-root-binding.json` / `.nomifun-work-root-owner.json` / `dataset-v3.json`），启动须带 `--data-dir` 与 `--work-dir` 同指向快照目录。
  - 课时生成的逐轮真相在 `<data-dir>/observation/learning-live/<date>/lesson-rounds.jsonl`（`ac3` Step 1 新增，常开）；坏 JSON 现场在 `diagnostics/failed-provider-sse/*.json` 的 `malformed_args_excerpt`。
  - 测试课程 `01a23988-5fd5-7dc0-a306-f544e4d4f464`（SWBLI）仍在活库中，《边界层》节点 `01a23994-5284-7a10-9a33-ce71829b8fa2` 是 `ac9` 的现成复现对象。

## 五、Not yet specified（雾区）

- 进阶/熟手用户的产品边界定位：学习图是否要原生支持「专家直入免证区」，还是把带一手论文/教材的深水专题明确引导至 `traditional` v2 知识库模式？待 `ac4`/`ac5`/`ac6` 探针数据出炉后裁决。
- `ac9` 选型（限定语感知排除词提取 / 上游自相矛盾 `scope` 约束 / danger 集合不变熔断）：待拉出 R30/R41/R50 完整 finding 分类账后裁决。
