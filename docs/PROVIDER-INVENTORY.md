# Provider 逐文件迁移清单

对应 Rome d3451761，路径从 packages/web/src 起算。A 账号、M 模型能力、E 异常状态、U 用量。保留表示保留具体职责，替换表示只提取必要表现或反例，不迁入表示排除在新产品依赖和制品之外。原仓库不删文件。一个文件有多项职责时按最需要处置的一项归类。

## 直接扫描的 28 个文件

| 上游路径与首个命中 | 处置 | 目标与禁止项 | 契约 |
|---|---|---|---|
| [components/ai-tools-panel.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/ai-tools-panel.tsx#L93) | 不迁入 | 不保留第三方登录、BYOK 和供应商开关。账号与用量从头像进入 | A/U |
| [components/chat/Chat.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/Chat.tsx#L1) | 替换 | 取交互与必要布局，移除选模持久化、更新模型和供应商专用终态，接收公开任务事实 | M/E |
| [components/chat/ChatComposer.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/ChatComposer.tsx#L1) | 替换 | 保留输入、组字、拖入与粘贴。去默认供应商查询、OpenCode 分支及 geminiRevision | M |
| [components/chat/PinnedModelHint.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/PinnedModelHint.tsx#L79) | 不迁入 | 不显示绑定第三方模型或切回默认供应商的提示 | M |
| [components/chat/ProviderOutageNotice.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/ProviderOutageNotice.tsx#L26) | 替换 | 保留中断提示外观，显示本次任务受影响范围，去默认服务轮询 | E |
| [components/chat/entries/AiToolsCard.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/entries/AiToolsCard.tsx#L3) | 不迁入 | 不在消息内介绍登录外部 AI 或领取上游额度，确有需要用 Flowy 自有入口 | A/E |
| [components/chat/entries/ProviderFailureCard.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/entries/ProviderFailureCard.tsx#L28) | 替换 | 仅取视觉与等待交互，按 Rust 给出的事实及可执行动作显示，去切供应商、迁移其他对话 | E |
| [components/chat/entries/UsageSummaryView.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/entries/UsageSummaryView.tsx#L30) | 替换 | 若在任务详情展示，复用 U 同一口径，去美元和重复缓存计算，未关联明示未知 | U |
| [components/chatgpt-login-modal.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chatgpt-login-modal.tsx#L101) | 不迁入 | 无独立 ChatGPT 账号授权入口 | A |
| [components/codex-device-login-modal.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/codex-device-login-modal.tsx#L117) | 不迁入 | 不引入设备码登录及其后台探测 | A |
| [components/concierge/quick-bar/ConciergeQuickBar.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/concierge/quick-bar/ConciergeQuickBar.tsx#L325) | 替换 | 保留有消费者的快捷交互，去模型菜单、供应商探测与工作目录设置 | M |
| [components/default-provider.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/default-provider.tsx#L85) | 不迁入 | 不维护前端默认供应商、可用账号或迁移选择 | M |
| [components/projects/ProjectDashboard.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/projects/ProjectDashboard.tsx#L926) | 替换 | 仅迁统计组件、布局及交互，移入用量中心。去项目管理、美元和供应商映射 | U |
| [components/rome-credits-row.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/rome-credits-row.tsx#L3) | 不迁入 | 去 availableMicros 和上游 credits 可用性规则。余额不决定登录或调用授权 | A/U |
| [components/terminal-modal.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/terminal-modal.tsx#L44) | 不迁入 | 不引入登录终端及刷新上游账号的请求 | A |
| [hooks/use-ai-tools-status.ts](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/hooks/use-ai-tools-status.ts#L3) | 不迁入 | 不轮询 AI 工具或第三方账号。能力读 M，费用读 U | A/M/U |
| [hooks/use-default-provider.ts](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/hooks/use-default-provider.ts#L6) | 不迁入 | 不提供默认供应商设置、现有会话批量迁移和故障切换命令 | M/E |
| [lib/auth-routing.ts](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/lib/auth-routing.ts#L29) | 替换 | 仅保留必要导航意图。宿主登录门与 IPC 共同核实，去上游登录例外和回跳路径 | A |
| [lib/chat-constants.ts](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/lib/chat-constants.ts#L8) | 替换 | 保留无业务依赖的输入常量。去家族猜测、默认模型和账号可运行判断 | M |
| [lib/chat-helpers.ts](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/lib/chat-helpers.ts#L1) | 替换 | 仅迁纯文本或格式函数。去上游 effort 枚举和供应商推断 | M |
| [lib/chat-types.ts](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/lib/chat-types.ts#L278) | 替换 | 接入已有任务、附件和安全状态 DTO，避免在 TS 再造 provider 联合类型 | M/E |
| [lib/model-display.ts](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/lib/model-display.ts#L1) | 不迁入 | 去上游模型名导出。用量中只显示有证据的推理来源 | M/U |
| [lib/model-options.ts](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/lib/model-options.ts#L2) | 不迁入 | 不导入 KNOWN_MODELS、手动菜单和 auto 行 | M |
| [lib/project-usage-totals.ts](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/lib/project-usage-totals.ts#L47) | 替换 | 保留测试场景，分组去重、积分和含缓存输入算法在 Rust 统一完成 | U |
| [pages/SessionsOverview.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/pages/SessionsOverview.tsx#L271) | 不迁入 | 不搬运会话运营总览。需要的用量信息归统一页面 | U |
| [pages/SessionsPage.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/pages/SessionsPage.tsx#L485) | 不迁入 | 不搬 Session 日志页，不让账单数据显示在本机共享聊天中 | U |
| [pages/SessionsTrendChart.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/pages/SessionsTrendChart.tsx#L62) | 不迁入 | 不设第二套费用图表，不把缺 costUsd 的行补零 | U |
| [pages/SettingsTabPage.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/pages/SettingsTabPage.tsx#L24) | 替换 | 只取设置布局与可用交互。去供应商分档、兼容端点配置和上游订阅管理 | A/M/U |

### 复核方法

在固定提交的 packages/web/src 内筛选 .ts 和 .tsx，排除 *.test.*、*.verify.*、dev/、test/。按文件去重，锚点为首个命中。可复用下方只读表达式，命中后仍需判断实际消费链。

~~~text
useDefaultProvider\(|useSignedInProviders\(|useProviderOutages\(|useAutoModelName\(|useAiToolsStatus\(|/api/ai-tools/|@rome/api-types/models|@rome/api-types/rome-credits|costUsd
~~~

28 是指定表达式的直接命中文件数，不是全部依赖数、已迁文件数或必须修改的文件数。以下从实际引用、运行时行为和系统提示补查。新源码改动后重建清单，不把数量锁定为质量目标。

## 必查的间接消费者

| 调用方或消费层 | 裁决 | 为什么 |
|---|---|---|
| [main.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/main.tsx#L46)、[App.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/App.tsx#L81) | 保留实际依赖的主题、缩放、插槽与查询上下文 | QueryClientProvider 可留，换为本地只读数据源并清账号缓存。不能让查询重试重放写动作。无消费者则不引入。公共未登录分享路由不迁 |
| [Chat.tsx](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/Chat.tsx#L4014)、[任务卡](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/entries/TaskChatCard.tsx#L428) | 保留必要交互上下文 | TooltipProvider、ReplyDraftProvider、LiveTaskCardsProvider 等照职责取用。任务卡只读 Rust 状态。WidgetHostContext 不自动赋予执行权限 |
| [时间提供者](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/guardian-timestamp-provider.tsx#L1) | 替换设置来源并按 Flowy 命名 | 会话按展示时区，计划按计划时区，计费按服务端统计时区，不能全由当前浏览器猜测 |
| [AuthGate](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/shell/AuthGate.tsx#L11)、[头像](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/shell/ProfileMenu.tsx#L145)、[登录页](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/pages/LoginPage.tsx) | 替换登录、登出、账号切换和回跳 | 不继承云实例切换、访客、团队及上游引导页。没有有效账号只能进入登录和帮助 |
| [模型菜单](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/composer/ModelSelectorMenu.tsx)、[ProviderSignIn](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/ProviderSignIn.tsx#L10)、[Chat API](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/lib/chat-api.ts#L258) | 不迁菜单、二次 AI 登录、跟随默认与专用请求字段 | 只隐藏按钮仍可能加载默认模型、污染发送体 |
| [会话头像](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/SessionAvatar.tsx#L60)、[图标](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/brand-icons/ai-tool-icons.tsx)、[切换提示](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/ModelSwitchNotice.tsx) | 头像取布局，去第三方徽标、切换提示和价格宣传 | 来源只在有事实的必要位置显示。中英文、提示、无障碍和通知同步检查 |
| [消息投影](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/chat-view.ts#L305)、[静默过滤](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/chat-view.ts#L500)、[主聊记录](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/ConciergeTranscript.tsx#L128)、[卡片渲染](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/entries/render.tsx#L355)、[错误文案](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/entries/ErrorEventView.tsx#L21) | 保留可用组件，替换解析、过滤和恢复动作 | 原来由卡片解释的错误可能被折叠。去卡片却留过滤会让失败看起来还在运行 |
| [上游模型目录](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/api-types/src/models.ts#L16)、[任务深度](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/concierge/task-depth-copy.ts#L7)、[工具](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/concierge/tools.ts#L1653) | 只保留任务深度意图 | 不能把品牌模型 ID、effort、授权规则或特定推理等级搬进 Flowy 的前端 |
| [主提示词](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/agents/concierge.yaml#L98)、[异常恢复](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/agents/concierge.yaml#L235)、[晨报来源](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/concierge/brief-sources.ts#L57) | 替换供应商术语、状态来源及实际工具说明 | 保留查原工作、防重和询问不确定项的语义。主动服务也不能教用户登录第三方或虚报恢复 |
| [parse-entries.ts L20](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/entries/parse-entries.ts#L20)、[ConciergeGroup.tsx L111](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/ConciergeGroup.tsx#L111)、[render.tsx L386](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/entries/render.tsx#L386)、[MessageList.tsx L145](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/MessageList.tsx#L145)、[Chat.tsx L1788](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/Chat.tsx#L1788) | 错误聚合 | 不迁入整组删错和按原文子串抑制报错。以请求和同一故障事实去重，保留并发独立错误与正文。PV07 |
| [ConciergeComposer.tsx L401](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/composer/ConciergeComposer.tsx#L401)、[ChatComposer.tsx L987](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/ChatComposer.tsx#L987)、[composer-field.tsx L66](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/composer/composer-field.tsx#L66) | 输入报错 | 保留显示，改用同一 E。字段提示和原消息不重复宣告，重挂复验。PV07 |
| [concierge-groups.ts L315](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/concierge-groups.ts#L315) | 混合消息 | 不将含额度或停服提示的整条消息变成 notice 后略过业务成果。PV12 |
| [ProjectDashboard.tsx L916](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/projects/ProjectDashboard.tsx#L916)、[ProjectDashboard.tsx L1057](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/projects/ProjectDashboard.tsx#L1057) | 趋势图 | 只取展示结构。移除末桶推断今日与缺项补零的转换，缺日、原精度和月桶按 UC09 判定。 |

**边界检查**　CI 检查实际导入、请求和可见文字，单独查上游 API 类型、隐式轮询、模型设置、头像和错误卡。合法协议类型、React Context、用户材料、历史审计、许可证及归属清单允许含原名，禁止机械删除所有 Provider 或替换用户原话。不要把外部连接的 OAuth、联网服务、推理模型和 React 上下文统一抽象成一套 Provider。
