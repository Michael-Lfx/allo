# Flowy PA · 前端先行后端接口缺口台账（BG-001 – BG-030）

> **关联议题**：[#895 Main 与 Work 重建及分阶段验收（H0–H5）](https://github.com/Michael-Lfx/allo/issues/895)
> **主迁移计划**：[ROME-FULL-UI-PLAN.md](ROME-FULL-UI-PLAN.md)
> **代码单一真源**：[registry.ts](../frontend/assistant-web/src/backend-stubs/registry.ts) · [client.tsx](../frontend/assistant-web/src/backend-stubs/client.tsx)
>
> **前后端协作铁律**：
> 1. 前端按 Rome 原版完整迁移所有产品 UI 与交互；
> 2. 后端尚未实现的写/读接口统一收敛至 `frontend/assistant-web/src/backend-stubs/`，默认返回 `{ ok: false, status: "unavailable", gapId, ... }`，**在正式页面明确显示“不可用”，绝不先报成功**；
> 3. 每项缺口均列出**页面动作、期望结果与一个失败反例**，待后端给出字段语义、错误码与正反样本并两端确认后，直接替换适配层实现完成接线。

---

## 一、对应后端 H3（优先对齐）

| 编号 | 模块与触发组件 | 建议 IPC | 页面动作 | 期望结果 | 失败反例 | 前端未接入态行为 |
|---|---|---|---|---|---|---|
| `BG-002` | 主聊回复引用（`reply/ReplyBar`、`QuotedReply`） | `pa_message_send(replyToMessageId)` | 点击气泡“回复”并在 `ReplyBar` 发送带引用消息 | 写入携带 `replyToMessageId`，发送后及重开历史均稳定渲染原引用摘录 | 被引用消息不存在或越权时后端返回错误，前端保留草稿与引用条而不报成功 | 显式提示回复引用写接口不可用，保留草稿 |
| `BG-009` | 独立任务面板（`tasks/TaskList`、`RecentChats`） | `pa_task_update` | 在 `/tasks` 或侧栏对任务执行重命名或归档 | 更新权威任务标题或归档状态并在侧栏与任务页同步展示 | 任务已结束或版本冲突时拒绝写入，保持原标题并提示原因 | 菜单操作显式提示不可用，不改动列表标题 |
| `BG-020` | 结构化提问与完整审批流（`entries/QuestionCard`、`approval/ApprovalCard`） | `pa_task_wait_answer` | 在 `QuestionCard`/`ApprovalCard` 提交多题答复或细粒度权限确认 | 按 `taskId + revision + waitId` 实收并切至已受理只读态 | 旧 `waitId` 或过期修订再次提交被拒绝，绝不触发新动作 | 既有单题/基础审批走真实 PA；多题扩展字段显式提示不可用 |
| `BG-010A` | 通用周期任务（`routines/RoutinesPage`、`RoutineDetailPage`） | `pa_routines_{list,save,toggle,runs}` | 在 `/routines` 创建、启停周期任务并查看历史运行记录 | 持久化独立周期任务（非晨报/非一次性提醒），按期触发并留存记录 | 包含未授权工具或非法周期配置时保存失败，列表不出现脏项 | 完整展示页面与编辑抽屉，提交按钮显式不可用 |

---

## 二、对应后端 H4（工作区与扩展对齐）

| 编号 | 模块与触发组件 | 建议 IPC | 页面动作 | 期望结果 | 失败反例 | 前端未接入态行为 |
|---|---|---|---|---|---|---|
| `BG-001` | 受控图片安全读取（`ChatImage`、`ImagePreviewContent`） | `pa_asset_read_image` | 点击聊天图片或附件缩略图打开灯箱预览 | 按受控句柄读取授权图片并离线展示，不暴露本机绝对路径 | 超尺寸、非图片 MIME 或无权限句柄被拒，显示降级提示 | 保留安全占位提示，不加载外部或绝对路径图片 |
| `BG-003` | 技能与命令目录（`composer/SlashSkillMenu`、`AssistantsPage`） | `pa_skills_list` | 在输入框键入 `/` 或进入 `/assistants` 查看可用技能目录 | 返回当前账号授权范围内的技能/命令元数据，前端独立完成斜杠补全交互 | 目录读取失败不阻塞正常输入发送，展示空态与重试入口 | 斜杠弹层正常弹出，显示技能目录暂不可用提示 |
| `BG-011` | 全聊成果聚合分页与筛选（`QuickOutputList`、`OutputsPane`） | `pa_outputs_list` | 打开快捷栏“产出”或全聊成果面板并按类型/关键词筛选 | 分页返回当前会话全部成果，与单消息 `OutputsPanel` 版本号一致 | 切号后迟到的旧会话成果分页因代际失效被直接丢弃 | 保留单消息真实成果绑定；跨会话聚合分页显式提示不可用 |
| `BG-012` | 文件元信息增强（`FileView`、`file-detail`） | `pa_asset_meta` | 打开 `FileView` 或资料库查看文件元信息栏 | 展示真实字节大小、MIME 类型、修改时间与版本号 | 元信息缺字段时降级显示 `-`，不伪造 `0 B` 或假时间 | 已有名称/版本直显，缺失元信息字段显示占位 |
| `BG-013` | 受控文件导出与系统打开（`FileView`、`OutputActions`） | `pa_asset_{export,open_external}` | 在 `FileView` 或成果卡片点击“另存为”或“系统打开” | 由 Tauri 宿主按授权边界安全导出或系统打开 | 用户取消保存或目标目录无权限时明确反馈失败，不报成功 | 按钮可见但显式标注暂不可用 |
| `BG-021` | 思考、工具轨迹与子代理视图（`agent-trace/TraceDrawer`、`SubagentCallView`） | `pa_turn_trace_get` | 点击消息中的 `TraceTrigger` 打开执行轨迹抽屉查看工具与子代理步骤 | 展示本回合脱敏思考摘要、工具入参/出参与子代理执行树 | 轨迹未完成或被脱敏截断时明确标注状态，不泄露凭据或原文 | 抽屉可展开，显示轨迹接口待接入提示 |
| `BG-022` | 记忆管理与聊天记忆层（`MemoryPage`、`ChatMemoryLayer`） | `pa_memory_{list,save,delete}` | 打开 `/memory` 或快捷栏记忆层查看、编辑或删除记忆条目 | 读取工作区记忆并在受控范围内持久化变更 | 超长或受保护记忆条目写入被拒时保留编辑草稿并提示原因 | 浏览框架完整，写操作显式提示不可用 |
| `BG-023` | 工作文件夹授权范围（`WorkingFoldersLayer`、`DraftWorkingFolders`） | `pa_workspace_folders_{list,update}` | 在快捷栏 `WorkingFoldersLayer` 查看或增删授权工作目录 | 返回授权工作目录及读写级别，文件与命令工具严格遵守该范围 | 选择系统敏感目录或不存在路径时后端拒绝授权 | 弹层可打开，增删按钮显式不可用 |
| `BG-024` | 工作区文件树写操作与历史版本（`file-browser/*`、`HistoryPanel`） | `pa_workspace_fs_{mkdir,rename,move,history}` | 在文件树新建文件夹、重命名、移动或打开 `HistoryPanel` 查看历史版本 | 在授权工作区内安全执行操作并保持用户原件不变 | 越出工作区根目录或试图覆盖用户原件时后端直接拒绝 | 保留 `pa_library_get` 与 v1/v2 真实只读预览，写操作显式不可用 |
| `BG-025` | 工作区文件变更与目录同步（`sync/SyncStatusPanel`、`UnifiedDiffViewer`） | `pa_workspace_sync_{status,diff}` | 打开同步状态面板查看文件变更 diff 与同步态 | 返回受控工作区增量差异与同步状态 | 目录离线或发生冲突时暂停自动覆盖并提示冲突项 | 面板可查看，同步动作显式不可用 |
| `BG-028` | 助手预设与能力边界（`AssistantsPage`） | `pa_assistants_list` | 打开 `/assistants` 浏览内置/自定义助手及其技能与工具授权 | 返回当前账号可见助手清单与真实授权状态 | 未授权能力展示锁定态，前端无法绕过开启 | 页面完整展示，列表与切换显式提示待接入 |

---

## 三、对应后端 H5（应用、连接、多话题、用量与安装）

| 编号 | 模块与触发组件 | 建议 IPC | 页面动作 | 期望结果 | 失败反例 | 前端未接入态行为 |
|---|---|---|---|---|---|---|
| `BG-005` | 模型与推理档位切换（`ModelSelectorMenu`、`ReasoningEffortMenu`） | `pa_model_preference_set` | 在输入框或设置页切换可选模型或推理强度档位 | 读取账号权益允许的档位并持久化作用于后续请求 | 无权益档位禁用不可选，切换失败时恢复原配置 | 菜单可见，切换动作显式不可用 |
| `BG-006` | 多话题会话管理（`RecentChats`） | `pa_topics_{list,create,update}` | 在侧栏点击“新话题”或通过菜单置顶、重命名、归档话题 | 持久化多话题列表并跨重启同步，不污染主聊默认会话 | 并发改名冲突或断连时拒绝更新并保持原话题列表，不产生幽灵项 | 主聊与 PA 任务照常可用，新建/改名/归档显式提示不可用 |
| `BG-007` | 侧栏频道与分组（`RecentChats`） | `pa_channels_{list,save}` | 在侧栏创建频道分组并将话题归类折叠 | 持久化频道结构并在重开后保持分组关系 | 空名称或重名频道被拒并给出字段校验提示 | 分组结构完整呈现，创建/编辑显式不可用 |
| `BG-008` | 跨话题与消息全文搜索（`ChatSearchDialog`） | `pa_search_messages` | 在搜索弹窗输入关键词检索话题、消息与任务正文 | 返回当前账号命中片段与时间戳，点击后精确跳转并高亮定位 | 切号后旧账号的任何消息均不出现在搜索结果中 | 页面与任务本地匹配照常工作，消息全文检索引导待接入态 |
| `BG-010C` | 一次性定时提醒（`RoutinesPage`） | `pa_reminders_{list,create,cancel}` | 在 `/routines` 提醒视图创建或取消单次时间提醒 | 到点触发系统/应用内提醒并更新已触发状态 | 提交过去时间点被后端拒绝并提示修正时间 | 完整表单 UI，提交显式不可用 |
| `BG-014` | 通用偏好设置持久化（`SettingsTabPage`） | `pa_settings_patch` | 在设置“通用”修改发送快捷键、通知、代码折叠等应用偏好 | 持久化用户偏好并在重开桌面应用后保持生效 | 保存失败时回滚控件开关并提示手动重试 | 外观/语言/缩放走 PA 真实持久化，其余偏好开关显式不可用 |
| `BG-015` | 连接服务与 OAuth 管理（`ConnectionsSection`、`ConnectionDetailPage`） | `pa_connections_{list,connect,disconnect}` | 在 `/settings/connections` 连接、配置对话规则或断开第三方服务 | 通过宿主受控流程完成授权、刷新连接状态并支持安全断开 | 授权取消或令牌过期时明确展示未连接/需重新授权 | 连接目录与详情页完整展示，连接/断开显式不可用 |
| `BG-016` | 脱敏诊断日志导出（`system-diagnosis-section`） | `pa_diagnostics_export` | 在设置“高级”点击导出诊断日志包 | 输出严格脱敏后的本地诊断包，不含凭据/账单原文/文档原文 | 导出目录不可写时报错，绝不退化为导出未脱敏日志 | 按钮可见但显式不可用 |
| `BG-017` | 用量推理来源正式明细（`ProjectDashboard`） | `pa_usage_sources_get` | 在用量页查看各推理来源消费与 Token 占比表 | 由正式 IPC 返回来源明细并与总览个人金额口径一致 | 部分周期未核实时标注待核实而非伪造为 0 | 保持现有 PA 真实余额与趋势，缺失正式明细时显式标注 |
| `BG-018` | 本机任务归因整组分页（`ProjectDashboard`） | `pa_usage_tasks_page` | 在用量页翻页查看超出最近 16 笔的历史本机任务归因 | 按周期分页拉取完整任务归因并支持点击直达对应任务 | 切号或切换周期时过期的分页回包因代际检查被丢弃 | 现有最近任务直显，更多分页显式标注不可用 |
| `BG-019` | 消息置顶与定位栏（`pin/PinMessageButton`、`PinnedMessageTab`） | `pa_messages_pin` | 点击气泡置顶按钮并在顶部置顶栏点击跳转 | 持久化当前会话置顶消息列表并支持一键滚动定位 | 目标消息不可见时提示定位失败而不崩溃 | 入口完整展示，持久化写操作显式不可用 |
| `BG-026` | 动态应用中心管理（`apps/AppsIndexPage`、`AppDetailPage`） | `pa_apps_{list,install,toggle}` | 在 `/apps` 浏览内置应用（含晨报）、安装/启停动态应用及查看权限 | **晨报无损打开并保留全功能（`#893`）**；动态应用安装经明确权限确认且故障隔离 | 未授权或异常应用展示独立错误卡，不拖垮主壳 | 晨报作为内置应用走真实链路，外部应用安装/启停显式不可用 |
| `BG-027` | 桌面端版本检查与更新（`system-upgrade-section`、`upgrade-dialog`） | `pa_app_update_check` | 在设置“高级”查看当前版本并点击检查更新 | 返回版本信息与受控更新说明 | 离线或检查失败时提示无法检查更新，不卡死加载态 | 版本区块完整，检查更新显式不可用 |
| `BG-029` | 活动与会话统计页（`sessions/SessionsPage`） | `pa_sessions_overview` | 打开 `/sessions` 查看历史会话列表与活动趋势 | 返回当前账号按时间段聚合的会话统计并支持回跳 | 无历史记录时展示标准空态，不出现 NaN 坐标 | 页面与图表框架完整，历史统计显式提示待接入 |
| `BG-030` | 首次安装引导与初始化（`onboard/OnboardPage`） | `pa_onboarding_state` | 首次登录后进入 `/onboard` 完成基础向导配置 | 持久化完成态并跳转主聊工作区 | 中途退出重开可继续未完成步骤，不会反复重置或死循环 | 向导步骤完整呈现，状态落盘显式不可用 |

---

## 四、单列外部依赖与产品取舍项（UI 已确认全量迁入）

> 按 `#895` 要求单列外部依赖与风险；前端按“Rome 中有就全量迁”原则完整迁入原版 UI，未接后端时一律显式标为不可用。

| 编号 | 能力 | 外部依赖与风险 | 建议 IPC | 页面动作 | 期望结果 | 失败反例 |
|---|---|---|---|---|---|---|
| `BG-004` | 语音采集与转写 | 需本机麦克风权限、音频编码与本地/云端 ASR（涉及隐私授权与额外成本） | `pa_voice_{start,stop,transcribe}` | 点击输入框麦克风按钮录制语音并转写为草稿 | 完成权限申请、波形反馈与文本转写填入 | 麦克风拒权或未接入时明确提示不可用，不清空现有草稿 |
| `BG-006D` | 话题与任务永久删除 | 与审计留痕、历史账单归因及“用户原件保持不变”存在潜在冲突 | `pa_topic_delete_permanent` | 在删除确认弹窗确认永久删除话题或任务 | 在满足留痕与原件不变前提下删除记录 | 未开放永久删除时明确显示不可用并引导改用归档 |
| `BG-010B` | 任意 Cron 表达式调度 | 存在高频刷额度风险及桌面休眠错过触发语义问题 | `pa_routines_save(cronExpression)` | 在 `/routines` 高级调度输入自定义 Cron 并保存 | 经频率上限与离线补偿校验后持久化调度 | 非法或超频 Cron 表达式被拒绝并返回可读校验错误 |
| `BG-DOC` | DOCX / XLSX 富文档预览 | `docx-preview`/`xlsx` 存在包体与安全解析面考量 | `pa_asset_read_document` | 打开 `.docx` 或 `.xlsx` 附件进入富文档预览视图 | 离线安全渲染文档或表格，遵守 `2 MiB` 与只读边界 | 损坏文件、含宏脚本或超限文档拒绝解析并展示降级提示 |
