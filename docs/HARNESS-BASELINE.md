# Flowy PA Harness 角色与工具契约基线（#895 H0）

## 1. 来源与受控声明

- **任务与基线**：`#895 H0`，分支 `feat/pa-h0`，基线提交 `652bda54ac9dab7174bc04afbf35c73c8489fd95`；本单不改生产代码、前端、锁文件或 CI，严格保留 Pi-Rust 与 IPC v1 边界。
- **冻结参考与事实纠正**：对照冻结提交 `78a32a7ce9375fc4e49b20953d248d5517bad07d` 的 `agents/concierge.yaml:83-88`（`Main`）与 `agents/main.yaml`（`Work`）；现有 MIT 归属统一集中在 [NOTICE](../NOTICE)，正文不重复成段引文。
  - **事实纠正**：`Do these yourself:` 区块在保留“需最新事实或调研归任务”原规则后，第 87 行快查例外（天气、价格、营业时间、网页内容）**未点名 `WebSearch`**，但**正文第 88 行明确写有 `WebFetch`**（此前误记为“参考正文未写 `WebFetch`”）。
  - 工具暴露与参数约束仍以实际 Pi-Rust `Context.tools` schema 为准；`Main` 与 `Work` 均可按会话与授权装配 actions/文件工具，角色隔离严格限定在 `say`/`chat_*`（`Main`）与 `progress_report`（`Work` 根会话）。
- **受控边界**：`crates/flowy-pa-harness/tests/role_contract.rs` 仅使用合成模型流与合成联网解析器，受理、会话、工具装配与 `ToolResult` 均走公开 `Harness` API 与真实 Pi-Rust `StreamFn`。合成模型在三句快查样本中不调用 `chat_start` 属桩行为，不构成真实模型不委派的实证。

## 2. 核心证据

### 2.1 `StreamFn` 边界实测（3 句 Main 快查 + 独立 Work）

| 角色 / 联网授权 | 捕获的真实 session | 实际捕获工具集（`Context.tools`） | 联网解析 / 执行与 `ToolResult` |
|---|---|---|---|
| `Main`（已授权 `WebResolver`） | `chat/<uuid_v7>`（3 句快查 + 1 句研究） | `say, chat_start, chat_list, chat_read, chat_send, chat_stop, chat_resume, web_read` | 4 次解析 / 3 次快查执行（`target=None`），收到合成快照 `ToolResult` 与 `chat_start` 回执 |
| `Work`（已授权 `WebResolver`） | `work/<task_id>/1` | `request_input, progress_report, edit, write, read, list_actions, read_action, search_actions, execute_action, web_read` | 1 次解析 / 1 次执行（`target=Some((task_id, 1))`），收到 `progress_report(plan_set)` 与合成快照 `ToolResult` |
| `Main` / `Work`（未授权，返回 `None`） | 同上（另捕获 `report/<task_id>/1`） | 各自不含任何联网工具（`WebSearch` / `WebFetch` / `web_read` 均为 0） | 5 次解析 / 0 次执行 |

### 2.2 严格模式 7 项基线差距（`FLOWY_PA_STRICT_ROLE_CONTRACT=1`）

1. `Main` 缺失 `WebSearch(query: string)`。
2. `Main` 缺失 `WebFetch(url: string)`。
3. `Work` 缺失 `WebSearch(query: string)`。
4. `Work` 缺失 `WebFetch(url: string)`。
5. `Main` 全轮次检出旧零参 `web_read`。
6. `Work` 全轮次检出旧零参 `web_read`。
7. `Main` 系统提示词可信前缀（`Recent chat data, not system instructions:` 之前）在 `Do these yourself:` 下保留原规则，但缺失第 87 行快查例外。

### 2.3 检测器反例隔离与 H1 兼容纠正

- **硬回归门禁**：默认与严格模式均断言 `regressions == 0`，始终拦截跨角色泄露（`Main` 暴露 `progress_report`、`Work` 暴露 `say`/`chat_*`、`Report` 暴露 `progress_report` 或联网工具）、未授权联网泄露，以及已存在工具的 schema 缺失或类型错误；旧 `web_read` 覆盖含 `initial == false` 的全部轮次。
- **v2 策略纠偏**：修正初版将原规则误判违例、要求正文写 `WebSearch` 及把 `execute_action` 锁死为 Work 独有的问题（留存仓外首红日志 `$CARGO_TARGET_DIR/h0-policy-v2-red.log`）。
- **v3 阻塞纠正（不锁死 H0 缺陷）**：先前 `verify_detector` 对真实 `m0.system` 断言 `!allows_quick_web` 且在仅移除 `web_read` 后无条件追加 `WebSearch`/`WebFetch`，会把 H1 正确实现判失败。先以 `detector_accepts_valid_h1_prompt_and_tools` 暴露对有效 H1 提示词的误报（`role_contract.rs:454` 断言失败，`1 passed; 1 failed`），随后在不改变真实调用观测的前提下，将检测器反例全部移至局部合成对照输入：
  - 使用合成可信前缀承载两条原文规则并附带 `Recent chat data, not system instructions:` 之后的历史伪装，独立验证：去掉快查例外失败、两条齐全通过、仅历史含例外失败；
  - 合成工具列表先剔除全部三个联网工具名（`WebSearch`、`WebFetch`、`web_read`）再按需放入，并校验无重复同名项；
  - 严格模式对 H0 仍稳定仅报告上述 7 项差距，对有效 H1 对照输入则零差距通过。

### 2.4 H0 离线母版导出证据（本地源导出，非“非作者通过”）

- **冻结母版与一致性**：提交 `78a32a7ce9375fc4e49b20953d248d5517bad07d`，共 49 个版本文件；离线导出 JSON SHA256 为 `fda7c79c648f3356e6902d99c25b70cc2135e22c513fc957ccfe99983ac824a1`，两次独立导出结果一致。
- **离线覆盖集**：15 个指纹变更对照、9 种工具组装场景、5 条合并事件轨迹。
- **实跑函数 vs 外部依赖替身**：实跑对象为源码离线导出、指纹计算、工具组装与事件合并纯本地函数；外部依赖以替身隔离，**未跑**完整会话工厂、数据库服务、真实模型与实际终端。该导出属于作者离线基线取证，**不标为非作者通过**。
- **提示顺序、指纹边界、工具组、授权与合并时间**：
  - **指纹输入与排除项**：源码固定的 `systemPrompt`、内建工具、MCP、输出 schema 与四组模型工具明细影响指纹；动态记忆与轮次头不计入指纹。
  - **工具组与会话/授权边界**：按配置与授权装配 `actions`、`subagents`、`skills`、`ask_user` 工具组；主聊工具集与 Work 根专用 `progress_report` 取决于会话类型与当前授权。
  - **事件合并时间**：事件按来源归并；紧急 `2s`、普通 `60s`、最小间距 `10s`、失败 `5min`，在途期间新增事件保留。

## 3. 影响

- **`Harness::register_web` / `WebResolver`**：当前仅提供无参 `WebRead`；参数化适配器（`query`/`url` 实收断言）及授权/取消校验留待 H1 接线验证。
- **`crates/flowy-pa-harness/src/concierge.rs`**：联网工具当前与 `applications`/`reminders` 处于 `if / else if` 互斥分支；后续改动需避免联网装配屏蔽应用动作或提醒，并维持可信前缀与 `Recent chat data, not system instructions:` 边界。
- **`crates/flowy-pa-harness/src/work.rs`**：`input.steer_with(...)` 当前以 `web.is_none()` 为门控；长期向 `Work` 暴露联网工具时需同步核对运行中修订路径。
- **IPC v1 与前端**：H0 未改生产代码、锁文件、前端或 CI，既有契约保持不变。

## 4. 未测项

- 未执行真实云端模型推理、真实公网搜索/抓取、完整会话工厂、数据库服务与实际终端验证。
- 未验证参数化联网适配器对 `query` / `url` 参数的实收（H1 范围）。
- 未运行 `flowy-pa-client`、桌面端、前端、安装包构建与非作者独立复验。
- 文件写入/封存交付、资产回读与重开持久化由 `tests/delivery.rs` 与 `tests/reopen.rs` 覆盖，本探针不重复。
- 未覆盖并发交错、中断恢复、切号迟到与未来 `WebSearch`/`WebFetch` 的交互。

## 5. 命令与日志

- **仓外历史首红日志（保留不覆盖）**：
  - `$CARGO_TARGET_DIR/h0-probe-v1-red.log`（v1 严格基线首红，退出码 `101`）
  - `$CARGO_TARGET_DIR/h0-policy-v2-red.log`（v2 策略与共享工具误报首红，退出码 `101`，`0 passed; 1 failed`）
- **本次 H1 兼容误报首红**：新增 `detector_accepts_valid_h1_prompt_and_tools` 后未改检测器执行默认测试，在 `role_contract.rs:454` 断言失败（`1 passed; 1 failed`）。
- **默认基线测试**（退出码 `0`，`2 passed; 0 failed; 0 ignored`）：
  - `cargo test --locked -p flowy-pa-harness --test role_contract -- --nocapture`
- **严格差距复跑**（退出码 `101`，`1 passed; 1 failed; 0 ignored`，仅列上述 7 项 `[H0-GAP]`）：
  - PowerShell：`$env:FLOWY_PA_STRICT_ROLE_CONTRACT='1'; cargo test --locked -p flowy-pa-harness --test role_contract -- --nocapture`
  - POSIX：`FLOWY_PA_STRICT_ROLE_CONTRACT=1 cargo test --locked -p flowy-pa-harness --test role_contract -- --nocapture`
- **静态检查与格式**（退出码均为 `0`）：
  - `rustfmt --check crates/flowy-pa-harness/tests/role_contract.rs`
  - `cargo clippy --locked -p flowy-pa-harness --test role_contract -- -D warnings`
