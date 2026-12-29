# Rome 前端全量迁移方案 · main-latest v2

> **定位与基线**　本文是面向 Flowy PA 前端的全量架构、业务主流程与 UI 迁移方案，与后端包裁决 [CRATES.md](CRATES.md) 对偶。Rome [`7a2e7456b`](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b)（MIT License，`Copyright (c) 2026 Rome OS`）是本次前端迁移的唯一基线。源码盘点、文件提取和 W09 来源核验均使用该提交。逐文件来源、耦合标记与依赖核查见配套索引 [FRONTEND-INVENTORY.md](FRONTEND-INVENTORY.md)。
>
> **职责边界**：Provider 去耦以 [PROVIDER.md](PROVIDER.md) 与 [PROVIDER-INVENTORY.md](PROVIDER-INVENTORY.md) 为准，线格式与字段以 [IPC-CONTRACT.md](IPC-CONTRACT.md) 与 [USAGE-CENTER.md](USAGE-CENTER.md) 为准，产品与工程门槛以 [TDD.md](TDD.md)（B1–B9）为准。**迁移核心原则：保留 Rome 的双栏布局、设计系统、卡片质感与交互体验；任务身份、状态裁决、成果版本与恢复逻辑全部以 Flowy Rust 公开投影为唯一事实来源。**

---

## 一、核心用户主流程与统一状态恢复链路

整份前端迁移围绕用户完成一次完整双任务交付与重启恢复的主链路组织（对应 [TDD.md](TDD.md) B2）：

```mermaid
flowchart TD
    S0["1. 启动与登录门<br/>pa_session_get → pa_login_begin/finish"] --> S1["2. 订阅事件并载入主工作区<br/>先订 pa-changed/pa-text → pa_snapshot_get(seq) → pa_messages_get"]
    S1 --> S2["3. 主聊连续交办任务 A、B（含可选附件）<br/>pa_upload_select/accept → pa_input_submit(inputId, taskId=null)"]
    S2 --> S3{"4. 双任务独立并发在途<br/>Workspace.tasks 按 taskId 独立推进"}
    S3 -->|"主聊问答 / 查进度"| S3a["主聊正常问答与实收进度<br/>只读快照/Main 回复，不重派 A/B"]
    S3 -->|"进入 B 独立会话改稿"| S3b["右侧分栏打开 Task B (taskId)<br/>pa_input_submit(taskId=B, expectedRevision)"]
    S3 -->|"A 独立执行"| S3c["Task A 不受 B 改稿影响<br/>独立完成并发布 AssetRef(A v1)"]
    S3b -->|"B 形成新版本"| S4["5. 分别交付成果并回显主聊<br/>Message(origin=report, assets=[AssetRef])"]
    S3c --> S4
    S4 --> S5["6. 多入口打开与版本回溯<br/>原委托最新(Task.latest→v2) / 修订消息(v2) / 首稿消息(v1) / 资料库"]
    S5 --> S6["7. 掉末帧 / 重挂 / 退出重启<br/>统一恢复链路重建任务、版本与成果关联"]
```

### 1.1 主流程七个关键环节的 UI 与契约落点

| 主流程环节 | 用户可见行为 | 前端调用链与状态依据 | 禁止项 |
|---|---|---|---|
| **1. 启动 → 登录 → 主界面** | 未登录锁在登录门；输入邮箱与验证码登录后进入主聊 | `pa_session_get` → `pa_login_begin` → `pa_login_finish`；记录最新 `epoch` | 禁止登录前渲染历史、读取凭据或保留 Rome 第三方登录/访客通道 |
| **2. 主聊 → 用户交办（含上传）** | 输入文本（IME 组字不误发）、拖入/粘贴附件并提交；待发/接收/解析状态分列 | `pa_upload_select` / `pa-selected` → `pa_upload_accept` → 生成唯一 UUIDv7 `inputId` 调 `pa_input_submit` | 禁止前端静默重放写请求；禁止仅凭通道返回成功声称任务“已实收/执行中” |
| **3. 主聊 → 创建多任务 A/B** | 一轮或连续两轮委托关联出 A、B 两张任务卡，并回显到原委托与任务入口 | 消费 `Receipt.links[{taskId, revision, received}]` 与 `Workspace.tasks`（`sourceId` 指向主聊原委托 `messageId`） | 禁止前端自行合成任务 ID 或按标题/列表下标匹配任务 |
| **4. 任务列表 → 独立任务会话** | 从任务卡或主聊菜单点击 B，宽屏右侧分栏（窄屏叠层）打开 B 的真实会话，主聊位置不变 | `FreeGrid`/`ToolWorkspace` 右侧以 **`taskId`** 挂载，拉取 `pa_messages_get({ taskId })` 与 `pa_capabilities_get({ taskId })` | 禁止沿用 Rome 的 `task.chat.id` 路由跳转与聊天运行态推断 |
| **5. 暂停 / 补充 / 审批 / 改稿** | 在主聊自然语言转达或 B 侧栏直接提交改稿/答复/控制动作；A 不受影响 | 侧栏必带 `{ taskId, expectedRevision, kind, waitId }`；`revision > received` 时展示“已修订待实收” | 禁止在 `paused` 期间补充/上传时隐式恢复；禁止无 `waitId` 或猜测提交审批 |
| **6. 成果交付 → 多版本阅读** | A、B 分别在主聊回报成果；从原委托、修订消息、历史首稿或资料库打开静态安全预览 | 分别按 `Task.latest` 与不可变 `AssetRef{parentId, assetId}` 调 `pa_asset_open`；2 MiB 静态预览 + 系统打开 | 禁止历史首稿自动跳新版；禁止按文件名合并重名成品；禁止 HTML 执行脚本或发起外链 |
| **7. 退出 → 重启 → 统一恢复** | 关窗退托盘、重挂、丢末帧或退出重启后，恢复所有在途任务、等待卡、历史版本与成果入口 | 执行下方 1.2 统一恢复序列 | 禁止重启后自动重做半途/未知任务或重发未确认输入 |

### 1.2 统一状态恢复流程（掉末帧 / 切后台重挂 / 退出重启）

前端对**窗口冷启动、切回前台重挂、订阅断线重连、关窗唤回、怀疑丢末帧**统一执行同一套只读恢复流水线（不另建第二套恢复状态机）：

1. **先锁定与确认身份**：调用 `pa_session_get`，若状态非 `signedIn` 或返回 `AUTH_REQUIRED` / `STALE_EPOCH`，立即锁屏并执行 `queryClient.clear()`、清草稿、停订阅。
2. **先订后读与水位防回盖**：`desktop-bridge` 先建立当前 `epoch` 的 `pa-changed` / `pa-text` / `pa-selected` 订阅，再调用 `pa_snapshot_get()` 取得 `Workspace{ seq, tasks }`；记录最高单调水位 `seq`，丢弃旧 `epoch` 及低于已应用水位的迟到响应。
3. **按当前视图补齐消息与能力**：分别对主聊（`taskId=null`）和已打开的右侧任务会话（`taskId`）拉取 `pa_messages_get` 与 `pa_capabilities_get`；正式消息到达后丢弃该条迟到的 `pa-text` 流式分片。
4. **未决提交按原键对账**：若本地存在“发出后未收到确切回包”的草稿/提交记录（含 `inputId`），仅调用只读 `pa_input_get({ inputId })` 查询真实 `Receipt`：
   - `intake = accepted` → 清对应草稿，按 `messageId` 与 `links` 对齐到持久消息；
   - `intake = notAccepted` → 保留草稿并提示用户可手动重发；
   - `intake = unknown` → 保留草稿与“待核实”状态，允许用户点 `lookup` 重查，**严禁前端换新键或自动重发**。
5. **有界低频对账**：仅当窗口可见且 `Workspace.tasks` 中存在非终态在途任务时，启用低频只读 `pa_snapshot_get` 兜底，覆盖最后一次交付通知丢失场景（对应 [TDD.md](TDD.md) B2.1 / IN02）。

---

## 二、Rome 与 Flowy 业务模型映射、状态操作矩阵与交付闭环

### 2.1 Rome → Flowy 业务模型映射（保留 / 替换 / 删除边界）

核对上游 [`TaskList.tsx#L466-L477`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/TaskList.tsx#L466-L477)（以 `task.chat.id` 打开会话并含 `CheckRow` 与 `ended/needs_you` 枚举）、[`TaskChatCard.tsx#L256-L289`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/TaskChatCard.tsx#L256-L289)（用 `liveRunning ?? session?.running` 推断任务状态）及 [`FreeGrid.tsx#L540`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/FreeGrid.tsx#L540) 后，明确如下替换与删除边界：

| 业务域 | 保留的 Rome UI/交互壳 | 替换为 Flowy 权威模型（IPC v1） | 必须删除的 Rome 原有逻辑 |
|---|---|---|---|
| **发送、草稿与重试** | `ChatComposer` / `ConciergeComposer` 输入框、IME 组字、拖拽粘贴、本地草稿恢复 | 每次逻辑提交生成 UUIDv7 `inputId` → `pa_input_submit`；丢包走 `pa_input_get(inputId)`；`INPUT_CONFLICT` 保留草稿并明示原键事实 | 删除 `chat-api.ts` 发送/重试逻辑、OpenCode 纯文本/提及分支、`geminiRevision`、`ModelSelectorMenu`、任何自动重放写动作 |
| **主聊多任务创建与关联** | 主聊消息组 `ConciergeGroup`、内嵌任务卡 `TaskChatCard`、行内 `TaskLink` | 主聊委托 `Message(origin=user)` 经 `Receipt.links[]` 与 `Task.sourceId` 关联 A/B 多任务；进度查询走只读快照或 Main 问答 | 删除把多任务绑定到单一子会话 ID 的假设；删除 `chat-view.ts` / `parse-entries.ts` 中按原文子串吞错或整组删错逻辑 |
| **任务列表与任务会话身份** | `TaskList` 视觉行与菜单入口、`FreeGrid` + `ToolWorkspace` 右侧分栏 | **统一以 `Task.taskId` 作为任务会话唯一身份**；列表消费 `Workspace.tasks`；右侧分栏消费 `pa_messages_get({ taskId })` 与 `pa_input_submit({ taskId, expectedRevision })` | **彻底删除** `task.chat.id` 跳转、`CheckRow` 定时检查行、`ended`/`needs_you` 状态推导、`useChatSessions` 轮询与本地 `pending` 猜态 |
| **任务进度与修订版本** | `TaskChatCard` 紧凑卡片与等待区布局、`ConciergeHeaderStatus` 状态条 | 严格区分三项权威字段：**`Task.state`**（8 态）、**`revision`**（最新要求版本）与 **`received`**（Work 实收版本）；`revision > received` 明示“修改已受理，待任务实收” | **彻底删除** `TaskChatCard` 监听会话 `liveRunning`/`session.running` 判断完成与否的逻辑；禁止用 `finished` 等同于“已交付新版” |
| **审批与待答交互** | `QuestionCard`、`ApprovalCard`、`SettledCard` 视觉卡片 | 只读 `Task.waiting = { waitId, kind: information \| approval, prompt }`；提交必带 `waitId` 与显式 `kind = message \| approve \| decline` | 删除 `WidgetHostContext` 自动赋权、`SecretAccessCard` 与跨问题默认放行逻辑 |
| **消息来源与内部隐藏** | `ChatBubble`、`UserMessageBubble`、`ConciergeBubble` | 按公开 `Message.origin`（`user / main / work / forward / report / notice`）区分主聊、任务、转达与回报来源 | 删除 `ThinkingBlock`、`ToolCallView`、`ToolUseBlock`、`ToolResultBlock`、`TraceJsonView`、`AiToolsCard` |
| **成果阅读与资料库** | `FilePreview` 多格式静态预览布局、`OutputsPanel` 侧栏结构 | 资料库新建消费 `pa_library_get`；预览消费 `pa_asset_open({ parentId, assetId })` 与 `pa_upload_open({ messageId, uploadId })` | 整体删除 `components/file-browser/`（目录树/Monaco 编辑器/自动保存/文件监听）、`WorkingFoldersLayer`、`ProjectsPage`、`AskRome` 划词链 |

### 2.2 任务 8 种状态（`Task.state`）允许操作与恢复矩阵

前端不自行推演终态，所有按钮启用态、输入框提示和可恢复入口严格按 Rust 公开 `Task.state` + `Task.waiting` + `revision/received` 渲染：

| `Task.state` | 卡片/顶栏展示语义 | 侧栏消息/补充 | 控制动作（`kind`） | 重启/重挂后的表现 |
|---|---|---|---|---|
| `queued` | 已排队（严禁显示“执行中”） | 允许补充（带 `expectedRevision`） | 允许 `pause` / `stop` | 读回排队态，不重复派工 |
| `running` | 执行中（展示 `progress` 事实摘要；若 `revision > received` 叠加“新版待实收”） | 允许补充/改稿（带 `expectedRevision`） | 允许 `pause` / `stop` | 仍运行则续显实况；若宿主退出后中断，由 Rust 落为对应恢复态，前端照实呈现 |
| `waiting` (`information`) | 等待补充信息（展示 `waiting.prompt`） | 展示定向答复入口，提交必带当前 `waitId`（`kind=message`） | 允许 `pause` / `stop`；**不允许**无 `waitId` 覆盖答复 | 原问题与可继续入口保留（TC02），过期 `waitId` 报 `STALE_WAIT` 并刷新 |
| `waiting` (`approval`) | 等待明确审批（展示 `waiting.prompt` 与授权范围） | 仅允许显式点击 **批准 (`approve`) / 拒绝 (`decline`)**（必带 `waitId`） | 禁止普通文本、附件上传充当批准 | 重启后审批卡仍在，不自动批准或代答（TC02） |
| `paused` | 已暂停（保留已有成果只读） | 允许补充要求与上传附件（更新 `revision`），但**不得隐式恢复执行** | 仅用户显式触发 `resume` 才恢复，允许 `stop` | 重启仍保持 `paused`（TC02） |
| `stopped` | 已停止（保留此前已公开成果只读） | 禁止隐式恢复；如需新委托须从主聊或明确新动作发起 | 无继续/恢复按钮 | 重启保持 `stopped`，历史成果可读 |
| `failed` | 执行失败（展示 `E` 异常事实、受理态与 `action`） | 按 `E.action` 给出可执行下一步（`signIn`/`lookup`/`refresh`/`edit`） | 不自动重试，不换模型/供应商 | 保留失败说明与既有可读成果 |
| `finished` | 运行结束（仅当 `latest != null` 才标“已交付成果”；`revision > received` 不称已按新版完成） | 允许在侧栏发新修订（推进 `revision`，带 `expectedRevision`） | 允许从成果入口打开预览或系统打开 | 重启完整保留终态与全部版本成果 |
| `unknown` | 状态待核实 | 锁定写操作，提供只读 `refresh` / `lookup` | 禁止触发任何写入或重发 | 不静默降级为成功或未受理（PV01） |

### 2.3 成果交付与多版本回溯闭环设计（落实 [TDD.md](TDD.md) B2）

针对一次“交办 A、B → 交付 A v1 / B v1 → 定向修改 B → 交付 B v2 → 重启读回”的完整旅程，前端按以下四条刚性规则绑定界面与数据：

1. **原委托多任务归属**：主聊的一条委托 `Message(messageId)` 通过所有满足 `task.sourceId === messageId` 的任务对象（及 `Receipt.links`）聚合渲染 A、B 任务状态条；修改 B 后，A 的 `revision / received / latest` 保持不变。
2. **主聊回报与任务侧栏不重复展示**：
   - 任务交付时，Rust 产出 `Message(origin="report", assets=[AssetRef])` 出现在主聊，并在对应任务侧栏保留完整任务历史；
   - 前端按 `messageId` 与 `AssetRef(parentId, assetId)` 渲染，主聊看回报摘要与直达入口，任务侧栏看过程与对应版本成果，同一回报不重复拼装展示。
3. **四个成果打开入口的精确绑定规则（严禁按标题、文件名或数组下标猜测）**：

| 打开入口 | 绑定字段 | 修改 B 产生 v2 后的打开目标 | 重启后是否变化 |
|---|---|---|---|
| **① 主聊原委托卡片“查看最新”** | 动态解析 `Task.latest` → `{ parentId, assetId }` | **B v2**（A 仍打开 A v1） | 不变（重启后从 `Workspace.tasks[].latest` 还原） |
| **② 修订回报消息中的成品卡片** | 该条历史 `Message.assets[i]` 不可变 `{ parentId, assetId }` | **B v2**（读修订父输入与新资产） | 不变 |
| **③ 历史首稿消息中的成品卡片** | 首稿 `Message.assets[i]` 不可变 `{ parentId, assetId }` | **永久打开 B v1**（严禁跟随跳转至 v2） | 不变（保证 B2 / LIB01 历史可比对） |
| **④ 资料库列表行** | `LibraryItem{ kind: "output" \| "upload", messageId, ref }` | 重名分列显示任务与版本号，各自按 `pa_asset_open` / `pa_upload_open` 打开对应精确字节，并支持跳回原消息 | 不变（换云账号仍可读本机共用资料，且零模型请求） |

4. **打开与异常校验**　成品预览调用 `pa_asset_open({ parentId, assetId })`，上传原料调用 `pa_upload_open({ messageId, uploadId })`。Rust 核验引用、版本、字节与 2 MiB 预览边界。遇到 `NOT_FOUND`、`ASSET_CHANGED`、`PREVIEW_LIMIT` 时明示原因，**严禁打开同名文件替代**。A 的迟到错误不得遮挡 B。系统打开单独验收，仅在宿主支持且核验通过后由用户主动触发。

---

## 三、按业务闭环组织的 01–09 实施顺序

不改变 [WORK-ORDERS.md](WORK-ORDERS.md) 原有任务单号（`00 / 00A / 03 / 12 / 13 / U2 / 32`）和职责分工，将前端实施细化为 **9 个按真实用户旅程递增的可运行里程碑**，每步交付真实可操作的产品结果：

| 实施顺序 | 对应任务单 | 迁移与建设内容 | 本步可运行交付目标 | 对应门禁与验收 |
|---|---|---|---|---|
| **01** | `00` + `00A` + `03` | 仓根 Bun 工作区、Vite 6 构建（适配 Tauri v2）、三层包边界（`design-system`/`desktop-bridge`/`assistant-web`）、B1 静态导入门禁、`@rome-os/ui` 61 核心文件 + 5 本地扩展、`Ember` / `Slate` 双主题、本地 `.woff2` 字体与 OFL 许可、`i18next` 双语骨架、00A（A/M/E/U）Zod 解码红灯测试 | **独立启动**　无后端可运行开发壳，两套主题均可切换深浅色，支持中英文，字体可离线加载，00A 样本解码通过 | B1、PV01、PV04、W09（来源与字体） |
| **02** | `03` | `AuthGate`、`LoginPage`（邮箱 + `input-otp` 验证码）、精简 `FlowyShellLayout`、`ProfileMenu`、`SettingsDialog`（外观/语言/账号）、`desktop-bridge` 接 Tauri `pa_session_*` 与 `epoch` 拦截器、`QueryClient` 切号清缓存 | **正常登录进入产品**：未登录锁门，登录后进空主界面，登出/切号/重登隔离正确 | PV02–03、W01/02/06 |
| **03** | `12` | 主聊 `Chat` / `MessageList` / `ConciergeTranscript` / `ConciergeGroup` / `ChatBubble`、`Streamdown` 三层 Markdown/代码块渲染、`ChatComposer` + `use-composed-input`（中文 IME 组字）、`pa_input_submit/get` + `pa_messages_get` + `pa-text` 流式预览、移除内部思考/工具原始块与 PV07 吞错过滤 | **完成一次真实对话**：主聊发消息、流式渲染、重挂不重复提交、错误单次清晰展示 | IN01/02、PV07 |
| **04** | `12` | `TaskList`（改读 `Workspace.tasks`）、`TaskChatCard`（改读 `Task.state`/`revision`/`received`）、`FreeGrid` + `ToolWorkspace` 右侧分栏以 `taskId` 挂载独立任务会话、`QuestionCard`、`ApprovalCard`、任务状态 8 态动作约束 | **完成一次真实委托**：主聊交办单任务 → 任务卡与列表可见 → 右侧打开独立任务会话并响应等待/审批 | TC01（单任务）、TC02、PV05–06 |
| **05** | `13` | `PendingUploadsList` / `FileChip` / `DropOverlay` / `use-file-drop-area` 接 `pa_upload_*` 与 `pa-selected`。主聊回显 `report` 成果。`FilePreview` 按决策 4 提供 2 MiB 只读预览，图片须有受控接口 | **打通单任务完整交付**　带附件交办单任务 → 主聊与侧栏收到成果 → 从原委托预览正文，另验系统打开原件 | AT01/02、FS01、W09（HTML 安全） |
| **06** | `12` + `13` | 多任务并发视图（`sourceId` + `links[]`）、主聊在途问答与实收进度、仅对 B 定向改稿（`expectedRevision` 与 `revision > received` 展示）、A 独立交付、`ProviderFailureCard` / `ErrorEventView` 异常隔离、1.2 节统一恢复流水线（掉末帧/关窗重挂/退出重启） | **打通双任务完整旅程**：完整跑通 A/B 双任务并发交办 → 仅改 B → A 独立交付 → 重启恢复 | B2、TC01/03、PV08、W03–05 |
| **07** | `13` | 新建 `assistant-web/src/library/` 资料库页面（`pa_library_get` 分页与按名搜索）、同名分列、三入口版本精确绑定（原委托 `Task.latest`→v2、修订消息→v2、历史首稿→v1）、缺件/变动/超限提示 | **支持成果管理与回溯**：跨重启与换号核对所有历史版本、上传原件与公开发布成品 | LIB01、B2（首稿再改对照） |
| **08** | `U2` | 引入 `recharts` 与 `usage.json`、从 `ProjectDashboard.tsx` / `UsageSummaryView.tsx` 抽取总览卡、趋势图与表格进 `assistant-web/src/usage-dashboard/`，对接 `pa_usage_get` 与分页归因 | **对账与消费展示**：头像进入用量中心，个人余额/趋势/Token 命中率/来源/本机任务归因精确无串号 | UC01–09、PV11 |
| **09** | `32` | 在 `flowy_apps/morning-brief/frontend/` 参考 `example_apps/morning-brief` 建设正式晨报前端，静态挂载导航与自有 `morning-brief-api.ts` 具名 IPC | **内置应用完整接入**：空历史、真实材料生成、来源回跳、查历史零推理、切号与期次对账 | MB01–07、ACT01、PV12、UC10 |

---

## 四、全量规模、迁移比例与目标三层物理架构

### 4.1 Rome 前端真实包边界与迁移比例（`7a2e7456b`）

按固定提交 `7a2e7456b` 排除测试/Story/Dev 文件后，Rome 前端核心 UI 生产代码分布在 `packages/web/src` 与独立基础组件包 `packages/ui/src`，合计 **769 个生产文件 / 137,323 行代码**（另有 3 个不迁入的内部 workspace 包与 96 个静态资源）：

| 上游包名 | 源码路径 | 总文件 | 生产文件 | 保留 | 改造 | 不迁入/暂缓 | 生产行数 | Flowy PA 处置 |
|---|---|---:|---:|---:|---:|---:|---:|---|
| `@rome-os/ui` | [packages/ui/src](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src) | 126 | **63** | 61 | 0 | 2 | 8,937 | **96.8% 保留**：直接构成 `frontend/design-system/` 主体 |
| `rome-web` | [packages/web/src](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src) | 1,133 | **706** | 115 | 170 | 421 | 128,386 | **40.4% 进入迁移范围**：去掉 36 个 `components/ui` 薄转接后净维护 249 文件 |
| **核心 UI 合计** | `ui/src + web/src` | **1,259** | **769** | **176 (22.9%)** | **170 (22.1%)** | **423 (55.0%)** | **137,323** | **进入迁移范围 346 文件（45.0%）/ 58,766 行（42.8%）；净维护约 310 文件** |
| `@rome/api-types` | [packages/api-types/src](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/api-types/src) | 61 | 61 | 0 | 0 | 61 | — | **不迁入**：由 Rust 公开 DTO 与 `assistant-api/` 替代 |
| `@rome-os/rome-web-components` | [packages/web-content/src](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web-content/src) | 6 | 6 | 0 | 0 | 6 | — | **不迁入**：新闻卡片/外链预览片段 |
| `@rome-os/node-ui` | [packages/rome-node-ui/src](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/rome-node-ui/src) | 21 | 18 | 0 | 0 | 18 | — | **不迁入**：节点监控与设备面板（P4 前无消费者） |

**进入迁移范围的 285 个 `web` 文件中需剥离的外部耦合精准收敛为**（逐文件标记见 [FRONTEND-INVENTORY.md](FRONTEND-INVENTORY.md)）：
`@rome/api-types`（**61**）、`fetch`（**20**）、Provider 关键词直接命中（**13**，与 [PROVIDER-INVENTORY.md](PROVIDER-INVENTORY.md) 13 个替换文件完全一致）、`WS/SSE`（**9**）、Electron `window.rome`（**7**）、`@radix-ui/react-icons`（**3**）。

### 4.2 目标三层物理架构与 B1 导入红线

按 [AGENTS.md](../AGENTS.md) 与 [TDD.md](TDD.md) B1 门禁，前端在仓根 Bun 工作区下拆为三个独立包，**单向依赖且由静态导入检查阻断越界**：

```text
frontend/
├── design-system/                 # 纯视觉与交互原语（仅依赖 React/Radix/Tailwind/Streamdown/Lucide）
│   ├── src/
│   │   ├── tokens/                # styles.css、markdown.css、theme.ts、themes.ts、typography-roles.ts
│   │   ├── primitives/            # 源自 @rome-os/ui 的 40+ 基础组件 + web/components/ui 5 个本地扩展
│   │   ├── markdown/              # markdown.tsx、markdown-plugins.ts、code-highlighter(+worker)、diagram-renderer
│   │   └── hooks/                 # 纯 DOM/交互 Hook（use-theme、use-composed-input、use-stick-to-bottom 等）
│   └── fonts/                     # 本地打包的 Funnel Sans / Petrona / IBM Plex Mono (.woff2) + OFL-1.1 声明
│
├── desktop-bridge/                # 唯一允许导入 @tauri-apps/* 的传输层（禁止含任何业务状态）
│   └── src/
│       ├── invoke.ts              # 封装 {v:1, requestId, epoch, body} 与 ok/error 解包
│       ├── events.ts              # 订阅/卸载 pa-changed、pa-text、pa-selected
│       └── epoch.ts               # 连接代际校验，丢弃过期代际包与过时分页/预览
│
└── assistant-web/                 # Flowy PA 产品应用（禁止直接导入 Tauri，禁止读取凭据）
    └── src/
        ├── assistant-api/         # A/M/E/U 与 P1 DTO 的 Zod 严格解码器、错误分类映射、只读 Query hooks
        ├── shell/                 # AuthGate、极简 FlowyShellLayout、ProfileMenu、PageShell
        ├── auth/                  # LoginPage（邮箱 + input-otp 验证码）、登出锁屏
        ├── chat/                  # 主聊 + 右侧任务分栏（FreeGrid/ToolWorkspace 改造）、Composer、任务卡/等待卡/审批卡/异常卡
        ├── library/               # 自建：资料库聚合列表（pa_library_get）、搜索、按任务/版本区分、回原委托
        ├── reader/                # 静态文件阅读器（FilePreview 改造 + HTML CSP 安全壳 + 2 MiB 边界）
        ├── usage-dashboard/       # 用量总览、趋势图、推理来源、本机归因与明细（源自 ProjectDashboard）
        ├── settings/              # 精简设置弹窗（账号、外观双主题、双语、诊断导出）
        └── i18n/                  # i18next 同步初始化 + 清洗后的 en / zh-CN 词条
```

- `design-system` **不得导入** `desktop-bridge`、`assistant-web`、`@tauri-apps/*` 或业务状态。
- `assistant-web` **不得直接导入** `@tauri-apps/*`，全部宿主调用经 `desktop-bridge`，全部数据解码经 `assistant-api/`。
- `flowy_apps/morning-brief/frontend/`（顺序 09 / 任务 32）静态挂载进 `assistant-web` 导航，自有 `morning-brief-api.ts` 调用 `desktop-bridge`，不直接读写 PA 核心状态。

---

## 五、UI 与工程迁移 12 项细则（支撑 01–09 实施）

### 1. 整体页面布局、导航与侧边栏
- **移除**：[`RomeShellLayout.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/shell/RomeShellLayout.tsx) 中的 `RecentChats` 多话题列表、`AppGrid`、`RecentAppsRail`、`ChatSearchDialog`、`DesktopTitlebar`（Electron）、`UpgradeIndicator`、`SwitchRomeItem`、`use-swipe-sidebar`、`use-chat-peek`。
- **重构**：保留 1px `border-strong` 区域分隔、36px 行高（`--row-h`）、12px 导航圆角与左下角 `ProfileMenu`。左侧收敛为单列导航：**主聊（含在途任务入口）**、**资料库**、**晨报（顺序 09）**；头像菜单进入 **用量与积分**、**设置**、**退出登录**。
- **双栏工作区**：改造 `FreePage` / `FreeGrid` / `ToolWorkspace`，主聊常驻左侧，点击任务卡/原委托在右侧分栏展开独立任务会话（绑定 `taskId`）或静态文件阅读器，窄屏（`<768px`）切为单栏叠加返回。

### 2. 基础 UI 组件库（逐组件归类）
合并 [`packages/ui/src`](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src)（43 导出模块）与 `packages/web/src/components/ui/` 中 5 个本地扩展组件（剔除 36 个薄 re-export 壳与 `safari.tsx`）：

| 分组 | 迁入 `frontend/design-system/` 的组件 | 数量 | 阶段与备注 |
|---|---|---:|---|
| 表单与输入 | `button`, `button-group`, `icon-button`, `input`, `input-otp`, `textarea`, `checkbox`, `radio-group`, `select`, `switch`, `toggle`, `field`, `layout-form` | 13 | **顺序 01–02**：`input-otp` 承载邮箱验证码登录 |
| 浮层与导航 | `dialog`, `sheet`, `popover`, `dropdown-menu`, `context-menu`, `tooltip`, `hover-card`, `tabs`, `segmented-control`, `toolbar`, `breadcrumb`, `sonner`, `command` | 13 | **顺序 01**：`command`（依赖 `cmdk`）如首版不做快捷面板可暂缓 |
| 展示与容器 | `card`, `alert`, `badge`, `avatar`, `separator`, `skeleton`, `spinner`, `empty-state`, `table`, `list-row`, `layout-list`, `page`, `scroll-area`, `scroll-edges`, `progressive-blur`, `filter-chip-group` | 16 | **顺序 01** |
| 本地扩展合并 | `data-table`, `kbd`, `mobile-backdrop`, `stepper`, `tile` | 5 | **顺序 01 / 08**：用量明细表、设置瓷砖、步骤条 |
| 专项能力 | `markdown`（含 `markdown-plugins`, `code-highlighter`, `code-highlighter.worker`, `diagram-renderer`, `mermaid-download-menu`）, `timestamp`, `keyboard-submit`, `ui-scale`, `portal`, `portal-container`, `cn`, `control-size`, `typography-roles`, `token-contract` | 10 组 | **顺序 01 / 03**：`keyboard-submit` 处理 IME 组字回车；`timestamp` 对接 Flowy 三类时区 |
| 暂缓（按需） | `calendar`（依赖 `react-day-picker`）, `shadow-scroll`（Shadow DOM App 专用） | 2 | 首版 P0/P1 不引入，顺序 09 确需日期选择器再引入 |

> **版本锁定红线**：依据上游 [`packages/web/AGENTS.md`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/AGENTS.md)，`@radix-ui/react-dialog` 在全工作区必须严格锁定同一版本且仅保留单一副本，防止 `@radix-ui/react-dismissable-layer` 双实例导致关闭弹窗后 `document.body.style.pointerEvents` 残留为 `none`。

### 3. CSS、设计变量、颜色与间距
- 迁入时保留已有 `--rome-*` 定义和 `var()` 引用，避免批量改名导致字体、间距或圆角失效。优先复用语义变量，新增 Flowy 专属变量使用 `--flowy-*`。包名、存储键和可见品牌文案改用 Flowy，保留来源记录和许可中的 Rome 名称。
- **完整保留语义令牌层**：沿用 [`DESIGN.md`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/DESIGN.md) 与 [`packages/ui/src/styles.css`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/styles.css)（957 行，Tailwind CSS v4 `@theme inline`）定义的 4px 栅格间距、控件高度、同心圆角、7 个字体角色与语义色组；组件禁止写原始色值或色阶，聚焦态统一使用完整轮廓公式。
- **`globals.css`（1,223 行）裁剪**：保留 `.prose` 重映射、`[data-chat-code-block]`、`.rome-live-caret`、`[data-chat-bubble]:has(...)`、`.rome-bubble-on-primary`、`[data-task-link]` 与聊天微动效；删除 `rome-mascot-*`、`voice-input-*`、`rome-upgrade-row`、`rome-advanced-easter-egg-*`、iOS safe-area 兼容及 `@rome-os/rome-web-components` / `@rome-os/node-ui` 样式导入。

### 4. 字体、图标、静态资源与许可
- **字体本地化（顺序 01 必做）**　主界面使用 `Funnel Sans`，长文使用 `Petrona`，代码和等宽数字使用 `IBM Plex Mono`。按[来源索引 §5.3](FRONTEND-INVENTORY.md) 将三款字体的 `.woff2` 文件随应用打包，可通过 `@fontsource/*` 引入。在仓根 `NOTICE` 和来源表登记 **SIL OFL 1.1** 许可。移除上游 [`index.html`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/index.html) 的 Google Fonts 样式表和预连接。W09 验收时确认三款字体在离线环境下均能加载，字体加载过程零外部请求。
- 中文回退到系统字体栈。系统字体缺少 `500` 字重时，辅以颜色、间距与字号区分界面层级。
- **图标收口**：统一使用 `lucide-react`（ISC License），替换迁移范围内仅存的 3 处 `@radix-ui/react-icons`（`shell/RomeShellLayout.tsx`、`shell/builtin-nav.ts`、`components/chat/entries/TaskChatCard.tsx`）后彻底移除该包。
- **静态资源（`packages/web/public/`，96 文件）**：`service-icons/`（70）、`provider-logos/`（5）、`trace-icons/`（5）、`assets/guides/`（2）与 Rome PWA 图标清单（6）全部不迁；`builtin-icons/`（8）由 `lucide-react` 或 Flowy 自有图标替代。

### 5. Ember / Slate 主题与深浅色模式
- 复用 [`lib/themes.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/themes.ts) + [`lib/theme.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/theme.ts) + [`hooks/use-theme.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-theme.tsx) + `index.html` 首屏防闪烁内联脚本（保留 `@import`/`url()` 注入防护）。
- 首版沿用 Rome 的 `Ember`（`ember`）和 `Slate`（`slate`）两套主题，每套均保留浅色与深色模式。`localStorage` 存储键与 `<style id>` 使用 Flowy 命名，`components/markdown.tsx` 的 Mermaid sRGB 配色随主题和模式切换。

### 6. 国际化（i18n）
- 复用 [`i18n/index.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/i18n/index.ts)（`i18next` + `react-i18next` 同步内联打包、`zh* → zh-CN` 归并），去除 `zh-TW`（`opencc-js`）与 Electron 语言同步桥。
- 词条裁剪（原每语 2,948 Key）：裁剪改造 `common`(335)、`auth`(75)、`chat`(876)、`files`(189)、`settings`(934)，新建 `usage.json`，不迁入 `activity`/`apps`/`onboard`/`routines`(539)；按 [CRATES.md](CRATES.md) 提取旧 `flowy-i18n` 的 PA 错误类别与状态词义，对接 IPC `messageKey`/`reasonKey`，并在 CI 校验 `en` 与 `zh-CN` Key 对称且无第三方品牌引导词（PV04）。

### 7. 路由与页面组织
将 [`App.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/App.tsx) 原有 30 页 / 35+ 路由收敛为 6 个桌面入口（建议 `HashRouter` 或受控路由）：
- `/login`（改造 `LoginPage`）、`/`（主聊 + 右侧任务/阅读分栏）、`/library`（新建资料库）、`/usage`（用量中心）、`/settings`（覆盖式 `SettingsDialog`）、`/apps/morning-brief`（顺序 09 晨报）。
- 明确不迁入的 25 个上游页面明细见 [FRONTEND-INVENTORY.md](FRONTEND-INVENTORY.md) 第 4.1 节。

### 8. 状态管理、Hooks 与通信层替换
- **移除 `zustand`**（上游仅用于不迁入的 `file-browser` 目录编辑器）；沿用 **`@tanstack/react-query`（仅只读查询）+ 精简 React Context + 自定义 Hooks**。
- `desktop-bridge` 取代全部 `fetch` / `SSE` / `WS` / `window.rome`；`assistant-api/` 以 `zod` 严格解码公开 DTO，未知枚举降级“待核实”且不触发写入。
- **`QueryClient` 红线**：禁写自动重试（`retry: 0`）；登出、切号或 `STALE_EPOCH` 立即锁屏并 `queryClient.clear()` 与清空草稿（PV02 / UC04）。
- 67 个上游 Hooks 中直接保留 19 个纯交互 Hook（含 [`use-composed-input.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-composed-input.ts) 中文 IME 组字、拖拽、吸底滚动、分栏缩放等），12 个重接 IPC，36 个丢弃。

### 9. Markdown、代码块、消息渲染与 PV07 吞错清理
- 保留 `@rome-os/ui/markdown`（`streamdown` + Shiki Worker + KaTeX + `@streamdown/cjk` + `pele`/Mermaid 懒加载，含 `inert` 模式）→ `components/markdown.tsx` → `ChatMarkdown.tsx` + `ChatCodeBlock.tsx` 链路；删 `ChatCodeBlock` 内 `picture_set` 与 `element_pick` 围栏。
- 拆除 [`chat-view.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/chat-view.ts)、[`parse-entries.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/parse-entries.ts)、[`ConciergeGroup.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ConciergeGroup.tsx)、[`entries/render.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/render.tsx)、[`concierge-groups.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/concierge-groups.ts) 中的专用卡片抑制与整组删错逻辑（PV07）。

### 10. 静态文件阅读器与 HTML CSP 安全加固
- 基于 [`file-preview.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/file-preview.tsx) 移除 `AskRome`，不迁入完整文件浏览器或 `monaco-editor`。支持等宽纯文本、Markdown、CSV/TSV（零依赖解析）与静态 HTML。按 AT02 分测小于、等于和超过 2 MiB 的预览请求，上传限制另验。
- [IPC v1](IPC-CONTRACT.md) 的 `Preview = {ref,text}` 仅提供核验后的引用与受限文本。用[样本](contract-v1.examples.json) D3、F8 分验成果和原料。图片在前后端约定受控读取方式、补齐共同样本并通过核验后启用。此前显示“暂不支持图片预览”，不得从文件名拼路径、读取本机文件或借用 `text` 传二进制。
- **HTML 静态预览 CSP 红线（W09）**：仅设置 `<iframe srcDoc={text} sandbox="" />` 仍无法阻断内部 `<img src="https://...">` / `<link>` / CSS `url()` 发起外链请求。前端必须在构造 `srcDoc` 前前置严格 CSP：`<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:;">`，严禁 `allow-scripts` / `allow-same-origin`，并实测零脚本与零外链请求。

### 11. 前端依赖包裁决与构建链
- 仓根使用单一 Bun 工作区和冻结的 `bun.lock`（不引入 pnpm）。`assistant-web` 使用 **Vite 6（适配 Tauri v2）** 启动开发服务器并构建生产静态资源。
- **P0 必留**：`react` (19)、`react-dom` (19)、`react-router-dom` (7)、`@tanstack/react-query` (5)、`zod` (4)、`i18next`、`react-i18next`、`i18next-browser-languagedetector`、`tailwindcss` (4)、`@tailwindcss/postcss`、`@tailwindcss/typography`、`class-variance-authority`、`clsx`、`tailwind-merge`、15 个 `@radix-ui/react-*` 原语、`lucide-react`、`sonner`、`input-otp`；仅 `desktop-bridge` 新增 `@tauri-apps/api`。
- **P1 必留**：`streamdown`、`@streamdown/code`、`@streamdown/math`、`@streamdown/cjk`、`katex`、`pele`、`react-medium-image-zoom`、`date-fns`。
- **P2 延后**　`recharts` (3)。**按需评估**　`cmdk`、`react-day-picker`、`@tanstack/react-form`、`motion`。首版暂缓 DOCX / XLSX 内嵌预览，不引入 `docx-preview` 或 SheetJS `xlsx`。
- **明确移除（12 项）**：`@rome/api-types`、`@rome-os/node-ui`、`@rome-os/rome-web-components`、`@a2ui/react`、`@a2ui/web_core`、`@novnc/novnc`、`@monaco-editor/react`、`monaco-editor`、`zustand`、`ajv`、`@radix-ui/react-icons`、`opencc-js`。

### 12. UI 视觉验收与 CI 静态门禁
- **W09 来源校验（顺序 01 起）**　[来源索引](FRONTEND-INVENTORY.md) 保留上游盘点。首次迁入时，前端按实际文件维护 JSON 清单，记录上游完整 SHA、源路径、目标路径、改动、测试和许可。Markdown 中的实际迁入明细由该清单生成，避免双写。
- 前端提供只读校验命令，集成负责人接入 CI。用缺少许可、SHA 偏离决策 1、迁入文件漏登或目标路径失效的反例验证检查会失败。检查时比对 Markdown 明细，不自动改写。W09 的离线运行、包体与桌面交互另验。
- 提炼上游 `scripts/check-token-contract.mjs` / `check-tailwind-policy.mjs` 进入前端 CI，拦截硬编码色值与漏配语义令牌。
- 仅在 `import.meta.env.DEV` 下提供样本画廊读取 [contract-v1.examples.json](contract-v1.examples.json)，生产构建静态剔除（B1）。
- 对 **5 个核心视图**（登录门、主聊+任务双栏、输入框+草稿、资料库+静态阅读器、用量中心）按 **`Ember`/`Slate` × Light/Dark × `zh-CN`/`en` × 宽窗（1280px）/窄窗（768px）** 建立基准截图与布局不变量验收。

---

## 六、复核口径与开工前 6 项工程决策

### 6.1 盘点复核口径
上游后续提交不自动纳入本次迁移。复核时检出 Rome `7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b`，排除 `*.test.*`、`*.spec.*`、`*.stories.*`、`*.verify.*` 及 `__tests__/`、`test/`、`tests/`、`dev/`、`mock/`，重新统计 `packages/web/src` 与 `packages/ui/src` 文件数及 6 类耦合（`fetch`、`WS/SSE`、`Electron`、`@rome/api-types`、`@radix-ui/react-icons` 与 [PROVIDER-INVENTORY.md](PROVIDER-INVENTORY.md) 正则）。

### 6.2 开工前工程决策（[#877](https://github.com/Michael-Lfx/allo/issues/877)）
- [x] **决策 1 · 锁定唯一上游基线 SHA**　全部前端提取与 W09 来源表统一以 Rome [`7a2e7456b`](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b) 为唯一迁移基线。
- [x] **决策 2 · 打包器选型**　仓根 Bun 工作区采用 **Vite 6（适配 Tauri v2）**。
- [x] **决策 3 · 品牌主题与本地字体**　沿用 Rome 的 `Ember` / `Slate` 主题，两套主题均支持浅色和深色模式。`Funnel Sans`、`Petrona`、`IBM Plex Mono` 以本地 `.woff2` 随应用打包（SIL OFL 1.1）。
- [x] **决策 4 · 顺序 05 预览范围**　首版支持纯文本、Markdown、CSV/TSV 和严格 CSP 下的静态 HTML。图片列入首版目标，受控接口就绪后启用。暂缓 DOCX / XLSX 内嵌预览。
- [x] **决策 5 · CSS 自定义属性前缀**　保留迁入的 `--rome-*` 及其引用，新增品牌变量用 `--flowy-*`。自有包名、存储键和界面文案统一使用 Flowy。
- [x] **决策 6 · W09 来源清单**　用 JSON 逐文件记录实际迁入来源，CI 自动校验，保留 Markdown 索引供查阅。
