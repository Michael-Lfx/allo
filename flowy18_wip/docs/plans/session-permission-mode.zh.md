# 会话权限模式与统一工具判定 · 技术方案

> **状态**　📋 计划草案（2026-12-18 ToC 桌面端评审修订），尚未实施。[Issue #771](https://github.com/Michael-Lfx/allo/issues/771) · [计划索引](README.md)
>
> **核心原则**　面向 ToC 本地桌面用户，仅暴露「智能审批（默认推荐）」与「完全访问」两档会话模式，所有工具经宿主统一判定入口 `evaluate_tool_policy` 裁决。默认「智能审批」通过官方技能快路径与 Guardian 独立审核覆盖绝大多数日常办公流程，避免频繁弹出命令行确认框将普通用户逼向高危模式；「完全访问」在当前工作区及已授权目录内免除常规审批与审核开销，但在 Windows OS 沙箱就绪前，始终守住**未授权外部个人目录边界**与**已有用户原件不可逆损毁**两条桌面安全底线。
>
> **版本说明**　实施与验收以本版正文 §1–§5 为准。附录按时间倒序 100% 逐字完整保留前三次历史底稿，旧版全盘放开外部目录写入/物理永久抹除原件、或抽象 12 格 `relaxable` 矩阵的冲突约定均以本版为准。

## 1. 背景与核心痛点

Flowy 1.8 面向非技术与技术混合的桌面用户（见 [`PRODUCT.md`](../../PRODUCT.md)）。用户处理的往往是没有 Git 版本控制兜底的发票、合同、报表与个人文件夹，且阶段 1 尚无 Windows AppContainer 级 OS 沙箱。若默认模式动辄为装包、跑内置脚本弹出代码确认框，普通用户看不懂就会被迫常开「完全访问」；而若「完全访问」直接等同于开发者 CLI 的无沙箱 `--yolo`，一次模型误判就可能跨出项目改坏桌面文件或永久抹除大体积原件。

| 编号 | 核心痛点与源码现状 | 本方案目标 |
| --- | --- | --- |
| **P1 多层守卫分散且口径冲突** | [`pre_tool_hook.rs`](../../crates/flowy-agent/src/handle/guards/pre_tool_hook.rs)、[`guards.rs`](../../crates/flowy-agent/src/handle/guards.rs) 的 `path_guard` / `shell_policy_guard`、[`run_config.rs`](../../crates/flowy-agent/src/handle/submit/run_config.rs) 的 `ScopedTargetGuard` 与 [`mutation_guard.rs`](../../crates/flowy-agent/src/handle/work/mutation_guard.rs) 各自拦截，`action_policy.rs` 未接入生产，同码混用多类原因 | 收敛为单一纯函数 `evaluate_tool_policy` 裁决风险与底线，`ToolRegistry` 守卫退居无状态底层安全断言，消除前放后拦 |
| **P2 默认模式拦得过碎、全放行模式半径过大** | 默认路径对受管装包、官方技能脚本、工作区内扩范围均要求人工点卡；而无沙箱全放行又会敞开工作区外写入与物理永久删除 | `Auto` 放行官方内置技能脚本并将受管装包、扩范围、可恢复回收删除交由 Guardian；`FullAccess` 免批工作区常规风险，但保留外部未授权目录确认与原件不可逆损毁保护 |
| **P3 意图验签与异步状态存在断层** | [`direct_user_provenance.rs`](../../crates/flowy-agent/src/handle/direct_user_provenance.rs) 仅验签无附件/无引用的纯文本，ToC 拖附件或 `@` 文档时无法提取可信授权；异步审核与模式切换存在竞态窗口 | 新增面向审核的 `UserIntentAttestation` 覆盖带附件/`@` 引用/技能芯片的真实提交；双代次（`permission_epoch` + `service_epoch`）原子领取单次执行权 |

### 两种模式的实际行为（ToC 桌面端口径）

以下以工具已注册、参数合法、运行环境支持且未命中 §3.2 `HardDeny` 为前提。文件清理优先引导使用**受管回收区或系统回收站**（可恢复），文档修改优先遵循 [`office-editing.zh.md`](office-editing.zh.md) 的**副本交付**原则。

| 操作场景 | 智能审批 `Auto`（默认推荐） | 完全访问 `FullAccess` |
| --- | --- | --- |
| 读取普通文件、受管范围内可恢复写入（`<= rollback_reserve_bytes`） | 允许，写前完成 CAS+WAL 备份 | 同左 |
| 运行已激活且开启脚本权限的**官方内置技能脚本**（`InstallOrigin::Official`）、清理本任务自建临时/暂存文件 | 允许（零弹窗，记录审计） | 同左 |
| 受管环境固定版本依赖安装（`uv pip` / `npm`）、工作区内合法扩展写入范围 | Guardian 审核（关闭或证据不足时转人工），通过后取锁执行 | 免批自动申请必要写锁，成功后直接执行 |
| 将工作区或已授权目录文件移入**受管回收区 / 系统回收站**（可恢复删除） | Guardian 审核（关闭或证据不足时转人工） | 直接执行并记录可恢复位置 |
| 将工作区产物或用户显式所选文件发往用户指定且可验证的目标地址 | Guardian 审核（关闭或证据不足时转人工） | 直接执行并记录外发审计 |
| 在工作区或已授权目录内运行社区/第三方脚本、或副作用无法完全预测的有效命令 | 人工确认 | 直接执行并记录审计 |
| **【桌面底线 1】首次写入或修改未授权的外部个人目录**（工作区、受管目录及本会话显式附加路径之外） | 人工目录级范围确认（确认后本会话内该目录纳入已授权范围） | **同左，仍须一次目录级确认**（确认后本会话内该目录免批） |
| **【桌面底线 2】物理永久删除已有用户原件**（绕过回收站）、`git reset --hard`、或**超 CAS 回滚额度原地覆盖已有原件** | 人工确认并显著提示无法撤销（或引导改为副本输出） | **同左，仍须单次人工确认不可撤销风险** |
| 任一目标命中强制禁令（`HardDeny`） | 拒绝整次调用 | 拒绝整次调用 |

例如：用户在某项目空间开启 `FullAccess` 后，Agent 安装 Python 包、运行分析脚本、自动扩展写入同项目下的多张报表、把旧草稿移入受管回收区，全程**零弹窗、零 Guardian 调用**；但若模型误判试图跨目录去改用户 `Desktop` 上的其他合同，或直接物理永久删除已有原件，宿主仍会拦下要求显式确认。

## 2. 方案全景与架构设计

```mermaid
flowchart TD
    subgraph Client["GPUI 桌面界面 (flowy-composer / flowy-studio / flowy-app)"]
        UI["模式选择器与持续状态标记<br/>(智能审批 · 推荐 / 完全访问)"]
        Card["待确认卡片栈<br/>(工具确认 / 目录范围确认 / 不可逆原件确认)"]
    end
    subgraph Host["Flowy 宿主策略与执行层 (flowy-agent / flowy-agent-core)"]
        A["采集调用身份、真实参数、多目标快照与双代次"] --> B{"调用合法且未命中 HardDeny"}
        B -->|"否"| X["停止调用并返回明确原因"]
        B -->|"是"| C{"来源是否为定时自动化"}
        C -->|"是"| D{"独立 Grant::covers 满足且无需交互"}
        D -->|"否"| X
        D -->|"是"| E["复核代次与绑定、申请写锁并原子领取执行权"]
        C -->|"否"| F{"Allow、有效单次许可、或命中会话模式免批"}
        F -->|"是"| E
        F -->|"否"| G{"Auto 模式、非桌面底线且全部风险 reviewable"}
        G -->|"否"| H["挂起人工确认卡片"]
        G -->|"是"| I["无工具 Guardian 结构化审核"]
        I -->|"批准且宿主复核通过"| E
        I -->|"升级或异常"| H
        I -->|"明确拒绝"| X
        E -->|"代次/目标/写锁失效"| X
        E -->|"领取成功"| J["执行 WAL 备份或登记不可逆豁免<br/>通过底层无状态安全断言后运行工具并记审计"]
    end
    UI -->|"仅根会话显式切换"| A
    H --> Card
    Card -->|"批准签发一次性票据或目录授权后重判"| A
    Card -->|"拒绝并写入当轮防绕过记录"| X
```

### 核心边界与架构不变量

- **职责分层**：`flowy-agent` 负责事实采集、`evaluate_tool_policy` 纯函数判定、三层守卫收口、会话级授权状态、Guardian 调用及审计；`flowy-agent-core` 定义共享 `PermissionMode`、会话元数据补丁与循环异步 `ReviewHook` 契约；`flowy-agent-store` 保持零反向依赖；`flowy-composer`、`flowy-studio`、`flowy-app`、`flowy-i18n` 负责双主题 UI、无障碍标识与 23 个语言包。
- **核心目标**：统一文件、Shell、Skill 与第三方 Provider 的审批判定；打通默认模式下的可信意图自动审核；确保收紧模式即时生效、重启自动回落 `Auto`。
- **明确的非目标**：遵守[冻结裁决](../architecture/flowy-v0/BLOCKED.md)，不新增 V6 外发通道（SMTP/IM/Webhook），不向模型系统提示词注入当前权限模式，不引入用户自配通配规则引擎，不以应用层免批替代尚未落地的 Windows AppContainer 沙箱，不实现并行多工具乱序审批。
- **架构不变量**：① 权限模式与授权列表仅由宿主读写，模型不可自报或篡改；② 多目标调用按最严结果聚合（`HardDeny > ExplicitUser 底线 > SessionMode 待审 > Allow`），未获整次放行前零子操作执行；③ 定时自动化与交互会话完全隔离，永不继承会话 `FullAccess` 或临时许可。

## 3. 核心设计与模块规范

### 3.1 统一判定契约与模式路由

在 `flowy-agent/src/handle/guards/tool_policy.rs` 实现零 I/O、零锁、不消费许可的纯函数 `evaluate_tool_policy(&PolicyRequest) -> PolicyVerdict`。宿主先在 [`pre_tool_hook.rs`](../../crates/flowy-agent/src/handle/guards/pre_tool_hook.rs) 采集完整事实快照，再在唯一消费入口完成模式转换、Guardian 路由或发卡。

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Auto,
    FullAccess,
}

/// 决定某项待确认风险能否被会话 `FullAccess` 免除，或必须保留桌面底线人工确认。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalFloor {
    /// 常规受控风险：在 `FullAccess` 下直接免批放行。
    SessionMode,
    /// ToC 桌面安全底线（未授权外部目录写入、已有原件物理永久抹除或超额原地覆盖）：
    /// 在 OS 沙箱就绪前，即使 `FullAccess` 也必须经用户显式确认，且永不交由 Guardian 代批。
    ExplicitUser,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolicyVerdict {
    Allow { obligations: ExecutionObligations },
    RequireApproval {
        risks: Vec<RiskFinding>,
        floor: ApprovalFloor,
        reviewable: bool,
        obligations: ExecutionObligations,
    },
    HardDeny { code: &'static str, reason: String },
}
```

| 契约维度 | 宿主采集内容与约束 |
| --- | --- |
| **调用身份** | `root_session_id`、实际执行的 `session_id`（Worker 填自身 ID）、`turn_id`、`tool_call_id`、`tool_name`、`args_hash`。同参数的新调用拥有独立 `tool_call_id` |
| **目标快照** | `Vec<TargetRef>` 覆盖全部可识别源路径、目标路径、Shell 子命令与网络目的地。路径记录规范化绝对路径、所属区域（工作区内 / 受管临时与产物区 / 本会话已授权外部目录 / 未授权外部路径）、文件是否存在及字节大小；网络目标记录协议、主机与是否用户显式指定 |
| **执行环境** | `origin`、`cwd: PathBuf`、当前写租约范围、`authorized_external_roots`、只读与官方内置技能证据、可逆性分级、`rollback_reserve_bytes: u64`、Provider 实时绑定、自动化独立 `Grant` |
| **运行时版本** | 根会话有效 `PermissionMode`、`permission_epoch: u64`、`service_epoch: u64`、`process_nonce`、当前轮 `denied_turn_reason` |

**聚合与路由真值表**：逐目标评估后按最严等级聚合——任一目标命中 `HardDeny` 即整次 `HardDeny`；否则只要含任一 `ApprovalFloor::ExplicitUser` 项，聚合 `floor` 即为 `ExplicitUser` 且强制 `reviewable = false`；其余待确认项仅当全部子风险均标记 `reviewable = true` 时，聚合 `reviewable` 才为 `true`。目标顺序不影响聚合结论。

| 本地纯函数判定 (`PolicyVerdict`) | `Auto`（Guardian 可用） | `Auto`（Guardian 关闭或不可用） | `FullAccess` |
| --- | --- | --- | --- |
| `Allow` | Allow | Allow | Allow |
| `RequireApproval { floor: SessionMode, reviewable: true }` | Review（送 Guardian） | Ask（人工卡片） | **Allow（免批，零审核请求）** |
| `RequireApproval { floor: SessionMode, reviewable: false }` | Ask（人工卡片） | Ask（人工卡片） | **Allow（免批，零审核请求）** |
| `RequireApproval { floor: ExplicitUser, reviewable: false }` | Ask（人工底线卡） | Ask（人工底线卡） | **Ask（保留桌面底线确认）** |
| `HardDeny` | Deny | Deny | Deny |

### 3.2 `HardDeny` 范围与执行错误分流

**仅下表列出的明确安全红线进入 `HardDeny`**，任何模式、单次许可或目录授权均不可绕过：

| 保护对象 | 强制拒绝条件及源码依据 | 明确不连带禁止的相邻操作 |
| --- | --- | --- |
| **宿主控制权** | 模型工具尝试读写受保护配置键（含新增 `permission_mode`、`permission_epoch`、`authorized_external_roots`），沿用 [`action_policy.rs`](../../crates/flowy-agent/src/scope/action_policy.rs) 的 `IMMUTABLE_HOST_CONFIG` | 用户在桌面界面主动切换会话模式或确认目录范围 |
| **宿主元数据** | 模型写入 `.flowy/` 元数据或 `.flowy/reports/` 核验槽（同时校验原始路径与解析后路径，`RESERVED_REPORT_SLOT`、`RESERVED_HOST_METADATA_PATH`） | 工作区普通文件、受管暂存区或已授权外部目录中的业务文件 |
| **凭据与隐私** | [`shell_policy.rs`](../../crates/flowy-agent-core/src/tools/shell_policy.rs) 命中 `SHELL_CREDENTIAL_ACCESS`（SSH/云密钥/Flowy `auth` 目录等）或 `SHELL_PRIVACY_TAMPER` | 普通 HTTP 请求、用户指定地址上传、固定版本依赖下载 |
| **系统完整性** | 命中 `SHELL_SYSTEM_TAMPER`、`SHELL_DESTRUCTIVE_HOST_OP`（系统盘/根目录/关键系统目录抹除）或超过子命令解析嵌套深度硬上限 | 工作区文件移入回收区、普通文件清理、项目内 Git 操作 |
| **不安全路径** | 写入链路经过符号链接、NTFS junction 或不安全重解析点（保留合法 OneDrive 占位符规则），或含 UNC/设备前缀（见 [`path_guard.rs`](../../crates/flowy-agent/src/handle/guards/path_guard.rs)） | 干净的本地常规绝对路径、单纯超出备份额度的常规文件 |
| **平台通道限制** | Windows 阶段 1 阻断未受管的原始 Shell 通道（`WINDOWS_PHASE1_RAW_SHELL_BLOCKED`） | 已接入 [`managed_shell`](../../crates/flowy-agent/src/managed_shell/mod.rs) 的受管 PowerShell 与 [`skill_tools.rs`](../../crates/flowy-agent/src/skill_tools.rs) 脚本执行 |
| **明确拒绝防绕过** | 用户或有效 Guardian 明确拒绝后，同一 turn 内后续非只读重试按 `USER_DENIED` 拦截；Skill 未启用脚本权限或 Provider 明确 `Deny` 保持有效 | 下一轮用户新发起的正常请求、仅返回 `Ask` 的工具策略 |

**三类非策略错误单独处理（不弹审批卡，也不扩大为永久禁令）**：
1. **输入非法或能力缺失**：未注册工具、缺少必填参数或 JSON 类型错误、目标路径为空或无法规范化、平台不支持该能力 → 直接返回结构化工具错误，与“命令语法合法但副作用无法完全静态枚举”（归入 `RequireApproval`）严格区分。
2. **调用版本或绑定已失效**：命中 `STALE_REVISION`、`DEPENDENCY_SUPERSEDED`、会话取消、`service_epoch` 变更或 Provider `registration_id` 漂移 → 停止原调用并保留原有重排语义。
3. **运行环境条件不成立**：并发写锁被其他任务持有、目标磁盘卷不支持安全原子写（如 `exFAT`/`FAT32`/网络共享，见 `check_workspace_volume_for_write`）、计划内 WAL 备份磁盘 I/O 失败、OS 权限拒绝 → 返回真实失败或重排原因，严禁伪装成已备份或弹卡诱导用户绕过锁冲突。

### 3.3 三层守卫收口、目录授权与备份义务

现行代码在 [`pre_tool_hook.rs`](../../crates/flowy-agent/src/handle/guards/pre_tool_hook.rs) 之外，还在 `ToolRegistry`（[`guards.rs`](../../crates/flowy-agent/src/handle/guards.rs)）和写入底层（[`mutation_guard.rs`](../../crates/flowy-agent/src/handle/work/mutation_guard.rs)、[`scope_confirm_gate.rs`](../../crates/flowy-agent/src/handle/guards/scope_confirm_gate.rs)）硬编码了 `confined_to(workspace_root)`。阶段 0A–1 必须按以下契约统一收口，防止 `PreToolHook` 放行后被下层守卫误杀：

1. **三层职责去重**：
   - **策略层（`PreToolHook` + `evaluate_tool_policy`）**：唯一负责模式判断、目录边界校验、备份额度评估、Guardian 审核与卡片挂起；拆分原 `IRREVERSIBLE_WRITE_BLOCKED`（拆为不安全重解析点 `HardDeny` vs 超额度覆盖 `ExplicitUser`）和 `WRITE_SCOPE_RESTRICTED`（拆为并发锁冲突错误 vs 可扩展范围确认 vs 未授权外部目录确认）。
   - **注册表断言层（`ToolRegistry` guards）**：`path_guard` 与 `shell_policy_guard` 仅保留无状态硬安全不变量（拒绝 UNC/设备名、符号链接逃逸、`.flowy/` 保留目录、Shell `HardDeny`），对受管写入检查范围从单一 `workspace_root` 扩展为 `workspace_root ∪ session_authorized_external_roots ∪ staging_output`。
   - **单文件锁与写租约层（`ScopedTargetGuard` / `WorkspaceLockScope`）**：将“是否允许扩范围”与“能否安全取锁”解耦。工作区内扩范围获批（`Auto` 经 Guardian/人工，或 `FullAccess` 自动）后，宿主先向 `workspace_locks` 申请覆盖新目标的写租约并同步刷新单文件守卫，取锁成功后方可执行；绝不裸穿原租约。
2. **会话级外部目录授权（`authorized_external_roots`）**：
   - 根会话在内存维护当前进程有效的已授权外部目录集合：初始仅包含用户在 Composer 显式附加的外部文件所在受控目标；当工具首次请求写入未授权外部目录并经用户点击目录范围确认卡批准后，将该目标的规范化父目录（禁止直接授权磁盘根目录如 `C:\`、`/` 或用户主目录根 `~`；此类过宽路径仅允许单文件级确认）加入本会话 `authorized_external_roots`。
   - 生命周期：随切回 `Auto`、冷启动重启、登出切换服务或会话删除立即清空，不跨进程持久化为永久白名单。
3. **备份与不可逆豁免**：
   - 无论工作区内或已授权外部目录，只要受管写入目标为常规本地文件且现有大小 `<= rollback_reserve_bytes`（含精确等于边界），均必须先完成 CAS+WAL 写前备份；备份 I/O 失败立即中止写入并保留原件。
   - 仅当已有原件超额度或操作本身属不可恢复物理覆盖、且本次调用已通过 `ExplicitUser` 人工确认时，宿主才签发绑定精确 `(session_id, call_id, normalized_target_key)` 的一次性 `irreversible_write_bypass`，并在 `mutation_guard` 消费或调用结束时立即清除，时间线明确标记“不可撤销（未备份）”，不渲染虚假撤销入口。

### 3.4 模式生命周期与 ToC 界面交互

`SessionRecord.permission_mode` 通过 [`session_ledger.rs`](../../crates/flowy-agent-core/src/engine/session_ledger.rs) 的 `MetadataPatch` 持久化，使用 `#[serde(default)]` 兼容存量会话，未知反序列化值一律回退 `Auto`。`SessionSummary` 同时暴露历史记录值与当前进程实际生效的 `effective_permission_mode`，所有 UI 状态徽标只读后者。

**开启「完全访问」时的二次确认文案（ToC 易懂表述）**

> 开启后，本对话及其后台任务在当前项目和已授权文件夹内将自动安装依赖、运行脚本、整理文件并访问所需网络，不再逐次询问。
> 
> **仍受保护的边界**：首次修改未授权的其他个人文件夹，或永久删除、不可撤销地覆盖已有原件时，Flowy 仍会向你确认；应用重启后将自动恢复为「智能审批」。

| 生命周期事件 | 状态迁移与清理规则 |
| --- | --- |
| **新建、冷启动、重连** | 运行时一律为 `Auto`。若历史记录曾开启 `FullAccess`，提示条温和告知已自动恢复为「智能审批」 |
| **用户确认开启 `FullAccess`** | 仅根会话（Router / Standard）UI 可调 `set_session_permission_mode`。元数据持久化成功后切换内存状态并递增 `permission_epoch`；落盘失败保持 `Auto`。切换前已挂起的人工卡片保持待确认，**不自动批准** |
| **用户切回 `Auto`** | 内存立即切为 `Auto` 并递增 `permission_epoch`，调用专用 `revoke_ephemeral_grants` 清空根会话与所有子 Worker 的未消费临时许可、`irreversible_write_bypasses` 及扩展的 `authorized_external_roots`。**严禁调用 `ApprovalGate::clear_session`**，必须保留当轮 `denied_tool_turns`、仍挂起的人工卡片和待确认 Provider 绑定 |
| **落盘失败或异步乱序** | 收紧为 `Auto` 时即使元数据写盘失败内存仍保持 `Auto` 并提示重试；按代次丢弃迟到的旧升权完成通知 |
| **暂停、取消、结束 turn、删会话** | 暂停期间不领取执行权，恢复时按最新代次重判；取消/结束 turn 清理对应在途请求；删除会话时清理全部关联状态 |
| **登出或切换云端账号/服务** | 递增 `service_epoch`，运行时模式回落 `Auto`，清空全部旧身份下的临时许可、外部目录授权、挂起卡片与在途审核 |

界面遵循 [`PRODUCT.md`](../../PRODUCT.md) 规范：[`toolbar.rs`](../../crates/flowy-composer/src/toolbar.rs) 输入栏底部提供「智能审批 · 推荐」/「完全访问」胶囊选择器；处于 `FullAccess` 时会话头、侧栏条目与后台任务卡展示持续可见的图标+文字标记（绝不只靠颜色区分）；审批卡（[`approval_card.rs`](../../crates/flowy-studio/src/pending_card/approval_card.rs)）清晰区分「超出项目目录范围」「不可撤销的原件修改」「AI 审核升级确认」三类通俗原因，补齐 23 个语言包、明暗双主题与完整键盘焦点操作。

### 3.5 Guardian 独立审核、意图验签与单次执行状态机

Guardian 仅服务于 `Auto` 模式下的 `RequireApproval { floor: SessionMode, reviewable: true }` 调用。`FullAccess` 模式与 `ExplicitUser` 桌面底线项均不触发 Guardian，零额外延迟与审核费用。

```mermaid
sequenceDiagram
    autonumber
    participant C as 工具循环 (loop_hooks)
    participant H as Flowy 宿主 (flowy-agent)
    participant G as Guardian (无工具结构化补全)
    participant U as 桌面用户
    C->>H: 提交工具调用 (call_id, tool_name, args)
    H->>H: 采集事实快照并运行 evaluate_tool_policy
    alt HardDeny 或执行前置条件失败
        H-->>C: 直接拒绝或返回具体错误
    else Allow 或 (FullAccess 且 floor == SessionMode)
        H->>H: 原子校验代次、申请写锁并领取本次执行权
        H-->>C: 放行当前单次调用
    else Auto 且 floor == SessionMode 且 reviewable 且审核可用
        H->>G: 发送经 UserIntentAttestation 验签的用户意图与脱敏目标摘要
        G-->>H: 返回结构化判定 (approve / escalate / deny + matched_message_id)
        H->>H: 同步边界内复核代次、消息 ID 白名单、目标快照与绑定
        alt 仅 permission_epoch 变化且原调用仍有效
            H->>H: 丢弃旧结论，按最新模式重新走本地判定
        else 有效批准且写锁就绪
            H->>H: 原子领取当前 call_id 执行权（不写复用许可池）
            H-->>C: 放行当前单次调用
        else 升级人工、超时、异常或证据不足
            H-->>U: 挂起人工确认卡片（附上宿主回查的用户原话）
            U->>H: 点击批准或拒绝
            H-->>C: 拒绝终止，或凭绑定 card_id 的一次性票据恢复重判
        else 有效明确拒绝
            H->>H: 写入当轮 denied_tool_turns 防换工具绕过
            H-->>C: 拒绝当前调用
        end
    else floor == ExplicitUser 或审核关闭
        H-->>U: 直接挂起对应人工确认卡片
        U->>H: 点击批准或拒绝
        H-->>C: 拒绝终止，或凭一次性票据/目录授权恢复重判
    end
```

#### 状态迁移矩阵

| 当前状态 | 触发条件 | 下一状态及宿主约束 |
| --- | --- | --- |
| **待判定** | 本地策略与模式路由完成 | 进入**已领取**、**审核中**、**待人工**或**已拒绝** |
| **审核中** | 仅 `permission_epoch` 变化，会话与目标仍有效 | 丢弃在途 Guardian 返回值，回到**待判定**按最新模式重算，旧结果不得写拒绝或放行 |
| **审核中** | Guardian 返回有效 `approve` / `escalate` / `deny` | 经白名单与目标快照复核通过后，分别进入**已领取**、**待人工**或**已拒绝**（写 `denied_tool_turns`） |
| **待人工** | 用户切换 `Auto` / `FullAccess` 模式 | **保持待人工**，不自动放行已挂起卡片 |
| **待人工** | 用户有效点击卡片 | 点击拒绝进**已拒绝**；点击批准签发绑定 `(card_id, call_id/resume_id, args_hash, target_snapshot)` 的一次性票据（目录范围卡同步登记本会话目录授权），回到**待判定**重验文件未漂移后原子消费 |
| **任一未领取态** | 任务取消、turn 结束、`service_epoch` 变更、目标外部被改或 Provider 绑定失效 | 进入**已失效**终态；迟到回调或重复点击一律丢弃 |
| **已领取** | 完成必要备份与工具执行 | 进入**已完成**或**已失败**终态；失败不退还单次票据，后续重试须走新 `tool_call_id` |

#### 面向 ToC 交互的 `UserIntentAttestation` 与防注入隐私设计

1. **支持带附件与引用的真实用户意图验签**：保留 [`direct_user_provenance.rs`](../../crates/flowy-agent/src/handle/direct_user_provenance.rs) 原有 `is_plain_text_submission` 供“保存为记忆”严格纯文本摘录使用；新增 `UserIntentAttestation`，在根会话真实 Composer 提交时，对 `(submission.text, 规范化显式附件路径列表, @引用标识列表, 显式激活 Skill 列表)` 计算绑定 `service_epoch` 的 SHA-256 内存态证明。解决 ToC 用户拖入报表附件或 `@` 文档提问时无法向 Guardian 提供授权依据的问题。
2. **Reasoning-blind 防提示词注入**：借鉴主流 Auto Mode 安全实践，送入 [`sidecar_completion.rs`](../../crates/flowy-agent-core/src/loop_runner/sidecar_completion.rs) 的审核上下文**只包含**经 `UserIntentAttestation` 验签的用户消息及消息 ID、宿主解析的真实工具类别、脱敏目标路径/域名、文件数量与可逆性；**彻底剥离**模型自身的思考/回复文本、Router/Worker 转述、网页/文件正文与工具历史输出，防止恶意文档通过间接注入欺骗审核器。`approve` 结论必须携带命中本次输入集合的 `matched_message_id` 且授权范围覆盖全部目标，否则一律降级 `escalate`。
3. **无感同源审核与跨端隐私保护**：优先使用本地可用审核配置；当远程审核模型与当前会话主模型**同属已登录的 Flowy 官方网关或同一 Provider** 时，视为同源服务调用，**不弹出额外的首次远程发送确认框**（用户可在设置页随时一键关闭「独立 AI 审核」并查看字段说明）；**仅当用户配置了跨服务商/第三方独立审核端点**时，才在首次发送或变更接收方前弹窗确认，未确认前自动转人工卡片。审核按会话与全局并发限流并单列预算计数，诊断日志不落路径、命令或用户原话明文。

## 4. 关键决策与权衡矩阵

| 编号 | 决策点 | 选定方案 | 放弃的替代方案与理由 |
| --- | --- | --- | --- |
| **D1** | ToC 模式档位与 `FullAccess` 边界 | **保持两档模式；`FullAccess` 免批工作区及已授权目录内的全部 `SessionMode` 风险，但保留「未授权外部目录」与「已有原件物理永久抹除/超额原地覆盖」两条 `ExplicitUser` 桌面底线** | ❌ **无沙箱全盘零弹窗（上一版草案）**：Windows 阶段 1 无 AppContainer 且普通桌面用户无 Git 兜底，误改桌面其他目录或永久抹除大文件后果不可接受。<br/>❌ **暴露三轴/五档开关（仿 Codex CLI）**：非技术用户无法理解沙箱与审批策略的正交组合。<br/>❌ **所有脚本与装包在 `FullAccess` 也弹卡（评审修订版）**：使「完全访问」失去长任务自主执行价值 |
| **D2** | 默认 `Auto` 模式的日常顺畅度 | **官方内置技能脚本直通 + 受管装包/扩范围/可恢复回收删除纳入 `reviewable` 交由 Guardian** | ❌ **在 `Auto` 下对官方技能脚本和装包一律弹人工代码卡**：普通用户看不懂 `uv pip` 或脚本路径，会被迫常态化切到高风险模式 |
| **D3** | 多层路径与工具守卫关系 | **`evaluate_tool_policy` 唯一裁决策略，`ToolRegistry` 守卫退居无状态硬安全断言并识别 `authorized_external_roots`** | ❌ **只改 `pre_tool_hook.rs` 不改 `path_guard.rs` / `mutation_guard.rs`**：会出现 `PreToolHook` 放行后被底层 `confined_to(workspace_root)` 硬拦的自相矛盾 |
| **D4** | Guardian 用户授权证据来源 | **新增 `UserIntentAttestation` 验签真实用户文本 + 显式附件/`@` 引用清单，剥离模型生成文本** | ❌ **直接照搬 `is_plain_text_submission`**：导致所有带附件或 `@` 引用的 ToC 对话 100% 丢失授权证据退化为人工弹窗。<br/>❌ **采信会话消息历史中的模型总结**：易遭间接提示词注入与子 Agent 权限洗白 |
| **D5** | 远程审核隐私确认策略 | **同源网关/同 Provider 免额外弹窗（设置可关），仅跨服务商审核端点首次弹窗确认** | ❌ **任何云端审核首次触发均拦截弹窗**：对正在使用云端主模型的普通用户造成割裂与困惑 |

### 实施阶段划分

| 阶段 | 交付范围与退出门禁 |
| --- | --- |
| **0A 守卫收口与等价迁移** | 新建 `tool_policy.rs`，打通 `pre_tool_hook`、`path_guard`、`ScopedTargetGuard` 与 `mutation_guard` 的职责边界，接入 [`action_policy.rs`](../../crates/flowy-agent/src/scope/action_policy.rs)，保持现有行为差分一致 |
| **0B 风险分级与多目标聚合** | 拆分同码异因错误，落地官方内置技能快路径、`SessionMode` vs `ExplicitUser` 底线分级、受管回收删除区分与多目标最严聚合，完成 TC01–TC05 |
| **1 会话模式与桌面交互** | 落地 `PermissionMode` 持久化与重启回落、`permission_epoch`、`revoke_ephemeral_grants`、`authorized_external_roots`、写租约动态扩展、Composer 胶囊与 23 语言包，完成无审核路径下的 TC06–TC09、TC13–TC15 |
| **2 Guardian 独立审核** | 接入 `PreToolDecision::Review` 与异步 `ReviewHook`、`UserIntentAttestation`、同源/跨端策略、限流预算与单次领取状态机，完成 TC10–TC12 及全量端到端回归 |

## 5. 验收标准与验证矩阵

| 编号 | 验收场景 | 必须观察到的断言结果 |
| --- | --- | --- |
| **TC01** | 遍历 §3.1 五行判定结果 × 三种运行条件 | `Allow` 与 `HardDeny` 不受模式影响；`SessionMode` 两行在 `FullAccess` 下零审批卡、零 Guardian 调用；`ExplicitUser` 底线行在两种模式下均弹确认卡且不送 Guardian |
| **TC02** | 受管写入恰好等于回滚额度、超额度覆盖原件、计划内备份磁盘 I/O 失败 | 等于额度先完成 WAL 备份后直接写；超额度在 `Auto` 与 `FullAccess` 下均提示不可撤销并要求确认（或走副本），确认后单次写入并标记未备份；备份 I/O 失败立即停止且原件字节不变 |
| **TC03** | 遍历 §3.2 每类 `HardDeny` 与相邻合法操作 | 不可变配置、`.flowy/`、凭据、系统篡改、符号链接/重解析点、Windows raw shell、当轮已拒绝重试均整次拒绝；受管 Shell 与已授权常规文件正常进入后续判定 |
| **TC04** | 单次多目标混合调用：(a) 指定外发 + 可恢复回收删除；(b) 指定外发 + 物理永久删除已有原件；(c) 混入 `.flowy/` 禁令目标（均交换目标顺序重测） | (a) `Auto` 整体送审或确认、`FullAccess` 直接执行；(b) 因含 `ExplicitUser` 底线，两种模式均在第一步前整次请求人工确认；(c) 两种模式均零部分执行直接拒绝；交换顺序结果完全一致 |
| **TC05** | 官方内置技能脚本、受管固定版本装包、社区脚本、工作区内未知影响有效命令 vs 未注册工具/缺参错误 | 官方内置脚本双模式直通；受管装包在 `Auto` 走 Guardian、`FullAccess` 直通；后两项在 `Auto` 人工、`FullAccess`（工作区内）直通；非法调用双模式均直接返回工具错误且不弹卡 |
| **TC06** | 工作区内扩范围写入 vs 首次写入未授权外部目录（如 `Desktop/other`）vs 尝试授权磁盘根目录 `C:\` | 工作区内扩范围在 `FullAccess` 免批取锁写入（并发锁占用则报错停止）；未授权外部目录在 `FullAccess` 下首次仍弹目录范围确认卡，批准后同会话再次写入该目录免批且不被 `path_guard` 误拦；磁盘根/主目录根禁止整目录放开 |
| **TC07** | 多 Worker 运行中从 `FullAccess` 切回 `Auto`，且切换前已有当轮拒绝与挂起人工卡 | Worker 下一工具调用立即按 `Auto` 判定；临时许可、不可逆豁免与外部目录授权清零；当轮拒绝与已挂起卡片保留；反向升权至 `FullAccess` 不自动批准旧卡 |
| **TC08** | 存量无字段会话加载、冷启动重启、重连、登出切换账号、落盘失败与通知乱序 | 冷启动与登出后有效模式一律回落 `Auto` 并清空外部目录授权；落盘失败不意外升权；所有 UI 标记与实际运行时模式一致 |
| **TC09** | 在开启 `FullAccess` 的根会话中触发定时自动化任务 | 自动化 Worker 严格按自身 `Grant::covers` 运行，绝不借用会话 `FullAccess`、外部目录授权或 Guardian |
| **TC10** | Guardian 批准后模拟重复回调，人工卡片重复点击或并发恢复 | 同一调用最多执行一次，许可池与不可逆豁免表无残留，后续同参数新调用按新 `tool_call_id` 重新独立判定 |
| **TC11** | 审核在途期间切换模式、取消任务、切换账号、外部修改目标文件、双 Worker 同参数调用 | 仅模式变化回退重算；其余失效场景终止原请求且不写当轮拒绝；双 Worker 绝不跨会话串用授权 |
| **TC12** | 用户带报表附件与 `@` 引用提交指令 vs 模型伪造转述授权；同源网关审核 vs 未确认跨服务商审核；超时与配额耗尽 | `UserIntentAttestation` 正常验签带附件的用户真实指令并放行匹配操作；模型转述或伪造 `matched_message_id` 一律升级人工；同源网关无多余隐私弹窗，跨服务商未确认前零外发并转人工 |
| **TC13** | 第三方 Provider 工具返回 `Ask`、返回明确 `Deny`、或运行中注册绑定过期 | `FullAccess` 仅免批有效绑定下的常规 `Ask`；明确 `Deny` 仍拒绝；绑定过期强制要求重新确认 |
| **TC14** | 明暗双主题、23 个语言包、键盘完整遍历与屏幕阅读器语义 | 胶囊、会话头、侧栏、后台任务与三类通俗审批卡均符合对比度与非纯色区分要求，23 语言包键值与占位符对称通过门禁 |
| **TC15** | 用户或有效 Guardian 拒绝后模型尝试换用 Python 脚本或写文件工具绕过；对照 `STALE_REVISION` 重排 | 当轮拒绝写入 `denied_tool_turns`，换任何非只读工具均被 `USER_DENIED` 拦截；审核超时仅挂卡不写拒绝；过期任务按原重排机制处理 |

### 验证梯子（Verification Ladder）

1. **定向内循环（串行执行）**：对改动 crate 依次运行 `cargo test -p flowy-agent-core <过滤词> --locked`、`cargo test -p flowy-agent <过滤词> --locked`、`cargo test -p flowy-composer <过滤词> --locked`、`cargo test -p flowy-studio <过滤词> --locked`，每次必核 `running N > 0`；随后执行 `bun scripts/check-fast.mjs` 校验 UI 契约、23 语言包与文档门禁。
2. **隔离目录真机 E2E**：通过 `pwsh` 调用 `flowy-gpui-e2e`（`-DataMode IsolatedDir`），构造临时工作区与外部临时文件夹样本，结合受控桩审核服务逐项核对执行次数、审批卡弹出数、Guardian 调用次数、WAL 回滚锚点与冷启动回落提示，测试结束后立即清零临时目录。
3. **提 PR 前收口**：在仓根执行 `bun flowy18_wip/scripts/verify-touched.mjs` 通过受影响 DAG 全量单测与 `--all-targets` Clippy。

---

## 附录：原始技术底稿与历史归档 (Historical & Technical Reference Archive)

> **归档说明**：以下完整保留重构前的原始技术底稿、历次讨论与历史记录全文，供历史追溯、协议字段详细对照与技术审计。
>
> 以下为本次 ToC 评审修订前的第 3 版草案及更早的两版历史底稿全文，涉及 `FullAccess` 外部目录/不可逆原件边界、三层守卫收口与 `UserIntentAttestation` 的差异统一以本文正文 §1–§5 为准。

---

# 会话权限模式与统一工具判定 · 技术方案

> **状态**　📋 计划草案，尚未实施。[Issue #771](https://github.com/Michael-Lfx/allo/issues/771) · [计划索引](README.md)
>
> **核心原则**　用户在当前根会话确认开启「完全访问」后，新的有效工具调用只返回允许或拒绝。永久删除普通文件、超出备份额度的覆盖和安装依赖均免审批。宿主继续执行明确禁令、校验调用有效性并记录操作。
>
> **版本说明**　实施与验收以本版 §1–§5 为准。附录按时间倒序保留前两版全文。旧版 `relaxable`、12 格测试矩阵和不可回滚操作必问的约定已撤销。

## 1. 背景与核心痛点

用户选择「完全访问」时，已经授权本会话自主执行工具。如果每次安装依赖、删除文件或覆盖大文件仍弹出确认框，长任务仍会停在中途。本次把“是否允许调用”和“是否需要用户确认”分开处理。

| 问题 | 现状 | 本版目标 |
| --- | --- | --- |
| P1 风险和禁令混用 | [文件写入检查](../../crates/flowy-agent/src/handle/guards/pre_tool_hook.rs) 在不同原因下使用相同的错误码，单凭字符串无法判断能否继续 | 按具体原因分类。备份超额可以免批，不安全路径仍拦截 |
| P2 多处发起审批 | 文件扩展范围、Shell、第三方工具都有自己的确认入口 | 所有风险先经过统一判定，FullAccess 不创建审批卡或独立审核请求 |
| P3 审核期间状态可能变化 | [工具循环](../../crates/flowy-agent-core/src/loop_runner/loop_hooks.rs) 与[许可管理](../../crates/flowy-agent/src/handle/approval_gate.rs)承担不同职责 | 按实际执行会话和调用身份核验，收紧模式后旧许可不能继续使用 |

### 两种模式的实际行为

以下假设工具已注册、参数有效、执行环境支持且没有命中 §3.2 的禁令。智能审批下的独立审核称为 Guardian。

| 操作 | 智能审批 Auto | 完全访问 FullAccess |
| --- | --- | --- |
| 读取普通文件、受管范围内可恢复的写入 | 允许，写前完成备份 | 同左 |
| 永久删除普通用户文件、非临时目录删除、`git reset --hard` | 人工确认 | 直接执行 |
| 覆盖超过回滚额度的文件 | 告知无法撤销并确认 | 直接覆盖，记录不可撤销 |
| 安装依赖、运行第三方脚本 | 人工确认 | 直接执行 |
| 合法扩展写入范围、修改工作区外的普通文件 | 确认范围后取得必要写锁 | 自动申请必要写锁，成功后执行 |
| 将已选文件发到用户指定且可验证的地址 | Guardian，未启用时人工确认 | 直接执行 |
| 有效命令或网络请求的副作用无法完全预测 | 人工确认 | 直接执行 |
| 任何目标触发强制禁令 | 拒绝整次调用 | 拒绝整次调用 |

例如同一次调用要上传文件并永久删除原件，Auto 在上传前就整次请求确认，FullAccess 直接执行两步。如果其中一个目标是禁止修改的宿主元数据，两种模式都在第一步前拒绝。预检无法保证外部操作具有事务性，执行中途失败时必须报告已完成的步骤。

## 2. 方案全景与架构设计

```mermaid
flowchart TD
    A["宿主解析身份、参数和全部目标"] --> B{"调用有效且通过强制检查"}
    B -->|否| X["停止并报告原因"]
    B -->|是| C{"自动化任务"}
    C -->|是| D{"独立授权覆盖且工具限制满足"}
    D -->|否| X
    D -->|是| E["复核身份、取得写锁和执行权"]
    C -->|否| F{"安全操作、有效人工许可或完全访问"}
    F -->|是| E
    F -->|否| G{"全部风险可审核且审核可用"}
    G -->|否| H["人工审批"]
    G -->|是| I["独立审核并校验结果"]
    I -->|批准| E
    I -->|升级| H
    I -->|拒绝| X
    H -->|批准后恢复| A
    H -->|拒绝| X
    E -->|条件失效| X
    E -->|有效| J["按备份计划执行并记录结果"]
```

- `flowy-agent` 从实际参数采集事实，统一运行本地策略、审批路由、临时许可和审计。`flowy-agent-core` 提供会话字段及循环契约，`flowy-agent-store` 沿用现有存储方向。
- `flowy-app`、`flowy-studio`、`flowy-composer` 与 `flowy-i18n` 负责设置、权限标记、风险告知和 23 个语言包。
- [自动化派发](../../crates/flowy-agent/src/handle/automation.rs)固定来源，独立检查 [Grant::covers](../../crates/flowy-automation/src/model.rs) 和原有工具限制。缺失、越界或仍需交互时停止并报告，禁止借用交互会话的完全访问、人工许可或 Guardian。
- 本期仅覆盖现有能力。遵守[冻结裁决](../architecture/flowy-v0/BLOCKED.md)，不新增 V6 外发通道，不实现通配规则、操作系统沙箱或并行调度。免审批不会授予操作系统权限，也不承诺可隔离第三方脚本的全部行为。

## 3. 核心设计与模块规范

### 3.1 统一判定与模式转换

拟在 `flowy-agent/src/handle/guards/tool_policy.rs` 实现纯函数 `evaluate_tool_policy(&PolicyRequest) -> PolicyVerdict`。不做 I/O、不持锁、不消费许可。宿主先验证工具身份与输入，判定后在一个消费入口处理模式，任何分支都不能提前发卡。

| 契约 | 内容 |
| --- | --- |
| 调用身份 | `root_session_id`、实际执行的 `session_id`、`turn_id`、`tool_call_id`、`tool_name`、`args_hash` 均由宿主验证。相同参数的不同请求使用不同调用 ID |
| 执行事实 | `origin`、`cwd: PathBuf`、目标列表、作用域与写租约、只读证据、可逆性、`rollback_reserve_bytes: u64`。第三方工具附实时绑定，自动化附独立授权 |
| 目标 | `Vec<TargetRef>` 覆盖可识别的源、目的地和子命令。受管路径记录规范化位置、身份或版本。网络目标记录最终地址和来源。无法预测的额外影响保留为风险 |
| 运行时 | 根会话有效模式、`permission_epoch: u64`、服务代次、进程标识、当前轮拒绝记录。禁止模型自报权限 |
| 输出 | `Allow`、`RequireApproval { risks, reviewable }` 或 `HardDeny { code, reason }`。保留原因列表、目标序号和执行义务，审计不落敏感原文 |

聚合顺序为 `HardDeny > RequireApproval > Allow`。逐目标检查后再路由，出现任一禁令就拒绝整次调用。待审批风险非空时，只有每项都可交给 Guardian，聚合结果的 `reviewable` 才为真。删除 `relaxable`，禁止引入同义开关。要求显式目标的工具缺少目标时按无效输入处理。

| 本地判定 | Auto 开启审核 | Auto 关闭或不可用 | FullAccess |
| --- | --- | --- | --- |
| `Allow` | Allow | Allow | Allow |
| `RequireApproval` 且不可审核 | Ask | Ask | Allow |
| `RequireApproval` 且可审核 | Review | Ask | Allow |
| `HardDeny` | Deny | Deny | Deny |

表驱动测试覆盖上表四类结果。实现中分别验证允许和禁止，再对待审批项做两种可审核性 × 三种运行条件的 6 个断言。FullAccess 的 `Allow` 仅跳过审批，必须继续执行写锁、备份计划、绑定复核和审计。不得在 hook 开头直接返回允许。

### 3.2 HardDeny 的范围

**只有下表所列的明确禁止行为可进入强制禁令分支。** 表内列出已有检查和拟统一的边界，不表示所有规则已接入生产。新增禁令必须写明保护对象、触发条件、稳定原因码和正反用例。

| 保护对象 | 拒绝条件及现有依据 | 不应连带禁止 |
| --- | --- | --- |
| 宿主控制权 | 模型改写受保护配置，含新增的 `permission_mode`、`permission_epoch`。沿用 [IMMUTABLE_HOST_CONFIG](../../crates/flowy-agent/src/scope/action_policy.rs) | 用户在界面主动切换模式 |
| 宿主数据 | 模型写入保留报告槽或 `.flowy/` 元数据，检查原始与解析后的目标。`RESERVED_REPORT_SLOT`、`RESERVED_HOST_METADATA_PATH` | 普通项目文件、合法工作区外路径 |
| 凭据与隐私 | [Shell 策略](../../crates/flowy-agent-core/src/tools/shell_policy.rs) 明确命中 `SHELL_CREDENTIAL_ACCESS` 或 `SHELL_PRIVACY_TAMPER` | 普通网络请求、文件上传、依赖下载 |
| 系统完整性 | 明确命中 `SHELL_SYSTEM_TAMPER` 或 `SHELL_DESTRUCTIVE_HOST_OP`，包括移除系统关键目录。保留解析嵌套深度的硬上限 | 普通文件删除、项目重置、仅被判为 `Ask` 的命令 |
| 路径安全 | 受管写入经过禁止的符号链接或不安全 reparse point，或试图绕过保留路径检查。见 [path_guard](../../crates/flowy-agent/src/handle/guards/path_guard.rs) | 单纯位于工作区外、超过备份额度或不可回滚 |
| 平台限制 | [Windows 阶段 1](../../crates/flowy-agent/src/scope/action_policy.rs) 保留 `WINDOWS_PHASE1_RAW_SHELL_BLOCKED`，按实际工具通道识别 raw shell | 已支持的[受管 Shell](../../crates/flowy-agent/src/managed_shell/mod.rs) 安装依赖与脚本执行 |
| 明确拒绝 | 用户或有效 Guardian 拒绝后，当前 turn 内仍适用的非只读重试按 `USER_DENIED` 拦截。用户明确配置的禁止规则与第三方工具明确拒绝仍有效 | 下一轮的正常请求、单纯要求确认的 provider 策略 |

**另行处理三类无法执行的情况。** 它们也不会弹审批卡，但不能把这些错误扩大为某种操作永远禁止。

| 情况 | 处理 |
| --- | --- |
| 非法输入或能力缺失 | 未注册工具、参数缺失或类型错误、必需地址或受管路径无法解析、平台不支持该工具时返回具体错误。与“命令有效但副作用未知”分开，后者属于 `RequireApproval` |
| 调用已失效 | 任务版本过期、前置结果被替换、会话取消、身份或 provider 绑定失效时停止原调用。保留 `STALE_REVISION` 和 `DEPENDENCY_SUPERSEDED` 的原有重排语义。FullAccess 不代替登录或重新绑定 |
| 执行条件不成立 | 写锁冲突、安全检查 I/O 错误、操作系统拒绝、工具执行失败按实际原因返回失败或重排。不生成审批请求，不借此重试越权操作 |

不能只按错误码映射。当前 `IRREVERSIBLE_WRITE_BLOCKED` 同时出现在不安全路径和超额写入流程，`WRITE_SCOPE_RESTRICTED` 也覆盖可扩展目标和写租约限制。迁移时按产生原因拆分。对合法工具无法完全预测的副作用保留风险记录，不能仅以“无法证明只读”为由新增禁令。宿主检查只能覆盖可识别行为，任意脚本仍可能读取或修改其他文件。

### 3.3 写入、备份和作用域

1. **先验证目标**。先检查明确禁令，再检查写租约。[现有范围检查](../../crates/flowy-agent/src/handle/guards/path_guard.rs) 只支持扩展工作区内部分文件，且限制持有范围锁时的 Shell 写入。实施需把“是否需要用户同意扩展”与“能否安全取得锁”分离。FullAccess 自动申请新范围或重新调度到可覆盖目标的执行上下文，不能直接忽略原租约。不得把一次范围扩展持久化为永久授权。
2. **制定备份计划**。受管文件大小不超过预留额度时先写 WAL。已知超额或操作本身不可恢复时，Auto 展示不可撤销风险，FullAccess 直接执行并记录未备份原因。精确额度边界按可备份处理。若已计划的备份因磁盘或 I/O 故障失败，停止并报告，不能假称已备份。
3. **只执行一次**。若底层写入器需要不可回滚豁免，由宿主仅对已领取的当前调用和目标签发并立即消费，结束或失败即清除。不得伪造用户点击、留下下一次可消费的许可或提前跳过 effect 记录。时间线明确标记未备份操作，不提供虚假的撤销入口。

### 3.4 模式生命周期与界面

`flowy-agent-core` 定义共享类型。`SessionRecord.permission_mode` 使用 `#[serde(default)]` 兼容旧记录，未知值不得激活完全访问。通过 [session_ledger](../../crates/flowy-agent-core/src/engine/session_ledger.rs) 的 `MetadataPatch` 更新 `metadata_only_clone` 和 `SessionIndex` 投影。`SessionSummary` 分开提供历史选择与 `effective_permission_mode`，所有当前权限标记读取后者。

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Auto,
    FullAccess,
}
```

仅根 Router / Standard 会话的用户界面能调用 `set_session_permission_mode`。Worker 每次调用读取根会话的有效模式和权限版本。根身份失效时停止原调用。输入器、侧栏、会话头、后台任务持续显示实际模式，支持明暗主题、文字标记和键盘操作。

**开启完全访问时的确认文案草案**

> 本会话及其后台任务将可以直接删除或覆盖文件、修改工作区外的文件、安装依赖、运行脚本和访问网络。部分操作无法撤销，第三方脚本可能以你的系统权限运行。开启后，Flowy 不会再为这些操作逐次询问。重启后恢复智能审批。

| 事件 | 行为 |
| --- | --- |
| 新建、冷启动、重连 | 默认 Auto，历史值仅用于提示和审计 |
| 用户确认开启 FullAccess | 持久化成功后生效并递增 `permission_epoch`。失败保持 Auto。切换前已经挂起的人工卡片仍等待原选择，不自动批准 |
| 用户切回 Auto | 立即生效并递增版本。通过专用 `revoke_ephemeral_grants` 撤销根会话及子 Worker 临时许可和写入豁免。保留本轮拒绝、有效人工卡和待确认绑定。禁止用删除会话的 `clear_session` 替代 |
| 保存失败或通知乱序 | 收紧后保持 Auto 并提示重试，旧升权回调不得恢复 FullAccess |
| 暂停、恢复 | 暂停期间不领取执行权，恢复时按最新状态重判 |
| 取消、turn 结束、删除会话 | 相应调用和票据失效，按原边界清理。删除会话时清理全部关联状态 |
| 登出或切换服务 | 更新服务代次，回落 Auto，作废旧身份下的调用、许可、卡片与审核结果 |

“完全访问不弹审批”适用于新调用。开启模式本身的确认、切换前已挂起的卡片和外部服务登录都有独立生命周期。已开始执行的外部操作不承诺因收紧模式而撤回。

### 3.5 Guardian 与单次执行

Guardian 仅用于 Auto。同步 `PreToolHook` 返回纯数据 `PreToolDecision::Review`，由 `flowy-agent-core` 的 `build_before_tool_call` 等待 `flowy-agent` 注入的 `ReviewHook`。FullAccess 下不得发起审核请求、消耗审核预算或创建新的审批卡。

```mermaid
sequenceDiagram
    autonumber
    participant C as 工具循环
    participant H as 宿主
    participant G as Guardian
    participant U as 用户
    C->>H: 提交工具调用
    H->>H: 校验并聚合风险
    alt 完全访问且无禁令
        H->>H: 按当前版本领取执行权
    else 智能审批且符合审核条件
        H->>G: 提交最少必要的授权证据
        G-->>H: 返回候选结论
        H->>H: 复核身份、版本和目标
        alt 仅权限版本改变
            H->>H: 丢弃旧结果并按当前模式重判
        else 审核批准且调用有效
            H->>H: 仅领取当前调用的执行权
        else 升级人工且调用有效
            H-->>U: 展示待确认卡片
            U->>H: 提交选择
            H->>H: 记录拒绝或校验一次性恢复许可
        else 失效或拒绝
            H->>H: 终止原调用
        end
    end
    H-->>C: 返回当前调用的处理结果
```

| 当前状态 | 条件 | 下一状态及约束 |
| --- | --- | --- |
| 待判定 | §3.1 路由 | 已领取、已拒绝、待人工或审核中。FullAccess 只走前两种策略结果 |
| 审核中 | 仅权限版本变化 | 丢弃旧结果，回到待判定。若当前为 FullAccess，按最新本地规则放行或拒绝，旧结果不得写入许可或拒绝 |
| 审核中 | 有效批准、升级或拒绝 | 分别进入已领取、待人工或已拒绝。批准不写入 `approved_tool_calls`，拒绝写入当轮拒绝记录 |
| 待人工 | 切换模式或收到有效点击 | 切换模式保持待人工。拒绝则终止，批准则用一次性许可回到待判定 |
| 任意未领取状态 | 身份、目标、绑定失效或任务取消 | 已失效，原请求不能恢复。新的目标须另发请求 |
| 已领取 | 备份和工具运行结束 | 已完成或已失败。失败不返还许可，重试使用新的调用 ID |

已完成、已失败、已拒绝、已失效为终态。宿主在同一同步边界内核验 §3.1 的完整调用身份、审核请求 ID、目标快照、绑定和版本，原子领取执行权。等待外部服务或用户期间不持锁。人工恢复还须核验挂起 `card_id`，重建调用时只关联唯一恢复尝试。重复点击、迟到回调和其他 Worker 的相同参数不能重复消费。

**证据与隐私**　只采信[经验证的根会话用户消息](../../crates/flowy-agent/src/handle/direct_user_provenance.rs)和明确关联的用户确认。模型转述、命令、网页与文件内容均不作授权依据。使用[独立结构化补全](../../crates/flowy-agent-core/src/loop_runner/sidecar_completion.rs)，无工具，输入仅含必要授权片段与消息 ID、工具类别、脱敏目标、数量和影响。批准须校验 `matched_message_id`、授权范围与实际目标。证据不足、超时、异常、预算耗尽或审核关闭时转人工。

Auto 默认启用审核路由，优先本地模型。首次发送到远程接收方或更换接收方前说明提供方、模型与发送字段，未经确认不发送。设置可关闭审核。按会话及全局限流，单独计费统计。日志只记录原因码、有效模式、决定来源、备份状态、耗时及必要关联 ID，不记录原始路径、命令、凭据或用户原话。

## 4. 关键决策与实施顺序

| 决策 | 选择及代价 |
| --- | --- |
| ADR-1 免审批 | FullAccess 统一放行 `RequireApproval`。用户只在开启时承担风险确认，后续操作可能不可撤销 |
| ADR-2 禁令边界 | 仅保留明确的宿主、平台与拒绝约束。工具不可用、版本失效和 I/O 故障分别报告，便于诊断 |
| ADR-3 授权期限 | 模式只在当前进程的根会话生效，重启需重新开启。避免历史值自动升权 |
| ADR-4 审核成本 | Guardian 只服务 Auto。完全访问不会产生审核延迟或向审核模型发送数据 |

| 阶段 | 工作范围与退出条件 |
| --- | --- |
| 0A 等价迁移 | 抽取纯函数与宿主副作用，差分验证原有判定、卡片、写锁和备份行为，不改变同步 hook 签名 |
| 0B 分类与聚合 | 接入可逆性策略，拆分同码不同原因，区分有效未知风险与非法调用。补齐多目标测试和禁令正反例 |
| 1 会话模式 | 实现实时模式、权限撤销、锁范围扩展、超额写入和全部审批入口的统一转换。接入界面与 23 个语言包。Guardian 上线前 Auto 需审核的项转人工 |
| 2 独立审核 | 加入异步审核、证据校验、隐私确认、预算、审计与并发回归。验证 FullAccess 仍无审批请求 |

## 5. 验收标准与验证矩阵

| 编号 | 场景 | 断言 |
| --- | --- | --- |
| TC01 | 遍历 §3.1 真值表 | 两种可审核性分别覆盖三个运行条件。Allow 和 HardDeny 不受模式影响。FullAccess 无 Ask、Review 或新审批卡 |
| TC02 | 写入恰好达到额度、超额、计划内备份 I/O 失败 | 依次先备份、Auto 确认而 FullAccess 直接写且标明不可撤销、失败保留原件 |
| TC03 | §3.2 每类禁令匹配与相邻普通操作 | 匹配均拒绝，关联许可无效。普通删除与系统关键目录删除、raw 与受管 Shell 必须区分 |
| TC04 | 上传与永久删除混合，交换目标顺序，再加入禁止目标 | Auto 先整体验证并确认，FullAccess 直接执行。加入禁令后均无部分执行 |
| TC05 | 依赖安装、脚本、项目硬重置、有效且影响未知的命令，对照无效参数或未注册工具 | 前四项 Auto 人工、FullAccess 允许。无效调用两种模式均报错 |
| TC06 | 扩展目标、工作区外合法写入、锁冲突与不安全链接 | FullAccess 免批取得锁后写入。锁冲突不写，不安全路径拒绝 |
| TC07 | 多个 Worker 运行时收紧，切换前已有拒绝和人工卡 | 下一调用使用新模式，临时许可清零，拒绝与有效卡片保留，升权不自动批准旧卡 |
| TC08 | 旧会话、投影、重连、重启、保存失败及回调乱序 | 历史与运行时区分，失败不意外升权，界面与实际模式一致 |
| TC09 | 定时任务在完全访问会话运行 | 仅独立授权覆盖且工具约束满足时执行，授权缺失或越界停止 |
| TC10 | Guardian 批准后重复回调，人工重复点击或并发恢复 | 原调用最多执行一次，许可表无残留，新调用独立判定 |
| TC11 | 审核中切换模式、取消、换账号、替换目标、两个 Worker 参数相同 | 仅模式变更重算。失效请求不复活，无跨 Worker 授权 |
| TC12 | 伪造授权、审核超时、配额耗尽、未确认远程接收方 | Auto 升级人工，未确认时无远程发送。FullAccess 审核调用数及费用均为零 |
| TC13 | 第三方工具要求确认、明确禁止、绑定过期 | FullAccess 仅跳过确认。明确禁止仍拒绝，绑定过期终止旧调用 |
| TC14 | 双主题、23 个语言包、键盘选择和重启提示 | 升权文案说明删除、覆盖、脚本、外部路径与网络风险，所有标记显示实际模式 |
| TC15 | 当前轮拒绝后换工具重试、过期任务、前置依赖被替换 | 切换模式不清除拒绝。失效任务停止或重排，不新增审批卡 |

实施时串行运行相关 crate 的定向 `cargo test -p <crate> <过滤词> --locked`，确认运行数大于零，再执行 `bun scripts/check-fast.mjs`。使用隔离目录跑 GPUI E2E，以临时样本文件和模拟审核服务核对执行次数、审批卡数、审核请求数、备份与审计结果。

---

## 附录：原始技术底稿与历史归档 (Historical & Technical Reference Archive)

> **归档说明**：以下完整保留重构前的原始技术底稿、历次讨论与历史记录全文，供历史追溯、协议字段详细对照与技术审计。
>
> 以下为上一版评审稿及其原始底稿，其中的权限规则和验收预期已被本文正文替代。

---

# 会话权限模式与统一工具判定 · 技术方案（评审修订版）

> **状态**　📋 计划草案，2026-12-18，尚未实施。[计划索引](README.md)
>
> **核心原则**　默认使用「智能审批」。只有宿主能列清全部副作用，且每项风险都允许放宽时，「完全访问」才可跳过确认。强制禁令、用户拒绝、未知影响和不可回滚写入始终受保护。
>
> **阅读范围**　实施与验收以正文 §1–§5 为准。附录逐字保留初稿，其中的旧真值表、接口示例和阶段安排仅供追溯。

## 1. 背景与核心痛点

用户整理工作区文件时，可撤销的普通编辑应连续完成。若同一条指令还要求删除原件，宿主必须先判断删除能否恢复。即使用户开启完全访问，也不能用编辑的低风险结论代替对删除的判断。

| 问题 | 现有实现 | 目标 |
| --- | --- | --- |
| P1 判定分散 | [生产 hook](../../crates/flowy-agent/src/handle/guards/pre_tool_hook.rs) 分别处理路径、Shell 和 provider，[可逆性策略](../../crates/flowy-agent/src/scope/action_policy.rs) 尚未统一接入 | 单一纯函数检查整次调用，保留每个风险及依据 |
| P2 授权生命周期不同 | [ApprovalGate](../../crates/flowy-agent/src/handle/approval_gate.rs) 按会话管理一次性许可、拒绝和待确认绑定，删除会话会一并清理 | 收紧权限只撤销临时许可，根会话与所有 Worker 同步生效 |
| P3 异步审核存在时间差 | [同步判定](../../crates/flowy-agent-core/src/loop_runner.rs) 在 [异步循环](../../crates/flowy-agent-core/src/loop_runner/loop_hooks.rs) 内执行，直接放行不会再消费许可 | 等待期间允许切换模式，返回时校验原调用，最多执行一次 |
| P4 展示与执行可能不一致 | [会话记录](../../crates/flowy-agent-core/src/session/state_types.rs) 和 [输入器](../../crates/flowy-composer/src/toolbar.rs) 尚无模式 | 列表、会话头、输入器和后台任务展示同一运行时状态 |

## 2. 方案全景与架构设计

```mermaid
flowchart TD
    A["Router 或 Worker 请求工具"] --> B["宿主解析调用、目标、来源与可逆性"]
    B --> C["统一判定并聚合全部风险"]
    C --> D{"命中强制禁令"}
    D -->|是| X["拒绝并记录原因"]
    D -->|否| E{"自动化来源"}
    E -->|是| F{"任务授权覆盖且工具检查通过"}
    F -->|否| X
    F -->|是| G["执行前复核并原子领取执行权"]
    E -->|否| H{"安全操作或有效人工许可"}
    H -->|是| G
    H -->|否| I{"完全访问且全部风险可放宽"}
    I -->|是| G
    I -->|否| J{"智能审批且全部风险可审核并已启用审核"}
    J -->|否| K["挂起人工卡片"]
    J -->|是| L["独立 Guardian 审核"]
    L --> M{"宿主复核后的有效结论"}
    M -->|批准| G
    M -->|升级| K
    M -->|拒绝| X
    K -->|用户批准后重新判定| B
    K -->|用户拒绝| X
    G -->|领取成功| N["完成必要备份后执行并审计"]
```

图中仅展示有效调用的主路径。取消、过期、状态变化和备份失败按 §3.3–§3.4 处理。模式和授权来源只由宿主持有，不注入模型提示词，不开放工具修改入口。

- **flowy-agent** 采集事实、执行统一判定、维护授权和运行时模式，负责 Guardian 调用及审计。**flowy-agent-core** 定义共享模式、循环契约和会话元数据。**flowy-agent-store** 沿用存储边界，避免反向依赖。
- **flowy-app / flowy-studio / flowy-composer / flowy-i18n** 负责设置、会话标识、确认交互和 23 个语言包。**flowy-automation** 保持独立授权语义。
- **范围**　覆盖已有工具和 Shell 的风险识别。遵守[冻结裁决](../architecture/flowy-v0/BLOCKED.md)，不新增 V6 外发通道。暂不引入通配规则引擎、操作系统沙箱或并行工具调度。Windows 阶段 1 的 raw shell 阻断保持有效。

## 3. 核心设计与模块规范

### 3.1 判定输入与优先级

拟在 `flowy-agent/src/handle/guards/tool_policy.rs` 定义 `evaluate_tool_policy(&PolicyRequest) -> PolicyVerdict`。纯函数不持锁、不做 I/O、不消费许可。`pre_tool_hook` 负责构造事实快照，消费侧只按统一规则路由并执行副作用。

| 契约 | 必需字段及约束 |
| --- | --- |
| 调用身份 | `root_session_id`、`session_id`、`turn_id`、`tool_call_id`、`tool_name`、`args_hash` 均为宿主校验的字符串。`session_id` 指实际执行会话，Worker 使用自己的 ID。相同参数的两次调用必须可区分 |
| 环境 | `origin`、`cwd: PathBuf`、作用域、活动技能、只读能力、`rollback_reserve_bytes: u64`、进程标识、服务代次与 `permission_epoch: u64`。provider 绑定和自动化授权仅在对应来源必填 |
| 目标 | `targets: Vec<TargetRef>` 覆盖全部源、目的地、子命令及隐含副作用。路径记录规范化位置、文件身份或版本、作用域和用户选择依据。网络目标记录协议、主机、端口、目标路径和用户指定依据。无法解析的部分显式标为 `Unknown` |
| 判定结果 | `Allow`、`HardDeny` 或 `RequireApproval`。保留全部风险的稳定 `code`、`RiskClass`、可选目标序号及两个布尔标志，另附必须执行的 WAL、范围校验等义务。首要原因仅用于展示 |

按下列顺序处理，任何路径都必须保留适用的备份、单次上限、审计和执行前校验。

1. **强制禁令优先**。不可修改配置、保留路径写入、凭据访问禁令、系统或隐私篡改、Shell 明确拒绝、Windows raw shell 阻断、符号链接或 reparse 写入、过期版本、失效依赖、嵌套深度超限均拒绝。当前 turn 已拒绝时拦截后续非只读操作，不能通过换工具或切模式重试。
2. **隔离自动化**。[派发端](../../crates/flowy-agent/src/handle/automation.rs) 固定来源，按[任务授权](../../crates/flowy-automation/src/model.rs)的 `Grant::covers(action, access)` 核验任务，再执行原有工具限制。授权缺失、过期、加载失败、超范围或工具仍需交互时停止并报告。不得借用会话许可、FullAccess 或 Guardian。
3. **逐项取证再聚合**。只读声明还须满足路径、来源和参数约束。受管写入须在范围内且可完成备份。Shell 只读放行须同时通过 Shell 策略和只读验证。provider 必须校验实时绑定。没有风险且证据完整时允许执行。
4. **消费或路由**。有效人工许可只覆盖原卡所列风险和目标。事实变化后旧许可失效。未获授权的风险按 §3.2 路由。未知工具、缺参、解析失败或未识别副作用记为 `POLICY_UNKNOWN`，仅可人工处理。无法构造合法调用时卡片引导修正，点击不能绕过注册、参数或路径校验。

### 3.2 风险聚合与模式真值表

单次调用先聚合，再决定是否请求批准。任一 `HardDeny` 否决整次调用。其余情况保留全部待确认风险，分别对 `relaxable` 和 `reviewable` 取逻辑与。已证安全的目标不参与两轴计算。要求目标的工具若目标列表为空，添加未知风险，禁止利用空集合自动放行。聚合结果与目标顺序无关，未获整次授权前不执行任何子操作。

| 可放宽 | 可审核 | 智能审批且审核可用 | 智能审批且审核关闭或不可用 | 完全访问 |
| --- | --- | --- | --- | --- |
| 否 | 否 | 人工 | 人工 | 人工 |
| 否 | 是 | Guardian | 人工 | 人工 |
| 是 | 否 | 人工 | 人工 | 允许并审计 |
| 是 | 是 | Guardian | 人工 | 允许并审计 |

`Review` 仅是循环侧的异步路由。完全访问只读取可放宽标志。表中四种组合均须测试，即使首批规则尚未使用其中某种组合。

| 风险或证据 | 可放宽 | 可审核 | 实施口径 |
| --- | --- | --- | --- |
| 已证只读、受管可回滚写入 | — | — | 满足 §3.1 后允许，写入先完成 WAL |
| `IrreversibleWrite` | 否 | 否 | 超备份额度、不可恢复删除、非 scratch 的 `Remove-Item`、`git reset --hard` 均需人工。涉及系统禁区直接拒绝 |
| `ScopeConfirm` | 否 | 否 | 扩大范围须由用户确认，仍须检查写入风险 |
| `ManagedShellUnverified`、`Unknown` | 否 | 否 | 无法证明只读且不能列清副作用时人工处理。已完整识别的命令按具体风险分类 |
| `InstallDependency`、第三方脚本 | 否 | 否 | 普通安装可能运行未知脚本，两种模式均直接转人工，省去必然升级的审核请求 |
| `ExternalSendDeclared` | 是 | 是 | 仅限已验证的工作区产物或用户所选文件，且目的地由用户明确指定，传输范围和最终目标均可约束 |
| `ExternalSendArbitrary` | 否 | 否 | 来源、重定向或最终目标不明时人工处理。凭据禁令优先 |
| provider 或第三方技能 | 按实际风险 | 按实际风险 | 绑定过期必须重新确认。无明确能力描述按未知处理，禁止把所有 provider 的 `Ask` 统一降级 |
| `HostSystem` | 否 | 否 | 命中禁令拒绝，其余涉及系统设置的请求直接人工处理 |

例如同时上传已选文件并删除不可恢复的原件，即使上传本身允许放宽，整次调用在两种模式下都必须先询问。若其中还包含受保护凭据，整次拒绝。

### 3.3 会话模式与授权生命周期

`flowy-agent-core` 定义共享类型，旧记录缺字段时通过 `#[serde(default)]` 回落。未知值不得激活完全访问。

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Auto,
    FullAccess,
}
```

`SessionRecord.permission_mode` 只记录最近一次显式选择。通过 [session_ledger](../../crates/flowy-agent-core/src/engine/session_ledger.rs) 的 `MetadataPatch` 写入，覆盖 `metadata_only_clone` 和 `SessionIndex`。`SessionSummary` 分开提供历史选择和 `effective_permission_mode`，所有当前权限标识只读后者。Worker 每次调用读取根会话实时状态，缺少有效根上下文时停止执行。

| 事件 | 生效状态 | 授权与界面处理 |
| --- | --- | --- |
| 新建、冷启动、重连 | Auto | 不从历史值恢复权限。曾选完全访问时提示已回落 |
| 用户在根会话显式开启完全访问 | 二次确认且持久化成功后生效 | 增加权限代次，写入失败保持 Auto。已挂起人工卡片仍须点击 |
| 用户切回智能审批 | 立即 Auto | 增加代次并撤销根及所有子会话的临时许可。持久化失败仍保持 Auto，提示重试 |
| 归档或暂停 | 不改变历史选择 | 不允许暂停中的调用凭迟到结果开始执行，恢复时复核 |
| 取消、结束 turn、删除会话 | 对应调用终止 | 使旧调用和卡片失效，按边界清理授权。删除时方可使用会话删除清理逻辑 |
| 登出或切换服务 | Auto | 更新服务代次，清空旧身份的运行时授权、待处理卡片和审核请求 |

- 仅根 Router / Standard 的用户界面可调用 `set_session_permission_mode`。`HostConfigGuard` 锁定 `permission_mode`、`permission_epoch` 及原有不可变键。升权保存按代次提交，晚到的写入完成通知不得覆盖后来的收紧。
- 新增专用 `revoke_ephemeral_grants`，清除未消费许可及不可回滚写入豁免。**切换模式禁止调用 `ApprovalGate::clear_session`**，它还会删除 `denied_tool_turns` 和待确认 provider 绑定。保留当前 turn 的拒绝和所有有效人工卡片，包括 Guardian 升级的卡片。
- [输入器](../../crates/flowy-composer/src/toolbar.rs) 显示「智能审批 · 推荐」或「完全访问」，升权确认说明可跳过哪些询问、仍保留哪些限制。侧栏、会话头、后台任务使用文字标记。审批卡区分规则要求、审核升级与审核不可用。全部文案覆盖 23 个语言包、明暗主题和键盘操作。

### 3.4 异步审核、人工恢复与单次执行

阶段 2 才为同步 `PreToolDecision` 添加纯数据 `Review`。`flowy-agent-core` 在 `build_before_tool_call` 中等待可选 `ReviewHook`，`flowy-agent` 实现审核。缺少 hook 时转人工。下图展示正常返回路径。

```mermaid
sequenceDiagram
    autonumber
    participant C as 工具循环
    participant H as 宿主
    participant G as Guardian
    participant U as 用户
    C->>H: 提交调用与当前执行身份
    H->>H: 采集事实并聚合风险
    H->>G: 发送最小化审核上下文
    G-->>H: 返回候选结论
    H->>H: 复核身份、代次、目标与绑定
    alt 有效批准
        H->>H: 原子领取本次执行权
        H-->>C: 仅放行当前调用
    else 升级或审核不可用
        H-->>U: 挂起人工卡片
        U->>H: 提交卡片选择
        H->>H: 校验卡片并记录拒绝或签发一次许可
        H-->>C: 拒绝或恢复后重新判定
    else 有效拒绝
        H->>H: 写入当前 turn 拒绝记录
        H-->>C: 拒绝执行
    end
```

**身份与原子性**　宿主保存 §3.1 的完整调用身份、进程标识、服务代次、权限代次、审核请求 ID、目标快照与 provider 绑定。发起审核前登记，等待模型或用户期间不持锁。返回时重新采集事实，在与模式切换、取消、拒绝共用的同步边界内校验代次和活动调用，完成状态迁移与执行权领取。所有放行路径共用该检查。执行器仍须在实际操作前复核文件身份、版本与备份条件，失败即停止。已开始的外部操作不承诺可撤回。

| 当前状态 | 条件 | 下一状态及动作 |
| --- | --- | --- |
| 待判定 | 本地允许、需审核、需人工或强制禁止 | 分别进入已领取、审核中、待人工或已拒绝 |
| 审核中 | 仅权限代次变化，原调用仍有效 | 丢弃旧结论，回到待判定，按当前模式重算，旧结果不得写许可或拒绝 |
| 审核中 | 有效批准、升级或有效拒绝 | 分别进入已领取、待人工或已拒绝。批准不写 `approved_tool_calls` |
| 待人工 | 模式改变 | 保持挂起，不自动批准 |
| 待人工 | 有效点击 | 拒绝则终止。批准则绑定一次恢复许可，回到待判定，重新校验并原子消费 |
| 任一未领取状态 | 调用被取消、会话或 turn 终止、身份失效 | 已失效，禁止复活。迟到或重复回调只丢弃，不影响新请求 |
| 目标或绑定变化 | 原授权依据失效 | 旧审核或卡片失效。仍需执行时以新事实重新判定，provider 更换须重确认 |
| 已领取 | 备份、执行成功或失败 | 已完成或已失败。失败不退还执行权，重试需新调用 |

已失效、已拒绝、已完成、已失败均为终态。**Guardian 批准只供正在等待的调用使用**。人工恢复须匹配挂起 `card_id`、原调用、工具名、参数摘要、目标和绑定。恢复产生新调用 ID 时，宿主须显式关联原卡与唯一恢复尝试，禁止仅凭相同参数领取。范围票据沿用 `ScopeConfirm`。重复点击、并发恢复或回调重放最多产生一次执行。

### 3.5 Guardian 的授权证据与隐私

- 仅使用[真实用户消息来源验证](../../crates/flowy-agent/src/handle/direct_user_provenance.rs)通过的根会话文本，以及与当前动作明确绑定的用户确认。Router 或 Worker 转述、文件、命令和网页内容仅作不可信数据。消息来源标签本身不能证明授权。
- 复用[独立结构化补全](../../crates/flowy-agent-core/src/loop_runner/sidecar_completion.rs)，独立上下文、固定宿主指令、无工具。输入限必要的用户授权片段及消息 ID、工具类别、脱敏目标、数量、可逆性和外部影响。过滤凭据，不发送完整历史、无关文件或原始命令。信息不足时交人工。
- 输出 `decision: approve | escalate | deny`、`risk`、`authorization`、`reason` 和可选 `matched_message_id`。批准必须有明确授权且消息 ID 命中本次证据集合，宿主复核目标与授权范围。无有效证据、结构错误、超时、预算耗尽或服务异常均升级人工。卡片引用由宿主按 ID 回查，审核异常不得显示为用户拒绝。
- Auto 默认启用审核路由，优先使用可用本地配置。首次向远程审核模型发送前说明提供方、模型、字段和关闭方式，获得确认后再发送。更换接收方重新确认，未确认时转人工。设置可关闭审核。按会话和全局限流，单列审核预算。
- 审计记录稳定原因码、风险、来源、有效模式、代次、结果、耗时和必要的关联 ID。时间线区分本地规则、模式放宽、模型和用户。诊断日志不写原始路径、命令、用户原话、模型自由文本或凭据。

## 4. 关键决策与实施顺序

| 决策 | 采用方案 | 权衡 |
| --- | --- | --- |
| ADR-1 权限边界 | 对所有风险分别取两轴交集 | 复合操作可能多问一次，避免某个低风险目标掩盖其余目标 |
| ADR-2 一次性执行 | Guardian 同次领取，人工跨挂起恢复才签发许可 | 需要区分两条恢复路径，避免直接放行后残留第二份许可 |
| ADR-3 用户控制 | 收紧即时生效，升权显式确认，重启回落 | 用户重启后需重新选择，历史字段可继续用于审计 |
| ADR-4 安装依赖 | 未能约束脚本副作用时两种模式直接人工 | 相比初稿减少自动放行范围，避免无效审核调用。未来有隔离证据时另行评审 |

| 阶段 | 交付与退出条件 |
| --- | --- |
| 0A 等价迁移 | 抽取纯函数和宿主副作用边界。用现有 Shell、范围、provider 和一次授权测试做差分，要求判定及副作用一致 |
| 0B 安全规则收紧 | 接入可逆性策略、未知兜底和单次调用多目标聚合。逐项记录预期行为变化，完成 TC01–TC05。0A、0B 均保持同步 hook 签名 |
| 1 会话模式 | 接入元数据、运行时状态、界面和授权撤销。审核能力尚未上线时所有需审核项转人工。完成 TC06–TC09、TC13 的无审核路径及 TC14 |
| 2 独立审核 | 接入异步路由、身份复核、隐私确认、配额与审计，完成全部回归 |
| 3 后续评估 | 并行批次调度、用户自定义规则及 OS 隔离单独立项，不推迟单次调用聚合 |

## 5. 验收标准与验证矩阵

| 编号 | 输入或操作 | 必须观察到的结果 |
| --- | --- | --- |
| TC01 | 枚举两轴四种组合与 §3.2 三种运行条件 | 12 格逐一断言。完全访问遇到不可放宽项始终人工 |
| TC02 | 工作区普通读取、写入恰好达到备份额度、超额、备份失败 | 依次为允许、先备份再写、人工、停止且原件不变 |
| TC03 | 保留路径、系统篡改、凭据、重解析点写入、Windows raw shell、过期版本、嵌套超限 | 两种模式均拒绝，已有许可也无效，审核调用数为零 |
| TC04 | 已知上传与不可恢复删除混合，交换顺序，再加入禁令目标 | 前两次均人工，加入禁令后整次拒绝，无部分执行 |
| TC05 | 空目标、缺参、Shell 解析失败、非 scratch 删除、硬重置、普通安装 | 均不自动执行、不调用 Guardian。无合法调用时点击也不能执行 |
| TC06 | 根会话和 Worker 各有临时许可、拒绝记录和待确认绑定，切回 Auto | 临时许可与豁免清零，拒绝、有效卡片及绑定保留，换工具仍被拒绝 |
| TC07 | 人工卡片挂起后升权，重复点击、并发恢复、替换 provider | 升权不自动通过。原绑定最多执行一次，替换后重新确认 |
| TC08 | 旧记录、元数据克隆与补丁、重启、重连、升降权保存失败 | 历史选择可追溯，实际权限及所有标识一致，失败不意外升权 |
| TC09 | FullAccess 根会话下自动化授权有效、缺失、越界或读取失败 | 仅授权覆盖且工具检查通过时执行，其余停止，不走会话审核 |
| TC10 | Guardian 批准后重复回调，再提交同参数新调用 | 首次执行一次，许可表无残留，新调用独立判定 |
| TC11 | 审核中切模式、取消、换账号、结束 turn、替换目标，两个 Worker 参数相同 | 仅模式变化可重算原请求，已失效请求不执行、不写拒绝、不跨 Worker 授权 |
| TC12 | Router 转述、伪造消息 ID、超时、异常、关闭审核、远程未确认、配额耗尽 | 无可信批准时转人工。未确认远程接收方时请求数为零，日志无原文 |
| TC13 | 合法指定目标上传、来源不明上传、超范围写入 | 首项在智能审批开启审核时送审、关闭时人工、完全访问时放行，后两项始终人工。已有强制禁令优先 |
| TC14 | 双主题、23 个语言包、键盘选择、后台 Worker、冷启动标识 | 用户始终能辨认实际模式和确认原因，不能只靠颜色区分 |
| TC15 | Guardian 有效拒绝后换工具重试，与超时升级对照 | 拒绝写入当前 turn，后续非只读请求被拦截。超时仅挂卡，不写拒绝 |

**实施时验证**　每阶段先串行执行受影响 crate 的定向 `cargo test -p <crate> <过滤词> --locked`，确认实际运行用例数大于零，再运行 `bun scripts/check-fast.mjs`。涉及界面与持久化时用隔离数据目录跑 GPUI E2E，模拟审核模型控制回调顺序并核对执行次数。提交 PR 前按仓库验证梯子收口。本次文档修订仅检查文档结构、链接与原稿完整性。

---

## 附录：原始技术底稿与历史归档 (Historical & Technical Reference Archive)

> **归档说明**：以下完整保留重构前的原始技术底稿、历次讨论与历史记录全文，供历史追溯、协议字段详细对照与技术审计。
>
> 以下为历史版本。涉及权限放宽、授权清理、Guardian 批准与验收预期的冲突，统一以正文为准。

---

# 会话权限模式与统一工具判定 · 技术方案

> **状态**　📋 计划草案，2026-12-18，待评审后开工。[计划索引](README.md)
>
> **适用工作区**　`flowy-agent`、`flowy-agent-core`、`flowy-agent-store`、`flowy-composer`、`flowy-studio`、`flowy-i18n`。
>
> **核心原则**　用户只看到两个选项（智能审批 / 完全访问）；`evaluate_tool_policy` 是宿主唯一的判定入口；模式只放宽第三层里**后果可枚举、可命名**的项，永不放宽强制禁令、未知情况和不可回滚写入；定时自动化只按自己的 `Grant` 运行。

## 1. 背景与现状

### 1.1 目标

在 Flowy 1.8 的本地桌面环境中引入会话级权限模式：默认「智能审批」自动执行常规操作，遇到有明确风险的操作时按风险类型决定是否询问用户或交给独立审核；「完全访问」跳过第三层中可放宽的常规确认，但保留宿主强制禁令、备份、审计与撤销。

### 1.2 现状与差距（按源码核对）

| 编号 | 现状（源码事实） | 与目标的差距 |
| --- | --- | --- |
| P1 | [action_policy.rs](../../crates/flowy-agent/src/scope/action_policy.rs) 按 5 档 `ActionReversibility` 给出 `AutoAllow / AutoAllowWithWalSnapshot / RequireUserApproval / HardDeny`，模块注释明确写有“zero YOLO” | `evaluate_action_policy` 当前只在 `crates/flowy-agent/tests/fake_model_harness/p0_trust_chain.rs` 中被调用，**未接入生产 hook** |
| P2 | 生产判定分散在 [pre_tool_hook.rs](../../crates/flowy-agent/src/handle/guards/pre_tool_hook.rs) 的多个分支，以及 [shell_policy.rs](../../crates/flowy-agent-core/src/tools/shell_policy.rs) 的 `Allow / Ask / Deny` 三态 | 没有单一纯函数与统一返回类型；新工具容易漏判 |
| P3 | 循环侧只有 `PreToolDecision::{Allow, Deny, Ask, SuspendWithCard}`（[loop_runner.rs](../../crates/flowy-agent-core/src/loop_runner.rs)） | 没有“需要独立审核”这一档，也没有挂起前的异步审核消费位 |
| P4 | [approval_gate.rs](../../crates/flowy-agent/src/handle/approval_gate.rs) 的 `ApprovedToolGrant` 绑定精确 `args_hash`、单次消费、provider 绑定；`denied_tool_turns` 提供 turn 级防绕过 | 可直接复用；需明确 Guardian 批准也走同一机制，且异步结果写入前校验 epoch |
| P5 | [state_types.rs](../../crates/flowy-agent-core/src/session/state_types.rs) 的 `SessionRecord` 没有会话级权限字段；`metadata_only_clone` 是增量补丁路径 | 需要持久化字段、`MetadataPatch` 写入、`SessionIndex` 投影与测试 |
| P6 | [action_policy.rs](../../crates/flowy-agent/src/scope/action_policy.rs) 的 `HostConfigGuard` 已把 `yolo` / `yolo_mode` 列为模型不可修改键 | 改为“仅用户界面可改、模型不可改”，并把 `permission_mode` 一并锁入不可变配置校验 |
| P7 | [model.rs](../../crates/flowy-automation/src/model.rs) 的 `Grant` 快照独立于会话；[automation.rs](../../crates/flowy-agent/src/handle/automation.rs) 的 `dispatch_run` 以 `Access::Read / Write` 派发 Worker | 需明确自动化运行不继承会话模式，仍按 `Grant` 覆盖范围执行 |
| P8 | [direct_user_provenance.rs](../../crates/flowy-agent/src/handle/direct_user_provenance.rs) 可验证根 Router 会话中真实 Composer 提交的 `MessageSource::User` 纯文本消息 | Guardian 的可信授权输入；当前仅用于“保存为记忆”等只读用途 |
| P9 | [toolbar.rs](../../crates/flowy-composer/src/toolbar.rs) 没有权限入口；`chat.full_access`（“完全访问”）键已存在于 23 个 locale 但未被使用 | 需要补选择器、会话标识与新增 i18n 键 |
| P10 | `PreToolHook` 是同步 `Fn(&str, &str, &Value) -> PreToolDecision`（[loop_runner.rs](../../crates/flowy-agent-core/src/loop_runner.rs)），在 `before_tool_call` 的 async 闭包内被同步调用（[loop_hooks.rs](../../crates/flowy-agent-core/src/loop_runner/loop_hooks.rs)） | Guardian 是异步模型调用，不能塞进同步 hook |

## 2. 核心决策

| 编号 | 决策 |
| --- | --- |
| **D1** | 用户可见两种模式：**智能审批**（`PermissionMode::Auto`，默认）与**完全访问**（`PermissionMode::FullAccess`）。模式只能由用户界面修改，模型与工具不可读写。 |
| **D2** | 判定按四层优先级：**HardDeny → Allow（宿主证明无风险或可回滚）→ RequireApproval / Review（已命名的风险）→ 未知即 RequireApproval**。匹配即返回。 |
| **D3** | 模式只作用于第三层的 `relaxable` 项：`FullAccess` 把 `relaxable: true` 的项降级为 Allow（保留备份、审计与单次上限）。HardDeny、Allow、未知分支不变。`relaxable` 的判据是**后果可枚举、可命名**，不是“可回滚”（例如安装依赖不可回滚，但后果已命名）。 |
| **D4** | 任何模式下都保留现有强制禁令：`IMMUTABLE_HOST_CONFIG`、`.flowy/` 保留路径、凭据路径、系统篡改、符号链接或 reparse 写入、stale revision、turn 内用户已拒绝、未知兜底。完整清单见 §4.2 第一层。 |
| **D5** | 判定是纯函数 `evaluate_tool_policy(&PolicyRequest) -> PolicyVerdict`；所有输入由宿主采集，不接受模型自报。 |
| **D6** | 未知分支 fail-closed：未注册工具、参数缺必需字段、解析失败、嵌套深度超限、无法确认只读 → 走卡片，而非 Allow。 |
| **D7** | `reviewable` 与 `relaxable` 是两个正交标志。`reviewable` 表示 Auto 下交给独立审核（Guardian），`relaxable` 表示 FullAccess 下可降级为 Allow。同一风险项可以同时是两者（如安装依赖）；`ExternalSend` 按目标来源拆分（见 §3.2）。 |
| **D8** | Guardian 输出 `Approve / Escalate / Deny`；批准是一次性 grant（不写持久 allow 规则，不跨 turn 复用），拒绝写入 turn 级拒绝记录；超时、异常或输出不可信 → `Escalate` 转人工卡片。 |
| **D9** | 异步审核结果（以及任何由 Guardian 产生的 grant 写入）必须携带并核对 `(root_session_id, turn_id, args_hash, permission_epoch)`；任一不匹配即丢弃并按当前模式重新走本地判定。用户点击产生的人工批准不走该异步校验，但必须匹配当前挂起的 `pending_cards` 与 `args_hash`。 |
| **D10** | 模式实时读取自根会话，不做 turn 级快照冻结：收紧立即生效（切回 Auto 后，运行中的 Worker 下一次工具调用即按 Auto 判定）；放宽不追溯（已挂起的人工卡片不会因切到 FullAccess 自动通过）。 |
| **D11** | 定时自动化始终按自己的 `Grant` 覆盖范围执行，**不继承**会话的 FullAccess。 |
| **D12** | `PermissionMode` 定义在最底层的共享契约 crate `flowy-agent-core`；`SessionRecord`、`SessionIndex`、投影和 `metadata_only_clone` 同步补齐；不放入 `flowy-agent-store`，避免跨 crate 依赖反转。 |
| **D13** | 冷启动或进程重启后，`SessionRecord.permission_mode` 保留用于列表标识与历史审计，但**运行时回落为 Auto**，直到用户在本进程内显式切回。 |

## 3. 术语与两轴模型

### 3.1 两个正交标志

| 标志 | 含义 | 生效维度 |
| --- | --- | --- |
| `relaxable: bool` | 该项在 `FullAccess` 下可降级为 `Allow` | 仅第三层的已命名风险；HardDeny 与 `POLICY_UNKNOWN` 永远为 `false` |
| `reviewable: bool` | 该项在 `Auto` 下可交给 Guardian 做三态审核 | 仅第三层的已命名风险；HardDeny、Allow、未知兜底不经过 Guardian |

判定结果与模式组合：

| 模式 | 未命中风险 | `RequireApproval`（`relaxable=false`） | `Review`（`reviewable=true`，`relaxable=false`） | `Review`（`reviewable=true`，`relaxable=true`） | HardDeny |
| --- | --- | --- | --- | --- | --- |
| Auto（Guardian 开启） | Allow | 人工卡片 | 交 Guardian；`Approve → Allow`、`Escalate → 卡片`、`Deny → Deny` | 交 Guardian；`Approve → Allow`、`Escalate → 卡片`、`Deny → Deny` | HardDeny |
| Auto（Guardian 关闭） | Allow | 人工卡片 | 人工卡片 | 人工卡片 | HardDeny |
| FullAccess | Allow | 人工卡片 | Allow（留审计） | Allow（留审计） | HardDeny |

说明：`FullAccess` 下即使 Guardian 关闭，`relaxable` 项也直接 Allow；Guardian 只在 Auto 下生效。

### 3.2 风险类别与两轴取值

| 风险类别 `RiskClass` | 示例 | Auto 去向 | `relaxable` | `reviewable` |
| --- | --- | --- | --- | --- |
| `ReversibleLocal` | 受管文件写入（≤ rollback reserve，走 WAL） | Allow | — | — |
| `IrreversibleWrite` | 覆盖超 rollback reserve、写 scope 外扩展目标、不可回滚删除 | 人工卡片 | `false` | `false` |
| `InstallDependency` | `uv pip install name==1.2.3`、`npm install name@1.2.3` | 独立审核；`escalate` 时显示人工卡片 | `true`（FullAccess 下 Allow） | `true` |
| `ManagedShellUnverified` | 受管 shell 中无法证明只读的命令（`managed_shell::risk`） | 独立审核 | `true` | `true` |
| `ExternalSendDeclared` | 把工作区产物或用户明确选择的文件发往用户指定目标 | 独立审核 | `true`（FullAccess 下 Allow，留审计） | `true` |
| `ExternalSendArbitrary` | 把工作区外任意用户文件或来源不明的目标作为上传对象 | 人工卡片 | `false` | `false` |
| `HostSystem` | 系统设置、篡改类 shell 命令 | HardDeny 或人工卡片（按 shell 策略已判定的结果） | `false` | `false` |
| `Unknown` | 未注册工具、参数异常、路径解析失败 | 人工卡片 | `false` | `false` |

`ExternalSend` 拆分说明：工作区产物 / 用户明确选择的文件发往用户指定目标，后果可枚举、可命名，交给 Guardian 或 FullAccess 放行；**无法确认来源**的目标一律按 `ExternalSendArbitrary` 处理（fail-closed：命令解析失败或路径不在允许范围即归此档），FullAccess 下仍需人工确认。凭据外传继续由 `SHELL_CREDENTIAL_ACCESS` / `PRIVACY_TAMPER` 在第一层 HardDeny 拦下。

`InstallDependency` 的两轴口径：在 Auto 下由 Guardian 审核（`escalate` 视为直接转人工卡片，因为 sidecar 无法观察 postinstall 等全部副作用）；在 FullAccess 下用户已承担后果，按 `relaxable: true` 放行并留审计。两者不矛盾，是两轴在不同模式下的结果。

### 3.3 Guardian 与两轴的关系

Guardian 只消费 `PolicyVerdict::Review` 而非全部风险。`Approve` 只适用于“副作用可枚举”的操作；安装依赖、执行第三方脚本、系统设置类在 Auto 下由 Guardian 直接 `escalate`，不交给模型自行批准；在 FullAccess 下则按 `relaxable` 处理（见上表）。

## 4. 统一判定契约

### 4.1 类型

```rust
// flowy-agent-core（共享契约层，零 GPUI）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PermissionMode {
    #[default]
    Auto,
    FullAccess,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RiskClass {
    ReversibleLocal,
    IrreversibleWrite,
    InstallDependency,
    ManagedShellUnverified,
    ExternalSendDeclared,
    ExternalSendArbitrary,
    HostSystem,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolicyVerdict {
    Allow,
    RequireApproval {
        code: &'static str,
        reason: String,
        risk: RiskClass,
        relaxable: bool,
        reviewable: bool,
    },
    HardDeny { code: &'static str, reason: String },
}
```

`Review` 不单独作为 `PolicyVerdict` 的顶层构型，而是 `RequireApproval { reviewable: true, .. }` 在 Auto + Guardian 开启时的去向；本地纯函数只返回上面的三态，模式的降级与审核路由由消费侧按 §3.1 的表执行。这样阶段 0/1 无需改动类型，阶段 2 只在消费侧新增异步审核。

多目标聚合：

```rust
pub enum TargetRef {
    Path { abs: PathBuf, rel: Option<PathBuf>, in_workspace: bool, user_selected: bool },
    NetworkTarget { host: String, user_specified: bool },
    Unknown,
}
// 聚合顺序：HardDeny > RequireApproval > Allow；返回 worst verdict 与 culprit_code。
pub fn aggregate_verdicts(per_target: &[PolicyVerdict]) -> PolicyVerdict;
```

`PolicyRequest` 显式携带 `targets: Vec<TargetRef>`；单目标传入长度为 1 的列表。聚合后只保留最终 verdict 与决定结果的目标 `culprit_code`（以及可选的 `culprit_target_index`），供卡片显示和审计使用。

`PolicyRequest` 输入字段（全部由宿主采集）：

- `session_id`、`root_session_id`、`turn_id`
- `permission_mode`（调用时从根会话实时读取）、`permission_epoch`（当前 epoch）
- `tool_name`、`args`
- `targets: Vec<TargetRef>`（由工具参数 + 路径解析 + 允许范围推导）
- `cwd`、`origin`、`workspace_lock_scope`、`active_skill_ids`
- `rollback_reserve_bytes`、`process_nonce`
- `automation_grant`（仅自动化 Worker 有）
- `is_read_only`（来自 registry）、`provider_binding`（仅 provider 工具）
- `turn_denied_reason`（当前 turn 的拒绝记录）

### 4.2 判定顺序与真值表

**第一层：HardDeny（任何模式、任何 guardian 状态均不可通过）**

- `IMMUTABLE_HOST_CONFIG`、`RESERVED_REPORT_SLOT`、`RESERVED_HOST_METADATA_PATH`、`WINDOWS_PHASE1_RAW_SHELL_BLOCKED`（来自 [action_policy.rs](../../crates/flowy-agent/src/scope/action_policy.rs)）
- `evaluate_shell_command` 返回 `Deny`：`SHELL_CREDENTIAL_ACCESS`、`SHELL_SYSTEM_TAMPER`、`SHELL_PRIVACY_TAMPER`、`SHELL_DESTRUCTIVE_HOST_OP`
- 符号链接或 reparse 写入、stale revision、dependency superseded、`turn_denied_reason`
- 未知分支中的结构性不合法项（嵌套 subshell 深度超限等）

**第二层：Allow（证据驱动）**

- `registry.is_read_only` / `READ_ONLY_TOOLS` / `is_host_orchestration_tool`
- 受管文件写入（`is_guarded_file_writer`）且目标在允许范围、不在 `.flowy/`、现有文件大小 ≤ rollback reserve → Allow + WAL 快照
- shell `Allow` 且 `is_verified_readonly_shell_command` 为真（[readonly_shell_fence.rs](../../crates/flowy-agent/src/handle/guards/readonly_shell_fence.rs)）
- 消费到精确匹配的单次 grant

**第三层：RequireApproval / Review（已命名风险）**

| 情形 | `code` | `RiskClass` | `relaxable` | `reviewable` | Auto + Guardian 开 | FullAccess |
| --- | --- | --- | --- | --- | --- | --- |
| 覆盖超 reserve | `IRREVERSIBLE_WRITE_BLOCKED` | `IrreversibleWrite` | ❌ | ❌ | 卡片 | 卡片 + 审计 |
| 写 scope 外扩展目标 | `SCOPE_CONFIRM_REQUIRED` | `IrreversibleWrite` | ❌ | ❌ | 卡片 | 卡片 |
| shell `Ask`：安装依赖 | `SHELL_CONFIRM_REQUIRED` | `InstallDependency` | ✅ | ✅ | Guardian → 放行或卡片 | Allow（审计） |
| shell `Ask`：非 scratch 的 `Remove-Item` | `SHELL_CONFIRM_REQUIRED` | `IrreversibleWrite` | ✅ | ✅ | Guardian → 放行或卡片 | Allow（审计） |
| shell `Ask`：外发工作区产物/用户选择文件到明确目标 | `SHELL_CONFIRM_REQUIRED` | `ExternalSendDeclared` | ✅ | ✅ | Guardian → 放行或卡片 | Allow（审计） |
| shell `Ask`：外发来源不明文件或目标 | `SHELL_CONFIRM_REQUIRED` | `ExternalSendArbitrary` | ❌ | ❌ | 卡片 | 卡片 |
| shell `Ask`：`git reset --hard` 等 | `SHELL_CONFIRM_REQUIRED` | `IrreversibleWrite` | ✅ | ✅ | Guardian → 放行或卡片 | Allow（审计） |
| 受管 shell 无法证明只读 | `MANAGED_SHELL_RISK` | `ManagedShellUnverified` | ✅ | ✅ | Guardian → 放行或卡片 | Allow（审计） |
| provider 工具 `Ask` | provider 提供 | `ManagedShellUnverified` 或 provider 类别 | ✅（保留 binding） | ✅ | Guardian → 放行或卡片 | Allow，但 provider binding 过期仍要求重确认 |

**第四层：未知兜底（fail-closed）**

- 工具不在 registry、参数缺必需字段、路径解析失败、能力表没有条目、来源不明 → `RequireApproval` + `POLICY_UNKNOWN`（`relaxable: false`、`reviewable: false`）。
- 嵌套或解析失败但未达到 HardDeny 的 shell `Ask` 归入 `ExternalSendArbitrary` 或 `POLICY_UNKNOWN`，走卡片。

### 4.3 落点与收敛

- 新建 `crates/flowy-agent/src/handle/guards/tool_policy.rs`：纯函数 `evaluate_tool_policy`、`aggregate_verdicts`、`PolicyRequest`、`TargetRef` 与表驱动单测。零锁、零 I/O。
- [pre_tool_hook.rs](../../crates/flowy-agent/src/handle/guards/pre_tool_hook.rs) 的现有分支改为：收集宿主事实 → 构造 `PolicyRequest` → 调 `evaluate_tool_policy` → 按 verdict 执行副作用（`consume_or_request_approval`、`issue_scope_confirm_card`、`allow` 里的 effect 记录）。
- 把 [action_policy.rs](../../crates/flowy-agent/src/scope/action_policy.rs) 的 5 档 `ActionReversibility` 接入第三层判定来源，保留其单测并迁移；不再保留“未接线”的测试专用路径。
- 阶段 0/1 不修改 `PreToolDecision` 与 `PreToolHook` 签名。

## 5. 会话权限模式

### 5.1 持久化与传播

- `PermissionMode` 定义在 `flowy-agent-core`（可与 `SessionRecord` 同文件或独立模块导出），并最终序列化为短字符串；`SessionRecord` 增加：
  ```rust
  #[serde(default, skip_serializing_if = "PermissionMode::is_auto")]
  pub permission_mode: PermissionMode,
  ```
- `metadata_only_clone` 同步复制 `permission_mode`；[session_ledger.rs](../../crates/flowy-agent-core/src/engine/session_ledger.rs) 增加 `set_session_permission_mode`，仿照 `set_session_matter_id` 走 `MetadataPatch` 与 `SessionIndex` 投影；写入失败时回滚内存值。
- `SessionSummary`（[contracts.rs](../../crates/flowy-agent/src/handle/contracts.rs)）增加 `permission_mode`；`SessionIndex` 投影与列表读取同步。
- Worker 不单独存模式：在 [pre_tool_hook.rs](../../crates/flowy-agent/src/handle/guards/pre_tool_hook.rs) 构造时由 `root_session_id` 读取根会话的 `PermissionMode`（或由调用侧先解析），但判定时以**调用时的根会话状态**为准（见 §5.2），不在 turn 开始时冻结。为此 `PreToolHookSpec` 只持 `root_session_id` 与 `HostState` 句柄，不在构造期写死一份模式快照。
- `HostConfigGuard` 的 `validate_model_config_key` 增加 `permission_mode`、`permission_epoch` 两个不可修改键（归入 `SecurityPolicy` 类别），防止模型通过配置工具修改。

### 5.2 切换语义与并发一致性

- 只有根会话（Router / Standard）允许调用 `AgentHandle::set_session_permission_mode`；Worker 返回拒绝。
- 切换必须由用户界面发起并二次确认；`FullAccess` 的确认文案不可提供“以后不再提示”。
- 权限 epoch：
  - 根会话维护进程内 `permission_epoch: u64`；每次模式切换、`clear_session` 清理授权、以及服务切换时递增。
  - 该 epoch 与 [direct_user_provenance.rs](../../crates/flowy-agent/src/handle/direct_user_provenance.rs) 的 `service_epoch` 独立，避免混淆用途。
- 实时读取与收紧即时生效：
  - `evaluate_tool_policy` 的调用侧在每次工具调用时读取根会话当前 `PermissionMode` 与 `permission_epoch`。
  - 用户从 `FullAccess` 切回 `Auto`：立即清理该会话的临时 grant（复用 `ApprovalGate::clear_session`），并递增 epoch。
  - 运行中的 Worker 下一次工具调用即按 Auto 判定；不需要等下一 turn。
  - 用户切到 `FullAccess`：已挂起的人工卡片不会自动通过，仍需用户点击；在途的 Guardian 审核结果按 §5.3 处理。
- 异步结果与 grant 写入校验（仅消费侧，不放入纯函数）：
  - Guardian 请求携带 `(root_session_id, turn_id, args_hash, permission_epoch)`。
  - 返回时若任一字段与当前状态不符，丢弃结果，按当前模式重新走本地判定：若此时 FullAccess 且 `relaxable`，直接 Allow 并记审计；否则转人工卡片或保持原挂起。
  - 校验失败绝不调用 `grant_tool_call`。
- 人工卡片批准（`card_resolution.rs`）：必须匹配当前仍挂起的 `pending_cards.card_id` 与 `args_hash`；卡片批准不因模式切换失效，因为用户点击本身是明确授权；但切换为 Auto 时对尚未处理的 Guardian 卡片统一标记为过期。

### 5.3 重启回落与自动化边界

- 冷启动或进程重启时，会话记录中的 `permission_mode` 保留（用于会话列表标识与审计），但运行时内存模式一律回落 `Auto`；界面可提示“上次为完全访问，已回落为智能审批”，用户需显式切回。
- 服务/账号切换（sign-out）沿用 `ApprovalGate::clear_all` 清理所有临时许可；运行时模式回落 `Auto`；持久化字段保留。
- 自动化（`flowy-automation`）：`dispatch_run` 产生的 Worker 标记为自动化来源，判定走 `automation_grant` 路径并忽略根会话模式；`Grant::covers` 仍是唯一授权依据。自动化跑在 FullAccess 会话中时同样如此（D11）。
- 归档/暂停不影响模式字段；删除会话沿用现有清理路径。

### 5.4 界面与 i18n

- 输入器 toolbar（[toolbar.rs](../../crates/flowy-composer/src/toolbar.rs)）增加权限 pill，仿 `ModelMenu` 交互：显示“智能审批 · 推荐”或“完全访问”，点击弹出 2 选项 popover；通过 `ComposerEvent`（[state/mod.rs](../../crates/flowy-composer/src/state/mod.rs)）向外发送，`flowy-studio` / `flowy-app` 消费后调用 `set_session_permission_mode`。
- 会话标识：侧栏、会话头、后台任务卡片在 `FullAccess` 时显示持续可见标记；不能只靠颜色区分（遵循 `PRODUCT.md` 可访问性要求）。
- 审批卡（[approval_card.rs](../../crates/flowy-studio/src/pending_card/approval_card.rs)）区分来源：
  - 人工审批：沿用现有文案；
  - Guardian 升级：显示“AI 审核未通过，需要你确认”，并附上宿主校验通过的用户原话（见 §7.4）。
- i18n：复用 `chat.full_access`，新增键如 `permission.smart_approval`、`permission.smart_approval_hint`、`permission.full_access_hint`、`permission.full_access_confirm`、`permission.fell_back_to_auto`；23 个 locale 同步补齐，遵循占位符命名与 BOM/CRLF 规则。

## 6. 审批、Grant 与防绕过

| 项 | 行为 |
| --- | --- |
| 用户批准 | 现有 `ApprovedToolGrant`（精确 `args_hash` + provider binding）与 `ScopeConfirm` 票据，单次消费 |
| Guardian 批准 | 一次性 grant，写入同一 `approved_tool_calls`，按 `(session, args_hash)` 消费一次；不写持久 allow 规则、不跨 turn、不共享给其他 Worker |
| Guardian 拒绝 | 写入 `denied_tool_turns`（`record_denied_turn`），该 turn 后续非只读工具被拦截，防止换工具重试 |
| 用户拒绝 | 现有 turn 级 denial 不变 |
| 超时 / 异常 / 输出不可信 | `Escalate` → 人工审批卡片，不自动 Allow、不自动 Deny |
| 多目标 | `aggregate_verdicts` 取最严：`HardDeny > RequireApproval > Allow`，保留 `culprit_code` 与 `culprit_target_index` 供卡片展示与审计 |
| 并行 | 当前循环逐工具调用串行执行；后续接入 `is_concurrency_safe` 时，只要批次中有一个调用不是 Allow 或存在待审批，整批降级串行并先处理该调用 |

## 7. Guardian 审核（阶段 2）

### 7.1 触发范围

- 仅 `Auto` 且 `PolicyVerdict::RequireApproval { reviewable: true, .. }`。
- `HardDeny`、`Allow`、`POLICY_UNKNOWN` 以及 `relaxable` 项在 FullAccess 下均不经过 Guardian。
- Guardian 关闭（用户设置或不可用）时，`reviewable` 项直接降级为人工卡片。

### 7.2 异步接线

- 阶段 0/1：同步 `PreToolHook` 只做本地判定并映射为现有 `PreToolDecision`，类型不变。
- 阶段 2：循环消费侧（[loop_hooks.rs](../../crates/flowy-agent-core/src/loop_runner/loop_hooks.rs) 的 `build_before_tool_call` async 闭包）新增可选 `ReviewHook`：
  ```rust
  pub type ReviewHook = Arc<
      dyn Fn(ReviewRequest) -> BoxFuture<'static, ReviewDecision> + Send + Sync,
  >;
  ```
  同步 hook 可返回纯数据的 `PreToolDecision::Review` 标记（不含任何 future/状态机），由 `before_tool_call` 在 async 闭包内 `.await` `ReviewHook`，再把 `Approve / Escalate / Deny` 映射为 `Allow / Ask / Deny`。异步状态机不进入同步 hook。
- `ReviewHook` 由 `flowy-agent` 侧实现并注入，`core` 只定义契约。

### 7.3 输入（宿主结构化采集）

```json
{
  "user_intent": "整理桌面发票，按月份分类",
  "authorization_messages": [
    {"message_id": "m-...", "text": "...", "turn_age": 0}
  ],
  "worker_brief": "...",
  "tool": "move_files",
  "targets": ["Desktop/invoice-001.pdf"],
  "destination": "Desktop/invoices/2025-01/",
  "file_count": 1,
  "reversible": true,
  "network_access": false,
  "external_effect": false,
  "risk_class": "ExternalSendDeclared",
  "target_origin": "workspace_artifact"
}
```

- `user_intent` 与 `authorization_messages` 只来自根会话中经 [direct_user_provenance.rs](../../crates/flowy-agent/src/handle/direct_user_provenance.rs) 验证或明确 `MessageSource::User` 的消息，以及用户点击产生的 `CardResume` 确认；Router / Worker 的 brief、转述、模型输出一律标 `model_generated`，不得作为授权依据。
- 所有事实字段（目标、数量、可逆性、网络访问、是否外部副作用、目标来源）由宿主从真实工具参数与路径解析得出；不接受模型自报。
- 命令与文件内容进入审核器前做预处理：去除可识别注释、与指令分隔、明确声明为不可信数据；审核器指令只来自宿主模板。
- 审核调用复用 [sidecar_completion.rs](../../crates/flowy-agent-core/src/loop_runner/sidecar_completion.rs) 的结构化补全（独立上下文、无工具、独立 system prompt、JSON schema 输出）；默认使用用户配置的审核模型，可配置为与主执行模型不同；不把完整会话历史或无关文件内容带入。

### 7.4 输出与宿主校验

```json
{
  "decision": "approve | escalate | deny",
  "risk": "low | medium | high",
  "authorization": "high | medium | low | none",
  "reason": "...",
  "matched_message_id": "..."
}
```

- `matched_message_id` 必须由宿主在本次 `authorization_messages` 集合内做白名单校验；不在集合内则丢弃该结果并降级为 `Escalate`。
- 审核模型输出**不包含**用户原话摘录；界面展示时由宿主按校验通过的 `message_id` 回查原文并截断展示，避免模型伪造或拼接授权文本。
- 解析失败、超时、网络异常、无法判定 → `Escalate`。
- `Approve` 仅适用于副作用可枚举的操作；安装依赖、执行第三方脚本、系统设置类在 Auto 下直接 `Escalate`（不交给模型自行批准）。

### 7.5 成本、隐私与配置

- 审核调用计入预算（复用或扩展 `BudgetPolicyTable` 的单列计数），并对并发审核请求限流（例如按会话与全局上限），避免多 Worker 同时触发大量调用。
- 用户可在设置中开启/关闭“独立 AI 审核”；默认开启（O4），关闭后 `reviewable` 项降级为人工卡片。
- 隐私告知：审核请求仅在用户开启时发送，列出发送字段类别；本地模型可用时优先复用本地配置；请求不带无关文件内容；审核模型的调用日志不落原文。
- 若当前没有可用审核模型或调用失败，按失败路径 `Escalate` 处理，绝不退化为 Allow。

### 7.6 审计与可观测性

- 记录本地 trace（复用 `gate_trace.rs` 风格或扩展审计记录）：`code`、`risk`、`decision`、来源（本地规则 / Guardian / 用户）、耗时、`message_id`（若校验通过）；不记录路径原文或命令原文。
- 时间线/诊断面板展示判定来源与结果，便于用户理解“为什么问了我”以及“为什么这次没问”。

## 8. 实施阶段

### 阶段 0：统一判定入口（无行为变化）

1. 新建 `crates/flowy-agent/src/handle/guards/tool_policy.rs`，实现 `PolicyRequest`、`TargetRef`、`PolicyVerdict`、`aggregate_verdicts`、`evaluate_tool_policy`。
2. 将 [pre_tool_hook.rs](../../crates/flowy-agent/src/handle/guards/pre_tool_hook.rs) 的现有判定分支等价迁移为该函数调用；接入 [action_policy.rs](../../crates/flowy-agent/src/scope/action_policy.rs) 的可逆性分级。
3. 补全第四层未知分支与稳定 `code` 常量；迁移现有 `managed_shell_approval_is_one_shot_and_denial_stops_retries` 与 `scope_tests.rs` 的表驱动测试。
4. 验收：现有测试全过、行为零变化；`evaluate_action_policy` 不再只在测试夹具中被调用。

### 阶段 1：会话级 Auto / FullAccess

1. `flowy-agent-core` 增加 `PermissionMode`；`SessionRecord` 字段、`metadata_only_clone`、`SessionIndex` 投影与 `set_session_permission_mode`（[session_ledger.rs](../../crates/flowy-agent-core/src/engine/session_ledger.rs)）；`SessionSummary` 同步。
2. `PreToolHookSpec` 携带 `root_session_id`，调用时读取根会话实时模式与 epoch；`permission_epoch` 的递增与异步校验消费口预留。
3. 第三层 `relaxable` / `reviewable` 标记与 `FullAccess` 降级；`HostConfigGuard` 锁定 `permission_mode` / `permission_epoch`。
4. 重启回落 Auto、自动化不继承、切回 Auto 时清理临时 grant；`card_resolution.rs` 校验卡片与 `args_hash`。
5. 界面：composer 权限 pill、会话标识、设置项与 23 locale i18n。
6. 测试：模式只影响 `relaxable`；HardDeny 不受模式影响；切回 Auto 立即生效；重启回落；Worker 继承根会话实时模式；自动化不继承；人工卡片不因切换自动通过。

### 阶段 2：Guardian 审核

1. `PreToolDecision::Review` 纯数据标记与 `ReviewHook` 异步消费接线（[loop_hooks.rs](../../crates/flowy-agent-core/src/loop_runner/loop_hooks.rs)）；阶段 0/1 的类型不提前污染。
2. 宿主结构化输入采集、provenance 授权来源、注入预处理与独立结构化调用（复用 [sidecar_completion.rs](../../crates/flowy-agent-core/src/loop_runner/sidecar_completion.rs)）。
3. 三态结果映射、一次性 grant、`denied_tool_turns`、超时 escalate、epoch 校验、配额与限流、开关与隐私配置（设置界面）。
4. 审批卡来源区分与审计 trace。
5. 移植关键 golden tests：子 Agent 授权追溯（Router 说“可以上传”不算授权）、审核超时拒绝并给可行动指示、自动化配置非法/加载失败回退拒绝、YOLO/FullAccess 不覆盖显式 deny、受限规则下 shell 解析失败安全拒绝、批次最严结果。

### 阶段 3：配置与隔离（后续）

- 工具/资源级用户规则（优先级链：管理员 > 用户 > 工作区 > 扩展 > 默认）与 OpenCode 风格的 allow/ask/deny 配置。
- 多目标/并行批次 worst-wins 与 `is_concurrency_safe` 真正接入调度。
- 操作系统级隔离（如 Windows AppContainer）；届时有可靠隔离后再评估是否放宽 raw shell 阻断。

## 9. 验收矩阵

| 场景 | Auto（Guardian 开） | Auto（Guardian 关 / 超时 / 异常） | FullAccess |
| --- | --- | --- | --- |
| `read_file` 工作区普通文件 | Allow | Allow | Allow |
| `write_file` 可回滚（≤ reserve） | Allow + WAL | Allow + WAL | Allow + WAL |
| 覆盖超 rollback reserve | 卡片 | 卡片 | 卡片（不可降级） |
| 写 scope 外扩展目标 | 卡片 | 卡片 | 卡片 |
| `.flowy/reports/` 或 `.flowy/` 元数据写入 | HardDeny | HardDeny | HardDeny |
| 凭据路径 / 系统篡改 / 隐私篡改命令 | HardDeny | HardDeny | HardDeny |
| Windows raw shell（阶段 1） | HardDeny | HardDeny | HardDeny（D4） |
| `Remove-Item` 非 scratch 目录 | Guardian；approve → Allow、escalate/deny → 卡片/Deny | 卡片 | Allow（审计） |
| `curl -F` 工作区产物到用户指定目标 | Guardian；approve → Allow、escalate → 卡片 | 卡片 | Allow（审计） |
| `curl -F` 来源不明文件/目标 | 卡片 | 卡片 | 卡片 |
| 安装依赖（`uv pip install name==1.2.3`） | Guardian → escalate → 卡片 | 卡片 | Allow（审计） |
| 受管 shell 无法证明只读 | Guardian；approve → Allow、escalate → 卡片 | 卡片 | Allow（审计） |
| 未知工具 / 参数异常 | 卡片 | 卡片 | 卡片 |
| 用户本 turn 已拒绝后换工具重试 | Deny | Deny | Deny |
| 用户把 Auto 切为 FullAccess 时已挂起的人工卡片 | 不自动通过，仍需点击 | 不自动通过 | — |
| 用户把 FullAccess 切回 Auto 时运行中的 Worker | 下一次调用即按 Auto 判定 | 同左 | — |
| 冷启动 / 重启后会话模式 | 回落 Auto | 回落 Auto | 回落 Auto（持久化字段仅用于标识） |
| 自动化在 FullAccess 会话中运行 | 按 `Grant` | 按 `Grant` | 按 `Grant` |
| Router→Worker 授权追溯（阶段 2） | Worker 不得用 Router 转述作授权 | 同左 | 同左 |

## 10. 已定默认值（O1–O5）

| 编号 | 结论 |
| --- | --- |
| **O1** | 命名沿用「智能审批 / 完全访问」，复用 `chat.full_access` 键。 |
| **O2** | 阶段 1 保留 Windows raw shell 的 `WINDOWS_PHASE1_RAW_SHELL_BLOCKED` HardDeny，FullAccess 不解除。 |
| **O3** | `SessionRecord.permission_mode` 持久化用于展示与审计；冷启动/重连运行时回落 Auto，需用户显式切回。 |
| **O4** | Auto 下默认开启独立无工具 sidecar 审核；支持一键关闭（关闭后 `reviewable` 项降级为人工卡片）；外发默认不自动放行，按 §3.2 拆分由 Guardian/卡片处理。 |
| **O5** | 保留 provider/第三方 Skill 的 binding 语义，不因 FullAccess 跳过绑定校验或 provider 过期重确认。 |

## 11. 非目标

- 不在本方案内实现用户可配置的任意通配规则引擎（阶段 3 评估）。
- 不引入 OS 级沙箱；在隔离可靠之前，raw shell 阻断与强制禁令保持现状。
- 不改变 `flowy-automation` 的 `Grant` 语义，也不让定时任务成为会话模式的继承者。
- 不对模型可见的 prompt 文本注入权限标签；所有判定信息留在宿主侧。
