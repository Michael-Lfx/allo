# `@flowy-agent-store/runtime-node`

The Agent Store SDK host, implemented in Node — same fp-22 wire contract, same
on-disk layout, **no native binary**.

| | Rust host (`flowy-agent-store.exe`) | Node host (this package) |
| --- | --- | --- |
| Ship size | 149,075,968 B（142.2 MiB） | **160 KB**（2,144 行源码，0 依赖） |
| Start-up | spawn 进程 + WS 握手 | 同进程 `createHost()`，或 `flowy-agent-store-node` CLI |
| Platform | 每个 OS/arch 一个 exe | 一份 JS |

## Why

SDK 调用方只需要「资源管理 + MCP client + MCP 管理」。Rust 侧做到今天（doc `53`
的八刀）是 149 MB，剩下的体积全部来自宿主引擎层（`ai-agent` / `conversation` /
`learning` / `channel`）和它们拉回的 `nomi-*` / AWS SDK 链——而 SDK 永远用不到。

Node 版直接把这一层删掉，而不是在单体上继续做条件编译。

## 已实现（对齐 fp-22）

| 方法 | 说明 |
| --- | --- |
| `initialize` / `initialized` | `fp-22`、`capabilities`（`team_runtime`/`run_notifications`/`approvals`/`artifacts` = false） |
| `import/run` | 从本地 pack 目录导入为不可变快照（含 `expert-pack.json`） |
| `install/run` | 技能按**硬链接**落地（零额外字节），agent 记路径、不建 Preset；返回 `resources` |
| `install/status` / `install/uninstall` | 组件投影与卸载（只清行） |
| `store/resources` | 资源清单：`root` + POSIX 相对路径 + 树摘要 |
| `skill/list` / `skill/files` / `skill/file` | 目录清单、逐文件 sha256、base64 读面（含路径逃逸拒绝） |
| `agent/list` / `team/list` | 已安装实体投影 |
| `connector/list` / `mcp/tools` / `connector/call` | MCP stdio 客户端：`initialize` → `tools/list` → `tools/call` |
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

## 未实现（有意为之）

- OAuth、审批、artifacts、`run_notifications`
- 多段上传（HTTP 分片上传资产）；`import/asset` 的**读**面已实现

## 与 Rust 宿主的差异

`node test/parity.mjs` 起两个宿主跑同一套脚本并逐字段 diff。当前结论：

| 面 | 差异 |
| --- | --- |
| `capabilities` | Node 的 `models` / `oauth` 为 `false`（未实现），其余 18 项一致 |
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
node test/parity.mjs       # Rust 宿主 vs Node 宿主：同一脚本，逐字段 diff
```

## 迁移路线（先读后写）

1. **读面**（已完成）：Node 直接读 Rust 产出的 dataDir，验证布局兼容
2. **写面**（已完成）：`import` / `install` / `uninstall` / `market/remove` 级联
3. **市场面**（已完成）：`directory` / `index` / `url` / `zip` + digest 校验 + `store/install-entry`
4. **导出**（已完成）：`agent/export` / `team/export`，`pack_format 4`
5. **源类型**（已完成）：`github`（codeload zip + 包装层下钻）与 `git`（浅克隆 + commit 作为 revision）
6. 剩余：多段上传；落地后 SDK 默认走 Node 宿主，Rust 二进制只留给桌面端
