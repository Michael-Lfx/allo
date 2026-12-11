# Windows 构建 / 热补丁 / 验证踩坑记录

> 适用：`flowy18_wip` 嵌套 Cargo 工作区（GPUI 桌面端）在 Windows 上的构建、热补丁与数据验证。日常三层验证与提 PR 收口命令以 [`../../AGENTS.md`](../../AGENTS.md)（`bun scripts/verify-touched.mjs`）为准。

## 一、工作树、D 盘构建目录与 `sccache` 规范

1. **一 worktree 一独立 D 盘构建目录**：跨 worktree 严禁共享同一 `CARGO_BUILD_BUILD_DIR`（Cargo 文件锁与指纹会互踩），也不将 `CARGO_BUILD_BUILD_DIR` 指向 C 盘 `Temp`：
   ```powershell
   $env:CARGO_BUILD_BUILD_DIR = 'D:\cargo-builds\flowy18-<topic>'
   ```
   - 保持 `~/.cargo/config.toml` 中的 `sccache` 生效（见仓根 `.cargo/config.local.toml.example`），仅 `dev-hotpatch.ps1` 内部临时切换 `RUSTC_WRAPPER` 供 `dx` 捕获。
   - 若本机遇 `sccache` 断连（`os error 10054`），在当前会话通过环境变量临时绕过（`$env:CARGO_BUILD_RUSTC_WRAPPER = ''`; `$env:RUSTC_WRAPPER = ''`），**严禁**在 Windows PowerShell 5.1 下传递 `--config 'key="val"'`（PS 5.1 会剥离内嵌双引号导致 TOML 解析失败或损坏指纹）。
   - 将仓库目录、`~/.cargo`、D 盘构建目录与 `sccache` 缓存加入杀毒软件白名单，防止 `incremental` 报 `os error 5`。
2. **现行 workspace profile 默认值**：[`flowy18_wip/Cargo.toml`](../../Cargo.toml) 已内置 `[profile.dev.package."*"] opt-level = 0, debug = false`（同时对 `gpui-pre`/`taffy`/`image`/`resvg` 等渲染热路径 crate 保留定向 `-O1/-O2`），既避免 Windows MSVC `ring` 等原生 C 依赖在 `-Z7` 下触发 `cl D8050`，也避免冷编 1000+ 第三方 crate 的 `-O2` 开销。无需再手工追加 `--config 'profile.dev.package."*".debug=false'`。
3. **同一 worktree 严禁并发运行多个 `cargo`**：测试/构建/Clippy 串行执行；rebase 上游改了 `Cargo.lock` 时，先跑 `CARGO_HTTP_MULTIPLEXING=false CARGO_NET_RETRY=6 cargo fetch --locked` 再切回 `--locked`。
4. **Registry 镜像与离线复用**：仓库根 `.cargo/config.toml` 默认指向 `rsproxy-sparse`（CI 自动切回官方 `crates.io`）；本地勿提交私有 `flowy18_wip/.cargo/config.toml`，也勿来回切换 registry source 身份（不同 source 无法共享指纹缓存）。

## 二、受限沙箱环境排坑备忘

- **不可写 `TEMP/TMP` 导致测试 `PermissionDenied (os error 5)`**：在受限沙箱下须把 `TEMP` 与 `TMP` 指向工作区内可写目录，且在 bash 中**分两条 `export`**（写在同一条 `export TEMP=... TMP=$TEMP` 时 `$TMP` 会展开为旧值）：
  ```bash
  export TEMP=<repo>/flowy18_wip/build-test/tmp
  export TMP="$TEMP"
  ```
- **Windows `Low Mandatory Level` ACL**：若工作区残留低完整性标签（`S-1-16-4096`），默认 `build.noindex` 启动 exe 会触发 `0xc0000142` 或托盘被拒；将 `CARGO_BUILD_BUILD_DIR` 指向干净 Medium 完整性目录并从正常目录运行实测副本。
- **历史会话索引损坏回归**：详见 [`crates/flowy-app/src/app/tests.rs`](../../crates/flowy-app/src/app/tests.rs)（现役会话清单文件为 `sessions/manifest.json`，行为以隔离损坏清单 + 从 per-session JSONL 重建 + 导航保留提示为准；早期分析存放在[固定历史提交](https://github.com/Michael-Lfx/allo/blob/6ca616d5c9275d5c0dca55334a42d925a2950c72/flowy18_wip/docs/plans/session-index-storage-error-test.md)）。
- **格式化与静态门禁**：`bun flowy18_wip/scripts/check-fast.mjs`（同时兼容 `node`）在 Windows 上直接完整运行 `cargo fmt --all -- --check` 及全部静态契约，无需退回单文件手跑 `rustfmt`。

## 三、Windows 热补丁（`dx serve --hot-patch`）

通过 `scripts/dev-hotpatch.ps1` 原位热补丁运行中的 `flowy-app` 窗口（保持 PID、窗口几何与登录态；约 15–18s 生效）。

### 1. 前置环境（每台 Windows 机器一次性准备）

- **Rust 工具链**：[`rust-toolchain.toml`](../../rust-toolchain.toml) 锁定的 `1.100`（自带 `lld-link.exe`）。
- **`dx 0.7.10`（精确版本，匹配 `gpui-pre` 的 `subsecond 0.7.10`）**：
  ```powershell
  cargo install dioxus-cli --version 0.7.10 --locked
  ```
- **Visual Studio Build Tools（MSVC x64）+ Windows 10/11 SDK**（含 `vcruntime.lib`、`ucrt.lib`、`advapi32.lib`；脚本通过 `vswhere.exe` 自动发现，无需提前进入 VS Developer PowerShell）。

### 2. 启动命令与边界

在 `flowy18_wip/` 目录执行：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\dev-hotpatch.ps1
```

- **覆盖的热补丁 UI crate**：`flowy-desktop`、`flowy-app`、`flowy-studio`、`flowy-board`、`flowy-composer`、`flowy-library`、`flowy-ui`、`flowy-i18n`、`flowy-shell`、`flowy-obs`。
- **耗时预期**：首次冷启动或增删 `flowy-desktop` 依赖需编译 `desktop-dev` 并生成 fat archive（`libdeps-*.a`）；会话建立后修改 UI 源码约 15–18s 生效（日志出现 `GPUI hot reload applied`）。
- **不适用热补丁的改动**：增删 struct 字段、修改静态初始化器或变更 `Cargo.toml` 依赖时，在 `dx serve` 终端按 `r` 重建或重启会话。

### 3. 已修复的 5 处 `dx 0.7.10` Windows 缺陷（切勿误删相关代码）

1. **响应文件空格路径未加引号（`LNK1104`）**：`scripts/dx-capture-wrapper/src/link_wrapper.rs` 将含空白行重写到临时 UTF-16LE BOM `.rsp`。
2. **`DX_LINK_CUSTOM_LINKER` 绕过 `NoLink` + 捕获环境回灌**：`src/main.rs` 过滤临时 `RUSTC_WRAPPER` / `DX_RUSTC` / `DX_LINK*` / `CARGO_MAKEFLAGS`；`link_wrapper.rs` 在 `DX_WRAPPER_NO_LINK=1` 时写出 20 字节 COFF 占位桩。
3. **MSVC `link.exe` 隐式 `/INCREMENTAL` 崩溃（`0xc0000409`）与 `LNK4003`**：`dev-hotpatch.ps1` 优先使用 rustup 自带 `lld-link.exe` 作为 `DX_REAL_LINKER`，缺失时回退 MSVC `link.exe` 并强制 `/INCREMENTAL:NO`。
4. **x64 `stub.o` 踩毁 `__chkstk` 的 `RAX` 入参（`0xc000041d`）**：`dx-link-wrapper` 在 `/DLL` 补丁链接时将 `__chkstk` 族符号降为 `STATIC`，改由 `msvcrt.lib` 原生解析。
5. **1-hop 文件监听漏掉传递 UI crate**：[`crates/flowy-desktop/Cargo.toml`](../../crates/flowy-desktop/Cargo.toml) 直接声明全部 6 个 UI crate（现由 `architecture-gates.mjs` 强制守护），`dev-hotpatch.ps1` 同步清理 `target/`、`build.noindex/` 及 `$env:CARGO_BUILD_BUILD_DIR` 下的过期 `desktop-dev` 指纹。

### 4. Windows 热补丁常见排查速查

| 现象 | 原因与处理 |
| --- | --- |
| 提示 `Flowy is already running` | 关闭已有 Flowy 窗口或停止旧 `dx serve` 会话（进程名为 `flowy-app-<hash>.exe`） |
| 报 `need dx 0.7.10` 或选到 `mise\shims\dx` | 安装 `dioxus-cli 0.7.10`；脚本已跳过 `mise\shims` 筛选真实 `dx.exe` |
| 删掉/重编了 `dx-capture-wrapper.exe` 后变慢 | Cargo 把 `RUSTC_WRAPPER` 哈希计入指纹，平时勿清理 `scripts/dx-capture-wrapper/target/` |
| 直接手敲 `dx serve --hot-patch` 仍报 `LNK1104` | 必须通过 `.\scripts\dev-hotpatch.ps1` 启动，勿手敲裸 `dx serve` |
| PS 5.1 编 wrapper 报 `--config` TOML 错误 | 脚本已改用临时 `CARGO_BUILD_BUILD_DIR` 并在 `finally` 还原，切勿改回 `--config` |

## 四、FlowyStudio 程序导出与用户数据验证

- **导出**：在 `flowy18_wip/` 运行 `pwsh -File scripts/export-windows.ps1`（加 `-DebugBuild` 导出调试版），产物落 `.scratch/windows-export/FlowyStudio.exe`。
- **默认数据迁移与回退**：Windows 默认数据根为 `%APPDATA%\FlowyStudio\data`。首次升级校验暂存副本后将旧 `%APPDATA%\Flowy\Flowy\data\instance.lock` 封存为只读再切换；查看旧快照须先退出 FlowyStudio 并复制到独立副本再解除该副本的只读属性，通过绝对 `FLOWY_DATA_DIR` 启动。
- **热补丁与真机 E2E 隔离**：Windows 热补丁固定使用工作树私有 `.scratch/hotpatch-data` 且跳过开机自启/托盘/URL 注册；常规桌面 E2E 必须使用 `pwsh`（PowerShell 7，勿用 PS 5.1 跑含 UTF-8 中文正则的脚本）配合独立绝对 `FLOWY_DATA_DIR` + `FLOWY_E2E_ISOLATED=1`（`ui-shot.ps1 -DataMode IsolatedDir`）。Windows 超 `MAX_PATH`（260 字符）深目录与 SQLite 打开统一经 `flowy_core::persistence::windows_extended_path`（单源，勿在下游复制）。
