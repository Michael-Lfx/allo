# Rome 前端全量文件与来源索引 · main-latest v6

**2026-12-30 · [#881](https://github.com/Michael-Lfx/allo/issues/881) 进度快照**　[代码候选 864985166](https://github.com/Michael-Lfx/allo/commit/86498516691a63332d372a550ef66bbc5e942101) 基于 `main-latest@af55b9bf3`，集成见 [PR #882](https://github.com/Michael-Lfx/allo/pull/882)。第 0–4 批主体已接入（5/7 批），第 0–6 批现有自动化检查通过（7/7 批）。正式签收为 0/8 批、0/11 个模块。

**原始源码**　[逐路径清单](https://github.com/Michael-Lfx/allo/blob/d65721ef50c1a01e2ed25440c2e9039b7057990a/docs/FRONTEND-SOURCE-FILES.tsv) 记录 Rome `7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b` 的 2,108 条路径。原始目标为 `frontend/rome/<rome_path>`，逐项核对模式和内容。

**运行时来源**　[候选 W09 来源表](https://github.com/Michael-Lfx/allo/blob/86498516691a63332d372a550ef66bbc5e942101/frontend/provenance/README.md) 已登记 161 项。[字体清单](https://github.com/Michael-Lfx/allo/blob/86498516691a63332d372a550ef66bbc5e942101/frontend/provenance/fonts.json) 单独记录版本、许可和 SHA-256。原始路径与运行时登记分别统计，不能相加或据此推算功能完成率。

**后续登记**　优先跟踪 V07–V08 的预览、分页和回跳，V10 的趋势与任务明细，以及 V11 的晨报联验。新增或改动的入口逐项关联上游路径、适配文件和测试，见[各模块剩余任务](FRONTEND-VISUAL.md#各模块剩余任务)。

> **批次来源追踪**　每个目标页面按[页面和状态登记](FRONTEND-VISUAL.md#页面和状态登记)关联原路由、组件源路径、样式来源、实际渲染路径、数据适配位置、测试入口及断言。2,108 个文件核验和 W09 只证明来源。历史表中的极简外壳、删改可见控件或统一替换图标等建议不得作为实施授权。
>
> **下文为旧版业务适配分析，保留供定位耦合使用。** 全部前端文件均纳入，包括原表中标记不迁、删除、移除或暂缓的文件。以下分类和数量不再用于选取文件或确定完成度。依赖启用以 v6 运行时规则为准。

## 一、旧版核心源码统计

| 源码范围 | 总文件数 | 生产文件数 | 测试/Story/Dev | 保留 | 改造 | 不迁入/暂缓 | 生产代码行数 |
|---|---:|---:|---:|---:|---:|---:|---:|
| `packages/ui/src` (`@rome-os/ui`) | 126 | 63 | 63 | 61 | 0 | 2 | 8,937 |
| `packages/web/src` (`rome-web`) | 1133 | 706 | 427 | 115 | 170 | 421 | 128,386 |
| **合计（核心 UI 生产代码）** | **1259** | **769** | **490** | **176** | **170** | **423** | **137,323** |

> **说明**：`packages/web/src` 的 115 个“保留”文件中包含 36 个 `components/ui/*` 薄 re-export 文件（每文件 1 行）；迁入后消费者直接导入 `frontend/design-system/`，初估净需维护的上游迁入文件为 **310 个**（`ui` 61 + `web` 249）。另有 `packages/web/public` 96 个静态资源文件逐项核对可见用途与许可，保留原图形与尺寸。

## 二、`packages/ui/src` 全部 63 个生产文件清单

目标落位统一为 `frontend/design-system/`，上游许可证均为 MIT。

| 上游路径 | 行数 | 处置 | 阶段 | 职责与迁移要点 |
|---|---:|---|---|---|
| [`alert.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/alert.tsx) | 75 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`avatar.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/avatar.tsx) | 101 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`badge.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/badge.tsx) | 87 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`breadcrumb.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/breadcrumb.tsx) | 106 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`button-group.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/button-group.tsx) | 79 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`button.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/button.tsx) | 206 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`calendar.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/calendar.tsx) | 204 | 暂缓(按需) | 按需 | 日历选择器（依赖 react-day-picker，P0/P1 暂缓） |
| [`card.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/card.tsx) | 100 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`checkbox.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/checkbox.tsx) | 64 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`cn.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/cn.ts) | 29 | 保留 | P0 | clsx + tailwind-merge 工具（含自定义字体角色合并） |
| [`code-highlighter.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/code-highlighter.ts) | 128 | 保留 | P1 | Shiki 代码高亮主线程桥接 |
| [`code-highlighter.worker.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/code-highlighter.worker.ts) | 30 | 保留 | P1 | Shiki 异步 Web Worker 高亮执行器（防渲染卡顿） |
| [`command.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/command.tsx) | 194 | 保留 | P0 | 命令面板封装（依赖 cmdk，按需启用） |
| [`context-menu.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/context-menu.tsx) | 100 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`control-size.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/control-size.ts) | 34 | 保留 | P0 | 控件尺寸共享枚举（xs/sm/md/lg） |
| [`diagram-renderer.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/diagram-renderer.ts) | 94 | 保留 | P1 | Mermaid 图表渲染封装（依赖 pele） |
| [`dialog.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/dialog.tsx) | 179 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`dropdown-menu.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/dropdown-menu.tsx) | 282 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`empty-state.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/empty-state.tsx) | 154 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`field.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/field.tsx) | 82 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`filter-chip-group.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/filter-chip-group.tsx) | 128 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`hover-card.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/hover-card.tsx) | 56 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`icon-button.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/icon-button.tsx) | 98 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`index.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/index.ts) | 224 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`input-otp.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/input-otp.tsx) | 109 | 保留 | P0 | 一次性验证码输入（直接承载 Flowy 邮箱验证码登录） |
| [`input.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/input.tsx) | 175 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`keyboard-submit.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/keyboard-submit.ts) | 45 | 保留 | P0 | IME 输入法组字期间拦截 Enter 提交逻辑（对应 TDD IN02） |
| [`layout-form.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/layout-form.tsx) | 130 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`layout-list.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/layout-list.tsx) | 57 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`list-row.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/list-row.tsx) | 151 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`markdown-plugins.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/markdown-plugins.ts) | 99 | 保留 | P1 | 按需懒加载 Shiki/Math/Mermaid/CJK 插件注册器 |
| [`markdown.css`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/markdown.css) | 780 | 保留 | P1 | Markdown 文档排版、表格、代码块与 KaTeX 样式覆盖 |
| [`markdown.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/markdown.tsx) | 743 | 保留 | P1 | 基于 Streamdown 的流式 Markdown 组件，内置安全 inert 模式与 Mermaid 主题同步 |
| [`mermaid-download-menu.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/mermaid-download-menu.tsx) | 181 | 保留 | P1 | Mermaid 图表操作菜单 |
| [`page.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/page.tsx) | 290 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`popover.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/popover.tsx) | 72 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`portal-container.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/portal-container.ts) | 66 | 保留 | P0 | Portal 挂载目标上下文 |
| [`portal.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/portal.tsx) | 66 | 保留 | P0 | 浮层 Portal 容器封装 |
| [`progressive-blur.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/progressive-blur.tsx) | 56 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`radio-group.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/radio-group.tsx) | 81 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`scroll-area.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/scroll-area.tsx) | 136 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`scroll-edges.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/scroll-edges.tsx) | 139 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`segmented-control.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/segmented-control.tsx) | 156 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`select.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/select.tsx) | 286 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`separator.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/separator.tsx) | 31 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`shadow-scroll.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/shadow-scroll.ts) | 140 | 暂缓(按需) | 按需 | Shadow DOM 滚动修复（首版无动态 Shadow DOM 应用，暂缓） |
| [`sheet.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/sheet.tsx) | 58 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`skeleton.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/skeleton.tsx) | 13 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`sonner.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/sonner.tsx) | 78 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`spinner.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/spinner.tsx) | 66 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`style-modules.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/style-modules.ts) | 4 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`styles.css`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/styles.css) | 957 | 保留 | P0 | Tailwind v4 语义 Token、7 字体角色、间距/圆角/控件高度定义（核心样式基石） |
| [`switch.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/switch.tsx) | 43 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`table.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/table.tsx) | 66 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`tabs.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/tabs.tsx) | 83 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`textarea.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/textarea.tsx) | 26 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`timestamp.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/timestamp.tsx) | 323 | 保留 | P0 | 统一时间格式化展示组件（对接 Flowy 三类时区） |
| [`toggle.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/toggle.tsx) | 87 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`token-contract.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/token-contract.ts) | 56 | 保留 | P0 | 语义 Token 名称契约清单（可供 CI 静态检查复用） |
| [`toolbar.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/toolbar.tsx) | 82 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`tooltip.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/tooltip.tsx) | 82 | 保留 | P0 | 基础 UI 原语（核心设计系统组件与Token） |
| [`typography-roles.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/typography-roles.ts) | 24 | 保留 | P0 | 7 个字体角色与 tailwind-merge 分组注册表 |
| [`ui-scale.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/ui/src/ui-scale.tsx) | 66 | 保留 | P0 | 界面缩放上下文（medium / large 控件尺寸） |

## 三、`packages/web/src` 原先逐项分析的 285 个生产文件清单

耦合标记为源码静态实测结果：`fetch`（HTTP 请求）、`WS/SSE`（实时事件流）、`Electron`（`window.rome` 预加载桥）、`api-types`（`@rome/api-types`）、`Provider`（[PROVIDER-INVENTORY.md](PROVIDER-INVENTORY.md) 扫描正则命中）、`radix-icons`（按原图标保留）。

### P0 · 入口、壳层、认证与设置（43 文件：保留 11 / 改造 32，共 8,652 行）

| 上游路径 | 行数 | 处置 | 目标落位 | 阶段 | 需剥离耦合 | 迁移要点 |
|---|---:|---|---|---|---|---|
| [`App.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/App.tsx) | 227 | 改造 | `assistant-web` | P0 | — | 去 analytics/公共分享/25+非首版路由，保留核心 Provider 与路由 |
| [`components/auth-screen.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/auth-screen.tsx) | 83 | 改造 | `assistant-web/auth` | P0 | — | 对接 pa_session_get/login/logout 与 epoch 代际锁屏 |
| [`components/backend-unreachable.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/backend-unreachable.tsx) | 25 | 改造 | `assistant-web/shell` | P0 | — | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |
| [`components/guardian-timestamp-provider.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/guardian-timestamp-provider.tsx) | 17 | 改造 | `assistant-web` | P0 | — | 改按 Flowy 命名，区分展示/计划/服务端统计三类时区 |
| [`components/language-switcher.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/language-switcher.tsx) | 42 | 保留 | `assistant-web/settings` | P0 | — | 仅保留通用/外观/语言/账号，去供应商档位与上游订阅 |
| [`components/profile-names.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/profile-names.tsx) | 129 | 改造 | `assistant-web/auth` | P0 | fetch | 对接 pa_session_get/login/logout 与 epoch 代际锁屏 |
| [`components/settings-group.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/settings-group.tsx) | 66 | 保留 | `assistant-web/settings` | P0 | — | 仅保留通用/外观/语言/账号，去供应商档位与上游订阅 |
| [`components/shortcuts-group.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/shortcuts-group.tsx) | 268 | 保留 | `assistant-web/settings` | P0 | Electron | 仅保留通用/外观/语言/账号，去供应商档位与上游订阅 |
| [`components/slot.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/slot.tsx) | 112 | 保留 | `assistant-web/shell` | P0 | — | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |
| [`entry.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/entry.tsx) | 4 | 改造 | `assistant-web` | P0 | — | 去 analytics/公共分享/25+非首版路由，保留核心 Provider 与路由 |
| [`env.d.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/env.d.ts) | 17 | 改造 | `assistant-web` | P0 | — | 去 analytics/公共分享/25+非首版路由，保留核心 Provider 与路由 |
| [`globals.css`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/globals.css) | 1223 | 保留 | `design-system / assistant-web` | P0 | — | 保留原版层叠、断点、动效与聊天样式 |
| [`hooks/theme-context.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/theme-context.ts) | 14 | 保留 | `design-system / assistant-web` | P0 | — | 保留双主题注入机制，更名存储键并收敛主题数 |
| [`hooks/use-settings-back.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-settings-back.ts) | 44 | 改造 | `assistant-web/settings` | P0 | — | 仅保留通用/外观/语言/账号，去供应商档位与上游订阅 |
| [`hooks/use-settings-backdrop.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-settings-backdrop.ts) | 63 | 改造 | `assistant-web/settings` | P0 | — | 仅保留通用/外观/语言/账号，去供应商档位与上游订阅 |
| [`hooks/use-settings.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-settings.ts) | 32 | 改造 | `assistant-web/settings` | P0 | fetch | 仅保留通用/外观/语言/账号，去供应商档位与上游订阅 |
| [`hooks/use-theme.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-theme.tsx) | 94 | 保留 | `design-system / assistant-web` | P0 | — | 保留双主题注入机制，更名存储键并收敛主题数 |
| [`lib/account-parts.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/account-parts.ts) | 128 | 改造 | `assistant-web/auth` | P0 | api-types | 对接 pa_session_get/login/logout 与 epoch 代际锁屏 |
| [`lib/api-error.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/api-error.ts) | 24 | 改造 | `assistant-web/shell` | P0 | — | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |
| [`lib/auth-routing.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/auth-routing.ts) | 192 | 改造 | `assistant-web/auth` | P0 | WS/SSE, api-types, Provider | 对接 pa_session_get/login/logout 与 epoch 代际锁屏 |
| [`lib/auth-state.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/auth-state.ts) | 93 | 改造 | `assistant-web/auth` | P0 | fetch, api-types | 对接 pa_session_get/login/logout 与 epoch 代际锁屏 |
| [`lib/first-read.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/first-read.ts) | 8 | 改造 | `assistant-web/shell` | P0 | — | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |
| [`lib/guardian-timezone.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/guardian-timezone.ts) | 35 | 改造 | `assistant-web` | P0 | fetch | 改按 Flowy 命名，区分展示/计划/服务端统计三类时区 |
| [`lib/internal-href.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/internal-href.ts) | 58 | 改造 | `assistant-web/shell` | P0 | — | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |
| [`lib/lazy-with-reload.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/lazy-with-reload.ts) | 167 | 改造 | `assistant-web/shell` | P0 | fetch | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |
| [`lib/page-title.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/page-title.ts) | 114 | 改造 | `assistant-web/shell` | P0 | — | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |
| [`lib/query-client.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/query-client.ts) | 51 | 改造 | `assistant-web/shell` | P0 | — | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |
| [`lib/theme.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/theme.ts) | 221 | 保留 | `design-system / assistant-web` | P0 | — | 保留双主题注入机制，更名存储键并收敛主题数 |
| [`lib/themes.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/themes.ts) | 1245 | 保留 | `design-system / assistant-web` | P0 | — | 保留双主题注入机制，更名存储键并收敛主题数 |
| [`lib/visual-viewport.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/visual-viewport.ts) | 98 | 改造 | `assistant-web/shell` | P0 | — | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |
| [`main.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/main.tsx) | 59 | 改造 | `assistant-web` | P0 | — | 去 analytics/公共分享/25+非首版路由，保留核心 Provider 与路由 |
| [`pages/LoginPage.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/LoginPage.tsx) | 398 | 改造 | `assistant-web/auth` | P0 | fetch, Electron | 对接 pa_session_get/login/logout 与 epoch 代际锁屏 |
| [`pages/SettingsDialog.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/SettingsDialog.tsx) | 137 | 改造 | `assistant-web/settings` | P0 | — | 仅保留通用/外观/语言/账号，去供应商档位与上游订阅 |
| [`pages/SettingsPage.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/SettingsPage.tsx) | 7 | 改造 | `assistant-web/settings` | P0 | — | 仅保留通用/外观/语言/账号，去供应商档位与上游订阅 |
| [`pages/SettingsTabPage.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/SettingsTabPage.tsx) | 1577 | 改造 | `assistant-web/settings` | P0 | fetch, Electron, api-types, Provider | 仅保留通用/外观/语言/账号，去供应商档位与上游订阅 |
| [`pages/settings-flat.css`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/settings-flat.css) | 37 | 保留 | `design-system / assistant-web` | P0 | — | 保留原版层叠、断点、动效与聊天样式 |
| [`shell/AuthGate.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/shell/AuthGate.tsx) | 80 | 改造 | `assistant-web/auth` | P0 | — | 对接 pa_session_get/login/logout 与 epoch 代际锁屏 |
| [`shell/PageShell.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/shell/PageShell.tsx) | 84 | 保留 | `assistant-web/shell` | P0 | — | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |
| [`shell/ProfileMenu.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/shell/ProfileMenu.tsx) | 390 | 改造 | `assistant-web/auth` | P0 | fetch, Electron | 对接 pa_session_get/login/logout 与 epoch 代际锁屏 |
| [`shell/RomeShellLayout.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/shell/RomeShellLayout.tsx) | 818 | 改造 | `assistant-web/shell` | P0 | WS/SSE, Electron, api-types, radix-icons | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |
| [`shell/builtin-nav.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/shell/builtin-nav.ts) | 73 | 改造 | `assistant-web/shell` | P0 | radix-icons | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |
| [`shell/sidebar-shared.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/shell/sidebar-shared.ts) | 41 | 改造 | `assistant-web/shell` | P0 | — | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |
| [`shell/use-history-nav.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/shell/use-history-nav.ts) | 57 | 改造 | `assistant-web/shell` | P0 | — | 保留原版外壳布局及交互，QueryClient 禁写重试且切号清空缓存 |

### P0 · 基础 UI 薄转接与本地扩展（components/ui 及通用组件）（46 文件：保留 46 / 改造 0，共 718 行）

| 上游路径 | 行数 | 处置 | 目标落位 | 阶段 | 需剥离耦合 | 迁移要点 |
|---|---:|---|---|---|---|---|
| [`components/form-row-skeleton.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/form-row-skeleton.tsx) | 41 | 保留 | `design-system / assistant-web` | P0 | — | 通用展示与交互组件，去 Rome 命名前缀后复用 |
| [`components/inline-skeleton.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/inline-skeleton.tsx) | 26 | 保留 | `design-system / assistant-web` | P0 | — | 通用展示与交互组件，去 Rome 命名前缀后复用 |
| [`components/reveal-toggle.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/reveal-toggle.tsx) | 31 | 保留 | `design-system / assistant-web` | P0 | — | 通用展示与交互组件，去 Rome 命名前缀后复用 |
| [`components/rome-confirm-dialog.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/rome-confirm-dialog.tsx) | 134 | 保留 | `design-system / assistant-web` | P0 | — | 通用展示与交互组件，去 Rome 命名前缀后复用 |
| [`components/rome-input-dialog.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/rome-input-dialog.tsx) | 136 | 保留 | `design-system / assistant-web` | P0 | — | 通用展示与交互组件，去 Rome 命名前缀后复用 |
| [`components/ui/alert.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/alert.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/avatar.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/avatar.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/badge.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/badge.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/breadcrumb.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/breadcrumb.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/button-group.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/button-group.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/button.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/button.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/calendar.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/calendar.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/card.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/card.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/checkbox.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/checkbox.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/command.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/command.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/context-menu.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/context-menu.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/data-table.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/data-table.tsx) | 146 | 保留 | `design-system` | P0 | — | 本地扩展基础组件并入 design-system |
| [`components/ui/dialog.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/dialog.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/dropdown-menu.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/dropdown-menu.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/empty-state.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/empty-state.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/field.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/field.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/filter-chip-group.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/filter-chip-group.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/hover-card.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/hover-card.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/icon-button.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/icon-button.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/input-otp.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/input-otp.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/input.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/input.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/kbd.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/kbd.tsx) | 22 | 保留 | `design-system` | P0 | — | 本地扩展基础组件并入 design-system |
| [`components/ui/list-row.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/list-row.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/mobile-backdrop.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/mobile-backdrop.tsx) | 47 | 保留 | `design-system` | P0 | — | 本地扩展基础组件并入 design-system |
| [`components/ui/popover.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/popover.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/progressive-blur.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/progressive-blur.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/radio-group.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/radio-group.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/scroll-area.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/scroll-area.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/segmented-control.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/segmented-control.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/select.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/select.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/separator.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/separator.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/sheet.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/sheet.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/skeleton.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/skeleton.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/sonner.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/sonner.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/stepper.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/stepper.tsx) | 63 | 保留 | `design-system` | P0 | — | 本地扩展基础组件并入 design-system |
| [`components/ui/switch.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/switch.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/table.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/table.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/tabs.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/tabs.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/textarea.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/textarea.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |
| [`components/ui/tile.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/tile.tsx) | 36 | 保留 | `design-system` | P0 | — | 本地扩展基础组件并入 design-system |
| [`components/ui/tooltip.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/ui/tooltip.tsx) | 1 | 保留 | `design-system` | P0 | — | 由 design-system 直接导出，去薄转接层 |

### P0/P1 · 国际化框架与中英文词条（11 文件：保留 0 / 改造 11，共 6,410 行）

| 上游路径 | 行数 | 处置 | 目标落位 | 阶段 | 需剥离耦合 | 迁移要点 |
|---|---:|---|---|---|---|---|
| [`i18n/index.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/i18n/index.ts) | 176 | 改造 | `assistant-web/i18n` | P0 | Electron | 保留 i18next 同步加载，去 zh-TW 与 Electron 语言同步 |
| [`i18n/locales/en/auth.json`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/i18n/locales/en/auth.json) | 91 | 改造 | `assistant-web/i18n` | P0 | — | 裁剪上游术语，替换为 Flowy 品牌与公开状态词义 |
| [`i18n/locales/en/chat.json`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/i18n/locales/en/chat.json) | 1128 | 改造 | `assistant-web/i18n` | P1 | — | 裁剪模型/分享/语音词条，对接 Flowy 任务与 E 错误键 |
| [`i18n/locales/en/common.json`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/i18n/locales/en/common.json) | 397 | 改造 | `assistant-web/i18n` | P0 | — | 裁剪上游术语，替换为 Flowy 品牌与公开状态词义 |
| [`i18n/locales/en/files.json`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/i18n/locales/en/files.json) | 219 | 改造 | `assistant-web/i18n` | P1 | — | 裁剪目录编辑词条，补充资料库与 2 MiB 静态预览词条 |
| [`i18n/locales/en/settings.json`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/i18n/locales/en/settings.json) | 1282 | 改造 | `assistant-web/i18n` | P0 | — | 裁剪上游术语，替换为 Flowy 品牌与公开状态词义 |
| [`i18n/locales/zh-CN/auth.json`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/i18n/locales/zh-CN/auth.json) | 91 | 改造 | `assistant-web/i18n` | P0 | — | 裁剪上游术语，替换为 Flowy 品牌与公开状态词义 |
| [`i18n/locales/zh-CN/chat.json`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/i18n/locales/zh-CN/chat.json) | 1128 | 改造 | `assistant-web/i18n` | P1 | — | 裁剪模型/分享/语音词条，对接 Flowy 任务与 E 错误键 |
| [`i18n/locales/zh-CN/common.json`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/i18n/locales/zh-CN/common.json) | 397 | 改造 | `assistant-web/i18n` | P0 | — | 裁剪上游术语，替换为 Flowy 品牌与公开状态词义 |
| [`i18n/locales/zh-CN/files.json`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/i18n/locales/zh-CN/files.json) | 219 | 改造 | `assistant-web/i18n` | P1 | — | 裁剪目录编辑词条，补充资料库与 2 MiB 静态预览词条 |
| [`i18n/locales/zh-CN/settings.json`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/i18n/locales/zh-CN/settings.json) | 1282 | 改造 | `assistant-web/i18n` | P0 | — | 裁剪上游术语，替换为 Flowy 品牌与公开状态词义 |

### P1 · 主聊、任务侧栏、输入框与异常/等待卡片（130 文件：保留 27 / 改造 103，共 27,098 行）

| 上游路径 | 行数 | 处置 | 目标落位 | 阶段 | 需剥离耦合 | 迁移要点 |
|---|---:|---|---|---|---|---|
| [`components/chat/Chat.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/Chat.tsx) | 4036 | 改造 | `assistant-web/chat` | P1 | WS/SSE, api-types, Provider | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ChatBubble.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ChatBubble.tsx) | 46 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ChatCodeBlock.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ChatCodeBlock.tsx) | 109 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ChatComposer.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ChatComposer.tsx) | 1315 | 改造 | `assistant-web/chat` | P1 | api-types, Provider | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ChatEdgeBlur.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ChatEdgeBlur.tsx) | 12 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ChatEmptyState.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ChatEmptyState.tsx) | 113 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ChatImage.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ChatImage.tsx) | 300 | 改造 | `assistant-web/chat` | P1 | Electron | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ChatLink.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ChatLink.tsx) | 351 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ChatMarkdown.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ChatMarkdown.tsx) | 58 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ChatNotice.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ChatNotice.tsx) | 21 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ChatPendingCardJump.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ChatPendingCardJump.tsx) | 146 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ChatTimelineRail.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ChatTimelineRail.tsx) | 211 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/CollapsibleCard.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/CollapsibleCard.tsx) | 94 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ConciergeBubble.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ConciergeBubble.tsx) | 186 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ConciergeEmptyState.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ConciergeEmptyState.tsx) | 33 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ConciergeGroup.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ConciergeGroup.tsx) | 375 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ConciergeMessageMeta.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ConciergeMessageMeta.tsx) | 68 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ConciergeTimeSeparator.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ConciergeTimeSeparator.tsx) | 14 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ConciergeTranscript.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ConciergeTranscript.tsx) | 158 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ConciergeUnreadDivider.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ConciergeUnreadDivider.tsx) | 20 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ConciergeUnreadPill.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ConciergeUnreadPill.tsx) | 105 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/CopyMessageButton.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/CopyMessageButton.tsx) | 31 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/FileChip.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/FileChip.tsx) | 65 | 改造 | `assistant-web/chat` | P1 | — | 对接 pa_upload_select/accept/get/cancel 与 pa-selected 事件 |
| [`components/chat/HorizontalScrollRail.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/HorizontalScrollRail.tsx) | 134 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/LiveTail.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/LiveTail.tsx) | 63 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/LiveTurnActivity.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/LiveTurnActivity.tsx) | 90 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/MessageList.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/MessageList.tsx) | 614 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/MessageRow.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/MessageRow.tsx) | 63 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/ProviderOutageNotice.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/ProviderOutageNotice.tsx) | 68 | 改造 | `assistant-web/chat` | P1 | api-types, Provider | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/QuickEntryCard.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/QuickEntryCard.tsx) | 24 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/QuickEntryGrid.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/QuickEntryGrid.tsx) | 27 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/SelectableRow.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/SelectableRow.tsx) | 51 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/SenderAvatar.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/SenderAvatar.tsx) | 71 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/SessionAvatar.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/SessionAvatar.tsx) | 70 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/SessionLoadingTitle.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/SessionLoadingTitle.tsx) | 14 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/TranscriptEntry.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/TranscriptEntry.tsx) | 26 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/TurnActions.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/TurnActions.tsx) | 86 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/TurnSummaryGroup.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/TurnSummaryGroup.tsx) | 306 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/UploadFiles.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/UploadFiles.tsx) | 81 | 改造 | `assistant-web/chat` | P1 | — | 对接 pa_upload_select/accept/get/cancel 与 pa-selected 事件 |
| [`components/chat/UserMessage.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/UserMessage.tsx) | 209 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/UserMessageBubble.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/UserMessageBubble.tsx) | 157 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/approval/ApprovalCard.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/approval/ApprovalCard.tsx) | 215 | 改造 | `assistant-web/chat` | P1 | — | 绑定当前 waitId 与 approve/decline 明确操作，严禁猜测 |
| [`components/chat/approval/ApprovalPreviewBody.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/approval/ApprovalPreviewBody.tsx) | 42 | 改造 | `assistant-web/chat` | P1 | — | 绑定当前 waitId 与 approve/decline 明确操作，严禁猜测 |
| [`components/chat/approval/derive-card-status.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/approval/derive-card-status.ts) | 43 | 改造 | `assistant-web/chat` | P1 | — | 绑定当前 waitId 与 approve/decline 明确操作，严禁猜测 |
| [`components/chat/approval/use-approval-card.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/approval/use-approval-card.ts) | 216 | 改造 | `assistant-web/chat` | P1 | — | 绑定当前 waitId 与 approve/decline 明确操作，严禁猜测 |
| [`components/chat/chat-message-cache.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/chat-message-cache.ts) | 50 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/chat-overlay.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/chat-overlay.ts) | 9 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/chat-timeline.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/chat-timeline.ts) | 102 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/chat-view.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/chat-view.ts) | 518 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/composer/ComposerChip.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/composer/ComposerChip.tsx) | 120 | 保留 | `assistant-web/chat` | P1 | — | 保留输入/IME/粘贴/草稿，去模型菜单与 OpenCode 分支，改读 M 能力 |
| [`components/chat/composer/ConciergeComposer.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/composer/ConciergeComposer.tsx) | 619 | 改造 | `assistant-web/chat` | P1 | — | 保留输入/IME/粘贴/草稿，去模型菜单与 OpenCode 分支，改读 M 能力 |
| [`components/chat/composer/ImagePreviewContent.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/composer/ImagePreviewContent.tsx) | 617 | 改造 | `assistant-web/chat` | P1 | — | 对接 pa_upload_select/accept/get/cancel 与 pa-selected 事件 |
| [`components/chat/composer/PendingUploadsList.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/composer/PendingUploadsList.tsx) | 480 | 改造 | `assistant-web/chat` | P1 | api-types | 对接 pa_upload_select/accept/get/cancel 与 pa-selected 事件 |
| [`components/chat/composer/composer-field.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/composer/composer-field.tsx) | 84 | 改造 | `assistant-web/chat` | P1 | — | 保留输入/IME/粘贴/草稿，去模型菜单与 OpenCode 分支，改读 M 能力 |
| [`components/chat/composer/composer-hints.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/composer/composer-hints.ts) | 61 | 改造 | `assistant-web/chat` | P1 | — | 保留输入/IME/粘贴/草稿，去模型菜单与 OpenCode 分支，改读 M 能力 |
| [`components/chat/composer/pending-image-preview.css`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/composer/pending-image-preview.css) | 97 | 保留 | `assistant-web/chat` | P1 | — | 保留输入/IME/粘贴/草稿，去模型菜单与 OpenCode 分支，改读 M 能力 |
| [`components/chat/composer/use-chat-draft.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/composer/use-chat-draft.ts) | 89 | 改造 | `assistant-web/chat` | P1 | — | 保留输入/IME/粘贴/草稿，去模型菜单与 OpenCode 分支，改读 M 能力 |
| [`components/chat/composer/use-fitted-placeholder.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/composer/use-fitted-placeholder.ts) | 75 | 保留 | `assistant-web/chat` | P1 | — | 保留输入/IME/粘贴/草稿，去模型菜单与 OpenCode 分支，改读 M 能力 |
| [`components/chat/composer/use-pending-attachments.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/composer/use-pending-attachments.ts) | 142 | 改造 | `assistant-web/chat` | P1 | api-types | 对接 pa_upload_select/accept/get/cancel 与 pa-selected 事件 |
| [`components/chat/composer/use-slot-tap.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/composer/use-slot-tap.ts) | 29 | 改造 | `assistant-web/chat` | P1 | — | 保留输入/IME/粘贴/草稿，去模型菜单与 OpenCode 分支，改读 M 能力 |
| [`components/chat/concierge-groups.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/concierge-groups.ts) | 407 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/concierge-unread.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/concierge-unread.ts) | 82 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/entries/ErrorEventView.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/ErrorEventView.tsx) | 204 | 改造 | `assistant-web/chat` | P1 | api-types | 改用 E 异常结构展示受理事实与动作，去切供应商 |
| [`components/chat/entries/ProviderFailureCard.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/ProviderFailureCard.tsx) | 606 | 改造 | `assistant-web/chat` | P1 | api-types, Provider | 改用 E 异常结构展示受理事实与动作，去切供应商 |
| [`components/chat/entries/QuestionCard.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/QuestionCard.tsx) | 97 | 改造 | `assistant-web/chat` | P1 | — | 只读 Rust Task/waiting 投影，绑定 waitId 与任务跳转 |
| [`components/chat/entries/SettledCard.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/SettledCard.tsx) | 132 | 改造 | `assistant-web/chat` | P1 | — | 只读 Rust Task/waiting 投影，绑定 waitId 与任务跳转 |
| [`components/chat/entries/TaskChatCard.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/TaskChatCard.tsx) | 470 | 改造 | `assistant-web/chat` | P1 | WS/SSE, api-types, radix-icons | 只读 Rust Task/waiting 投影，绑定 waitId 与任务跳转 |
| [`components/chat/entries/TextBlock.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/TextBlock.tsx) | 100 | 保留 | `assistant-web/chat` | P1 | — | 纯展示块保留或轻改 |
| [`components/chat/entries/index.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/index.ts) | 17 | 改造 | `assistant-web/chat` | P1 | — | 纯展示块保留或轻改 |
| [`components/chat/entries/live-task-cards.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/live-task-cards.tsx) | 41 | 改造 | `assistant-web/chat` | P1 | api-types | 只读 Rust Task/waiting 投影，绑定 waitId 与任务跳转 |
| [`components/chat/entries/parse-entries.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/parse-entries.ts) | 37 | 改造 | `assistant-web/chat` | P1 | api-types | 保留原版结构，绑定 Message.origin 投影，拆除整组吞错与子串过滤 |
| [`components/chat/entries/render.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/render.tsx) | 587 | 改造 | `assistant-web/chat` | P1 | — | 保留原版结构，绑定 Message.origin 投影，拆除整组吞错与子串过滤 |
| [`components/chat/message-actions.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/message-actions.tsx) | 14 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/reply/QuotedReply.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/reply/QuotedReply.tsx) | 60 | 改造 | `assistant-web/chat` | P1 | api-types | 按需保留引用回复/行内任务链接交互，改为指向 Flowy taskId |
| [`components/chat/reply/ReplyBar.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/reply/ReplyBar.tsx) | 218 | 改造 | `assistant-web/chat` | P1 | — | 按需保留引用回复/行内任务链接交互，改为指向 Flowy taskId |
| [`components/chat/reply/ReplyButton.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/reply/ReplyButton.tsx) | 41 | 改造 | `assistant-web/chat` | P1 | — | 按需保留引用回复/行内任务链接交互，改为指向 Flowy taskId |
| [`components/chat/reply/reply-draft.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/reply/reply-draft.tsx) | 354 | 改造 | `assistant-web/chat` | P1 | api-types | 按需保留引用回复/行内任务链接交互，改为指向 Flowy taskId |
| [`components/chat/task-chat.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/task-chat.ts) | 20 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/task-link/TaskLink.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/task-link/TaskLink.tsx) | 80 | 改造 | `assistant-web/chat` | P1 | api-types | 按需保留引用回复/行内任务链接交互，改为指向 Flowy taskId |
| [`components/chat/task-link/task-link-reader.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/task-link/task-link-reader.ts) | 125 | 改造 | `assistant-web/chat` | P1 | api-types | 按需保留引用回复/行内任务链接交互，改为指向 Flowy taskId |
| [`components/chat/task-link/task-links.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/task-link/task-links.tsx) | 130 | 改造 | `assistant-web/chat` | P1 | fetch, WS/SSE, api-types | 按需保留引用回复/行内任务链接交互，改为指向 Flowy taskId |
| [`components/chat/use-bubble-arrivals.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/use-bubble-arrivals.ts) | 44 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/use-chat-motion.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/use-chat-motion.ts) | 184 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/use-older-messages.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/use-older-messages.ts) | 189 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/use-session-identity.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/use-session-identity.ts) | 337 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/use-simulated-typing.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/use-simulated-typing.ts) | 83 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/use-turn-poll.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/use-turn-poll.ts) | 96 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/chat/waiting-task-cards.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/waiting-task-cards.ts) | 49 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/ChatHeaderActions.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/ChatHeaderActions.tsx) | 305 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/ConciergeHeaderStatus.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/ConciergeHeaderStatus.tsx) | 204 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/TaskGlyph.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/TaskGlyph.tsx) | 85 | 保留 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/TaskList.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/TaskList.tsx) | 1079 | 改造 | `assistant-web/chat` | P1 | fetch, WS/SSE, api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/TaskListPane.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/TaskListPane.tsx) | 42 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/concierge-jump.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/concierge-jump.ts) | 35 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/quick-bar/ConciergeQuickBar.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/quick-bar/ConciergeQuickBar.tsx) | 383 | 改造 | `assistant-web/chat` | P1 | api-types, Provider | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/quick-bar/QuickListParts.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/quick-bar/QuickListParts.tsx) | 31 | 保留 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/quick-bar/QuickOutputList.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/quick-bar/QuickOutputList.tsx) | 71 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/quick-bar/QuickTaskList.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/quick-bar/QuickTaskList.tsx) | 78 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/quick-bar/quick-outputs.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/quick-bar/quick-outputs.ts) | 37 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/quick-bar/quick-tasks.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/quick-bar/quick-tasks.ts) | 17 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/task-list-words.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/task-list-words.ts) | 89 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/tasks.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/tasks.ts) | 22 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/concierge/use-concierge-activity.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/concierge/use-concierge-activity.ts) | 67 | 改造 | `assistant-web/chat` | P1 | WS/SSE, api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`components/markdown.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/markdown.tsx) | 240 | 保留 | `assistant-web / design-system` | P1 | — | 包装 @rome-os/ui/markdown，保留 Mermaid 主题映射，改受控外链打开 |
| [`config/quick-entries.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/config/quick-entries.ts) | 33 | 改造 | `assistant-web/chat` | P1 | fetch | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`hooks/live-text.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/live-text.ts) | 91 | 改造 | `assistant-web/chat` | P1 | — | 重接 IPC 快照、消息分页与 pa-text 流式增量 |
| [`hooks/use-chat-kind.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-chat-kind.ts) | 93 | 改造 | `assistant-web/chat` | P1 | api-types | 重接 IPC 快照、消息分页与 pa-text 流式增量 |
| [`hooks/use-chat-sessions.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-chat-sessions.ts) | 417 | 改造 | `assistant-web/chat` | P1 | — | 重接 IPC 快照、消息分页与 pa-text 流式增量 |
| [`hooks/use-concierge.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-concierge.ts) | 347 | 改造 | `assistant-web/chat` | P1 | fetch, api-types | 重接 IPC 快照、消息分页与 pa-text 流式增量 |
| [`hooks/use-dashboard-identity.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-dashboard-identity.ts) | 17 | 改造 | `assistant-web/chat` | P1 | fetch, api-types | 重接 IPC 快照、消息分页与 pa-text 流式增量 |
| [`hooks/use-file-drop-area.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-file-drop-area.ts) | 87 | 保留 | `assistant-web/chat` | P1 | — | 对接 pa_upload_select/accept/get/cancel 与 pa-selected 事件 |
| [`hooks/use-long-press-menu.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-long-press-menu.ts) | 158 | 改造 | `assistant-web/chat` | P1 | — | 重接 IPC 快照、消息分页与 pa-text 流式增量 |
| [`hooks/use-streaming-sessions.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-streaming-sessions.ts) | 182 | 改造 | `assistant-web/chat` | P1 | api-types | 重接 IPC 快照、消息分页与 pa-text 流式增量 |
| [`hooks/use-tab-status.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-tab-status.ts) | 273 | 改造 | `assistant-web/chat` | P1 | — | 重接 IPC 快照、消息分页与 pa-text 流式增量 |
| [`hooks/use-turn-stream.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-turn-stream.ts) | 170 | 改造 | `assistant-web/chat` | P1 | WS/SSE, api-types | 重接 IPC 快照、消息分页与 pa-text 流式增量 |
| [`lib/markdown-text.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/markdown-text.ts) | 3 | 保留 | `assistant-web / design-system` | P1 | — | 包装 @rome-os/ui/markdown，保留 Mermaid 主题映射，改受控外链打开 |
| [`lib/markdown-url.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/markdown-url.ts) | 31 | 改造 | `assistant-web / design-system` | P1 | — | 包装 @rome-os/ui/markdown，保留 Mermaid 主题映射，改受控外链打开 |
| [`pages/free/ChatWidget.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/ChatWidget.tsx) | 129 | 改造 | `assistant-web/chat` | P1 | api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`pages/free/FreeGrid.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/FreeGrid.tsx) | 630 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`pages/free/FreePage.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/FreePage.tsx) | 92 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`pages/free/ToolWorkspace.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/ToolWorkspace.tsx) | 948 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`pages/free/tool-outputs.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/tool-outputs.ts) | 39 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`pages/free/tool-tab-fit.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/tool-tab-fit.ts) | 44 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`pages/free/tool-tasks.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/tool-tasks.ts) | 59 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`pages/free/use-free-cells.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/use-free-cells.ts) | 878 | 改造 | `assistant-web/chat` | P1 | fetch | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`pages/free/use-session-names.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/use-session-names.ts) | 47 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`pages/free/widget-links.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/widget-links.ts) | 71 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`pages/free/workspace-context.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/workspace-context.ts) | 263 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`pages/free/workspace-store.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/pages/free/workspace-store.ts) | 47 | 改造 | `assistant-web/chat` | P1 | — | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |
| [`shell/ConciergeEntry.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/shell/ConciergeEntry.tsx) | 731 | 改造 | `assistant-web/chat` | P1 | WS/SSE, api-types | 主聊与右侧任务会话分栏，数据换接 IPC v1 与 pa-changed/pa-text |

### P1 · 文件预览与成果阅读器（15 文件：保留 5 / 改造 10，共 2,722 行）

| 上游路径 | 行数 | 处置 | 目标落位 | 阶段 | 需剥离耦合 | 迁移要点 |
|---|---:|---|---|---|---|---|
| [`components/chat/outputs/OutputActions.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/outputs/OutputActions.tsx) | 136 | 改造 | `assistant-web/reader` | P1 | — | 改造为成果查看侧栏，绑定 AssetRef 与版本预览 |
| [`components/chat/outputs/OutputsPane.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/outputs/OutputsPane.tsx) | 71 | 改造 | `assistant-web/reader` | P1 | — | 改造为成果查看侧栏，绑定 AssetRef 与版本预览 |
| [`components/chat/outputs/OutputsPanel.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/outputs/OutputsPanel.tsx) | 812 | 改造 | `assistant-web/reader` | P1 | fetch, api-types | 改造为成果查看侧栏，绑定 AssetRef 与版本预览 |
| [`components/docx-preview-pane.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/docx-preview-pane.tsx) | 330 | 保留 | `assistant-web/reader` | 首版暂缓 | fetch | 仅保留来源记录，首版不迁入 DOCX 预览组件 |
| [`components/file-browser/DropOverlay.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/file-browser/DropOverlay.tsx) | 29 | 保留 | `assistant-web/reader` | P1 | — | 对接 pa_asset_open/pa_upload_open，HTML 静态预览补严格 CSP |
| [`components/file-browser/FileView.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/file-browser/FileView.tsx) | 375 | 改造 | `assistant-web/reader` | P1 | api-types | 对接 pa_asset_open/pa_upload_open，HTML 静态预览补严格 CSP |
| [`components/file-browser/PreviewNeedsReload.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/file-browser/PreviewNeedsReload.tsx) | 18 | 改造 | `assistant-web/reader` | P1 | — | 对接 pa_asset_open/pa_upload_open，HTML 静态预览补严格 CSP |
| [`components/file-preview.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/file-preview.tsx) | 310 | 改造 | `assistant-web/reader` | P1 | api-types | 对接 pa_asset_open/pa_upload_open，HTML 静态预览补严格 CSP |
| [`components/spreadsheet-preview-pane.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/spreadsheet-preview-pane.tsx) | 194 | 保留 | `assistant-web/reader` | 首版暂缓 | fetch | 仅保留来源记录，首版不迁入 XLSX 预览组件。CSV/TSV 独立解析 |
| [`lib/artifact-name.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/artifact-name.ts) | 16 | 改造 | `assistant-web/reader` | P1 | — | 对接 pa_asset_open/pa_upload_open，HTML 静态预览补严格 CSP |
| [`lib/asset-links.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/asset-links.ts) | 86 | 改造 | `assistant-web/reader` | P1 | api-types | 对接 pa_asset_open/pa_upload_open，HTML 静态预览补严格 CSP |
| [`lib/clipboard-files.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/clipboard-files.ts) | 81 | 保留 | `assistant-web/reader` | P1 | — | 对接 pa_asset_open/pa_upload_open，HTML 静态预览补严格 CSP |
| [`lib/extract-file-paths.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/extract-file-paths.ts) | 29 | 改造 | `assistant-web/reader` | P1 | — | 对接 pa_asset_open/pa_upload_open，HTML 静态预览补严格 CSP |
| [`lib/file-preview.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/file-preview.ts) | 94 | 保留 | `assistant-web/reader` | P1 | — | 对接 pa_asset_open/pa_upload_open，HTML 静态预览补严格 CSP |
| [`lib/viewer-sources.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/viewer-sources.ts) | 141 | 改造 | `assistant-web/reader` | P1 | fetch, api-types | 对接 pa_asset_open/pa_upload_open，HTML 静态预览补严格 CSP |

### P2 · 用量中心卡片、图表与汇总参考（4 文件：保留 0 / 改造 4，共 1,608 行）

| 上游路径 | 行数 | 处置 | 目标落位 | 阶段 | 需剥离耦合 | 迁移要点 |
|---|---:|---|---|---|---|---|
| [`components/chat/entries/UsageSummaryView.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/chat/entries/UsageSummaryView.tsx) | 249 | 改造 | `assistant-web/usage-dashboard` | P2 | api-types, Provider | 仅取卡片/趋势图/明细交互，去项目树/美元/品牌映射，对接 pa_usage_get |
| [`components/projects/ProjectDashboard.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/components/projects/ProjectDashboard.tsx) | 1156 | 改造 | `assistant-web/usage-dashboard` | P2 | fetch, api-types, Provider | 仅取卡片/趋势图/明细交互，去项目树/美元/品牌映射，对接 pa_usage_get |
| [`lib/project-usage-totals.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/project-usage-totals.ts) | 107 | 改造 | `assistant-web/usage-dashboard` | P2 | api-types, Provider | 仅取卡片/趋势图/明细交互，去项目树/美元/品牌映射，对接 pa_usage_get |
| [`lib/use-project-dashboard.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/use-project-dashboard.ts) | 96 | 改造 | `assistant-web/usage-dashboard` | P2 | fetch, api-types | 仅取卡片/趋势图/明细交互，去项目树/美元/品牌映射，对接 pa_usage_get |

### P0/P1 · 纯交互 Hooks 与工具库（36 文件：保留 26 / 改造 10，共 2,965 行）

| 上游路径 | 行数 | 处置 | 目标落位 | 阶段 | 需剥离耦合 | 迁移要点 |
|---|---:|---|---|---|---|---|
| [`hooks/use-active-locale.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-active-locale.ts) | 8 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-coarse-pointer.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-coarse-pointer.ts) | 11 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-composed-input.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-composed-input.ts) | 24 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-copy-feedback.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-copy-feedback.ts) | 56 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-desktop.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-desktop.ts) | 17 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-document-title.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-document-title.ts) | 88 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-list-end.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-list-end.ts) | 47 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-media-query.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-media-query.ts) | 23 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-mounted.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-mounted.ts) | 13 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-pane-resize.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-pane-resize.ts) | 122 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-preview-scale.tsx`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-preview-scale.tsx) | 36 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-remembered-count.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-remembered-count.ts) | 31 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-remembered-height.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-remembered-height.ts) | 64 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-smooth-text.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-smooth-text.ts) | 107 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-stable-map.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-stable-map.ts) | 18 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`hooks/use-stick-to-bottom.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/hooks/use-stick-to-bottom.ts) | 268 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯交互/DOM Hook，直接复用 |
| [`lib/chat-activity-time.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/chat-activity-time.ts) | 45 | 改造 | `assistant-web/assistant-api` | P1 | — | 去 provider 枚举与 HTTP 客户端，对齐 IPC v1 DTO |
| [`lib/chat-constants.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/chat-constants.ts) | 79 | 改造 | `assistant-web/assistant-api` | P1 | api-types, Provider | 去 provider 枚举与 HTTP 客户端，对齐 IPC v1 DTO |
| [`lib/chat-draft-storage.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/chat-draft-storage.ts) | 923 | 改造 | `assistant-web/assistant-api` | P1 | api-types | 去 provider 枚举与 HTTP 客户端，对齐 IPC v1 DTO |
| [`lib/chat-helpers.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/chat-helpers.ts) | 157 | 改造 | `assistant-web/assistant-api` | P1 | api-types, Provider | 去 provider 枚举与 HTTP 客户端，对齐 IPC v1 DTO |
| [`lib/chat-message-merge.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/chat-message-merge.ts) | 105 | 改造 | `assistant-web/assistant-api` | P1 | — | 去 provider 枚举与 HTTP 客户端，对齐 IPC v1 DTO |
| [`lib/chat-session.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/chat-session.ts) | 55 | 改造 | `assistant-web/assistant-api` | P1 | api-types | 去 provider 枚举与 HTTP 客户端，对齐 IPC v1 DTO |
| [`lib/chat-types.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/chat-types.ts) | 278 | 改造 | `assistant-web/assistant-api` | P1 | api-types, Provider | 去 provider 枚举与 HTTP 客户端，对齐 IPC v1 DTO |
| [`lib/graphemes.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/graphemes.ts) | 14 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯函数/工具模块，直接复用 |
| [`lib/media-query.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/media-query.ts) | 20 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯函数/工具模块，直接复用 |
| [`lib/message-timestamp.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/message-timestamp.ts) | 40 | 改造 | `assistant-web/assistant-api` | P1 | — | 去 provider 枚举与 HTTP 客户端，对齐 IPC v1 DTO |
| [`lib/new-chat-draft-storage.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/new-chat-draft-storage.ts) | 70 | 改造 | `assistant-web/assistant-api` | P1 | — | 去 provider 枚举与 HTTP 客户端，对齐 IPC v1 DTO |
| [`lib/plain-click.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/plain-click.ts) | 17 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯函数/工具模块，直接复用 |
| [`lib/platform.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/platform.ts) | 3 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯函数/工具模块，直接复用 |
| [`lib/random-uuid.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/random-uuid.ts) | 16 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯函数/工具模块，直接复用 |
| [`lib/scroll-container.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/scroll-container.ts) | 36 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯函数/工具模块，直接复用 |
| [`lib/session-events.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/session-events.ts) | 67 | 改造 | `assistant-web/assistant-api` | P1 | — | 去 provider 枚举与 HTTP 客户端，对齐 IPC v1 DTO |
| [`lib/size-label.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/size-label.ts) | 16 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯函数/工具模块，直接复用 |
| [`lib/stored-preference.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/stored-preference.ts) | 41 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯函数/工具模块，直接复用 |
| [`lib/useContainerBelowWidth.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/useContainerBelowWidth.ts) | 49 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯函数/工具模块，直接复用 |
| [`lib/utils.ts`](https://github.com/rome-os/rome/blob/7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b/packages/web/src/lib/utils.ts) | 1 | 保留 | `design-system / assistant-web` | P0/P1 | — | 纯函数/工具模块，直接复用 |

## 四、`packages/web/src` 原先排除、现全量纳入的 421 个生产文件汇总

以下模块均不引入 Flowy PA 首版依赖与制品，禁止通过隐藏按钮或空接口兼容。Provider 专项 15 个不迁入文件明细另见 [PROVIDER-INVENTORY.md](PROVIDER-INVENTORY.md)。

| 排除分组 | 文件数 | 代码行数 | 代表路径（示例） |
|---|---:|---:|---|
| components/chat（语音/分享/分支/Trace/Widget/模型/内部块等） | 89 | 12,673 | `components/chat/AgentAvatar.tsx`、`components/chat/BranchingChatBubbleIcon.tsx`、`components/chat/ChatComponent.tsx`、`components/chat/ChatPictureSet.tsx`、`components/chat/DelegatedSubagentGroup.tsx` 等 89 项 |
| 上游传输层与非首版工具（fetch/SSE/Electron/模型/云登录/项目） | 63 | 7,645 | `lib/account-switch.ts`、`lib/action-args.ts`、`lib/add-to-desktop.ts`、`lib/advanced-easter-egg.ts`、`lib/agent-catalog-filter.ts` 等 63 项 |
| components 根目录非首版组件（AI Tools/第三方登录弹窗/Team/Device/AppStore/升级） | 47 | 11,767 | `components/AppInstallConfirm.tsx`、`components/AppStoreRemixConfirm.tsx`、`components/AppStoreSheet.tsx`、`components/access-email-input.tsx`、`components/ai-tools-panel.tsx` 等 47 项 |
| 工作区文件管理器与 Monaco 编辑器 | 40 | 6,411 | `components/file-actions.tsx`、`components/file-browser-page.tsx`、`components/file-browser/Content.tsx`、`components/file-browser/ContextMenu.tsx`、`components/file-browser/Dialogs.tsx` 等 40 项 |
| 非首版页面（Projects/Sessions/Routines/Memory/Apps/Share/Onboard 等 25 页） | 35 | 10,164 | `pages/ActivityHeader.tsx`、`pages/AppDetailPage.tsx`、`pages/AppEmbeddedPage.tsx`、`pages/AppFullPage.tsx`、`pages/AppInstallConfirmPage.tsx` 等 35 项 |
| 非首版业务与传输 Hooks（SSE/LiveEvents/App 生命周期/Provider/设备） | 33 | 4,093 | `hooks/use-action-catalog.ts`、`hooks/use-ai-tools-status.ts`、`hooks/use-app-catalog-events.ts`、`hooks/use-app-lifecycle.tsx`、`hooks/use-app-remix-resume.ts` 等 33 项 |
| 第三方连接/OAuth/频道接入 | 28 | 5,967 | `components/ConnectionsSection.tsx`、`components/brand-icons/connection-badges.tsx`、`components/connections/access-kept-warning.ts`、`components/connections/account-actions.tsx`、`components/connections/account-blocks.tsx` 等 28 项 |
| 非首版国际化词条（zh-TW 全套及 activity/apps/onboard/routines） | 20 | 6,269 | `i18n/locales/en/activity.json`、`i18n/locales/en/apps.json`、`i18n/locales/en/onboard.json`、`i18n/locales/en/routines.json`、`i18n/locales/zh-CN/activity.json` 等 20 项 |
| 语音通话与听写模块 | 15 | 2,513 | `components/concierge/VoiceCallHeader.tsx`、`components/spoken-recaps-section.tsx`、`components/voice-conversation-return-bar.tsx`、`components/voice-conversation-rows.tsx`、`components/voice-input-row.tsx` 等 15 项 |
| 壳层非首版组件（多话题列表/AppGrid/Cmd+K/Electron 顶栏/升级提示） | 14 | 4,722 | `shell/AgentOnlyPrompt.tsx`、`shell/AppGrid.tsx`、`shell/ChatListEdge.tsx`、`shell/ChatSearchDialog.tsx`、`shell/ChatSearchHost.tsx` 等 14 项 |
| 主聊非首版扩展（工作目录/记忆层/语音头/话题弹窗/吉祥物） | 12 | 1,521 | `components/concierge/ChatSettingsFields.tsx`、`components/concierge/DraftApp.tsx`、`components/concierge/DraftWorkingFolders.tsx`、`components/concierge/HangUpIcon.tsx`、`components/concierge/RomeMascot.tsx` 等 12 项 |
| components/agent-trace（非首版整目录） | 7 | 1,105 | `components/agent-trace/ActionExecutionTree.tsx`、`components/agent-trace/AgentTrace.tsx`、`components/agent-trace/CollapsedTraceSummary.tsx`、`components/agent-trace/CollapsibleTraceRow.tsx`、`components/agent-trace/TraceDrawer.tsx` 等 7 项 |
| components/brand-icons（非首版整目录） | 6 | 553 | `components/brand-icons/ai-tool-icons.tsx`、`components/brand-icons/connector-icon.tsx`、`components/brand-icons/github-icon.tsx`、`components/brand-icons/google-icon.tsx`、`components/brand-icons/platform-icons.tsx` 等 6 项 |
| components/sync（非首版整目录） | 6 | 1,457 | `components/sync/ChangedFilesDialog.tsx`、`components/sync/NewFolderSyncSection.tsx`、`components/sync/SourceConnect.tsx`、`components/sync/SyncStatusPanel.tsx`、`components/sync/UnifiedDiffViewer.tsx` 等 6 项 |
| components/logo（非首版整目录） | 2 | 85 | `components/logo/index.tsx`、`components/logo/rome-logo.svg` |
| components/setup（非首版整目录） | 2 | 738 | `components/setup/setup-renderer.tsx`、`components/setup/use-setup.ts` |
| components/visitor-chat（非首版整目录） | 2 | 530 | `components/visitor-chat/VisitorChat.tsx`、`components/visitor-chat/use-visitor-chat.ts` |

### 4.1 原先排除、现全量纳入的 25 个上游页面（`packages/web/src/pages/`）

`ActivityHeader.tsx`、`AppDetailPage.tsx`、`AppEmbeddedPage.tsx`、`AppFullPage.tsx`、`AppInstallConfirmPage.tsx`、`AppRemixConfirmPage.tsx`、`AppsIndexPage.tsx`、`AssistantsPage.tsx`、`CallbackPage.tsx`、`ConnectAccountPage.tsx`、`ConnectPage.tsx`、`ConnectionDetailPage.tsx`、`DesktopPage.tsx`、`DeviceActivityPage.tsx`、`DeviceConnectPage.tsx`、`JoinPage.tsx`、`MemoryPage.tsx`、`OnboardPage.tsx`、`ProjectsPage.tsx`、`RoutineDetailPage.tsx`、`RoutinesPage.tsx`、`SessionsOverview.tsx`、`SessionsPage.tsx`、`SessionsTrendChart.tsx`、`share/* (SharePage / PublicFreeGrid / PublicProjectsWidget / ShareBranding)`。

## 五、旧版第三方依赖核查表

### 5.1 `packages/web/package.json` 全部 39 项运行时依赖

| 依赖包 | 上游版本 | `web` 引用 | `ui` 引用 | 许可证 | 处置 | 说明 |
|---|---|---:|---:|---|---|---|
| `@a2ui/react` | `^0.15.0` | 2 | 0 | Apache-2.0 | **移除** | Rome 动态 Widget 协议渲染器，首版不迁 |
| `@a2ui/web_core` | `^0.15.0` | 2 | 0 | Apache-2.0 | **移除** | 同上 |
| `@monaco-editor/react` | `^4.7.0` | 2 | 0 | MIT | **移除** | 工作区文件在线编辑器，Flowy 只读预览不迁 |
| `@novnc/novnc` | `1.7.0` | 2 | 0 | MPL-2.0 | **移除** | 远程桌面 VNC，首版不迁 |
| `@radix-ui/react-dialog` | `1.1.15` | 2 | 2 | MIT | **P0 必留** | 全工作区须严格锁定单一版本（防 dismissable-layer 双实例锁死点击） |
| `@radix-ui/react-icons` | `^1.3.2` | 12 | 0 | MIT | **按原版保留** | 初筛命中 3 处，按页面核验 |
| `@rome-os/node-ui` | `workspace:*` | 6 | 0 | MIT | **移除** | 本机节点监控 UI，P4 牧马人前无消费者 |
| `@rome-os/rome-web-components` | `workspace:*` | 6 | 0 | MIT | **移除** | 新闻卡片/链接预览片段，首版不迁 |
| `@rome-os/ui` | `workspace:*` | 114 | 2 | MIT | **迁入自持** | 提取 61/63 核心文件构成仓内 frontend/design-system/ |
| `@rome/api-types` | `workspace:*` | 187 | 0 | MIT | **移除** | 上游协议类型，由 Rust 公开 DTO 与 assistant-api 替代 |
| `@streamdown/code` | `^1.1.1` | 0 | 2 | MIT | **P1 必留** | @rome-os/ui/markdown 代码高亮（Shiki） |
| `@streamdown/math` | `^1.0.2` | 0 | 1 | MIT | **P1 必留** | @rome-os/ui/markdown 数学公式 |
| `@tailwindcss/typography` | `^0.5.19` | 0 | 0 | MIT | **P0 必留** | 语义化 prose 排版插件 |
| `@tanstack/react-form` | `^1.33.0` | 4 | 0 | MIT | **按需评估** | 上游仅 4 处使用，首版简单登录/设置表单可按需评估是否保留 |
| `@tanstack/react-query` | `^5.62.0` | 85 | 0 | MIT | **P0 必留** | 仅用于只读查询缓存；禁写重试、切号强制 clear() |
| `ajv` | `^8.18.0` | 1 | 0 | MIT | **移除** | 仅服务动态工具/应用 JSON Schema，首版用 zod 统一解码 |
| `cmdk` | `^1.1.1` | 0 | 1 | MIT | **按需评估** | 由 design-system/command 消费，首版不做 Cmd+K 时可暂缓 |
| `date-fns` | `^4.4.0` | 1 | 0 | MIT | **P1 必留** | 日期与时区格式化辅助 |
| `docx-preview` | `^0.3.7` | 1 | 0 | Apache-2.0 | **首版暂缓** | 首版不引入 DOCX 内嵌预览依赖 |
| `i18next` | `^26.0.10` | 27 | 0 | MIT | **P0 必留** | 中英文双语核心引擎 |
| `i18next-browser-languagedetector` | `^8.2.1` | 1 | 0 | MIT | **P0 必留** | 浏览器/系统语言自动识别 |
| `input-otp` | `^1.4.2` | 0 | 1 | MIT | **P0 必留** | 邮箱验证码输入组件（pa_login_finish） |
| `katex` | `^0.16.27` | 0 | 1 | MIT | **P1 必留** | Markdown 数学公式渲染（按需懒加载） |
| `lucide-react` | `^0.468.0` | 159 | 9 | ISC | **P0 必留** | 保留原版使用位置 |
| `monaco-editor` | `^0.55.1` | 0 | 0 | MIT | **移除** | 体积大（>5MB），静态阅读改用轻量等宽只读视图 |
| `motion` | `^12.38.0` | 2 | 0 | MIT | **按需评估** | 上游仅 2 处生产引用，可用纯 CSS 过渡替代以减包 |
| `pele` | `^1.8.0` | 0 | 1 | MIT | **P1 必留** | @rome-os/ui/diagram-renderer 消费的 Mermaid 无头渲染库 |
| `react` | `^19.1.0` | 397 | 47 | MIT | **P0 必留** | 前端核心框架（React 19） |
| `react-day-picker` | `^9.14.0` | 0 | 1 | MIT | **按需延后** | 仅由 calendar.tsx 消费，P0/P1 暂缓 |
| `react-dom` | `^19.1.0` | 7 | 0 | MIT | **P0 必留** | React DOM 运行时 |
| `react-i18next` | `^17.0.7` | 250 | 0 | MIT | **P0 必留** | React 双语绑定 |
| `react-medium-image-zoom` | `^5.4.5` | 6 | 0 | MIT | **P1 必留** | 聊天与预览图片点击缩放 |
| `react-router-dom` | `^7.1.0` | 80 | 0 | MIT | **P0 必留** | 路由与覆盖式设置弹窗路由 |
| `recharts` | `^3.9.2` | 2 | 0 | MIT | **P2 延后** | 仅在 U2 用量中心趋势图表接入时引入 |
| `sonner` | `^2.0.7` | 39 | 1 | MIT | **P0 必留** | 轻量级 Toast 通知组件 |
| `streamdown` | `^2.6.0` | 0 | 6 | MIT | **P1 必留** | 流式 Markdown 渲染核心 |
| `xlsx` | `cdn.sheetjs.com/0.20.3` | 1 | 0 | Apache-2.0 (非npm外链) | **首版暂缓** | 首版不引入 SheetJS CDN tarball，后续启用前复核版本与许可 |
| `zod` | `^4.3.6` | 24 | 0 | MIT | **P0 必留** | assistant-api 公开 DTO 严格运行时解码校验 |
| `zustand` | `^5.0.2` | 2 | 0 | MIT | **移除** | 上游仅用于不迁入的 file-browser 目录编辑器 |

### 5.2 `packages/ui/package.json` 全部 19 项直接依赖（`frontend/design-system/` 继承）

| 依赖包 | 上游版本 | `ui` 引用 | 许可证 | 处置 | 说明 |
|---|---|---:|---|---|---|
| `@radix-ui/react-avatar` | `^1.1.12` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@radix-ui/react-checkbox` | `^1.3.11` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@radix-ui/react-context-menu` | `2.2.16` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@radix-ui/react-dialog` | `1.1.15` | 2 | MIT | **P0 必留** | 全工作区须严格锁定单一版本 |
| `@radix-ui/react-dropdown-menu` | `2.1.16` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@radix-ui/react-hover-card` | `1.1.15` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@radix-ui/react-popover` | `1.1.15` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@radix-ui/react-radio-group` | `^1.4.0` | 3 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@radix-ui/react-scroll-area` | `1.2.10` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@radix-ui/react-select` | `2.2.6` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@radix-ui/react-slot` | `^1.2.4` | 6 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@radix-ui/react-switch` | `^1.2.6` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@radix-ui/react-tabs` | `^1.1.13` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@radix-ui/react-toolbar` | `^1.1.19` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@radix-ui/react-tooltip` | `1.2.8` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `@streamdown/cjk` | `^1.0.4` | 1 | MIT | **P1 必留** | 流式 Markdown 中文排版支持 |
| `class-variance-authority` | `^0.7.1` | 6 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `clsx` | `^2.1.1` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |
| `tailwind-merge` | `^3.6.0` | 1 | MIT | **P0 必留** | design-system 底层原语/样式工具 |

### 5.3 字体资产与许可（P0 必须本地化打包）

| 字体族 | 上游字重 | 用途 | 许可证 | 处置 |
|---|---|---|---|---|
| `Funnel Sans` | 300, 400, 500, 600, 700 | 主界面无衬线字体（中文回退系统字体栈） | SIL OFL 1.1 | 剔除 Google Fonts 外链，本地打包 `.woff2` 并写入 `NOTICE` |
| `Petrona` | 400–700 + italic | 长文阅读衬线字体 | SIL OFL 1.1 | 本地打包 `.woff2`（或按需裁剪）并写入 `NOTICE` |
| `IBM Plex Mono` | 400, 500, 600 | 代码块、标识符与等宽数字 | SIL OFL 1.1 | 本地打包 `.woff2` 并写入 `NOTICE` |
