# Flowy 独立 Work 提示词与工具装配映射（H2）

本文记录常规独立 Work（文件任务、明确 `reply_in_chat` 聊天答复、同任务续写/修订）系统提示重建的来源段与符号映射、允许替换、偏差及 H3–H5 未实现挂账。内部应用 Work（`task.is_application()`）、主聊（`concierge.rs` + `prompts/concierge.md`）与复核 Report（`concierge.rs` 的 `report` + `prompts/report.md`）不串用本提示。

## 基线、写集与组装顺序

- **生产落点**：[work.rs](../crates/flowy-pa-harness/src/work.rs) 的 `run` 调用 [work/prompt.rs](../crates/flowy-pa-harness/src/work/prompt.rs) 的 `build` 一次性组装可信 `system_prompt`，传给 `pi::run`；工具面仍由 `work.rs` 的 `tools` 按真实可用能力生成，`pi.rs` 的出口、密封后汇总替换（`No tools are available`）与工具循环约束完全不变。
- **固定顺序**（对照 `buildPromptPrefix` → `buildSystemPrompt` 的 `prefix` + `contextSuffix` 与 `prepareSetup` 的 `chatInstructions` 拼接）：
  1. 共用角色前缀：`prompts/work.md`（身份、独立 Work 任务根上下文、可信规则与不可信数据边界、能力与诚实底线、隐私与外发边界）。
  2. 按真实工具与深度组装：`# Tools and depth for this turn`（`work/prompt.rs` 只写本轮 `tools` 实收工具的指导、`Depth` 档位、当轮编辑底稿/材料/上轮答复/反馈/指定本地来源/已授权网页工具的模板说明；不含任何用户原文）。
  3. 各自交付指令：文档分支 `# Document delivery`（`work/prompt.rs`，走 `execute_action` + `core:show_file` 资产协议暂存供审）；`reply_in_chat` 分支 `prompts/answer.md`（`# Chat answer delivery`，直接在最终答复给出完整答案，不教任何文件或投递工具）。
  4. 仅任务根拥有的完整适用任务后缀：`prompts/task.md`（`## Your answer`），以 `SECTION_DIVIDER`（`\n\n---\n\n`）与其他可信块统一分隔接在末尾，两个分支共享；内部应用 Work、Main、Report、非任务根路径均不追加。
- **静态/动态边界**：母版 `sessionSetupOf` 的 `systemPrompt`/`fingerprint` 与 `session-setup.ts` 的 `SessionSetup`/`setupFingerprint` 只把稳定指令与工具 schema 计入 setup；Flowy 每个 Work 修订按当轮 `Task` 与实收工具重新生成 `system_prompt`。用户 Brief、后续输入、复核反馈（`task.feedback`）、上传材料（`references`）、编辑底稿（`private_draft`/`last_delivery`）、上轮答案（`previous_answer`）只经 `pi::Input` 的用户消息或 `with_reference` 数据进入 `Context.messages`，绝不拼进 `system_prompt`。
- **模型选择**：沿用 `resolve_work`（或宿主默认 `host.model`/`host.stream`）按任务解析出的 `model` 传给 `pi::run`，对应 `buildSessionParams` 的 `resolution.model`；不在提示中写死模型名，不改 Pi 的思考级别或重试预算。
- **许可与品牌**：公开提示词与本文仅使用 `Flowy` 品牌；上游参考母版为 MIT 许可，归属与许可全文见仓根 [NOTICE](../NOTICE)。提示与本文不含上游项目名、本机物理路径、AI 署名或第三方助手/模型品牌。

## 来源段与符号逐项映射

参考母版文件均位于仓内 `.scratch/reference/`。

| 来源文件与符号/段 | Flowy H2 落点 | 覆盖与允许替换 | 偏差与未移植挂账 |
|---|---|---|---|
| `agents/main.yaml` 的 `systemPromptPrefix`（L26–58） | `prompts/work.md` 首段身份 | 保留核心 dedicated agent 根身份并替换为 `Flowy`；改为单个独立任务根执行者，按 brief 与有序后续请求推进 | 不移植查信（`core:mail_*`）、邮箱提醒开关说明、子代理路由（`assistant:assistant`/`assistant:explore`/`coding:coding`）、`routine-from-chat`/`propose_routine` 与 `system:*routine*`、`workflow-studio:design-workflow`、`defer` 与事件目录、`system:send_feedback`、`core:set_agent_name`、记忆优先与主动记日记（均无对应工具；H4/H5） |
| `system-prompt.ts` `buildPromptPrefix` / `ownBlock` / `SECTION_DIVIDER` | `work/prompt.rs` 用 `\n\n---\n\n` 分隔主要可信块 | `ownBlock` 置于前缀前部，后接能力与工具块；采用固定分节而非字符串补丁 | `material.charter`（`# Charter`）、`material.identity`（`# Identity`）当前无注入源，不虚构（H4） |
| `system-prompt.ts` `ASKING_SECTION` | `work/prompt.rs` 在 `ask_question` 实收时生成提问小节（`prompts/answer.md` 同步引用 `ask_question`） | 保留“只有显著改变方向才问、否则说明假设继续、长任务先给简短计划不等批准”原则 | Flowy Work 实装结构化提问工具 `ask_question`（`work/question.rs`）：参数为 `questions` 数组（`single`/`multi`/`text`，可枚举给 `options` 与推荐 `defaults`），仅受理信息提问、拒绝审批参数，渲染文本 ≤1000 字符，调用后挂起等答，不用 `progress_report` 或正文代替提问；此为 Work 结构化提问工具，非主聊交互卡，主聊 `ask_question` 交互卡仍属 H3 缺口 |
| `system-prompt.ts` `buildSystemPrompt` | `work/prompt.rs` 四段连接顺序 | 共用前缀 → 工具与深度 → 各自交付说明 → `task.md`（`contextSuffix` 位置） | `memory.index`、`projects`（`PromptMemory`）未接入，不在提示出现（H4）；`DIAGRAMS_SECTION` 依赖卡片画布（`widgets === "card"`），H3 缺口不移植 |
| `system-prompt.ts` `runtimeSection` / `delegatorRuntimeSection` / `COMMAND_LINE_TOOLS_SECTION` | 未移植 | 无 | 物理 profile/应用目录、`~/.` 路径、`internalApiBaseUrl`、持久浏览器、内部邮箱地址、`gh`/`git`/`discord` shell、`device:` 动作、`core:personal_data_*` 均非本 Work 工具面且违反禁暴露物理路径约束（浏览器/本机文件与目录 H4，外部设备与命令行服务 H5） |
| `agent-session.ts` `prepareSetup`（L1386–1417）、`sessionSetupOf.systemPrompt`（L1297–1301）、`buildSessionParams`（L1921–1969） | `work.rs` `run` + `work/prompt.rs` `build` | `prepareSetup` 对 `kind === "conversation" && !isSubagent` 调 `chatInstructions` 并把非空结果 join 进 `contextSuffix`，提示在 setup 内只构建一次；Flowy 对任务根常规 Work 每轮一次性构建完整可信 `system_prompt` 交给 Pi，非根/子代理/内部应用/Report 不追加任务后缀 | Flowy 无长活 SDK 会话复用，`openSession`/`fingerprint` 的会话轮换与 renewal 机制不属 H2；`reasoningEffort` 沿用 `pi.rs` 既有配置不改 |
| `conclusion.ts` `taskChatInstructions`（L80–90） | `prompts/task.md`（仅任务根常规 Work 追加） | 对应 `triggerKind === TASK_CHAT_TRIGGER_KIND` 时返回 `TASK_ANSWER_INSTRUCTION` 的任务对话后缀定位 | `TASK_CHAT_MEMORY_INSTRUCTION`（`<chat_memory>` 与 `memory/chats/`）未接入，不进入 `task.md`（H4 缺口） |
| `conclusion.ts` `TASK_ANSWER_INSTRUCTION` `## Your answer` 第 1 段（L57） | `task.md` 第 1 段 + `answer.md` / 文档交付段 | 保留 Concierge 发起并整段读取最终答复、原句 `"in the language of the guardian's request as your brief gives it"`，补明材料/反馈语言不改变答复语言 | 母版“写工作目录并在答复里放绝对路径 Markdown 链接、设备目录先复制”替换为 Flowy 资产协议：文档经 `core:show_file` 暂存、宿主复核后附到原请求，禁止物理路径与虚构链接 |
| `TASK_ANSWER_INSTRUCTION` 第 2 段（L59，`show_card`） | 未移植（仅 `task.md` 不出现卡片指令） | 行程/对比表仍按普通 Markdown 正文表达 | `show_card`、卡片 `range`/`callout` 与卡片转发不存在（**H3 回报卡片缺口**），不在提示承诺 |
| `TASK_ANSWER_INSTRUCTION` 第 3 段（L61，禁直发主聊） | `task.md` 第 2 段 | 明确禁止自行向主聊或 Concierge 会话发消息（含模拟消息），成果只能经宿主复核与 Concierge 转达 | 母版 `system:send_message` 工具名不出现（防引导不存在动作）；Work 工具面无 `say`/`chat_*` |
| `TASK_ANSWER_INSTRUCTION` 第 4 段（L63）与 `tools.ts` `progressReportTool`（L418–454）、`MILESTONE_MAX_CHARS` | `work/prompt.rs` 在 `progress_report` 实收时生成里程碑段 | `plan_set`（计划已定）与 `phase_done`（重要部分完成）、≤300 字符、数字/编号精确保留；绝不用于提问、失败、计时器周期更新或最终结果；不算交付；Concierge 决定分享内容 | Flowy 里程碑写入本任务 `progress`（`work.rs` `report_progress`），主聊侧 `<task_events>`/`milestone:` 周期播报与展示属 **H3**；工作完成仍由独立 Report 轮复核交付，不合并进 Work 后缀 |
| `TASK_ANSWER_INSTRUCTION` 第 5 段（L65，`RECURRING_PREFIX` / `Recurring:`）与 `conclusion.ts` `recurringOf`/`answerBody` | 未移植协议，仅在 `task.md` 写调度边界 | `task.md` 禁止 Work 自行设置提醒、例行任务或未来承诺，收尾固定为 `Only the Concierge handles later notifications and scheduled reminders.` | Flowy 未解析 `Recurring:` 行、无 `defer`/排程工具，不能输出伪协议行或假装剥离已实现（周期任务与提醒代设属 **H3** 缺口；`answerBody` 剥离逻辑不改） |
| `tools.ts` `buildConciergeTools` 中 `progressReportTool` 挂载条件（L456–470：`!isSubagent`、根会话 key、`!chat.parentSessionId`、`TASK_CHAT_TRIGGER_KIND`） | `work.rs` 只对 `!task.is_application()` 的常规 Work 调用 `work/prompt.rs` `build` | 对应“只有任务根本身的会话拿里程碑与任务后缀”，应用 Work 维持 `application_request().instruction` 原路径 | 子代理/分叉会话（`isSubagent`、`parentSessionId`）在 Flowy Work 尚无模型侧入口（H4 缺口） |
| `tools.ts` 其余会话工具（`say`、`react`、`show_card`、`chat_*`、`topic_*`、`card_forward`、`connect_service`、`brief_*`） | 不进入 Work 工具面与提示 | Work 不直接对主聊发言，不建任务或派生任务 | 主聊交互卡/连接卡/主动简报/话题管理属 **H3/H5** 缺口，不在 Work 提示提及 |

## H3–H5 挂账（未实现，提示不承诺）

- **H3（回报卡片与周期）**：`show_card` 与卡片参数、`card_forward` 卡片转发、`milestone:`/完整 `<task_events>` 回主聊及卡片周期展示、`Recurring:` 周期协议解析与 `recurringOf`/`answerBody` 剥离、周期排程与稍后提醒代设（`defer`/例行任务工具）。当前提示只禁止 Work 自行排程，不承诺系统已代设周期任务。
- **H4（记忆、子代理与文件工具）**：`<chat_memory>`（`TASK_CHAT_MEMORY_INSTRUCTION`）、`# Memory`/`# Projects`/`# Charter`/`# Identity` 动态材料注入、`memory/` 目录；模型侧子代理/分叉会话（`isSubagent`、`parentSessionId`、`resumeSessionId`）与委派工具；内置目录/路径文件工具（`Read` 任意文件、`Glob`、`Grep`、设备文件复制）与绝对路径链接。当前 Work 仅有本修订文件的 `write`/`edit`/`read`、有前次交付时的 `read_previous`、以及经授权绑定的单文件 `read_task_file`。
- **H5（连接、外部应用与外部数据）**：`<connections>`、`connect_service`、邮箱检索/读取（`core:mail_*`）、`system:send_message` 外部渠道主动发送、`connector:` 第三方工具箱与事件目录、`device:` 设备动作与内置浏览器。Work 的 `execute_action` 实收 schema 只含 `core:show_file` 与（若客户端安装了授权）单个受保护动作；受保护动作只能提议并由宿主走用户显式审批，提示禁止未授权外发、禁止自动携带凭据或私稿访问公开工具。

## 回归门禁

- 定向用例：`tests/work_role.rs`（文件与 `reply_in_chat` 两分支顺序与共享后缀、工具 schema 实收、非中文 brief 语言规则、同任务修订、两任务私有数据隔离、伪造 `<system>` 角色只入用户数据、所选模型透传、仅搜索能力档与受保护动作档）与 `tests/role_contract.rs` 追加的 H2 检测器反例与真实 Harness 边界测试；既有 H1 断言保持原强度不变。
- 全量门禁：`cargo test --locked -p flowy-pa-harness --all-targets --no-fail-fast -- --test-threads=1`、`cargo clippy --locked -p flowy-pa-harness --all-targets -- -D warnings`、`cargo fmt --all -- --check`。
- 未测项：真实云端模型对提示的遵循度、真实公网检索（NET01/NET02）、桌面前端卡片渲染与真实用户审批交互不在离线受控测试覆盖内，需后续阶段单独验证；本文不预写单次运行结论。

## H2 独立委派文字交付裁决（本轮重建）

- **母版对齐**：对照母版任务最终答复由 Concierge 整段读取并决定向用户转达什么、真实文件与正文答复分离、重启后不盲目重放已完成工作而是凭同一结果重新复核的语义。Flowy 落点保持单一账本：`Task.report` 只保存当前已实收修订的 Work 最终答复，`Task.chat_reply`（`turn`、`revision`）绑定产出该答复的 Work 轮次；复核通过后由 `Store::publish_answer` 在同一事务落库 `origin=report`（主聊公开、`task_id` 为空、`reply_to` 指向原输入、`assets` 为空、正文逐字未改）与 `origin=work`（带 `task_id` 与同一 `turn_id`）两条视图记录。旧数据缺少新增字段时以 `serde(default)` 兼容，没有 `chat_reply` 的旧任务默认仍是文档交付。
- **职责分工**：Main（模型）按用户原始请求决定对应目标与交付形式；Rust 不再用整句名单（已删除 `explicit_chat`）或 `whole_goal(brief)` 逐字句匹配判定，也不再用 `reply_update` 扫描模型自造的 `brief`/`req.brief` 关键字来推断 `allow_reply`/`allow_document`（`ChatReply::request` 与 `Store::reply_update` 旧路径均已移除）。`brief` 是 Main 的完整目标归纳，不作为用户授权证明。
- **内部工具参数与原文证据**（仅 Main 内部工具 schema，不改 IPC v1）：
  - `chat_start.reply_in_chat`（可选字符串）：从当前用户输入 `source.text` 逐字复制的不否定聊天、且不索取文件的交付指令区段（可跨连续多句）。Rust 校验：出处为本条主聊用户输入（`is_input` 且 `task_id` 为空）、唯一且边界对齐的逐字出现（`.` 在字母数字之间如 `1.87.0` 不当句界）、非截断否定/尾截断、不含否定聊天祈使、不含索取文件的正向子句。
  - `chat_start.goal_quote`（可选字符串，模型内部参数）：从同一 `source.text` 逐字圈定本任务对应的原始目标区段（可跨多句、含多版本号，排除其它独立任务目标与交付指令本身，与 `quote` 区段不重叠且各自在原文唯一）。省略 `goal_quote` 仅允许 `brief` 本身已是原文中唯一且边界对齐的区段；否则给出可纠正拒绝。
  - 覆盖范围（`goal` 与 `quote` 的最小公共包围区间）与 `brief` 都不得含正向文件交付索取（明确“不要文件/no file”类否定文件子句不算索取），且去除交付指令后仍保有实际委托目标（拒绝只写一句回复要求丢掉委托本身）。
  - 无法证明范围时 `chat_start` 返回非错误的 `applied: false`（`error: "reply_evidence_rejected"`，带 `reason` 与 `next` 纠正指引），不中止 Main 当前轮、不建任务、不占任务名额，Main 可同轮修正原文引用或省略 `reply_in_chat` 回退普通文档交付，或向用户澄清。
- **修订（`chat_send` 与任务内输入）**：
  - `chat_send` 新增模型内部参数 `reply_in_chat`、`goal_quote`、`deliver_as_file`（bool），裁决结果以 `ReplyChoice` 记录在 `ChatReply.updates`（持久化在既有任务 JSON 内，绑定 `for_input` 与精确 `brief`），`record_update` 校验证据出自该输入且属于本任务、拒绝 `reply_in_chat` 与 `deliver_as_file` 冲突、`deliver_as_file` 必须对应本输入无歧义的正向文件请求。拒绝时在任何 `db.save` 前返回 `applied: false`，不递增 `revision`、不清除 `chat_reply`。
  - `reply_update` 按有序请求维护运行中的待定格式：有匹配记录按记录（`reply`/`document`/`neutral` 继承）；无记录但确属本任务任务内输入（`source.task_id == task.id` 且 `req.brief == source.text`）时按用户原文做边界护栏判断（明确文件需求才 `allow_document`，明确聊天/禁文件且无冲突才 `allow_reply`，冲突或否定聊天则两者均 `false`）；其余无证据记录（如旧数据模型 brief）一律 `allow_reply=false, allow_document=false`，不隐式授予文件能力也不擅自转文字。
  - 复核工具 `say`/`chat_send` 与 `document_for`/`reply_for` 门槛保持原样：从文转文件必须经 `chat_send` 携带与 `for_input` 匹配的 `document_for`，清除 `chat_reply` 后重跑 Work 并真实暂存文件通过文档复核；需要文件却无真实文件或复核改写文字、私稿、暂存不为空、版本/轮次不符均不得批准。复核输入 `reply_in_chat` 附带 `instruction`、`request` 与绑定的 `goal`（及 `update` 的最新 `instruction`/`request`），供原主聊复核对照原文。
- **同步核对**：`concierge.md`（目标归纳、`reply_in_chat`/`goal_quote`/`deliver_as_file` 用法与可纠正恢复）、`report.md`（按绑定目标与完整本轮答复复核、冲突不猜格式）、`main_tools`/`main_schema`/`dispatch`/`report` 实际调用与工具说明、已删除旧路径，以及 `tests/delivery/intent.rs`（挂于 `tests/delivery/answers.rs`）正反例同批落地。提示词与说明仅使用 Flowy 品牌，不含上游项目名、本机物理路径或 AI 署名。
