# `@flowy-agent-store/runtime-node`

The Agent Store SDK host, implemented in Node — same fp-22 wire contract, same
on-disk layout, **no native binary**.

| | Rust host (`flowy-agent-store.exe`) | Node host (this package) |
| --- | --- | --- |
| Ship size | 149,075,968 B（142.2 MiB） | **65 KB**（1,015 行源码，0 依赖） |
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
| `run/*` · `conversation/*` | 显式 `unsupported_operation`（store-core 口径） |

## 未实现（有意为之）

- 市场面（`market/*` / `store/list` / zip 与 index 源、digest 校验）——Rust 侧 2,536 行，需要单独立项
- 专家包导出（`expert/export`，`expert_export: false`）
- OAuth、审批、artifacts、`run_notifications`
- `upload` / `import/asset` 的多段上传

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
node test/smoke.mjs       # import → install → resources → skill/*（含硬链接与路径逃逸断言）
node test/mcp-smoke.mjs   # 真实 stdio MCP server：connector/list → mcp/tools → connector/call
```

## 迁移路线（先读后写）

1. **读面**（已完成）：Node 直接读 Rust 产出的 dataDir，验证布局兼容
2. **写面**：`install` / `uninstall` 搬到 Node（已完成），随后是 `import` 的 zip/asset 路径
3. **市场面**：最后搬，因为它需要 digest/解包语义与 Rust 完全一致
4. 三步都通后，SDK 默认走 Node 宿主；Rust 二进制只留给桌面端和尚未迁移的方法
