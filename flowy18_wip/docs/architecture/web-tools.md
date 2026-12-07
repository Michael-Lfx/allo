# 2026-12-07 · 网页提取供应商接线更新

`web_search` 继续使用既有搜索适配器；`web_fetch` 已按需求方要求改为 `Parallel → Exa → You.com → 本机` 的供应商优先提取，共享 15 秒 deadline。模型工具名、联网总开关、会话隔离缓存、字符分页与不可信内容包装保持统一。远程 URL 委托前做公网目标检查；日志新增实际来源并记录降级类别。

本更新取代下方历史正文里关于 `web_fetch` 仅本机抓取、排除云端抓取的旧决策。完整现行契约、边界及验证矩阵见 [web-fetch.md](web-fetch.md) 的 2026-12-07 修订；以下原文保持完整以供追溯。

---

# 联网工具（web_search / web_fetch）· 技术方案

> **状态**：🔧 部分实现（`web_search` 三家 provider 与顺序降级、`web_fetch` 本地抓取已落；总开关设置接入与 M2 韧性项未落，见 §3.7）
> **核心原则**：模型只看到内置工具名 `web_search` / `web_fetch`，服务商选择、降级、解析、限长全部藏在 Rust 内部；联网结果一律按不可信外部内容处理，日志不记录查询词与 URL。

> 本文正文反映 2026-12-03 的代码现状。正文与附录原稿冲突时以正文为准；附录原稿原样保留，供追溯。

## 1. 背景与核心痛点

### 1.1 业务背景

Agent 在 Worker 里做调研、核对资料时需要实时网页信息。Flowy 是本地优先应用，没有自有搜索后端；可用的是三家无需 API Key 的免费远程 MCP 搜索端点。本方案把它们收敛成一个内置工具，让 Router/Worker 不感知服务商差异。

### 1.2 现状痛点

1. **没有联网能力**：`ReadOnly` Worker 只有 `read_file` / `glob` / `grep`，扩展 `ToolProvider` 又只能挂在 `ReadWrite` / `Standard`，想联网只能放开写权限。
2. **单一服务商不可靠**：免费端点会超时、限流、改 schema；任何一家单点失败都会让调研中断。
3. **隐私与注入风险**：查询词会发给第三方；返回内容是不可信文本，可能带提示注入；失败日志若记录 prompt 前缀会泄露搜索主题。
4. **现有 MCP 客户端不适用**：`flowy-mcp` 首版只做 stdio（见 [mcp-client.md](mcp-client.md) D5），而三个端点都是 Streamable HTTP。

### 1.3 能力对比矩阵

| 能力 | 现状（改动前） | 本方案目标 | 当前实现 |
| --- | --- | --- | --- |
| 联网搜索 | 无 | 内置 `web_search` | ✅ 已实现 |
| 权限形态 | 无联网档位 | 不放开写权限的联网 | ✅ 两种 Worker 默认都有 `web_search` / `web_fetch`；`ReadOnly` 仍无写入与 shell |
| 服务商 | 无 | Parallel → Exa → You.com 降级 | ✅ 三家默认启用 |
| 降级与预算 | 无 | 总 deadline、递减预算、取消终止整链 | ✅ 已实现 |
| 熔断 / 429 冷却 / 并发限制 / 结果缓存 | 无 | M2 | 📋 未实现（仅有工具列表就绪缓存） |
| 注入防护 | 无 | 不可信包装 + 限长 + URL 过滤 | ✅ 已实现 |
| 日志脱敏 | 失败日志含 prompt 前 200 字符 | 不记录查询词、URL、正文 | ✅ 已实现（失败日志只记 `prompt_chars`） |
| 总开关 | 无 | 用户可配置，默认开，带披露 | 🔧 内存开关已有，设置页与持久化未接 |
| `web_fetch` | 无 | 本地抓取：SSRF 防护、robots、正文提取、JS 空壳检测 | ✅ 已实现（自动化测试通过；真实站点手动验收待做，见 `web-fetch.md` §10）。防外传信任集已于 2026-12-03 删除 |

## 2. 方案全景与架构设计

### 2.1 拓扑

```mermaid
flowchart LR
    Router["Router<br/>只派活不联网"] -->|"dispatch_work"| Worker["Worker<br/>read_only 或 read_write"]
    Worker --> WS["web_search"]
    WS --> Guard{"总开关是否开启"}
    Guard -->|"否"| Off["返回 disabled 结果"]
    Guard -->|"是"| SR["SearchRouter"]
    SR --> P["Parallel"]
    SR --> E["Exa"]
    SR --> Y["You.com"]
    P --> T["flowy-mcp remote<br/>Streamable HTTP"]
    E --> T
    Y --> T
    SR --> Wrap["不可信内容包装与限长"]
    Wrap --> Worker
```

### 2.2 目标与非目标

| 类别 | 内容 |
| --- | --- |
| 目标 | 模型只看到 `web_search` / `web_fetch`；搜索三家按序降级；抓取具备 SSRF、robots、正文提取；总 deadline；用户取消终止整链；结果不可信包装；日志不含查询词与 URL |
| 非目标（当前） | Firecrawl；通用动态工具映射；跨用户查询缓存；让 Router 自己联网 |

不接 Firecrawl 的理由：减少依赖、密钥/登录/额度管理与渲染策略复杂度，并不是因为它必须 API Key。

### 2.3 架构不变量

1. Router 不直接联网，只通过 `dispatch_work` 派发。
2. `web_search` / `web_fetch` 是两种 Worker 的默认内置工具，不再有 `web_access` 派发参数。`ReadOnly` 仍然没有写入与 shell。
3. `web_search` 是内置工具，不是扩展 `ToolProvider`；`ReadOnly` 仍然永不挂载扩展 Provider（见 [router-work-and-tool-extension.md](router-work-and-tool-extension.md)）。
4. 工具名 `web_search` / `web_fetch` 在 `RESERVED_HOST_TOOLS` 中保留，扩展不得覆盖。
5. 响应原文不进入模型上下文，也不整段入日志；模型只拿到包装后的结构化结果。

## 3. 核心设计与模块规范

### 3.1 模块职责

| 位置 | 职责 |
| --- | --- |
| `flowy-agent/src/web_tools/tool.rs` | `web_search` 定义：参数校验、总开关、调用 `SearchRouter`、包装结果 |
| `web_tools/search/router.rs` | 顺序降级、总预算、取消 |
| `web_tools/search/{parallel,exa,you}.rs` | 三个 adapter：硬编码工具名与参数映射，`tools/list` 校验（TTL 缓存） |
| `web_tools/search/remote_adapter.rs` | 共享的 `ReadyCache`、`unparsed`、限流文案识别 |
| `web_tools/untrusted.rs` | 不可信包装、URL 过滤去重、字段与总量限长 |
| `flowy-mcp::remote` | 最小 Streamable HTTP 传输：JSON / SSE 响应、取消、错误分类 |
| `flowy-agent/src/handle/{router,submit,guards}.rs` | 两种 Worker 挂载 `web_search` / `web_fetch`、保留名；Router 不挂载 |
| `flowy-agent/src/web_tools/fetch/` | `web_fetch` 的单跳安全传输编排、robots、净化提取、缓存与不可信信封 |

### 3.2 异步交互时序

```mermaid
sequenceDiagram
    autonumber
    participant R as Router
    participant W as Worker ReadOnly
    participant T as web_search
    participant S as SearchRouter
    participant P as Provider adapter
    participant X as 远程 MCP 端点

    R->>W: dispatch_work mode read_only 或 read_write
    W->>T: web_search query
    T->>T: 校验参数与总开关
    T->>S: search request cancel
    loop 按顺序尝试 provider 直到有答案
        S->>P: search request deadline
        P->>X: tools/list 仅在就绪缓存过期时
        P->>X: tools/call
        X-->>P: JSON 或 SSE 响应
        P-->>S: Parsed Empty UnparsedText 或 TransportError
    end
    S-->>T: RoutedOutcome provider outcome failed
    T->>T: 包装为不可信内容并限长
    T-->>W: 结构化结果
    W-->>R: 调研摘要
```

### 3.3 对模型的接口

- 入参：`{ query: string, max_results?: integer }`，只有 `query` 必填；查询词规范化空白并限长，空或超长直接 `INVALID_ARGS`。
- 出参外层标记 `untrusted_external_content: true`，并给出实际使用的 `provider`、`status`、`degraded`、`results[]`（`title` / `url` / `snippet` / `published_at`）。
- 此前失败的 provider 只以类别列表附带，不含错误正文。
- 总开关关闭时不发起网络请求，返回同样带不可信标记的 disabled 结果。

| `status` | 含义 |
| --- | --- |
| `parsed` | 解析出结果 |
| `empty` | 服务端明确返回空列表 |
| `unparsed_text` | 有文本但没解析出结果，返回限长原文，`degraded: true` |
| `transport_error` | 所有 provider 都失败，只给最后一个错误类别 |

### 3.4 降级规则（统一口径）

原稿 §4.1 允许返回未解析文本，§4.3 又把解析失败列为降级条件，两处互相矛盾。统一为下表：

| provider 结果 | 路由行为 |
| --- | --- |
| `Parsed` | 结束并返回 |
| `Empty`（服务端明确的空列表） | 结束并返回 `empty`，不继续消耗其他家额度 |
| `UnparsedText`（有非空文本，但没有可用结果） | 结束，作为 `degraded` 答案返回限长原文 |
| `TransportError`（含回复全空白导致的 `parse`、`timeout`、`rate_limited`、`http_status`、`tool_error`、`tool_missing`、`schema_mismatch`） | 记录一次 attempt，换下一家 |
| `cancelled` | 终止整条链 |

预算：一个总 deadline（默认 12 秒）；除最后一家外，每家最多拿到剩余时间的三分之二；预算耗尽返回 `timeout`；没有可用 provider 返回 `no_provider`。

取舍说明：“有文本但无结果”选择停在当前 provider，是因为这类回复通常说明服务端换了输出格式，换一家并不更可能得到答案，且会多耗额度；全空回复没有任何信息，才降级。

### 3.5 远程传输与 provider 实测

不把 `initialize` → `initialized` → `Mcp-Session-Id` 写成所有端点的必经流程，按 provider 实测行为区分。三家都在 2026-12-02 探测，脱敏后的 fixture 在 `crates/flowy-agent/tests/fixtures/web_tools/{parallel,exa,you}/`。

| provider | 端点 | 工具与参数 | 实测要点 |
| --- | --- | --- | --- |
| Parallel | `https://mcp.parallel.ai/mcp` | `web_search`：必填 `objective` + `search_queries[]` | 无需 `initialize`，无需回传 `Mcp-Session-Id`；SSE 响应；同时返回 `structuredContent` 与等价文本块；`search_queries` 拒绝引号，adapter 会去掉 |
| Exa | `https://mcp.exa.ai/mcp` | `web_search_exa`：必填 `query` + `objective`，可选 `numResults`，禁止额外属性 | 无 `structuredContent`，一个文本块内 `Title:` / `URL:` / `Published:` / `Author:` / `Highlights:` 记录以 `---` 分隔；配额问题以 `isError` 工具结果返回，不是 HTTP 429；空结果形状未观察到，adapter 从不报 `Empty` |
| You.com | `https://api.you.com/mcp/free` | `you-search`：必填 `query`，可选 `count`、`extraction` | SSE 可能先发一个 `notifications/message` 日志事件；结果在 `structuredContent.results.web[]`；默认抽取模式单次约 80 KB，adapter 固定 `extraction = none`；格式正确的空 `results.web` 才算 `Empty` |

- 取消语义：Streamable HTTP 以关闭本次响应流为准；是否需要 `notifications/cancelled` 按传输版本决定，不作为通用做法。
- 不把 You.com 的额度写成固定契约（只确认“每日 100 次”，不确认“按 IP 共享”）。
- 服务端报的限流文案只用于归类为 `rate_limited`，文案本身不展示、不记录。

### 3.6 安全、隐私与日志边界

| 对象 | 处理 |
| --- | --- |
| 结果内容 | 不可信包装、限条数、限单条与总长度、URL 过滤去重、超长 URL 直接丢弃、清理不可见字符 |
| 工具日志（`flowy.web_tools`） | 只记 provider、状态、失败 provider 数、耗时 |
| 工具起止日志 | `redact_tool_target` 对 `web_search` / `web_fetch` 返回空串，查询词与 URL 不进日志 |
| 熔断日志 | `breaker_log_target` 不暴露联网工具的目标 |
| 回合失败日志 | `loop_runner.rs`、`engine.rs`、`submit.rs` 的失败日志原先记录 prompt 前 200 字符，现改为只记 `prompt_chars`（字符数），避免 Worker brief 里的搜索主题泄露 |
| 聊天投影（用户可见的工具调用卡片与工具结果） | **保留**。这是用户自己在会话里看到的内容，且模型的工具调用本来就在会话历史里；“脱敏”的边界是日志与遥测，不是会话存档 |
| 日志保留期 | 未定，见 §6 |

### 3.7 里程碑与完成状态

原稿里程碑互相矛盾：§1 说首版三家，§8 把 Exa / You.com 放在 M2，§10 又说两家待探测。实现已默认启用三家且两家都已探测，因此重新划分：

| 里程碑 | 内容 | 状态 |
| --- | --- | --- |
| M1 | 最小远程 HTTP 传输；三家 provider；顺序降级、总预算、取消；不可信包装与限长；日志脱敏。权限形态后由 D9 改为两种 Worker 默认联网 | ✅ 已完成 |
| M1 未完成项 | 总开关接入设置页与持久化，并披露“查询词会发送给第三方” | 📋 单独一轮做 |
| M2 | 熔断、429 冷却、每 provider 并发上限、短 TTL 结果缓存 | 📋 未实现 |
| M3 | 本地 `web_fetch`：SSRF、robots、正文提取、JS 空壳检测（详见 [web-fetch.md](web-fetch.md)）。来源信任集已删除 | ✅ 已实现；真实站点手动验收待做 |
| M4 | 指标面板或导出 | 📋 后置 |

已知风险（M2 之前）：某家被限流后，每次搜索仍会先试它再降级，只多花时间，不影响正确性。

## 4. 关键决策与权衡矩阵

| 编号 | 决策点 | 选定方案 | 放弃的替代方案与理由 |
| --- | --- | --- | --- |
| **D1** | 联网权限形态 | **（已被 D9 取代）** `ReadOnly` Worker + 派发时显式 `web_access`，只加内置 `web_search` | ❌ 新增 `ReadOnlyNetwork` 档位（原稿方案）：多一套档位与锁语义，而 `web_access` 已能表达“不放宽工作区权限”；❌ 把网络工具放进扩展 Provider：`ReadOnly` 不允许挂扩展 |
| **D2** | Provider 范围与顺序 | **三家默认启用，顺序 Parallel → Exa → You.com** | ❌ 首版只上 Parallel：三家 adapter 已就绪且都已探测，单点失败风险更高 |
| **D3** | 未解析文本是否降级 | **有文本则作为 degraded 答案结束；全空才降级** | ❌ 一律降级：服务端换格式时换一家也不更有可能成功，且多耗额度；❌ 一律结束：全空回复没有任何信息 |
| **D4** | 远程传输 | **在 `flowy-mcp::remote` 内置最小 Streamable HTTP，仅用于内置搜索** | ❌ 扩成通用远程 MCP 客户端：违背 [mcp-client.md](mcp-client.md) D5 对用户自配 server 的范围；这是内置搜索的例外，不是更新原决策 |
| **D5** | 日志脱敏边界 | **日志与遥测脱敏，聊天投影保留** | ❌ 连聊天投影也隐去查询词：需要改产品行为让 UI 不显示工具调用，且模型历史里本来就有 |
| **D6** | 失败日志里的 prompt | **只记 `prompt_chars`** | ❌ 保留前 200 字符预览：Worker brief 可能带搜索主题 |
| **D7** | 韧性项 | **推迟到 M2，文档明确标注** | ❌ 现在实现熔断与缓存：当前三家降级已能保证正确性，先收敛范围 |
| **D8** | `web_fetch` 交付范围 | **移入 M3 并完成真实抓取、SSRF、robots、正文提取、JS 空壳检测**。来源信任集已于 2026-12-03 删除 | ❌ 在 M1 只补无调用方的骨架：会增加抽象而不提供用户能力；❌ 交给云端抓取服务：引入隐私、凭据与额外安全边界 |
| **D9** | 联网是否还要单独开关 | **两种 Worker 默认都有 `web_search` / `web_fetch`，派发不再接受 `web_access`** | ❌ 保留 D1：边查边改必须拆成只读联网 Worker 和读写 Worker。结果仍按不可信内容包装，联网仍受总开关约束。Router 仍然不联网 |

## 5. 验收标准与验证矩阵

### 5.1 验收用例

测试路径均在 `crates/flowy-agent/src/` 下，简写为模块路径。

| 编号 | 场景 | 断言 | 对应测试 | 状态 |
| --- | --- | --- | --- | --- |
| **TC-WEB-01** | 降级顺序 | 第一家失败后用第二家，第三家不被调用，失败类别被记录 | `router::tests::falls_back_in_order_and_records_the_failure` | ✅ |
| **TC-WEB-02** | 合法空结果 | 空列表结束整链，不消耗其他家额度 | `router::tests::a_legitimate_empty_answer_ends_the_chain` | ✅ |
| **TC-WEB-03** | 未解析文本 | 作为答案返回，不再调用下一家 | `router::tests::unparsed_text_is_an_answer_not_a_failure` | ✅ |
| **TC-WEB-04** | 全部失败 | 返回最后一个错误与每次 attempt | `router::tests::total_failure_reports_the_last_error_and_every_attempt` | ✅ |
| **TC-WEB-05** | 取消 | 取消后不再调用任何 provider；provider 报 `cancelled` 也终止整链 | `router::tests::cancellation_stops_before_any_provider_runs`、`router::tests::a_cancelled_provider_ends_the_chain` | ✅ |
| **TC-WEB-06** | 预算与空链 | 预算耗尽返回 `timeout`；无 provider 返回 `no_provider` | `router::tests::an_exhausted_budget_skips_the_remaining_providers`、`router::tests::no_providers_is_a_clear_error` | ✅ |
| **TC-WEB-07** | 总开关关闭 | 不发起任何网络调用 | `tool::tests::master_switch_off_makes_no_network_call` | ✅ |
| **TC-WEB-08** | 参数校验 | 非法参数在搜索前被拒；schema 只要求 `query` | `tool::tests::bad_arguments_are_rejected_before_any_search`、`tool::tests::schema_requires_only_the_query` | ✅ |
| **TC-WEB-09** | 不可信包装 | 结果带不可信标记；指令式文本只留在结果字段内 | `untrusted::tests::envelope_is_marked_untrusted_and_names_the_provider`、`untrusted::tests::instruction_like_text_stays_inside_result_fields` | ✅ |
| **TC-WEB-10** | 限长与 URL 过滤 | 总量与字段限长；URL 过滤去重；超长 URL 丢弃 | `untrusted::tests::total_size_is_capped`、`untrusted::tests::long_fields_are_cut_on_character_boundaries`、`untrusted::tests::urls_are_filtered_and_deduplicated`、`untrusted::tests::overlong_urls_are_dropped_not_truncated` | ✅ |
| **TC-WEB-11** | 服务端文本不外泄 | 工具错误与配额文案不出现在输出中 | `search::parallel::tests::tool_error_results_never_expose_the_server_text`、`search::you::tests::tool_errors_never_expose_the_server_text`、`search::exa::tests::quota_reply_is_a_rate_limit_and_never_exposes_its_text` | ✅ |
| **TC-WEB-12** | schema 漂移 | 工具缺失或 schema 变化使 provider 不可用，且不发起调用 | 三家各自的 `missing_tool_or_changed_schema_makes_the_provider_unavailable` | ✅ |
| **TC-WEB-13** | 就绪缓存 | `tools/list` 在 TTL 内只调一次；协议错误后强制重查 | 三家各自的 `readiness_is_cached_until_the_protocol_misbehaves` | ✅ |
| **TC-WEB-14** | 权限形态 | 两种 Worker 都有 `web_search` / `web_fetch`；`ReadOnly` 仍无 `write_file`；残留 `web_access` 不拒绝 `read_write` | `handle::router_tests::workers_expose_web_search_and_web_fetch_in_both_modes` | ✅ |
| **TC-WEB-15** | 日志脱敏 | 目标不进日志；熔断日志不暴露联网目标；`Debug` 输出不含查询词 | `handle::observer::redact_tool_target_tests::web_tools_never_log_search_terms_or_urls`、`loop_runner::tests::breaker_log_target_never_exposes_web_tool_targets`、`web_tools::types::tests::debug_output_never_contains_the_query_or_result_text` | ✅ |
| **TC-WEB-16** | 失败日志不含 prompt 内容 | 失败日志只含 `prompt_chars` | 无自动化断言，由代码评审保证 | 📋 |
| **TC-WEB-17** | 总开关接入设置 | 设置页可关闭并持久化，披露文案齐全 | 待实现 | 📋 |
| **TC-WEB-18** | M2 韧性项 | 熔断、429 冷却、并发上限、结果缓存各有断言 | 待实现 | 📋 |

### 5.2 验证梯子

从快到慢，改动后跑到能覆盖该改动的那一级；不要并发运行多个 `cargo`。

1. `cargo check -p flowy-agent-core -p flowy-agent --lib --tests`：编译与警告。
2. `cargo test -p flowy-mcp`：远程传输。
3. `cargo test -p flowy-agent-core --lib`：循环、日志与熔断目标。
4. `cargo test -p flowy-agent -- --test-threads=1`：搜索、包装、权限形态与观察器（仓库规则固定单线程）。
5. `cargo test -p flowy-net`：HTTP client 工厂。
6. `git diff --check` 与 `cargo fmt --all -- --check`。
7. 在线冒烟（`#[ignore]`，限频，只用固定无敏感信息的 query）：只在 provider 协议疑似变化时手动跑，并更新 fixture 与探测日期。

## 6. 待决事项

1. 总开关接入设置页：持久化位置（`preferences.json`）、披露文案、provider 开关与顺序的呈现方式。
2. 日志保留期的具体数值。
3. `web_fetch` 开启时，“用户明确要求的一次性抓取”是否可绕过 robots.txt。
4. Exa、You.com 的空结果形状：探测中未观察到，需要在 fixture 里补一个，以便判断能否报 `Empty`。
5. `web_fetch` 的真实 HTTPS、GBK 页面与长页面手动验收。

---

## 附录：原始技术底稿与历史归档 (Historical & Technical Reference Archive)

> **归档说明**：以下完整保留重构前的原始技术底稿全文（草案 v0.1，2026-12-02），供历史追溯、协议字段详细对照与技术审计。其中里程碑、provider 范围与 `ReadOnlyNetwork` 档位等表述已被正文取代，以正文为准。

---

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
