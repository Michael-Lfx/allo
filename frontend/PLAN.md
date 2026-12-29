# #877 · Rome 前端执行计划 v2

本表细化 [迁移方案](https://github.com/Michael-Lfx/allo/blob/71df231d18/docs/FRONTEND-MIGRATION.md)，保留六项决策。遇到冲突以 [IPC v1](../docs/IPC-CONTRACT.md)、[任务书](../docs/WORK-ORDERS.md) 和 [验收矩阵](../docs/TDD.md) 为准。执行分支 feat/pa-frontend-v2。仅维护根 Bun 清单、锁、TS 配置、NOTICE 与 frontend/。共享样本由双方确认后单写，宿主、Rust、CI、钩子归 #878。

## 执行与停止条件

| 阶段 | 交付与反例 | 接线前置 |
|---|---|---|
| T0 | 基线 9ebc964419，重放后的 d72cc0fba 延续 8f4d9554c，旧分支保留。核对保护和检查 | 无保护不合入，非作者待指定 |
| T1B-1 | 00A 只读共同样本，先拒绝 L4/H2 成功信封，再测下表、错序和类型破坏 | 离线 TS 消费端，不连接宿主 |
| T1A-1 | W09 锁定 7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b，实际来源 JSON 双向核对目录，生成 Markdown，校验只读 | 仅独立视觉准备 |
| T1A-2 | Ember、Slate 各含明暗，本地三字体和完整许可，Tailwind v4、语义色、外部同步启动脚本，禁止远程加载 | 每项 B1 先验反例 |
| T1A-3 | 按消费者迁入 UI 核心 54 文件和 5 项本地扩展，5 项通用展示按需迁入。另 6 个 Markdown 脚本及 markdown.css 共 7 个文件归 T3，暂缓 calendar 与 shadow-scroll | 组件交互、IME、焦点和卸载 |
| T1A-4 | i18next 中英键、占位符和 PV04 检查，按入口迁入 common、auth、settings | 禁上游服务、翻译轮询和 CDN |
| T1B-2 | 00A 会签后以 Rust 真实输出复跑 TS，bridge 负责具名传输、监听释放，assistant-api 负责解码。测试注入不得进入产物 | #878 连接、PA、桌面及非作者确认，缺项暂停接线 |
| T2 | 登录门、壳层、设置、账号权益、能力、月余额与空快照。核 PV02–04、W01/02/06，余额零、未知、目录未到分列 | 03 依赖 00A。P0 另验 Windows 候选 |
| T3–4 | 主聊与 IME、流式预览和正式消息去重，PV07 保留错误。Markdown 禁外链加载和原始脚本，离线验 Worker、Mermaid。独立任务分栏、八态、版本、等待与审批 | 12 依赖 11 样本，按 AU01–03 分阶段验证 |
| T5–7 | 附件、主聊回报、2 MiB 受控阅读（文本、Markdown、CSV/TSV、严格 CSP 沙箱 HTML，图片待接口）。双任务、定向改稿、异常隔离与恢复。资料库四入口区分最新与历史不可变版本 | 13 依赖 11/12。CC01–03、TC04–05、AT、FS、LIB 与真实 B2 分列 |
| T8 | 月、14 天、全部趋势，Token、来源与任务归因，UC01–09、PV11 | U0/U1 与分页契约确认 |
| T10 | 逐阶段积累截图，最终登录、双栏、输入、资料库、用量 × 双主题 × 明暗 × 中英 × 1280/768/767/360 共 160 组。验离线字体、弹窗释放和布局 | 生产预览与真机分列 |
| T9 | 晨报最后单独授权，未启动不建目录 | 32 等 P1/31 和应用写集确认 |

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

先运行 `bun run check:frontend`，再运行 `bun run build:workspace-preview`。后者使用同一 Vite 构建和 B1 产物检查，在 `.scratch/workspace-preview` 单独输出可挂载模块，不替换桌面 dist。矩阵用 Node 和外部 Playwright Core，环境变量 B1_PLAYWRIGHT 指向模块，B1_HEADLESS 指向 Chromium 可执行文件。执行 `bun run test:matrix`，截图在 `.scratch/visual` 新时间目录。只用浏览器进程提供合成端口，产物不含样本。

矩阵核查 5 个页面、两套主题、明暗、中英文、360/767/768/1280 像素，核对字体实载、溢出、弹窗释放和零外网。用量只读已约定的本月个人汇总。其他周期、分桶、来源和本机任务为显示层注入反例，不定义新 IPC，不表示已有 U0/U1 流水。跨进程恢复仍需宿主原键。任务 32 未启动前保持应用目录不变。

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
