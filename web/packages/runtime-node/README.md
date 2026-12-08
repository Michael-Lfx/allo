# `@flowy-agent-store/runtime-node`

The Agent Store SDK host, implemented in Node — same fp-23 wire contract, same
on-disk layout, **no native binary**.

| | Rust host (`flowy-agent-store.exe`) | Node host (this package) |
| --- | --- | --- |
| Ship size | 149,075,968 B（142.2 MiB） | **220 KB**（2,850 行源码，0 依赖） |
| Start-up | spawn 进程 + WS 握手 | 同进程：`createService()` 直连（无端口）或 `createHost()` 起 WS，亦可 `flowy-agent-store-node` CLI |
| Platform | 每个 OS/arch 一个 exe | 一份 JS |

## Why

SDK 调用方只需要「资源管理 + MCP client + MCP 管理」。Rust 侧做到今天（doc `53`
的八刀）是 149 MB，剩下的体积全部来自宿主引擎层（`ai-agent` / `conversation` /
`learning` / `channel`）和它们拉回的 `nomi-*` / AWS SDK 链——而 SDK 永远用不到。

Node 版直接把这一层删掉，而不是在单体上继续做条件编译。

## 已实现（对齐 fp-23）

| 方法 | 说明 |
| --- | --- |
| `initialize` / `initialized` | `fp-23`、`capabilities`（`team_runtime`/`run_notifications`/`approvals`/`artifacts` = false） |
| `import/run` | 从本地 pack 目录导入为不可变快照（含 `expert-pack.json`） |
| `install/run` | 技能按**硬链接**落地（零额外字节），agent 记路径、不建 Preset；返回 `resources` |
| `install/status` / `install/uninstall` | 组件投影与卸载（只清行） |
| `install/disable` / `install/enable` | 保留字节、翻转开关，读面（`skill/list`/`skill/get`）同步反映 |
| `store/resources` | 资源清单：`root` + POSIX 相对路径 + 树摘要 |
| `skill/list` / `skill/get` / `skill/files` / `skill/file` | 目录清单、单实体详情、逐文件 sha256、base64 读面（含路径逃逸拒绝） |
| `models/list` | 本宿主不跑 agent，返回空目录（`capabilities.models` 仍为 false） |
| `agent/list` / `team/list` | 已安装实体投影 |
| `connector/list` / `get` / `register` / `status` / `test` | 连接器注册（持久化到 state）与连通性自检；`list` / `get` 另外从**已安装组件**（`installs[*].connectors`）按 id / name 关联出 `category_id` / `tags`（`fp-23`，关联不到就两个键都不写） |
| `connector/credential` `get`/`set`/`clear` | AES-256-GCM 加密存储；读面只给键名与 `configured`，值永不出宿主；存好的凭据注入 MCP 子进程 env |
| `connector/auth` `start`/`status`/`logout` | OAuth 授权码 + PKCE，回调走本机 loopback 单次监听，令牌落到凭据库 |
| `connector/call` / `mcp/tools` | MCP stdio 客户端：`initialize` → `tools/list` → `tools/call` |
| `market/settings` / `settings-set` / `auto-update` | 扫描策略（本宿主 `sweep_enabled:false`，只记录不执行）与逐市场开关 |
| `store/update-entry` | 升级到市场当前版本；同版本返回 `reused`，并给出 `previous_version`/`released_count` |
| `import/list` / `import/get` / `import/assets` / `import/asset` | 快照清单、组件投影、插件级资产清单与字节读面 |
| `market/add` / `list` / `get` / `refresh` / `remove` / `entry-import` | `directory`（CodeBuddy 五种布局 + 裸 pack 目录）、`index`、`url`、`zip`、`github`、`git` 源 |
| `store/list` / `categories` / `install-entry` | 跨市场投影、复合 id `<marketplace>/<entry>`、从条目安装并返回 `resources` |
| `agent/export` / `team/export` | `pack_format 4` 专家包：persona 原文、skills/assets 按引用、provenance 可当缓存键（两次导出一致） |
| `run/*` · `conversation/*` | 显式 `unsupported_operation`（store-core 口径） |

### 市场源与 digest 校验

| 源 | 行为 |
| --- | --- |
| `directory` | 按 Rust `probe_directory` 的顺序探测：`connectors.json` → `.codebuddy-skill/marketplace.json` → `.codebuddy-plugin/marketplace.json` → 根 `plugin.json` → `cli.json` → `plugins/<id>/` 集合；**额外支持**裸 pack 目录 |
| `index` / `url` | JSON 索引，条目可带 `digest`；逐个条目做树摘要比对，不匹配的条目标 `blocked_reason: digest_mismatch` 而不是静默消失 |
| `zip` | 解包前校验整包 `sha256`（`market/add` 可带 `digest`），解包后按同一套 probe 扫描；条目路径逃逸直接报错 |
| `github` | `owner/repo`、`https://github.com/owner/repo`、`/tree/<ref>`、`#ref` 都可；走 codeload 下 zip，校验后解包（GitHub 的 `<repo>-<ref>/` 包装层会自动下钻） |
| `git` | 用系统 git `clone --depth 1`（支持 `#ref` → `--branch`），`resolved_revision` 是 **commit sha**，与 Rust 的 git 源同口径 |

## HTTP 面

`WS` 是主协议，但客户端的 `http-transport` 还会直接取资源。本宿主提供的路由：

| 路由 | 用途 |
| --- | --- |
| `GET /api/health` | 存活探针 |
| `GET /api/skills` | 已安装技能的最简清单 |
| `GET /api/app-server/imports/:snapshot/assets/<path>` | 快照资产（`import/asset` 的 HTTP 形态） |
| `GET /api/app-server/store/:market/entries/:entry/assets/<path>` | 市场条目资产——`store/list` 的 `avatar_url` 就指向这里 |

资产路由只服务包内路径，越界（`..`）返回 400，未命中返回 404。

## 未实现（有意为之）

SDK 的 56 个方法里已实现 **55 个**，剩下 11 个全是运行面（Rust store-core 同样只回 `unsupported_operation`）：

- `agent/run`、`team/run`、`run/{events,result,answer-decision}`、`conversation/{list,get,delete,cancel}`、`workspace/{list,revoke}`

另有：多段上传（HTTP 分片写资产）、审批/artifacts/`run_notifications`。

## 与 Rust 宿主的差异

`node test/parity.mjs` 起两个宿主跑同一套脚本并逐字段 diff。当前结论：

| 面 | 差异 |
| --- | --- |
| `capabilities` | 只剩 `models` 一项不同（Node 无模型目录，`models/list` 返回空）；`oauth` 已为 true |
| `market/add` | Node 额外返回 `description` / `version` / `resolved_revision` / `last_checked_at`（Rust 的 add 只回摘要） |
| `store/install-entry` | Node 额外返回 `name` / `skipped`（协议 `InstallResult` 声明的字段，Rust 侧当前未填） |
| `store/resources` | **字段集完全一致** |
| `agent/list` / `team/list` / `skill/list` / `connector/list` / `run/get` | **一致**（列表返回裸数组，与 Rust 相同） |
| persona 识别 | 包声明（`plugin.json` 的 `agents` / `expert-pack.json` 的 `personas`）优先；**没有声明时** Node 会从 `agents/*.md` 推断，Rust 直接不给 —— 这是 Node 的扩展，也是唯一一处语义差异 |

## 数据布局

```
<dataDir>/
  store/snapshots/<snapshot_id>/…   不可变快照（唯一的字节源）
  skills/<skill_id>/…               安装物：指向快照的硬链接，0 额外字节
  runtime-state.json                快照 / 安装 / 连接器记账
```

**DB 不共享**：SDK 默认 `mkdtemp` 临时 dataDir、`close()` 即 `rm -rf`
（`web/packages/sdk/src/spawn.ts:124`），所以这里用 JSON 记账而不是复刻 SQLite
schema。**目录布局必须共享**——调用方自己的 agent 直接读快照文件，manifest 里给的
就是绝对路径。

## 用法

```bash
# CLI，argv 与 Rust 宿主一致，SDK 的 spawn 契约不用改
node packages/runtime-node/src/cli.mjs --host 127.0.0.1 --port 8787 --data-dir <dir>

# 同进程（推荐）
import { createHost } from "@flowy-agent-store/runtime-node";
const host = await createHost({ dataDir });
const client = new AppServerClient({ url: host.url });
```

`--mcp-servers <json>` 注入连接器配置：

```json
{ "github": { "command": ["npx", "-y", "@modelcontextprotocol/server-github"], "env": { "GITHUB_TOKEN": "…" } } }
```

## 测试

```bash
node test/smoke.mjs        # import → install → resources → skill/*（含硬链接与路径逃逸断言）
node test/mcp-smoke.mjs    # 真实 stdio MCP server：connector/list → mcp/tools → connector/call
node test/market-smoke.mjs # 目录市场 + zip 市场（digest 校验/拒绝）、store 投影、导出确定性、级联删除
node test/manage-smoke.mjs  # 连接器注册/自检、安装开关、skill/get、models/list、HTTP 资产路由
node test/auth-smoke.mjs    # 凭据加密存储与注入、OAuth(PKCE) 全流程、市场策略、store/update-entry
node test/parity.mjs       # Rust 宿主 vs Node 宿主：同一脚本，逐字段 diff
```

## 迁移路线（先读后写）

1. **读面**（已完成）：Node 直接读 Rust 产出的 dataDir，验证布局兼容
2. **写面**（已完成）：`import` / `install` / `uninstall` / `market/remove` 级联
3. **市场面**（已完成）：`directory` / `index` / `url` / `zip` + digest 校验 + `store/install-entry`
4. **导出**（已完成）：`agent/export` / `team/export`，`pack_format 4`
5. **源类型**（已完成）：`github`（codeload zip + 包装层下钻）与 `git`（浅克隆 + commit 作为 revision）
6. 剩余：多段上传；落地后 SDK 默认走 Node 宿主，Rust 二进制只留给桌面端
