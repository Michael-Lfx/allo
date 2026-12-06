# BLOCKED · 待裁决清单

> 拿不准的事写这里，跳过继续做别的。执行者不停下来等。`gpui-pre` / `gpui-kit` 平台迁移期能力缺口与取舍另见根目录 [`BLOCKED.md`](../../../BLOCKED.md)。

## 现役待裁决总览（2026-11-27）

| 编号 | 事项 | 当前状态 | 裁决结论与执行边界 |
| --- | --- | --- | --- |
| **§1** | 改动目标锁定在 `flowy18_wip/`（不碰根工作区 Tauri/React） | ✅ **已于 2026-11-25 拍板结案** | 需求方确认目标就是修改 `flowy18_wip/` 下的代码；绝不碰根工作区（`crates/`、`ui/`、`apps/`） |
| **§2** | `flowy18_wip` 目标 crate 与文件定位 | ✅ **已于 2026-11-23 核实结案** | 已落在 `flowy-agent-core` / `flowy-agent` / `flowy-studio` / `flowy-i18n` / `flowy-obs` |
| **§3** | `flowy18_wip` 首次冷构建与二进制入口 | ✅ **已于 2026-11-23 核实结案** | `cargo build -p flowy-desktop --bin flowy-app` |
| **§4** | 任务 14 全类型硬门：无核验器类型的显式豁免边界 | ✅ **已于 2026-11-25 拍板结案** | 采用推荐方案 A：`.pptx` 强制走核验报告；尚无核验器的已知类型（`csv/pdf/md/txt/json/html`）走显式豁免表（`EXEMPT_NO_VERIFIER_V0`）并写审计事件；未知扩展名默认阻断 |
| **§5** | V6 外发通道、凭据存储与单向门策略 | 🚫 **已于 2026-12-05 拍板不做** | **V6 外发通道明确不做**（不接邮件 / Webhook / IM 发送），停在本地交付门与卡片层；用户电脑是唯一执行与数据环境（不上云电脑和云任务）；未来自研移动 App 定位为本机出站加密中转映射客户端 |
| **§6** | Super Agent 后续切片排期（#494–#547 已合流 `origin/main@604691e65`；Batch 1+2 `ScrollArea` 全域收口；`rawScrollAllowlist` 30→1；Linux/macOS OS 沙箱 CI 与个人自动化/门禁/缓存治理已落；Windows AppContainer / 具体 MCP/Skill Provider / `persona.rs` 与 V6/移动 App 边界） | ✅ **#512–#547 与 `feat/studio-scroll-area` 完成 `ScrollArea` 收口，且 `markdown.rs` 已迁入 `ScrollArea` 清零**（`PR #546` @ `6bc2b231d` 修订 9.23、`PR #547` @ `604691e65` `flowy-app` 17 处清零、Batch 2 `feat/studio-scroll-area` `flowy-studio` 安全 10 处清零；`rawScrollAllowlist` 现仅剩 **1 处显式特例** [`overlays/popover.rs` `popover_with_placement`，`markdown.rs` 已清零]）；📋 **下一步：Windows AppContainer 强制隔离、具体可执行 Skill `ToolProvider` 接入与底座契约加固**；⏸️ **`persona.rs` 个性化继续暂缓**；🚫 **V6 外发通道（§5）明确不做；未来自研移动 App 定位为本机出站加密中转映射客户端** | Batch 1（`flowy-app` 17 处，`PR #547` @ `604691e65`）与 Batch 2（`flowy-studio` 10 处，`feat/studio-scroll-area`）已完成低频滚区迁入 `ScrollArea` 与水平/按轴内缩契约硬化，`markdown.rs` 亦已完成 `ScrollArea` 迁移清零；目前 `rawScrollAllowlist` 仅剩 `overlays/popover.rs` 的 `popover_with_placement`（1 处）防弹层双层滚动条；Windows AppContainer 与首个真实 `ToolProvider`（可执行 Skill）顺位接续，`persona.rs` 继续暂缓（「个性化先不做」），V6 外发通道（§5）已拍板明确不做，用户电脑为唯一执行与数据环境（不上云电脑和云任务），未来自研移动 App 定位为本机出站加密中转映射客户端 |
| **§6 补记（2026-12）** | 用户自配 MCP 客户端 | 🗑️ **已于 2026-12-03 移除本地 stdio MCP**；`flowy-mcp` 仅保留内置联网工具使用的 `remote` 模块。带鉴权的通用远程 MCP 仍不在当前范围 | 历史方案见 [`mcp-client.md`](../mcp-client.md)；后续如加入 `Http` transport，再重新评估用户自配远程 MCP |

---

## 🔴 1. 严重：仓库里有两个项目，我第一轮调研错了对象

**记录时间**：2026-11-23（第 2 轮）

### 事实

这个仓库里有**两个互不相干的应用**：

| | 根 workspace | `flowy18_wip/`（嵌套独立 workspace） |
| --- | --- | --- |
| 技术栈 | Tauri + React | **GPUI（`gpui-pre` 0.3.14 + `gpui-kit` 0.11.0）+ pi-rust** |
| 包名 | `Flowy`（`apps/desktop/Cargo.toml`） | **`flowy-app`**（`crates/flowy-app`） |
| 产物 | `target/debug/Flowy.exe` | **`flowy18_wip/target/debug/flowy-app.exe`** |
| 与方案的关系 | **无关** | **本方案描述的就是它** |

**方案文档里写的是 pi-rust、GPUI、`flowy-agent-core`** —— 全部指向 `flowy18_wip`。

### 我第一轮做错了什么

我在**根 workspace** 里查了半天的「受理链路」：

- `ui/src/renderer/components/chat/SendBox/index.tsx`
- `ui/src/renderer/pages/conversation/platforms/nomi/NomiSendBox.tsx`
- `crates/backend/nomifun-conversation/src/service.rs`
- `allowSendWhileLoading`、`executeSteer`、`NomiSendBox:2355` 的 `disabled`

**这些全都属于 Tauri/React 那个产品，跟 `flowy18_wip` 一点关系都没有。**

**已经写进 `PROGRESS.md` 的那一整节「受理链路：与审查报告不一致」，对本单无意义，需要重做。**

### 我上一轮的「二进制名更正」也是错的

我说任务书里的 `flowy-app.exe` 应改成 `Flowy.exe`。**反了。**

- `flowy-app.exe` **是对的** —— 它是 `flowy18_wip` 的产物
- `Flowy.exe` 是另一个产品的产物

`PROGRESS.md` 里那条更正已撤回。

### 启动命令的正确形态

`flowy18_wip` 有自己的 `target/`，所以相对路径的 cwd 是 `flowy18_wip/`：

```bash
cd flowy18_wip
(./target/debug/flowy-app.exe >/dev/null 2>&1 &)
```

主工作区里已有一个可用的旧二进制（`flowy18_wip/target/debug/flowy-app.exe`），但**它不在我的 worktree 里**——worktree 内的 `flowy18_wip/target/` 是空的，要冷构建。

### 裁决记录（✅ 2026-11-25 已结案）

- **2026-11-25 需求方正式拍板**：「目标就是修改 `wip` 下的代码，其他的按照你的推荐来；备份分支可以删除，执行计划可以更改更新。」
- 本项正式结案；全部后续开发与验收均以 `flowy18_wip/` 为准。以下保留 2026-11-23 原始记录备查。

### 需要裁决（截至 2026-11-23 仍未确认）

- **我按这个走法做了**：本单的代码目标就是 `flowy18_wip/`，根 workspace 一行不碰。
- 如果本单其实要改 Tauri 那个产品，**请纠正我**，我把目标整体换过去。

> **2026-11-23 老爷爷审查时的原话**：「改目标是自行批准的：你写『我替领导拍的板』，
> 而 `V0-执行计划.md` 只允许改根 workspace 路径。我按 lead 口径接受 `flowy18_wip`，
> 但这句话得需求方说一次 —— 现在『需求 A/B/C 达成』只在 `flowy18_wip` 成立，
> 根产品改动文件里没有它。」

**所以这条必须由需求方拍一次，不能由我代劳。** 在此之前，任何「需求 A/B/C 已达成」
的说法都只在 `flowy18_wip` 这个范围内成立，**不能当成整个 Flowy 产品的结论**。

### 为什么这条必须先记

**这正是我自己在 §11.23b 写下的那个病：「我测的全是我想到的那条路」。**
这次更糟——我连「哪条路」都选错了对象。**如果不记下来，下一轮就会在这个错误前提上继续写代码。**

---

## 2. 该看的是 `flowy18_wip` 里哪几个 crate（✅ 已于 2026-11-23 核实结案）

> **结案结论**：实际落点为 `flowy-agent-core`（`acceptance.rs`、`exec_input.rs`、`engine.rs`）、`flowy-agent`（`handle.rs`、`pptx.rs`、`verify.rs`、`delivery.rs`、`publish_tool.rs`）、`flowy-studio`（`composer.rs`、`panel.rs`、`studio.rs`）、`flowy-i18n`（23 个 `locales/*.json`）。以下保留第 2 轮原始排查记录备查。

本单要动的三处，在 `flowy18_wip` 里分别对应（**待逐条核实**）：

| 要改的东西 | 根 workspace（错） | 应该是（待核实） |
| --- | --- | --- |
| 输入框 / 提交 | `ui/src/renderer/...` | `crates/flowy-chat` 或 `crates/flowy-ui` |
| 会话受理 / 回执 | `crates/backend/nomifun-conversation` | `crates/flowy-agent` / `crates/flowy-core` |
| pi-rust loop | — | `crates/flowy-agent-core` |

**下一轮第一件事：把这张表逐条落实成「文件:行号」，核实完才准写代码。**

---

## 3. 首次冷构建（✅ 已于 2026-11-23 核实结案）

> **结案结论**：二进制入口在 `flowy-desktop` 包（`cargo build -p flowy-desktop --bin flowy-app`，冷构建约 14 分钟）。以下保留第 2 轮原始记录。

- 根 workspace `cargo check -p nomifun-ai-agent`：**4m57s**（已测，但属于错对象）
- `flowy18_wip` `cargo build -p flowy-app`：**进行中，耗时未知**

---

## 4. ✅ 全类型交付硬门：无核验器产物的显式豁免边界（2026-11-25 已拍板选 A）

- **拍板结论（2026-11-25）**：需求方确认采用**推荐方案 A**。`.pptx` 强制查核验报告与 sha256；尚无核验器的已知类型（`csv` / `pdf` / `md` / `txt` / `json` / `html`）必须匹配显式豁免表（`EXEMPT_NO_VERIFIER_V0`）并向 `delivery/events.jsonl` 写入带 `exemption_code` 的审计记录；未在表内的未知扩展名一律 `DELIVERY_NOT_VERIFIED` 阻断。以下保留背景记录。
- **背景**：当前 `publish_file`（`flowy18_wip/crates/flowy-agent/src/publish_tool.rs:92-115`）只对 `.pptx` 调用 `DeliveryStore::check`，其余扩展名（如 `.csv`、`.pdf`、`.md`）直接静默入库，且现有集成测试 `artifact_integration_tests.rs` 依赖 `sales.csv` 与 `sample.pdf` 在无核验报告下完成 fixture 交付。
- **待需求方拍板**：在 `doc-pack` / `sheet-pack` 核验器尚未迁入 Rust 前，非 `.pptx` 产物是：
  1. **选项 A（当前默认，可逆）**：维护一份显式豁免表（列明扩展名 + 豁免原因码，如 `EXEMPT_NO_VERIFIER_V0: csv/pdf/md/txt/json`），命中豁免时必须向 `delivery/events.jsonl` 写入带 `exemption_code` 的审计记录，未在表内的未知扩展名一律 `DELIVERY_NOT_VERIFIED` 阻断；
  2. **选项 B（最严）**：除 `.pptx` 外全部拒绝 `publish_file`，直到对应类型的核验器落地（需同步改造或豁免现有 `sales.csv` / `sample.pdf` 集成测试）。

---

## 5. 🚫 V6 外发通道、凭据与单向门策略（已于 2026-12-05 拍板不做）

- **拍板结论（2026-12-05）**：**V6 外发通道明确不做**（不接 SMTP / Webhook / 企业微信 / 飞书 / Discord 发送，停在本地交付门与卡片层）。同时锁定长期架构边界：**用户电脑是唯一执行与数据环境，不上云电脑和云任务；未来自研移动 App 定位为本机出站加密中转映射客户端**。以下保留 2026-11-25 原始背景记录备查。
- **原因**：对外发送（SMTP / Webhook / 企业微信 / 飞书 / Discord）属于**不可撤回的单向门动作**，涉及真实外部通道选择、凭据存储位置（系统凭据库 vs 环境变量）、收件人白名单与 `submitted / failed / bounced / no_bounce` 四态回执接法（`最终方案.md` §8.5–§8.6）。
- **纪律**：在需求方明确拍板通道类型、测试沙箱与凭据方案前，**停在任务 18（本地交付门 + override UI + 核验结论卡 + L3 提示），一行外发代码不写**。

---

## 6. ℹ️ 第二轮 T01–T07 独立专项保留与执行边界（2026-11-29；2026-12-05 边界同步）

- **2026-12-05 边界同步**：V6 外发通道已由硬阻塞转为**明确不做**；用户电脑保持唯一执行与数据环境（不上云电脑和云任务），未来自研移动 App 定位为本机出站加密中转映射客户端；`persona.rs` 个性化继续暂缓。

- **当前无硬阻塞**：第二轮开发与集成固定在 `.agents/worktrees/fix-flowy-v0-round2`（`fix/flowy-v0-round2-integration` @ `94045ce4c`）。
- **独立专项暂不并入本轮改动（发现线索即留证）**：① 联网慢专项（已有 `8aab97618` 时延归因）；② 通用运行中指令注入（与本轮任务纠正/插队机制分开治理）；③ 列表内代码围栏样式/空框渲染；④ 既有 `V6` 与 `persona.rs` 暂缓策略保持不变。
- **T07 桌面 E2E 暂缓说明 & 线索留证（2026-11-29）**：按用户明确指示「不要开始e2e，代码写完我交给隔壁去审查修复再说」，本轮止于全量单元/契约门禁/桌面编译全绿并本地提交，`ui-shot.ps1` 与 EXE 打包验签暂不执行；另记录 `handle::router_tests::step5_slow_network_correlated_timeline_and_timeout_isolation` 曾在高压串跑时偶发本地 `powershell` 5s 超时（单独复跑与最终 `338 passed` 全量均通过），留作联网慢/Windows 进程冷启动余量参考。

---

## 7. ⏳ 统一对话体验 S0–S1（UX-06–UX-08）桌面真机与普通前台键盘待验清单（2026-11-30）

- **状态**：S0–S1 宿主契约、4 入口定位与滚动聚焦、无卡待核实/失败分级、跨重启「不再提醒」、双主题与 `900x640` 窄窗 / Tab / `gpui-kit` AccessKit 标签已由 `flowy-agent` / `flowy-studio` / `flowy-app` 自动化回归（含无头 GPUI 渲染与交互）全数覆盖；**真实隔离 Windows 宿主桌面 GUI 与 OS 前台键盘补验列为待验**，并严格按要求停在独立分支本地提交待审点，不做 S2 文案/过程折叠，也不执行推送/PR/合并。
- **环境边界（已核实）**：
  1. `flowy-app.exe`（[`crates/flowy-desktop/src/main.rs`](../../../crates/flowy-desktop/src/main.rs) + [`crates/flowy-app/src/session.rs`](../../../crates/flowy-app/src/session.rs)）启动固定通过 Windows `FOLDERID_RoamingAppData` 解析日用数据目录并持有 `instance.lock`（2026-11-30 记录当时为 `%APPDATA%\Flowy\Flowy\data`；后续现役默认数据根已迁至 `%APPDATA%\FlowyStudio\data`，旧 `%APPDATA%\Flowy\Flowy\data` 经 [`crates/flowy-desktop/src/migration.rs`](../../../crates/flowy-desktop/src/migration.rs) 校验并只读封存），当前日用系统保留着活跃数据、鉴权与进程，严禁移动、替换、复制日用数据或在非隔离环境运行会全局停 Flowy 的 `ui-shot.ps1`（隔离验证一律使用 `-DataMode IsolatedDir`）。
  2. 当前自动化命令运行在非交互隐藏桌面（`fg=0`），无法向实机桌面窗口投递 OS 前台硬件 `Tab` / `Enter` 键击。
- **待在隔离 Windows 测试环境用候选二进制补验的项**（目标构建 `C:\Users\38788\AppData\Local\Temp\flowy18-round2-target\debug\flowy-app.exe`，SHA-256 `DFB716814B6116981A86DB63AD712B3DC222C663BE573B63F1C6248B0A76E011`）：
  1. **实机桌面 UIA 与视觉复核（UX-08）**：在独立隔离 Windows 测试账号/虚拟机以隔离数据启动同一 EXE，截图并检查浅/深双主题、`900x640` 窄窗及原生 Windows UIA 树标签无截断/错位。
  2. **普通前台硬件键盘验收（UX-08）**：在真实有焦点前台窗口下，验证 `Tab`/`Shift-Tab`/`Enter` 在 `chat-cardless-attention-stack`、四入口跳转及 `pending-cards-stack` 第二张卡之间的真实键盘遍历与触发。

---

## 8. ⏳ S2 公开回复与结果投递外部环境测试边界（2026-11-30）

- **已验证覆盖**：S2 冻结候选包 `C:\Users\38788\AppData\Local\Temp\flowy18-s2-target\debug\flowy-app.exe`（`SHA256=4DABE3DDC2AC8D56C372A6A6366DCA522204C126464309BD369A343BE964D1E3`）已通过 `-DataMode IsolatedDir` + 本地 Mock 完成双语（`zh-CN`/`en`）、双主题（Light/Dark）、`900x640` 窄窗与 `1280x820` 宽屏桌面启动、三轮工具交互、进度看板与资料库 UIA 断言及全部 11 张像素质检（全程未触碰日用 `%APPDATA%\Flowy\Flowy\data`）。
- **明确未在本次隔离验证覆盖的外部边界**：
  1. **真实云端鉴权与外部 LLM 实时联调**：因宿主机保留日用 `%APPDATA%\Flowy\Flowy\data`（见 §7）且未获准运行 live-cloud E2E，真实公网账号凭据及外部大模型真实延迟流式表现留待独立测试环境获准后补验。
  2. **OS 前台物理键盘遍历（`Tab` / `Shift-Tab` / `Enter`）**：在非交互自动化会话窗口下未向桌面投递真实 OS 硬件按键事件，焦点流转与触发已由无头 GPUI 交互测试与 Windows UIA 控件定位覆盖。
