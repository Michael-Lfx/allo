# Rome 前端批量迁移与代码验收 · v6

> **#881 前端复刻**　按[目录迁移计划](ROME-REBUILD.md)和[逐文件清单](ROME-REBUILD.tsv)执行。包依赖一次性迁移，源码按目录批量复制，逐文件修改，按功能验收。仅复刻展示与本地交互，PA 业务缺口只登记。 下文旧批次、业务接线和进度供追溯，不作为本轮写入授权或验收结果。

[迁移方案](FRONTEND-MIGRATION.md) · [来源索引](FRONTEND-INVENTORY.md) · [UI 专项 #881](https://github.com/Michael-Lfx/allo/issues/881) · [前端业务 #877](https://github.com/Michael-Lfx/allo/issues/877)

## 进度快照

**2026-12-30 · [#881](https://github.com/Michael-Lfx/allo/issues/881) 进度快照**　[代码候选 864985166](https://github.com/Michael-Lfx/allo/commit/86498516691a63332d372a550ef66bbc5e942101) 基于 `main-latest@af55b9bf3`，集成见 [PR #882](https://github.com/Michael-Lfx/allo/pull/882)。第 0–4 批主体已接入（5/7 批），第 0–6 批现有自动化检查通过（7/7 批）。正式签收为 0/8 批、0/11 个模块。

### 代码迁移

- [x] 第 0 批 · 核验 2,108 个来源文件，登记 161 项 W09 来源
- [x] 第 1 批 · 组件库、全局 CSS、主题、本地字体和图标
- [x] 第 2 批 · V01、V02、V09 受控登录、外壳导航、头像菜单与设置
- [x] 第 3 批 · V03、V04 消息与滚动、按目标留稿、附件、失败保留与原键查询
- [x] 第 4 批 · V05、V06 双任务分栏、切换、审批、恢复与重挂
- [ ] 第 5 批 · V07、V08 已接入只读预览、搜索和历史版本，待收口四入口回跳、分页与缺件处理
- [ ] 第 6 批 · V10、V11 已接入用量汇总、周期切换和晨报隔离旅程，待补趋势及任务明细展示、应用方联验

### 各模块剩余任务

| 模块 | 已接入 | 剩余工作与验收点 |
| --- | --- | --- |
| V01 登录 | 受控登录、失效返回 | 完成 00A 会签，获授权后复验验证码、等待、失败与会话失效返回 |
| V02 外壳、导航、顶栏 | 导航轨、侧栏与顶栏 | 正式窗口复验宽窄切换、选中态、收起再展开和焦点顺序 |
| V03 主聊与消息 | 消息分组、Markdown、复制、滚动 | 复验长历史前插、流式转最终消息、切回主聊时阅读位置不丢失 |
| V04 输入区 | 多行、组字、分目标草稿、附件、失败留稿 | 用系统输入法和系统拖放复验，确认组字不误发、切任务不串稿、回包丢失不重发 |
| V05 任务与分栏 | 双任务、调宽和窄屏返回 | 在正式窗口切换 A/B、拖动分栏、退出窄屏，核对主聊位置和焦点恢复 |
| V06 卡片与恢复 | 审批、暂停、恢复、重挂 | 复验修订版本绑定、停止后迟到回包、未知结果查询及重启恢复 |
| V07 附件、成果与预览 | 附件入口、只读正文、关闭后焦点回归 | 逐个核对四个入口的打开和回跳，补齐长表格、加载失败与不可用状态的覆盖 |
| V08 资料库与历史版本 | 搜索、空态、同名新旧版本精确读取 | 核对分页、缺件和返回原委托，验证跨页后仍按原版本读取 |
| V09 设置与头像菜单 | 菜单、弹窗、主题与语言 | 正式窗口复验缩放、Escape 焦点回归、退出与切号后清除旧展示 |
| V10 用量 | 汇总、周期切换、趋势和任务数据解码 | 补齐趋势图及任务归因明细展示，复验悬停、零值、部分数据、未知与切号隔离 |
| V11 晨报 | 隔离旅程、Rust 受控来源和计费用例 | 与任务 32 负责人复跑生成确认、历史、来源回跳、失败和切号。授权后验证真实旅程 |

### 自动化验证

- [x] 第 0 批 · 冻结树、来源、依赖边界、单测、类型、生产构建
- [x] 第 1 批 · 组件库状态与本地资源
- [x] 第 2 批 · 受控登录、外壳、设置弹窗
- [x] 第 3 批 · 主聊工作区、滚动、输入与路由
- [x] 第 4 批 · 分栏、任务卡片和模拟业务旅程
- [x] 第 5 批 · 同名历史版本读取、预览焦点、移动端搜索与空态
- [x] 第 6 批 · 用量周期和晨报隔离旅程

| 跨批检查 | 本地结果 |
| --- | --- |
| `bun run test:migration` | 16 条浏览器命令通过，32 组 × 7 状态共 224 项 DOM 检查通过 |
| `bun run test:frontend` | 常规 212 通过、2 跳过，提供同版 Rust 原始回包后 214 通过、0 跳过、0 失败 |
| `bun run check:ipc` | Rust → TS 契约、旧代际拒绝、任务并发与用量 UC05/08 通过 |
| `bun run test:brief:rust` | empty、source、payer、different 四种受控场景通过 |

[首败记录](https://github.com/Michael-Lfx/allo/issues/881#issuecomment-8214231159)中，单线程日志首行带有用例名，晨报用量解析仅识别 3/4 条。同步 [af55b9bf3](https://github.com/Michael-Lfx/allo/commit/af55b9bf3993b48833cc9d0e85ee82fcbb42452b) 后，以相同单线程命令复验，完整识别 4/4 条。以上为本地结果，[候选云端检查](https://github.com/Michael-Lfx/allo/actions/runs/52713758858)单独记录。

### 正式验收

第 7 批只计入正式验收。先完成 00A 会签，再按授权范围复验正式 Tauri 窗口、系统输入法与拖放、真实旅程及适用的 B1–B9。非作者按批次及模块在 [#881](https://github.com/Michael-Lfx/allo/issues/881) 留下结论后勾选。第 5、6 批仍有未覆盖的状态，新增行为须补测。

### 历史基线

固定源码为 [Rome 7a2e7456b](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b)。[第 0 批原始导入](https://github.com/Michael-Lfx/allo/commit/6ed138e20361f23d5dc8274ca5a7ff71f31aac8c) 保留 2,108 份文件。[第四轮集成](https://github.com/Michael-Lfx/allo/commit/ba7d837537989f11f2b7571dee5d696d26199859) 已登记 161 项 W09 来源，接入第 2–4 批和部分第 5、6 批。代码接入、受控回归、正式窗口与独立验收分别记录，最新进度见 #881。

## 全量迁入范围

以 [逐路径清单](https://github.com/Michael-Lfx/allo/blob/d65721ef50c1a01e2ed25440c2e9039b7057990a/docs/FRONTEND-SOURCE-FILES.tsv) 为第 0 批起点。清单来自固定提交的 Git 树，每行含分组、路径、文件模式和 Git blob ID。统计包括测试、Storybook、开发工具、样式、翻译、静态资源与配套文件。旧的 346 个候选、310 个净维护文件、769 个生产文件和下文 11 个场景组均不能作为迁移上限。

| 范围 | 已登记路径 | 处理 |
|---|---:|---|
| `packages/web`、`packages/ui` | 1,390 + 133 | 两包整目录，包含所有页面、Hooks、薄转接、主题、样式、资源和测试 |
| `web-content`、`rome-node-ui`、`api-types`、`app-runtime-sdk`、`app-web-sdk` | 11 + 26 + 63 + 20 + 34 | 完整共享包及上游类型，PA 运行时契约仍由 Rust 和 TS 解码层负责 |
| `desktop-base-web`、`rome-node-web`、`channel-test-ui`、`cdp-client/public` | 29 + 23 + 25 + 8 | 前端与辅助界面，按用途隔离 |
| `rome_apps`、`example_apps`、`app-template` | 237 + 83 | Web、模拟界面、相关共享代码及配置，正式应用接线与任务 32 负责人协同 |
| 根目录配套文件 | 26 | MIT 许可、设计资料、构建元数据与样式检查工具 |
| **合计** | **2,108** | **已逐文件核验，原始内容共 19,840,540 字节** |

**依赖与许可**　原清单 2,093 项，补入 12 个图标、系统设置常量、样式检查脚本及聊天测试样本。保留 Rome MIT LICENSE、仓根 NOTICE 和 5 份录制应用许可说明。两个脚本保留可执行位，ASCII 图案源码保留行尾空格。`packages/web/.env` 仅含公开域名及注释。上游 `channel-test-ui` 的开发依赖 `@rome/core` 属于后端测试工具，未引入 PA。发布前逐项核对实际使用的字体和第三方资源许可。

接线时沿静态与动态导入、别名、样式引用、资源 URL、字体、路由与应用入口继续核查依赖，发现漏项即扩充清单。原仓宿主、后端、凭据、本地环境、依赖缓存与本机构建输出不属于前端源码。受许可、安全或归属限制的项逐条列出原因、影响和责任人，未解决项保持开放。

已保留 `frontend/rome/<上游相对路径>` 作为可追溯源码起点。根级包管理文件仅作来源记录，PA 继续使用一套 Bun 工作区与锁。隔离上游服务和演示入口。完成接线时要证明正式入口实际渲染迁入的原版组件，只有归档副本不能通过。

## 八批交付计划

| 批次 | 范围 | 对应业务顺序 | 完成证据 |
|---|---|---|---|
| 0 | 全量迁入前端文件、来源及依赖核对 | 全部 | 原始导入提交、逐文件清单、差异与许可报告 |
| 1 | 组件库、全局 CSS、主题、字体与图标 | 01 | 组件状态测试、离线字体与 W09 |
| 2 | V01 登录、V02 外壳、V09 设置 | 01–02 | 导航、顶栏、头像菜单和断点测试 |
| 3 | V03 主聊、V04 输入区 | 03、05 | 消息、Markdown、组字、草稿及滚动 |
| 4 | V05 分栏、V06 任务卡与恢复 | 04、06 | 双任务切换、审批、恢复与版本绑定 |
| 5 | V07 附件与预览、V08 资料库 | 05、07 | 只读阅读、历史版本与四入口回跳 |
| 6 | V10 用量、V11 晨报 | 08–09 | 周期、归因、跨账号与应用方复跑 |
| 7 | 全部页面和 Tauri 正式窗口 | 01–09 | 全量代码回归、B1–B9 适用项、真实旅程及独立签收 |

0 → 1 → 2 串行。外壳稳定后，3 → 4 为主线，5 可先做阅读器，等 3 完成再接附件。6 可按接口与应用负责人进度并行。各批汇合后做 7。共享文件由一人写入，晨报应用目录由任务 32 负责人维护。

UI 独立分支为 `feat/pa-rome-ui-parity`，从已含第 0 批的 `ui/rome-01-kit@f2b6a0437` 建立，目标为 `main-latest`。`feat/pa-frontend-v2` 仅保留业务实现和历史回退点。第 0 批全量迁入，后续分批接线与验收。每批登记写集、差异、复跑和非作者结论。

## 页面和状态登记

下表路径相对 [Rome 的 packages/web/src](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src)，晨报路径相对仓根。路由列为 PA 入口，从固定提交追溯组件和依赖，将 PA 操作步骤写入自动化测试。各状态分别核验 DOM、CSS 和行为。无整页对应时按原组件组合补齐 PA 扩展。

| 编号 / 顺序 | PA 页面或入口 | Rome 源码锚点 | 逐项核验的状态与交互 | 接线状态 |
|---|---|---|---|---|
| V01 / 01–02 | `/login` | `shell/AuthGate.tsx`、`pages/LoginPage.tsx` | 初始、输入聚焦、验证码、等待、错误、失效返回 | 受控登录已接入，00A 待会签 |
| V02 / 01–02 | `/` 外壳 | `shell/RomeShellLayout.tsx`、`shell/PageShell.tsx`、`shell/RecentChats.tsx`、`shell/RecentAppsRail.tsx` | 导航轨、列表展开与收起、顶栏、选中、悬停、窄屏开合、头像菜单 | 外壳与导航已接入 |
| V03 / 03 | 主聊 | `components/chat/Chat.tsx`、`components/chat/MessageList.tsx`、`components/chat/ConciergeTranscript.tsx`、`components/chat/ChatBubble.tsx` | 空态、长短消息、流式与最终消息、Markdown、代码块、历史定位与滚动 | 消息及滚动已接入 |
| V04 / 03、05 | 主聊与任务输入区 | `components/chat/ChatComposer.tsx`、`components/chat/composer/ConciergeComposer.tsx`、`components/chat/composer/PendingUploadsList.tsx` | 空白、组字、多行、工具条、拖入与附件、发送中、禁用、失败留稿 | 草稿、附件与失败留稿已接入 |
| V05 / 04、06 | 任务入口及分栏 | `pages/free/FreePage.tsx`、`pages/free/FreeGrid.tsx`、`pages/free/ToolWorkspace.tsx`、`components/concierge/TaskList.tsx` | 任务列表、单栏到双栏、切换 A/B、调整宽度、窄屏返回、保持主聊位置 | 分栏与任务标签已接入 |
| V06 / 04、06 | 卡片与恢复 | `components/chat/entries/TaskChatCard.tsx`、`components/chat/entries/QuestionCard.tsx`、`components/chat/approval/ApprovalCard.tsx`、`components/chat/entries/SettledCard.tsx`、`components/chat/entries/ErrorEventView.tsx` | 排队、执行、待答、审批、暂停、停止、完成、失败、未知、修订待实收、重挂 | 审批、恢复、重挂已接入 |
| V07 / 05 | 成果与只读预览 | `components/chat/FileChip.tsx`、`components/chat/outputs/OutputsPanel.tsx`、`components/file-preview.tsx` | 附件、成果、打开与关闭、加载、正文、长表格、不可用、焦点回到触发处 | 只读预览已接入 |
| V08 / 07 | `/library` | `components/files-pane.tsx`、`components/chat/outputs/OutputsPanel.tsx` | 搜索、空态、同名多版本、分页、回原委托、历史版本与缺件 | 搜索和历史版本已接入 |
| V09 / 02 | `/settings` | `shell/ProfileMenu.tsx`、`pages/SettingsDialog.tsx` | 头像展开、弹窗、主题、语言、缩放、退出、Escape 后焦点 | 设置与主题已接入 |
| V10 / 08 | `/usage` | `components/projects/ProjectDashboard.tsx`、`components/chat/entries/UsageSummaryView.tsx` | 汇总、周期切换、图表悬停、明细、零、部分、未知、切号 | 汇总已接入，明细展示待补 |
| V11 / 09 | `/apps/morning-brief` | `example_apps/morning-brief/src/web/App.tsx` | 空历史、生成确认、等待、历史展开、来源回跳、错误与账号切换 | 隔离旅程已接入，真实验证待授权 |

## 验收方法

1. **文件完整性。** 用 `git ls-tree -r 7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b` 核对清单。逐文件登记目标、来源 SHA、许可、改动与测试。对未改文件比对 Git blob 与模式，改动文件保留补丁和理由。缺文件、错版本、漏许可、替换成自写同名组件均须报错。
2. **React 和 DOM。** 检查入口导入链、JSX、类名、层级、控件顺序、ARIA、图标和 Portal。适配放在数据接口、查询 Hook 与桌面桥。已有 Flowy 自写页面逐步退出正式渲染路径，保留业务解码、会话隔离、任务版本、文件安全和测试。
3. **批量接入。** 按导入链一起迁入组件、Hooks、样式、翻译与测试，在已有桥接和解码层适配 PA 数据。对每个公开行为保留失败用例。同一共享文件只有一个写入者。
4. **布局与功能。** 代码检查可操作性、断点切换、字体加载、内容溢出、键盘和焦点。DOM 矩阵覆盖双主题、明暗、中英和四种宽度，每组验证登录、用量、任务、草稿、发送中断、资料库和设置。
5. **状态与权限。** 回放输入法、拖放、滚动、分栏、暂停、审批、修订实收、重挂与切号。无权限不得调用，未知效果只查原键。扩展状态单列测试，复用原组件。

## 运行与交接

在专项分支仓根执行，浏览器依赖见[前端说明](https://github.com/Michael-Lfx/allo/blob/feat/pa-rome-ui-parity/frontend/README.md)。按编号选择第 0–6 批，如 `bun run test:migration 3 4`。不传编号时运行全部前端批次。共同检查包括冻结安装、原始树、W09、单测、类型与构建。涉及第 2–6 批时共用一次隔离预览构建与 DOM 矩阵。跨端另跑 `bun run check:ipc` 和适用的 `bun run test:brief:rust`。

第 7 批按 [TDD](TDD.md) 逐项验证 B1–B9、正式 Tauri 窗口与真实旅程。真实调用前核对授权和预算。每批在 #881 登记候选 SHA、变更路径、代码断言、命令、首败、复跑、通过、失败、跳过和未验证项。非作者按同一输入复验，未完成项保持开放。
