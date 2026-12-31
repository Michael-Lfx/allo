UI / 弹窗 / 圆角裁切规则见 [`DESIGN.md`](DESIGN.md)。写 GPUI 代码前先读 [`docs/gpui-pre-and-kit.md`](docs/gpui-pre-and-kit.md)（依赖用 `gpui-pre` + `gpui-kit`，非 `gpui-ce`）。

Windows 编译/热补丁排坑见 [`docs/plans/windows-build-rebase-pitfalls.md`](docs/plans/windows-build-rebase-pitfalls.md)；模块职责与命名规范见 [`docs/conventions.md`](docs/conventions.md)；架构实现入口见 [`docs/architecture/README.md`](docs/architecture/README.md)；总索引见 [`docs/README.md`](docs/README.md)。改界面或核心行为前先扫一眼平台缺口 [`BLOCKED.md`](BLOCKED.md) 与冻结裁决 [`docs/architecture/flowy-v0/BLOCKED.md`](docs/architecture/flowy-v0/BLOCKED.md)（`persona.rs` UI 与 `@knowledge` 已上线，仅 `Profile` 注入 system prompt 暂缓；V6 外发通道明确不做）。

| Crate | 职责与关键约束 |
| --- | --- |
| `flowy-net` | 代理与 HTTP Client 工厂 |
| `flowy-ota` | 更新镜像、清单、rollout、验签、缓存槽与各平台安装 |
| `flowy-obs` | 日志、Sentry 崩溃上报、遥测 allowlist/outbox |
| `flowy-core` | 长路径安全文件网关（`flowy_core::fs`）、原子/持久化落盘（`atomic_write*`、`windows_extended_path`）与单调时钟 |
| `flowy-creation` | 零 GPUI、零 HTTP 的作品文本内核：剧本/小说/设定集解析、校验、对白估时、保存归一化、摘要，以及应用数据目录里的作品索引。不注册工具，不写会话 JSONL，不在作品目录里放 `.flowy` 数据库 |
| `flowy-creation-tools` | 作品工具：建目录、摘要、设定集写入、剧本校验与估时。只挂在完整权限的 Worker 上，不调用 `publish_file` |
| `flowy-media-gateway` | 已登录的媒体网关请求：模型族请求体、错误分类、视频退避、OSS 预签名、TTS 和规划 chat。登录仍在 `flowy-auth` |
| `flowy-production` | 已停用的火宝四步 SQLite 库。界面不再打开这些文件 |
| `flowy-media-jobs` | 旧制片任务执行器：提交、轮询、下载、失败恢复和 ffmpeg 进程。视频生成不再走这张任务表 |
| `flowy-media-compose` | 字幕时间点和主机生成的 ffmpeg 参数。不下载 ffmpeg，不接受模型传入的参数 |
| `flowy-vimax` | 短剧工坊引擎：会话文件、规划、分镜、渲染、过审和 `.nomivimax` 归档。不画界面 |
| `flowy-vimax-flowy` | 短剧引擎的 Flowy 云后端：chat、生图、生视频和计费头 |
| `flowy-clip-jobs` | 即刻出片任务存储、提交、轮询、落盘与续跑 |
| `flowy-tv` | TV 广场、活动、短剧发布与 remix。画布包直接拒绝 |
| `flowy-video-player` | 应用内播放器：本地文件、音画、seek、音量和海报 |
| `flowy-create` | 视频生成界面：首页、即刻出片结果页、短剧工作台、镜头画布和 TV/活动。不发起付费请求 |
| `flowy-manuscript` | 稿件编辑：大纲、源文、`@` 说话人补全和保存冲突。不包含第二条对话 |
| `flowy-agent-store` | 零 GPUI/HTTP/LLM 持久化契约、SQLite WAL 短事务、CAS 配额、可续回滚与会话 JSONL |
| `flowy-memory` | 零 GPUI/HTTP/LLM 本地作用域记忆服务（`MemoryService`）与独立 `memory.sqlite`（`MemoryStore`/SQL/连接均私有，工作区生产依赖仅 `flowy-core`） |
| `flowy-auth` | 云登录 Email OTP + JWT 落盘（env：`FLOWY_API_BASE_URL` / `FLOWY_AUTH_CHANNEL` / `FLOWY_AUTH_APP` / `FLOWY_INVITE_CODE`） |
| `flowy-skills` | 本地/远程技能注册表、安全边界、预算裁剪与提示注入 |
| `flowy-ui` | 窗口主题、语义令牌、`ActiveTheme`、`RenderOnce` 基础/分子组件与弹窗/滚动原语 |
| `flowy-shell` | deep link / notify / autostart / 托盘（托盘可用时关窗最小化、`secondary-q`（Win/Linux `Ctrl+Q`、macOS `Cmd+Q`）始终退出；低完整性沙箱目录运行会被 Windows 拒托盘） |
| `flowy-agent` | UI↔core 端口、Router+Work 调度、活体 CAS+WAL 写前备份、能力作用域、4 态确定性验核与交付门禁（env：`FLOWY_LLM_API_KEY` / `FLOWY_LLM_BASE_URL` / `FLOWY_LLM_MODEL` / `FLOWY_LLM_SUPPORTS_VISION` / `FLOWY_L3_VERIFY`；Flex BYOK 未接线） |
| `flowy-agent-core` | 自有 Agent 内核、工具注册、结构化会话、循环守卫/重试/缓存围栏与 `ModelProvider` 契约 |
| `flowy-local-engine` | 开发者端侧推理引擎（Strata / Gufo 等 OpenAI 兼容服务）的启动参数模板、子进程生命周期与回环就绪探测；只被 `flowy-app` 依赖，`flowy-agent` 只消费其产出的 `LlmConfig` |
| `flowy-automation` | 本地定时/条件自动化存储、调度与后台执行 |
| `flowy-mcp` | 内置联网工具使用的精简远程 MCP 客户端（无用户自配 stdio MCP） |
| `flowy-i18n` | 23 locales 与 `{product}` 插值 |
| `flowy-studio-ports` | 零 GPUI 只读模型、路径安全守卫、诊断/看板/核验摘要/范围确认 DTO |
| `flowy-library` | 资源资料库视图、受限本地/Office/PDF 预览与 Markdown 渲染 |
| `flowy-composer` | 统一首页/对话输入器、补全弹层、行内芯片、草稿持久化与媒体缩略图 |
| `flowy-board` | 全局/单会话进度看板、零全局交互图表、上下文报告与共享调用时间线 |
| `flowy-studio` | Home/Chat/Board 宿主面板、独立 `WorkbenchDrawer`、可复用 `AutomationManagerView`、核验横幅与范围确认卡 |
| `flowy-app` | 域状态与壳装配、导航/鉴权/设置/技能/云同步/OTA 与后台撤销线程（`persona.rs` UI 与 `@knowledge` 已上线，仅 `Profile` 注入 system prompt 暂缓） |
| `flowy-desktop` | 二进制入口（bin 名 `flowy-app`）与 `dx serve --hot-patch` 宿主 |

### 规则 → 强制器总表（Rule -> Enforcer）

凡可静态化的红线均由编译器、Clippy 或脚本实时硬拦，文档不再复读细则：

| 规则类别 | 强制执行器 |
| --- | --- |
| 禁 `unsafe` / 生产禁 `.unwrap()` / 严格 `pedantic` + `rust_2018_idioms` | [`Cargo.toml`](Cargo.toml) `[workspace.lints]` + [`clippy.toml`](clippy.toml)（`allow-unwrap-in-tests`） |
| 禁 `Animation::repeat` / `Animation::repeat_synced` / `.aria_expanded` / `Input::new` / `Textarea::new` / `scrollbar_width` / `overflow_*_scroll` / `gpui::font` / `.border_l_2` / 占位变量名 | [`clippy.toml`](clippy.toml) `disallowed-methods` & `disallowed-names` |
| UI 契约（主题令牌、禁裸色/裸可点 `div`/裸弹窗/裸 `text_input`、`Role::MenuItemRadio`、非 owner `.aria_toggled`/`.aria_selected`/`Role::RadioButton`、`set_reduce_motion(true)`、`KeyBinding::new("secondary-...")`、`gpui_kit::component::chart`、`Theme::global`、`fn paint` `window.refresh()`、`flowy-app` 裸 `std::thread::spawn` 与 `window.update().is_ok()`、内联 `Duration`、`Font::default()`、`.font_family` 字面量、`.viewport_size`、23 locale 键/占位符/BOM/CRLF、SVG 图标对称、i18n 调用、通配符、ports 纯度、双向过期白名单） | [`scripts/check-ui-contracts.mjs`](scripts/check-ui-contracts.mjs) |
| 生产禁裸 `std::fs` / `File::{open,create,create_new}` / `OpenOptions::open`（强制走 `flowy_core::fs` 或 `flowy_core::persistence::atomic_write_durable`，仅豁免 `crates/flowy-core/src/fs.rs` 与 `crates/flowy-core/src/persistence.rs`） | [`scripts/check-ui-contracts.mjs`](scripts/check-ui-contracts.mjs)（`inspectRawStdFs`） |
| 架构防膨胀（God Struct 扩散、层级 DAG、`flowy-desktop` 6 个热补丁直连 UI 依赖、顶层 `src/<mod>/mod.rs` `pub(super)`、`types.rs` `<=300` 行、`flowy-ui` 遗留 `pub fn render`、800 行非阻断 `[WARN]`） | [`scripts/lib/architecture-gates.mjs`](scripts/lib/architecture-gates.mjs) |
| 模块/文件泛名拦截（`utils`/`helpers`/`misc`/`common`/`manager`/`data`/`part<N>`） | [`scripts/lib/module-naming.mjs`](scripts/lib/module-naming.mjs) |
| 活文档路径 / `#L` 行号与 Markdown 章节锚点 / BOM & CRLF / `a11y.*` 键命名 / workspace crate 双方账本（`Cargo.toml` ↔ `flowy18-ui.yml`）/ DAG 分片 / `nextest.toml` 与 CI 过滤名防漂移 | [`scripts/check-docs-and-scroll.mjs`](scripts/check-docs-and-scroll.mjs) |
| 并发测试分组串行化（`flowy-automation`、`flowy-agent` 高争用/Router 集成测试） | [`.config/nextest.toml`](.config/nextest.toml) |
| 推送前直改 crate Clippy、全局配置变更全仓检查与提 PR 前 DAG 验证 | [`scripts/check-fast.mjs`](scripts/check-fast.mjs) · [`scripts/verify-touched.mjs`](scripts/verify-touched.mjs) · [`../scripts/pre-push-flowy18.mjs`](../scripts/pre-push-flowy18.mjs) |

### 热补丁启动（`gpui-pre` `hot-reload` + `dx 0.7.10`）

先关闭已有 `flowy-app.exe` 进程，在 `flowy18_wip/` 根目录运行（无需进 VS 开发者终端；排坑见 [`docs/plans/windows-build-rebase-pitfalls.md`](docs/plans/windows-build-rebase-pitfalls.md)）：

- Windows PowerShell：`powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\dev-hotpatch.ps1`
- macOS：`bash scripts/dev-hotpatch.sh`

首次启动打包 fat archive 较慢，后续同会话保存 UI 源码约 15–18s 原位生效（保留窗口状态与 PID）；改 struct 字段、静态初始化或依赖时按 `r` 重建或重启。

### 动态链接快速重编（`dynamic_linking`，仿 Bevy）

热补丁不适用时（改 struct、`flowy-app` 装配、`flowy-local-engine` 等），用 `cargo run -p flowy-desktop --features dynamic_linking`。[`flowy-dylib`](crates/flowy-dylib/Cargo.toml) 把较少修改的依赖放进动态库，修改上层代码时可复用这些库。

- 仅限 debug。release 构建会被 `compile_error!` 拦下，不能与 `dx serve --hot-patch` 同时使用。
- 用 `cargo run` 启动，确保加载器能找到开发动态库和 Rust 标准库。Windows 下重新编译前用 Ctrl+Q 退出应用，避免文件被占用。
- Windows x64 MSVC 使用 [10 个串联的 DLL](crates/flowy-dylib/src/lib.rs)，每个 DLL 复用前一层已链接的依赖，避免单库超过 65535 个导出（`LNK1189`）。网络、RPI、GPUI、文档预览和部分 Arrow 依赖动态链接，公式计算引擎、SQLite 及其调用方留在 EXE 中。改动某层会重链该层和后续层。首次构建有额外开销，本机调试版 EXE 从约 173 MB 降到 73 MB。
- 其他平台保留单库方案。macOS 热缓存实测，可执行文件从约 220 MB 降到约 7 MB，改 `flowy-local-engine` 后重编从约 30s 降到约 6s，只改 `flowy-desktop` 从约 26s 降到约 3s。改库内的 crate（如 `flowy-studio`）会重链约 450 MB 的动态库，耗时与静态链接相当。
- `flowy-dylib` 在 workspace `exclude` 中，不进 CI 账本，也不被默认 `--workspace` 构建。更新依赖时同步核对各层版本和 feature，手动跑上面的命令确认能链接并启动。

### 开发与三层验证速查

- **前置安装**：Rust `1.100`（`rust-toolchain.toml` 已锁）、MSVC x64 + Windows SDK、`cargo install dioxus-cli --version 0.7.10 --locked`，Windows 推荐 `winget install --id nextest.cargo-nextest -e --source winget`。
- **三层作用域验证（禁止每次小改动盲跑全仓 workspace crate 回归）**：
  1. **本地内循环**：UI 走 `.\scripts\dev-hotpatch.ps1`。逻辑用 `bun scripts/verify-touched.mjs --focus <crate> <完整测试名>...` 批跑同库单测，逐名核对通过。集成测试单独跑并核对实际执行数。快检用 `bun scripts/check-fast.mjs`。保持 `~/.cargo/config.toml` 的 `sccache` 生效（见仓根 `.cargo/config.local.toml.example`），并将仓目录、`~/.cargo`、构建目录与 `sccache` 缓存加入杀软白名单防 `incremental` `os error 5`。
  2. **主动真机 E2E**：涉及 UI、交互、状态持久化、Agent 工具链或 Windows 路径改动时，用 `pwsh`（防 PS 5.1 误解码 UTF-8 中文选择器）调 `flowy-gpui-e2e`（`-DataMode IsolatedDir`）跑 Mock/受权真云端/长路径场景，跑完立刻清零临时目录与复制的 `auth/`。
  3. **提 PR 前**：在仓根运行 `bun flowy18_wip/scripts/verify-touched.mjs`，跨平台全量回归交 PR CI。
- **多会话**：同仓 worktree 的 `verify-touched` 自动串行构建。可用 `git config --local flowy18.verifyBuildRoot <绝对路径>` 按工作树分配独立构建目录（脚本优先使用）。跨树只共享 `sccache`，共享 build-dir 即使串行也可能运行旧测试程序。手动 Cargo 仍须错峰。异常退出后核对锁内 PID 和 Cargo 进程，禁止强抢。
- **缓存与 worktree 维护**：仓根跑 `bun run build:inspect:all` / `bun run build:gc:all` / `bun run worktree:inspect`。

### Windows Agent 避坑红线

- 必须经 `.\scripts\dev-hotpatch.ps1` 启动热补丁，**不要**手敲裸 `dx serve --hot-patch` 或手动覆盖 `RUSTC_WRAPPER` / `-Clinker`。
- 同一 worktree 内**严禁并发运行多个 `cargo`**；避免在同一次调试中交替跑 `-p flowy-studio -p flowy-agent` 与单独 `-p flowy-agent`（feature 统一哈希不同会触发额外重编）。
- 若工作区带 Windows `Low Mandatory Level`（残留沙箱 ACL），默认 `build.noindex` 会触发 `0xc0000142`、托盘被拒；须将 `$env:CARGO_BUILD_BUILD_DIR` 指向干净独立目录并从正常权限目录启动实测副本。
- 不要删除 `scripts/dx-capture-wrapper/target/`（重编 wrapper 会改变 `RUSTC_WRAPPER` 指纹并触发依赖重编）。
