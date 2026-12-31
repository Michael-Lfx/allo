# Rome 消费者逐文件审计

以 ede58e432 的 scripts/rome-files.json 和现有同序清单为准。静态图只沿相对路径，含重导出及字面量动态导入。值图剔除显式类型边。直连项列出值图中所有静态上游，不把未执行的导入当成渲染。正式入口 main.tsx 两次均为 0。

退回候选用 git archive 独立解包，再执行 bun frontend/checks/rome-graph.ts 解包目录/frontend/assistant-web/src。当前图在仓根执行同一命令且不带目录。列内两位依次表示静态可达及值可达。

函数列来自 Chromium V8 的具名函数调用，限 correction-routes、workspace-routes、chat-workspace 的两个视口，设置 ROME_COVERAGE=1 复跑。每行最多列四个名称。空白表示这六次采样没有观察到具名函数，匿名函数、其他专项测试不在分母。组件执行可能只返回 null，特别是 app-remix-dialog。实际显示需对照 DOM 断言与截图。

A 接入现有数据，B 展示并禁用，C 缺权威数据或权限，D 条件分支，E 业务职责不同，F 无产品消费者。原因与缺口按目标文件记录。旧图的 88 行用 ★ 标识。

|阶段|总数|原静态|原值|现静态|现值|现静态外|采样具名调用文件|
|---|---:|---:|---:|---:|---:|---:|---:|
| C1 | 19 | 17 | 17 | 18 | 18 | 1 | 8 |
| C2 | 60 | 47 | 46 | 48 | 47 | 12 | 39 |
| C3 | 34 | 22 | 22 | 22 | 22 | 12 | 7 |
| C4 | 8 | 5 | 5 | 8 | 8 | 0 | 6 |
| C5 | 57 | 25 | 25 | 35 | 34 | 22 | 21 |
| C6 | 38 | 20 | 20 | 37 | 37 | 1 | 16 |
| C7 | 19 | 13 | 13 | 13 | 13 | 6 | 8 |
| C8 | 11 | 9 | 9 | 9 | 9 | 2 | 5 |
| 合计 | 246 | 158 | 157 | 190 | 188 | 56 | 110 |

|阶段|目标（src 下）|原→现|当前直接导入方（值图内）|处置或依赖|已观察函数样例|
|---|---|---|---|---|---|
| C1 | `components/rome-confirm-dialog.tsx` | 11 → 11 | components/default-provider.tsx、connections/account-actions.tsx、connections/chat-rules-section.tsx、connections/discord-servers.tsx、shell/RecentChats.tsx、shell/TopicChatArchiveDialog.tsx、shell/TopicChatDeleteDialog.tsx、apps/components/app-keys-section.tsx、files/outputs/use-output-share.tsx、shell/settings/ai-tools-panel.tsx、shell/settings/system-upgrade-section.tsx | 值调用见右列，仅说明该模块有代码执行 | RomeConfirmDialog、useConfirm |
| C1 ★ | `components/rome-input-dialog.tsx` | 00 → 11 | shell/RecentChatsPaBridge.tsx、apps/components/app-remix-dialog.tsx | B 侧栏重命名选中原标题，禁用提交，BG-009，workspace-routes | RomeInputDialog |
| C1 | `components/form-row-skeleton.tsx` | 11 → 11 | apps/AppDetailPage.tsx、shell/settings/spoken-recaps-section.tsx | D 过渡期骨架，使用 correction-routes 等待内容替换，不能据此证明数据 | — |
| C1 | `components/inline-skeleton.tsx` | 11 → 11 | apps/AppDetailPage.tsx、apps/AppsIndexPage.tsx、components/form-row-skeleton.tsx、components/rome-credits-row.tsx、routines/RoutineDetailPage.tsx、routines/RoutinesPage.tsx、apps/components/app-keys-section.tsx、apps/components/AppInstallConfirm.tsx、apps/components/AppStoreRemixConfirm.tsx、library/sync/SyncStatusPanel.tsx、shell/settings/ai-tools-panel.tsx、shell/settings/SettingsTabPage.tsx、shell/settings/spoken-recaps-section.tsx、shell/settings/system-diagnosis-section.tsx、shell/settings/system-upgrade-section.tsx、shell/settings/voice-conversation-rows.tsx、shell/settings/voice-input-row.tsx | D 过渡期骨架，使用 correction-routes 等待内容替换，不能据此证明数据 | InlineSkeleton、TextSkeleton |
| C1 | `components/reveal-toggle.tsx` | 11 → 11 | apps/components/app-keys-section.tsx、shell/settings/vault-pin-input.tsx | C BG-031 仅密钥服务授权后显示，correction-routes 证明离线入口禁用 | — |
| C1 | `components/profile-names.tsx` | 11 → 11 | shell/settings/SettingsPaBridge.tsx | A 账户页展示已登录用户公开名称，settings-dialog | — |
| C1 | `components/shortcuts-group.tsx` | 11 → 11 | shell/settings/SettingsTabPage.tsx | 值调用见右列，仅说明该模块有代码执行 | ShortcutsGroup、useDesktopShortcut |
| C1 | `components/chat-list-layout-row.tsx` | 11 → 11 | shell/settings/SettingsTabPage.tsx | 值调用见右列，仅说明该模块有代码执行 | ChatListLayoutRow |
| C1 | `components/default-provider.tsx` | 11 → 11 | shell/settings/ai-tools-panel.tsx | C BG-033 未收到供应商状态和权益，不推断已登录或额度 | — |
| C1 | `components/rome-credits-row.tsx` | 11 → 11 | shell/settings/ai-tools-panel.tsx | C BG-033 未收到供应商状态和权益，不推断已登录或额度 | — |
| C1 | `components/assistant-kind-icon.tsx` | 11 → 11 | assistants/AssistantsPage.tsx | C BG-028 缺助手目录条目，不虚构类型 | — |
| C1 ★ | `components/backend-unreachable.tsx` | 00 → 00 | — | C BG-047 无全局探活或重试周期，局部 501 不能替代 | — |
| C1 | `components/brand-icons/ai-tool-icons.tsx` | 11 → 11 | components/assistant-kind-icon.tsx、sessions/SessionsOverview.tsx、sessions/SessionsTrendChart.tsx、shell/settings/ai-tools-panel.tsx | B 模型页两张供应商卡均禁用，settings-dialog，BG-033 | — |
| C1 | `components/brand-icons/connection-badges.tsx` | 11 → 11 | connections/tile-connect.tsx | C BG-015 无授权服务状态，只显示静态参考服务 | — |
| C1 | `components/brand-icons/connector-icon.tsx` | 11 → 11 | connections/added-service.tsx、connections/ConnectionsSection.tsx、connections/service-page.tsx、components/brand-icons/connection-badges.tsx | C BG-015 无授权服务状态，只显示静态参考服务 | — |
| C1 | `components/brand-icons/github-icon.tsx` | 11 → 11 | connections/ConnectionsPaBridge.tsx、components/brand-icons/connector-icon.tsx、library/sync/source-icon.tsx | 值调用见右列，仅说明该模块有代码执行 | GithubIcon |
| C1 | `components/brand-icons/google-icon.tsx` | 11 → 11 | components/brand-icons/connector-icon.tsx、library/sync/source-icon.tsx | C BG-015 无授权服务状态，只显示静态参考服务 | — |
| C1 | `components/brand-icons/platform-icons.tsx` | 11 → 11 | shell/settings/device-connection-cards.tsx | 值调用见右列，仅说明该模块有代码执行 | AndroidIcon、AppleIcon、LinuxIcon、WindowsIcon |
| C1 | `components/brand-icons/slack-icon.tsx` | 11 → 11 | connections/ConnectionsPaBridge.tsx、components/brand-icons/connector-icon.tsx | 值调用见右列，仅说明该模块有代码执行 | SlackIcon |
| C2 | `chat/ConciergeComposer.tsx` | 11 → 11 | chat/ChatComposer.tsx | 值调用见右列，仅说明该模块有代码执行 | ConciergeComposer2、onChange、onClick、onInput |
| C2 | `files/PendingUploadsList.tsx` | 11 → 11 | chat/ChatComposer.tsx | 值调用见右列，仅说明该模块有代码执行 | PendingUploadsList |
| C2 | `chat/composer/ImagePreviewContent.tsx` | 11 → 11 | files/PendingUploadsList.tsx、chat/composer/VideoPreviewContent.tsx | C BG-001 受控图片待交付，不能从正文生成媒体地址 | — |
| C2 | `chat/composer/VideoPreviewContent.tsx` | 11 → 11 | files/PendingUploadsList.tsx | C BG-001 无受控视频或海报来源，禁止远端媒体请求 | — |
| C2 | `chat/composer/video-poster.ts` | 11 → 11 | files/PendingUploadsList.tsx | C BG-001 无受控视频或海报来源，禁止远端媒体请求 | — |
| C2 | `chat/composer/SlashSkillMenu.tsx` | 11 → 11 | chat/ConciergeComposer.tsx | 值调用见右列，仅说明该模块有代码执行 | SlashSkillMenu2、groupAndFilter |
| C2 | `chat/composer/SkillCommandChip.tsx` | 11 → 11 | chat/ConciergeComposer.tsx | C BG-003 未收到技能命令标识，斜杠菜单只展示不可用 | — |
| C2 | `chat/composer/use-slash-skill.ts` | 11 → 11 | chat/ConciergeComposer.tsx | 值调用见右列，仅说明该模块有代码执行 | useSlashSkill |
| C2 | `chat/composer/AgentMentionMenu.tsx` | 11 → 11 | chat/ConciergeComposer.tsx | 值调用见右列，仅说明该模块有代码执行 | AgentMentionMenu2、getItemKey、renderItemLabel、toPickerGroups |
| C2 ★ | `chat/composer/AgentMentionChip.tsx` | 00 → 00 | — | C BG-043 缺授权 appId、agentName，当前 @ 只插入任务或文件文本 | — |
| C2 | `chat/composer/AppGroupedPickerMenu.tsx` | 11 → 11 | chat/composer/AgentMentionMenu.tsx、chat/composer/SlashSkillMenu.tsx | 值调用见右列，仅说明该模块有代码执行 | AppGroupedPickerMenuInner、onCloseAutoFocus、onOpenAutoFocus |
| C2 | `chat/composer/use-token-picker.ts` | 11 → 11 | chat/ConciergeComposer.tsx、chat/composer/use-slash-skill.ts | 值调用见右列，仅说明该模块有代码执行 | findMentionToken、findSkillToken、handleKeyDown、useTokenPicker |
| C2 | `chat/composer/ModelSelectorMenu.tsx` | 11 → 11 | chat/Chat.tsx | 值调用见右列，仅说明该模块有代码执行 | ModelSelectorMenu |
| C2 | `chat/composer/ReasoningEffortMenu.tsx` | 11 → 11 | chat/Chat.tsx | 值调用见右列，仅说明该模块有代码执行 | ReasoningEffortMenu |
| C2 | `chat/composer/VoiceInputControl.tsx` | 11 → 11 | chat/ConciergeComposer.tsx | 值调用见右列，仅说明该模块有代码执行 | VoiceInputButton、VoiceInputNotice |
| C2 | `chat/composer/VoiceInputSpokenText.tsx` | 11 → 11 | chat/ConciergeComposer.tsx | 值调用见右列，仅说明该模块有代码执行 | VoiceInputSpokenText |
| C2 | `chat/composer/use-voice-input.ts` | 11 → 11 | chat/ConciergeComposer.tsx | 值调用见右列，仅说明该模块有代码执行 | leave、useVoiceInput |
| C2 | `chat/composer/use-voice-conversation.ts` | 11 → 11 | chat/ConciergeComposer.tsx | 值调用见右列，仅说明该模块有代码执行 | useVoiceConversation |
| C2 ★ | `chat/composer/WorkspaceContextChips.tsx` | 00 → 00 | — | C BG-043 缺下轮会注入的项目、选区、应用 placement | — |
| C2 ★ | `chat/composer/TaskRunsAt.tsx` | 00 → 00 | — | C BG-049 任务快照没有实际 model、effort、depth | — |
| C2 ★ | `chat/composer/composer-hints.ts` | 00 → 11 | chat/ChatComposer.tsx | A 根据草稿、触屏、上传能力过滤提示，workspace-routes | composerHints、pickComposerHint |
| C2 | `chat/composer/use-slot-tap.ts` | 11 → 11 | chat/ChatHeaderActions.tsx、chat/ConciergeComposer.tsx | 值调用见右列，仅说明该模块有代码执行 | useSlotTap |
| C2 | `chat/reply/QuotedReply.tsx` | 11 → 11 | chat/ConciergeGroup.tsx、chat/UserMessageBubble.tsx | 值调用见右列，仅说明该模块有代码执行 | QuotedReply、onClick |
| C2 | `chat/reply/ReplyBar.tsx` | 11 → 11 | chat/ConciergeComposer.tsx | 值调用见右列，仅说明该模块有代码执行 | CommentChip、ReplyBar、onRemove |
| C2 | `chat/reply/ReplyButton.tsx` | 11 → 11 | chat/ConciergeMessageMeta.tsx | 值调用见右列，仅说明该模块有代码执行 | ReplyButton、onClick |
| C2 | `chat/reply/ChainFocusLayer.tsx` | 11 → 11 | chat/MessageList.tsx | C BG-002 缺跨应用引用及选区持久化身份，本地草稿不代表回读 | — |
| C2 | `chat/reply/use-chain-focus.ts` | 11 → 11 | chat/MessageList.tsx | 值调用见右列，仅说明该模块有代码执行 | belongs、memoryChain、threadMessages、useChainFocus |
| C2 | `chat/reply/AskRomePopover.tsx` | 11 → 11 | files/file-ask-rome.tsx、apps/components/app-ask-rome.tsx、chat/reply/AskRomeSelection.tsx | 值调用见右列，仅说明该模块有代码执行 | AskRomePopover、add、added、later |
| C2 | `chat/reply/AskRomeSelection.tsx` | 11 → 11 | chat/ConciergeTranscript.tsx | 值调用见右列，仅说明该模块有代码执行 | AskRomeSelection、onAdd |
| C2 | `chat/reply/CommentQuotes.tsx` | 11 → 11 | chat/reply/AskRomePopover.tsx、chat/reply/ReplyBar.tsx、chat/reply/SentComment.tsx | 值调用见右列，仅说明该模块有代码执行 | CommentQuotes |
| C2 | `chat/reply/QuoteScope.tsx` | 11 → 11 | chat/ConciergeGroup.tsx | 值调用见右列，仅说明该模块有代码执行 | QuoteScope |
| C2 | `chat/reply/SentComment.tsx` | 11 → 11 | chat/UserMessageBubble.tsx | C BG-002 缺跨应用引用及选区持久化身份，本地草稿不代表回读 | — |
| C2 ★ | `chat/reply/SourceLabel.tsx` | 00 → 00 | — | C BG-048 消息 origin 不提供系统来源类型和名称 | — |
| C2 | `chat/reply/reply-draft.tsx` | 11 → 11 | chat/Chat.tsx、chat/ChatComposer.tsx、chat/ConciergeGroup.tsx、chat/MessageList.tsx、chat/reply/AskRomeSelection.tsx、chat/reply/ChainFocusLayer.tsx、chat/reply/QuotedReply.tsx、chat/reply/ReplyBar.tsx、chat/reply/ReplyButton.tsx | 值调用见右列，仅说明该模块有代码执行 | stored、useReplyDraft、useReplyDraftState |
| C2 ★ | `chat/reply/reply-draft-harness.tsx` | 00 → 00 | — | F 测试宿主，只供隔离草稿测试，保留审计，不导入产品 | — |
| C2 | `chat/reply/reply-drawing.ts` | 11 → 11 | chat/ConciergeTranscript.tsx | 值调用见右列，仅说明该模块有代码执行 | replyDrawings、replyTarget、sameDrawings、useGroupDrawings |
| C2 | `chat/reply/reply-source.ts` | 11 → 11 | chat/pin/PinnedMessageTab.tsx、chat/reply/app-quote.ts、chat/reply/comment-sources.ts、chat/reply/CommentQuotes.tsx、chat/reply/quote-scope.ts、chat/reply/QuotedReply.tsx、chat/reply/ReplyBar.tsx、chat/reply/ReplyButton.tsx、chat/reply/thread-anchor.ts、chat/reply/use-chain-focus.ts | 值调用见右列，仅说明该模块有代码执行 | findMessageAnchor、normalize、plainQuote、quoteIsPartOf |
| C2 | `chat/reply/quote-scope.ts` | 11 → 11 | files/file-ask-rome.tsx、apps/components/app-ask-rome.tsx、chat/reply/AskRomeSelection.tsx、chat/reply/QuoteScope.tsx | 值调用见右列，仅说明该模块有代码执行 | mark、rangeText、selectionQuotes、useQuoteScope |
| C2 | `chat/reply/comment-sources.ts` | 11 → 11 | files/file-ask-rome.tsx、chat/reply/ReplyBar.tsx | C BG-002 缺跨应用引用及选区持久化身份，本地草稿不代表回读 | — |
| C2 | `chat/reply/app-quote.ts` | 11 → 11 | apps/components/app-ask-rome.tsx、chat/reply/comment-sources.ts | C BG-002 缺跨应用引用及选区持久化身份，本地草稿不代表回读 | — |
| C2 | `chat/reply/thread-anchor.ts` | 11 → 11 | chat/Chat.tsx、chat/MessageList.tsx | 值调用见右列，仅说明该模块有代码执行 | jumpToMessage、playLanding |
| C2 | `chat/pin/MessageLocateIcon.tsx` | 11 → 11 | chat/pin/PinnedMessageTab.tsx | 值调用见右列，仅说明该模块有代码执行 | MessageLocateIcon |
| C2 | `chat/pin/PinMessageButton.tsx` | 11 → 11 | chat/ConciergeMessageMeta.tsx | 值调用见右列，仅说明该模块有代码执行 | PinMessageButton、onClick |
| C2 | `chat/pin/PinnedMessageTab.tsx` | 11 → 11 | chat/Chat.tsx | 值调用见右列，仅说明该模块有代码执行 | PinnedMessageTab、onClick |
| C2 | `chat/pin/pinned-messages.ts` | 11 → 11 | chat/Chat.tsx、chat/ConciergeBubble.tsx、chat/pin/PinMessageButton.tsx | 值调用见右列，仅说明该模块有代码执行 | holds、usePinnedMessages、usePinnedMessagesState |
| C2 ★ | `chat/TurnActions.tsx` | 00 → 00 | — | E PA 按消息使用 ConciergeMessageMeta，轮次合并会重复复制、回复、时间 | — |
| C2 | `chat/TurnFeedbackButtons.tsx` | 11 → 11 | chat/ConciergeMessageMeta.tsx | 值调用见右列，仅说明该模块有代码执行 | TurnFeedbackButtons |
| C2 ★ | `chat/TurnBranchButton.tsx` | 00 → 00 | — | C BG-040 无可分叉轮次标识与写入授权 | — |
| C2 ★ | `chat/TurnSummaryGroup.tsx` | 00 → 00 | — | C BG-021 缺该轮经过授权的事件摘要和执行树 | — |
| C2 | `chat/ConciergeUnreadDivider.tsx` | 11 → 11 | chat/ConciergeTranscript.tsx | 值调用见右列，仅说明该模块有代码执行 | ConciergeUnreadDivider2 |
| C2 | `chat/ConciergeUnreadPill.tsx` | 11 → 11 | chat/MessageList.tsx | 值调用见右列，仅说明该模块有代码执行 | ConciergeUnreadPill、schedule |
| C2 | `chat/ChatTimelineRail.tsx` | 11 → 11 | chat/MessageList.tsx | 值调用见右列，仅说明该模块有代码执行 | ChatTimelineRail、measure、schedule |
| C2 ★ | `chat/ChatImage.tsx` | 00 → 00 | — | C BG-001 无可解码的受控图片内容，资产哈希不能作 URL | — |
| C2 ★ | `chat/ChatPictureSet.tsx` | 00 → 00 | — | C BG-001 缺同轮图片列表、尺寸和受控缩略图 | — |
| C2 ★ | `chat/PictureWindow.tsx` | 00 → 00 | — | C BG-001 无独立图片窗口和受控源，灯箱仅测试合成图 | — |
| C2 ★ | `chat/link-preview/LinkPreview.tsx` | 00 → 00 | — | C BG-041 无受信摘要或封面，保持完整地址可复制 | — |
| C2 | `chat/UserMessageBubble.tsx` | 11 → 11 | chat/ConciergeGroup.tsx | 值调用见右列，仅说明该模块有代码执行 | UserMessageBubble |
| C2 | `chat/ChatHeaderActions.tsx` | 11 → 11 | chat/Chat.tsx | 值调用见右列，仅说明该模块有代码执行 | ChatHeaderActions、MoreMenu、cancelLeave、children |
| C2 | `chat/ChatSettingsFields.tsx` | 11 → 11 | chat/Chat.tsx、chat/quick-bar/use-working-folders.ts、chat/quick-bar/WorkingFoldersLayer.tsx | 值调用见右列，仅说明该模块有代码执行 | WorkingFoldersField |
| C2 | `chat/VoiceCallHeader.tsx` | 10 → 10 | — | C BG-004 无实时通话、时长及挂断句柄 | — |
| C3 | `chat/trace/AgentTrace.tsx` | 11 → 11 | chat/MessageList.tsx、chat/TraceTrigger.tsx、chat/trace/TraceDrawer.tsx | 值调用见右列，仅说明该模块有代码执行 | CollapsedTraceButton、CollapsedTraceContent、StatusPill、TraceBody |
| C3 | `chat/trace/ActionExecutionTree.tsx` | 11 → 11 | routines/RoutineDetailPage.tsx | C BG-021 缺权威轨迹负载，offline-links 仅单测合成图片 | — |
| C3 | `chat/trace/CollapsedTraceSummary.tsx` | 11 → 11 | routines/RoutineDetailPage.tsx、chat/trace/ActionExecutionTree.tsx、chat/trace/AgentTrace.tsx、chat/trace/TraceDrawer.tsx、chat/trace/TraceRunRow.tsx | C BG-021 缺权威轨迹负载，offline-links 仅单测合成图片 | — |
| C3 | `chat/trace/CollapsibleTraceRow.tsx` | 11 → 11 | chat/trace/TraceRunRow.tsx | C BG-021 缺权威轨迹负载，offline-links 仅单测合成图片 | — |
| C3 | `chat/trace/TraceDrawer.tsx` | 11 → 11 | chat/MessageList.tsx | 值调用见右列，仅说明该模块有代码执行 | TraceDrawer、handler、traceDrawerOpenPlacementClass、trigger |
| C3 | `chat/trace/TraceRunRow.tsx` | 11 → 11 | chat/trace/AgentTrace.tsx | C BG-021 缺权威轨迹负载，offline-links 仅单测合成图片 | — |
| C3 | `chat/trace/turn-api.ts` | 11 → 11 | chat/trace/TraceDrawer.tsx | 值调用见右列，仅说明该模块有代码执行 | turnTraceKey |
| C3 | `tasks/approval/ApprovalCard.tsx` | 11 → 11 | tasks/TaskChatCard.tsx | D 审批等待、历史及已受理分支，task-cards.mjs 核查卡片状态 | — |
| C3 | `tasks/approval/ApprovalPreviewBody.tsx` | 11 → 11 | tasks/approval/ApprovalCard.tsx | D 审批等待、历史及已受理分支，task-cards.mjs 核查卡片状态 | — |
| C3 | `tasks/approval/SecretAccessCard.tsx` | 11 → 11 | tasks/approval/ApprovalCard.tsx | C BG-044 缺密钥授权等待类型与脱敏信息 | — |
| C3 | `tasks/approval/derive-card-status.ts` | 11 → 11 | tasks/approval/use-approval-card.ts | D 审批等待、历史及已受理分支，task-cards.mjs 核查卡片状态 | — |
| C3 | `tasks/approval/secret-names.ts` | 11 → 11 | chat/entries/SettledCard.tsx、tasks/approval/SecretAccessCard.tsx | C BG-044 缺密钥授权等待类型与脱敏信息 | — |
| C3 | `tasks/approval/use-approval-card.ts` | 11 → 11 | tasks/approval/ApprovalCard.tsx | D 审批等待、历史及已受理分支，task-cards.mjs 核查卡片状态 | — |
| C3 | `chat/entries/QuestionCard.tsx` | 11 → 11 | tasks/TaskChatCard.tsx | 值调用见右列，仅说明该模块有代码执行 | QuestionCard、QuestionLine、WholeQuestionCard、questionsOf |
| C3 | `chat/entries/SettledCard.tsx` | 11 → 11 | tasks/TaskChatCard.tsx、chat/entries/QuestionCard.tsx、tasks/approval/ApprovalCard.tsx | D 审批等待、历史及已受理分支，task-cards.mjs 核查卡片状态 | — |
| C3 | `chat/entries/ThinkingBlock.tsx` | 11 → 11 | chat/LiveTurnActivity.tsx | C BG-021 缺权威轨迹负载，offline-links 仅单测合成图片 | — |
| C3 ★ | `chat/entries/ToolCallView.tsx` | 00 → 00 | — | C BG-021 缺调用 ID 和工具名 | — |
| C3 ★ | `chat/entries/ToolUseBlock.tsx` | 00 → 00 | — | C BG-021 缺脱敏参数块 | — |
| C3 ★ | `chat/entries/ToolResultBlock.tsx` | 00 → 00 | — | C BG-021 缺结果块和对应调用 | — |
| C3 ★ | `chat/entries/SubagentCallView.tsx` | 00 → 00 | — | C BG-021 缺子代理起止与状态 | — |
| C3 ★ | `chat/entries/AgentCallView.tsx` | 00 → 00 | — | C BG-021 缺代理运行及父轮次 | — |
| C3 ★ | `chat/entries/TurnRecapView.tsx` | 00 → 00 | — | C BG-021 缺权威轮次回顾 | — |
| C3 ★ | `chat/entries/TraceJsonView.tsx` | 00 → 00 | — | C BG-021 缺已脱敏的结构化载荷 | — |
| C3 | `chat/entries/TracePayload.tsx` | 11 → 11 | chat/entries/UsageSummaryView.tsx | C BG-021 缺权威轨迹负载，offline-links 仅单测合成图片 | — |
| C3 | `chat/entries/TextBlock.tsx` | 11 → 11 | assistants/AssistantsPage.tsx、chat/ConciergeGroup.tsx | 值调用见右列，仅说明该模块有代码执行 | TextBlock |
| C3 ★ | `chat/entries/AiToolsCard.tsx` | 00 → 00 | — | C BG-044 无供应商授权等待卡 | — |
| C3 ★ | `chat/entries/ConnectCard.tsx` | 00 → 00 | — | C BG-044 无连接授权卡和一次性确认上下文 | — |
| C3 ★ | `chat/entries/RoutineDraftCard.tsx` | 00 → 00 | — | C BG-044 缺待确认周期草案与绑定 waitId | — |
| C3 | `chat/entries/UsageSummaryView.tsx` | 11 → 11 | chat/trace/AgentTrace.tsx、chat/trace/TraceDrawer.tsx | C BG-021 缺权威轨迹负载，offline-links 仅单测合成图片 | — |
| C3 ★ | `chat/entries/live-task-cards.tsx` | 00 → 00 | — | C BG-021 缺实时事件和任务卡关联键 | — |
| C3 | `chat/entries/parse-entries.ts` | 11 → 11 | chat/ConciergeGroup.tsx | 值调用见右列，仅说明该模块有代码执行 | parseEntries、parseMessageEntries |
| C3 ★ | `chat/DelegatedSubagentGroup.tsx` | 00 → 00 | — | C BG-021 缺委派树与子代理顺序 | — |
| C3 | `chat/LiveTurnActivity.tsx` | 11 → 11 | chat/ConciergeTranscript.tsx | C BG-021 缺权威轨迹负载，offline-links 仅单测合成图片 | — |
| C3 | `chat/TraceTrigger.tsx` | 11 → 11 | chat/ConciergeGroup.tsx、chat/MessageList.tsx | 值调用见右列，仅说明该模块有代码执行 | TraceTrigger、onClick |
| C4 | `tasks/TaskList.tsx` | 11 → 11 | chat/ConciergeQuickBar.tsx、shell/FlowyShellLayout.tsx、tasks/TaskListPane.tsx | 值调用见右列，仅说明该模块有代码执行 | Row、TaskList、TaskRow、itemKey |
| C4 ★ | `tasks/TaskListPane.tsx` | 00 → 11 | chat/ChatComposer.tsx | A 快捷任务页脚打开原件抽屉，保留完整任务中心，workspace-routes | close、open、useTaskList |
| C4 | `tasks/task-list-words.ts` | 11 → 11 | tasks/TaskList.tsx | E 任务辅助类型或文案，使用 PA 权威状态，任务入口见 workspace-routes | — |
| C4 | `tasks/tasks.ts` | 11 → 11 | routines/RoutinesPage.tsx、tasks/TaskList.tsx | E 任务辅助类型或文案，使用 PA 权威状态，任务入口见 workspace-routes | — |
| C4 ★ | `shell/TopicChatArchiveDialog.tsx` | 00 → 11 | shell/RecentChatsPaBridge.tsx | B 缺 follows 和 openTasks，禁止迁移或停止，BG-009，workspace-routes | TopicChatArchiveDialog、onCancel、reset |
| C4 ★ | `shell/TopicChatDeleteDialog.tsx` | 00 → 11 | shell/RecentChatsPaBridge.tsx、shell/TopicChatArchiveDialog.tsx | B 无删除授权，保持取消及禁用确认，BG-006D，workspace-routes | TopicChatDeleteDialog、onCancel、useTopicChatWorkItems |
| C4 | `routines/RoutinesPage.tsx` | 11 → 11 | routines/RoutineDetailPage.tsx、shell/FlowyShellLayout.tsx | 值调用见右列，仅说明该模块有代码执行 | CreateRoutineModal、DatePickerInput、DeleteRoutineDialog、NextUpBlock |
| C4 | `routines/RoutineDetailPage.tsx` | 11 → 11 | shell/FlowyShellLayout.tsx | 值调用见右列，仅说明该模块有代码执行 | RoutineDetailPage、RoutineDetailSkeleton、RunHistorySkeleton |
| C5 | `memory/MemoryPage.tsx` | 11 → 11 | shell/FlowyShellLayout.tsx | 值调用见右列，仅说明该模块有代码执行 | MemoryCategory、MemoryFolderPanel、MemoryPage |
| C5 | `memory/MemoryFileSheet.tsx` | 11 → 11 | chat/ConciergeQuickBar.tsx | 值调用见右列，仅说明该模块有代码执行 | MemoryFileSheet、close |
| C5 | `chat/quick-bar/ChatMemoryLayer.tsx` | 11 → 11 | chat/ConciergeQuickBar.tsx | C BG-022 未提供记忆读取与保存，workspace-routes 仅验证不可用和本地草稿 | — |
| C5 | `chat/quick-bar/WorkingFoldersLayer.tsx` | 11 → 11 | chat/ConciergeQuickBar.tsx | 值调用见右列，仅说明该模块有代码执行 | WorkingFoldersLayer |
| C5 | `chat/quick-bar/memory-text.ts` | 11 → 11 | chat/quick-bar/ChatMemoryLayer.tsx | C BG-022 未提供记忆读取与保存，workspace-routes 仅验证不可用和本地草稿 | — |
| C5 | `chat/quick-bar/use-working-folders.ts` | 11 → 11 | chat/ConciergeQuickBar.tsx | 值调用见右列，仅说明该模块有代码执行 | refetch、useWorkingFolders |
| C5 | `chat/DraftWorkingFolders.tsx` | 11 → 11 | shell/RecentChatsPaBridge.tsx | 值调用见右列，仅说明该模块有代码执行 | DraftWorkingFolders |
| C5 | `files/FileView.tsx` | 11 → 11 | shell/FlowyShellLayout.tsx、files/outputs/OutputEditor.tsx | 值调用见右列，仅说明该模块有代码执行 | FileView |
| C5 | `files/FilePreview.tsx` | 11 → 11 | files/FileView.tsx、files/outputs/ChatOutputsPanel.tsx | 值调用见右列，仅说明该模块有代码执行 | FilePreview、FilePreviewContent |
| C5 | `files/FileChip.tsx` | 11 → 11 | files/OutputsPanel.tsx、library/browser/BrowserPanel.tsx | 值调用见右列，仅说明该模块有代码执行 | FileChip |
| C5 | `files/file-actions.tsx` | 11 → 11 | files/file-detail.tsx、files/outputs/OutputActions.tsx | 值调用见右列，仅说明该模块有代码执行 | FileActionsMenu、FileContextMenu、items |
| C5 | `files/file-ask-rome.tsx` | 11 → 11 | files/FilePreview.tsx、files/FileView.tsx、files/outputs/ChatOutputsPanel.tsx、files/outputs/OutputsPane.tsx | 值调用见右列，仅说明该模块有代码执行 | ClosingAskRome、quotedFileOf、useFileAskRomeTarget |
| C5 | `library/files-pane.tsx` | 11 → 11 | chat/ConciergeQuickBar.tsx | C BG-024 路径型文件树辅助依赖，PA 资产操作不能使用项目路径菜单 | — |
| C5 | `files/docx-preview-pane.tsx` | 11 → 11 | files/FilePreview.tsx | E BG-DOC 仅可消费受控文本投影，禁止执行 Office 原件 | — |
| C5 | `files/spreadsheet-preview-pane.tsx` | 11 → 11 | files/FilePreview.tsx | E BG-DOC 仅可消费受控文本投影，禁止执行 Office 原件 | — |
| C5 | `files/outputs/ChatOutputsPanel.tsx` | 11 → 11 | files/outputs/OutputsPane.tsx、files/outputs/quick-outputs.ts、files/outputs/QuickOutputList.tsx | 值调用见右列，仅说明该模块有代码执行 | OutputIcon、OutputPreview、OutputRow、OutputsPanel |
| C5 | `files/outputs/OutputsPane.tsx` | 11 → 11 | chat/ConciergeQuickBar.tsx | 值调用见右列，仅说明该模块有代码执行 | close、closeNow、open、useOutputsPane |
| C5 | `files/outputs/OutputActions.tsx` | 11 → 11 | files/outputs/ChatOutputsPanel.tsx、files/outputs/use-output-share.tsx | 值调用见右列，仅说明该模块有代码执行 | copyPathOf、useOutputActions |
| C5 | `files/outputs/OutputEditor.tsx` | 11 → 11 | files/outputs/ChatOutputsPanel.tsx、files/outputs/OutputsPane.tsx | 值调用见右列，仅说明该模块有代码执行 | leaveEditor、projectPathOf、useEditablePath |
| C5 | `files/outputs/chat-outputs.ts` | 11 → 11 | chat/ConciergeQuickBar.tsx、files/outputs/ChatOutputsPanel.tsx、files/outputs/QuickOutputList.tsx | 值调用见右列，仅说明该模块有代码执行 | useChatOutputs、useTaskChatOutputs |
| C5 | `files/outputs/use-output-share.tsx` | 11 → 11 | files/outputs/ChatOutputsPanel.tsx | 值调用见右列，仅说明该模块有代码执行 | useFileShare、useOutputShare |
| C5 | `files/outputs/QuickOutputList.tsx` | 11 → 11 | chat/ConciergeQuickBar.tsx | 值调用见右列，仅说明该模块有代码执行 | QuickOutputList |
| C5 | `files/outputs/quick-outputs.ts` | 11 → 11 | files/outputs/QuickOutputList.tsx | 值调用见右列，仅说明该模块有代码执行 | isForPeople、quickOutputs |
| C5 ★ | `library/file-browser/Shell.tsx` | 00 → 00 | — | C BG-024 无项目根与可编辑文件系统 | — |
| C5 ★ | `library/file-browser/Sidebar.tsx` | 00 → 00 | — | C BG-024 缺授权目录层级，不能将任务冒充文件夹 | — |
| C5 ★ | `library/file-browser/Tree.tsx` | 00 → 00 | — | C BG-024 无目录节点、父路径与展开加载 | — |
| C5 ★ | `library/file-browser/Content.tsx` | 00 → 00 | — | C BG-024 路径选择不同于 PA 版本引用，沿用 FileView | — |
| C5 | `library/file-browser/ContextMenu.tsx` | 11 → 11 | library/files-pane.tsx | C BG-024 路径型文件树辅助依赖，PA 资产操作不能使用项目路径菜单 | — |
| C5 ★ | `library/file-browser/Dialogs.tsx` | 00 → 00 | — | C BG-024 无创建、冲突解决及删除授权 | — |
| C5 ★ | `library/file-browser/MoveDialog.tsx` | 00 → 00 | — | C BG-024 无目标目录和移动契约 | — |
| C5 ★ | `library/file-browser/HistoryPanel.tsx` | 00 → 11 | library/browser/BrowserPanel.tsx | A 复用 HistoryEntries，显示已加载版本及 SHA，非 Git 历史，workspace-routes | HistoryEntries |
| C5 ★ | `library/file-browser/SearchResults.tsx` | 00 → 00 | — | C BG-024 无路径命中与定位游标 | — |
| C5 ★ | `library/file-browser/FolderPanelTabBar.tsx` | 00 → 00 | — | C BG-024 没有已选择目录及其面板 | — |
| C5 ★ | `library/file-browser/UploadProgress.tsx` | 00 → 00 | — | C BG-024 上传仅有状态，无 loaded、total 或上传阶段 | — |
| C5 ★ | `library/file-browser/PreviewNeedsReload.tsx` | 00 → 00 | — | C BG-024 无文件系统变更版本信号 | — |
| C5 ★ | `library/file-browser/file-browser-page.tsx` | 00 → 00 | — | C BG-024 没有 apiBasePath、logicalRootPath 与目录读取接口 | — |
| C5 ★ | `library/file-browser/store/context.tsx` | 00 → 11 | library/file-browser/HistoryPanel.tsx | C BG-024 HistoryPanel 同模块引用文件树 store，无授权根，不挂 Provider | — |
| C5 ★ | `library/file-browser/store/create.ts` | 00 → 11 | library/file-browser/store/context.tsx | C BG-024 HistoryPanel 同模块引用文件树 store，无授权根，不挂 Provider | — |
| C5 ★ | `library/file-browser/store/types.ts` | 00 → 10 | — | C BG-024 HistoryPanel 同模块引用文件树 store，无授权根，不挂 Provider | — |
| C5 ★ | `library/file-browser/store/utils.ts` | 00 → 11 | library/file-browser/store/create.ts | C BG-024 HistoryPanel 同模块引用文件树 store，无授权根，不挂 Provider | — |
| C5 ★ | `library/file-browser/hooks/useAutoSaveOrchestration.ts` | 00 → 00 | — | C BG-024 只读成果无保存回调 | — |
| C5 ★ | `library/file-browser/hooks/useBeforeUnloadGuard.ts` | 00 → 00 | — | C BG-024 只读阅读器无未保存文件 | — |
| C5 | `library/file-browser/hooks/useContextMenuActions.ts` | 11 → 11 | library/files-pane.tsx | C BG-024 路径型文件树辅助依赖，PA 资产操作不能使用项目路径菜单 | — |
| C5 ★ | `library/file-browser/hooks/useDocumentLinkInterceptor.ts` | 00 → 00 | — | C BG-024 无目录内文档路由，offline-links 单独拦截外跳 | — |
| C5 ★ | `library/file-browser/hooks/useExternalSelection.ts` | 00 → 00 | — | C BG-024 无来自项目宿主的路径选区 | — |
| C5 ★ | `library/file-browser/hooks/useFileBrowserWatch.ts` | 00 → 00 | — | C BG-024 无 watch 事件流与授权路径 | — |
| C5 ★ | `library/file-browser/hooks/usePageHideKeepalive.ts` | 00 → 00 | — | C BG-024 无允许的离页保存通道 | — |
| C5 ★ | `library/file-browser/hooks/usePersistedSidebarWidth.ts` | 00 → 00 | — | C BG-024 没有真实树侧栏，不能新增持久键 | — |
| C5 ★ | `library/file-browser/hooks/useResolvedSelection.ts` | 00 → 00 | — | C BG-024 不能把路径解析为授权资产版本 | — |
| C5 ★ | `library/file-browser/hooks/useSelectionChangeBroadcast.ts` | 00 → 00 | — | C BG-024 没有消费路径多选的宿主 | — |
| C5 ★ | `library/file-browser/hooks/useUrlSelectionSync.ts` | 00 → 00 | — | C BG-024 禁止将私有文件路径写入 URL | — |
| C5 ★ | `library/sync/ChangedFilesDialog.tsx` | 00 → 11 | library/sync/SyncStatusPanel.tsx | C BG-025 缺远端差异清单与恢复权限 | — |
| C5 ★ | `library/sync/NewFolderSyncSection.tsx` | 00 → 00 | — | C BG-025 新建文件夹与同步目标均不可用 | — |
| C5 ★ | `library/sync/source-icon.tsx` | 00 → 11 | library/sync/SourceConnect.tsx、library/sync/SyncStatusPanel.tsx | C BG-025 缺已核实的同步服务来源 | — |
| C5 ★ | `library/sync/SourceConnect.tsx` | 00 → 11 | library/sync/SyncStatusPanel.tsx | C BG-025 缺来源列表、授权目标及连接操作 | — |
| C5 ★ | `library/sync/SyncStatusPanel.tsx` | 00 → 11 | library/browser/BrowserPanel.tsx | B 复用 ConnectionRow，未授权时禁用连接，BG-025，workspace-routes | ConnectionRow、LibrarySyncStatus |
| C5 ★ | `library/sync/UnifiedDiffViewer.tsx` | 00 → 11 | library/browser/BrowserPanel.tsx、library/sync/ChangedFilesDialog.tsx | A 同任务同名版本生成受限文本差异，workspace-routes | UnifiedDiffViewer、parseUnifiedDiff |
| C6 | `shell/RecentChats.tsx` | 11 → 11 | shell/RomeShellLayout.tsx | 值调用见右列，仅说明该模块有代码执行 | NewChatRow、RecentChats、readScope、readStatusFilter |
| C6 ★ | `shell/RecentAppsRail.tsx` | 00 → 00 | — | C BG-046 缺最近访问顺序和未读记录，不能按内置清单推测 | — |
| C6 ★ | `apps/AppsIndexPage.tsx` | 00 → 11 | shell/FlowyShellLayout.tsx | A 应用目录、搜索与晨报详情，workspace-routes 和 correction-routes | AppTile、AppsIndexPage、GhostTile、SectionHeader |
| C6 ★ | `apps/AppDetailPage.tsx` | 00 → 11 | shell/FlowyShellLayout.tsx | A 应用目录、搜索与晨报详情，workspace-routes 和 correction-routes | AppDetailPage、Panel、queryFn、renderBody |
| C6 ★ | `apps/AppFullPage.tsx` | 00 → 11 | shell/FlowyShellLayout.tsx | B 未知应用走原件错误态，无 iframe，BG-026，workspace-routes 和 correction-routes | AppFullPage |
| C6 ★ | `apps/AppEmbeddedPage.tsx` | 00 → 11 | shell/FlowyShellLayout.tsx | B 未知应用走原件错误态，无 iframe，BG-026，workspace-routes 和 correction-routes | AppEmbeddedPage、queryFn、useAppManifest |
| C6 ★ | `apps/AppInstallConfirmPage.tsx` | 00 → 11 | shell/FlowyShellLayout.tsx | B 原件直达确认与商店抽屉，禁止安装及 Remix，BG-026，correction-routes | AppInstallConfirmPage |
| C6 ★ | `apps/AppRemixConfirmPage.tsx` | 00 → 11 | shell/FlowyShellLayout.tsx | B 原件直达确认与商店抽屉，禁止安装及 Remix，BG-026，correction-routes | AppRemixConfirmPage、cancel |
| C6 ★ | `apps/components/AppInstallConfirm.tsx` | 00 → 11 | apps/components/AppStoreSheet.tsx | B 原件直达确认与商店抽屉，禁止安装及 Remix，BG-026，correction-routes | AppInstallConfirm、InstallConfirmSkeleton |
| C6 ★ | `apps/components/AppStoreRemixConfirm.tsx` | 00 → 11 | apps/components/AppStoreSheet.tsx | B 原件直达确认与商店抽屉，禁止安装及 Remix，BG-026，correction-routes | AppStoreRemixConfirm、load |
| C6 ★ | `apps/components/AppStoreSheet.tsx` | 00 → 11 | apps/AppInstallConfirmPage.tsx、apps/AppRemixConfirmPage.tsx、apps/AppsIndexPage.tsx | B 原件直达确认与商店抽屉，禁止安装及 Remix，BG-026，correction-routes | AppStoreSheet、StoreInstallDialog、StoreRemixDialog、onCancel |
| C6 ★ | `apps/components/app-access-panel.tsx` | 00 → 11 | apps/AppEmbeddedPage.tsx、apps/AppFullPage.tsx | C BG-026 无受信应用清单与公开访问授权 | — |
| C6 ★ | `apps/components/app-action-menu.tsx` | 00 → 11 | apps/AppsIndexPage.tsx、apps/components/app-actions-fab.tsx | C BG-046 无桌面宿主，offline-links 合成菜单验证禁用，非产品挂载 | — |
| C6 ★ | `apps/components/app-actions-fab.tsx` | 00 → 11 | apps/AppEmbeddedPage.tsx | C BG-026 没有可嵌入的已安装应用实例 | — |
| C6 ★ | `apps/components/app-ask-rome.tsx` | 00 → 11 | apps/AppEmbeddedPage.tsx、apps/AppFullPage.tsx | C BG-026 缺应用会话、选区和聊天入口授权 | — |
| C6 ★ | `apps/components/app-chat-button.tsx` | 00 → 11 | apps/AppEmbeddedPage.tsx、apps/AppFullPage.tsx | C BG-026 缺应用会话、选区和聊天入口授权 | — |
| C6 | `apps/components/app-keys-section.tsx` | 11 → 11 | shell/settings/SettingsTabPage.tsx | 值调用见右列，仅说明该模块有代码执行 | AppKeysRow、KeysRow、VaultRow、countText |
| C6 ★ | `apps/components/app-remix-dialog.tsx` | 00 → 11 | apps/AppDetailPage.tsx、apps/AppsIndexPage.tsx、apps/components/app-actions-fab.tsx | C BG-026 无可 Remix 的已安装版本或所有者，保留输入但无提交 | AppRemixDialog |
| C6 | `connections/ConnectionsSection.tsx` | 11 → 11 | shell/settings/SettingsTabPage.tsx | 值调用见右列，仅说明该模块有代码执行 | ConnectionsSection、ConnectionsSkeleton |
| C6 ★ | `connections/ConnectionDetailPage.tsx` | 00 → 11 | shell/settings/SettingsTabPage.tsx | B GitHub 详情只读且连接禁用，BG-015，workspace-routes | ConnectionDetailPage、DetailSkeleton、back、placeholderData |
| C6 ★ | `connections/ConnectAccountPage.tsx` | 00 → 11 | shell/FlowyShellLayout.tsx | B 直达 /connect-account 禁止取码，BG-015，correction-routes | ConnectAccountPage、askButton、readClocks、useSecondsLeft |
| C6 | `connections/access-kept-warning.ts` | 11 → 11 | connections/account-actions.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C6 | `connections/account-actions.tsx` | 11 → 11 | connections/added-service.tsx、connections/service-page.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C6 | `connections/account-blocks.tsx` | 11 → 11 | connections/service-page.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C6 | `connections/added-service.tsx` | 11 → 11 | connections/service-page.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C6 | `connections/address-form.tsx` | 11 → 11 | connections/tile-connect.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C6 | `connections/chat-rules-section.tsx` | 11 → 11 | connections/account-blocks.tsx、connections/service-page.tsx | C BG-032 缺可授权空间和规则版本 | — |
| C6 | `connections/community-trust.tsx` | 11 → 11 | connections/account-blocks.tsx、connections/discord-servers.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C6 | `connections/detail-pane.tsx` | 11 → 11 | connections/added-service.tsx、connections/service-page.tsx、connections/spaces.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C6 | `connections/discord-servers.tsx` | 11 → 11 | connections/page-after-connect.ts、connections/spaces.tsx | C BG-032 缺可授权空间和规则版本 | — |
| C6 | `connections/other-account-notice.ts` | 11 → 11 | connections/tile-connect.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C6 | `connections/page-after-connect.ts` | 11 → 11 | connections/tile-connect.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C6 | `connections/search-field.tsx` | 11 → 11 | connections/ConnectionsSection.tsx、connections/service-page.tsx、connections/spaces.tsx、shell/SettingsDialog.tsx | 值调用见右列，仅说明该模块有代码执行 | SearchField、isForSearch |
| C6 | `connections/service-page.tsx` | 11 → 11 | connections/ConnectionDetailPage.tsx、connections/ConnectionsSection.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C6 | `connections/setting-text.tsx` | 11 → 11 | connections/account-blocks.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C6 | `connections/spaces.tsx` | 11 → 11 | connections/account-blocks.tsx、connections/service-page.tsx | C BG-032 缺可授权空间和规则版本 | — |
| C6 | `connections/tile-connect.tsx` | 11 → 11 | connections/account-blocks.tsx、connections/added-service.tsx、connections/ConnectionsSection.tsx、connections/service-page.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C6 | `connections/use-install-step.ts` | 11 → 11 | connections/service-page.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C7 | `shell/SettingsDialog.tsx` | 11 → 11 | onboard/OnboardPage.tsx、shell/FlowyShellLayout.tsx | 值调用见右列，仅说明该模块有代码执行 | SettingsDialog、onEscapeKeyDown |
| C7 ★ | `shell/settings/SettingsPage.tsx` | 00 → 00 | — | E 原件仅重定向，PA /settings 保留背景并直接打开 General | — |
| C7 | `shell/settings/SettingsTabPage.tsx` | 11 → 11 | shell/SettingsDialog.tsx | 值调用见右列，仅说明该模块有代码执行 | AccessControlSection、AdvancedSection、AiToolUsageAdvancedSection、AppearanceRows |
| C7 | `shell/settings/ai-tools-panel.tsx` | 11 → 11 | shell/settings/SettingsTabPage.tsx | B 模型页两张供应商卡均禁用，settings-dialog，BG-033 | — |
| C7 | `shell/settings/computer-use-section.tsx` | 11 → 11 | shell/settings/SettingsTabPage.tsx | 值调用见右列，仅说明该模块有代码执行 | ComputerUseRow、queryFn |
| C7 ★ | `shell/settings/computer-use-grant-hint.tsx` | 00 → 00 | — | C BG-034 缺宿主授权状态，不提示虚假操作路径 | — |
| C7 | `shell/settings/devices-section.tsx` | 11 → 11 | shell/settings/SettingsTabPage.tsx | 值调用见右列，仅说明该模块有代码执行 | DevicesSection、nodeConsoleUrl、queryFn、useDevicesQuery |
| C7 | `shell/settings/device-connection-cards.tsx` | 11 → 11 | shell/settings/devices-section.tsx | 值调用见右列，仅说明该模块有代码执行 | DeviceConnectionCards、PlatformCard |
| C7 | `shell/settings/system-diagnosis-section.tsx` | 11 → 11 | shell/settings/SettingsTabPage.tsx | 值调用见右列，仅说明该模块有代码执行 | SystemDiagnosisRow、queryFn |
| C7 | `shell/settings/system-upgrade-section.tsx` | 11 → 11 | shell/settings/SettingsTabPage.tsx | 值调用见右列，仅说明该模块有代码执行 | SystemVersionRow、UpgradeConfirmDialog、queryFn、useVersionCheck |
| C7 ★ | `shell/settings/upgrade-dialog.tsx` | 00 → 00 | — | C BG-027 无已核实的可升级目标 | — |
| C7 ★ | `shell/settings/upgrade-countdown-banner.tsx` | 00 → 00 | — | C BG-027 无升级排期与服务器时钟 | — |
| C7 ★ | `shell/settings/upgrade-whats-new.tsx` | 00 → 00 | — | C BG-027 无已安装版本与更新说明 | — |
| C7 | `shell/settings/voice-conversation-rows.tsx` | 11 → 11 | shell/settings/SettingsTabPage.tsx | C BG-004 正式语音状态缺失，offline-links 合成麦克风拒绝，settings-dialog 验证禁用 | — |
| C7 ★ | `shell/settings/voice-conversation-return-bar.tsx` | 00 → 00 | — | C BG-004 无实时通话、时长及挂断句柄 | — |
| C7 | `shell/settings/voice-input-row.tsx` | 11 → 11 | shell/settings/SettingsTabPage.tsx | C BG-004 正式语音状态缺失，offline-links 合成麦克风拒绝，settings-dialog 验证禁用 | — |
| C7 | `shell/settings/voice-terms-row.tsx` | 11 → 11 | shell/settings/SettingsTabPage.tsx | C BG-004 正式语音状态缺失，offline-links 合成麦克风拒绝，settings-dialog 验证禁用 | — |
| C7 | `shell/settings/spoken-recaps-section.tsx` | 11 → 11 | shell/settings/SettingsTabPage.tsx | 值调用见右列，仅说明该模块有代码执行 | SpokenRecapsRows、queryFn |
| C7 | `shell/settings/vault-pin-input.tsx` | 11 → 11 | apps/components/app-keys-section.tsx | C BG-031 仅密钥服务授权后显示，correction-routes 证明离线入口禁用 | — |
| C8 | `assistants/AssistantsPage.tsx` | 11 → 11 | shell/FlowyShellLayout.tsx | 值调用见右列，仅说明该模块有代码执行 | AssistantsPage、Directory、queryFn |
| C8 | `sessions/SessionsPage.tsx` | 11 → 11 | shell/FlowyShellLayout.tsx | 值调用见右列，仅说明该模块有代码执行 | ActivityViewSwitch、SessionsIndexPage、SessionsListFrame、SessionsPage |
| C8 | `sessions/SessionsOverview.tsx` | 11 → 11 | sessions/SessionsPage.tsx | 值调用见右列，仅说明该模块有代码执行 | SessionsOverview |
| C8 | `sessions/SessionsTrendChart.tsx` | 11 → 11 | sessions/SessionsOverview.tsx | C BG-045 缺正式统计分桶，offline-links 合成折线与 Tooltip 验证 | — |
| C8 | `sessions/ActivityHeader.tsx` | 11 → 11 | sessions/SessionsPage.tsx | 值调用见右列，仅说明该模块有代码执行 | ActivityHeader |
| C8 | `sessions/sessions-format.ts` | 11 → 11 | sessions/SessionsOverview.tsx、sessions/SessionsPage.tsx、sessions/SessionsTrendChart.tsx | C BG-045 缺正式统计分桶，offline-links 合成折线与 Tooltip 验证 | — |
| C8 | `onboard/OnboardPage.tsx` | 11 → 11 | shell/FlowyShellLayout.tsx | 值调用见右列，仅说明该模块有代码执行 | AccountStep、OnboardPage、children、onClick |
| C8 | `onboard/setup-renderer.tsx` | 11 → 11 | connections/tile-connect.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C8 | `onboard/use-setup.ts` | 11 → 11 | connections/tile-connect.tsx | C BG-015 缺账户、服务详情或 Setup 状态，offline-links 只提供合成跳转反例 | — |
| C8 ★ | `usage-dashboard/ProjectsPage.tsx` | 00 → 00 | — | C BG-037 缺授权项目根，不能替代用量容器 | — |
| C8 ★ | `usage-dashboard/project-selector.tsx` | 00 → 00 | — | C BG-038 缺设备列表、授权根和当前项目 | — |
