# 计划与交接

[← 文档总索引](../README.md)

## 按任务选择

- 当前实施范围见 [Router、交付契约与终态核验增量修复](router-delivery-contract.zh.md)，优先定位拒绝原因，按入口修复预检与后台查询。原全局方案仅供历史对照。
- 编辑已有 Word、Excel 和 PPT 时，先看 [Office 公共编辑引擎实施计划](office-editing.zh.md)，了解副本交付、原件覆盖和编辑核验边界。
- 完善 Excel 创建与副本编辑时，见 [Excel 工具完善方案](excel-tools.zh.md)，重点覆盖条件统计、操作预检、缓存核对与复杂工作簿兼容性。
- 权限模式与统一工具判定见 [会话权限模式与统一工具判定](session-permission-mode.zh.md)，覆盖 ToC 两档模式（Auto / FullAccess）、三层守卫收口、桌面双安全底线、Guardian 意图验签与自动化隔离边界。

- 维护已合入主分支的功能时，从[现行架构导航](../architecture/README.md)进入源码与测试。
- 定时任务看[绑定对话方案](scheduled-task-conversation-binding.zh.md)开头的已落地状态、设计差异与 V6 非目标边界。
- 资料库看[现行实施与验收记录](conversation-artifact-library-execution.zh.md)，需要产品原始约束时再看完整方案。
- Agent 的当前冻结边界与实机验证红线见 [BLOCKED · 现役冻结裁决总览](../architecture/flowy-v0/BLOCKED.md#现役冻结裁决总览)与[运行与验收环境红线](../architecture/flowy-v0/BLOCKED.md#运行与验收环境红线)。
- 工具链版本以 [rust-toolchain.toml](../../rust-toolchain.toml) 为准。[早期工具链对齐记录](https://github.com/Michael-Lfx/allo/blob/6ca616d5c9275d5c0dca55334a42d925a2950c72/flowy18_wip/docs/plans/rust-1.100-alignment.md)可从固定提交查阅。

历史实施稿按需追溯。[Local-First UI v2 设计与验收](https://github.com/Michael-Lfx/allo/blob/d3757f5e90246a39c8d021a673a12469c147d2e5/flowy18_wip/docs/plans/local-first-ui-v2.zh.md) · [ClawHub 市场实施计划](https://github.com/Michael-Lfx/allo/blob/d3757f5e90246a39c8d021a673a12469c147d2e5/flowy18_wip/docs/plans/clawhub-skill-market.md)。

早期本机助理的实施与实测见 [v0 证据账本](../architecture/flowy-v0/证据.md#1152-本机助理早期实测)。

## 计划与历史追溯

| 文档 | 状态 | 用途 |
| --- | --- | --- |
| [super-agent-ui-and-motion.zh.md](super-agent-ui-and-motion.zh.md) | 核心体验已实现，部分深改延后 | 先看[现役落地对照](super-agent-ui-and-motion.zh.md#0-2026-11-26-现役落地对照pr-492--featflowy-v1-integration)。初期侧栏、流程折叠与动效方案保留作设计参考。 |
| [scheduled-task-conversation-binding.zh.md](scheduled-task-conversation-binding.zh.md) | 已合入主干（PR #641 / #645，核心功能、UI 收尾与隔离真机双主题 E2E 视觉复核已通过；V6 外发明确不做） | 定时任务绑定对话：独立 agent 运行、结束后整块写回原对话、权限确认快照（列表内确认）、归档暂停与删除联动、对话内列表与全局页按对话分组 |
| [conversation-artifact-library-execution.zh.md](conversation-artifact-library-execution.zh.md) | 实施与验证中 | 代码链路、自动化证据、TC-01–35 与待完成原生/发行门禁 |
| [conversation-artifact-library.zh.md](conversation-artifact-library.zh.md) | 2026-11-21 原始计划，已进入实现 | 首页对话文件交付、自动归集、独立存储、共享预览与来源定位的原始约束 |
| [creation-studio-rebuild.zh.md](creation-studio-rebuild.zh.md) | 现行创作决策 D20–D27 | 四步工作台、每作品 SQLite、网关契约、任务恢复。替换 D15/D16 |
| [creation-script-format.zh.md](creation-script-format.zh.md) | 文本真源仍然有效 | 小说与剧本格式、项目会话写入、归一化与编辑冲突 |
| [creation-production-plan.zh.md](creation-production-plan.zh.md) | 已被 D20–D27 替换 | 历史：全局 JSON 账本与关键帧顺序 |
| [creation-cost-compliance-mvp.zh.md](creation-cost-compliance-mvp.zh.md) | D1–D14、D17–D19 仍有效 | 成本、合规。D15/D16 已作废 |
| [creation-task-breakdown.zh.md](creation-task-breakdown.zh.md) | 历史拆解 | M0 至 M4。静音三镜路径不再开工 |
| [agent-core-migration-handoff.md](agent-core-migration-handoff.md) | 已归档（迁移与主体收尾已完成） | 历史存档：agent 内核迁移后的收尾项记录（主体能力已并入主干） |
| [agent-observability-plan.md](agent-observability-plan.md) | 待确认 | 为每次 agent turn 增加本地可查询轨迹的最小方案 |
| [session-permission-mode.zh.md](session-permission-mode.zh.md) | 计划草案（2026-12-18 ToC 评审修订） | 会话级 Auto / FullAccess、统一 `evaluate_tool_policy` 与三层守卫收口、桌面双底线（外部目录 + 不可逆原件）、Guardian 意图验签与自动化独立授权边界 |
| [document-preview-dependencies.zh.md](document-preview-dependencies.zh.md) | 调研结论（2026-11-20） | GPUI CE / GPUI Web 中 PPTX、PDF、JPG 预览的依赖选型与兼容性 |
| [windows-build-rebase-pitfalls.md](windows-build-rebase-pitfalls.md) | 已验证（Windows，2026-11-26 增补热补丁） | Windows 上 rebase / 依赖 / MSVC 编译 / 跑测试 / `dx serve --hot-patch` 热补丁的踩坑与照抄命令 |
