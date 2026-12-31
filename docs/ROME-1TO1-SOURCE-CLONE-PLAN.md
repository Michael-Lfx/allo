# Flowy PA · Rome 源文件真 1:1 复刻执行计划（v3.0 · 废除极简壳与多余基建）

> **更新日期**：2026-12-31 15:05
> **取代旧版**：本计划彻底推翻此前导致 Agent 偷懒写 70–150 行占位壳的 v2 计划（`ROME-FULL-UI-PLAN.md`），改以**“先清三大路障 → 按精确清单逐文件原样复制 → 只拔网线不重写 UI → 机械验原件留存率”**为唯一执行规范。
> **只读源仓库**：[frontend/rome/packages/web/src](file:///C:/code/flowy/pa-rome-full-ui/frontend/rome/packages/web/src)（固定提交 `7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b`）
> **工作树**：[pa-rome-full-ui](file:///C:/code/flowy/pa-rome-full-ui)（分支 `feat/pa-rome-full-ui`）

---

## 一、四条反手写简版死规矩（写给所有执行 Agent）

1. **禁止从零重写，必须先 `cp` 原文件再改**：任何非 PA 原生业务文件，必须先把 `frontend/rome/packages/web/src/` 下对应的原 `.tsx/.ts/.css/.json` 文件**原封不动复制过来**，再在其上做最小减法。
2. **禁止多文件揉成一个简版页**：清单里列出的每个独立 Rome 原文件必须对应独立的 PA 目标文件（严禁再把 6 个 App 页揉成 100 行 `AppsPage.tsx`、把 27 个文件浏览器揉成 150 行 `BrowserPanel.tsx`、把 2,545 行 `RoutinesPage.tsx` + 366 行 `RoutineDetailPage.tsx` 揉成 103 行表单）。
3. **只做“换 import + 拔网线 + 洗品牌词”，一行原版 JSX 和 Tailwind 类名都不准重写**：
   - 允许改：① 把 `@/components/ui/*`、`lucide-react`、`@radix-ui/react-icons`、`sonner`、`@rome-os/ui/*` 改指 `@flowy/design-system` 与 PA 相对路径；② 摘除 `fetch` / `EventSource` / `WebSocket` / `Electron` / `@rome/api-types`，替换为 PA 已有真实数据或未接入只读/禁用态（**严禁假报成功**）；③ 清洗 `Rome`→`Flowy` 与 `PV04` 禁用词；
   - 严禁改：原版 JSX 层级、表单项、弹窗、抽屉、表格、Tailwind 类名、CSS 变量与交互结构。
4. **机械防偷懒验收门禁（新增 `scripts/check-source-fidelity.ts`）**：
   - 除少量 PA 混合容器（`Chat.tsx`、`FlowyShellLayout.tsx`、`FreeGrid.tsx`、`LoginPage.tsx`、`OutputsPanel.tsx`、`ProjectDashboard.tsx`）外，**每个迁入的 Rome 页面与组件必须满足**：
     - **目标有效行在原文件中的逐行命中率 ≥ 65%**（杜绝从零重写）；
     - **有效行篇幅留存率（相对原件）≥ 45%**（杜绝 `2,252L → 94L`、`1,362L → 66L`、`1,309L → 60L`）；
     - **清单中的 1:1 文件全部独立存在**；
   - 未过门槛直接红灯拦截，禁止提交。

---

## 二、当前已抓出的 18 个“极简重写假件”清零清单（必须逐个用真原件覆写）

截至 2026-12-31 15:00，对 `pa-rome-full-ui` 实扫原件逐行匹配度，以下文件均为 W1–W7 期间从零手写的极简占位壳，**一律列入本计划对应批次用 Rome 真原文件覆写替换**：

| 当前假件（`assistant-web/src/`） | 宣称对应的 Rome 源文件 | 实测有效行（现/原） | 篇幅比 | 原件命中率 | 清除批次 |
|---|---|---:|---:|---:|---|
| `routines/RoutinesPage.tsx` | `pages/RoutinesPage.tsx` | 94 / 2,252 | **4%** | **15%** | **C4** |
| `sessions/SessionsPage.tsx` | `pages/SessionsPage.tsx` | 60 / 1,309 | **5%** | **10%** | **C8** |
| `shell/settings/SettingsTabPage.tsx` | `pages/SettingsTabPage.tsx` | 66 / 1,362 | **5%** | **18%** | **C7** |
| `tasks/TaskList.tsx` | `components/concierge/TaskList.tsx` | 43 / 939 | **5%** | **19%** | **C4** |
| `files/FileView.tsx` | `components/file-browser/FileView.tsx` | 31 / 299 | **10%** | **13%** | **C5** |
| `onboard/OnboardPage.tsx` | `pages/OnboardPage.tsx` | 21 / 156 | **13%** | **10%** | **C8** |
| `apps/AppsPage.tsx` | `pages/AppsIndexPage.tsx`（并吞 5 页） | 90 / 547 | **16%** | **14%** | **C6** |
| `assistants/AssistantsPage.tsx` | `pages/AssistantsPage.tsx` | 52 / 321 | **16%** | **10%** | **C8** |
| `usage-dashboard/UsageSummaryView.tsx` | `components/chat/entries/UsageSummaryView.tsx` | 36 / 230 | **16%** | **14%** | **C3** |
| `chat/trace/TraceDrawer.tsx` | `components/agent-trace/TraceDrawer.tsx` | 67 / 359 | **19%** | **21%** | **C3** |
| `connections/ConnectionsSection.tsx` | `components/ConnectionsSection.tsx` | 88 / 305 | **29%** | **17%** | **C6** |
| `memory/MemoryPage.tsx` | `pages/MemoryPage.tsx` | 133 / 93 | 143% | **20%**（整页重写） | **C5** |
| `library/browser/BrowserPanel.tsx` | `components/file-browser/HistoryPanel.tsx` | 137 / 120 | 114% | **19%**（整页重写） | **C5** |
| `files/outputs/QuickOutputList.tsx` | `concierge/quick-bar/QuickOutputList.tsx` | 84 / 64 | 131% | **10%**（整页重写） | **C5** |
| `tasks/TaskListPane.tsx` | `components/concierge/TaskListPane.tsx` | 60 / 26 | 231% | **5%**（整页重写） | **C4** |
| `tasks/QuestionCard.tsx` | `components/chat/entries/QuestionCard.tsx` | 44 / 69 | 64% | **16%** | **C3** |
| `files/FileChip.tsx` | `components/chat/FileChip.tsx` | 26 / 50 | 52% | **19%** | **C5** |
| 全部 9 份 `locales/{en,zh-CN}/*.json` | `i18n/locales/{en,zh-CN}/*.json` | 450 / 2,948 键 | **15%** | 6%–42% | **C0** |

> **附：已扎实完成的基底（保留不动，不返工）**：
> - `design-system` 基础组件库（78 文件 / 11,611 行）、Ember/Slate 双主题、14 份本地字体、100% Rome CSS（含 `pending-image-preview.css`）；
> - W0 已落盘的 `markdown.tsx` `InertLink` 来源网址可见+一键复制、离线 `pele` Mermaid 流程图渲染；
> - PA 原有只读业务内核与 224 项业务/契约/安全单测（并在 C0 复核清理 W4/W5/W7 误改的 3 个业务文件：`assistant-api/files.ts`、`assistant-api/session.ts`、`usage-dashboard/model.ts`）。

---

## 三、C0 · 唯一前置清障（彻底扫平导致偷懒的 3 个路障，不做多余基建）

> **目标**：把复制任何一份 Rome 原文件时会炸的 3 个机械路障一次性扫平，让 C1–C8 复制即能编。

### C0.1 一次性补齐 Design System 全部 118 个缺失图标导出（实扫精确清单）
向 [design-system/src/index.tsx](file:///C:/code/flowy/pa-rome-full-ui/frontend/design-system/src/index.tsx) 一次性补导出 Rome 全量待迁文件用到的缺失图标（**均已安装，零新增包**）：
- **107 个缺失 `lucide-react` 符号**：`AlertTriangle, AlignLeft, AppWindow, Archive, ArchiveRestore, ArrowDownToLine, ArrowLeftRight, ArrowUpFromLine, ArrowUpRight, Ban, BellRing, Bot, Box, Brain, CalendarClock, ChevronUp, ChevronsUpDown, Chrome, CircleDot, CircleDotDashed, Cloud, Coins, CreditCard, Download, ExternalLink, Eye, EyeOff, FileDiff, FileOutput, FilePlus, FileQuestion, FileX, Filter, Fingerprint, FolderGit2, FolderInput, FolderKanban, FolderPlus, FolderUp, Gauge, GitBranch, GitCommitHorizontal, GitFork, GitMerge, GitPullRequest, GitPullRequestClosed, GitPullRequestDraft, Globe, Hash, History, KeyRound, Keyboard, Laptop, Layers3, LayoutDashboard, Library, Link2, Link2Off, ListFilter, ListTree, Loader2, LoaderCircle, LogIn, Maximize2, MessageCirclePlus, MessageCircleWarning, MessageSquarePlus, MessagesSquare, Mic, Minimize2, Minus, MonitorDown, MoreHorizontal, Newspaper, NotebookPen, Pause, Pencil, Phone, PinOff, Play, Plus, Power, Radio, RefreshCw, RotateCcw, SendHorizontal, Share2, Sheet, Square, SquareActivity, SquareMousePointer, Star, Store, ThumbsDown, ThumbsUp, Trash2, Undo2, Unplug, Upload, User, Users, WalletCards, Workflow, Zap, ZoomIn, ZoomOut, type LucideIcon`。
- **11 个缺失 `@radix-ui/react-icons` 符号**：`ActivityLogIcon, ArchiveIcon, CalendarIcon, ChevronDownIcon, ChevronRightIcon, Cross2Icon, DashboardIcon, DownloadIcon, EnterIcon, PlayIcon, TriangleRightIcon`。

### C0.2 一次性整份复制全部 9 份 Rome 原版双语 JSON（2,948 条词条，零手写）
写一次性确定性清洗脚本，从 `frontend/rome/packages/web/src/i18n/locales/{en,zh-CN}/` 整份复制全部 9 个命名空间并保留 PA 已有独有键，仅清洗 **234 处** 触发 `PV04`（`rome|opencode|google|gemini|openai|anthropic|https?://`）的词条：

| 命名空间 | Rome 原始键数 | 需清洗 PV04 数 | 当前 PA 残缺键数 | 动作 |
|---|---:|---:|---:|---|
| `activity.json` | 37 | **0** | 13 | 原样整份复制 |
| `routines.json` | 211 | **0** | 32 | 原样整份复制 |
| `files.json` | 189 | 4 | 72 | 整份复制 + 洗 4 处 + 保留 PA 独有键 |
| `onboard.json` | 58 | 5 | 10 | 整份复制 + 洗 5 处 |
| `apps.json` | 233 | 21 | 43 | 整份复制 + 洗 21 处 + 保留晨报键 |
| `auth.json` | 75 | 25 | 15 | 整份复制 + 洗 25 处 + 保留 PA 邮箱验证码键 |
| `common.json` | 335 | 31 | 167 | 整份复制 + 洗 31 处 + 保留 PA 独有键 |
| `chat.json` | 876 | 47 | 38 | 整份复制 + 洗 47 处 + 保留 PA 独有键 |
| `settings.json` | 934 | 101 | 60 | 整份复制 + 洗 101 处 + 保留 PA 独有键 |

### C0.3 机械防重写门禁 + 复核只读业务层
- 新增 `scripts/check-source-fidelity.ts`，纳入每批验收命令，自动报错拦截一切 `<65%` 命中率或 `<45%` 篇幅留存率的重写假件；
- 核查并清理 W4/W5/W7 越界改动的 3 个 PA 业务层文件（`assistant-api/files.ts`、`assistant-api/session.ts`、`usage-dashboard/model.ts`），确保不破坏 PA 现有 224 项业务/契约测试。

---

## 四、C1–C8 精确 1:1 源文件复刻清单（零 `/*` 通配符，逐文件锁死）

> 约定：下列所有源路径相对 `frontend/rome/packages/web/src/`，所有目标路径相对 `frontend/assistant-web/src/`。每个文件必须独立从对应源原样复制后仅做“换 import + 拔网线”，**严禁合并或手写替代**。

### C1 · 共享弹窗、骨架、品牌图标与通用组件（19 文件，2,043 行）
| Rome 原文件 | 行数 | 精确 PA 目标路径 |
|---|---:|---|
| `components/rome-confirm-dialog.tsx` | 135 | `components/rome-confirm-dialog.tsx` |
| `components/rome-input-dialog.tsx` | 137 | `components/rome-input-dialog.tsx` |
| `components/form-row-skeleton.tsx` | 42 | `components/form-row-skeleton.tsx` |
| `components/inline-skeleton.tsx` | 27 | `components/inline-skeleton.tsx` |
| `components/reveal-toggle.tsx` | 32 | `components/reveal-toggle.tsx` |
| `components/profile-names.tsx` | 130 | `components/profile-names.tsx` |
| `components/shortcuts-group.tsx` | 269 | `components/shortcuts-group.tsx` |
| `components/chat-list-layout-row.tsx` | 89 | `components/chat-list-layout-row.tsx` |
| `components/default-provider.tsx` | 149 | `components/default-provider.tsx` |
| `components/rome-credits-row.tsx` | 145 | `components/rome-credits-row.tsx` |
| `components/assistant-kind-icon.tsx` | 47 | `components/assistant-kind-icon.tsx` |
| `components/backend-unreachable.tsx` | 26 | `components/backend-unreachable.tsx` |
| `components/brand-icons/ai-tool-icons.tsx` | 351 | `components/brand-icons/ai-tool-icons.tsx` |
| `components/brand-icons/connection-badges.tsx` | 103 | `components/brand-icons/connection-badges.tsx` |
| `components/brand-icons/connector-icon.tsx` | 99 | `components/brand-icons/connector-icon.tsx` |
| `components/brand-icons/github-icon.tsx` | 17 | `components/brand-icons/github-icon.tsx` |
| `components/brand-icons/google-icon.tsx` | 26 | `components/brand-icons/google-icon.tsx` |
| `components/brand-icons/platform-icons.tsx` | 40 | `components/brand-icons/platform-icons.tsx` |
| `components/brand-icons/slack-icon.tsx` | 26 | `components/brand-icons/slack-icon.tsx` |

### C2 · 主聊完整输入框、回复引用链、置顶消息与气泡交互原件（60 文件，~10,900 行）
- **C2a · 输入框完整子目录（22 文件，替换现手写正则菜单）**：
  - `components/chat/composer/ConciergeComposer.tsx`(620L) → `chat/ConciergeComposer.tsx`
  - `components/chat/composer/PendingUploadsList.tsx`(481L) → `files/PendingUploadsList.tsx`
  - `components/chat/composer/ImagePreviewContent.tsx`(618L) → `chat/composer/ImagePreviewContent.tsx`
  - `components/chat/composer/VideoPreviewContent.tsx`(68L) → `chat/composer/VideoPreviewContent.tsx`
  - `components/chat/composer/video-poster.ts`(129L) → `chat/composer/video-poster.ts`
  - `components/chat/composer/SlashSkillMenu.tsx`(143L) → `chat/composer/SlashSkillMenu.tsx`
  - `components/chat/composer/SkillCommandChip.tsx`(48L) → `chat/composer/SkillCommandChip.tsx`
  - `components/chat/composer/use-slash-skill.ts`(49L) → `chat/composer/use-slash-skill.ts`
  - `components/chat/composer/AgentMentionMenu.tsx`(114L) → `chat/composer/AgentMentionMenu.tsx`
  - `components/chat/composer/AgentMentionChip.tsx`(49L) → `chat/composer/AgentMentionChip.tsx`
  - `components/chat/composer/AppGroupedPickerMenu.tsx`(324L) → `chat/composer/AppGroupedPickerMenu.tsx`
  - `components/chat/composer/use-token-picker.ts`(134L) → `chat/composer/use-token-picker.ts`
  - `components/chat/composer/ModelSelectorMenu.tsx`(311L) → `chat/composer/ModelSelectorMenu.tsx`
  - `components/chat/composer/ReasoningEffortMenu.tsx`(78L) → `chat/composer/ReasoningEffortMenu.tsx`
  - `components/chat/composer/VoiceInputControl.tsx`(201L) → `chat/composer/VoiceInputControl.tsx`
  - `components/chat/composer/VoiceInputSpokenText.tsx`(240L) → `chat/composer/VoiceInputSpokenText.tsx`
  - `components/chat/composer/use-voice-input.ts`(377L) → `chat/composer/use-voice-input.ts`
  - `components/chat/composer/use-voice-conversation.ts`(102L) → `chat/composer/use-voice-conversation.ts`
  - `components/chat/composer/WorkspaceContextChips.tsx`(172L) → `chat/composer/WorkspaceContextChips.tsx`
  - `components/chat/composer/TaskRunsAt.tsx`(36L) → `chat/composer/TaskRunsAt.tsx`
  - `components/chat/composer/composer-hints.ts`(62L) → `chat/composer/composer-hints.ts`
  - `components/chat/composer/use-slot-tap.ts`(30L) → `chat/composer/use-slot-tap.ts`
- **C2b · 回复引用与划词问 Flowy 完整子目录（全部 19 文件，2,521L）**：
  - `components/chat/reply/QuotedReply.tsx`(61L) → `chat/reply/QuotedReply.tsx`
  - `components/chat/reply/ReplyBar.tsx`(219L) → `chat/reply/ReplyBar.tsx`
  - `components/chat/reply/ReplyButton.tsx`(42L) → `chat/reply/ReplyButton.tsx`
  - `components/chat/reply/ChainFocusLayer.tsx`(183L) → `chat/reply/ChainFocusLayer.tsx`
  - `components/chat/reply/use-chain-focus.ts`(560L) → `chat/reply/use-chain-focus.ts`
  - `components/chat/reply/AskRomePopover.tsx`(244L) → `chat/reply/AskRomePopover.tsx`
  - `components/chat/reply/AskRomeSelection.tsx`(46L) → `chat/reply/AskRomeSelection.tsx`
  - `components/chat/reply/CommentQuotes.tsx`(75L) → `chat/reply/CommentQuotes.tsx`
  - `components/chat/reply/QuoteScope.tsx`(26L) → `chat/reply/QuoteScope.tsx`
  - `components/chat/reply/SentComment.tsx`(32L) → `chat/reply/SentComment.tsx`
  - `components/chat/reply/SourceLabel.tsx`(27L) → `chat/reply/SourceLabel.tsx`
  - `components/chat/reply/reply-draft.tsx`(355L) → `chat/reply/reply-draft.tsx`
  - `components/chat/reply/reply-draft-harness.tsx`(37L) → `chat/reply/reply-draft-harness.tsx`
  - `components/chat/reply/reply-drawing.ts`(106L) → `chat/reply/reply-drawing.ts`
  - `components/chat/reply/reply-source.ts`(154L) → `chat/reply/reply-source.ts`
  - `components/chat/reply/quote-scope.ts`(141L) → `chat/reply/quote-scope.ts`
  - `components/chat/reply/comment-sources.ts`(82L) → `chat/reply/comment-sources.ts`
  - `components/chat/reply/app-quote.ts`(95L) → `chat/reply/app-quote.ts`
  - `components/chat/reply/thread-anchor.ts`(36L) → `chat/reply/thread-anchor.ts`
- **C2c · 置顶消息与气泡交互完整件（19 文件）**：
  - `components/chat/pin/MessageLocateIcon.tsx`(26L) → `chat/pin/MessageLocateIcon.tsx`
  - `components/chat/pin/PinMessageButton.tsx`(42L) → `chat/pin/PinMessageButton.tsx`
  - `components/chat/pin/PinnedMessageTab.tsx`(143L) → `chat/pin/PinnedMessageTab.tsx`
  - `components/chat/pin/pinned-messages.ts`(94L) → `chat/pin/pinned-messages.ts`
  - `components/chat/TurnActions.tsx`(87L) → `chat/TurnActions.tsx`
  - `components/chat/TurnFeedbackButtons.tsx`(207L) → `chat/TurnFeedbackButtons.tsx`
  - `components/chat/TurnBranchButton.tsx`(169L) → `chat/TurnBranchButton.tsx`
  - `components/chat/TurnSummaryGroup.tsx`(307L) → `chat/TurnSummaryGroup.tsx`
  - `components/chat/ConciergeUnreadDivider.tsx`(21L) → `chat/ConciergeUnreadDivider.tsx`
  - `components/chat/ConciergeUnreadPill.tsx`(106L) → `chat/ConciergeUnreadPill.tsx`
  - `components/chat/ChatTimelineRail.tsx`(212L) → `chat/ChatTimelineRail.tsx`
  - `components/chat/ChatImage.tsx`(301L) → `chat/ChatImage.tsx`
  - `components/chat/ChatPictureSet.tsx`(147L) → `chat/ChatPictureSet.tsx`
  - `components/chat/PictureWindow.tsx`(101L) → `chat/PictureWindow.tsx`
  - `components/chat/link-preview/LinkPreview.tsx` → `chat/link-preview/LinkPreview.tsx`
  - `components/chat/UserMessageBubble.tsx`(158L) → `chat/UserMessageBubble.tsx`
  - `components/concierge/ChatHeaderActions.tsx`(306L) → `chat/ChatHeaderActions.tsx`
  - `components/concierge/ChatSettingsFields.tsx`(202L) → `chat/ChatSettingsFields.tsx`
  - `components/concierge/VoiceCallHeader.tsx`(220L) → `chat/VoiceCallHeader.tsx`

### C3 · 执行轨迹、审批流、提问、思考、工具与子代理原件（34 文件，~5,500 行，替换假 TraceDrawer / QuestionCard / UsageSummaryView）
- **C3a · `components/agent-trace/` 全部 7 文件（1,072L）**：
  - `AgentTrace.tsx`(147L)、`ActionExecutionTree.tsx`(290L)、`CollapsedTraceSummary.tsx`(139L)、`CollapsibleTraceRow.tsx`(51L)、`TraceDrawer.tsx`(438L，**替换 74L 假件**)、`TraceRunRow.tsx`(37L)、`turn-api.ts`(10L) → `chat/trace/<同名>`
- **C3b · `components/chat/approval/` 全部 6 文件（670L）**：
  - `ApprovalCard.tsx`(216L)、`ApprovalPreviewBody.tsx`(43L)、`SecretAccessCard.tsx`(135L)、`derive-card-status.ts`(44L)、`secret-names.ts`(15L)、`use-approval-card.ts`(217L) → `tasks/approval/<同名>`（严格保留 PA `waitId` 与旧卡只读边界）
- **C3c · `components/chat/entries/` 核心条目与实时活动（21 文件）**：
  - `QuestionCard.tsx`(98L，**替换 44L 假件**)、`SettledCard.tsx`(133L)、`ThinkingBlock.tsx`(74L)、`ToolCallView.tsx`(258L)、`ToolUseBlock.tsx`(31L)、`ToolResultBlock.tsx`(33L)、`SubagentCallView.tsx`(149L)、`AgentCallView.tsx`(125L)、`TurnRecapView.tsx`(15L)、`TraceJsonView.tsx`(218L)、`TracePayload.tsx`(217L)、`TextBlock.tsx`(101L)、`AiToolsCard.tsx`(234L)、`ConnectCard.tsx`(278L)、`RoutineDraftCard.tsx`(499L)、`UsageSummaryView.tsx`(250L，**替换 36L 假件**)、`live-task-cards.tsx`(42L)、`parse-entries.ts`(38L) → `chat/entries/<同名>`
  - `components/chat/DelegatedSubagentGroup.tsx`(142L) → `chat/DelegatedSubagentGroup.tsx`
  - `components/chat/LiveTurnActivity.tsx`(91L) → `chat/LiveTurnActivity.tsx`
  - `components/chat/TraceTrigger.tsx`(29L) → `chat/TraceTrigger.tsx`

### C4 · 独立任务列表与周期任务整页原件（8 文件，4,524 行，替换 52L 假 TaskList 与 103L 假 RoutinesPage）
| Rome 原文件 | 行数 | 精确 PA 目标路径 | 说明 |
|---|---:|---|---|
| `components/concierge/TaskList.tsx` | 1,080 | `tasks/TaskList.tsx` | **整文件覆写 52L 假件**；保留 PA 全部 8 态与暂停/继续/停止真操作 |
| `components/concierge/TaskListPane.tsx` | 43 | `tasks/TaskListPane.tsx` | **覆写 71L 假件** |
| `components/concierge/task-list-words.ts` | 90 | `tasks/task-list-words.ts` | 原样搬入 |
| `components/concierge/tasks.ts` | 23 | `tasks/tasks.ts` | 原样搬入 |
| `components/concierge/TopicChatArchiveDialog.tsx` | 192 | `shell/TopicChatArchiveDialog.tsx` | 原样搬入 |
| `components/concierge/TopicChatDeleteDialog.tsx` | 188 | `shell/TopicChatDeleteDialog.tsx` | 原样搬入 |
| `pages/RoutinesPage.tsx` | 2,545 | `routines/RoutinesPage.tsx` | **整文件覆写 103L 假件**（用受控表单与 `Intl` 替代 `@tanstack/react-form`/`date-fns`，保留 100% 原版 UI 与 Cron 表单） |
| `pages/RoutineDetailPage.tsx` | 366 | `routines/RoutineDetailPage.tsx` | **独立页面文件，不再与列表揉合** |

### C5 · 记忆管理、工作区文件树、多格式预览、全聊成果与同步原件（51 文件，~10,500 行，替换假 MemoryPage / BrowserPanel / FileView / QuickOutputList / FileChip）
- **C5a · 记忆与工作目录（7 文件，895L）**：
  - `pages/MemoryPage.tsx`(111L，**覆写 146L 重写件**) → `memory/MemoryPage.tsx`
  - `components/chat/MemoryFileSheet.tsx`(96L) → `memory/MemoryFileSheet.tsx`
  - `components/concierge/quick-bar/ChatMemoryLayer.tsx`(315L) → `chat/quick-bar/ChatMemoryLayer.tsx`
  - `components/concierge/quick-bar/WorkingFoldersLayer.tsx`(45L) → `chat/quick-bar/WorkingFoldersLayer.tsx`
  - `components/concierge/quick-bar/memory-text.ts`(21L) → `chat/quick-bar/memory-text.ts`
  - `components/concierge/quick-bar/use-working-folders.ts`(135L) → `chat/quick-bar/use-working-folders.ts`
  - `components/concierge/DraftWorkingFolders.tsx`(172L) → `chat/DraftWorkingFolders.tsx`
- **C5b · 文件预览、附件芯片与 DOCX/XLSX（8 文件，1,825L）**：
  - `components/file-browser/FileView.tsx`(376L，**覆写 40L 假件**) → `files/FileView.tsx`
  - `components/file-preview.tsx`(311L) → `files/FilePreview.tsx`（保留 PA `2 MiB` / HTML CSP 边界 + Shiki 高亮）
  - `components/chat/FileChip.tsx`(66L，**覆写 33L 假件**) → `files/FileChip.tsx`
  - `components/file-actions.tsx`(105L) → `files/file-actions.tsx`
  - `components/file-ask-rome.tsx`(355L) → `files/file-ask-rome.tsx`
  - `components/files-pane.tsx`(540L) → `library/files-pane.tsx`
  - `components/docx-preview-pane.tsx`(331L) → `files/docx-preview-pane.tsx`（核验离线包安全边界后接入）
  - `components/spreadsheet-preview-pane.tsx`(195L) → `files/spreadsheet-preview-pane.tsx`（核验离线包安全边界后接入）
- **C5c · 全聊成果面板与快捷产出（8 文件，1,585L；保留 PA 原有单消息 `files/OutputsPanel.tsx` 一字不动）**：
  - `components/chat/outputs/OutputsPanel.tsx`(813L) → `files/outputs/ChatOutputsPanel.tsx`
  - `components/chat/outputs/OutputsPane.tsx`(72L) → `files/outputs/OutputsPane.tsx`
  - `components/chat/outputs/OutputActions.tsx`(137L) → `files/outputs/OutputActions.tsx`
  - `components/chat/outputs/OutputEditor.tsx`(113L) → `files/outputs/OutputEditor.tsx`
  - `components/chat/outputs/chat-outputs.ts`(148L) → `files/outputs/chat-outputs.ts`
  - `components/chat/outputs/use-output-share.tsx`(192L) → `files/outputs/use-output-share.tsx`
  - `components/concierge/quick-bar/QuickOutputList.tsx`(72L，**覆写 94L 假件**) → `files/outputs/QuickOutputList.tsx`
  - `components/concierge/quick-bar/quick-outputs.ts`(38L) → `files/outputs/quick-outputs.ts`
- **C5d · 完整 `file-browser/` 目录树与历史面板（22 文件，替换 150L 假 `BrowserPanel.tsx`）**：
  - `Shell.tsx`(239L)、`Sidebar.tsx`(234L)、`Tree.tsx`(392L，CSS 过渡替 `motion`)、`Content.tsx`(101L)、`ContextMenu.tsx`(422L)、`Dialogs.tsx`(65L)、`MoveDialog.tsx`(239L)、`HistoryPanel.tsx`(127L)、`SearchResults.tsx`(61L)、`FolderPanelTabBar.tsx`(42L)、`UploadProgress.tsx`(109L)、`PreviewNeedsReload.tsx`(19L) + `store/{context,create,types,utils}`（React Context + `useReducer` 替 `zustand`）+ 必要 `hooks/*` + `components/file-browser-page.tsx`(197L) → `library/file-browser/<同名>`
- **C5e · 工作区变更与同步 `components/sync/` 全部 6 文件（1,463L）**：
  - `ChangedFilesDialog.tsx`(438L)、`NewFolderSyncSection.tsx`(150L)、`source-icon.tsx`(17L)、`SourceConnect.tsx`(427L)、`SyncStatusPanel.tsx`(284L)、`UnifiedDiffViewer.tsx`(147L) → `library/sync/<同名>`

### C6 · 侧栏完整对话、动态应用中心（承接晨报）与连接服务原件（39 文件，~10,500 行，替换假 AppsPage / ConnectionsSection）
- **C6a · 侧栏对话完整原件（2 文件）**：
  - `shell/RecentChats.tsx`(1,268L) → `shell/RecentChats.tsx`（保留 PA 主聊与快照任务，完整还原原版分组、频道、右键/更多菜单）
  - `shell/RecentAppsRail.tsx` → `shell/RecentAppsRail.tsx`
- **C6b · 动态应用中心全套原件（16 文件，删除 100L 假 `AppsPage.tsx`，晨报作为内置应用无损承接保 `#893`）**：
  - `pages/AppsIndexPage.tsx`(698L)、`pages/AppDetailPage.tsx`(627L)、`pages/AppFullPage.tsx`(243L)、`pages/AppEmbeddedPage.tsx`(207L)、`pages/AppInstallConfirmPage.tsx`(46L)、`pages/AppRemixConfirmPage.tsx`(45L) → `apps/<同名>`
  - `components/AppInstallConfirm.tsx`(368L)、`components/AppStoreRemixConfirm.tsx`(109L)、`components/AppStoreSheet.tsx`(171L)、`components/app-access-panel.tsx`(63L)、`components/app-action-menu.tsx`(390L)、`components/app-actions-fab.tsx`(117L)、`components/app-ask-rome.tsx`(140L)、`components/app-chat-button.tsx`(50L)、`components/app-keys-section.tsx`(916L)、`components/app-remix-dialog.tsx`(90L) → `apps/components/<同名>`
- **C6c · 连接服务全套原件（20 文件，5,198L，覆写 98L 假 `ConnectionsSection.tsx`）**：
  - `components/ConnectionsSection.tsx`(400L) → `connections/ConnectionsSection.tsx`
  - `pages/ConnectionDetailPage.tsx`(192L) → `connections/ConnectionDetailPage.tsx`
  - `pages/ConnectAccountPage.tsx`(202L) → `connections/ConnectAccountPage.tsx`
  - `components/connections/` 全部 17 文件（`access-kept-warning.ts`、`account-actions.tsx`、`account-blocks.tsx`、`added-service.tsx`、`address-form.tsx`、`chat-rules-section.tsx`(1,507L)、`community-trust.tsx`、`detail-pane.tsx`、`discord-servers.tsx`、`other-account-notice.ts`、`page-after-connect.ts`、`search-field.tsx`、`service-page.tsx`(739L)、`setting-text.tsx`、`spaces.tsx`、`tile-connect.tsx`(548L)、`use-install-step.ts`）→ `connections/<同名>`

### C7 · 完整设置中心全套原件（18 文件，~6,900 行，覆写 73L 假 `SettingsTabPage.tsx`）
- `pages/SettingsDialog.tsx`(138L) → `shell/SettingsDialog.tsx`（保留 `use-settings-backdrop` 覆盖不卸载主聊）
- `pages/SettingsPage.tsx`(8L) → `shell/settings/SettingsPage.tsx`
- `pages/SettingsTabPage.tsx`(1,578L，**整文件覆写 73L 假件**) → `shell/settings/SettingsTabPage.tsx`
- 15 个设置子区块原件全量迁入 `shell/settings/`：
  `ai-tools-panel.tsx`(2,260L)、`computer-use-section.tsx`(187L)、`computer-use-grant-hint.tsx`(40L)、`devices-section.tsx`(180L)、`device-connection-cards.tsx`(138L)、`system-diagnosis-section.tsx`(385L)、`system-upgrade-section.tsx`(301L)、`upgrade-dialog.tsx`(105L)、`upgrade-countdown-banner.tsx`(132L)、`upgrade-whats-new.tsx`(158L)、`voice-conversation-rows.tsx`(321L)、`voice-conversation-return-bar.tsx`(83L)、`voice-input-row.tsx`(219L)、`voice-terms-row.tsx`(104L)、`spoken-recaps-section.tsx`(255L)、`vault-pin-input.tsx`(86L)

### C8 · 助手、活动统计、首次引导与用量原件（11 文件，~4,800 行，覆写 52L 假 AssistantsPage / 60L 假 SessionsPage / 21L 假 OnboardPage）
- `pages/AssistantsPage.tsx`(408L，**覆写 52L 假件**) → `assistants/AssistantsPage.tsx`
- `pages/SessionsPage.tsx`(1,401L，**覆写 60L 假件**) → `sessions/SessionsPage.tsx`
- `pages/SessionsOverview.tsx`(544L) → `sessions/SessionsOverview.tsx`
- `pages/SessionsTrendChart.tsx`(334L) → `sessions/SessionsTrendChart.tsx`
- `pages/ActivityHeader.tsx`(30L) → `sessions/ActivityHeader.tsx`
- `pages/sessions-format.ts`(77L) → `sessions/sessions-format.ts`
- `pages/OnboardPage.tsx`(194L，**覆写 21L 假件**) → `onboard/OnboardPage.tsx`
- `components/setup/setup-renderer.tsx`(492L) → `onboard/setup-renderer.tsx`
- `components/setup/use-setup.ts`(248L) → `onboard/use-setup.ts`
- `pages/ProjectsPage.tsx`(121L) + `components/project-selector.tsx`(859L) → `usage-dashboard/<同名>`（配合现有 PA `ProjectDashboard.tsx` 权威余额/代际逻辑）

---

## 五、经核验明确排除的 Rome 非 PA 专属文件（不迁）
仅排除与 PA Tauri 个人桌面架构物理不兼容的 6 类文件：
1. **Electron 壳**：`packages/desktop-base-web`、`DesktopTitlebar.tsx`、`desktop-tray.tsx`、`this-mac-settings.tsx`、`lib/electron-shell.ts`；
2. **远程 Linux 节点与 noVNC**：`packages/rome-node-ui`、`packages/rome-node-web`、`DesktopPage.tsx`、`desktop-vnc.ts`、`DesktopWidget.tsx`；
3. **匿名公开分享与团队拉新**：`pages/share/`、`JoinPage.tsx`、`VisitorChat.tsx`、`PublicChat.tsx`、`team-{section,platforms,discord,slack,github}.tsx`；
4. **上游旧认证与外部 CLI 设备登录**：`CallbackPage.tsx`、`ConnectPage.tsx`、`DeviceConnectPage.tsx`、`DeviceActivityPage.tsx`、`chatgpt-login-modal.tsx`、`codex-device-login-modal.tsx`、`cloud-login-button.tsx`；
5. **10MB+ 外部编辑器与外部沙箱 SDK**：`monaco-file-editor.tsx`（本地 Shiki 替代）、`components/chat/entries/widget-ui/`（`@a2ui/*`）、`rome-app-host.tsx`；
6. **开发调试页**：`pages/dev/`。

---

## 六、每批唯一验收标准（少一条都不准交差）

每完成一批（C0 → C8），必须同时跑过下面 4 条命令并附原件留存报告：
1. `bun scripts/check-source-fidelity.ts`：**零手写简版假件**（所有本批新迁/覆写文件达到原件命中率 ≥ 65%、篇幅留存率 ≥ 45%，无合并违例）；
2. `bun run typecheck && bun run build`：类型、B1 边界与离线构建全绿；
3. `bun frontend/checks/provenance.ts`：W09 逐文件登记且 `provenance/README.md` 同步；
4. `bun run test:frontend`：既有 224+ 项 PA 业务/契约/安全测试零回退（同时保持 `#893` 晨报经 `/apps` 路由全绿）。
