# 定时任务绑定对话 · 技术方案

> **状态**：✅ 核心功能、UI 收尾与隔离真机 Dark/Light 双主题 E2E 视觉复核均已通过，PR #641 与 Phase B2 精简收口 PR #645 已合入主干。已完成：数据层与迁移、结构化 `AutomationResultMetadata` 与冷重建保真、独立运行与结果写回（含最近 3 条完整上下文与更早摘要裁剪）、fail-closed 重试与启动期 `Interrupted` 补投递（TC-16）、对话内默认折叠结果卡与失败态一键重试（TC-05/08）、对话顶部 `⏰ N` 状态点与运行中取消、基于 `NotificationInbox` 的侧栏未读角标与通知直跳对话、归档暂停计数撤销条（TC-13）与删除确认（TC-15）、全局页按对话分组（TC-18）。创建确认用“待确认 + 列表内确认”代替了消息流卡片（TC-01/03 与原设计不同）；V6 外发通道已明确不做（后续由移动 App 承接）。
> **适用工作区**：Flowy 1.8 GPUI，`flowy-automation` / `flowy-studio` / `flowy-agent`。
> **核心原则**：定时任务属于创建它的对话，生命周期跟随对话；运行是不带对话历史的独立 agent 运行，结果在结束后整块写回原对话；运行中的状态只在任务列表展示。

## 1. 背景与核心痛点

### 1.1 业务背景

用户在对话里让 agent 创建定时任务，例如“每个工作日 09:00 汇总昨天的数据”。任务绑定在这个对话上，用户在对话里能看到任务列表、运行状态和每次的结果，也能追问结果。全局自动化页保留，作为集中管理入口，不是主入口。

### 1.2 现状与差异

下表按 `flowy-automation` 当前源码核对（`model.rs`、`executor.rs`、`service.rs`、`worker.rs`、`store.rs`）。

| 编号 | 现状（源码事实） | 与已确认规则的差异 |
| --- | --- | --- |
| P1 | `Action::AgentTask` 在所属对话的 Router 下派发一个 Worker（`executor.rs` 文档注释） | 目标是独立 agent 运行，不读对话历史，只用任务自己的 prompt |
| P2 | `RunReport` 只有 `work_id` 和 `outcome`，没有结果正文 | 结果需要被保存，并整块写回对话 |
| P3 | 对话“自己宣布结果”，worker 不构造通知 | 目标是运行结束后由宿主统一写回一条带来源标记的消息 |
| P4 | `Automation` 有 `enabled`，没有暂停原因 | 归档暂停与用户手动暂停必须区分，取消归档只恢复前者 |
| P5 | `start_due` 对错过的触发只补一次：多次错过合并成一次运行 | 已确认：错过的触发不补跑，只记一条“已错过” |
| P6 | `RunStatus` 只有 `Running / Succeeded / Failed / Interrupted / Cancelled` | 需要“已跳过”“已错过”两个状态 |
| P7 | `Access` 为 `Read / Write`，创建时没有确认快照 | 需要保存确认快照，prompt 或能力变化后重新确认 |
| P8 | `delete_conversation` 已存在，按 `conversation_id` 逐个删除并取消运行 | 基本符合：界面里唯一的删除入口已调用它（§3.9 V6），缺确认框里的任务数 |
| P9 | 全局自动化页 `automation_manager`（`flowy-studio/src/automation_page.rs`）与空态欢迎画布（`flowy-studio/src/automation.rs`）已存在 | 保留，增加“跳转到对话”；对话内增加入口和列表 |
| P10 | `RunStatus::Interrupted` 已存在，文档注释写明“不重试” | 符合已确认规则，沿用 |

### 1.3 能力对比矩阵

| 能力 | 现状 | 本方案目标 |
| --- | --- | --- |
| 运行方式 | 在原对话 Router 下派发 Worker | 独立 agent 运行，不带对话历史 |
| 结果归宿 | 对话自己宣布 | 结束后整块写回原对话，带来源标记 |
| 运行中展示 | 无约定 | 只在任务列表显示“运行中”，对话不推送 |
| 创建权限 | 仅 `Access` 字段 | 确认快照，改动后重新确认 |
| 对话归档 | 无规则 | 暂停，取消归档后恢复 |
| 错过触发 | 合并补跑一次 | 不补跑，记“已错过” |
| 同任务重叠 | 未记录 | 跳过并记“已跳过” |
| 对话内展示 | 无 | 创建卡片、顶部入口、任务列表、折叠结果消息 |

## 2. 方案全景与架构设计

### 2.1 端到端拓扑

~~~mermaid
flowchart LR
    subgraph UI["原生界面 flowy-studio"]
        Card["创建确认卡片"]
        Entry["对话顶部入口 + 任务列表"]
        Msg["折叠的定时结果消息"]
        Page["全局自动化页"]
    end
    subgraph Host["宿主 flowy-app / flowy-agent"]
        Svc["AutomationService · flowy-app"]
        Worker["Worker 调度 · flowy-automation"]
        Deliver["AgentRunExecutor / deliver_run · flowy-agent"]
    end
    subgraph Run["独立运行"]
        Agent["独立 agent<br/>只读任务 prompt"]
    end
    Store[("AutomationStore<br/>SQLite")]
    Chat["原对话会话"]

    Card --> Svc
    Entry --> Svc
    Page --> Svc
    Svc --> Store
    Svc --> Worker
    Worker --> Agent
    Agent --> Worker
    Worker --> Store
    Worker --> Deliver
    Deliver --> Chat
    Chat --> Msg
    Store --> Entry
~~~

### 2.2 目标与非目标

**目标**
- 任务绑定对话，生命周期跟随对话（删除、归档）。
- 运行独立，不读对话历史，结果结束后整块写回。
- 对话内提供创建卡片、顶部入口、任务列表和折叠的结果消息。
- 按列表设计，一个对话可有多个任务。

**非目标**
- 不做“固定脚本”和“agent 按 prompt 做事”的任务类型拆分（见 D3，本期按 agent 运行统一处理）。
- 不补跑错过的触发。
- 不在对话里推送“运行中”进度。
- 不做同一对话内的并发排队。

### 2.3 架构不变量

1. 运行不读取对话历史，输入只有任务自己的 prompt 和创建时保存的背景摘要。
2. 运行结果只在运行结束后写回一次，写回是一条完整消息。
3. 对话不在场时，任务的权限以创建时确认的快照为准，不再逐次弹确认。
4. 对话被删除时，任务与运行记录一并删除。
5. 归档暂停的任务不会被手动暂停的任务混淆。

## 3. 核心设计与模块规范

### 3.1 数据模型

在现有 `Automation`、`Run` 上扩展，沿用 `model.rs` 的风格。以下为方向，字段名在实施时可调整。

~~~rust
/// 暂停原因。`None` 表示未暂停。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PausedReason {
    User,
    Archived,
}

/// 创建（或修改后重新确认）时保存的授权快照。
pub struct Grant {
    pub prompt_digest: String,
    pub access: Access,
    pub confirmed_at_ms: i64,
}

// Automation 新增
pub paused_reason: Option<PausedReason>,
pub grant: Option<Grant>,

// RunStatus 新增
Skipped,   // 上一次未结束，本次到点被跳过
Missed,    // 应用未运行期间错过，不补跑

// Run 新增
pub output: Option<String>,        // 运行结果正文
pub delivered_at_ms: Option<i64>,  // 写回对话的时间，None 表示尚未写回
~~~

`enabled` 与 `paused_reason` 的关系：`enabled = false` 时 `paused_reason` 必须有值；`enabled = true` 时必须为 `None`。

### 3.2 状态机

**任务状态**

| 状态 | enabled | paused_reason | 进入条件 | 退出 |
| --- | --- | --- | --- | --- |
| 启用 | true | None | 创建确认后；手动恢复；取消归档 | 手动暂停、对话归档、对话删除 |
| 手动暂停 | false | User | 用户暂停 | 用户恢复；取消归档不影响它 |
| 归档暂停 | false | Archived | 对话归档且任务原本启用 | 取消归档时恢复为启用 |
| 已删除 | — | — | 用户删除或对话删除 | 终态 |

对话归档时，手动暂停的任务保持 `User`，不改成 `Archived`。

**运行状态**

| 状态 | 含义 | 是否终态 |
| --- | --- | --- |
| `Running` | 独立 agent 运行中，只在任务列表展示 | 否 |
| `Succeeded` | 运行成功，结果待写回或已写回 | 是 |
| `Failed` | 失败，含超时 | 是 |
| `Cancelled` | 用户取消，或任务/对话被删除 | 是 |
| `Interrupted` | 应用关闭或崩溃时仍在运行，下次启动标记，不重试 | 是 |
| `Skipped` | 同一任务上次未结束，本次到点跳过 | 是 |
| `Missed` | 应用未运行期间错过，不补跑 | 是 |

### 3.3 运行与写回时序

~~~mermaid
sequenceDiagram
    autonumber
    participant W as Worker
    participant S as AutomationStore
    participant A as 独立 agent
    participant D as 结果投递器
    participant C as 原对话
    W->>S: 到点，claim 并写入 Running
    W->>A: 只传任务 prompt 与背景摘要
    A-->>W: 返回 output 与 outcome
    W->>S: 保存 Run 终态与 output
    W->>D: 请求写回
    alt 对话正在流式输出
        D->>D: 等当前轮结束
    end
    D->>C: 追加一条带来源标记的完整消息
    D->>S: 记录 delivered_at_ms
~~~

要点（按实际实现同步）：
- **触发去重 vs 宿主持久队列**：`flowy-automation` 的 `Worker::start_due` 若发现**同一任务**上次仍在运行，则本次记 `Skipped`；实际派发时（`AgentTask` 经 `dispatch_run` → `dispatch_work_from_router`，带 `automation-run-<run_id>` 标识）仍进入宿主 `AcceptanceQueue` 持久队列，受全局并发池上限与 `WorkspaceLockTable` 目录锁调度，在隔离的 Worker 上下文中运行（不读取原对话历史，不触发 Router `[WorkEventBatch]` 播报，并在 `submit.rs` 抑制常规单题写回）。
- 运行期间对话里不出现任何内容，只有任务列表显示“运行中”。
- 写回的消息按完成时间排序，卡片上同时写开始时间和耗时；待当前轮（如有）结束后由 `deliver_run` 整块写回原对话。
- 失败也写回一条失败消息，带重试按钮。

### 3.4 结果消息

消息内容分两部分，都在同一条消息里：
1. **展示层**：`⏰ 定时触发 · 任务名 · 开始时间 · 耗时 · 状态`，默认折叠，展开看完整输出；无变化的运行折成一行；失败高亮并带重试。
2. **折叠的任务内容**：产生这条结果所用的 prompt，供用户追问时对照。

用户追问时读到的是这条消息，所以能接上。这也是“两次操作”的含义：一次独立 agent 运行，一次写回对话。

**上下文控制**：后续对话进模型上下文时，定时结果只带最近几条或摘要，避免每天一条把历史撑长。具体条数在实施时定。

### 3.5 权限确认

1. 创建时，卡片展示最终 prompt、周期、`Access` 和会用到的能力，用户确认一次。
2. 确认时保存 `Grant`（prompt 摘要 + access）。
3. 之后定时运行按快照放行，不再弹确认。
4. 修改 prompt 或能力范围，`Grant` 失效，任务暂停并要求重新确认，确认前不运行。

### 3.6 对话生命周期

| 事件 | 行为 |
| --- | --- |
| 删除对话 | 先取消运行中的任务，再删除任务和运行记录。确认框写明“将同时删除 N 个定时任务” |
| 归档对话 | 启用的任务置为 `Archived` 暂停；确认框写明“将同时暂停 N 个定时任务” |
| 取消归档 | 只恢复 `Archived` 的任务，下一个正常周期开始执行，不补跑 |
| 归档期间错过的触发 | 不补跑 |

调度器取任务时，除任务自身启用状态外，也检查所属对话是否被归档，作为事件丢失时的兜底。

注意：对话数据不在 `flowy-automation` 的 SQLite 里，所以不能用外键 `ON DELETE CASCADE`。继续沿用 `AutomationService::delete_conversation` 这条应用层路径，并给它补测试，保证删除对话的所有入口都会调用。

### 3.7 界面

| 位置 | 内容 |
| --- | --- |
| 对话内创建卡片 | 一个任务一张卡片：任务名、人话周期、下次运行、将用到的能力、确认按钮 |
| 对话顶部入口 | `⏰ N`，没有任务时不显示 |
| 任务列表（popover 或抽屉） | 每行：任务名、周期、下次运行时间、运行中/最近状态、启停开关、更多菜单（立即运行、编辑、删除） |
| 结果消息 | 见 3.4 |
| 对话不在前台 | 未读角标或通知 |
| 全局自动化页 | 保留，按对话分组，增加“跳转到对话” |

### 3.8 与现有代码的落点

| 位置 | 改动 |
| --- | --- |
| `crates/flowy-automation/src/model.rs` | 增加 `PausedReason`、`Grant`、`Skipped`、`Missed`、`Run.output`、`Run.delivered_at_ms` |
| `crates/flowy-automation/src/store.rs` | `user_version` 由 2 升到 3，增加列并迁移旧数据（旧任务视为已确认，`paused_reason` 按 `enabled` 回填） |
| `crates/flowy-automation/src/executor.rs` & `crates/flowy-agent/src/handle/automation.rs` | `RunReport` 增加 `output`；在 `flowy-agent/src/handle/automation.rs` 实现独立运行的 `AgentRunExecutor`（`impl RunExecutor`）与结果投递 `deliver_run`（含“等当前轮结束再写回”），实际采用 `dispatch_run` → `dispatch_work_from_router` 进入宿主 `AcceptanceQueue` 持久队列并受并发池与目录锁调度，以隔离的 Worker 空历史上下文运行（`automation-run-*` 前缀抑制 Router 播报） |
| `crates/flowy-automation/src/worker.rs` | `start_due` 对错过的触发记 `Missed` 而不是补一次；同任务重叠记 `Skipped`；检查对话是否归档；启动时把遗留的 `Running` 标为 `Interrupted` |
| `crates/flowy-automation/src/service.rs` | `archive_conversation` / `unarchive_conversation`；`update` 在 prompt 或 access 变化时使 `Grant` 失效 |
| `crates/flowy-app/src/app/automation.rs` | 装配 `AutomationStore`、`Worker::start(..., agent.automation_executor(), ...)` 与 `AutomationService`，并在删除/归档对话与全局页交互时联动生命周期 |
| `crates/flowy-studio` | 对话内卡片、入口、任务列表、结果消息；全局自动化页（`automation_page.rs` + `automation.rs`）增加跳转 |
| `flowy-i18n` | 所有新增文案同时提供 `zh-CN` 与 `en-US` |

**实施前核实项**：已在 §3.9 核实，结论见下。`Reminder` 动作保持直接写回对话，不受独立运行影响。

### 3.9 阶段 0 核实结论（2026-11-30，只读源码，未改代码，未编译）

| 编号 | 核实项 | 源码事实 | 对方案的影响 |
| --- | --- | --- | --- |
| V1 | 对话归档入口 | 已有。`AgentHandle::set_session_archived`（`flowy-agent/src/handle/sessions.rs`）；界面入口是 `flowy-app/src/app/conversation_actions.rs` 的 `toggle_session_archived`，归档后 5 秒内可撤销（`undo_last_archive`）。会话忙时拒绝归档（含 Router 下有活动 Worker、有待处理跟进），返回 `notice.agent_busy` | 阶段 4 的归档规则保留。服务调用要挂在 `toggle_session_archived` 和 `undo_last_archive` 两处，且仅在归档成功后才暂停任务 |
| V2 | 独立运行能否复用 | `AgentTask` 现在经 `dispatch_run` → `dispatch_work_from_router` 新建一个 Worker 会话，该会话有自己的空历史，只带 `[Automation: 标题] prompt` 简报。已读到的派发代码里，没有把 Router 历史复制给 Worker 的逻辑（简报入队之后的代码未读，实施时再确认一次）。真正的差别在结果：Worker 结束后，Router 会触发 `[WorkEventBatch]` 播报，这是一轮读 Router 历史、由模型改写的调用 | 大概率不需要在 `flowy-agent-core` 新增接口。阶段 2 改为：保留 Worker 派发；对 `request_id` 以 `automation-run-` 开头的 Worker，不触发 Router 播报；由宿主取 Worker 最终文本写回。取文本可参考 `work_events.rs` 的 `last_assistant_text` 与 `extract_result_evidence` |
| V3 | 重叠与错过 | `store.due` 取 `enabled = 1 AND next_run_at_ms <= now`；`claim` 在事务里确认任务未变，把 `next_run_at_ms` 推到下一次，并写入 `Running` 的 Run。`start_due` 不检查同一任务是否已在运行，只有 `run_now` 会返回 `AlreadyRunning` | 现状下长运行加短周期会并发运行。`Skipped`：在 `start_due` 检查同任务 inflight，写一条 `Skipped` 的 Run 并推进下次时间。`Missed`：`due` 无法区分准点和错过，改用 `now - next_run_at_ms` 超过阈值判定。阈值建议 2 个 tick（60 秒），待定 |
| V4 | 存储迁移 | 没有迁移机制。`AutomationStore::open` 发现 `user_version` 不是当前版本且库非空时，把旧库改名为 `.bak-<时间>` 并新建空库 | 直接把 `SCHEMA_VERSION` 改成 3 会让用户现有任务全部消失（留在备份文件里）。阶段 1 必须写 v2 到 v3 的 `ALTER TABLE` 迁移，并让 `is_current_or_empty` 认得 v2。`AUTOMATION_COLUMNS`、`RUN_COLUMNS`、`save`/`write_run` 的占位符和 UPSERT 同步改 |
| V5 | 结果写回与追问 | `post_reminder` 只往 live 会话的 `projection.lines` 推一条 `ChatLine::Assistant` 并 `persist_index`，没有写入引擎的模型消息历史，也没找到向引擎追加消息的接口。`ChatLine` 没有“定时结果”变体 | TC-07（追问读到结果）按现有做法不能保证成立。需二选一：新增“向会话历史追加一条消息”的能力；或让 `query_work_status` 返回最近一次运行的 `output`（`conversation_automations` 已带 `last_run`）。折叠卡片需要给 `ChatLine` 新增变体（带 `serde(default)` 以兼容旧会话），并补齐界面与所有 `match`。“当前轮是否结束”可用 live 会话的 `status.is_busy()` |
| V6 | 删除对话入口 | 只有一个：`finish_conversation_delete` 在 `agent.delete_session` 成功后调用 `delete_conversation_automations`，`delete` 内部会取消运行中的 run。项目删除是否会连带删对话，未核实 | TC-15 的删除部分已满足。缺确认框里的任务数。注意顺序是先删对话、成功后才删任务 |
| V7 | 归档兜底 | `AgentRunExecutor::is_ready` 不看归档状态。若改成归档时返回 `false`，任务会一直处于到期状态，取消归档后立刻补跑，违反“不补跑” | 兜底不用 `is_ready`。改为：归档时由服务把任务置为 `Archived` 暂停；应用启动时按已归档会话对账一次 |

**对分期的影响**：阶段 2 比预期小（大概率不动 `flowy-agent-core`），但多了两项：抑制 Router 播报，以及让追问能读到结果（V5）。阶段 1 多了真正的数据库迁移（V4）。

## 4. 关键决策与权衡矩阵

| 编号 | 决策点 | 选定方案 | 放弃的替代方案与理由 |
| --- | --- | --- | --- |
| D1 | 运行上下文 | **独立 agent 运行，不带对话历史** | ❌ 在原对话里续写：与用户正在进行的轮次争抢历史，流式输出会交错 |
| D2 | 结果归宿 | **结束后整块写回原对话** | ❌ 运行中逐步推送：用户看到半成品，且与用户当前输出交错 |
| D3 | 任务类型 | **统一按 agent 运行处理，本期不拆“固定脚本”类型** | ❌ 拆两种类型：权限与失败处理都要分两套，首版成本高 |
| D4 | 触发方式 | **准点直接触发，不排队** | ❌ 排队等对话空闲：9:00 的任务可能拖到 9:20，失去定时意义 |
| D5 | 同任务重叠 | **跳过并记“已跳过”** | ❌ 排队补跑：积压后连续触发 |
| D6 | 错过的触发 | **不补跑，记“已错过”** | ❌ 补跑一次（现状）：用户重新打开应用时突然多出一批结果 |
| D7 | 权限 | **创建时确认一次并保存快照** | ❌ 每次运行确认：用户不在场；❌ 完全不限制：prompt 被改后旧授权仍生效 |
| D8 | 改动后的权限 | **prompt 或能力变化后重新确认** | ❌ 沿用旧授权：授权套在新内容上（此条为建议，负责人未明确否决，实施前再确认一次） |
| D9 | 对话删除 | **任务与运行记录跟随删除** | ❌ 保留任务：任务指向不存在的对话 |
| D10 | 对话归档 | **暂停，取消归档后恢复；手动暂停的不恢复** | ❌ 继续运行：产生没人看的运行和消耗 |
| D11 | 级联实现 | **应用层 `delete_conversation`** | ❌ 外键 `ON DELETE CASCADE`：对话不在同一个 SQLite 库里，无法建外键 |
| D12 | 运行中展示 | **只在任务列表显示“运行中”** | ❌ 对话里放进度条：与“结束后才推送”冲突 |
| D13 | 应用异常退出 | **下次启动标 `Interrupted`，写一条失败消息，不自动重跑** | ❌ 自动重跑：可能重复产生副作用 |
| D14 | 结果进上下文 | **折叠展示，只带最近几条或摘要** | ❌ 全量进上下文：历史越来越长 |

## 5. 验收标准与验证矩阵

### 5.1 验收用例

| 编号 | 操作 | 预期 |
| --- | --- | --- |
| TC-01 | 在对话里让 agent 创建任务 | 对话出现创建卡片，显示 prompt、周期、能力；确认前任务不运行 |
| TC-02 | 确认任务 | 顶部出现 `⏰ 1`；任务列表显示任务、下次运行时间 |
| TC-03 | 一个对话创建 3 个任务 | 顶部显示 `⏰ 3`，列表 3 行，消息流 3 张卡片 |
| TC-04 | 任务到点 | 任务列表显示“运行中”；对话中没有任何新消息 |
| TC-05 | 运行成功 | 对话追加一条折叠消息，含任务名、开始时间、耗时、状态，展开可见完整输出和 prompt |
| TC-06 | 运行读取内容 | 运行输入中不含对话历史，只有任务 prompt 和背景摘要 |
| TC-07 | 用户追问某条定时结果 | 模型能读到该条结果 |
| TC-08 | 运行失败 | 写回高亮失败消息，带重试按钮；点击重试触发一次运行 |
| TC-09 | 同一任务上次未结束时再次到点 | 不启动新运行，记一条“已跳过” |
| TC-10 | 运行结束时用户正在流式输出 | 等当前轮结束后再整块写回，文字不交错 |
| TC-11 | 修改任务 prompt | 任务暂停，要求重新确认；确认前不运行 |
| TC-12 | 仅修改任务标题 | 不要求重新确认 |
| TC-13 | 归档对话（有 2 个启用、1 个手动暂停的任务） | 确认框写“将同时暂停 2 个定时任务”；两个任务变为归档暂停，手动暂停的保持 |
| TC-14 | 取消归档 | 仅恢复 2 个归档暂停的任务，手动暂停的仍暂停；不补跑归档期间的触发 |
| TC-15 | 删除对话 | 确认框写明任务数；运行中的任务先取消；任务和运行记录全部删除 |
| TC-16 | 应用在任务运行中被关闭，再启动 | 该运行标为 `Interrupted`，写回一条失败消息，不自动重跑 |
| TC-17 | 应用关闭期间错过触发，再启动 | 不补跑，列表中记“已错过” |
| TC-18 | 从全局自动化页点“跳转到对话” | 打开对应对话 |
| TC-19 | 旧版本数据库升级 | `user_version` 变为 3，旧任务可用，`paused_reason` 与 `enabled` 一致 |
| TC-20 | 中英文切换 | 新增文案在 `zh-CN` 与 `en-US` 下均有对应文本 |

### 5.2 验证梯子

按“只跑最小覆盖检查”的原则，从快到慢：

1. `cargo check -p flowy-automation --lib`
2. `cargo test -p flowy-automation -- --test-threads=1`（含迁移、状态机、重叠、错过、级联删除）
3. `cargo test -p flowy-agent -- --test-threads=1`（独立运行和结果写回涉及时）
4. `cargo check -p flowy-desktop`（跨 crate 签名核验）
5. `bun scripts/check-ui-contracts.mjs`（界面与 i18n）
6. 界面用 `.\scripts\dev-hotpatch.ps1` 热补丁验证 TC-01 至 TC-05、TC-13 至 TC-15
7. 提交 PR 前：`cargo fmt --all -- --check`、`cargo clippy ... --all-targets -- -D warnings`，改动公开结构体时同时覆盖 `flowy-studio` / `flowy-app` / `flowy-desktop`

不要并发运行多个 `cargo`。

### 5.3 建议分期

| 阶段 | 内容 | 依赖 |
| --- | --- | --- |
| 1 | 数据层：`PausedReason`、`Grant`、新状态、迁移、`Missed` 与 `Skipped` | 无 |
| 2 | 独立运行与结果写回（含等待当前轮结束） | 阶段 1，核实 3.8 第 3 项 |
| 3 | 对话内界面：卡片、入口、列表、结果消息 | 阶段 2 |
| 4 | 归档与删除联动，全局页跳转 | 阶段 1，核实 3.8 第 1 项 |

---

## 附录：讨论记录与历史归档 (Historical & Technical Reference Archive)

> **归档说明**：以下按时间顺序保留负责人在方案讨论中的原话，供追溯决策来源。正文中的规则以这些原话为准。

---

### A.1 展示形式

> 你觉得定时任务展示形式应该怎么样呢 我觉得应该绑定在对话上 但是应该怎么展示呢

### A.2 第一轮确认

> 1. 就是在原对话里跑 然后在原对话推送 2. 如果确认过的定时任务 权限不用限制 3. 对话被删时 定时任务跟随对话删除 4. 对 要按列表设计

### A.3 归档

> 归档是啥意思

> 归档了 也就不执行了

### A.4 排队与触发

> 定时任务 我理解 不应该排队 应该直接触发 你觉得呢

### A.5 运行是否读取历史

> 跑定时任务 不应该读取历史 只是执行脚本 并按照执行完成实践推送到对话就好  有问题嘛

### A.6 第二轮确认（取代 A.2 第 1 点的“在原对话里跑”）

> 1. 按你说的来 2. 是一次独立的agent运行 不带对话历史 3. 用户追问可以拿到结果，相当于做了两次操作 一次时独立定时任务agent 执行 另外一次 执行结束 推送到主对话框重 4. 可以按照你建议展示 5. 对 在任务列表要展示 运行中 结束后才推送过来结果 6. 可以

### A.7 讨论中提出、尚未明确确认的建议

以下由方案提出，负责人在 A.6 中回复“按你说的来”“可以”，但没有逐条点名。实施前建议再确认一次：

1. 修改 prompt 或能力范围后重新确认权限（D8）。
2. 应用异常退出后标 `Interrupted`，不自动重跑（D13）。
3. 错过的触发不补跑（D6）。注意这与现有 `start_due` 的行为不同。
4. 结果写回时若用户正在流式输出，等当前轮结束后再写回（TC-10）。
