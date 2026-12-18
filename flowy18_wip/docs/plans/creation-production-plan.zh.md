# 创作模块 · 制作计划状态机与唤醒机制

[← 计划索引](README.md)

> **状态**：历史草案。全局 `production.json`、定妆帧硬门槛和静音成片已作废。现行决策见 [创作工作台重构](creation-studio-rebuild.zh.md)。D12 的 `[ProductionWake]`、D13 的审批和 D14 的本地哈希仍然有效。
> **适用工作区**：Flowy 1.8 GPUI（`flowy18_wip`）。
> **关联文档**：[剧本与小说数据格式 RFC](creation-script-format.zh.md) · [成本、合规与 MVP 定义](creation-cost-compliance-mvp.zh.md) · [任务拆解](creation-task-breakdown.zh.md)
> **依据**：flowy 现有的 [Router 与 Work 架构](../architecture/router-work-and-tool-extension.md)、`handle/work_events/inbox.rs`、`handle/sessions.rs` 的 `create_router_project_session`、`delivery/exemption_policy.rs`；旧栈 `nomifun-cloud` 的 `media.rs`；Reveric「剧本制片」技能里与画布无关的关键帧主干。

## 1. 要解决什么

一部短片需要几十次图片和视频生成，不可能在一个对话回合里完成。需要回答：

1. 制作进度保存在哪里，崩溃、重启、换会话之后怎么接着做？
2. 异步的生成任务完成后，Agent 怎么被叫醒，而不是占着 Worker 干等？
3. 钱怎么控制：谁批准、批准什么、超出怎么办？
4. 剧本改了，已经生成的内容怎么办？
5. Agent 自主到什么程度，什么时候必须问用户？

## 2. 现有机制与可复用点

| 机制 | 位置 | 对本方案的意义 |
| --- | --- | --- |
| Router 只派活，Worker 干活；Worker 终态通过收件箱唤醒 Router | [`inbox.rs`](../../crates/flowy-agent/src/handle/work_events/inbox.rs) | 已有「异步事件 → 合并 → 宣告回合」流水线：按 `(worker_id, submission_id)` 合并，收件箱上限 32，宣告失败按 5 秒、30 秒、120 秒退避重试，之后由宿主直接发结果 |
| 开放目标续接 | [`goal_continuation.rs`](../../crates/flowy-agent/src/handle/work_events/goal_continuation.rs) | 用户请求未完成时，Router 收到 `[GoalContinuation]` 提示，列出已派发步骤及结果，再派下一步 |
| Router 受管计划写入 | [`managed_plan.rs`](../../crates/flowy-agent/src/handle/router/managed_plan.rs) | Router 可以在受管目录里写 Plan 文档，类型限 `md`、`txt`、`json` 等，单个不超过 256 KiB，不改动用户业务文件。这是 Agent 自己的规划草稿，**不是**本文的制作状态 |
| 待处理卡（消歧、审批） | `PendingCard` 与 `resume_planner` | 方案卡、候选选择卡可沿用 |
| 工具审批绑定版本、实例、目录与 nonce | [ToolProvider 规范](../architecture/router-work-and-tool-extension.md) | 授权票据沿用同类绑定思路 |

**已核对的空缺与落点：** 现有收件箱的事件源是 Worker。`WorkEvent` 带 `worker_id`，格式化时要找到子 Work 和 `QuestionResultRecord`，否则记成 `authoritative_state=removed`。媒体任务不是 Worker。按 D12，新增持久化的 `[ProductionWake]`，不复用这条查找。`schedule_router_inbox_flush` 在 Router 忙碌或停在 `WaitingForUser` 时直接返回，所以唤醒只表示「空闲后再跑一个回合」。

`flowy-agent-store` 的 `work_queue` 槽位少于 4，资源种类只有 `fs` 和 `browser`。媒体任务使用应用数据目录里的创作库，不写入该表。

`flowy-auth` 的 HTTP 客户端是阻塞式的。轮询线程不能跑在 GPUI 主线程上，也不能在 Tokio 工作线程里直接阻塞。正式实现放在 `flowy-media-gateway`：`flowy-auth` 只提供已登录的阻塞请求入口，任务状态不放进认证 crate。

### 2.1 会话与目录

写作和制作共用一条项目会话，工作目录就是作品目录：

1. 用户从任务入口提出创作时，宿主先建作品目录，再调用 `create_router_project_session`。Router 自己不锁这个目录，Worker 继承它，提示模式为 `ProjectWorkspace`。
2. 用户当时若停在 Home 沙箱，宿主把尚未发送的草稿挪到新的项目会话再提交。不修改 Home 会话的来源，也不调用 `continue_legacy_in_new_chat`。
3. 作品正文用文件工具写在该目录。不调用 `publish_file`。`.md` 虽在 `EXEMPT_NO_VERIFIER_V0_EXTENSIONS` 中，那条豁免只覆盖交付路径。
4. 资料库和创作页打开的是这条已经绑定的项目会话。同一作品可以再显式新建第二条项目会话；两条同时写时，后一条在目录写租约上排队。
5. `batch_submit` 成功持久化后，Worker 回合结束。轮询、下载、对账不持有目录写租约，所以用户这时可以保存稿件。
6. 用户保存与 Agent 写入用同一目录租约，或用 `base_hash` 对 WAL 做比较。哈希不符就拒绝并返回最新内容。

~~~mermaid
sequenceDiagram
    autonumber
    actor User
    participant Host
    participant Router
    participant Worker
    participant Gateway
    User->>Host: 在任务里提出创作
    Host->>Host: 创建作品目录
    Host->>Router: create_router_project_session
    Router->>Worker: 派发写作或制作
    Worker->>Host: 文件工具只写作品目录
    Note over Host: 不调用 publish_file
    Worker->>Gateway: batch_submit 后回合结束
    Gateway-->>Host: 轮询在租约之外完成
    Host->>Router: 空闲时投递 ProductionWake
    Router->>Worker: 读取 plan_status 再派下一步
~~~

## 3. 数据模型

制作状态是**宿主拥有的结构化数据**，放在应用数据目录的作品库里，Agent 只能通过工具修改，不能直接写文件。与小说、剧本文本（真源在作品目录）分开。

### 3.1 实体

| 实体 | 关键字段 | 说明 |
| --- | --- | --- |
| `Plan` | `id`、`opus_id`、`objective`、`scope`（集或场次 id 列表）、`spec`（画幅、清晰度、语言、模型）、`autonomy`、`budget`、`status`、`revision`、`owner_session_id` | 一次制作目标。一个作品同一时刻只允许一个进行中的 Plan |
| `Clip` | `id`（`clp-…`）、`scene_id`、`order`、`source_range`、`join`（`A`/`B`/`C`）、`prompt`（带版本）、`inputs`、`model`、`params`、`state`、`attempts`、`keyframe_asset_id`、`adopted_asset_id`、`stale_reason` | 一条视频片段。首帧另有图片任务：衔接 A 取上一段出点帧，衔接 B、C 先生关键帧。视频任务在首帧采用前不能提交 |
| `Batch` | `id`、`plan_id`、`clip_ids`、`ticket_id`、`reserved_credits`、`status` | 一次授权对应的一批任务，是唤醒的最小单位 |
| `GenerationTask` | `id`、`clip_id`（可空，定妆和布局图挂在作品上）、`request_id`、`gateway_task_id`（仅视频）、`kind`（`image_sync` 或 `video`）、`model`、`frozen_request`、`state`、`content_hash`、`credits_estimated`、`credits_consumed`、`error_code`、时间戳 | 一次网关调用。图片没有任务 id。请求快照在提交时冻结，但参考图只冻结本地内容哈希，提交时重新预签名 |
| `Ticket` | `id`、`plan_id`、`plan_revision`、`clip_hash`、`cap_credits`、`expires_at`、`consumed` | 用户授权凭据，见第 8 节 |
| `Asset` | `id`、`kind`、`content_hash`、`path`、`origin_task_id`、`adopted` | 候选与已采用的素材，已采用的复制到作品目录的素材目录 |
| `OutboxEvent` | `id`、`plan_id`、`kind`、`payload`、`delivered_at` | 待投递的唤醒事件，见第 6 节 |

### 3.2 阶段是派生值

`Plan` 的阶段不单独存储，而是由事实推出，避免与片段状态不同步：

| 阶段 | 判定 |
| --- | --- |
| 立项 | 有 Plan，没有任何片段 |
| 设定 | 主角没有已采用的定妆板，或场次地点没有已采用的布局锚定图 |
| 分镜 | 片段已规划，尚无任一已授权批次 |
| 生成 | 存在运行中的任务或待提交的就绪片段 |
| 审片 | 所有片段都已生成，存在未采用的片段 |
| 合成 | 所有片段已采用，尚无成片 |
| 交付 | 成片已导出并入库 |

另有 `paused`（预算、策略或用户暂停）和 `cancelled` 两个显式状态。

## 4. 片段状态机

~~~mermaid
stateDiagram-v2
    [*] --> planned
    planned --> ready: 预检通过
    planned --> blocked: 预检失败
    blocked --> planned: 修改后重新预检
    ready --> awaiting_approval: 纳入批次
    awaiting_approval --> submitting: 票据有效
    awaiting_approval --> ready: 拒绝或票据失效
    submitting --> generating: 网关返回任务 id
    submitting --> submit_unknown: 提交中崩溃或退出
    submitting --> failed: 重试用尽或内容安全拒绝
    submit_unknown --> submitting: 用户确认重提
    submit_unknown --> ready: 用户放弃
    generating --> generated: 成功并已入库
    generating --> failed: 失败、过期或取消
    generated --> adopted: 审片通过
    generated --> rejected: 审片不通过
    rejected --> ready: 重做
    failed --> ready: 允许重试
    failed --> blocked: 策略类失败
    adopted --> stale: 上游内容变化
    stale --> planned: 重新规划
    stale --> adopted: 用户确认保留
~~~

### 4.1 转移与守卫

| 转移 | 触发者 | 守卫 | 动作 |
| --- | --- | --- | --- |
| planned → ready | `clip_preflight`（程序） | 提示词长度合规、参考素材存在且可用、模型能力满足（时长、画幅、参考数量、首尾帧与参考不混用）、剧本校验无错误级问题 | 写入预检报告 |
| ready → awaiting_approval | `batch_propose` | 总估算不超过计划上限与账户余额 | 生成方案卡，预占估算额度 |
| awaiting_approval → submitting | `batch_submit` | 票据未过期、未被消耗、`plan_revision` 与片段哈希一致；定妆板和本场布局图已采用；衔接 A 的上一段出点帧已抽出，或衔接 B、C 的关键帧已采用 | 冻结请求快照，参考图记录本地哈希，生成 `request_id` |
| submitting → generating | 宿主 | 网关返回任务 id | 持久化 `gateway_task_id` |
| submitting → submit_unknown | 宿主 | 提交过程中应用退出或崩溃，重启后无法确认网关是否已受理 | 暂停该片段并提示用户确认；网络类错误按第 5.1 节有限重试，用尽后进入 `failed` |
| generating → generated | 宿主 | 状态成功、结果地址通过域名校验、下载并按内容哈希入库完成 | 记录实际积分，释放预占差额 |
| generated → adopted | `clip_adopt` | 候选存在；用户在工具审批里确认。`clip_inspect` 的结论只是建议，不能代替这次确认 | 复制到作品目录，写入引用 |
| failed → ready | `clip_retry` | `attempts < 2`，且剩余额度足够 | `attempts` 加一，创建新 `request_id` |
| adopted → stale | 宿主 | 剧本范围、设定集条目或风格的内容哈希变化 | 记录原因，**不**自动重新生成 |

### 4.2 同步生图

定妆板、布局锚定图和关键帧走 `kind = image_sync`：

| 本地状态 | 含义 |
| --- | --- |
| `submitting` | 请求已发出，响应尚未落盘 |
| `submit_unknown` | 进程在响应前退出。恢复时不自动再请求，请用户确认 |
| `stored` | 响应里的图片已按内容哈希写入应用数据目录 |
| `failed` | 不可重试的拒绝，或有限重试用尽 |

图片请求没有网关任务 id，不能用第 4.3 节的状态码 1 至 6。可重试分类与视频创建相同，见 D17。采用后把字节复制到作品目录的 `素材/`，设定集 `references` 记相对路径。

关键帧与视频的顺序：

| 衔接 | 首帧 | 提交 |
| --- | --- | --- |
| A 同机位续拍 | 上一段已采用视频里抽出的出点帧 | 串行。上一段未采用时不能提交 |
| B 换机位且要继承上一段状态 | 上一段出点帧加布局图，先生关键帧并采用 | 串行。关键帧未采用时不能提交视频 |
| C 独立机位或跨场 | 本镜关键帧，依据定妆板和布局图 | 本批关键帧都采用后，视频可以并发 |

MVP 的三场短剧默认按衔接 C 规划。提示词要求画面不要生成对白声，对白留到成片字幕。模型若仍然说话，验收不要求口型对齐。

### 4.3 视频任务与网关状态

网关的任务状态码（已核实，来自旧栈 `nomifun-cloud`）：1 排队、2 运行、3 已取消、4 成功、5 失败、6 过期。本地映射：

| 网关 | 本地 | 备注 |
| --- | --- | --- |
| 创建请求已发出，无响应 | `submitting` | 崩溃时留在该状态 → 恢复时转 `submit_unknown` |
| 1 | `queued` | |
| 2 | `running` | |
| 3 | `cancelled` | 终态 |
| 4 | `succeeded` → `downloading` → `stored` | 下载与入库可恢复、可重复，按内容哈希幂等 |
| 5 | `failed` | 保存失败原因 |
| 6 | `expired` | 终态，可重做；是否退款待网关确认 |

## 5. 提交、轮询与恢复

### 5.1 提交

1. 请求快照冻结后才提交，之后修改提示词不会影响已提交任务。
2. 创建请求带本地 `request_id`，用于本地去重与对账。网关是否支持幂等去重未知，按决策 D7 不依赖它。
3. 按 D17 沿用旧栈 `is_retryable_video_upstream_err`：429、500、502、503、504、超时、空响应体最多尝试 4 次，间隔 1 秒、2 秒、4 秒。内容安全拒绝不重试，包括网关把安全拒绝包在 502 里的情况。无幂等保证时，进程内重试仍可能重复建单，记入观察指标，不作为 AC-06 失败。
4. 图片创建使用同一分类。两类请求在响应落盘前进程退出，都进入 `submit_unknown`，恢复时不自动再请求。

### 5.2 轮询

- 按决策 D7 沿用旧栈：固定间隔 5 秒，默认总超时 1200 秒（可配置，下限 30 秒）。超时按失败处理，记录网关任务 id，不自动取消上游任务。状态变化（排队、运行）或距上次回报超过 30 秒时，向界面回报进度。
- 取消调用网关的取消接口，返回成功才算已取消；取消与成功竞态时以网关终态为准，已成功的结果入库后可丢弃。

### 5.3 启动对账

应用启动时：

| 发现的状态 | 处理 |
| --- | --- |
| 图片或视频 `submitting` | 转 `submit_unknown`，通知用户确认。没有落盘的网关任务 id 时，不自动重提 |
| 视频 `queued` / `running` | 按持久化的 `gateway_task_id` 继续轮询。任务状态由网关保存，不需要序列化供应商句柄 |
| 视频 `succeeded` 未下载 | 继续下载 |
| `downloading` | 重新下载；已存在且哈希一致则跳过 |
| 已入库但片段或设定集未回写 | 补写，不重复登记 |

轮询、下载、对账都在宿主后台执行，不占 Worker，不持有目录写租约。阻塞式 HTTP 放在专用线程或 `spawn_blocking`，不进 GPUI 主线程，也不在 Tokio 工作线程里直接阻塞。

### 5.4 并发

默认全局并发 10、同一模型并发 3，这是旧栈的默认值，是否适合 flowy 网关待确认。遇到 429 按指数退避，并降低该模型并发。

## 6. 唤醒：任务完成后怎么叫醒 Agent

### 6.1 事件

| 事件 | 触发 | 唤醒目的 |
| --- | --- | --- |
| `BatchSettled` | 批次内所有任务到达终态 | 审片、采用、重做或进入下一阶段 |
| `NeedsAttention` | 任务因策略原因失败、连续失败、`submit_unknown`、过期 | 让 Agent 改写提示词或询问用户 |
| `BudgetExhausted` | 余额或计划上限不足 | 通知用户充值或调整，不自动继续 |
| `StaleDetected` | 采用的片段上游被修改 | 提议重新规划，不自动生成 |
| `AssembleDone` | 成片导出并入库 | 交付说明 |

事件体积小，只带 `plan_id`、事件类型和几个计数，详情由 `plan_status` 工具读取。

### 6.2 投递：事务性发件箱

状态变化和 `OutboxEvent` 在**同一个事务**里写入。投递器按事件 id 去重，Router 回合提交后才标记已投递；应用重启时重放未确认的事件。保证至少一次投递，消费端按事件 id 幂等。

### 6.3 如何接进 Router

按 D12，只做一条路径。原稿的方案 A、B、C 不再作为选型：方案 A 要回读一个不存在的 Worker 结果，方案 B 覆盖不了长任务，方案 C 的跟进队列不承载媒体事件。

1. 状态变化和 `OutboxEvent` 在同一个事务里写入创作库。
2. 投递器在 Router 空闲、没有 `WaitingForUser`、也没有未消化的用户跟进时，把一条未投递事件格式化成 `[ProductionWake]`。载荷只有 `event_id`、`plan_id`、事件种类和几个计数。
3. 回合提交成功后按 `event_id` 标记已投递。失败则保持未投递。同一 `event_id` 重复出现时，Router 侧直接忽略。
4. 一次回合只带一条唤醒。其余留在发件箱，不写入现有内存收件箱，因此不受 32 条丢弃的影响。
5. 没有会话在线时不投递。下次打开该作品，界面按计划状态画卡片，并按用户的通知设置发桌面通知。

`media_run_wait` 仍可在 Worker 内最多等 30 秒，供刚刚提交后的短查询。它不能被循环调用到占住目录租约；工具实现在等待期间释放写租约，超时返回当前状态，由发件箱负责后续唤醒。

跟进队列上限 16，只用于用户自己的后续输入，不承载媒体完成事件。

### 6.4 防失控

- 每个 Plan 每小时自动续接不超过固定次数（初始建议 20）。
- 单片段自动重试不超过 2 次。
- 必须停下询问的条件：预算不足；策略类失败；同一批次连续三个任务失败；`submit_unknown`；`stale`；需要用户在候选中做选择；风格或角色外观的重大决定。

## 7. 自主程度与检查点

每个 Plan 有 `autonomy`：

| 取值 | 行为 |
| --- | --- |
| `guided`（默认） | 检查点必须用户确认：定妆板与布局图、关键帧、片段表加预算、每条成片采用、导出前 |
| `auto` | 可以连续写提示词和提出下一批，但仍须用户确认采用和导出。第 6.4 节的停止条件照样停下 |

用户可随时在对话中切换。`auto` 不能绕过预算上限、授权票据，也不能自己把候选标成采用。

## 8. 预算与授权

### 8.1 方案卡

`batch_propose` 生成方案说明，内容：片段数、衔接类型、各模型、估算积分区间、预计耗时、尚未采用的定妆或关键帧。用户确认走现有工具预执行审批，通过后生成票据。进度、候选和预算暂停由宿主按计划状态绘制，不新增 `PendingCard` 种类。

### 8.2 票据

票据绑定 `plan_id`、`plan_revision`、所含片段的内容哈希、额度上限和有效期。**所含片段的提示词、参数、参考任一改变，未消耗的票据立即失效**，需要重新出方案卡。这与现有工具审批「改参数即作废」的做法一致。

### 8.3 记账

1. 提交前：读取账户余额，余额低于本批估算上限则不提交。
2. 提交时：预占估算额度。
3. 终态时：以任务返回的实际消耗结算，释放差额。
4. 估算与实际偏差超过阈值（初始 30%）时记录日志，用于校准成本模型。
5. 额度不足：计划转 `paused`，片段保持 `ready`，界面提示充值或缩减范围。本地预占不会锁住网关余额。

余额与任务消耗的网关接口已在 [`credits_api.rs`](../../crates/flowy-auth/src/credits_api.rs) 和现有的 [回合用量同步](../../crates/flowy-app/src/app/runtime/cloud_sync/turn_usage_sync.rs) 中有先例，媒体任务消耗按作品聚合需要本地记账。

## 9. 过期检测

片段记录它依赖的三类内容的哈希：剧本范围（见格式 RFC 的 `source_range`）、在场角色与地点的设定集条目、风格条目。任一变化：

- 未提交的片段回到 `planned`，需重新预检。
- 已采用的片段标记 `stale`，保留素材；成片前必须由用户或 Agent 逐个确认「保留」或「重新规划」。
- 绝不因为过期而自动重新生成。

## 10. Agent 工具面

注册在创作 `ToolProvider` 下，只挂载在完整权限的 Worker 上，延迟暴露：

| 工具 | 作用 | 备注 |
| --- | --- | --- |
| `plan_create`、`plan_status`、`plan_update_scope` | 立项、读取紧凑状态、调整范围 | `plan_status` 返回计数与需要关注的列表，不返回全部片段 |
| `clip_plan`、`clip_update`、`clip_preflight` | 批量规划、改提示词与参数、预检 | 修改带 `expected_revision`，防止并发会话互相覆盖 |
| `batch_propose`、`batch_submit` | 出方案卡、提交 | `batch_submit` 走预执行审批，携带票据 |
| `media_run_status`、`media_run_wait`、`media_run_cancel` | 查询、短等待、取消 | 等待上限 30 秒 |
| `clip_inspect`、`clip_adopt`、`clip_reject`、`clip_retry` | 审片与处置 | `clip_inspect` 只写建议。`clip_adopt` 必须经过用户确认，`auto` 也不能跳过 |
| `assemble_propose`、`assemble_run` | 合成与导出 | 见成本与合规文档中的标识步骤 |

多个会话绑定同一作品时，所有修改以 `expected_revision` 乐观并发；同一片段的重复提交由 `request_id` 与片段状态共同拒绝。

## 11. 失败分类与处置

| 来源 | 本地处置 |
| --- | --- |
| 积分不足 | 计划 `paused`，卡片引导充值 |
| 版权限制、含真人的输入图、内容安全 | 片段 `blocked`，Agent 最多自动改写提示词或替换参考一次，仍失败则询问用户 |
| 429、5xx、网络波动（轮询阶段） | 退避后继续轮询，不改变片段状态 |
| 创建阶段的可重试错误 | 按旧栈有限重试，用尽后片段 `failed`，原因展示给用户 |
| 任务过期 | 片段 `failed`，可重试；计入尝试次数 |
| 下载失败 | 重试下载，**不重新提交生成** |
| 磁盘不足 | 计划 `paused`，提示清理 |

网关错误文本的分类规则可以直接参考旧栈 `nomifun-cloud` 的错误归类实现。

## 12. 可观测性

- 日志目标 `flowy.production`，记录状态转移、任务 id、耗时和错误码，**不记录提示词和剧本正文**。
- 遥测只上报计数、耗时、错误码类别、积分消耗，遵守现有遥测允许列表机制。

## 13. 开放问题

已经关闭、按正文执行：项目会话绑定、`[ProductionWake]`、同步生图、采用必须由用户确认、创作库与交付库分离、`.mp4` 走显式交付核验、用户保存与目录租约的关系（见第 2.1 节）。宿主唤醒不是文件写入，不进入写后验核。

仍须在实现中观察，不阻塞开工：

1. 网关创建任务是否支持幂等键，或可按 `request_id` 查询。D17 不依赖它。
2. 任务过期（状态 6）是否退款，结果地址有效期多长。
3. 取消后是否退积分。
4. 单账号并发上限。先用旧栈默认：全局 10、同一模型 3，遇到 429 再降低。
5. 参考图公网地址的保留期。客户端每次提交都重新上传本地字节。
6. 「最多两轮自动修复」和「150K 历史压缩」仍未接线。MVP 的续写靠摘要上限标记，不做自动重做。

## 14. 验收用例

| 编号 | 场景 | 期望 |
| --- | --- | --- |
| TC-P-01 | 图片或视频请求发出后、响应前强制退出 | 重启后为 `submit_unknown`，不自动重提 |
| TC-P-02 | 视频任务运行中退出，重启 | 按 `gateway_task_id` 继续轮询并完成，不重复建单 |
| TC-P-03 | 任务成功、下载中退出 | 重启后继续下载，素材只登记一次 |
| TC-P-04 | 余额不足 | 不提交；计划 `paused`；充值后可继续 |
| TC-P-05 | 方案展示后修改某片段提示词 | 票据失效，需重新授权 |
| TC-P-06 | 同一 `event_id` 重复投递 | 只触发一次 Router 回合 |
| TC-P-07 | 无会话在线时批次完成 | 事件留在发件箱；再次打开作品时出现计划卡片 |
| TC-P-08 | 两个会话同时修改同一片段 | 后到者因 `expected_revision` 失配被拒，或在目录租约上排队 |
| TC-P-09 | 修改已采用片段对应的对白 | 片段 `stale`，成片被拦下直到确认 |
| TC-P-10 | 内容安全类失败，含包在 502 里的安全拒绝 | 不重试同一载荷；最多自动改写一次后询问用户 |
| TC-P-11 | `auto` 模式连续三个任务失败 | 停止并询问 |
| TC-P-12 | 关键帧、定妆板或布局图未采用时提交视频 | 被拒绝 |
| TC-P-13 | 创建请求遇到可重试的 502，以及包着安全拒绝的 502 | 前者最多 4 次并指数退避；后者不重试 |
| TC-P-14 | `auto` 模式调用 `clip_adopt` | 没有用户确认时拒绝 |
| TC-P-15 | 视频批次已提交后用户保存剧本 | 保存不等待轮询；轮询不持有目录写租约 |
