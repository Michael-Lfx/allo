# BLOCKED · 产品与架构冻结裁决清单

> 记录已拍板冻结的边界与非目标，避免后续开发者或 Agent 误撞已结案方向。`gpui-pre` / `gpui-kit` 平台能力缺口见 [`BLOCKED.md`](../../../BLOCKED.md)；规则强制器总表见 [`AGENTS.md`](../../../AGENTS.md)。

## 现役冻结裁决总览

| 编号 | 事项 | 状态 | 裁决结论与执行边界 |
| --- | --- | --- | --- |
| **§1** | 代码改动目标与构建入口 | ✅ **已拍板** | `flowy18_wip/` 为独立 GPUI 工作区（二进制入口 `cargo build -p flowy-desktop --bin flowy-app`）；日常迭代严禁误改根仓 Tauri/React（`crates/`、`ui/`、`apps/`） |
| **§2** | 全类型交付硬门与无核验器豁免边界 | ✅ **已拍板** | `.pptx` / `.docx` / `.xlsx` 强制走确定性核验报告与 sha256 校验（见 [`crates/flowy-agent/src/verify/mod.rs`](../../../crates/flowy-agent/src/verify/mod.rs)）；尚无核验器的已知类型（`csv` / `pdf` / `md` / `txt` / `json` / `html`）走显式豁免表（`EXEMPT_NO_VERIFIER_V0`，见 [`crates/flowy-agent/src/delivery/exemption_policy.rs`](../../../crates/flowy-agent/src/delivery/exemption_policy.rs)）并在 `delivery/events.jsonl` 写审计记录；未入表的未知扩展名默认 `DELIVERY_NOT_VERIFIED` 阻断（见 [`crates/flowy-agent/src/publish_tool.rs`](../../../crates/flowy-agent/src/publish_tool.rs)） |
| **§3** | V6 外发通道、执行环境与未来移动端定位 | 🚫 **明确不做** | **V6 外发通道（SMTP / Webhook / 企业微信 / 飞书 / Discord 发送）明确不做**，永久停在本地交付门与核验结论卡层；**用户电脑是唯一执行与数据环境**（不上云电脑和云任务）；未来自研移动 App 定位为本机出站加密中转映射客户端 |
| **§4** | `persona.rs` 个性化注入边界 | ⏸️ **部分暂缓** | `Personalization` UI 与 `@knowledge` 知识库引用已上线，**仅 `Profile` 注入 Agent system prompt 暂缓**，未获重新拍板前不接 prompt 注入 |
| **§5** | 用户自配本地 stdio MCP | 🗑️ **已移除** | 2026-12-03 已移除本地 stdio MCP；`flowy-mcp` 仅保留内置联网工具使用的 `remote` 客户端，带鉴权的通用远程 MCP 暂不在当前范围（历史参考见 [`mcp-client.md`](../mcp-client.md)） |
| **§6** | 下阶段非阻塞架构演进项 | 📋 **排期中** | Windows AppContainer 强制隔离按需顺位推进；首个可执行 Skill `ToolProvider`（`SkillToolProvider` / `skill_run_script`，见 [`crates/flowy-agent/src/skill_tools.rs`](../../../crates/flowy-agent/src/skill_tools.rs)）已在 `AgentHandle::new`（[`crates/flowy-agent/src/handle/mod.rs`](../../../crates/flowy-agent/src/handle/mod.rs)）注册，其余扩展 Provider 与 `ScopeConfirmCard` 实时审批触发流仍未接线；`ScrollArea` 全域迁移已收口（仅 `overlays/popover.rs` 保留 1 处 `#[expect]` 特例） |

## 运行与验收环境红线

1. **隔离用户数据，绝不碰日用目录**：`flowy-app.exe`（[`crates/flowy-desktop/src/main.rs`](../../../crates/flowy-desktop/src/main.rs) + [`crates/flowy-app/src/session.rs`](../../../crates/flowy-app/src/session.rs)）默认数据根为 `%APPDATA%\FlowyStudio\data`（旧 `%APPDATA%\Flowy\Flowy\data` 经 [`crates/flowy-desktop/src/migration.rs`](../../../crates/flowy-desktop/src/migration.rs) 校验并只读封存）。所有真机 E2E 必须走 `-DataMode IsolatedDir`（`FLOWY_E2E_ISOLATED=1` + 独立 `FLOWY_DATA_DIR`），跑完立刻清零临时目录与任何临时复制的 `auth/`。
2. **OS 前台物理键盘遍历限制**：非交互自动化会话（`fg=0`）无法向实机桌面窗口投递 OS 硬件 `Tab` / `Shift-Tab` / `Enter` 键击；焦点流转与触发由无头 `#[gpui::test]` 与 Windows UIA 控件定位覆盖，涉及全局焦点大改时须在真实前台桌面补验一次键盘遍历。
