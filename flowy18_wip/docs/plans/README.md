# 计划与交接

[← 文档总索引](../README.md)

## 按任务选择

- 维护已合入主分支的功能时，从[现行架构导航](../architecture/README.md)进入源码与测试。
- 定时任务看[绑定对话方案](scheduled-task-conversation-binding.zh.md)开头的实现状态和未验项。
- 资料库看[现行实施与验收记录](conversation-artifact-library-execution.zh.md)，需要产品原始约束时再看完整方案。
- Agent 的当前阻塞与实机验证边界见 [BLOCKED](../architecture/flowy-v0/BLOCKED.md)。
- 工具链版本以 [rust-toolchain.toml](../../rust-toolchain.toml) 为准。[早期工具链对齐记录](https://github.com/Michael-Lfx/allo/blob/6ca616d5c9275d5c0dca55334a42d925a2950c72/flowy18_wip/docs/plans/rust-1.100-alignment.md)可从固定提交查阅。

历史实施稿按需追溯。[Local-First UI v2 设计与验收](https://github.com/Michael-Lfx/allo/blob/d3757f5e90246a39c8d021a673a12469c147d2e5/flowy18_wip/docs/plans/local-first-ui-v2.zh.md) · [ClawHub 市场实施计划](https://github.com/Michael-Lfx/allo/blob/d3757f5e90246a39c8d021a673a12469c147d2e5/flowy18_wip/docs/plans/clawhub-skill-market.md)。

## 计划与历史追溯

| 文档 | 状态 | 用途 |
| --- | --- | --- |
| [super-agent-ui-and-motion.zh.md](super-agent-ui-and-motion.zh.md) | 核心体验已实现，部分深改延后 | 先看文内 §0 现役对照。初期侧栏、流程折叠与动效方案保留作设计参考。 |
| [scheduled-task-conversation-binding.zh.md](scheduled-task-conversation-binding.zh.md) | 实施中（2026-11-30，数据层、独立运行与写回、对话内入口与列表、归档删除联动已完成） | 定时任务绑定对话：独立 agent 运行、结束后整块写回原对话、权限确认快照、归档暂停与删除联动、对话内列表展示与验收用例 |
| [conversation-artifact-library-execution.zh.md](conversation-artifact-library-execution.zh.md) | 实施与验证中 | 代码链路、自动化证据、TC-01–35 与待完成原生/发行门禁 |
| [conversation-artifact-library.zh.md](conversation-artifact-library.zh.md) | 2026-11-21 原始计划，已进入实现 | 首页对话文件交付、自动归集、独立存储、共享预览与来源定位的原始约束 |
| [agent-core-migration-handoff.md](agent-core-migration-handoff.md) | 待启动 | agent 内核迁移后的收尾项、验收集与行为补齐项 |
| [agent-observability-plan.md](agent-observability-plan.md) | 待确认 | 为每次 agent turn 增加本地可查询轨迹的最小方案 |
| [local-agent-evidence.zh.md](local-agent-evidence.zh.md) | 已核对源码（2026-11-19） | 记录开源借鉴依据与 Flowy 采用范围 |
| [local-agent-design.zh.md](local-agent-design.zh.md) | 早期设计基线 | 统一入口、Router、pi-rust 任务运行和 GPUI 渲染，附历次讨论 |
| [local-agent-execution.zh.md](local-agent-execution.zh.md) | 早期执行与验收记录 | 设计审查、历史阶段、基线与任务书 |
| [document-preview-dependencies.zh.md](document-preview-dependencies.zh.md) | 调研结论（2026-11-20） | GPUI CE / GPUI Web 中 PPTX、PDF、JPG 预览的依赖选型与兼容性 |
| [windows-build-rebase-pitfalls.md](windows-build-rebase-pitfalls.md) | 已验证（Windows，2026-11-26 增补热补丁） | Windows 上 rebase / 依赖 / MSVC 编译 / 跑测试 / `dx serve --hot-patch` 热补丁的踩坑与照抄命令 |
