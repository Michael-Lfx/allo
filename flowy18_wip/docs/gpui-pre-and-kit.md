# GPUI-PRE + GPUI-KIT 使用指南

> 本文档记录 `flowy18_wip`（`gpui-pre =0.3.14` + `gpui-kit =0.11.0`）的关键 API 语义与不可静态化的运行时暗坑。所有编译期/静态门禁拦截见 [`AGENTS.md`](../AGENTS.md) 强制器总表；Windows `dx 0.7.10` 热补丁排坑见 [`plans/windows-build-rebase-pitfalls.md`](plans/windows-build-rebase-pitfalls.md)。

## 依赖（已精确锁定）

```toml
gpui = { package = "gpui-pre", version = "=0.3.14", features = ["hot-reload"] }
gpui_platform = { package = "gpui-pre-platform", version = "=0.3.14" }
gpui-kit = "=0.11.0"
```

**三者必须同时锁死**。`gpui-kit 0.11.0` 内部精确依赖 `gpui-pre =0.3.14`，任何一方漂移都会导致 workspace 解析失败（勿使用 `"0.11"` 等 caret 范围）。

## 模块结构与输入控件

`gpui-kit` 聚合三层：`gpui_kit::*`（`gpui-pre`）、`gpui_kit::base::*`（`gpui-base` 输入引擎与测试支持）、`gpui_kit::component`（不直接调用其中的全局主题图表组件）。输入状态和事件类型规范路径为 `gpui_kit::base::input`：

```rust
use gpui_kit::base::input::{
    InputAccessibility, InputEditorStyle, InputEvent, InputState, TextareaState,
};
```

`InputState`（单行）与 `TextareaState`（多行）是不同类型，不能互换；生产代码统一使用 `flowy-ui` 提供的 `TextField` / `SearchField` / `TextAreaField` / `RichTextarea`（裸 `Input::new` / `Textarea::new` 由 `clippy.toml` 硬拦）。

## 必须传 window 的构造与程序化排队写文本

`InputState::new(window, cx)` 与 `TextareaState::new(window, cx)` **无**不带 `window` 的构造，也没有 `Default`。`Context` 拿不到 `&mut Window`，须从顶层传入（`FlowyApp::new`、`StudioPanel::new`、测试用 `cx.add_window_view`）。

在事件回调或异步回调中设置文本，须经「排队 + 下一帧 `Render::render` 顶部排空」落地（见 [`crates/flowy-app/src/app/state.rs`](../crates/flowy-app/src/app/state.rs) 的 `PendingInputQueue` 与 `StudioPanel::set_prompt_text`）：

- **`set_value` 不发 `InputEvent`**：不要依赖「写值 → 等事件 → 落盘」链路，必须「算出最终值 → 排队写输入框 → 直接用最终值提交」。
- **同一帧内 pending 会无条件覆盖用户输入并 `reset_selection`**：仅用于程序化清空或规范化刚收到的值，勿写用户正在编辑的字段。

## 关键平台与运行时 API 约定

- **ARIA 与 Windows UIA `InvokePattern`**：`accesskit_consumer 0.38` 的 `is_invocable()` 要求 `!supports_toggle() && !supports_expand_collapse() && is_selected().is_none()`，而 `gpui-pre 0.3.14` 仅处理 `Click`/`Focus`/`Blur`。按钮、触发器、菜单项、导航项统一保持 `flowy_ui::interactive`（默认 `Role::Button`）并用主题样式传达选中/展开态；标准 `Switch`/`RadioGroup`/`Tabs`/`SegmentedControl`/`TopBarTab` 仅由 [`crates/flowy-ui/src/components/form_controls/selection.rs`](../crates/flowy-ui/src/components/form_controls/selection.rs)、[`crates/flowy-ui/src/components/segmented_tabs.rs`](../crates/flowy-ui/src/components/segmented_tabs.rs) 与 [`crates/flowy-ui/src/window/top_bar.rs`](../crates/flowy-ui/src/window/top_bar.rs) 持有（`.aria_expanded` 由 `clippy.toml` 硬拦，`Role::MenuItemRadio` 与非 owner 的 `.aria_toggled`/`.aria_selected`/`Role::RadioButton` 由 `check-ui-contracts.mjs` 硬拦）。
- **跨端快捷键 `secondary-`**：`KeyBinding::new` 传 `os: None` 不认 `secondary-` 会直接 panic；跨端快捷键必须用 `KeyBinding::load`（见 [`crates/flowy-app/src/app/bootstrap.rs`](../crates/flowy-app/src/app/bootstrap.rs)，`check-ui-contracts.mjs` 已硬拦 `KeyBinding::new("secondary-...")`）。
- **滚动条与 UIA `ScrollPattern`**：所有滚动视口使用 [`crates/flowy-ui/src/components/scroll.rs`](../crates/flowy-ui/src/components/scroll.rs) 的 `scroll_area` / `scroll_list_host`，配合 [`patches/accesskit_windows`](../patches/accesskit_windows/FLOWY_PATCH.md) 注入 Windows UIA `IScrollProvider`。
- **元素 prepaint 测量**：使用 [`crates/flowy-ui/src/components/overlays/popover.rs`](../crates/flowy-ui/src/components/overlays/popover.rs) 的 `PrepaintBounds`（封装 `window.layout_bounds(layout_id)`）。
- **`AnyElement` 样式**：`AnyElement` 未实现 `Styled`，加样式须包 `div()`；颜色转换用 `gpui::Hsla::from(rgba)`；回车 action 为 `gpui_kit::base::input::Enter { secondary, shift }`；系统托盘经 `gpui-tray`（`gpui-kit` feature）直接复用 `gpui-pre` 类型图。

## 键上下文：按深度取最深匹配，祖先赢不了焦点元素

`gpui-base` 给单行与多行编辑器均绑定 `"Input"` context 且由焦点元素直接持有，因此外层容器 `.key_context("MyContext")` 深度更浅（`[MyContext, Input]`），keymap 按深度降序匹配时永远轮不到外层。

两种正确覆盖方式：
1. **同深度、后注册者优先**：在 `"Input"` context 上于默认绑定之后注册，并在 handler 内判断当前焦点是否匹配目标多行框，不匹配则兜底 `window.focus_next(cx)`（见 [`crates/flowy-app/src/app/render.rs`](../crates/flowy-app/src/app/render.rs) 委托 `PersonalizationController::try_insert_indent`）。
2. **拦截冒泡 action**：如 `Enter`，在根元素上直接用 `on_action` 接住编辑器冒泡的 action。

## 布局陷阱

1. **`w_full()` 在 `justify_center` 的行里会塌成内容宽**：改用 `flex_1().min_w_0()`，或用内层 `w_full().flex().justify_center()` 包装。
2. **`scrollbar_width(px(0.))` 会让滚动彻底失效**：`max_offset()` 被钉死为 `0`；统一使用 `scroll_area` / `scroll_list_host` 并用 `a11y.scroll_*` 区分无障碍标签。
3. **`window.viewport_size()` / `window.bounds()` 缩窗后不更新**：不要拿它算响应式断点，改用 `flex_1().min_w_0()`、`max_w`、`flex_wrap` 或 `PrepaintBounds`。
4. **`absolute().left().bottom()` 定位不可靠**：改用 `flex_col` + padding，浮层走 `OverlayHost` + `anchored()` + `PrepaintBounds`。
5. **`ScrollHandle` 首帧 `offset()` / `max_offset()` 均为 `0`**：须在 `on_children_prepainted` 之后读取，首帧可见性由几何推导。
6. **多行编辑器根为 `h_full()`**：父容器必须给确定 `.h(px(..))`，只给 `min_h` 会塌成一行。
7. **`justify_center` 挂在滚动宿主上会裁切上方溢出**：改用固定顶部 padding。

## 测试与 `test-support` 陷阱

`test_support` 为 opt-in，`InteractiveDiv` 即 `gpui_kit::base::ObservedElement<Stateful<Div>>`（未开 feature 时零成本）。

1. `window.find_all_by_label(...)` **包含不可见注册节点**，断言可见性必须叠加 `.visible()` 过滤。
2. `find_by_label` 遇重名直接 **panic**，统一用 `find_all_by_label`。
3. 无 label 布局节点或精准几何断言用 `.debug_selector()` + `debug_bounds()`，且读取前必先调用 `window.draw(cx).clear(cx)` 并推进测试时钟。

## 动效原语与无障碍总闸

1. **严禁硬编码 `cx.set_reduce_motion(true)`**（已由 `check-ui-contracts.mjs` 硬拦）：统一由系统/主题 `MotionPolicy` 驱动，`Reduced` 降级为 0 位移直达态。
2. **零重排 GPU 图标变换与禁无限 CPU 循环**：持续旋转加载图标统一用 `with_timed_transformation(..., TimedTransformation::rotation(motion::SPIN_ICON, ...))` 并对 `MotionPolicy::Reduced` 静态降级（封装见 [`crates/flowy-ui/src/icons/mod.rs`](../crates/flowy-ui/src/icons/mod.rs)）；严禁 `Animation::new(...).repeat()`（已由 `clippy.toml` 硬拦，90Hz CPU 帧会淹没 Windows UIA）。
3. **叶级 `with_spring`**：浮层与抽屉弹簧过渡仅挂叶级内容节点（[`crates/flowy-ui/src/tokens/motion.rs`](../crates/flowy-ui/src/tokens/motion.rs)、`popover.rs`、`modal_shell.rs`），不包外层布局壳或圆角裁切容器。

## 字体与跨端字重边界

1. **主字体缺失会抹平字重与回退链**：`gpui-pre 0.3.14` 找不到主字体族时会静默退回 `Font::default()` 并丢失 `FontWeight`/`fallbacks`。所有字体统一经 [`crates/flowy-ui/src/tokens/typeface.rs`](../crates/flowy-ui/src/tokens/typeface.rs)（`init_system_fonts` / `ui_font` / `ui_font_for_locale` / `mono_font`）获取。
2. **`.font(Font)` 重置字重，而 `fallbacks: None` 走继承**：始终把 `.font_weight(...)` 放在 `.font(ui_font())` 之后；本地化窗口入口（生产壳与 [`crates/flowy-studio/examples/library.rs`](../crates/flowy-studio/examples/library.rs)）调用 `init_system_fonts(cx)` 并挂 `ui_font_for_locale(...)`，纯英文组件目录 [`crates/flowy-ui/examples/catalog.rs`](../crates/flowy-ui/examples/catalog.rs) 调用 `init_system_fonts(cx)` 并挂 `ui_font()`。`init_system_fonts` 会跳过无头/测试环境下空的 `all_font_names()` 探针结果防污染 `OnceLock`。
3. **Windows DirectWrite 与 `.SystemUIFont` 限制**：`gpui-pre` 的 `generate_font_fallbacks` 忽略 `custom_font_collection`，且 Windows `.SystemUIFont` 在中文系统解析为 `Microsoft YaHei UI`（拉宽拉丁与数字）。因此 `typeface.rs` 在 Windows 上直接固定 UI 主族为 `"Segoe UI"`、对等宽字体按精确族名探测 `Cascadia Mono` / `Consolas`，并对 5 个 CJK locale 直接向 DirectWrite 传入标准英文回退族名（如 `Microsoft YaHei UI`、`Microsoft JhengHei UI`、`Yu Gothic UI`、`Malgun Gothic`）。
4. **Linux `swash` 可变字体限制**：`gpui-pre` 未向 `swash` 传可变字体 `wght` 轴坐标，Linux 优先探测具独立静态字重的系统字体族（`Inter`/`Noto Sans`/`DejaVu Sans` 等）。

## 窗口装饰、退出生命周期与后台线程边界

1. **Windows `CreateProcessW` 重入导致 `AppCell` 双重借用**：禁止在 `cx.on_app_quit`、`weak.update(...)` 或任何持 `&mut App` 的回调内直调 `Command::spawn()`；外部进程启动（如 OTA 交接）须在 `cx.background_executor().spawn(...)` 且脱离 `weak.update` 作用域后执行，成功再回主线程 `cx.quit()`。
2. **macOS `[NSApplication terminate:]` 不返回 `main()`**：`cx.quit()` 在 macOS 走 C `exit(0)`，不会跑 `main()` 栈变量 `Drop`；跨端收尾清理须写在 `cx.on_app_quit`。Windows/Linux 下将 `_log_guards` 声明在 `_instance` 之后即可保证先 flush 日志再释放 `instance.lock`。
3. **Windows / Linux CSD 标题栏与 `zoom_window()`**：Windows 上 `window.zoom_window()` 为单向最大化，自绘标题栏最大化按钮须标 `WindowControlArea::Max` 由 `DefWindowProcW` 原生支持 Snap Layouts 与双向还原；Linux CSD 须在 `on_mouse_down` 仅记待拖拽、在 `on_mouse_move` 再 `start_window_move()`，避免吞掉双击最大化。
4. **`TestPlatform::quit` 空实现与 `App::restart()` 吞错**：退出/重启控制器须分离「准备 → 后台拉起交接进程 → `cx.quit()`」并在 `#[cfg(test)]` 维护退出计数以供 `#[gpui::test]` 确定性断言。
5. **后台 OS 线程与窗口租借期防误判**：`flowy-app` 常规阻塞工作线程统一经 [`crates/flowy-app/src/app/runtime/background_worker.rs`](../crates/flowy-app/src/app/runtime/background_worker.rs)（命名 `<=15` 字节兼容 Linux `PR_SET_NAME`、`catch_unwind`、创建失败同步兜底、`weak.upgrade().is_none()` 即时退出；仅 `ota/mod.rs` 保留独立 `flowy-ota` 线程）；`cx.on_action` / 窗口租借期内涉及 `ensure_main_window` 的回调须经 `cx.defer` / 前台 `cx.spawn` 延后，并经 `cx.windows()` 判活（禁 `window.update(...).is_ok()` 探活）。

## 相关文档

- [`../DESIGN.md`](../DESIGN.md) —— 界面设计令牌、视觉纪律与组件规范
- [`conventions.md`](conventions.md) —— 模块职责定位、命名红线与五问自检
- [`plans/windows-build-rebase-pitfalls.md`](plans/windows-build-rebase-pitfalls.md) —— Windows 编译、`dx 0.7.10` 热补丁与数据隔离排坑
- [`../BLOCKED.md`](../BLOCKED.md) · [`architecture/flowy-v0/BLOCKED.md`](architecture/flowy-v0/BLOCKED.md) —— 平台缺口与冻结裁决
