# MCP 客户端（`flowy-mcp`）· 技术方案

> **状态（2026-12-03）**：🗑️ 用户自配本地 stdio MCP 已移除。本文仅保留历史设计；当前 `flowy-mcp` 只保留 `remote` 模块供内置联网工具使用。
> **核心原则**：MCP 工具只是又一个 `ToolProvider`。协议交给官方 `rmcp`，审批、按需激活与注册注销全部复用宿主现有机制，`flowy-agent-core` 不改一行。

[← 架构索引](README.md)

---

## 1. 背景与核心痛点

**业务背景**：用户常用的本地能力（文件系统、浏览器、数据库、内部工具）大量以 MCP server 形式发布。接入一个通用 MCP 客户端，就能复用整个生态，而不用为每种能力写内置工具。

**现状痛点**：

1. `最终方案.md` §9 第 4 条原写「不做 MCP」，理由是远端 schema 数量不可预知，会撑爆初始工具表。
2. `ToolProvider` 接缝（`flowy-agent-core/src/tools/provider.rs`）早已就绪，但生产代码里没有任何实现。
3. pi-rust 锁定版本（`300c1f3b`）核心库没有 MCP；其扩展包 `rpi-mcp-adapter` 依赖 pi 扩展宿主，且只暴露 `mcp_list` / `mcp_call` 两个粗粒度工具，无法做逐工具审批。

| 维度 | 现状 | 本方案 |
| --- | --- | --- |
| MCP server 工具 | 无法使用 | 每个工具单独注册为 `mcp__<server>__<tool>` |
| 工具表膨胀 | — | 全部 `Deferred`，经 `tool_search` 按需激活 |
| 审批 | — | 默认逐次 `Ask`，仅 `auto_approve` 放行 |
| schema 变更 | — | 工具列表哈希作 `version()`，变更即作废旧审批 |
| 进程回收 | — | Windows Job Object / Unix 进程组，随会话整树回收 |

## 2. 方案全景与架构设计

```mermaid
flowchart LR
  subgraph Disk["本地数据目录"]
    Config["mcp.json"]
  end
  subgraph Agent["flowy-agent"]
    Boot["boot: start_mcp"]
    Handle["AgentHandle<br/>register / unregister"]
    Worker["Worker 回合 ToolRegistry"]
  end
  subgraph Mcp["flowy-mcp"]
    Hub["McpHub"]
    Sup["每 server 一个 supervisor 任务"]
    Conn["ServerConnection<br/>peer 与状态"]
    Prov["McpServerProvider"]
  end
  Server["MCP server 子进程"]
  Config --> Boot
  Boot --> Hub
  Hub --> Sup
  Sup -->|"stdio JSON-RPC"| Server
  Sup --> Conn
  Sup -->|"工具列表哈希变化"| Prov
  Prov --> Handle
  Handle --> Worker
  Worker -->|"call_tool"| Conn
```

依赖方向：`flowy-mcp` → `flowy-agent-core`、`flowy-core`（原子写）、`rmcp`、`process-wrap`；`flowy-agent` → `flowy-mcp`。`flowy-mcp` 不反向依赖 `flowy-agent`，宿主通过 `ProviderSink` trait 注入。

### 2.1 目标

- stdio 传输，tools 能力，多 server 并存、独立启停。
- 断线指数退避重连（1s 起，上限 60s），`tools/list_changed` 触发刷新。
- `mcp.json` 损坏时 MCP 整体不启用，agent 照常可用。

### 2.2 非目标与后续

| 项 | 状态 | 原因 |
| --- | --- | --- |
| resources / prompts / sampling / elicitation | 不做 | 无实际需求 |
| OAuth、token 存储 | 不做 | 凭据存储在 `BLOCKED.md` §5 硬阻塞 |
| 旧 HTTP+SSE 传输 | 不做 | 已被 Streamable HTTP 取代 |
| Streamable HTTP（无鉴权） | 📋 第二版（用户 `mcp.json` 的远程 server）；内置联网搜索例外，见 D5 | 见 D5 |
| 设置页 | ✅ 已实现 | 见 §3.6 |
| 图片 / 音频结果 | 丢弃并留说明 | `ContentBlock` 无 `Image` 变体（`router-work-and-tool-extension.md` D6） |

### 2.3 架构不变量

1. MCP 工具只挂 Worker（`ReadWrite` / `Standard`）回合，Router 与 `ReadOnly` 回合永不挂载（由宿主保证）。
2. 不信任 server 自报的 `readOnlyHint`：一律 `with_read_only(false)`。
3. `register_tools` 只读快照，不做 IO；server 未连接时不注册任何工具。
4. 后台任务只持 `Weak<Harness>`，不延长 agent 生命周期。

## 3. 核心设计与模块规范

### 3.1 模块职责

| 文件 | 职责 |
| --- | --- |
| `config.rs` | `mcp.json` 模型、校验（名称 1–32 位 `[A-Za-z0-9_-]`、不含 `__`、大小写不敏感去重、命令非空）、原子写 |
| `mapping.rs` | 工具名清洗与 64 字符上限、`inputSchema` 补齐为 object、工具列表 SHA-256、结果与错误码映射 |
| `connection.rs` | supervisor：连接、`list_all_tools`、`list_changed`（含 `2026-07-28` 的 `subscriptions/listen`）、重连、`call_tool` 超时与取消 |
| `stdio.rs` | 生产连接器：`which` 解析命令、`KillOnDrop` ＋ Job Object / 进程组、`CREATE_NO_WINDOW`、stderr 末尾 20 行留作诊断 |
| `provider.rs` | `McpServerProvider`：Deferred 工具定义、审批、两个提示钩子 |
| `hub.rs` | `McpHub`：按配置 diff 启停 server，快照变化时回调 `ProviderSink` |
| `flowy-agent/src/handle/mcp.rs` | boot 装配、`apply_mcp_config` / `mcp_config` / `mcp_statuses` |

### 3.2 配置契约

```json
{
  "servers": [
    {
      "name": "fs",
      "enabled": true,
      "transport": {
        "type": "stdio",
        "command": "npx",
        "args": ["-y", "@modelcontextprotocol/server-filesystem", "C:/work"],
        "env": {},
        "cwd": null
      },
      "auto_approve": ["read_file"],
      "call_timeout_secs": 120
    }
  ]
}
```

`enabled` 默认 `true`；`auto_approve` 填 server 端原始工具名；`call_timeout_secs` 缺省或为 0 时取 120。

### 3.3 工具调用时序

```mermaid
sequenceDiagram
  autonumber
  participant M as 模型
  participant H as 宿主 guards
  participant P as McpServerProvider
  participant C as ServerConnection
  participant S as MCP server
  M->>H: tool_search 激活 mcp__fs__read_file
  M->>H: 调用 mcp__fs__read_file
  H->>P: evaluate_pre_tool
  P-->>H: Ask 或 Allow
  H-->>M: 未批准时挂审批卡
  H->>C: execute
  C->>S: tools/call
  S-->>C: CallToolResult
  C-->>H: ToolExecutionResult
```

取消或超时时丢弃 rmcp 请求 future，rmcp 会自动向 server 发 `notifications/cancelled`。

### 3.4 结果与错误码

| 情形 | 结果 |
| --- | --- |
| `text` | `ContentBlock::Text` |
| `structuredContent` | 放入 `value` |
| `isError: true` | `Error { code: "MCP_TOOL_ERROR" }` |
| 未连接 / 断开 | `MCP_UNAVAILABLE` |
| 超时 | `MCP_TIMEOUT` |
| 协议错误 | `MCP_PROTOCOL_ERROR` |
| 参数不是 object | `MCP_INVALID_ARGUMENTS` |
| 取消 | `CANCELLED` |
| 图片 / 音频 | 丢弃，留一行说明 |

### 3.5 server 状态机

`Connecting` →（列表成功）`Ready { tool_count }` →（断开）`Failed { message }` →（退避后）`Connecting`；禁用或关闭时任何状态 → `Stopped`（终态）。`Failed` 的消息会附带 stderr 最后一行非空输出，便于定位「找不到命令」「缺少运行时」等问题。

### 3.6 设置页（已实现）

增删、启停 server，显示状态与失败原因，明确提示「stdio server 以你的完整用户权限运行」；文案覆盖 23 语种，遵守 `DESIGN.md` 与 `check-ui-contracts`。

## 4. 关键决策与权衡矩阵

| 编号 | 决策点 | 选定方案 | 放弃的替代方案与理由 |
| --- | --- | --- | --- |
| **D1** | 协议实现 | **官方 `rmcp` 3.12（只开 `client` ＋ `transport-child-process`）** | ❌ 自研：要跟进 2025-11-25 / 2026-07-28 两版规范；❌ 搬 `nomi-mcp`：连带 6 个 `nomi-*` 依赖 |
| **D2** | pi 侧接入 | **不用 `rpi-mcp-adapter`** | ❌ 需要 pi 扩展宿主，且只有 `mcp_call` 一个入口，逐工具审批与 `tool_search` 失效 |
| **D3** | Provider 粒度 | **一个 server 一个 Provider，id `mcp:<server>`** | ❌ 单个总 Provider：一个 server 变更会作废所有 server 的审批，也无法独立注销 |
| **D4** | 审批默认值 | **默认 `Ask`，`auto_approve` 白名单放行** | ❌ 信任 `readOnlyHint`：由 server 自报，不可验证 |
| **D5** | Streamable HTTP | **延后到第二版，只做无鉴权**（例外：[内置联网搜索](web-tools.md)在 `flowy-mcp::remote` 内置最小 Streamable HTTP 客户端，只连无需鉴权的固定端点，不读 `mcp.json`、不经过 Hub，不改变本决策对用户自配 server 的范围） | ❌ 首版就做：多数远程 server 需 OAuth，依赖被阻塞的凭据存储；且 `rmcp` HTTP feature 引入 `reqwest` 0.13，与工作区 0.12 并存 |
| **D6** | 进程回收 | **`process-wrap` 的 `JobObject` / `ProcessGroup` ＋ `KillOnDrop`** | ❌ 只杀直接子进程：`npx` 等启动器的孙进程会泄漏 |

## 5. 验收标准与验证矩阵

| 编号 | 场景 | 断言 | 测试 |
| --- | --- | --- | --- |
| MCP-01 | 配置解析与校验 | 缺省值正确；坏名、重名、空命令被拒；缺文件视为空 | `config::tests` |
| MCP-02 | 工具映射 | 名称带命名空间、清洗、≤64；schema 补齐；哈希与顺序无关 | `mapping::tests` |
| MCP-03 | 挂载与调用 | Hub 注册 Deferred 工具并能调用成功 | `hub_registers_deferred_namespaced_tools_and_calls_them` |
| MCP-04 | 错误码 | 工具错误、超时、取消分别映射 | `tool_errors_timeouts_and_cancellation_map_to_codes` |
| MCP-05 | list_changed | 新版本号重新注册 | `list_changed_reregisters_with_new_version` |
| MCP-06 | 审批 | 默认 Ask，`auto_approve` 放行 | `approval_defaults_to_ask_except_auto_approved_tools` |
| MCP-07 | 禁用 | 禁用后 Provider 被注销 | `disabling_a_server_unregisters_its_provider` |
| MCP-08 | 缺命令 | 状态为 `Failed` 且提示找不到命令 | `missing_stdio_command_reports_a_clear_failure` |
| MCP-09 | 宿主接入 | boot 读 `mcp.json`；坏配置不影响 agent；`apply_mcp_config` 落盘并停掉禁用项 | `flowy-agent` `handle::mcp_tests` |

验证梯子：

1. `cargo test -p flowy-mcp`
2. `cargo test -p flowy-agent --lib mcp -- --test-threads=1`
3. `cargo clippy -p flowy-mcp -p flowy-agent --all-targets -- -D warnings`
4. `cargo test -p flowy-agent -- --test-threads=1`
5. `cargo fmt --all -- --check` 与 `cargo check -p flowy-desktop --locked`
