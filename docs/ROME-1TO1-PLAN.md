# Flowy PA · Rome 前端 1:1 目录迁移与逐文件改造主计划（v3 最终封板版）

> **核心定位**：**Rome 提供视觉实现和本地交互，PA 保持产品语义、业务能力和权威状态。**
>
> **双红线铁律**：
> 1. **禁止自由发挥重设计 UI**：本次任务为 Rome 前端源码复刻。所有已有 Rome 原始实现的展示功能，必须优先从对应原文件复制并做减法改造。禁止以代码更简洁、现有测试更容易通过、降低依赖数量、开发速度更快或个人设计偏好为由，重新编写简化版组件。任何偏离 Rome 原始展示实现的修改，必须记录具体原因。
> 2. **禁止机械覆盖 PA 正确产品行为**：即便代码不含 `fetch` 或 IPC，也可能藏着关键业务规则（如数量截断、筛选、消息与附件绑定、版本与代际校验）。同名文件必须先核对双方产品职责，PA 业务能力缺失只登记，不自行补齐。

---

## 一、最终拍板的八项核心架构决策

经对 [`boundaries.ts`](../frontend/checks/boundaries.ts)、[`production.ts`](../frontend/checks/production.ts)、[`provenance.ts`](../frontend/checks/provenance.ts) 及初版 96 个 Rome Web TS/TSX 计划文件的 AST 实测校验（`@/` 占 624 处 / `./` 132 处 / `../` 仅 25 处），最终敲定如下决策：

| 决策项 | 最终决定 | 核心理由 |
|---|---|---|
| 包依赖一次性迁移 | **保留** | 全量递归扫描后再集中裁决，避免按页面零散装包 |
| 源码按目录批量复制 | **保留** | 先提取到仓根 `.scratch/rome-staging/` 隔离区，不污染编译与 Tailwind 扫描 |
| 以原文件为单位做减法 | **保留** | 保证 1:1 视觉与交互还原的根本手段 |
| 完整镜像 Rome 目录结构 | **取消** | 80% 导入为 `@/` 而非 `../`，镜像会破坏现有测试与 B1 精确路径白名单并制造双轨目录 |
| 预先建立 36 个 UI 薄转接壳 / 临时 re-export 壳 | **取消** | 徒增几十个空壳文件与 W09 维护成本，统一改由轻量 AST 脚本映射导入 |
| 轻量 TypeScript AST 转换工具 | **采用** | 复用仓库已有 `typescript` API，以 **100–150 行**为参考，专注机械性 import 转换与缺口检测 |
| 立即全面放开 `boundaries.ts` 白名单 | **取消** | 优先沿用 PA 通过 `@flowy/design-system` 统一提供组件与图标的架构；确需扩充白名单时集中审定并补测试 |
| 直接 cherry-pick PR `#885` 登录接线 | **取消** | 该分支改动了 `assistant-api/session.ts` 属 PA 业务变更，由独立任务合入主线；本分支严格只读 PA 业务，继续用工作区预览推进并在 P0 提前核对正式入口上下文 |

---

## 二、文档职责分工、基线与范围边界

### 2.1 文档职责唯一划分（P0 第一步同步收口，消除口径冲突）

| 文档 | 唯一职责 |
|---|---|
| [`AGENTS.md`](../AGENTS.md) | 强制执行规则、双红线铁律与业务只读约束 |
| [`docs/ROME-1TO1-PLAN.md`](ROME-1TO1-PLAN.md)（本文） | **本轮 Rome 前端 1:1 迁移唯一主执行计划** |
| [`docs/ROME-REBUILD.tsv`](ROME-REBUILD.tsv) | 经 P0 递归扫描与职责分类后的逐文件执行清单 |
| [`docs/ROME-PACKAGES.tsv`](ROME-PACKAGES.tsv) | 经 P0 递归依赖扫描裁决后的一次性依赖处理清单 |
| [`docs/ROME-REBUILD.md`](ROME-REBUILD.md) | 分支基线、恢复点分支、业务缺口台账（`G001...`）与批次验收记录 |

### 2.2 基线与明确排除范围
- **上游唯一基线**：Rome `7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b`，只读归档位于 [`frontend/rome/`](../frontend/rome/)（2,108 项）。保留 MIT、NOTICE 与第三方许可声明，禁止直接从归档导入或运行生产代码。
- **执行工作树**：`C:\code\flowy\pa-rome-rebuild`（分支 `feat/pa-rome-rebuild`）。旧分支均保留于 `backup/rome-rebuild/*` 本地分支，仅作只读对照。
- **纳入范围**：前端基础设施（Design System、CSS、双主题、本地字体、Markdown/Mermaid、双语）+ **V01–V10** 全量核心模块。
- **明确排除（不复制、不修改、不装依赖）**：
  1. **V11 晨报应用**（`flowy_apps/morning-brief/`）；
  2. 上游非 PA 域：多模型供应商/CLI 切换、第三方 SaaS 连接器/OAuth、Git/GitHub 同步、Monaco 代码编辑器与目录管理、`SessionsPage` 运营监控、公开分享/访客/邀请页、本地 `OnboardPage`、远程 VNC 桌面、Node 集群（`rome-node-*`）、Electron 壳（`desktop-base-web`）、动态外部 App SDK 与开发画廊。

---

## 三、目录策略、权限矩阵与职责四分类

### 3.1 目标目录：保留 PA 现有领域目录 + 按需引入 Rome 高内聚子目录

```text
frontend/
├── design-system/                  # 对应 @rome-os/ui + 共享样式/字体/Markdown/统一图标导出
├── desktop-bridge/                 # 🔒 完全只读：唯一允许导入 @tauri-apps/* 的传输层
└── assistant-web/src/
    ├── assistant-api/              # 🔒 完全只读：SessionController、InputQueue、Zod 解码与权威投影
    ├── reader/static.ts            # 🔒 完全只读：受控静态阅读与 2 MiB / CSP 边界
    ├── usage-dashboard/            # 🔒 metrics.ts、model.ts 完全只读；ProjectDashboard 仅改展示段
    ├── mount.tsx                   # 🔒 完全只读
    ├── Workspace.tsx               # 🟡 仅允许展示装配调整，会话与订阅逻辑只读
    ├── main.tsx                    # ⚠️ P0 提前核对与预览入口上下文差异，不擅自改登录业务
    ├── auth/                       # 展示复刻（保留登录门语义）
    ├── chat/                       # 原地替换 + 按需引入高内聚子目录（如 composer/、messages/）
    ├── tasks/                      # TaskGlyph、QuickTaskList、QuickListParts、TaskList、ToolWorkspace 等
    ├── files/                      # FileChip、FilePreview、FileView、OutputsPanel（保留消息附件职责）等
    ├── library/                    # 资料库（保留只读与精确版本打开）
    ├── shell/                      # FlowyShellLayout、RomeShellLayout、FreeGrid、RecentChats、Search、ProfileMenu、AppGrid、Settings
    ├── locales/                    # 双语命名空间（补齐 chat/files 等，保留 PA 词条，品牌替为 Flowy）
    ├── hooks/                      # 纯前端交互/视口/主题 Hooks
    └── lib/                        # 纯前端展示工具
```

- 已有明确 PA 目标文件，优先**原地改造**；
- Rome 有独立高内聚子目录且内部紧密耦合时，可整体迁入对应 PA 领域目录下；
- 不建立平行的 `components/chat/`、`components/concierge/` 双轨树；默认不建 36 个 UI 薄壳与临时 re-export 壳。

### 3.2 统一权限矩阵（消除所有冲突口径）

| 模块 / 文件 | 权限 | 说明 |
|---|---|---|
| `assistant-api/*`、`desktop-bridge/*`、`mount.tsx`、`reader/static.ts`、`usage-dashboard/{metrics,model}.ts`、IPC/RPC 契约、`desktop/`、`crates/`、`flowy_apps/morning-brief/` | 🔒 完全只读 | 严禁改动任何业务状态、权限、版本、代际、网络或安全逻辑 |
| `Workspace.tsx`、`FlowyShellLayout.tsx`、`Chat.tsx`、`ChatComposer.tsx`、`ToolWorkspace.tsx`、`ProjectDashboard.tsx` | 🟡 混合容器（仅改展示段） | 保留 PA 会话、订阅、周期读取、幂等提交与事件时序，仅替换展示装配与内部展示组件 |
| Rome 纯展示原文件、CSS、主题、字体、双语、纯前端交互 Hook | 🟢 整文件复制做减法 | 保留原始 JSX、Tailwind 类名、间距、动效、键盘、焦点与 ARIA |
| PA 尚未提供的字段或菜单动作 | 📝 仅记缺口 | 登记到 [`ROME-REBUILD.md`](ROME-REBUILD.md#业务缺口)（`G001...`），禁止造假数据、占位值或空按钮 |

### 3.3 六层工作单位与四类职责映射

| 工作层次 | 最佳操作单位 |
|---|---|
| 依赖处理 | 整个前端工程（一次性集中） |
| 源码提取 | 目录批次（先入 `.scratch/rome-staging/`） |
| 源码修改 | 原始文件（逐文件做减法） |
| 业务边界判断 | **实际产品职责**（而非同名文件） |
| 产品验收 | 真实用户操作流程 |
| Git 提交 | 可独立验证与回退的一组文件 |

在 [`ROME-REBUILD.tsv`](ROME-REBUILD.tsv) 中须按实际职责标注四类映射，严防“同名直接覆盖”事故：

| 映射类型 | 处理策略 | 典型案例与防坑要点 |
|---|---|---|
| **1. 一对一，职责一致** | 原地整文件复制改造 | `TaskGlyph.tsx`、`file-detail.tsx`、`HorizontalScrollRail.tsx` |
| **2. 一对一，职责不同（含业务容器）** | 保留 PA 容器与业务状态，只移植 Rome 展示段 | `ProjectDashboard.tsx`（保留 `readUsagePeriod`/`epoch`/`latestBalance`/`selectTask`，只迁图表/图例/骨架/表格）；`file-preview.tsx`（裁剪 `iframe src={file.url}` 与 `AskRome`，保留 PA 静态预览 + CSP）；`use-theme.tsx` / `markdown.tsx` |
| **3. 一对多 / 语义不同** | 按 PA 消费者职责拆分承接，绝不直接覆盖 | `OutputsPanel.tsx`（PA 承载单条消息的 `uploadIds` + `assets` + `latest` + `sourceId` 关联，而 Rome 是整聊全局成果集合）；`QuickTaskList`（注意核查 Rome `quick-tasks.ts` 的 `TASKS_SHOWN = 6` 截断规则，不得丢失 PA 已有可见任务） |
| **4. Rome 有、PA 暂无消费者** | 登记缺口表，暂不接入 | 完整 `TaskList` 独立面板入口（当前 PA 仅有快捷弹窗入口） |

---

## 四、依赖处理策略与轻量 AST 转换工具规范

### 4.1 依赖处理原则（默认不推翻现有 Design System 边界）

依据 B1 实测结果（`boundaries.ts` 禁止 `assistant-web` 直接导入未白名单第三方包、禁止 `@/`、禁止未授权 `localStorage` key），按以下克制顺序处理依赖：

| 依赖 | 处理策略 |
|---|---|
| `@rome-os/ui` | 全部映射到 `@flowy/design-system`，补齐 [`design-system/src/index.tsx`](../frontend/design-system/src/index.tsx) 缺失导出 |
| `lucide-react`（初版 37 处，P0 扩表后 Web 39 处） | 优先在 P0 扫描出全部缺失图标名，统一在 `design-system/src/index.tsx` 扩充导出；仅当规模过大确需放开时再集中审定 `boundaries.ts` |
| `sonner`（5 处） | 优先由 `@flowy/design-system` 统一导出 `Toaster` 与 `toast` |
| `@radix-ui/react-icons`（3 处） | P0 已核实 3 个文件共引用 8 个图标（`RomeShellLayout`、`builtin-nav`、`TaskChatCard`），P1 仅由设计系统引入 1.3.2 并导出四个有消费者的图标，同批先补 B1 正反测试，assistant-web 不直接依赖 |
| `react-medium-image-zoom`（含样式共 3 处） | PA 上传托盘仅有名称和生命周期，本轮不引入基于浏览器 File 的缩放 |
| `@rome/api-types` | 删除全部上游业务类型依赖，改用 PA 公开类型 |
| `@rome-os/node-ui` / `@rome-os/rome-web-components` | 禁止安装，仅按需裁剪极少数纯展示片段并清理 `node.css` 跨目录 `@source` |
| `@tanstack/react-form` 及构建/测试/非 PA 工具包 | 不引入（保持根 [`package.json`](../package.json) 的 `@radix-ui/react-dialog: 1.1.15` 单实例 `overrides` 锁定不变） |

> **红线**：不能把修改 `boundaries.ts` 作为解决编译错误的默认手段。若 P0 扫描后确有必须新增的展示白名单项或 `flowy-*` UI 偏好键，必须集中修改、登记消费者并补充对应边界测试。

### 4.2 轻量 AST 迁移工具（以 100–150 行为参考，不做重型框架）
复用仓库已安装的 `typescript` 编译器 API（`ts.createSourceFile`），只自动化机械性、确定性的三件事：
1. **自动改写并合并导入**：将 `@rome-os/ui`、`@/components/ui/*`、`@/lib/utils`、`lucide-react`、`sonner` 转换为合并后的 `@flowy/design-system` 导入，并按目标位置重算已知映射文件的相对路径；
2. **缺失导出扫描**：自动比对 `design-system/src/index.tsx`，一次性输出所有缺失的组件名与图标名清单；
3. **人工审查清单输出**：将所有未解析的 `@/*` 或上游业务 Hook（如 `useChatTaskList`、`useLiveEvents`、`chat-api`）原样标红报告，**绝不自动猜测业务类型、状态机、权限、文件版本或登录逻辑**。

---

## 五、P0–P6 七阶段执行路线

| 阶段 | 核心内容 | 完成标志 |
|---|---|---|
| **P0 · 工程准备与扫描** | 1. 统一 `AGENTS.md`（写入双红线）与文档口径，冻结原版与 PA 基线，记录首败和跳过原因；<br>2. 编写可重复执行的轻量 AST 扫描/转换工具，扫出全部真实依赖、缺失 `design-system` 导出与四类职责映射，更新 `ROME-REBUILD.tsv` 与 `ROME-PACKAGES.tsv`；<br>3. 提前核对 `main.tsx` 与 `Workspace.tsx` 预览入口的上下文差异（缺少登录接线则登记缺口） | 两张 TSV 裁决完毕、工具可用、运行完整迁移回归并处置阻塞，按第八节签收 |
| **P1 · 一次性依赖与公共地基** | 1. 一次性补齐 `design-system` 缺失组件导出与 `lucide-react` / `sonner` 导出（及经审定的必要依赖）；<br>2. 清理 `node.css` 跨目录 `@source`（已移除该文件与 [globals.css](../frontend/design-system/src/theme/globals.css) 中的导入）；<br>3. 对齐全局 CSS、Ember/Slate 双主题与 `use-theme.tsx`（含 `data-ui-scale`）、双语命名空间合并、主题安全版 `markdown.tsx`（14 组 Mermaid sRGB 配色） | 一次锁更新（如无新包则保留原 `bun.lock`），双主题/明暗/中英/Markdown 零缺键、零偏色 |
| **P2 · 首个试点：快捷任务弹窗** | 迁移 `TaskGlyph.tsx` + `QuickTaskList.tsx` + `QuickListParts.tsx` + `ConciergeQuickBar.tsx`（接入 PA `tasks/` 与 `chat/`）；核查并去除会隐藏 PA 任务的 `TASKS_SHOWN = 6` 硬截断规则；同步登记缺失完整 `TaskList` 入口为缺口 | 跑通 `typecheck + build + test:frontend + provenance` + 现成 [`composer-routing.mjs`](../frontend/assistant-web/tests/composer-routing.mjs)（红点、弹窗、选任务、关闭、留稿、焦点恢复）+ 预览六维对照 |
| **P3 · 外壳与导航** | `PageShell`、`builtin-nav`、`app-tile-icon`、`RomeShellLayout`、`FreeGrid`（分栏拖拽遮罩）、`RecentChats`、`ChatSearchDialog`（分类与 `<mark>` 高亮）、`ProfileMenu`（去节点分支）、`AppGrid` | 窄屏抽屉、侧栏交互、Ctrl+K 焦点回归、整体 Rome 观感成型 |
| **P4 · 主聊消息与输入区** | 消息气泡（`ChatBubble`/`UserMessageBubble`/`ConciergeBubble`）、`ConciergeGroup`、`ConciergeTranscript`、`ConciergeMessageMeta`、`ConciergeTimeSeparator`、`ChatMarkdown`、`ChatCodeBlock`、`ChatPendingCardJump`（G004，仅核对）、`MessageList`、`ErrorEventView`、`ProviderFailureCard`；输入区 `ComposerChip`（含 `UploadRing`）、`PendingUploadsList`、`ConciergeComposer`、`composer-field`、`DropOverlay`、`use-composed-input`、`use-fitted-placeholder`、`use-file-drop-area`，薄壳装配进 PA 的 `Chat` / `ChatComposer` | 历史前插与流式收尾不跳滚动、中文 IME 不误发、失败留稿、零 PV07 吞错、零新增写请求 |
| **P5 · 文件、成果、资料库与任务工作区** | `FileChip`、`file-detail`、`file-preview`（保留 PA 2 MiB 静态预览与严格 CSP 沙箱）、`FileView`、`OutputsPanel`（严格保留 PA 单消息附件/成果/版本绑定职责）、`QuickOutputList`（G003，仅核对）、`files-pane`（资料库双栏可调与网格切换）；任务工作区 `HorizontalScrollRail`、`TaskLink`、`TaskChatCard`、`QuestionCard`、`ApprovalCard`、`SettledCard`、`ToolWorkspace`（保活标签） | 同名多版本（v1/v2）打开精确不串版、HTML 零脚本零外链、双栏切换不丢主聊滚动、审批严格绑 `waitId` 与 8 态 |
| **P6 · 用量、登录、设置与全量收口** | `ProjectDashboard`（保留 PA 容器逻辑，迁入 Rome 图表/图例/Share 条/标准 `Table`/骨架屏）+ `UsageSummaryView`；`LoginPage`（忙碌态防重提与短窗口语言栏可见）；`SettingsDialog` / `SettingsTabPage` / `use-settings-backdrop`（覆盖不卸载主聊）；待独立登录接线合入基线后复核正式 `main.tsx` 入口并执行全量回归与真机桌面联调 | `bun run check:frontend` + `bun run test:migration` + 六维验收与真机窗口联调全部通过 |

---

P1 技术回归已通过，详见[逐文件记录和首败复跑](ROME-REBUILD.md#p1-公共组件依赖与主题)。正式工作区和非作者复核仍待验。

P0–P1 的 [提交记录](ROME-REBUILD.md#提交索引) 对应以下 Commit subject。

`feat(frontend): prepare Rome migration and align shared UI, dependencies and themes (#881)`

P2 [快捷任务弹窗](ROME-REBUILD.md#p2-快捷任务弹窗)已通过预览与迁移回归。保留 PA 全部任务、版本和待回执提示。G001 正式入口与 G002 独立面板仍未验，非作者复核暂缓。

P2 的 [提交记录](ROME-REBUILD.md#提交索引) 对应 `feat(frontend): align Rome quick task popover and preserve all PA tasks (#881)`。

P3 [外壳与导航](ROME-REBUILD.md#p3-外壳与导航)已通过预览批次 2、4。搜索范围限于 PA 可用页面和现有任务标题，已验证分类、高亮、焦点、抽屉和分栏。正式入口、真机及非作者复核待验。

P3 的 [提交记录](ROME-REBUILD.md#提交索引) 对应 `feat(frontend): align Rome shell, navigation and task search (#881)`。

P4 [主聊与输入体系](ROME-REBUILD.md#p4-主聊与输入体系)完成预览迁移及全量回归。G004 仅核对。正式入口合入和真机验收另列。

P4 的 [提交记录](ROME-REBUILD.md#提交索引) 对应 `feat(frontend): align Rome main chat, composer and uploads (#881)`。

P5 [文件、成果、资料库与任务工作区](ROME-REBUILD.md#p5-文件成果资料库与任务工作区)完成预览迁移。保留精确版本、审批绑定与任务保活。G003 仅核对。

P5 的 [提交记录](ROME-REBUILD.md#提交索引) 对应 `feat(frontend): align Rome file views, library and task workspace (#881)`。

P6 [用量、登录、设置与全量收口](ROME-REBUILD.md#p6-用量登录设置与全量收口)已完成隔离预览改造。P1–P6 的 181 个执行起点均已逐行登记。候选 `9dfa08b55` 的隔离预览全量回归通过。正式工作区和真机验收仍待完成，非作者复核暂缓，P6 尚未正式签收。

P6 的 [提交记录](ROME-REBUILD.md#提交索引) 对应 `feat(frontend): align Rome usage, login and settings overlays (#881)`。

### 5.1 最新回归与剩余工作

**逐态视觉复查** 见[差异与验证记录](ROME-REBUILD.md#逐态视觉复查)。本轮修正默认搜索、文件预览、聊天拖放和用量展示，提交标题为 `fix(frontend): align Rome search, file preview, drop overlay and usage visuals (#881)`。旧记录中 144 对仅表示尺寸相同，独立任务页与快捷浮层的误配已拆开，项目用量与个人消费分开核查。保留单侧状态、业务差异及正式入口缺口，未签收整页一致。

[全量复跑记录](ROME-REBUILD.md#全量复跑与验收差距)对应代码提交 `9dfa08b55`。P0 扫描 10/10，前端单测 224 通过、0 失败、2 项 Rust 联测跳过。迁移批次 0–6、类型检查、正式及预览构建通过，DOM 224/224，BP07 长历史焦点复验 2/2。此前中断的矩阵已完整重跑。

本次文档提交的 [Commit subject](ROME-REBUILD.md#提交索引) 为 `docs(frontend): record Rome migration regression results and remaining acceptance work (#881)`。

补验提交 `test(frontend): verify Rome message bindings and record desktop regression evidence (#881)`。该次仅修改测试和记录，当时产品代码对应 `9dfa08b55`。详见[补验结果](ROME-REBUILD.md#p6-补验结果)。

| 验收项 | 本轮结果与边界 |
|---|---|
| BP03 | 1280、360 两档通过。双消息各自绑定同名原件，更新 B 后复查 A、B 的原件和成果、B 历史版本及精确请求键 |
| 两项 Rust 联测 | 以实际生产者输出单独补跑，早报 API 文件 18 通过、0 跳过。专用宿主另跑 4 场景通过。保留上次全量运行原始计数 |
| 六维对照 | 补同内容长聊和文件、同任务标题、用量空态与错误态、交互录屏。P1 的 21 个像素差异仍在卡片边缘。页面结构、能力及数据口径不同的部分逐项说明，未签收整页一致 |
| 桌面 | WebView2 隔离窗口 3 页 × 5 组尺寸及缩放，组字走浏览器调试协议。仍需用系统中文输入法实操并在接入原生文件事件的 PA 窗口拖放 |
| 本轮暂缓 | 合入与非作者复核 |

G001 正式工作区随独立接线另验，本轮不处理合入。G002 独立任务面板、G003 全聊成果汇总、G004 消息级待处理卡跳转沿用[业务缺口裁决](ROME-REBUILD.md#业务缺口)，均不计入本轮漏迁。

## 六、分层测试策略、六维 1:1 验收与工程红线

### 6.1 测试分层执行（业务测试每批常绿，绝不拖延）

| 测试类别 | 每批处理方式 |
|---|---|
| PA 业务状态、会话切号与输入队列测试 | 🔒 **完整保留，每批必跑且必绿** |
| IPC 00A 契约解码、代际与错误分类测试 | 🔒 **完整保留，每批必跑且必绿** |
| 任务审批、修订版本与恢复测试 | 🔒 **完整保留，每批必跑且必绿** |
| 文件安全（CSP/2 MiB）与 B1 边界测试 | 🔒 **完整保留，每批必跑且必绿** |
| 旧简版组件 DOM 结构与样式断言 | ✏️ **随对应模块迁入 Rome 原版同步更新** |
| W09 来源校验（`provenance.ts`） | 📌 **每批结束同步登记 `rome-sources.json` 与 `provenance/README.md`**（支持一源对多目标、多目标共测，确保零漏登零重目标） |

### 6.2 六维 1:1 验收标准（全以实证交付，不写无口径估算数字）

| 维度 | 验收要点 |
|---|---|
| **1. 源码** | 源自 `frontend/rome/` 对应原文件，清楚记录裁剪/适配原因并登记 W09 |
| **2. 结构** | DOM 层级、内部子组件组成、插槽、栅格与分栏结构与 Rome 原版一致 |
| **3. 视觉** | 字体族/字重、间距栅格、语义色令牌、同心圆角、阴影、分隔线与图标一致 |
| **4. 交互** | Hover/Active、弹窗/菜单、快捷键、拖拽、滚动粘底、动效与焦点恢复一致 |
| **5. 适配** | Ember/Slate 双主题 × 明/暗 × 中/英 × 桌面宽屏至 360px 窄窗无溢出、无缺键、无偏色 |
| **6. 业务** | 零新增写请求、零状态猜判、零乐观更新、零契约改动、无静默丢失 PA 原有可见数据或功能 |

### 6.3 必须死守的 5 条底层构建红线
1. **B1 静态资产后缀红线**：[`production.ts`](../frontend/checks/production.ts) 仅放行 `index.html` 与 `assets/*.{js,css,woff2}`（且 `assetsInlineLimit: 0`），严禁 `import` 散落 `.svg`/`.png`，图标走 `@flowy/design-system` 或内联 React SVG。
2. **禁残留上游标识与外链字体**：构建产物严禁出现 `@rome(-os)?/` 或 `fonts.googleapis.com` / `fonts.gstatic.com`。
3. **Radix Dialog 单实例**：根 `package.json` 的 `@radix-ui/react-dialog: 1.1.15` `overrides` 绝不可破坏。
4. **HTML 静态预览安全**：移除 `<iframe src={file.url}>` 与无 CSP 的 `srcDoc`，保持严格 CSP 零脚本零外链。
5. **暂存目录与三层隔离**：未清理副本只放仓根 `.scratch/rome-staging/`；`assistant-web` 禁导 `@tauri-apps/*`；`design-system` 禁反引上层包。

---

## 七、常用验证命令速查

```bash
# 每批开发与试点验证（P0–P5）
bun run typecheck
bun run test:frontend
bun run build
bun run build:workspace-preview
bun frontend/checks/provenance.ts

# P2 快捷任务弹窗专项行为验证（需配置 Playwright/Chromium 环境变量）
node frontend/assistant-web/tests/composer-routing.mjs

# P6 最终全量收口
bun frontend/checks/rome.ts
bun run check:frontend
bun run test:migration
```


## 八、开工、排期与交接（v3 补充执行约定）

### 8.1 P0 准备与退出条件

2026-12-31 技术准备已完成，见[执行记录](ROME-REBUILD.md)。按本轮安排暂缓非作者复核。两项外部事项不计为已签收，不阻塞隔离预览开发。截图和反例冻结指已确定输入和预期，逐页六维验收按 P1–P6 进行。

- [x] 固定 PA 与 Rome 提交、恢复点、主线差异与写集。基线结果与缺口只写入 [执行记录](ROME-REBUILD.md)，每次复跑保存原始首败。
- [x] Bun 锁定安装、归档、来源、单测、类型、生产构建、预览、浏览器全量回归逐项留证。分开记录环境失败、既有缺陷、跳过和未运行。测试脚本返回成功不代表跳过项已验。
- [x] 扫描静态、动态、类型导入、再导出和样式引用。区分直接引用与递归可达，沿已排除分支发现的包不得直接入锁。核对构建插件、测试、peer、许可、下载地址、脚本、重复实例和锁版本。新发现的源按路径去重，四类映射须核实 PA 消费者后定案。
- [x] 转换器只对明确映射的暂存文本操作。别名和类型保真，重复运行无变化。重名、缺导出、业务依赖、未知目标与动态表达式报告并停止对应转换。手工复核结果，行数仅供参考。
- [ ] 确定非作者复核人并记录独立复核结论，按当前安排暂缓。
- [ ] 在正式工作区核实 Provider、主题、语言、会话生命周期和订阅与预览的差异。G001 单独跟踪，正式入口未验不得签收 P6。
- [x] 冻结下述视觉参考和业务反例，明确每个场景的前置条件、预期、责任人和证据路径。P0 未关闭项须明确影响范围和负责人。

### 8.2 对照材料与差异处理

从获准的独立参考环境取得同版本 Rome 截图、关键交互录屏，禁止运行仓内归档或借用旧构建。首次改展示前采集 PA 对照。固定窗口 1440×900、1024×768、360×800，记录 OS、浏览器/WebView2、DPI、缩放、字体、主题、明暗、中英、输入与状态。另保留自动矩阵 360/767/768/1280 宽度。隔离材料存于本机 .scratch/rome-evidence/阶段/场景/环境/，分 Rome、PA-before、PA-after，台账登记证据索引，禁止提交真实用户内容。

| 场景 | 至少保留的状态 |
|---|---|
| 登录与设置 | 默认、忙碌、错误、短窗、切语言与主题、关闭后焦点 |
| 外壳 | 空态、历史、侧栏、搜索高亮、拖拽、窄窗抽屉 |
| 主聊与输入 | 长文、代码、流式、历史前插、多行、拖入、附件、失败留稿 |
| 任务 | 红点、长列表、选择、执行、提问、审批、结束、标签保活 |
| 文件与资料库 | 文本、图片、HTML、错误、版本、列表、网格、分栏 |
| 用量 | 骨架、空态、正常、错误、周期切换 |

每处差异记录源位置、目标位置、原因、证据与复核结论。产品范围差异按排除项裁剪，安全差异保留 PA 防护，能力缺口登记 G 编号，意外视觉或交互偏差修复后同输入复验。禁止用整体相似度代替六维验收。

### 8.3 业务反例

| 编号 | 最早批次 | 输入与预期 |
|---|---|---|
| BP01 | P2 | 8 条任务，第 7、8 条可分别选中并只触发对应 ID，关闭后保留草稿、焦点和未处理提示。额外覆盖已结束任务，不能照搬分组过滤。 |
| BP02 | P5 | 同名 v1/v2 交替打开，内容和请求版本精确一致 |
| BP03 | P5 | 两条消息各带上传和成果，更新版本后关联不串联 |
| BP04 | P4 | 中文组字 Enter 不发送，提交后只写一次 |
| BP05 | P4 | 发送拒绝和传输失败均保留草稿与附件 |
| BP06 | P0/P6 | 切号后旧请求迟到，旧状态不显示且失效代际不发起调用 |
| BP07 | P6 | 设置开关前后主聊草稿、滚动和订阅保持 |
| BP08 | P4 | 历史前插及流式收尾保持阅读锚点，区分粘底与向上阅读 |
| BP09 | P5 | 旧 waitId 不得作用于新审批，逐验八态 |
| BP10 | P3–P6 | 卸载重挂和重复点击不增加写请求 |
| BP11 | P5 | HTML 含脚本、外链与超限输入时保持 CSP 和 2 MiB 边界 |
| BP12 | 每批 | 注入拒绝、未知值和断连，保留 PA 错误分类及可见提示 |

### 8.4 回归与排期

P0、P2、P4、P6 均运行 bun run test:migration。该命令已串行调用 check:frontend、预览构建及浏览器场景。单批编号按 frontend/checks/migration.mjs 解释，禁止按 P 编号直接套用。特定阶段另补关联用例，测试编号不证明产品已接入。

| 计划 | 现有脚本批号及重点 | 预计工作日 |
|---|---|---|
| P0 | 0 仅前置检查，基线另跑不带编号的全量 | 0.5–1.5 |
| P1 | 1 组件库及额外主题、字体检查 | 1–2 |
| P2 | 3 内 composer-routing 加 BP01 | 0.5–1 |
| P3 | 2 外壳、4 分栏 | 1–2 |
| P4 | 3 聊天、滚动、输入及全量回归 | 2–4 |
| P5 | 4 任务、5 资料库和旅程 | 2–4 |
| P6 | 2 登录设置、6 用量及全量、真机。既有 brief 回归不扩大 V11 写集 | 1.5–3 |

P4.1 气泡与元信息 → P4.2 Markdown、代码和错误 → P4.3 消息列表、流式与滚动 → P4.4 输入法与快捷键 → P4.5 附件、拖放与发送。P5.1 文件和预览 → P5.2 成果与版本 → P5.3 资料库与分栏 → P5.4 任务卡与审批 → P5.5 工作区保活及联调。各子批独立验证和回退。

在业务接口稳定、反馈及时、持续开发条件下，目标第 1–3 天完成 P0–P2，第 4–5 天外壳，第 6–8 天主聊，第 9–10 天文件任务，第 11–12 天收口并交候选，第 13–15 天复验，风险预留至第 20 个工作日。独立业务开发、等待参考材料和接线的时间另计。

上表为开发前的估算。P2 后曾估计 P3–P6 合计 6.5–13 个工作日，该估算已随预览开发完成失效，剩余工作以 5.1 为准。试点一次完整回归需要数分钟，八态补测和窄屏取证可以复用。P4、P5 还涉及滚动、输入法、文件沙箱与版本绑定，单个弹窗的实耗不足以缩短这些阶段。#885 合入等待和非作者排期另计。

P0–P2 串行统一标准，之后可按写集拆分主聊、文件任务与独立验收。共享清单、锁、组件出口、全局 CSS、主题、词条、边界及来源表各自单写。每批交接候选、首败、同输入复跑、实物、缺口和未验项，非作者复核。桌面联调前核实 Rust、Tauri、WebView2、缩放与 IME、隔离工作区及脱敏材料。真实调用前另过 PV09/10、测试账号和预算确认，不沿用历史授权。

### 8.5 需要产品或团队配合的事项

1. 已提供同版本 Rome 参考仓库，首批截图及快捷任务录屏已采集。后续按 8.2 补齐，仅在缺少可复现状态时协调额外材料。
2. 独立登录接线 #885 的历史核对见执行记录。本轮不处理合入，正式工作区可用后再核对 G001。
3. 按本轮安排暂缓 #881 非作者复核，正式签收前需独立复核。复核时检查首个反例、复跑和允许差异。
4. 到真实联调阶段再确认隔离测试账号可用性、授权范围及预算。不要在文档或聊天中提供凭据。
