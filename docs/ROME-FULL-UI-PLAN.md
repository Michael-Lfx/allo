# Flowy PA · Rome 前端全量迁移总计划（v2.1 · 含已完成、已停止断点与待办 W0–W7）

> **更新日期**：2026-12-31 14:00
> **主工作树**：[pa-rome-full-ui](file:///C:/code/flowy/pa-rome-full-ui)（分支 `feat/pa-rome-full-ui`，基线提交 `cf107d2a2`）
> **执行状态** W0 已恢复并完成前端检查，W1 主聊交互首批已验证。第 1.2、1.3 节保留原始暂停记录。
> **对齐依据**：
> 1. 上游只读归档 [frontend/rome](../frontend/rome/)（固定提交 `7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b`）实扫全量 **726 个 Web 非测试源文件**；
> 2. 后端追踪 Issue [#895](https://github.com/Michael-Lfx/allo/issues/895)（H0–H5）及 `@hoye1113` 2026-12-31 13:08《Flowy 前后端联验安排》；
> 3. 已拍板产品口径：**① 晨报撤下左侧独立 V11 导航，迁入 `/apps` 应用中心无损承接（保留 `#893` 验收）；② Rome 中有的能力前端全量迁入（含语音/永久删除/任意 Cron/DOCX/XLSX）；③ 后端未实现动作一律经 `src/backend-stubs/` 显式展示“不可用”，绝不假成功。**

---

## 一、全盘进度总看板（已完成 / 已停止断点 / 待办）

### 1.1 ✅ 已完成 · 基础迁移阶段（`pa-rome-rebuild` P0–P6 + 逐态视觉复查，已全部快进合入 `pa-rome-full-ui`）

> 对应分支 `feat/pa-rome-rebuild`（已封板于 `cf107d2a2`），共 9 个正式提交，已映射 **114 个 Rome Web 非测试源文件 + 76 个 Design System 源文件**，保持 224 项 PA 业务/契约/安全单测与 224/224 DOM 矩阵全绿。

| 阶段 | 状态 | 提交哈希 | 已完成范围 |
|---|---|---|---|
| **P0 · 工程准备** | ✅ 已完成 | `9e042e6a4` | 依赖扫描 AST 工具 `scripts/rome-p0.ts`（10 项测试）、96 包裁决、181 起点源码清单、BP01 任务数量回归 |
| **P1 · 基础设施与主题** | ✅ 已完成 | `9e042e6a4` | Design System 全部基础组件、`@radix-ui/react-icons@1.3.2`、Ember/Slate 双主题、`ThemeProvider`、14 个本地 WOFF2 字体、22 项 Mermaid sRGB 主题色、清理 `node.css` |
| **P2 · 快捷任务弹窗** | ✅ 已完成 | `5bd8769cc` | `TaskGlyph`（8 态图标）、`QuickTaskList`、`QuickListParts`、`ConciergeQuickBar`，保留 PA 全部任务保序与选择 |
| **P3 · 外壳、导航与搜索** | ✅ 已完成 | `77004ba0b` | `PageShell`、`builtin-nav`、`app-tile-icon`、`ChatSearchDialog`、`FreeGrid` 分栏拖拽遮罩、侧栏探出与焦点恢复 |
| **P4 · 基础主聊与输入** | ✅ 已完成 | `940c0329e` | `use-bubble-arrivals`、`ChatNotice`、`UploadRing`、`use-composed-input`（中文 IME 组字保护）、`use-fitted-placeholder`、流式锚点与断连留稿 |
| **P5 · 基础文件、资料库与工作区** | ✅ 已完成 | `f01ff89cd` | `file-detail`、`TaskLink`、`HorizontalScrollRail`、资料库双栏拖拽（35%–75%）与网格切换、工作区标签保活 |
| **P6 · 基础用量、登录与设置覆盖** | ✅ 已完成 | `9dfa08b55` | 用量图例/占比条/骨架屏、登录短窗防重提、`use-settings-backdrop` 设置覆盖不卸载主聊、焦点与滚位恢复 |
| **P6 补验与证据** | ✅ 已完成 | `e69f7db53`、`4de8f312e` | BP03 双消息原件/v1/v2 修订复跑、晨报 Rust 联测（18/18 通过）、Windows WebView2 15 组缩放与 IME 协议复验 |
| **逐态视觉复查** | ✅ 已完成 | `cf107d2a2` | 修复 `ChatSearchDialog` 首行留白与列表高度、`FileView` 头部内边距/高度（`87→56px`）、`DropOverlay` 聊天虚线遮罩、`ProjectDashboard` 趋势 `SegmentedControl` 与等宽右对齐表格、周期等待骨架占位 |

### 1.2 ✅ 已完成 · 本轮全量迁移 W0 前半段（位于 `pa-rome-full-ui` 工作树，尚未提交）

> 以下改动已落盘至 [pa-rome-full-ui](file:///C:/code/flowy/pa-rome-full-ui)，按指令已停止继续编码，恢复开工时直接续做 W0.4–W0.6 即可：

- [x] **W0.1 基线同步与环境就绪**：`feat/pa-rome-full-ui` 已快进吸收 `cf107d2a2`，并完成 `bun install --frozen-lockfile`（380 个依赖就绪）。
- [x] **W0.2 前后端解耦适配层与缺口台账**（已跑 `bun test frontend/assistant-web/tests/backend-stubs.test.ts`：**3 pass / 0 fail / 323 断言**）：
  - 已建 [types.ts](file:///C:/code/flowy/pa-rome-full-ui/frontend/assistant-web/src/backend-stubs/types.ts)、[registry.ts](file:///C:/code/flowy/pa-rome-full-ui/frontend/assistant-web/src/backend-stubs/registry.ts)、[client.tsx](file:///C:/code/flowy/pa-rome-full-ui/frontend/assistant-web/src/backend-stubs/client.tsx)、[index.ts](file:///C:/code/flowy/pa-rome-full-ui/frontend/assistant-web/src/backend-stubs/index.ts)：覆盖 34 项缺口单一真源，默认生产态一律显式返回 `status: "unavailable"`，绝不伪造成功；测试态支持注入覆盖验正反例；
  - 已建 [docs/BACKEND-GAPS.md](file:///C:/code/flowy/pa-rome-full-ui/docs/BACKEND-GAPS.md)：按 H3 / H4 / H5 / 外部依赖与取舍分组，逐项写明页面动作、期望结果、失败反例与建议 IPC；
  - 已建 [backend-stubs.test.ts](file:///C:/code/flowy/pa-rome-full-ui/frontend/assistant-web/tests/backend-stubs.test.ts)，并在 [provenance.ts](file:///C:/code/flowy/pa-rome-full-ui/frontend/checks/provenance.ts) `localFiles` 完成登记。
- [x] **W0.3 100% CSS 补齐（源码已落盘，待 W0.6 统一校验）**：
  - 已确认 `frontend/design-system/src/theme/styles.css` 在 `@custom-variant dark` 之后与 Rome `packages/ui/src/styles.css` 逐字一致（零规则缺失）；
  - 已迁入最后一份缺失 CSS：[pending-image-preview.css](file:///C:/code/flowy/pa-rome-full-ui/frontend/assistant-web/src/chat/composer/pending-image-preview.css)（剥离外部 `@import`，保留全部原样式规则），已在 [workspace.css](file:///C:/code/flowy/pa-rome-full-ui/frontend/assistant-web/src/workspace.css) 引入，并在 [rome-sources.json](file:///C:/code/flowy/pa-rome-full-ui/frontend/provenance/rome-sources.json) 与 [rome-kit.test.ts](file:///C:/code/flowy/pa-rome-full-ui/frontend/checks/rome-kit.test.ts) 补齐映射与比对断言。

### 1.3 ⏸️ 当前已停止 / 暂停的全部进度断点（恢复执行必读）

| 工作项 / 工作树 | 当前状态 | 停在何处（精确断点） | 后续恢复方式 |
|---|---|---|---|
| **pa-rome-full-ui W0** | 已恢复 | W0.4–W0.6 前端完成 | W1 接续，正式窗口和非作者签收待办 |
| **`pa-rome-rebuild`（`#881` 保守版）** | ⏸️ **已封板停止** | 停在 `cf107d2a2`（P0–P6 + 逐态视觉复查完成）；尚未合入 `main-latest`，未完成正式桌面入口验证与非作者签收 | 作为稳定保守基线留存，不再继续追加功能，全量工作在 `pa-rome-full-ui` 推进 |
| **PR `#885` / `allo-pa-login`（`G001`）** | ⏸️ **挂起待前端复核合入** | 分支 `feat/pa-login-wire@858a6a521`，后端 CI 已绿、合并干净；正式桌面入口 `main.tsx` 仍锁定在登录页，未与工作区联验 | 按 `@hoye1113` 安排，由前端复核最新 `main-latest` 后优先独立合入，再与后端配对验正式登录/重开/切号 |
| **后端 `#895`（H0–H5）** | 🚧 **后端推进中** | H0（`#896`）、H1（`#897`）、H2 第一阶段（`#900`）已合入 `main-latest@e101575d0`；H2–H3 联合候选停在后端本地 `925ecc767`（未推送，正校准旧稿复核重叠）；H4/H5 待合批 | 前端按本计划 W0–W7 先行迁移全量 UI，并按 `docs/BACKEND-GAPS.md` 分批与 H3/H4/H5 替换接线 |
| **历史冻结工作树（3 处）** | 🛑 **永久冻结停止** | `C:\code\flowy\allo`（`docs/pa-frontend-migration@cf5ae8f50`）、`pa-chat-rome-parity`（`6ee6784e8`）、`pa-rome-v01-v10`（`31ec29744`） | 仅作历史对照与恢复点，严禁再改产品代码或借用其构建产物 |

---

## 二、全盘盘点：Rome 726 个 Web 源文件 100% 去向核查

对 `frontend/rome/packages/web/src/` 全部 **726 个非测试源文件**做差集核查：

| 归类 | 文件数 | 涵盖范围与状态 |
|---|---:|---|
| **已迁基础（`cf107d2a2`）** | 114 | ✅ 已完成（Design System、双主题、基础登录/外壳/搜索/快捷任务/主聊/资料库/用量/设置） |
| **本计划全量迁入的 10 大缺失模块（M1–M10）** | ~325 | ⏸️ M1 已完成一半（CSS 落盘，剩来源网址与 Mermaid）；M2–M10 ⏳ 待按 W1–W7 迁入 |
| **随模块吸收的纯展示工具/Hook/资源** | ~105 | `lib/`、`hooks/` 纯格式与交互辅助 + `pending-image-preview.css`（✅ 已迁）+ 4 套缺失双语（`routines.json`、`apps.json`、`activity.json`、`onboard.json`，⏳ 待随模块迁） |
| **经核验明确排除（不迁入 PA）** | ~182 | 🛑 明确排除，避免外部重型基础设施污染 Tauri 桌面端（明细见下表） |

### 明确排除清单（确认不拖入 PA 桌面端）
| 类别 | Rome 源码位置 | 排除理由 |
|---|---|---|
| Electron 桌面壳与 macOS 私有能力 | `packages/desktop-base-web`、`DesktopTitlebar.tsx`、`desktop-tray.tsx`、`this-mac-settings.tsx`、`lib/electron-shell.ts` | PA 宿主为 Tauri + `desktop-bridge/`，不得混入 Electron |
| 远程 Linux 节点与 noVNC 远程桌面 | `packages/rome-node-ui`、`packages/rome-node-web`、`DesktopPage.tsx`、`desktop-vnc.ts`、`DesktopWidget.tsx` | PA 为本地桌面产品，不引入 `@novnc/novnc` 与远端节点 |
| 公开链接分享、匿名访客与团队拉新 | `pages/share/`、`JoinPage.tsx`、`VisitorChat.tsx`、`PublicChat.tsx`、`team-section.tsx`、`team-{discord,slack,github}.tsx` | PA 为个人账户安全工作区，非多租户公开站 |
| 上游旧认证与设备 CLI 授权流 | `CallbackPage.tsx`、`ConnectPage.tsx`、`DeviceConnectPage.tsx`、`DeviceActivityPage.tsx`、`chatgpt-login-modal.tsx`、`codex-device-login-modal.tsx`、`cloud-login-button.tsx` | PA 使用自有账号登录体系（`#885`）与受控连接器 |
| 重型外部编辑器与外部沙箱 SDK | `monaco-file-editor.tsx`、`components/chat/entries/widget-ui/`（`@a2ui/*`）、`rome-app-host.tsx` | 代码预览使用仓库已装的本地 `Shiki` Worker；避免 10MB+ 外部运行时 |
| 内部调试页 | `pages/dev/` | 非产品页面 |

---

## 三、工程约束与第三方依赖预核查

1. **第三方依赖实扫结论（覆盖全部 M1–M10 325+ 文件）**：
   - **已安装核心包（无需重装）**：`react`、`react-router-dom`、`@tanstack/react-query`、`lucide-react`、`@radix-ui/react-icons`、`sonner`、`recharts`、`i18next`、`react-i18next`、`streamdown`/`shiki`/`pele`。
   - **5 个低频包直接平替，零新增依赖**：`@tanstack/react-form`（2 处→受控表单）、`date-fns`（1 处→`Intl.DateTimeFormat`）、`motion`（1 处→CSS 过渡）、`zustand`（2 处→React Context + `useReducer`）、`react-medium-image-zoom`（3 处→Radix `Dialog` 灯箱）。
   - **2 个富文档包（`docx-preview`、`xlsx`）按“Rome 中有就迁”纳入 W4**：落地前核验包许可、离线构建与安全解析边界并补 B1 单测，同时保留超限/损坏文件只读降级提示。
2. **四条底层检查红线**：
   - **B1（`boundaries.ts`）**：严禁 `fetch`/`WebSocket`/`EventSource`/非授权 `localStorage` 键/`@/` 别名；图标与共享 UI 统一经 `@flowy/design-system` 导出；`SessionsTrendChart` 复用 `recharts` 时统一收口到同一受控图表出口。
   - **PV04（`i18n.ts`）**：新增 `routines.json`、`apps.json`、`activity.json`、`onboard.json` 中英键与 `{{var}}` 必须完全对称，严禁出现 `rome|opencode|google|gemini|openai|anthropic|https?://`。
   - **W09（`provenance.ts`）**：新增源自 Rome 文件全部登记 `rome-sources.json` 并同步刷新 `provenance/README.md`；纯 PA 适配层登记 `localFiles`。
   - **业务只读底线**：`assistant-api/*`、`desktop-bridge/*`、`reader/static.ts`、`usage-dashboard/{metrics,model}.ts`、IPC/RPC 契约、Rust 后端及既有 224 项 PA 测试保持零回归。

---

## 四、10 大缺失模块逐模块全量迁移清单（M1–M10）

### M1 · 100% CSS、来源网址修复与离线 Mermaid 解封（对齐 `#895` 即刻联验 + H4）· 前端已完成
| 状态 | Rome 源文件 | PA 目标路径 | 改造要点 |
|---|---|---|---|
| ✅ 已落盘 | `components/chat/composer/pending-image-preview.css` (97L) | `assistant-web/src/chat/composer/pending-image-preview.css` | 已剥离外部 `@import` 并接入 `workspace.css`、登记 `rome-sources.json` 与 `rome-kit.test.ts` |
| ✅ 已核平 | `packages/ui/src/styles.css` (958L) | `design-system/src/theme/styles.css` | 已验证规则段逐字一致 |
| ✅ 完成（W0.4） | `packages/ui/src/markdown/markdown.tsx` | `design-system/src/markdown/markdown.tsx` | **修 `InertLink` 吞链 Bug**：`safeInertUrl` 仅放行显式 `http(s)://`（拒 `javascript:`/`data:`/`file:`），零 `<a>` 标签禁止外跳；裸 URL 原样显示+一键复制，带标题 `[标题](url)` 同行展示标题+完整 URL+一键复制；兼容流式/正式/重开历史与查询参数 |
| ✅ 完成（W0.5） | `components/chat/ChatMarkdown.tsx`、`ChatCodeBlock.tsx`、`FilePreview.tsx` | `assistant-web/src/chat/*`、`files/FilePreview.tsx` | 增加 `allowMermaid`（复用 `diagram-renderer.ts` 严格 DOMParser SVG 净化与 22 项 sRGB 主题色），在聊天与 Markdown 文件预览中解封离线 `pele` 流程图渲染，同时保持外链/图片/原生 HTML 零放行；补 `chat.json` `markdown.mermaid` 词条 |

### M2 · 主聊全功能交互与输入框（对齐 H3 + H4）· 状态：进行中（W1）
| Rome 源文件 | PA 目标路径 | 改造要点 |
|---|---|---|
| `components/chat/composer/ConciergeComposer.tsx` | `assistant-web/src/chat/ConciergeComposer.tsx` | 统一主聊与右侧任务分栏胶囊输入框视觉（消除 `task={true}` 矩形大白框割裂） |
| `components/chat/reply/{QuotedReply,ReplyBar,ReplyButton,ChainFocusLayer,AskRomePopover,AskRomeSelection,CommentQuotes,SourceLabel}.tsx` | `assistant-web/src/chat/reply/*` | 消息引用摘录、输入框 `ReplyBanner`、悬浮“回复”按钮、引用链聚焦层、划词问 Flowy 浮层（`BG-002`） |
| `components/chat/composer/{SlashSkillMenu,SkillCommandChip,use-slash-skill}.tsx` | `assistant-web/src/chat/composer/*` | `/` 斜杠命令与技能分组选择面板（前端交互全通，目录对接 `BG-003`） |
| `components/chat/composer/{AgentMentionMenu,AgentMentionChip,AppGroupedPickerMenu,use-token-picker}.tsx` | `assistant-web/src/chat/composer/*` | `@` 文件/任务/助手提及补全（优先直读 PA 现有资料库与任务快照） |
| `components/chat/composer/{ModelSelectorMenu,ReasoningEffortMenu,VoiceInputControl,VoiceInputSpokenText,ImagePreviewContent,WorkspaceContextChips}.tsx` | `assistant-web/src/chat/composer/*` | 模型/推理档位菜单、语音录入按钮与动态波形条、灯箱预览与上下文芯片（`BG-001`/`BG-004`/`BG-005`） |
| `components/chat/pin/{PinMessageButton,PinnedMessageTab,MessageLocateIcon}.tsx` | `assistant-web/src/chat/pin/*` | 消息置顶按钮、顶部置顶栏与定位锚点（`BG-019`） |
| `components/chat/{TurnActions,TurnFeedbackButtons,TurnBranchButton,ConciergeUnreadDivider,ConciergeUnreadPill,ChatTimelineRail,ChatImage,ChatPictureSet,PictureWindow}.tsx`、`link-preview/LinkPreview.tsx`、`concierge/ChatHeaderActions.tsx` | `assistant-web/src/chat/*` | 气泡悬浮工具条、未读分隔线与回底药丸、聊天顶部操作区、安全图片集与链接摘要卡（不外联抓图） |

### M3 · 结构化提问、完整审批流与执行轨迹 / 子代理（对齐 H3 + H4）· 状态：进行中（W2）
| Rome 源文件 | PA 目标路径 | 改造要点 |
|---|---|---|
| `components/chat/approval/{ApprovalCard,ApprovalPreviewBody,SecretAccessCard,derive-card-status,use-approval-card}.tsx` | `assistant-web/src/chat/approval/*` | 完整审批预览体、敏感权限说明与状态派生，严格保留 PA `waitId`/修订版本与旧卡只读安全边界（`BG-020`） |
| `components/chat/entries/{QuestionCard,SettledCard,ThinkingBlock,ToolCallView,ToolUseBlock,ToolResultBlock,SubagentCallView,TurnRecapView,AgentCallView,TracePayload,TraceJsonView}.tsx`、`DelegatedSubagentGroup.tsx` | `assistant-web/src/chat/entries/*` | 多题结构化提问卡、思考折叠块、工具入参/出参卡片、子代理委派分组与回合摘要（`BG-020`、`BG-021`） |
| `components/agent-trace/{AgentTrace,ActionExecutionTree,CollapsedTraceSummary,CollapsibleTraceRow,TraceDrawer,TraceRunRow}.tsx`、`LiveTurnActivity.tsx`、`TraceTrigger.tsx` | `assistant-web/src/chat/trace/*` | 侧滑执行轨迹抽屉、动作树形时间线与工具执行步骤折叠摘要（`BG-021`） |

### M4 · 独立完整任务页（`/tasks`）与周期任务 / 提醒中心（`/routines`）（对齐 H3 + H5）· 状态：进行中（W3）
| Rome 源文件 | PA 目标路径 | 改造要点 |
|---|---|---|
| `components/concierge/{TaskList,TaskListPane,task-list-words}.tsx` | `assistant-web/src/tasks/*` | 新增 `/tasks` 路由，打通侧栏与快捷栏页脚 `onOpenTasks`；保留 PA 全部 8 态快照与真控操作，补搜索/筛选/分组折叠/行操作菜单（`BG-009`） |
| `pages/RoutinesPage.tsx` (2,545L)、`pages/RoutineDetailPage.tsx` (366L) | `assistant-web/src/routines/*` | 迁入 Rome 独立周期任务与提醒整页（列表/筛选/开关/运行历史/新建编辑抽屉，含任意 Cron UI）；区分 `BG-010A`（周期）、`BG-010B`（Cron）、`BG-010C`（一次性提醒） |
| `components/chat/entries/RoutineDraftCard.tsx` (499L)、`i18n/*/routines.json` | `assistant-web/src/chat/entries/`、`locales/*/routines.json` | 聊天内周期任务草案确认卡 + 双语词条（清洗品牌满足 PV04） |

### M5 · 记忆管理、聊天记忆层与工作文件夹（对齐 H4）· 状态：⏳ 待开始（W4）
| Rome 源文件 | PA 目标路径 | 改造要点 |
|---|---|---|
| `pages/MemoryPage.tsx` (111L)、`components/chat/MemoryFileSheet.tsx` | `assistant-web/src/memory/*` | 新增 `/memory` 路由，还原记忆文件清单、分类浏览、全文预览与编辑弹窗（`BG-022`） |
| `components/concierge/quick-bar/{ChatMemoryLayer,WorkingFoldersLayer,memory-text}.tsx`、`DraftWorkingFolders.tsx` | `assistant-web/src/chat/quick-bar/*` | 快捷栏补齐“记忆”弹层与“工作文件夹”授权范围展示层（`BG-022`、`BG-023`） |

### M6 · 完整工作区文件浏览器、多格式阅读器、同步与全聊成果（对齐 H4）· 状态：⏳ 待开始（W4）
| Rome 源文件 | PA 目标路径 | 改造要点 |
|---|---|---|
| `components/file-browser/FileView.tsx`、`components/file-preview.tsx`、`components/chat/FileChip.tsx` | `assistant-web/src/files/*` | 承接 `cf107d2a2` 弹窗头部修复，重做 `FilePreview`（本地 Shiki 代码高亮 + 行号 + 复制、Markdown 渲染/源码切换 + 离线 Mermaid）；`FileChip` 按后缀分图标；严守 `2 MiB` 与 HTML CSP 底线 |
| `components/chat/outputs/{OutputsPane,OutputActions,OutputEditor,chat-outputs}.tsx`、`quick-bar/QuickOutputList.tsx` | `assistant-web/src/files/outputs/*` | **保持 PA 原有单消息 `OutputsPanel` 绑定一字不破**；新增快捷栏“产出”弹层与全聊成果聚合面板（`BG-011`–`BG-013`） |
| `components/file-browser/{Shell,Sidebar,Tree,Content,ContextMenu,Dialogs,MoveDialog,HistoryPanel,SearchResults,FolderPanelTabBar,UploadProgress}.tsx` | `assistant-web/src/library/browser/*` | 升级资料库/工作区文件面板：目录树、右键菜单、历史版本 `HistoryPanel`、搜索结果与上传进度（保留 `pa_library_get` 与 v1/v2 真读，写操作对接 `BG-024`） |
| `components/sync/{SyncStatusPanel,ChangedFilesDialog,UnifiedDiffViewer,SourceConnect,NewFolderSyncSection}.tsx` | `assistant-web/src/library/sync/*` | 工作区文件变更 diff 预览与目录同步状态面板（`BG-025`） |
| `components/{docx-preview-pane,spreadsheet-preview-pane}.tsx` | `assistant-web/src/files/*` | 迁入 DOCX / XLSX 原版预览面板（按“Rome 中有就迁”完成安全核查后引入解析能力，异常/超限降级只读提示，`BG-DOC`） |

### M7 · 侧边栏完整对话/话题、频道分组与全局搜索（对齐 H5）· 状态：⏳ 待开始（W5）
| Rome 源文件 | PA 目标路径 | 改造要点 |
|---|---|---|
| `shell/RecentChats.tsx`、`concierge/{TopicChatArchiveDialog,TopicChatDeleteDialog}.tsx`、`components/{rome-input-dialog,rome-confirm-dialog}.tsx` | `assistant-web/src/shell/*` | 顶部“新话题”按钮（`Ctrl+Shift+O`）、频道/分组折叠、任务行左侧 `TaskGlyph` 状态图标、悬停 `...` 与右键菜单（置顶/重命名/归档/永久删除确认弹窗，对接 `BG-006`/`BG-006D`/`BG-007`） |
| `shell/ChatSearchDialog.tsx` | `assistant-web/src/shell/ChatSearchDialog.tsx` | 承接 `cf107d2a2` 留白修复，补齐“话题 / 消息 / 任务 / 页面”全分类 Tab 与时间展示位（`BG-008`） |

### M8 · 动态应用中心（含晨报替代入口）与连接服务（对齐 H5 + `#893`）· 状态：⏳ 待开始（W6）
| Rome 源文件 | PA 目标路径 | 改造要点 |
|---|---|---|
| `pages/{AppsIndexPage,AppDetailPage,AppFullPage,AppEmbeddedPage,AppInstallConfirmPage,AppRemixConfirmPage}.tsx`、`shell/RecentAppsRail.tsx`、`components/{AppStoreSheet,app-action-menu,app-access-panel,app-keys-section}.tsx`、`i18n/*/apps.json` | `assistant-web/src/apps/*` | 新增 `/apps`、`/app-details/:appId`、`/apps/:appId/*` 路由；**撤下左侧栏 V11 独立晨报导航，改由 `/apps` 应用中心内置承载晨报卡片与直达入口**（保留全部晨报生成/查看/历史/配置/个人用量与 `#893` 验收）；外部动态应用安装与权限对接 `BG-026` |
| `components/ConnectionsSection.tsx`、`pages/{ConnectionDetailPage,ConnectAccountPage}.tsx`、`components/connections/*` (17 文件)、`components/brand-icons/*` (7 文件) | `assistant-web/src/connections/*` | 连接服务目录、账号卡片、详情页、对话规则段与本地 SVG 图标（零外链；清洗 PV04 禁用词；授权对接 `BG-015`） |

### M9 · 多 Tab 完整设置中心、助手技能页、活动统计与首次引导（对齐 H4 + H5）· 状态：⏳ 待开始（W7）
| Rome 源文件 | PA 目标路径 | 改造要点 |
|---|---|---|
| `pages/{SettingsDialog,SettingsTabPage}.tsx`、`components/{settings-group,shortcuts-group,chat-list-layout-row,ai-tools-panel,system-diagnosis-section,system-upgrade-section,upgrade-dialog,voice-input-row,voice-terms-row,voice-conversation-rows,spoken-recaps-section,computer-use-section}.tsx` | `assistant-web/src/shell/settings/*` | 保留 `use-settings-backdrop` 覆盖不卸载主聊，还原 6 大设置 Tab（通用、账号与用量、模型与能力、连接器与集成、高级/诊断与更新、快捷键与关于），全量含语音设置行（`BG-004`/`BG-014`–`BG-016`/`BG-027`） |
| `pages/AssistantsPage.tsx` (408L) | `assistant-web/src/assistants/*` | 新增 `/assistants` 路由，承接 H4 技能目录、内置/自定义助手与授权范围浏览（`BG-003`/`BG-028`） |
| `pages/{SessionsPage,SessionsOverview,SessionsTrendChart,ActivityHeader}.tsx`、`i18n/*/activity.json` | `assistant-web/src/sessions/*` | 新增 `/sessions` 活动与会话统计页（`BG-029`） |
| `pages/OnboardPage.tsx` (194L)、`components/setup/*`、`i18n/*/onboard.json` | `assistant-web/src/onboard/*` | 首次安装与初始化引导向导（`BG-030`） |

### M10 · 用量中心满血视觉收口（承接 `cf107d2a2` 余项，对齐 H5）· 状态：⏳ 待开始（W7）
| Rome 源文件 | PA 目标路径 | 改造要点 |
|---|---|---|
| `components/projects/ProjectDashboard.tsx`、`components/chat/entries/UsageSummaryView.tsx` | `assistant-web/src/usage-dashboard/*` | 在 `cf107d2a2` 已修趋势 `SegmentedControl` 与数字表格基础上，将右上角周期切换统一为 `SegmentedControl`，补手动刷新与错误重试，升级 `UsageSummaryView` 总览层次与构成条，补齐来源明细与超 16 笔任务分页归因（`BG-017`–`BG-018`） |

---

## 五、分批实施路线与精确恢复清单（W0–W7）

| 批次 | 状态 | 对应模块与 `#895` 阶段 | 具体交付物与验收门禁 |
|---|---|---|---|
| **W0 · 同步、底座与即刻联验** | ✅ **完成 6/6** | M1 + `#895` 联验要点 | ✅ W0.1 快进 `cf107d2a2` 与装包<br>✅ W0.2 `src/backend-stubs/` + `docs/BACKEND-GAPS.md` + `backend-stubs.test.ts`（3/3 通过，323 断言）<br>✅ W0.3 `pending-image-preview.css` 落盘与 `workspace.css`/`rome-sources.json`/`rome-kit.test.ts` 接入<br>✅ **已完成**：W0.4 修 `InertLink` 来源网址可见+一键复制 → W0.5 解封离线 Mermaid → W0.6 刷新 `provenance/README.md` + 全量 `typecheck/build/provenance/test:frontend` 全绿并提交 W0 |
| **W1 · 主聊全功能与输入体系** | 进行中 | M2 · 对齐 H3/H4 | 统一主聊/任务输入框；回复引用、划词问 Flowy、`/` 斜杠、`@` 提及、置顶消息、语音与模型菜单 UI；保留 IME/幂等/上传/滚锚测试零回归 |
| **W2 · 提问、审批与轨迹/子代理** | 进行中 | M3 · 对齐 H3/H4 | 完整审批预览体、多题 `QuestionCard`、思考/工具/子代理卡片与 `TraceDrawer`；保留旧 `waitId` 只读与 8 态卡测试零回归 |
| **W3 · 独立任务页与周期任务/提醒** | 进行中 | M4 · 对齐 H3/H5 | 新增 `/tasks` 与 `/routines`、`/routines/:id`、`RoutineDraftCard` + `routines.json`；保留 PA 全部 8 态与真控命令 |
| **W4 · 记忆、工作文件夹与完整文件/成果/同步** | ⏳ 待开始 | M5 + M6 · 对齐 H4 | `/memory` + 快捷栏记忆/工作目录层；`FilePreview`（Shiki 高亮/源码切换）、`FileChip` 分类型图标、`QuickOutputList`/全聊成果、`file-browser` 树/历史/菜单、`sync` diff、DOCX/XLSX 预览；保持 `files.test.ts` 与单消息 `OutputsPanel` 零回退 |
| **W5 · 侧栏多话题、频道与搜索** | ⏳ 待开始 | M7 · 对齐 H5 | `RecentChats` 新话题、频道折叠、任务 `TaskGlyph`、右键/更多菜单（置顶/重命名/归档/删除确认弹窗）；`ChatSearchDialog` 全分类与时间戳 |
| **W6 · `/apps` 应用中心（晨报承接）与连接服务** | ⏳ 待开始 | M8 · 对齐 H5 + `#893` | 新增 `/apps` 全套页面与 `apps.json`，**撤左侧栏 V11 晨报并迁入 `/apps` 无损承接**；新增连接服务目录/详情与本地 `brand-icons`；`#893` 晨报单测与 Rust 联测保持全绿 |
| **W7 · 完整设置、助手、活动、引导、用量收口与总验收** | ⏳ 待开始 | M9 + M10 · 对齐 H4/H5 | 6 分类 `SettingsTabPage`、`/assistants`、`/sessions` + `activity.json`、`/onboard` + `onboard.json`、用量周期 `SegmentedControl` 与分页归因；全量 `check:frontend` + 1440/1024/360 逐页视觉对照 + 结合 `#885` 合入后最新 `main-latest` 做 Windows WebView2 真机联验 |


W0 复验（基线 cf107d2a2）首次浏览器断言为 0 个网址复制按钮且无图形文字。启用图形后 V03 首败为源码缺失，补可展开源码后复跑通过。原始记录在本机 .scratch/w0/red2.log、check.log、states2.log、check2.log。check:frontend 通过，227 项通过、2 项 Rust 联测跳过。桌面及触屏均验证了流式、完整、历史组件重挂载与文件预览。未验证真实持久化重开、正式窗口和非作者验收。
---

W0 工作区预览 DOM 矩阵 224/224 通过。W1 首批统一输入框，支持已加载任务及文件名称补全、引用摘录和定位、选择文字、未读提示。引用写、模型、技能、助手、语音、置顶仍不可用。未验真实账号、跨页定位和非作者签收。首次任务内边距 16px 与主聊 8px 不一致，触屏取消引用出现失焦移位，未读分隔缺失。复跑 composer、composer-routing、chat-workspace、chat-geometry、scroll 和 check:frontend 通过。原始日志见本机 .scratch/w1/。

W2 首批沿用现有审批与单题接口，补审批范围及修订提示，增加按 turnId 打开的轨迹抽屉。首次卡片、抽屉缺失和触屏失焦见 .scratch/w2/。复跑 10 项卡片测试、桌面及触屏聊天和 check:frontend 通过。步骤只用受控样本验证，未接真实轨迹和多题数据，未独立签收。

W2 工作区预览矩阵 224/224 通过。W3 首批增加任务与周期任务路由、任务筛选、基础计划编辑预览。首败为路由缺失，移动端复跑改为核对可见任务卡与所选任务 ID。桌面、触屏和快捷栏复验通过，日志见本机 .scratch/w3/。计划服务未接通，不能保存、启停或读取运行历史。聊天草案卡和非作者签收待办。

W4 首批增加记忆页、记忆和文件夹快捷层、已加载成果聚合与文件源码切换。首败、桌面及触屏复跑见本机 .scratch/w4/。前端检查 230 通过、2 项 Rust 宿主联验跳过。BG-011–013、022–023 未接通，记忆草稿仅在弹窗内保留，成果仅含已加载消息和快照最新版本。单消息 OutputsPanel 保持原绑定。文件树、历史、同步与富文档仍待办。

W4 第二批按任务分组已加载资料库结果，新增菜单、同任务同名版本比较与上传状态。BG-024/025 缺目录、远端变更与写权限，保留只读提示。首败和复跑见 .scratch/w4/。桌面和触屏验证分页、右键、v1/v2 受控读取与差异正文转义，工作区预览矩阵 224/224。随后新增 Office 文本降级，最终前端检查 232 通过、2 项 Rust 联验跳过。BG-DOC 尚缺二进制读取，未引入 docx-preview / xlsx 或完成许可、安全与离线构建验收，未验证富文档渲染。

W5 首批增加侧栏新话题与频道、任务状态和操作确认，搜索新增话题 / 消息分类、当前账号已加载消息时间戳与原消息定位。首败与复跑见 .scratch/w5/。桌面与触屏路由、退出清理及原壳搜索焦点/留白/无额外 IPC 复验通过。前端 233 通过、2 Rust 联验跳过。BG-006/006D/007/008 未接通，未开放话题写入、永久删除及跨话题全文服务，未做非作者签收。

### W6 · 应用与连接服务阶段交接（部分完成）

侧栏从直达晨报改为应用中心，沿用原晨报端口与完整窗口路由。应用详情和连接设置可浏览，安装、改编、授权、规则写入仍等待 H5。当前仅晨报已注册，仅 GitHub 和 Slack 有本地品牌图，未核验完整目录。

首败与复验见本地 `.scratch/w6/`。旧导航、连接路由及设置切页均已复验，设置测试等待路由卸载后再检查。前端 234 通过、2 跳过，桌面与触屏路由、晨报、设置、外壳、预览构建、224 项 DOM 通过。隔离 Rust 晨报 empty/source/payer/different 四组通过，source 写一次、查原键两次。未做非作者签收和 Windows WebView2 真机联验。

## 六、34 项后端缺口总索引

全部 34 项后端接口缺口（`BG-001`–`BG-030` 含 `BG-006D`/`BG-010A`/`BG-010B`/`BG-010C`/`BG-DOC`）的完整「页面动作、期望结果、失败反例、建议 IPC 与前端未接入态行为」已单独落盘至：
- 文档台账：[docs/BACKEND-GAPS.md](file:///C:/code/flowy/pa-rome-full-ui/docs/BACKEND-GAPS.md)
- 代码单一真源：[registry.ts](file:///C:/code/flowy/pa-rome-full-ui/frontend/assistant-web/src/backend-stubs/registry.ts) · [client.tsx](file:///C:/code/flowy/pa-rome-full-ui/frontend/assistant-web/src/backend-stubs/client.tsx)

## 七、每批验收底线（恢复执行时严格遵守）

1. **既有 PA 业务零回退**：每批必须通过 `bun run typecheck`、`bun run build`、`bun frontend/checks/provenance.ts`、`bun run test:frontend`（224+ 项 PA 测试）与 PV04 禁用词检查；
2. **源码可追溯**：每批新增 Rome 源自文件登记 `rome-sources.json` 并同步生成 `provenance/README.md`；
3. **不伪造成功**：所有未接入后端的写操作经 `src/backend-stubs/` 显式展示“不可用”，绝不假成功。
