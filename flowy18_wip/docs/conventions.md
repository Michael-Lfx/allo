# Flowy 1.8 模块职责与命名规范

[← 文档总索引](README.md) · [开发规则与 Crate 总表](../AGENTS.md)

面向所有开发者与编程 Agent 的长期不变量规范。只记稳定边界与命名红线，不抄易过时的文件明细树；各 crate 一句话职责以 [`AGENTS.md`](../AGENTS.md) 为唯一真源。

## 1. 新代码放哪（职责定位决策树）

1. **无业务状态的通用控件、令牌、图标、主题/交互 traits 与窗口原语** → `flowy-ui`（按 `tokens/`、`icons/`、`traits/`+`prelude`、`components/`、`window/` 五层落位，严禁反向依赖任何业务 crate）。
2. **零 GPUI 的跨界面只读模型、路径安全端口与诊断/看板 DTO** → `flowy-studio-ports`（零 `gpui*`、`flowy-ui`、`flowy-i18n` 与 `flowy-shell` 依赖）。
3. **独立 UI 领域特性 crate** → `flowy-library`（资料库、受限本地/Office/PDF 预览与 Markdown 渲染）、`flowy-composer`（首页/对话统一输入编排器、补全弹层、草稿与缩略图）、`flowy-board`（全局/单会话进度看板、零全局交互图表与共享调用时间线）；三者严禁反向依赖 `flowy-studio` / `flowy-app` / `flowy-shell` / `flowy-desktop`。
4. **会话主时间线、`WorkbenchDrawer` 独立抽屉、待处理卡与可复用 `AutomationManagerView`** → `flowy-studio`（依赖 `flowy-ui` / `flowy-i18n` / `flowy-studio-ports` 与三大特性 crate，不直接碰宿主外壳 `flowy-app` / `flowy-shell` 或鉴权/云同步状态）。
5. **应用壳装配、导航顶栏/左侧栏/快搜/账号、鉴权、通知、设置、技能、个性化、云同步、OTA 与后台线程托管（含直挂 `AutomationManagerView`）** → `flowy-app`（后台 OS 线程统一经 [`app/runtime/background_worker.rs`](../crates/flowy-app/src/app/runtime/background_worker.rs) 派生，禁止裸 `std::thread::spawn`）。
6. **领域内核、协议、存储、沙箱与平台能力** → 对应下沉 crate（`flowy-agent-core` / `flowy-agent` / `flowy-skills` / `flowy-mcp` / `flowy-ota` / `flowy-auth` / `flowy-net` / `flowy-shell` / `flowy-automation` 等，完整清单见 [`AGENTS.md`](../AGENTS.md)）。

## 2. 命名铁律（命名即职责）

### 模块与文件名（snake_case）

- **按领域对象或具体行为命名**：打开目录即可看出该文件管什么、不管什么。
- **静态门禁硬禁泛名文件/目录**（由 [`scripts/lib/module-naming.mjs`](../scripts/lib/module-naming.mjs) 随 pre-push 与 CI 自动拦截）：禁止新建 `util(s)`、`helper(s)`、`misc`、`common`、`manager`、`data`、`extra`、`more`、`temp`、`tmp`、`stuff`，以及 `*_util(s)`、`*_helper(s)`、`*_misc`、`*_common`、`*_extra`、`part<N>` / `*_part<N>` 机械拆分名（全仓零历史豁免）。
- **`types.rs` 边界**：仅允许极小共享协议/DTO 域使用且控制在 ~300 行内；一旦膨胀须按业务实体独立命名，禁止变成杂物抽屉。
- **建议顶部 `//!` 职责说明**：新建模块顶部用一句 `//!` 写明「负责什么 / 不负责什么」。

### 类型、函数与变量

- **禁空泛类型后缀**：避免 `FooManager`、`BarHelper`、`BazUtil`、`XxxData`、`XxxInfo`；改用精准角色词（`Registry`、`Store`、`Coordinator`、`Policy`、`Snapshot`、`Projection`、`Guard`）。
- **禁敷衍占位变量**：[`clippy.toml`](../clippy.toml) 已通过 `disallowed-names` 在编译器层硬拦 `foo`/`baz`/`quux`/`helper(s)`/`util(s)`/`manager`/`mgr`/`misc`/`stuff`/`dummy`/`thing(s)` 等占位名；跨多行作用域同样避免用 `val`/`res`/`obj`/`item`/`d`/`v` 替代业务语义名。
- **合法短名边界**：几何/布局（`x`/`y`/`w`/`h`）、循环下标（`i`/`j`）、单行闭包映射（`|(k, v)|`）、已约定缩写（`cx`/`ui`/`id`/`url`/`cwd`/`ota`/`llm`）。
- **Flowy 统一领域词表**（禁止同义混造）：`Session`（会话）、`Turn`（单轮交互）、`Work`（后台派发任务）、`Deliverable`（可交付产物）、`Composer`（输入编排区）、`Drawer`（右侧工作台抽屉）、`CaptionBar`（窗口标题栏）、`TopBar`（44px 导航顶栏）。

| 避免（模糊 / 敷衍） | 推荐（领域职责清晰） |
| --- | --- |
| `controls.rs` / `chrome.rs` / `more.rs` | `form_controls/` / `segmented_tabs.rs` / 拆至 `auth/`、`notifications/` |
| `io_helpers.rs` / `search/common.rs` | `file_open_guard.rs` / `search/query_normalization.rs` |
| `board_part2.rs` / `view_extra.rs` | `board/global/filter_bar.rs` / `board/session/timeline.rs` |
| `struct SessionManager` / `struct SkillData` | `struct SessionRegistry` / `struct SkillCatalogSnapshot` |
| `fn handle_data(stuff)` / `let helper = ...` | `fn parse_manifest(raw_json)` / `let pending_deliverables = ...` |

## 3. 拆分与测试组织准绳（按职责拆，不按行数硬切）

- **职责优先**：当单模块同时承担 ≥2 个正交职责（如数据状态机 + 复杂弹窗渲染 + 持久化）时拆分；禁止为凑行数机械切出 `*_part2.rs` / `*_extra.rs`。
- **体量复核信号与 800 行非阻断软提醒**：新建或重构的生产文件（不含 `#[cfg(test)]`）建议保持在 **300–600 行**；超过 **600 行**作为职责复核信号，检查是否存在多职责混写；UI 架构相关 crate 的单文件生产代码超过 **800 行**时，由 [`scripts/lib/architecture-gates.mjs`](../scripts/lib/architecture-gates.mjs) 的 `inspectProdFileSizeWarnings` 输出非阻断 `[WARN]` 软提醒（默认 1 行汇总超限数量与 Top 3，传 `--verbose-warnings` 展开全部列表，不影响 CI 退出码；CI 仅硬卡 `inspectGodStructSpread`、`inspectCrateLayerDag`、`inspectLegacyThemeRender`、`inspectModuleNaming` 等真架构红线；禁止为规避提醒机械切出 `*_part2.rs` / `*_extra.rs`，必须按子职责或独立组件拆解）。
- **目录模块 `mod.rs` 可见性红线**：`foo/mod.rs` 中的私有项天然对所有 `foo/*` 子模块可见；**切勿为给子模块复用而在 `foo/mod.rs` 写 `pub(super)`**（在 `foo/mod.rs` 内 `super` 指向 `foo` 的父模块，在顶层 `src/foo/mod.rs` 等价于静默扩成 `pub(crate)`）。仅在嵌套 `parent/foo/mod.rs` 需单向暴露给 `parent` 时使用 `pub(super)`，顶层模块确需跨模块暴露时显式写 `pub(crate)`。
- **黑盒/白盒测试分层**：纯公开 API 测试放 `crates/<crate>/tests/<domain>.rs`（独立集成测试 target，迭代期支持 `cargo test -p <crate> --test <target>` 秒级单跑；**绝不为外置测试将私有项放宽为 `pub`**；提交前完整门禁对含 `tests/` 的 crate 禁带 `--lib`）；白盒内部测试留 `src/` 侧，超 ~200 行经 `#[cfg(test)] mod tests;` 外置到 `tests.rs` 或 `*_tests.rs`，目录化子模块避免巨型内联 `mod sub { ... }`。
- **共享测试夹具边界**：`tests/common/mod.rs` 仅放 **≥2 个测试文件复用**的辅助代码，单消费者辅助放回对应测试文件；测试临时目录优先复用各 crate 共享原语（如 `crates/flowy-studio/src/test_support.rs` 的 `temp_test_path`），禁写重复 `std::env::temp_dir().join(...)` 样板。
- **提交前门禁**：在 `flowy18_wip/` 下运行 `bun scripts/check-fast.mjs`（[`scripts/check-fast.mjs`](../scripts/check-fast.mjs)，覆盖 UI 契约、架构防膨胀硬门禁、Docs/ScrollArea/活文档路径门禁与 `rustfmt`）与 `cargo clippy -p <crate> --all-targets --locked -- -D warnings`（全仓验证用 `--workspace`）。

## 4. UI 变更第一性原理五问自检与 L2 审查卡口

每次涉及 UI crate（`flowy-ui`、`flowy-studio`、`flowy-app`、`flowy-desktop`、`flowy-shell`、`flowy-i18n` 及拆出的只读端口/特性 crate）的 PR，在提交与 L2 独立审查前都必须逐条过以下五问，并同步通过 [`scripts/lib/architecture-gates.mjs`](../scripts/lib/architecture-gates.mjs) 的自动化门禁：

1. **`flowy-ui` 共享原语与 `GlobalTheme` 是否已优先复用？** 所需的控件、语义令牌（经 `flowy_ui::prelude::*` + `ActiveTheme::theme(cx)` / `cx.theme()` 获取）、动效常量、分子组件（`PanelCard` / `Notice` / `StatusPill` / `EmptyState` / `ProgressRing` / `RichTextarea`）、弹窗壳（`ModalShell` / `SplitModalShell`）、滚动容器（`scroll_area` / `scroll_list_host`）或图标是否已在 `flowy-ui` 存在？能直接复用或通过最小参数扩展复用的，绝不在业务 crate 另起炉灶，严禁绕开令牌硬编码裸色值、裸字体或裸可点击 `div`。
2. **是否优先选择 `RenderOnce` 而非扩充 `Entity` / God Struct 方法或旧 `.render()`？** 新 UI 片段能否实现为纯渲染函数或 `#[derive(IntoElement)]` + `RenderOnce` 组件（`flowy-ui` 内由 `inspectLegacyThemeRender` 硬禁新增传统 `pub fn render(...)` / `render_interactive(...)`，`LEGACY_THEME_RENDER_ALLOWLIST` 仅余 `modal_shell.rs` 与 `split_modal_shell.rs` 2 个遮罩壳），而非继续向 `StudioPanel` / `FlowyApp` 追加 `impl` 方法或引入重型 `Entity`？[`scripts/lib/architecture-gates.mjs`](../scripts/lib/architecture-gates.mjs) 的 `inspectGodStructSpread` 已硬禁在核心文件之外新增 inherent `impl StudioPanel` / `impl FlowyApp`、同 crate 自由函数宿主引用（`&[mut] Host` / `Context` / `Entity` / `WeakEntity` 等）及扩展 trait（`STUDIO_PANEL_LEGACY_ALLOWLIST` 与 `FLOWY_APP_LEGACY_ALLOWLIST` 均已清零并在门禁自测中锁定，仅允许 `STUDIO_PANEL_CORE_FILES` 8 个 `panel/` 核心文件与 `FLOWY_APP_CORE_FILES` 7 个 `app/` 核心文件）。
3. **状态是否最小且保持单一真源？** 新增字段是否确实无法由现有读模型派生？是否确保父子视图、派生缓存与持久化层之间不出现多份同步镜像状态，且创建、更新、重置、恢复路径语义一致？
4. **是否零反向依赖与零投机预留代码？** crate 运行时依赖是否严格遵守单向分层 DAG（`flowy-ui` 禁依赖任何 `flowy-*`；`flowy-studio-ports` 零 GPUI / `flowy-ui` / `flowy-i18n`；`flowy-library` / `flowy-composer` / `flowy-board` 禁反向依赖 `flowy-studio` / `flowy-app` / `flowy-shell` / `flowy-desktop`；`flowy-studio` 禁反向依赖 `flowy-app` / `flowy-shell` / `flowy-desktop`，由 `inspectCrateLayerDag` 自动拦截），且不含未接线的死代码、空架子抽象或多余过渡兼容层？
5. **净代码量、800 行软提醒与只减不增架构账本是否收敛？** 变更后的净增代码是否克制？若受影响 UI 生产文件触发 **800 行**（不含 `#[cfg(test)]`）非阻断 `[WARN]` 软提醒（`inspectProdFileSizeWarnings`，默认 1 行汇总 + `--verbose-warnings` 展开），是否已评估按职责拆解？CI 仅硬卡架构红线（`inspectGodStructSpread`、`inspectCrateLayerDag`、`inspectLegacyThemeRender`、`inspectModuleNaming` 等），[`scripts/lib/architecture-gates.mjs`](../scripts/lib/architecture-gates.mjs) 的 `inspectStaleArchitectureAllowlists` 仍强制剩余只减不增架构白名单（`STUDIO_PANEL_LEGACY_ALLOWLIST`、`FLOWY_APP_LEGACY_ALLOWLIST` 已锁 0；`LEGACY_THEME_RENDER_ALLOWLIST` 仅余 2 个遮罩壳）在文件删除或不再违例时直接判红清理。

> **L2 审查卡口**：凡非琐碎 UI 变更（`>150` 行，或新增模块/共享原语/状态机/跨 crate 边界/持久化交互），不可仅凭单测或 E2E 全绿放行，必须由独立只读审查者对照上述五问与 `bun scripts/check-fast.mjs` 结果完成 L2 审查并清零全部 `[Required]` 项后方可合入。
