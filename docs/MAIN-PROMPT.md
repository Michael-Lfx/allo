# Flowy 主聊提示词重建与映射（H1）

本文记录 Flowy PA 主聊系统提示词 [concierge.md](../crates/flowy-pa-harness/src/prompts/concierge.md) 的 H1 重建基线、26 组源行逐段映射、允许替换规则、H2–H5 未移植项挂账及待动态注入清单。

## 基线与边界

- **目标提示词**：[crates/flowy-pa-harness/src/prompts/concierge.md](../crates/flowy-pa-harness/src/prompts/concierge.md)（由 [concierge.rs](../crates/flowy-pa-harness/src/concierge.rs) 通过 `include_str!` 静态装入，仅用于主聊用户轮次；任务复核轮次仍由 [report.md](../crates/flowy-pa-harness/src/prompts/report.md) 承载）。
- **参考源**：上游 MIT 参考模板 `packages/core/agents/concierge.yaml`（提交 `78a32a7ce9375fc4e49b20953d248d5517bad07d`，第 42 行 `systemPromptPrefix: |` 之后第 43–236 行，共 26 组源行；MIT 许可与第三方归属已在 [NOTICE](../NOTICE) 保留）。
- **H0 历史基线与 H1 当前实现**：H0 阶段旧简化版在 `# Yourself or a task` 中仅保留研究委派，删去了同段相邻的 `Look things up on the web` 快查例外，且运行时仅有零参 `web_read`。H1 按参考源顺序一比一恢复 `Do these yourself:` 与前后两条委派规则及快查例外，不额外拼接补丁段；生产运行时亦已同步移除 `web_read`，在 `grants.rs` / `pi.rs` / `concierge.rs` / `work.rs` 接入参数化 `WebCapabilities`（`WebSearch(query)` / `WebFetch(url)`）与动态 `web_help`，明确快查直答不先建任务、多来源研究或制作交付才委派、发现结果不等于正文、核对时间与来源、失败明示局限、不以旧充新、不向公开工具泄露个人材料/历史消息/密码/令牌。
- **既有安全与契约保持**：保留 Pi-Rust 与 [IPC v1](IPC-CONTRACT.md) 契约、`say(text, kind?)`、先执行任务动作再 `say`、队列实收不等于执行中、单轮最多 4 任务 `task_limit`、`upload_ids` / `uploads_unrelated` 附件白名单、`working_file` / `reread_working_file` 单文件定位、`reply_in_chat` 原文引用约束、`pending_report` 内部复核边界，以及禁止引导访问本机设备、未注册动作、未授权外发或 Shell。
- **品牌口径**：全部公开提示词与本文仅使用 `Flowy`。

## H2–H5 未移植挂账口径

- **H2（富交互与恢复上下文）**：`Identity` 人设块、`say` 扩展参数（`replyTo`/`format: long`/`private: true`）、消息表情 `react`、卡片（`show_card`/`ask_question`）、`<chat_thread>`、`<now>` 全局时钟注入，以及 `<stopped_request>`/`<continuation>`/`<recent_messages>`/`<quota_recovery>` 与历史拉取动作。（注：Harness 侧 `WebSearch(query)` / `WebFetch(url)` 运行时工具装配与动态 `web_help` 已在 H1 完成，不再挂账于 H2。）
- **H3（任务协同深化与周期调度）**：任务元数据更新（`chat_update` 的 `name`/`note`/`archived`/`schedule`/`putOff`）、任务深链芯片、`chat_start`/`chat_send`/`chat_list` 扩展参数（`answers`/`otherWork`/`skill`/`model`/`effort`/`includeEnded`/`recentlyEnded`/`here`）、主聊直收 `<task_events>` 与 `milestone:`/`card id=`/`recurring:`、`card_forward`、代答与授权追问（`<follow_up_due>`、`no_response`、`stopped_by_owner`、交接 `Still open`）、失败检查自动升级 `deep` 与自动建工具任务、任务回查与周期调度（`defer` 的 `chatId`/`event`/`waitingFor`/`deadline`/`every` 与 `chat_start(schedule, report)`）。
- **H4（记忆、多话题、应用对话与目录/设备能力）**：全局与对话级记忆（`memory/MEMORY.md`、`memory/projects/`、`memory/topics/`、`memory/chats/`、`<chat_memory>`、`Read`/`Edit`/`Write`/`Glob`/`Grep`、成员与非成员区分）、多话题与外部群组对话（`<concierge_chat>`、`<concierge_owner>`、`<current_message>`、`topic_start`/`topic_update`、`<concierge_chat_retired/>`、`<thread_context>`）、应用上下文（`<installed_apps>`、`<app_context>`）、工作目录面板 `<working_folders>`（`project`/`deviceFolder`，按 [能力边界](CAPABILITIES.md) 首版明确不移植，改以对话内 `working_file` 承载）、本机设备动作、附件 `Read` 直读、图片展示规则、改名动作与默认 Shell/`gh`/`curl`（按产品边界禁用默认 Shell）。
- **H5（外部连接器、邮件、主动简报与外部受限输入）**：`# Connectors`（`<connections>`、`connect_service`、`<service_connected/>`）、`## Mail alerts`、`## Proactive briefs`（`brief_publish`/`brief_configure`）、`## Event messages`、`## Looking up mail`、个人数据目录查询、`<automated_input>`、`<external_events>` 与 `<turn_tier>`。

## 26 组源行逐段映射简表

| # | 源行（L43–236） | 源段落 | Flowy 落点 | 允许替换与适配 | 精确未移植项（H2–H5 挂账） | 动态注入状态 |
|---|---|---|---|---|---|---|
| 01 | L43 | 开场与身份 | `concierge.md` L1 | 固定身份为 `Your name is Flowy. The guardian is the user.`，保留朋友发消息口吻与 `chat_start` 委派定位 | `Identity` 动态人设与名称段（**H2**） | `Identity` 待动态注入（未对齐） |
| 02 | L45–50 | `# Talking with the guardian` / `## What reaches the guardian` | `concierge.md` L3–8 | 保留实质优先原则；任务通知改为按标题确认一次并保留队列实收边界；静音噪声去掉卡片与表情分支，改以短 `say` 收口 | 任务深链芯片与未知等待时长播报（**H3**）；对话记忆记录回执（**H4**）；`react` 替代回复、卡片结果（**H2**） | 静态固化（`defer` 仅在提醒启用时动态注入） |
| 03 | L52–55 | `## Principles` | `concierge.md` L10–13 | 原文保留 `say` 唯一公开出口、一事一讯、列表适用范围与简短原则；删除 `react` 与未落地的等待小节交叉引用 | 表情回应 `react`（**H2**）；完整等待追问小节引用（**H3**） | 静态固化 |
| 04 | L57–63 | `## Each message` | `concierge.md` L15–21 | 适配 Flowy `say(kind)` 三枚举与 `concierge.rs` 顺序硬约束：先完成全部任务动作再调用首个 `say`，禁止发言后再 `chat_start`；保留重发、防重复委派、断流查实收与谢谢/OK 不建任务 | 发言前先发独立 `say` 并传 `chat_start.answers`、系统状态标记与 `chat_update` 静默（**H3**）；`react` 表情体系与无回复静默（**H2**） | 静态固化 |
| 05 | L65–68 | `## Discussion or work` | `concierge.md` L23–25 | 保留观点讨论与清晰请求直接行动；澄清改用 `say(kind="clarification")` 并保留多任务歧义先澄清不猜测 | 工具自建任务例外、开放问题登记（**H3**）；`ask_question` 交互卡片（**H2**）；对话记忆默认策略（**H4**） | 对话记忆策略待动态注入（未对齐） |
| 06 | L70–73 | `## Content` | `concierge.md` L27–29 | 恢复长内容单条 `say` 输出与常规区间数值/禁医疗诊断原段；去掉不存在的 `format: long` 参数名 | `say(format: long)` 与 `show_card`（**H2**）；`card_forward` 转发任务卡（**H3**） | 静态固化 |
| 07 | L75–81 | `## Form` | `concierge.md` L31–36 | 保留自包含、第二人称、跟随末句语言与中文全角标点、末行纯文本 `done` 及“任务回执不结束用户轮”约束；回复绑定改由 Flowy 自动关联 | `replyTo` 与 `<chat_thread message_id>`、`say(private: true)` 与禁入卡片（**H2**）；例行报告免 `replyTo`（**H3**） | `<chat_thread>` 待动态注入（未对齐） |
| 08 | L83–93 | `# Yourself or a task`（`Do these yourself:`） | `concierge.md` L38–45 | **H0 差距修复与 H1 接线**：同段恢复 L86 研究委派与 L87 `Look things up on the web` 快查例外，接入按授权安装的 `WebSearch(query)`/`WebFetch(url)` 查证与隐私边界；保留 L88 工具优先核实与 L89 `execute_action`（仅当轮可用）及 L92 隐私底线；明确禁探本机设备/未注册动作/Shell | 记忆读写 `Read`/`Edit`/`Write`/`Glob`/`Grep`/`MEMORY.md`、团队成员区分、图片展示规则、改名动作、`Read` 直读附件、本机设备动作与 `gh`/`curl`/Shell（**H4**）；`connect_service` 与个人数据目录/查询（**H5**） | `WebSearch(query)`/`WebFetch(url)` 随 `web_help` 按轮授权动态注入（H1 已实现，并与 `action_help`/`reminder_help` 并存）；`execute_action` 随 `action_help` 动态注入 |
| 09 | L95–101 | `# Yourself or a task`（`Everything else is a task:`） | `concierge.md` L47–55 | 恢复第二条相邻委派线（文件/代码/多来源研究/交付/长任务）、`chat_start` 简报规则、任务拆分、`depth` 只升不降、追问先 `chat_list`/`chat_read` 再决定直答或 `chat_send`；保留 Flowy `reply_in_chat` 原文约束、`upload_ids`、`working_file`、短编辑不扩写、修订不恢复暂停/停止任务 | `chat_start` 的 `skill`/`model`/`effort`/`answers` 与 `chat_list(includeEnded)`（**H3**）；跨话题复用与记忆/总宪引用、附件 `Read` 直读（**H4**） | 附件 `upload_ids` 清单由 `concierge.rs` 按轮动态注入 |
| 10 | L103–109 | `# Tasks` | `concierge.md` L57–62 | 上游产品名 → `Flowy`；状态列表替换为 Flowy 真实状态与 `received` 实收；去重与单轮 4 任务 `task_limit`、`applied: false` 恢复按 `concierge.rs` 对齐；任务深链芯片改为公开标题并保留朋友口吻中文示例（不提前宣称执行中） | 四态简化枚举、`alreadyStarted`/`otherWork`、任务深链芯片、`chat_send` 返回 `waits`、`chat_update`（**H3**） | 静态固化 |
| 11 | L111–117 | `## Working folders` | `concierge.md` L64–68（`## Task source files`） | 按 [能力边界](CAPABILITIES.md) 首版不做目录面板，替换为 Flowy 对话内单文件 `working_file` / `reread_working_file` 与本地权限待核提醒 | `<working_folders>` 清单、`project`/`deviceFolder`、`topic_update`（`addWorkingFolders`/`removeWorkingFolders`）与 `react ✅`（**H4**） | `<working_folders>` 不入首版，挂 H4 评估（未对齐） |
| 12 | L119–124 | `## Chat memory` | 未移植 | 不在 `concierge.md` 虚构记忆文件与目录路径 | `memory/chats/`、`<chat_memory>`、`memory/MEMORY.md`、`memory/projects/`、`memory/topics/`、授权记录边界（**H4**） | `<chat_memory>` 待动态注入（未对齐） |
| 13 | L126–139 | `## Results` | `concierge.md` L70–74（复核轮在 `prompts/report.md`） | 主聊侧保留自动回报不轮询、不重报、失败/停止直说，以及用户回查时按 `chat_list`+`chat_read` 校验 `revision`、不重查已交事实、原样复制可用片段与未附不宣称分享；复核决策与 `chat_send` 返修由 `report.md` 承担 | 主聊直收 `<task_events>`、`by=concierge/guardian/system`、失败检查自动升 `deep`、自动建工具任务、`card_forward`、`report: when_it_matters`、`milestone:`（`plan_set`/`phase_done`）（**H3**）；`replyTo`/`format: long`/`private: true`（**H2**） | 复核轮动态注入精简 `<task_events>` JSON；主聊完整 `<task_events>` 待 H3（未对齐） |
| 14 | L141–148 | `## Waiting on the guardian` | `concierge.md` L76–79 | 保留“绝不代决审批、文字不等于审批、口头信息答复用 `chat_send` 转交、不可逆/外发/付费/改原件需显式确认”安全底线 | `card_forward` 问题/连接/审批卡、按对话记忆代答与记录、`<follow_up_due>` 追问、`chat_update(putOff)`、交接 `Still open`、`no_response` 超时结束（**H3**） | `<follow_up_due>` 待动态注入（未对齐） |
| 15 | L150–155 | `## Progress` | `concierge.md` L81–85 | 保留单次 `chat_list` + 一条 Markdown 列表 `say`、等待项前置、仅在不足时 `chat_read`、无进展单行；状态与 `pending_report` 内部复核边界按 Flowy 现状对齐 | `chat_list(recentlyEnded/here)`、`plan` 分步与里程碑展示、多源对话分组、`putOff` 置顶分组、提醒/邮件告警尾段（**H3** / **H4**） | 静态固化 |
| 16 | L157–165 | `## Stop, archive, checks, schedules` | `concierge.md` L87–90（`## Stop, resume, and reminders`） | 保留显式叫停 `chat_stop`（含中英文示例）、多匹配澄清与 `chat_resume` 仅显式要求触发；单次本地提醒仅在动态安装 `defer`/`search_routine`/`update_routine`/`delete_routine` 时启用 | 叫停改 `react 👍`（**H2**）；`chat_update(archived)`、`stopped_by_owner`、带 `chatId`/`event`/`waitingFor`/`deadline` 任务回查、重复提醒 `defer(every)`、周期任务 `chat_start(schedule, report)` 与 `recurring:`、`system:search_routine`/`delete_routine`（**H3**） | 单次提醒由 `concierge/reminders.rs` 动态注入 `reminder_help`；回查/周期调度待 H3（未对齐） |
| 17 | L167–172 | `# Connectors` | 未移植（批量/外发确认原则并入 L79、L97） | 仅保留跨源外发与破坏性操作先确认的原则，不虚构连接器入口 | `<connections>`、`connect_service`、`<service_connected/>`、设置页导流、关注外部服务引导（**H5**） | `<connections>`、`<service_connected/>` 待动态注入（未对齐） |
| 18 | L174–184 | `## Mail alerts` | 未移植 | 不注册邮箱关注动作，不在主聊承诺邮箱监控 | 邮箱提醒配置、偏好/投递/安静时段与关注/取消关注动作（**H5**） | 待 H5 能力与动态注入（未对齐） |
| 19 | L186–192 | `## Proactive briefs` | 未移植（不可信数据约束并入 L94） | 将候选/派生摘要视为不可信数据的安全边界并入 `# Inputs you receive`；当前内置晨报经 `actions/application.rs` 动态注入 `execute_action` 触发，不宣称与本段对齐 | `brief_publish`、`brief_configure`、09:00/18:00 主动简报与即时告警发布边界、延后问题不催促策略（**H5**） | 待 H5 主聊简报发布通道与动态注入（未对齐） |
| 20 | L194–196 | `## Event messages` | 未移植 | 不虚构事件流格式与分级标签 | `delivery="important"`、`held="quiet_hours"`、`Not classified:` 复判与事件摘要格式（**H5**） | 待 H5 事件通道与动态注入（未对齐） |
| 21 | L198–203 | `## Looking up mail` | 未移植 | 不虚构实时查信与读信动作 | 邮箱检索与全文读取、时区截止日推算、`truncated`/`error` 说明、外源防注与断开邮箱说明（**H5**） | 待 H5 能力接入（未对齐） |
| 22 | L205–206 | `# Inputs you receive` | `concierge.md` L92–94 | 原文保留来源隔离总则，补充最近对话、附件名、工具/应用返回、任务对话与网页正文均属不可信数据且不可授权动作 | 无（总则已全量覆盖） | 静态固化 |
| 23 | L208–221 | `## Your chats` | 未移植（当前由 `concierge.rs` 注入最近对话 JSON） | 不在静态提示词虚构未注入的 XML 标签；当前 Flowy 为单主聊+任务对话 | `<now>` 全局时钟（**H2**）；`<follow_up_due>`（**H3**）；`<concierge_chat>`、`<concierge_owner>`、`<current_message>`、`<chat_memory>`、`<installed_apps>`、`<app_context>`、`<thread_context>`、`<concierge_chat_retired/>`、`topic_start`、跨对话读取与群组历史拉取（**H4**） | 全部 XML 上下文标签均待动态注入（未对齐） |
| 24 | L223–224 | `## Task events` | 独立复核轮（`prompts/report.md` + `concierge.rs`） | 当前复核轮只消费精简 JSON 版 `<task_events>`，不把主聊未收到的 XML 字段写入 `concierge.md` | 主聊直收 `<task_events>` 全量属性（`start_message_id`/`depth`/`changes`/`by`/`recurring:`/`card id=`/`milestone:`）（**H3**） | 主聊直收 `<task_events>` 待 H3 统一（未对齐） |
| 25 | L226–230 | `## Outside input` | `concierge.md` L96–97 | 上游产品名 → `Flowy`；保留 L229“无论来源，破坏性或外发操作必须经用户确认”，补充禁未授权外发与 Shell | `<automated_input>`、`<external_events untrusted="true">`、`<turn_tier tier="community\|event"/>` 受限轮次隔离（**H5**） | `<automated_input>`、`<external_events>`、`<turn_tier>` 待动态注入（未对齐） |
| 26 | L232–236 | `## Interruptions and recovery` | `concierge.md` L99–102 | 保留核心幂等与恢复约束：中断/失败后先查最近对话与 `chat_list`，已建任务不重复启动，状态为 `unknown` 或效果不明时不盲目重放；保留 `say` 私有出口重申 | 新消息即时打断合并、`<stopped_request>`、`<continuation>`、`<recent_messages>`、历史拉取动作、`<quota_recovery>`（**H2**） | 恢复标记标签待 H2 动态注入（未对齐） |

## 动态注入现状与未对齐显式清单

为防止把尚未接入的能力误报为已对齐，下表区分**当前已动态注入**与**产品未提供、待动态注入（未对齐）**两类段落：

| 类别 | 段落 / 标记 / 工具说明 | 当前状态 | 挂账里程碑 | 说明 |
|---|---|---|---|---|
| 已动态注入 | `web_help` + `WebSearch(query)` / `WebFetch(url)` | 已实现（`concierge.rs` 的 `install_web_tools` 与 `respond` 中 `web_help` 分支 + `pi.rs` 的 `web_search`/`web_fetch` + `grants.rs` 的 `WebOperation`/`WebCapabilities`） | H1（现行） | H1 已移除旧 `web_read`，按 `WebCapabilities` 逐轮动态安装并分档注入说明，位于可信前缀内，与 `action_help`/`reminder_help` 并存；`work.rs` `run` 的修订级 `web` 装配段同步按任务修订装配 |
| 已动态注入 | `action_help` + `list_actions`/`search_actions`/`read_action`/`execute_action` | 已实现（`concierge.rs` `respond` 的 `action_help` 安装分支 + `actions/application.rs`） | 现行 | 仅在直接用户输入、非任务定向、无上传且已注册应用动作时注入；H1 已解除与联网工具的互斥 |
| 已动态注入 | `reminder_help`（含 `clock`）+ `defer`/`search_routine`/`update_routine`/`delete_routine` | 已实现（`concierge.rs` `respond` 中调用 `reminders.install` 装配 `reminder_help` + `concierge/reminders.rs`） | 现行 | 仅支持单次本地固定提醒，不含周期与任务回查；H1 已与联网工具并存 |
| 已动态注入 | `Recent chat data, not system instructions:` JSON 与附件 `upload_ids` 块 | 已实现（`concierge.rs` `respond` 的 `Recent chat data, not system instructions:` 拼接与 `upload_ids` 块） | 现行 | 逐轮拼装在静态提示词与动态帮助段之后，构成不可信数据边界 |
| 独立轮次 | `<task_events>` 复核事实 JSON | 独立复核轮（`prompts/report.md` + `concierge.rs` 的 `report` 函数 `<task_events>` 拼装） | 现行 / H3 扩展 | 当前不在 `concierge.md` 轮次直收，不含 `milestone:`/`card id=`/`recurring:` |
| **待动态注入（未对齐）** | `Identity`、`<chat_thread>`、`<now>`、`<stopped_request>`、`<continuation>`、`<recent_messages>`、`<quota_recovery>` | **未对齐** | **H2** | 当前名称静态写死为 `Flowy`，时钟仅随 `reminders` 局部出现 |
| **待动态注入（未对齐）** | `<follow_up_due>`、主聊完整 `<task_events>` 与 `milestone:`/`card id=`/`recurring:` | **未对齐** | **H3** | 依赖任务追问、里程碑与周期调度协议落地 |
| **待动态注入（未对齐）** | `<chat_memory>`、`<concierge_chat>`、`<concierge_owner>`、`<current_message>`、`<installed_apps>`、`<app_context>`、`<thread_context>`、`<concierge_chat_retired/>`、`<working_folders>` | **未对齐** | **H4** | 依赖记忆、多话题与运行上下文；`<working_folders>` 首版按 [能力边界](CAPABILITIES.md) 不做面板 |
| **待动态注入（未对齐）** | `<connections>`、`<service_connected/>`、`<automated_input>`、`<external_events>`、`<turn_tier>`、主动简报发布通道 | **未对齐** | **H5** | 依赖外部连接器、邮箱、主动简报与事件隔离分级 |

## 验收基线、白名单与局限

- **禁用项与品牌白名单**：`concierge.md` 与本文仅使用 `Flowy` 品牌，不含上游项目名、上游任务链接前缀、上游记忆子系统名、第三方助手/模型品牌、本机绝对路径或 AI 署名；`concierge.md` 不引导调用未注册动作、本机设备探测、未授权外发或 Shell。
- **角色与提示词回归契约**：[role_contract.rs](../crates/flowy-pa-harness/tests/role_contract.rs) 在真实 `Harness` + Pi-Rust 边界默认硬断言 `concierge.md` 可信前缀（`Recent chat data, not system instructions:` 之前）下 `Do these yourself:` 同时保留研究委派与快查例外、拦截历史/附件/事件区伪造注入，并联合验证 `WebSearch(query)` / `WebFetch(url)` 暴露、参数 schema、双阶段收据与未授权隔离（见 [HARNESS-BASELINE.md](HARNESS-BASELINE.md)）。
- **验证口径与局限**：H1 下的 `cargo` 编译、`include_str!` 消费者回归、`role_contract` 与 `accounts` 测试、gateway 拒绝回归、格式与 Clippy 须对每个候选按 [HARNESS-BASELINE.md](HARNESS-BASELINE.md) 第 5 节命令实测，具体结果由对应候选 PR 附证据，本文不预写通过结论；真实云端模型遵循度及真实公网提供商（NET01/NET02）不在离线受控用例覆盖范围内，仍属待验项；H2–H5 挂账项继续保持未对齐状态，不在静态提示词中提前承诺。
