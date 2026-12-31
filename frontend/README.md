# Flowy PA 前端 · 00 / 00A / 03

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

在仓根使用 Bun 1.4.0。首次开发先执行 `bun install --frozen-lockfile`。只有仓根维护 Bun 工作区、清单入口与 `bun.lock`。

| 仓根命令 | 用途 |
|---|---|
| `bun run dev` | Vite 6 开发入口，固定为 `http://127.0.0.1:1420`，端口占用时失败 |
| `bun run check:frontend` | 供本地和集成席调用的 B1 前端检查。依次执行冻结锁安装、测试、类型检查和生产构建，任一步失败返回非零 |
| `bun run build` | 检查源码边界并生成 `frontend/assistant-web/dist/`，校验实际模块和发布资源 |
| `bun run preview` | 构建后从 `http://127.0.0.1:1421` 查看本地静态包 |

入口保持锁定。可切换中英文、Ember / Slate 和明暗模式，刷新后保留偏好。字体随包提供，中文字形使用系统回退。打开运行信息，按 Escape 关闭并恢复焦点。正式登录、模型和业务命令未启用。

参见[执行计划](PLAN.md)。应用按功能归档，组件库分为 components、theme 和 markdown。W09 独立扫描三个包的 src，排除逐项列出的自研文件和单独核验的字体。迁入 Rome 的源码按用途存放，在 [JSON 清单](provenance/rome-sources.json) 登记。仓根运行 `bun frontend/checks/provenance.ts --print > frontend/provenance/README.md` 更新明细，检查只读。字体另见[来源表](provenance/fonts.json)及 [NOTICE](../NOTICE)。

## 包与检查

- `assistant-web` 组合另外两包的公开入口。内部 `assistant-api/` 使用共同样本离线验证四类解码，测试数据不进入应用。
- `design-system` 仅有展示依赖。根 overrides 与组件包锁定同一份 Radix Dialog 1.1.15。
- `desktop-bridge` 是唯一可依赖 Tauri API 的包。提供具名命令和事件传输，正式入口只读取环境提示。会话和公开数据由 assistant-api 处理。
- `checks/` 为仓库检查脚本。新增依赖、别名、资源类型或宿主能力时，先在对应测试中记录越界反例，再逐项更新允许范围。生产构建不复制 public 目录，不读取环境文件。

复验 B1-FE-01 可在隔离检出中的 `frontend/assistant-web/src/` 增加一个未被入口引用的 TS 文件，内容为 `import { invoke } from "@tauri-apps/api/core";`。执行 `bun run check:frontend` 应报告文件名和 B1-FE-01。去掉该反例后同命令应成功。B1-FE-02 检查导入方向与路径，03 检查渲染层能力访问，04 检查实际模块图与产物。静态检查不替代运行时授权。

集成席负责共享 CI、pre-push 路径调度和桌面装配。按 [B1](../docs/TDD.md) 对桥、接口、根锁及工作流变更追加跨端验证。独立前端检查不代表宿主、00A 或 Windows 安装验收通过。

## T2 离线复验

运行 `bun run dev` 后访问 [开发预览](http://127.0.0.1:1420/tests/preview.html#/usage)。仅用 demo@example.invalid 和合成验证码 000000。不会发送邮件或调用桌面。先输入不同数字验证拒绝和锁屏，再重新申请并正确提交，检查个人余额 0、主聊文字能力、资料未就绪状态、设置和退出。验证码长度依据旧 PA 交互暂用六位，真实接线前由连接席确认。

此入口位于 tests 下，禁止把预览适配器或合成数据引入生产。生产包继续锁定，待 00A 会签及真实输出对照后再绑定桌面。运行 `bun test frontend/assistant-web/tests` 复验迟到错误、旧快照、注册晚于卸载、重复点击和退出失败。

## Rust → TypeScript 对照

仓根运行 `bun run check:ipc`。命令串行运行 flowy-pa-client 的库与 session 集成测试，从 stdout 读取 pa_case 行，直接调用应用解码器。期望 A1/A2、L1–4、E1、M1、M1-UNKNOWN、U1、U1-BALANCE 各一次。测试服务使用回环地址和临时目录。生产包不读测试样本。此命令需要 Rust 工具链，与单独的前端构建分开执行。通过不代表桌面命令已正式接线或非作者已签收。

离线预览登录后，在主聊输入 `[drop]` 可模拟回包丢失。待核实时仅点查询原请求，确认只出现一条消息。此触发词仅存在于测试适配器。
