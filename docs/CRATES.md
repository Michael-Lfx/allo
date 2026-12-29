# 附录 A · 按旧包复核新产品的来源

Provider 增补不新增 crate。旧宿主档位校验移交现有连接职责，数据与渲染按 [00A](PROVIDER.md) 分工。

范围为[历史工作区](https://github.com/Michael-Lfx/allo/tree/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip)的 34 个成员和 12 个非成员包。从旧线取 5 个来源库，另建 1 个 Tauri 宿主，P3 的晨报后端由新应用自有。下面“保留”4 个指选择必要源码，其中三项直接采用新名。“拆留”1 个指去 UI 后放入新包。“提取后退出”6 个只带入所列语义或测试。“仅留 main”23 个表示仍由原线维护。**表中所有退出、移除、退役都限于新 PA 依赖与制品**，绝不要求清理原工程，亦不要求先搬入再删除。新名称见[开发约定](../AGENTS.md)。11 个直接声明 GPUI 的包中仅 Client 提取非界面实现。旧牧马人发现代码可供后续参考，不引入旧引擎包。

| 当前 crate | 裁决 | 提取或不保留的内容 | 调用方、断开条件与验证 |
|---|---|---|---|
| flowy-pa-harness | 保留 | 唯一 PA 业务内核，Pi、主聊、Work、chat_message、task_chat、版本和附件。保留 prompts 与无 UI 测试 | 生产路径由 PA Client 装配，核对持久受理、并发修改、重启与附件绑定。不可反向引入宿主或旧 Agent |
| flowy-core | 保留 | 路径、持久化、时钟与文件原语 | Harness、Auth、Client 仍消费。跟随原件、路径及原子写测试，无需另造 core |
| flowy-auth | 保留 | 登录、SessionStore、目录、权益、余额、个人积分趋势、调用分页和单轮回执 | 由宿主与网关调用。切号、撤权和后台目录刷新要重验。不向 JS 导出会话凭据 |
| flowy-net | 保留 | 传输、取消、超时和已有网络限制 | Auth、Client 依赖。生产禁用 test-support。不得以宿主直连代替正式账号网关 |
| flowy-pa-client | 拆留 | 按账号及调用核实用量视图。留 client.rs、gateway.rs、静态正文解析。解除 desktop 对 Client 与 scraper 的捆绑。fixture 限测试，移除 window.rs、GPUI、flowy-ui、旧 i18n 依赖和相关示例 | 保留 test-support 内可用的无头样本。本地工作区 Client 由宿主持有，网关按云会话换代。生产、开发、样例和测试依赖都查，原 GPUI 行为有替代用例才撤。pa_probe、pa_pair、pa_desktop 都读旧 desktop_root，留旧线作证，禁止新端运行。迁移窗口交互断言，不移植旧探测路径 |
| flowy-agent | 提取后退出 | 提取 web_tools 已核准的网络解析和用例，以及 model_directory.rs 的三档目录顺序与等级语义到 PA Client；重定义最小档位数据，目录及权益来自 flowy-account，不依赖旧 Model/TierSpec | 原 App、Studio、Board、Composer、Desktop、Ports 随旧线退出。禁用 Router、旧 Work 和旧工具注册，核对三档授权、拒绝和回退前提 |
| flowy-app | 提取后退出 | 转写 studio_bridge.rs 的账号代际、目录刷新与绑定，session.rs 的隔离原则、登录与退出。移植 pa_surface.rs 业务验收断言 | 仅 Desktop 使用。宿主隔离旧云结果，重新登录后恢复本地视图，默认主入口真走 PA。旧设置、媒体泵和自动化不装配 |
| flowy-desktop | 提取后退出 | 保留启动、实例与显式退出要求。新 `desktop/`（包 `flowy-pa-desktop`） 负责构建入口、身份和生命周期 | 独立 EXE 验证包名、数据根和进程所有权。退役旧 bin、动态链接、dx 和旧打包引用 |
| flowy-shell | 提取后退出 | 转写 PA 所需关窗、退出、重开语义。旧托盘、深链、通知、自启不自动继承 | 旧 App、Desktop 引用清零；明确退出与 React 卸载分开验收。未承诺后台守护进程 |
| flowy-i18n | 提取后退出 | 仅提取 PA 可见词义与现有语言键核对依据，交给 React 语言资源。Rust 返回稳定错误类别 | 移除 GPUI 消费者并查 Client 唯一剩余用法。保留所迁页面多语言契约和占位符，不将首轮中英文冒充 23 种语言都已验收 |
| flowy-composer | 提取后退出 | 迁移必须验收的输入、草稿、中文组字、单次发送语义；界面直接取 Rome，不搬 GPUI 实现 | 旧 Studio/Desktop 退出。验证 Enter、连点和重挂不重复，未支持功能无按钮 |
| flowy-ui | 仅留 main | GPUI 主题和组件不迁，使用上游 React 组件子集 | 检查 Client 的 feature、样例和 dev 依赖，确保没有 GPUI 视觉库 |
| flowy-studio | 仅留 main | 旧 Home、Chat、Board、自动化管理页和抽屉整套退出 | Desktop、App 不再装配。无旧会话 fallback，主聊由 React 承载 |
| flowy-studio-ports | 仅留 main | 无 GPUI 仍含 Agent/Creation 类型、看板和诊断投影 | 只服务老 Studio、Board、Composer，不能作为新 IPC 协议 |
| flowy-board | 仅留 main | 原全局看板、旧回执和诊断界面 | 新任务卡只消费 PA 任务。旧 12 条过滤负例留在 main，未在新线宣称修复 |
| flowy-agent-core | 仅留 main | 旧消息、工具、执行与审批契约不整包引入 | 原 Agent、MCP、作品工具均不进新线。超出现有授权的能力不开放，保留 PA 现有拒绝保护 |
| flowy-agent-store | 仅留 main | CAS、JSONL、WAL、旧 SQL 合同 | 旧 Agent/Core 消费。PA 自有 SQLite，禁止混库。Windows 忙锁复现留 main |
| flowy-creation | 仅留 main | 作品、剧本、文本保存与索引 | App、Library、Manuscript、Production、Ports、作品工具均不在 PA 链；原件不搬 |
| flowy-create | 仅留 main | 创作工作台、解码和模型菜单 | 仅旧 App 调用，无创作导航或占位 |
| flowy-creation-tools | 仅留 main | 旧 Worker 作品工具适配 | 依赖 agent-core 与 Production，旧 Agent 注册点一起退出 |
| flowy-manuscript | 仅留 main | 角色、文稿编辑、GPUI 视图 | App、Create 专用，不为普通 Markdown 附件迁入 |
| flowy-production | 仅留 main | 每作品制作库、分镜和制作状态 | App、作品工具、媒体执行器消费，不用作 PA 任务库 |
| flowy-media-gateway | 仅留 main | 媒体模型、上传与轮询 | App、媒体任务消费，不属于 PA 文本模型网关 |
| flowy-media-compose | 仅留 main | 字幕、转码参数 | App、媒体任务消费，首版无需 FFmpeg |
| flowy-media-jobs | 仅留 main | 生成、下载与媒体恢复 | App 媒体泵不启动，不读取旧媒体队列 |
| flowy-library | 仅留 main | 资料库、作品架、完整文件浏览预览 | App、Studio、Desktop 及创作模型耦合整组退出。PA 阅读仅走已交附件 |
| flowy-memory | 仅留 main | 作用域长期记忆、旧库与管理 | Agent、App、Studio、Composer 消费。主聊历史仍由 Harness 保留；禁止访问旧记忆库 |
| flowy-automation | 仅留 main | 日程、监听、调度与管理页 | 原 Agent、App、Studio 消费。新进程不启动旧调度器，用户已有计划不清理 |
| flowy-skills | 仅留 main | 安装中心和外部技能缓存 | 旧 Agent/App 消费。Harness 自带提示词与单文档工具不依赖此包 |
| flowy-mcp | 仅留 main | 内置联网 MCP 适配 | 旧 Agent 消费，依赖 Agent Core。新端不带旧 MCP 包。P2 独立验证获准搜索通道和指定网址读取，无法解耦则保留阻塞 |
| flowy-runtime | 仅留 main | Windows 下载与安装依赖 | 旧 App、Agent 消费。与 Pi-Rust 执行循环无关，不触发安装 |
| flowy-local-engine | 仅留 main | 本地推理引擎安装、子进程 | 原 App 调用。首版只接现有授权云档，不读旧偏好或悄悄切换本地选项 |
| flowy-obs | 仅留 main | 旧 App/Desktop 的遥测与崩溃接线 | 不搬遥测。新宿主只保留验收必需的本地脱敏日志，不默认外传 |
| flowy-ota | 仅留 main | 原升级包、检查与发布 | 旧 App 使用。新身份无旧更新源、无自动注册、无签名或发布动作 |

### 12 个非成员包不能漏查

源自 `git ls-files` 对旧基线嵌套项目的 Cargo.toml 盘点。`flowy-dylib` 是独立工作区，`patches/accesskit_windows` 在工作区排除列表，`scripts/dx-capture-wrapper` 另有自己的 workspace。用 [清单索引](DEPENDENCIES.md) 复查每个路径和哈希。

| 包 | main-latest 判定 |
|---|---|
| flowy-dylib | 随 dynamic_linking 入口退出，含非 Windows 相对路径。不能只删成员路径 |
| flowy-dylib-office | 旧 Windows 开发门面根，退出 |
| flowy-dylib-drawing | 绘图开发分组，随 office 退出 |
| flowy-dylib-pdf | PDF 开发分组，随 drawing 退出 |
| flowy-dylib-tools | 旧工具动态依赖分组，退出 |
| flowy-dylib-ai | 旧 AI 动态依赖分组，退出 |
| flowy-dylib-net | 旧网络动态分组，退出；与原 flowy-net 的后继 flowy-http 区分 |
| flowy-dylib-ui | 旧 UI 分组，退出 |
| flowy-dylib-base | 旧基础分组，退出；保留原 flowy-core 的后继 flowy-platform |
| flowy-dylib-gpui | 旧图形分组，退出 |
| dx-capture-wrapper | 随 dx 脚本退出，CI 不再查旧热补丁入口 |
| accesskit_windows | 特殊复核项。先查 Cargo.patch、锁文件、目标平台与辅助技术回归。确认无用才移除；若仍是必要补丁则单列保留并说明，按实际解析另列补丁，不计作业务包 |


### 首版新增的独立业务

晨报的 backend 是新包，使用新工作区主库中的自有前缀表。旧自动化、记忆与创作不进入新端。动作注册与使用边界见[能力说明](CAPABILITIES.md)。旧包留在原线的消费者由原线负责，禁止把“新端不依赖”误读成允许从 main 删除。
