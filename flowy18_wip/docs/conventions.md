# Flowy 1.8 模块职责与命名规范

[← 文档总索引](README.md) · [开发规则与 Crate 总表](../AGENTS.md)

面向所有开发者与编程 Agent 的长期不变量规范。只记职责决策、命名红线与不可静态化判断；所有自动化静态拦截与报错指路由 [`scripts/check-fast.mjs`](../scripts/check-fast.mjs) 与 [`clippy.toml`](../clippy.toml) 实时执行，本文不复读脚本源码与白名单明细。

## 1. 新代码放哪（职责定位决策树）

1. **无业务状态的通用控件、令牌、图标、主题/交互 traits 与窗口原语** → `flowy-ui`（按 `tokens/`、`icons/`、`traits/`+`prelude`、`components/`、`window/` 五层落位，零业务 crate 依赖）。
2. **零 GPUI 的跨界面只读模型、路径安全端口与诊断/看板 DTO** → `flowy-studio-ports`（零 `gpui*`/`flowy-ui`/`flowy-i18n`/`flowy-shell` 依赖）。
3. **独立 UI 领域特性 crate** → `flowy-library`（资料库/预览/Markdown）、`flowy-composer`（首页/对话统一输入器）、`flowy-board`（进度看板/调用时间线）；三者严禁反向依赖 `flowy-studio`/`flowy-app`/`flowy-shell`/`flowy-desktop`。
4. **会话主时间线、`WorkbenchDrawer` 独立抽屉、待处理卡与可复用 `AutomationManagerView`** → `flowy-studio`（不直接碰宿主外壳 `flowy-app`/`flowy-shell` 或鉴权/云同步状态）。
5. **应用壳装配、导航、鉴权、通知、设置、技能、个性化、云同步、OTA 与后台线程托管** → `flowy-app`（后台 OS 线程统一经 [`app/runtime/background_worker.rs`](../crates/flowy-app/src/app/runtime/background_worker.rs) 派生，禁裸 `std::thread::spawn`）。
6. **领域内核、协议、存储、沙箱与平台能力** → 对应下沉 crate（`flowy-agent-core`/`flowy-agent`/`flowy-agent-store`/`flowy-skills`/`flowy-mcp`/`flowy-ota`/`flowy-auth`/`flowy-net`/`flowy-shell`/`flowy-automation` 等，总表见 [`AGENTS.md`](../AGENTS.md)）。

## 2. 命名铁律（命名即职责）

- **模块与文件名（`snake_case`）**：按领域对象或具体行为命名；泛名文件/目录（`utils`/`helpers`/`misc`/`common`/`manager`/`data`/`extra`/`more`/`part<N>` 等）由 [`scripts/lib/module-naming.mjs`](../scripts/lib/module-naming.mjs) 硬拦。`types.rs` 仅限极小共享协议域且控制在 ~300 行内；新建模块建议顶部用一句 `//!` 写明职责与非职责。
- **类型、函数与变量**：禁空泛类型后缀（`FooManager`/`BarHelper`/`BazUtil`/`XxxData`/`XxxInfo`），改用精准角色词（`Registry`/`Store`/`Coordinator`/`Policy`/`Snapshot`/`Projection`/`Guard`）。占位变量名由 [`clippy.toml`](../clippy.toml) 编译期硬拦；跨多行作用域同样避免用 `val`/`res`/`obj`/`item`/`d`/`v` 替代业务名。合法短名仅限几何（`x`/`y`/`w`/`h`）、循环下标（`i`/`j`）、单行闭包（`|(k, v)|`）及约定缩写（`cx`/`ui`/`id`/`url`/`cwd`/`ota`/`llm`）。
- **Flowy 统一领域词表**（禁同义混造）：`Session`（会话）、`Turn`（单轮交互）、`Work`（后台派发任务）、`Deliverable`（可交付产物）、`Composer`（输入编排区）、`Drawer`（右侧工作台抽屉）、`CaptionBar`（窗口标题栏）、`TopBar`（44px 导航顶栏）。

| 避免（模糊 / 敷衍） | 推荐（领域职责清晰） |
| --- | --- |
| `controls.rs` / `chrome.rs` / `more.rs` | `form_controls/` / `segmented_tabs.rs` / 拆至 `auth/`、`notifications/` |
| `io_helpers.rs` / `search/common.rs` | `file_open_guard.rs` / `search/query_normalization.rs` |
| `board_part2.rs` / `view_extra.rs` | `board/global/filter_bar.rs` / `board/session/timeline.rs` |
| `struct SessionManager` / `struct SkillData` | `struct SessionRegistry` / `struct SkillCatalogSnapshot` |
| `fn handle_data(stuff)` / `let helper = ...` | `fn parse_manifest(raw_json)` / `let pending_deliverables = ...` |

## 3. 拆分、可见性与测试组织准绳

- **按职责拆，不按行数硬切**：单模块同时承担 ≥2 个正交职责（如状态机 + 复杂弹窗渲染 + 持久化）时按子职责拆分，禁止为凑行数机械切出 `*_part2.rs`/`*_extra.rs`。新建/重构生产文件建议 300–600 行，超过 600 行复核职责，超 800 行由 [`scripts/lib/architecture-gates.mjs`](../scripts/lib/architecture-gates.mjs) 输出非阻断 `[WARN]` 软提醒。
- **目录模块 `mod.rs` 可见性红线**：`foo/mod.rs` 中的私有项天然对所有 `foo/*` 子模块可见；**切勿为给子模块复用而在 `foo/mod.rs` 写 `pub(super)`**（在顶层 `src/foo/mod.rs` 内 `super` 指向 crate 根，等价于静默扩权为 `pub(crate)`）。仅在嵌套 `parent/foo/mod.rs` 需单向暴露给 `parent` 时用 `pub(super)`，顶层跨模块暴露显式写 `pub(crate)`。
- **黑盒/白盒测试分层**：纯公开 API 集成测试落 `crates/<crate>/tests/<domain>.rs`（绝不为外置测试将私有项放宽为 `pub`；含 `tests/` 的 crate 提 PR 前禁只跑 `--lib`）；白盒测试留 `src/` 侧，超 ~200 行经 `#[cfg(test)] mod tests;` 外置至 `tests.rs` 或 `*_tests.rs`。
- **共享测试夹具边界**：`tests/common/mod.rs` 仅放 ≥2 个测试文件复用的辅助代码；临时目录优先复用各 crate 共享原语（如 [`crates/flowy-studio/src/test_support.rs`](../crates/flowy-studio/src/test_support.rs) 的 `temp_test_path`）。
- **提交前门禁**：在 `flowy18_wip/` 运行 `bun scripts/check-fast.mjs` 与受改动 crate 的 `cargo clippy -p <crate> --all-targets --locked -- -D warnings`。

## 4. UI 变更第一性原理五问自检与 L2 审查卡口

每次涉及 UI crate 的 PR，在提交与独立 L2 审查前逐条过五问（静态红线同步由 `bun scripts/check-fast.mjs` 自动拦截）：

1. **是否优先复用 `flowy-ui` 共享原语与 `cx.theme()` 令牌？** 能在 `flowy-ui` 直接复用或最小参数扩展的绝不在业务 crate 另起炉灶，禁裸色、裸字体、裸可点击 `div`。
2. **是否优先用纯渲染函数 / `RenderOnce` 而非扩充 `StudioPanel`/`FlowyApp` 或重型 `Entity`？** 避免向宿主 God Struct 追加 `impl` 方法或传统 `.render()`。
3. **状态是否最小且保持单一真源？** 新增字段须确实无法由现有读模型派生，避免父子视图、派生缓存与持久化层出现同步镜像。
4. **是否零反向依赖与零投机预留代码？** 严格遵守第 1 节单向分层 DAG，不含未接线死代码、空抽象或多余兼容层。
5. **净代码量与职责边界是否收敛？** 净增代码克制；若触发 800 行非阻断 `[WARN]`，评估是否应按子职责拆解，且清理不再违例的只减不增历史白名单。

> **L2 审查卡口**：非琐碎 UI 变更（`>150` 行，或新增模块/共享原语/状态机/跨 crate 边界/持久化交互）不可仅凭单测或 E2E 全绿放行，须由独立只读审查者对照五问与 `bun scripts/check-fast.mjs` 结果清零全部 `[Required]` 后方可合入。
