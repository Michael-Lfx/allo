UI / 弹窗 / 圆角裁切规则见 [`DESIGN.md`](DESIGN.md)。做 GPUI 界面时必须遵守。

**GPUI 本身用 `gpui-pre` + `gpui-kit`，不是社区 fork `gpui-ce`。** 写任何 GPUI 代码前先读 [`docs/gpui-pre-and-kit.md`](docs/gpui-pre-and-kit.md)——它记录了三个依赖为什么必须精确锁定、`gpui_kit::base::input` 的路径、必须传 `window` 的构造、程序化写值的两个语义陷阱、`gpui-pre` 缺失的 11 项能力及替代方案、键上下文按深度取最深匹配的规则（这条踩过坑）、六条布局陷阱和测试的三个坑。

Windows 上 rebase / 依赖 / MSVC 编译 / 跑测试 / `dx serve` 热补丁的环境问题，先看 [`docs/plans/windows-build-rebase-pitfalls.md`](docs/plans/windows-build-rebase-pitfalls.md)；文档总索引在 [`docs/README.md`](docs/README.md)。

迁移期 `gpui-pre` 平台缺口记录在 [`BLOCKED.md`](BLOCKED.md)，现役产品/架构裁决与冻结边界（如 `persona.rs` 暂缓、`V6` 外发通道不做、桌面 E2E 边界）记录在 [`docs/architecture/flowy-v0/BLOCKED.md`](docs/architecture/flowy-v0/BLOCKED.md)，早期迁移进度在 [`PROGRESS.md`](PROGRESS.md)。动手改界面或核心行为前先扫一眼两份 `BLOCKED.md`，确认哪些属于平台缺口或有意冻结。

| Crate | 职责 | 对外 |
| ----------- | ------------------------- | ------------------ |
| `flowy-net` | 代理 + Client 工厂 | 传输钩子 |
| `flowy-ota` | 镜像、清单、rollout、验签、下载缓存槽、各平台安装 | `Updater` + `DownloadedUpdateCache` |
| `flowy-obs` | 日志、Sentry 崩溃上报、遥测 allowlist/outbox | `init_tracing` / `Telemetry` |
| `flowy-core` | 原子/持久化文件落盘与单调时钟 | `persistence::{atomic_write, atomic_write_durable}` / `monotonic_clock::{MonotonicClock, FakeMonotonicClock}` |
| `flowy-agent-store` | 零 GPUI / 零 HTTP / 零 LLM 的 Agent 持久化契约、`SQLite` WAL 短事务运行时、CAS 备份配额、崩溃可续回滚与会话 JSONL 日志 | `RuntimeStore` / `ShortWriteTx` / `CasStore` / `RollbackExecutor` / `ManagedPlanWrite` / `ScopedBusinessWrite` / `VerifyReportRecord` / `SessionJsonlLog` |
| `flowy-auth` | 云登录 Email OTP + JWT 会话落盘；经 `flowy-net` 调 Flowy `/user/*` | `AuthClient` / `SessionStore` / `Session`；env：`FLOWY_API_BASE_URL` / `FLOWY_AUTH_CHANNEL` / `FLOWY_AUTH_APP` |
| `flowy-skills` | 本地与远程技能注册表、安全边界、预算裁剪与提示注入 | `InstalledCatalog` / `InstalledSkill` / `SkillMarket` / `SkillInstaller` |
| `flowy-ui` | 窗口主题、控件与弹层契约、Accent/Density | `UiContext` / `ThemeState` / `ResolvedTheme` / `GlobalTheme` / `ActiveTheme` (`cx.theme()`) / `prelude::*` / `RenderOnce` 组件（`Button`/`PanelCard`/`Notice`/`StatusPill`/`SelectField`/`ScrollArea`/`RichTextarea` 等）/ `ModalShell` / `SplitModalShell` / `OverlayHost` |
| `flowy-shell` | deep link / notify / autostart / 托盘 | `install(Brand, open_main)` / `configure_brand` / `tray_available`；托盘走 `gpui-tray` 的 `gpui-kit` feature（真包是 `gpui-pre`）。托盘可用时关窗最小化（`gpui-pre` 没有 `set_visible`），不可用时关窗退出；`ctrl-q` 始终可退。注意：从带标签的沙箱目录直接运行 exe，进程是低完整性，Windows 会拒绝托盘图标，表现为关窗直接退出——装好或换目录运行即正常 |
| `flowy-agent` | UI↔core 端口；多 session / Router+Work 调度（单共享 `RuntimeStore`、`dynamic_context_tail` L0 缓存稳态）/ 活体 CAS+WAL 写前备份与 `.flowy/` 防篡改（`crates/flowy-agent/src/handle/work/mutation_guard.rs`）/ 能力句柄作用域（`scope/`）/ 4 态确定性验核持久化、1 字节 `Stale` 失效与统一 `HostDoneVerdict` Office 交付门禁（`verify/`、`delivery.rs`）/ 真 `AgentHandle` 离线 E2E 门禁测试（`crates/flowy-agent/tests/fake_model_harness/main.rs`、`crates/flowy-agent/tests/fake_model_harness/live_agent_handle_e2e.rs`） | `AgentHandle`（含 `latest_verify_summary` / `undo_verified_mutation`）/ `ChatLine` / `TurnStatus` / `scope::TaskScopeGuard` / `delivery::DeliveryStore`；env：`FLOWY_LLM_API_KEY` / `FLOWY_LLM_BASE_URL` / `FLOWY_LLM_MODEL`；Flex BYOK 入口当前未接线（`LlmConfig::from_flex` 保留） |
| `flowy-agent-core` | 自有 agent 内核：类型、工具注册（含写前备份/写后提交钩子）、结构化会话（`session/`）、带循环守卫/AIMD 重试边界/缓存围栏与 `committed_wal_seq` 进展监测的 pi loop（`loop_runner/`）、`ModelProvider` 契约与当前纯文本范围的 `OpenAiModelProvider`（`crates/flowy-agent-core/src/transport/openai_provider.rs`，完整工具/多模态 Provider 传输延至 Wave 3） | `Engine` / `ToolRegistry` / `run_turn` / `run_turn_with_provider` / `ModelProvider` / `TurnObserver` |
| `flowy-automation` | 本地定时/条件自动化存储、调度与后台执行 | `AutomationStore` / `AutomationService` / `Worker` |
| `flowy-mcp` | 内置联网工具使用的精简远程 MCP 客户端（无用户自配 stdio MCP） | `RemoteMcpClient` / `RemoteProfile` / `remote::*` |
| `flowy-i18n` | 23 locales + `{product}` | `I18n` / `Locale` |
| `flowy-studio-ports` | 零 GPUI 读模型、路径安全守卫、诊断投影、工作区、核验摘要（`crates/flowy-studio-ports/src/verify_summary.rs`）与写入范围确认（`crates/flowy-studio-ports/src/scope_confirm.rs`） | `WorkBoardSnapshot` / `VerifySummaryProjection` / `ScopeConfirmProjection` / `resolve_safe_local_file` / `CreditsViewState` / `FileKind` |
| `flowy-library` | 资源资料库视图、受限本地/Office/PDF 预览与 Markdown 渲染器 | `LibraryPanel` / `PreviewPanel` / `markdown::render` / `file_kind_icon` |
| `flowy-composer` | 统一首页/对话输入器、补全弹层、行内芯片、草稿持久化与媒体缩略图 | `ComposerView` / `SubmitComposer` / `AddMenuPopover` / `KnowledgeMentionSeed` |
| `flowy-board` | 进度看板（全局/单会话）、零全局交互图表、上下文报告、窗根弹窗与共享调用时间线 | `BoardView` / `BoardDataSnapshot` / `BoardEvent` / `render_calls_timeline` |
| `flowy-studio` | Home / Chat / Board 宿主面板、`WorkbenchDrawer` 独立抽屉实体、可复用 `AutomationManagerView`、已接活 `AgentHandle` 投影的 4 态核验横幅（`crates/flowy-studio/src/feed/verify_summary_banner.rs`）与纯 `RenderOnce` 范围确认卡（`crates/flowy-studio/src/pending_card/scope_confirm_card.rs`，交互审批票据触发待 Wave 3 接入） | `StudioPanel` / `StudioEvent` / `StudioSurface` (`Home`/`Chat`/`Board`) / `WorkbenchDrawer` / `AutomationManagerView` / `ScopeConfirmCard` / `VerifySummaryBanner` |
| `flowy-app` | 域状态 + 壳装配；持有 `Entity<StudioPanel>`、`Entity<AutomationManagerView>`（直挂 `Section::Automation`）、真实后台 `background_worker` 撤销回滚接线（`crates/flowy-app/src/app/studio_bridge.rs`、`crates/flowy-app/src/app/runtime/background_worker.rs`）与模块化子控制器（`auth`/`notifications`/`personalization`/`runtime`/`settings`/`shell`/`skills`/`navigation.rs`）；`preferences.json`；`persona.rs` 按 [`docs/architecture/flowy-v0/BLOCKED.md`](docs/architecture/flowy-v0/BLOCKED.md) 保持暂缓 | `FlowyApp` / `app::run`；`pub use` agent/i18n |
| `flowy-desktop` | 二进制入口（bin 名 `flowy-app`） | `dx serve --hot-patch` / `--hotpatch` 宿主 |

热补丁入口（`gpui-pre` 的 `hot-reload` feature + Dioxus `0.7.10` subsecond，Windows 已验证跑通）：

- Windows PowerShell：`powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\dev-hotpatch.ps1`
- macOS：`bash scripts/dev-hotpatch.sh`

Windows 推荐启动步骤：

1. 关闭已有的 Flowy 窗口，确保没有 `flowy-app.exe` 进程。
2. 在 `flowy18_wip` 根目录（普通 PowerShell 即可，无需手动进 VS 开发者终端）执行：

   `powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\dev-hotpatch.ps1`

3. 保持这个终端和 `dx serve` 进程运行，修改 UI 源码（`flowy-desktop` / `flowy-app` / `flowy-studio` / `flowy-board` / `flowy-composer` / `flowy-library` / `flowy-ui` / `flowy-i18n` / `flowy-shell`）后观察窗口原位热补丁结果。

首次启动会编译完整 debug 依赖并打包 fat archive（`libdeps-*.a`），耗时较长；后续应在同一个 `dx serve` 会话中迭代。Windows 脚本会在编译前检查旧进程、`dx` 0.7.10、Visual Studio MSVC（自动经 `vswhere.exe` 查找并置于 `PATH` 前端以避开 MSYS `link.exe`）与 Windows SDK 的 `advapi32.lib`，自动设置 `LIB`，并通过 `scripts/dx-capture-wrapper`（`dx-capture-wrapper` + `dx-link-wrapper`）与 rustup 内置 `lld-link.exe`（缺失时回退 MSVC `link.exe /INCREMENTAL:NO`）规避 `dx 0.7.10` 在 Windows 下的响应文件引号、`NoLink` 与 `__chkstk` 桩缺陷（详见 [`docs/gpui-pre-and-kit.md`](docs/gpui-pre-and-kit.md) 与 [`docs/plans/windows-build-rebase-pitfalls.md`](docs/plans/windows-build-rebase-pitfalls.md)）。热补丁只对 debug/native 构建生效，修改渲染、布局和绘制逻辑时会保留运行中的窗口状态与进程 PID；修改 struct 字段、静态初始化逻辑或状态布局时按 `r` 重建或重启。

### Windows 同事与 Agent 速查（前置 · 快速验证 · 红线）

- **前置安装（一次性）**：Rust `1.100`（`rust-toolchain.toml` 已锁，自带 `lld-link.exe`）、Visual Studio Build Tools（MSVC x64 + Windows 10/11 SDK）、精确版本 `cargo install dioxus-cli --version 0.7.10 --locked`，以及建议在 Windows 上通过 `winget install --id nextest.cargo-nextest -e --source winget` 安装预编译 `cargo-nextest`（避开 `msstore` 超时）。
- **三层作用域开发与验证体系（严禁每次小改动盲跑全仓 21-crate 回归；CI 按变更域拆分并覆盖 Linux / macOS / Windows 作业）**：
  1. **第一层 · 本地精准内循环（改哪测哪，防假绿）**：
     - 界面/布局/文案迭代：启动一次 `.\scripts\dev-hotpatch.ps1`，保存源码约 15–18s 原位热补丁生效。
     - 逻辑与编译内循环：只对**改动 crate**跑定向检查与单测——`cargo check -p <crate> --lib`、`cargo clippy -p <crate> --lib --tests --no-deps --locked -- -D warnings`（带 `--no-deps` 跳过上游依赖重复扫描）、`cargo test -p <crate> --lib <关键词> --locked`（**必核输出 `running N > 0`**，0 条严禁报绿）、独立集成测试用 `cargo test -p <crate> --test <target> --locked`（或 `cargo nextest run -p <crate>`，[`.config/nextest.toml`](.config/nextest.toml) 已将 `flowy-agent` / `flowy-automation` 串行化为 `serial-storage` 组）；跨 crate 签名核验用 `cargo check -p flowy-desktop --locked`（跳过链接）；静态契约、文档链接、21-crate 账本与格式统一跑 `bun scripts/check-fast.mjs`（约 2s）。日常编译保持 `~/.cargo/config.toml` 的 `sccache` 生效（见仓根 `.cargo/config.local.toml.example`，单人独占时不限 `-j 2`），并将仓目录、`~/.cargo`、构建目录与 `sccache` 缓存加入本机杀软/Defender 白名单，避免 `incremental` 目录 `os error 5` 锁失效。
  2. **第二层 · 主动真机 E2E（提 PR 前主动暴露渲染/UIA/时序/持久化/Windows 路径真问题）**：
     - 涉及 UI、交互、状态持久化、Agent 工具链或 Windows 路径改动时，主动用 `flowy-gpui-e2e`（`pwsh -NoProfile -ExecutionPolicy Bypass -File <skill>/scripts/ui-shot.ps1 -DataMode IsolatedDir`）在真机上跑隔离 Mock 矩阵、受权真云端链路与 Windows 长路径（`>265` 字符 `-IsolatedDataDir`）场景，并将截图视觉巡检委派给轻量多模态子代理（主会话禁直读 PNG）；测试完毕立即清零临时目录与复制的 `auth/`，确认 `%APPDATA%\FlowyStudio\data` 未受污染。Windows 下调用 `ui-shot.ps1` 须使用 `pwsh`（PowerShell 7）以避免 PS 5.1 误解码 UTF-8 中文选择器。
  3. **第三层 · 异步 PR CI（全跨 crate / 跨 OS 回归交由快 CI）**：
     - 仅 PR 提交前本地补跑一次改动范围收口检查：`bun scripts/check-fast.mjs`、受改动 crate 的完整单测与集成测试（`flowy-ui`、`flowy-agent-core`、`flowy-agent` 切勿只带 `--lib` 而漏跑 `tests/*.rs`；`flowy-automation` 固定 `-- --test-threads=1`）、`cargo clippy -p <touched...> --all-targets --locked -- -D warnings`（改动公开结构体时同步覆盖下游 UI crate，改动 feature/`test-support` 时加跑 `cargo clippy --workspace --lib --locked -- -D warnings`）及 `cargo check -p flowy-desktop --locked`；全量跨 crate 与 Linux / macOS / Windows 跨平台回归统一委托异步 PR CI 流水线完成。
  - 缓存与 Worktree 维护：在仓根执行 `bun run build:inspect:all` / `bun run build:gc:all` 安全回收过期缓存（自动保护 `scripts/dx-capture-wrapper/target/` 与活跃会话），用 `bun run worktree:inspect` 盘点 worktree 状态。
- **目录拆分、命名规范与生产源码契约（`scripts/check-fast.mjs` + `clippy.toml` 强制检查）**：
  - 模块职责定位、文件/类型/变量命名红线、目录化可见性陷阱与测试分层准绳见 [`docs/conventions.md`](docs/conventions.md)（静态门禁硬禁泛名文件/目录，[`clippy.toml`](clippy.toml) 在编译器层硬拦占位变量名；`STUDIO_PANEL_LEGACY_ALLOWLIST` 与 `FLOWY_APP_LEGACY_ALLOWLIST` 均已清零并在门禁自测中永久锁定；UI 生产文件超 800 行仅输出非阻断 `[WARN]` 软提醒，默认 1 行汇总并支持 `--verbose-warnings` 展开，CI 只硬卡真架构红线）。
  - 核心模块已按职责目录拆解（`flowy-ui/src/{tokens,icons,traits,components/form_controls,components/overlays,window}`、`flowy-library/src/{markdown,preview_view,view}`、`flowy-composer/src/{completion,state,editor_events,input,persistence,media}`、`flowy-board/src/{view,global_view,session_view,charts,calls_timeline}`、`flowy-studio-ports/src/{board,diagnostics}`、`flowy-app/src/app/{auth,notifications,personalization,runtime,settings,shell,skills,navigation.rs}`、`flowy-studio/src/{automation_manager,drawer/{diag_view,hub,inspector,preview_view,steps_view,workbench},feed,panel,pending_card,router_works}`、`flowy-agent-core/src/{loop_runner,session,transport}`、`flowy-agent/src/{handle/{router,work,queue,guards},scope,verify,delivery,artifact_store}`、`flowy-agent-store/src/sqlite_runtime` 等）；纯公开 API 集成测试落 `crates/*/tests/*.rs`（含 `crates/flowy-agent/tests/fake_model_harness/main.rs`），白盒单元测试经 `#[cfg(test)] mod tests;` 或 `*_tests.rs` 挂载。
  - 全工作区 `crates/*/src/` 生产代码保持 **零未授权通配符导入**（私有 prelude 仅允许 `gpui::prelude::*`、`flowy_ui::prelude::*` 以及 `flowy-ui` 内部的 `crate::prelude::*`；顶层 `pub use ...::*;` 门面重导出仅允许 `crates/flowy-ui/src/lib.rs`、`crates/flowy-app/src/lib.rs` 与 `crates/flowy-studio/src/motion.rs`）与 **零 `.unwrap(`**。
  - UI crate 生产代码禁止 `Role::MenuItemRadio` 与 `.aria_expanded(...)`（完整 UIA `InvokePattern` 边界见 [`docs/gpui-pre-and-kit.md`](docs/gpui-pre-and-kit.md)）。
- **Windows Agent 避坑红线**：
  - 必须经 `.\scripts\dev-hotpatch.ps1` 启动热补丁，**不要**手敲裸 `dx serve --hot-patch` 或手动注入 `RUSTC_WRAPPER=sccache` / `-Clinker=...`。
  - 同一 worktree 内**严禁并发运行多个 `cargo`**（会争抢 `build.noindex` 锁）；避免在同一次调试中交替跑 `-p flowy-studio -p flowy-agent` 与单独 `-p flowy-agent`（Cargo 特征统一哈希不同，首次切换会触发一次额外依赖重编）。
  - 若工作区目录带有 Windows `Low Mandatory Level`（例如残留沙箱 ACL），默认 `build.noindex` 会触发构建脚本 `0xc0000142`、直接运行 `target/debug/flowy-app.exe` 会被拒托盘；应为当前工作目录设置互不冲突的 `$env:CARGO_BUILD_BUILD_DIR` 指向干净的临时目录，并从无低完整性标签目录启动实测副本。
  - 不要删除 `scripts/dx-capture-wrapper/target/`（重编 `dx-capture-wrapper.exe` 会改变 Cargo 的 `RUSTC_WRAPPER` 指纹并触发 `desktop-dev` 依赖重编）。
  - 不要删掉 `crates/flowy-desktop/Cargo.toml` 中对 `flowy-board` / `flowy-composer` / `flowy-i18n` / `flowy-library` / `flowy-studio` / `flowy-ui` 的直接依赖——它们用于让 `dx 0.7.10` 的 1-hop 监听器覆盖全部 UI crate。
