# 架构与决策

[← 文档总索引](../README.md)

## 现行导航

以下状态核对到 `origin/main@1ec409165`（已完成 Stage 2B Wave 5/6 PR #663–#666：`STUDIO_PANEL_LEGACY_ALLOWLIST` 与 `FLOWY_APP_LEGACY_ALLOWLIST` 双清零、`WorkbenchDrawer` 独立抽屉实体、`AutomationManagerView` 由 `FlowyApp` 直挂及壳层控制器模块化）。修改功能时以对应入口和回归测试为准。

| 要改什么 | 先看什么 |
| --- | --- |
| UI 基础层、主题组件与独立特性 Crate | [UI 契约与令牌](../../DESIGN.md) · [模块职责与五问门禁](../conventions.md) · [flowy-ui 入口](../../crates/flowy-ui/src/lib.rs) · [GlobalTheme/ActiveTheme](../../crates/flowy-ui/src/traits/active_theme.rs) · [prelude](../../crates/flowy-ui/src/prelude.rs) · [零 GPUI 端口层](../../crates/flowy-studio-ports/src/lib.rs) · [统一输入器](../../crates/flowy-composer/src/lib.rs) · [工作台抽屉实体](../../crates/flowy-studio/src/drawer/workbench/mod.rs)。 |
| 应用壳装配、导航与定时任务管理页 | [FlowyApp 宿主](../../crates/flowy-app/src/app/mod.rs) · [顶栏/侧栏/快搜导航](../../crates/flowy-app/src/app/navigation.rs) · [页面渲染路由](../../crates/flowy-app/src/app/render.rs) · [自动化运行时](../../crates/flowy-app/src/app/runtime/automation_runtime.rs) · [独立 AutomationManagerView](../../crates/flowy-studio/src/automation_manager/mod.rs)（由 `FlowyApp` 直挂于 `Section::Automation`，不再经过 `StudioPanel`）。 |
| Router、Worker、能力发现、ToolProvider 扩展 | [工具扩展规范](router-work-and-tool-extension.md) · [工具注册](../../crates/flowy-agent/src/handle/router.rs) · [ToolProvider](../../crates/flowy-agent-core/src/tools/provider.rs)。现有注册、延迟发现、审批和版本绑定可供后续执行扩展复用。 |
| MCP 历史设计 | [MCP 客户端架构（已移除）](mcp-client.md)。用户自配 stdio MCP 已移除；当前只保留内置联网工具的远程 MCP 子集。 |
| 会话、目录、待处理卡与结果归属 | [对话提交](../../crates/flowy-studio/src/panel/submit.rs) · [待处理卡](../../crates/flowy-studio/src/pending_card/mod.rs) · [提醒与卡片定位](../../crates/flowy-studio/src/panel/coordination.rs) · [后台动作执行器](../../crates/flowy-studio/src/work_action_runner.rs) · [Worker 结果投递](../../crates/flowy-agent/src/handle/work_events.rs) · [会话投影与结果对齐](../../crates/flowy-agent/src/handle/mod.rs) · [历史水合](../../crates/flowy-agent/src/handle/observer.rs) · [单一路径安全校验](../../crates/flowy-agent/src/local_path.rs) · [Studio 路径端口](../../crates/flowy-studio-ports/src/local_path.rs) · [延迟队列](../../crates/flowy-agent/src/handle/queue.rs) · [后台任务窗格](../../crates/flowy-studio/src/router_works/mod.rs)。#555 改为会话优先绑定目录；#556 让已提交结果直接回原问题；#572 隔离 `legacy_fallback` 与未归属结果不跨轮误投；#573/#575 收口 `flowy_agent::local_path` 单一路径安全校验并退役 `Standard` 双发送路径（提供 `continue_legacy_in_new_chat` 新对话交接，同时保留 `draft_target == None` 历史回放）。 |
| 进度看板、诊断抽屉与外部打开 | [看板入口与总览](../../crates/flowy-board/src/view/mod.rs) · [单会话态势与操作](../../crates/flowy-board/src/session_view/mod.rs) · [调用时间线共享内核](../../crates/flowy-board/src/calls_timeline/mod.rs) · [诊断抽屉](../../crates/flowy-studio/src/drawer/diag_view/mod.rs) · [默认应用打开规则](../../crates/flowy-agent/src/artifact_store/storage_io.rs)。修改时核对筛选、窄窗布局及外部打开的允许和拒绝用例。 |
| 验核和资料库 | [验核实现](../../crates/flowy-agent/src/verify/mod.rs) · [交付门禁](../../crates/flowy-agent/src/delivery.rs) · [资料库视图](../../crates/flowy-library/src/view/mod.rs) · [资料库实施和待验收记录](../plans/conversation-artifact-library-execution.zh.md)。 |
| Shell、目录隔离与取消 | [Shell 策略](agent-shell-strategy.md) · [沙箱能力和 Windows 可行性](flowy-v0/跨平台Shell沙箱与进程回收.md)。Linux 与 macOS 已接 OS 后端，Windows 产品仍上报 Degraded。 |
| 唤醒队列与旧数据迁移 | [Wake 队列](../../crates/flowy-shell/src/wake.rs) · [启动监听](../../crates/flowy-app/src/app/bootstrap.rs) · [旧数据迁移](../../crates/flowy-desktop/src/migration.rs)。#571 将 `wake.request` 收口为启动期 `drain_legacy_wake_once` 一次性排空，250ms 轮询只扫 `wake/`；#569 支持 Windows 目录联接重定向旧数据安全迁移。 |
| 技能市场、安装与本地导入 | [市场实现](../../crates/flowy-skills/src/market.rs) · [安装状态机与审核门禁](../../crates/flowy-skills/src/install.rs) · [技能页](../../crates/flowy-app/src/app/skills/mod.rs) · [技能控制与导入](../../crates/flowy-app/src/app/skills/controller.rs)。#557 调整市场、安装与试用入口，#558 新增本地技能包导入和内置技能创建器。 |
| 仍待补验的范围 | [BLOCKED](flowy-v0/BLOCKED.md) §§5–8。真实云端、前台物理键盘与 Windows AppContainer 生产接入各有验收边界；§5 已锁定 **V6 外发通道明确不做**，用户电脑为唯一执行与数据环境（不上云电脑和云任务），未来自研移动 App 定位为本机出站加密中转映射客户端。 |

## 按需追溯

- [Flowy v0 证据索引](flowy-v0/README.md) 按需导向待验项、验收记录和早期架构历史。
- [开发与验收账本](flowy-v0/PROGRESS.md) 可定位当时的提交和夹具。查 S2 用末尾「S2 审查返修与 #555 基线同步」。
- [Agent 内核迁移记录](agent-core-migration.md) 记录从 dsh-rs 到 `flowy-agent-core` 的过程。
