# #877 · Rome 前端执行计划 v4

> **#881 前端复刻**　按[目录迁移计划](../docs/ROME-REBUILD.md)和[逐文件清单](../docs/ROME-REBUILD.tsv)执行。包依赖一次性迁移，源码按目录批量复制，逐文件修改，按功能验收。仅复刻展示与本地交互，PA 业务缺口只登记。 下文旧批次、业务接线和进度供追溯，不作为本轮写入授权或验收结果。

> [全量迁入与验收](https://github.com/Michael-Lfx/allo/blob/docs/pa-frontend-migration/docs/FRONTEND-VISUAL.md) · [文件清单](https://github.com/Michael-Lfx/allo/blob/docs/pa-frontend-migration/docs/FRONTEND-SOURCE-FILES.tsv) · [#877](https://github.com/Michael-Lfx/allo/issues/877)。第 0 批全量迁入 Rome `7a2e7456b` 前端文件，直接沿用 React UI/UX，再替换业务数据和后端调用，补齐 PA 独有状态。T 编号用于接线和业务验收。按模块批量迁移，在 [#881](https://github.com/Michael-Lfx/allo/issues/881) 记录代码验证与独立复验。

**第 2 批工程候选**　`ui/rome-02-shell` 从 `f2b6a0437` 接入 V01、V02、V09。基线目录 2,108 项不变，[W09](provenance/README.md) 共登记 136 项。原版 AuthScreen、FieldGroup、语言选择器承载 PA 邮箱与掩码验证码。正式入口在 00A 会签前禁用输入与提交，保留运行信息和偏好控件。隔离预览经 SessionController 进入原版浏览器外壳，沿用导航轨、拖拽、悬停、移动抽屉、头像菜单和通用设置。侧栏只列 PA 路由和已授权任务，Ctrl+K 搜索页面与任务标题。设备、云账号切换、应用商店、升级和语音未启用。Tauri 使用原生标题栏。

## 批量迁移与代码验证

按组件依赖和页面入口分批迁入，沿用冻结源码、主题和交互。每批更新 W09，先验证公开接口反例，再接入 PA 业务。只需在仓根运行对应批次。浏览器用例使用 Node、外部 Playwright 模块路径 `B1_PLAYWRIGHT` 和可选 Chromium 路径 `B1_HEADLESS`。

- `bun run test:migration 0` 校验冻结树、来源、依赖边界、单测、类型和生产构建。
- `bun run test:migration 3 4` 共用一次构建，检查主聊、输入、任务分栏、审批、恢复与双任务旅程。
- `bun run test:migration` 运行第 0–6 批全部前端检查。第 1 批覆盖组件库，第 2 批覆盖登录、外壳与设置，第 5 批覆盖阅读和资料库，第 6 批覆盖用量与晨报。
- 选中第 2–6 批时自动构建隔离预览并执行一次 DOM 矩阵。双主题、明暗、中英、四种宽度共 32 组，逐组验证登录、用量、任务、草稿、发送中断、资料库、设置。检查控件可操作、无横向溢出、焦点恢复、同名附件区分、失败留稿和写请求次数。
- 跨端变更另跑 `bun run check:ipc` 和适用的 `bun run test:brief:rust`。第 7 批按 TDD 核对正式窗口、适用 B1–B9、真实旅程与独立复验。未跑或跳过的项目单列。

**第 1 批作者自检（历史）**　`ui/rome-01-kit` 已接入 Rome 组件库原始导出、全局 CSS、主题和本地字体。正式入口与隔离预览共用 `@flowy/design-system/styles.css`。组件在工作区内按来源映射维护，`frontend/rome` 的 2,108 项基线不变。原版 Dialog 与 Sheet 恢复 Shadow DOM 滚动处理，Calendar 使用上游锁定的 react-day-picker 9.14.0。保留 Markdown 图表配色适配，KaTeX 字体独立输出。静态主题与原版 `buildThemeCss` 输出逐字核对。

首跑 `bun test frontend/checks/rome-kit.test.ts` 三项失败（全局入口、主题输出、字体缺口），复跑三项通过。运行 `bun run check:frontend` 后，按现有浏览器测试约定配置 `B1_PLAYWRIGHT`（外部 Playwright 模块路径）及可选 `B1_HEADLESS`（浏览器路径），执行 `bun run test:rome-kit`。检查四种模式持久化、按钮可用性与主题颜色、图标、键盘弹窗及焦点返回、14 个本地字体和外部请求。正式入口仍为锁定外壳，登录、导航和设置归第 2 批，独立复验人待指定。

**第 0 批作者自检**　[原始提交 6ed138e20](https://github.com/Michael-Lfx/allo/commit/6ed138e20361f23d5dc8274ca5a7ff71f31aac8c) 已按[本地清单](ROME-SOURCE-FILES.tsv)迁入 2,108 个文件。目标为 `frontend/rome/<rome_path>`，路径、模式、Git blob 全部一致。运行 `bun frontend/checks/rome.ts` 只读复查文件内容。首次空目录报 `Missing Rome file DESIGN.md`，导入后通过。两个可执行脚本保留 100755，ASCII 图案字符串保留行尾填充。

原始目录保留 MIT LICENSE 和 5 份录制应用许可说明。上游包管理文件、公开域名配置、模拟数据及测试均为来源材料，不接入 PA 构建或生产服务。PA 测试仅排除该原始树，仍使用根 Bun 锁。原版 React 尚未挂载，动态依赖和发布资源许可随接线继续核查。共享样式与组件进度见第 1 批。独立复验人待指定。

本表细化 [迁移方案](https://github.com/Michael-Lfx/allo/blob/8171f2bc88664e8660e08471efee288dfac7b52c/docs/FRONTEND-MIGRATION.md)，保留六项决策。遇到冲突以 [IPC v1](../docs/IPC-CONTRACT.md)、[任务书](../docs/WORK-ORDERS.md) 和 [验收矩阵](../docs/TDD.md) 为准。执行分支 feat/pa-frontend-v2。仅维护根 Bun 清单、锁、TS 配置、NOTICE 与 frontend/。共享样本由双方确认后单写，宿主、Rust、CI、钩子归 #878。

## 执行与停止条件

| 阶段 | 交付与反例 | 接线前置 |
|---|---|---|
| T0 | 基线 9ebc964419，重放后的 d72cc0fba 延续 8f4d9554c，旧分支保留。核对保护和检查 | 无保护不合入，非作者待指定 |
| T1B-1 | 00A 只读共同样本，先拒绝 L4/H2 成功信封，再测下表、错序和类型破坏 | 离线 TS 消费端，不连接宿主 |
| T1A-1 | W09 锁定 7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b，实际来源 JSON 双向核对目录，生成 Markdown，校验只读 | 登记授权与测试入口 |
| T1A-2 | Ember、Slate 各含明暗，本地三字体和完整许可，Tailwind v4、语义色、外部同步启动脚本，禁止远程加载 | 每项 B1 先验反例 |
| T1A-3 | 按消费者迁入 UI 核心 54 文件和 5 项本地扩展，5 项通用展示按需迁入。另 6 个 Markdown 脚本及 markdown.css 共 7 个文件归 T3，暂缓 calendar 与 shadow-scroll | 组件交互、IME、焦点和卸载 |
| T1A-4 | i18next 中英键、占位符和 PV04 检查，按入口迁入 common、auth、settings | 禁上游服务、翻译轮询和 CDN |
| T1B-2 | 00A 会签后以 Rust 真实输出复跑 TS，bridge 负责具名传输、监听释放，assistant-api 负责解码。测试注入不得进入产物 | #878 连接、PA、桌面及非作者确认，缺项暂停接线 |
| T2 | 登录门、壳层、设置、账号权益、能力、月余额与空快照。核 PV02–04、W01/02/06，余额零、未知、目录未到分列 | 03 依赖 00A。P0 另验 Windows 候选 |
| T3–4 | 主聊与 IME、流式预览和正式消息去重，PV07 保留错误。Markdown 禁外链加载和原始脚本，离线验 Worker、Mermaid。独立任务分栏、八态、版本、等待与审批 | 12 依赖 11 样本，按 AU01–03 分阶段验证 |
| T5–7 | 附件、主聊回报、2 MiB 受控阅读（文本、Markdown、CSV/TSV、严格 CSP 沙箱 HTML，图片待接口）。双任务、定向改稿、异常隔离与恢复。资料库四入口区分最新与历史不可变版本 | 13 依赖 11/12。CC01–03、TC04–05、AT、FS、LIB 与真实 B2 分列 |
| T8 | 月、14 天、全部趋势，Token、来源与任务归因，UC01–09、PV11 | U0/U1 与分页契约确认 |
| T10 | 核对全量清单、组件来源、DOM、CSS、布局、交互及 PA 补充状态 | 隔离预览、正式窗口与独立复验分列 |
| T9 | 任务 32 已启动。已登录 P1 挂载晨报，桥转交七个具名命令和已有用量查询 | #878 维护应用目录，#877 维护工作区、桥、导航和来源定位。等独立复验及 MB07 |

## 00A 消费端会签草案

| 类别 / 生产方 | 命令 → 消费端 | 合成输入与反例 |
|---|---|---|
| A / Client 账号 | pa_session_get、pa_login_begin/finish、pa_logout → 登录门 | A1/A2、L1–4。过期挑战不解锁，旧会话不能覆盖新确认 |
| M / Client 能力 | pa_capabilities_get → 输入与附件 | M1。vision 拒绝不影响 text，缺字段拒收，未知不可执行 |
| E / Client 分类，Harness 提供事实 | 原命令 error → 原对象 | E1 迟到丢弃，当前身份失效锁定。L4/H2 按拒绝验证，旧答复无效 |
| U / 连接席 | pa_usage_get → 账号及用量 | U1。零、未知、部分和大整数独立，旧用户结果不得回盖 |

在 T1A 期间同步 main-latest 至 0a8b17bed3。上游 62b5527d78 已修正 L4/H2，直接解码共同 JSON 的拒绝响应，保留旧成功信封作反例。补齐各类真实成功、拒绝与缺项，非作者加未知或错序变体后方可签收。

### 00A 前端证据索引（待会签）

基于后端 0a840e42d。仓根先运行 `bun run check:frontend` 复验共同 JSON、状态转换和缺项，再用 `bun run check:ipc` 读取真实 Rust 输出。以下是消费者的断言，独立复验人待指定。连接主责、PA、桌面、React 及非作者仍需确认同一批样本和预期。

| 类别 | Rust 来源及首个正例 | 反例与消费端断言 |
|---|---|---|
| A | [session.rs](../crates/flowy-pa-client/tests/session.rs) L1、L2、A1 登录后空代际查询确认同一身份 | L4 伪成功拒收。A2 进入重新认证，L3 清空资料。未知状态不得解锁。[会话测试](assistant-web/tests/session.test.ts)另验退出失败和切号 |
| M | [ipc.rs](../crates/flowy-pa-client/src/ipc.rs) M1 可用文字与拒绝视觉并存 | session.rs 的 M1-UNKNOWN 不得推断可用。缺字段拒收，跨任务响应丢弃 |
| E | session.rs 的 E1 是预期拒绝，当前请求可解码 STALE_EPOCH | A2 换代后同一 E1 不可覆盖新身份。错误伪装成功或携带非法输入键均拒收 |
| U | ipc.rs 的 U1 精确合计 9007199254741000，缓存未知 | session.rs 的 U1-BALANCE 余额零、消费未知。部分统计不得冒充合计，非法小数拒收 |

[消费端契约测试](checks/contract.test.ts)与[生产者检查](checks/producer.ts)分开运行。首败为替换 A1 回包代际后仍通过。现对同一 PaIpc 的九条记录逐一替换信封代际并要求失败。A1 查询回显 null，L1/L2/L4 回显访客代际，A2、M1-UNKNOWN、U1-BALANCE、E1 回显登录代际，L3 回显 A2 返回的新代际。独立单测 M1 和 U1 不参与跨会话关联。九条是作者变体，不能计作额外 Rust 正例或独立复验。

## T5 与宿主的阅读边界

按 [#878 静态预览答复](https://github.com/Michael-Lfx/allo/issues/878#issuecomment-8186535914)，发布端保留 frame-src 'none'。HTML 的 Preview.text 已由 Rust 提取，前端只以纯文本呈现，不重新解析，也不用它复算原件摘要。严格沙箱仅用于独立开发页恶意 HTML 反例，不进入桌面阅读路径。正式验收分别核对原件字节、阅读内容与宿主拒绝。

## 从 T2 起执行的恢复约束

先锁屏，订阅 pa-changed，再读 pa_session_get。仅最新确认可采用 data.epoch。登录后读快照，保留订阅期间最高 seq，补齐消息和能力。会话失效优先。覆盖注册中切号、卸载后注册才完成、先通知后旧快照及旧账号迟到错误。切号清展示、缓存、草稿和旧订阅。

未发纯文本草稿与未决请求分开。先与 #878 确认冷启恢复 inputId 的来源，未定不新增存储或命令。未知效果仅 pa_input_get 查原键。禁写重试并测双击、重挂、断网恢复和暂停队列。T6 补在途低频只读对账、丢末帧、重启与双任务隔离。

每次按 [TEAM](../docs/TEAM.md) 记录候选、首败、同输入复跑、实物、未证项及回退点。运行 bun run check:frontend、署名测试和暂存差异检查。前端离线通过、跨端联调、独立复验分别记录，作者不自签。

## 独立生产预览复验

先运行 `bun run check:frontend`，再运行 `bun run build:workspace-preview`。后者使用同一 Vite 构建和 B1 产物检查，在 `.scratch/workspace-preview` 单独输出可挂载模块，不替换桌面 dist。矩阵用 Node 和外部 Playwright Core，环境变量 B1_PLAYWRIGHT 指向模块，B1_HEADLESS 指向 Chromium 可执行文件。运行 `bun run test:matrix` 复验跨页面行为。只用浏览器进程提供合成端口，产物不含样本。

矩阵核查 7 个状态、两套主题、明暗、中英文、360/767/768/1280 四种宽度，核对字体实载、溢出、弹窗释放和零外网。P0 仅读本月个人汇总。独立工作区按用户选择，用既有 pa_usage_get 读近 14 天、本月和全部时间。回包周期必须匹配，部分消费标小计，缺失指标不补零。分桶、来源和本机任务仍为显示层注入反例，待 U0/U1 明细形状会签。跨进程恢复仍需宿主原键。晨报的逐份用量由应用自行解码，独立于宿主月汇总。

### 双任务回归

独立预览构建后运行 `bun run test:journey`，使用上述浏览器环境。两个同名任务分别从原委托定位，主聊插问、只改 B、丢回包、同代际重挂，核对原键、排队与实收。A 先交付，B 丢最后一次变更通知后通过可见窗口的只读对账发现，分别读 A、B 修订和 B 首稿，最后验证身份失效锁屏。合成端口只验证浏览器消费行为，真实 Work 并发、冷启动、文件字节和账号授权仍按 B2 单独验收。

### 七命令账号配对与退出失败

独立预览的 `mountIdentity` 仅挂载账号、用量、空工作区和设置。只监听 pa-changed，登录后不创建输入队列或文件存储，资料库深链不触发 P1。常规桌面构建仍待 00A 会签。

- 先构建独立预览，运行 `bun run test:identity` 验两种事件顺序下的合成账号场景。运行 `bun run check:ipc` 另验 Rust 的 11 条投影。
- Windows 实际文件占用配对另运行 `bun run test:identity --paired`。B1_SESSION_PORT 指向隔离的 Rust 测试适配器，需提供 `--exact cleanup_port --nocapture` 测试。通过标准输入逐行接收 [命令, 请求]，输出以 `paired=` 开头的 {reply,event,stored}。stored 只表示临时会话文件是否存在。明文会话文件不得输出。适配器使用 PaIpc、本机回环测试账号与临时目录，首次退出用拒绝删除共享的文件句柄占用临时文件，返回后释放。读到 end 后核对已删除再退出。该测试适配器未随前端提交，缺失时单列未验证。
- 退出失败后保持锁屏，立即用空代际读取会话。仅当明确重试时再查仍为同一 signedOut 代际，才可继续清理。读失败或代际变化不写，出现新登录时只提供重新确认当前会话。不得将余额或快照当成身份依据。
- 冷启动只接受已核实的原 inputId。针对 [#878 的提议](https://github.com/Michael-Lfx/allo/issues/878#issuecomment-8187125804)，前端同意讨论仅为用户原消息增加可选键。共用 v1 契约、样本和生产者变更前不读取此扩展，绝不从消息 ID 或相同正文推导。

### 与 0a840e42d 的 P1 配对

`bun run check:ipc` 现在分开读取 pa_case 与 pa_workspace_case，分别要求 11 和 30 条真实测试投影。检查回执、任务实收、原件关联、旧稿父项、错问题拒绝及重启查回。F4 与 F4-DRAFT 按实际取消时点只接受一条。

`bun run test:identity --workspace` 使用 B1_SESSION_PORT 指向扩展的 Windows 隔离测试进程，缺失时不可退回模拟成功。沿用上节的协议，增加已由公开 Harness 产生的 SQLite 与深圳成果、绑定原件、待资料任务、受控选择和工作区占用反例。在本地回环账号下验证文字拒绝、暂停回包未知后查原键、资料库精确打开及退出重试。浏览器的测试传输不包含原生窗口或系统选择器，不能替代完整的桌面 B2。会签、实际登录、付费及安装验收分别记录。

## T9 晨报与资料库来源复验

- 任务 32 以 #878 随主线交付的应用为准。三个共享前端包之外，仅登记 `flowy_apps/morning-brief/frontend`。同一代际复用端口，拒绝跨代际、越界命令和未登录调用。切号清场。来源按最新公开快照同时核对任务、修订、等待状态和问题编号，失配留在历史页。
- 预览构建后执行 `bun run test:brief`。1280 与 360 下模拟空历史两次、丢回包原键核实、页面和主聊两条历史、来源过期和切号。此命令的主聊生成由测试端口模拟。
- 另行执行 `bun run test:brief:rust`，从锁定的 Client 单元测试构建两个隔离进程。空历史与来源场景使用实际 PaIpc、临时库、受控模型和回环服务。等待发布可读后核对顺序及回跳。费用场景由实际应用端口返回同日两份晨报，在发起账号分别显示已核 4、11 积分，另一账号不显示金额。宿主登录、能力、月汇总及费用场景中的空任务列表由测试提供。真实模型、系统通知、费用和正式窗口仍需 MB07。按[应用说明](../flowy_apps/morning-brief/README.md)设置两份 Rust 输出环境变量后再运行 B1，核验两项跨端解码。
- LIB01 在 `bun run test:journey` 中分别核对主聊与任务原上传、转发副本、失效副本和旧产物。只读查找须同时命中原消息和附件，离页或失效即停止。
