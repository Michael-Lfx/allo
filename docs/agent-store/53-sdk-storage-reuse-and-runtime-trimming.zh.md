# Agent Store SDK 存储复用、资源清单与运行时瘦身 · 技术方案

> **状态**：🔧 **S1–S5、S6（部分）已实施**（2026-11-19：资源清单与 `store/resources`、`store-core` 安装 profile、内置语料剥离、Gateway/Remote 移出、app-server `runtime` 面拆分、导出零拷贝物化、`nomifun-cron` 源侧裁剪、`companion`/`idmm`/`requirement`/`customer-service` 四个运行面域退出装配、`notify`/`webhook` 对 `requirement` 改可选（依赖图收敛，字节不变）、`nomifun-voice-models` 可选化、媒体族五域（`media`/`vimax`/`canvas`/`briefing`/`office`）退出装配（`.text` 159.8 → **105.75 MB**，file 221.4 → **142.2 MB**）；S6 剩余仅宿主引擎层（`ai-agent`/`conversation`/`learning`/`agent-execution`/`channel` 的「公共层 / 运行面」两层装配重构）未做，见 §6.4）
> **此后（`fp-23`）**：本文记录的形状有三处增量，其余口径不变 —— ①`AppServerResourceConnector` / `connectors` 组件行增 `category_id` / `tags`（取自连接器自己的声明，缺失即不写）；②`connector/list|get` 也带同一对字段（取自已安装组件，取不到就不写）；③`agent/export|team/export` 的 `pack_format` `4 → 5`（`connectors[]` 带 `tags` / `category_id`，见 doc `32` 的 `fp-23` 演进与 doc `44` §5.5）。本文出现的 `pack_format 4` 是当时的读数，单条快照 `manifest.pack_format` 仍会如实回报它自己的值。
> **核心原则**：**一份字节、多次引用** —— 安装只登记不复制，清单只给路径不给副本，宿主按 profile 裁剪而不是全量链接；桌面端既有 Preset 链路零回归。
> **回应工单**：业务方三问 —— ① 安装后能否复用 dataDir 下的目录、避免导出时的转换与复制；② dataDir 里的内置技能是否必须占用；③ SDK 携带的 200MB 级 runtime 能否瘦身。
> **关联文档**：[`12-sdk-packaging.md`](file:///c:/workspace/allo/docs/agent-store/12-sdk-packaging.md)、[`14-binary-size-trimming.zh.md`](file:///c:/workspace/allo/docs/agent-store/14-binary-size-trimming.zh.md)、[`32-expert-pack-export.zh.md`](file:///c:/workspace/allo/docs/agent-store/32-expert-pack-export.zh.md)、[`35-sdk-expert-export.zh.md`](file:///c:/workspace/allo/docs/agent-store/35-sdk-expert-export.zh.md)、[`24-external-agent-skill-and-mcp-access.zh.md`](file:///c:/workspace/allo/docs/agent-store/24-external-agent-skill-and-mcp-access.zh.md)、[`52-skill-connector-dependency.zh.md`](file:///c:/workspace/allo/docs/agent-store/52-skill-connector-dependency.zh.md)

---

## 1. 背景与核心痛点

### 1.1 业务背景

`@flowy-agent-store/sdk` 的使用方是**自带 agent runtime 的调用方**：他们有自己的执行引擎、自己的会话与工具循环，接入 Agent Store 只为了两件事：

1. **资源管理**：浏览市场、导入、安装/卸载/更新专家与专家团、管理技能目录、注册连接器；
2. **MCP 管理与调用**：维护 MCP server 配置（含 OAuth/凭据/启用态）、连通性测试，以及在需要时代为调用 MCP 工具。

也就是说，SDK 宿主里的 **agent runtime（会话、运行、渠道、语音、终端、平台工具网关）对这批调用方是纯负载**：既不驱动他们的 agent，也不产出他们要的资产。

### 1.2 现状与三大痛点

#### P1 · 同一份内容被复制成三到四份

一次「导入 → 安装 → 导出」在当前实现里是这样落盘的：

| 环节 | 落点 | 性质 | 代码锚点 |
| --- | --- | --- | --- |
| 导入 | `{dataDir}/agent-store-imports/<snapshot_id>/` | 不可变快照（唯一必要副本） | `nomifun-importer/src/import.rs` |
| 安装（技能） | `{dataDir}/skills/agent-store/<snapshot_id>/<slug>/` | **第 2 份字节**，与快照逐字节相同 | `nomifun-importer/src/install.rs:72`、`:240`（`copy_dir_into`） |
| 安装（专家/专家团） | Preset 行（含 persona 正文） | **第 3 份**（正文进 DB） | `nomifun-app/src/app_server_installer.rs:583-720` |
| 导出（技能/资产） | 调用方 `targetDir/skills/**`、`assets/**` | **第 4 份**，经 `skill/files` + `skill/file` 逐文件重新拉取 | `web/packages/sdk/src/export.ts:245-262` |

连接器是唯一没有副本的一类：安装只是 `McpRegistrar.upsert` 写一条配置，导出只发 `{id, name}` 引用。**所以"连接器导出"本身不产生复制，痛点集中在技能字节与 persona。**

后果不只是磁盘：四份内容各自有生命周期，卸载要同时清 DB、清托管目录、清 Preset；升级要原地改 Preset 并把技能目录迁到新快照；任何一处失败都会留下"看起来装了、实际指空"的中间态。

#### P2 · dataDir 里的内置技能对这批调用方没有消费者

`{dataDir}/builtin-skills/` 由 `include_dir!` 嵌在二进制里（`nomifun-extension/src/skill_service.rs:25`），首启按 `.version` 门控解压（`nomifun-app/src/bootstrap/builtin_skills.rs:12`）。实测（全新空 dataDir，2026-11-18）：

- 解压 **8.2 MB / 507 ms**，版本串 `1.7.0+skills.141ff5776f09`；
- 共 **20 个技能**：17 个目录技能 + 3 个 `auto-inject`（`cron`、`nomifun-skills`、`skill-creator`），另有 `skill-tags.json`；
- 其中 `art-motion`（2.7 MB）、`guizang-ppt-skill`（2.6 MB）两项占 65%。

这 20 个技能全部是**给宿主内置 agent 消费的**（自动注入、办公文档、内容创作、研究、运维排障）。调用方自带 agent 时，这批语料在 dataDir 里既不会被扫描，也不会被注入 —— 只剩"每次新 dataDir 都写 8.2 MB"的成本。

#### P3 · SDK 携带的 runtime 是整条后端单体

`@flowy-agent-store/runtime-*` 里 vendored 的 `flowy-agent-store.exe` 实测 **212.1 MB**：

| PE 节区 | 大小 | 内容 |
| --- | --- | --- |
| `.text` | **155.2 MB** | 机器代码 |
| `.rdata` | 50.1 MB | 常量/字面量（内嵌资产仅 `web/dist` 6.1 MB + `builtin-skills` 8.2 MB） |
| `.pdata` | 6.0 MB | 异常展开表 |
| `.reloc` + `.data` + `.tls` | ~0.9 MB | — |

`cargo tree -p agent-store` 显示它仍然链着 `nomifun-channel`、`nomifun-gateway`、`nomifun-companion`、`nomifun-customer-service`、`nomifun-vimax`、`nomifun-learning`、`nomifun-creation`、`nomifun-presentation`、`nomifun-canvas`、`nomifun-knowledge`、`nomifun-cron`、`nomifun-requirement`、`nomifun-workshop`、`nomifun-idmm`、`nomifun-terminal`、`nomifun-ssh`、`nomifun-robot`、`nomifun-media`、`nomifun-voice-models`、`nomifun-briefing`、`nomifun-poi`、`nomifun-insights`，以及 agent 引擎 `nomi-*` / `nomifun-ai-agent` / `nomifun-agent-execution` / `nomifun-conversation`。

`14-binary-size-trimming.zh.md` 那一轮只摘掉了三个原生重货（`aws-sdk-bedrock` / `ort` / `nostr`，`cargo tree` 已验证归零），模块级冗余（该文 §4）一直没有做；此后新功能又把体积涨回 213 MB。对一个"资源管理与 MCP"宿主来说，`.text` 里绝大部分代码永远不会被调用。

### 1.3 能力对比矩阵

| 维度 | 现状行为 | 本方案目标 |
| --- | --- | --- |
| 安装落盘 | 快照 → 托管技能目录整树复制；专家建 Preset | **只写 DB 登记行**，`runtime_ref` 指向快照内相对路径；store-core 不建 Preset |
| 消费方式 | 下载 `ExpertPack` 再逐个 `skill/files` 拉字节写目录 | **`store/resources` 返回资源清单**（根路径 + 相对路径），调用方原地读 |
| 导出 | 逐文件 HTTP + 写盘（第 4 份） | 保留为可搬运交付，改为从清单派生；同卷 `hard_link`、跨卷回退复制 |
| 连接器 | 只发引用（已最优） | 清单补充 `mcp_server_id` 与启用态；调用用清单里的 `id`（`connector/call` 取连接器 id） |
| 内置技能 | 每个 dataDir 首启解压 8.2 MB | store-core 不落盘；其他 profile 共享按版本寻址的语料目录 |
| runtime 体积 | 212.1 MB（整条单体） | `store-core` profile 裁剪 agent runtime 与周边域，先测基线再定目标 |
| 桌面端 | Preset + 导出全链路 | **不变**（profile 分叉，不全局删） |

---

## 2. 方案全景与架构设计

### 2.1 端到端拓扑

```mermaid
flowchart TD
    subgraph Caller["调用方（自带 agent runtime）"]
        AGENT["调用方 Agent"]
        MCPUSE["调用方 MCP 使用者"]
    end

    subgraph SDK["@flowy-agent-store/sdk"]
        SPAWN["spawnAppServer<br/>拉起本地宿主"]
        CLI["client 领域封装"]
        LIST["资源清单解析<br/>dataDir + root + relative"]
    end

    subgraph Host["Agent Store 宿主（store-core profile）"]
        direction TB
        SRV["App Server 协议面<br/>store / import / install / market / skill / connector"]
        REG["安装登记表<br/>组件行 + snapshot 引用"]
        IMP["Importer"]
        MCPI["MCP 管理<br/>config / oauth / 连接测试"]
        IDX["技能与资产读面<br/>仅允许快照根"]
    end

    subgraph Disk["dataDir（单一字节源）"]
        SNAP["agent-store-imports/snapshot_id<br/>skills/ agents/ connectors/ bin/"]
        DB["flowy-backend.db<br/>登记行"]
    end

    subgraph Optional["可选交付物"]
        EXP["导出目录<br/>硬链接或复制"]
    end

    AGENT --> CLI
    MCPUSE --> CLI
    CLI --> SPAWN
    SPAWN --> SRV
    CLI --> LIST
    LIST --> SNAP
    SRV --> IMP
    SRV --> REG
    SRV --> MCPI
    SRV --> IDX
    IMP --> SNAP
    REG --> DB
    IDX --> SNAP
    CLI -.->|"要可搬运时"| EXP
    SNAP -.->|"同卷 hard_link / 跨卷 copy"| EXP
```

### 2.2 核心目标与非目标

**核心目标**

1. 快照成为**唯一字节源**；安装、导出、清单都不再产生第二份等长内容（跨卷导出除外，需显式回退）。
2. 安装语义从「物化到运行位置」改为「登记到资源目录」，store-core 不建 Preset。
3. 新增**资源清单**，让调用方用一条路径 + 若干相对路径直接消费，不再需要下载式导出。
4. 为 `store-core` 提供宿主 profile：只编译资源管理与 MCP 面，agent runtime 与周边域不参与链接。
5. 桌面端（Flowy）Preset 与导出链路零回归。

**明确的非目标**

- 不在本方案内拆解 `AppServices` 巨型结构体（沿用 `14` §4.3 的 feature-gate 路径，不做 crate 级重写）。
- 不把导出做成「指向 dataDir 的符号链接」：符号链接/目录联接已被现有路径安全策略拒绝（`nomifun-importer/src/install.rs:251`、`nomifun-app/src/app_server_skill_files.rs` 的 canonicalize 边界），本方案不推翻该策略。
- 不把 `run/*`、`conversation/*` 从协议里删除：store-core 保留方法并返回 `unsupported_operation`，避免指纹与已有调用方断裂。
- 不改变连接器的注册与凭据模型（`06`、`34`、`46` 的边界维持）。

### 2.3 架构不变量

| 编号 | 不变量 | 强制方式 |
| --- | --- | --- |
| **I1** | 快照不可变；任何写操作不得落在 `agent-store-imports/<snapshot_id>/` 内 | 清单与读面均按只读语义设计；导出用链接或复制，不写回 |
| **I2** | store-core 的安装只产生 DB 行；不复制字节、不建 Preset | 以 profile 开关控制，单测断言目录树不变 |
| **I3** | 清单里只有 `root` 是绝对路径，其余一律相对 `root` 的 POSIX 路径 | DTO 形状 + 校验 |
| **I4** | 技能/资产读面的可接受根精确到 `agent-store-imports/<uuid>/{skills,bin,scripts,avatars}/**`，不放宽到任意路径 | 词法检查 + `canonicalize` + `starts_with` 两步（沿用现有写法） |
| **I5** | 桌面 profile 的 Preset 与导出行文与现状逐字段一致 | 回归测试 + feature 默认开启 |
| **I6** | 协议只做增量：加字段/加方法，不删方法、不改既有字段语义 | 指纹脚本 + 方法计数 |

---

## 3. 核心设计与模块规范

### 3.1 目录与数据模型

```text
{dataDir}/
├── agent-store-imports/
│   └── <snapshot_id>/                 # 不可变，唯一字节源
│       ├── .codebuddy-plugin/plugin.json | .flowy-plugin/plugin.json
│       ├── agents/<agent>.md          # persona 正文来源
│       ├── skills/<slug>/SKILL.md     # 技能字节
│       ├── connectors/<id>/cli.json   # 连接器定义
│       ├── avatars/ bin/ scripts/     # 插件级资产
│       └── skills/… (团队包同构)
├── flowy-backend.db                   # 组件登记行（plugin_snapshot_components）
└── skills/                            # 仅"用户技能"与桌面托管副本保留
    └── agent-store/<snapshot>/<slug>/ # store-core 下不再产生
```

`plugin_snapshot_components.runtime_ref` 的形态扩展（JSON，向后兼容读）：

| `type` | 现状 | store-core 目标 |
| --- | --- | --- |
| `skill` | `{ "location": "<绝对路径，托管副本>" }` | `{ "snapshot_id": "...", "path": "skills/<slug>" }` |
| `preset` | `{ "preset_id": "..." }` | `{ "snapshot_id": "...", "path": "." }`（不再创建 Preset） |
| `connector` | `{ "mcp_server_id": "..." }` | 不变 |

### 3.2 安装即登记

```mermaid
sequenceDiagram
    autonumber
    participant C as SDK / 调用方
    participant S as App Server（store-core）
    participant R as 组件登记表
    participant F as 快照缓存
    participant M as MCP 管理

    C->>S: store/install-entry（或 import/run + install/run）
    S->>F: 校验 snapshot_id 与树摘要
    S->>R: 写组件行（installed=1，runtime_ref 指向快照相对路径）
    alt kind == connector
        S->>M: upsert MCP 配置（保留既有凭据/OAuth 链路）
    end
    Note over S: store-core 技能用硬链接、不建 Preset
    S-->>C: install 结果 + resources 清单
    C->>C: 用 root + 相对路径直接读取技能与 persona
```

关键约束：

- `install/run` 必须**幂等**（重复调用不改变行内容），并用既有的 `component_id + snapshot_id` 唯一键去重；
- `install/uninstall` 只删行并释放 connector 注册；快照由引用计数 GC；
- `install/enable|disable` 对 `agent/team` 退化为目录标记（与 skill 现有语义一致，`05` §4.5）；
- `store/update-entry` 把行指向新快照；旧快照若仍有引用（例如调用方持有清单）则保活，否则可回收。
- **技能落盘采用「硬链接 + 逐文件复制回退」**（`MaterializeMode::LinkOrCopy`）：布局仍是
  `skills/agent-store/<snapshot>/<slug>/`，因此 `skill/list`、`skill/files` 与现有路径安全
  校验**一行不改**（这是 S4 的落地形态——不新增扫描根，而是不产生第二份字节）。同卷
  NTFS/APFS/ext4 上零字节；跨卷或非链接文件系统按文件回退复制。卸载 `remove_dir_all`
  只摘链接，快照仍在。

### 3.3 资源清单

#### 3.3.1 契约

```rust
pub struct AppServerResourceManifest {
    pub snapshot_id: String,
    pub version: String,
    pub pack_format: u32,
    /// 快照根绝对路径。清单里唯一的绝对路径。
    pub root: String,
    /// 快照树摘要，用于调用方判断是否需要重新读取。
    pub content_digest: String,
    pub personas: Vec<AppServerResourcePersona>,   // { id, path }
    pub skills: Vec<AppServerResourceSkill>,       // { id, name, path, icon? }
    pub assets: Vec<AppServerResourceAsset>,       // { path, kind, size, digest }
    pub assets_truncated: bool,                    // 资产清单触顶时如实上报
    pub connectors: Vec<AppServerResourceConnector>, // { id, name, mcp_server_id, enabled }
}
```

示例：

```json
{
  "snapshot_id": "01a0e6a1-5809-7df0-bd43-cce3bc7eb970",
  "version": "1.1.0",
  "pack_format": 4,
  "root": "C:\\Users\\me\\AppData\\Local\\Temp\\agent-store-sdk-xxxx\\agent-store-imports\\01a0e6a1-5809-7df0-bd43-cce3bc7eb970",
  "content_digest": "sha256:…",
  "personas": [
    { "id": "dev-lead", "path": "agents/dev-lead.md" }
  ],
  "skills": [
    { "id": "code-eval", "name": "code-eval", "path": "skills/code-eval", "icon": "assets/icon.png" }
  ],
  "assets": [
    { "path": "bin/init_task.py", "kind": "script", "size": 2048, "digest": "sha256:…" }
  ],
  "assets_truncated": false,
  "connectors": [
    { "id": "gh", "name": "github", "mcp_server_id": "01a0…", "enabled": true }
  ]
}
```

#### 3.3.2 暴露位置

| 位置 | 用途 | 变更类型 |
| --- | --- | --- |
| `install/run` / `store/install-entry` 结果新增 `resources` | 安装后立即消费 | 加字段（可选） |
| 新方法 `store/resources`，入参 `{ snapshot_id }` | 事后解析已安装条目 | 加方法 |
| SDK：`harness.store.resources(snapshotId)` | 类型化封装 | 加 API |

#### 3.3.3 生命周期与安全

- **有效性**：清单在 uninstall / update 之前有效；`root` 只读；调用方不得写入。
- **保活**：宿主对仍有安装行的快照做引用计数，GC 只回收零引用的快照目录。
- **安全**：清单是本机进程自用的定位信息，不是新的文件读取面。真正的路径校验仍在读面（`skill/files`、`import/asset`）里，规则见 I4；`root` 的暴露不扩大攻击面（同用户进程本就可读该目录）。
- **错误语义**：`snapshot_id` 不存在或未安装 → `not_found`；未安装但目录存在（例如导入未安装）→ 仍然 `not_found`，清单只描述**已安装**视图。

### 3.4 导出：从清单派生

导出**保留**，定位调整为「可搬运交付物」；另外新增一条**零拷贝**路径给同机调用方：

1. **服务端导出不再依赖 Preset**（已实施）：`agent/export` / `team/export` 的 persona 本来就取自
   快照 payload；Preset 只负责「是否启用」与「解析后的模型/revision」。现在按行的安装形态分叉——
   有 Preset 时保持原行为；没有 Preset（`store-core` 的 `runtime_ref=expert-pack`）时以
   `installed == 1` 为门禁，`provenance.preset_id` / `preset_revision` 缺省、`model.resolved` 为
   `None`、`model.declared` 照常。于是资源宿主也能导出，且不再需要任何 Preset 行。
2. **`materializeInstalled`（SDK，已实施）**：调 `store/resources` 拿清单，把快照里的
   `skills/<slug>/**`、persona、`bin/scripts/avatars` 逐文件 `link()` 到目标目录，失败逐文件回退
   `copyFile()`；目录保持 snapshot-relative 布局，并写 `resource-manifest.json`（单 persona 时额外写
   `persona.md`）。返回 `linked` / `copied` 计数与 `assets_truncated`，另有 `{ link: false }` 强制复制。
3. 现有 `exportAgent` / `exportTeam` / `materializePack` 保持不变：它们把字节**搬走**（跨机器/打包
   场景），仍走 `skill/files` + `import/asset`。

为什么硬链接不破坏可移植性：`cp -r`、zip、`docker COPY`、`npm pack` 都会实体化内容，链接只影响
"原地共享"。需要额外处理的是**原地改写会污染快照**，因此 SDK 提供 `link: false`，并在结果里如实
上报 `linked` / `copied`。

### 3.5 MCP 管理与调用面

| 能力 | 承载 | 是否依赖 agent runtime |
| --- | --- | --- |
| MCP server CRUD / 启用态 | `nomifun-mcp`（`service.rs`、`routes.rs`） | 否 |
| OAuth 与凭据引用 | `nomifun-mcp`（`oauth_service.rs`）、`nomifun-secret` | 否 |
| 连通性测试 | `nomifun-mcp`（`connection_test/`） | 否 |
| 工具调用 | `nomifun-mcp`（`connection_test/pool.rs` 的 `call_tool_for`）→ `connector/call` | 否 |
| 平台工具网关（`nomi_*`） | `nomifun-gateway` | **是** → store-core 剔除 |

即：调用方要的「MCP 管理 + MCP client」在 `nomifun-mcp` 里已经完整，且**不依赖 agent 引擎**，可以直接成为 store-core 的核心依赖。

### 3.6 宿主 profile 与裁剪

#### 3.6.1 两个 profile

| profile | 用途 | Preset | agent runtime | 内置技能 |
| --- | --- | --- | --- | --- |
| `desktop`（默认） | Flowy 桌面 / web 宿主 | 保留 | 保留 | 保留 |
| `store-core` | SDK 独立宿主 | **不建** | **不编译** | 不落盘 |

实现方式沿用 `14` §4.3 的结论：给 `nomifun-app` 加 feature 组，`AppServices` 的字段与构造按 `cfg` 条件化，`create_router` 的条件路由组不挂载；`apps/agent-store/Cargo.toml` 选择 `store-core`。

**已落地的部分（S6）**：`nomifun-app` 新增 `store-core` feature（`default-features = false` 组合），`apps/agent-store` 改用
`features = ["store-core"]`；安装器按 profile 分叉（`InstallProfile::StoreCore`：技能硬链接、专家不建
Preset、`runtime_ref` 记为 `expert-pack`）；`nomifun-extension` 新增 `builtin-skills` feature（默认开，
store-core 关），语料与落盘逻辑同时消失。

**已落地的第一批依赖裁剪**：`nomifun-app` 新增 `gateway` feature（默认开），把
`nomifun-gateway` 与 `nomifun-public` 改为 optional；store-core 下不再启动 Gateway、不再注入
`GatewayDeps`、不再挂载 `/mcp`、`/mcp-agent`、`/v1` 三个远程前端，`nomicore` 的
`mcp-gateway-stdio` / `tools` / `call` 退化为明确报错的 stub（不 `cfg` 散落到 cli/main）。
`apps/desktop` 与 `apps/web` 的显式 feature 列表补 `gateway`，行为零变化。

**第二批：`nomifun-app-server` 的 `runtime` 面拆分（已落地）**。`nomifun-app-server` 新增
`runtime` feature（默认开），`nomifun-agent-execution` / `nomifun-ai-agent` /
`nomifun-conversation` / `nomifun-learning` 改为 optional；关闭时：

- 运行面 **46 个函数/实现**（`agent/run`、`team/run`、`run/*`、`conversation/*` 及其投影、
  idempotency、chat bindings、learning 维护）与 `team_run` 模块整体编译掉；
- `AppServerRouterState` 的 5 个运行面字段（`runtime` / `conversation_service` /
  `conversation_runtime_registry` / `preset_service` / `engine`）按 `cfg` 条件存在；
- HTTP 侧 conversation/run 路由不挂载；WS 侧方法名保留并统一返回
  `unsupported_operation`（I6：不删方法），`Capabilities` 的 `run_notifications` /
  `approvals` / `team_runtime` 报 `false`；
- `nomifun-app` 转发该 feature（`runtime`，默认开），只在 `cfg(feature = "runtime")` 下填写
  那 5 个字段并注册 learning 维护；`apps/agent-store` 对 `nomifun-app` 与
  `nomifun-app-server` 均 `default-features = false`，并把自己唯一一处引擎钩子
  （memory distill override）移入可选 `runtime` feature。

**尚未落地**：`nomifun-app` 自身仍直接依赖 `nomifun-ai-agent`（127 处 / 21 文件）、
`nomifun-conversation`（30 / 13）、`nomifun-learning`（61 / 4）、`nomifun-agent-execution`（3 / 3）
来驱动**宿主自己的**会话/执行栈，因此这四组仍留在 store 二进制里；`nomifun-channel` 也与
`create_router` 的 channel manager / delivery-notify / watchdog 绑定。移出它们需要在组合根
（`AppServices` 的构建与路由挂载）上做与 app-server 同等级的条件化，属于 doc `14` §4.3 的
大手术。见 §3.6.4 的逐阶段实测。

#### 3.6.2 保留 / 剔除清单

**保留**：`nomifun-common`、`nomifun-api-types`、`nomifun-db`、`nomifun-net`、`nomifun-secret`、`nomifun-extension`（技能目录与文件服务）、`nomifun-importer`、`nomifun-mcp`、`nomifun-assets`、`nomifun-runtime`、`nomifun-shell`、`nomifun-app-server` 的资源面；`nomifun-preset` 仅 desktop profile 需要，store-core 不建 Preset、不链接它。

**剔除**：`nomi-*` 全线、`nomifun-ai-agent`、`nomifun-agent-execution`、`nomifun-conversation`、`nomifun-learning`、`nomifun-realtime`（待查证 WS 用量）、`nomifun-channel`、`nomifun-gateway`、`nomifun-companion`、`nomifun-customer-service`、`nomifun-vimax`、`nomifun-terminal`、`nomifun-ssh`、`nomifun-robot`、`nomifun-media`、`nomifun-voice-models`、`nomifun-creation`、`nomifun-presentation`、`nomifun-canvas`、`nomifun-knowledge`、`nomifun-cron`、`nomifun-requirement`、`nomifun-workshop`、`nomifun-idmm`、`nomifun-briefing`、`nomifun-poi`、`nomifun-insights`、`nomifun-office`。

**当前实际状态**：✅ 已剔除 `nomifun-gateway` + `nomifun-public`（`gateway` feature，`.text`
−14.76 MB）；⏳ 其余仍在链接，其中 `ai-agent` / `conversation` / `nomi-*` 与 `channel` 的移除
分别依赖 app-server 运行面拆分与 `create_router` 渠道初始化手术（§6.4）。

**更新（第八刀）**：媒体族五域（`nomifun-media` / `nomifun-vimax` / `nomifun-canvas` /
`nomifun-briefing` / `nomifun-office`）已随 `runtime` feature 退出 store-core 图（`.text` 再
−13.37 MB）。按 2026-12-04 的反查，`nomifun-terminal` / `nomifun-audio` / `nomifun-insights` /
`nomifun-poi` 已由引擎层（`ai-agent` / `channel` / `conversation`）重新拉回，只能随 §6.4 第一段的
组合根重构一并处理。

**`nomifun-ssh` 的边界修正（2026-12-04）**：`cargo tree -i nomifun-ssh` 显示它只有 `nomifun-app`
一条 crate 边，看起来可以按域切，但**代码耦合仍在引擎层**——`AppServices::ssh_pool` 同时被
① agent factory 的 `ssh_provider`（`crates/backend/nomifun-app/src/services.rs` 的 factory 构造块，
无 cfg）、② `build_agent_execution_engine` 的 `with_delete_hook`（`router/state.rs`）消费。
要切必须先把这两处改成"运行面有值 / 资源面无值"的双分支，因此它与 `terminal` / `audio` 同属
§6.4 的两层装配范围，不能当独立域切。`nomifun-robot` 的代码面已全部在 `runtime` 内
（`robot_wiring` 模块、`desktop` 的端点投影、`publish_robot_endpoint`），只剩 `lan_endpoint`
的 `publish_to` / `robot_endpoint_snapshot` 与一个测试未门控，是唯一还可按域切的一项。

#### 3.6.3 三处耦合（工作量所在）

1. **`nomifun-app-server` 一个 crate 两张脸**：资源面与 run 面同文件，crate 整体依赖 `nomifun-agent-execution` / `nomifun-ai-agent` / `nomifun-conversation` / `nomifun-learning`。需要 `runtime` feature；`run/*`、`conversation/*`、`team/run`、`agent/run` 在 store-core 返回 `unsupported_operation`（I6：不删方法）。
2. **组合根没有 profile 开关**：`AppServices` 50+ 个非 Option 字段、`create_router` 60 个路由组；`services.rs:2689` 无条件启动 Gateway、`services.rs` 内 requirement MCP 也无条件启动。属于 `14` §4.3 已登记的手术。
3. **协议面**：新增 `store/resources` 与方法计数变化需要指纹推进（见 §3.8）。

#### 3.6.4 体积目标

先测基线再定目标（`14` §5 待办 1 一直未完成）：

- S0：只关闭 `qqbot` + Gateway + requirement MCP + meeting/voice/terminal/ssh/robot/media/cron，构建一版记录 exe 体积；
- S1：`store-core` feature 组落地后再测；
- 参考量级：`14` §4.3 对"外挂域 + 语音 + PTY/SSH + PDF 链"的估算是 40–60 MB；本方案再叠加 agent runtime 与渠道，预期 60–90 MB 区间，**以实测为准**。

**2026-11-18 实测（`cargo build --release -p agent-store --features static-webui`）**

| 阶段 | file | `.text` | `.rdata` | 说明 |
| --- | --- | --- | --- | --- |
| 旧 vendored（11-12） | 222,450,176 B（212.1 MiB） | 155.2 MB | 50.1 MB | 含 qqbot + 内置语料 |
| ① `store-core` + 语料剥离 | 221,380,096 B（211.1 MiB） | 159.8 MB | 44.2 MB | `.rdata` −5.9 MB；`.text` 随当前源码（含 11-12 之后上游变更）上升 |
| ② 再移除 `nomifun-gateway` + `nomifun-public` | **201,770,496 B（192.4 MiB）** | **145.04 MB** | 41.0 MB | 相对 ①：file **−19.61 MB**，`.text` **−14.76 MB** |
| ③ 再关闭 app-server `runtime` 面 | **196,942,336 B（187.8 MiB）** | **141.32 MB** | 40.26 MB | 相对 ②：file **−4.83 MB**，`.text` **−3.72 MB**（即使引擎 crate 仍由宿主链接，app-server 的运行面代码本身已消失） |
| ④ 源侧切掉 `nomifun-cron` | **190,777,344 B（181.9 MiB）** | **137.56 MB** | 38.36 MB | 相对 ③：file **−6.16 MB**，`.text` **−3.76 MB**（cron 执行面整块 + 其依赖边缘退出链接） |
| ⑤ 再让 `companion` / `idmm` / `requirement` / `customer-service` 退出装配 | **166,773,248 B（159.0 MiB）** | **119.30 MB** | 34.52 MB | 相对 ④：file **−24.00 MB**，`.text` **−18.26 MB**，`.rdata` **−3.84 MB**（四个运行面域的装配点全部 `cfg(feature = "runtime")`；前三个 crate 直接退出 `nomifun-app` 的依赖图） |
| ⑥ `notify` / `webhook` 对 `requirement` 改可选 | 166,773,248 B（159.0 MiB）（不变） | 119.30 MB（不变） | 34.52 MB（不变） | 相对 ⑤：**0 字节** —— 可执行路径已在 ⑤ 切断，本刀只做依赖图收敛：`nomifun-requirement` 退出 `store-core` 图（§6.4） |
| ⑦ `nomifun-voice-models` 改可选 | **166,528,000 B（158.8 MiB）** | **119.12 MB** | 34.47 MB | 相对 ⑥：file **−0.23 MB**，`.text` **−0.18 MB**，`.rdata` **−0.05 MB**（该 crate 的使用点全在 `runtime` 面；store-core 图不再含它，manifest 的 `unused_dependencies` 警告消失） |
| ⑧ 媒体族五域 `media`/`vimax`/`canvas`/`briefing`/`office` 改可选 | **149,075,968 B（142.2 MiB）** | **105.75 MB** | 31.73 MB | 相对 ⑦：file **−17.45 MB**，`.text` **−13.37 MB**，`.rdata` **−2.74 MB**，`.pdata` −0.50 MB（五个域的服务字段/构造、`ModuleStates` 与路由组全部 `cfg(feature = "runtime")`；五个 crate 直接退出 `nomifun-app` 依赖图） |

即：语料剥离只动 `.rdata`（−5.9 MB）；Gateway/Remote 前端移出减少 `.text` 14.76 MB；app-server
运行面关闭再减 3.72 MB；`nomifun-cron` 源侧裁剪再减 3.76 MB；四个运行面域退出装配再减 18.26 MB。
相对旧 vendored：file **−55.7 MB（−25.0%）**，`.text` **−35.9 MB（−23.1%）**。剩余大头仍是宿主
自己的 `ai-agent` / `conversation` / `learning` / `channel`，以及经 `notify` / `webhook` 仍留在图里
的 `requirement`（§3.6.1 末尾、§6.4）。

⑥ 之后 `notify` / `webhook` 的 `requirement` 传递边已可选化，`requirement` 不再留在 `store-core`
图里；该刀 **0 字节**（可执行路径早在 ⑤ 切断），价值是依赖图收敛。至此剩余只有宿主引擎层
`ai-agent` / `conversation` / `learning` / `agent-execution` / `channel`，即 §6.4 的两层装配重构。

⑦ 把 `nomifun-voice-models` 改为 optional（它只在 `runtime` 面被引用，store-core 从不构造语音模型面），
是六刀之后唯一还在 store-core 图里、却完全没被使用的直接依赖。相对旧 vendored 的累计读数因此更新为：
file **−55.9 MB（−25.1%）**，`.text` **−36.1 MB（−23.2%）**。

⑧ 是第五刀之后**最大的一刀**：沿用"先切域、再切引擎"的粒度，把整族媒体域（`nomifun-media` /
`nomifun-vimax` / `nomifun-canvas` / `nomifun-briefing` / `nomifun-office`）一次改成 optional。
五个域的**服务字段与构造、`ModuleStates` 字段与初始化、路由组与 public 面、桌面关机钩子**全部
`cfg(feature = "runtime")`，一次编译只有 2 个装配错误（`desktop.rs` 的两处 `interrupt_all()`
关机密闭化），远小于第五刀的 56 个——说明"域级 crate 一整刀"是这个组合根上最省力的粒度。
相对旧 vendored 的累计读数：file 222,450,176 → **149,075,968 B（−33.0%）**，
`.text` 155.2 → **105.75 MB（−31.9%）**。

### 3.7 内置技能处置

| profile | 落盘策略 |
| --- | --- |
| `store-core` | 不 materialize（无 agent 消费者）；`nomifun-extension` 的 `builtin-skills` feature 关闭后语料**也不再进入二进制**（实测 `-8.2 MB` `.rdata`） |
| `desktop` / `web` | 保持现状：按 `.version` 门控解压 |
| 多实例共享（可选优化） | 宿主新增 `--builtin-skills-dir <root>`，由宿主拼上 materialize version（已含语料哈希，天然内容寻址）；SDK 默认指向 `~/.agent-store/builtin-skills/`，多实例只写一次 |

不采用「从内存语料直接服务」：技能需要真实路径供脚本执行、`skill/files` 遍历，临时落盘反而更复杂。

### 3.8 协议影响

| 项 | 现状 | 变更 |
| --- | --- | --- |
| 指纹 | `fp-21` | `fp-22`（加方法 `store/resources`） |
| 方法计数 | 双端映射 56 / 仅 WS 27（共 83） | 84（`store/resources` 按既有资源面惯例双端映射） |
| `install/run` 结果 | 无资源信息 | 加 `resources?` 字段 |
| `runtime_ref` | `preset` / `skill` / `connector` | store-core 下新增 `snapshot` 形态（`type` 取值扩展，读侧兼容旧值） |

`web/packages/protocol`、`web/packages/client`、指纹脚本镜像点（`scripts/check-protocol-fingerprint.mjs` 的 `AUTHORITY` / `MIRRORS`）与站点仓文案需要同步。

### 3.9 状态机

**组件安装状态**

```text
imported ──install──► installed ──disable──► installed(marked) ──enable──► installed
    │                     │
    │                     └──uninstall──► released(行保留?) ──► removed
    └──(未安装)───┘
```

- `installed(marked)` 仅用于 `agent/team` 的 enable/disable 在 store-core 下的退化语义；
- `released` 与 `removed` 的区分沿用 `05` §4.5：释放失败保留行以便重试。

**清单有效期**

```text
可解析 ──uninstall──► not_found
    └──update-entry──► 指向新快照（旧清单仍可读，但不再是"当前"）
```

**快照引用计数**

```text
refcount > 0 ──GC 跳过──► 保留
refcount == 0 ──GC──► 删除目录
```

### 3.10 分片落地

| 片 | 内容 | 协议 | 依赖 |
| --- | --- | --- | --- |
| **S1** | 新增 `AppServerResourceManifest` + `store/resources`（只读，从现有组件行生成） | 加方法，`fp-22` | 无 · ✅ 已实施 |
| **S2** | `install/run` 与 `store/install-entry` 结果带 `resources` | 加字段 | S1 · ✅ 已实施 |
| **S3** | store-core 下 install 只登记（skill 硬链接零字节、agent/team 不建 Preset） | `runtime_ref` 扩展 | S2 · ✅ 已实施 |
| **S4** | 技能读面保持可用：落盘布局不变，由硬链接满足（不新增扫描根） | 无 | S3 · ✅ 已实施（形态调整） |
| **S5** | 导出改从快照行取 persona、`link-or-copy` + `linked/copied` | `materializeInstalled` 返回新字段（SDK 侧） | S1 · ✅ 已实施（服务端去 Preset 门禁 + SDK 清单物化） |
| **S6** | `store-core` feature 组 + 体积基线 | 无 | 无 · 🔧 部分实施（profile + 语料剥离 + Gateway/Remote 移出 + app-server `runtime` 面 + cron 源侧 + 四个运行面域退出装配 + `notify`/`webhook` 的 `requirement` 边可选化（⑥，0 字节、仅收敛依赖图）+ `nomifun-voice-models` 可选化（⑦，−0.23 MB）+ 媒体族五域退出装配（⑧，−17.45 MB）：`.text` **−49.5 MB（−31.9%）**，file **−73.4 MB（−33.0%）**；剩余仅宿主引擎层 `ai-agent`/`conversation`/`learning`/`agent-execution` + `channel`（`notify`/`webhook` 传递边已在 ⑥ 拆掉），见 §6.4） |
| **S7** | SDK 类型化封装 + README/站点文档 | 随 S1/S2 | S1/S2 · ✅ 已实施 |

S1/S2 是纯增量、零行为变更，可先行；S3 之后才开始真正省掉复制。

---

## 4. 关键决策与权衡

| 编号 | 决策点 | 选定方案 | 放弃的替代方案与理由 |
| --- | --- | --- | --- |
| **D1** | 安装语义 | **登记（不复制）** | ❌ 保持现状复制：四份内容各生命周期，卸载/升级的中间态无法收敛 |
| **D2** | Preset | **按 profile 分叉**：store-core 不建，desktop 保留 | ❌ 全局删除：桌面端用户靠 Preset 运行专家，属功能回归 |
| **D3** | 消费入口 | **资源清单**（root + 相对路径） | ❌ 只给导出：仍产生第 4 份；❌ 只给绝对路径清单：协议面不可审计；❌ 全相对：非 SDK 调用方无法解析 dataDir |
| **D4** | 清单暴露面 | **install 结果 + 独立方法** | ❌ 只放 install 结果：过期后无法重新解析；❌ 只放独立方法：多一次往返 |
| **D5** | 导出去重手段 | **硬链接，跨卷回退复制** | ❌ 符号链接/目录联接：被现有路径安全策略拒绝，且需特权；❌ 直接指向 dataDir：导出物一搬走就失效 |
| **D6** | 内置技能 | **store-core 不落盘；其余 profile 保持** | ❌ 内存直读：脚本执行需要真实路径；❌ 全局删除：桌面 agent 依赖 auto-inject 技能 |
| **D7** | runtime 瘦身路径 | **feature 组 profile 裁剪** | ❌ 只调编译参数（`lto=fat`/`opt-level=s`）：量级有限；❌ UPX：启动慢、易误报；❌ 拆 crate 重写：周期与回归风险过高 |
| **D8** | run 面协议 | **保留方法，返回 `unsupported_operation`** | ❌ 删方法：指纹与已有调用方断裂 |
| **D9** | 快照 GC | **引用计数** | ❌ 时间/TTL 回收：可能删掉仍在被 install 行引用的目录 |

---

## 5. 验收标准与验证矩阵

### 5.1 用例

| 编号 | 场景 | 断言 |
| --- | --- | --- |
| **RM-001** | store-core 安装一个含 3 个技能的插件 | `agent-store-imports/<snapshot>/skills/**` 存在；`skills/agent-store/` 下**无新增目录**；DB 行 `installed=1` |
| **RM-002** | 清单路径合法性 | `root` 是绝对路径；其余字段均为相对 POSIX 路径且不含 `..`；解析后全部位于 `root` 内 |
| **RM-003** | 同卷导出 | `linked` 计数 = 文件数，`copied = 0`；导出内容与快照逐字节相同（沿用 `35` S1/S6 断言） |
| **RM-004** | 跨卷/非 NTFS 导出 | `copied` 计数 > 0，`linked = 0`；内容仍逐字节相同 |
| **RM-005** | uninstall | 行删除、connector 释放；`store/resources` 返回 `not_found`；零引用的快照被回收 |
| **RM-006** | 有导出物时回收快照 | 已导出的文件仍可读（链接保活），宿主不报错 |
| **RM-007** | desktop 回归 | Preset 创建/更新/删除、`agent/run`、`exportAgent` 行为与改动前一致 |
| **RM-008** | store-core 内置技能 | 全新 dataDir 启动后**没有** `builtin-skills/` 目录 |
| **RM-009** | 体积基线 | 记录 `store-core` exe 实测体积（先基线后目标，不得以估算代替实测） |
| **RM-010** | 协议 | 指纹 `fp-22` 全落点一致；方法计数 84；`check:fingerprint` 常绿 |

### 5.2 验证梯子

```bash
cargo test -p nomifun-importer          # 登记/导出原语
cargo test -p nomifun-app               # installer 适配层
cargo test -p nomifun-app-server        # 协议方法与指纹相关
bun run check:fingerprint
cd web && bun run typecheck && bun run test
cargo build --release -p agent-store --features static-webui   # 体积基线
```

---

## 6. 实施记录（S1–S4、S6 部分，2026-11-18）

### 6.1 落点

| 层 | 文件 | 内容 |
| --- | --- | --- |
| DTO | `crates/backend/nomifun-api-types/src/app_server.rs` | `AppServerResourceManifest` / `AppServerResourcePersona` / `AppServerResourceSkill` / `AppServerResourceConnector`；`AppServerInstallResult.resources`、`AppServerStoreInstallResult.resources`；`lib.rs` 导出 |
| 协议 | `crates/backend/nomifun-app-server/src/catalog.rs` | `ResourceManifestProvider` 只读 seam |
| 协议 | `crates/backend/nomifun-app-server/src/lib.rs` | `store/resources` WS 方法、`GET /api/app-server/installs/{snapshot_id}/resources`、`AppServerRouterState.resources`、`Capabilities.resources` / `CapabilityAvailability.resources`；`install/run` 与 `store/install-entry`、`store/update-entry` 的 best-effort 清单回填（`manifest_after_install`） |
| 实现 | `crates/backend/nomifun-app/src/app_server_resource_manifest.rs`（新增） | 从组件行 + 快照根投影；`relative_path` / `skill_directory` 路径校验；纯函数 `project()` 便于单测 |
| 接线 | `crates/backend/nomifun-app/src/router/routes.rs` | 构造 provider（复用 `snapshot_assets` 的资产清单），装配进 state；按 `cfg!(feature = "store-core")` 选择安装 profile |
| SDK | `web/packages/protocol/src/protocol.ts` | `ResourceManifest*` 类型、`Capabilities.resources`、`InstallResult.resources` / `StoreInstallResult.resources` |
| SDK | `web/packages/client/src/{client,store,http-transport}.ts` | `AppServerClient.resources()`、`StoreHost.resources()`、`StoreClient.resources()`、`StoreOperationOutcome.resources` 透传、HTTP 路由表条目 |
| 指纹 | 本仓 7 文件 10 处 + 站点仓 2 文件 | `fp-21 → fp-22`；方法计数 `56 / 83 → 57 / 84` |
| profile | `crates/backend/nomifun-app/Cargo.toml` | 新增 `store-core` feature 与 `builtin-skills` 转发（后者进 default）；`nomifun-extension` 在根 `Cargo.toml` 改为 `default-features = false`，由本 crate 显式开启 |
| profile | `crates/backend/nomifun-extension/{Cargo.toml,src/skill_service.rs}` | `builtin-skills` feature（默认开）；关闭时语料为空 `Dir`，`include_dir!` 的 8.2 MB 资产不进入二进制 |
| profile | `crates/backend/nomifun-app/src/bootstrap/builtin_skills.rs` | `store-core` 或无 `builtin-skills` 时跳过 materialize（也不覆盖已有目录） |
| 安装 | `crates/backend/nomifun-importer/src/install.rs` | `MaterializeMode::{Copy, LinkOrCopy}`、`materialize_skills_linked()`、`place_file()`（硬链接，失败逐文件回退复制） |
| 安装 | `crates/backend/nomifun-app/src/app_server_installer.rs` | `InstallProfile::{Full, StoreCore}`；StoreCore 技能走硬链接、专家/专家团写 `runtime_ref{type:"expert-pack"}` 且**不建 Preset**；uninstall / enable / disable 的 `expert-pack` 分支 |
| 宿主 | `apps/agent-store/Cargo.toml` | `nomifun-app = { default-features = false, features = ["store-core"] }`，不再开 `qqbot` |
| 裁剪 | `crates/backend/nomifun-app/Cargo.toml` | 新增 `gateway` feature（默认开），`nomifun-gateway` / `nomifun-public` 改 optional；`computer-use` / `browser-use` 改用 `?` 转发 |
| 裁剪 | `crates/backend/nomifun-app/src/services.rs` | Gateway 字段、启动、`inject_gateway_deps`、shutdown 步骤全部 `cfg(feature = "gateway")`；关闭时 `gateway_mcp_config = None`、shutdown 用 `default()` |
| 裁剪 | `crates/backend/nomifun-app/src/router/routes.rs` | `GatewayDeps` 构造/注入与 `/mcp`、`/mcp-agent`、`/v1` 三个 nest 按 feature 条件化 |
| 裁剪 | `crates/backend/nomifun-app/src/commands/mod.rs` | 关闭时 `ctl` / `gateway_stdio` 不编译，提供 `run_gateway_stdio` / `run_tools` / `run_call` 报错 stub（沿用 computer/browser 的既有模式，cli/main 零 `cfg`） |
| 宿主 | `apps/{desktop,web}/Cargo.toml` | 显式 feature 列表补 `gateway`（行为零变化，已验证） |
| 裁剪 | `crates/backend/nomifun-app-server/Cargo.toml` | 新增 `runtime` feature（默认开）；`nomifun-agent-execution` / `nomifun-ai-agent` / `nomifun-conversation` / `nomifun-learning` 改 optional |
| 裁剪 | `crates/backend/nomifun-app-server/src/lib.rs` | 运行面 46 个函数 / 21 个 WS arm / `team_run` 模块 / 5 个 state 字段 / idempotency 注册表字段按 `cfg(feature = "runtime")`；`app_server_routes` 的 conversation+run 段改为条件挂载；关闭时新增一段显式的 `unsupported_operation` match 分支 |
| 裁剪 | `crates/backend/nomifun-app/{Cargo.toml,src/router/routes.rs}` | 转发 `runtime` feature（默认开）；5 个 state 字段与 learning 维护调用条件化 |
| 裁剪 | `apps/agent-store/{Cargo.toml,src/main.rs}` | `nomifun-app-server` 置 `default-features = false`；唯一引擎钩子（distill override）移入可选 `runtime` feature |
| 宿主 | `apps/{desktop,web}/Cargo.toml` | 显式 feature 列表补 `runtime`（行为零变化，已验证） |
| 导出 | `crates/backend/nomifun-app/src/app_server_expert_export.rs` | 无 Preset 的安装行以 `installed` 为门禁；persona 仍取快照 payload；`provenance.preset_id` / `preset_revision` 与 `model.resolved` 缺省 |
| SDK | `web/packages/sdk/src/export.ts` | 新增 `materializeInstalled`：清单 → 目标目录硬链接（回退复制），返回 `linked` / `copied` / `assets_truncated`；`index.ts` 导出 |
| SDK | `web/packages/sdk/src/materialize-installed.test.ts`（新增） | 5 条：链接共享字节与计数、`link:false` 复制、截断透传、路径逃逸拒绝、拒绝写入快照根 |

### 6.2 行为口径

- **store-core 安装技能 = 零字节硬链接**，布局仍是 `skills/agent-store/<snapshot>/<slug>/`。跨卷、非 NTFS 或链接被拒时逐文件回退复制。这也让 S4 以"不改扫描根"的形态落地：`skill/list`、`skill/files` 与既有路径安全校验一行未改（`skill/files` 对 symlink 的拒绝与硬链接无关）。
- **导出不再强制依赖 Preset**：有 Preset 时保持原门禁/解析；无 Preset（store-core 的 `expert-pack` 行）时以 `installed` 为门禁，persona 仍取快照 payload，`preset_id`/`preset_revision`/`model.resolved` 缺省。
- **SDK 零拷贝物化**：`materializeInstalled` 直接把快照里的技能/persona/资产硬链接到调用方目录（失败逐文件复制），返回 `linked`/`copied`；`{ link: false }` 强制复制；路径逃逸与"写入快照根本身"被拒绝。
- **专家/专家团不建 Preset**：组件行记录 `runtime_ref { "type": "expert-pack", "location": "<snapshot_id>" }`；`install/enable|disable` 报 `marked` + `expert_pack_flag_only`；`install/uninstall` 只清行，不删任何运行时产物。
- **Full profile 行为与改动前逐字一致**（`InstallProfile::Full` 走原 `materialize_skills` 与 Preset 分支）。
- store-core 不物化内置语料；`builtin-skills` feature 关闭后语料也不进二进制。
- **store-core 不启动 Platform Gateway**，也不挂载 `/mcp`、`/mcp-agent`、`/v1` 三个远程前端；`nomicore mcp-gateway-stdio` / `tools` / `call` 在该构建中打印"缺少 gateway feature"并以 1 退出，而不是静默成功。
- **store-core 不挂载 agent/team 运行面**：HTTP 的 `/conversations*`、`/agent/run`、`/team/run`、`/run/*` 不存在；WS 的同名方法保留并返回
  `unsupported_operation`（消息里点名 `store-core profile`），`Capabilities` 的
  `run_notifications` / `approvals` / `team_runtime` 为 `false`，而 `agents` / `teams` /
  `resources` / `installs` / `store` 等资源面能力保持 `true`。
- 快照不存在 → `not_found`；快照存在但没有任何 `installed=1` 组件 → `not_found`（清单只描述已安装视图）。
- 行存在但快照目录缺失 → `not_found`，消息里带缺失路径（宿主侧缺陷，调用方无法自愈）。
- `relative_path` / payload `avatar` 经词法校验：拒绝绝对路径、盘符、`..`；非法行被丢弃而不是外泄。
- 输出按 `name`（再按 `id`）排序，同一安装序列化稳定，便于调用方按 `content_digest` 缓存。
- `connectors[].id` 是 `connector/call` 取的连接器 id；`mcp_server_id` 只是宿主 MCP 行 id，不用于调用。
- 资产清单沿用 `import/assets` 的 512 条上限；触顶时 `assets_truncated = true`，不静默截断。
- **S2 的清单是 best-effort**：安装已成功时，清单读取失败只记 `warn`，绝不把安装报成失败；调用方可随后重读 `store/resources`。

### 6.3 验证读数

| 检查 | 结果 |
| --- | --- |
| `cargo test -p nomifun-importer` | 67 + 32 passed（含新增链接共享字节用例） |
| `cargo test -p nomifun-extension --lib` | 500 passed / 4 ignored（语料 feature 默认开启） |
| `cargo test -p nomifun-app --lib --no-default-features --features store-core app_server_resource_manifest` | 10 passed |
| `cargo test -p nomifun-app --lib --no-default-features --features store-core store_core_install` | 1 passed：不建 Preset、`runtime_ref=expert-pack`、技能与快照共享字节、卸载只清行 |
| `cargo test -p nomifun-app --lib --no-default-features app_server_expert_export` | 23 passed（含 `store_core_installed_expert_exports_without_a_preset`：无 Preset 可导出、persona 取快照、revision/model 缺省） |
| `cd web && bunx vitest run packages/sdk/src/materialize-installed.test.ts` | 5 passed（链接共享字节与计数、`link:false`、截断透传、路径逃逸、拒绝写入快照根） |
| `cargo test -p nomifun-app-server --lib` | 199 passed（含新增 4 条） |
| `cargo check -p nomifun-app-server --no-default-features` | ✓（runtime 面关闭） |
| `cargo check -p nomifun-app --no-default-features --features store-core` | ✓（gateway 关闭后复跑） |
| `cargo check -p nomifun-app`（默认特性，含 builtin-skills + gateway + runtime） | ✓ |
| `cargo check -p nomifun-web`（显式特性列表 + 三个新 feature） | ✓ |
| `cargo check -p Flowy`（桌面宿主，完整特性） | ✓（8m51s；gateway 裁剪后 52s；runtime 拆分后 1m23s） |
| `cargo check -p agent-store` | ✓ |
| `cargo build --release -p agent-store --features static-webui`（①） | **221,380,096 B（211.1 MiB）**；`.rdata` 44.2 MB，`.text` 159.8 MB |
| `cargo build --release -p agent-store --features static-webui`（② gateway 移出） | **201,770,496 B（192.4 MiB）**；`.text` **145.04 MB（−14.76 MB）**，`.rdata` 41.0 MB |
| `cargo build --release -p agent-store --features static-webui`（③ runtime 面关闭） | **196,942,336 B（187.8 MiB）**；`.text` **141.32 MB（再 −3.72 MB）**，`.rdata` 40.26 MB |
| 真机 WS 探针（③ 二进制 + 空 dataDir） | 握手 `fp-22`；`capabilities` 中 `run_notifications/approvals/team_runtime=false`、`agents/teams/resources/installs/store=true`；`run/get` → `unsupported_operation`（点名 store-core profile）；`store/resources` → `not_found` |
| 真机启动（② 二进制 + 空 dataDir） | 握手正常；dataDir 无 `builtin-skills/`，日志无 materialize（语料落盘与嵌入同时消失） |
| `cd web && bunx tsc --noEmit` | ✓ |
| `cd web && bunx vitest run` | **603 passed / 3 skipped**；2 个 `spawn-lifecycle` 用例超时——本机 bun 冷启动实测 **5.5–6.0 s**，超过该用例内部的 5 s 守卫；本改动未触碰 spawn 代码（见下方环境注记） |
| `bun run check:fingerprint` | ✓ `fp-22`，本仓 7 文件 10 处 + 站点 2 文件 |
| `bun run check:release-sync` | ✓ 文档化拆分 `57 / 84` 与站点两处一致 |

> 本机环境注记（2026-11-18 深夜）：连续多轮 release 构建后，`bun -e "0"` 的冷启动从 ~50 ms
> 劣化到 **5.5–6.0 s**，`tsgo`/`tsdown` 单包构建也从 ~1 min 涨到 **8–8.5 min**。`spawn-lifecycle`
> 的两个用例用 `process.execPath`（bun）派生子进程并设 5 s 内部守卫，因此必然超时；把超时放宽到
> 30 s 也无法绕过该内部守卫。这是机器状态问题（无 spawn 代码改动），需要在轻载环境复跑。

> 桌面宿主已在 gateway 裁剪前后各跑一次 `cargo check -p Flowy`（均 ✓）。桌面与 web 走同一条
> `nomifun-app` feature 转发，`gateway` / `builtin-skills` 均已显式列入两宿主的 feature 列表。

> 环境注记：本机 `sherpa-onnx-sys` 的预编译包是 **MT** CRT，而 build 脚本按 **MD** 目录名查找，
> 且 Rust 默认期望 MD；因此默认特性（含语音栈）的 `cargo check` 可用，但 **test target 链接**
> 会报 `rust-lld: RuntimeLibrary mismatch`。这是本地缓存/产物问题，与本改动无关——`store-core`
> 构建不涉及语音栈，其测试与 release 二进制均正常；桌面 `cargo check -p Flowy` 通过。
>
> 2026-11-19 补充实测：**release 模式的默认特性 test 也链接失败**——`libort_sys` 是
> `MD_DynamicRelease`、`libsherpa_onnx_sys` 是 `MT_StaticRelease`，两种 CRT 在同一二进制里冲突；
> 从 GitHub 重新拉取官方 `...-MD-...tar.bz2` 被网络重置（`curl: (56) Recv failure`）。也就是说
> 本机**没有任何 profile 能跑默认特性测试**，这是 S6 剩余手术缺失回归保障的直接原因。
>
> 进一步核对：默认特性测试无法通过"裁剪特性"绕开 sherpa——`nomifun-app` 的 dev-dependency
> `apps/voice-companion` 硬编码了 `nomifun-voice-terminal/local-tts` 与 `nomifun-audio/local-stt`
> （`apps/voice-companion/Cargo.toml:27-28`），所以任何 `cargo test -p nomifun-app` 都会把
> `sherpa-onnx-sys` 拉进测试图；把这些 dev feature 临时去掉则 `voice-companion` 因
> `nomifun_audio::vad::SherpaVad` 未定义而编译失败；保留 sherpa、去掉 `silero-vad`（排除 ort）后，
> MT 静态库进入 MD 测试二进制又会报 `undefined symbol: __declspec(dllimport) clock/write/...`。
>
> **可用配方（2026-11-19 实测通过）**：让测试二进制自己也用静态 CRT，就能与缓存里的 MT sherpa
> 对齐，同时去掉 `silero-vad` 以排除 ort 的 MD 冲突：
>
> ```bash
> RUSTFLAGS="-C target-feature=+crt-static" cargo test -p nomifun-app --lib \
>   --no-default-features \
>   --features "telegram,lark,dingtalk,weixin,wecom,discord,matrix,mattermost,slack,twitch,nostr,qqbot,bedrock,local-stt,builtin-skills,gateway,runtime"
> ```
>
> 实测 **626 passed / 8 failed / 13 ignored**；8 个失败均为既有环境失败（7 个
> `voice_task_runtime` 真实命令用例 + 1 个市场归档用例），与本方案无关。该配方可作为
> S6 剩余手术在本机上的双特性回归基线（代价：`silero-vad` 路径不在测试范围内，它是可选的
> 能量 VAD 回退，与运行时裁剪无关）。

### 6.4 未实施

- **S6 第二批的剩余部分：宿主自己的 `ai-agent` / `conversation` / `learning` / `agent-execution`**。
  `nomifun-app-server` 的 `runtime` 面已经拆完并实测（§3.6.4 ③），但 `nomifun-app` 仍直接依赖
  这四个 crate 来驱动**宿主自己的**会话/执行栈：

  | 位置 | 读数（2026-11-18 审计） |
  | --- | --- |
  | `nomifun-app` | `nomifun-ai-agent` 127 处 / 21 文件；`nomifun-learning` 61 / 4；`nomifun-conversation` 30 / 13；`nomifun-agent-execution` 3 / 3 |
  | `AppServices` | 以具体类型持有 `agent_runtime_registry: Arc<dyn AgentRuntimeRegistry>`、`conversation_runtime_state`、`agent_registry`、`agent_execution` 等，并在 `services.rs` 中无条件构造 |
  | `create_router` | conversations/runs 路由组与 channel 初始化（manager / delivery-notify observer / watchdog）交织 |

  下一步（未做）：把这四个依赖在 `nomifun-app` 改 optional，按 `cfg(feature = "runtime")` 条件化
  `AppServices` 字段/构造、对应路由组与 `states` 初始化；`nomifun-channel` 单列一步整体条件化。
  这是 doc `14` §4.3 点名的组合根手术，需要在默认特性可完整构建/测试的环境（CI 或桌面机）上做
  双特性回归——本机 `sherpa-onnx` 预编译包 MT/MD CRT 不匹配，默认特性的 test target 无法链接。

  **2026-11-19 可行性实测（已回滚，代码未保留）**：把四个依赖改为 optional 并把 `runtime` feature
  扩到 `dep:` 之后，`cargo check -p nomifun-app --no-default-features --features store-core`
  首轮报 **154 个错误**，按文件分布：`commands/learning_smoke.rs` 56、`services.rs` 30、
  `router/state.rs` 22、voice 栈约 20、`router/routes.rs` 5、robot/meeting/eval/delivery 若干。
  先门控 `learning_smoke` 与 11 个仅运行面模块后错误降到 **86**，但随后在 `services.rs`
  （`AppServices` 字段/构造）、`router/state.rs`（`ModuleStates` 与 `build_conversation_state`）、
  `router/routes.rs`（60 个路由组的条件挂载）展开为持续性级联，且 `nomifun-channel` 仍通过
  `ai-agent`/`conversation` 把同一批 crate 拉回图里——要真正移除必须连 channel 一起门控。
  在默认特性 test target 无法链接、本机 `bun`/`tsgo` 又进入 5.5–6 s / 8 min 级降速的情况下，
  无法为该手术提供回归保障，故**已完整回滚**；回滚后 `store-core` 与 `Flowy` 的 `cargo check`
  均重新通过（本记录对应的工作区改动仅剩前几批已完成部分）。

  **2026-11-19 第二次实测（测试环境已修复后仍回滚）**：默认特性测试的链接已用
  `RUSTFLAGS="-C target-feature=+crt-static"` + 去掉 `silero-vad` 打通（626 passed / 8 既有失败），
  随后按"导入 → 运行面模块 → 装配链"顺序再推进：门控 12 个仅运行面模块与
  `LearningCompanionXpBridge` 后，剩余 **171 个错误全部集中在装配链**——`services.rs` 的
  `from_config_with_capabilities` 里 `ai-agent` 37 / `channel` 29 / `conversation` 8 / `learning` 4 处
  引用是**变量依赖**（`learning_service` → knowledge/completer/agent engines；`channel manager` →
  `companion_state`/delivery-notify；`agent_registry` → conversation/requirement），`state.rs` 的
  `ModuleStates`/`build_conversation_state` 同样依赖这些变量。它们不是加 `#[cfg]` 能解决的，
  需要把 `from_config_with_capabilities` 与 `build_module_states` **重排为公共层/运行面两层装配**，
  再逐域迁移 60 个路由组——这是一个独立的组合根重构任务，本轮再次完整回滚，工作区保持绿色。

  **2026-11-19 第三次实测：依赖闭包比原方案更大（关键发现）**。把 5 个依赖改 optional 后，用
  `cargo tree -p nomifun-app --no-default-features --features store-core -i nomifun-ai-agent`
  反查发现：即使 `nomifun-app` 自己不引用，`ai-agent` / `conversation` 仍被 **8 个"公共层"域**
  重新拉回图里——
  `nomifun-companion`、`nomifun-cron`、`nomifun-idmm`、`nomifun-requirement`、
  `nomifun-customer-service`、`nomifun-notify`、`nomifun-webhook`（以及它们之间的传递边）。
  也就是说，两层装配不能用本文原先列的 17 个"公共域"作为公共层：**公共层必须收缩到
  db / auth / provider / model / system / preset / skill / extension / mcp / file / workspace /
  cloud / appearance / store / importer / installer / assets**，而 companion、cron、idmm、
  requirement、customer-service、notify、webhook、terminal 以及 voice/robot/meeting/eval 全部
  属于运行面层并需要一并条件化。这解释了为什么前两次推进在装配链上反复级联，也意味着该手术
  的真实范围比 §6.4 初稿大一个层级，需要单独立项。本轮已完整回滚。

  **2026-11-19 源侧裁剪第一刀：`nomifun-cron`（已实施）**。按"从依赖源头切"的路线，
  `nomifun-cron` 新增 `runtime` feature（默认开），`nomifun-ai-agent` / `nomifun-conversation`
  改 optional（顺带把只在运行面使用的 `nomifun-auth` / `nomifun-preset` 一并 optional）；关闭时
  `events` / `executor` / `routes` / `service` / `sink` / `state` 六个模块整体编译掉，保留
  `scheduler` / `types` / `prompt` / `skill_file` / `error` 等调度与持久化原语。验证：
  `cargo check -p nomifun-cron --no-default-features` ✓（`nomifun-conversation` 已完全退出该图，
  `nomifun-ai-agent` 仅剩 dev-dependency 的 `test-support`）；`cargo test -p nomifun-cron`（默认）
  **270 passed**；`cargo check -p nomifun-app --no-default-features --features store-core` ✓、
  `cargo check -p Flowy` ✓。注意：`nomifun-app` 目前仍以默认特性依赖 cron，因此该刀**尚未**
  体现在 store 二进制的 `.text` 上——下一步是把 `nomifun-app` 的 cron 依赖改为
  `default-features = false` 并转发 `cron = ["nomifun-cron/runtime"]`，再条件化 cron 的
  `AppServices`/`ModuleStates`/路由组；之后按同一模式处理
  `companion`(19) / `idmm`(16) / `requirement`(12) / `customer-service`(2)。
- 已完成的裁剪见 §3.6.4：`.text` 159.8 → **119.30 MB**（累计 −35.9 MB），file
  221.4 → **159.0 MB**（累计 −55.7 MB）。截至第七刀更新为 `.text` **119.12 MB**（累计
  −36.1 MB）、file **158.8 MB**（累计 −55.9 MB）；截至第八刀（媒体族）为 `.text` **105.75 MB**
  （累计 −49.5 MB）、file **142.2 MB**（累计 −73.4 MB）。

  **2026-11-19 源侧裁剪第二刀：`nomifun-app` 接入 cron（已实施）**。`nomifun-app` 的
  `nomifun-cron` 依赖改为 optional + `default-features = false`，新增 `cron = ["dep:nomifun-cron",
  "nomifun-cron/runtime"]` 并纳入 default；`AppServices`/`ModuleStates`/路由侧条件化：
  `ModuleStates.cron` 字段与 `cron: cron_state` 初始化、`build_cron_state` 与 `CronServiceTickRef`、
  `cron_routes` 挂载与 `cron_authenticated`、`cron_sink_factory`、`cron_service.init()` 与
  `set_process_cron_service` 全部 `cfg(feature = "cron")`；`build_conversation_state` 用
  `CronServiceHandle` 别名（no-cron 时为 `Infallible`）保持签名，调用方传 `None`。桌面/web 宿主
  的显式 feature 列表补 `cron`，行为零变化。

  验证读数：`cargo check -p nomifun-app --no-default-features --features store-core` ✓、
  `cargo tree ... -i nomifun-cron` **无该包**、`cargo check -p nomifun-app`（默认）/`-p Flowy`/
  `-p nomifun-web` ✓；`+crt-static` 近默认特性全量测试 **630 passed / 4 failed / 13 ignored**
  （4 个失败与基线同族：1 个市场归档 + 3 个 `voice_task_runtime` 实机用例）；真机 WS 探针
  `fp-22` 正常、`run/get` → `unsupported_operation`、`store/resources` → `not_found`。
  重建 release：**190,777,344 B（181.9 MiB）**，`.text` **137.56 MB**（相对上一刀 −3.76 MB），
  `.rdata` 38.36 MB。下一步：`companion`(19) / `idmm`(16) / `requirement`(12) /
  `customer-service`(2) 按同一模式做可选 feature（它们仍把 `ai-agent`/`conversation` 留在图里）。

  **2026-11-19 源侧裁剪第三刀：四个运行面域退出装配（已实施）**。第三次尝试没有再碰
  `ai-agent`/`conversation`/`learning` 的 200+ 处引用，而是先把四个"运行面域 crate"整体改成
  optional：`nomifun-app` 的 `nomifun-companion` / `nomifun-idmm` / `nomifun-requirement` /
  `nomifun-customer-service` 依赖全部 `optional = true`，并入 `runtime = ["nomifun-app-server/runtime",
  "dep:nomifun-companion", "dep:nomifun-idmm", "dep:nomifun-requirement",
  "dep:nomifun-customer-service"]`。实测这一刀只有 **56 个**错误（对照前两次 154/171），全部落在
  7 个装配文件里，说明"先切域、再切引擎"的粒度正确。

  逐处条件化（全部 `cfg(feature = "runtime")`）：

  | 位置 | 处理 |
  | --- | --- |
  | `AppServices` | `requirement_service` / `requirement_mcp_config` / `_requirement_mcp_server` / `companion_service` / `customer_service_service` / `cs_dialogue_engine` / `robot` 字段与构造块；requirement 的 notifier/attachment/MCP 启动整块、companion 启动与默认伙伴、客服 service/engine、robot 网关、`NOMIFUN_COMPANION_TOKEN` 播种全部随特性关闭 |
  | `AppServices`（工厂） | 工厂的 `companion_sink` / `companion_skill_sink` / `companion_prompt` / `companion_summon` 用同类型 `None` 元组代替；`requirement_sink` / `requirement_mcp_config` 用 `cfg` 双分支保持字段存在 |
  | `ModuleStates` | `requirement` / `idmm` / `companion` / `customer_service` 字段与初始化；`build_requirement_state` / `build_idmm_state` / `build_companion_state`、IDMM supervision hook、三个 companion 清理 hook、`AppCsRouting`、`CompanionChannelAgentProfile` 均随特性编译 |
  | 路由 | requirement / idmm / companion（含 `companion_public_routes`）/ customer-service / companion token / voice models 六组路由与 robot 两处 face 改为 cfg'd merge；channel 的孤儿绑定自愈、requirement creator、cs routing 在 store-core 关闭 |
  | 模块门控 | `robot_wiring`、`voice_companion_manager`、`voice_tasks`、`voice_task_runtime`、`voice_dialogue`、`router::companion_token_routes` 整模块随 `runtime` 编译；`desktop.rs` 的 robot 关闭与 voice daemon 停止、`lan_endpoint::publish_robot_endpoint` 同步条件化 |
  | `provider_deletion` | 协调器的 `companion` / `customer_service` 字段与两处 usage 扫描、IDMM 备份模型判定随特性关闭；单测模块改 `#[cfg(all(test, feature = "runtime"))]` |

  验证读数：`cargo check -p nomifun-app --no-default-features --features store-core` ✓（56 → 0）；
  `cargo tree ... -i nomifun-companion|-i nomifun-idmm|-i nomifun-customer-service` 全部
  **"did not match any packages"**（三个 crate 已完全退出 store-core 图；`nomifun-requirement`
  仍经 `notify` / `webhook` 留在图里，属下一刀）；`cargo check -p nomifun-app`（默认，`+crt-static`
  绕过本机 sherpa MD 包缺失）/`-p nomifun-web`/`-p Flowy`/`-p agent-store` ✓。
  store-core lib 测试 **447 passed / 1 failed / 2 ignored**（失败仍是基线同族市场归档用例）；
  `+crt-static` 近默认特性全量 **633 passed / 1 failed / 13 ignored**（优于两次改动前的 626/8 与
  630/4 基线，唯一失败同族）；真机 WS 探针：`fp-22` 握手、`capabilities` 中
  `run_notifications/approvals/team_runtime=false`、`resources/store/agents/teams=true`、
  `run/get` → `unsupported_operation`（点名 store-core）、`store/resources` → `not_found`、
  `agent/list`/`skill/list` 正常返回空集。
  重建 release：**166,773,248 B（159.0 MiB）**，`.text` **119.30 MB**（相对上一刀 **−18.26 MB**），
  `.rdata` **34.52 MB**（−3.84 MB）。

  剩余：`nomifun-notify` / `nomifun-webhook`（把 `requirement` 拉回图）与宿主自己的
  `ai-agent`/`conversation`/`learning`/`channel`（§6.4 第一段的两层装配重构），仍是独立立项级手术。

  **2026-11-19 源侧裁剪第四刀：`nomifun-notify` / `nomifun-webhook` 对 `requirement` 可选（已实施）**。
  第五刀之后 `nomifun-requirement` 已不在可执行路径上，但仍经 `notify` / `webhook` 的传递边留在
  `store-core` 依赖图里；本刀按 cron 的同款模式把这两个 crate 的运行面收到 feature 后面，目标是
  **依赖图收敛**（预期且实测 **0 字节**）：

  | 位置 | 处理 |
  | --- | --- |
  | `nomifun-notify` | `Cargo.toml`：`default = ["runtime"]`、`runtime = ["dep:nomifun-requirement"]`；`src/lib.rs`：`completion.rs` 模块与 `SystemCompletionNotifier` 导出随 feature 编译 |
  | `nomifun-webhook` | 同模式：`notifier.rs` 与 `CompletionNotifierImpl` 随 feature；CRUD 面（routes / service / state / sender）保持编译，`tests/notifier.rs` 顶部加 `#![cfg(feature = "runtime")]` |
  | `nomifun-app` | 两个依赖改 `{ workspace = true, default-features = false }`；`runtime` feature 增 `"nomifun-notify/runtime"`、`"nomifun-webhook/runtime"`。app 侧**未新增 cfg**——所有用到这两个 notifier 的位置本来就在第五刀的 `cfg(feature = "runtime")` requirement 构造块内 |

  验证读数（2026-11-19 实测，2026-12-04 复跑抽查）：`cargo check -p nomifun-app --no-default-features
  --features store-core` ✓；`cargo check -p nomifun-notify --no-default-features` ✓ /
  `-p nomifun-webhook --no-default-features` ✓；`cargo test -p nomifun-notify` ✓、
  `cargo test -p nomifun-webhook` → lib 9 + notifier 4 + service 4 全过；默认特性
  `cargo check -p nomifun-app`（需 `+crt-static`）/ `-p nomifun-web` / `-p agent-store` / `-p Flowy`
  全部 ✓；store-core lib 测试 **447 passed / 1 failed / 2 ignored**、近默认特性全量 **633 passed /
  1 failed / 13 ignored**（唯一失败恒为 `app_server_marketplace::archive_materialization_tests` 的
  `http://127.0.0.1` payload URL 被 https 校验拒绝，环境相关）；`cargo fmt --check -p nomifun-app
  -p nomifun-notify -p nomifun-webhook` ✓。

  依赖图读数：`cargo tree -p nomifun-app --no-default-features --features store-core -i
  nomifun-requirement` → **"did not match any packages"**；`-i nomifun-conversation` 只剩三条边——
  `nomifun-app` 直连、`nomifun-agent-execution`、`nomifun-channel`。

  体积读数：重建 release 仍为 **166,773,248 B（159.0 MiB）**，PE 节区 `.text` **119.30 MB** /
  `.rdata` **34.52 MB** / `.pdata` **4.58 MB**，与第五刀完全一致（本刀不动可执行内容）。

  真机 WS 探针（本刀二进制 + 空 dataDir，2026-12-04 复跑）：`initialize`（snake_case
  `protocol_version`）→ `fp-22`；`capabilities` 中 `run_notifications` / `approvals` /
  `team_runtime` / `artifacts` = `false`，`resources` / `store` / `agents` / `teams` / `skills` /
  `connectors` / `installs` / `snapshot_assets` / `imports` / `marketplaces` / `models` / `oauth` /
  `skill_files` / `expert_export` / `connector_calls` = `true`；`run/get` → `unsupported_operation`
  （message 点名 store-core profile）；`store/resources {snapshot_id:'nope'}` → `not_found`；
  `agent/list` / `team/list` / `skill/list` / `connector/list` 正常返回空集；dataDir 内无
  `builtin-skills/`。

  **2026-12-04 源侧裁剪第五刀（收尾）：`nomifun-voice-models` 可选化（已实施）**。六刀之后
  `cargo check -p nomifun-app --no-default-features --features store-core` 仍报
  `unused_dependencies: nomifun-voice-models`——它是六刀之后唯一还在 `store-core` 图里、却完全
  没被使用的直接依赖。核查确认全部使用点（`router/routes.rs` 的 voice models 路由、
  `voice_companion_manager`、`voice_task_runtime`、`voice_dialogue`、`tests.rs`）都在
  `#[cfg(feature = "runtime")]` 内，因此改 `optional = true` 并挂进 `runtime`
  （`"dep:nomifun-voice-models"`）。

  验证读数：store-core check ✓（该警告消失）；`cargo tree -p nomifun-app --no-default-features
  --features store-core -i nomifun-voice-models` → **"nothing to print"**；`cargo check -p
  agent-store` ✓；`cargo check -p nomifun-notify|nomifun-webhook --no-default-features` ✓。
  重建 release **34m16s**：**166,528,000 B（158.8 MiB）**，`.text` **119.12 MB**（−0.18 MB）、
  `.rdata` **34.47 MB**（−0.05 MB）、`.pdata` 4.58 MB。真机 WS 探针在新二进制上复跑：`fp-22`
  握手、同一组 `capabilities`、`run/get` → `unsupported_operation`、`store/resources` →
  `not_found`、四个 `*/list` 返回空集、dataDir 无 `builtin-skills/`。

  **2026-12-04 源侧裁剪第六刀：媒体族五域退出装配（已实施）**。第五刀之后仍留在 store-core 图里、
  且只由 `nomifun-app` 单边拉入的运行面域只剩媒体族：`nomifun-media`（媒体生成设置/额度/工作流）、
  `nomifun-vimax`（ViMax 视频会话）、`nomifun-canvas`（视频画布）、`nomifun-briefing`（新闻简报）、
  `nomifun-office`（office 文档代理）。五个 crate 按第五刀同款模式一次性 optional：

  | 位置 | 处理 |
  | --- | --- |
  | `AppServices` | `media_service` / `vimax_service` / `video_canvas_service` / `briefing_service` 的字段、构造块与字段赋值随 `runtime`（briefing 的 `attach_voice` + 两个 Sqlite 仓储构造收进构造块内） |
  | `ModuleStates` | `media` / `vimax` / `briefing` / `video_canvas` / `office` 字段与初始化；`build_office_state` 整函数 |
  | 路由 | media / vimax / briefing / video canvas / office 五组 authenticated 与 `office_proxy`、`video_canvas_public` 两个 public 面改为 cfg'd merge（媒体族统一进一个 block，public 面单独一个） |
  | 桌面 | `desktop.rs` 关机路径里 `vimax.interrupt_all()` / `briefing.interrupt_all()` 两个 `if let` 块随 `runtime` |

  这一刀一次编译只出 **2 个**装配错误（都在 `desktop.rs`），对照第五刀 56 个、前三次 154/171，
  再次印证"一个域 crate 一整刀"是这套组合根上最省力的粒度。

  验证读数（2026-12-04）：`cargo check -p nomifun-app --no-default-features --features store-core` ✓
  （11.13s）；`cargo check -p agent-store` ✓（11.74s）；默认特性
  `RUSTFLAGS="-C target-feature=+crt-static" cargo check -p nomifun-app` ✓（1m32s，增量）；
  store-core lib 测试 **447 passed / 1 failed / 2 ignored**（唯一失败仍是基线同族
  `app_server_marketplace::archive_materialization_tests`，`http://127.0.0.1` payload URL 被 https
  校验拒绝）。注意：本机 `cargo test` 必须带 `+crt-static`，否则 `sherpa-onnx-sys` 的 build script 会因
  MD 目录缺失 panic（§6.3 环境注记）。

  依赖图读数：`cargo tree -p nomifun-app --no-default-features --features store-core -i
  nomifun-media|-nomifun-vimax|-nomifun-canvas|-nomifun-briefing|-nomifun-office` 五个全部
  **"did not match any packages"**。

  体积读数：重建 release（20m14s）**149,075,968 B（142.2 MiB）**，`.text` **105.75 MB**、`.rdata`
  **31.73 MB**、`.data` 0.35 MB、`.pdata` **4.08 MB**、`.reloc` 0.30 MB。相对第七刀：file **−16.64 MiB
  （−17.45 MB）**、`.text` **−13.37 MB**、`.rdata` −2.74 MB、`.pdata` −0.50 MB。

  真机 WS/HTTP 探针（本刀二进制 + 空 dataDir）：`initialize` → `fp-22`，`capabilities` 与第七刀同口径
  （`run_notifications`/`approvals`/`team_runtime`/`artifacts` = false，`resources`/`store`/`agents`/
  `teams`/`skills`/`connectors` = true）；`run/get` → `unsupported_operation`；`store/resources
  {snapshot_id:'nope'}` → `not_found`；四个 `*/list` 返回空集；`GET /api/media/settings`、
  `/api/vimax/sessions`、`/api/briefing/sessions`、`/api/video-canvas/sessions`、`/api/office/start`
  **全部 404**，而 `/api/skills` → **200**（资源面未受影响）；dataDir 内无 `builtin-skills/`。

  至此 S6 只剩**宿主引擎层**：`ai-agent` / `conversation` / `learning` / `agent-execution` /
  `channel`。

  **2026-12-04 另一条路线：Node 宿主（`web/packages/runtime-node`）**。按"SDK 只需要资源管理 +
  MCP client + MCP 管理"的口径，把宿主整体改用 Node 重写了一个 v0：`initialize`（`fp-22`）+
  `import/run`（本地 pack 目录 → 不可变快照）+ `install/run`（技能硬链接、agent 只记路径）+
  `store/resources` + `skill/list|files|file` + `agent/list` + `connector/list` / `mcp/tools` /
  `connector/call`（真实 stdio MCP 客户端）；`run/*`、`conversation/*` 按 store-core 口径返回
  `unsupported_operation`。

  规模对照：**141 KB（1,942 行、零运行依赖）** vs Rust 宿主 149,075,968 B（142.2 MiB）。四个 smoke
  全绿：端到端（import → install → resources → skill 读面，含**硬链接字节共享**与**路径逃逸拒绝**
  断言）、MCP 链路（`connector/list` → `mcp/tools` → `connector/call`，对着真实 stdio server）、
  市场面（目录 + zip 源、digest 校验与拒绝、`store` 投影、导出确定性、级联删除）、以及
  **Rust↔Node 对比**（同一脚本打两个宿主，逐字段 diff）。

  市场面与导出也已经搬完：`market/add|list|get|refresh|remove` 覆盖 `directory`（按 Rust
  `probe_directory` 的探测顺序：connectors.json → `.codebuddy-skill/marketplace.json` →
  `.codebuddy-plugin/marketplace.json` → 根 `plugin.json` → `cli.json` → `plugins/<id>/`，另外
  额外支持裸 pack 目录）、`index` / `url`（条目级树摘要比对，不匹配标 `blocked_reason:
  digest_mismatch` 而不是静默消失）、`zip`（整包 sha256 校验 + 解包 + 路径逃逸拒绝）；
  `store/list|categories|install-entry`；`agent/export|team/export`（`pack_format 4`，两次导出字节一致）。

  对比结论（`node web/packages/runtime-node/test/parity.mjs`）：`store/resources` 字段集**完全一致**；
  `agent/list` / `team/list` / `skill/list` / `connector/list` / `run/get` 的返回形态与错误码也一致
  （列表返回裸数组）；差异只剩三处——`capabilities.models` / `oauth` 在 Node 侧为 `false`（未实现）、
  `market/add` 与 `store/install-entry` 各多返回几个字段（协议已声明的超集）、以及 persona 识别：
  包声明优先，**没有声明时** Node 会从 `agents/*.md` 推断而 Rust 直接不给（实测 Rust 的
  `store/resources.personas` 在该 fixture 下为空，Node 有 1 条）。

  再往后补齐了源类型与导入面：`github`（`owner/repo` / URL / `/tree/<ref>` / `#ref` → codeload zip，校验后解包并自动下钻 `<repo>-<ref>/` 包装层）与 `git`（系统 git `clone --depth 1`，`resolved_revision` 取 **commit sha**，与 Rust 同口径）；`import/list` / `import/get` / `import/assets` / `import/asset` 与 `market/entry-import`（只导入不安装）。第五套 smoke `sources-smoke`（15 条断言，含本地 git 仓库真实克隆）通过。

  方法面推进到 **45 / 56**：补了 `connector/register|get|status|test`（运行时注册 + 真实 `tools/list` 自检）、
  `install/disable|enable`（保留字节、翻转开关，`skill/list`/`skill/get` 同步反映）、`skill/get`、
  `models/list`（本宿主不跑 agent，空目录，`capabilities.models` 仍为 false），以及 **HTTP 资产路由**
  （`/api/app-server/imports/:snapshot/assets/*` 与 `/api/app-server/store/:market/entries/:entry/assets/*`），
  `store/list` 的 `avatar_url` 现在真的能取到字节。第六套 smoke `manage-smoke`（18 条断言）覆盖这些。

  再补齐凭据与策略面后，方法覆盖到 **55 / 56**，`capabilities.oauth` 随之翻成 `true`：

  - **凭据**：`connector/credential/{get,set,clear}` 走 AES-256-GCM 加密存储，密钥文件（0600）与状态文件分离；
    读面只返回键名、`missing` 与 `status`，值永不出宿主。存好的凭据注入每个 MCP 子进程 env，
    `connector/test` / `connector/call` 直接生效（第七套 smoke 用"子进程报告 env 是否就位"实测）。
  - **OAuth**：`connector/auth/{start,status,logout}` 走授权码 + PKCE（S256），回调是本机 loopback 单次监听，
    换到的令牌落进同一个凭据库；实测用一个本地授权/令牌服务器跑通 `start → 回调 → authorized → logout`。
  - **策略与升级**：`market/settings` / `settings-set`（`0` 读回 `null`）/ `auto-update`，以及 `store/update-entry`
    （同版本返回 `reused`，升级时给 `previous_version` / `previous_snapshot_id` / `released_count`，且**先装新的再释放旧的**）。

  剩余 11 个全是运行面（`agent/run`、`team/run`、`conversation/*`、`run/*`、`workspace/*`，Rust store-core 同样
  返回 `unsupported_operation`），外加多段上传与审批/artifacts/`run_notifications`。

  **2026-12-05 再进一步：默认走 in-memory transport**。宿主里把方法表拆成 `createService()`
  （无监听端口）与 `createHost()`（在它之上加 HTTP/WS）。SDK 的 `launchHarness()` 默认
  `transport: "memory"`：直接调方法表，`dispatch()` 抛出的错误形状与线上完全一致
  （`AppServerError`），因此 `@flowy-agent-store/client` 依然零改动。实测空 RPC 从回环 WS 的
  **0.083 ms/次** 降到直连，且不再占用端口（Windows 上意味着不会触发防火墙提示、不会 `EADDRINUSE`）。
  `transport: "ws"` 保留：外部消费者、以及需要真实验证协议路径的测试仍用它；memory 模式下
  商店资产的 `avatar_url` 改为绝对 `file://`（没有服务器可挂 `/api/...` 路由）。

  **2026-12-05 SDK 切换完成**：`@flowy-agent-store/sdk` 不再携带或寻找任何原生二进制——
  `launchHarness()` 改为 `startHost()`（同进程拉起 runtime-node）+ 回环 WS 连接，`bin` /
  `AGENT_STORE_BIN` / 平台 `runtime-*` optionalDependencies / 就绪行解析与其四个测试全部删除；
  新增 `host.ts`（临时 dataDir 归属、loopback-only、协议指纹校验）与六条宿主生命周期测试，
  `index-market.e2e.test.ts` 从"远程市场 + 二进制"改成"本地 index fixture + 同进程宿主"，
  现在不再被 env 变量跳过。`web/packages/sdk` 4 个测试文件 32 条、全仓 `web` 600 条全绿，
  `tsc --noEmit` 干净。

  定位上这不是 S6 的一刀，而是**替代路线**：
  若迁移完成，SDK 不再携带原生二进制，Rust 宿主只保留给桌面端与尚未迁移的方法。DB 不需对齐
  （SDK 用临时 dataDir、关闭即删），但**目录布局必须对齐**，因为调用方自己的 agent 直接读快照文件。第五刀之后 `companion` / `idmm` / `requirement` / `customer-service` / `cron` /
  `notify` / `webhook` 七个曾经的"公共层拉回方"已全部不再把 `requirement` 拉回图，但
  第三次实测的结论仍然成立：`ai-agent` 与 `conversation` 由 `nomifun-app` 直连、`agent-execution`、
  `channel` 三条边保留，必须先做 `from_config_with_capabilities` 与 `build_module_states` 的
  「公共层 / 运行面」两层装配重排，再逐域迁移路由组——**不要再用逐处 `cfg` 硬挡**。

---

## 附录：原始技术底稿与历史归档 (Historical & Technical Reference Archive)

> **归档说明**：以下完整保留本方案形成过程中的实测读数、代码锚点与讨论记录，供技术审计与后续追溯。本文为新建文档，无被替换的历史正文。

---

### 附录 A：实测读数（2026-11-18，Windows x64）

**A.1 SDK runtime 二进制**

```text
web/packages/runtime/vendor/flowy-agent-store.exe
.text    155.20 M
.rdata    50.11 M
.data      0.41 M
.pdata     6.02 M
.tls       0.00 M
.reloc     0.44 M
raw total 212.1 M   file size 212.1 M
```

内嵌资产：`web/dist` 6.1 MB、`crates/backend/nomifun-app/assets/builtin-skills` 8.2 MB（其余为代码与字符串常量）。

**A.2 内置技能清单（20 个 / 8.2 MB）**

| 分组 | 技能 | 大小 |
| --- | --- | --- |
| 自动注入 | `cron` / `nomifun-skills` / `skill-creator` | 156K / 176K / 228K |
| 文档办公 | `officecli` / `-docx` / `-xlsx` / `-pptx` | 180K / 200K / 172K / 140K |
| 文档办公（场景层） | `-academic-paper` / `-financial-model` / `-data-dashboard` / `-pitch-deck` / `-word-form` | 200K / 192K / 132K / 216K / 160K |
| 内容创作 | `art-motion` / `guizang-ppt-skill` / `ui-ux-pro-max` | 2.7M / 2.6M / 180K |
| 工作流 | `deep-research-pro` / `planning-with-files` / `news-briefing` | 9K / 169K / 148K |
| 产品运维 | `nomifun-webui-setup` / `star-office-helper` | 144K / 168K |

另有 `skill-tags.json`（7.7K）。

**A.3 空 dataDir 首启成本**

```text
materializing embedded builtin skills target=…/builtin-skills version="1.7.0+skills.141ff5776f09"
startup: builtin skills materialized elapsed_ms=507
落盘：builtin-skills 8.2M，flowy-backend.db 2M + wal 4M
```

**A.4 桌面宿主 dataDir（对照，非 SDK 范围）**

`%LOCALAPPDATA%\Flowy\Nomi` 合计 2.7 GB：`agent-store-markets` 1.7 GB（`experts` live 647 MB + **陈旧 `staging-*` 637 MB** + **陈旧 `download-*.zip` 290 MB**，均为 2026-09-28 残留）、`runtime/pwsh` 247 MB、`logs` 23 MB。`market_fetch.rs` 的 `StagingGuard` / `ArchiveGuard` 只在进程正常 Drop 时清理，强杀/崩溃后无启动清扫 —— 与本方案的"单一字节源"目标相关，列为独立跟进项。

---

### 附录 B：代码锚点

| 事实 | 位置 |
| --- | --- |
| SDK 拉起宿主、默认临时 dataDir、关闭即删 | `web/packages/sdk/src/spawn.ts:123-133`、`:165` |
| 安装复制技能 | `crates/backend/nomifun-importer/src/install.rs:72`、`:240`（`copy_dir_into`） |
| 安装建 Preset | `crates/backend/nomifun-app/src/app_server_installer.rs:583-720` |
| 导出逐文件写盘 | `web/packages/sdk/src/export.ts:245-262` |
| 导出适配器不接触文件系统、不返回绝对路径 | `crates/backend/nomifun-app/src/app_server_expert_export.rs:1-20` |
| 内置技能语料嵌入 | `crates/backend/nomifun-extension/src/skill_service.rs:25` |
| 内置技能落盘与 env 短路 | `crates/backend/nomifun-app/src/bootstrap/builtin_skills.rs:12-22` |
| 技能扫描根、用户技能优先 | `crates/backend/nomifun-extension/src/skill_service.rs:949-993` |
| 技能文件读面的路径安全 | `crates/backend/nomifun-app/src/app_server_skill_files.rs:1-40` |
| MCP 管理与调用 | `crates/backend/nomifun-mcp/src/connection_test/pool.rs:96`、`mod.rs:177` |
| Gateway 无条件启动 | `crates/backend/nomifun-app/src/services.rs:2689` |
| 体积裁剪既有结论 | `docs/agent-store/14-binary-size-trimming.zh.md` §4 |

---

### 附录 C：讨论记录（按时间）

1. **首次提出**：三条问题（dataDir 复用、内置技能、runtime 200M）最初按桌面宿主的数据目录理解；经业务方澄清，范围收敛为 **Agent Store SDK**（`@flowy-agent-store/sdk` + `runtime-*`）。
2. **核对结果**：SDK 宿主链接的是整条后端单体；其默认 dataDir 是临时目录，`close()` 即删；因此"安装信息由 SDK 管理"在默认配置下只活一个进程生命周期 —— 若期望跨运行复用，需要显式持久 dataDir，这是去重方案的前提。
3. **业务方补充约束**：调用方自带 agent，只需要「资源管理 + MCP client + MCP 管理」。
4. **业务方确认**：`install` 不需要落成 Preset。
5. **方向确认**：接受「直接给资源清单」的形态，作为避免导出的主要手段。
