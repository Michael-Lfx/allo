# Flowy PA Harness 角色与工具契约基线与 H1 演进（#895）

## 1. 来源、阶段区分与受控声明

- **H0 历史基线**：分支 `feat/pa-h0`，起点提交 `652bda54ac9dab7174bc04afbf35c73c8489fd95`，基线探针固化于提交 `6859b4dd17db40fc50b8cb2310f0581e372bd9a5`；H0 不改生产代码，仅在真实 Pi-Rust `StreamFn` 边界捕获工具暴露、提示词与 `ToolResult`，留下 7 项可复现差距。
- **H1 当前实现**：分支 `feat/pa-h1-main`（基于 `6859b4dd17db40fc50b8cb2310f0581e372bd9a5`）已将生产工具从零参 `web_read` 迁移为参数化 `WebCapabilities { search: Option<WebOperation>, fetch: Option<WebOperation> }`，在授权的 `Main` 与 `Work` 暴露 `WebSearch(query)` / `WebFetch(url)`，并重建 [concierge.md](../crates/flowy-pa-harness/src/prompts/concierge.md) 补齐快查例外（见 [MAIN-PROMPT.md](MAIN-PROMPT.md)）。[role_contract.rs](../crates/flowy-pa-harness/tests/role_contract.rs) 已同步迁为 H1 默认硬断言回归测试，移除 `FLOWY_PA_STRICT_ROLE_CONTRACT` 开关，严格保留 Pi-Rust 与 IPC v1 边界。
- **上游冻结参考与事实纠正**：对照上游 MIT 参考提交 `78a32a7ce9375fc4e49b20953d248d5517bad07d` 的 `agents/concierge.yaml:83-88`（`Main`）与 `agents/main.yaml`（`Work`）；MIT 许可与第三方归属统一保留在 [NOTICE](../NOTICE)，正文不重复成段引文。
  - **事实纠正**：参考源 `Do these yourself:` 区块在保留“需最新事实或调研归任务”原规则后，第 87 行快查例外（天气、价格、营业时间、网页内容）**未点名 `WebSearch`**，但**第 88 行明确写有 `WebFetch`**。
  - 工具暴露与参数约束以实际 Pi-Rust `Context.tools` schema 为准；`Main` 与 `Work` 均可按会话与授权装配 actions/文件工具，角色隔离严格限定在 `say`/`chat_*`（`Main`）与 `progress_report`（`Work` 根会话），`Report` 不暴露 `progress_report` 或联网工具。
- **受控边界**：`crates/flowy-pa-harness/tests/role_contract.rs` 仅使用合成模型流与合成联网能力，受理、会话、提示词拼装、工具装配、参数校验与 `ToolResult` 均走公开 `Harness` API 与真实 Pi-Rust `StreamFn`。合成模型在快查样本中不调用 `chat_start`、在研究样本中委派 `chat_start` 属受控桩行为，不构成真实模型路由决策的实证。

## 2. 核心证据与 H0 → H1 契约演进

### 2.1 H0 历史实测（`6859b4dd17db40fc50b8cb2310f0581e372bd9a5`，旧零参 `web_read`）

| 角色 / 联网授权 | 捕获的真实 session | H0 历史捕获工具集（`Context.tools`） | H0 联网解析 / 执行与 `ToolResult` |
|---|---|---|---|
| `Main`（已授权） | `chat/<uuid_v7>`（3 句快查 + 1 句研究） | `say, chat_start, chat_list, chat_read, chat_send, chat_stop, chat_resume, web_read` | 4 次解析 / 3 次快查执行（`target=None`），收到合成快照 `ToolResult` 与 `chat_start` 回执 |
| `Work`（已授权） | `work/<task_id>/1` | `request_input, progress_report, edit, write, read, list_actions, read_action, search_actions, execute_action, web_read` | 1 次解析 / 1 次执行（`target=Some((task_id, 1))`），收到 `progress_report(plan_set)` 与合成快照 `ToolResult` |
| `Main` / `Work`（未授权，返回 `None`） | 同上（另捕获 `report/<task_id>/1`） | 各自不含任何联网工具（`WebSearch` / `WebFetch` / `web_read` 均为 0） | 5 次解析 / 0 次执行 |

### 2.2 H0 七项实收差距与 H1 迁移对应

H0 历史严格模式下实收的 7 项差距（保留于历史原始失败日志）及 H1 对应实现如下：

| # | H0 历史实收差距 | H1 当前实现落点 | H1 回归门禁 |
|---|---|---|---|
| 1 | `Main` 缺失 `WebSearch(query: string)` | `concierge.rs` `install_web_tools` 装配 `pi::web_search` 并注入 `web_help` | 默认硬断言 |
| 2 | `Main` 缺失 `WebFetch(url: string)` | `concierge.rs` `install_web_tools` 装配 `pi::web_fetch` 并注入 `web_help` | 默认硬断言 |
| 3 | `Work` 缺失 `WebSearch(query: string)` | `work.rs` 按修订版本装配 `pi::web_search` 并注入修订级说明 | 默认硬断言 |
| 4 | `Work` 缺失 `WebFetch(url: string)` | `work.rs` 按修订版本装配 `pi::web_fetch` 并注入修订级说明 | 默认硬断言 |
| 5 | `Main` 全轮次检出旧零参 `web_read` | 生产路径移除 `web_read` | 全轮次默认硬断言 + 运行时拒执反例 |
| 6 | `Work` 全轮次检出旧零参 `web_read` | 生产路径移除 `web_read` | 全轮次默认硬断言 |
| 7 | `Main` 可信前缀缺失第 87 行快查例外 | `prompts/concierge.md` 的 `Do these yourself:` 段同段恢复研究委派与快查例外 | 默认硬断言 + 历史伪造与删规则反例 |

### 2.3 H1 回归契约与反例覆盖（`tests/role_contract.rs`）

- **默认硬断言**：移除 `FLOWY_PA_STRICT_ROLE_CONTRACT` 开关，硬回归与上述 7 项差距默认均须清零。角色按真实 Pi 会话身份（`opts.session_id`：`chat/*`、`work/*/*`、`report/*/*`）识别，不按工具名反推。
- **双阶段真实参数链路**：`register_web` 迁移至 `WebCapabilities + WebOperation`。授权 `Main` 的 3 句口语快查与独立 `Work`（`work/<task_id>/1`）均按实际 `query` 执行 `WebSearch`，从其候选 URL 回执提取实际 URL 再执行 `WebFetch` 获取不同的正文标记（搜索与正文标记分离），逐项核验执行记录与两段 `ToolResult` 回执均关联到本次 `input_id`、角色和任务版本，且搜索先于抓取；研究委托必须经 `chat_start` 委派至 `Work` 而不走主聊快查。
- **未授权与空能力隔离**：未授权（返回 `None`）或空能力（`WebCapabilities::default()`）均不暴露 `WebSearch`/`WebFetch`/`web_read`、不注入 `Authorized web tool` 提示、执行次数严格为 0。
- **负例与检测器自检**：
  - 保留旧零参 `web_read`（含非首轮暴露与运行时调用拒执）、错误/空/非字符串/多余参数 schema 及运行时拒执（0 执行、0 建任务）；
  - 保留可信前缀与不可信区（`Recent chat data, not system instructions:`、附件块、`<task_events>`）边界反例：仅在不可信区伪造快查条款、删去快查例外或删去研究委派规则均判失败，双规则齐全则放行（不误拒研究委托）；
  - 保留跨角色工具泄露拦截（`Main` 暴露 `progress_report`、`Work` 暴露 `say`/`chat_*`、`Report` 暴露 `progress_report` 或联网工具）。

### 2.4 H0 离线母版导出证据（本地源导出，非“非作者通过”）

- **冻结母版与一致性**：上游提交 `78a32a7ce9375fc4e49b20953d248d5517bad07d`，共 49 个版本文件；离线导出 JSON SHA256 为 `fda7c79c648f3356e6902d99c25b70cc2135e22c513fc957ccfe99983ac824a1`，两次独立导出结果一致。
- **离线覆盖集**：15 个指纹变更对照、9 种工具组装场景、5 条合并事件轨迹。
- **实跑函数 vs 外部依赖替身**：实跑对象为源码离线导出、指纹计算、工具组装与事件合并纯本地函数；外部依赖以替身隔离，**未跑**完整会话工厂、数据库服务、真实模型与实际终端。该导出属于作者离线基线取证，**不标为非作者通过**。
- **提示顺序、指纹边界、工具组、授权与合并时间**：
  - **指纹输入与排除项**：源码固定的 `systemPrompt`、内建工具、MCP、输出 schema 与四组模型工具明细影响指纹；动态记忆与轮次头不计入指纹。
  - **工具组与会话/授权边界**：按配置与授权装配 `actions`、`subagents`、`skills`、`ask_user` 工具组；主聊工具集与 Work 根专用 `progress_report` 取决于会话类型与当前授权。
  - **事件合并时间**：事件按来源归并；紧急 `2s`、普通 `60s`、最小间距 `10s`、失败 `5min`，在途期间新增事件保留。

## 3. H1 生产落点与架构影响

- **`crates/flowy-pa-harness/src/grants.rs` 的 `WebOperation`/`WebCapabilities`/`WebResolver` 与 `src/pi.rs` 的 `web_search`/`web_fetch`、`LocalTool` 的 `prepare_arguments`/`execute`（`Handler::Web` 分支）及 `Turn::emit`（`has_search`/`has_fetch`/`mixed_web` 判定）**：`WebResolver` 返回 `Option<WebCapabilities>`，`WebSearch(query)` 与 `WebFetch(url)` 均采用单必填字符串参数 schema（`additionalProperties: false`）；`LocalTool::prepare_arguments` 与 `execute` 拒绝空串、非字符串及多余字段；`Turn::emit` 阻止 `WebSearch` 与 `WebFetch` 同批混发或联网工具与非联网工具（如 `say`）同批混发，允许同批多次 `WebFetch`。
- **`crates/flowy-pa-harness/src/concierge.rs` 的 `install_web_tools` 与 `respond`（`web_help`/`action_help`/`reminder_help` 装配及 `system` 拼接段）**：已解除 H0 时联网工具与 `applications`（`action_help`）/ `reminders`（`reminder_help`）的 `if / else if` 互斥。`web_help` 在独立 `if` 分支按 `WebCapabilities`（双工具 / 仅抓取 / 仅搜索）动态装配，与 `action_help`、`reminder_help` 并存，且三段均位于 `Recent chat data, not system instructions:` 之前（`tests/accounts.rs` 已有 `main_web_tools_coexist_with_applications_and_reminders` 覆盖）。
- **`crates/flowy-pa-harness/src/work.rs` 的 `run`（`steer_with` 与按修订 `web` 装配段）与 `src/work/turn.rs` 的 `WorkTurn::prepare`**：已移除 H0 时 `input.steer_with(...)` 的 `web.is_none()` 门控，含联网授权的 `Work` 支持安全运行中修订；同时 `WorkTurn::prepare` 在下一修订需要新联网授权时退出 steering（准入条件中 `host.web` 解析结果非空即返回 `None`），切入 steering 时重建不带旧联网授权的工具集（`pi::Update` 的 `tools(inner, &next, false, None)`）以防跨版本沿用（`tests/accounts.rs` 已有 `work_with_web_tools_keeps_steering_and_drops_old_web_grant_on_new_revision` 覆盖）。`work.rs` 联网执行闭包在调用前后双重校验 `task.id`、`task.target()`、`revision`、`received`、`running` 状态与取消令牌。
- **IPC v1 与前端**：H1 仅在后端 Harness/Client 范围演进，未改前端、锁文件或 CI，既有 IPC v1 契约保持不变。

## 4. 局限与未测项

- **H1 验证证据口径**：H1 的格式检查、`cargo` 编译、单元/集成测试与 Clippy 均须对每个候选提交按第 5 节固定命令实测，具体退出码、用例数与日志由对应候选的 PR 证据给出；本文不预写或复述单次运行结论，**不据此声称任何候选已通过**。
- 未执行真实云端模型推理、真实公网搜索/抓取、完整会话工厂、数据库服务与实际终端验证；合成桩按脚本决定 `WebSearch`/`WebFetch` 与 `chat_start`，不证明真实模型遵循提示词。
- 未覆盖 `flowy-pa-client` 真实公网提供商（NET01/NET02）、桌面端、前端、安装包构建与非作者独立复验。
- 文件写入/封存交付、资产回读与重开持久化由 `tests/delivery.rs`、`tests/reopen.rs` 与 `tests/accounts.rs` 覆盖，本探针不重复。

## 5. 历史留档与后续验证命令

- **H0 历史首红日志（保留不覆盖）**：
  - `$CARGO_TARGET_DIR/h0-probe-v1-red.log`（H0 v1 严格基线首红，退出码 `101`）
  - `$CARGO_TARGET_DIR/h0-policy-v2-red.log`（H0 v2 策略纠偏首红，退出码 `101`，`0 passed; 1 failed`）
  - H0 阶段曾通过 `FLOWY_PA_STRICT_ROLE_CONTRACT=1` 稳定复现上述 7 项 `[H0-GAP]`（退出码 `101`）。
- **H1 可复用验证命令**（对任一候选提交执行；限离线受控用例，不启用 `--ignored` 或 live 真实账号/计费项；结果记入该候选 PR）：
  - `git diff --check`
  - `cargo fmt --all -- --check`
  - `cargo test --locked -p flowy-pa-client --lib gateway::routing_tests:: -- --test-threads=1`
  - `cargo test --locked -p flowy-pa-client --lib gateway::acceptance::a_bounded_multi_route_window_has_no_unmetered_retry -- --exact`
  - `cargo test --locked -p flowy-pa-harness --test role_contract -- --nocapture`
  - `cargo test --locked -p flowy-pa-client --lib gateway::acceptance::quick -- --test-threads=1`（仅非忽略离线单元用例）
  - `cargo clippy --locked -p flowy-pa-client -p flowy-pa-harness --all-targets -- -D warnings`
  - `cargo test --locked -p flowy-pa-client -p flowy-pa-harness --all-targets --no-fail-fast -- --test-threads=1`（前置编译通过后执行）
  - 单文件格式补充检查：`rustfmt --edition 2024 --config skip_children=true --check crates/flowy-pa-harness/tests/role_contract.rs`
