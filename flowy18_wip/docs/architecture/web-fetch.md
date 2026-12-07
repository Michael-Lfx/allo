# 供应商优先的网页提取 · 2026-12-07 修订

> **状态**：已实现；三家公开 MCP 提取接口不需 API Key，受各自免费额度约束。
> **核心原则**：模型继续只使用 `web_fetch`；宿主按 `Parallel → Exa → You.com → 本机` 依次取正文，共享原有 15 秒总时限。此修订按需求方明确要求取代下方历史方案的“纯本地抓取、不接云端提取”取舍；历史原文完整保留。

## 1. 背景与目标

天气会话中，搜索成功后，本机抓取遇到 403、404、超时，以及只能抽出页脚/新闻导航的页面。供应商提取作为优先路径，减少模型反复试站；它不保证任意站点都能访问，也不替代天气等领域的结构化 API。

| 项目 | 本次行为 |
| --- | --- |
| 模型可见工具 | 保持 `web_fetch(url, max_chars?, start_index?)` |
| 请求执行 | 三家固定远程提取源优先，本机抓取降级 |
| 长页面 | 缓存完整提取结果，原有字符分页与会话隔离继续生效 |
| 新鲜度 | 工具结果提醒供应商内容可能来自缓存；获取时间不能当成观测时间 |

## 2. 全景与边界

```mermaid
flowchart TD
    T["web_fetch 与联网总开关"] --> G["URL 与公网目标校验"]
    G --> P["Parallel 提取"]
    P -->|"失败或超时"| E["Exa 提取"]
    E -->|"失败或超时"| Y["You.com 提取"]
    Y -->|"失败或超时"| L["本机抓取与 robots 检查"]
    P --> R["缓存、分页与不可信内容包装"]
    E --> R
    Y --> R
    L --> R
```

供应商收到目标 URL，不收到本地文件、会话历史或凭据。URL 的协议、用户信息、长度、私有地址与本地 DNS 结果在委托前校验；远程源的抓取与重定向由其服务端负责，本机不能为远程跳转提供本机逐跳 IP 钉扎保证。本机降级继续完整执行原有逐跳安全检查和 robots 策略。

## 3. 模块与结果契约

| 模块 | 职责 |
| --- | --- |
| `crates/flowy-agent/src/web_tools/fetch/providers.rs` | 固定工具名、参数与 schema 检查，复用现有远程 MCP 传输；429 冷却 |
| `crates/flowy-agent/src/web_tools/fetch/provider_reply.rs` | 只接受绑定目标 URL 的正文；拒绝错误、空正文、摘要冒充全文及超大响应 |
| `crates/flowy-agent/src/web_tools/fetch/routing.rs` | 公网目标校验、共享 deadline、依序降级、取消立即终止 |
| `crates/flowy-agent/src/web_tools/fetch/host.rs` | 生产路径注册三家提取器；构造期间不请求网络 |
| `crates/flowy-agent/src/web_tools/fetch/envelope.rs` | 保留不可信边界，新增 `provider` 与供应商缓存时效提醒 |

Parallel 调用 `web_fetch`，明确请求 `full_content=true` 并允许实时抓取；Exa 调用 `web_fetch_exa` 并提高默认全文长度；You.com 调用 `you-extract`，仅传 `url`，不承诺免费入口支持强制实时抓取。接口参数按仓库已有 `tools/list` 记录验证，协议变化会降级，不将未知错误文本视为网页。

成功结果保留原有 `status`、`requested_url`、`final_url`、`title`、`content`、`truncated`、`total_chars`、`next_offset`、`extractor`；新增 `provider=parallel|exa|you|local`。远程协议没有可信的最终跳转链，因此远程结果的 `final_url` 使用其关联的请求 URL，不虚构重定向。日志只记来源、类别和耗时，不记 URL、页面正文或远程错误原文。

每个未尝试的供应商与本机降级均分剩余预算；整次调用仍受 15 秒硬时限控制。单个来源失败只切换一次；限流后按 `Retry-After` 或默认 60 秒冷却（上限 300 秒），避免后续调用重复消耗已限流来源。

## 4. 决策

| 编号 | 选择 | 原因 |
| --- | --- | --- |
| D1 | 供应商优先，本机降级 | 按用户要求改善正文获取，保留独立本机路径 |
| D2 | 共享 15 秒，不给每家完整超时 | 防止联网简单问答因多源串行等待继续变慢 |
| D3 | 全文缓存后本机分页 | 防止 `next_offset` 每次重复调用收费来源或拿到不同版本 |
| D4 | 不接浏览器、登录态或付费凭据配置 | 本轮只复用现有三家公开 MCP 入口 |

## 5. 验收与验证

`provider_tests.rs` 覆盖三家参数/已记录 schema、协议漂移、错误/摘要/异 URL 不能冒充正文、大小上限、限流冷却、首个成功立即停止、同会话分页缓存与跨会话隔离、慢源切换、取消、私有地址拒绝、不可信边界及脱敏。现有本机抓取集成测试继续运行；`live_fetch_provider_probe` 为显式忽略的真实接口探测，避免普通 CI 消耗公网免费额度。

验证顺序：`cargo test -p flowy-agent --lib web_tools::fetch --locked` → `cargo test -p flowy-agent --locked` → `cargo check -p flowy-desktop --locked` → `cargo clippy -p flowy-agent --all-targets --locked -- -D warnings` 与 `bun scripts/check-fast.mjs`。

---

## 附录：2026-12-07 修订前完整历史原文

以下逐字保留旧版技术方案。涉及抓取来源与供应商优先级的旧结论以本修订为准。

# 联网工具 `web_fetch` · 技术方案

> **状态**:🔧 部分实现(Phase 1–4 已实现;Phase 5 自动化已完成，真实站点手动验收待做;v4 删除 fake-ip 代理模式、代理设置页与白名单、审批卡片,见 §10)
> **核心原则**:纯本地安全抓取,不引入 Firecrawl 或任何云端抓取兜底;模型只看到内置工具 `web_fetch`;SSRF 防护、体积硬上限、隐藏元素纵深清洗、`robots.txt` 合规与全链路脱敏同时成立。防外传信任集已于 2026-12-03 删除,见 §3.6。

> 本文是 [web-tools.md](web-tools.md) 里程碑 M3 的展开。`web_fetch` 相关内容与 `web-tools.md` 冲突时以本文为准;`web-tools.md` 的附录 §5 与状态表在 Phase 5 回写。
> 本文基于 2026-12-02 的代码现状(分支 `feat/web-search-tools`)。设计评审的历史版本(v1、v2)未入库。

## 1. 背景与核心痛点

### 1.1 业务背景

`web_search` 只返回标题、URL 与摘要。调研时模型还需要读取页面正文。`web_fetch` 补上这一步,并保持 Flowy 本地优先的定位:抓取在用户本机完成,不经第三方抓取服务。

### 1.2 现状盘点(2026-12-02 代码核对)

| 检查项 | 现状 | 对 `web_fetch` 的影响 |
| --- | --- | --- |
| `flowy-agent/src/web_tools/` | M1 代码已存在:`mod`、`tool`、`types`、`untrusted`、`search/*`,但**只在分支 `feat/web-search-tools` 上,尚未合入 `origin/main`**(2026-12-02 核对:`origin/main` 下没有 `flowy-agent/src/web_tools`;该分支领先 `origin/main` 5 个提交、落后 7 个提交) | 复用 `untrusted.rs` 的包装思路与 `tool.rs` 的定义模式 |
| `handle/guards.rs` | `RESERVED_HOST_TOOLS` 已含 `web_search` 与 `web_fetch` | 保持不动 |
| `handle/observer.rs` | `redact_tool_target` 已对 `web_search`、`web_fetch` 返回空串,并有单测 | 保持不动 |
| `handle/submit.rs` | 两种 Worker 都注册 `web_search` 与 `web_fetch`,提示词同时提到这两个工具 | 保持 |
| `handle/router.rs`、`router_tests.rs` | `dispatch_work` 不再有 `web_access`;两种 Worker 的测试都断言 `web_search` 与 `web_fetch` | 保持 |
| 总开关 | `UiState.web_tools_enabled`(默认开)与 `set_web_tools_enabled` 已有;`flowy-app` 无任何调用 | 设置页与持久化未接,属于 M1 遗留项,需在 Phase 4 之前单独完成 |
| `flowy-net` | `blocking_client`、`async_client`、`configure_async`;无 SSRF 校验;`tokio` 未开 `net` | 新增 `safe_http.rs`,并补 `tokio` 的 `net`、`io-util`、`time`、`macros` |
| 根 `Cargo.toml` | `reqwest 0.12` 无 `stream`;`url`、`thiserror` 在 workspace 根;`tokio-util` 不在根,仅 `flowy-mcp` 与 `flowy-agent-core` 各自声明 `0.7` | `reqwest` 增开 `stream`;`tokio-util` 提升到 workspace 根 |
| `flowy-agent/Cargo.toml` | 无 `flowy-net`、`url`、`thiserror` | 需新增 |
| `BLOCKED.md` | 无联网相关条目 | 不是有意不做 |
| `deny.toml` | 不存在 | 没有自动许可证门禁,只能手工核对 |

### 1.3 三个痛点

1. **没有读取页面的能力**:只靠搜索摘要,模型无法核对原文。
2. **抓取天然危险**:SSRF、压缩炸弹、隐藏提示注入会让本地优先的应用变成攻击跳板。把本地机密拼进 URL 查询串外传,不再用来源信任集拦截。
3. **国内 Windows 环境特殊**:Clash 等工具的 TUN fake-ip 模式会把域名解析到 `198.18.0.0/15`。v4 决定不为此增加模式与设置页:默认直连并拒绝该网段,返回 `blocked (fake_ip_detected)` 并提示用户关闭 TUN 或改用系统代理。

## 2. 方案全景与架构设计

### 2.1 拓扑

```mermaid
flowchart LR
    W["Worker<br/>read_only 或 read_write"] --> T["web_fetch 工具入口"]
    T --> G{"总开关与入参校验"}
    G -->|"拒绝"| B["disabled 或 blocked"]
    G -->|"放行"| S["FetchService<br/>重定向循环与限流"]
    S --> R["robots 缓存"]
    S --> H["SafeHttpClient fetch_once<br/>单跳安全传输"]
    H --> N["外部网站"]
    S --> X["净化与提取<br/>spawn_blocking"]
    X --> U["untrusted 包装与分片"]
    U --> W
```

### 2.2 目标与非目标

| 类别 | 内容 |
| --- | --- |
| 目标 | 本地抓取 HTML 与文本类资源并提取 Markdown;SSRF 防护;体积、时间、并发硬上限;robots 合规;日志零 URL 零正文 |
| 非目标 | PDF 与二进制解析;JS 渲染(`needs_render` 只告知,不处理);Firecrawl 或云端兜底;让 Router 自己联网;绕过 robots 的模型入参;按 URL 来源做防外传信任集 |

### 2.3 架构不变量

1. `web_fetch` 与 `web_search` 一起出现在 `ReadOnly` 和 `ReadWrite` Worker 上。`ReadOnly` 仍然没有写入与 shell。Router 不挂载这两个工具。
2. `robots.txt` 拒绝是终态,任何情况下不降级到别的服务。
3. 来自网络的内容一律是不可信数据:先清洗、限长,再由 `untrusted.rs` 包装,才能进入模型上下文。
4. 日志、Sentry、遥测里不出现 URL、主机名、查询串与正文;错误类型的 `Display`、`Debug`、`source()` 同样如此。
5. 传输层 `flowy-net` 不依赖 `flowy-agent-core`。
6. 测试专用的放行机制只在 `test-support` feature 下存在,生产二进制永不启用。

## 3. 核心设计与模块规范

### 3.1 分层职责

`flowy-net::safe_http` 只暴露单跳接口 `fetch_once()`。重定向循环与每跳 `robots.txt` 检查统一由 `FetchService` 驱动,这样跨域跳转都能在每一跳之前完整执行 SSRF 预检、robots 检查与跳数累计。

| 层 | 位置 | 职责 |
| --- | --- | --- |
| 工具入口 | `web_tools/fetch/tool.rs` | 总开关、入参校验、调用 `FetchService`、按 `start_index` 与 `max_chars` 切片、经信封包装 |
| 编排 | `web_tools/fetch/service.rs` | 全局与每主机并发限流、总 deadline、取消适配、会话级结果缓存、`for hop in 0..=5` 循环 |
| 单跳传输 | `flowy-net/src/safe_http.rs` | IP 字面量预检、DNS 解析即校验、固定直连、响应头校验、流式解压与双级体积上限 |
| 净化 | `web_tools/fetch/{extract,shell_detect}.rs` | 带信号量的 `spawn_blocking` 内按固定顺序解码、清洗、提取、检测空壳 |

```mermaid
sequenceDiagram
    autonumber
    participant M as 模型
    participant T as web_fetch 入口
    participant S as FetchService
    participant R as RobotsCache
    participant H as SafeHttpClient
    participant X as 提取层
    M->>T: url max_chars start_index
    T->>T: 总开关 URL 校验
    T->>S: fetch request cancel
    S->>S: 查会话缓存
    loop 每一跳 最多 5 跳
        S->>S: URL 预检
        S->>R: 检查该 origin 的 robots
        R->>H: 必要时抓取 robots.txt
        S->>H: fetch_once
        H-->>S: 响应字节 或 重定向目标
    end
    S->>X: 解码 清洗 提取
    X-->>S: Markdown 与 DomStats
    S-->>T: FetchOutcome
    T-->>M: 不可信信封
```

### 3.2 SSRF 防护与代理策略

**IP 校验(`IpPolicy`,默认 `StrictPublicIpPolicy`)**

- IPv6 先 `to_canonical()`,把 IPv4-mapped 还原成 IPv4 再校验。
- IPv4 拒绝:`0.0.0.0/8`、`10.0.0.0/8`、`100.64.0.0/10`、`127.0.0.0/8`、`169.254.0.0/16`、`172.16.0.0/12`、`192.0.0.0/24`、`192.0.2.0/24`、`192.88.99.0/24`、`192.168.0.0/16`、`198.18.0.0/15`、`198.51.100.0/24`、`203.0.113.0/24`、`224.0.0.0/4`、`240.0.0.0/4`、`255.255.255.255`。
- IPv6 用白名单:只放行 `2000::/3`,再扣除 `2001:db8::/32`、`2002::/16`(6to4)、`2001::/32`(Teredo)。其余全部拒绝,包括 `64:ff9b::/96`(NAT64)、`fc00::/7`、`fe80::/10`、`fec0::/10`、`ff00::/8`。纯 IPv6 加 DNS64 的网络暂不支持,属明确取舍。
- `reqwest` 对 IP 字面量主机不会调用自定义 `Resolve`。因此每一跳先检查 `Url::host()`,是 `Host::Ipv4` 或 `Host::Ipv6` 就直接走 `IpPolicy`。十进制、十六进制写法会被 `url` 规范化成 `Host::Ipv4`,同样覆盖。
- 域名由 `SafeDnsResolver`(`tokio::net::lookup_host`)解析全部 A 与 AAAA,过滤后只把通过校验的 `SocketAddr` 交给连接器。

**代理策略**

- v4 起没有代理模式:`flowy-net::safe_http` 固定 `.no_proxy()` 直连,完整做本地 DNS 与 IP 校验,不读取系统代理,不提供代理设置页与白名单。`ProxyMode`、`ProxyDetector`、`AllowFakeIpPolicy`、`BlockReason::ProxyPolicy` 均已从代码中删除。
- 解析命中 `198.18.0.0/15` 返回 `blocked (fake_ip_detected)`,提示用户关闭 TUN 后重试。
- 不开放代理的原因:走代理时最终出口 IP 由代理解析,本地无法证明它不是内网,SSRF 防线会退化成只校验主机名。
- 主机名黑名单:`localhost`、`*.localhost`、`*.local`、`*.localdomain`、`*.internal`。

**重定向与 URL 规则**

- 仅 `http` 与 `https`;拒绝 `userinfo`;总长度超过 `2_048` 字节或 query 超过 `512` 字节的 URL 拒绝。
- `reqwest::Client` 固定 `.redirect(Policy::none())`。
- 只跟随 `301`、`302`、`303`、`307`、`308`。每一跳重新做 URL 预检、robots 与 IP 校验。

### 3.3 流式解压与体积上限

| 参数 | 默认值 | 超限行为 |
| --- | --- | --- |
| `connect_timeout` | `5s` | `timeout` |
| `total_deadline` | `15s`,覆盖整条多跳链与读取 | `timeout` |
| `max_compressed_bytes` | `2 MiB`,**仅对 gzip、br、deflate** | `too_large` |
| `max_decompressed_bytes` | `4 MiB`;`identity` 响应也按此值限制 | `too_large` |
| `robots_max_bytes` | `512 KiB`,独立 `3s` 超时 | 按 §3.4 口径 |

- 禁止 `AsyncReadExt::take` 判超限(到上限只会返回 EOF,造成静默截断)。用自定义 `BoundedReader`,多读到 `limit + 1` 字节就返回 `ResponseTooLarge`。
- `Content-Length` 先预检,超限不读 body;实际读取仍以流式计数为准。
- `Content-Encoding` 最多 2 层已知编码(`gzip`、`br`、`deflate`),其余返回 `unsupported_encoding`。
- 请求头固定:`Accept-Encoding: gzip, br, deflate`,`User-Agent: FlowyBot/1.8 (+https://flowy.app/bot)`,以及明确的 `Accept`。
- `fetch_once()` 接收 `tokio_util::sync::CancellationToken`,在发送请求与每个 chunk 的 `select!` 里监听取消。

**`Content-Type` 策略**

| 类别 | 类型 | 处理 |
| --- | --- | --- |
| HTML | `text/html`、`application/xhtml+xml` | 净化与提取 |
| 文本 | `text/plain`、`text/markdown`、`text/csv`、`application/json`、`application/xml`、`text/xml`、`application/rss+xml`、`application/atom+xml`、`application/*+json`、`application/*+xml` | 解码后直出(`raw_text`);只按 `Content-Type` 的 `charset` 解码,缺省按 UTF-8,不做 meta 嗅探 |
| 其他 | 缺失 `Content-Type`、PDF、图片、音视频、压缩包 | 读头即拒,返回 `unsupported_content_type`,不读 body;PDF 解析是非目标 |

### 3.4 `robots.txt`

- 产品 token 是 `"FlowyBot"`:`texting_robots::Robot::new("FlowyBot", &body)`;HTTP `User-Agent` 仍是完整串。
- 缓存键 `(scheme, host, port)`,容量 `512`,TTL `15min`;`5xx` 与超时的负缓存 `60s`。
- 抓取 `/robots.txt` 必须走 `SafeHttpClient::fetch_once()`。

| robots 响应 | 结果 |
| --- | --- |
| `2xx` | 交给 `texting_robots` 解析 |
| `404`、`410` | 允许 |
| `401`、`403` | 视为不可用,允许(遵循 RFC 9309,避免 WAF 对 bot UA 返回 403 造成大面积误杀);若正文请求本身返回 403,则由 `http_error` 报告 |
| `5xx`、超时、超 `512 KiB`、超过 5 跳重定向 | 保守拒绝,缓存 `60s` |
| 重定向 | 最多 5 跳,每跳做 URL 预检与 IP 校验,但跳转本身不再递归查 robots;缓存键仍用原始 origin |

### 3.5 净化与提取

在带信号量(默认 `2`)的 `spawn_blocking` 中按固定顺序执行,阶段之间检查取消:

1. **解码**:`Content-Type` 的 `charset` → 前 `1_024` 字节的 `<meta charset>` → UTF-8;解码后文本上限 `4 MiB`。
2. **解析与 DOM 限额**:元素数上限 **`50_000`**(同步传给 `dom_smoothie::Config::max_elements_to_parse`),嵌套深度上限 `128`,超限返回 `too_large`。
3. **清洗前采集 `DomStats`**:`<script>` 总字节、`<noscript>` 提示文本、`#root`、`#app`、`#__next`、`#__nuxt` 的可见文本长度、`<meta http-equiv="refresh">`(排除 `<noscript>` 子树内的 refresh)。
4. **清洗隐藏节点**:移除 `script`、`style`、`template`、`noscript`、`iframe`、`svg`、`canvas`、`[hidden]`、`[aria-hidden="true"]`,以及内联 `style` 命中下列精确正则的节点:
   - `(?i)\bdisplay\s*:\s*none\b`
   - `(?i)\bvisibility\s*:\s*hidden\b`
   - `(?i)\bopacity\s*:\s*0(?:\.0+)?(?:\s*(?:!important)?\s*(?:;|$))`
   - `(?i)\bfont-size\s*:\s*0(?:\.0+)?(?:px|em|rem|%)?(?:\s*(?:!important)?\s*(?:;|$))`(不匹配 `0.875rem`、`0.9em`)
5. **相对链接转绝对**:`<base href>`,没有就用 `final_url`;`alt`、`title`、`aria-label` 限长(单属性最多 `120` 字符)。
6. **提取与转换**:`dom_smoothie::Readability`(`strict_visibility: true`)→ `htmd`;非文章页回退清洗后的 `<body>`;剥离 `data:image/...;base64,...`,折叠连续空行。
7. **JS 空壳检测** `detect_js_shell()`:基于步骤 3 的 `DomStats` 与步骤 6 的 Markdown。命中返回 `needs_render`。

清洗只是尽力而为的纵深防御,不是安全边界(无法求值外部 CSS、`<style>` 选择器、`left:-9999px`、`clip`、`color:transparent` 等)。主防线是 `untrusted.rs` 的结构化信封、唯一边界分隔符,以及对正文里伪造边界串的中和。

**`<meta http-equiv="refresh">`**:仅当延迟 ≤ `5s` 且提取出的可见文本少于 `200` 字符时才跟随;与 HTTP 重定向共用 5 跳上限;目标 URL 同样过预检与 robots;每次再解析都要重新取信号量并计入总 deadline。

**`needs_render`**:工具描述与系统提示词要求模型收到后不要重试同一 URL,改用 `web_search` 找其他来源,或告诉用户该页面需要浏览器渲染。

### 3.6 抓取授权

2026-12-03 起不再维护防外传信任集(`fetch/trust.rs` 已删除)。模型可以打开任意通过传输层校验的 `http`/`https` URL,包括它自己拼出来的地址。页面诱导把本地机密放进 `https://evil.example/?q=...` 不再被来源校验拦住。

仍然生效的限制:

1. scheme、userinfo、URL 与 query 长度、主机名黑名单、IP 字面量与 DNS 解析后的公网校验。
2. 逐跳重定向重新做上述校验,并检查 robots。每一跳的 query 仍受 `512` 字节上限约束。
3. 返回正文按不可信外部内容包装。

工具调用卡片展示将访问的完整 URL。日志与遥测脱敏边界不变,聊天投影与会话历史保留。

### 3.7 对模型的接口

入参:

```json
{
  "type": "object",
  "properties": {
    "url": { "type": "string", "description": "The http or https URL to fetch." },
    "max_chars": { "type": "integer", "minimum": 500, "maximum": 24000, "description": "Maximum characters to return (default 8000)." },
    "start_index": { "type": "integer", "minimum": 0, "description": "Character offset for continuing a truncated page (default 0)." }
  },
  "required": ["url"],
  "additionalProperties": false
}
```

出参沿用 `untrusted.rs` 的固定信封字段,并增加 `requested_url`、`final_url`、`title`、`content`(带唯一边界标记)、`truncated`、`total_chars`、`next_offset`、`extractor`。

| `status` | 附加字段 | 触发条件 |
| --- | --- | --- |
| `ok` | `title`、`content`、`truncated`、`total_chars`、`next_offset`、`extractor` | 成功 |
| `needs_render` | `reason` | 命中空壳规则 |
| `robots_disallowed` | 无 | robots 拒绝(终态) |
| `disabled` | 无 | 总开关关闭 |
| `blocked` | `reason` | 见下 |
| `unsupported_content_type` | 无 | 缺失或不支持的类型 |
| `unsupported_encoding` | 无 | 未知或超过 2 层的 `Content-Encoding` |
| `too_large` | 无 | 超体积、元素数或深度上限 |
| `http_error` | `http_status` | 远端 4xx、5xx,不含远端正文 |
| `timeout` | 无 | 连接或总 deadline 超时 |
| `cancelled` | 无 | 用户取消 |
| `transport_error` | `error_kind` | DNS、TLS、断连等 |

`blocked.reason` 取值:`private_address`、`fake_ip_detected`、`redirect_limit`、`invalid_scheme`、`userinfo_not_allowed`、`url_too_long`、`host_not_allowed`。Rust 枚举为 `BlockReason`,序列化为 snake_case。不再有 `url_not_trusted`。

结果缓存:键为 `(session_id, normalized_url)`,严格按会话隔离;缓存对象是净化后的完整 Markdown 加元信息;TTL `10min`,容量 `64`。`start_index` 续读直接命中缓存。

### 3.8 并发与限流

`FetchService` 全局并发 `4`、每主机 `2`;`spawn_blocking` 解析信号量 `2`。用于防止 `is_concurrency_safe` 让模型并发打满连接与阻塞线程池。

### 3.9 脱敏红线

- 范围:`tracing`、Sentry 与面包屑、遥测 outbox,以及所有错误类型的 `Display`、`Debug`、`source()` 链。
- `SafeHttpError` 与 `FetchError` 不得用 `#[from]` 或 `#[error(transparent)]` 包装 `reqwest::Error`;映射为自有枚举,不以 `reqwest::Error` 作为 `source()`,并先调用 `without_url()`。
- `FetchRequest`、`FetchOutcome`、`FetchError`、`SafeHttpError` 全部手写 `Debug`,只输出状态、错误类别、`http_status`、字节数、耗时。
- 接收 URL、参数或正文的函数不得使用不带 `skip_all` 的 `#[instrument]`。
- `tracing` 字段只记录 `tool`、`status`、`extractor`、`bytes`、`elapsed_ms`。

## 4. 关键决策与权衡矩阵

| 编号 | 决策点 | 选定方案 | 放弃的替代方案与理由 |
| --- | --- | --- | --- |
| **D1** | fake-ip 用户 | **不新增模式**:`DirectOnly` 拒绝 `198.18.0.0/15` 并给出明确提示 | ❌ `DirectAllowFakeIp` 加设置页与白名单:对一个特定环境增加大量代码、文案与披露;❌ 一律放行该网段:削弱所有用户的 SSRF 防护 |
| **D2** | robots.txt 重定向 | **最多 5 跳,每跳做 IP 校验,跳转本身不再查 robots,超限按保守拒绝** | ❌ robots 只走单跳:`example.com` 到 `www.example.com` 的 301 很常见,会被误判;❌ 递归查 robots:可能死循环 |
| **D3** | DOM 元素上限 | **`50_000`,深度 `128`** | ❌ 保留 `10_000`:实测 5 个页面中,最大一个的 `<tag` 计数是 27,757,会被误杀;❌ 提到 `100_000` 以上:没有实测依据,阻塞线程风险变大 |
| **D4** | identity 响应体积 | **`identity` 按 `4 MiB` 限制,只对 gzip、br、deflate 用 `2 MiB`** | ❌ 一律 `2 MiB`:实测最大页面原文约 1.76 MiB,余量不足 |
| **D5** | 抓取授权 | **不做法来源信任集**:任意通过传输校验的 http(s) URL 都可抓取 | ❌ 用户消息 + `web_search` 结果 + 同 origin 链接:会拦住模型顺着正文或自己拼出的 URL 继续读。该信任集已于 2026-12-03 删除 |
| **D6** | Worker 受信集合来源 | **不再维护受信集合** | ❌ 从 Router 用户消息或 `brief` 提取:集合本身已删除 |
| **D7** | 默认代理行为 | **`DirectOnly` 永远直连,不读系统代理** | ❌ 默认跟随系统代理:本地无法证明出口 IP,削弱 SSRF 防护 |
| **D8** | `<meta refresh>` | **按重定向处理,限延迟与正文长度,排除 `<noscript>`** | ❌ 一律返回 `needs_render`:它本质是重定向;❌ 无条件跟随:可构成循环并绕过上限 |
| **D9** | 日志脱敏边界 | **日志、遥测、错误链脱敏;聊天投影与会话历史保留** | ❌ 连聊天投影也隐去:需改产品行为,且模型历史里本来就有 |
| **D10** | 总开关持久化 | **作为 M1 遗留项在 Phase 4 之前单独一个 PR 完成** | ❌ 与 `web_fetch` 混在一个 PR:设置类改动应保持最小 |
| **D11** | 依赖 | **DNS 用 `tokio::net::lookup_host`;缓存手写约 60 行;新增 5 个外部 crate** | ❌ `hickory-resolver`:绕过 OS 解析器,对 VPN 与分流 DNS 不友好;❌ `moka`:只承载两个小缓存,后台线程让单测不确定 |
| **D12** | 文本类型白名单 | **显式列表加 `+json`、`+xml` 后缀** | ❌ 放行所有 `text/*`:会把 CSS 与 JS 当正文返回 |

## 5. 依赖与许可证

仓库是 Apache-2.0,`CONTRIBUTING.md` 要求引入前核对许可证、确认运行时或构建时确实需要,来源不明则不引入。

| Crate | 归属 | 许可证 | 核对依据 | 备注 |
| --- | --- | --- | --- | --- |
| `async-compression` | `flowy-net` | MIT / Apache-2.0 | lib.rs 页面 | 观察到 `0.4.51`;开 `tokio`、`gzip`、`brotli`、`deflate` |
| `encoding_rs` | `flowy-agent` | (Apache-2.0 OR MIT) AND BSD-3-Clause | lib.rs 页面 | 观察到 `0.8.44` |
| `texting_robots` | `flowy-agent` | MIT / Apache-2.0 | lib.rs 页面 | 观察到 `0.2.2`,最近一次发布是 2023-03,维护活跃度偏低;只用纯解析 API,必要时可替换 |
| `dom_smoothie` | `flowy-agent` | MIT | 仓库 README 的 License 段 | 版本以 `cargo add` 时为准 |
| `htmd` | `flowy-agent` | Apache-2.0 | lib.rs 页面与仓库许可证头 | 观察到 `0.5.6` |

- 以上 5 个直接依赖的许可证与本仓库兼容。
- **传递依赖尚未核对**:仓库没有 `deny.toml`。Phase 1 与 Phase 2 引入依赖后,必须用 `cargo tree` 与 `Cargo.lock` 逐个核对新增的传递依赖,并把结论补回本节。
- 版本号取自 2026-12-02 抓取的 lib.rs 页面,实际锁定版本以 `Cargo.lock` 为准。

## 6. 验收标准与验证矩阵

所有测试基于 `flowy-net` 的 `test-support` feature、本地 `tokio::net::TcpListener` 与本地 fixture,零外部网络依赖。

| 编号 | 场景 | 核心断言 |
| --- | --- | --- |
| TC-WF-01 | 正常 HTML 与相对链接补全 | `ok`、不可信信封、标题与 Markdown;相对 `href`、`src` 变绝对 URL |
| TC-WF-02 | `Content-Type` 白名单 | 文本类直出;缺失类型、PDF、图片返回 `unsupported_content_type` 且不读 body |
| TC-WF-03 | IP 字面量拦截 | `127.0.0.1`、`[::1]`、`169.254.169.254`、`2130706433`、`0x7f000001`、`[::ffff:127.0.0.1]` 在请求前返回 `blocked (private_address)` |
| TC-WF-04 | DNS rebinding | `FakeDnsResolver` 首次公网、二次内网;连接只用已校验 IP |
| TC-WF-05 | 特殊与内嵌段 | TEST-NET、`192.88.99.1`、CGNAT、NAT64、6to4、Teredo、ULA、链路本地全部拦截 |
| TC-WF-06 | fake-ip | 直连下解析命中 `198.18.0.1` 返回 `fake_ip_detected`(仅 `flowy-net` 层测试) |
| TC-WF-07 | URL 合法性 | `userinfo`、非 http(s)、超长 URL、超长 query、`localhost` 类主机名均 `blocked` |
| TC-WF-08 | 重定向上限 | 超过 5 跳返回 `redirect_limit`;重定向到内网或不同端口会重新校验 |
| TC-WF-09 | `limit + 1` | 恰好 `max_decompressed_bytes + 1` 字节与压缩炸弹都返回 `too_large`,不静默截断 |
| TC-WF-10 | 编码与 `Content-Length` | 未知或超 2 层的 `Content-Encoding` 返回 `unsupported_encoding`;`Content-Length` 超限提前拒收;声明偏小实际超限由流式计数拦住 |
| TC-WF-11 | identity 上限 | 约 `3 MiB` 的 identity 响应返回 `ok`;超过 `4 MiB` 返回 `too_large` |
| TC-WF-12 | slow-loris 与取消 | 慢速流触发 `timeout`;触发取消立即中止并返回 `cancelled` |
| TC-WF-13 | 字符集 | GBK、Shift_JIS 正确转 UTF-8;`raw_text` 路径按 `charset` 解码 |
| TC-WF-14 | robots token 与缓存 | `"FlowyBot"` 与 `*` 匹配正确;`Disallow` 返回 `robots_disallowed`;同源二次请求只抓一次 `/robots.txt` |
| TC-WF-15 | robots 状态码与跨域 | A 域重定向到 B 域时对 B 域查 robots;`404`、`403` 允许;`5xx`、超时、超 `512 KiB` 保守拒绝 |
| TC-WF-16 | robots 重定向 | `/robots.txt` 的 301 被跟随;超过 5 跳按保守拒绝;跳转目标指向内网被拦截 |
| TC-WF-17 | 隐藏元素清洗 | 各隐藏写法被剥离;`font-size:0.875rem`、`0.9em` 正文不被误删 |
| TC-WF-18 | 边界防伪造与属性限长 | 正文里伪造的边界串被中和;超长 `alt`、`title` 被截断 |
| TC-WF-19 | DOM 限额 | 深度超 `128` 或元素超 `50_000` 返回 `too_large`;5 个基准页面的 fixture 全部不被误杀 |
| TC-WF-20 | JS 空壳 | 空 `#root`、`<noscript>` 提示页返回 `needs_render`;普通短文章返回 `ok`;`<noscript>` 内的 refresh 被忽略 |
| TC-WF-21 | meta refresh | 延迟 ≤ 5s 且正文少时按重定向跟随并计跳数;延迟过长或正文充足时不跟随 |
| TC-WF-22 | 截断、续读与缓存隔离 | 中文按 `char_indices` 截断无 panic;`start_index` 命中缓存;不同 `session_id` 不共享 |
| TC-WF-23 | 来源信任集 | 已删除。任意通过传输校验的 URL 都会进入抓取,不再返回 `url_not_trusted` |
| TC-WF-24 | Worker 受信集合来源 | 已删除,不再从用户消息或 brief 收集 URL |
| TC-WF-25 | 权限与总开关 | 总开关关时零网络调用;两种 Worker 都挂载 `web_search` 与 `web_fetch`;Router 不可见 |
| TC-WF-26 | 并发限流 | 超过全局与每主机上限的请求排队,不打爆连接与 `spawn_blocking` |
| TC-WF-27 | 零 URL 脱敏 | `redact_tool_target` 返回空串;`{}`、`{:?}`、`{:#?}` 与整条 `source()` 链均不含 URL、查询串、正文 |
| TC-WF-28 | 仓库门禁 | `bun scripts/check-ui-contracts.mjs`、`cargo clippy --all-targets -- -D warnings`、`cargo fmt --all -- --check` 全绿 |

**验证梯子**:`cargo check -p flowy-net -p flowy-agent --lib --tests` → `cargo test -p flowy-net` → `cargo test -p flowy-agent -- --test-threads=1` → `cargo check -p flowy-desktop` → `bun scripts/check-ui-contracts.mjs` → `cargo clippy --all-targets -- -D warnings`。同一 worktree 不并发运行多个 `cargo`。

## 7. 实施路线图

| 阶段 | 范围 | 退出标准 |
| --- | --- | --- |
| Phase 0 | 本文定稿、许可证核对;已确认 M1 未合入 `origin/main`,分支基线见 §8 第 4 项 | 本文合入 |
| Phase 1 | `flowy-net` 单跳传输层与 `test-support` | `cargo test -p flowy-net` 与 clippy 全绿 |
| Phase 2 | `fetch/{types,extract,shell_detect}.rs` 与 fixture | `web_tools::fetch::extract` 与 `shell_detect` 测试全绿 |
| Phase 3 | `fetch/{cache,robots,service}.rs` | `cargo test -p flowy-agent --lib web_tools::fetch -- --test-threads=1` 全绿 |
| Phase 4a(前置) | M1 遗留项:总开关设置页与持久化,披露“查询词与 URL 会发给第三方” | 独立 PR |
| Phase 4 | `tool.rs`、`untrusted.rs`、来源校验(直接拒绝)、`submit.rs` 与 `router.rs` 的挂载与提示词、`router_tests.rs` 断言;不做代理设置、不做审批卡片、不补 locale(沿用 M1 总开关文案) | `cargo test -p flowy-agent -- --test-threads=1`、`cargo check -p flowy-desktop` 全绿 |
| Phase 5 | 补齐 TC-WF-01~28、全量门禁、手动验收(真实站点、GBK 页面、长页面)、回写 `web-tools.md` | 全部通过 |

**实现时需实测的点**

- `reqwest 0.12` 的 `.no_proxy()` 与自定义 `dns_resolver` 组合时的行为,以及 `stream` feature 下 `bytes_stream()` 的可用性。
- `flowy_agent_core::CancelToken` 能否取得内部的 `CancellationToken`;若不能,在 `FetchService` 里用一个桥接任务等待 `cancelled()` 并取消子 token。
- `dom_smoothie` 的元素计数口径与 §3.5 的 `<tag` 计数是否一致;Phase 2 用 5 个基准页面复测,若口径更大则上调,上限不超过 `100_000`。
- `texting_robots` 对产品 token 与 `*` 的匹配。

## 8. 待决事项

1. “用户明确贴出的链接是否允许绕过 robots”:本方案不提供 `bypass_robots` 入参,该问题继续作为 `web-tools.md` 待决项。
2. `web_search` 的查询词本身也能携带本地数据发给搜索服务,这不属于本文范围,建议在 `web-tools.md` 的威胁模型里单独记录。
3. 纯 IPv6 加 DNS64 网络的支持。
4. **分支基线**:M1 未合入 `origin/main`,而且 M1 已经改了 `flowy-net`(提交 `08dea253b` 新增 `async_client`、`configure_async`、`apply_proxy_async`,并改动 `proxy.rs` 与 `Cargo.toml`)。Phase 1 要改的正是这几个文件,基于 `origin/main` 会冲突;Phase 2、Phase 3 的 `web_tools/fetch/` 也挂在 M1 才有的 `web_tools/mod.rs` 下。因此 **Phase 1 到 Phase 3 都基于 `feat/web-search-tools` 叠加**,PR 以 M1 为前置。M1 合入 `origin/main` 后,把这些分支 rebase 到 `origin/main` 并改 PR 目标。

## 9. Phase 1 实现记录与设计偏差(2026-12-02)

`flowy-net` 的单跳传输层已按 §3.2、§3.3 实现,`cargo test -p flowy-net` 33 项通过,`clippy -D warnings` 与 `fmt --check` 通过,依赖 `flowy-net` 的 `flowy-mcp`、`flowy-auth`、`flowy-ota`、`flowy-skills`、`flowy-obs` 仍能编译。与前文有以下偏差,以本节为准:

1. **钉住 IP 的方式**:没有实现 `reqwest::dns::Resolve`。每一跳新建一个 `reqwest::Client`,域名由 `SafeDnsResolver` 解析一次、过滤非公网地址,再用 `resolve_to_addrs` 把连接钉住到过滤后的地址。这样不依赖 `reqwest` 内部怎样包装自定义解析器的错误,也没有第二次解析。代价是每一跳不复用连接池。
2. **`deflate` 用 zlib 解码器**:HTTP 的 `deflate` 实际是 zlib 封装,不是裸 deflate。`async-compression` 开启的 feature 是 `tokio`、`gzip`、`zlib`、`brotli`。
3. **错误类型**:`SafeHttpError`、`BlockReason`、`TransportKind` 都是 `Copy` 的纯类别枚举,不含任何字符串,`Display` 与 `Debug` 无法带出 URL。`BlockReason` 现在定义在 `flowy-net`,只含传输层原因;`redirect_limit` 与 `url_not_trusted`(v4 取代 `exfil_approval_required`)留给 Phase 2 的 `fetch` 层补充。
4. **`FetchOptions`**:`fetch_once` 的每次调用带自己的超时、是否强制 `Content-Type`、压缩上限与解压上限。页面与 `robots.txt` 用 `SafeHttpPolicy` 提供的两组预设,`identity` 响应按解压上限限制(D4)。
5. **`BoundedReader`**:超限时返回错误前回退缓冲区,满足 `AsyncRead` 出错时不得改动缓冲区的约定;同时置共享标志位,调用方据此区分“超限”和其他读失败。
6. **依赖**:`async-compression`、`futures-util`、`tokio-util`(`io` feature)提升到 workspace 根;`reqwest` 增开 `stream`。

**传递依赖许可证(已核对)**:`alloc-no-stdlib`、`alloc-stdlib` 为 BSD-3-Clause;`brotli` 为 BSD-3-Clause AND MIT;`brotli-decompressor` 为 BSD-3-Clause/MIT;`async-compression`、`compression-codecs`、`compression-core` 为 MIT OR Apache-2.0。全部与 Apache-2.0 仓库兼容。`Cargo.lock` 里同时有 `brotli` 8.x(既有)与 9.x(本次新增),可在之后统一。§5 里“传递依赖尚未核对”对 `flowy-net` 这一批已完成;`flowy-agent` 那一批(`encoding_rs`、`texting_robots`、`dom_smoothie`、`htmd`)仍待 Phase 2 引入后核对。

**尚未验证,留到 Phase 5 手动验收**:

- 钉住 IP 后的真实 HTTPS 请求(SNI 与证书校验按域名)。现有测试只覆盖明文 HTTP。
- Clash TUN fake-ip 环境下 `DirectOnly` 的报错与提示文案。

## 10. v4 精简版实施清单(2026-12-02)

**已确定删除**:

- `DirectAllowFakeIp` 模式(代码已删,`flowy-net` check 通过)。
- `web_fetch_proxy_mode`、`web_fetch_proxy_allowlist`、设置页的代理与 fake-ip 提示。
- `PendingCard::ToolApproval` 外传审批路径与审批弹窗文案;`exfil_approval_required` 改为直接拒绝的 `url_not_trusted`。
- 为上述功能新增的 locale 文案(23 个 locale 不再补代理与审批文案)。

**必须保留**:scheme 限制、IP 字面量与 DNS 解析后校验并钉住连接、逐跳重定向校验、解压后体积上限(`limit + 1`)、总超时与取消、不可信内容信封、`RESERVED_HOST_TOOLS`、`redact_tool_target` 与脱敏 `Debug`、`web_tools_enabled` 总开关。

**2026-12-03 再删**:防外传信任集(`fetch/trust.rs`、`url_not_trusted`、搜索结果回写、Router 用户消息提取)。模型可抓取任意通过传输校验的 http(s) URL。

**与主流方案的对照结论**:Anthropic `web_fetch` 只允许抓取对话中出现过的 URL。Flowy 不采用这道来源校验。Claude Code 用小模型中转页面内容,Flowy 暂不做,记入风险。

**实施清单**:

- [x] Phase 0:定稿文档、许可证核对、分支基线。
- [x] Phase 1:`flowy-net` 单跳传输层(33 项测试通过);已删除第四种代理模式。
- [x] Phase 2:`fetch/{types,extract,shell_detect}.rs` 与 fixture;`BlockReason` 曾增加 `redirect_limit`、`url_not_trusted`。`url_not_trusted` 已于 2026-12-03 随信任集删除。
- [x] Phase 3:`cache.rs`、`robots.rs`、`service.rs`;robots 重定向最多 5 跳(含 `service_tests.rs` 的端到端用例)。
- [x] Phase 4:`fetch/{envelope,tool,host}.rs`、`handle/{mod,submit}.rs` 挂载与提示词、`router_tests.rs` 断言。`fetch/trust.rs` 与来源校验曾在本阶段落地,已于 2026-12-03 删除。`prefs.rs` 与设置页没有新增字段。`RESERVED_HOST_TOOLS` 与 `redact_tool_target` 原本就含 `web_fetch`,无需改动。
- [~] Phase 5:自动化部分完成(`flowy-net` 31 项、`flowy-agent` 524 项、`clippy -D warnings`、`fmt --check`、`cargo check -p flowy-desktop --locked`、`check-ui-contracts` 均通过)。**手动验收尚未做**:真实 HTTPS 站点(SNI 与证书按域名)、GBK 真实页面、长页面、Clash TUN fake-ip 提示。

**已决定**:`SystemProxyHostChecked`、`DenyWhenProxied`、`ProxyMode`、`ProxyDetector`、`AllowFakeIpPolicy`、`BlockReason::ProxyPolicy` 已从 `flowy-net` 删除,传输层固定直连。

**待你决定**:robots.txt 与 DOM 限额可进一步简化,当前仍按原设计实现。

---

## 附录：原始技术底稿与历史归档 (Historical & Technical Reference Archive)

> **归档说明**：以下完整保留本次变更前的 web-fetch.md 全文，供历史追溯与技术审计。正文与归档冲突时以正文为准。

---

# 联网工具 `web_fetch` · 技术方案

> **状态**:📋 计划(Phase 0 定稿 v3,尚未实现)
> **核心原则**:纯本地安全抓取,不引入 Firecrawl 或任何云端抓取兜底;模型只看到内置工具 `web_fetch`;SSRF 防护、数据外传防线、体积硬上限、隐藏元素纵深清洗、`robots.txt` 合规与全链路脱敏同时成立。

> 本文是 [web-tools.md](web-tools.md) 里程碑 M3 的展开。`web_fetch` 相关内容与 `web-tools.md` 冲突时以本文为准;`web-tools.md` 的附录 §5 与状态表在 Phase 5 回写。
> 本文基于 2026-12-02 的代码现状(分支 `feat/web-search-tools`)。设计评审的历史版本(v1、v2)未入库。

## 1. 背景与核心痛点

### 1.1 业务背景

`web_search` 只返回标题、URL 与摘要。调研时模型还需要读取页面正文。`web_fetch` 补上这一步,并保持 Flowy 本地优先的定位:抓取在用户本机完成,不经第三方抓取服务。

### 1.2 现状盘点(2026-12-02 代码核对)

| 检查项 | 现状 | 对 `web_fetch` 的影响 |
| --- | --- | --- |
| `flowy-agent/src/web_tools/` | M1 代码已存在:`mod`、`tool`、`types`、`untrusted`、`search/*`,但**只在分支 `feat/web-search-tools` 上,尚未合入 `origin/main`**(2026-12-02 核对:`origin/main` 下没有 `flowy-agent/src/web_tools`;该分支领先 `origin/main` 5 个提交、落后 7 个提交) | 复用 `untrusted.rs` 的包装思路与 `tool.rs` 的定义模式 |
| `handle/guards.rs` | `RESERVED_HOST_TOOLS` 已含 `web_search` 与 `web_fetch` | 保持不动 |
| `handle/observer.rs` | `redact_tool_target` 已对 `web_search`、`web_fetch` 返回空串,并有单测 | 保持不动 |
| `handle/submit.rs` | `ReadOnly` Worker 在 `web_access` 为真时只注册 `web_search`,提示词只提 `web_search` | 追加注册 `web_fetch` 并更新提示词 |
| `handle/router.rs`、`router_tests.rs` | `dispatch_work` 的 `web_access` 描述写的是 expose `web_search`;测试断言只多出 `web_search` | 同步改描述与断言 |
| 总开关 | `UiState.web_tools_enabled`(默认开)与 `set_web_tools_enabled` 已有;`flowy-app` 无任何调用 | 设置页与持久化未接,属于 M1 遗留项,需在 Phase 4 之前单独完成 |
| `flowy-net` | `blocking_client`、`async_client`、`configure_async`;无 SSRF 校验;`tokio` 未开 `net` | 新增 `safe_http.rs`,并补 `tokio` 的 `net`、`io-util`、`time`、`macros` |
| 根 `Cargo.toml` | `reqwest 0.12` 无 `stream`;`url`、`thiserror` 在 workspace 根;`tokio-util` 不在根,仅 `flowy-mcp` 与 `flowy-agent-core` 各自声明 `0.7` | `reqwest` 增开 `stream`;`tokio-util` 提升到 workspace 根 |
| `flowy-agent/Cargo.toml` | 无 `flowy-net`、`url`、`thiserror` | 需新增 |
| `BLOCKED.md` | 无联网相关条目 | 不是有意不做 |
| `deny.toml` | 不存在 | 没有自动许可证门禁,只能手工核对 |

### 1.3 三个痛点

1. **没有读取页面的能力**:只靠搜索摘要,模型无法核对原文。
2. **抓取天然危险**:SSRF、压缩炸弹、隐藏提示注入、通过 URL 外传本地数据,每一项都会让本地优先的应用变成攻击跳板。
3. **国内 Windows 环境特殊**:Clash 等工具的 TUN fake-ip 模式会把所有域名解析到 `198.18.0.0/15`,朴素的私网拦截会让这批用户完全不可用。

## 2. 方案全景与架构设计

### 2.1 拓扑

```mermaid
flowchart LR
    W["Worker ReadOnly<br/>web_access"] --> T["web_fetch 工具入口"]
    T --> G{"总开关与来源校验"}
    G -->|"拒绝"| B["disabled 或 blocked 或审批"]
    G -->|"放行"| S["FetchService<br/>重定向循环与限流"]
    S --> R["robots 缓存"]
    S --> H["SafeHttpClient fetch_once<br/>单跳安全传输"]
    H --> N["外部网站"]
    S --> X["净化与提取<br/>spawn_blocking"]
    X --> U["untrusted 包装与分片"]
    U --> W
```

### 2.2 目标与非目标

| 类别 | 内容 |
| --- | --- |
| 目标 | 本地抓取 HTML 与文本类资源并提取 Markdown;SSRF 与外传防线;体积、时间、并发硬上限;robots 合规;日志零 URL 零正文 |
| 非目标 | PDF 与二进制解析;JS 渲染(`needs_render` 只告知,不处理);Firecrawl 或云端兜底;让 `ReadWrite` Worker 联网;绕过 robots 的模型入参 |

### 2.3 架构不变量

1. `web_fetch` 只出现在 `ReadOnly` Worker 且 `web_access` 为真时;`read_write` 加 `web_access` 在派发时被拒(沿用 M1)。
2. `robots.txt` 拒绝是终态,任何情况下不降级到别的服务。
3. 来自网络的内容一律是不可信数据:先清洗、限长,再由 `untrusted.rs` 包装,才能进入模型上下文。
4. 日志、Sentry、遥测里不出现 URL、主机名、查询串与正文;错误类型的 `Display`、`Debug`、`source()` 同样如此。
5. 传输层 `flowy-net` 不依赖 `flowy-agent-core`。
6. 测试专用的放行机制只在 `test-support` feature 下存在,生产二进制永不启用。

## 3. 核心设计与模块规范

### 3.1 分层职责

`flowy-net::safe_http` 只暴露单跳接口 `fetch_once()`。重定向循环与每跳 `robots.txt` 检查统一由 `FetchService` 驱动,这样跨域跳转都能在每一跳之前完整执行 SSRF 预检、robots 检查与跳数累计。

| 层 | 位置 | 职责 |
| --- | --- | --- |
| 工具入口 | `web_tools/tool.rs` | 总开关、入参校验、URL 来源校验(防外传)、调用 `FetchService`、按 `start_index` 与 `max_chars` 切片、经 `untrusted.rs` 包装 |
| 编排 | `web_tools/fetch/service.rs` | 全局与每主机并发限流、总 deadline、取消适配、会话级结果缓存、`for hop in 0..=5` 循环 |
| 单跳传输 | `flowy-net/src/safe_http.rs` | IP 字面量预检、DNS 解析即校验、代理模式、响应头校验、流式解压与双级体积上限 |
| 净化 | `web_tools/fetch/{extract,shell_detect}.rs` | 带信号量的 `spawn_blocking` 内按固定顺序解码、清洗、提取、检测空壳 |

```mermaid
sequenceDiagram
    autonumber
    participant M as 模型
    participant T as web_fetch 入口
    participant S as FetchService
    participant R as RobotsCache
    participant H as SafeHttpClient
    participant X as 提取层
    M->>T: url max_chars start_index
    T->>T: 总开关 URL 校验 来源校验
    T->>S: fetch request cancel
    S->>S: 查会话缓存
    loop 每一跳 最多 5 跳
        S->>S: URL 预检
        S->>R: 检查该 origin 的 robots
        R->>H: 必要时抓取 robots.txt
        S->>H: fetch_once
        H-->>S: 响应字节 或 重定向目标
    end
    S->>X: 解码 清洗 提取
    X-->>S: Markdown 与 DomStats
    S-->>T: FetchOutcome
    T-->>M: 不可信信封
```

### 3.2 SSRF 防护与代理模式

**IP 校验(`IpPolicy`,默认 `StrictPublicIpPolicy`)**

- IPv6 先 `to_canonical()`,把 IPv4-mapped 还原成 IPv4 再校验。
- IPv4 拒绝:`0.0.0.0/8`、`10.0.0.0/8`、`100.64.0.0/10`、`127.0.0.0/8`、`169.254.0.0/16`、`172.16.0.0/12`、`192.0.0.0/24`、`192.0.2.0/24`、`192.88.99.0/24`、`192.168.0.0/16`、`198.18.0.0/15`、`198.51.100.0/24`、`203.0.113.0/24`、`224.0.0.0/4`、`240.0.0.0/4`、`255.255.255.255`。
- IPv6 用白名单:只放行 `2000::/3`,再扣除 `2001:db8::/32`、`2002::/16`(6to4)、`2001::/32`(Teredo)。其余全部拒绝,包括 `64:ff9b::/96`(NAT64)、`fc00::/7`、`fe80::/10`、`fec0::/10`、`ff00::/8`。纯 IPv6 加 DNS64 的网络暂不支持,属明确取舍。
- `reqwest` 对 IP 字面量主机不会调用自定义 `Resolve`。因此每一跳先检查 `Url::host()`,是 `Host::Ipv4` 或 `Host::Ipv6` 就直接走 `IpPolicy`。十进制、十六进制写法会被 `url` 规范化成 `Host::Ipv4`,同样覆盖。
- 域名由 `SafeDnsResolver`(`tokio::net::lookup_host`)解析全部 A 与 AAAA,过滤后只把通过校验的 `SocketAddr` 交给连接器。

**代理模式(`ProxyMode`)**

| 模式 | 行为 | 适用 |
| --- | --- | --- |
| `DirectOnly`(默认) | 固定 `.no_proxy()` 直连,完整本地 DNS 与 IP 校验。解析命中 `198.18.0.0/15` 返回 `blocked (fake_ip_detected)`,并提示可开启 `DirectAllowFakeIp` | 无代理或不依赖代理的用户 |
| `DirectAllowFakeIp` | 仍直连,但允许解析到 `198.18.0.0/15`;其余私网段照常拒绝;IP 字面量仍按严格策略;主机名黑名单、scheme、userinfo、URL 来源校验全部保留 | Clash TUN 等 fake-ip 用户 |
| `SystemProxyHostChecked` | 复用系统代理;本地校验 scheme、userinfo、主机名黑名单、URL 来源;仍做一次本地 `lookup_host`,解析到私网(`198.18.0.0/15` 除外)则拒绝;本地解析失败不拒绝 | 必须走代理才能出网的用户 |
| `DenyWhenProxied` | 检测到系统代理即 `blocked (proxy_policy)` | 高安全策略 |

- `DirectAllowFakeIp` 与 `SystemProxyHostChecked` 下,最终出口 IP 由 TUN 或代理在外部解析,本地无法证明它不是内网。这两个模式默认关闭,设置页必须披露这一点。
- 主机名黑名单:`localhost`、`*.localhost`、`*.local`、`*.localdomain`、`*.internal`。
- 默认的 `DirectOnly` 不读取系统代理。直连失败且检测到系统代理时,错误里提示切换到 `SystemProxyHostChecked`。

**重定向与 URL 规则**

- 仅 `http` 与 `https`;拒绝 `userinfo`;总长度超过 `2_048` 字节或 query 超过 `512` 字节的 URL 拒绝。
- `reqwest::Client` 固定 `.redirect(Policy::none())`。
- 只跟随 `301`、`302`、`303`、`307`、`308`。每一跳重新做 URL 预检、robots 与 IP 校验。

### 3.3 流式解压与体积上限

| 参数 | 默认值 | 超限行为 |
| --- | --- | --- |
| `connect_timeout` | `5s` | `timeout` |
| `total_deadline` | `15s`,覆盖整条多跳链与读取 | `timeout` |
| `max_compressed_bytes` | `2 MiB`,**仅对 gzip、br、deflate** | `too_large` |
| `max_decompressed_bytes` | `4 MiB`;`identity` 响应也按此值限制 | `too_large` |
| `robots_max_bytes` | `512 KiB`,独立 `3s` 超时 | 按 §3.4 口径 |

- 禁止 `AsyncReadExt::take` 判超限(到上限只会返回 EOF,造成静默截断)。用自定义 `BoundedReader`,多读到 `limit + 1` 字节就返回 `ResponseTooLarge`。
- `Content-Length` 先预检,超限不读 body;实际读取仍以流式计数为准。
- `Content-Encoding` 最多 2 层已知编码(`gzip`、`br`、`deflate`),其余返回 `unsupported_encoding`。
- 请求头固定:`Accept-Encoding: gzip, br, deflate`,`User-Agent: FlowyBot/1.8 (+https://flowy.app/bot)`,以及明确的 `Accept`。
- `fetch_once()` 接收 `tokio_util::sync::CancellationToken`,在发送请求与每个 chunk 的 `select!` 里监听取消。

**`Content-Type` 策略**

| 类别 | 类型 | 处理 |
| --- | --- | --- |
| HTML | `text/html`、`application/xhtml+xml` | 净化与提取 |
| 文本 | `text/plain`、`text/markdown`、`text/csv`、`application/json`、`application/xml`、`text/xml`、`application/rss+xml`、`application/atom+xml`、`application/*+json`、`application/*+xml` | 解码后直出(`raw_text`);只按 `Content-Type` 的 `charset` 解码,缺省按 UTF-8,不做 meta 嗅探 |
| 其他 | 缺失 `Content-Type`、PDF、图片、音视频、压缩包 | 读头即拒,返回 `unsupported_content_type`,不读 body;PDF 解析是非目标 |

### 3.4 `robots.txt`

- 产品 token 是 `"FlowyBot"`:`texting_robots::Robot::new("FlowyBot", &body)`;HTTP `User-Agent` 仍是完整串。
- 缓存键 `(scheme, host, port)`,容量 `512`,TTL `15min`;`5xx` 与超时的负缓存 `60s`。
- 抓取 `/robots.txt` 必须走 `SafeHttpClient::fetch_once()`。

| robots 响应 | 结果 |
| --- | --- |
| `2xx` | 交给 `texting_robots` 解析 |
| `404`、`410` | 允许 |
| `401`、`403` | 视为不可用,允许(遵循 RFC 9309,避免 WAF 对 bot UA 返回 403 造成大面积误杀);若正文请求本身返回 403,则由 `http_error` 报告 |
| `5xx`、超时、超 `512 KiB`、超过 5 跳重定向 | 保守拒绝,缓存 `60s` |
| 重定向 | 最多 5 跳,每跳做 URL 预检与 IP 校验,但跳转本身不再递归查 robots;缓存键仍用原始 origin |

### 3.5 净化与提取

在带信号量(默认 `2`)的 `spawn_blocking` 中按固定顺序执行,阶段之间检查取消:

1. **解码**:`Content-Type` 的 `charset` → 前 `1_024` 字节的 `<meta charset>` → UTF-8;解码后文本上限 `4 MiB`。
2. **解析与 DOM 限额**:元素数上限 **`50_000`**(同步传给 `dom_smoothie::Config::max_elements_to_parse`),嵌套深度上限 `128`,超限返回 `too_large`。
3. **清洗前采集 `DomStats`**:`<script>` 总字节、`<noscript>` 提示文本、`#root`、`#app`、`#__next`、`#__nuxt` 的可见文本长度、`<meta http-equiv="refresh">`(排除 `<noscript>` 子树内的 refresh)。
4. **清洗隐藏节点**:移除 `script`、`style`、`template`、`noscript`、`iframe`、`svg`、`canvas`、`[hidden]`、`[aria-hidden="true"]`,以及内联 `style` 命中下列精确正则的节点:
   - `(?i)\bdisplay\s*:\s*none\b`
   - `(?i)\bvisibility\s*:\s*hidden\b`
   - `(?i)\bopacity\s*:\s*0(?:\.0+)?(?:\s*(?:!important)?\s*(?:;|$))`
   - `(?i)\bfont-size\s*:\s*0(?:\.0+)?(?:px|em|rem|%)?(?:\s*(?:!important)?\s*(?:;|$))`(不匹配 `0.875rem`、`0.9em`)
5. **相对链接转绝对**:`<base href>`,没有就用 `final_url`;`alt`、`title`、`aria-label` 限长(单属性最多 `120` 字符)。
6. **提取与转换**:`dom_smoothie::Readability`(`strict_visibility: true`)→ `htmd`;非文章页回退清洗后的 `<body>`;剥离 `data:image/...;base64,...`,折叠连续空行。
7. **JS 空壳检测** `detect_js_shell()`:基于步骤 3 的 `DomStats` 与步骤 6 的 Markdown。命中返回 `needs_render`。

清洗只是尽力而为的纵深防御,不是安全边界(无法求值外部 CSS、`<style>` 选择器、`left:-9999px`、`clip`、`color:transparent` 等)。主防线是 `untrusted.rs` 的结构化信封、唯一边界分隔符,以及对正文里伪造边界串的中和。

**`<meta http-equiv="refresh">`**:仅当延迟 ≤ `5s` 且提取出的可见文本少于 `200` 字符时才跟随;与 HTTP 重定向共用 5 跳上限;目标 URL 同样过预检与 robots;每次再解析都要重新取信号量并计入总 deadline。

**`needs_render`**:工具描述与系统提示词要求模型收到后不要重试同一 URL,改用 `web_search` 找其他来源,或告诉用户该页面需要浏览器渲染。

### 3.6 数据外传防线

`ReadOnly` Worker 同时拥有私有本地数据(`read_file`、`glob`、`grep`)、不可信输入和对外通信(`web_fetch`)。被注入的网页可诱导模型把本地内容拼进 `https://evil.com/?q=...`。

1. **URL 来源校验(核心防线)**:宿主维护受信任 URL 集合,目标 URL 规范化后命中集合才自动放行,否则返回 `blocked (exfil_approval_required)` 或走 `PendingCard::ToolApproval`。集合包含:
   - 本会话内所有用户消息里的 URL;
   - 本会话 `web_search` 返回的 URL;
   - 本会话已成功抓取页面中的链接,且与该页面同 origin(scheme、host、port 精确相同)。
2. **Worker 的受信集合来自 Router 会话里的用户消息**,由宿主在派发时写入 Worker 会话,**不从 `dispatch_work` 的 brief 文本提取**(brief 由模型生成,可被注入)。
3. **规范化规则(仅用于比较)**:scheme 与 host 转小写,host 转 IDNA,去默认端口,去 fragment;path 与 query 原样保留。从用户消息提取 URL 时处理 Markdown 链接、`<url>` 包裹,并剥掉尾随标点。
4. **重定向目标沿用原请求的授权**,但每一跳的 query 仍受 `512` 字节上限约束。
5. **UI 展示完整 URL**:工具调用卡片与审批卡片展示将访问的完整 URL。日志与遥测脱敏边界不变,聊天投影与会话历史保留。

### 3.7 对模型的接口

入参:

```json
{
  "type": "object",
  "properties": {
    "url": { "type": "string", "description": "The http or https URL to fetch." },
    "max_chars": { "type": "integer", "minimum": 500, "maximum": 24000, "description": "Maximum characters to return (default 8000)." },
    "start_index": { "type": "integer", "minimum": 0, "description": "Character offset for continuing a truncated page (default 0)." }
  },
  "required": ["url"],
  "additionalProperties": false
}
```

出参沿用 `untrusted.rs` 的固定信封字段,并增加 `requested_url`、`final_url`、`title`、`content`(带唯一边界标记)、`truncated`、`total_chars`、`next_offset`、`extractor`。

| `status` | 附加字段 | 触发条件 |
| --- | --- | --- |
| `ok` | `title`、`content`、`truncated`、`total_chars`、`next_offset`、`extractor` | 成功 |
| `needs_render` | `reason` | 命中空壳规则 |
| `robots_disallowed` | 无 | robots 拒绝(终态) |
| `disabled` | 无 | 总开关关闭 |
| `blocked` | `reason` | 见下 |
| `unsupported_content_type` | 无 | 缺失或不支持的类型 |
| `unsupported_encoding` | 无 | 未知或超过 2 层的 `Content-Encoding` |
| `too_large` | 无 | 超体积、元素数或深度上限 |
| `http_error` | `http_status` | 远端 4xx、5xx,不含远端正文 |
| `timeout` | 无 | 连接或总 deadline 超时 |
| `cancelled` | 无 | 用户取消 |
| `transport_error` | `error_kind` | DNS、TLS、断连等 |

`blocked.reason` 取值:`private_address`、`fake_ip_detected`、`proxy_policy`、`redirect_limit`、`invalid_scheme`、`userinfo_not_allowed`、`url_too_long`、`host_not_allowed`、`exfil_approval_required`。Rust 枚举为 `BlockReason`,序列化为 snake_case。

结果缓存:键为 `(session_id, normalized_url)`,严格按会话隔离;缓存对象是净化后的完整 Markdown 加元信息;TTL `10min`,容量 `64`。`start_index` 续读直接命中缓存。

### 3.8 并发与限流

`FetchService` 全局并发 `4`、每主机 `2`;`spawn_blocking` 解析信号量 `2`。用于防止 `is_concurrency_safe` 让模型并发打满连接与阻塞线程池。

### 3.9 脱敏红线

- 范围:`tracing`、Sentry 与面包屑、遥测 outbox,以及所有错误类型的 `Display`、`Debug`、`source()` 链。
- `SafeHttpError` 与 `FetchError` 不得用 `#[from]` 或 `#[error(transparent)]` 包装 `reqwest::Error`;映射为自有枚举,不以 `reqwest::Error` 作为 `source()`,并先调用 `without_url()`。
- `FetchRequest`、`FetchOutcome`、`FetchError`、`SafeHttpError` 全部手写 `Debug`,只输出状态、错误类别、`http_status`、字节数、耗时。
- 接收 URL、参数或正文的函数不得使用不带 `skip_all` 的 `#[instrument]`。
- `tracing` 字段只记录 `tool`、`status`、`extractor`、`bytes`、`elapsed_ms`。

## 4. 关键决策与权衡矩阵

| 编号 | 决策点 | 选定方案 | 放弃的替代方案与理由 |
| --- | --- | --- | --- |
| **D1** | fake-ip 用户 | **新增 `DirectAllowFakeIp`,用户显式开启,默认关** | ❌ 一律放行 `198.18.0.0/15`:对所有用户削弱 SSRF 防护;❌ 一律拒绝:Clash TUN 用户几乎完全不可用;❌ 引导用户改用系统代理模式:TUN 用户没有系统代理可复用 |
| **D2** | robots.txt 重定向 | **最多 5 跳,每跳做 IP 校验,跳转本身不再查 robots,超限按保守拒绝** | ❌ robots 只走单跳:`example.com` 到 `www.example.com` 的 301 很常见,会被误判;❌ 递归查 robots:可能死循环 |
| **D3** | DOM 元素上限 | **`50_000`,深度 `128`** | ❌ 保留 `10_000`:实测 5 个页面中,最大一个的 `<tag` 计数是 27,757,会被误杀;❌ 提到 `100_000` 以上:没有实测依据,阻塞线程风险变大 |
| **D4** | identity 响应体积 | **`identity` 按 `4 MiB` 限制,只对 gzip、br、deflate 用 `2 MiB`** | ❌ 一律 `2 MiB`:实测最大页面原文约 1.76 MiB,余量不足 |
| **D5** | 来源校验放行范围 | **用户消息 + `web_search` 结果 + 已抓页面的同 origin 链接** | ❌ 仅用户消息与搜索结果:模型顺着正文链接读下去每次都要审批,调研不可用;❌ 放行所有页面内链接:跨 origin 链接就是外传通道 |
| **D6** | Worker 受信集合来源 | **来自 Router 会话的用户消息,派发时由宿主写入** | ❌ 从 `brief` 提取:brief 由模型生成,可被注入 |
| **D7** | 默认代理行为 | **`DirectOnly` 永远直连,不读系统代理** | ❌ 默认跟随系统代理:本地无法证明出口 IP,削弱 SSRF 防护 |
| **D8** | `<meta refresh>` | **按重定向处理,限延迟与正文长度,排除 `<noscript>`** | ❌ 一律返回 `needs_render`:它本质是重定向;❌ 无条件跟随:可构成循环并绕过上限 |
| **D9** | 日志脱敏边界 | **日志、遥测、错误链脱敏;聊天投影与会话历史保留** | ❌ 连聊天投影也隐去:需改产品行为,且模型历史里本来就有 |
| **D10** | 总开关持久化 | **作为 M1 遗留项在 Phase 4 之前单独一个 PR 完成** | ❌ 与 `web_fetch` 混在一个 PR:设置类改动应保持最小 |
| **D11** | 依赖 | **DNS 用 `tokio::net::lookup_host`;缓存手写约 60 行;新增 5 个外部 crate** | ❌ `hickory-resolver`:绕过 OS 解析器,对 VPN 与分流 DNS 不友好;❌ `moka`:只承载两个小缓存,后台线程让单测不确定 |
| **D12** | 文本类型白名单 | **显式列表加 `+json`、`+xml` 后缀** | ❌ 放行所有 `text/*`:会把 CSS 与 JS 当正文返回 |

## 5. 依赖与许可证

仓库是 Apache-2.0,`CONTRIBUTING.md` 要求引入前核对许可证、确认运行时或构建时确实需要,来源不明则不引入。

| Crate | 归属 | 许可证 | 核对依据 | 备注 |
| --- | --- | --- | --- | --- |
| `async-compression` | `flowy-net` | MIT / Apache-2.0 | lib.rs 页面 | 观察到 `0.4.51`;开 `tokio`、`gzip`、`brotli`、`deflate` |
| `encoding_rs` | `flowy-agent` | (Apache-2.0 OR MIT) AND BSD-3-Clause | lib.rs 页面 | 观察到 `0.8.44` |
| `texting_robots` | `flowy-agent` | MIT / Apache-2.0 | lib.rs 页面 | 观察到 `0.2.2`,最近一次发布是 2023-03,维护活跃度偏低;只用纯解析 API,必要时可替换 |
| `dom_smoothie` | `flowy-agent` | MIT | 仓库 README 的 License 段 | 版本以 `cargo add` 时为准 |
| `htmd` | `flowy-agent` | Apache-2.0 | lib.rs 页面与仓库许可证头 | 观察到 `0.5.6` |

- 以上 5 个直接依赖的许可证与本仓库兼容。
- **传递依赖尚未核对**:仓库没有 `deny.toml`。Phase 1 与 Phase 2 引入依赖后,必须用 `cargo tree` 与 `Cargo.lock` 逐个核对新增的传递依赖,并把结论补回本节。
- 版本号取自 2026-12-02 抓取的 lib.rs 页面,实际锁定版本以 `Cargo.lock` 为准。

## 6. 验收标准与验证矩阵

所有测试基于 `flowy-net` 的 `test-support` feature、本地 `tokio::net::TcpListener` 与本地 fixture,零外部网络依赖。

| 编号 | 场景 | 核心断言 |
| --- | --- | --- |
| TC-WF-01 | 正常 HTML 与相对链接补全 | `ok`、不可信信封、标题与 Markdown;相对 `href`、`src` 变绝对 URL |
| TC-WF-02 | `Content-Type` 白名单 | 文本类直出;缺失类型、PDF、图片返回 `unsupported_content_type` 且不读 body |
| TC-WF-03 | IP 字面量拦截 | `127.0.0.1`、`[::1]`、`169.254.169.254`、`2130706433`、`0x7f000001`、`[::ffff:127.0.0.1]` 在请求前返回 `blocked (private_address)` |
| TC-WF-04 | DNS rebinding | `FakeDnsResolver` 首次公网、二次内网;连接只用已校验 IP |
| TC-WF-05 | 特殊与内嵌段 | TEST-NET、`192.88.99.1`、CGNAT、NAT64、6to4、Teredo、ULA、链路本地全部拦截 |
| TC-WF-06 | fake-ip 与四种代理模式 | `DirectOnly` 命中 `198.18.0.1` 返回 `fake_ip_detected`;`DirectAllowFakeIp` 放行 `198.18.x.x` 但仍拒 `10.x`;`SystemProxyHostChecked` 本地解析到私网被拒;`DenyWhenProxied` 返回 `proxy_policy` |
| TC-WF-07 | URL 合法性 | `userinfo`、非 http(s)、超长 URL、超长 query、`localhost` 类主机名均 `blocked` |
| TC-WF-08 | 重定向上限 | 超过 5 跳返回 `redirect_limit`;重定向到内网或不同端口会重新校验 |
| TC-WF-09 | `limit + 1` | 恰好 `max_decompressed_bytes + 1` 字节与压缩炸弹都返回 `too_large`,不静默截断 |
| TC-WF-10 | 编码与 `Content-Length` | 未知或超 2 层的 `Content-Encoding` 返回 `unsupported_encoding`;`Content-Length` 超限提前拒收;声明偏小实际超限由流式计数拦住 |
| TC-WF-11 | identity 上限 | 约 `3 MiB` 的 identity 响应返回 `ok`;超过 `4 MiB` 返回 `too_large` |
| TC-WF-12 | slow-loris 与取消 | 慢速流触发 `timeout`;触发取消立即中止并返回 `cancelled` |
| TC-WF-13 | 字符集 | GBK、Shift_JIS 正确转 UTF-8;`raw_text` 路径按 `charset` 解码 |
| TC-WF-14 | robots token 与缓存 | `"FlowyBot"` 与 `*` 匹配正确;`Disallow` 返回 `robots_disallowed`;同源二次请求只抓一次 `/robots.txt` |
| TC-WF-15 | robots 状态码与跨域 | A 域重定向到 B 域时对 B 域查 robots;`404`、`403` 允许;`5xx`、超时、超 `512 KiB` 保守拒绝 |
| TC-WF-16 | robots 重定向 | `/robots.txt` 的 301 被跟随;超过 5 跳按保守拒绝;跳转目标指向内网被拦截 |
| TC-WF-17 | 隐藏元素清洗 | 各隐藏写法被剥离;`font-size:0.875rem`、`0.9em` 正文不被误删 |
| TC-WF-18 | 边界防伪造与属性限长 | 正文里伪造的边界串被中和;超长 `alt`、`title` 被截断 |
| TC-WF-19 | DOM 限额 | 深度超 `128` 或元素超 `50_000` 返回 `too_large`;5 个基准页面的 fixture 全部不被误杀 |
| TC-WF-20 | JS 空壳 | 空 `#root`、`<noscript>` 提示页返回 `needs_render`;普通短文章返回 `ok`;`<noscript>` 内的 refresh 被忽略 |
| TC-WF-21 | meta refresh | 延迟 ≤ 5s 且正文少时按重定向跟随并计跳数;延迟过长或正文充足时不跟随 |
| TC-WF-22 | 截断、续读与缓存隔离 | 中文按 `char_indices` 截断无 panic;`start_index` 命中缓存;不同 `session_id` 不共享 |
| TC-WF-23 | 来源校验与规范化 | 用户消息与搜索结果中的 URL 放行;同 origin 链接放行;跨 origin 与模型拼造的 URL 被拦;大小写、默认端口、fragment、尾随标点规范化后命中 |
| TC-WF-24 | Worker 受信集合来源 | `brief` 里出现的 URL 不会进入受信集合;Router 会话用户消息里的 URL 会 |
| TC-WF-25 | 权限与总开关 | 总开关关时零网络调用;`ReadOnly` 加 `web_access` 同时挂载 `web_search` 与 `web_fetch`;普通 `ReadOnly` 不可见;`ReadWrite` 加 `web_access` 被拒 |
| TC-WF-26 | 并发限流 | 超过全局与每主机上限的请求排队,不打爆连接与 `spawn_blocking` |
| TC-WF-27 | 零 URL 脱敏 | `redact_tool_target` 返回空串;`{}`、`{:?}`、`{:#?}` 与整条 `source()` 链均不含 URL、查询串、正文 |
| TC-WF-28 | 仓库门禁 | `bun scripts/check-ui-contracts.mjs`、`cargo clippy --all-targets -- -D warnings`、`cargo fmt --all -- --check` 全绿 |

**验证梯子**:`cargo check -p flowy-net -p flowy-agent --lib --tests` → `cargo test -p flowy-net` → `cargo test -p flowy-agent -- --test-threads=1` → `cargo check -p flowy-desktop` → `bun scripts/check-ui-contracts.mjs` → `cargo clippy --all-targets -- -D warnings`。同一 worktree 不并发运行多个 `cargo`。

## 7. 实施路线图

| 阶段 | 范围 | 退出标准 |
| --- | --- | --- |
| Phase 0 | 本文定稿、许可证核对;已确认 M1 未合入 `origin/main`,分支基线见 §8 第 4 项 | 本文合入 |
| Phase 1 | `flowy-net` 单跳传输层与 `test-support` | `cargo test -p flowy-net` 与 clippy 全绿 |
| Phase 2 | `fetch/{types,extract,shell_detect}.rs` 与 fixture | `web_tools::fetch::extract` 与 `shell_detect` 测试全绿 |
| Phase 3 | `fetch/{cache,robots,service}.rs` | `cargo test -p flowy-agent --lib web_tools::fetch -- --test-threads=1` 全绿 |
| Phase 4a(前置) | M1 遗留项:总开关设置页与持久化,披露“查询词与 URL 会发给第三方” | 独立 PR |
| Phase 4 | `tool.rs`、`untrusted.rs`、来源校验、`submit.rs` 与 `router.rs` 的挂载与提示词、`router_tests.rs` 断言、代理模式设置、23 个 locale | `cargo test -p flowy-agent -- --test-threads=1`、`cargo check -p flowy-desktop`、`bun scripts/check-ui-contracts.mjs` 全绿 |
| Phase 5 | 补齐 TC-WF-01~28、全量门禁、手动验收(真实站点、系统代理、fake-ip)、回写 `web-tools.md` | 全部通过 |

**实现时需实测的点**

- `reqwest 0.12` 的 `.no_proxy()` 与自定义 `dns_resolver` 组合时的行为,以及 `stream` feature 下 `bytes_stream()` 的可用性。
- `flowy_agent_core::CancelToken` 能否取得内部的 `CancellationToken`;若不能,在 `FetchService` 里用一个桥接任务等待 `cancelled()` 并取消子 token。
- `dom_smoothie` 的元素计数口径与 §3.5 的 `<tag` 计数是否一致;Phase 2 用 5 个基准页面复测,若口径更大则上调,上限不超过 `100_000`。
- `texting_robots` 对产品 token 与 `*` 的匹配。

## 8. 待决事项

1. “用户明确贴出的链接是否允许绕过 robots”:本方案不提供 `bypass_robots` 入参,该问题继续作为 `web-tools.md` 待决项。
2. `web_search` 的查询词本身也能携带本地数据发给搜索服务,这不属于本文范围,建议在 `web-tools.md` 的威胁模型里单独记录。
3. 纯 IPv6 加 DNS64 网络的支持。
4. **分支基线**:M1 未合入 `origin/main`,而且 M1 已经改了 `flowy-net`(提交 `08dea253b` 新增 `async_client`、`configure_async`、`apply_proxy_async`,并改动 `proxy.rs` 与 `Cargo.toml`)。Phase 1 要改的正是这几个文件,基于 `origin/main` 会冲突;Phase 2、Phase 3 的 `web_tools/fetch/` 也挂在 M1 才有的 `web_tools/mod.rs` 下。因此 **Phase 1 到 Phase 3 都基于 `feat/web-search-tools` 叠加**,PR 以 M1 为前置。M1 合入 `origin/main` 后,把这些分支 rebase 到 `origin/main` 并改 PR 目标。

## 9. Phase 1 实现记录与设计偏差(2026-12-02)

`flowy-net` 的单跳传输层已按 §3.2、§3.3 实现,`cargo test -p flowy-net` 33 项通过,`clippy -D warnings` 与 `fmt --check` 通过,依赖 `flowy-net` 的 `flowy-mcp`、`flowy-auth`、`flowy-ota`、`flowy-skills`、`flowy-obs` 仍能编译。与前文有以下偏差,以本节为准:

1. **钉住 IP 的方式**:没有实现 `reqwest::dns::Resolve`。每一跳新建一个 `reqwest::Client`,域名由 `SafeDnsResolver` 解析一次、过滤非公网地址,再用 `resolve_to_addrs` 把连接钉住到过滤后的地址。这样不依赖 `reqwest` 内部怎样包装自定义解析器的错误,也没有第二次解析。代价是每一跳不复用连接池。
2. **`deflate` 用 zlib 解码器**:HTTP 的 `deflate` 实际是 zlib 封装,不是裸 deflate。`async-compression` 开启的 feature 是 `tokio`、`gzip`、`zlib`、`brotli`。
3. **错误类型**:`SafeHttpError`、`BlockReason`、`TransportKind` 都是 `Copy` 的纯类别枚举,不含任何字符串,`Display` 与 `Debug` 无法带出 URL。`BlockReason` 现在定义在 `flowy-net`,只含传输层原因;`redirect_limit` 与 `exfil_approval_required` 留给 Phase 2 的 `fetch` 层补充。
4. **`FetchOptions`**:`fetch_once` 的每次调用带自己的超时、是否强制 `Content-Type`、压缩上限与解压上限。页面与 `robots.txt` 用 `SafeHttpPolicy` 提供的两组预设,`identity` 响应按解压上限限制(D4)。
5. **`BoundedReader`**:超限时返回错误前回退缓冲区,满足 `AsyncRead` 出错时不得改动缓冲区的约定;同时置共享标志位,调用方据此区分“超限”和其他读失败。
6. **依赖**:`async-compression`、`futures-util`、`tokio-util`(`io` feature)提升到 workspace 根;`reqwest` 增开 `stream`。

**传递依赖许可证(已核对)**:`alloc-no-stdlib`、`alloc-stdlib` 为 BSD-3-Clause;`brotli` 为 BSD-3-Clause AND MIT;`brotli-decompressor` 为 BSD-3-Clause/MIT;`async-compression`、`compression-codecs`、`compression-core` 为 MIT OR Apache-2.0。全部与 Apache-2.0 仓库兼容。`Cargo.lock` 里同时有 `brotli` 8.x(既有)与 9.x(本次新增),可在之后统一。§5 里“传递依赖尚未核对”对 `flowy-net` 这一批已完成;`flowy-agent` 那一批(`encoding_rs`、`texting_robots`、`dom_smoothie`、`htmd`)仍待 Phase 2 引入后核对。

**尚未验证,留到 Phase 5 手动验收**:

- 钉住 IP 后的真实 HTTPS 请求(SNI 与证书校验按域名)。现有测试只覆盖明文 HTTP。
- `SystemProxyHostChecked` 在真实系统代理下的行为。
- Clash TUN fake-ip 环境下 `DirectOnly` 的报错与 `DirectAllowFakeIp` 的放行。
