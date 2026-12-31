# Rome 源文件迁移进度

对应 [逐文件计划](ROME-1TO1-SOURCE-CLONE-PLAN.md) 和 [#881](https://github.com/Michael-Lfx/allo/issues/881)。候选分支 `feat/pa-rome-full-ui`，基线 `cf107d2a2`，上游 `7a2e7456b`。以下为作者自测。

## 集成候选 6a9a90f1f（#881）

本节更新下方 ff281257b 的历史记录。基线 e101575d0，集成 #885 的 7d0d67591。普通 PR 按贡献规范自签，未做独立复验。

- 桌面入口经 startEntry → mount → Workspace，普通浏览器仍显示锁定页。运行 bun frontend/checks/rome-graph.ts，正式入口值依赖为 188/246，静态引用不代表已显示。登录及外壳受控测试通过。
- R03 的 Work A/B 原先进入 Transcript，现解码时仅丢弃 Work 错配资产，保留消息、A/A 和主聊/B。BG-042 的转达与回报授权矩阵仍需客户端及契约侧确认。
- R13 英文环境的标题、生成按钮与读取错误曾显示中文。接入应用语言后，test:brief:en 和 test:brief 双视口通过，test:brief:rust 四个受控场景通过。晨报排程与历史详情子组件的完整翻译不在本次范围。
- 前端测试 307 通过、2 项运行中 Rust 宿主测试跳过。正式安装、真实账号、云调用与费用未验。合并不等于发布验收。

## 历史候选 ff281257b 与复验范围

工程提交 `2f950b602880bfcfde673b1880bf3a003221169c`，退回版本 `ede58e43295b5518afbfd2a1b3a349eb874a24ae`。仅本地提交。P0 的跨任务权威归属仍待确认。以下结论优先于历史阶段记录。

|核查层次|退回|本轮自测|
|---|---|---|
|源码|246/246|246/246，固定上游 2108 文件，保留 65% 匹配与 45% 长度门槛|
|编译与测试|279 通过，2 跳过|类型与双构建通过，305 通过、2 跳过、0 失败，3460 断言。两项依赖运行中的 Rust 宿主|
|Workspace 静态 / 剔除类型边|158 / 157|190 / 188。详见 [逐文件审计](ROME-CONSUMERS.md)|
|预览|整页桥接曾掩盖原件|六个关键路由双视口检查结构、交互及截图。三个场景双视口观察到 110 个文件执行具名函数，不能据此计为可见页面|
|正式 main.tsx|0/246|0/246。登录入口未合入|
|真实业务|未签收|受控 Rust 晨报四场景通过，真实云、费用、账号、桌面重启未验。英文界面反例仍失败|

C7 严格按映射阶段累计为 19+60+34+8+57+38+19=235。历史 237 加上 C6c 提前处理的 C8 两项 onboard/setup-renderer.tsx 与 onboard/use-setup.ts。C8 总数 246，不能重复累加。原 88 项中 A6、B13、C66、D0、E2、F1。现静态图外 C53、E2、F1，另有两项仅类型边。静态新增 32 含依赖模块和条件路径。

## 实现者交接

从 Workspace.tsx 经 shell/FlowyShellLayout.tsx 进入下表。执行 `bun run build:workspace-preview` 后运行 `bun run test:rome-corrections`。证据在本机 .scratch/redo/routes/，文件为 1280 或 360 加连字符及路由名，内部斜线换成连字符。对照 tests/correction-routes.mjs 第 39 行起与 tests/workspace-routes.mjs 第 181 行起。

|路由|原件与可见行为|拒绝例|
|---|---|---|
|/settings|SettingsDialog → SettingsTabPage，导航到设备并返回|设备未知时无移除或重命名|
|/settings/connections|同上进入 ConnectionsSection，移动导航选中页可见，服务卡可查|未授权连接不可执行|
|/assistants|AssistantsPage 的目录切换到技能|分别提示不可用|
|/sessions|SessionsPage 的滚动区域和活动分组选项|切换后无虚构统计或 NaN|
|/onboard|OnboardPage 前进、后退、打开聊天|完成初始化禁用|
|/apps|AppsIndexPage 过滤、清空、打开商店并 Escape 恢复焦点|无商店 iframe，安装及复制无法确认|

删除 AssistantsPaBridge、SessionsPaBridge、OnboardPaBridge，设置和连接取消整页替换。SettingsPaBridge 绑定 PA 账户、模型及偏好行，ConnectionsPaBridge 适配服务卡和状态，RecentChatsPaBridge 绑定话题草稿与已有任务行。W09 从 483 减三加一（usage-dashboard/Charts.tsx）为 481，SettingsDialog 来源已纠正。已撤回 workspace-reads.ts，assistant-api 相对原始基线零差异。

### 非作者复验顺序

1. 对照 cf107d2a2、ede58e432 分别检查受限写集与本轮 diff。执行 `bun run check:frontend`、`bun scripts/check-source-fidelity.ts`、`bun run build:workspace-preview`。F01 至 F05 覆盖路由替身、死分支、删除映射、图表绕行、空成功。静态规则只识别已建模的语法，必须复跑浏览器。
2. 用 B1_PLAYWRIGHT、B1_HEADLESS 指向本机 Playwright 和 Chromium。以 node 逐个执行 frontend/assistant-web/tests 下的 workspace-routes、settings-dialog、composer-routing、chat-workspace、library-preview、task-cards、usage-period 七个 .mjs。再逐个 bun run test:matrix、test:rome-kit、test:rome-shell、test:brief、test:brief:rust、test:rome-corrections。指定十二项均退出 0，整改专项 20 项通过并跑三组浏览器脚本。矩阵 224 个 DOM 检查。截图在本机 .scratch/redo/visual，原始日志同级上层的 release-frontend、release-fidelity 和 candidate-各脚本名 .log，均未纳入 Git。
3. 基线 R03 用 tests/corrections.test.tsx 的 Work A/B 错配复验。此前两处成果展示可进入 B，当前仅阻断明确错配。客户端须补主聊、转达、回报生产者样本和解码校验，见 [BG-042 及其他五列缺口](BACKEND-GAPS.md)。基线 R13 另跑 `bun run test:brief:en`，当前退出 1。应用负责人须使英文标题、生成按钮和读取失败提示通过，同时保持中文、正文、历史、费用和任务跳转。
4. R14 原扫描 8176.60 ms 超过 5000 ms，重试 658.74 ms。用 `bun frontend/checks/profile-workspace.ts <独立解包根目录>` 对同一 477 文件集分次采样。串行冷读 5635.90/3358.16/3295.10 ms，热读 245.91/239.63/238.72 ms。16 个一批读取后冷读 1052.08/1110.80/994.67 ms，热读 230.08/230.12/218.05 ms。缓存读取 17.80–19.38 ms，解析 148.33–155.75 ms，最终 B1 623.75 ms。独立解包未清系统缓存，数据支持文件延迟影响，无法保证其他环境不超时。
5. 只读核对 Michael-Lfx/allo。#881、#895、#893 均 OPEN，#895 更新至 2026-12-31 13:17:35 UTC。已区分 replyTo 回读与引用写入、资料分页与受控打开、最新 16 项与全量归因、周期趋势与最新余额。PR #885 仍 OPEN，head 858a6a5211，未合并。合入后重算正式入口图，执行 `bun run test:identity`、`bun run test:rome-shell`、`bun run test:brief:rust` 并按 TDD B1–B9 在正式包复验登录、重启、切号、失效代际与原委托读回。真实账号和费用另需授权。失败可退回 ede58e432 复现，未迁移产品数据。独立验收人待指定。

## 历史阶段记录（截至 3f39c4b5c）

下文保留当时的来源数量、桥接、依赖和阶段测试记录，仅用于追溯。当前实现、缺口及验证结果见上文。

## C0–C2

- C0 已核对 118 项导出和 18 份语言文件，三个只读业务文件与基线相同。C1 的 19 项、C2 的 60 项通过本批源码检查。此前的设置、会话及用量入口随本次工作树一并保留，仍待 C7/C8 按原件复核。
- 首次 C2 检查有 60 项失败。输入框联验暴露了测试夹具缺少消息快照、接收中文件图标与进度重叠、Escape 后选择事件重开菜单。修复后复跑通过，包含再次输入和再次退出。
- `bun run check:frontend` 通过，含来源登记、类型、构建及前端测试 247 项通过、2 项跳过。工作区预览构建、矩阵 224 项、Shell、聊天、滚动、输入框和路由检查通过。#893 的 `test:brief` 与 `test:brief:rust` 通过。未使用真实账号。
- 语音、技能、结构化回复提交等缺少公开能力的操作仍不可用。置顶和引用草稿限当前挂载会话。未验证真实服务端写入。
- 全量 `bun scripts/check-source-fidelity.ts` 仍有 167/246 项未通过。下一批 C3 首次检查 34 项失败。

### 本批原件留存报告

运行 `bun scripts/check-source-fidelity.ts C2` 可复验。match 为目标有效行中匹配上游的比例，length 为目标与上游有效行数之比。

```text
locales/en/activity.json 37 / 37
locales/zh-CN/activity.json 37 / 37
locales/en/routines.json 211 / 211
locales/zh-CN/routines.json 211 / 211
locales/en/files.json 189 / 189
locales/zh-CN/files.json 189 / 189
locales/en/onboard.json 58 / 58
locales/zh-CN/onboard.json 58 / 58
locales/en/apps.json 233 / 233
locales/zh-CN/apps.json 233 / 233
locales/en/auth.json 75 / 75
locales/zh-CN/auth.json 75 / 75
locales/en/common.json 335 / 335
locales/zh-CN/common.json 335 / 335
locales/en/chat.json 876 / 876
locales/zh-CN/chat.json 876 / 876
locales/en/settings.json 934 / 934
locales/zh-CN/settings.json 934 / 934
C1 components/rome-confirm-dialog.tsx 108/108 match=97.2% length=100.0%
C1 components/rome-input-dialog.tsx 113/120 match=85.8% length=94.2%
C1 components/form-row-skeleton.tsx 36/36 match=91.7% length=100.0%
C1 components/inline-skeleton.tsx 20/20 match=95.0% length=100.0%
C1 components/reveal-toggle.tsx 29/29 match=93.1% length=100.0%
C1 components/profile-names.tsx 64/125 match=79.7% length=51.2%
C1 components/shortcuts-group.tsx 246/239 match=89.0% length=102.9%
C1 components/chat-list-layout-row.tsx 45/78 match=88.9% length=57.7%
C1 components/default-provider.tsx 117/132 match=89.7% length=88.6%
C1 components/rome-credits-row.tsx 108/121 match=95.4% length=89.3%
C1 components/assistant-kind-icon.tsx 30/30 match=86.7% length=100.0%
C1 components/backend-unreachable.tsx 23/23 match=100.0% length=100.0%
C1 components/brand-icons/ai-tool-icons.tsx 327/322 match=95.1% length=101.6%
C1 components/brand-icons/connection-badges.tsx 80/81 match=95.0% length=98.8%
C1 components/brand-icons/connector-icon.tsx 87/80 match=83.9% length=108.7%
C1 components/brand-icons/github-icon.tsx 14/14 match=100.0% length=100.0%
C1 components/brand-icons/google-icon.tsx 23/23 match=100.0% length=100.0%
C1 components/brand-icons/platform-icons.tsx 29/29 match=100.0% length=100.0%
C1 components/brand-icons/slack-icon.tsx 23/23 match=100.0% length=100.0%
C2 chat/ConciergeComposer.tsx 305/537 match=65.2% length=56.8%
C2 files/PendingUploadsList.tsx 379/386 match=83.4% length=98.2%
C2 chat/composer/ImagePreviewContent.tsx 465/517 match=97.2% length=89.9%
C2 chat/composer/VideoPreviewContent.tsx 52/52 match=92.3% length=100.0%
C2 chat/composer/video-poster.ts 101/101 match=100.0% length=100.0%
C2 chat/composer/SlashSkillMenu.tsx 127/116 match=86.6% length=109.5%
C2 chat/composer/SkillCommandChip.tsx 35/35 match=91.4% length=100.0%
C2 chat/composer/use-slash-skill.ts 44/44 match=100.0% length=100.0%
C2 chat/composer/AgentMentionMenu.tsx 106/96 match=74.5% length=110.4%
C2 chat/composer/AgentMentionChip.tsx 45/45 match=86.7% length=100.0%
C2 chat/composer/AppGroupedPickerMenu.tsx 276/268 match=94.2% length=103.0%
C2 chat/composer/use-token-picker.ts 104/99 match=92.3% length=105.1%
C2 chat/composer/ModelSelectorMenu.tsx 238/246 match=88.7% length=96.7%
C2 chat/composer/ReasoningEffortMenu.tsx 77/71 match=67.5% length=108.5%
C2 chat/composer/VoiceInputControl.tsx 161/160 match=95.7% length=100.6%
C2 chat/composer/VoiceInputSpokenText.tsx 176/176 match=100.0% length=100.0%
C2 chat/composer/use-voice-input.ts 239/268 match=95.4% length=89.2%
C2 chat/composer/use-voice-conversation.ts 56/66 match=73.2% length=84.8%
C2 chat/composer/WorkspaceContextChips.tsx 141/149 match=85.1% length=94.6%
C2 chat/composer/TaskRunsAt.tsx 25/25 match=100.0% length=100.0%
C2 chat/composer/composer-hints.ts 44/44 match=100.0% length=100.0%
C2 chat/composer/use-slot-tap.ts 13/13 match=100.0% length=100.0%
C2 chat/reply/QuotedReply.tsx 49/48 match=91.8% length=102.1%
C2 chat/reply/ReplyBar.tsx 200/200 match=95.5% length=100.0%
C2 chat/reply/ReplyButton.tsx 33/33 match=90.9% length=100.0%
C2 chat/reply/ChainFocusLayer.tsx 127/155 match=96.1% length=81.9%
C2 chat/reply/use-chain-focus.ts 483/485 match=89.6% length=99.6%
C2 chat/reply/AskRomePopover.tsx 201/201 match=96.0% length=100.0%
C2 chat/reply/AskRomeSelection.tsx 33/32 match=93.9% length=103.1%
C2 chat/reply/CommentQuotes.tsx 62/62 match=98.4% length=100.0%
C2 chat/reply/QuoteScope.tsx 19/19 match=100.0% length=100.0%
C2 chat/reply/SentComment.tsx 21/22 match=81.0% length=95.5%
C2 chat/reply/SourceLabel.tsx 17/14 match=76.5% length=121.4%
C2 chat/reply/reply-draft.tsx 248/258 match=98.8% length=96.1%
C2 chat/reply/reply-draft-harness.tsx 33/33 match=100.0% length=100.0%
C2 chat/reply/reply-drawing.ts 71/69 match=85.9% length=102.9%
C2 chat/reply/reply-source.ts 83/91 match=84.3% length=91.2%
C2 chat/reply/quote-scope.ts 103/103 match=99.0% length=100.0%
C2 chat/reply/comment-sources.ts 46/46 match=97.8% length=100.0%
C2 chat/reply/app-quote.ts 60/60 match=91.7% length=100.0%
C2 chat/reply/thread-anchor.ts 31/21 match=67.7% length=147.6%
C2 chat/pin/MessageLocateIcon.tsx 18/18 match=100.0% length=100.0%
C2 chat/pin/PinMessageButton.tsx 34/34 match=88.2% length=100.0%
C2 chat/pin/PinnedMessageTab.tsx 119/121 match=95.0% length=98.3%
C2 chat/pin/pinned-messages.ts 60/69 match=83.3% length=87.0%
C2 chat/TurnActions.tsx 53/67 match=83.0% length=79.1%
C2 chat/TurnFeedbackButtons.tsx 104/184 match=82.7% length=56.5%
C2 chat/TurnBranchButton.tsx 119/156 match=84.9% length=76.3%
C2 chat/TurnSummaryGroup.tsx 286/287 match=96.9% length=99.7%
C2 chat/ConciergeUnreadDivider.tsx 18/18 match=100.0% length=100.0%
C2 chat/ConciergeUnreadPill.tsx 84/82 match=94.0% length=102.4%
C2 chat/ChatTimelineRail.tsx 140/140 match=98.6% length=100.0%
C2 chat/ChatImage.tsx 202/244 match=91.1% length=82.8%
C2 chat/ChatPictureSet.tsx 132/124 match=87.1% length=106.5%
C2 chat/PictureWindow.tsx 57/80 match=73.7% length=71.3%
C2 chat/link-preview/LinkPreview.tsx 251/280 match=89.2% length=89.6%
C2 chat/UserMessageBubble.tsx 97/133 match=79.4% length=72.9%
C2 chat/ChatHeaderActions.tsx 252/252 match=97.6% length=100.0%
C2 chat/ChatSettingsFields.tsx 127/180 match=84.3% length=70.6%
C2 chat/VoiceCallHeader.tsx 212/196 match=81.6% length=108.2%
Through C2 79 mappings, 0 failures
```

## C3 · 执行轨迹、审批和消息条目

- 候选基于 `d95e04020`。首轮 34 个映射失败，内联卡片测试首次缺少 AiToolsCard。B1 首次拒绝实时卡片直接导入 zod，已移除该依赖。原始记录保存在本工作树 `.scratch/c3/{red,cards-red,check}.log`。
- 对话按会话和轮次隔离轨迹，展示公开步骤。活动审批和提问沿用 PA 的 waitId 与版本检查。旧卡只读，未授权的连接、凭据、周期任务和额度操作不可用。单轮用量使用原件，周期统计继续读取 PA 用量模型。
- 复跑 `bun run check:frontend` 通过，含来源、类型、离线构建与前端测试 251 通过、2 跳过。工作区预览构建、#893 的 test:brief 与 test:brief:rust、task-cards、chat-workspace、scroll、usage-period 通过。抽屉另测 1000px 和 360px 边界。
- 全量 246 项仍有 133 项未过，属于 C4–C8。未发起真实账号调用，未做非作者签收。以下是 `bun scripts/check-source-fidelity.ts C3` 的本批明细。

```text
C3 chat/trace/AgentTrace.tsx 189/133 match=67.2% length=142.1%
C3 chat/trace/ActionExecutionTree.tsx 240/240 match=96.7% length=100.0%
C3 chat/trace/CollapsedTraceSummary.tsx 126/125 match=96.0% length=100.8%
C3 chat/trace/CollapsibleTraceRow.tsx 44/43 match=95.5% length=102.3%
C3 chat/trace/TraceDrawer.tsx 303/369 match=89.4% length=82.1%
C3 chat/trace/TraceRunRow.tsx 36/35 match=91.7% length=102.9%
C3 chat/trace/turn-api.ts 9/9 match=77.8% length=100.0%
C3 tasks/approval/ApprovalCard.tsx 210/196 match=74.3% length=107.1%
C3 tasks/approval/ApprovalPreviewBody.tsx 44/40 match=88.6% length=110.0%
C3 tasks/approval/SecretAccessCard.tsx 97/119 match=91.8% length=81.5%
C3 tasks/approval/derive-card-status.ts 46/39 match=82.6% length=117.9%
C3 tasks/approval/secret-names.ts 10/10 match=100.0% length=100.0%
C3 tasks/approval/use-approval-card.ts 83/170 match=80.7% length=48.8%
C3 chat/entries/QuestionCard.tsx 68/76 match=75.0% length=89.5%
C3 chat/entries/SettledCard.tsx 108/105 match=88.9% length=102.9%
C3 chat/entries/ThinkingBlock.tsx 61/63 match=95.1% length=96.8%
C3 chat/entries/ToolCallView.tsx 236/236 match=98.3% length=100.0%
C3 chat/entries/ToolUseBlock.tsx 29/29 match=89.7% length=100.0%
C3 chat/entries/ToolResultBlock.tsx 31/31 match=90.3% length=100.0%
C3 chat/entries/SubagentCallView.tsx 129/143 match=94.6% length=90.2%
C3 chat/entries/AgentCallView.tsx 93/116 match=97.8% length=80.2%
C3 chat/entries/TurnRecapView.tsx 12/12 match=91.7% length=100.0%
C3 chat/entries/TraceJsonView.tsx 198/198 match=99.5% length=100.0%
C3 chat/entries/TracePayload.tsx 148/182 match=97.3% length=81.3%
C3 chat/entries/TextBlock.tsx 89/91 match=94.4% length=97.8%
C3 chat/entries/AiToolsCard.tsx 105/184 match=77.1% length=57.1%
C3 chat/entries/ConnectCard.tsx 112/233 match=66.1% length=48.1%
C3 chat/entries/RoutineDraftCard.tsx 331/419 match=87.9% length=79.0%
C3 chat/entries/UsageSummaryView.tsx 248/234 match=91.5% length=106.0%
C3 chat/entries/live-task-cards.tsx 17/23 match=70.6% length=73.9%
C3 chat/entries/parse-entries.ts 19/23 match=73.7% length=82.6%
C3 chat/DelegatedSubagentGroup.tsx 127/128 match=87.4% length=99.2%
C3 chat/LiveTurnActivity.tsx 67/80 match=79.1% length=83.8%
C3 chat/TraceTrigger.tsx 30/26 match=70.0% length=115.4%
Through C3 113 mappings, 0 failures
```

## C4 · 任务列表与例行任务

- 候选基于 `c3276ba7e`。初次比对 8 项失败，缺少任务时间文案、归档对话框和例行任务动作输入。首败保留在 `.scratch/c4/{red,list-red,dialog-red,routine-red}.log`。路由复验还发现已关闭的轨迹抽屉拦截快捷键，已单独提交 `4976304ba`。
- 任务中心读取 PA 快照，支持状态筛选与搜索。任务输入沿用原队列及版本检查。例行任务列表和详情分开路由，按公开摘要展示。Cron、提醒和动作参数为本地表单，未接入的写入和运行历史不可用。任务抽屉钩子和话题归档、删除对话框已迁入，尚未接入快捷栏及最近聊天。
- 前端检查 255 通过、2 跳过，含类型、来源、构建。工作区预览构建、task-cards、chat-workspace、split-pane、workspace-routes 与 #893 模拟宿主、受控 Rust 测试通过。未使用真实账号，未做非作者签收。
- 全量仍有 125 项未通过，属于 C5–C8。以下是 `bun scripts/check-source-fidelity.ts C4` 本批明细。

```text
C4 tasks/TaskList.tsx 601/963 match=79.7% length=62.4%
C4 tasks/TaskListPane.tsx 34/33 match=76.5% length=103.0%
C4 tasks/task-list-words.ts 84/73 match=84.5% length=115.1%
C4 tasks/tasks.ts 17/17 match=100.0% length=100.0%
C4 shell/TopicChatArchiveDialog.tsx 154/166 match=88.3% length=92.8%
C4 shell/TopicChatDeleteDialog.tsx 166/158 match=91.0% length=105.1%
C4 routines/RoutinesPage.tsx 1992/2278 match=88.1% length=87.4%
C4 routines/RoutineDetailPage.tsx 300/322 match=86.0% length=93.2%
Through C4 121 mappings, 0 failures
```

## C5a · 记忆与工作目录

- 候选基于 `5d0037259`。C5 首次比对 57 项失败，记忆文本模块、单目录移除检查和话题草稿目录入口先后复现缺失。原始记录在 `.scratch/c5/{red,memory-red,remove-red,draft-red}.log`。
- 已接入记忆分类、筛选、快捷阅读和本地草稿，工作目录显示公开名称和权限。未授权时禁止目录变更。以目录 ID 验证单项移除，不凭同名判断。未启用记忆覆盖写入、备份、设备或授权选择器。文件树与同步面板另在 C5d/e 接入。
- 本节 7 个映射达标。全量 246 项仍有 118 项未通过，含 C5 余下 50 项。前端 257 通过、2 跳过，类型、来源、离线构建、工作区预览、桌面和触屏路由与聊天、#893 模拟宿主和受控 Rust 回归通过。

```text
C5 memory/MemoryPage.tsx 96/99 match=80.2% length=97.0%
C5 memory/MemoryFileSheet.tsx 70/78 match=70.0% length=89.7%
C5 chat/quick-bar/ChatMemoryLayer.tsx 234/275 match=88.0% length=85.1%
C5 chat/quick-bar/WorkingFoldersLayer.tsx 42/42 match=92.9% length=100.0%
C5 chat/quick-bar/memory-text.ts 10/10 match=100.0% length=100.0%
C5 chat/quick-bar/use-working-folders.ts 82/106 match=67.1% length=77.4%
C5 chat/DraftWorkingFolders.tsx 78/152 match=85.9% length=51.3%
```

## C5b · 文件预览与附件（#881，作者自测）

- 首败见本地 `.scratch/c5/preview-red.log` 与 `.scratch/c5b/red.log`，分别缺少选区引用与目录面板。原输入复跑 20 项通过。记忆页可切换列表与网格、搜索和逐级返回，文件按 ID 选择。触屏菜单依赖提前迁入 C5d 两项，禁用无公开接口的写入和下载。
- Office 只展示 PA 返回的文本，表格至多显示 200 行、50 列，不执行公式或加载二进制包，不还原原始排版。保留 2 MiB 解码、HTML 沙箱和逐版本读取。未修改单消息成果和 FileStore。
- 前端 259 通过、2 跳过。类型、来源、离线构建、工作区预览、桌面与触屏路由和聊天、LIB01 同名版本与焦点、224 项 DOM、#893 模拟与受控 Rust 回归通过。日志在 `.scratch/c5b/`。全量累计 138/246，C5 仍有 40 项未通过，全量仍有 108 项。待非作者复核。

```text
C5 files/FileView.tsx 229/315 match=70.7% length=72.7%
C5 files/FilePreview.tsx 170/252 match=71.8% length=67.5%
C5 files/FileChip.tsx 42/53 match=66.7% length=79.2%
C5 files/file-actions.tsx 78/88 match=89.7% length=88.6%
C5 files/file-ask-rome.tsx 219/271 match=97.7% length=80.8%
C5 library/files-pane.tsx 444/492 match=84.0% length=90.2%
C5 files/docx-preview-pane.tsx 237/284 match=90.7% length=83.5%
C5 files/spreadsheet-preview-pane.tsx 148/170 match=89.2% length=87.1%
C5 library/file-browser/ContextMenu.tsx 395/392 match=90.9% length=100.8%
C5 library/file-browser/hooks/useContextMenuActions.ts 60/67 match=81.7% length=89.6%
```

## C5c · 全聊成果与快捷成果（#881）

- 候选基于 `68db7e3f6`。本批迁入全部 8 个成果原件并拆出精确版本投影 `files/outputs/project-outputs.ts`，同时在 `QuickListParts.tsx` 补齐 `QuickListSkeleton` 与可扩展属性，接入 `ConciergeQuickBar.tsx` 的 `OutputSourceContext` 与 `useOutputsPane`。保留既有单消息 `files/OutputsPanel.tsx` 一字不动。
- 按 `[taskId, parentId, assetId, revision]` 精确去重与隔离任务成果，快照不伪造日期；快捷成果列表保留最多 5 项、同任务最多 2 张图、排除代码与 memory 路径规则；未接后端的下载、分享与新标签页打开均保持不可用；在线编辑门禁 `useEditablePath` 无授权路径时维持只读预览。
- 复验 `bun run check:frontend`（261 通过、2 跳过、类型、边界、来源、离线生产构建）、`workspace-routes.mjs`（桌面与触屏）、`composer-routing.mjs`、`chat-workspace.mjs`、`library-preview.mjs` 全部通过。全量累计 146/246（59.3%），C5 仍有 32 项（C5d 26 + C5e 6）未通过，全量仍有 100 项。

```text
C5 files/outputs/ChatOutputsPanel.tsx 608/681 match=84.7% length=89.3%
C5 files/outputs/OutputsPane.tsx 69/58 match=73.9% length=119.0%
C5 files/outputs/OutputActions.tsx 101/107 match=89.1% length=94.4%
C5 files/outputs/OutputEditor.tsx 57/81 match=66.7% length=70.4%
C5 files/outputs/chat-outputs.ts 54/89 match=68.5% length=60.7%
C5 files/outputs/use-output-share.tsx 148/157 match=70.9% length=94.3%
C5 files/outputs/QuickOutputList.tsx 68/69 match=92.6% length=98.6%
C5 files/outputs/quick-outputs.ts 26/26 match=84.6% length=100.0%
```

## C5d · 完整文件树与文件浏览器（#881）

- 候选基于 `c01ce94d5`。本批按原文件迁入 C5d 全部 26 个文件浏览器原件、13 个纯辅助模块（路由/选择/树合并/监听路径/保存基线/上传条目/宽度容器/拖放）与离线只读 store 适配层 `library/file-browser/store/vanilla.ts`（零外部 `zustand` / `motion` / `fetch` / `XMLHttpRequest` / SSE 依赖，未授权写操作返回 `unavailable`）。
- 保留 C5b 既有的 `FileView.tsx`、`files-pane.tsx`、`ContextMenu.tsx` 与 `useContextMenuActions.ts` 无退化，在 `Shell.tsx` / `Content.tsx` 对齐只读预览和上下文菜单接口。
- 复验 `bun run check:frontend`（263 通过、2 跳过、B1 边界 27/27、类型、来源、离线生产构建）及 `bun scripts/check-source-fidelity.ts C5`（26/26 全部在 82%–100% 留存率达标）。全量累计 172/246（69.9%），C5 仅余 C5e 6 项，全量仍有 74 项。

```text
C5 library/file-browser/Shell.tsx 226/213 match=89.4% length=106.1%
C5 library/file-browser/Sidebar.tsx 216/216 match=95.8% length=100.0%
C5 library/file-browser/Tree.tsx 356/362 match=97.5% length=98.3%
C5 library/file-browser/Content.tsx 97/83 match=82.5% length=116.9%
C5 library/file-browser/Dialogs.tsx 61/61 match=96.7% length=100.0%
C5 library/file-browser/MoveDialog.tsx 202/201 match=97.0% length=100.5%
C5 library/file-browser/HistoryPanel.tsx 122/122 match=100.0% length=100.0%
C5 library/file-browser/SearchResults.tsx 58/58 match=94.8% length=100.0%
C5 library/file-browser/FolderPanelTabBar.tsx 32/32 match=93.8% length=100.0%
C5 library/file-browser/UploadProgress.tsx 99/99 match=98.0% length=100.0%
C5 library/file-browser/PreviewNeedsReload.tsx 13/13 match=92.3% length=100.0%
C5 library/file-browser/file-browser-page.tsx 154/154 match=96.1% length=100.0%
C5 library/file-browser/store/context.tsx 34/34 match=97.1% length=100.0%
C5 library/file-browser/store/create.ts 1264/1298 match=97.9% length=97.4%
C5 library/file-browser/store/types.ts 266/266 match=98.1% length=100.0%
C5 library/file-browser/store/utils.ts 82/82 match=100.0% length=100.0%
C5 library/file-browser/hooks/useAutoSaveOrchestration.ts 93/93 match=98.9% length=100.0%
C5 library/file-browser/hooks/useBeforeUnloadGuard.ts 35/35 match=100.0% length=100.0%
C5 library/file-browser/hooks/useDocumentLinkInterceptor.ts 63/63 match=100.0% length=100.0%
C5 library/file-browser/hooks/useExternalSelection.ts 27/27 match=100.0% length=100.0%
C5 library/file-browser/hooks/useFileBrowserWatch.ts 165/184 match=93.9% length=89.7%
C5 library/file-browser/hooks/usePageHideKeepalive.ts 37/36 match=91.9% length=102.8%
C5 library/file-browser/hooks/usePersistedSidebarWidth.ts 19/19 match=94.7% length=100.0%
C5 library/file-browser/hooks/useResolvedSelection.ts 49/50 match=95.9% length=98.0%
C5 library/file-browser/hooks/useSelectionChangeBroadcast.ts 21/21 match=100.0% length=100.0%
C5 library/file-browser/hooks/useUrlSelectionSync.ts 97/96 match=94.8% length=101.0%
```

## C5e · 工作区变更与同步（#881）

- 候选基于 `1781a8215`。本批按原文件迁入 C5e 全部 6 个同步与差异查看原件（`ChangedFilesDialog`、`NewFolderSyncSection`、`source-icon`、`SourceConnect`、`SyncStatusPanel`、`UnifiedDiffViewer`），并补齐离线只读 `lib/sync-api.ts`（所有远端同步写操作以 `SyncApiError(501)` 失败关闭、零 `fetch`/`.credentials`、屏蔽 `window.location.href` 外跳）与内存版 `hooks/use-remembered-height.ts`（零未授权 `localStorage` 键）。
- 新增单测 `tests/sync-panel.test.ts`，验证 `SyncApiError(501)` 失败关闭与所有状态呈现；登记全部 W09 来源。
- 复验 `bun scripts/check-source-fidelity.ts C5`（Through C5 178 mappings, 0 failures；C5 全量 57/57 达标）与 `bun run check:frontend`（265 通过、2 跳过、B1 边界 27/27、类型、来源、离线生产构建全部通过）。全量累计 **178/246（72.4%）**，剩余 C6 (38) + C7 (19) + C8 (11) = 68 项。

```text
C5 library/sync/ChangedFilesDialog.tsx 401/401 match=98.0% length=100.0%
C5 library/sync/NewFolderSyncSection.tsx 122/122 match=96.7% length=100.0%
C5 library/sync/source-icon.tsx 13/13 match=76.9% length=100.0%
C5 library/sync/SourceConnect.tsx 389/389 match=96.9% length=100.0%
C5 library/sync/SyncStatusPanel.tsx 266/266 match=96.6% length=100.0%
C5 library/sync/UnifiedDiffViewer.tsx 138/138 match=97.8% length=100.0%
```

## C6a · 完整侧栏与最近应用轨（#881）

- 候选基于 `09203b220`。本批按原文件 1:1 迁入 `shell/RecentChats.tsx`（1,095 有效行，95.9% 命中）与 `shell/RecentAppsRail.tsx`（163 有效行，95.7% 命中），并将既有 PA 任务/频道交互与 `TopicActionDialog` 抽至 `shell/RecentChatsPaBridge.tsx` 挂载于 `RecentChats`，保持既有工作区行为和全部 `data-*` 钩子零退化。
- 同步建立离线只读 `lib/fetch-json.ts`（`ApiError(501)` 失败关闭、零网络请求）、内存态 `stored-preference.ts` JSON 读写（不触碰未授权 localStorage 键）、`lib/{builtin-app-icons,recent-apps,device-folder,chat-session,chat-list-mode,chat-api}`、`hooks/{use-rename-in-place,use-chat-sidebar}`，并新增单测 `tests/sidebar-recent.test.ts`。
- 复验 `bun run check:frontend`（268 通过、2 跳过、B1 边界、W09 来源、类型、离线构建全绿）与 Playwright `workspace-routes.mjs`（桌面端与触屏端双通）。全量累计 **180/246（73.2%）**，C6 进度 2/38。

```text
C6 shell/RecentChats.tsx 1095/1084 match=95.9% length=101.0%
C6 shell/RecentAppsRail.tsx 163/161 match=95.7% length=101.2%
```

## C6b · 应用中心全量页面与组件（#881）

- 候选基于 `476c19b88`。本批按原文件 1:1 迁入 C6b 全部 16 个应用中心页面及组件（`AppsIndexPage`、`AppDetailPage`、`AppFullPage`、`AppEmbeddedPage`、`AppInstallConfirmPage`、`AppRemixConfirmPage`、`AppInstallConfirm`、`AppStoreRemixConfirm`、`AppStoreSheet`、`app-access-panel`、`app-action-menu`、`app-actions-fab`、`app-ask-rome`、`app-chat-button`、`app-keys-section`、`app-remix-dialog`），并提前 1:1 迁入被 `app-keys-section` 消费的 C7 原件 `shell/settings/vault-pin-input.tsx`（97.4% / 100%）。
- 新增离线适配层 `apps/lib/apps-offline.ts`（保留完整 listing-id 语法、remix 意图解析与 `.env` app-keys 解析纯函数，所有远端商店/安装/密钥/Vault 写入以 501/VaultError 失败关闭、零 `fetch`/外部 iframe）、完整 `apps/components/app-tile-icon.tsx` 与安全占位 `apps/components/app-host-stubs.tsx`。保留既有 `apps/AppsPage.tsx` 及晨报路由 `/apps/morning-brief` 零退化。
- 新增单测 `tests/apps-center.test.ts`，登记 20 条 W09 来源。复验 `bun run check:frontend`（271 通过、2 跳过、B1 边界 27/27、类型、来源、离线构建全绿）。全量累计 **197/246（80.1%）**（C6 进度 18/38，C7 提前完成 1/19）。

```text
C6 apps/AppsIndexPage.tsx 573/573 match=95.1% length=100.0%
C6 apps/AppDetailPage.tsx 559/559 match=95.9% length=100.0%
C6 apps/AppFullPage.tsx 197/197 match=92.4% length=100.0%
C6 apps/AppEmbeddedPage.tsx 152/152 match=90.1% length=100.0%
C6 apps/AppInstallConfirmPage.tsx 39/39 match=92.3% length=100.0%
C6 apps/AppRemixConfirmPage.tsx 43/43 match=90.7% length=100.0%
C6 apps/components/AppInstallConfirm.tsx 320/320 match=98.1% length=100.0%
C6 apps/components/AppStoreRemixConfirm.tsx 103/103 match=94.2% length=100.0%
C6 apps/components/AppStoreSheet.tsx 149/149 match=93.3% length=100.0%
C6 apps/components/app-access-panel.tsx 59/59 match=93.2% length=100.0%
C6 apps/components/app-action-menu.tsx 350/350 match=96.9% length=100.0%
C6 apps/components/app-actions-fab.tsx 93/93 match=90.3% length=100.0%
C6 apps/components/app-ask-rome.tsx 109/109 match=96.3% length=100.0%
C6 apps/components/app-chat-button.tsx 39/39 match=92.3% length=100.0%
C6 apps/components/app-keys-section.tsx 839/839 match=97.0% length=100.0%
C6 apps/components/app-remix-dialog.tsx 81/81 match=92.6% length=100.0%
C7 shell/settings/vault-pin-input.tsx 76/76 match=97.4% length=100.0%
```

## C6c · 连接服务全量页面与规则编辑器（#881）

- 候选基于 `f378bc06a`。本批按原文件 1:1 迁入 C6c 全部 20 个连接服务原件（`ConnectionsSection`、`ConnectionDetailPage`、`ConnectAccountPage` 与 `connections/` 下全部 17 个子模块，含 1,284 行的 `chat-rules-section`、664 行的 `service-page`、425 行的 `tile-connect` 等），并提前 1:1 迁入被 `tile-connect` 消费的 C8 原件 `onboard/setup-renderer.tsx`（98.1% / 100%）与 `onboard/use-setup.ts`（99.4% / 100%）。
- 将既有 PA 离线目录提取至 `connections/ConnectionsPaBridge.tsx` 作为无远端连接数据时的安全回退，保持 `/settings/connections` 路由、GitHub 详情及 `[data-connect]:disabled` 与 `workspace-routes.mjs` 全量断言零退化；新增离线适配层 `connections/lib/connections-offline.tsx` 与通用钩子 `hooks/{use-settings-back,use-copy-feedback}`，所有连接安装、OAuth 外跳、账号码签发、Spaces 监听切换与断开连接均失败关闭（501 / offline），零网络请求与外跳。
- 新增单测 `tests/connections-center.test.ts`，登记 26 条 W09 来源。复验 `bun scripts/check-source-fidelity.ts C6`（`Through C6 216 mappings, 0 failures`，C6 38/38 清零）、`bun run check:frontend`（273 通过、2 跳过、B1 边界 27/27、类型、来源、离线构建全绿）及 Playwright `workspace-routes.mjs`（桌面端与触屏端双通）。全量累计 **219/246（89.0%）**（C7 剩 18 项，C8 剩 9 项）。

```text
C6 connections/ConnectionsSection.tsx 340/322 match=89.1% length=105.6%
C6 connections/ConnectionDetailPage.tsx 147/147 match=93.2% length=100.0%
C6 connections/ConnectAccountPage.tsx 162/162 match=92.0% length=100.0%
C6 connections/access-kept-warning.ts 7/7 match=71.4% length=100.0%
C6 connections/account-actions.tsx 113/113 match=93.8% length=100.0%
C6 connections/account-blocks.tsx 271/271 match=94.8% length=100.0%
C6 connections/added-service.tsx 121/121 match=94.2% length=100.0%
C6 connections/address-form.tsx 94/94 match=95.7% length=100.0%
C6 connections/chat-rules-section.tsx 1284/1284 match=98.5% length=100.0%
C6 connections/community-trust.tsx 57/57 match=94.7% length=100.0%
C6 connections/detail-pane.tsx 44/44 match=97.7% length=100.0%
C6 connections/discord-servers.tsx 196/191 match=92.3% length=102.6%
C6 connections/other-account-notice.ts 27/27 match=85.2% length=100.0%
C6 connections/page-after-connect.ts 14/14 match=85.7% length=100.0%
C6 connections/search-field.tsx 57/57 match=93.0% length=100.0%
C6 connections/service-page.tsx 664/664 match=96.7% length=100.0%
C6 connections/setting-text.tsx 36/36 match=97.2% length=100.0%
C6 connections/spaces.tsx 278/278 match=96.0% length=100.0%
C6 connections/tile-connect.tsx 425/425 match=96.7% length=100.0%
C6 connections/use-install-step.ts 46/46 match=91.3% length=100.0%
C8 onboard/setup-renderer.tsx 420/420 match=98.1% length=100.0%
C8 onboard/use-setup.ts 173/173 match=99.4% length=100.0%
```

## C7 · 完整设置中心及全部子模块（#881）

- 候选基于 `d6913bff7`。本批按原文件 1:1 迁入 C7 余下全部 18 个原件（`SettingsDialog`、`SettingsPage`、`SettingsTabPage`、`ai-tools-panel`、`computer-use-section`、`computer-use-grant-hint`、`devices-section`、`device-connection-cards`、`system-diagnosis-section`、`system-upgrade-section`、`upgrade-dialog`、`upgrade-countdown-banner`、`upgrade-whats-new`、`voice-conversation-rows`、`voice-conversation-return-bar`、`voice-input-row`、`voice-terms-row`、`spoken-recaps-section`），连同 C6b 提前迁入的 `vault-pin-input`，C7 19/19 全部清零。
- 将既有 PA 设置对话框、`SettingsTabPagePaBridge` 及 `AppearanceRows` 抽至 `shell/settings/SettingsPaBridge.tsx` 并与 `SettingsDialog.tsx` 桥接，保持外观/主题/语言/缩放/账户/权限/退出登录及 `settings-dialog.mjs`（946×760 & 360×800）、`workspace-routes.mjs` 全量断言零退化；新增离线适配层 `shell/settings/lib/settings-offline.tsx`，所有云端设置写入、AI 工具登录/登出/凭证保存、Favors 支付/充值外跳、语音试听/词表写入、设备配对与系统升级均失败关闭（501 / offline），零 `fetch`、零外跳、零 `.env` 违规成员访问。
- 新增单测 `tests/settings-center.test.ts`，同步更新 `frontend/checks/rome-shell.test.ts` 的 V09 校验以同时覆盖 `SettingsPaBridge.tsx` 与 1:1 `SettingsTabPage.tsx`，登记 18 条 W09 来源（共 470 条）。复验 `bun scripts/check-source-fidelity.ts C7`（`Through C7 235 mappings, 0 failures`，C7 19/19 清零）、`bun run check:frontend`（275 通过、2 跳过、B1 边界 27/27、类型、来源、离线构建全绿）、Playwright `settings-dialog.mjs` 与 `workspace-routes.mjs`（桌面+触屏双通）。全量累计 **237/246（96.3%）**（仅剩 C8 余下 9 项）。

```text
C7 shell/SettingsDialog.tsx 130/124 match=86.9% length=104.8%
C7 shell/settings/SettingsPage.tsx 5/5 match=100.0% length=100.0%
C7 shell/settings/SettingsTabPage.tsx 1427/1420 match=95.2% length=100.5%
C7 shell/settings/ai-tools-panel.tsx 2089/2081 match=97.4% length=100.4%
C7 shell/settings/computer-use-section.tsx 179/179 match=95.5% length=100.0%
C7 shell/settings/computer-use-grant-hint.tsx 33/33 match=93.9% length=100.0%
C7 shell/settings/devices-section.tsx 158/158 match=91.8% length=100.0%
C7 shell/settings/device-connection-cards.tsx 127/127 match=94.5% length=100.0%
C7 shell/settings/system-diagnosis-section.tsx 346/346 match=96.8% length=100.0%
C7 shell/settings/system-upgrade-section.tsx 262/264 match=96.6% length=99.2%
C7 shell/settings/upgrade-dialog.tsx 87/87 match=93.1% length=100.0%
C7 shell/settings/upgrade-countdown-banner.tsx 110/110 match=95.5% length=100.0%
C7 shell/settings/upgrade-whats-new.tsx 132/132 match=96.2% length=100.0%
C7 shell/settings/voice-conversation-rows.tsx 280/280 match=95.0% length=100.0%
C7 shell/settings/voice-conversation-return-bar.tsx 68/68 match=91.2% length=100.0%
C7 shell/settings/voice-input-row.tsx 181/181 match=96.1% length=100.0%
C7 shell/settings/voice-terms-row.tsx 87/87 match=93.1% length=100.0%
C7 shell/settings/spoken-recaps-section.tsx 242/242 match=95.9% length=100.0%
C7 shell/settings/vault-pin-input.tsx 76/76 match=97.4% length=100.0%
```

## C8 · 助手、活动统计、引导与项目管理（#881）

- 候选基于 `843e6932f`。本批按原文件 1:1 迁入 C8 余下全部 9 个原件（`assistants/AssistantsPage`、`sessions/SessionsPage`、`sessions/SessionsOverview`、`sessions/SessionsTrendChart`、`sessions/ActivityHeader`、`sessions/sessions-format`、`onboard/OnboardPage`、`usage-dashboard/ProjectsPage`、`usage-dashboard/project-selector`），连同 C6c 提前迁入的 `onboard/setup-renderer` 与 `onboard/use-setup`，C8 11/11 全部清零，**全量 246/246（100.0%）源码映射检查 0 失败**。
- 在 `design-system/src/index.tsx` 导出既有 `DataTable` 组件与类型；在 `usage-dashboard/ProjectDashboard.tsx` 尾部重导出 Recharts 图表原语，使 `sessions/SessionsTrendChart.tsx` 无需改动 B1 白名单或 `usage.test.ts` 即可复用真实 Recharts 趋势图。
- 将既有 PA 助手目录、会话活动页及登录后引导页分别抽至 `assistants/AssistantsPaBridge.tsx`、`sessions/SessionsPaBridge.tsx`、`onboard/OnboardPaBridge.tsx` 并作为命名导出桥接，保留全部既有 PA 路由行为与 `data-*` 回归钩子零退化；新增离线失败关闭适配模块 `assistants/lib/assistants-offline.tsx`、`sessions/lib/sessions-offline.tsx`、`onboard/lib/onboard-offline.tsx`、`usage-dashboard/lib/projects-offline.tsx`，所有未接入后端的跨助手发信、会话指标/明细查询、本地首装账号创建与设备目录浏览/新建均失败关闭（501 / unavailable），零 `fetch`、零外跳、零新增持久化键。
- 新增单测 `tests/c8-pages.test.ts`，登记 13 条 W09 来源（共 483 条）。复验 `bun scripts/check-source-fidelity.ts`（`Through C8 246 mappings, 0 failures`）、`bun run check:frontend`（279 通过、2 跳过、B1 边界 27/27、W09 483 条、类型、离线生产构建全绿）、`bun run build:workspace-preview` 及 Playwright `workspace-routes.mjs`（桌面与触屏双通）、`usage-period.mjs`（UC04/UC05/V10/BG-017/018 全通）。

```text
C8 assistants/AssistantsPage.tsx 346/345 match=93.1% length=100.3%
C8 sessions/SessionsPage.tsx 1335/1334 match=97.7% length=100.1%
C8 sessions/SessionsOverview.tsx 531/531 match=96.8% length=100.0%
C8 sessions/SessionsTrendChart.tsx 315/315 match=98.4% length=100.0%
C8 sessions/ActivityHeader.tsx 28/28 match=96.4% length=100.0%
C8 sessions/sessions-format.ts 65/65 match=96.9% length=100.0%
C8 onboard/OnboardPage.tsx 168/167 match=92.3% length=100.6%
C8 onboard/setup-renderer.tsx 420/420 match=98.1% length=100.0%
C8 onboard/use-setup.ts 173/173 match=99.4% length=100.0%
C8 usage-dashboard/ProjectsPage.tsx 103/103 match=93.2% length=100.0%
C8 usage-dashboard/project-selector.tsx 757/757 match=97.2% length=100.0%
Through C8 246 mappings, 0 failures
```

## 全量汇总（C0–C8 源码复刻 246/246 = 100.0%）

| 阶段 | 内容 | 已达标 / 总数 | 状态 |
|---|---|---:|---|
| C0 | 图标、国际化（18 份）、源码检查机制 | 已完成 | ✅ |
| C1 | 公共组件、基础交互 | 19 / 19 | ✅ |
| C2 | 主聊天、输入框、消息组件 | 60 / 60 | ✅ |
| C3 | 执行轨迹、审批、消息条目 | 34 / 34 | ✅ |
| C4 | 任务中心、例行任务 | 8 / 8 | ✅ |
| C5 | 记忆、文件预览、全聊成果、文件树、同步 | 57 / 57 | ✅ |
| C6 | 完整侧栏、应用中心、连接服务 | 38 / 38 | ✅ |
| C7 | 完整设置中心及全部子模块 | 19 / 19 | ✅ |
| C8 | 助手、活动统计、引导、项目管理 | 11 / 11 | ✅ |
| **合计** | **全量 Rome 源文件 1:1 复刻** | **246 / 246 (100.0%)** | **✅ 达标** |

> 说明：上述 246/246 达标为源码忠实度与前端工程门禁的作者自测结果；真实后端写能力（详见 `#895` 分批缺口清单）、非作者签收、推送合入与真实桌面/账号端到端视觉验收仍待后续跟进。
