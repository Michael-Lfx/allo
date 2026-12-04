# 动效与视觉系统 · Flowy 1.8

状态：2026-11-21 落盘（2026-12-01 更新真源指针至 `flowy18_wip/` 自包含规范）。**本文只记录依据与决策，不重复规范。**

规范分两层，各管一处，不互相复制：

1. 设计系统与 GPUI 规范唯一真源：[`flowy18_wip/DESIGN.md`](../../DESIGN.md)（配合 [`flowy18_wip/PRODUCT.md`](../../PRODUCT.md)，供 `impeccable` 通过 `IMPECCABLE_CONTEXT_DIR=flowy18_wip` 独立读取，已彻底脱钩仓库根 Tauri/React `DESIGN.md`）。
2. 动效代码唯一来源：[`crates/flowy-ui/src/tokens/motion.rs`](../../crates/flowy-ui/src/tokens/motion.rs)（[`crates/flowy-studio/src/motion.rs`](../../crates/flowy-studio/src/motion.rs) 仅保留 `pub use flowy_ui::motion::*;` 重导出门面）。

改动动效时改第 2 处，理由写回本文；第 1 处只在规范本身变化时同步。

## 一、时长体系

### 已核实的行业档位

IBM Carbon 的六个 duration token：

1. `duration-fast-01`：按钮、开关等微交互，70ms。
2. `duration-fast-02`：淡入，110ms。
3. `duration-moderate-01`：小展开、短距离移动，150ms。
4. `duration-moderate-02`：展开、系统通知、toast，240ms。
5. `duration-slow-01`：大展开、重要系统通知，400ms。
6. `duration-slow-02`：背景变暗，700ms。

**结论：800ms 是上限，不是指标。** Carbon 最慢一档 700ms 只服务全屏遮罩；常规产品交互落在 70–400ms。Carbon 同时规定：时长与移动距离或缩放幅度挂钩，幅度越大才允许更长。

Nielsen Norman Group 的两条原则：

1. 交互越频繁，动画应越短、越克制。
2. 过度动效是可用性问题，必须尊重系统的 reduce motion。

### 为什么选这三个值（决策记录）

1. chip 选中态取 150ms：Carbon 的 moderate-01，高频操作必须短。
2. 分类切换取 240ms：Carbon 的 moderate-02，中等幅度。
3. 抽屉取 320ms：介于 moderate-02 与 slow-01 之间，位移更大，仍低于 400ms 的卡顿阈值。

曲线不再用 GPUI 内置函数近似：`flowy-ui/src/motion.rs` 自己实现了贝塞尔采样，代码跑的与规范写的完全一致。

### 可见性来自幅度，不是时长

1. 深色底上只改透明度几乎不可感知，这是之前「看不到动画」的真实原因。
2. 入场必须带 6–8px 位移，位移提供方向感。
3. 常规交互超过 400ms 会被感知为卡顿。

## 二、视觉统一（impeccable · product register）

### 配色策略

Restrained：带品牌暖墨色的中性单色阶梯与描边优先语法（`Primary` 保留 `fill()`/`on_fill()` 单色反转，`Secondary` / `Danger` 采用透明描边空心按钮，无默认青/蓝模板强调色；仅保留用户主动选择的 `Accent` 偏好色板与验证绿/警示琥珀语义点缀），常规导航、聚焦框与列表选中采用克制的中性明度阶梯。

### 卡片不是默认答案

impeccable 原文：Cards are the lazy answer。首页的 4 张示例卡成立，因为它们承载真实预览图；分类不再用卡片而改用 chips，正是这条的落实；设置项与列表页亦禁用每行套灰卡，统一改用分隔线与行排版。

### 排版层级

- 2026-11-21 初始决策曾沿用旧 `22/28` 标语、`17/22` 标题、`15/22` 正文、`13/18` 控件、`11` 说明口径；
- 2026-12-01 定版统一至 [`flowy18_wip/DESIGN.md`](../../DESIGN.md) 的 `14px` 基准 `TypeScale`（`page_title 20/28`、`section_title 15/22`、`body/control 14/20·21`、`helper 12/18`，多行固定 `1.5×` 行高）；`flowy-ui/src/motion.rs` 已彻底删除过冲曲线 `damped_pop`（无回弹、零内联 `Duration::from_millis`），并集中收口 UI 反馈与防抖常量（`SEARCH_DEBOUNCE` 300ms、`COPY_FEEDBACK` 1200ms、`DRAWER_COPY_FEEDBACK` 1500ms、`ARCHIVE_UNDO_TIMEOUT` 5s）。

补充一条：卡片标题不靠加粗堆叠，靠正文字号 `14/15px Medium` 配合 `ink` 与 `muted` 对比及留白拉层级。

### 禁止项（与 [`flowy18_wip/DESIGN.md`](../../DESIGN.md) 一致）

1. 不做等大卡片墙。
2. 不做渐变文字、彩色侧条（`.border_l_2()`）、装饰性模糊或虚构高斯模糊注释。
3. 不把弹窗当第一选择。
4. 不做编排式入场，页面加载不播序列动画，也不做回弹/过冲动画。

## 三、首页布局规则

1. 标语的几何稳定：所有 chip 统一字重，选中靠颜色而非加粗，避免整列重排导致标语位移。
2. 内容列宽固定 880，由 `w_full().max_w(880)` 约束，不依赖父容器居中。
3. 垂直位置用固定留白，不依赖 `justify_center`（滚动容器高度不可靠）。
4. 响应式：示例卡 `flex_wrap` 加 `min_w(180)`，宽屏一行 4 张，窄屏 2×2，再窄 1 列。
5. 一屏标准：1280×720 逻辑像素下无滚动条。

## 四、待落实

1. chip 字重统一并改为颜色切换（当前选中用 SEMIBOLD，会让整列宽几个像素）。
2. 卡片入场补 8px 位移。
3. 抽屉按 320ms 接入。
4. 示例卡响应式换行。
5. 输入框草稿按会话隔离。
