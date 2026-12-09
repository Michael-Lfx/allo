# Agent Store 体系全景与工程文档导航总览（Master Documentation Portal）

> 状态：导航总览（全目录 54 份文档：50 份编号方案 + 4 份总纲/索引）
>
> 当前版本：`0.1.0-beta.15` | 协议契约指纹：`fp-22` | 核心方法计数：双端映射 57 / 仅 WebSocket 27（合计 84 个协议方法）
>
> 核心原则：**系统唯一的执行底盘为 Allo；所有对外接口收敛至 App Server Protocol v1；运行时严格保证版本不可变冻结与零凭据泄漏；所有技术方案均配备清晰架构图、决策矩阵与历史底稿归档。**

---

## 1. 体系全景与架构地图

Agent Store 是一套本地优先（Local-first）的自动化智能体资产交易、管理与协同调度底座。整个工程技术文档体系涵盖从“底层执行适配”到“顶层多端消费”的 5 大逻辑域：

```mermaid
flowchart TD
    subgraph D1["1. 核心架构基线"]
        A00["00-架构决策"]
        A01["01-领域模型"]
        A04["04-运行时适配器"]
        A05["05-AppServer协议"]
        A06["06-OAuth与安全"]
        A07["07-TypeScript SDK"]
        A08["08-Web集成"]
        A10["10-公共契约"]
    end

    subgraph D2["2. 资产与市场规范"]
        A02["02-导入器规格"]
        A03["03-兼容性矩阵"]
        A17["17-插件规范"]
        A18["18-市场规范"]
        A30["30-市场Zip托管"]
        A36["36-商店条目更新"]
        A37["37-市场下载策略"]
        A43["43-分类与标签"]
        A44["44-类别透出"]
        A51["51-导出图标"]
        A52["52-技能连接器依赖"]
    end

    subgraph D3["3. 客户端与交互体验"]
        A11["11-WebUI生产就绪"]
        A12["12-SDK封装方案"]
        A19["19-Codex体验对齐"]
        A22["22-WebUI生产化立项"]
        A28["28-输入区连接器开关"]
        A31["31-SDK入口命名"]
        A35["35-SDK导出助手"]
        A49["49-目录检索与使用提示"]
        A50["50-四类实体多语言展示"]
        A53["53-SDK存储复用与瘦身"]
    end

    subgraph D4["4. 研发计划与工程门禁"]
        A09["09-发布准入门禁"]
        A13["13-P0收尾执行计划"]
        A15["15-四链路与词汇对齐"]
        A16["16-全链路主计划"]
        A21["21-开放决策书"]
        A23["23-兼容报告实现"]
        A25["25-发布操作手册"]
        ATC["test-cases-测试总索引"]
    end

    subgraph D5["5. 扩展集成与系统安全"]
        A14["14-二进制瘦身"]
        A20["20-工具注入策略"]
        A24["24-外部Agent访问"]
        A26["26-工具签名与授权"]
        A27["27-会话绑定方案"]
        A29["29-随调用指定模型"]
        A32["32-专家导出规范"]
        A33["33-内置记忆总开关"]
        A34["34-连接器用户凭据"]
        A45["45-MCP授权现状"]
        A46["46-授权入口修复"]
        A47["47-auth_mode语义"]
        A48["48-连接器市场token"]
    end

    D1 --> D2
    D2 --> D4
    D1 --> D3
    D3 --> D4
    D1 --> D5
    D5 --> D4
```

---

## 2. 结构化文档索引矩阵

### 2.1 核心架构基线（Foundation Baselines）
奠定系统整体边界、领域实体、通信协议与安全核心机制。

| 文档编号与标题 | 核心技术要点 | 现行状态 |
| :--- | :--- | :--- |
| [`00-architecture-decision.md`](file:///c:/workspace/allo/docs/agent-store/00-architecture-decision.md) | 系统 5 层拓扑、AD-01~10 核心决策、Phase 0 验证阶梯 | 🧊 核心基线 |
| [`01-domain-model.md`](file:///c:/workspace/allo/docs/agent-store/01-domain-model.md) | 实体拓扑 ER 图、三层映射状态机、资源生命周期收敛 | 🧊 核心基线 |
| [`04-flowy-agent-store-runtime-adapter.md`](file:///c:/workspace/allo/docs/agent-store/04-flowy-agent-store-runtime-adapter.md) | 8 步装配流水线、分段提示词注入、Leader planned DAG 编排 | 🧊 核心基线 |
| [`05-flowy-agent-store-app-server-protocol.md`](file:///c:/workspace/allo/docs/agent-store/05-flowy-agent-store-app-server-protocol.md) | 统一协议 v1、双模传输（WS/HTTP）、`fp-22` 指纹、双端映射 57 / 仅 WebSocket 27（合计 84 协议方法） | ✅ 现行规范 |
| [`06-connector-oauth-security.md`](file:///c:/workspace/allo/docs/agent-store/06-connector-oauth-security.md) | 进出站双向鉴权隔离、401 互斥静默刷新、STDIO 沙箱 | 🧊 核心基线 |
| [`07-typescript-sdk.md`](file:///c:/workspace/allo/docs/agent-store/07-typescript-sdk.md) | Monorepo 多包拓扑、WS 握手状态机、`launchHarness` 进程托管 | ✅ 现行规范 |
| [`08-flowy-web-integration.md`](file:///c:/workspace/allo/docs/agent-store/08-flowy-web-integration.md) | 主进程/渲染进程安全边界、弱通知+权威重读同步模型 | 🧊 核心基线 |
| [`10-public-contracts.md`](file:///c:/workspace/allo/docs/agent-store/10-public-contracts.md) | 全局公共单一事实源、点号事件字典、稳定错误码闭集 | 🧊 核心基线 |

### 2.2 资产与市场规范（Assets & Marketplaces）
规范外部插件包格式、市场清单探测、单包归档分发与原地升级机制。

| 文档编号与标题 | 核心技术要点 | 现行状态 |
| :--- | :--- | :--- |
| [`02-codebuddy-workbuddy-import-spec.md`](file:///c:/workspace/allo/docs/agent-store/02-codebuddy-workbuddy-import-spec.md) | 导入管道时序图、“三处必填”安全凭据、物理产物卸载释放 | ✅ 已实现 |
| [`03-codebuddy-compatibility-matrix.md`](file:///c:/workspace/allo/docs/agent-store/03-codebuddy-compatibility-matrix.md) | `CompatTriple` 三维推导、组件降级矩阵、兼容性升级断言 | ✅ 规则落地 |
| [`17-plugin-spec.zh.md`](file:///c:/workspace/allo/docs/agent-store/17-plugin-spec.zh.md) | 容错解析流水线、敏感环境变量 `secret:<KEY>` 自动改写 | ✅ 现行规范 |
| [`18-marketplace-spec.zh.md`](file:///c:/workspace/allo/docs/agent-store/18-marketplace-spec.zh.md) | 市场源清单校验、原子晋升机制、本地化降级回退链 | ✅ 现行规范 |
| [`30-market-zip-hosting.zh.md`](file:///c:/workspace/allo/docs/agent-store/30-market-zip-hosting.zh.md) | ModelScope Zip 单归档托管、HEAD ETag 预检、百兆级下载加速 | ✅ 已落地 |
| [`36-store-update-entry.zh.md`](file:///c:/workspace/allo/docs/agent-store/36-store-update-entry.zh.md) | `store/update-entry` 动词、“先装新后放旧”安全升级、保 ID 原地更新 | ✅ 已实施 |
| [`37-market-download-policy.zh.md`](file:///c:/workspace/allo/docs/agent-store/37-market-download-policy.zh.md) | 启动/运行/更新三通道解耦、写穿 `config.toml`、连接器排除防停用 | ✅ 已实施（2026-09-29，`fp-13`；随 `0.1.0-beta.9` 发布） |

### 2.3 客户端与交互体验（Client & WebUI）
提供面向终端用户的高阶交互体验与开箱即用的类型化 SDK。

| 文档编号与标题 | 核心技术要点 | 现行状态 |
| :--- | :--- | :--- |
| [`11-webui-production-readiness.md`](file:///c:/workspace/allo/docs/agent-store/11-webui-production-readiness.md) | 生产化差距清单、`HttpOnly` Cookie 交换、多标签 Broadcast 总线 | 📋 设计规范 |
| [`12-sdk-packaging.md`](file:///c:/workspace/allo/docs/agent-store/12-sdk-packaging.md) | npm 跨平台 `optionalDependencies` 原生分发、回环 WS 进程绑定 | ⚠️ 已被取代（2026-12-05：SDK 改为同进程 Node 宿主，不再分发二进制；见 doc 53 §6.4） |
| [`19-webui-codex-alignment.zh.md`](file:///c:/workspace/allo/docs/agent-store/19-webui-codex-alignment.zh.md) | Codex 交互骨架 4 层体系、命令面板、审批卡、计划树、Git 快照回退 | ✅ 关键闭环 |
| [`22-webui-productionization.zh.md`](file:///c:/workspace/allo/docs/agent-store/22-webui-productionization.zh.md) | 四组生产化路线（安全/可观测/功能/协议对齐）、杜绝假保护红线 | 📋 已立项 |
| [`28-webui-composer-connector-switch-plan.zh.md`](file:///c:/workspace/allo/docs/agent-store/28-webui-composer-connector-switch-plan.zh.md) | 连接器退出 `@` 提及、输入区抽屉式开关、行内 OAuth 发起 | ✅ 已落地 |
| [`31-sdk-entry-shape.zh.md`](file:///c:/workspace/allo/docs/agent-store/31-sdk-entry-shape.zh.md) | SDK 入口命名重构（`launchHarness` / `Harness`）、零额外中转 | ✅ 已实现 |
| [`35-sdk-expert-export.zh.md`](file:///c:/workspace/allo/docs/agent-store/35-sdk-expert-export.zh.md) | SDK 目录导出 API（`exportAgent` / `exportTeam` / `materializePack`） | ✅ 已实施（2026-09-24；2026-10-10 订正「团的技能导不出来」见其 §6；2026-11-11 增补 `replaceExisting` / `syncToMarketVersion`，随 `0.1.0-beta.15` 发布） |
| [`43-store-categories-and-tags-plan.zh.md`](file:///c:/workspace/allo/docs/agent-store/43-store-categories-and-tags-plan.zh.md) | 市场分类与标签透出（`store/categories` 字典端点、StoreItem/AgentSummary 增量字段、tags 回退链、`legacy_tags_*` 合并） | ✅ 已实施 |
| [`44-store-category-parity-plan.zh.md`](file:///c:/workspace/allo/docs/agent-store/44-store-category-parity-plan.zh.md) | 类别信息全面透出（Team/Skill 面字段、`pack_format 3` 的 `tags`/`category_id`、索引标签导入固化） | ✅ 已实施（随 `0.1.0-beta.11` 发布） |

### 2.4 研发计划与工程门禁（Engineering Gates & Runbooks）
提供全生命周期的里程碑进度、实测证据、质量门禁与发布操作规范。

| 文档编号与标题 | 核心技术要点 | 现行状态 |
| :--- | :--- | :--- |
| [`09-release-readiness.md`](file:///c:/workspace/allo/docs/agent-store/09-release-readiness.md) | Gate 1~5 五级准入硬指标、9 份发布证据束清单、不可逆回滚断言 | 📋 门禁规范 |
| [`13-p0-execution-plan.md`](file:///c:/workspace/allo/docs/agent-store/13-p0-execution-plan.md) | P0-A/B/C/D 四大工作包、真实生命周期闭环、崩溃强杀安全自愈 | ✅ P0 已关闭 |
| [`15-store-chain-and-protocol-vnext-plan.zh.md`](file:///c:/workspace/allo/docs/agent-store/15-store-chain-and-protocol-vnext-plan.zh.md) | 四链路端到端闭环（专家/团/技能/连接器）、6 大核心断点彻底修复 | ✅ 四链全绿 |
| [`16-sdk-webui-site-priority-plan.zh.md`](file:///c:/workspace/allo/docs/agent-store/16-sdk-webui-site-priority-plan.zh.md) | 34 项任务全貌（29 项完成/3 项部分/2 项延后）、四大工程方向主轴 | 🔧 核心已成 |
| [`21-open-decisions.zh.md`](file:///c:/workspace/allo/docs/agent-store/21-open-decisions.zh.md) | D1~D17 主决策全矩阵、分批次推进状态、D-TEST-1 编译门归零 | ✅ 决策全闭环 |
| [`23-compatibility-report-implementation.zh.md`](file:///c:/workspace/allo/docs/agent-store/23-compatibility-report-implementation.zh.md) | `CompatTriple` 代码实现、最差语义快照汇聚算法、降级阻断 | ✅ 已落地 |
| [`25-release-runbook.zh.md`](file:///c:/workspace/allo/docs/agent-store/25-release-runbook.zh.md) | S0~S8 全流程发布操作手册、三大发布出口、7 项机械不变式断言 | ✅ 现行手册 |
| [`agent-store-v1-test-cases.md`](file:///c:/workspace/allo/docs/agent-store/agent-store-v1-test-cases.md) | 全局测试公共口径、环境元数据标准、TC 归属总索引 | 🧊 测试总纲 |

### 2.5 扩展集成与系统安全（Integration & Security）
提供跨环境工具注入、外部智能体受控代理与用户凭据安全机制。

| 文档编号与标题 | 核心技术要点 | 现行状态 |
| :--- | :--- | :--- |
| [`14-binary-size-trimming.zh.md`](file:///c:/workspace/allo/docs/agent-store/14-binary-size-trimming.zh.md) | 二进制构建瘦身方案、Feature Gate 条件裁剪、产物体积预算守卫 | 🔧 验证中 |
| [`20-tool-injection-policy.zh.md`](file:///c:/workspace/allo/docs/agent-store/20-tool-injection-policy.zh.md) | Store 会话工具注入策略、三级 `config.toml [tools]` 优先级、Step 1~9 | ✅ 已落地 |
| [`24-external-agent-skill-and-mcp-access.zh.md`](file:///c:/workspace/allo/docs/agent-store/24-external-agent-skill-and-mcp-access.zh.md) | 外部 Agent 技能目录读取（`skill/files`）、连接器受控代理调用（`connector/call`） | ✅ 阶段 1 与阶段 2 均已落地（2026-09-20 / 2026-09-21） |
| [`26-connector-schema-and-grant-policy.zh.md`](file:///c:/workspace/allo/docs/agent-store/26-connector-schema-and-grant-policy.zh.md) | 工具参数 Schema 上线、授权粒度由逐工具上移至连接器、解决盲签 | ✅ 已落地 |
| [`27-conversation-binding-plan.zh.md`](file:///c:/workspace/allo/docs/agent-store/27-conversation-binding-plan.zh.md) | 每轮技能挂载（`conversation/send`）、会话级专家与团开场（`conversation/create`） | ✅ 主体落地 |
| [`29-send-model-and-effort-plan.zh.md`](file:///c:/workspace/allo/docs/agent-store/29-send-model-and-effort-plan.zh.md) | 随轮次指定模型与思考等级、粘性生效模型、`fp-6` 升级 | ✅ 已落地 |
| [`32-expert-pack-export.zh.md`](file:///c:/workspace/allo/docs/agent-store/32-expert-pack-export.zh.md) | 专家与专家团可移植定义导出（`ExpertPack`）、R1~R11 接入责任清单 | ✅ 已实施 |
| [`33-memory-master-switch.zh.md`](file:///c:/workspace/allo/docs/agent-store/33-memory-master-switch.zh.md) | 内置记忆系统总开关 `[memory] enabled`、四面同步关闭防御 | ✅ 已实现 |
| [`34-connector-user-credentials.zh.md`](file:///c:/workspace/allo/docs/agent-store/34-connector-user-credentials.zh.md) | 用户 Key/Token 输入表单、Per-principal 命名空间隔离、自带 Server 注册 | ✅ 已实施 |
| [`38-expert-pack-assets.zh.md`](file:///c:/workspace/allo/docs/agent-store/38-expert-pack-assets.zh.md) | 专家包插件级资产（avatars/bin/scripts）：`import/assets`·`import/asset`、`pack_format 2`、`[expert_export] scripts` 减项 | ✅ 已实施 |
| [`45-mcp-oauth-client-id-landscape.zh.md`](file:///c:/workspace/allo/docs/agent-store/45-mcp-oauth-client-id-landscape.zh.md) | MCP 授权形态与静态 client_id 现状（DCR / 预注册 / 厂商约束 / 无标准 OAuth 四分档、10 家真实端点能力矩阵、`auth_mode` 同名两层语义与 UI 假保护、D1~D5 决策、TC-AS-MCP-001~009） | 📋 现状梳理（待决策） |
| [`46-connector-auth-affordance-fix.zh.md`](file:///c:/workspace/allo/docs/agent-store/46-connector-auth-affordance-fix.zh.md) | 授权入口假保护修复：授权入口改由 `credential.mode` 决定、transport 猜测收敛到 `credential_mode()` 单一猜测点、`auth_status` 缺席语义、wire 零变更不升指纹、TC-FIX-001~007 | ✅ PR-1 已实施（2026-10-15；含 mock 改造与单测，1 项既有失败已登记） |
| [`47-connector-auth-mode-field-semantics.zh.md`](file:///c:/workspace/allo/docs/agent-store/47-connector-auth-mode-field-semantics.zh.md) | 第二阶段：协议 `auth_mode` 改名 `auth_transport`（形状归形状、声明归 `credential.mode`），`fp-16` → `fp-17`、12 层落点矩阵、不双写靠指纹强制两端同步、TC-S2-001~008 | ✅ 已实施（2026-10-15；指纹门禁与跨仓站点已同步） |
| [`48-allo-connector-market-token-auth.zh.md`](file:///c:/workspace/allo/docs/agent-store/48-allo-connector-market-token-auth.zh.md) | 方案 C：allo 自有连接器市场源（token 型授权）——自有市场布局与 `market/add` 接入、`mcp.json` + `token-schema.json` 契约草案、凭据链路时序、header 口径先验证后发布闸门、D1~D6 决策、TC-C1~C8 验收、R1~R6 风险登记 | 🔧 部分实现（2026-10-16；两条条目 GitHub/百度网盘已落地，落点分别为 header 与 SSE 查询参数，均从 zip 源实测安装、未填即 fail-closed；托管形态改为 zip + ModelScope，真实端点接受性待真 token） |
| [`49-store-search-and-suggestions.zh.md`](file:///c:/workspace/allo/docs/agent-store/49-store-search-and-suggestions.zh.md) | 目录检索与使用提示：多词 AND 匹配口径、`matchStoreItem` 字段级命中区间（供高亮）、`searchWithHits` / `searchInstalled` / `listStatus`（透出 `markets_pending`）、预取取代缓存、三档排序、**四类 × 两面的提示词接入**（`plugin.json.quickPrompts` 优先 + 索引行 `examples_*` 回落，P1 零 wire；详情面 P2 待定）、D1~D12 决策、TC-1~TC-19 验收 | 🔧 P1 已实施（2026-10-21；client 三方法 + 宿主 `examples → quick_prompts` 回落 + 商店卡片/抽屉提示；详情面 P2 与发布同步待做） |
| [`50-localized-display-fields.zh.md`](file:///c:/workspace/allo/docs/agent-store/50-localized-display-fields.zh.md) | 四类实体的多语言展示字段：四类（专家/专家团/技能/连接器）× 两面（list/get）统一 `display_name` / `display_description` / `tags` / `quick_prompts` 四字段；数据在**导入期**按「作者声明 → 市场索引行 → 缺席」逐语种合并并戳进快照组件 payload（沿用 `44` 的 `index_tags` 通道），读面**零额外 I/O**；顺带修专家团 `tags`/`category_id` 空壳与 `description_zh/en` 兄弟键；指纹 `fp-17 → fp-18`；D1~D11 决策、TC-1~TC-13 验收、本机四市场覆盖率实测 | 🔧 已实施（2026-10-22；指纹 `fp-18`，四类 summary 各带四字段，导入期合并 + 读面零额外 I/O；`web` 584 tests / `nomifun-app` 107 / `nomifun-app-server` 192 全绿；真机 LDF-001~LDF-009 全过；站点仓 typescript-sdk + changelog 已同步；已随 `0.1.0-beta.12` 发布） |

| [`51-export-icons.zh.md`](file:///c:/workspace/allo/docs/agent-store/51-export-icons.zh.md) | 导出面图标补齐（专家/专家团/技能/连接器）：市场 `icons/` 与 entry 目录是**兄弟关系**、`copy_tree` 带不到 ⇒ 安装期按实体类型固化进不可变快照（插件/团 `avatars/`、单技能 `assets/icon.<ext>`、单连接器 `avatars/connectors/`），路径写进组件 payload `avatar`（作者声明优先、永不覆盖）；导出面只加 `skills[].icon` / `connectors[].icon`（纯路径字符串），字节仍走 `skill/file` 与 `import/asset`；`pack_format 3 → 4`、指纹 `fp-18 → fp-19`；D1~D12 决策、TC-IM/TC-EX/TC-SDK 用例、连接器图标的**可达性边界**（§3.3.5） | 🔧 已实施（2026-10-26；`nomifun-importer` 64+32 / `nomifun-app` 111 / `nomifun-app-server` 192 / `web` 586 全绿；指纹门 10 落点 + 站点 2 文件；真机 EXI-001~EXI-005 PASS；已随 `0.1.0-beta.14` 发布） |
| [`52-skill-connector-dependency.zh.md`](file:///c:/workspace/allo/docs/agent-store/52-skill-connector-dependency.zh.md) | 技能与连接器依赖：本机 1543 条技能中 1024 条来自连接器包却可单装（装完无 MCP 工具）；采集端按来源路径发布 `requires_connectors`、宿主 `StoreItem.required_connectors` 透出（`fp-20 → fp-21`）、附属技能**可见不可单装**并引导装连接器、依赖不可用继承 `available=false`、`SkillSummary.required_connectors` 复用 `50` 的导入期戳字段链路填充（连接器带来的技能也标，见 §3.5）；**SDK 面优先**（`protocol` 加 `required_connectors`、`client` 加 `dependencies()`、拦截复用 `item_blocked`，WebUI 只消费）；D1~D8 决策、SCD-001~SCD-012 验收 | 🔧 已实施主体（2026-10-30；collector 12 tests / importer 65+32 / web 591 passed；指纹 `fp-21`；已随 `0.1.0-beta.14` 发布 2026-11-09） |

| [`53-sdk-storage-reuse-and-runtime-trimming.zh.md`](file:///c:/workspace/allo/docs/agent-store/53-sdk-storage-reuse-and-runtime-trimming.zh.md) | SDK 存储复用、资源清单与运行时瘦身：回应业务方三问（安装后能否复用 dataDir、内置技能是否必要、212 MB runtime 能否瘦身）；确立「快照为唯一字节源、安装只登记不复制、清单只给路径不给副本、`store-core` profile 不建 Preset 不编译 agent runtime、桌面端零回归」；新增 `store/resources`（`fp-21 → fp-22`）与 `install` 结果的 `resources` 字段、导出改 `hard_link`/跨卷回退、`runtime_ref` 扩展 `snapshot` 形态；D1~D9 决策、RM-001~RM-010 验收、S1~S7 分片；附录含 PE 节区实测、内置技能 20 项清单与首启成本读数 | 🔧 S1–S5、S6（部分）已实施（2026-11-19；`store/resources` + 资源清单 + install 结果 `resources` + `store-core` profile：技能零字节硬链接、专家不建 Preset、内置语料剥离、Gateway/Remote 移出、app-server `runtime` 面拆分、`nomifun-cron` 源侧裁剪、`companion`/`idmm`/`requirement`/`customer-service` 四个运行面域退出装配、`notify`/`webhook` 对 `requirement` 改可选（依赖图收敛，0 字节）、`nomifun-voice-models` 可选化、媒体族五域（`media`/`vimax`/`canvas`/`briefing`/`office`）随 `runtime` 退出装配、导出零拷贝物化 `materializeInstalled`（`.text` 159.8 → 105.75 MB，file 221.4 → 142.2 MB）；指纹 `fp-22`，方法 57 / 84；S6 剩余仅宿主引擎层 `ai-agent`/`conversation`/`learning`/`agent-execution`/`channel` 的「公共层 / 运行面」两层装配重构未做） |

### 2.6 早期历史总纲（Historical Foundations）
作为项目早期立项时的总设计与路线纲要，历史正文已全部规整归档至文末附录，保留追溯价值。

| 文档名称 | 历史角色与现行指针 | 状态 |
| :--- | :--- | :--- |
| [`agent-store-v1-roadmap.md`](file:///c:/workspace/allo/docs/agent-store/agent-store-v1-roadmap.md) | 早期演进路线与测试计划（现行规划详见 `16` 与 `25`） | 🗄️ 历史底稿 |
| [`开发计划.md`](file:///c:/workspace/allo/docs/agent-store/开发计划.md) | 早期研发实施总纲（现行细则详见 `13` 与 `16`） | 🗄️ 历史底稿 |
| [`技术方案.md`](file:///c:/workspace/allo/docs/agent-store/技术方案.md) | 早期技术方案总览（现行架构详见 `00`、`04`、`05`） | 🗄️ 历史底稿 |

---

## 3. 快速入门与阅读导航路径

针对不同研发职责与角色的推荐阅读路线：

- **新入组核心研发人员**：
  先读 [`00-architecture-decision.md`](file:///c:/workspace/allo/docs/agent-store/00-architecture-decision.md) 理解边界 $\to$ 读 [`01-domain-model.md`](file:///c:/workspace/allo/docs/agent-store/01-domain-model.md) 掌握实体 $\to$ 读 [`04-flowy-agent-store-runtime-adapter.md`](file:///c:/workspace/allo/docs/agent-store/04-flowy-agent-store-runtime-adapter.md) 了解内核装配 $\to$ 读 [`05-flowy-agent-store-app-server-protocol.md`](file:///c:/workspace/allo/docs/agent-store/05-flowy-agent-store-app-server-protocol.md) 掌握公共契约。
- **WebUI 前端与交互开发**：
  先读 [`19-webui-codex-alignment.zh.md`](file:///c:/workspace/allo/docs/agent-store/19-webui-codex-alignment.zh.md) 明确 4 层交互骨架 $\to$ 读 [`28-webui-composer-connector-switch-plan.zh.md`](file:///c:/workspace/allo/docs/agent-store/28-webui-composer-connector-switch-plan.zh.md) 了解连接器抽屉 $\to$ 读 [`11-webui-production-readiness.md`](file:///c:/workspace/allo/docs/agent-store/11-webui-production-readiness.md) 掌握多标签状态管理。
- **外部智能体与 SDK 集成方**：
  先读 [`12-sdk-packaging.md`](file:///c:/workspace/allo/docs/agent-store/12-sdk-packaging.md) 了解平台包分发 $\to$ 读 [`07-typescript-sdk.md`](file:///c:/workspace/allo/docs/agent-store/07-typescript-sdk.md) 查阅客户端 API $\to$ 读 [`32-expert-pack-export.zh.md`](file:///c:/workspace/allo/docs/agent-store/32-expert-pack-export.zh.md) 查阅跨引擎导出。
- **发布运维与质量管理**：
  先读 [`25-release-runbook.zh.md`](file:///c:/workspace/allo/docs/agent-store/25-release-runbook.zh.md) 掌握 S0~S8 发布步骤 $\to$ 读 [`09-release-readiness.md`](file:///c:/workspace/allo/docs/agent-store/09-release-readiness.md) 校验 Gate 1~5 门禁 $\to$ 读 [`agent-store-v1-test-cases.md`](file:///c:/workspace/allo/docs/agent-store/agent-store-v1-test-cases.md) 校验测试覆盖。

---

## 4. 系统核心架构不变量（Architectural Invariants）

在修改或扩展系统任何模块时，必须无条件遵循以下不可触碰的红线：
1. **单一执行引擎**：Allo/Nomi 是唯一的底层智能体执行底盘，严禁引入第二个割裂的执行器。
2. **完全 Opaque ID 体系**：禁止向外部公共层（SDK/WebUI/CLI）泄漏任何底层数据库自增主键、私有表名或系统物理绝对路径，所有公共标识严格为 UUIDv7。
3. **零凭据明文持久化**：外部连接器 Token、API Key、OAuth 密钥必须按 `${secret:KEY}` 模板化，仅由宿主受控代理在内存中按需解析，严禁写入快照表、流式事件或终端响应。
4. **统一单一协议 v1**：正式发版前全线收敛重构，以 `fp-<n>` 契约指纹严格防范接口漂移，不制造虚拟 v2 与冗长的迁移过渡期包袱。
5. **杜绝假保护与假开关**：UI 呈现的任何配置项或操作按钮，底层必须具备真实的回写通道与服务端验证支持。

---

## 附录：历次发版记录与历史变更底稿 (Historical Release Notes & Archive)

> **归档说明**：以下完整保留重构前的原始技术底稿、历次讨论与历史记录全文，供历史追溯、协议字段详细对照与技术审计。

---

# Agent Store 文档索引

> 最后核对：2026-09-28（**商店条目更新（update）能力（doc 36）**：新增 `store/update-entry`（`POST /api/app-server/store/{marketplace_id}/entries/{entry}/update`）——**先导入并安装新版本，只有这次安装全部成功才释放旧版本**，失败时旧安装原样保留（`released_count: 0`），部分失败还会把新快照已装上的部分回滚，让条目落回可重试的旧版本；组件按 `component_id`（`wb-<plugin>-<slug>`，跨版本稳定）配对，专家**原地升级、Preset id 不变**（`PresetService::update`），连接器同名 upsert **复用同一 `mcp_servers` 行**（配置变了会被置为 disabled 直到重新探测，如实上报），技能按快照各自成目录、旧的删除；结果新增 `previous_version` / `previous_snapshot_id` / `released_count`（仅升级填）；`store/install-entry` 的「已装即 no-op」契约不变，安装永不偷偷升级。**同批修两个前置缺陷**：① 条目版本真进导入请求（`ImportRequest::declared_version`）——技能与连接器条目没有自带版本，此前快照被钉在 `1.0.0` 占位版本，`update_available` 恒为真且内容一改就撞 digest 冲突，顺带补上**此前根本没被读的技能市场索引**（`MarketIndex::read` 读 connectors.json + skill marketplace.json）；② 安装态写入按 `(snapshot_id, component_id)` 收窄（`mark_components_installed` / `set_components_disabled` / `clear_components_installed` 三处）——`component_id` 跨快照相同，不收窄则释放旧版本会把新版本的安装记录一起清掉（该缺陷在 `install/uninstall` 上此前已可达）。客户端 `store.update()` + `updateHint()` 由 `uninstall_reinstall` 改为 `update`，`StoreOperationOutcome` 补 `errors[]` / `warnings[]`（`18` §11 D10 收口）；WebUI 抽屉里那处说明改成真按钮（`21` D16 追记）；**指纹 `fp-11` → `fp-12`**（本仓 7 文件 10 处 + 站点 2 处，方法计数 `52 / 77` → `53 / 78`；`check:release-sync` 的站点计数 pattern 改为并集以兼容站点正在进行的文风规范化）；2026-09-17（**市场源改为 zip 单包托管（doc 30）**：`AppServerMarketplaceSourceKind` 新增 `zip`——一个归档、**归档根即市场根**；官方三个市场（experts/skills/connectors）从本站 `/source/<market>/…` 的逐文件托管迁到 ModelScope 归档，`experts` 首次获取由 14,714 个请求 / 611.3 MiB 降为 1 个请求 / 289.0 MiB，站点产物 22,706 → 约 742 个文件（只留 648 张目录页图标，`HOSTED_DEFAULT` 清空）；客户端用 `HEAD` 的 `X-Linked-Etag`（**内容 sha256**）判新旧并校验完整性、归档流式落盘且**不进入 staging**、解压走 `nomifun-common::zip_safe`（预算显式抬高：默认 256 MiB 装不下 611 MiB）；**指纹 bump 到 `fp-7`**（本仓 7 文件 10 处 + 站点 2 处，方法计数不变仍 `48 / 71`）；**顺带修掉两个真缺陷**——`looks_like_market` 漏了 `.codebuddy-plugin/marketplace.json`（官方 experts 市场根**只有**这一个清单，该布局的 github/git/zip 远程源一律被判「不像市场」），`plugin_marketplaces.source_kind` 的 CHECK 未含新值（迁移 `059` 重建表，带上 056/057 新增列）；`lib.rs` 里把未知 kind 静默当成 `url` 的 `_ =>` 兜底改为显式 `parse` + 跳过并告警；老用户 `config.toml` 迁移**只写文档不自动改写**；**三个归档已上传 ModelScope 并通过远端摘要回验**（`--verify-only` 三绿），客户端对真实归档的端到端见 `30` §9.6）；2026-09-15（**安装面五动词「做真事」：`install/run` 可重入（同快照不产生第二个 Preset）、`uninstall` 真正释放产物（skill 目录 / Preset / `mcp_servers` 行，已不在算成功、失败保留 `installed=1`）、`disable`/`enable` 真正移动运行时状态（skill 例外＝目录标记 `skill_disable_flag_only`）、新增结构化 `outcomes`（`action` 八值 + 稳定 `code` 闭集）、`store/install-entry` 版本感知（升级只有「卸载再安装」一条路）、client 新增 `store` 子客户端（20 例）、宿主管理面类型搬进 `protocol`、商店假「更新」控件已摘除；**协议指纹 bump 到 `2026-09-15`**（现有 DTO 加字段，8 处代码/夹具 + 2 处站点文档，方法计数不变）**；同日：**`agent/run` 加稳定码 `preset_disabled`、`team/run` 加 `agent_disabled`（点名成员，检查在 `resolve_team_members` 每次运行、先于 Connector 栅栏）**；2026-09-14：**`20` §9.5 + `16` §5.3：`config/get.mcp` 新增 `adopted`（宿主是否真的把这批声明注入会话——`servers` 描述文件、`adopted` 描述宿主），设置页据此分出「使用中 / 未使用 / 无法判断」三态；**协议指纹 bump 到 `2026-09-14`**（8 处代码/夹具 + 2 处站点文档，方法计数不变）**；同日：**`16` R16 追记 · 消息渲染：设置页三个错误字段改判别式联合 `ConfigMessage`，宿主散文不再过 `t()`（i18next 的 `looksLikeObjectPath` 会把 `mcp.json is not valid JSON: …` 截成冒号后半段）**；2026-09-13：**`16` R16 追记 + `20` §9.4：设置页新增只读 `mcp` 分区渲染 `config/get.mcp`（nav 三→四；该批零协议变更）；同日上一轮：`20` §7.9.1–§7.9.3/§9.4 补齐参考实现文档里的全部可选字段（`cwd` / `bearerTokenEnvVar` / `startupTimeoutMs` / `enabledTools` / `disabledTools`）并把 `headers` 的 `secret:NAME` 语义在三条装配路径收敛为一个函数；server 级工具过滤在注册**之前**裁剪；**无协议变更**，指纹保持 `2026-09-13`**；再上一轮 2026-09-12：**`21` D14 + `20` §7.9/§9.3：Agent Store 支持 Kimi 式 `~/.agent-store/mcp.json` 声明 MCP（用户级、纯内存注入、不投影进 `mcp_servers`），协议指纹 bump 到 `2026-09-13`**；更早 2026-09-11：新增 `22-webui-productionization.zh.md`；`16` C 档二次复核改判；**版本框架订正：发版前只有一个版本，统一称 v1，见 `16` §7 决策 4**；引用/口径统一 + 证据与 `TC-*` 正文并入编号文档；**`20` 重构：工具面表达层定为 `~/.agent-store/config.toml [tools]`，新增 `16` §7 决策 5**；**`20` Step 7 全部落地：`team/run` + Team 层委派放行，协议指纹 bump 到 `2026-09-12`**）
> 迁移编号调整（2026-09-18 与 `main` 合并）：本目录文档正文里的 **Agent Store 侧迁移短号**按合并前编号书写；合并后整体后移 6 位，以免与 `main` 的 `048`–`053` 撞号——`048→054`、`049→055`、`050→056`、`051→057`、`052→058`、`053→059`、`054→060`、`055→061`、`056→062`、`057→063`、`058→064`、`059→065`（`main` 的 `048`–`053` 保持不变）。带 `.sql` 的文件名已按新编号更新；短号保留原样，以免改写当时的实测记录。
> 用途：本目录文档的地图、权威顺序与状态图例。新会话/新成员先读本文，再按需深入。
> 维护约定：新增文档编号顺延（当前到 `44`）；状态变更时同步更新本索引与文档头部“更新”行；公共契约变更先写 `16-sdk-webui-site-priority-plan.zh.md` §7（决策记录），再改基线文档。

## 状态图例

| 标记 | 含义 |
|---|---|
| 🧊 基线（发版前可改） | 架构/公共契约基线的**当前正文**；**未正式发版，故不是冻结**——改动走决策记录（`16` §7 决策 4：发版前只有一个版本，统一称 v1） |
| ✅ 已实现 | 代码落地并有实证（指向证据页） |
| 🔧 部分实现 | 主体落地，尾项未完成 |
| 📋 计划 | 已排期/已定义，未开工或进行中 |
| 📎 证据 | 运行时实测快照（有时间戳，非契约） |
| 🗄️ 历史 | 被后续文档取代，保留追溯 |

## 一、权威基线（先读这组）

| 文档 | 内容 | 状态 |
|---|---|---|
| `00-architecture-decision.md` | 架构边界、组件职责与取舍 | 🧊 基线（部分已实证） |
| `01-domain-model.md` | 领域模型（Agent/Team/Skill/Connector、Execution） | 🧊 基线 |
| `02-codebuddy-workbuddy-import-spec.md` | Importer 规格（CodeBuddy/WorkBuddy 导入） | ✅ 已实现 |
| `03-codebuddy-compatibility-matrix.md` | 三态兼容矩阵与推导规则 | ✅ 规则已实现 |
| `04-flowy-agent-store-runtime-adapter.md` | Runtime Adapter（Preset → ExecutionParticipant） | 🧊 基线（单 Agent 已实证） |
| `05-flowy-agent-store-app-server-protocol.md` | **App Server 协议 v1**（发版前只有一个版本） | ✅ 现行正文（可改）+ 单 Agent 实测 |
| `06-connector-oauth-security.md` | Connector OAuth 与安全模型 | 🧊 基线（OAuth 已实证） |
| `07-typescript-sdk.md` | **TS SDK v1**（包名以 `12` 为准；发版前只有一个版本） | ✅ 现行正文（可改），主体已实现 |
| `08-flowy-web-integration.md` | Flowy/Web 集成面 | 🧊 基线 |
| `10-public-contracts.md` | 公共契约（状态、事件、错误、幂等、认证） | 🧊 基线 |
| `11-webui-production-readiness.md` | WebUI 生产就绪差距清单 | 📋 规划中 |
| `17-plugin-spec.zh.md` | **插件规范（兼容层）**：接受的格式、归一化、安全边界 | ✅ 现行正文（未发版，可改；`17` §10 登记未实现项） |
| `18-marketplace-spec.zh.md` | **市场规范（兼容层）**：目录形态、清单发现、获取晋升、发布与客户端契约 | ✅ 现行正文（未发版，可改；`18` §11 登记偏差） |

## 二、计划与执行（按权威顺序）

| 文档 | 内容 | 状态 |
|---|---|---|
| `25-release-runbook.zh.md` | **发布操作手册（本文）**：一次发布的三个出口（npm 四包 / GitHub Release / 站点上线）、7 条不变量及其机械判据、有序清单 S0–S8（分支 + PR、EdgeOne 手动部署、digest 等价回验）、**站点文档同步清单**、失败与回退、已知边界 | ✅ 现行（每次发版照做；不含产品准入判定） |
| `32-expert-pack-export.zh.md` | **专家 / 专家团导出给外部 runtime（`ExpertPack`）**：`agent/export` · `team/export` 把专家降级成一份可移植定义（persona / 模型 / 技能 / 连接器 / 团名单）；**明确不导出执行语义**，并把「外部 runtime 必须自己实现什么」列成 R1–R11 责任清单；闸门是**默认开的减项表**（与 `[tools]` 同族）；含 `pack_format` 独立于指纹、确定性导出、物化配方（站点 + live 脚本，不新增 SDK 面）与验收口径 | ✅ **已实施**（`fp-8`、`48 / 73`；随 `0.1.0-beta.7` 发布 2026-09-20） |
| `33-memory-master-switch.zh.md` | **内置记忆总开关 `[memory] enabled`**：`~/.agent-store/config.toml` 新增一个键，`false` 时**四面同时停**（提示词记忆段落 / `remember` / 轮后蒸馏 / 引用回写）；与同表 `distill_enabled` **独立**（后者只管蒸馏一半），`enabled = false` 使其失去意义。含**命名陷阱的排除**（口语「config.yaml」指的是 TOML 的 `config.toml`，与真叫 `config.yaml` 的 `GatewayConfig` 云登录面无关）、宿主采纳规则（照抄 `[tools]` 的宿主位）、fail-open 口径、跨 crate 的按值透传（**不用进程全局**）、四个门控点与反向验证读数 | ✅ **已实现**（2026-09-20，零 wire 变更故指纹不动；代码未提交） |
| `34-connector-user-credentials.zh.md` | **连接器用户凭据（key / token 类）· 技术方案**：市场 283 个连接器中 61 个需要用户输入 key / token（索引 `auth_mode: token` 与同目录 `token-schema.json` 61/61 一对一）；本方案定义凭据的来源、存储、模板注入与协议读面——引用升级为模板替换（headers / env / url 三处）、`CredentialSchema` 扩展展示字段（i18n 回退在 host）、新增 `connector/credential get\|set\|clear`（值单向写入，回包只含键名与 `missing`）、per-principal 键控；含 D1–D6 与各自代价、两处实缺、包内脚本永不执行，以及两处源数据缺陷 | ✅ **第 1–7 步已实施**（2026-09-24；`fp-9` → `fp-10` → `fp-11`，第 7 步加 `connector/register`，方法计数 `52 / 77`；活体验收 42/42 见 §9.1） |
| `36-store-update-entry.zh.md` | **商店条目的更新（update）能力 · 技术方案**：`store/update-entry` 新动词 + 三段顺序（**先导入 → 先装新的 → 成功后才释放旧的**，失败保留旧安装）；先修版本源（**技能与连接器条目的快照版本现被钉在 `1.0.0`**，`18` D9 的适用面因此扩到技能——导入请求带条目版本，D2=A）；专家升级**保 preset id 原地 `PresetService::update`**（不给 `preset_id` 就新铸 UUID 且不按名字去重，换快照=断引用+可能两条同名预设）；连接器按 `mcp_server_id` 判共享（`add_server` 同名即原地更新返回同一 id，盲删会删掉新装的那行）、并如实上报 `upsert_server` 的「配置变了即停用」；**还挖出一个必须先修的前置缺陷（D8）**：`clear_components_installed` 只按 `component_id`、不带快照条件，而 `component_id`（`wb-<plugin>-<slug>`）跨快照相同 ⇒ 释放旧快照会连**新快照那一行**的安装记录一起清掉（该缺陷在今天的 `install/uninstall` 上已经可达）；D1–D8 各带替代方案与代价、`fp-11`→`fp-12`（方法计数 `53 / 78`）、活体验收脚本覆盖三种 kind | ✅ **已实施**（2026-09-28；`fp-12`、计数 `53 / 78`；实施期 4 处差异与 1 处新增见 §12） |
| `35-sdk-expert-export.zh.md` | **SDK 导出 agent / team 与其 skills（写到目录）**：`web/packages/sdk` 新增 `exportAgent` / `exportTeam` / `materializePack` 三个函数，把 `32` §6.5 的 11 行配方提升成带 semver 的 API（对 §6.5「不做 SDK 助手」的**二次推翻**，理由对账见 §2.2）；团的技能有**两个来源**——顶层 `skills`（该团包级声明、装机后已物化的技能）与 `team.members[].skills`（成员 frontmatter 声明），物化时合并按 id 去重；team 布局新增 `members/<id>/persona.md`（团无自身 persona）；dangling 如实上报；**零 wire 变更**故指纹与方法计数不动 | ✅ **已实施**（2026-09-24）；**2026-10-10 订正**：服务端曾把团顶层 `skills` 硬编码为空 ⇒ 官方团（包级声明、成员零声明，如 `stock-partner-team`）导出零技能；现改为读该团快照已安装的技能组件，SDK 代码零改动，见 `35` §6 与 `32` §7；2026-11-11 增补 `replaceExisting` / `syncToMarketVersion`，随 `0.1.0-beta.15` 发布 |
| `28-webui-composer-connector-switch-plan.zh.md` | **WebUI 输入区**：连接器退出 `@` 提及、`+` 菜单与连接器抽屉改为真正的启用开关（宿主级 `enabled`，走第一方 `POST /api/mcp/servers/:id/toggle`，零 wire 变更）；行内「连接」＝发起 OAuth；含语义边界、验收与偏差 | ✅ 已落地（2026-09-23；4 处实现期偏差见 §9.1，手测项待用户验证） |
| `27-conversation-binding-plan.zh.md` | **会话绑定**：每轮技能（`conversation/send` 收 `mentions`）+ 会话级专家 / 专家团（`conversation/create` 收互斥的 `agent_id` / `team_id`）；含**不做每轮连接器**的理由与将来的两条路、验收口径、指纹与跨仓步骤 | ✅ 阶段 1 / 2a / 2b 均已落地（`fp-3`/`fp-4`/`fp-5`）；仅剩「Leader 首轮委派」真机实测 |
| `30-market-zip-hosting.zh.md` | **市场 zip 单包托管**：`AppServerMarketplaceSourceKind` 新增 `zip`（一个归档、归档根即市场根），官方三个市场从本站逐文件托管迁到 ModelScope 归档；含站点打包/发布脚本口径、`X-Linked-Etag`＝内容 sha256 的新鲜度与完整性设计、老用户配置迁移（只写文档）、以及实现期发现的两个真缺陷 | ✅ 已落地（2026-09-17，`fp-7`）；三个归档已上传并通过远端摘要回验，客户端对真实归档的端到端见 §9.6；站点产物 22,706 → 742 |
| `29-send-model-and-effort-plan.zh.md` | **随调用指定模型与思考等级**：`conversation/send` 与 `agent/run` 各收可选的 `model` / `reasoning_effort`；口径＝**粘性（从本轮起生效）**，`agent/run` 的等级挂 `ResolvedPresetSnapshot.reasoning_effort`（免迁移）；含顺序论证、指纹 `fp-6` 落点、团队一侧的边界 | ✅ 已落地（2026-09-23，`fp-6`）；门禁与真机 `SM-001`–`SM-010` 读数见 §10.1 |
| `16-sdk-webui-site-priority-plan.zh.md` | **当前执行顺序（四方向）**：① SDK + 站点（配对） ② 插件与市场规范 ③ WebUI ④ 待立项 | 🔧 批 0–7 已收口（三闭环验收通过、`17`/`18` 现行正文）；剩余见 §5.2 剩余任务总表 **R1–R34**（✅ 23 · 🟡 4 · ⏸ 7）；C 档已于 2026-09-11 二次复核改判 |
| `21-open-decisions.zh.md` | **开放决策书**：D1–D16，逐条带 ⭐ 默认建议与解锁范围（`16` §5.2 剩余任务总表的拍板入口） | ✅ 已拍板（2026-09-10；D13 卡点四档已批准，含 2026-09-11 C 档二次复核改判；D14 MCP 声明文件接入路径 2026-09-12 拍板 ①A ②C ③C；D15 skill 的 `disable` ＝目录标记、D16 商店假「更新」控件摘除，均 2026-09-15） |
| `22-webui-productionization.zh.md` | **WebUI 生产化立项**（方向四 + WP-5 协议词汇与概念对齐，来源 `16` R33）：11 项拆为**安全类 / 可观测类 / 功能类 / 协议词汇对齐**，逐条给「可验收条目 + 边界 + 依赖」；含**不做假保护**红线与 V1–V4 未决 | 📋 已立项（2026-09-11），未排期 |
| `24-external-agent-skill-and-mcp-access.zh.md` | **外部 Agent 使用已安装 Skill / MCP**：Skill 文件读面（`skill/files`·`skill/file`）+ MCP 调用代理（`connector/call`，allowlist 默认全关、凭据不出宿主）；含非目标、验收口径、指纹与跨仓步骤 | ✅ 阶段 1 与阶段 2 均已落地（阶段 1 技能读面 2026-09-20 / 阶段 2 MCP 调用代理 2026-09-21） |
| `19-webui-codex-alignment.zh.md` | **WebUI 子计划**：Codex app 体验对齐基线 + 四层工作包 W1–W14 | 🔧 部分落地（W1 / W5 / W8 / W13 已交付；其余见 R 表） |
| `15-store-chain-and-protocol-vnext-plan.zh.md` | 四链路闭环 + 协议词汇与概念对齐（WP-1~WP-7；原称「协议 vNext」） | 🔧 WP-1/2/3/4/6 完成，WP-7 模型选择器完成；WP-5 顺延至 `16` |
| `13-p0-execution-plan.md` | P0-A/B/C/D 执行细则与出口条件 | 🔧 P0-A/B 已关闭；P0-C/D 的 OAuth 运行时证据已完成（`06-connector-oauth-security.md` §12，26/26 PASS） |
| `16-sdk-webui-site-priority-plan.zh.md` §6 / §7 | 阶段基线与决策记录（原 `agent-store-v1-roadmap.md` §1–§6 / §9 / §10） | 🧊 基线 |
| `agent-store-v1-test-cases.md` | **TC 总索引 + 公共口径**（§1/§2；`TC-*` 逐条正文归各归属文档，见其 §3） | 🧊 基线 |
| `12-sdk-packaging.md` | SDK 封装与发行（P0/P1 已落地，P2 待做） | 🔧 进行中 |
| `14-binary-size-trimming.zh.md` | 二进制瘦身（feature gate 已落地） | 🔧 待 release 重构建验证 |
| `09-release-readiness.md` | 发布门禁与准入判断（§9 是**带日期的评估快照**，非门禁结果） | 📋 blocked（快照见 §9，`assessed_at: 2026-09-04`；2026-09-15 仅订正事实与登记本批，未重跑门禁） |
| `开发计划.md` | 早期开发总纲 | 🗄️ 历史（见其头部指针） |
| `技术方案.md` | 早期技术总纲 | 🗄️ 历史（见其头部指针） |
| `agent-store-v1-roadmap.md` | 早期路线与测试验收计划 | 🗄️ 历史（阶段与决策已并入 `16` §6／§7） |

## 三、证据（运行时实测快照）

| 文档 | 覆盖 |
|---|---|
| `02-codebuddy-workbuddy-import-spec.md` §14 | TC-IMP-001~009（Importer） |
| `06-connector-oauth-security.md` §13 | OAuth 登录 → 注入 → 401 刷新（真实 MCP 服务，引擎层） |
| `06-connector-oauth-security.md` §12 | WP-3 P0-C/D OAuth 协议面证据（TC-OAUTH-001/002/004，SDK 公共面 26/26 PASS） |
| `13-p0-execution-plan.md` §14 | TC-RT-001 单 Agent Run（mimo-v2.5 真实模型） |
| `15-store-chain-and-protocol-vnext-plan.zh.md` §10 | WP-2 四链路 live（C1–C4 + S1 + TC-CONN-002，20/20 PASS） |
| `13-p0-execution-plan.md` §15 | WP-3 P0-A/B（TC-RT-004/002/010 + TC-API-002/003 + TC-RT-005/006；18+10 PASS） |

> 上表指向**已并入编号文档的现行证据正文**；独立证据页与设计记录原件已于 2026-09-11 删除，正文见上表的并入位置。

## 四、设计记录

| 文档 | 内容 | 状态 |
|---|---|---|
| `06-connector-oauth-security.md` §14 | MCP OAuth 动态客户端注册设计 | ✅ 已实现 |
| `20-tool-injection-policy.zh.md` | **Store 会话工具注入策略**：三份 config.toml 哪份对工具面生效、逐项取舍（含「可配置 vs 只能写在代码里」表达层）、两类延迟、表达机制与坑、`nomi_delegate` 特例、实施步骤 Step 1–9 + §9.1 落地记录 + §9.2 Step 7 三批 + §9.3 MCP 声明文件 + §9.4 可选字段全量支持 | ✅ Step 1–9 已落地（2026-09-11：`team/run` + Team 层委派放行；2026-09-12：`~/.agent-store/mcp.json` 声明 MCP，见 §7.9/§9.3；2026-09-13：补齐全部可选字段 + `headers` 收敛，见 §7.9.1–§7.9.3/§9.4；两处端到端断言缺口分别登记在 §9.2.2 与 §9.3/§9.4） |
| `31-sdk-entry-shape.zh.md` | **SDK 入口的形状与命名**：`launchClient()` 名不副实（返回的不是 client）、`client` 一词三义、调用点恒多一跳；与 OpenAI Codex（Python）/ Moonshot Kimi Code（Node）两个外部实现逐条对照；含 3 处真问题、2 处「看着像但不是」、3 个候选方案、15 + 13 个文件的实测影响面，以及「**非 wire 变更 ⇒ 不 bump 指纹**」的边界 | ✅ **已实现**（2026-09-18：方案 B 落地 + §10 改名为 **`launchHarness` / `Harness`**；读数与两个实现期约束见 §9/§10。已随 `0.1.0-beta.6` 发布（2026-09-18），已发布版本即 `launchHarness` 形状） |

## 阅读顺序建议

- **接手开发**：本索引 → `16`（当前执行顺序与卡点处置）→ `15`（当前顺序）→ `05`/`07`（协议与 SDK 基线）→ `13`（P0 细则）→ 证据页
- **了解架构**：`00` → `01` → `04` → `05` → `10`
- **对接 SDK**：`12` → `07` → `05`
- **生产化评估 / 安全加固**：`22`（WebUI 生产化立项）→ `11`（差距清单）→ `06`（Connector OAuth 与安全模型）
- **发布评估**：`09` → `agent-store-v1-test-cases.md`
- **执行发版**：`25`（操作手册）→ `12` §6（发行形态）→ 站点仓 `docs/release-process.md`（站点半边）

## 已知待修（P1）—— 全部收口（2026-09-11）

1. **冻结文档状态行**：✅ 已订正（2026-09-11）——`00/01/04/06/08` 头部与 `15`／`16` §6 的「架构/计划/路线冻结」改为「基线／现行」（发版前非冻结，见 `16` §7 决策 4）；文档日期快照仍以本索引为准。
2. **App Server stdio 口径**：✅ 已统一（2026-09-11）——`00/05/06/07/08/10` 的 App Server 传输表述均标注「V1 不含 stdio」（`16` §7 决策 2）；MCP STDIO 连接器（`06` §7）不受影响。
3. **证据文件位置**：✅ 已定（2026-09-11）——证据正文已整体并入编号文档（`02` §14、`06` §12/§13/§14、`13` §14/§15、`15` §10），本索引只登记并入后的位置；**7 份独立原件已删除**，引用同步改指并入位置（含 3 处 Rust 源码注释与 `roadmap`）。
4. **规划文档重叠**：✅ 已定（2026-09-11）——`开发计划.md`/`技术方案.md`/`roadmap` 均保留为历史追溯、正文不再更新，现行内容以 `16` §6／§7、`13`、`15` 为准（各文件头部已有指针/合并标注）。
5. **TC 正文归属**：✅ 已收敛（2026-09-11）——`TC-*` 逐条正文归各归属文档（`02` §13、`13` §10、`05` §14、`06` §11、`19` §9），`agent-store-v1-test-cases.md` 精简为「§1/§2 公共口径 + §3 归属总表」；`13` §11 的环境与等级口径收敛为指向 §1/§2 的指针（消除重复副本）。
6. **「冻结」措辞收尾**：✅ 已收敛（2026-09-11）——除语义性「快照冻结」（TC-RT-002 / ResolvedPresetSnapshot 等）外，`00` §10、`10`、`12`、`13` 及 `16` 任务表的「公共契约冻结／冻结文档／v1 冻结」统一改为「基线／现行正文」；`开发计划.md`／`技术方案.md`／`roadmap` 为历史文档，原文保留（头部已标注）。

## 本轮（2026-11-12 发布 `0.1.0-beta.15`）

`0.1.0-beta.15` 三出口发布完成（npm 四包 / GitHub Release / 站点），**加法版本**：协议指纹保持 `fp-21`，方法总数与 HTTP 路由映射数保持 **83 / 56**。

1. **版本锁步**：PR #439（SDK 导出原地更新 + 市场版本同步，merge `737d6c598`）+ PR #440（版本锁步，merge `bb3b7ab81`）；四包 `dist-tags.beta` = `0.1.0-beta.15`，`latest` 不动（仍 `0.1.0-beta.2`）。
2. **SDK 变更**：`ExportOptions.replaceExisting`（staging + 换入，失败保留旧版）、`syncToMarketVersion`（导出前按 `marketplaceId + entryName` 对齐已安装条目）。协议无变化，宿主无需同批升级。
3. **市场发布守卫**：`workbuddy-market-collect` 分支 `feat/market-version-guard`（commit `04ace02`，已推送）：build 逐条内容摘要、upload 对比上次 state，同 version 内容变化拒绝发布。WMC 属工具链，不在 npm 四包内。
4. **npm 发布时间（UTC）**：sdk `2026-11-11T16:29:42.189Z`、protocol `16:30:15.177Z`、client `16:30:51.757Z`、runtime `16:32:36.698Z`；四包均 `dist-tags.beta = 0.1.0-beta.15`。
5. **GitHub Release**：`v0.1.0-beta.15` prerelease（`draft=false`），资产 `flowy-agent-store-v0.1.0-beta.15-windows-x86_64.zip`（86,350,301 B，sha256 `58D01197…`）；EXE `EE09D98E…`（222,450,176 B，`agent-store:build` + static-webui）。资产 HEAD 200。
6. **站点上线**：site PR #19（文档，merge `19bf91f`）+ PR #20（release 文档，merge `b99e548`）；`changelog` §2.1 / 版本表 / JSON / §4、`upgrade` §2 / §3 / §6.13 / §8、`release.json` 同值；EdgeOne deployment `dpmkm01p86dg` **Success / usedInProd=true**；生产页 `agent-store.flowyaipc.cn` 中英 changelog / upgrade / typescript-sdk 均 200 且含 `0.1.0-beta.15` / `syncToMarketVersion` / `§6.13`。
7. **门禁读数**：`check:fingerprint`（fp-21）/ `check:release-sync`（beta.15）绿；`cd web && bun run typecheck` + `bun run test`：**598 passed / 3 skipped**；`cargo test -p nomifun-app-server --lib`：**192 passed**；site `check:release` 绿；`check:market` 24/24。
8. **已知边界**：`0.1.0-beta.13` 历史 stray runtime 包仍在、无 dist-tag，beta.15 不使用；GitHub Actions 的 Cargo job 在本轮发布窗口被 runner `apt-get` 卡住未完成，本地等价门禁已通过。

## 本轮（2026-11-09 发布 `0.1.0-beta.14`）

`0.1.0-beta.14` 三出口发布完成（npm 四包 / GitHub Release / 站点）。内容 = `51` 导出面图标（`fp-18 → fp-19`，`pack_format 4`）+ `30` §6.1 索引市场源（`fp-19 → fp-20`）+ `52` 技能→连接器依赖（`fp-20 → fp-21`）+ 索引市场消费兼容修复（共享 payload 安装 / 连接器 `auth_mode` / 图标 512 KiB），指纹一次跨三级（`fp-18 → fp-21`），方法总数与 HTTP 路由映射数保持 **83 / 56**：

1. **版本锁步**：PR #421（功能，merge `895f4a485`）+ PR #429（版本，merge `fd9022ad`）；四包 `dist-tags.beta` 与 `versions` 已转正为 `0.1.0-beta.14`，`latest` 不动（仍为 `0.1.0-beta.2`）。
2. **唯一 EXE**（不变量 4）：`bun run agent-store:build`（release + `static-webui`）产出 `F51E03E3FAAEA4141EEEDB2AB1911C09F4278C328207F304E0715FC51B44BE7F`（222,410,752 B）；`release:pack --expect-sha256` 通过，zip 86,332,730 B、容器 sha256 `8DBA14AF67C65310…`。
3. **npm 发布**：`protocol → client → runtime-win32-x64 → sdk` 顺序上架，四包均 `tag=beta`。注册表 `time`：client `10:40:17.228Z`、protocol `10:41:02.045Z`、sdk `10:41:06.510Z`、runtime `10:48:10.431Z`（runtime tarball 86.1 MB / 解包 222.4 MB，**异步处理约 7 分钟**才可见；期间 409「previously staged」属正常，勿重复发）。
4. **GitHub Release**：`v0.1.0-beta.14` prerelease（`draft=false`），资产直链 `https://github.com/szStarWave/agent-store-site/releases/download/v0.1.0-beta.14/flowy-agent-store-v0.1.0-beta.14-windows-x86_64.zip`。`release:publish` 上传后 `gh release download` 回验遇到一次 `stream PROTOCOL_ERROR`（传输层瞬时错误），改以 GitHub 资产自带 `digest: sha256:8dba14af…` 与本地 zip 哈希逐字节一致作为等价回验，再 `gh release edit --draft=false` 转正。
5. **站点上线**：PR #17（文档，merge `7fd2bf5`）+ PR #18（构建配置，merge `5e6390c`）；`changelog` §2.1/版本表/JSON/§4、`upgrade` §2/§3/§6.12/§8、`release.json` 同值。`check:docs-sync` 10 页 0 drift / `check:market` 0 finding / `check:release` 全绿。EdgeOne `CreatePagesDeployment`（commit `5e6390c`，deployment `dp1uiqvf7vxs`）**Success / `usedInProd=true`**；发布后自检：中英 changelog 均 200 且含 `0.1.0-beta.14` / `fp-21`，`upgrade` 含 §6.12，`/source/*/_files.txt` **404**、`/source/skills/icons/12306.svg` **200**，Release 资产 HEAD 200（86,332,730 B）。
6. **站点构建被平台策略拦截并修复**：首轮部署（`dp6vz28jdf9c`）因 EdgeOne 构建机按 **24h `minimumReleaseAge`** 校验 `pnpm-lock.yaml`，7 个刚发布的依赖（`@rolldown/pluginutils` 等）被误拦而失败。`edgeone.json` 的 `installCommand` 显式加 `--config.minimumReleaseAge=0` 后部署成功；**待这些版本自然过龄后可移除该参数**。
7. **门禁读数**：`bun run check` ✓（`check:i18n` 本次也绿）、`check:fingerprint` ✓ `fp-21`（7 文件 10 处 + 站点 2 文件）、`check:release-sync` ✓ `beta.14`（四 manifest + 8 pin + 站点 release.json，56 / 83 同值）、`check:market` 24/24；`cd web && bun run typecheck` ✓、`bun run test` **591 passed / 3 skipped**；`cargo test -p nomifun-app-server` **192 passed**；`cargo test -p nomifun-importer` 66 lib + 32 integration。
8. **既有观察（仍待账号持有人处置）**：`runtime-win32-x64@0.1.0-beta.13` 仍在 npm 版本历史里（beta.12 期的重发残留，无 dist-tag 引用，超出 72h 撤销窗口）；本次以 **beta.14** 跳过它，安装链路不受影响。

## 本轮（2026-10-29 实施 `index` 市场源：`fp-19 → fp-20`，已随 beta.14 发布）

1. **wire**：`AppServerMarketplaceSourceKind` 增 `Index`（wire `"index"`）；`AppServerStoreItem` 增 `icon_url` / `download_size` / `sha256` / `available` / `unavailable_reason` / `default_init_prompt`。方法计数不变（56 / 83），无方法增删。
2. **官方 experts 切 index**：`builtin_default_marketplaces` 的 `experts` 改为 `.../wb-market/experts/index.json`；后续按 `30` §6.1，`skills` / `connectors` 也已一并切到 index（本条记录的是当次范围）。
3. **索引先行**：`fetch_remote` 的 `index` 分支只拉 `index.json`（+ 校验并落地 `categories.json`），`revision = index.json` 内容 sha256；条目 `tar.gz` 在 `import_entry` 按索引 `sha256` / `size` 校验后下载、安全解包（拒绝绝对路径 / `..` / 链接 / 设备文件），并自动下钻 experts 归档的顶层 `<plugin-name>/` 目录。
4. **展示面**：`MarketIndex` 读 `root/index.json`（按 name），`store/list` 头像优先绝对 `icon_url`，类别字典新增 `root/categories.json`（taxonomy 形状）；`default_init_prompt` / `quick_prompts` / 双语 `description` 从 index 行进入卡片，`store.avatarUrl(item)` 与 `Harness.serverRootUrl` 已加入 SDK。
5. **门禁**：`check:fingerprint` 已覆盖本仓 7 文件 10 处 + 站点 2 处，随本次升级到 `fp-20`；`check:market` 已识别 index（24/24 自测）。
6. **真实 e2e**：`AGENT_STORE_E2E_BIN=target/debug/agent-store.exe bun run test -- index-market` ✅ 25.4s——真实宿主添加已发布 index（421 条）、列表、按需下载并安装 `accessibility-auditor`，校验 icon_url / sha256 / download_size / available / 卡片提示词 / 安装后 installed 状态。

## 本轮（2026-10-26 实施 `51`：导出面图标补齐，尚未发版）

`51` 落地完成，指纹 `fp-18 → fp-19`、`pack_format 3 → 4`，尚未发版（下一版随 `52` 或 §8 的发布窗口一起走）：

1. **真缺口定位**：市场 `icons/<base>.<ext>` 位于**市场根**，是 entry 目录的**兄弟**，`run_import` 的 `copy_tree(&source, &materialized)` 只拷 entry ⇒ 图标字节永远进不了不可变快照；而技能 / 连接器又没有 `plugin.json`，`payload["avatar"]` 的唯一写入点（`attach_plugin_display`）只在插件分支被调用。两者叠加 = 导出面只有 `plugin.json.avatar` 一条通路（24/381 个插件、全部技能、全部连接器无图标）。
2. **安装期固化**：`ImportRequest.market_icon`（绝对路径，marketplace 层解析、importer 只落位，与 `50` 的 `index_display` 同构）→ 按实体类型写入快照（插件/团 `avatars/<basename>`、单技能 `assets/icon.<ext>`、单连接器 `avatars/connectors/<basename>`）→ 路径写进组件 payload 的 `avatar`。三闸门：六种扩展名白名单、512 KiB 上限、**目标已存在即跳过**（作者声明优先、永不覆盖）；多组件 bundle **不落位**（一张图标不能诚实归属到 N 个组件）。
3. **导出面只加两个字段**：`skills[].icon`（技能目录相对路径，字节走 `skill/file`）与 `connectors[].icon`（快照相对路径且必须在 `assets` 里，字节走 `import/asset`）；缺席即省略键。SDK `materializePack` **零改动**——技能图标随 `skill/files`、连接器图标随 `pack.assets` 自然落盘。
4. **实施期两处补齐**（原方案缺口）：①包级技能的图标原本**没有任何字段说明它是图标**，新增 `stamp_skill_directory_icons`（探技能自己目录的 `assets/icon.*`，**只在技能自己的目录里探**，绝不把包根 `assets/` 发给每个技能）；②团队 payload 从来没写过 `avatar`（`attach_plugin_display` 只在 agent 分支调用），补一行后**团队包终于带上它声明的头像**（`38` D8 的既有缺口）。
5. **一条诚实的边界**（`51` §3.3.5）：`connectors[].icon` 只在"单连接器 entry"产生；团包里 `mcpServers` 声明的连接器没有自己的图标来源，`icon` 恒缺席——把包图标广播给连接器就是给同一张图造两个主体（违反 `51` INV-3）。该边界由真机 EXI-004 钉住。
6. **门禁读数**：`nomifun-importer` 64 lib + 32 integration、`nomifun-app` 111、`nomifun-app-server` 192、`web` 586 / 1 skipped；`check:fingerprint` ✓ `fp-19`（10 落点 / 7 文件 + 站点 2 文件）；`bun run help --check` ✓；真机 `web/scripts/verify-export-icons.ts` **PASS**（EXI-001~005）。

## 本轮（2026-10-22 发布 `0.1.0-beta.12`）

`0.1.0-beta.12` 三出口发布完成（npm 四包 / GitHub Release / 站点），内容 = `49` 的目录检索与使用提示（不换指纹）+ `50` 的四类实体多语言展示字段（`fp-17` 的连接器字段改名 + `fp-18` 的展示字段），两轮**同批发布**，指纹因此一次跨两级（`fp-16 → fp-18`）：

1. **版本锁步**：`0.1.0-beta.12`（PR #359，merge `a547b1087`）；四包 `dist-tags.beta` 与 `versions` 均已转正，`latest` 不动（仍为 `0.1.0-beta.2`）；`check:release-sync` 绿（四 manifest + 8 pin + 站点 `release.json` 同值，站点双语文案 `56 / 83` 同值）。
2. **同一份 exe 服务两个出口**（不变量 4）：`agent-store:build`（release + `static-webui`）产出 `C98542D6…C63222`（210,356,224 B）；`release:pack --expect-sha256` 通过，**并从 npm 下载 runtime tarball 解包回算**——包内 `vendor/flowy-agent-store.exe` 与本地 release exe 同哈希（SHA256 逐字节一致），构成不变量 4 的双向证据。
3. **npm 发布**：`protocol → client → runtime-win32-x64 → sdk` 顺序上架，四包均 `tag=beta`；凭据用 `C:\Users\15165\Documents\flowy-npm-token.key` 经临时 `npm_config_userconfig` 注入（`npm whoami` = `starwaveai`），未改全局 `~/.npmrc`。注册表 `time`：client `08:27:17.696Z`、sdk `08:27:59.013Z`、protocol `08:28:26.860Z`、runtime `08:37:18.268Z`（runtime 的 tarball 80.9 MB / 解包 210,414,640 B，**异步处理约 10 分钟**才可见）。
4. **GitHub Release**：`v0.1.0-beta.12` prerelease（`draft=false`），zip 81,054,305 B、容器 sha256 `cd529920d9aabd82…`，`release:publish` 的**下载回验一次通过**；资产直链 `https://github.com/szStarWave/agent-store-site/releases/download/v0.1.0-beta.12/flowy-agent-store-v0.1.0-beta.12-windows-x86_64.zip`。
5. **站点上线**：站点仓 commit `e435a013`（PR #13，merge `95455333`）——`changelog` §2 新增 2.1 与版本表行、旧条目顺延重编号、§4 清空待发布批次；`upgrade` §2 表行 + 新增 §6.11 迁移步骤 + §8 口径更新；`release.json` 抬至同值。`check:docs-sync` 10 页 0 drift / `test:docs-sync` 16 / `check:release` 全绿。随后对 `95455333` 经 `CreatePagesDeployment` 触发（`dphseubl3zh9`），约 2 分钟 **Success / `usedInProd=true`**；部署后自检——中英 `typescript-sdk` 均 200 且预渲染正文含 `fp-18` / `56 / 83`、`changelog` 含 `0.1.0-beta.12` 与 §2.1、`/source/skills/_files.txt` 退役路径 **404**、`/source/skills/icons/FBS-BookWriter.png` **200**、构建日志无文件数/体积/存储超限（产物 648 files）、Release 资产（81,054,305 B）可下载且 `SHA256SUMS.txt` 与发布时一致（zip `cd529920…fafc`、包内 exe `c98542d6…3222`）。注：项目是 `Provider: Github` 型，`edgeone makers deploy` 的上传通道不适用（`docs/deploy-trigger.md` §1），且 GitHub 集成仍是断的（§8），每次发布都按该文档用 `CreatePagesDeployment` 手动触发。
6. **实施期两处修正**（随 PR #358、#359 落地）：`read_index` 不再把索引行 `name` 兜底进 `name_en`（否则技能 slug / 连接器中文名会污染 `display_name.en`，违反 `50` D6）；`AgentDetail` 的 `display_description` / `quick_prompts` 上移到 `AgentSummary`（与 beta.11 的 `tags` / `category_id` 同型）。
7. **门禁口径**：`release:check` 第 1 环（`ui/` typecheck）与 CI 的 `Repo gates → Auth login typecheck + smoke` 仍是既有红（后者报 `Export named 'tauriUpdatePackageSnapshot' not found`，main run `39738241636` 同样红），按 runbook §7.8 逐环执行——`check:fingerprint`（`fp-18`，本仓 7 文件 10 处 + 站点 2 处）、`check:release-sync`、`check:market`（17/17）、`cd web && bun run typecheck && bun run test`（584 通过 / 1 skipped）、`cargo test -p nomifun-app-server`（192 通过）、站点 `check:release` 全绿。
8. **既有观察（本次留下，需账号持有人处置）**：`runtime-win32-x64` 的版本历史里有一个**无任何 dist-tag / optionalDependency 引用**的 `0.1.0-beta.13`——它来自「runtime 异步处理期间误判为失败」后的一次重发；本次使用的 granular token 无 unpublish 权限（`403 …may not perform this action`），需在 npm 网页删除或长期忽略。`sdk` 的 optionalDependencies 全部指向 `0.1.0-beta.12`，安装链路不受影响。

## 本轮（2026-10-14 发布 `0.1.0-beta.11`）

`0.1.0-beta.11` 三出口发布完成（npm 四包 / GitHub Release / 站点），内容 = `43` 的市场分类与标签透出（`fp-14 → fp-15`）+ `44` 的四个面补齐（`fp-15 → fp-16`、`pack_format 3`），两轮**同批发布**，指纹因此一次跨两级：

1. **版本锁步**：`0.1.0-beta.11`（PR #335）；canonical packument 四包 `dist-tags.beta` 与 `versions` 均已转正（`time."0.1.0-beta.11" = 2026-10-14T11:18:29.844Z`）；`latest` 不动（仍为 `0.1.0-beta.2`）；`check:release-sync` 绿（四 manifest + 8 pin + 站点 `release.json` 同值，站点双语文案 `56 / 83` 同值）。
2. **同一份 exe 服务两个出口**（不变量 4）：`agent-store:build`（release + `static-webui`）产出 `B67D987D…F2EA1A7`（209,452,544 B）；npm runtime vendor 与 Release zip 内部 exe 同哈希（`release:pack --expect-sha256` 通过）。
3. **npm 发布**：`protocol → client → runtime-win32-x64 → sdk` 顺序上架，四包均为 `0.1.0-beta.11`、`tag=beta`；凭据用 granular token 经临时 `npm_config_userconfig` 注入（`npm whoami` = `starwaveai`），未改全局 `~/.npmrc`。
4. **GitHub Release**：`v0.1.0-beta.11` prerelease（`draft=false`），zip 80,717,341 B / 容器 sha256 `ae31144cd241a074…` 与 GitHub 服务端 digest 一致；本次 `release:publish` 的**下载回验一次通过**（beta.10 那次挂在 gh 的 TLS 抖动、需手工 `gh api` 收尾——本次设了 `HTTPS_PROXY=http://127.0.0.1:7890` 后未复现，登记为环境差异）；资产直链 `HEAD` 200。
5. **站点上线**：commit `bed53e8c`（PR #8）经 `CreatePagesDeployment` 触发（`dp0ktzaltwqn`），Success / `usedInProd=true`；部署后自检——中英 `typescript-sdk` 200 且正文含 `fp-16` / `56 / 83`、`changelog` 含 `0.1.0-beta.11`、`/source/**` 退役路径全 404、构建日志无文件数与体积超限、三市场 ModelScope 归档摘要一致（`publish:market --verify-only` 全绿）。
6. **台账转正**：本仓 `CHANGELOG.md` Unreleased → `0.1.0-beta.11`；站点 `changelog` §2 新增 2.1（JSON 块 / 表行 / 正文，旧条目顺延重编号）、`upgrade` §2 / §3 / §4 / §6.10 / §8；`docs-sync` 10 页 0 drift。
7. **更正（2026-10-14）**：站点 `changelog` §2 JSON 块里 `0.1.0-beta.10` 的发布时间原记整点值 `2026-10-12T07:30:00.000Z`，注册表实际输出为 `2026-10-12T07:31:25.974Z`（其余九个版本的 `time` 与注册表逐字一致）。按 D10=A 追加更正记录并改正三处（JSON 块 / §2.2 标题 / `upgrade` §2 表行）；发布日期 `2026-10-12` 这一事实不变。
8. **门禁口径**：`release:check` 第 1 环（`ui/` typecheck）仍是既有红，按 runbook §7.8 逐环执行——`check:fingerprint`（`fp-16`，本仓 7 文件 10 处 + 站点 2 处）、`check:release-sync`、`cd web && bun run typecheck && bun run test`（564 通过 / 1 skipped）、`cargo test -p nomifun-app-server`（191 通过）、站点 `check:release`（docs-sync 10 页 0 drift / market 0 finding / market-zips 10 / typecheck exit 0）全绿。
9. **既有观察（非本次引入）**：EdgeOne 构建日志仍打印 4 条 `error in root.headers.[0].source: char match error`（`edgeone.json` 的 headers 配置告警）；beta.10 的部署 `dpf5e0ewamu3` 日志里同样是 4 条，两次部署结果均为 Success——登记待查，不影响上线。

## 本轮（2026-10-13 实施 `44`：类别信息全面透出，尚未发版）

用户追问「通过 SDK 查看或导出专家/专家团/技能时，能看到类别信息吗」——`43` 只覆盖了商店目录面，四个面仍有缺口，本轮补齐。方案与实现见 [`44-store-category-parity-plan.zh.md`](44-store-category-parity-plan.zh.md)：

1. **wire（`fp-15` → `fp-16`，计数 `56 / 83` 不变——无方法增删）**：`AppServerTeamSummary` 增 `tags` / `category_id`；`AppServerSkillSummary` 增 `tags`；`AppServerExpertPack` 增同名两字段，`pack_format 2 → 3`（**产物契约独立于指纹**再次确认）。
2. **Team 面零导入器改动**：`attach_plugin_display` 本就对 agent 与 team 组件一视同仁地写入 `tags`/`category_id`，`team/list` 只是此前没读——补两行投影即生效。
3. **Skill 面新增导入期固化**：技能无 `plugin.json`，唯一标签源是市场索引行。`ImportRequest` 增 `index_tags`（由安装链从 `EntryFacts.index_info.tags` 传入），`ComponentBuilder` 只往 skill / single-skill 组件 payload 注入；读取侧经 `AppServerEntryAssets::tags_for_skill` 走与头像同一条 provenance 链（运行时目录 → `agent-store/<snapshot_id>/<slug>` → payload），**投影期不回查市场活树**——快照不可变，市场改标签要走一次升级才生效。
4. **导出面**：顶层包带团队行的声明，**每个成员包带自己的**（与 snapshot 作用域的 `assets`「顶层有、成员恒空」恰好相反，`44` D3）；包只带裸 `category_id`，解析需要消费方持有等价字典。
5. **SDK**：`protocol` 的 `SkillSummary` / `TeamSummary` / `ExpertPack` 同步；`APP_SERVER_EXPERT_PACK_FORMAT = 3`；`materializePack` 的 `expert-pack.json` 原样携带（代码路径未变，仅文档说明）。
6. **门禁**：`check:fingerprint` 绿（`fp-16`，本仓 7 文件 10 处 + 站点 2 处）；`check:release-sync` 绿（方法数未变，`56 / 83` 两语言同值）；`cargo test -p nomifun-importer` 74、`-p nomifun-app-server` 191、`-p nomifun-app --lib` 409、`web` 564 全通过（唯一红为既有基线 `every_production_conversation_service…`）。

## 本轮（2026-10-13 实施 `43`：市场分类与标签透出，尚未发版）

WorkBuddy 两个市场索引已带分类/标签元数据（experts manifest 顶层 `categories`、技能市场行内 `tags_zh/tags_en`），但 SDK 三个缺口让客户端拿不到。方案与实现见 [`43-store-categories-and-tags-plan.zh.md`](43-store-categories-and-tags-plan.zh.md)：

1. **wire（`fp-14` → `fp-15`，计数 `55 / 82` → `56 / 83`）**：新增一个**有 HTTP 路由**的方法 `store/categories`（`GET /api/app-server/store/categories`，同时登记 WS dispatch）；`AppServerStoreItem` 增 `category_id` / `category`（宿主 join 字典，未命中只给裸 id——宁可少给不猜）；`AppServerAgentSummary` 增 `tags` / `category_id`，**自 detail 上移**（`flatten` 不能带两个同键，`AgentDetail` 相应删字段）。
2. **store 投影**：tags 回退链 manifest → 索引行 → 空（技能/连接器无 plugin.json，marketplace.json 行内 tags 是唯一来源）；`read_index` 读 `tags_zh`/`tags_en` 按位配对，`legacy_tags_*` 以 zh 值去重后并入（真实样本：腾讯会议 `办公效率` 与主 tags 重复）。
3. **字典面**（`app_server_categories.rs`，新）：读 experts manifest 顶层 `categories` 与市场级 tags 全集，按 marketplace_id 进程内缓存、`list()` 的市场走查处登记根；缺失/解析失败回空数组不 500（分类缺失不是故障）。
4. **SDK**：`protocol` 增 `StoreCategory` / `StoreCategories`、`StoreItem`/`AgentSummary` 增量字段；`client.listStoreCategories()` + HTTP 绑定（静态段 `/store/categories`，防参数段遮蔽）+ `store.categories()`；`haystack()` 增分类名（「数据智能」可搜）。配对逻辑只在宿主做，SDK 消费已配对的 `LocalizedText[]`（D8）。
5. **门禁**：`check:fingerprint` 绿（`fp-15`，本仓 7 文件 10 处 + 站点 2 处）；`check:release-sync` 绿（`DOCUMENTED_ROUTE_SPLIT` 55/27 → 56/27，站点双语文案同改 `56 / 83`）。

## 本轮（2026-10-12 发布 `0.1.0-beta.10`）

`0.1.0-beta.10` 三出口发布完成（npm 四包 / GitHub Release / 站点），内容 = #325 的专家包插件级资产（`fp-13 → fp-14`、`pack_format 2`）+ `38` F4 悬空技能口径 + Unreleased 里攒着的连接器授权可见性修复：

1. **版本锁步**：npm 四包 `0.1.0-beta.10`（canonical packument 四包 `dist-tags.beta` 与 `versions` 均已转正复核）；`check:release-sync` 绿（四 manifest + 8 pin + 站点 `release.json` 同值，`55 / 82` 两语言同值）。
2. **同一份 exe 服务两个出口**（不变量 4）：`agent-store:build`（release + static-webui）产出 `EFA58837…AEB96`，npm runtime vendor 与 Release zip 内部 exe 同哈希；zip 容器 sha256 `8d27efdc…` 与 GitHub 服务端 digest 一致（下载回验在本机网络下不可行，按 runbook §3 S6 认可的服务端 digest 路径替代；直链 HEAD 200 / 80574596 B）。
3. **GitHub Release**：`v0.1.0-beta.10` prerelease（`draft=false`），zip + RELEASE_NOTES.md + SHA256SUMS.txt 三资产齐；`release:status` 绿。脚本 `release:publish` 两次挂在 gh 的 TLS 抖动（草稿已建、资产已传后死在 view 步），剩余动作（补 notes 资产、`-f draft=false`）用 `gh api` 按 release id 手工完成——记录为「脚本网络韧性」的已知缺口。
4. **站点上线**：提交 `72798521` 推送后经 `CreatePagesDeployment` 手动触发（`dpf5e0ewamu3`），轮询至 **Success / usedInProd=true**；部署后自检三项全过——双语文档页预渲染正文含 `fp-14` / `55 / 82` / `readImportAsset` / 插件级资产，三市场 ModelScope 归档摘要一致（`publish:market --verify-only` 全绿），下载直链 200。
5. **台账转正**：本仓 `CHANGELOG.md` Unreleased → `0.1.0-beta.10`；站点 `changelog` §2 新增 2.1（JSON 块 / 表行 / 正文，旧条目顺延重编号）与 `upgrade` §2 / §3 / §6.9 / §8（`6.9 从 beta.9 升到 beta.10`、差异清单插序）。`docs-sync` 0 drift。
6. **门禁口径**：`release:check` 第 1 环（`ui/` typecheck）既有红，按 runbook §7.8 逐环执行——`check:fingerprint` / `check:release-sync` / `cd web && typecheck && test`（563 通过）/ `cargo test -p nomifun-app-server`（191 通过）全绿；`release:check:site` 的 docs-sync 半边绿。
7. **dist-tag**：`beta` → `0.1.0-beta.10`，`latest` 不动（预发布不移动 latest）。

## 本轮（2026-10-12 实施 `38`：导出补齐插件级资产，尚未发版）

用户实测 `exportTeam()` 发现：团的技能能导出了，但**原始专家团的 `bin/` 文件、头像文件都没导出**。定位结论是「两件事」：头像（`avatars/`）是 doc `32` §2 刻意排除 `avatar_url` 的既定决定、只缺**可移植形态**；插件级 `bin/` `scripts/` 则是 `02` §9「执行安全模型落地前不启用」的产品边界。用户拍板**连可执行内容一起导**（含字节），方案与实现见 [`38-expert-pack-assets.zh.md`](38-expert-pack-assets.zh.md)：

1. **实测底数**（官方 experts 市场 zip：303 MB / 14,713 文件 / 381 插件 / 3 团）：361/381 插件带插件级 `avatars/`（403 文件约 109 MB）、17 个带 `bin/` 或 `scripts/`；样本 `stock-partner-team` 1.0.7 = `bin/init_task{,.cmd,.py}` + 8 张头像共 1075 KB。**技能内部**的 `bin/`/`scripts/` 本来就能导（`skill/files`，单文件 2 MiB、无扩展过滤）；缺的只有**插件级**（`skills/` 的兄弟目录）。真实样本团的脚本就按插件根寻址（`render.py` 的 `PLUGIN_ROOT = SCRIPT_DIR.parents[2]`、`embed_avatars.py` 的 `../../../avatars`），所以导出目录此前是**残缺的插件根**。
2. **wire（`fp-13 → fp-14`，计数 `55 / 80 → 55 / 82`）**：新增两个 **WebSocket-only** 方法 `import/assets`（列快照的插件级资产清单，按 `path` 排序带 sha256，上限 512 条超限置 `truncated`）与 `import/asset`（base64 单文件，与 `skill/file` 同形，单文件 2 MiB 从元数据先量后读）；能力位 `snapshot_assets` 独立声明。错误码复用技能文件面（`SkillFileError` → 同一组稳定码）。
3. **pack（`pack_format 1 → 2`）**：`AppServerExpertPack` 增 `assets`（按引用，成员 pack 恒空表——快照作用域，`38` D7）与 `avatar`（包级头像的快照相对路径，**仅当该文件确实列在 `assets` 里**，`38` D8）；`32` §2「排除呈现层元数据」的决定**部分演进**：进包的是可解析的路径，宿主 URL 仍排除。
4. **provider（`app_server_snapshot_assets.rs`，新）**：地址空间 = 三个前缀（`avatars/`、`bin/`、`scripts/`，`kind` 由首段目录决定不看扩展名），词法拒绝先行 + `canonicalize` 复核 + symlink 不列不读——骨架照抄技能文件面；组合根把**同一个 provider 实例**同时喂给 wire 面与导出适配器（`with_assets`），「包能列的」与「字节面能读的」由构造保证一致（`38` I1）；导出适配器保持「不碰文件系统」的既有承诺。
5. **策略**：`[expert_export]` 新增减项 `scripts`（缺省 `true`，`false` 时包的 `assets` 去掉 `kind:"script"` 条目、头像不受影响）。诚实边界写进代码注释与 `38` D5/D6：它修饰**包契约**而非字节面——`import/asset` 与 `import/get` 同权威，正如 `skill/files` 本就不受 `[expert_export]` 约束；真要「可执行字节不出宿主」，等 `02` §9 的执行安全模型。
6. **SDK**：`ExportDeps` 增 `readImportAsset`；`materializePack` 把资产按快照相对路径落盘（写前再做一次词法校验），`ExportResult` 增 `writtenAssets`——物化目录成为**完整的插件根**；清单成功后读失败照旧抛（不静默产出清单里有而盘上没有的目录）。
7. **指纹落点与门禁**：`check:fingerprint` 绿（`fp-14`，本仓 7 文件 10 处 + 站点 2 处）；`check:release-sync` 绿（`55 / 82` 两语言同值）；`DOCUMENTED_ROUTE_SPLIT` 55/25 → 55/27 + `DOCUMENTED_UNMAPPED` 增两方法；两仓文档同步（`05` §3.1/§4.4.1/附录、`07` §3.3、`32` 演进注、`35` 布局演进注、站点 SDK 指南两语言、`CHANGELOG`）。
8. **仍未做（`38` §5.3）**：F1 install 侧依旧不物化插件级资产——宿主自己跑这个团时，团脚本仍只能靠「Glob 到快照缓存里那份」找到 `bin/init_task.py`（这属于 `02` §9 的执行安全模型，与导出分开拍）；F2 逐成员头像归属（`plugin.json.members[].avatar` 不进快照 payload，映射由团自带技能承载）；F3 `scripts` 键修饰包契约而非字节面，硬边界留给 `02` §9；**F4（用户定口径）悬空技能是可接受现状非缺陷**——成员 frontmatter 声明在源运行时（WorkBuddy）本就无兑现机制，本仓与源对齐但落空时更诚实（如实上报），源收紧时才跟随收紧。
9. **真机验收（同日）**：新增夹具 `asset-pack`（包级 `avatar` 声明 + `avatars/`×2 + `bin/`×2 + `scripts/`×1 + 1 团 2 成员），`sdk-live-expert-export.ts` 扩 EX-012~015 后**RESULT PASS（15/15）**——清单/落盘字节/插件根寻址/persona 拒读/v2 确定性全过；`cargo test -p nomifun-app --lib` 402 通过（唯一失败是既有基线的 `router::state::tests::every_production_conversation_service…`，与本轮无关）；`cargo test -p nomifun-app-server` 191 全绿；`web` 563 通过。

## 本轮（2026-10-10 修复连接器 OAuth 的「可见性」与安装反查，尚未发版）

用户一次报了四条连接器问题（安装后禁用查不到、认证页是 workbuddy 品牌、重启后认证页说成功但日志 `slow_down`、github/百度网盘认证 URL 请求失败）。定位后**四条是三个不同的根因**，本轮只做其中已定性的两条（③ 的残余 与 ①），另两条需要先定产品口径：

1. **③ 回调页在说谎（本次修）**：回调的 code 一到就回 `Authorization successful!`，而 `exchange_code` 在它**之后**才跑。被网关按次限流（`slow_down`）的那次登录因此**在用户眼里是成功的**：他关掉窗口、不再重试，而 host 只在 `auth/status.error` 里记着失败。改法：`handle_callback_connection` 返回 `CallbackVisit { code, stream }`（不立即回包），`complete()` 在 token 交换有结果后才写页——成功页 / `Authorization not completed` + 经 `sanitize_oauth_error` 的句子；被拒的回调（CSRF、路径、缺 code/state、无待处理登录）也各回一页面向用户的话（不含期望路径），不再留下空白窗口。理由句由授权服务器响应拼出，故按 HTML 转义。
2. **③ 的「限流」那一半其实早就修了**：报告针对 `0.1.0-beta.7`（2026-09-20），而「回调端口固定 + 复用已注册 client」是 `eaeebc815`、「`slow_down` 冷却退避」是 `19453ed70`，两者都是 **2026-09-23**（`v1.4.8`）——晚于 beta.7。beta.8 起已生效。本轮在 `06` §7.2 补记冷却的**边界**：冷却表与 `last_login_error` 都是进程内状态，**重启 host 会清空冷却**，所以重启后立刻重试仍可能撞上同一个热计数器。
3. **③「认证中」状态（本次补）**：`connector/auth/status` 的 `state` 新增 `authorization_pending`——`06` §8 早就列过这个名字，App Server 一直没上报，于是「正在等用户」与「从没发起过」在协议面上是同一个答案。真源是**流程**不是凭据：取登录门闩时置位（冷启动 discovery 期间也算），`complete()` 结束时由 RAII guard 清除（成功/失败/超时/abort 都一样），并**优先于**已存凭据；一次只跑一个流程，所以别的连接器仍答 `not_authenticated`。
4. **不换指纹的理由（需评审确认）**：`05` 的触发条件列举的是「方法增删改名 / DTO 字段增减 / **事件** Payload 的字段或枚举增减 / 新增服务端主动请求」。本次**不加字段、不加方法、不加事件**，只是既有 `state` 字符串的既有取值域补全（该取值同时在 `oauth_state::AUTHORIZATION_PENDING` 与 `mcp.rs` 的 legacy 状态表里），且所有既有消费者对未知取值都是「继续轮询」而非误判，所以按**不触发**处理并在 `05` §9 写明；若评审要求按「任何 wire 变更」从严，则升 `fp-14` 并把两仓 12 处落点一次改齐。
5. **① 安装后禁用 + 查不到（本次修）**：两个独立缺陷。a) WebUI 的安装按钮走的是原始动词 `store/install-entry`，**绕过**了 SDK `store.install()` 里「连接器注册出来是 disabled，就绪检查先 enable 再探针」那一步——所以从商店页装出来的连接器停在「已禁用」，只有抽屉的组件开关能开；两个安装入口（商店页、市场管理）都改走 `store.install(item)`。b) 目录条目里**没有**任何字段承载它装出来的连接器名（真实例子：条目 `fenbi-baokao-decision` / 显示名「粉笔」→ server `fenbi_mcp`），于是 `search("fenbi_mcp")` 命中零条，而 `setEnabled`/`uninstall` 要的恰是带 `snapshot_id` 的 `StoreItem`；新增 `store.findByConnector(id)`（走 `installed()` 的每个快照组件做精确匹配，`id` 与 `name` 都收，找不到返回 `null`），并给 `StoreOperationOutcome` 补 `installedCount`（服务端自己的计数，缺席 = 该动词不上报）。
6. **② 与 ④ 本轮不动（已定性，待口径）**：两者同一个结构缺口——「预注册 OAuth client」今天只有**进程级**环境变量一条路（`MCP_OAUTH_CLIENT_ID`/`SECRET`/`REDIRECT_URI`，全局一份），而 github 与百度网盘不可能共用一个 client。④ 还有一层：两个条目的市场索引都声明 `auth_mode: server-side`，但目录里显示的认证方式是从 transport 推导的（sse/http → `oauth`），于是「平台侧持凭据」的连接器在 UI 里长出一个**必然失败**的「授权」按钮（github 连 RFC 8414 元数据都不发布，流程死在 discovery，浏览器都打不开）。②的 workbuddy 品牌来自「借用了 WorkBuddy 的 client」——fenbi 的地址本身就是 `…/workbuddy/mcp`。我们**拥有**的只有自己那一页回调页与动态注册时上报的 `client_name`：回调页已改（第 1 条），`client_name` 也补上了 `MCP_OAUTH_CLIENT_NAME`（env 优先，默认 `Nomifun MCP Client`）——**但那只在「我们自己注册 client」的那些 provider 上生效**，走平台侧 client（WorkBuddy 那份）的同意页改不动。要真正换成自己的品牌，仍得按连接器声明 client（+ 对无元数据的服务连 authorize/token endpoint 一起声明），或者像 `cli` 连接器那样显式拒绝并给原因；两者都先要一个产品口径。

## 本轮（2026-10-10 发布 `0.1.0-beta.9`）

按 `25-release-runbook.zh.md` 的 S0–S8 走完一次发版，三个出口全部就绪。本版相对 `beta.8` 的实质增量：
`fp-12` → `fp-13`（`market/settings` / `market/settings-set`）、市场源下载与受控自动升级策略、
`exportTeam()` 团队包级技能修复（后两项分别见本仓 PR #297 与 #316）。

1. **权威二进制（S1）**：`bun run agent-store:build`（含 `static-webui`）⇒
   `target/release/agent-store.exe` 208,851,968 字节，SHA-256
   `D194CF7FF0C7753CC61D8FACD3E0BA816862049588FAEF6378EC3B7ADC5C0983`；vendored 副本同哈希，
   `verify-published-sdk` 输出 `VERIFY-OK { protocol_version: "fp-13", version: "1.6.0", models: 6, storeItems: 0 }`。
2. **版本锁步（S2，本仓 PR #317）**：四个 `package.json` + 8 处依赖/平台 pin 改到 `0.1.0-beta.9`（4 文件 12 行），
   站点仓 `content/release.json` 同值 ⇒ `check:release-sync` 报「4 manifest + 8 pin + 站点 release.json」同版本。
3. **门禁（S4，逐环跑）**：`check:fingerprint` 绿（`fp-13`，本仓 10 处 + 站点 2 处）、`check:release-sync` 绿、
   `cd web && bun run typecheck` exit 0 且 `bun run test` **555 passed / 1 skipped**、
   `cargo test -p nomifun-app-server` **186 passed**、站点半边 `release:check:site` exit 0。
   **如实登记**：`bun run release:check` 的第 1 环（`ui/` typecheck）在 main 上仍红
   （`renderer/pages/videoCanvas/oc`，CI 内已注明），`check:agent-vocabulary` 亦红
   （`nomi-agent` / `nomifun-mcp` / `docs/architecture/agent-harness-modes-review.zh.md`）——两者与本次发布无关，
   按 §7 缺口 8 逐环跑并登记，**不声称 `release:check` 通过**。
4. **npm 四包（S5，tag=`beta`）**：protocol `04:34:23Z`、client `04:34:07Z`、runtime-win32-x64 `04:35:57Z`、
   sdk `04:34:35Z`（均为 2026-10-10 UTC）；canonical packument 复核 `dist-tags.beta = 0.1.0-beta.9` 且
   `versions` 含该版本（runtime 包体积大，转正最慢，约 2 分钟后可见）。
   **dist-tag 决策：`latest` 未移动**，仍指 `0.1.0-beta.2`——预发布不移动它。
5. **GitHub Release（S6）**：站点仓 `v0.1.0-beta.9`（prerelease，`04:40:05Z`，target `main`），
   zip 80,500,825 字节；GitHub 服务端 `digest` 与本地打包产物 sha256 逐字一致（`eefd7370…6cd2`），
   `SHA256SUMS.txt` 记录 zip 内 exe = `D194CF7F…C0983` ⇒ **同一份 exe 服务两个出口**（不变量 4）。
   本次以**服务端 digest** 代替 76.8 MB 的下载回验（§3 S6 允许的备选判据），并在部署后独立验证直链可达。
6. **站点上线（S7）**：站点仓 PR #4 合并为 `b36666b2`，手动触发 EdgeOne 部署 `dpss11z0i98f`
   （`Success`、`UsedInProd: true`）。部署后自检五项全过：中英 SDK 页有正文（`导出助手函数` /
   `Export helper utilities`）、构建日志无 `File count exceeds` / `File size limit` / `storage limit`、
   退役路径 `/source/*/_files.txt` 均 **404**、目录页头像 `/source/skills/icons/FBS-BookWriter.png` **200**、
   Release 直链 **200 且长度 80,500,825**；另 `publish:market --verify-only` 三个市场归档远端摘要一致。
7. **台账（S8）**：站点 `changelog` §2.1 已按「已发布事实」写入、§4 未发布台账清零（随站点 PR #4）；本条目即本仓记录。
8. **顺带**：站点 SDK 指南此前补写的「团队的技能怎么导出」（站点 PR #3）随本版首次对用户可见。

## 本轮（2026-10-10 修复 `35`：团的技能一个都导不出来）

用户报「用新增的 `exportTeam()` 导出专家团，技能还是空的」。定位结论：**SDK 没错，是服务端的团 pack 只留了一条技能来源**。

1. **根因**：`app_server_expert_export.rs` 的 `export_team` 把顶层 `skills` **硬编码**成 `Vec::new()`
   （同一结构体里紧邻的 `connectors` 走的是「读该团自身快照的安装态」，技能这一行没有对应实现）；
   成员技能只从成员 Agent 的 frontmatter `skills:` 读（`frontmatter.rs:229`），而官方团普遍**只在包级声明**。
2. **真机读数（修复前 → 修复后）**：对官方市场源逐个 `import` → `install` → `exportTeam`
   （`agent-store-site/market-source/experts/plugins`，临时数据目录，ad-hoc 探针脚本）：
   - `stock-partner-team` 1.0.7（包级 3 个技能、7 名成员零声明）：`pack.skills` `[]` → **3 个**
     （`westock-data` / `westock-tool` / `md-to-html`），`writtenSkills` `[]` → **3 个**，
     导出目录从「只有 `members/` + `expert-pack.json`」变成 **26 个文件**且含 `skills/`；
   - `software-company` 1.1.0（包本身不带技能）：仍是 `[]` —— 空得对；
   - `edgeone-makers-experts` 1.0.2（成员各自声明 10 个）：**不变**（10 个，两个来源的并集）。
3. **修法**（用户拍板方案 A）：新增 `team_skills(&snapshot_id)`，逐字镜像 `team_connectors`——
   `list_installation_state` 取 `kind == "skill" && installed == 1`，`{id, name}` 同值，按行序去重。
   成员声明仍留在 `team.members[].skills`，合并去重仍是客户端 `materializePack` 的事。
   两条口径：**不按 `disabled` 过滤**（技能无启用态，`install/disable` 只写目录标记
   `skill_disable_flag_only`）、**`installed = 0` 不报**（manifest 声明过 ≠ 宿主装上了）。
4. **夹具与判据（这次的真正教训）**：仓库夹具 `software-company` 是手写的、成员 frontmatter 里带着
   `skills:` 声明，而市场里的同名包 1.1.0 一个都没有 ⇒ **夹具比真实市场多了东西**，把 bug 遮住了；
   live 脚本 EX-010 的判据还写着 `danglingSkills.length > 0`，**把「技能解析不出来」当成了 PASS 条件**。
   现新增夹具 `package-skills-team`（镜像官方团形状：包级两个技能、成员零声明，其中一个技能还带
   `references/`）；EX-010 判据改为「包级技能必须落盘且逐字节相同 + 每个声明恰好落在 written/dangling
   一侧且两侧不相交」；新增 EX-011（成员零声明 ⇒ 技能只可能来自包级）。
5. **文档**：`32` §3.1/§6/§7（订正记录 + EX-009）、`35` §1.3/§3.3/§5/§6（订正记录 + S6）、本文档索引两行、
   `CHANGELOG.md`、`web/packages/sdk/README.md`。**站点仓未改**：全站 grep `恒空` / 顶层 `skills` 无相反表述，
   `typescript-sdk.md` §4.4 的「顶层去重聚合」与新行为一致。
6. **指纹与跨仓**：零 wire 形态变化 ⇒ `fp-13`、方法计数 `55 / 80`、`pack_format: 1` **全不动**。
   `bun run check:fingerprint` 绿（本仓 10 处 + 站点 2 处）、`bun run check:release-sync` 绿（`55 / 80` 同值）。
7. **自检读数**：`cargo test -p nomifun-app --lib` **390 passed / 1 failed / 1 ignored**——**那一条红的是
   `main` 上的既有问题**，与本次改动无关：`router::state` 的
   `every_production_conversation_service_uses_shared_private_event_and_execution_boundaries` 用
   `split("#[cfg(test)]")` 截「生产源码」，而 `state.rs` 第 824 行现在有一个 `#[cfg(test)]` 块，截出来的片段里
   `ConversationService::new(` 是 0 个（该文件与 `origin/main` **逐字节相同**）；本次新增的 3 条
   `app_server_expert_export` 单测全绿（该模块 **13/13**）。`cd web && bun run typecheck` exit 0；
   `bun run test` **555 passed / 1 skipped**。
8. **活体读数（已跑）**：`cargo build --bin agent-store` 的 debug 二进制 + SDK `launchHarness`，
   `bun scripts/sdk-live-expert-export.ts` **RESULT PASS**——EX-010
   `packageSkills=["release-notes","review-checklist"]`、`written` 同值、`dangling=["planning","requirements","coding"]`
   （修复前 `written` 恒为空）；EX-011 `memberDeclarations=[]`、`written=["alpha-playbook","beta-playbook"]`、
   `alphaBytes=247`、`stepsBytes=54`、`dangling=0`（带 `references/` 的引用文件也与 `skill/file` 逐字节相同）。
9. **尚未做（如实登记）**：`bun scripts/smoke.ts` 未跑（本次不碰 mock 端到端面）；`nomifun-importer` 的 crate
   单测未跑（新夹具由 EX-011 端到端覆盖：`status=completed`、5 个组件、0 错误）。

## 本轮（2026-09-29 实施 `37`，尚未发版）

按 `37-market-download-policy.zh.md` 把「下载 / 更新 / 自动」拆成三条互不覆盖的通道，并落地：

1. **启动通道（配置 + 环境变量）**：`[default_marketplaces.<id>]` 新增 per-source
   `download_on_start`（缺省 `true`，保持「写进配置即启动下载」的旧语义，`false` 时只写注册行、
   归档留给显式 `market/refresh`）；新增 `AGENT_STORE_MARKET_DOWNLOAD=eager|lazy|none`
   （进程级覆盖，`none` 连注册都不做）与 `AGENT_STORE_CONFIG=<path>`（SDK 可指向自己的配置文件——
   这是 per-source 字段对 SDK 使用者可用的前提）。`default_marketplace_plan` 改为
   `(&Path, Option<MarketDownloadOverride>) -> Vec<DefaultMarketPlan>` 纯函数，
   五种组合全在单测里。
2. **运行期通道（`fp-13` 新增两个方法）**：`market/settings`（读）与 `market/settings-set`（写）
   走 `/api/app-server/market-settings`（刻意避开 `/markets/{marketplace_id}` 的静态段遮蔽）。
   真源是 `~/.agent-store/config.toml`：写面用 `toml_edit` 只改指名键并**回读文件**作答，
   调度器每轮重读文件，故保存即生效；未知条目类型、超范围周期、空补丁、白名单外字段一律
   `invalid_request` 且文件不动；`0` 是「关闭」的写法，读回是 `null`。
3. **扫掠通道（受控自动升级）**：市场级 `auto_update` 的语义从「只刷新索引」扩为
   **「刷新索引 + 自动升级从该市场安装的条目」**（`18` §9.2 的口径同步订正）。默认白名单
   `["agent","team","skill"]`——**连接器绝不隐式包含**（其升级会因配置变化被置为停用，
   无人值守等于静默掉线，`36` §3.4）；用户手动停用（组件 `disabled=1`）、
   `blocked_reason` 非空、只导入未安装三种情况硬跳过；`entry_auto_update_kinds = []`
   即回到旧行为。调度器从「`interval(cadence)` 启动时定死」改为「60s tick + 每轮判到期」，
   周期因此可热改（`tokio::time::interval` 无法在运行期改周期，这是必须重构的原因）。
   新读数 `last_sweep { at, refreshed, upgraded, failed[] }` 随读面返回（纯内存，不写盘）。
4. **SDK 与 WebUI**：`packages/client` 新增 `getMarketSettings` / `setMarketSettings`；
   `packages/sdk` 的 `SpawnOptions` 新增 `marketDownload` / `configPath`（映射为上面两个环境变量，
   显式 `env` 仍优先）；设置 →「市场源」新增宿主级策略卡片（周期、条目类型多选、连接器警告、
   上次扫掠读数与失败明细），中英双语键齐备。
5. **指纹与跨仓**：`fp-12` → **`fp-13`**，方法计数 `53 / 78` → **`55 / 80`**；
   本仓 7 文件 10 处 + 站点 2 文件全部更新，两语言 `typescript-sdk.md` 的指纹与计数同值。
6. **文档**：新增本文档索引行与 `37` 全文；`05`（头部指纹、§3.3 新增一节、§4 决策表两行、
   §4.6 市场源/路由/策略规格、归档新增 fp-13 段）、`18` §9.2、`30` §11、`36` §2、`21` D7、
   `16` R16 同步订正。
7. **自检读数**：`cargo test -p nomifun-app-server` **186 passed**；`cargo test -p nomifun-app --lib`
   **381 passed / 1 ignored**（含 `app_server_store` 的两条新纯函数单测）；
   `cd web && bun run typecheck` exit 0；`bun run test` **555 passed / 1 skipped**；
   `bun run check:fingerprint` 绿（`fp-13`，本仓 10 处 + 站点 2 处）；`bun run check:release-sync`
   绿（`55 / 80` 两语言同值）。
8. **活体读数（已跑）**：`cargo build -p agent-store` 的 debug 二进制 + SDK `launchHarness` 驱动，
   逐条通过——握手 `fp-13`；`download_on_start = false` 只注册不取包且**数据目录零归档**；
   `AGENT_STORE_MARKET_DOWNLOAD=none` 时注册表与商店**都为空**；`market/settings-set` 写穿
   `config.toml`（注释逐字存活、未知类型被拒后文件字节不变、**重启后仍在**）；
   **60s tick 真跑了一轮**：`last_sweep = { refreshed: 1, upgraded: 0, failed: [] }`。
   `bun scripts/smoke.ts`（mock 端到端）**smoke passed**；`bun run check:market` self-test 17/17。
9. **尚未做（如实登记）**：**条目自动升级的活体读数**需要一个「装了旧版 → 市场出新版」的官方市场
   夹具（官方归档由发布侧产出，本地无法构造），由两条纯函数单测 + 假 store 的升级段单测覆盖；
   `smoke --real` 未跑；本次未发版（npm 四包与站点上线按 `25` runbook 留到发版轮，
   站点仓 `typescript-sdk.md` 的指纹与计数已改好但未提交）。


## 上一轮（2026-09-28 发布 `0.1.0-beta.8`）

按 `25-release-runbook.zh.md` 走完整条发布链（S0–S8），三个出口全部完成：

- **npm**：四包同版本 `0.1.0-beta.8`（`protocol` → `client` → `runtime-win32-x64` → `sdk`）；
  `dist-tags` = `{ beta: 0.1.0-beta.8, latest: 0.1.0-beta.2 }`——**`latest` 有意不动**（预发布不移动
  它，`25` §3 S8.3）；注册表 `time` 读数 `2026-09-28T10:23:47.656Z`。
- **GitHub Release**：`v0.1.0-beta.8`（prerelease，`2026-09-28T10:24:54Z`），资产
  `flowy-agent-store-v0.1.0-beta.8-windows-x86_64.zip`（75,652,542 B）+ `SHA256SUMS.txt`；
  `release:publish` 的下载回验通过。
- **站点上线**：站点仓 `fef8b809` 推到 `main`，`CreatePagesDeployment` 触发部署 `dp57gh5h8i64`
  （EdgeOne 项目 `makers-yjnkgelxhuduo`，`ap-guangzhou`）。

本次内容 = 两条线合流：`34`（连接器用户凭据，第 1–7 步）与 `36`（商店条目更新），加 `35` 的 SDK
导出。**协议指纹 `fp-8` → `fp-12`**（跨 `fp-9`/`fp-10`/`fp-11`/`fp-12`），方法计数 `73` → `78`，
HTTP 路由映射 `48` → `53`。破坏性变更与逐版本迁移步骤落在站点 `changelog` §2.1 与 `upgrade` §6.7；
站点 `changelog` §4 台账**清零并转正**，`upgrade` §2/§3/§8 同步（中英对称，`check:docs-sync` 0 drift）。

1. **商店条目更新（`36`，8 步）**：新增 `store/update-entry`——先装新版本、装成功才释放旧版本，失败
   保留旧版并回滚新快照；专家原地升级保 Preset id，连接器复用同一 `mcp_servers` 行，技能按快照各自
   成目录。同批修两个前置缺陷：条目版本进导入请求（技能/连接器此前被钉在 `1.0.0` 占位版本，并补齐
   技能市场索引的读取）、安装态写入按 `(snapshot_id, component_id)` 收窄。客户端 `store.update()`、
   `updateHint()` 由 `uninstall_reinstall` 改 `update`、`StoreOperationOutcome` 补 `errors`/`warnings`
   （`18` D10 收口）；WebUI 抽屉换成真按钮（`21` D16 追记）。
2. **连接器用户凭据（`34`，1–7 步）与 SDK 导出（`35`）**：实施记录见下节（本轮之前那一轮），本版首次发布。
3. **发布期补的一处修复**：`to_config_json` 此前无条件写出空的 `values`，会让**每一行既有 HTTP/SSE
   server** 在下一次保存时被判为「配置变更」（停用 + 清空已探测工具）；现仅非空时写入（`34` §5.3 已记）。
4. **跨仓事项**：站点仓 `content/release.json` 同步到 `0.1.0-beta.8`（`check:release-sync` 的两仓同值
   判据）；站点两语言 `typescript-sdk.md` 的指纹与「`53 / 78`」计数与本次一致。
5. **自检读数**：`check:fingerprint`（`fp-12`，本仓 7 文件 10 处 + 站点 2 文件）/ `check:release-sync`
   （四包 + 8 pin + 站点 `release.json` 同值，`53 / 78` 两语言同值）/ `check:market`（self-test 17/17）/
   `web typecheck` + `web test`（555 passed, 1 skipped）/ `cargo test -p nomifun-app-server`（180）/
   `nomifun-mcp`（267 + 全部集成目标）/ `nomifun-common`（247 + 19）/ `nomifun-db --lib plugin_snapshot`
   （8）/ `nomifun-importer`（48 + 25）/ 站点 `check:release`（exit 0）—— 全绿。`verify-published-sdk`
   打印 `VERIFY-OK`（`protocol_version=fp-12`）；`release:pack --expect-sha256` 通过，npm runtime 包内
   二进制与 S1 产物同一 sha256（`c23bc5e3…`，不变量 4）。**一处既有红**：`importer_e2e` 的
   `importer_mention_resolves_installed_preset_and_agents_run_gate`（`origin/main` 上 `042ce226b` 的
   gate 改动所致，`30` §287 有登记），与本轮无关。
6. **仍未做**：`25` §7 的既有缺口不变——runtime 包只有 Windows x64 一条真实路径、两仓都没有发布 CI、
   EdgeOne 的 GitHub 自动触发失效需手动调 API 触发。

## 上一轮（2026-09-23 实施，随 `0.1.0-beta.8` 发布）

按 `34-connector-user-credentials.zh.md` 的 §9 顺序实施"连接器用户凭据（key / token 类）"，
第 1–6 步完成，并加上第 7 步「自带 MCP server」（`connector/register`，`fp-11`）。**指纹已 bump
到 `fp-11`**（第 4 步上到 `fp-9`，方法计数 `48 / 73` → `51 / 76`；第 5 步把表单文案归位到块上，
计数不变；第 7 步加一个方法，`52 / 77`），两仓已同步。**已随 `0.1.0-beta.8` 发布**（发版链读数见上节）。

1. **第 1 步（导入 + 解析）**：导入期保留 `headers` / `staticHeaders` 并按拼写表归一传输
   （`sse` 不再被压平成 `http`）；`secret_ref` 增加 `${secret:NAME}` 模板形式；探针 / 调用 /
   DB 行 / 会话快照 / ACP 五条路径共用解析入口并 fail-closed，缺凭据返回新增的
   `MCP_MISSING_CREDENTIAL`（422）。**零协议变更**。
2. **第 2 步（声明归一）**：`token-schema.json` 归一为 `credential` 组件（字段 + 双语言 +
   取密钥入口 + `doc_url`）；`${NAME}` 按 §5.4 升级引用；secret 默认值丢弃并告警；
   `auth_mode` 取自市场索引。**实施期发现原文两处会误导实现并已改文档**：`kind` 判定不能复用
   `looks_sensitive_key`（它匹配裸 `api`，会把 tdengine 三个普通设置判成密钥；实测 65/9 vs
   68/6），`values` 的前提是四处带 `deny_unknown_fields` 的类型都要加字段。
3. **第 3 步（运行时 + 键控）**：`values` 层（`McpTransport` / `McpServerTransport` /
   `SessionMcpTransport` / 网关 DTO）；`TransportScope` + `resolve_request_string` 两类命名空间
   分流；`<principal>:NAME` 键控与安装所有者可见性规则；探针与工具调用两条路径接通调用者身份，
   stdio 会话池按"解析后的 env"复用。**装配路径经核对无需改**：`is_instance_owner` 门禁之后
   只有安装所有者的会话会注入 MCP。
4. **第 4 步（协议面）**：`credential` 块（`mode` / `status` / `missing` / `fields`）按**调用者**
   投影到连接器目录；`[credentials]` 的写入面（`toml_edit` 最小改动，注释与排版保留）；
   `connector/credential/get|set|clear` 三方法 + HTTP/WS 路由 + SDK 三个方法与协议类型；
   值两个方向都不过线（`fields[].value` 只对 `plain` 出现，有逐字断言）。
5. **第 5 步（WebUI + 归位）**：`ConnectorCredentialForm`（schema 驱动；`secret` 掩码不预填不回显，
   `plain` 预填；空值不提交）；抽屉按 `credential.mode` 给入口、徽标统一为四态并带缺失项数量；
   写入后按探针同形刷新。**这一步抓到并修掉第 4 步的两处接线问题**：`credential.mode` 挂在凭据
   声明上而 `auth_mode` 实际写在 `connector` 组件里（61 个 `token` 连接器因此全是 `mode: none`，
   14 个 `server-side` 类又落回 `oauth`）；表单文案被逐字段复制（`doc_url` 应属表单，
   市场只在 schema 顶层声明一次）。后者是 wire 变更，指纹 `fp-9` → **`fp-10`**。
6. **第 6 步（存储终态）+ 活体验收**：`CredentialQuery` 把"这个调用者能解析到什么"收成一处，
   `None` 按安装所有者解析，`scope_credentials` 把宿主级裸键一次性改名到 `<owner>:NAME`（幂等、
   冲突不擅断）。**`web/scripts/verify-connector-credentials-live.ts`** 起一个记录请求的 mock MCP
   server 跑完整条链（41 条断言）——**它第一次跑就抓出两个只发请求才看得见的 bug**：归一形态被
   二次加前缀（`${secret:secret:NAME}`）、`set` 不清除上一次探测的判定。
7. **第 7 步（自带 server）**：`connector/register`（`fp-11`，`52 / 77`）+ **模板即声明**——
   宿主从未导入过的 server 也能从自己的 `transport` 派生凭据表单，于是"外部开发者自带 server
   与 key"不必再打成市场条目。密钥仍只走 `credential/set`，注册出来的行 disabled，方法在安装
   所有者专用面上；活体脚本同时覆盖这条路径（register → 缺键 → set → 探针收到解析后的 header）。
8. **自检读数**：`check:fingerprint`（`fp-11`，本仓 7 文件 10 处 + 站点 2 文件）/ `check:release-sync`
   （`52 / 77` 两站点指南同值）/ `web typecheck` + `web test`（551 passed, 1 skipped）/
   `cargo test -p nomifun-app-server`（180）/ `nomifun-app` lib 368 + 连接器凭据 e2e 2 /
   `nomifun-common` 247 / `nomifun-mcp` 266 lib / `nomifun-importer` 48 lib + 23 集成 /
   站点 `check:docs-sync` 0 drift + `test:docs-sync` 16 —— **全绿**（当时 `check:release-sync` 的版本
   一项除外：同一条分支上另一条工作线把 `sdk` 包提到 `beta.8` 而 `protocol` 未同步；该处已由本轮
   版本锁步补齐，`sdk` + `protocol` + 站点 `release.json` 现在同为 `0.1.0-beta.8`）。
9. **仍未做**：`connector/unregister`（注册出来的行只能用宿主的 MCP 管理面删）；§9.1 第 5 条的
   `sse` 与"空值待填"两种形态仍由 Rust 层覆盖；与凭据无关但同趟撞到的 `install/uninstall` 后
   重装同内容装出空结果（见文 34 §10）。
   上一轮（`0.1.0-beta.7`）的发布记录见下节。

## 上一轮（2026-09-20 发布 `0.1.0-beta.7`）

**第四次走完整发布链**，也是**第一次发布带真实 wire 变更的版本**（前三版都只动 TS 侧或纯加法）：

1. **npm**：`protocol` / `client` / `runtime-win32-x64` / `sdk` 四包同为 `0.1.0-beta.7`，dist-tag `beta`；`latest` 仍指 `0.1.0-beta.2`（按手册**有意不动**）。包内顺序 protocol → client → runtime → sdk。注册表 `time`（sdk 口径）`2026-09-20T10:33:48.685Z`；另三包 protocol `10:33:40` / client `10:34:16` / runtime `10:35:01`。**CDN 读取侧滞后这次比上一版更久**：manifest 约 1 分钟后转正，但 tarball 持续 404 达 **10 分钟以上**（`npm i` 报 `ETARGET` / `404`，而 `npm view <version>` 已经能打印），最终自行恢复——与手册 §1 的告警一致，**不是发布失败**。
2. **同一个 exe 服务两个出口**：`target/release/agent-store.exe`（`--features static-webui`，构建 **29m38s**，`sha256 A36DF518…BC3934D5`）经两个出口发布——npm runtime 包里**从干净目录 `npm i` 装回来复核，包内 exe 与本地构建逐字节相同**，且装回来的 `protocol` 声明确为 `fp-8`、`client` 声明确有 `agents.export` / `teams.export`；站点 Release 资产 zip 76,239,655 B，`release:publish` 的**下载回验 sha256 一致**。
3. **本版是破坏性发布，判据是指纹严格相等**：`fp-7` → **`fp-8`**，新增两个 **WebSocket-only** 方法 `agent/export` / `team/export`（方法计数 `48 / 71` → **`48 / 73`**，映射数不变）。**但没有类型收窄或改名**，`launchHarness` 用法不变，所以调用方代码通常无需改动。方案、责任清单 R1–R11 与全部读数见 `32-expert-pack-export.zh.md`；发布前 `verify-published-sdk` 对自建 exe 报 `VERIFY-OK { fp-8, 1.4.4, models: 5, storeItems: 0 }`。
4. **工作树干净，没有上版那种「exe 含未提交代码」问题**：构建输入的 Rust 源码与 `origin/main` **逐字节等价**（工作树当时停在分支 `docs/context-injection-and-projection`，只多 3 个 `docs/architecture/*.zh.md`，已核实它们**不参与编译**——没有被任何 `include_str!` 引用）。发布基线 `7e400a2a9`，所以**「已发布二进制 == 某个提交」本版成立**（上一版不成立）。
5. **发版前修正站点文档 9 类事实问题**（子代理审计 + 逐条对源码/仓库核验）：
   - **英文 `upgrade` §2 缺 `0.1.0-beta.6` 整行、§3 dist-tag 与 JSON 停在 `beta.5`**（`62dacb26` 当时只更新了中文，中英不一致而 `check:docs-sync` 看不见——它只比标题层级/代码块/表格列数/内链）；
   - `typescript-sdk` §4.1 指向 `upgrade` **§8.2 的死链**（该节已在 `62dacb26` 并入 §6.5，指针没跟着改）；
   - `typescript-sdk` §3.4 与 §5.2 漏登记 `agents.export()` / `teams.export()`（`examples-sdk` §9.1 早已写了用法）；
   - `examples-sdk` 路由表外方法数 `23` → **`25`**（`48 / 73` 之下，`62dacb26` 改了 `typescript-sdk` 却漏了这一处）；
   - `changelog` §1「破坏性变更走 minor 号」与同页 §3 的 2026-09-16 修订口径自相矛盾。
   - **一处审计结论我没有采纳**：审计说 `changelog` §4 的 `截至 2026-09-24` 是「未来日期」。它不是笔误——`fp-` 谱系本就有「按谱系取标签、常超前于日历」的既有约定（本索引上一轮条目 §日期标签说明、`30` §D4 已记），而且该行随本次发版**整体改写**，不再是问题。
6. **站点同步**：`changelog` 新增 §2.1（破坏性 + 升级影响 + 新增 + 修复），JSON 块与版本表按注册表输出逐字更新，旧 §2.1–§2.6 顺延为 §2.2–§2.7 并把交叉引用（§2.1/§2.2/§2.3）同步，§4 台账清零；`upgrade` §2 版本表（补 beta.7 + 英文补 beta.6）、§3 dist-tag/JSON、**新增 §6.6**（`beta.6` → `beta.7` 迁移，含「断言过指纹字面值会失败」与 `AGENT_STORE_BIN` 两条要确认的事）、§8 改为「工作区与产物一致」并记录两批已发布增量；`typescript-sdk` §1 版本状态与协议面口径；`content/release.json` 同值。站点提交 `786232fb`。
7. **自检读数**：`check:fingerprint`（`fp-8`，本仓 7 文件 10 处 + 站点 2 文件）/ `check:release-sync`（`beta.7` 四 manifest + 8 pin + 站点 release.json + `48 / 73`）/ `web typecheck` / `web test`（**513 passed, 1 skipped**）/ `cargo test -p nomifun-app-server`（**173 passed**，比上版多 8 条——含 `agent_store_registration_repairs_a_previously_null_output_ceiling` 与 `never_overwrites_an_explicit_output_ceiling` 两条新钉）/ 站点 `check:release`（`check:docs-sync` 0 drift + `test:docs-sync` + `check:market` + `test:market` + `test:market-zips` + `typecheck`）**全绿**。

## 本轮（2026-09-18 发布 `0.1.0-beta.6`）

**第三次走完整发布链**，也是第一次**发版前先做文档事实核验**：

1. **npm**：`protocol` / `client` / `runtime-win32-x64` / `sdk` 四包同为 `0.1.0-beta.6`，dist-tag `beta`；`latest` 仍指 `0.1.0-beta.2`（按手册**有意不动**）。包内顺序 protocol → client → runtime → sdk。注册表 `time`（sdk 口径）`2026-09-18T11:08:21.813Z`；另三包 protocol `11:06:44.679Z` / client `11:06:28.854Z` / runtime `11:08:13.963Z`。**发布刚结束时 canonical packument 仍是旧值、tarball 甚至假 404，约 2 分钟后转正**——与手册 §1 的告警一致。
2. **同一个 exe 服务两个出口**：`target/release/agent-store.exe`（`--features static-webui`，构建 **25m29s**，`sha256 823A9492…DB7DB146`）经两个出口发布——npm runtime 包里**从干净目录 `npm i` 装回来复核，包内 exe 与本地构建逐字节相同**；站点 Release 资产 zip 76,169,002 B，GitHub 服务端 `digest` 与本地 `SHA256SUMS.txt` 一致。
3. **本版唯一破坏性变更是 SDK 入口**（方案与取舍：`31` §5 方案 B + §10）：`launchClient` → **`launchHarness`**、`LaunchedClient` → **`Harness`**、`LaunchOptions` → **`HarnessOptions`**，返回值不再有 `.client` 一跳，`initializeResult` → **`handshake`**，`close()` 语义变强。**wire 面未动**——指纹仍 `fp-7`、方法计数仍 `48 / 71`，所以这是**纯 TS 侧**破坏性变更，不触发指纹流程；发布前 `verify-published-sdk` 对自建 exe 报 `VERIFY-OK { fp-7, 1.4.3, models: 5, storeItems: 0 }`。
4. **发版前修正站点 API 参考 13 处事实错误**（子代理审计 + 逐条对源码核验，全部属实）：`7 个子客户端`→**9**、protocol「无任何运行时代码」、`request_id`→**`requestId`**、`readiness.url` 被当成 API 根、`catchUp()` 被当成手动追平、市场「整棵树镜像 / 约 90 秒」、`requestTimeoutMs` 的错误建议、`experimental` 标记不存在、`ReasoningEffort` 缺 `max`、§5.2 缺 `runs.plan` / `connectors.call` / `skills.files·readFile`、就绪超时消息缺 `after ${timeoutMs}ms`、`sequence` 是**连接本地**、`initialize`/`initialized` 也有 HTTP 路由。另**自行扫出 6 处同源过时说法**（`examples-sdk` §3.3/§12/§14 的"首个 `store/list` 会镜像市场树、要放宽超时"与 `configuration.md` 的"整棵树"，`plugins-market.md` §48 说的是第三方 `url` 源的逐文件镜像，**正确，不动**）。
5. **站点同步**：`changelog` 新增 §2.1（破坏性 + 升级影响），JSON 块与版本表按注册表输出逐字更新，旧 §2.1–§2.5 顺延为 §2.2–§2.6 并把交叉引用同步，§4 台账清零；`upgrade` §2 版本表、§3 dist-tag/JSON、**新增 §6.5**（`beta.5` → `beta.6` 迁移）、§8 清零；`typescript-sdk` §1 版本状态。站点提交 `62dacb26` → 部署 `dpasuwboeo01`（`Success` / `UsedInProd`）。
6. **两处实测偏差已登记进手册 §7**（第 7、8 条）：① **S1 基于工作树构建**——工作树里别人未提交的 546 行 provider 改动（`agent_store.rs` / `lib.rs` / `routes.rs`）被烧进了本版 exe（发布基线 `219383745`），用户知情后选择如此，**不是默认做法**；② **`release:check` 第 1 环（`ui/` typecheck）恒红**（73 个既有错误 / 28 个文件，全在已提交代码里），所以 S4 只能在**逐环**层面成立。
7. **自检读数**：`check:fingerprint` / `check:release-sync`（`beta.6` 四 manifest + 8 pin + 站点 release.json）/ `web typecheck` / `web test`（513 passed, 1 skipped）/ `cargo test -p nomifun-app-server`（**165 passed**）/ 站点 `release:check:site` **全绿**；`release:check` **EXIT=2**（见第 6 条②）。**部署后线上自检**：两语言文档页是真内容（非 SPA 空壳）且 `launchHarness` 与 `beta.6` 已上线、`session.client` 残留清零、zip 直链 200、三个市场归档摘要回验全绿、站点产物 742 文件（上限 20,000）。

## 本轮（2026-09-17 发布 `0.1.0-beta.5`）

**第二次走完整发布链**，且是第一次**一口气清掉积压的多次指纹递增**：

1. **npm**：`protocol` / `client` / `runtime-win32-x64` / `sdk` 四包同为 `0.1.0-beta.5`，dist-tag `beta`；`latest` 仍指 `0.1.0-beta.2`（按手册**有意不动**）。包内顺序 protocol → client → runtime → sdk。注册表发布时间 `2026-09-17T11:41:10.171Z`。
2. **同一个 exe 服务两个出口**：`target/release/agent-store.exe`（`--features static-webui`，`sha256 2b1c099c…`）既进 npm runtime 包（tarball 72.3 MB），又以**同一哈希**经 `release:pack --expect-sha256` 打进站点 Release 资产（zip 69.2 MB / 72,510,453 B，`release:publish` 的下载回验 sha256 一致）。
3. **本版一次发布了 `fp-1` → `fp-7` 六次递增**（`beta.4` 之后积累的全部）：连接器工具的 `input_schema` / `tools_truncated`、按轮挂载技能、`agent_id` / `team_id`、`model` / `reasoning_effort`、市场源 `zip`。**无方法增删**，`48 / 71` 不变。
4. **`beta.5` 是破坏性发布**，判据是**指纹严格相等**而不是类型收窄：`beta.4` 的客户端连不上本版运行时。与已发布产物对读可证**不需要改代码**——两版 `index.d.mts` 的导出名都是 **141 个**，一个不多一个不少，新增的只有可选字段。
5. **订正上一版的一处台账**：`MentionKind` / `MentionRef` 与两处 `mentions` **在 `beta.4` 的已发布声明里就已经存在**，所以 `beta.5` 的条目把它写成宿主侧**语义**变化，不声称是新增字段。更正记在站点 `changelog` §4。
6. **发布前修掉一个会让「配置文件声明 zip 市场源」静默变空店的缺陷**（`30` §9.8）：`AgentStoreMarketplace::resolved()` 自带第二份 kind 白名单，不认识 `zip`，导致 config 源被 `filter_map` 丢掉而 `complete` 仍报真；`agent-store init` 的向导产物同样中招。已删白名单、把判定权收归 `AppServerMarketplaceSourceKind::parse`，补三个回归钉。
7. **手册新增一条实测坑**（`25` §3 S5）：发布步骤会把 181 MiB 二进制写进 `web/packages/runtime/vendor/`，Windows 写入期锁文件，Vite 的 watcher 会以 `EBUSY` 退出——已把该目录加进 `web/vite.config.ts` 的 `watch.ignored`。
8. **跨仓站点文档同步**：`changelog` 新增 §2.1 并把 §4 未发布台账清空；`upgrade` 新增 §6.4（`beta.4` → `beta.5`）、§8 改为「无未发布差异」并补 `beta.4` → `beta.5` 的对读示例；`typescript-sdk` §1 的版本状态改为 `0.1.0-beta.5`。`content/release.json` 同值。
9. **本仓改动**：四个 `package.json` 的版本与 sdk 的依赖 pin + `web/vite.config.ts` 的 watcher 排除 + 上述缺陷修复 + `25` 的坑记录。

## 本轮（2026-09-16 发布 `0.1.0-beta.4`）

**首次按 `25-release-runbook.zh.md` 走完整条发布链**（npm 四包 + 站点仓 GitHub Release + 站点上线），并把当次实测出的坑写回了手册：

1. **npm**：`protocol` / `client` / `runtime-win32-x64` / `sdk` 四包同为 `0.1.0-beta.4`，dist-tag `beta`；`latest` 仍指 `0.1.0-beta.2`（按手册**有意不动**）。包内顺序 protocol → client → runtime → sdk。
2. **同一个 exe 服务两个出口**：`target/release/agent-store.exe`（构建带 `--features static-webui`，`sha256 fbe3d892…`）既进 npm runtime 包（tarball 72.3 MB），又以**同一哈希**经 `release:pack --expect-sha256` 打进站点 Release 资产（zip 69.1 MB，服务端 `digest` 与本地字节一致）。
3. **跨仓站点文档同步**：`changelog` 新增 §2.1 条目并把 §4 未发布台账清空；`upgrade` 新增 §6.3（`beta.3` → `beta.4` 的破坏性升级步骤）、§8 改为「已发布产物的差异与自查方法」；`typescript-sdk` §1 的协议面口径改为「自 `beta.4` 起与已发布产物一致」。**`48 / 71` 与 `fp-1` 已用已发布产物实测复核**（`httpRouteTable()` 键数 = 48；声明里 event_type 的 `| string` 兜底消失、`APP_SERVER_PROTOCOL_VERSION = "fp-1"`）。
4. **口径修订（用户决定）**：站点 `changelog` §3 与 `upgrade` §1/§9 的「破坏性变更走 minor 号」改为「beta 线内随下一个预发布序号发布，minor 号留给退出 beta 之后」——原口径与 `0.1.0-beta.4` 实际承载的破坏性变更（`ConversationEvent.event_type` 收窄 + 严格相等的指纹）相矛盾；修订记录写在站点 `changelog` §3。
5. **手册新增三条实测坑**（`25` §1 / §3 S5·S6 / §7）：npm 读取侧 CDN 滞后（发布成功后 `npm view` 可能给旧值甚至假 404，复核要用 canonical packument URL 且**不要**加查询串）；GitHub Release 的慢点在**下载回验**而非上传，国内网络需 `HTTPS_PROXY`；npm 2FA 账号必须用「带 bypass 2FA 的 granular token」，否则在第一个包就以 `E403` 中止（注册表未被改动）。
6. **本仓改动**：四个 `package.json` 的版本与 sdk 的依赖 pin（由 `publish-packages.ts` 按 `VERSION` 重写）+ `25` 的上述三条坑记录。

## 本轮（2026-09-16 ~ 2026-09-18）

三批落地 + 两轮收尾（站点迁出、仓库级整理），逐条记录与全部读数在 `16` §8；本索引只登记**受影响的文档**与**跨仓事项**：

1. **目录页改为「专家 / 技能 / 连接器」三名词 tab**（`16` §8.1）：取代 `16` §5.2 的 D-W13-2 四页签形态；市场注册表搬进设置对话框（`MarketSettingsSection`），导入面搬进由技能 / 连接器 tab 打开的对话框。**本批无协议变更**，指纹不动。
2. **`store/list` 新增 `published_at`**（`18` §4.2 字段语义 + §9.3 落地记录）：`05` §5 的 `store/list` 投影表已加该字段；指纹 `2026-09-15` → `2026-09-16`（现有 DTO 加字段，方法计数不变）。
3. **MCP 声明文件从只读变可读可写**（`21` D17 + `05` §4.10 + `20` §7.9）：新增 `config/get-mcp` / `config/set-mcp` / `config/set-mcp-enabled`；`10` §7 补五条 `mcp_*` 错误码。指纹 `2026-09-16` → `2026-09-17` → `2026-09-18`；方法计数守卫 `46 / 65` → **`46 / 68`**。
4. **站点迁出后的收尾（提交 `772890fed`）**：站点已迁为独立仓（`C:\workspace\agent-store-site`），
   本仓 `site/` 只剩指向说明。与之耦合的**两道守卫已在本仓退场**，而不是留着说假话：
   `scripts/check-docs-sync.mjs`（+ 其单测）在站点目录消失后读数变成 `0 page(s)`——**恒绿且不再
   守卫任何东西**；`web/packages/client/src/docs-drift.test.ts` 直接 `ENOENT`。`check` 链与
   `scripts/scripts.json` 的登记同步移除。本仓留下的只有 `http-transport.test.ts` 的**本地**计数
   守卫（46 映射 / 22 无 HTTP 绑定）。**两条跨仓待办——已办（站点仓）**：① 中英结构同步守卫已在
   `agent-store-site` 重建（`scripts/check-docs-sync.mjs` + 单测，加 `check:docs-sync` /
   `test:docs-sync` 两个脚本），实跑 **9 页 0 drift**、`--self-test` **9/9**、单测 **16/16**；
   ② 站点文档 §7.3 已改为 **`46 / 68`** / 22 项（中英各一处），并补一条 MCP 读写面的宿主管理面
   说明。**两处相邻过期已按「协议面以源码为准」统一**：§3 的 `APP_SERVER_PROTOCOL_VERSION` 示例
   `2026-09-15` → **`2026-09-18`**（中英各一处），并在页面头部补一条**协议面口径**（§3 常量与
   §7.3 计数按仓库工作区取值、工作区领先于任何已发布版本、未发布差异指向 `upgrade` §8 与
   `changelog` §4）；顺带把 `changelog` §4 那张未发布表的「协议方法面增量」一行补上三个 MCP 方法
   与 `store/list` 的 `published_at`。**版本号口径未动**：工作区仍是 `0.1.0-beta.3`，与文档
   「本文与仓库当前对应 `0.1.0-beta.3`」一致——有张力的是 **wire 面**，不是版本号。

## 本轮（2026-09-24）

> **日期标签说明**：`2026-09-24` 是**按 `fp-` 谱系取的标签**（紧接 `fp-7` 的 `2026-09-23`），
> **不是日历日期**——`30` §D4 已记过这个习惯（日期戳只是标签，常超前于日历；wire 身份以 `fp-<n>` 为准）。
> 下面这条记的是当日的真实工作。

1. **专家 / 专家团导出给外部 runtime —— `fp-7` → `fp-8`**（方案、责任清单与全部读数：
   `32-expert-pack-export.zh.md`；规格：`05` §4.1.1 / §4.2.1；SDK：`07` §4.1）。新增两个
   **WebSocket-only** 方法 `agent/export` / `team/export`，返回可移植的 `AppServerExpertPack`：
   persona 正文、模型提示、**按引用**的技能清单、（团的）固定名单加逐成员展开。**这是本仓第一次把
   Agent Markdown 正文放上协议面**——目录面（`agent/list` / `agent/get` / `team/get`）**刻意永远不带**
   它，所以导出是**独立 seam + 独立闸门**，而不是给 `agent/get` 加字段。
   1. **形状**：`pack_format`（=1）**独立于 `fp-n`**——指纹管「我们的 wire 兼容」，它管「给第三方的
      产物契约」，绑在一起会让每个无关方法都逼第三方重新适配。**没有时间戳**：同一快照两次导出
      **逐字节相同**，消费方才能拿 `content_digest` 当缓存键、做 diff。
   2. **闸门 `[expert_export]` 是「默认开的减项表」**（与 `[tools]` 同族，**不是** `[connector_proxy]`
      那种授权表）：它只**读**策展内容的字节，与 `skill/files` 同级，而那一面根本没有门禁。方案里我
      先按 fail-closed 写、**落地时订正**——按表的**用途**分类才是仓库的既有口径。已知并接受的风险
      （本机任意客户端可批量拉走 persona）与三条理由写在 `32` §6.2。
   3. **不导出执行语义**：团队的编排、步骤调度、工具/凭据策略、事件形状都由运行时执行。方案 §5 把
      「外部 runtime 必须自己实现什么」列成 **R1–R11 责任清单**——要接入就得逐条回应，标 N/A 本身
      就是答案。
   4. **`[expert_export]` 的默认开**（用 `enabled = false` / `deny` 收紧），env 覆盖
      `AGENT_STORE_EXPERT_EXPORT`（整份替换，解析失败**回落到文件**——减项表的 fail-open 方向）。
2. **测试与验收（16 条新单测 + 9 条真机判据全绿）**。协议面 6 条（`nomifun-app-server`：能力位独立性、
   未接 seam 关闭、往返、`team_version` 守卫、6 个错误码各自的稳定码、**persona 只在 pack 上而不在目录
   面上**）；adapter 10 条（`nomifun-app`，真内存 SQLite：正文保真、确定性、名单展开与去重、缺员硬失败、
   安装态与**「关掉的权威信号是 Preset 不是组件行」**、闸门先于读库、`not_found`、连接器安装态、
   凭据与绝对路径不出门）；真机 `web/scripts/sdk-live-expert-export.ts` **9/9 PASS**（EX-001–EX-009，
   读数见 `32` §9.1）。三处**实现期订正**（无 HTTP 路由 ⇒ 计数是「未映射 +2」`48/23 → 48/25`；
   能力位报 seam 不报策略；`05` §4.2.1 的 `connectors` 位置）与**两处我自己写错的词/断言**都记在 `32` §9.1。
3. **真机给出的一条产品性质**：包里的技能是**声明**，而「声明在本机能不能解析」是**宿主事实**——
   仓库夹具声明的 3 个技能在 21 个已装技能里一个都没有，包**如实上报**（与 `agent/run` 的失败关闭一致）。
   所以 §6.5 的物化配方必须自己决定遇到悬空引用怎么办：**记录并继续，不静默跳过**。
4. **跨仓同步**：站点 `typescript-sdk` 两语言 §2 常量 + 两处计数（`48 / 71 → 48 / 73`）+ §5.3 未映射
   清单 `23 → 25`；`changelog` §4 台账重排为「两批、最新在前」并新增 `fp-8` 破坏性条目；`examples-sdk`
   中英各新增 **§9.1 导出专家给外部 runtime**（含 11 行物化配方与三个错误码的分工）。
   `check:docs-sync` **0 drift**、`test:docs-sync` **16 pass**、`check:release-sync` 两边 `48 / 73` 一致。

## 本轮（2026-09-23）

1. **每轮技能（`fp-2` → `fp-3`）**（方案：`27-conversation-binding-plan.zh.md` 阶段 1；规格：`05` §12.3）。
   `conversation/send` 新增可选的 `mentions`（**现有 DTO 加字段**），**只认 `kind: "skill"`**：技能是
   每轮载荷（正文与不可变快照随这一轮走），而会话的技能/MCP/预设快照在 create 之后只读，所以「一轮挂
   技能」不需要、也不允许改写那个快照。`agent` / `connector` 两类**显式 `invalid_request`**——专家是
   会话身份、连接器是宿主级开关，两者在 `send` 上都没有载体；拒绝而不是静默忽略，否则调用方会以为挂上了。
   失败仍早于占用幂等键。**无方法增删**，计数守卫仍是 `48 / 71`。
2. **以专家开场（`fp-3` → `fp-4`）**（方案：`27` 阶段 2a；规格：`05` §12.2）。`conversation/create`
   新增可选的 `agent_id`：解析走 `agent/run` 的同一套语义（`agent_not_installed` / `preset_disabled` /
   来源白名单 / `runtime_unavailable`），然后把该专家的 **preset 快照**与**它自己声明的技能、连接器**
   一并冻进这一行。两个实现要点：**技能是「已解析快照」的可信通道**（`create_from_preset_snapshot`），
   而**宿主 auto-inject 的排除由会话层补**——agent-store 装出来的 preset 这一项是空的
   （`app_server_installer` 写死 `vec![]`），不补就会让宿主自动技能漏进会话。连接器停用 ⇒
   `connector_unavailable`。**换专家 = 新建会话**（PATCH 拒绝 preset/技能/MCP 三类键）。仍无方法增删。
3. **以专家团开场（`fp-4` → `fp-5`）**（方案：`27` 阶段 2b；规格：`05` §12.2）。`conversation/create`
   新增可选的 `team_id`，与 `agent_id` **互斥**。实现方式是**抽取**而不是复制：`team/run` 的前三步
   （成员校验 → 连接器栅栏 → 物化/复用执行模板 → 建 Leader 会话）成了
   `team_run::prepare_team_leader_conversation`，两个入口共用它，唯一区别是 `create` **不发 `goal` 首轮**——
   客户端自己的第一条 `conversation/send` 就是 Leader 的首轮。抽取的判据是 `team/run` 行为与错误码
   逐字不变（`execute_team_run` 只接管「发首轮 + 反查 execution」）。仍无方法增删。
4. **WebUI 侧同批收口**（方案：`28-webui-composer-connector-switch-plan.zh.md`）：连接器退出 `@` 提及，
   改在 `+` 菜单与连接器抽屉里以**启用开关**呈现（宿主级 `enabled`，走既有第一方
   `POST /api/mcp/servers/:id/toggle`，零 wire 变更）；行内「连接」＝发起 OAuth；次行改用 `status` 文案。
   聊天发送路径终于把 skill mention 真正传下去（此前 mention 在聊天路径上被丢掉）。
5. **站点同步**：`typescript-sdk` 两语言的 `send()` 签名补第 4 个参数（既有 `attachments` 与新增
   `mentions`，顺带补上此前缺失的附件文档）、`create()` 补 `agentId` / `teamId`、`examples-sdk` §7 增三条配方、
   `changelog` §4 未发布台账叠加 `fp-3` / `fp-4` / `fp-5` 三条。
6. **已知偏差（登记）**：站点正文在我动手前已把常量写成 `fp-3`（提前占名），本轮把它的**含义**补齐为
   「每轮技能」；`fp-3`/`fp-4`/`fp-5` 是代码侧真正落地的值（代码此前仍是 `fp-2`）。
7. **真机实测（阶段 2b）**：脚本 `web/scripts/sdk-live-team-leader.ts` + 含本次改动的 debug 二进制。
   官方默认市场**没有专家团**（实测 262 skill + 228 connector，`team = 0`），故用仓库夹具
   `software-company`（`import/run` + `install/run`，0 warning / 0 error）。读数：`create({ teamId })`
   成功建出 Leader 会话；客户端首轮被受理并真的开始跑；明确点名时 Leader 会 `ToolSearch` 找到
   `nomi_delegate` 并调用（拿到 `execution_id`）。**自然语言下是否自发委派由模型决定**（6 次里 2 次委派成功，
   4 次自己动手做）；同条件 `team/run` 也会 `team_run_not_started` ⇒ 2b 无需回退，但**不能**假定"发首轮就会委派"。
   另有两条真机契约：夹具团的连接器默认 `enabled=false`，`create` 会（正确地）以
   `connector_unavailable` 拒绝；同一会话上一轮未结束时不能再委派（`Conflict: … unfinished Agent Execution`）。
   逐条读数与判定口径的两处修正见 `27` §9.1。
8. **修掉一个既有缺陷：`agent/run` 的默认模型回退口径不一致**（真机发现）。它此前**只**读宿主 DB 的
   provider 注册表，而 config.toml 里的 provider 是**按需注册**的（其它路径解析模型时才写库），于是
   「全新宿主、还没解析过任何模型」时 `@专家`（`agent/run`）会以 `invalid_request`
   （`resolved_model is required`）失败——真机复现。现在 `default_run_model` **先**取 config 的
   `default_model`（与会话创建 / `team/run` 同源，`ensure_agent_store_provider` 按需注册），取不到才回退
   注册表；没有 config 文件的宿主行为不变。**运行期解析口径的修正，不动 DTO/字段，故不 bump 指纹。**
   真机验收：`web/scripts/sdk-live-mention-agent.ts` 的 `MA-001.fresh-host-agent-run` 在全新宿主上
   **PASS**（第一次调用即拿到 `run_id`），同批还钉住「未知 id ⇒ `not_found`」与「团 mention ⇒
   `invalid_request`（wire 上没有 team 这个 kind）」。
9. **仍未做**：WebUI 尚无「以专家 / 以专家团开会话」的入口（本轮只做协议面与 SDK）。
10. **随调用指定模型与思考等级（`fp-5` → `fp-6`）**（方案：`29-send-model-and-effort-plan.zh.md`；
    规格：`05` §12.1 / §12.4 / §5.2）。`conversation/send` 与 `agent/run` 各新增可选的 `model` /
    `reasoning_effort`，`ConversationView` 新增 `reasoning_effort`。**口径是「从本轮起生效（粘性）」**，
    不是「只影响这一轮」：运行时按会话行构建（换模型立即重建、换等级在下一个 turn 边界重建），
    所以 `send` 上带的值写进会话行、本轮就是新设置的第一轮；真·一次性需要引擎级的每轮模型通道。
    `send` 的三条顺序是契约：**忙判定（`running` / `is_processing` ⇒ `conflict`）→ 差异判定
    （全相同则不写库、不广播）→ 复用 `conversation/update`**（不新开第二条写模型的路）。之所以要
    忙判定在前：`update` 换模型会**立即拆运行时**且不看有没有在跑的 turn，而 send 的准入随后会以
    `Conflict` 拒绝——先落库再被拒就是"既丢回合又丢消息"。`agent/run` 一侧的 `model` 优先级是
    **显式 > preset 自带 > 宿主默认**（复用 `with_model`，即原 `with_default_model`，改名是因为
    显式调用点让"默认"这个名字说谎），`reasoning_effort` 走**免迁移**的载体
    `ResolvedPresetSnapshot.reasoning_effort`（参与者行的快照本来就是 JSON 列，与 `resolved_model`
    同位同性质；preset 解析永不设置它，故既有行/既有生产者的序列化逐字不变），由 attempt runner
    投影进尝试会话的 `extra`，此后与普通会话走**同一条**运行时读取路径。`AgentRunRequest` 会被幂等
    指纹序列化，所以两个新字段带 `skip_serializing_if`——缺席即不进指纹，纯升级不会让既有收据失配。
    **无方法增删**，计数守卫仍是 `48 / 71`。测试：`cargo test -p nomifun-app-server` **158 passed**
    （+5 条新增：wire 同形、差异判定、等级唯一读取口径、`agent/run` 新字段与指纹稳定性）。
11. **站点同步（`fp-6`）**：`typescript-sdk` 两语言 §2 常量、`send()` 的 `model` / `reasoningEffort`
    与「粘性、且从本轮起生效」的说明、`runs.agent()` 的显式模型/等级与优先级、`changelog` §4 台账
    叠加 `fp-5` → `fp-6`；`check:docs-sync` 报 0 drift。
12. **真机验收（`web/scripts/sdk-live-send-model.ts`）**：读数见 `29` §10.1。
13. **仍未做（登记为独立一轮）**：WebUI 选择器仍是「立即 `conversation/update`」。**不顺手改**的原因
    写进了 `29` §9.4：`selectedModelKey` / `selectedEffort` 是**全局** localStorage 设置而非每会话，
    改成随 send 携带会**静默改写用户没瞄准的会话**的模型；正确做法需要三个前置（读回字段[本轮已加]、
    选择器改每会话、只在必要时挂到 send），故单列一轮。

## 本轮（2026-09-22）

1. **连接器工具签名读面 + 授权单位上移（`fp-1` → `fp-2`）**（方案：
   `26-connector-schema-and-grant-policy.zh.md`；规格：`05` §4.3.2 / §4.3.3）。两件事其实是一件：
   **要人同意一个工具，就得让他看得见这个工具收什么参数。**
   1. **`ConnectorTool.input_schema`**（上游 `tools/list` 的 `inputSchema` 逐字）。宿主**早已**解析并
      随探针落库（`McpToolResponse.input_schema`），缺的只是映射；字段挂在既有 DTO 上，所以
      `connector/get`（自上次探针的缓存）与 `connector/test`（现场探针并落库）两条读面**同时**生效，
      **不新增方法**，计数守卫仍是 `48 / 23`。体积预算 `MAX_CONNECTOR_TOOLS_BYTES` = 1 MiB：
      `name` / `description` **永不省略**，放不下的 schema **整份**省略并置 `tools_truncated`
      ——**绝不截半个 JSON Schema**。这里刻意**不复用** `response_too_large`：该码管的是调用方会
      parse 并相信的**载荷**被截断，而目录面缺的是**显式标记的缺席**。
   2. **`[connector_proxy]` 的授权单位由「逐个工具」改为「连接器」**：`enabled` 为真即默认可调，
      `allow` 变**可选收窄**、新增 `deny` 为**可选减法**（在 `allow` 之后应用，与 `[tools]` 同序），
      条目词汇与 `[tools]` 统一为 `mcp__<连接器>__<工具>`（只有 `mcp__` 条目是 glob，`<连接器>` 可写
      注册名或 id）。**表这一层仍 fail-closed**（缺表 / 缺 `enabled` = 关），且 `allow` 的
      **缺席（全放）**与**空表（全不放）**刻意不合并。旧写法 `<连接器>__<工具>` 在新词汇下不再命中
      → 收窄到零，是 fail-closed 的方向；宿主启动时就它、以及「开了代理却没写任何名单」各给一条 warn
      （`ConnectorProxyPolicy::warnings`，纯函数，照 `NomiToolPolicy::syntax_warnings` 的先例）。
      匹配器与引擎**共用同一个 `glob` crate**，并照抄引擎 `registry.rs` 的用例表，防止两侧语义漂移。
   3. **代价写进正文，不留在代码注释里**：默认全放之后，「第三方可调」与 `enabled`（本机 agent
      会话可用）不再分离，而 UI 的「导入本机 agent 的 MCP 配置」会**自动 enable**
      （`mcpImportUtils.ts:144` + `useMcpServerCRUD.ts:76`）——即**导入即授权第三方**。这是本轮
      最实的代价，登记在 `26` §4.5；可审计的抓手是 `connector/list` 已带的 `enabled` 与新增的 `deny`。
   4. **命名决定：`connectors.test()` 不改名**（`26` §6）。本仓的分工是 `test` = 动作
      （wire `connector/test`、`test_connection`）、`probe` = 产物（`ConnectorProbeResult`、
      `probe_status`）；只改客户端那一半会得到 `probe()` → `ProbeResult` 这种动词名词同词、且与
      wire / 路由 / Rust 全都不一致的形状。真要改就**连 wire 一起改**——本次指纹无论如何都要 bump，
      所以那时的兼容性代价为零。备选与落点登记在 `26` §10，不在本轮做。
   5. **门禁读数**：`bun run check:fingerprint` → `✓ "fp-2" consistent across **10** landing point(s)
      in **7** file(s) here and **2** file(s) in the docs site`；两侧都只是 DTO 加字段，
      **无方法增删**，故站点的方法计数（`48 / 71`）与路由守卫（`48 / 23`）**都不用动**。
      **顺带补上一个门禁盲区**：`scripts/probe-agent-store-runtime.mjs` 此前停在 `2026-09-14`
      ——**跨了两次形状都没人发现**，因为没有任何东西指向它；本轮把它的值改为 `fp-2` **并把它列进
      `MIRRORS`**，此后 bump 会在这里响亮地失败，而不是留下一个连不上的探针脚本。
   6. **顺带订正两处会撒谎的注释**：`services.rs` 里「`allow` 为空也一律拒绝」与
      `connectors.ts` 里「`policy_denied` 是默认状态」——两句在改动后都变成假话，已按新语义改写
      （这类注释在本仓是承重的，不是装饰）。
   7. **补上方案里那条真实性闸门**（`connector_tools_e2e`）：真组合根 + **真 MCP server**
      （跨平台 stdio 夹具，由宿主自己 spawn）→ 注册 → app-server 握手 →
      `POST /api/app-server/connectors/{id}/test`，断言 schema **与夹具声明逐字相等**、
      **没声明 schema 的工具不凭空长出一个**（只断言「有值」的实现也能过，所以这条是必须的）、
      `tools_truncated === false`，且读面在连接器**未启用**时同样工作。为此外加夹具的
      `tools/list`——它此前只答 `initialize` 与 `tools/call`，**根本没法做成功探针**。
      读数：新 e2e **1 passed**；夹具既有使用者 `connection_test_integration` **25 passed**
      （加 `tools/list` 零回归）；登记门禁 1 passed。站点 `check:docs-sync` 仍 **10 页 0 drift**，
      `examples-sdk` 新增 §8.1「先读签名，再调用」（中英同构）。

## 本轮（2026-09-21）

1. **新增连接器调用代理 `connector/call`**（规格：`05` §4.3.2；方案与验收：
   `24-external-agent-skill-and-mcp-access.zh.md` §5）。外部 agent 要用已装 MCP 连接器，
   缺的是**调用面**——连接参数与凭据协议刻意不给（`transport_summary` 是展示摘要、token
   永不跨界），于是改为**宿主持有连接与凭据、替调用方执行**。
   **指纹 `2026-09-20` → `2026-09-21`，新增一个方法**（WS + HTTP 各一侧）；方法计数守卫
   由 `47 / 23` 改为 **`48 / 23`**（`connector/call` 是 JSON 进出，走正常 HTTP 绑定）。
   **设计要点**：三道门（宿主 `[connector_proxy]` opt-in → 显式 allowlist → 连接器已启用），
   **默认全关**；`result` 逐字透传上游结果对象；工具级失败走 `is_error` 而非 wire 错误；
   调用方只能点名已注册的 `connector_id`（给 `url`/`command`/`headers` 一律 `invalid_request`，
   因此**不构成 SSRF**）；审计记连接器/工具/结果/字节数/耗时，**不记 arguments**；结果
   ≤1 MiB、超时 30s。**三种传输全部支持**（stdio / Streamable HTTP / SSE）——SSE 起初被
   我以「仓库没有 SSE 夹具」为由跳过，那条理由是**错的**（夹具就在
   `tests/connection_test_integration.rs`），随即实现并验证，订正记录见 `24` §9.1。
   **跨仓已同步**（`agent-store-site`）：`typescript-sdk.md` §2 常量、§7.3 计数 `48 / 23`、
   `connectors` 子客户端新增 `call`、错误码；`examples-sdk.md` 补用法；`changelog` §4 台账。
2. **补上一处遗漏**：阶段 1 引入的 `response_too_large`（技能文件面）当时**没有**登记进
   `10` §7 的公共错误码——我当时的判断是「没新增 `AppError` 变体所以不必改」，这混淆了
   **实现层枚举**与**wire 公共码**：`10` §7 管的是后者。本轮连同 `connector_call_timeout` /
   `connector_call_failed` 一起补齐，并写明「先判后读、拒绝而不截断」的语义。
3. **stdio 会话复用**（纯实现层：**无新增方法/字段/错误码，指纹不变，站点无需改**；规格：
   `05` §4.3.2 末段；记录：`24` §9.1）。阶段 2 把「按连接器 id 的空转会话池」列为延后项，
   本轮补上并**只做 stdio**——理由是**池化我们拥有的**：stdio 子进程是我们 spawn 的，而
   HTTP/SSE 的会话 id 由对端决定何时过期，缓存它等于用「稳定成功的调用」换「省一次往返」
   （`reqwest` 本就在底下复用 TCP/TLS）。三条不显然的规则：身份 = **连接器 id + 解析后凭据**
   （用 id 而非注册名，轮换凭据即换新会话）；**超时或管道断裂必须丢弃会话**（池化引入的新
   风险：管道里可能还留着上一次的答复，复用会让下一次调用归错因）；池满且都在忙时**退回
   一次性调用**。新增跨平台真 MCP stdio 夹具
   （`crates/backend/nomifun-mcp/tests/fixtures/fake_stdio_mcp.mjs`——既有 stdio 夹具是
   `#[cfg(unix)]`）与 12 条测试（该文件 13 → 25 条）；其中「杀进程」一条用**心跳文件**把
   「真的被杀」与「因 EOF 自己退出」区分开，且该尺子本身先被单独验证过。
   **真实链路读数**：两次真 `connector/call` 为 **586 ms → 3 ms**，夹具侧 `initialize` 只出现
   1 次、两条 `call` 同 pid、两次结果各自正确（没有归错因），`server.close()` 后无残留进程
   ——这条验的是**接线**（池在 router 构造期只建一次），单测覆盖不到。
4. **协议指纹形状变更：日期戳 → `fp-<n>` 计数器**（`2026-09-21` → **`fp-1`**）。**不改任何
   wire 行为**，但校验是严格相等，所以每个客户端都必须跟着更新。动机是日期戳会被误读：它
   **既不是变更日、也不是发布日期**，连续改动每次加一天、常超前于日历（改前是 `2026-09-21`，
   而当天是 `09-16`）。计数器保留了日期唯一的优点——**自排序**——同时不再像日期/像版本。
   落点仍 8 处（本仓）+ 2 处（站点）；`scripts/check-protocol-fingerprint.mjs` 的形状常量
   `FP_SHAPE` 一并改掉。**这一改必须赶在 `beta.4` 之前**：`2026-09-21` 尚未随任何版本发布，
   现在换零额外代价；发出去之后再换就是对真实用户的破坏性变更。

## 本轮（2026-09-20）

1. **新增技能文件读面 `skill/files` · `skill/file`**（方案与验收：`24-external-agent-skill-and-mcp-access.zh.md`
   §4；规格：`05` §4.3.1）。技能是**目录**（`SKILL.md` + `references/` / `scripts/` /
   `templates/` / `assets/`，`02` §5、`17` §5），而 `skill/get` 只回 ≤1200 字的正文摘要，
   附属文件此前**没有任何读面**——外部 agent 看到技能名也拿不到内容。
   **指纹 `2026-09-19` → `2026-09-20`，新增两个方法**（HTTP 各一条路由）。本仓落点 8 处
   代码/夹具；方法计数守卫由 `46 / 22` 改为 **`47 / 23`**（新增 `skill/files` 映射；
   `skill/file` 因 HTTP 侧回原始字节、非 JSON 信封，**刻意不进** JSON 传输的路由表，计入无绑定）。
   **跨仓已同步**（`agent-store-site`）：`typescript-sdk.md` §2 常量示例（中英各一处）、§7.3 计数
   `47 / 23`、`skill/*` 子客户端新增 `files` / `readFile`、`changelog` §4 未发布台账；
   `examples-sdk.md` 补「读技能附属文件」用法。
   **顺带订正两处既有偏差**：① `05` §4.8 的 mention 示例里 `skill` 用了**组件 id**
   （`wb-demo-release-notes`），而 `skill/list` 公布的是**技能名**——照抄会静默不挂载
   （`SkillId::parse` 降级为 `legacy:<组件id>` 后按名查不到），已改为技能名并补一节来源说明；
   ② `nomifun-importer/src/install.rs` 的 `materialize_skills_copies_under_managed_prefix`
   断言消息写着「only SKILL.md is copied」，与代码（`copy_dir_into` 递归）和它自己的断言相反，
   已改正。
2. **一处门禁盲区的实证**：`crates/backend/nomifun-app/tests/common/mod.rs` 的
   `build_app_with_skill_paths` 用 `AppConfig::default()`（相对 `work_dir`），而
   `create_router_with_states` 启动时构建 App Server workspace 注册表、**拒绝非绝对根**，
   因此该 helper **每次调用都会 panic**。本次新增的 `skill_files_e2e` 使它第一次被
   真正调用，遂修掉（改用绝对 `data_dir`/`work_dir`）。
   **订正（2026-09-21）**：当时我写的理由是「唯一使用它的 `tests/extension_e2e.rs`
   没有登记进 `Cargo.toml` 的 `[[test]]`（不参与编译）」——**这条是错的**。我当时只按
   `name` 搜了 `[[test]]`，漏了 `tests/suites/content.rs` 的 `grouped_tests!`：
   `extension_e2e.rs` 是以**模块**形式编进 `content_e2e_suite` 目标的，一直在编译、一直在跑，
   并在 **13 处**调用这个 helper——所以那处 panic 一直在让这 13 条测试失败，helper 修好后
   `extension_e2e` 实测 **49 passed / 0 failed**。`Cargo.toml` 里
   「a new top-level test file cannot be silently omitted」不是空话：`content.rs` 有一条
   `every_top_level_integration_test_is_registered` 门禁做集合相等断言。
   **同族缺陷已一并修掉（2026-09-21）**：`build_app_with_noop_opener`（`shell_e2e`）、
   `build_app_with_mock_version`（`system_version_e2e`）、`build_app_with_mock_agents`
   （`message_e2e`）也都传了相对 `work_dir`，全部改为绝对路径。读数：`shell_e2e` **27/27**、
   `system_version_e2e` **5/5**、`message_e2e` **38/38**。其中 `shell_e2e` 的 STT 两条是另一个
   原因（provider `base_url` 漏了 `/v1`，`st7` 因只断言 502 而一直空过）；`system_version_e2e`
   的 `full_system_flow_e2e` 用的是早已作废的 provider 请求体（`credentials`/`auth_scheme`/
   `initial_model`，DTO 是 `deny_unknown_fields`，故 400）。

## 本轮（2026-09-19）

1. **新增通知 `conversation/list-changed`**（`05` §12.3.1）：会话**列表**投影的变更（`created` /
   `updated` / `deleted`）此前只发宿主通道，App Server 侧看不见——于是**自动标题**（首条消息几秒
   后由服务端异步生成）与 `is_processing` 的翻转都到不了界面，侧栏一直停在客户端 `send()` 时的
   乐观快照上（名字空白、一直「正在处理」）。投影取自既有的 `conversation.listChanged`，**不设
   订阅门槛**（列表是全局的）、**不带 `sequence`**（不是转写帧，不参与缺口检测）、尽力而为
   （`conversation/list` 仍是权威）。指纹 `2026-09-18` → **`2026-09-19`**，**无方法增删**，方法
   计数守卫（46 映射 / 22 无 HTTP 绑定）不动。
   **落点**（按 `16` §8.1 记的「指纹落点比三处更广」全量同步）：`nomifun-app-server` 的
   `PROTOCOL_VERSION`、`web/packages/protocol` 的 `APP_SERVER_PROTOCOL_VERSION`、
   `web/packages/client/src/http-transport.ts`、`web/scripts/mock-server.ts`、`web/scripts/smoke.ts`
   （2 处）、`web/packages/sdk/src/readiness.test.ts`（2 处）。**跨仓已同步**（`agent-store-site`）：
   `typescript-sdk.md` §2 的常量示例 `"2026-09-18"` → `"2026-09-19"`（中英各一处；该页在站点仓已
   重编号为 §2 / §5.3，旧文的 §3 / §7.3 引用一并订正）；`ServerNotification` 的导出说明补上
   `conversation/list-changed`；§6.2 补一条**不变量**（该通知不带 `sequence`，不得推进 `lastSeen`、
   不参与缺口判定）；`changelog` §4 的未发布台账与 §2 的「协议面口径」注同步登记。复跑站点守卫：
   `check:docs-sync` **10 页 0 drift**、`--self-test` 9/9、`test:docs-sync` 16/16。
2. **客户端接线**（`web/src/store/appStore.ts`）：`connect()` 时挂接通知监听（换 client / 断开时
   解挂），`deleted` 走整份 `conversation/list` 重读（「读一行」表达不了「少一行」），其余走单行
   重读。**前一轮的兜底保留**：`turn.status` 非 running 时也重读该行——那条管 `is_processing`，
   这条管标题的**及时性**（实测标题在发消息后约 5s 就绪，回合 14s 才结束）。
5. **仓库级收尾**（`16` §8.6，均为用户点名）：① `ui/` 门禁退出 `bun run check`（**13 → 5 环**，
   脚本与登记保留）——聚合门禁此前红在**第 1 环** `typecheck`（`--filter=./ui`）且**从不检查
   `web/`**，改后 **exit 0**；链的描述在 `AGENTS.md` / `CONTRIBUTING.md` /
   `docs/contributing/development.zh.md` / `ui/.../MIGRATION.md` 同步改真，两个 README 的脚本表用
   `help --readme` 重生（顺带补上此前漂移掉的 `test:market` / `check:market` 两行）。② 清掉本会话
   自己造的两处孤儿（`.secondary-button.is-on` + 5 个 i18n 键，其中 4 个是我上轮漏报的）与指令
   要求的既有死代码（4 个 `*Categories` memo + `catalog.catAll`，确属早于本批，成因 `61d56f6bc`）
   ——zh/en 键现 **676 : 676 双向零差**。③ `web` 那条既有 typecheck 错（TS2741，用例缺
   `client: ClientInfo`）已按「补齐用例、不放宽已发布契约」修掉，`cd web && bun run typecheck` →
   **0 错误**。**仍未做**：把 `typecheck:web` / `test:web` 接进 `check`（`web/` 至今不在任何仓级
   门禁里，前置条件现已具备）。

## 追补（2026-09-18）· 默认市场按需下载

**背景**：`30` §11。doc 30 把「全量镜像」变成「一次请求」后，三包合计仍是 **324.2 MiB**
（`experts` 289.6 / `skills` 17.9 / `connectors` 16.7，用 1 字节 range 读 `Content-Range` 实测；
ModelScope 的 `HEAD` 只给 `X-Linked-Etag`，不给 `Content-Length`），而 `warm_default_marketplaces`
在**路由构造时**就调（D-SDK-1 ①），于是全新安装、无配置的机器**启动过程中**就拉完 324 MiB ——
即使用户从没打开过商店。用户拍板：**默认不下载，点了才下**。

1. **注册与取包拆开**（`nomifun-app` / `nomifun-app-server`）：新增内部 seam
   `MarketplaceProvider::register_unfetched`（占位行：`entries=[]`、`resolved_revision=NULL`、
   `auto_update=0`），`ensure_default_marketplaces` 的源选择抽成纯函数 `default_marketplace_plan()`：
   **配置里显式声明**的源照旧「注册 + 下载」（写进配置就是明确要求，也是天然 opt-in 开关，**不新增
   配置键**），**内置兜底**三源只注册不下载。`auto_update` 刻意不取 `is_official_source()`——否则任何
   声明了 `[marketplace] auto_update_interval_hours` 的宿主会在扫掠第一个 tick 把 324 MiB 拉回来；
   占位行的幂等是**非破坏**的：同 id 已存在（已下载 / 已移除）一律原样返回，重启不清目录、也不复活
   用户删掉的市场。
2. **`agent-store init` 模板改为注释示例**（`apps/agent-store/src/init.rs`）：模板原先把三源写成**活行**，
   而活行正是「启动时下载」的声明——不改模板等于全新安装仍会下载（`30` §7 / §9 以 `init.rs:139`
   写活行为前提，已在 §11 订正）。测试同步改名并加断言：经宿主自己的解析器读到 `default_marketplaces`
   **为空**。
3. **前端**（`web/src/components/catalog/MarketSourcesPanel.tsx` + `web/src/i18n/{zh-CN,en-US}.ts`）：
   以 `resolved_revision` 缺失判定「未下载」（所有取包路径都会记 revision，缺它 = 一个字节都没拉，
   而非「市场为空」）；卡片副标题与「条目数」显示**未下载**，详情页主按钮变**下载**（复用同一
   `market/refresh`，**无新 wire 方法**），toast 文案随「下载 / 检查更新」分流；目录页空态文案改为
   指向「市场源」。**指纹不动、站点仓不动**（`MarketplaceSummary.resolved_revision` 本就是
   `Option<String>`，`to_summary` 直接透传）。
4. **读数**：`cargo test -p nomifun-app-server --lib only_declared_default_marketplaces_are_fetched_at_boot`
   ok；`-p nomifun-app --lib unfetched_registration_stores_a_source_without_downloading_it` ok（真实
   SQLite 仓储，覆盖幂等 / 非破坏 / 同 source 异 id / 软删不复活）；`cargo test -p agent-store`
   **9 passed**；`cd web && bun run typecheck` 0 错误、`bun run test` **513 passed / 1 skipped**；
   `cargo check -p nomifun-app-server --tests`、`-p nomifun-app --tests -p agent-store` 均 exit 0。
   **未做**：`web/` 那个面板至今没有渲染测试（它读 zustand client 并在 mount 时取数，现有多是
   prop 驱动的静态渲染），因此「未下载 → 下载按钮」这一映射没有自动化用例，只有 `tsc` + 人工。
