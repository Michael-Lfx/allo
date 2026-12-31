# Rome 源文件迁移进度

对应 [逐文件计划](ROME-1TO1-SOURCE-CLONE-PLAN.md) 和 [#881](https://github.com/Michael-Lfx/allo/issues/881)。候选分支 `feat/pa-rome-full-ui`，基线 `cf107d2a2`，上游 `7a2e7456b`。以下为作者自测，非作者复验待安排。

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
