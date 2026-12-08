# `@flowy-agent-store/sdk`

Node.js SDK for the Agent Store (`docs/agent-store/12-sdk-packaging.md P1-3`): the host runs **in this process** (`@flowy-agent-store/runtime-node`) and the SDK talks to it **in memory** by default — no native binary, no child process, no socket, no port. `transport: "ws"` additionally binds loopback for external consumers.

```ts
import { launchHarness } from "@flowy-agent-store/sdk";

const harness = await launchHarness({
  client: { name: "my-app", version: "0.1.0" },
});

// 获取：浏览 / 搜索目录（含每个条目的安装状态）
const items = await harness.store.search("software");

// 安装：导入 + 注册，并等到组件真的可用（默认 waitForReady: true）
const outcome = await harness.store.install(items[0]);
if (outcome.readyIssue === "authorization_required") {
  const id = outcome.readyComponentId!;
  // 失败有两条通道，别只看一条：浏览器**之前**的失败由 authStart 同步回
  // state:"error"；**之后**的失败（换 token 被拒、回调超时、被限流）只会出现在
  // authStatus 的 error 里，state 一直停在 not_authenticated。
  // waitForAuth 把第二条通道包成一次调用，并在结束时说清原因。
  const started = await harness.connectors.authStart(id);
  if (started.state === "error") throw new Error(started.error ?? "authorization failed to start");
  const auth = await harness.connectors.waitForAuth(id);
  if (auth.state !== "authenticated") {
    throw new Error(auth.state === "error" ? auth.error : "timed out in the browser");
  }
}

// 禁用 / 启用：连接器改 mcp_servers.enabled，专家/专家团改 Preset.enabled
await harness.store.setEnabled(items[0], false);

// 卸载：真的释放运行时产物（技能目录 / Preset / MCP server 行），再清记录
const released = await harness.store.uninstall(items[0]);
if (!released.ok) console.warn(released.components.filter((c) => !c.ok));

// 一次 close 收掉传输与宿主（退订 → 关传输 → 停宿主 → 删临时 data-dir）
await harness.close();
```

## 导出专家 / 专家团并写到目录（`exportAgent` / `exportTeam` / `materializePack`）

`agents.export` / `teams.export` 只给**定义**（`ExpertPack`），技能是**引用**（`{name, id}`，没有字节）。
下面三个函数把「定义 + 技能字节」一次**写成一个目录**（`docs/agent-store/35`；它把 doc `32` §6.5 的
11 行配方提升成了 API）：

```ts
import { exportTeam } from "@flowy-agent-store/sdk";

// 多 agent 的专家团：递归展开 + 整包失败（成员缺一即失败并点名），leader 在首位
const result = await exportTeam(harness, teamId, "./frontend-backend-experts");
// 单 agent 专家用 exportAgent(harness, agentId, dir)
// 已有 pack（比如缓存/网络传来的）用 materializePack(harness, pack, dir) 只写目录

result.pack;                 // ExpertPack —— 内存里也拿得到，不落盘也能用
result.writtenSkills;        // 实际写入的技能名（去重后）
result.writtenAssets;        // 实际写入的插件级资产路径（doc 38，快照相对路径）
result.danglingSkills;       // 声明了但本机取不到的技能：{ id, error }，如实上报，不静默跳过
```

写出的布局：

```text
<dir>/
  expert-pack.json           # 线上 pack 逐字节（pack_format 5：connectors[] 带 tags / category_id）
  persona.md                 # 仅 agent 形态（团没有自己的 persona）
  members/<id>/persona.md    # 仅 team 形态，每个成员一个
  skills/<name>/…            # 团包级技能与成员声明合并去重后的技能字节
  avatars/… bin/… scripts/…  # 插件级资产（doc 38 / pack_format 2）：按快照相对路径落位，
                             # 字节走 client.readImportAsset；目录因此是完整的插件根
```

团的技能有**两个来源**，`materializePack` 把两者合并后按 id 去重：顶层 `pack.skills`（该团**包级**声明、
装机时已物化到托管技能根目录的技能）与 `team.members[].skills`（各成员 frontmatter 的 `skills:` 声明）。
官方团大多**只在包级声明**技能（例如 `stock-partner-team`：包级 3 个、7 名成员零声明），所以两者都要算进来。

插件级资产（`avatars/`、`bin/`、`scripts/`，与 `skills/` 平级）由 `pack.assets` **按引用**列出
（`{path, kind: "avatar"|"script", size, digest}`，按 `path` 排序），`materializePack` 逐条拉字节后按
快照相对路径落盘，`ExportResult.writtenAssets` 记录实际写出的路径。`kind` 是类别标注不是许可——宿主
自己从不执行插件级脚本，字节按 0644 交付，怎么用是消费方的决定；运营者可用 `[expert_export] scripts = false`
把这一类从包里减掉。资产是**快照作用域**的：成员 pack 的 `assets` 恒为空表，读顶层 pack；宿主能力位
`snapshot_assets` 为 false 时同样恒空（区分「没接」与「没有」）。很多团的自带脚本按插件根寻址
（如 `render.py` 的 `PLUGIN_ROOT/bin/init_task.py`），物化目录现在真的满足这个假设。

错误语义：wire 导出失败（`agent_not_installed` / `agent_disabled` / `policy_denied` /
`version_mismatch` / `response_too_large`…）**先于任何写盘**，不留半成品目录；`skill/files`
失败进 `danglingSkills` 并继续；`skill/file` 在列文件成功后失败则**抛出**——那是宿主 I/O 错误，
吞掉会造出「列了文件却缺内容」的残目录。

**同一目录重复导出 = 原地更新**：默认仍是合并写（同名文件覆盖、旧文件不删）。要得到「目标目录
恰好等于新 pack」的效果，传 `{ replaceExisting: true }`：

```ts
await exportTeam(harness, teamId, dir, undefined, { replaceExisting: true });
await exportAgent(harness, agentId, dir, { replaceExisting: true });
```

实现先在目标旁边写一个 staging 目录，全部字节写完后再整体换入：旧版独有、新版不再有的成员 /
技能 / 资产文件会被清掉，写盘中途失败也**不会破坏上一版目录**。只有空目录或上一次导出目录
（顶层有 `expert-pack.json`）才允许替换；其它非空目录会被拒绝而不是误删。

**切了市场源后要先更新已安装条目**：导出只读已安装快照，市场源只影响目录。可以显式让导出先
对齐市场版本：

```ts
const result = await exportTeam(harness, teamId, dir, undefined, {
  replaceExisting: true,
  syncToMarketVersion: { marketplaceId: "experts", entryName: "edgeone-makers-experts" },
});
// exportAgent 同理：exportAgent(harness, agentId, dir, { syncToMarketVersion: {...} })
```

`syncToMarketVersion` 的行为是：按 `marketplaceId + entryName` 找到已安装条目；若宿主报告
`update_available`，先执行 `store.update()`（新版装成功才释放旧版），再 `export`。它**不会**
安装一个本来没装的条目；也**解决不了**“同版本内容变了”的发布问题——那需要市场侧抬 `version`
（否则会被不可变快照的 digest 冲突拒绝）。

**`launchHarness` 解析出的对象就是那个 client**（`docs/agent-store/31` §5 方案 B）：`harness.store` / `harness.conversations` / `harness.models` 直接可用，没有 `.client` 一跳；宿主是 `harness.host`（`url` / `dataDir` / `closed`），握手响应是 `harness.handshake`。

五个动词都在 SDK 里可用，但**它们不是 `@flowy-agent-store/sdk` 自己实现的**：本包只负责宿主生命周期与传输，返回的对象就是一个 `@flowy-agent-store/client` 的 `AppServerClient`（sdk 另挂 `server` / `handshake` / `close()`），其中 `store` 子客户端把 `install` / `uninstall` / `setEnabled` 编排成一条状态机（`search → install → … → uninstall`）。这样分层是刻意的——见 `docs/agent-store/12-sdk-packaging.md` §2 的职责划分。

几条使用上的事实（都是实测结论，不是约定）：

- `store.install` 默认**等到可用**才 resolve。技能拷完即可用，连接器不然：它注册出来是 **disabled** 的（安装器的既定默认），所以就绪检查会先把它 enable，再跑一次探针——只轮询状态永远到不了 `connected`，因为状态派生自上一次探针。探针**有节奏**：首轮（以及之后每 `readyProbeMs`，默认 5s）真连一次，其余轮次只读状态。这是刻意的：一次探针会解析已存 token（临近过期就刷新，401 再刷新一次），按 400ms 的轮询间隔去探针，30 秒预算里能对连接器及其授权服务器打出约 10 次连接 / 最多约 20 次 token 请求，而没有任何人点过按钮。
- 就绪超时**不会丢掉安装结果**：返回成功的安装 + `ready: false` / `readyIssue: "ready_timeout"`。需要 OAuth 的连接器立刻返回 `authorization_required`，不把超时预算烧光。
- `connectors.waitForAuth(id)` 是「等授权完成」的写法：它轮询 `authStatus`，一拿到 `error` 就立刻带原因返回（`{state:"error", error}`），成功返回 `{state:"authenticated"}`，预算用完返回 `{state:"timeout"}`；只有状态读本身失败才 reject。手写 `while (state !== "authenticated")` 循环的典型结局是「它就是没变成 authenticated」——而原因（换 token 被拒、回调超时、`slow_down` 限流）早就躺在它每次读到的 `error` 里。
- 没有「更新」动词。`store.checkUpdates()` 只报告哪些条目有新版，`store.updateHint(item)` 告诉你该怎么做——当前是 `"uninstall_reinstall"`：卸载后重装，安装路径会按版本漂移重新导入，取到市场当前版本。
- 卸载是**可重入**的：产物已不在算成功。部分失败时那些组件保持已安装、`ok: false` 且点名到组件，重试有意义。
- `store.setEnabled(item, false)` 对技能只翻一个目录层标记，返回 `code: "skill_disable_flag_only"`——技能语料没有启用状态，要让技能离开运行时只能 `uninstall`。这个 code 会原样透出，不会被吞。
- **手上只有连接器 id 时，用 `store.findByConnector(id)` 拿回那个 `StoreItem`**。目录条目里**没有**任何字段承载它装出来的连接器名：真实例子是条目 `fenbi-baokao-decision`（显示名「粉笔」）装出来的 server 叫 `fenbi_mcp`——`store.search("fenbi_mcp")` 命中零条，而 `setEnabled` / `uninstall` 要的正是 `StoreItem`（要它的 `snapshot_id`）。`findByConnector` 走 `installed()` 的每个快照组件做**精确**匹配，`id` 与 `name` 两种标识都收；找不到返回 `null`，不猜。

  ```ts
  // 已安装的连接器：`connectors.list()` 给的是 { id, name }，两者都能查。
  const item = await harness.store.findByConnector("fenbi_mcp");
  if (item) await harness.store.setEnabled(item, true);
  ```

规则（P0 实测结论）：

- 默认 `transport: "memory"`：直接调宿主方法表，不起端口；资产 URL 是绝对 `file://` 路径。
- `transport: "ws"` 时绑定 loopback（非回环一律拒绝，`isLoopbackUrl`），资产走 `/api/app-server/store/...` 路由。
- 连接器在启动时就能注册，省掉第一次 `connector/register`：

  ```ts
  const harness = await launchHarness({
    client: { name: "my-app", version: "0.1.0" },
    mcpServers: {
      github: { command: ["npx", "-y", "@modelcontextprotocol/server-github"] },
    },
  });
  ```
- 默认自带临时 dataDir 并在 `close()` 删除；传自己的目录即保留（`harness.host.ownsDataDir` 说明是谁的）。
- `transport: "ws"` 时 `host` 只接受 `127.0.0.1` / `::1` / `localhost`，其余直接拒绝（P0-4）；memory 模式不涉及绑定。
- `port` 默认 `0`（系统分配），`harness.host.url` / `port` 给出真实值。
- 宿主的 `protocolVersion` 与 SDK 期望不一致时直接关闭并报错（含两端版本）。该值是**契约指纹**，不是版本号：任何 wire 变更都会 bump。
- 再也没有 `bin` / `AGENT_STORE_BIN` / 平台 runtime 包 / `PATH` 查找——SDK 不携带、也不寻找原生二进制。

不在本包范围内（`07-typescript-sdk.md` §非目标）：`config/*` 与 `skill/*` **写**面。它们的**类型**在
`@flowy-agent-store/protocol`（wire 上存在的方法就有形状），但**没有** typed 方法——因为这些面跟着
宿主自己的设置文件与技能目录走，是最易变的部分。**技能的读面是例外**：`skill/files` / `skill/file`
有 typed 方法（`harness.skills.*`），且被上面的导出函数消费。这是可发现性边界，不是权限边界：
`harness.transport` 是公开的，服务端按磁盘归属判定可写性。要用就直连 `transport.request`，并自担变动。

## 安装后直接读取资源（`harness.store.resources`）

`exportAgent` / `exportTeam` 的用途是**把资产搬走**：它会把技能字节重新取一遍、写进目标目录。
如果调用方**自带 agent**、只在本机消费，不需要搬走，就用资源清单原地读——不产生第二份副本
（`docs/agent-store/53` §3.3）：

```ts
import { readFile } from "node:fs/promises";
import path from "node:path";

const manifest = await harness.store.resources(snapshotId);
// manifest.root         —— 唯一的绝对路径：不可变快照目录
// manifest.skills[]     —— { id, name, path, icon? }，path 是相对 root 的技能目录
// manifest.personas[]   —— { id, name, path }，persona Markdown（相对 root）
// manifest.assets[]     —— { path, kind, size, digest }（相对 root）
// manifest.connectors[] —— { id, name, mcp_server_id?, enabled, category_id?, tags? }
//                          category_id / tags 是连接器组件自己的声明（原生引用，
//                          解析走 store.categories()），没声明就两个键都不出现

const skillDir = path.join(manifest.root, manifest.skills[0].path);
const skillMd = await readFile(path.join(skillDir, "SKILL.md"), "utf8");

// 连接器调用取清单里的 `id`（不是 mcp_server_id）
const result = await harness.connectors.call(manifest.connectors[0].id, "search", { q: "x" });
```

- 清单只描述**已安装**视图：卸载后再调用得到 `not_found`；`content_digest` 用来判断缓存是否过期。
- 路径只是**定位**，不是新的文件读面：宿主的 `skill/files` / `import/asset` 仍是带路径安全校验的
  读取面；`root` 目录不可写（快照不可变）。
- 要一个可搬运的副本，仍用 `exportAgent` / `exportTeam`（同卷默认硬链接、跨卷回退复制，结果里
  `linked` / `copied` 如实上报）。
- 宿主是否提供该面看握手：`handshake.capabilities.resources`。

## 零拷贝物化（`materializeInstalled`）

`exportAgent` / `exportTeam` 会把字节**搬走**（跨机器、打包交付）。如果调用方就在同一台机器上、只想要一份可用目录，用 `materializeInstalled`：它按 `store/resources` 清单把快照里的技能/persona/资产**硬链接**到目标目录，失败逐文件回退复制，并如实上报计数（`docs/agent-store/53` §3.4）。

```ts
import { materializeInstalled } from "@flowy-agent-store/sdk";

const result = await materializeInstalled(harness, snapshotId, "./expert", {
  // link: false 强制复制（目标目录会被原地改写时用）
});
// result.dir / result.linked / result.copied / result.assets_truncated
// 目录保持快照相对布局：skills/<slug>/**、agents/*.md、bin/**、scripts/**
// 另有 resource-manifest.json；单 persona 时额外写 persona.md
```

- 硬链接**不影响可移植性**：`cp -r`、zip、`docker COPY` 都会实体化内容；只有原地改写才会写回快照，所以担心改写时传 `{ link: false }`。
- 拒绝两种危险输入：清单里逃逸快照根的相对路径、以及把目标目录指向快照根本身。
