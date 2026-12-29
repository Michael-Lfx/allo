# Rome 前端全量迁移方案 · main-latest v1

> **定位与基线**：本文是面向 Flowy PA 前端的全量架构与 UI 迁移方案，与后端包裁决 [CRATES.md](CRATES.md) 对偶。统计与源码依据锚定 Rome 固定提交 [`7a2e7456b`](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b)（MIT License，`Copyright (c) 2026 Rome OS`）。逐文件来源、耦合标记与处置表见配套索引 [FRONTEND-INVENTORY.md](FRONTEND-INVENTORY.md)。
>
> **职责边界**：Provider 业务去耦原则以 [PROVIDER.md](PROVIDER.md) 与 [PROVIDER-INVENTORY.md](PROVIDER-INVENTORY.md) 为准，数据字段以 [IPC-CONTRACT.md](IPC-CONTRACT.md) 与 [USAGE-CENTER.md](USAGE-CENTER.md) 为准，验收门槛以 [TDD.md](TDD.md)（B1–B9）为准。本文只补齐完整 UI 迁移、设计系统、依赖包、静态阅读器安全与工程落地方案，不另造第二套业务契约。

---

## 一、全量规模、迁移比例与耦合收敛

### 1.1 Rome 前端真实包边界

此前 [PROVIDER-INVENTORY.md](PROVIDER-INVENTORY.md) 仅扫描 Provider 关键词，覆盖了 `packages/web/src` 下的部分业务文件。按固定提交 `7a2e7456b` 全量盘点，Rome 前端实际由 **1 个主应用 + 4 个内部 workspace 包**构成：

| 上游包名 | 源码路径 | 总文件 | 生产文件 | 生产代码行数 | 在 `web` 生产引用 | Flowy PA 处置 |
|---|---|---:|---:|---:|---:|---|
| `rome-web` | [packages/web/src](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src) | 1,133 | **706** | 128,386 | — | 拆分迁入：保留纯展示/工具，改造核心业务视图，剔除非首版模块 |
| `@rome-os/ui` | [packages/ui/src](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src) | 126 | **63** | 8,937 | 114 | **高比例保留（96.8%）**：直接构成 `frontend/design-system/` 主体 |
| `@rome/api-types` | [packages/api-types/src](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/api-types/src) | 61 | 61 | — | 187（48 子路径） | **不迁入**：由 Rust 导出公开 DTO 与 `assistant-api/` 解码器替代 |
| `@rome-os/rome-web-components` | [packages/web-content/src](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web-content/src) | 6 | 6 | — | 6 | **不迁入**：仅服务新闻项/外链预览卡片 |
| `@rome-os/node-ui` | [packages/rome-node-ui/src](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/rome-node-ui/src) | 21 | 18 | — | 6 | **不迁入**：节点监控与设备管理面板（P4 牧马人前无消费者） |

> 注：排除 `*.test.*`、`*.spec.*`、`*.stories.*`、`*.verify.*` 及 `__tests__/`、`test/`、`tests/`、`dev/`、`mock/` 后，核心 UI 生产代码合计 **769 个文件 / 137,323 行**；另有 `packages/web/public` 96 个静态资源文件。

### 1.2 全量 769 个生产文件迁移比例

| 处置类别 | `packages/ui` | `packages/web` | 合计文件 | 文件占比 | 合计行数 | 行数占比 | 说明 |
|---|---:|---:|---:|---:|---:|---:|---|
| **直接保留 / 轻度改名 (保留)** | 61 | 115 | **176** | **22.9%** | 16,888 | 12.3% | 基础组件库、Token、主题引擎、纯 Markdown/气泡/滚动/IME 等；其中 `web/components/ui` 含 36 个薄 re-export 文件，迁入后可直接省去 |
| **抽壳改造 / 重写数据层 (改造)** | 0 | 170 | **170** | **22.1%** | 41,878 | 30.5% | 保留布局与交互，剥离 HTTP/SSE/Electron/第三方 Provider，接入 Flowy IPC v1 与 `assistant-api` |
| **明确排除 / 暂缓 (不迁入/按需)** | 2 | 421 | **423** | **55.0%** | 78,557 | 57.2% | 第三方模型登录、Sessions 运营、项目树、工作区文件编辑器、Routines、Memory、Assistants、App Store、Connections、Devices、VNC、语音、分享页、访客页、Sync、Trace、繁中词条等 |
| **合计** | **63** | **706** | **769** | **100%** | **137,323** | **100%** | **进入首版迁移范围 = 346 文件（45.0%）/ 58,766 行（42.8%）**；去掉 36 个薄转接文件后，**净需维护上游源码约 310 文件** |

### 1.3 迁移范围内的实际耦合剥离面

全量 `packages/web/src` 虽有 102 个文件含 `fetch`、22 个含 WS/SSE、25 个含 Electron 桥接，但剔除 421 个不迁入文件后，**真正进入迁移范围的 285 个 `web` 文件中需剥离的外部耦合精准收敛如下**（逐文件标记见 [FRONTEND-INVENTORY.md](FRONTEND-INVENTORY.md)）：

| 需剥离耦合类型 | 在 285 迁移文件中的命中数 | 替换目标 |
|---|---:|---|
| `@rome/api-types` 类型导入 | 61 | `frontend/assistant-web/src/assistant-api/` 公开 DTO 解码器 |
| `fetch` / `fetchJson` / `apiFetch` | 20 | `frontend/desktop-bridge/` 具名 Tauri `invoke` 命令 |
| Provider 关键词直接命中 | 13 | [PROVIDER.md](PROVIDER.md) 四类公开数据（A/M/E/U），与 [PROVIDER-INVENTORY.md](PROVIDER-INVENTORY.md) 13 个替换文件完全一致 |
| WebSocket / SSE / LiveEvents | 9 | `desktop-bridge` 订阅 `pa-changed` / `pa-text` 事件 + 水位对账 |
| Electron `window.rome` / `electron-shell` | 7 | Tauri 窗口生命周期、文件选择/拖入（`pa-selected`）与本地语言同步 |
| `@radix-ui/react-icons` | 3 | 统一替换为 `lucide-react` |

---

## 二、目标前端三层物理架构与边界

按 [AGENTS.md](../AGENTS.md) 与 [TDD.md](TDD.md) B1 门禁，前端在仓根 Bun 工作区下拆为三个独立包，**单向依赖且由静态导入检查阻断越界**：

```text
frontend/
├── design-system/                 # 纯视觉与交互原语（仅依赖 React/Radix/Tailwind/Streamdown/Lucide）
│   ├── src/
│   │   ├── tokens/                # styles.css、markdown.css、theme.ts、themes.ts、typography-roles.ts
│   │   ├── primitives/            # 源自 @rome-os/ui 的 40+ 基础组件 + web/components/ui 5 个本地扩展
│   │   ├── markdown/              # markdown.tsx、markdown-plugins.ts、code-highlighter(+worker)、diagram-renderer
│   │   └── hooks/                 # 纯 DOM/交互 Hook（use-theme、use-composed-input、use-stick-to-bottom 等）
│   └── fonts/                     # 本地打包的 Funnel Sans / Petrona / IBM Plex Mono (.woff2) + OFL-1.1 声明
│
├── desktop-bridge/                # 唯一允许导入 @tauri-apps/* 的传输层（禁止含任何业务状态）
│   └── src/
│       ├── invoke.ts              # 封装 {v:1, requestId, epoch, body} 与 ok/error 解包
│       ├── events.ts              # 订阅/卸载 pa-changed、pa-text、pa-selected
│       └── epoch.ts               # 连接代际校验，丢弃过期代际包与过时分页/预览
│
└── assistant-web/                 # Flowy PA 产品应用（禁止直接导入 Tauri，禁止读取凭据）
    └── src/
        ├── assistant-api/         # A/M/E/U 与 P1 DTO 的 Zod 严格解码器、错误分类映射、只读 Query hooks
        ├── shell/                 # AuthGate、极简 FlowyShellLayout、ProfileMenu、PageShell
        ├── auth/                  # LoginPage（邮箱 + input-otp 验证码）、登出锁屏
        ├── chat/                  # 主聊 + 右侧任务分栏（FreeGrid/ToolWorkspace 改造）、Composer、任务卡/等待卡/审批卡/异常卡
        ├── library/               # 自建：资料库聚合列表（pa_library_get）、搜索、按任务/版本区分、回原委托
        ├── reader/                # 静态文件阅读器（FilePreview 改造 + HTML CSP 安全壳 + 2 MiB 边界）
        ├── usage-dashboard/       # P2：用量总览、趋势图、推理来源、本机归因与明细（源自 ProjectDashboard）
        ├── settings/              # 精简设置弹窗（账号、外观双主题、双语、诊断导出）
        └── i18n/                  # i18next 同步初始化 + 清洗后的 en / zh-CN 词条
```

**B1 静态依赖红线**：
- `design-system` **不得导入** `desktop-bridge`、`assistant-web`、`@tauri-apps/*` 或业务状态。
- `assistant-web` **不得直接导入** `@tauri-apps/*`，全部宿主调用经 `desktop-bridge`，全部数据解码经 `assistant-api/`。
- `flowy_apps/morning-brief/frontend/`（P3）通过静态挂载接入 `assistant-web` 导航，自有 `morning-brief-api.ts` 调用 `desktop-bridge`，不直接读写 PA 核心状态。

---

## 三、UI 与工程迁移 12 项细则

### 1. 整体页面布局、导航与侧边栏

- **上游结构**：[`RomeShellLayout.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/shell/RomeShellLayout.tsx) 为双列侧栏（左侧 64px/192px Rail + 中间 256px `RecentChats` 聊天列表）加内容区；聊天页内由 [`FreeGrid.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/FreeGrid.tsx) 与 [`ToolWorkspace.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/ToolWorkspace.tsx) 提供主聊与右侧分栏。
- **裁剪与重构方案**：
  - **移除整套多话题与生态壳层**：不迁入 `RecentChats`、`AppGrid`、`RecentAppsRail`、`ChatSearchDialog`、`DesktopTitlebar`（Electron 顶栏）、`UpgradeIndicator`、`SwitchRomeItem`、`use-swipe-sidebar`、`use-chat-peek`。
  - **保留视觉几何与骨架**：沿用 1px `border-strong` 区域分隔、36px 导航行高（`--row-h`）、12px 导航圆角、底部 `ProfileMenu`（头像入口）。左侧栏收敛为单列极简导航：**主聊（含在途任务入口）**、**资料库**、**晨报（P3）**；左下角头像菜单进入 **用量与积分**、**设置**、**退出登录**。
  - **保留主聊双栏工作区**：改造 `FreePage` / `FreeGrid` / `ToolWorkspace`，宽屏下主聊常驻左侧，点击任务卡、任务菜单或原委托成果时在右侧分栏展开独立任务会话（Task Chat）或静态文件阅读器，窄屏（`<768px`）切为单栏叠加返回。

### 2. 基础 UI 组件库（逐组件归类）

基础组件主体位于 [`packages/ui/src`](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src)（43 公开导出模块），另合并 `packages/web/src/components/ui/` 中 5 个本地扩展组件（剔除仅做薄 re-export 的 36 个壳文件与 `safari.tsx`）：

| 分组 | 迁入 `frontend/design-system/` 的组件 | 数量 | 阶段与备注 |
|---|---|---:|---|
| 表单与输入 | `button`, `button-group`, `icon-button`, `input`, `input-otp`, `textarea`, `checkbox`, `radio-group`, `select`, `switch`, `toggle`, `field`, `layout-form` | 13 | **P0**：`input-otp` 直接承载邮箱验证码登录 |
| 浮层与导航 | `dialog`, `sheet`, `popover`, `dropdown-menu`, `context-menu`, `tooltip`, `hover-card`, `tabs`, `segmented-control`, `toolbar`, `breadcrumb`, `sonner`, `command` | 13 | **P0**：`command`（依赖 `cmdk`）如首版不做快捷键面板可暂缓 |
| 展示与容器 | `card`, `alert`, `badge`, `avatar`, `separator`, `skeleton`, `spinner`, `empty-state`, `table`, `list-row`, `layout-list`, `page`, `scroll-area`, `scroll-edges`, `progressive-blur`, `filter-chip-group` | 16 | **P0** |
| 本地扩展合并 | `data-table`, `kbd`, `mobile-backdrop`, `stepper`, `tile` | 5 | **P0/P2**：用于用量明细表、设置项与引导步骤 |
| 专项能力 | `markdown`（含 `markdown-plugins`, `code-highlighter`, `code-highlighter.worker`, `diagram-renderer`, `mermaid-download-menu`）, `timestamp`, `keyboard-submit`, `ui-scale`, `portal`, `portal-container`, `cn`, `control-size`, `typography-roles`, `token-contract` | 10 组 | **P0/P1**：`keyboard-submit` 处理 IME 组字回车；`timestamp` 对接 Flowy 三类时区 |
| 暂缓（按需） | `calendar`（依赖 `react-day-picker`）, `shadow-scroll`（Shadow DOM App 专用） | 2 | 首版 P0/P1 不引入，P3 提醒/晨报确需日历时再引入 |

> **版本锁定红线**：依据上游 [`packages/web/AGENTS.md`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/AGENTS.md)，`@radix-ui/react-dialog` 在全工作区必须严格锁定同一版本且仅保留单一副本，防止 `@radix-ui/react-dismissable-layer` 双实例导致关闭弹窗后 `document.body.style.pointerEvents` 残留为 `none`。

### 3. CSS、设计变量、颜色与间距

Rome 根部 [`DESIGN.md`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/DESIGN.md) 与 [`packages/ui/src/styles.css`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/styles.css)（957 行）采用 **Tailwind CSS v4 `@theme inline` 语义令牌架构**：
- **全部保留**：4px 间距步进（0–96px）、控件高度（`xs=24 / sm=28 / md=32 / lg=44px`）、同心圆角（`4/8/12/16/full` 与控件 `8/10/12px`）、**7 个固定字体角色**（`text-display`、`text-title`、`text-section`、`text-composer`、`text-ui`、`text-badge`、`text-aux`）、Markdown 排版节奏变量、以及全部语义颜色与状态组（`background`/`chat-canvas`/`app-canvas`/`surface`/`surface-muted`/`surface-elevated`/`primary` 与四组 `destructive`/`success`/`warning`/`info` 的 `*-bg`/`*-fg`/`*-border`）。
- **组件编码铁律**：组件只允许使用语义类（如 `bg-surface`、`text-muted-foreground`、`border-border`），禁止写原始色值或色阶（如 `bg-gray-100`、`bg-black/40`）；聚焦态统一使用完整轮廓公式 `outline-1 outline-offset-0 outline-transparent focus-visible:outline-solid focus-visible:outline-ring/50`。
- **`globals.css`（1,223 行）裁剪清单**：
  - **保留区块**：`.prose` 语义重映射、`[data-chat-code-block]` 折叠卡覆写、`.rome-live-caret` 流式呼吸光标、`[data-chat-bubble]:has(...)` 富文本内边距自适应、`.rome-bubble-on-primary` 发送气泡反色、`[data-task-link]` 行内任务芯片、`.rome-typing-dot` / `.rome-bubble-pending` / `[data-arrival]` / `.rome-empty-rise`（全部含 `prefers-reduced-motion` 降级）。
  - **删除区块**：`rome-mascot-*`（吉祥物动画）、`voice-input-*`（语音输入）、`rome-upgrade-row`（升级条）、`rome-advanced-easter-egg-*`（彩蛋）、`iOS WKWebView` safe-area 兼容变量与 `@rome-os/rome-web-components` / `@rome-os/node-ui` 样式导入。

### 4. 字体、图标、静态资源与许可

- **字体（P0 必须本地化）**：
  - 上游 [`index.html`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/index.html) 通过 `https://fonts.googleapis.com` 外链加载 `Funnel Sans`（300–700）、`Petrona`（400–700 + italic）、`IBM Plex Mono`（400–600）；中文回退系统字体栈（`PingFang SC / Microsoft YaHei / Noto Sans CJK SC`）。
  - **Flowy 强制要求**：Tauri Windows 桌面端严禁外链 Google Fonts（离线与境内网络不可用，且违反 [TDD.md](TDD.md) W09 零外部请求要求）。P0 必须通过 `@fontsource/*` 或静态 `.woff2` 文件打入前端包，并在仓根 `NOTICE` 与 W09 来源表中登记三款字体的 **SIL Open Font License 1.1 (OFL-1.1)**；注意中文系统字体不提供 `font-weight: 500`，中文界面层级须辅以颜色、间距与字号角色区分。
- **图标收口**：
  - 统一使用 `lucide-react`（ISC License）。迁移范围内仅有 3 个文件（`shell/RomeShellLayout.tsx`、`shell/builtin-nav.ts`、`components/chat/entries/TaskChatCard.tsx`）使用了 `@radix-ui/react-icons`，替换后彻底移除 `@radix-ui/react-icons`。
- **静态资源（`packages/web/public/`，96 文件）**：
  - `service-icons/`（70）、`provider-logos/`（5）、`trace-icons/`（5）、`assets/guides/`（2）、Rome PWA 图标/清单（6）——**全部不迁入**；`builtin-icons/`（8）由 `lucide-react` 或 Flowy 自绘图标替代；应用图标与窗口标识全部使用 Flowy 自有品牌资源。

### 5. 深浅色主题

- **复用实现**：直接复用 [`lib/themes.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/themes.ts)（语义映射结构）+ [`lib/theme.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/theme.ts)（`buildThemeCss` 与 `<style>` 注入）+ [`hooks/use-theme.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-theme.tsx)（`light | dark | system` 监听）+ `index.html` 首屏防闪烁内联脚本（保留 `@import`/`url()` 过滤防护）。
- **Flowy 适配**：
  - 将 `localStorage` 键（`rome-theme` / `rome-theme-name` / `rome-theme-css-5`）与 `<style id="rome-theme-tokens">` 替换为 Flowy 命名。
  - 首版无需全量暴露上游 7 套主题（`ember/ash/slate/sky/mint/lavender/blossom`），建议精简为 1–2 套（如默认暖色 `ember` + 中性 `slate`，或 1 套 Flowy 品牌主题），同步精简 `components/markdown.tsx` 中的 Mermaid sRGB 映射表。

### 6. 国际化（i18n）

- **复用框架**：上游 [`i18n/index.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/i18n/index.ts) 已基于 `i18next` + `react-i18next` 实现同步内联加载（`initAsync: false`）、自动语言归并（`zh* → zh-CN`，其余 `→ en`）和 `<html lang>` 同步，直接复用框架并去除 `zh-TW`（`opencc-js`）及 Electron 语言同步桥。
- **词条裁剪与映射（原每语 2,948 Key）**：

| Namespace | 原 Key 数 | 处置 | 改造内容 |
|---|---:|---|---|
| `common.json` | 335 | 裁剪改造 | 去除 Rome/Guardian 品牌术语，统一 Flowy 命名与通用动作 |
| `auth.json` | 75 | 重写 | 适配邮箱验证码登录、登出锁屏、重新认证与切号提示 |
| `chat.json` | 876 | 裁剪改造 | 删模型选择/分享/分支/语音/Agent 提及，补齐 Flowy 任务实收、修订版本、等待/审批及 `E` 异常 `messageKey`、`M` 能力 `reasonKey` |
| `files.json` | 189 | 裁剪扩展 | 删在线编辑与目录移动，补齐资料库来源/版本与 2 MiB 静态预览提示 |
| `settings.json` | 934 | 大幅裁剪 | 仅留通用、外观、语言、账号与关于，删 AI Tools/团队/连接/设备/订阅 |
| `usage.json` | 新建 | **新建** | 承接 [USAGE-CENTER.md](USAGE-CENTER.md) 全部指标、周期、部分/未知态文案 |
| `activity`/`apps`/`onboard`/`routines` | 539 | **不迁入** | P3 晨报词条独立归属 `flowy_apps/morning-brief/frontend/` |

- **承接旧仓词义**：按 [CRATES.md](CRATES.md) 提取旧 `flowy-i18n` 中 PA 错误类别与状态词义，与 Rust 公开 `messageKey`/`reasonKey` 一一对应，并在 CI 检验 `en` 与 `zh-CN` Key 集合严格对称、无残留第三方品牌引导词（PV04）。

### 7. 路由与页面组织

上游 [`App.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/App.tsx) 包含 30 个页面文件和 35+ 条路由。Flowy PA 使用 `react-router-dom` v7（桌面静态资源建议 `HashRouter` 或受控路由，防止刷新失焦）收敛为 **6 个核心入口**：

| Flowy PA 路由 | 来源与方式 | 阶段 | 边界约束 |
|---|---|---|---|
| `/login` | 改造 `LoginPage.tsx` | P0 | `AuthGate` 强制拦截；邮箱 + 验证码两步流；无访客/回调/引导页 |
| `/`（主聊与右侧任务/阅读分栏） | 改造 `FreePage.tsx` + `FreeGrid.tsx` + `ToolWorkspace.tsx` | P0/P1 | 唯一主入口；支持从原委托直达右侧任务会话与成品阅读 |
| `/library`（资料库） | **新建** + 复用 `FilePreview` | P1 | 消费 `pa_library_get`，只读已受理上传与公开成果，禁止扫盘 |
| `/usage`（用量与积分） | 从 `ProjectDashboard.tsx` 提取重组 | P0/P2 | 头像菜单进入；P0 验契约与余额，P2 接全量图表与归因明细 |
| `/settings`（弹窗） | 精简 `SettingsDialog.tsx` + `SettingsTabPage.tsx` | P0 | 沿用 `useSettingsBackdrop` 覆盖式弹窗，仅留外观/语言/账号/诊断 |
| `/apps/morning-brief` | 静态挂载新建页（参考 `example_apps/morning-brief`） | P3 | 查历史不触发推理，生成走同一领域动作 |

**明确移除的 25 个上游页面**：`ConnectPage`、`OnboardPage`、`CallbackPage`、`JoinPage`、`SharePage`（及 `pages/share/*`）、`AssistantsPage`、`MemoryPage`、`ProjectsPage`、`RoutinesPage`、`RoutineDetailPage`、`SessionsPage`、`SessionsOverview`、`SessionsTrendChart`、`AppsIndexPage`、`AppDetailPage`、`AppEmbeddedPage`、`AppFullPage`、`AppInstallConfirmPage`、`AppRemixConfirmPage`、`DesktopPage`、`DeviceConnectPage`、`ConnectAccountPage`、`ConnectionDetailPage`、`DeviceActivityPage`、`ActivityHeader`。

### 8. 状态管理、Hooks 与通信层替换

- **状态架构实情**：`zustand` 在上游仅用于不迁入的 `file-browser` 目录编辑器（2 个文件），**Flowy 首版移除 `zustand`**。核心应用沿用 **`@tanstack/react-query`（只读查询缓存）+ 精简 React Context + 自定义 Hooks**。
- **通信层彻底替换**：
  1. 废弃上游全部 HTTP/SSE/WS/Electron 传输代码（`chat-api.ts`、`chat-sse.ts`、`fetch-json.ts`、`live-events.ts`、`use-live-events.ts`、`use-sse-events.ts`、`electron-shell.ts`）。
  2. `frontend/desktop-bridge/` 统一封装 `invoke(command, { request: { v:1, requestId, epoch, body } })` 及事件 `pa-changed` / `pa-text` / `pa-selected`；先订阅事件再读快照，维护单调水位 `seq` 与最新 `epoch`，自动丢弃旧代际响应与过时分页/预览。
  3. `frontend/assistant-web/src/assistant-api/` 使用 `zod` 严格校验所有公开载荷，缺必填、错版本或非法类型直接报协议异常，未知枚举安全降级为“待核实”且不触发写入（PV01）。
- **`QueryClient` 安全红线**：
  - 仅承载只读视图查询；写操作一律禁用自动重试（`retry: 0`），丢回包须按原 `inputId` 调用 `pa_input_get` 核对（IN01）。
  - 登出、切号、会话失效或 `STALE_EPOCH` 时，立即锁屏并执行 `queryClient.clear()`、清理输入框草稿与在途订阅（PV02 / UC04）。
- **Hooks 分级（67 个生产 Hook）**：直接保留 19 个纯 DOM/交互 Hook（含关键的 [`use-composed-input.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-composed-input.ts) 中文 IME 组字、拖拽 `use-file-drop-area.ts`、吸底滚动 `use-stick-to-bottom.ts`、分栏缩放 `use-pane-resize.ts` 等）；重接 IPC 12 个；丢弃 36 个。

### 9. Markdown、代码块、消息渲染与吞错清理

- **保留 Markdown 三层渲染链**：
  1. `@rome-os/ui/markdown`（[`packages/ui/src/markdown.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/markdown.tsx)）：基于 `streamdown` + `@streamdown/code`（Shiki Web Worker 防卡顿）+ `@streamdown/math` / `katex` + `@streamdown/cjk` + `pele`（Mermaid 懒加载与主题同步），原生支持 `inert` 静态安全模式。
  2. `components/markdown.tsx`：Mermaid 主题 sRGB 映射与链接拦截（外链改走受控系统打开）。
  3. `ChatMarkdown.tsx` + `ChatCodeBlock.tsx` + `ChatBubble.tsx`：保留折叠代码块、折叠态记忆、行内 `#hex` 色块和流式光标；移除 `ChatCodeBlock` 内 Rome 专属的 `picture_set` 与 `element_pick` 围栏分支。
- **公开消息渲染映射**：严格按 [IPC-CONTRACT.md](IPC-CONTRACT.md) 的 `Message.origin`（`user / main / work / forward / report / notice`）与 `Task.waiting` 渲染，保留 `TaskChatCard`、`QuestionCard`、`ApprovalCard`、`ErrorEventView`、`ProviderFailureCard`（更名为任务异常卡），**不迁入** `ThinkingBlock`、`ToolCallView`、`ToolUseBlock`、`ToolResultBlock`、`TraceJsonView`、`AiToolsCard`。
- **必须拆除的 PV07 吞错路径**：逐一核对并改写 [`chat-view.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/chat-view.ts)、[`parse-entries.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/parse-entries.ts)、[`ConciergeGroup.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ConciergeGroup.tsx)、[`entries/render.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/render.tsx)、[`concierge-groups.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/concierge-groups.ts) 中的专用卡片抑制过滤、整组删错与混合消息降级 notice 逻辑，确保同一故障按请求与对象去重、不吞并发独立错误与正文。

### 10. 资料库新建与静态文件阅读器安全方案

- **放弃 `components/file-browser/`（29 文件，5,166 行）**：上游该目录是面向磁盘目录树的 IDE 风格编辑器（耦合 `monaco-editor`、Zustand 自动保存、文件监听和目录增删改），与 Flowy“无目录树、只读受控资料与成品、不改用户原件”冲突，仅取 `DropOverlay` 和 `FileView` 头部布局参考。
- **新建资料库视图（`assistant-web/src/library/`）**：
  - 消费 `pa_library_get({ cursor, query })`，分列 `upload` 与 `output`、标注来源任务/版本/时间，同名不合并、历史版不自动跳最新，支持回原委托与预览；取消项与任务私稿不可见（LIB01）。
- **改造静态阅读器（基于 [`file-preview.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/file-preview.tsx)）**：
  - 移除 `FileAskRome`/`FrameAskRome` 与 `MonacoFileEditor`，P1 消费 `pa_asset_open` / `pa_upload_open` 返回的受限文本 `Preview = { ref, text }`（2 MiB 边界内、等于、超限分别处理，AT02），附“调用系统程序打开”动作。
  - 首版预览格式矩阵：

| 格式 | 渲染实现 | 安全与边界控制 |
|---|---|---|
| Markdown (`.md`/`.mdx`) | `@rome-os/ui/markdown`（`inert` 或受控外链模式） | 不自动加载未授权远端图片，链接点击经宿主核验 |
| 表格文本 (`.csv`/`.tsv`) | 复用 `lib/file-preview.ts` 零依赖解析器 | 上限 50 列 × 200 行只读表格，无公式执行 |
| 纯文本 / 代码 | 轻量等宽只读视图（不引入 `monaco-editor`） | 2 MiB 上限，超限提示改用系统打开 |
| 静态 HTML (`.html`/`.htm`) | `<iframe srcDoc={safeHtml} sandbox="" />` | **必须加固 CSP（见下方红线）**，严禁 `allow-scripts` / `allow-same-origin` |
| 图片 | 受控本地预览 URL + `react-medium-image-zoom` | 仅限已核验 `AssetRef`/`Upload`，不放行任意磁盘路径 |
| DOCX / XLSX / PDF | P1 视后端真实解析支持按需延后，未支持明示并引导系统打开 | 注意上游 `xlsx` 来自非 npm 外链 tarball，未完成许可与安全核查前不引入 |

> **HTML 静态预览安全红线（W09）**：上游 `FilePreview` 在 `runPages={false}` 时仅设置 `<iframe srcDoc={text} sandbox="" />`，可阻断脚本执行，但**无法阻止文档内的 `<img src="https://...">`、`<link rel="stylesheet">` 或 CSS `url()` 发起外部网络请求**。Flowy 必须在注入 `srcDoc` 前于头部前置严格 CSP：`<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:;">`，并做回归测试验证零脚本执行与零外部请求。

### 11. 前端依赖包裁决与构建链

- **工作区与构建器**：按 [AGENTS.md](../AGENTS.md) 在仓根维护单一 Bun 工作区与冻结 `bun.lock`（不引入 pnpm）。打包器在 **Rsbuild 2**（零成本承接上游 Tailwind v4 + Shiki Worker 配置）与 **Vite 6**（与 Tauri v2 生态最契合，需微调 Worker 与 SVGR 插件）中由任务 00/03 拍板其一。
- **第三方依赖全量裁决**（逐包版本、许可与引用数见 [FRONTEND-INVENTORY.md](FRONTEND-INVENTORY.md)）：
  - **P0 必留**：`react` (19)、`react-dom` (19)、`react-router-dom` (7)、`@tanstack/react-query` (5)、`zod` (4)、`i18next`、`react-i18next`、`i18next-browser-languagedetector`、`tailwindcss` (4)、`@tailwindcss/postcss`、`@tailwindcss/typography`、`class-variance-authority`、`clsx`、`tailwind-merge`、15 个 `@radix-ui/react-*` 原语、`lucide-react`、`sonner`、`input-otp`；仅在 `desktop-bridge` 新增 `@tauri-apps/api`。
  - **P1 必留**：`streamdown`、`@streamdown/code`、`@streamdown/math`、`@streamdown/cjk`、`katex`、`pele`、`react-medium-image-zoom`、`date-fns`（`motion` 仅在 2 处使用，可评估改用纯 CSS 过渡移除）。
  - **P2 延后**：`recharts` (3)（仅 U2 用量图表引入）。
  - **按需评估**：`cmdk`、`react-day-picker`、`@tanstack/react-form`、`docx-preview`、`xlsx`。
  - **明确移除（12 项）**：`@rome/api-types`、`@rome-os/node-ui`、`@rome-os/rome-web-components`、`@a2ui/react`、`@a2ui/web_core`、`@novnc/novnc`、`@monaco-editor/react`、`monaco-editor`、`zustand`、`ajv`、`@radix-ui/react-icons`、`opencc-js`。

### 12. UI 视觉还原与自动化门禁

- **复用上游静态门禁思路**：上游 `scripts/check-token-contract.mjs`、`check-tailwind-policy.mjs`、`check-padding-scale.mjs`、`check-radius-values.mjs` 可提炼为 Flowy 前端 CI 检查，在构建阶段拦截硬编码色值、非法间距与漏配语义令牌。
- **开发态样本画廊**：仅在 `import.meta.env.DEV` 条件下挂载轻量组件/状态预览页，读取 [contract-v1.examples.json](contract-v1.examples.json) 核对空态/加载/报错/双主题/双语；生产构建静态消除该分支，确保零测试夹具入包（B1）。
- **视觉验收矩阵**：对 **5 个核心页面**（登录门、主聊+任务双栏、输入框+附件草稿、资料库+静态阅读器、用量中心）按 **Light/Dark × `zh-CN`/`en` × 宽窗（1280px）/窄窗（768px）** 建立基准截图与布局不变量检查（文字截断、滚动吸底、IME 组字不误发、无横向溢出、对比度达标）。

---

## 四、分阶段迁移排程与复核方法

### 4.1 对齐任务书（[WORK-ORDERS.md](WORK-ORDERS.md)）

| 任务单 / 阶段 | 写入范围 | 迁入核心文件 | 自建核心部分 | 放行门禁 |
|---|---|---|---|---|
| **03 · P0** | `frontend/design-system/`<br>`frontend/desktop-bridge/`<br>`frontend/assistant-web/` | `@rome-os/ui` 核心组件与 `styles.css`、主题引擎、精简 `RomeShellLayout`/`AuthGate`/`ProfileMenu`/`LoginPage`/`SettingsDialog`、`i18n` 框架、本地字体与许可表 | Tauri `desktop-bridge`、00A（A/M/E/U）Zod 解码器、邮箱验证码流、切号缓存清空 | B1、PV01–04、W01/02/06、W09（来源/双主题/双语） |
| **12 · P1** | `assistant-web/src/chat/` | `FreeGrid`/`ToolWorkspace`、`Chat`/`MessageList`/`ConciergeTranscript`/`ConciergeGroup`/`ChatMarkdown`/`ChatCodeBlock`、`ChatComposer`/`ConciergeComposer`/`use-composed-input`、`TaskChatCard`/`TaskList`/`QuestionCard`/`ApprovalCard`/`ErrorEventView`/`ProviderFailureCard` | 接入 `pa_input_submit/get`、`pa_messages_get`、`pa_snapshot_get`、`pa-changed`/`pa-text` 水位对账、拆 PV07 吞错过滤 | IN01/02、TC01–03、PV05–08、W03–05 |
| **13 · P1** | `assistant-web/src/library/`<br>`assistant-web/src/reader/` | `PendingUploadsList`/`FileChip`/`DropOverlay`/`use-file-drop-area`、`FilePreview` | 接入 `pa_upload_*`、`pa_library_get`、`pa_asset_open`；新建资料库页；HTML 静态阅读器 CSP 加固与 2 MiB 边界 | AT01/02、FS01、LIB01、W09（HTML 安全） |
| **U2 · P2** | `assistant-web/src/usage-dashboard/` | `ProjectDashboard` 卡片/趋势图/明细布局、`project-usage-totals` 测试场景、`UsageSummaryView` | 引入 `recharts`、接入 `pa_usage_get` 与分页明细、单来源隐藏占比、未知不补零、大整数精确悬停 | UC01–09、PV11 |
| **32 · P3** | `flowy_apps/morning-brief/frontend/` | 参考 `example_apps/morning-brief/src/web/App.tsx` | 静态挂载导航、`morning-brief-api.ts` 具名 IPC、空历史/来源回跳/不重复生成 | MB01–07、ACT01、PV12、UC10 |

### 4.2 盘点复核口径

上游源码更新后，可在固定提交下复跑以下只读统计口径核实文件数与耦合变化：
- 扫描范围：`packages/web/src` 与 `packages/ui/src`，排除 `*.test.*`、`*.spec.*`、`*.stories.*`、`*.verify.*` 及 `__tests__/`、`test/`、`tests/`、`dev/`、`mock/`。
- 耦合扫描项：`fetch(|fetchJson|apiFetch`、`new WebSocket|EventSource|/ws/|useLiveEvents|useSseEvents|chat-sse`、`window.rome|electron-shell|isElectronShell`、`@rome/api-types`、`@radix-ui/react-icons`，以及 [PROVIDER-INVENTORY.md](PROVIDER-INVENTORY.md) 规定的 Provider 正则。

---

## 五、开工前需确认的 6 项工程决策

1. **锁定唯一上游提取 SHA**：明确任务 03 开始统一以 `7a2e7456b` 作为唯一上游提取基线，写入 W09 逐文件来源表，避免多 SHA 混杂。
2. **打包器选型（Rsbuild 2 vs Vite 6）**：在仓根 Bun 工作区下确定统一前端构建器，并在任务 00 冻结脚本与 CI 入口。
3. **品牌主题与字体**：确定沿用 `Ember` 暖纸色系 + 本地化打包 `Funnel Sans / Petrona / IBM Plex Mono`（OFL-1.1），还是采用 Flowy 独立配色与字体方案。
4. **P1 预览器支持范围**：确认首版是否严格收敛为 **纯文本 + Markdown + CSV/TSV + CSP 加固静态 HTML + 图片**，暂缓 `docx-preview` 与 SheetJS `xlsx`（其他格式统一引导系统打开）。
5. **CSS 自定义属性前缀**：确认是否将内部变量 `--rome-*` 批量更名为 `--flowy-*`，或仅在用户可见文本、存储键与包名上完成品牌切换。
6. **W09 来源清单自动化**：确认是否将 [FRONTEND-INVENTORY.md](FRONTEND-INVENTORY.md) 升级为机器可校验的 JSON/Markdown 来源清单，在 CI 中核验迁入文件与许可声明完整性。
