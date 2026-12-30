# Flowy PA 贡献规范

## 开工和提交

1. 阅读 [AGENTS.md](AGENTS.md)、[分工](docs/TEAM.md)和[验收矩阵](docs/TDD.md)。新端的工作区、清单与锁都从仓库根规划。使用 Git 和 Bun，现阶段只需要 Git 工程检查。不得引用其他工作树中的构建、账号或缓存。
2. 取最新 `origin/main-latest`，按 [README](README.md) 为功能分支创建独立工作树。PR 目标为 `main-latest`。合入前按目标基线正常 rebase 并重验。不得强推、跳钩子、绕保护或将本分支的整树清理合入 `main`。
3. 在仓根用 `bun scripts/setup-git-attribution-hooks.mjs` 启用仓库 Git 钩子。使用实际负责人的 Git 身份与 Conventional Commits。不得使用机器人或模型身份署名、代签或附加 AI 署名尾注。检查最后五次提交与本次总差异。
4. 依赖、资源或上游代码进入前核对许可证、提交版本、来源路径和使用范围，保留适用声明。技术方案前置结论和验证方法，历史依据以固定提交保存。链接使用仓内相对地址，跨版本证据使用固定提交。详见[原技术方案写作规范](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/docs/contributing/technical-solution-standard.zh.md)。

## 验证与审查

- 首个反例、同输入复验、受影响消费者和未覆盖项随 PR 交接。重型构建及基准串行。CI 未执行、取消或跳过必跑项均不得写成通过。
- 本仓 PR 允许作者独自签收、在条件满足后自行合并，不强制另找非作者。签收须附同一候选 SHA 的证据、失败及复验、未测与风险；仅文档变更说明核对方法。未做独立复验如实写明，不作为 PR 额外门槛，但不能据此宣称专项、安装或发布验收通过。
- 自行合并前确认最新 `origin/main-latest` 基线（正常 rebase）、必跑 CI 在同一候选 SHA 全绿、无冲突且满足分支保护；候选变更后须重验。禁止绕保护、跳钩子、强推。专项、安装与发布验收仍按各自规则执行。
- 当前可运行 `bun test scripts/check-git-attribution.test.mjs` 和 `git diff --cached --check`。提交与推送均验署名。推送另查分支差异空白错误。PA 编译、打包、类型验证与 CI 的接入属于任务 00，尚无产品测试可运行。
- 后续 Rust 使用 fmt、check、test 和 Clippy。前端使用 Bun，检查类型、双语、主题、样式、交互与桌面边界。界面可见文本具备中英文，深浅主题都检查，测试数据不得进入生产。变更身份、计费时单独审查，不和无关样式改动混合。
- 数据迁移、身份授权、安全与进程权限、打包资源、签名、更新和发布必须先确认范围。用户数据和原件不得作为测试夹具。见 [SECURITY.md](SECURITY.md) 和 [行为准则](CODE_OF_CONDUCT.md)。
