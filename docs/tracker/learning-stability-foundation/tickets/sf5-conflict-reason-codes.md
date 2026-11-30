---
id: sf5
title: 学习域拒绝分因——409 带原因码，前端按原因映射词典
type: task
status: closed
assignee: zhangyj
blocked_by: []
part_of: map.md
---

## Question

所有 409 一律显示「当前有任务正在进行，请稍后再试」，把永久性条件说成
瞬时忙（报告 G3 G22 G32）：

- `errorMessage` 只按 status 映射（`pages/learning/utils.ts:135-149`）；
  后端 `AppError::Conflict` 承载的语义包括 `课程已归档`、`课程还没有知识
  结构快照`、`learning graph growth is not configured`、`quiz due but no
  covered node has objective questions`、课时已学完再跳过。
- 结构化通道已在：错误体有 `code` + `details`
  （`crates/backend/nomifun-common/src/error.rs:146-154`）；学习域只用裸
  `Conflict(String)`，前端靠正则猜（`utils.ts:159-174`）。
- 同根两处：`pollLessonTask` 抛 `task.detail` 被压成通用句，
  `lessonGenTaskFailed` 不可达（`hooks/useCourseLearning.ts:61`）；失败
  面板「错误详情 / 复制详情」空心
  （`components/CourseGenerationProgress.tsx:478-501`）。

o1 波「后端原文一律不上 UI」在此矫枉过正：需要的是**原因码 → 词典句**，
不是按 status 一刀切。

## 上游参考

- #244 `df35ea8`（换一项窗口拒绝分因：按序核查报真实原因）；#240/#243
  `40df10f`（`humanize_busy_rejection`）。

## R

- **R-a 原因码**：学习域 409 按语义带稳定原因码（走既有 `details` 通道），
  首批：`generation.busy`、`quiz.not_due`（已有报文格式，收编）、
  `quiz.no_questions`、`quiz.round_superseded`、`lesson.already_settled`、
  `course.archived`、`course.no_structure`、`generation.not_configured`。
- **R-b 词典映射**：`errorMessage` 先取原因码再落 status 兜底；每个原因码
  一条 zh-CN + en-US；原文仍只进 console。
- **R-c 任务失败原因**：任务快照 failed 行带原因码，`pollLessonTask` 经同
  一映射。
- **R-d 失败面板**：「错误详情」展示映射句，或撤掉该钮。

## 约束

- 开工先读 `scripts/check-error-surface` 契约闸；公共错误枚举既有语义
  不动，只给学习域加码。

## Acceptance

- 每个原因码对应词典句的单测（双语）；归档课操作不再显示「任务进行中」。
- `cargo test -p nomifun-learning`、`check:i18n`、`check-error-surface` 绿。

## 回退条件

- 原因码通道与 error-surface 契约冲突且无法并存 → 退回仅 R-c/R-d。
  （复核后此条件不成立，见下。）

## 影响面复核订正（2026-11-29）

- **「走既有 details 通道」无现成构造器**：`Conflict(_)` 的 `details` 恒
  `None`（`nomifun-common/src/error.rs:244`），`code` 恒 `"CONFLICT"`
  （`:209`）。需新增 `AppError` 变体 + 构造器（形如
  `conflict_with_details(message, details)`），**Display 必须仍是
  `Conflict: {message}`**——否则通配落点静默漂移：`generation/attempt.rs:47`
  落进 `_ => Rejected`（取消被当数据性失败进重试）、`SVC:1891` 的
  `matches!` 失配。先例：`ConversationTurnAdmissionConflict`（`error.rs:82-87`）、
  按报文派生 code（`:202-208`）。`error_details()`（`:231-247`）与
  `nomifun-api-types/src/response.rs:89-98` 的第二序列化点自动跟随。
- **首批原因码覆盖不足**：学习域 67 个 Conflict 构造点，票面八个码只覆盖
  30 个。漏掉的最大一类是**「已取消」18 处**（`CANCELLED_MESSAGE`「生成已被
  用户取消」）——取消后的 409 同样显示「任务进行中」。增
  `generation.cancelled`（可复用已有「生成已取消」句）。其余未覆盖：并发
  竞速 2、重名 1、课时状态前置 8、概念登记/别名 5、通道关闭 2、取消不支持 1。
- **`generation.busy` 首批不动**：忙是唯一「409 即忙」恰好正确的类，迁移
  收益为零而改动面最大（5 处 Rust 测试、`skipped_busy`、CLI 2 处、2 处
  生产 `matches!`、前端 `isGenerationConflict` ×4 依赖 `already running`
  逐字）。只给被误报的语义加码。
- **两处 409 旁路不走 `errorMessage`（必须纳入 R-b）**：
  `useQuizSession.ts:149-160`（非未到期 409 → `conflictBusy` + 自动关窗）、
  `LearningGraphWorkspace.tsx:418`（任何 409 都显示「结构生成已在进行中」）。
  学习页的 409 判断点仅 5 处（另 3 处在 `utils.ts:139/:160/:171`）。
- **`errorMessage` 单源全覆盖**：学习页内 53 处调用、18 个文件，改单源即
  全覆盖、调用点零改动。学习页外的同名函数是 billing / browser /
  supportChat / conversation / skill 各页的本地函数，零波及。
- **`quizNotDueTrigger` 退役正则的前提**：`details` 需带 `settled/trigger`
  数值；否则保留正则兜底。
- **R-c 任务失败码另立小族**：课时任务失败主因是重试耗尽、校验不过、
  超时，不是 Conflict（`lesson.rs:824/842`，9 个 `finish_failed` 写入点）。
  码族：取消 / 耗尽 / 打回 / 中断。任务快照 `detail` 读者两处
  （`useCourseLearning.ts:61`、`GrowthTaskPill.tsx:70/105/129`）。
- **系统动作簿排除（第三个「原文猜原因」面）**：`systemActions.ts:61-68`
  用 `/conflict|already running/i` 归类，所有 Conflict 都显示「有同类任务
  正在进行」；结构化需迁移（`070:1111-1129` 的 `reason TEXT`）——另票。
- **error-surface 四件全不触发**：`check-error-surface-contract.mjs` 只读
  探针自己的源文本；探针（`check-error-surface.mjs`，且不在 `check` 链）
  测的是 `/test/error-surface` 的会话错误卡夹具，零学习页引用。R-d 若选
  撤钮会打红 `CourseGenerationProgress.render.test.tsx:246-268/:289-295`
  与 `presentationDensity.test.ts:33-63`——选「展示映射句」。
- **与 o1 裁决的关系**：o1 施工句是「按 status/body 内容映射」，禁的是
  「原文一律不进 UI」。不翻案的三条件：原文仍只进 console；
  `isGenerationConflict` 四处零改动；只修订「409 一律 `conflictBusy`」。
  `errorSurface.test.ts:98` 用例名「零改动」要跟着改。
- **验收订正**：加变体后 `nomifun-app-server/src/lib.rs:709-745` 是全仓仅有
  的两处无通配穷举之一——只跑 `cargo test -p nomifun-learning` 编译不到它。
  补 `cargo check --workspace`；CLI `learning-smoke` 三处运行期断言
  （`:2197/:2537/:4050`）迁移后编译不红、跑 smoke 才红——补 smoke quiz 与
  basis 两臂。新增键后须 `bun run gen:i18n`。
- **`BackendHttpError` 已暴露 `details`**（`ui/src/common/adapter/httpBridge.ts:218-266`），
  两个宿主都走 `fetch` 解析响应体并保留 `details`——**common 层零改动**。
  先例 `conversation/platforms/conversationSendRecovery.ts:20-27`。
- **sf5 ↔ sf11**：sf11 保留 409 + `quiz.no_questions`，由前端按码走独立
  分支；本票只定词典句「本课暂无可检测的题目」。

## Resolution

**结论速览**：三段落地（集成分支合并提交 `c6e50b133`；票提交 A `d6b54483f`
后端通道 / B `15e238772` 前端映射 / C `86620a5e0` 测试隔离）。合并后主仓
验证：learning 三跑 **1175 / 0**（间歇失败未再现）、common **282 / 0**、
api-types **766 / 0**、app `--lib` 36+20 / 0、下游 `cargo check` 过；前端
typecheck、学习页 **608 / 0**、i18n 12600 键、五 check 全过。

**范围 A · 后端通道**：

- 新变体 `ConflictWithDetails(String, Value)` + 构造器 `conflict_with_details`
  + 谓词 `is_conflict()`（`nomifun-common`）。**两变体共用
  `#[error("Conflict: {0}")]`**——Display / status 409 / code CONFLICT /
  HTTP error 文本与等价裸 `Conflict` **逐字相同**，由 5 个 common 测试钉住
  （含 envelope 与 wire 对比）；47 个构造点均有报文不变断言。`app-server`
  的无通配穷举 match 已补臂。
- 学习侧单源 `crates/backend/nomifun-learning/src/conflict.rs`：**9 码、
  47 个构造点**——`generation.cancelled`×18（报文不变）、`quiz.not_due`
  （报文不变 + `details` 带 settled/trigger）、`quiz.no_questions`、
  `quiz.round_superseded`×3、`lesson.already_settled`、`course.archived`×9、
  `course.no_structure`×2、`capability.not_configured`×12、
  `lesson.cancel_not_supported`。
- **遗留未加码（首批不加，前端走 status 兜底）**：busy 类 2
  （`service/mod.rs:369`、`generation_tasks.rs:380`）、并发竞速 3
  （`quiz.rs:499`、`progress.rs:852`、`xp.rs:72`——第三处是 sf7 R4 新增）、
  重名 1（`course.rs:703`）、课时状态前置 8、概念登记 / 别名 5、通道关闭 2。
- `generation.busy` 未动；`generation/attempt.rs` 与 `SVC` 的通配谓词改用
  `is_conflict()`（两变体都识别——变异核验：旧谓词对新变体红）。

**范围 B · 前端映射**：

- `errorMessage`：409 时按 `error.details.kind` 查原因码 → 词典映射表；未命中
  落 status 兜底。`quiz.not_due` 走现有 `quizNotDueHint`（`{{trigger}}` 取
  `details.trigger`，正则保留兜底）。
- **两处 409 旁路已按码分流**：`useQuizSession` 的 `start()` catch（纪元守卫
  之后、409 分支之内——sf1 定的契约位置）；`LearningGraphWorkspace` 的结构
  重生成（只有 `isGenerationConflict` 才显示专门句，其它走 `errorMessage`）。
  `isGenerationConflict` 四处调用点零改动。
- **o1 三条件保持**：后端原文仍只进 console；只修订「409 一律
  `conflictBusy`」；`errorSurface.test.ts` 的「零改动」用例名已随修订更新。
- 词典：9 码各一条 zh-CN + en-US（口语化、无内部词；`quiz.no_questions`=
  「本课暂无可检测的题目」等）；失败面板「错误详情」不撤钮——映射变具体后
  它自然有货（R-d 按 B 方案落地）。

**范围 C · 测试隔离修复**：

- 补 **4 处** `#[serial]`（全在 `service/tests.rs`）：
  `growth_auto_triggers_on_lesson_completion`（票面指定）、
  `auto_arm_consumes_verdict_and_setting_off_disables`、
  `auto_refill_reentry_slot_lock_blocks_second_batch_same_cycle`、
  `ready_set_follows_cross_course_tier_coverage`。
- **系统筛（AST 全 crate 扫描）：102 个触 env 测试全部已有 serial，缺失 0**
  ——立票时点名的 `mod.rs:6908` 两条在当前尖端已是 serial（票面行号随 sf24
  漂移），未改动；另 3 个非串行 auto-kick / verdict 测试判定与缺省值无关，
  保持并行。
- `wait_for_growth_batch` 注释按 sf7 勘误更正归因（10s 上限保留作鲁棒性）。
- **验收达成：learning 全量 10 连跑 1175 / 0 ×10**（墙钟 26–38s/次）——
  env 竞争根因（sf7 Resolution 勘误）的间歇失败不再出现。

**计量**：gc 后首建 5m07s；下游 check 8m08s、app lib 7m46s；磁盘
92G → 76G（峰值 74G）。实施曾因用量上限中断一次（33 文件零提交态），经
SendMessage 恢复现场后完成——半成品零损失。
