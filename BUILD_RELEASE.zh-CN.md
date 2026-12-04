# Flowy 桌面端构建与发版手册（ModelScope OTA）

本文记录 **allo** 桌面端当前的构建与自动更新发版流程。应用内 OTA 使用 ModelScope
**分平台独立渠道**；GitHub Releases 相关的一键脚本（`release:mac` / `release:win`）
仍可用于手动安装包分发，详见 `RELEASING.zh-CN.md`。

## 概览

| 项目 | 说明 |
|------|------|
| 版本号真源 | 根目录 `Cargo.toml` → `[workspace.package].version`（打在本 commit 上） |
| OTA 渠道 | `windows` / `macos` / `linux`（各自一份 `latest.json`，版本可长期不同步） |
| ModelScope 仓库 | [flowy2025/flowyaipc](https://www.modelscope.cn/models/flowy2025/flowyaipc/tree/master/allo) |
| 客户端拉取端点 | `allo/channels/{windows\|macos\|linux}/latest.json`（构建时用 channel overlay 写入） |
| Updater 公钥 keyID | `6FD07533C4187B64`（内嵌于 `apps/desktop/tauri.conf.json`） |

旧的共享渠道 `allo/channels/alpha/latest.json` **已废弃**，新安装包不再读取。

### ModelScope 目录结构

```text
allo/
├── channels/windows/latest.json       # Windows 专属清单（独立 version）
├── channels/macos/latest.json         # macOS 专属清单
├── channels/linux/latest.json         # Linux 专属清单
├── channels/{platform}/channel.yml    # 渠道指针（信息用）
├── windows/v{version}/                # Windows 签名更新包 + .sig
├── macos/v{version}/                  # macOS 签名更新包 + .sig
└── linux/v{version}/                  # Linux 签名更新包 + .sig
```

### 两类产物

- **手动安装包**：`.dmg`、`.exe`、`.msi`、`.AppImage`、`.deb`、`.rpm` 等。
- **自动更新产物**：Tauri updater 可安装的包及其 `.sig`，加上该平台渠道的 `latest.json`。

> Tauri updater 签名（minisign）与系统代码签名（macOS Developer ID / Windows Authenticode）是两套机制。

---

## 一次性环境准备

### 1. 构建工具

- **Rust** + **Bun**
- **Tauri CLI**：`bun install` 后会带上 `@tauri-apps/cli`
- **CMake**（Windows 上 `opusic-sys` 编译内置 libopus 需要；若已装在
  `C:\Program Files\CMake\bin` 但未进 PATH，`bun run build:win` 会自动注入）
- **Python 3** + `pip install modelscope`（仅上传步骤需要）

### 2. Updater 签名私钥

私钥路径：`apps/desktop/signing/nomifun-updater.key`（已被 gitignore）。

必须与 `apps/desktop/tauri.conf.json` 内嵌的 `pubkey` 匹配（keyID `6FD07533C4187B64`）。

### 3. ModelScope Token

```bash
cp apps/desktop/signing/.env.modelscope.example apps/desktop/signing/.env.modelscope
# 编辑 .env.modelscope，填入 MODELSCOPE_TOKEN
```

### 4. Windows 构建注意

叠加配置时**务必传文件路径**，不要内联 JSON：

```text
apps/desktop/tauri.updater.conf.json
apps/desktop/tauri.channel.windows.conf.json   # 写入 Windows endpoint
```

---

## 发版前： bump 版本号

```bash
bun run bump 1.0.7            # 只改文件：Cargo.toml + package.json/ui + Cargo.lock
bun run bump 1.0.7 --tag      # 改文件 + commit + 打 tag v1.0.7（需干净工作树）
git push origin HEAD v1.0.7   # 推送 commit 与 tag，触发 ModelScope CI
```

注意：`bump` 不加 `--tag` 时**不会**自动 commit/打 tag。若手动 `git tag v1.0.7`
时工作区 bump 未提交，CI 会报 tag 版本与 Cargo.toml 不一致。

发版前在同一 commit 上 bump 到目标版本；CI 用单个 `vX.Y.Z` tag 并行发三端。

---

## 标准发版流程（本地单平台）

各平台**不能交叉编译**可靠安装包。本地调试时仍可只打一个平台渠道。

### 步骤 1：构建（必须叠加 channel config）

**macOS**

```bash
export TAURI_SIGNING_PRIVATE_KEY="$(cat apps/desktop/signing/nomifun-updater.key)"
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD=""

bun run build:mac \
  --config apps/desktop/tauri.updater.conf.json \
  --config apps/desktop/tauri.channel.macos.conf.json
```

**Windows**

```powershell
$env:TAURI_SIGNING_PRIVATE_KEY = Get-Content apps/desktop/signing/nomifun-updater.key -Raw
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = ""

bun run build:win `
  --config apps/desktop/tauri.updater.conf.json `
  --config apps/desktop/tauri.channel.windows.conf.json
```

**Linux**

```bash
export TAURI_SIGNING_PRIVATE_KEY="$(cat apps/desktop/signing/nomifun-updater.key)"
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD=""

bun run build:linux \
  --config apps/desktop/tauri.updater.conf.json \
  --config apps/desktop/tauri.channel.linux.conf.json
```

### 步骤 2：生成该平台清单并收集

```bash
bun run make:latest --host modelscope --channel windows --collect   # 或 macos / linux
```

会写入 `apps/desktop/updater/latest.{channel}.json`，并把产物拷到 `dist/desktop/`。

### 步骤 3：上传

```bash
bun run upload:modelscope -- --channel windows
```

同渠道、同版本补架构条目时可用 `--merge-remote`（**不会**合并其他 OS 渠道）。

### 步骤 4：验证

1. 确认 `allo/{platform}/v{version}/` 下有包与 `.sig`。
2. 确认 `allo/channels/{platform}/latest.json` 的 `version` 正确。
3. 用**带 channel overlay 的新安装包**测检查更新。

---

## UniBuddy 独立渠道（tag 自动发布；本地手动兜底）

UniBuddy 复用 `.github/workflows/release-modelscope.yml` 的同一套三平台 job，不单独
维护重复 workflow。推送 `unibuddy-vX.Y.Z` tag 后，release profile 会选择 UniBuddy
UI/Tauri 配置和独立 channel root；tag 中的版本必须与该 commit 的根 `Cargo.toml`
一致：

```bash
git tag unibuddy-v1.7.1
git push origin unibuddy-v1.7.1
```

UniBuddy 与 Flowy 共用版本号和签名密钥，但清单
必须发布到 `allo/unibuddy_channels/{platform}/latest.json`；客户端不会读取 GitHub
`releases/latest`。安装包仍放在 `allo/{platform}/v{version}/`，依靠 `UniBuddy_*`
文件名与 Flowy 产物隔离。

以下步骤保留为本地调试、故障恢复和无法使用 Actions 时的手动兜底流程。

先构建一次 UniBuddy SPA；随后在对应操作系统执行构建（只选当前平台的一条）。
`tauri.ci-skip-ui.conf.json` 只跳过重复的 Vite 构建，仍会执行 `prune-build`、
打包 `rg` 和准备 voice companion，不能省略。

```bash
bun run --filter=./ui build --mode unibuddy
```

```powershell
# Windows
bun run build:win x64 arm64 `
  --config apps/desktop/tauri.unibuddy.conf.json `
  --config apps/desktop/tauri.updater.conf.json `
  --config apps/desktop/tauri.channel.unibuddy.windows.conf.json `
  --config apps/desktop/tauri.ci-skip-ui.conf.json
```

```bash
# macOS
bun run build:mac universal \
  --config apps/desktop/tauri.unibuddy.conf.json \
  --config apps/desktop/tauri.updater.conf.json \
  --config apps/desktop/tauri.channel.unibuddy.macos.conf.json \
  --config apps/desktop/tauri.ci-skip-ui.conf.json

# Linux（按构建机能力选择 x64 / arm64）
bun run build:linux x64 \
  --config apps/desktop/tauri.unibuddy.conf.json \
  --config apps/desktop/tauri.updater.conf.json \
  --config apps/desktop/tauri.channel.unibuddy.linux.conf.json \
  --config apps/desktop/tauri.ci-skip-ui.conf.json
```

生成清单时必须同时指定产品和独立 channel root；脚本会拒绝把已知产品写入错误
目录。发布说明建议通过 `--notes-file` 显式提供，未提供时 UniBuddy 使用
`UniBuddy v{version}`，不会读取 Flowy 的 changelog 条目。

```bash
bun run make:latest --host modelscope \
  --channel <windows|macos|linux> \
  --product UniBuddy \
  --channel-root unibuddy_channels \
  --from-dir dist/desktop \
  --collect
```

两个 ModelScope 源都必须按“先产物、后指针”的顺序发布。下面命令中的 `<channel>`
替换为当前平台：

```bash
# ModelScope CN
bun run upload:modelscope -- --channel <channel> --channel-root unibuddy_channels \
  --api-host modelscope.cn --repo flowy2025/flowyaipc \
  --token-env MODELSCOPE_CN_TOKEN --artifacts-only
bun run upload:modelscope -- --channel <channel> --channel-root unibuddy_channels \
  --api-host modelscope.cn --repo flowy2025/flowyaipc \
  --token-env MODELSCOPE_CN_TOKEN --manifest-only

# ModelScope AI
bun run upload:modelscope -- --channel <channel> --channel-root unibuddy_channels \
  --api-host modelscope.ai --repo flowy2025/flowy \
  --token-env MODELSCOPE_AI_TOKEN --artifacts-only
bun run upload:modelscope -- --channel <channel> --channel-root unibuddy_channels \
  --api-host modelscope.ai --repo flowy2025/flowy \
  --token-env MODELSCOPE_AI_TOKEN --manifest-only
```

最后分别运行 `bun run verify:modelscope`，传入相同的 `--channel-root`、`--api-host`、
`--repo`、`--version` 和该渠道的平台键。校验器会拒绝清单指向另一个 ModelScope
域名、仓库或版本目录，避免 AI 校验误读 CN 产物。

---

## Windows 一键示例

```powershell
bun run bump 0.4.2
$env:TAURI_SIGNING_PRIVATE_KEY = Get-Content apps/desktop/signing/nomifun-updater.key -Raw
bun run build:win --config apps/desktop/tauri.updater.conf.json --config apps/desktop/tauri.channel.windows.conf.json
bun run make:latest --host modelscope --channel windows --collect
bun run upload:modelscope -- --channel windows
```

---

## CI：一个 tag 打三端

打 **一个**产品 tag 即可并行构建并上传 Windows / macOS / Linux 渠道：Flowy 使用
`vX.Y.Z`，UniBuddy 使用 `unibuddy-vX.Y.Z`。
不要再使用 `vX.Y.Z-windows` / `-macos` / `-linux` 这类分平台 tag。

```text
bump 1.0.6 → commit → tag v1.0.6 → push tag
  → 并行：
     windows → windows-x86_64 + windows-aarch64
     macos   → darwin-aarch64 + darwin-x86_64（分芯片原生构建后再 lipo universal）
     linux   → linux-x86_64
```

三端渠道清单仍彼此独立（各有一份 `latest.json`），但版本号由同一 tag / 同一
`Cargo.toml` version 对齐。

---

## 常用脚本速查

| 命令 | 用途 |
|------|------|
| `bun run build:win` / `build:mac` / `build:linux` | 打当前平台安装包 |
| `... --config tauri.updater.conf.json --config tauri.channel.<p>.conf.json` | 正式 OTA 构建 |
| `bun run make:latest --host modelscope --channel <p> --collect` | 生成该渠道清单并收集产物 |
| `bun run upload:modelscope -- --channel <p>` | 上传到对应渠道 |
| `bun run upload:modelscope -- --channel <p> --merge-remote` | 同渠道同版本合并远端缺失键 |
| `bun run bump <version>` | 统一改版本号 |

---

## 上传脚本参数

`scripts/upload-modelscope-release.py`：

| 参数 | 默认值 | 说明 |
|------|--------|------|
| `--repo` | `flowy2025/flowyaipc` | ModelScope 模型仓库 |
| `--prefix` | `allo` | 仓库内路径前缀 |
| `--channel` | 从清单推断 | `windows` \| `macos` \| `linux` |
| `--channel-root` | `channels` | 清单目录；UniBuddy 使用 `unibuddy_channels` |
| `--dist-dir` | （必填） | 含 `latest.json` 与签名产物的目录 |
| `--merge-remote` | — | 仅合并同渠道、同版本的缺失平台键 |
| `--dry-run` | — | 预检，不上传 |

---

## CI 发版

工作流：`.github/workflows/release-modelscope.yml`。

| tag | 触发 | 发布平台键 |
|------|------|-----------|
| `v1.0.6` | Windows + macOS + Linux 三 job 并行 | `windows-x86_64`、`windows-aarch64`、`darwin-aarch64`、`darwin-x86_64`、`linux-x86_64`、`linux-aarch64` |
| `unibuddy-v1.0.6` | 复用相同三平台 job；发布 `unibuddy_channels`，跳过 GitHub Release | 同上 |

tag 必须是 `vX.Y.Z` 或 `unibuddy-vX.Y.Z`（均无平台后缀），且版本与**该 tag
指向 commit** 的 `Cargo.toml` `[workspace.package].version` 一致。

也可在 Actions 里 `workflow_dispatch`，填对应产品的完整 tag 重跑。

```bash
bun run bump 1.0.6
git add Cargo.toml Cargo.lock package.json ui/package.json
git commit -m "chore(release): v1.0.6"
git push origin HEAD
git tag v1.0.6
git push origin v1.0.6
```

说明：

- Windows：`windows-latest` 打 `x64`，`windows-11-arm` 打 `arm64`（原生，不再交叉）。
- SPA：`build-ui` job 在 `ubuntu-24.04`（~16GB）上构建 `ui/dist` 并上传为
  `ui-dist` artifact。Windows / macOS / Linux 构建都下载这份产物，并叠加
  `tauri.ci-skip-ui.conf.json`，不再在各平台 runner 上重跑 Vite。macOS
  runner 只有 ~7GB，Vite 在那里会 JS heap OOM（SIGABRT / exit 134）。
- macOS：两个 `macos-15` job 并行——arm 原生编 Apple Silicon，另一个交叉编
  Intel（`x86_64-apple-darwin`）；两边结束后在第三个 `macos-15` job 上 `lipo`
  成 universal（一份产物写入 `darwin-aarch64` 与 `darwin-x86_64`）。不要用
  `macos-15-intel`：池子稀缺，v1.2.7 上排队把墙钟拖到 2h+。先下载 `ui-dist`，
  再叠加 `tauri.ci-skip-ui.conf.json` 让 beforeBuildCommand 不再重跑 Vite。
  Intel 切片不链接 Silero/ort，robot VAD 回退 energy。
- Linux：当前 CI 只打 `linux-x86_64`。

语音伴侣与 Windows VC++ 运行库也必须由 skip-UI 构建准备并纳入安装包，
不能因已下载模型就认为安装包包含 daemon。分享/上传前的包门禁命令及验证边界见
[Windows 语音伴侣打包](docs/contributing/building-and-packaging.zh.md#windows-语音伴侣打包)。

Secrets：`TAURI_SIGNING_PRIVATE_KEY`、`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`（可选）、
`MODELSCOPE_TOKEN`（推荐放在 `modelscope-alpha` environment）。

---

## OTA 测试说明

| 场景 | 做法 |
|------|------|
| 开发模式测检查更新 | `bun run dev`（默认读 windows endpoint；完整测需正式包） |
| 测完整安装流程 | 安装带 channel overlay 的旧版包，再发更高版本到该渠道 |
| 旧 alpha 客户端 | 不会收到新渠道更新，需重装 |

客户端正式 endpoint 由 channel overlay 写入，例如 Windows：

```text
.../FilePath=allo/channels/windows/latest.json
```

---

## 故障排查

| 现象 | 处理 |
|------|------|
| `MODELSCOPE_TOKEN not set` | 配置 `.env.modelscope` 或导出环境变量 |
| `--channel 必须是 windows\|macos\|linux` | 不要再传 `alpha` |
| `no updater artifacts found` | 确认用了 updater + channel 两份 `--config`，并 `make:latest --collect` |
| 客户端检查更新失败 | 确认安装包 endpoint 指向正确渠道；公钥匹配 |
| PowerShell 内联 JSON 报错 | 改用配置文件路径 |

---

## 相关文件

| 路径 | 说明 |
|------|------|
| `apps/desktop/tauri.conf.json` | 生产配置（默认 windows endpoint + pubkey） |
| `apps/desktop/tauri.channel.*.conf.json` | 平台专属 updater endpoint |
| `apps/desktop/tauri.updater.conf.json` | 启用 `createUpdaterArtifacts` |
| `apps/desktop/updater/latest.{platform}.json` | 本机维护的分渠道清单 |
| `scripts/make-latest-json.mjs` | 生成分渠道 `latest.json` |
| `scripts/upload-modelscope-release.py` | ModelScope 上传 |
| `scripts/verify-modelscope-release.py` | 发布后校验 |

更详细的 updater 机制说明见 `apps/desktop/updater/README.zh-CN.md`（以本文为准）。

## PeladnClaw 独立渠道

本节在原有 Flowy / UniBuddy 流程上新增 Peladn Claw。渠道标识为
`Peladn`，界面名称为 `Peladn Claw`，构建模式和 tag 前缀使用 `peladnclaw`。

| 配置项 | 值 |
| --- | --- |
| 本地打包命令 | `bun run build:peladnclaw` |
| 本地开发启动 | `bun run dev:peladnclaw`（allo 的 Tauri + React 桌面版） |
| UI 模式 | `peladnclaw`（`ui/.env.peladnclaw`） |
| Tauri 产品配置 | `apps/desktop/tauri.peladnclaw.conf.json` |
| 平台更新覆盖配置 | `apps/desktop/tauri.channel.peladnclaw.{windows,macos,linux}.conf.json` |
| 应用标识 | `com.peladn.claw` |
| 程序名 / 发布产品名 | `PeladnClaw` |
| 云服务渠道 | `NOMIFUN_PRODUCT_CHANNEL=Peladn`（桌面启动时注入） |
| 更新清单目录 | `allo/PeladnClaw_channels/{platform}/latest.json` |
| tag | `peladnclaw-vX.Y.Z`，版本须与根 Cargo workspace 一致 |

推送上述 tag 会复用 `.github/workflows/release-modelscope.yml` 的三平台构建和
ModelScope 双源发布。沿用现有签名及上传密钥，不新增签名身份。该 profile 跳过
GitHub Release 发布，客户端只查询两个 ModelScope 源的 PeladnClaw 独立清单，
不回落到 Flowy、UniBuddy 或 GitHub 的共享 latest。安装包仍放在
`allo/{platform}/v{version}/`，通过 `PeladnClaw_*` 文件名隔离。

本地手动生成清单示例（先完成对应平台的 updater 构建）：

```bash
bun run make:latest --host modelscope --channel windows \
  --product PeladnClaw --channel-root PeladnClaw_channels --collect
```

手动 updater 构建除基础 `tauri.conf.json` 外，须同时叠加
`tauri.peladnclaw.conf.json`、`tauri.updater.conf.json`、对应平台的
`tauri.channel.peladnclaw.<platform>.conf.json`；如果已经构建渠道 SPA，再叠加
`tauri.ci-skip-ui.conf.json`，避免被默认 UI 覆盖。
上传、远端验证和回滚命令都须带 `--channel-root PeladnClaw_channels`，其他参数
和“先产物、后指针”的双源发布顺序与上文一致。签名公钥验证和每平台安装验证
仍是发版前置要求。此接入只增加渠道配置，不会自动触发发布。
