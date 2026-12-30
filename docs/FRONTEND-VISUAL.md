# Rome 前端1:1 高保真移植与逐页验收 · v5

[迁移方案](FRONTEND-MIGRATION.md) · [来源索引](FRONTEND-INVENTORY.md) · [Epic #877](https://github.com/Michael-Lfx/allo/issues/877)

**唯一视觉基线为 [Rome `7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b`](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b)。** 逐页保留原版结构、外观和交互，只替换业务数据和后端调用。缺失状态优先在原组件上补齐。禁止自行重新设计。

## 进度快照

**第 0、1 批已有作者核验，第 2 批工程候选已通过本地回归，逐页验收另由 #881 跟踪。** 直接沿用原版 React 页面、组件树、样式和交互，禁止重写展示层。按逐页截图、像素差异、源码、DOM、CSS 和行为联合验收。此前 160 张 Flowy 单侧截图只作布局回归，不能记为已对照。独立复验人待指定，已签收 0/8 批、0/11 组。

**当前进度**　`ui/rome-00-baseline` 基于 `main-latest@22908dcbf` 和已发布的 `b360c09e6`。[原始导入 6ed138e20](https://github.com/Michael-Lfx/allo/commit/6ed138e20361f23d5dc8274ca5a7ff71f31aac8c) 与 [校验候选 3cb188bec](https://github.com/Michael-Lfx/allo/commit/3cb188bec7ba42b431e07c07689392d3eddc6da5) 已推送。2,108/2,108 个文件与 Rome 基线的路径、模式和 Git blob 一致，缺失、多出、修改均为 0。未重写 React，第 0 批当时未切换正式入口。

**复跑**　空目录首败 `Missing Rome file DESIGN.md`。导入后运行 `bun frontend/checks/rome.ts` 通过。对候选执行 `git ls-tree -rz HEAD -- frontend/rome`，去除前缀后与清单及原仓固定树逐行核对。前端冻结安装、类型检查与 Vite 构建通过，PA 测试 159 通过、2 项 Rust 联调跳过、0 失败。上游测试随源码保留，未计入 PA 测试。推送检查中 Rust 工作区 452 通过、14 忽略，Clippy 和 Windows 发布构建通过。宿主校验确认嵌入当前 PA 产物，原版页面接入待验。

| 范围 | 已有证据 | 尚未完成 |
|---|---|---|
| 远端开发候选 | [b360c09e6](https://github.com/Michael-Lfx/allo/commit/b360c09e67a5ed9d54589e13c4a0955075db91dc) 已有 Bun + Vite 6、三个前端包、桥接、解码及业务预览。历史 B1 161 项通过，W09 登记 108 项 | [#879](https://github.com/Michael-Lfx/allo/pull/879) 和 [#880](https://github.com/Michael-Lfx/allo/pull/880) 均为业务草稿，未合并 |
| 本地开发快照 | `02c07566a` 消息分页、`145e4d36c` 用量时区及 45 个暂存文件。上次本地 B1 171 项通过，W09 登记 134 项 | 未推送，不能归入远端候选或独立复验结果 |
| UI/UX | 原版登录、空主聊、双栏任务已启动，三处 DOM 尺寸差异见下文 | 原版页面接线、逐场景计算样式和交互复验待完成 |
| 集成 | Windows 账号与任务命令配对、晨报四场景已有受控验证 | `main-latest` 保护未开启，00A 待会签，正式登录、真实 B2、正式窗口和非作者复验待完成。后端协同 [#878](https://github.com/Michael-Lfx/allo/issues/878) |

**第 1 批 · 作者核验通过，待独立复验**　[ui/rome-01-kit · f2b6a0437](https://github.com/Michael-Lfx/allo/commit/f2b6a04378824e715ee27909dcc8be53473a6b56) 从第 0 批候选继续。正式入口与隔离预览共用原版组件库导出和全局样式。恢复 Dialog、Sheet 的滚动处理及 Calendar，保留 PA 本地资源与 Markdown 适配。原始 2,108 项零改动。[W09 来源表](https://github.com/Michael-Lfx/allo/blob/f2b6a04378824e715ee27909dcc8be53473a6b56/frontend/provenance/README.md) 共 113 项，[本地字体](https://github.com/Michael-Lfx/allo/blob/f2b6a04378824e715ee27909dcc8be53473a6b56/frontend/provenance/fonts.json) 覆盖原版声明的三个字体家族、14 个拉丁字重与字形组合，中文沿用系统回退。

**第 1 批复跑**　全局入口、主题输出与字体覆盖首跑 3 项失败，补齐后 3 项通过。原版 `buildThemeCss` 输出逐字匹配。PA 前端 162 通过、2 项 Rust 联调跳过、0 失败。正式构建和隔离预览通过，预览有大于 500 kB 的分块提示。Windows 发布构建和宿主资源核对通过。[浏览器检查](https://github.com/Michael-Lfx/allo/blob/f2b6a04378824e715ee27909dcc8be53473a6b56/frontend/assistant-web/tests/rome-kit.mjs) 在生产构建上验证 Ember / Slate 明暗四种组合、刷新持久化、按钮计算样式（高 32px、字号 14px、圆角 10px）、图标、键盘弹窗与焦点返回。14 个字体全部加载，零外部请求。复跑方式见[前端说明](https://github.com/Michael-Lfx/allo/blob/f2b6a04378824e715ee27909dcc8be53473a6b56/frontend/README.md)。第 1 批当时为锁定外壳，页面与真实业务尚未验收。

**第 2 批工程候选**　[ui/rome-02-shell · 2b2b0a3d2](https://github.com/Michael-Lfx/allo/commit/2b2b0a3d2e3fc530883d597634bcde204399c6c0) 从 `f2b6a0437` 继续，和 [#881](https://github.com/Michael-Lfx/allo/issues/881) 的 `feat/pa-rome-ui-parity` 分开。原始树 2,108 项不变，[W09 来源表](https://github.com/Michael-Lfx/allo/blob/2b2b0a3d2e3fc530883d597634bcde204399c6c0/frontend/provenance/README.md) 共 136 项。正式入口已显示 Rome AuthScreen，保留 PA 运行信息与偏好控件。00A 待会签，真实认证未启用，邮箱输入和发送均禁用。

隔离预览通过 PA 会话控制器串起邮箱、掩码验证码、RomeShellLayout、导航轨、可调整宽度的侧栏、手机抽屉、头像菜单和通用设置。Ctrl+K 仅查 PA 页面与当前任务标题。主题、语言、明暗、界面大小使用本地偏好。Tauri 保留系统标题栏。Rome 的云账号、设备授权、升级、语音和商店未接入。

**工程复验**　V01 / V02 / V09 源码首跑 3 项失败，接入后通过。1280px 窗口首字段由 352×44 恢复为 320×32。768px 窗口曾因侧栏占位把任务输入框挤至 0px，按 Rome 721px 的工作区阈值修复。双主题 × 明暗 × 中英 × 4 个宽度共 32 组，192 次 DOM 检查通过。前端 165 通过、2 项 Rust 联调跳过，模拟登录、退出清理、主聊任务和晨报旅程通过。Windows 发布构建与宿主资源检查通过。预览构建仍有大分块提示。[复跑命令](https://github.com/Michael-Lfx/allo/blob/2b2b0a3d2e3fc530883d597634bcde204399c6c0/frontend/README.md) 仅记录工程结果，未执行真实登录或逐页像素比对。独立复验人待指定。

**下一步**　在 #881 保留 V01 原版与旧候选首败，按 v5 对照 V01 登录、V02 外壳和 V09 设置。协调两个分支的差异后再合入，逐页签收仍开放。

### 全量迁入范围

以 [逐路径清单](FRONTEND-SOURCE-FILES.tsv) 为第 0 批起点。清单来自固定提交的 Git 树，每行含分组、路径、文件模式和 Git blob ID。统计包括测试、Storybook、开发工具、样式、翻译、静态资源与配套文件。旧的 346 个候选、310 个净维护文件、769 个生产文件和下文 11 个场景组均不能作为迁移上限。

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
| 1 | 组件库、全局 CSS、主题、字体与图标 | 01 | 组件状态对照、离线字体与 W09 |
| 2 | V01 登录、V02 外壳、V09 设置 | 01–02 | 导航、顶栏、头像菜单和断点对照 |
| 3 | V03 主聊、V04 输入区 | 03、05 | 消息、Markdown、组字、草稿及滚动 |
| 4 | V05 分栏、V06 任务卡与恢复 | 04、06 | 双任务切换、审批、恢复与版本绑定 |
| 5 | V07 附件与预览、V08 资料库 | 05、07 | 只读阅读、历史版本与四入口回跳 |
| 6 | V10 用量、V11 晨报 | 08–09 | 周期、归因、跨账号与应用方复跑 |
| 7 | 全部页面和 Tauri 正式窗口 | 01–09 | 全量对照、B1–B9 适用项、真实旅程及独立签收 |

0 → 1 → 2 串行。外壳稳定后，3 → 4 为主线，5 可先做阅读器，等 3 完成再接附件。6 可按接口与应用负责人进度并行。各批汇合后做 7。共享文件由一人写入，晨报应用目录由任务 32 负责人维护。

UI 独立分支为 `feat/pa-rome-ui-parity`，从已含第 0 批的 `ui/rome-01-kit@f2b6a0437` 建立，目标为 `main-latest`。`feat/pa-frontend-v2` 仅保留业务实现和历史回退点。第 0 批全量迁入，后续分批接线与验收。每批登记写集、差异、复跑和非作者结论。

## 页面和状态登记

下表路径相对 [Rome 的 packages/web/src](https://github.com/rome-os/rome/tree/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src)，晨报路径相对仓根。路由列为 PA 入口，原版实际 URL、组件入口及操作步骤须从固定提交实测登记。各状态分别核验 DOM、CSS 和行为。无整页对应时按原组件组合补齐 PA 扩展。

| 编号 / 顺序 | PA 页面或入口 | Rome 源码锚点 | 逐项核验的状态与交互 | 接线状态 |
|---|---|---|---|---|
| V01 / 01–02 | `/login` | `shell/AuthGate.tsx`、`pages/LoginPage.tsx` | 初始、输入聚焦、验证码、等待、错误、失效返回 | 待接线验证 |
| V02 / 01–02 | `/` 外壳 | `shell/RomeShellLayout.tsx`、`shell/PageShell.tsx`、`shell/RecentChats.tsx`、`shell/RecentAppsRail.tsx` | 导航轨、列表展开与收起、顶栏、选中、悬停、窄屏开合、头像菜单 | 待接线验证 |
| V03 / 03 | 主聊 | `components/chat/Chat.tsx`、`components/chat/MessageList.tsx`、`components/chat/ConciergeTranscript.tsx`、`components/chat/ChatBubble.tsx` | 空态、长短消息、流式与最终消息、Markdown、代码块、历史定位与滚动 | 待接线验证 |
| V04 / 03、05 | 主聊与任务输入区 | `components/chat/ChatComposer.tsx`、`components/chat/composer/ConciergeComposer.tsx`、`components/chat/composer/PendingUploadsList.tsx` | 空白、组字、多行、工具条、拖入与附件、发送中、禁用、失败留稿 | 待接线验证 |
| V05 / 04、06 | 任务入口及分栏 | `pages/free/FreePage.tsx`、`pages/free/FreeGrid.tsx`、`pages/free/ToolWorkspace.tsx`、`components/concierge/TaskList.tsx` | 任务列表、单栏到双栏、切换 A/B、调整宽度、窄屏返回、保持主聊位置 | 待接线验证 |
| V06 / 04、06 | 卡片与恢复 | `components/chat/entries/TaskChatCard.tsx`、`components/chat/entries/QuestionCard.tsx`、`components/chat/approval/ApprovalCard.tsx`、`components/chat/entries/SettledCard.tsx`、`components/chat/entries/ErrorEventView.tsx` | 排队、执行、待答、审批、暂停、停止、完成、失败、未知、修订待实收、重挂 | 待接线验证 |
| V07 / 05 | 成果与只读预览 | `components/chat/FileChip.tsx`、`components/chat/outputs/OutputsPanel.tsx`、`components/file-preview.tsx` | 附件、成果、打开与关闭、加载、正文、长表格、不可用、焦点回到触发处 | 待接线验证 |
| V08 / 07 | `/library` | `components/files-pane.tsx`、`components/chat/outputs/OutputsPanel.tsx` | 搜索、空态、同名多版本、分页、回原委托、历史版本与缺件 | PA 扩展，待核对原组件 |
| V09 / 02 | `/settings` | `shell/ProfileMenu.tsx`、`pages/SettingsDialog.tsx` | 头像展开、弹窗、主题、语言、缩放、退出、Escape 后焦点 | 待接线验证 |
| V10 / 08 | `/usage` | `components/projects/ProjectDashboard.tsx`、`components/chat/entries/UsageSummaryView.tsx` | 汇总、周期切换、图表悬停、明细、零、部分、未知、切号 | PA 扩展，待核对原组件 |
| V11 / 09 | `/apps/morning-brief` | `example_apps/morning-brief/src/web/App.tsx` | 空历史、生成确认、等待、历史展开、来源回跳、错误与账号切换 | 待接线验证 |

## 验收方法

1. **文件完整性。** 用 `git ls-tree -r 7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b` 核对清单。逐文件登记目标、来源 SHA、许可、改动与测试。对未改文件比对 Git blob 与模式，改动文件保留补丁和理由。缺文件、错版本、漏许可、替换成自写同名组件均须报错。
2. **React 和 DOM。** 检查入口导入链、JSX、类名、层级、控件顺序、ARIA、图标和 Portal。适配放在数据接口、查询 Hook 与桌面桥。已有 Flowy 自写页面逐步退出正式渲染路径，保留业务解码、会话隔离、任务版本、文件安全和测试。
3. **CSS 与布局。** 核对样式文件、导入顺序、主题变量、媒体查询、字体文件和回退。在相同渲染器、DPR、缩放、语言、时间和合成数据下等字体与布局稳定，逐节点采集 `getComputedStyle`、伪元素及 `getBoundingClientRect()`，检查尺寸、间距、排版、颜色、圆角、阴影、滚动和断点。保留属性差异及原因，禁止靠额外覆盖样式模拟原组件。每个适用状态覆盖 Ember / Slate × 明暗 × 中英 × 1280 / 768 / 767 / 360px，各 32 种环境。无需出图。
4. **交互与状态。** 回放焦点、Tab、Escape、快捷键、IME、拖放、滚动、分栏、恢复与切号。业务状态先映射现有组件与插槽。PA 独有的暂停、恢复、待审批、修订未实收、未知结果和版本回跳，优先组合原组件，确有缺口才最小增补状态分支。记录触发、公开字段、允许动作、失败与恢复。无权限和未接通的能力不得发起调用。
5. **正式验收。** 逐页图片、结构化记录和测试断言一起交付。原版无同态时标记 PA 扩展，单验语义和组件复用。保留首败及同输入复跑。00A、B1–B9、W09、正式窗口、真实业务和非作者签收分别记录。

## 逐页面截图对比 · 必验

1. **先取原图。** 按上表展开页面、弹窗、抽屉和每个可达状态，另列新增入口。用完整 SHA 核验 Rome，在独立目录用其原始入口、路由、组件和 CSS 运行。仅在服务边界注入脱敏固定数据，不改展示层。记录真实 URL、导航步骤、数据版本和预期状态。原版未跑通时标记缺基准，禁止借用 Flowy 截图或重绘样稿。
2. **再取实图。** 在同机同浏览器版本、同视口高度和宽度、DPR、缩放、字体文件、系统回退、时区、时钟、语言和数据下重放。每个适用状态覆盖 Ember / Slate × 浅 / 深 × zh-CN / en × 360 / 767 / 768 / 1280 CSS px，共 32 组。起始高度 800、DPR 1、缩放 100%。断点专属状态分别登记适用宽度与原因。等字体实载、滚动及布局稳定后捕获同尺寸无损 PNG。动效另录相同时点和完成态，保留键盘、悬停、焦点和滚动复验。
3. **生成差异图。** 全视口按原像素坐标逐点比较，保留原图、实图、并排图及高亮差异图。禁止平移、缩放、裁边、整区遮罩或调整阈值消除差异。记录总像素数、不同像素数、比例和差异区域坐标，逐区关联节点边界和计算样式。字体、行高、留白、图标、阴影、对齐、折行、层级、动效与交互均按原版修正。环境不一致时先统一再测。
4. **判定。** 相同状态和输入要求原样一致。对 PA 身份、授权、安全拒绝或业务字段造成的必要差异，保留未处理原图和差异图，逐项写明契约依据、位置、影响和复验结论。不得放宽整页阈值或借业务差异改布局。原版无整页时，逐组件对照原版截图，另附 PA 全页图，标为扩展，禁止冒充整页 1:1。缺少原组件先登记，禁止自行补设计。
5. **逐页签收。** 缺证据、未解释差异、交互回归或未经非作者复验均保持未通过。分母按预先登记的页面 × 状态 × 适用环境计算，报告通过、失败、阻塞、未测及扩展项。共享样式或组件变化重跑受影响页面。正式 Tauri 窗口与浏览器预览分开验。图像只进入隔离验收材料，禁止打入应用。

每次尝试按 `候选SHA/V编号/状态/主题-模式-语言-宽x高-DPR/尝试号/` 保存 `rome.png`、`flowy.png`、`pair.png`、`diff.png` 和 `record.json`。记录包含双方 SHA、入口、操作、环境、数据摘要、差异统计、节点和样式、必要差异依据、修复提交、首败和复跑链接、作者及独立复验结论。不得覆盖首败或用候选反写基准。

## 首轮已知差异

Windows Chromium 151.0.7922.34、1280×800、DPR 1、Ember 浅色、简体中文。Rome 使用正常入口和隔离响应，Flowy 使用 `b360c09e6` 的隔离预览。旧的三组诊断已在本地开发快照和该远端候选上复跑。以下为输入控件的 DOM 测量，单位为 CSS px。完整计算样式检查仍待实施。

| 入口 | Rome | Flowy | 处置 |
|---|---|---|---|
| V01 登录初态 | 首个输入框 320×32，用户名与密码 | 352×44，邮箱与验证码 | 保留 PA 认证语义，沿用原版表单与语言入口 |
| V03 主聊空态 | 输入框顶边 y=516.13，宽 730 | y=711，宽 641.22 | 恢复原导航轨、会话列表、问候区及输入框布局 |
| V05 打开「深圳攻略」 | 主聊和任务输入框宽 258 / 381 | 369.22 / 368.22 | 接回原 FreeGrid、ToolWorkspace 和任务标签交互 |

## 交接记录

| 组 / 状态 / 环境 | 上游与候选 SHA / 文件映射 | DOM 与 CSS 差异 | 交互、PA 扩展及复跑 | 作者 / 非作者 / 结论 |
|---|---|---|---|---|
| 第 1 批共享组件 / Chromium | 7a2e7456b → f2b6a0437 | 四种模式按钮 32/14/10px（高/字号/圆角） | `bun run test:rome-kit` 通过，页面另验 | ccyting17 / 待指定 / 未签收 |
| 待逐状态登记 | 原始树已核验，待关联运行时组件 | 待测 | 待执行 | runcyt / 待指定 / 未签收 |

UI 专项 Epic 汇总逐页图片、差异处置与独立签收。#877 跟踪工程、契约和业务回归，#878 协同后端与桌面。所有适用页面和入口均须登记，新增入口顺延编号。
