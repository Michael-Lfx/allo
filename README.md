# Flowy PA · 团队开工入口

> **#881 前端复刻**　按[目录迁移计划](docs/ROME-REBUILD.md)和[逐文件清单](docs/ROME-REBUILD.tsv)执行。包依赖一次性迁移，源码按目录批量复制，逐文件修改，按功能验收。仅复刻展示与本地交互，PA 业务缺口只登记。

`main-latest` 的仓库根就是产品根。当前只包含协作资料、接口样本、许可证和 Git 工程规范，尚未移植产品代码。目录与命令均从仓库根计算。旧产品保留在 [main 基线](https://github.com/Michael-Lfx/allo/tree/1ba408ef24eece039cd5552c64713558aa78b231)，旧版文档可按[清理前提交](https://github.com/Michael-Lfx/allo/tree/6f0f5d759a30112bb6dd06375dbff6706003d161/flowy-pa)查阅。

**先读 [AGENTS.md](AGENTS.md)，按 [任务书](docs/WORK-ORDERS.md) 认领，再从 [TDD 矩阵](docs/TDD.md) 选择第一个失败用例。** 每项指定实现者，认领时写明验收人；普通 PR 可由作者自签（见 [贡献规范](CONTRIBUTING.md)），专项验收另由非作者承担。任务号用于分工，允许多人分席，一次合入可包含多个相关任务。

## 现在有哪些文件

| 路径 | 用途 |
|---|---|
| [AGENTS.md](AGENTS.md)、[贡献规范](CONTRIBUTING.md) | 开工、修改范围与提交规则 |
| [docs/](docs/) | 任务书、契约与样本、TDD、能力边界和旧代码来源索引 |
| [flowy_apps/AGENTS.md](flowy_apps/AGENTS.md) | 内置应用开发边界 |
| [.githooks/](.githooks/) 和 [scripts/](scripts/) | Git 署名和推送差异检查 |
| [LICENSE](LICENSE)、[NOTICE](NOTICE)、[安全说明](SECURITY.md) | 授权、归属与数据保护 |

`desktop/`、`frontend/`、`crates/` 和晨报目录等到相应开发任务获准、存在真实文件时再创建。没有旧目录或旧构建输出也必须能检出、阅读和核验本分支。

## 两人接线入口

先读 [桌面 IPC v1](docs/IPC-CONTRACT.md)、[应用 RPC 边界](docs/RPC-CONTRACT.md)，用 [00A 与 P1 样本](docs/contract-v1.examples.json)分别准备生产者和消费者验证。下表的职责由两人兼任。后端负责 Rust、Tauri、Cargo 锁、共享 CI 和桌面装配。前端负责 React、Bun 工作区与锁、desktop-bridge、assistant-api 和解码测试。接口文档每次由一方编辑，另一方确认。交叉复核不能由作者给自己的改动签收，跨端整体验收另由未参与实现的审查者复验。

## 第一批怎么分

| 顺序 | 认领人 | 先交什么 | 依赖与复验 |
|---|---|---|---|
| 00 | 集成负责人 | 分支规则、产品边界、构建与 CI 触发范围 | 先确认目标分支保护。B1 用只改新宿主的反例排除旧产物假通过 |
| 00A | 连接负责人牵头，PA、桌面、React 和非作者会签 | 账号、模型能力、异常状态、用量的来源及脱敏成功和失败样本 | 依赖 00。按 [接口裁决](docs/PROVIDER.md) 和 PV01 评审，U0 复用这份约定 |
| 01 | Rust PA 与连接两位负责人 | 前者负责 Harness，后者负责 Client、账号和基础能力 | 00A 通过后与 02、03 并行。先验无 GPUI 依赖及切号错序 |
| 02 | 桌面负责人 | Tauri 安装入口、登录门、托盘、单实例和 IPC | Cargo 由后端、Bun 由前端单写，核 W01/02/06、DB01 子项 |
| 03 | React 负责人 | 登录与只读状态、组件来源和交互 | 依 00A 样本接线。与 01、02 一起验 PV01–04 和 W09 来源 |
| 独立验收 | 未参与对应实现的人 | 先冻结输入、预期与故障时点，收集首次失败 | 从 00 开始。按 B7 区分分阶段子项与完整通过，未运行如实标记 |

在团队现有任务记录中按下列格式认领，不必让每人同时修改这份表。实现授权前只做分工。多人可并行读源、核对许可和准备验收题，不能自行约定不同的接口。

```text
任务号 / 负责人 / 验收人（普通 PR 可作者自签，专项须非作者） / 基线 SHA / 分支与工作树
唯一写入路径 / 只读依赖 / 前置交付物 / 首个失败用例 ID / 构建时段
```

## 协作分支

获准开发后，先在仓库根目录同步目标。以下示例供认领 03 的同事使用，其他任务换用独立名称和路径。提交前核实上游与 PR 目标，禁止把新端变更直接推到任一主线。

```sh
git fetch origin main-latest
git worktree add --no-track -b feat/pa-03-login ../allo-pa-03 origin/main-latest
cd ../allo-pa-03
git status --short --branch
```

功能分支的 PR 目标为 **main-latest**。检查、审批与合入按 [协作规范](docs/TEAM.md) 执行。只有完成前置保护核查后才能开始产品合入。本次文档发布不代表 CI 已配置。

## 第一次产品验收

P0 从正式安装入口登录、重挂、登出及重启。P1 用两份同名但内容不同的合成资料连续交办两件事，主聊可继续问答和查进度，只改 B，A 独立交付。从各自原委托打开文件，核对正文、版本和原件，重开不重复提交。受控、真实模型和桌面证据分开。详细门槛以 B1–B9 为准。

| 需要判断的问题 | 以哪份文档为准 |
|---|---|
| 哪些旧库只读参考，哪些能力提取 | [包裁决](docs/CRATES.md) · [依赖快照](docs/DEPENDENCIES.md) |
| 上游页面如何去掉第三方登录和模型选择 | [逐文件清单](docs/PROVIDER-INVENTORY.md) · [公开数据](docs/PROVIDER.md) |
| 上传、资料库、对话指定目录、联网与主动服务 | [能力边界](docs/CAPABILITIES.md) · [内置应用指南](flowy_apps/AGENTS.md) |
| 个人积分、Token、跨账号统计 | [用量中心](docs/USAGE-CENTER.md) |

上游清单的行号基于 Rome `d3451761`。已复核 `7b03f5ff`，直接命中的 28 条路径相同，任务入口移至聊天菜单。验收按用户能否进入任务、看到待处理提醒并返回原委托判断，不锁定按钮位置。引用上游时保留来源和许可，产品使用 Flowy 命名。
