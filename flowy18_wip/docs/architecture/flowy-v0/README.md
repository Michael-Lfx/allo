# Flowy v0 证据与历史索引

开发从[现行架构导航](../README.md)进入。需要了解技术规则和平台限制时，查 [Flowy 文档总索引](../../README.md)与[开发规则](../../../AGENTS.md)。

| 要核对什么 | 看哪里 |
| --- | --- |
| 仍待决定和待实机验证 | [BLOCKED · 现役冻结裁决总览](BLOCKED.md#现役冻结裁决总览)（§1–§6，含 V6 明确不做、核验豁免与 stdio MCP 移除）与[运行与验收环境红线](BLOCKED.md#运行与验收环境红线)。 |
| 当前对话、工具和结果回传 | [现行架构导航](../README.md)与[工具扩展规范](../router-work-and-tool-extension.md)。 |
| 首轮对话反例与第二轮结果归属 | [实测证据 · 对话回传实测反例](证据.md#1151-对话回传实测反例)、[对话返修桌面验收记录](对话返修桌面验收记录.md)、[第二轮宿主契约与验收](第二轮契约与验收记录.md)。 |
| S2 公开回复和全文读取验收 | [PROGRESS](PROGRESS.md) 末尾的「S2 审查返修与 #555 基线同步」，以及 [PR #556](https://github.com/Michael-Lfx/allo/pull/556)。 |
| Shell、隔离与回收 | [跨平台沙箱记录](跨平台Shell沙箱与进程回收.md)和[本地回执验收脚本](accept.sh)。 |

## 历史方案

按需查阅[首版架构历史底稿](最终方案.md)、[实现对照](实现对照.md)、[开源参照](参照.md)、[初期产品一页纸](https://github.com/Michael-Lfx/allo/blob/d3757f5e90246a39c8d021a673a12469c147d2e5/flowy18_wip/docs/architecture/flowy-v0/%E4%B8%80%E9%A1%B5%E7%BA%B8.md)与[当时暂缓项](先记.md)。原[交接账本的 Git 快照](https://github.com/Michael-Lfx/allo/blob/d3757f5e90246a39c8d021a673a12469c147d2e5/flowy18_wip/docs/architecture/flowy-v0/%E4%BA%A4%E6%8E%A5%E7%BB%99%E4%B8%8B%E4%B8%80%E4%B8%AAagent.md)保存历史分支、任务书和检查记录，其中的操作指令对应各段当时的基线。

旧版完整索引、早期送审稿、V0 四阶段计划保存在[固定历史目录](https://github.com/Michael-Lfx/allo/tree/6ca616d5c9275d5c0dca55334a42d925a2950c72/flowy18_wip/docs/architecture/flowy-v0)。四阶段实施与验收可查[证据 · Phase 1–4 终验](证据.md#1127-phase-14-全链路落盘ui-门禁与真机启动终验2026-11-25)。

新增结论更新对应现行文档。实测记录保留构建基线、环境和可复跑入口，已完成任务通过 Git 或证据账本追溯。
