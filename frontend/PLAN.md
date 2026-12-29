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

## T5 与宿主的阅读边界

按 [#878 静态预览答复](https://github.com/Michael-Lfx/allo/issues/878#issuecomment-8186535914)，发布端保留 frame-src 'none'。HTML 的 Preview.text 已由 Rust 提取，前端只以纯文本呈现，不重新解析，也不用它复算原件摘要。严格沙箱仅用于独立开发页恶意 HTML 反例，不进入桌面阅读路径。正式验收分别核对原件字节、阅读内容与宿主拒绝。

## 从 T2 起执行的恢复约束

先锁屏，订阅 pa-changed，再读 pa_session_get。仅最新确认可采用 data.epoch。登录后读快照，保留订阅期间最高 seq，补齐消息和能力。会话失效优先。覆盖注册中切号、卸载后注册才完成、先通知后旧快照及旧账号迟到错误。切号清展示、缓存、草稿和旧订阅。

未发纯文本草稿与未决请求分开。先与 #878 确认冷启恢复 inputId 的来源，未定不新增存储或命令。未知效果仅 pa_input_get 查原键。禁写重试并测双击、重挂、断网恢复和暂停队列。T6 补在途低频只读对账、丢末帧、重启与双任务隔离。

每次按 [TEAM](../docs/TEAM.md) 记录候选、首败、同输入复跑、实物、未证项及回退点。运行 bun run check:frontend、署名测试和暂存差异检查。前端离线通过、跨端联调、独立复验分别记录，作者不自签。

## 独立生产预览复验

先运行 `bun run check:frontend`，再运行 `bun run build:workspace-preview`。后者使用同一 Vite 构建和 B1 产物检查，在 `.scratch/workspace-preview` 单独输出可挂载模块，不替换桌面 dist。矩阵用 Node 和外部 Playwright Core，环境变量 B1_PLAYWRIGHT 指向模块，B1_HEADLESS 指向 Chromium 可执行文件。执行 `bun run test:matrix`，截图在 `.scratch/visual` 新时间目录。只用浏览器进程提供合成端口，产物不含样本。

矩阵核查 5 个页面、两套主题、明暗、中英文、360/767/768/1280 像素，核对字体实载、溢出、弹窗释放和零外网。用量只读已约定的本月个人汇总。其他周期、分桶、来源和本机任务为显示层注入反例，不定义新 IPC，不表示已有 U0/U1 流水。跨进程恢复仍需宿主原键。任务 32 未启动前保持应用目录不变。
