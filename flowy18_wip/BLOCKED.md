# 平台能力缺口记录（`gpui-pre` + `gpui-kit`）

> **说明**：记录 `flowy18_wip`（21 crates）采用 `gpui-pre =0.3.14` + `gpui-kit =0.11.0` 后仍有效的平台能力缺口与已知取舍；API 用法与运行时暗坑见 [`docs/gpui-pre-and-kit.md`](docs/gpui-pre-and-kit.md)，产品/架构裁决见 [`docs/architecture/flowy-v0/BLOCKED.md`](docs/architecture/flowy-v0/BLOCKED.md)，Windows 热补丁与构建排坑见 [`docs/plans/windows-build-rebase-pitfalls.md`](docs/plans/windows-build-rebase-pitfalls.md)。

## 已判定不可行的方向

- **不移植旧 `gpui-ce` `editable_text`**：`gpui-pre` 的 `shape_text`、`WrappedLine`、`closest_index_for_position` 与 `WrappedLine::paint` 签名完全不兼容，移植尝试无法收敛。统一使用 `gpui_kit::base::input::{Input, Textarea}`，由 `flowy-ui` 封装样式壳（`TextField`、`TextAreaField`、`RichTextarea`、`SearchField`）。

## 仍有效的平台能力缺口与取舍

| 能力 | 现状与约束 |
| --- | --- |
| ARIA 播报与隐藏属性 | `gpui-pre 0.3.14` 无 `.aria_live` / `.aria_disabled` / `.aria_modal` / `.aria_hidden`，读屏动态播报与隐藏语义退化 |
| 字母间距与光标闪烁间隔 | `gpui-pre 0.3.14` 无 `.letter_spacing(...)` 与自定义光标闪烁间隔 API，统一回引擎默认 |
| RTL 局部方向 | 仅提供全局 `LayoutDirection`，无元素级 `.rtl()` / `.ltr()`；阿语/希语局部方向尚未接线 |
| 关窗隐藏到托盘 | `gpui-pre` 无 `set_visible`；托盘可用时关窗最小化到托盘，不可用时退出 |
| Windows 低完整性进程托盘被拒 | 从带 `S-1-16-4096`（Low Mandatory Level）ACL 的沙箱目录启动 `flowy-app.exe` 时，`Shell_NotifyIconW` 返回 `os error 5`（系统级策略，非代码缺陷）；从正常 Medium 完整性目录或安装包运行即恢复正常，失败时日志输出 `TRAY_ACCESS_DENIED_HINT`（[`crates/flowy-shell/src/lib.rs`](crates/flowy-shell/src/lib.rs)） |
| 文本输入行为取舍 | `set_value` 需要 `&mut Window` 且不发 `InputEvent`，逐键硬截断改为保存时截断；启动固定落 Home，不自动恢复上次会话 |
| Windows `accesskit_windows` 滚动条补丁 | 现通过 `[patch.crates-io]`（[`patches/accesskit_windows/FLOWY_PATCH.md`](patches/accesskit_windows/FLOWY_PATCH.md)）注入 `IScrollProvider`，上游支持后移除 |

> 已结案历史事项（热补丁 `dx 0.7.10`、锚点测量 `PrepaintBounds`、多行输入 `TextAreaField`/`RichTextarea`、`gpui-tray` 接回、祖先 junction/symlink 资料库导入、21-crate Clippy 门禁）均已合入主干并由对应测试与 [`AGENTS.md`](AGENTS.md) 强制器表守护。
