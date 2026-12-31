# #881 · Rome 前端迁移执行记录

执行顺序与验收要求以 [v3 主计划](ROME-1TO1-PLAN.md) 为准。这里只记录基线、清单口径、缺口和证据。旧 R 编号仅供追溯，实际执行看 [源码表](ROME-REBUILD.tsv) 的执行阶段，包名裁决见 [依赖表](ROME-PACKAGES.tsv)。

## 提交索引

| 阶段 | Commit subject | 范围 |
|---|---|---|
| 逐态视觉复查 | `fix(frontend): align Rome search, file preview, drop overlay and usage visuals (#881)` | 搜索、预览、拖放、趋势及表格，修正截图配对 |
| P0 | `feat(frontend): prepare Rome migration and align shared UI, dependencies and themes (#881)` | v3 主计划、基线、源码和依赖清单、扫描工具与任务数量回归 |
| P1 | `feat(frontend): prepare Rome migration and align shared UI, dependencies and themes (#881)` | 公共组件、依赖、双主题、双语与 Markdown 配色 |
| P2 | `feat(frontend): align Rome quick task popover and preserve all PA tasks (#881)` | 快捷任务弹窗、八态图标、全部任务保序与 BP01 回归 |
| P3 | `feat(frontend): align Rome shell, navigation and task search (#881)` | 外壳与导航、分类搜索、抽屉、分栏与焦点恢复 |
| P4 | `feat(frontend): align Rome main chat, composer and uploads (#881)` | 主聊气泡、组字保护、附件进度与滚动锚点 |
| P5 | `feat(frontend): align Rome file views, library and task workspace (#881)` | 文件详情、资料库分栏与网格、任务关联和标签保活 |
| P6 | `feat(frontend): align Rome usage, login and settings overlays (#881)` | 用量图例、占比与骨架屏，登录防重提与短窗适配，设置覆盖与焦点恢复 |
| P6 全量复跑记录 | `docs(frontend): record Rome migration regression results and remaining acceptance work (#881)` | 候选 9dfa08b55 的测试结果、来源核对与剩余验收项 |
| P6 补验 | `test(frontend): verify Rome message bindings and record desktop regression evidence (#881)` | BP03、Rust 生产者、独立参考与 WebView2 |

P0 与 P1 共用一次提交，以下各阶段保留提交前的基线和验证记录。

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

## 清单口径

初始 W09 的 161 条映射对应 158 个不同源文件，另有 15 个待核消费者。P0 新列 8 项，共 181 个执行起点。另附 306 行 REF，仅作直接引用核对，不重复计入起点。源路径相对 frontend/rome，PA 目标相对仓根，竖线分隔多目标。新增路径是候选，不表示文件已迁入。职责初判按主计划 3.3 编号，须逐项核对。P1–P6 分别有 101、6、14、34、16、10 行，含只读和暂缓项，不表示工时占比。

| 组 | 归档范围 | 候选归属 |
|---|---|---|
| D1 | packages/ui/src、packages/web/src/globals.css、web-content 与 rome-node-ui 的已选样式和资源 | design-system 组件、主题、Markdown 与本地资源。保留 PA 主题启动和离线字体策略 |
| D2 | packages/web/src 下的 i18n、hooks、lib | assistant-web 的 locales、hooks、lib 等现有目标。只取翻译、展示工具和本地交互，排除服务、凭据、业务状态与网络 Hook |
| D3 | packages/web/src 下的 shell、pages | 按已有 shell、auth、tasks 等职责分配，核对路由入口，保留登录门和应用注册 |
| D4 | packages/web/src/components，按 concierge、chat、projects 等子目录成批提取 | 按执行表落入 tasks、chat、files、library、usage-dashboard 等目录。先处理任务列表依赖，后处理聊天总装 |

## 业务缺口

| 编号 | 源与入口 | 现有证据及影响 | 保留行为与归属 |
|---|---|---|---|
| G001 | LoginPage / main.tsx | 正式入口渲染 LoginPage，无 app 时表单禁用。预览 mount.tsx 注入端口、SessionController、DetailContext，Workspace 负责 QueryClientProvider、HashRouter、AuthGate、焦点与在线恢复及挂起 | 保留正式登录门和预览隔离，待 #885 独立合入后验切号、订阅、主题和正式路由 |
| G002 | TaskList / ChatComposer → ConciergeQuickBar | 主聊只传 app，未提供 onOpenTasks。TaskList 仅以快捷模式呈现，测试注入回调不等于产品提供独立面板 | 保留 PA 可见任务及既有选择动作，禁止照搬分组过滤和六条上限。独立面板待产品另立项 |
| G003 | QuickOutputList / ConciergeQuickBar | Rome 按 chatId 汇总子任务产出并按 outputId 打开。PA 快捷栏只有能力、资料库和任务，FileStore 只有上传、库和精确资源读取，OutputsPanel 按消息关联 | 不新增全聊聚合入口，保留逐消息成果和资料库。业务另立项 |
| G004 | ChatPendingCardJump / MessageList | Rome 按待处理卡 messageId 跳转。PA 消息投影没有待审批卡 ID，任务 sourceId 指向来源消息，waitId 属任务 | 不推测消息锚点，保留任务红点、选择与已有消息定位。业务另立项 |

## P0 · 首轮基线（历史记录，后续以本页末尾复跑为准）

候选为 feat/pa-rome-rebuild@3500b077c 加本轮工作树差异。远端 main-latest 为 a94a6e766，较分叉点多一项签收规则文档变更。#885 远端头为 858a6a521。未切换基线、未修改生产代码、依赖或锁。写集限 AGENTS、四份 Rome 文档与表、scripts/rome-p0 源及测试、composer-routing 浏览器用例。非作者待指定。

### 执行证据

本地原始日志位于 .scratch/rome-p0/，不入库。Windows、Bun 1.4.0、Node 26.5.0。Playwright 默认查找的 shell 1248 缺失，改用当前进程 B1_PLAYWRIGHT 指向本机 playwright-core、B1_HEADLESS 指向已装 shell 1234（Chromium 151.0.7922.34）。未改全局配置。跨机复跑需显式指定兼容路径。

| 检查 | 结果及限制 |
|---|---|
| bun run test:migration | 编辑浏览器用例前整套批次 0–6 通过，见 baseline.log。锁定安装无变化、归档 2108 项、W09、类型、生产与预览构建通过，224 项 DOM 检查通过。构建有压缩后分块超过 500 kB 的提示，保留原阈值 |
| bun run test:frontend | 216 通过、0 失败、2 跳过。运行中 Rust 宿主解码与已发布晨报个人金额 Rust 传输用例未验 |
| BP01 数量与选择 | .scratch 中临时 Vite 转换只给 TaskList 增加 slice(0,6)，同一组 8 条输入报 BP01 missing task 7（bp01-red.log）。去掉注入后原行为通过（bp01-green.log），正式测试文件复跑通过（bp01-final.log）。这是模拟故障，未发现 PA 本身截断。已验第 7、8 条选择、事件顺序与关闭。焦点、长列表可见区域、结束态和留稿组合待 P2 |
| bun test scripts/rome-p0.test.ts | 首次无模块，增补反例后未映射路径与 CSS inline 识别两项失败（ast-red.log、ast-red2.log）。路径计算先报缺少导出（routes-red.log），修正后 6 项通过，扫描复跑输出逐字节一致，单独 strict tsc 通过 |
| PA 预览取证 | 本机 evidence.mjs 复用 matrix.mjs 的合成输入、断外联和断言，增加截图并调整端口、尺寸和预期总数。screens.log 共 168 项通过。登录、用量、任务、草稿、中断、资料库、设置 × 3 尺寸 × 8 组合，.scratch/rome-evidence/P0/场景/主题-明暗-语言-宽度/PA-before.png。预览默认缩放、DPR 1。尚未与 Rome 原版逐图对照或验正式入口 |

### 扫描与依赖

在仓根运行 bun scripts/rome-p0.ts > .scratch/rome-p0/scan.json（先创建输出目录）。扫描只读归档和 TS 导出，不执行上游代码。files 为递归路径，refs 中 planned 指引用方在计划内，target 为本地解析路径，missing 为相对设计系统根出口缺项，review 标出已知风险。包表引用次数含类型、样式和子路径，含递归列已包含直接次数。CSS 的 @source 及动态表达式需人工核查，不展开通配符或执行构建插件。外部包按包名止步，扫描结果不能作为安装清单。

- 181 个起点，1357 条直接引用。沿相对路径及 Web 别名递归共 702 个文件、3865 条引用。306 个表外源被计划文件直接指向，含上游业务。按可达展示消费者复核后再增行，禁止全量复制。
- 96 个包初审为 43 保留 PA、3 映射、49 排除、1 暂缓。Radix 图标需核对 HamburgerMenuIcon、ActivityLogIcon、ArchiveIcon、CalendarIcon、DashboardIcon、GearIcon、Pencil2Icon、ChatBubbleIcon。未决定放开边界。新包许可、脚本、下载地址与 peer 如需引入须先复核。
- Web 计划文件相对设计系统根出口缺 77 个不同符号，包含 74 个 Lucide 名称（含类型）、toast、CommandGroup、stopEnterPropagation。后两者已有内部实现。仅对保留的展示消费者补导出。完整候选按 scan.json 的 planned 与 missing 筛选。
- rewrite 仅对内存文本作命名导入合并和显式路径替换，已测别名、类型、重复执行与拒绝路径。尚未在真实批次执行转换。relativeRoutes 可按已审定的同包目标重算相对路径，拒绝跨包、越界及多目标。15 行 PA 目标待确认，混合文件逐项人工定案及测试映射仍待完成。

### 未验与交接

按主计划第八节继续跟进相同输入下的逐图对照、其余状态、正式接线、真机 WebView2/IME、测试授权和独立复核。没有执行真实云端业务请求。P0 未关闭，未启动 P1。

### Rome 参考采集 · P0 第一批

独立 Rome 仓库 HEAD 为 7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b，与归档一致。使用该仓自己的 pnpm build:kit 和 mock/rsbuild.e2e.config.ts，仅监听回环地址。禁用后端代理，通过严格 MSW 模拟数据和浏览器请求拦截隔离外联。未把独立仓源码或构建输出接入 PA。模拟入口包装了输入框、滚动与工作区，不能据此签收真实服务或滚动时序。

- 本机 .scratch/rome-evidence/P0/场景/主题-明暗-语言-宽度/Rome.png 共 168 张。main-chat、quick-tasks、quick-outputs、search 使用 /message，quick-empty 使用 /chat/mock-topic-travel，settings 使用 /settings/general，login 使用 /login。各场景 24 组合，同主计划三尺寸、两主题、明暗和中英。已核实文档语言、主题、明暗、视口及 PNG 尺寸。索引在 .scratch/rome-p0/reference.json 与 login-refs.json。
- 模拟环境默认已登录，直接访问 /login 跳回主聊。仅在独立测试上下文令 /api/bootstrap 返回 needs-signin，采集真实 LoginPage。原版用户名和密码与 PA 邮箱验证码属于产品差异，保留 PA 字段和流程。没有提交表单。
- quick-tasks/ember-light-zh-CN-1024/interaction.webm 记录红点、打开、悬停、Escape 关闭、再开与选择。实测 Escape 后焦点返回任务按钮，选中后浮层关闭。窄窗抽查可见六行及全部任务入口。按 G002 保留 PA 已有可访问任务，禁止照搬六条上限。
- 两套截图数量相同，场景及数据不完全对应。仍需同输入复验，尤其是 PA 快捷任务、文件预览、用量及异常场景。不据此判定视觉通过。

## P0 技术交接 · 2026-12-31

**技术准备完成，独立复核暂缓，未签收。** 负责人为 #881 前端。仍在 3500b077c 的隔离工作树，候选为本轮八个文件的暂存差异。重新获取的 origin/main-latest 为 e101575d0，分叉后四个提交，未变更 frontend、根 package.json 和 bun.lock。合入前同步重验。未动业务、锁、B1、W09、生产文件与只读归档。

### 文件与引用

- 源码表 D1–D4 仍为 181 个起点，原 15 项未定目标均有裁决。类型 1–4 依次为 85、77、8、11 个。空目标用破折号标明无消费者。新目标表示获准在对应批次按消费者迁入，不表示已创建。PA 入口按 main.tsx 和 mount.tsx 分别递归查本地导入、再导出、样式及共享出口，69 项两端静态可达、81 项仅预览、31 项无当前路径。包含类型和桶导出，不能据此认定页面已使用。原始图见本地 edges.json。
- 修正 Worker 扫描后，181 个起点共 1358 条引用，递归 702 个文件、3866 条引用。306 个额外直接源均在 REF 行登记。28 个 UI 转发映射至共享出口，5 个展示适配为 ChatNotice、MessageRow、use-bubble-arrivals、theme-context、use-settings-back，7 个仅局部对照，266 个排除。其余 215 个仅间接可达，不单独引入。五个展示适配的直接依赖仅涉及 React、已映射 utils 和 theme。REF 的引用方为上游组件名，D 行的消费者为 PA 导入者或计划接入点。真正落地时按源去重并更新 W09。
- 两个非字面动态加载均在已排除的 AppComponentView、rome-app-host。@rome-os/app-runtime 仅从上游应用 settings.ts 间接可达，不安装。三个无文件目标的局部样式引用是 node-ui 通配符、streamdown 目录和 mock 排除路径。P1 清除 theme/node.css 跨归档扫描，沿用 PA 的 PostCSS、typography 和本地 Markdown 扫描目录。禁运行归档或导入上游构建、测试工具。

### 包与出口裁决

[依赖表](ROME-PACKAGES.tsv)共 96 包，43 保留、3 映射、49 排除、1 在 P1 引入。45 个同名 PA 包核实了现装版本、锁文件分发地址、许可、React peer 与安装钩子。三个工作区声明位置未发现同包不同版本，React 与 React DOM 19.2.8，Dialog 1.1.15 单实例。现有版本不随 Rome 升级。不把仅递归命中的包加入锁。

唯一计划新增为 @radix-ui/react-icons 1.3.2。为保留原始图形，P1 先测设计系统允许、应用直引拒绝及未知包拒绝，随后只在设计系统精确声明并统一导出。已比对 Rome 锁与 npm 元数据的 tarball integrity，MIT，兼容 React 19，无安装钩子。P1 随包保留声明，单次更新锁，复验冻结安装与重复实例。HamburgerMenuIcon 用于外壳、ChatBubbleIcon 用于任务卡、Pencil2Icon 和 GearIcon 用于已有对话及设置。无对应导航的 ActivityLogIcon、ArchiveIcon、CalendarIcon、DashboardIcon 排除。

77 个缺失符号按消费者裁决如下。P1 仅随保留的展示使用补出口，禁止为凑齐候选新增产品动作。

| 消费者 | 预留公共出口 |
|---|---|
| P2 TaskGlyph | Circle、CircleAlert、CircleCheck、CircleStop、CircleX、Clock |
| P3 外壳、搜索、分栏 | CommandGroup、stopEnterPropagation、SearchX、MessageSquare、ListTodo、PanelRightClose、PanelRightOpen、AlertCircle |
| P4 消息、错误和输入 | CircleHelp、CircleSlash、CirclePause、Info、TriangleAlert、Lock |
| P5 文件、任务、资料库 | ChevronDown、ChevronRight、LayoutGrid、FileCode2、LucideIcon（仅类型） |
| P6 表格、设置与共享提示 | ArrowDown、ArrowLeft、toast。Toaster 已有内部实现，统一从共享层导出 |

其余 49 项不预先导出。按 scan-final.json 中计划文件的 missing 去重后扣除上表。主要来自供应商、动态应用、分享、管理操作、无独立列表和无预览权限的分支。已核对 lucide-react 0.468.0 的 73 个运行时符号，LucideIcon 只作类型。不得用 toast 覆盖 PV07 错误分类。

### 试转与验证

- 原始记录位于 .scratch/rome-p0/。final-red.log 保留动态引用与静态同名误放行、漏扫 Worker 和公共出口读取缺失的首败。table-red.log 为清单测试分隔符写错，已修复。bun test scripts/rome-p0.test.ts 覆盖 10 项，包括直接引用覆盖、包引用计数、真实源试转和拒绝用例。运行 bun scripts/rome-p0.ts 输出 JSON，REF 不作为扫描起点，重复扫描应一致。
- 暂存根 .scratch/rome-staging/P0/。六个归档原件按相对路径复制，只有 QuickListParts.tsx 在暂存根额外生成转换件。仅合并 ArrowRight 与 Skeleton，ReactNode 的 type 导入和原展示正文保留，二次输出不变。bunx --no-install tsc -p .scratch/rome-staging/P0 --noEmit 通过。TaskGlyph 缺 Circle 等、ConciergeQuickBar 缺 Brain 且含上游模型分支、TaskList 依赖上游查询、QuickTaskList 和 quick-tasks 含上游业务类型，均停止自动转换。P2 先裁剪已排除分支并保留 PA 快照与绑定，再迁展示，不将五项拒绝记作已迁移。
- 完整复跑 bun run test:migration 返回 0，批次 0–6 和 224 项 DOM 检查通过，单测 216 通过、2 项 Rust 联调跳过、0 失败，见 p0-final.log。未验证真实云端、桌面 WebView2、真机输入法或正式登录后工作区。分块提示不改阈值。
- BP01 追加工作区预览取证。按 matrix.mjs 受控端口和 H1 结构隔离构造 8 条任务，包含一条等待与末项已完成。三尺寸八组合均存在 8 行。初始末项在滚动区外，滚轮下滚 560 后用 elementFromPoint 检查末行中心可命中，Escape 后焦点回到任务按钮。24 组均通过，见 quick.mjs、wheel.mjs、quick.log、wheel.log 及 .scratch/rome-evidence/P0/quick-tasks/各组合/PA-before.png、PA-wheel.png。首屏容纳行数有限，不等于丢失任务。Rome 截图仅作视觉参照，PA 不照搬六条截断。
- BP02/03 由 files.test.ts、library-preview.mjs 和 journey.mjs 复验。BP04/05 由 composer.mjs 和 composer-routing.mjs 覆盖。BP06/10 由 session.test.ts、input.test.ts、identity.mjs 覆盖。BP07 设置与 BP08 滚动分别查 settings-dialog.mjs、scroll.mjs。BP09 查 task.test.ts、task-cards.mjs，BP11 查 file-preview.test.ts、library-preview.mjs，BP12 查 chat-bubbles.test.ts、task-cards.test.ts 和会话错误。此处为回归入口，各阶段仍需按主计划 8.3 确认具体故障输入与预期。

### 外部事项

按本轮安排暂缓 #881 非作者复核，正式签收前由集成负责人协调。查询 #885 为 OPEN，作者 @runcyt，未指定 assignee、里程碑或合入窗口。保留 G001，P2 再核，正式入口关闭前不得签收 P6。P0 技术工作不依赖 #885 合入，未改动该 PR。

## P1 公共组件、依赖与主题

基于 #881 工作树 3500b077c 和 P0 候选。技术回归通过，暂缓非作者复核。正式入口仅验证锁定登录页，工作区仍用受控预览。G001 和 #885 继续独立跟踪。没有修改登录受理、会话生命周期、文件权限、业务请求或桌面协议。

### 逐文件与包

- 按台账将 101 个起点和 29 个 REF 复制至本机 .scratch/rome-staging/P1/，保留相对路径。63 个目标与源文本一致（统一换行），其余按 W09 记录本地导入、被动渲染、文案或主题差异。28 个再导出映射至公共包，theme-context 单独落地。移除只含归档扫描指令的 node.css 及其导入。W09 共 167 个目标。已有但未挂载的组件保留，逐页交互随真实消费者验收。
- 设计系统精确新增 @radix-ui/react-icons 1.3.2，Bun 锁只增加该包声明与解析，SHA-512 与 Rome 锁匹配。B1 仅放行设计系统包根。公开四个 Radix 图标和 Toaster，另补齐 P0 列明的 28 项。scan.json 对比 P0 的 scan-final.json，计划源缺失符号由 77 降为 49，剩余均属 P0 排除分支。未挂载全局通知或替换 PA 错误反馈。
- 登录与预览共用 ThemeProvider，保留 theme-boot.js、flowy 偏好键及静态双主题。切换色板保留系统跟随，手动明暗单独持久化。自动密度按指针解析，根节点同步 data-ui-scale，卸载恢复旧值。原设置选择器保持不变。新增 chat:markdown.code 和 files:view.noRowsToPreview，保留原 common 键。六个命名空间比较中英键、占位符和禁用文案。
- Markdown 保留 PA 禁用外链、图片与不可信 HTML 的处理。常规 RGB 沿用原转换，现代颜色经浏览器 sRGB 画布转换。计划的 14 组未列具体键，按固定源实际返回的全部 22 个颜色变量测试，另用本地图表验证 8 个 Pele SVG 色槽。聊天中的 Mermaid 仍为被动代码块。

### 首败、复跑与证据

原始日志位于本机 .scratch/rome-p1/，截图位于 .scratch/rome-evidence/P1/场景/组合/。均为隔离测试材料，不提交。

| 检查 | 首败与修复 | 复跑 |
|---|---|---|
| B1 与 PV04 | red.log 记录设计系统导入被拒、跨归档扫描和两个缺失命名空间 | final-check.log 冻结安装、来源、221 项单测、类型及构建通过，2 项 Rust 联调跳过。scantest.log 另有 10 项通过 |
| 缩放与交互 | settings-red.log 根缩放缺失。首次测试的下拉键盘选择未稳定落到目标，改点明确选项。test.log 中 W09 与 V09 失败后保留原选择器，直接序列化像素 | settings2.log 桌面及触屏通过，migration.log 另测主题持久化与焦点恢复 |
| Mermaid | markdown-red.log 中 Ember 暗色背景从 OKLCH 错转为 #000037，预期 #14110f | settings-dialog.mjs 在中英两种环境分别核对四套配色，chart.mjs 与 chart.log 另验实际 SVG |
| 窄窗 | narrow-red.log 中新增缩放容器导致登录页 360×800 下最小高度从 720 变为 800，更新 shell.css 选择器 | narrow-green.log 正式构建复跑通过，四模式、14 个本地字体、零外部请求 |
| 完整回归 | bun run test:migration | migration.log 批次 0–6 和 224 项 DOM 检查通过。此后对正式登录页窄窗修复另跑 check:frontend 和 rome-kit.mjs。保留预览大块提示，不放宽阈值 |

evidence.mjs 在 1440×900、1024×768、360×800 下采集登录、用量、任务、草稿、中断、文件与设置，覆盖双主题、明暗和中英。对照 P0 的 PA-before.png，168 张 PA-after.png 中 166 张逐像素相同。pixels.json 记录初次结果。Slate 浅色 1024 下，中断中文页 14 个像素不同，复拍一致。用量英文页复拍仍有 21 个像素不同，RGB 单通道最大差值 1，保留 PA-repeat.png 供 P6 复核。此处只比较 PA 前后，Rome 与 PA 场景输入不同，未作整页像素一致签收。未验证 WebView2、真实账号或云端调用。

## P2 快捷任务弹窗

基线为 #881 的 9e042e6a4。按 [执行清单](ROME-REBUILD.tsv) 处理 D4 六个源文件和一条 REF。原件在 .scratch/rome-staging/P2/，日志和取证脚本在 .scratch/rome-p2/。非作者复核暂缓，正式入口未验。

| 维度 | 预览证据和差异 |
|---|---|
| 源码 | QuickTaskList 和 QuickListParts 新增两条 W09 映射，合计 169 条。TaskGlyph 保留原旋转环，暂停用 CirclePause，未知值回退 Circle。quick-tasks.ts 仅作反例。plain-click.ts 仅核对链接语义 |
| 结构 | ChatComposer → ConciergeQuickBar → TaskList → QuickTaskList。弹层直接容纳滚动列表，保留 ul/li 和标题、状态两行。PA 使用按钮按 taskId 选择，保留 aria-pressed。分组 CSS 只作用于原面板。空和未确认使用带 status 的 Note，无加载事实时不引入骨架。LayerFooter 仅有回调才渲染 |
| 视觉 | 对照 P0/quick-tasks 的 Rome.png 和 P2 同场景 PA-before、PA-after。抽查 Ember 浅色英文 360，左右各 12 px，行内间距 12 px，行圆角 8 px，Funnel Sans。原版六行加页脚，PA 八行且无全量页脚，保留版本与待回执，等待色和运行环沿用原版。没有逐像素等同结论 |
| 交互 | composer-routing.mjs 验八态保序、第七项停止及第八项结束分别只回传原 ID、关闭留稿、红点、焦点、Escape、空和未确认。keyboard.log 另验 Tab 逐行定位、Enter 与空格选中。分组与折叠由 split-pane.mjs 测试入口覆盖。无产品独立面板，G002 保留 |
| 适配 | .scratch/rome-evidence/P2/ 下 quick-tasks 与 quick-empty 各 24 组，三尺寸、双主题、明暗、中英。after.log 检查八行、无横溢、层焦点和末行命中。empty.log 比对双语空态并确认无页脚。quick-long 在 360×800 八组各 16 行，滚轮前后用 elementFromPoint 检查末行并验 Escape 焦点，见 long-final.log |
| 业务 | 沿用 PA 快照顺序和全部任务，保留能力与资料库。未引入 Rome 查询、写入、时间估算、分组过滤或六条上限。未修改契约、会话、依赖和锁 |

red.log 记录旧界面没有语义列表及八态行标记的首败，旧 PA 原本就保留八条。green.log 暴露分组 JSX 重复，green2.log 的无快照样本误造了缺 tasks 的快照，修正夹具后 green3.log 通过。W09 登记改用 split-pane.test.ts，保留浏览器实测。migration.log 的 TS7053 暴露状态类型为开放字符串，改用 Map 和中性回退。scan-final.log 为 10 项扫描测试。

P2 复核 #885 仍为 OPEN，头 858a6a521。该候选在桌面分支以 mount(target, ipc) 接入，浏览器保留锁定入口。当前分支只验证受控预览，未移入该 PR。G001 待合入后核实启动主题、会话切换、订阅与正式路由。未测 WebView2、真实登录或云端调用。

完整复跑 bun run test:migration 见 full.log。批次 0–6、224 项 DOM 检查、类型、来源、正式和预览构建通过。单测 222 通过、0 失败，2 项 Rust 联调跳过。保留预览包体及 zod 注释警告。P2 未作正式签收。

## P3 外壳与导航

基线为 #881 的 5bd8769cc，P2 标题已写入提交索引和主计划。P3 按[逐文件表](ROME-REBUILD.tsv)处理 14 个目标和 ChatSearchHost 一条 REF。原件在 .scratch/rome-staging/P3/，脚本和日志在 .scratch/rome-p3/。非作者复核暂缓。

| 维度 | 范围与可复验差异 |
|---|---|
| 源码 | W09 新增 PageShell、builtin-nav 和 app-tile-icon，合计 172 条。PageShell 从 FlowyShellLayout 的账号概览消费，复用设计系统 PageTitle。FreePage 仅核对。ChatListEdge 仅相对导入不同，sidebar-shared 从 LINK_CLASS 起一致，use-chat-peek 全文一致，use-swipe-sidebar 保留 PA 的事件路径防护 |
| 结构 | AppGrid 控制四项现有路由及可见性，内置图标和标题元数据供搜索共用。图标只保留本地组件，搜索尺寸与选中色取 ChatSearchDialog 的 SearchPageIcon。RecentChats 使用主聊和快照任务。账号菜单只展示现有资料、设置和退出。FreeGrid 保持单 main 和原分栏，拖动时按 Rome 子窗口遮罩加透明覆盖层 |
| 视觉 | 对照 P0 的 main-chat 和 search 参考与 P3 同名场景。抽查 Ember 浅色英文 360 搜索层，左右各 16 px，顶部 80 px，搜索行高 56 px。Rome 的最近会话、项目及时间字段不在 PA 搜索范围，PA 展示有权访问的页面和任务，保留路径或类型。未作整页像素一致签收 |
| 交互 | Ctrl+K 和 Esc 关窗还焦、清空再次打开的查询、页面与任务分类、标记原文、跨分类空态提示、回车按原 ID 打开。手机搜索先关闭弹窗，再按导航收起抽屉。peek.log 核对桌面悬停及贴边展开、离开收起，正文未横移。drag.log 验拖拽遮罩释放和窄窗返回 |
| 适配 | .scratch/rome-evidence/P3/ 含 main-chat、search、match、empty、other-tab、profile、drawer、peek、phone-tasks、drag。三尺寸、双主题、明暗、中英均用本地隔离预览。drawer 只在 360 采集。peek、phone-tasks、drag 为专项尺寸，详见各脚本 |
| 业务 | 保留原 PA 字面匹配和会话授权。高亮只对已命中的标题应用。未接入上游网络、外链图标、动态应用或会话写入。BP10 对比反复开关搜索前后的宿主命令数，旅程另验写入 ID 与订阅数。保留 G001 和 G002，真实会话及独立面板未验 |

### P3 首败与复跑

- before.log 中 24 组关闭后均未回到主聊输入框。red.log 缺页面和任务分组，drag-red.log 缺拖拽遮罩。run.log 提示共享 Dialog 必须与归档一致，撤回类型扩展，改在搜索组件管理还焦，未放宽检查。run2.log 为首轮批次 2、4 通过记录。
- tabs-red.log 缺分类控件。empty-red.log 中其他分类有结果时仍展示全局空状态。保留 PA 的页面与任务范围，接入分类数量、原版局部空态和桌面按键提示。
- final.log 中 360 窗口资料库跳转 task-file 的焦点等待超时。FreeGrid 在存在消息定位或任务栏内已有焦点时跳过默认返回按钮聚焦，不改原件选择与加载。verified.log 同输入复验。scan.log 为 10 项扫描测试。

最终执行 bun run test:migration 2 4，verified.log 的两个批次和 224 项 DOM 检查通过。223 项单测通过、0 失败、2 项 Rust 联调跳过。类型、来源、正式构建、预览构建通过，保留预览大块和 zod 注释提示。journey-repeat.log 再验 1280 和 360 原件定位通过。verify.log 的 24 组搜索关闭均恢复输入焦点，检查 12 项初始结果、2 处匹配、无匹配、其他分类命中及外部请求。共 80 张 PA-before 和 155 张 PA-after，含 3 张专项截图。未验真实滑动手势、WebView2、正式登录和云端调用。

## P4 主聊与输入体系

候选为 #881 工作树，基线 77004ba0b。P3 标题已与 Git 核对。按[逐文件表](ROME-REBUILD.tsv)从只读镜像提取 34 个起点及 7 条直接引用到 .scratch/rome-staging/P4/。33 个起点有 PA 消费者，ChatPendingCardJump 只核对 G004。新增 5 个来源目标，W09 合计 177 项。原件比对、首败、预览脚本和复跑日志位于 .scratch/rome-p4/。

| 子批 | 保留与调整 | 复验 |
|---|---|---|
| P4.1 气泡与元信息 | 保留用户原文、来源、五分钟分组、时间和复制。按 Rome useBubbleArrivals 标记新增收发气泡，前插历史和已显示的预览转终态不重复入场。PA 没有 MessageRow 所需头像与轨迹，沿用 ConciergeGroup 和逐消息锚点 | chat-bubbles.test.ts、chat-geometry.mjs、scroll.mjs |
| P4.2 Markdown、代码和错误 | 保持静态链接、惰性内容及按消息和位置保存的折叠状态。错误卡复用 CirclePause、TriangleAlert 和 CircleAlert，历史读取失败用 ChatNotice 保留 alert 与手动重读。保留 PV07 分类和重复提示抑制 | chat-history.test.ts、task-cards.test.ts、chat-workspace.mjs、messages.mjs |
| P4.3 消息列表与滚动 | 保留 PA 分页、消息定位、流式顺序和主动离底。验证前插与离底收尾的锚点偏移不超过 1 px，粘底收尾气泡几何偏差不超过 0.5 px | scroll.mjs、journey.mjs |
| P4.4 输入与快捷键 | 组字候选留在当前输入框，结束后交回原编辑回调。键盘与表单提交共用同步组字标记。宽度变化时按字素测量提示，截断时保留完整标题 | composer.mjs 的桌面与触控模拟、composer.test.ts |
| P4.5 附件与发送 | 从 ComposerChip 只取原托盘使用的 UploadRing。接收时没有进度数值，显示不定进度，保留检查、取消和同名序号。保留原任务、修订、附件 ID、目标与一次提交路径 | composer-routing.mjs、after.mjs、remount.mjs，拒绝和断连留稿留附件。隔离端口下重复点击、卸载重挂仅一次提交 |

### P4 首败与复跑

- unit-red.log、composer-red.log、composer-routing-red.log 分别记录错误图标不符、组字时直接提交表单仍发出文本、接收态无进度环。首轮宽度用例错误假设触控 Enter 不换行，改为比较调整宽度前后的真实值。360 宽截图发现进度环叠在文件图标上，改为接收时替换图标并补断言。
- scroll-green.log 的测试复用了已落盘消息 ID，PA 正确去重后等不到下一段流。改用独立 ID。arrival-red.log 与 full.log 记录新增气泡缺少入场标记。verified.log 记录原版 findLastIndex 超出现有 TS 库范围，改用等价逆向查找，不提升编译目标。
- 取证脚本初版缺少异步回调，已修正。消息样本按接口倒序返回，在页面验证原文先于回复。before.mjs、after.mjs 和 messages.mjs 覆盖 Ember 与 Slate、明暗、中英及 1440、1024、360 三种宽度。证据在 .scratch/rome-evidence/P4/，按 main-chat、draft、receiving、unknown、outage、code、folded 分目录。对照 P0 主聊参考，抽查窄屏附件、读取重试和代码折叠，未作整页像素一致签收。
- #885 查询时仍为 OPEN，目标 main-latest，头部 858a6a521。本分支 main.tsx 仍显示登录入口，隔离预览使用 mount.tsx。未验正式工作区、WebView2、真实输入法、原生拖放和云端调用。非作者复核暂缓。G004 不从 waitId 或 sourceId 推断消息级待处理卡。

final.log 记录 bun run test:migration 0–6 全量通过，224 项单测通过、两项 Rust 联调跳过，DOM 224 项。scan.log 记录 10 项扫描通过。48 张改造前截图和 168 张改造后截图以本地隔离数据生成，复跑见 after-verified.log、messages-final.log 和 remount.log。

## P5 文件、成果、资料库与任务工作区

基线为 P3 提交 77004ba0b，P4–P6 按阶段分别提交。逐文件差异、消费者和用例见 [源码表](ROME-REBUILD.tsv) 的 16 个 P5 起点及 1 条局部引用。

| 子批 | 实际改动和范围 | 验证 |
|---|---|---|
| P5.1 文件和预览 | FileChip 保持原件与版本引用。FileDetail 接入现有 FileView 弹窗，头部与正文分开。保留只读静态阅读器和 CSP，未引入编辑、下载或外部导航 | files.test.ts 的 AT02 使用 UTF-8 字节验证 2 MiB 及多一字节拒绝。FS01 验脚本、事件、刷新和外链清理。file-preview.test.ts 验文本、表格和独立按钮 |
| P5.2 成果和版本 | OutputsPanel 仍按消息绑定原件、历史成果和最新成果。TaskLink 使用匹配 sourceId 的任务及原 selectTask。G003 无聚合接口，排除 QuickOutputList | journey.mjs 验原输入键、读取次数、旧版本与切号。library-preview.mjs 交替打开 v2、v1 并核对内容与回焦 |
| P5.3 资料库 | 文件与来源两栏支持指针和方向键调整，范围 35%–75%。小于 36rem 的容器隐藏来源说明，保留来源按钮。网格沿用同一组精确打开回调 | library-preview.mjs 验切换不触发读取、网格条目、分隔条、搜索和空态。详情继续使用 PA 弹窗 |
| P5.4 任务与审批 | 保留 PA 卡片、授权、修订和受理摘要。逐任务绑定等待项，不把受理视为执行成功 | task-cards.test.ts 验八态，task-cards.mjs 验 q1 受理后只读、重挂、q2 新审批与 q3 补充 |
| P5.5 工作区 | HorizontalScrollRail 包裹标签，继续用 fitTabs。按打开的任务 ID 保活面板，非当前面板隐藏且不可交互，关闭后释放 | split-pane.mjs 验 1280、767、360 下的切换、调整、节点保留、主聊滚动和焦点 |

## P6 用量、登录、设置与全量收口

[源码表](ROME-REBUILD.tsv) 的 10 个 P6 起点和 1 条局部引用已登记。W09 已更新，保留原有业务协议、身份门控、账户代际与用量计算。

| 子项 | 结构及交互 | 证据 |
|---|---|---|
| 用量 | 保留周期、余额、缺值和任务跳转。接入骨架、图例、占比条、标准表格。趋势图预留右端日期空间 | usage-period.mjs 验旧账号响应、周期、零值和未确认值、精确提示 |
| 登录 | 预览短窗只滚动表单，语言栏保持可见。正式锁定页保留顶部控件空间。提交时复查忙碌状态和验证码长度 | identity.mjs 覆盖切号与 360×320 短窗。rome-kit.mjs 保留 360×800 下 720px 的原断言 |
| 设置 | useSettingsBackdrop 保存原页面及地址。弹窗作为路由内容的同级节点渲染，平铺设置无嵌套返回。外壳约束为视口高度，消息区独立滚动 | settings-dialog.mjs 验快捷键、焦点、开关前后输入节点和草稿。bp07.mjs 用 50 条消息验证离底滚动、订阅及退订计数不变，未提交输入 |

### P5 与 P6 复跑及限制

本地日志在 `.scratch/rome-p56/`。五份 *-red.log 保留网格、任务保活、设置覆盖、用量加载和短窗语言栏的首败。full.log 的 V08 暴露文件行默认宽度缺失，已补齐 60%。run2.log 暴露短窗包裹层干扰锁定页高度，最终仅在有 app 时启用。长对话将外壳撑至 3781px，修复后 bp07-final.log 在 1440、360 两种宽度复验。run3.log 的矩阵与下一次构建重叠，旧模块被替换，结果不计入通过。

final.log 的鼠标拖动首败定位到来源标题覆盖分隔条中心。提升分隔条层级后，resize-release.log 验证鼠标及键盘均可改变列宽，打开次数不增加。focus.log 的长历史场景另暴露关闭设置后输入框失焦，改为在设置打开时保存触发元素，关闭时用 preventScroll 恢复焦点。settings-focus.log 覆盖两种窗口并复验原滚动位置。测试夹具最初挂起月度请求未触发骨架，改为选择需要远程读取的全部周期，extra.log 已通过。

| 隔离预览证据 | 位置与口径 |
|---|---|
| 常规场景 | `.scratch/rome-evidence/P56/` 下 login、usage、tasks、draft、interrupted、list、grid、library、settings，每组 24 张，共 216 张。evidence-release.log 检查页面溢出、异常和外部请求 |
| 补充状态 | busy、login-error、usage-loading、usage-partial 各 24 张，short 为 360×320 下的 8 张。extra.log 验忙碌中重复提交只请求一次、失败后手动重试及周期切换 |
| 文件与来源 | resized、missing、offline 各 1 张。notes.txt 与 photo.png 各 2 张，见 file-types.log。图片按 PA 能力显示提示，未加载外部图片。共计 327 张，使用隔离样本，未入库 |
| 视觉对照范围 | 参考 P0 的 Rome 登录、设置及 PA 改造前材料。抽查短屏语言栏、窄屏图表末项、网格、版本弹窗与设置。不同产品的数据、登录流程与页面集合有差异，未做全场景同输入像素签收 |

正式入口只验证现有锁定页。按安排不合入，不使用真实账号、云端调用或真实账单。WebView2、系统输入法、原生拖放、正式工作区与非作者复核仍待验。G001–G004 保留原裁决，隔离浏览器证据不能替代真机签收。

**历史中断记录。** `.scratch/rome-p56/release.log` 中 DOM 矩阵在 42/224 时按要求停止，后续已在 P6 提交上完整重跑。

## 全量复跑与验收差距

本次被测提交为 `9dfa08b55cdf6315049b17296837a6117e2893ea`，分支 `feat/pa-rome-rebuild`。本地证据目录为 `.scratch/rome-qa-9dfa08b55/`。start.log 与 end.log 记录相同提交及干净工作树。exits.txt 记录以下三条命令退出码均为 0。本次复跑没有失败项，早先的首败按阶段保留。

| 复跑命令 | 结果 | 证据 |
|---|---|---|
| `bun test scripts/rome-p0.test.ts` | 10 通过，0 失败 | p0.log |
| `bun run test:migration` | 批次 0–6 全部通过。锁定安装、Rome 归档 2108 文件、W09、类型、正式及预览构建通过。前端单测 224 通过，0 失败，2 跳过。DOM 矩阵 224/224 | migration.log |
| `node .scratch/rome-p56/focus.mjs` | BP07 在 Ember 浅色英文 1440 与 360 两种宽度均通过。关闭设置后草稿和焦点恢复，离底滚动位置分别保持 2401、2501 px，订阅与退订计数均未增加 | focus.log |

另见本机 `.scratch/rome-audit-9dfa08b55/` 下按提交命名的三份 JSON。P4、P5、P6 分别核对 34/7、16/1、10/1 条执行起点与 REF。三个 subject 在主计划和执行记录中一致，新增的 9 个源文件均已登记。P4–P6 未发现未解释的目标缺失或接口、只读归档、锁文件越界修改。该核对不代替非作者签收。

[依赖表](ROME-PACKAGES.tsv) 的 96 项均有处理决定，43 项保留 PA、3 项映射、49 项排除、1 项在 P1 新增。P0 初审中的暂缓项已处理。

### 全量复跑时的缺口（历史，更新见下节）

1. **BP03 组合场景。** journey.mjs 分别覆盖同名原件定位与成果修订。尚未找到两条消息各自同时带上传和成果、更新其中一项后逐一核对两组原件、历史版本及最新版本的完整证据。补该输入与请求标识断言，保留同输入复跑结果。
2. **两项 Rust 联测。** morning-brief-api.test.ts 中 `FLOWY_APP_WIRE` 与 `FLOWY_BRIEF_USAGE_WIRE` 对应的测试跳过。需用隔离 Rust 宿主实际输出核验应用解码与已发布早报的个人金额，分别记录结果。模拟端口旅程不能覆盖这两项。
3. **视觉与交互。** 按主计划 6.2 和 8.2 补同版本、同输入的 Rome 与 PA 证据，记录缺少参考的状态及允许差异。P1 留下的 Slate 浅色英文 1024 用量页有 21 个像素差异，单通道最大差值 1，需结合 P6 新布局复核。自动矩阵只覆盖其断言范围。
4. **桌面与复核。** 补 WebView2 实机窗口、缩放、真实中文输入法、原生拖放的证据。独立复核按安排暂缓。正式构建验证到锁定页，G001 正式工作区另验。G002–G004 维持既有范围裁决。未进行真实账号或云端调用。

## P6 补验结果

测试基于 `e69f7db53` 工作树，叠加本次 [journey.mjs](../frontend/assistant-web/tests/journey.mjs) 修改。产品、契约、依赖和归档不变。以下为定向补验，未重算上次全量统计。证据均在本机 `.scratch/`，不提交模拟数据、宿主输出、录屏或浏览器配置。

### BP03 与 Rust

- `bp03/red.log` 中第一条消息应有一个原件，旧测试投影实际为零。补入两个不同上传 ID，沿用相同文件名，先读 B 首稿，修订中确认旧成果不再充当最新成果。更新后按消息核对两个原件、A 成果、B 新版和历史首稿。两档均为 5 次唯一写入、1 次原键查询、2 次原件读取、7 次成果读取（含切号前预览）。该场景验证消息投影，选择器与原生文件接收另验。
- `bp03/green.log` 及最终 `final-journey-1234.log`、`final-brief-1234.log` 记录 1280、360 普通旅程和 `--brief` 均通过。默认浏览器构建 1248 不在本机，改用本机 1234。首次环境失败保留在同目录。
- `rust-wire/app.log` 来自桌面 `application_commands_use_the_real_login_and_local_calendar`，仅用隔离回环替身。账单组 `gateway::billing_tests::brief` 的 `usage.log` 为 14 通过、1 项需专用宿主。分别将这两份原始输出路径传给 `FLOWY_APP_WIRE` 和 `FLOWY_BRIEF_USAGE_WIRE`，运行 `bun test ./flowy_apps/morning-brief/frontend/morning-brief-api.test.ts`，`bun.log` 为 18 通过、0 失败、0 跳过，109 次断言。覆盖原跳过的应用解码与逐份个人金额。
- `bun run test:brief:rust` 在 `brief-host.log` 记录 empty、source、payer、different 均通过。后两项通过专用宿主调用上述 `usage_window`，各有 2 次账单读取。未使用真实账户及云端服务。

### 桌面范围

Windows 本机 WebView2 159.0.4402.78，以独立 WinForms 窗口、临时用户目录和本地虚拟域加载预览，禁用外联。主聊、用量、资料库均按中文在系统 150% 下实测。每页分别覆盖 100% 页面缩放的 1440×900、1024×768、360×800，以及 125% 的 1024×768、150% 的 360×800（均为 CSS 视口）。`rome-win/run.log` 与对应截图共 15 组，无根节点水平溢出或捕获到的脚本错误，主聊输入框底边均在视口内。非正式 Tauri 窗口。

- `rome-win/ime.log` 记录 WebView2 调试协议组字。输入 zhong 后 Enter 带 isComposing，写入 0 次。确认“中”后仍为 0，第二次 Enter 仅写“中”一次。未调用 Windows 拼音候选窗。
- `rust-wire/drag.log` 中 `unowned_drag_events_never_reach_tauri_or_selection` 通过。结合既有 composer-routing.mjs 覆盖非授权窗口拦截与前端目标、忙碌态、遮罩清理。独立 WebView2 无 PA 的 NativeDrop 插件，正式入口仍锁定，不能以 DOM 文件事件替代宿主接收。
- 实机余项为在接有原生桥的隔离 PA 工作区用系统拼音选词并确认只发一次，再将无敏感内容的测试文件分别从资源管理器拖向主聊、任务、忙碌态和弹窗，核对归属、拒绝、遮罩清理和无重复提交。无需真实云端消费。

### 六维对照与例外

源码和业务沿用上表 W09、逐文件清单与各阶段反例。结构、视觉、交互、适配按下表复核。独立 Rome 仍为基线 SHA，沿用 P0 回环隔离。新增 `rome-refs/records.json` 120 张，`confirmed.json` 记录其中 48 张文件正文及网络错误等待就绪后重拍。加上 P0 登录 24 张，`rome-win/index.json` 原索引收录 144 对同环境同尺寸图片，后续发现入口和统计范围误配，见[逐态视觉复查](#逐态视觉复查)。每场景为 Ember/Slate × 明暗 × 中英 × 三尺寸。截图配对仅核对维度，不表示逐像素相同。

PA 在 `rome-win/verified/` 复跑 144 张，检查主题、语言、字体、根节点与主要容器溢出、请求及写入。首次脚本漏计登录，实际 144 张却断言 120，保留 pairs.log，修正计数后 verified.log 到 144。另拍两日趋势 24 张，见 trend0.log、trend1.log 与 trend/。交互对照见 `rome-refs/interaction-1440.webm`、`interaction-1024.webm` 与 `rome-win/{ember-light-zh-CN,slate-light-en}-1024.webm`、clip.log（18 次视图检查）。Rome 1024 文件切换点击超时，录像用直接导航，1440 完成切换。PA 录像包含 Esc 回焦、选任务、搜索、留稿、阅读与设置。

| 场景与对应源、目标（完整路径见源码表） | 实证与裁决 |
|---|---|
| LoginPage、SettingsDialog 与外壳 | 登录默认态同环境配对，设置与搜索沿用 P0、P3、P56 和本轮录像。PA 保留验证码流程、会话范围与平铺设置。搜索不引入 Rome 项目，独立复验关闭回焦见 BP07 |
| TaskList → QuickTaskList | 同六个标题。Rome 全部任务面板与 PA 快捷列表入口、分组、状态信息不同。PA 六项均可见，另有 BP01 八项保序反例，G002 仍属独立入口缺口 |
| MessageRow → ConciergeGroup、ConciergeComposer | 使用京都行程、发布摘要和致谢三轮原文，六个气泡。抽查 Ember 浅色英文 360，双方均见末尾回复。PA 省略上游头像及分享、反馈等工具，外链按安全裁剪显示文本，分组、换行与输入框高度不同。Rome 录屏滚动 861→161→861，PA 锚点与焦点按 BP07/08 核验 |
| FileDetail → FileView | 同名 trip-plan.md 和相同两条行程内容。Rome 项目编辑区与 PA 只读弹窗分列。PA 核实第二条正文，不开放编辑、脚本或远端导航 |
| ProjectDashboard → ProjectDashboard、UsageSummaryView | Rome 严格模拟 GET 返回 503，PA 注入读取失败，核对加载结束与金额未知。Rome 正常图使用自带 ProjectDashboard.test.tsx 夹具，仅在隔离浏览器替换该读取。PA 另验空明细及 5 月 30、31 日 60、90 Token 两柱。只比较日期和趋势，不把美元、项目统计等同个人消费，未接真实服务 |
| P1 用量残差 | `visual-check/pairs.tsv`、usage.txt、`rome-win/clip.log`。Slate 浅色英文 1024 的 21 点在 P1 复拍与 P56 均比 P0 各通道低 1。坐标位于卡片圆角边缘，未发现由此造成的布局位移。P56 相对 P1 另有 51,436 点改变，包含 P6 布局改造。保留微差记录，不以调色抵消或宣称归零 |

本轮覆盖上述可比输入，未逐态复现两端全部业务数据、原生操作或像素一致性。正式入口、合入和非作者复核按本轮安排另计。

## 逐态视觉复查

本轮沿用 #881 独立参考版本 `7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b` 与 PA 隔离预览。对照范围取自 v3 §8.2，逐文件映射见 [清单](ROME-REBUILD.tsv) 和 [W09](../frontend/provenance/README.md)。本节更正上轮索引。环境相同只说明可并排看图，业务输入、展示范围和实际操作另核。

### 同输入修复与复验

| Rome 源 → PA 目标 | 原因和修复 | 本机反例及复验（路径相对 .scratch） |
|---|---|---|
| ChatSearchDialog → shell/ChatSearchDialog | PA 初始列表把标题放进滚动组，第一行提前 4 px，长列表少 32 px。恢复标题留白和默认列表总高度，查询后仍按原上限滚动 | visual-red/search-red.log 首行间隔 28 px。identity.mjs 加长列表验证 32 px。360 宽英文浅色抽查，双方框顶 80、首行 169、框底 610 px |
| FileDetail → files/FileView、workspace.css | 旧设置弹窗选择器给阅读器叠加了内边距和段落外边距。去掉旧覆盖，保留只读内容、长文件名截断、版本、副标题与关闭 | visual-red/preview-red2.log、preview-green.log。1440、360 宽头部 87→56 px，标题 18→14 px、字重 500→400，弹窗内边距 24→0 px。matrix.mjs 固化断言 |
| ProjectDashboard → usage-dashboard/ProjectDashboard、workspace.css | 趋势的两个描边按钮缺少可辨选中态，改用小号 SegmentedControl。旧通用表格规则覆盖列对齐和间距，来源表、任务表改为首列左对齐、数值右对齐和等宽数字 | visual-red/preview-red2.log、task-red.log 和对应 green 日志。分段项 0→2，matrix.mjs 验证选中项切换。表头 40→32 px，数据行 43 或 55→44 px，横向内边距 9.6→8 px。窄窗可横滚查看所有列 |
| Chat.tsx 拖放区、file-browser/DropOverlay → files/DropOverlay | 输入区沿用了文件浏览器的白底阴影。改用聊天区虚线、提示色、字号与层级。PA 拖放监听绑定到具体输入区，提示范围随当前接收区，避免指示不接收文件的位置 | visual-next/drop-red.log、drop-green.log。层级 20→30，移除 12 px 模糊。composer-routing.mjs 复验跨子元素、非文件、禁用和放下清除。三宽新图见 visual-next/drag-over |
| ProjectDashboard → 周期等待 | usage-loading 参考为完整项目骨架。PA 请求期间曾同时出现加载提示和空结果，改为未返回且无内容的区域显示骨架，已返回的明细和可核实余额仍可见 | usage-placeholder-red.log、usage-placeholder-green.log。usage-period.mjs 验等待时存在占位、返回后移除，跨账号复验 UC04、UC05、V10 |

### 分页状态与裁决

| 页面及源、目标组件 | 对照内容、差异及保留项 |
|---|---|
| LoginPage → 登录页 | login、login-busy、login-error、login-short。PA 邮箱验证码分步输入，Rome 用户名和密码同屏。英文窄窗默认表单少一行，居中后首项下移约 36 px。440 高语言入口可见。short 另有 PA 320 高短窗，单列 |
| SettingsDialog → 设置 | settings 比较弹窗边框和遮罩。PA 仅有现行外观、语言等选项。切换语言、主题及关闭回焦由 settings-dialog 和 BP07 验证，不按空白通用页作像素结论 |
| PageShell、RecentChats → 外壳与导航 | main-chat、drawer 比较顶栏、抽屉和遮罩。profile 底边对齐，PA 宽触发器已有账号名，缺少套餐时不重复显示标题，保留设置和退出。PA 入口随可用应用变化，未补项目或外部入口。peek、drag、phone-tasks 是侧栏探出、分栏拖动和移动任务入口的 PA 证据 |
| ChatSearchDialog → 搜索 | search、search-match、search-keyboard。默认近期对话与页面加任务分组不同。Lisbon 在 PA 只有一个匹配，另用 the 命中三项，16 组验证上下键唯一选中 1→2→1、Esc 还焦、零写入，见 visual-keys/run.log。empty 两边均无结果，文案行数不同。other-tab 分别选 Apps 和页面，空分类提示位置一致。match 为早期不同查询 |
| ConciergeEmptyState、MessageRow → ConciergeGroup、MessageList | chat-empty 的 Rome 参考是 /chat/new，新会话问候居中。PA 主聊沿用 ConciergeEmptyState 靠近输入区。long-chat、code 比较正文、围栏、行号和高亮。上游普通对话有头像和工具栏，PA 主聊没有。仅取 code-visible，排除已滚到提问处的 code 及误拍空页的 running。receiving、folded、outage、unknown 与历史前插按 PA 流式、折叠、断连及滚动行为核查 |
| ConciergeComposer → ChatComposer | draft、multiline、attachment、drag-over、drop。360 宽三行输入与附件框底部对齐。Rome 预览文件文本，PA 提示解析状态。DOM drop 后无附件，模拟宿主选择后才出现 notes.txt。interrupted 及异常留稿按 composer-routing 验证。未实测原生文件投递 |
| QuickTaskList、TaskList → 快捷任务 | quick-empty、quick-tasks 对应空列表和六个同标题项目。旧 all-tasks 下的 PA 图片实际为快捷浮层，改配 P0/quick-tasks。桌面浮层随触发器位置变化，缺少全部任务页脚和成果入口。quick-long、任务红点与选择另据 BP01。独立全部任务页面与 quick-outputs 按 G002、G003 单列 |
| QuestionCard、ApprovalCard、SettledCard → TaskChatCard | question、approval 仅比组件。Rome 支持多题、外发对象和审批详情，PA 只展示已有问题、版本及可选动作。execution、paused、settled、expanded、stale、unconfirmed 在 PA 独立验卡片，24 环境各 8 态，见 visual-next/cards.log。已回执卡片不等于任务终态。任务切换与标签保活另见 split-pane、journey。Rome task-error 是模型额度提示，不配 PA 未确认错误 |
| FileDetail、files-pane → FileView、资料库 | file 核对 trip-plan.md 两条正文。Rome 为项目编辑页，PA 保留只读弹窗。library、list、grid、resized、notes.txt、photo.png、missing、offline 分列。HTML 继续执行 CSP、无脚本和外链限制，原件与版本按 BP03、LIB01 核验。未将项目文件树冒充 PA 资料库 |
| ProjectDashboard → 个人用量 | dashboard-error 的项目接口 503 和 PA 金额未知、dashboard-fixture 的项目统计与个人统计分别标记输入不同。usage-empty 使用 Rome 空数组和 PA 零值夹具，PA 缺失项仍标为待核实。相同两日 60、90 Token 仅比趋势。usage、usage-partial、周期切换按 PA 权威数据验算。保留 P1 圆角边缘 21 点微差 |

### 复跑与证据边界

首次全量日志 visual-red/migration.log 止于分栏测试，未计通过。独立测试代理重跑 `bun run test:migration`，见 visual-red/migration-recheck.log。批次 0–6 通过，前端单测 224 通过、2 跳过、0 失败，DOM 224/224。两项 Rust 宿主用例沿用前次单独记录。之后调整拖放和用量加载样式，按影响范围复验。拖放单独复跑 composer-routing、来源核对和预览构建，三宽各 7 态共 21 张。最终用量改动通过类型检查、usage.test.ts 6/6、usage-period.mjs、来源检查和预览构建，usage-loading、usage-partial 各复拍 24 张，见 visual-next/usage-states.log。构建仍有 Rollup 注释和包体积警告。

本机 visual-next/index.html 可按场景、环境切换两端图，index.tsv 记录相对路径、尺寸与不同像素数。Windows Chromium，标准组为 1440×900、1024×768、360×800，Ember/Slate × 明暗 × 中英，短窗及专项检查另列。PA 加载本地字体，独立参考在 Windows 有字体回退，未用替换字体抵消换行差。仅对部分截图人工查看，其余以尺寸、像素统计和专项断言为准。截图与隔离脚本留在本机，不随仓库提交。

**索引共 61 个场景、1,150 行环境记录。** 双侧共 30 个场景、620 行，其中 23 个同类场景 452 行、4 个仅比组件 96 行、3 个输入或统计范围不同 72 行。以下单侧场景共 530 行，不计为双侧验收。自动化交互通过不能替代缺失的对照图。

| 单侧材料 | 状态 | 缺少的对照 |
|---|---|---|
| Rome 3 项 | all-tasks、quick-outputs、task-error | G002、G003 与独立模型额度错误。PA 未提供对应页面或同义状态 |
| PA 外壳和登录 5 项 | drag、peek、phone-tasks、match、short | 同样分栏操作、悬停及移动入口、历史搜索词和 320 高短窗。另有 search-match 和 440 高短窗双侧材料 |
| PA 主聊 5 项 | folded、interrupted、outage、receiving、unknown | 同一折叠位置、失败草稿、断线、流式时序和写入结果未知的参考输入 |
| PA 任务 8 项 | execution、expanded、paused、quick-long、settled、stale、tasks、unconfirmed | 对应任务版本、长标题、回执与执行时序。卡片快照和工作区交互分别保留 |
| PA 文件 8 项 | grid、library、list、missing、notes.txt、offline、photo.png、resized | 对应资料库入口、文件读取拒绝、相同文件类型和双栏宽度 |
| PA 用量 2 项 | usage、usage-partial | 与个人用量相同的统计字段、周期和部分核实标记 |

另有历史前插、任务结束和标签保活、HTML 沙箱、文件版本、设置切换与关闭焦点等按交互测试记录，未取得逐帧双侧材料。G001 正式工作区、系统输入法及原生拖放仍未覆盖。按本轮安排不处理合入和非作者复核。
