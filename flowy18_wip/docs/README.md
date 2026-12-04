# Flowy 文档索引

从 [开发规则](../AGENTS.md) 和下表选择与当前任务直接相关的一行，再核对对应源码和测试。

## 分类

| 分类 | 何时读 | 入口 |
| --- | --- | --- |
| 模块职责与命名规范 | **新建文件、拆模块或命名类型/变量前**：职责分层决策树、命名红线、领域词表与拆分准绳 | [conventions.md](conventions.md) |
| GPUI 迁移 | **写任何 GPUI 代码前**：依赖锁定、输入控件、键上下文、布局陷阱、热补丁机制 | [gpui-pre-and-kit.md](gpui-pre-and-kit.md) |
| Windows 开发与热补丁 | **Windows 开发者与 Agent 首读**：`dx serve --hot-patch` 启动与排坑、编译/测试环境、rebase 踩坑 | [plans/windows-build-rebase-pitfalls.md](plans/windows-build-rebase-pitfalls.md) |
| 对话、后台任务、工具与交付 | 了解当前实现、修改入口和证据位置 | [架构与决策](architecture/README.md) |
| 在途功能与验收 | 查定时任务、资料库和行业能力的具体待办 | [计划索引](plans/README.md) · [架构待办](architecture/flowy-v0/BLOCKED.md) |
| 依赖许可 | 查看预览引擎回退字体的分发声明 | [预览字体许可](licenses/preview-fonts/README.md) |

<details>
<summary>历史资料与实验</summary>

- [Flowy v0 证据与历史索引](architecture/flowy-v0/README.md)
- [pi-rust loop 迁移实验与日志](pi-loop/README.md)
- [云端模型目录早期验证](cloud-model-catalog/README.md)
- [其它历史归档](archive/README.md)

</details>

## 维护规则

1. 优先更新已有的权威说明。新增文档放入相应分类，只有新的长期主题需要添加本页入口。
2. 文档内链接使用相对路径；跨分类引用用 `../<分类>/<文件>.md`。
3. 已完成计划、交接稿和日志按需查阅。稳定结论更新到现行说明，分类索引标出历史状态，保留所需原始证据。
