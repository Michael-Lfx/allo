# 联网工具架构：web_search / web_fetch

> 状态：草案 v0.1（2026-12-02）
> 范围：`flowy18_wip` 内置联网工具。首版只交付 `web_search`；`web_fetch` 只留骨架，不对 LLM 暴露。

## 1. 目标与非目标

### 目标

- LLM 始终只看到两个内置工具名：`web_search`、`web_fetch`。服务商选择、降级、解析、超时全部藏在 Rust 内部。
- `web_search` 首版接入三家免费 MCP 端点，按降级策略串联：Parallel → Exa → You.com。
- 联网总开关默认开启；安全边界、隐私开关、日志脱敏、输出限长是 M1 的验收前置条件。
- 不为三家搜索服务把现有 `flowy-mcp` 扩成大而全的远程客户端。

### 非目标（首版）

- 不实现 `web_fetch` 的真实抓取（仅骨架，不注册给模型）。
- 不接 Firecrawl。理由：减少依赖、密钥/登录/额度管理与渲染策略复杂度（不是因为它必须 API Key）。
- 不做通用动态工具映射；adapter 硬编码预期工具名。
- 不做跨用户的查询缓存。

## 2. 总体架构

```mermaid
flowchart LR
    Router[Router] --> DW[dispatch_work]
    DW --> Worker[Worker ReadOnlyNetwork]
    Worker --> WS[web_search]
    Worker -.骨架 未暴露.-> WF[web_fetch]
    WS --> Guard[NetworkPolicy 总开关]
    Guard --> SR[SearchRouter]
    SR --> P[Parallel]
    SR --> E[Exa]
    SR --> Y[You.com]
    P --> T[RemoteHttpTransport]
    E --> T
    Y --> T
    SR --> Wrap[UntrustedContent 包装与限长]
    Wrap --> Worker
```

要点：

- Router 不直接联网，只通过 `dispatch_work` 派发。
- 联网能力挂在新增的 **ReadOnlyNetwork** Worker 档位，仅允许 `web_search`（及未来的 `web_fetch`）。
- 现有 ReadOnly 档位（`read_file` / `glob` / `grep`）不变，不把网络工具塞进现有白名单。

## 3. 分层与模块归属

| 层 | crate / 位置 | 职责 |
| --- | --- | --- |
| 工具注册 | `flowy-agent` 新增 `web_tools` 模块 | `WebToolProvider`：只注册 schema 与异步执行函数，注册时不联网 |
| 搜索编排 | `web_tools::search` | `SearchRouter`、`SearchProvider` trait、三个 adapter、熔断与预算 |
| 抓取骨架 | `web_tools::fetch` | `FetchService` trait + `NotImplemented` 实现，不注册为工具 |
| 远程传输 | `flowy-mcp`（最小增量） | 最小 Streamable HTTP 传输：JSON / SSE 响应、取消、错误分类；复用连接与调用能力，不经过 Hub 暴露原始工具 |
| HTTP 工厂 | `flowy-net` | 增加异步 HTTP client 工厂（复用系统代理配置），为后续 `web_fetch` 预留 |
| 权限档位 | `flowy-agent::handle::{submit,guards}` | 新增 `ReadOnlyNetwork`，独立网络策略 |
| 设置与开关 | 设置页 + 配置 | 联网总开关（默认开）、provider 开关/顺序、说明文案 |

## 4. web_search 设计

### 4.1 对 LLM 的接口

- 入参：`{ query: string, max_results?: number }`
- 出参（统一结构，外层包裹“不可信外部内容”标记）：

```json
{
  "untrusted_external_content": true,
  "provider": "parallel",
  "status": "parsed",
  "degraded": false,
  "results": [
    { "title": "", "url": "", "snippet": "", "published_at": null }
  ]
}
```

- `status` 取值：`empty` / `parsed` / `unparsed_text` / `transport_error`。
- 解析失败时可返回限长原文并置 `degraded: true`，同样处于不可信边界内。

### 4.2 SearchProvider trait

```text
trait SearchProvider {
    id() -> ProviderId
    ensure_ready(deadline)      // 连接 + tools/list 存在性与 schema 校验，结果按 TTL 缓存
    search(req, deadline, cancel) -> ProviderOutcome
}
```

- adapter 硬编码预期工具名与参数映射；`tools/list` 校验失败则标记 provider 不可用，不做通用动态映射。
- 各家以 provider profile 区分协议行为（见 4.5）。

### 4.3 降级与预算

```mermaid
flowchart TD
    Q[收到 query] --> S{总开关开启?}
    S -- 否 --> X[返回 disabled]
    S -- 是 --> A[Parallel]
    A -- 成功或合法空结果 --> R[返回]
    A -- 超时 断连 429 解析失败 --> B[Exa]
    B -- 成功或合法空结果 --> R
    B -- 失败 --> C[You.com]
    C -- 成功或合法空结果 --> R
    C -- 失败 --> F[返回 transport_error 与各家错误类别]
```

- 默认顺序 Parallel → Exa → You.com，顺序可配置。
- 总 deadline（约 12 秒）+ 单 provider 预算 + 剩余时间递减，而不是固定“三家各 4 秒”。
- 合法空结果直接返回 `empty`，不继续消耗其他家额度。
- 用户取消：终止整条链。
- 熔断：连续失败进入冷却；429 单独冷却；每 provider 并发上限。
- 缓存：仅短 TTL 内存缓存，按用户/工作区隔离。
- 不把 You.com 的额度写成固定契约（只确认“每日 100 次”，不确认“按 IP 共享”）。

### 4.4 结果处理

1. 优先解析 MCP 结构化结果，否则处理全部文本内容。
2. 统一为 `{title, url, snippet, published_at}`，去重、限条数、限单条长度。
3. 响应原文不进入模型上下文，也不整段入日志。

### 4.5 远程 MCP 传输

- 不把“initialize → initialized → Mcp-Session-Id”写成所有端点的必经流程。当前规范已移除初始化握手与 `Mcp-Session-Id`；旧端点可能仍使用旧流程。按**协议版本 / provider profile** 选择流程。
- 取消语义按传输版本执行：Streamable HTTP 以关闭本次响应流为准；`notifications/cancelled` 仅用于确实需要它的传输/旧版语义。需测试：请求中止、SSE 关闭、session 是否需要重建。
- 端点（以实际探测为准，记录协议版本与采集日期）：
  - Exa：`https://mcp.exa.ai/mcp`
  - Parallel：`https://mcp.parallel.ai/mcp`
  - You.com：`https://api.you.com/mcp/free`

## 5. web_fetch 骨架（首版不暴露）

- 保留 `FetchService` trait、请求/响应类型、错误枚举与配置位，默认实现返回 `NotImplemented`。
- `WebToolProvider` **不注册** `web_fetch` schema，LLM 不可见；以 feature/配置位控制后续开启。
- 预留的响应形状：`{requested_url, final_url, title, content, truncated, extractor}`。
- 后续实现（M3）的硬性要求，先写入骨架文档注释：
  - 默认直连；代理模式下本地校验无法证明最终目标，需更严格的域名白名单或不启用。
  - SSRF：解析并校验 A/AAAA，规范化 IP 写法，拒绝私网、回环、链路本地、IPv4-mapped、CGNAT、云元数据地址，固定已校验 IP 连接；关闭自动重定向，逐跳重校验。
  - 限制：解压后体积、Content-Type、字符集、重定向次数、总耗时。
  - 默认遵守 robots.txt，拒绝为终态，不转云端 provider；缓存 robots，明确 User-Agent。
  - JS 空壳用确定性规则检测（空 `#root`/`#app`、`noscript` 提示、meta refresh、脚本/可见文本比例），返回 `NEEDS_RENDER`，不仅凭正文短判断。

## 6. 安全、隐私与可观测性

### 6.1 不可信外部内容

- 工具层统一包装并标记，限长，用结构化字段承载；系统提示仅为第二层防护。
- 提取阶段过滤隐藏元素（web_fetch 实现时）。

### 6.2 总开关与披露

- “允许外部网络服务”总开关，**默认开启**。
- 设置页说明：查询词会发送给第三方搜索服务。
- 每次调用在结果中标记实际使用的 provider。

### 6.3 日志脱敏

- 日志只记录：provider、状态、耗时、错误类别、计数。
- 不记录：完整 query、URL 及参数、正文、响应原文。
- 须排查现有失败日志中的 `prompt_preview`（`flowy-agent-core/src/loop_runner.rs`），避免联网结果经 prompt 写入日志。
- 明确日志保留期。

### 6.4 指标

- provider 成功率、延迟、429/超时/解析失败次数、熔断状态、降级次数、最终返回 provider、取消次数。

## 7. 权限模型

- 现状：扩展 `ToolProvider` 只挂在 ReadWrite/Standard Worker；ReadOnly 仅有 `read_file`/`glob`/`grep` 且结构上禁止扩展 Provider；Router 不挂扩展工具。
- 决策：新增 **ReadOnlyNetwork** 档位，仅放行 `web_search`（`web_fetch` 暂不放行），并带独立网络策略；Router 仍不直接联网。
- 相关入口：`flowy-agent/src/handle/submit.rs`（Worker 工具挂载）、`flowy-agent/src/handle/guards.rs`（ReadOnly registry）。设计需同步更新 `docs/architecture/router-work-and-tool-extension.md`。

## 8. 里程碑与验收

| 里程碑 | 内容 | 验收 |
| --- | --- | --- |
| M1 | 最小远程 HTTP 传输 + 1 个 provider（Parallel）+ `web_search` + ReadOnlyNetwork + 总开关 + 日志脱敏 + 输出限长/不可信包装 + `web_fetch` 骨架 | 安全/隐私项全部通过；本地 fixture 测试通过 |
| M2 | 接入 Exa、You.com；降级、预算、熔断、429 冷却、并发限制、短 TTL 缓存 | 降级链与取消测试通过 |
| M3（后置） | 本地 `web_fetch`：SSRF、robots、正文提取、JS 空壳检测 | 见第 5 节硬性要求 |
| M4 | 可观测性指标面板/导出 | 指标齐全且不含敏感内容 |

## 9. 测试策略

- 全部以本地 MCP/HTTP fixture 为主：参数映射、JSON/SSE 响应、超时与取消、降级、空结果、解析失败、超大响应。
- 真实端点探测只用固定、无敏感信息的 query；保存脱敏后的 `tools/list` 与响应 fixture，记录协议版本与采集日期。
- 在线冒烟测试使用 `#[ignore]` 并限频，不依赖用户 query 或真实业务 URL。
- 仓库约束：生产代码零 `.unwrap(`、零私有通配符导入；`flowy-agent` 测试按仓库规则使用 `--test-threads=1`。

## 10. 待决事项

1. `web_fetch` 开启时，“用户明确要求的一次性抓取”是否可绕过 robots.txt。
2. 各 provider 的协议版本与是否需要 session，需实测后落入 profile。
   - **Parallel（已实测，2026-12-02）**：无需 `initialize`，也无需携带 `Mcp-Session-Id`，直接 `tools/list` / `tools/call` 即返回 200；响应为 `text/event-stream`（`event: message` + `data: <JSON-RPC>`）；`initialize` 返回 `protocolVersion: 2025-06-18`；响应头每次都会下发新的 `Mcp-Session-Id`，但服务端不要求回传（按无状态处理）；`tools/call` 同时返回 `structuredContent` 与等价的 `content[0].text`（JSON 字符串）。搜索工具名 `web_search`，必填 `objective` + `search_queries[]`（3-6 词的关键词查询，最多 2-3 条为宜）；结果字段 `url` / `title` / `publish_date` / `excerpts[]`，`title` 含前后空白需 trim。服务端还提供 `web_fetch` 等其他工具，adapter 一律不使用（`web_fetch` 首版不暴露）。fixture 位于 `crates/flowy-agent/tests/fixtures/web_tools/parallel/`。
   - Exa、You.com：待 M2 探测。
3. provider 顺序与开关在设置页的呈现方式。
4. 日志保留期的具体数值。
