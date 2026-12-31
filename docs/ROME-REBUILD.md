# #881 · Rome 前端目录迁移与逐文件改造

**先集中处理包依赖，再按目录批量复制源码，逐文件修改，按功能验收。** [包对照表](ROME-PACKAGES.tsv)管第三方包与工作区引用，[源码执行表](ROME-REBUILD.tsv)管内部文件。先完成 R0 盘点和包处理，再提取目录，首个端到端试点见[任务列表](#首个试点)。PA 业务缺口只登记。

## 基线和恢复

- PA 从 `origin/main-latest@9a42f3c1feb6e1d7df46c726a8c7116ed966cd50` 建立 `feat/pa-rome-rebuild`。新工作树继承主线原有实现，逐文件核对，已有合格部分保留。
- Rome 固定为 `7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b`。以本工作树 [frontend/rome](../frontend/rome/) 为只读源，[2,108 项清单](../frontend/ROME-SOURCE-FILES.tsv)提供路径、模式和 blob。外部 Rome 仓库只作核验。保留 MIT、NOTICE 和适用的第三方声明。
- 旧分支不重置、不整批合并。以下本地分支固定创建时的提交，查差异用 `git diff <恢复点> HEAD -- <目标路径>`。需要重现旧版时另建工作树，禁止引用其构建产物。

| 原分支 | 本地恢复点 |
|---|---|
| docs/pa-frontend-migration | backup/rome-rebuild/pa-frontend-migration-cf5ae8f50 |
| feat/pa-login-wire | backup/rome-rebuild/pa-login-wire-858a6a521 |
| feat/pa-chat-rome-parity | backup/rome-rebuild/pa-chat-rome-parity-6ee6784e8 |
| feat/pa-rome-v01-v10 | backup/rome-rebuild/pa-rome-v01-v10-31ec29744 |

## 第一步 · 集中处理包依赖

基线对照 [Rome 根](../frontend/rome/package.json)、[web](../frontend/rome/packages/web/package.json)、[ui](../frontend/rome/packages/ui/package.json) 与 [PA 根](../package.json)、[assistant-web](../frontend/assistant-web/package.json)、[design-system](../frontend/design-system/package.json)。[包对照表](ROME-PACKAGES.tsv)汇总 Rome 这三份清单的 96 个不同包名。45 个在 PA 三份清单中有同名声明，另 51 个没有直接声明。表内记录声明范围，实际解析版本另查各自锁文件。破折号表示该清单没有直接声明。

1. 先扫描全部计划目录的导入、动态导入、样式、构建插件与测试用途，再集中决定保留、补入、映射或排除。若使用其他共享包的源码，先将其清单涉及的依赖纳入核对。检查 peerDependenciesMeta 中的可选项、许可证、下载地址与脚本。记录消费者和版本理由。
2. 直接使用的展示包由相应 PA 包声明，构建工具沿用根工具链。核实 React 与 React DOM 版本、UI 的 peer 范围和重复实例。现有兼容版本优先，避免无关升级。示例包括 react-i18next、lucide-react 和 recharts。
3. Rome web 的四个 workspace 引用单独映射。@rome-os/ui 对照 @flowy/design-system。@rome-os/node-ui 和 @rome-os/rome-web-components 仅取需要的展示文件。@rome/api-types 不作为 PA 业务类型来源。去掉上游数据查询后不为其引入 React Query。不得带入宿主、后端 SDK 或无消费者的工具。
4. Rome 使用 pnpm，PA 使用 Bun。由同一负责人一次更新必要的 PA 清单及根 bun.lock，复核锁差异，运行 `bun install --frozen-lockfile`、`bun run typecheck`、`bun run build`。若无缺包则保留原锁。后续发现遗漏时回到包表统一处理，不在每个页面单独装包。此表初始状态为待审，未执行安装。

## 第二步 · 按目录批量复制

从只读归档按下表提取文件，在本工作树中使用不参与工作区解析、编译、路由、Tailwind 扫描和发布的临时目录，保持原相对路径。先核对目标冲突，再批量复制无冲突的展示文件。已存在的目标先对照差异，包含 PA 业务的目标只移植展示段。未经清理的副本不得接入入口或提交为第二份归档。

| 目录批次 | 归档内来源 | 目标与排除项 |
|---|---|---|
| D1 | packages/ui/src、packages/web/src/globals.css、web-content 与 rome-node-ui 的已选样式和资源 | design-system 组件、主题、Markdown 与本地资源。保留 PA 主题启动和离线字体策略 |
| D2 | packages/web/src 下的 i18n、hooks、lib | assistant-web 的 locales、hooks、lib 等现有目标。只取翻译、展示工具和本地交互，排除服务、凭据、业务状态与网络 Hook |
| D3 | packages/web/src 下的 shell、pages | 按已有 shell、auth、tasks 等职责分配，核对路由入口，保留登录门和应用注册 |
| D4 | packages/web/src/components，按 concierge、chat、projects 等子目录成批提取 | 按执行表落入 tasks、chat、files、library、usage-dashboard 等目录。先处理任务列表依赖，后处理聊天总装 |

以目录批次筛选执行表，源路径与目标路径逐项对应。发现目录里有表外文件时，按实际消费者补行或登记排除理由。保留测试作对照，演示、夹具、测试、上游入口与环境文件不进入生产。D 表示复制范围，R 表示验收顺序，同一目录只提取一次。选择试点所需目录可以提前提取，不必提前切换整个目录的正式入口。

## 第三步 · 复制后逐文件修改

| 修改面 | 具体工作 | 必须保留 |
|---|---|---|
| 导入与构建 | 修正相对路径、@/ 别名、包导出、动态导入、Worker、资源 URL 和 Tailwind 扫描范围 | PA 的 Vite 生产边界、离线资源和现有工作区 |
| 样式与资源 | 核对全局 CSS 顺序、主题变量、字体、图标、断点、Portal 层级与动画 | 原 JSX、类名、尺寸和交互细节，避免全局覆盖 |
| 文案与语言 | 合并 en、zh-CN 的命名空间与键，检查插值、复数、品牌文字 | 现有 PA 词条与语言切换 |
| 入口与组件参数 | 连接正式页面、调整 props 和回调签名，区分完整列表与快捷列表 | 既有导航、登录门、焦点回归和可用入口 |
| 上游业务清理 | 去除 Rome 请求、订阅、缓存写入、乐观状态、Electron 和路径操作。只读已有投影，透传已有动作 | PA 状态、权限、版本和请求语义。缺失项只登记 |
| 验证与来源 | 更新 W09，检查真实入口、生产包、键盘、滚动及同状态视觉对照 | 原有业务测试和非作者复核 |

### 文件如何处理

| 对照结果 | 允许的操作 |
|---|---|
| 现有实现与上游一致或已等价适配 | 沿正式入口验证，记录证据，不重复复制 |
| 纯展示、依赖已齐 | 整文件复制，保留内部子组件、DOM 层级、类名、尺寸、动效、焦点和快捷键 |
| 缺展示依赖 | 顺着静态与动态导入、CSS、字体、图标、翻译键追踪。已有等价组件改导入，否则按消费者逐文件补行。核实包版本和许可，不覆盖根配置、锁或安装上游整包 |
| UI 与 Rome 服务混合 | 先在未接入入口的副本上裁剪。移除 HTTP、SSE、查询缓存、Electron、路径访问和乐观写入。只传递已有 PA 公开属性、状态及原回调。不得改变调用次数、参数语义或时序 |
| 一个源文件对应多个目标，或目标含 PA 业务 | 在同一行列出所有消费者，先对照各目标职责。保留 PA 逻辑，只移植原展示段并记录拆分原因。不得用源文件直接覆盖混合目标 |
| 缺少 PA 能力 | 登记缺口，保持现有行为。不能独立接入时暂不切换该入口，继续其他文件 |

可以调整展示文件、局部样式、翻译、纯交互 Hook、展示测试及来源记录。业务逻辑按职责识别，即便写在 TSX 内也只读。不得改会话、输入队列、任务状态与授权、文件安全与版本、计费归因、登录门、应用注册、业务模型、解码、桥接、IPC/RPC、宿主、Rust 或应用业务。不得给生产界面填入示例、占位数值或空操作按钮。

## 第四步 · 按功能验收

| 批次 | 文件与顺序 | 首个核验点 |
|---|---|---|
| R0 | 对照来源和旧分支。查明每个目标由哪个正式入口渲染 | 文件只在归档或测试中出现时不能记为接入 |
| R1 | 复验 UI 库、CSS、主题、字体、Markdown、双语词条 | 从真实页面检查样式加载，切换语言和明暗后无缺键、无异常覆盖 |
| R2 | TaskGlyph → TaskList | 任务分组、折叠、当前项、键盘及状态可见性 |
| R3 | PageShell、RomeShellLayout、FreeGrid、RecentChats、ChatSearchDialog、AppGrid | 窄屏导航，关闭搜索后焦点回到触发处 |
| R4 | QuickTaskList、ConciergeQuickBar、任务卡、ToolWorkspace | 双栏切换和返回保留主聊位置，操作仅使用已有权限 |
| R5 | FileChip、file-detail、file-preview、FileView、OutputsPanel、files-pane | 同名版本打开准确，关闭返回原入口。保留消息附件和资料库两类消费者 |
| R6 | 消息气泡、Markdown、ConciergeGroup、Transcript、MessageList | 历史前插、流式结束和长表格不破坏阅读位置 |
| R7 | ComposerChip、PendingUploadsList、ConciergeComposer、ChatComposer、Chat | 输入法、附件、草稿和失败保留，无新增发送或重试 |
| R8 | LoginPage、ProfileMenu、SettingsDialog、ProjectDashboard | 登录门保持原样，短窗口可用。只展示已有用量维度 |
| R9 | 按正式路由复查全部已接入文件 | 核对生产导入链、桌面行为、未验项和非作者结论 |

R 编号只表示本轮复刻顺序。[v6 批次](FRONTEND-VISUAL.md)用于追溯旧证据。每个目标同一时间只由一人写入，跨批依赖先确定归属。按可独立回退的文件组交付，避免一次替换所有页面。

## 首个试点

1. 认领 [TaskGlyph](../frontend/rome/packages/web/src/components/concierge/TaskGlyph.tsx) 和 [TaskList](../frontend/rome/packages/web/src/components/concierge/TaskList.tsx)，目标为 [tasks](../frontend/assistant-web/src/tasks/)。先查 [ConciergeQuickBar](../frontend/assistant-web/src/chat/ConciergeQuickBar.tsx) 等调用者，区分快速列表和完整列表。
2. 首个待验证反例为列表已有选中项时折叠再展开，核对选中项、焦点和可访问状态。先用相同输入观察两端，记录真实差异及失败断言。若一致则保留，不能预填失败或通过。
3. 上游 TaskList 使用 React Query、Rome 任务类型和事件主题。保留原行布局与交互，沿用 PA 的 tasks、selected、open、variant 和现有分组结果。不得引入第二套查询或状态判断。先核对菜单所需操作是否已有公开回调。
4. 同输入复跑，附上差异与可见证据，再扩展至 R3。R2 业务缺口不得阻塞无关文件。

## 清单和验收

[执行表](ROME-REBUILD.tsv)初始包含 [W09](../frontend/provenance/rome-sources.json) 中 161 条映射涉及的 158 个不同源文件，另列 15 个待核对的内部源码文件，均不代表要新增 npm 包。每一行源路径相对 frontend/rome，目标相对仓根，多目标用竖线分隔。待核对文件须先确认消费者，未使用时记录排除理由。新增内部源码按源路径去重补行。初始映射不代表已经验证。

- 开工时填负责人、非作者、实际入口与首个反例。源码差异列记录原样、适配、保留、排除或受阻，附补丁及原因。实际迁入后同步 W09 来源与许可。
- 交互和视觉分别记录未验、通过、失败或受阻及证据路径。按 [V01–V11](FRONTEND-VISUAL.md) 适用场景，用相同窗口、语言、主题和状态对照 Rome 与 PA，检查 DOM、键盘、错误态、空态、长内容和焦点。隔离测试数据不得进入生产。
- 仓根运行 `bun frontend/checks/rome.ts` 核验归档，`bun frontend/checks/provenance.ts` 核验来源。它们不能证明真实页面用了原版。另按 [TDD](TDD.md) 执行受影响的类型、构建、组件与桌面验证，冻结时执行适用的 B1–B9。未跑、环境失败和业务阻塞分列。
- 按 [TEAM](TEAM.md) 交接候选、首败、同输入复跑、实物与未验证项。正式入口、源码差异、交互、视觉及独立复核齐备后才签收。缺口留在表内，不以删除测试或降低要求换取通过。

## 业务缺口

初始未做逐项业务核验。缺口只在确认现有公开能力不足后编号为 G001、G002 等，回填执行表。先查真实消费者，不凭上游菜单或文件名判定缺失。业务补齐需另行立项。

| 编号 | 源文件与正式入口 | 复现条件和期望 | 现有能力及证据 | 缺少字段或动作 | 受影响展示与保留行为 | 后续归属与状态 |
|---|---|---|---|---|---|---|
