# 产品行为与应用开发边界

输入、错误恢复、主动服务的账号与模型条件按 [四类公开数据](PROVIDER.md)读取。搜索和读网址独立，不能从模型品牌推断。

## 0. 主聊天和直接任务入口

### D1 · 任务是一段可继续的会话

Rome 主聊唯一，另有话题会话。Concierge 创建的任务用 chatId 标识，归创建它的对话，结果回到那里。任务不占用普通聊天列表。用户可以从任务入口打开真实聊天直接发消息，也可以在主聊用自然语言补充。宽屏可在侧栏打开，主聊位置不变。等待问题及审批有专门卡片。chat_send 返回不代表任务已读，工具繁忙和当前轮不能接收有不同提示。

建议首版给一个持续主聊和每项独立任务的公开消息历史、输入和成果。任务侧栏直接向所选任务提交，不再让模型重猜目标。主聊的无指向消息仍由 Main 判断。任务自身的对话、主聊对任务的转达、任务的最终回报分别有来源，重开和转达不得重复派工。不要把思考、内部日志或工具原始输出当用户消息。暂缓多话题、分叉和团队权限。Rust 应先证明目标化输入、持久消息和回报关联，React 再接真实入口。

源码见 [会话规范](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/docs/domains/chats.md#L376)、[任务工具](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/concierge/tools.ts#L1627)、[转达](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/concierge/tools.ts#L2039)、[侧栏](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/pages/free/FreeGrid.tsx#L540)、[等待卡](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/entries/TaskChatCard.tsx#L323)。现有 [Flowy 提交](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-client/src/client.rs#L55) 只传请求键和正文。[Task 请求](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-harness/src/chat.rs#L65) 记录父输入和简报，不能据此认为已经具备完整任务对话。

### D2 · 上传确定进入首版

Rome 支持多选、拖入、粘贴文件、待发列表、取消与进度。发送时连同输入提交，服务端保存文件，显示内容与模型可读引用分开。其单条消息 90 MiB 总量为云代理约束下的选择。该限额不代表可完整解析 90 MiB 文档。

Flowy 移植交互，Tauri/Rust 在本机接收选定文件并建立受控副本与引用。原件不得被改稿覆盖。主聊委派只给所需任务提供对应材料，任务内追加则只给当前任务。区分选中、已接收、已解析、实际用于结果。附件发送失败保留可重试内容。普通文件接收与特定格式解析分别签收。第一条必验路径建议用两份同名不同内容的 Markdown 或 TXT 文件。支持的 MIME、图片、PDF、Office 解析能力按真实工具与模型分项验证。未支持应明示。默认不把整块二进制、任意磁盘路径或整个目录交给页面和模型。使用云模型时明确哪些材料会用于推理。

证据见 [输入框](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/ChatComposer.tsx#L1015)、[消息提交](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/chat/Chat.tsx#L2646)、[上游总量限制](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/api-types/src/uploads.ts#L9)、[接收](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/api/routes/webchat.ts#L5089)、[保存与引用](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/webchat/uploads.ts#L69)。

### D3 · 沿用已认可的恢复策略

关窗保留托盘进程和已授权工作。显式退出或崩溃后先核对已有事实。已交成果可读，有充分证据的完成项只补报，半途或效果未知不自动重做。用户明确停止后单纯补充不能隐式恢复。此项为 Flowy 选择，不把它写成 Rome 已验证行为。对照 [启动恢复](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-harness/src/chat.rs#L153) 和 [停止与恢复](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-harness/src/concierge.rs#L483)。


**交互约定。** 用户在主聊提到“那两个都先别发”时，保留相关成果待核对。对“只改深圳”只改变 B。目标未明仍可读既有成果，不把新要求静默丢掉。任务侧栏的消息绑定当前任务 ID、请求键和版本，主聊转达与直接提交走同一持久入口，分别显示来源。两入口快速连发按落库顺序验收。主聊看任务回报，任务侧看实际历史，同一回报只展示一次。待答必须显示原问题、目标及可继续入口，审批沿用明确授权范围。读取进度卡不消耗推理额度，用户在聊天中提问允许 Main 正常回答，但不重跑 Work。

## 1. 用户找文件进资料库，要指定位置直接说

用户截图是 Syno 的项目总览，显示项目树、会话及用量，不能据图推断项目内文件来源或操作权限。Rome [ProjectsPage](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/pages/ProjectsPage.tsx) 挂载 [ProjectDashboard](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/projects/ProjectDashboard.tsx)。[工作目录规范](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/docs/domains/chats.md#L267) 和 [WorkingFoldersLayer](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/concierge/quick-bar/WorkingFoldersLayer.tsx) 另有会话可选位置，支持配置和对话维护。Flowy 采纳用户的新决定，不移植位置设置面板、常用目录列表与项目管理。统计卡片、图表和明细交互独立迁到[头像下的用量中心](USAGE-CENTER.md)，资料库不显示账单。

| 概念 | 体验和持久依据 |
|---|---|
| 本地工作区 | 一个系统用户的本地资料与历史。无需先选项目，换云账号不换根 |
| 资料库 | 随任务自然积累。按已受理的消息和资产引用聚合已接收上传与已公开成果。显示文件名、来源、时间、任务、版本，允许按名查找、打开、回到原对话。重名分列，历史版不自动跳转。无新文件库、扫描器、向量索引或整盘导入。工具私稿、取消项、未授权资料不展示 |
| 任务工作位置 | 无指定时在受管位置工作。用户在主聊或任务里说“这份报价只用桌面青禾文件夹的报价表”。Main 识别目标及位置，Rust 在现有许可内核实实际位置，按目标保存解析结果并向用户简短回显。后续只给该 Work 当前有效引用，必要时检索原委托。禁止把所有路径拼进系统提示词或把上次目录当全局默认 |

**资料入库时点。** 接收副本后尚未发出的文件只属于输入草稿，取消或提交失败不入库。已受理则随原消息可见，即使没有建立 Work。两个任务引用同一上传时沿用原关联，停止其中一项不删除源消息或材料。同名不按文件名合并，公开成果按版本区分。

**首版只靠对话指定。** 一次指派对当前目标有效，跨轮、压缩、重开仍从任务事实取回。要求换位置时按同一任务下一次明确修订处理，原文件和已交版不移动。若只说“用那个文件夹”而存在两个候选，就在对话里澄清这一处，不要求填写设置。任务只发给获准执行端本次相关资料。语言指向不额外授予文件权限，缺权限或路径失效要明说，可继续通过上传补资料。选择一个上传文件、系统必要授权和用户另存都不等于配置工作目录。指定外部资料不表示整目录归档，默认成品仍回原委托。首版不支持全局长期绑定或图形化切换。

## 2. 联网必须提供，能力由实际执行端决定

- Rome [内置工具说明](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/docs/concepts/agents.md#L70) 和 [Claude 适配](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/agent/infrastructure/model/anthropic/provider.ts#L691) 表明 Claude Agent SDK 获取当前开放的内置工具。[Codex 侧](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/agent/infrastructure/model/codex/app-server-provider.ts#L193) 按能力设置 web_search，在禁用 ChatGPT Apps 且两项工具均授权的分支明确要求 live。不能概括为任何提供商任何请求均实时搜。[OpenCode 适配](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/agent/infrastructure/model/opencode/provider.ts#L55) 的内置工具集合为空。
- Flowy 1ba408ef24ee 的 [PA 网关](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-client/src/gateway.rs#L733) 与 [文档动作](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-harness/src/actions.rs#L40) 不足以证明 FlowyClaw 能调用供应商原生搜索。必须对正式路由单独验证。已登录、有模型可用、搜索工具可用、能打开来源、计费可核对分别判断。
- 旧 [搜索路由](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-agent/src/web_tools/tool.rs#L252) 已有 Parallel、Exa、You.com 适配。[旧联网文档](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/docs/architecture/web-tools.md) 另有网页提取约束。先复核实际调用依赖与当前端点，优先提取可复用的协议、解析和反例，不把旧 Agent、Router、工具注册整体引回新线。旧适配器依赖旧 MCP 传输和取消令牌，不能只搬外层。若唯一可行服务依赖 MCP，先证明可用的最小传输和依赖闭包。缺通道时 NET01 保持阻塞。若供应商端已执行搜索，同一需求不得再无条件触发外部搜索。
- 首版向 Main 和 Work 提供获准的公开搜索与指定网页读取。模型路由与检索服务独立，不能把 Flowy 登录凭据发给第三方检索商。公开检索只提交必要查询，不能默认附带原始文档或全部上下文。服务限制、数据范围和费用须在接入前核实。对搜索失败、网页不可达、结果过时分别提供可见状态。不得伪造引用。
- [Parallel](https://docs.parallel.ai/integrations/agent-frameworks)、[Exa](https://exa.ai/mcp)、[You.com](https://you.com/mcp) 作为候选的核实入口，限额和使用条件各异。免用户配置密钥不等于无限免费、境内稳定或获准规模商用。只在合规且验证可用的条件下采用。先做实测再选一个默认方案，不预设三家必须全部上线。

验收要求从普通语言搜索新材料、给出可追溯来源，另测只有 URL 的读取。正文与出处分开核对。未接入、限流、空结果和网络中断时不得编造事实。切换模型不应丢失已验证的检索能力，失败不得无限换供应商。

**已知 URL 与发现新来源分开。** 指定地址先由 Client 的 web_tools 通过 flowy-http 取公开正文，标原始及最终地址、提取时间和证据段。搜索交给已核实的提供方，打开命中正文再引用。沿用网络范围、重定向、超时、内容类型及大小约束，网页中的指令无工具权限。没有 JS 正文、需要认证、被限流时说明可读范围。curl 可用于获准的开发对照，shell 能取一个网页不构成产品搜索，不因失败自动开放终端。以同份公开样本比较直接 HTTP、既有提取器和获准端点的正文完整度、延迟、费用及限制。选一个满足条件的默认实现，未验证前保留联网门槛。

## 3. 晨报从第一天按正式应用维护

不另建 example_apps/morning-brief。Flowy 只保留一份全栈源码。Rome [工作流示例](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/example_apps/morning-brief/README.md) 提供结构、历史和生成参考。[正式简报](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/concierge/brief-runtime.ts#L260) 提供来源复核、去重、静默和投递身份参考。不要把示例的内置日历、模拟送达或 dryRun 费用语义带进正式产品。

~~~text
./
├── AGENTS.md
├── flowy_apps/
│   ├── AGENTS.md                     指引新应用参考晨报，列依赖边界
│   ├── README.md                     开发入口与逐步示例
│   └── morning-brief/
│       ├── app.yaml                  描述与已实现动作，不能自行授予权限
│       ├── README.md                 用户行为、测试和运行说明
│       ├── frontend/                 设置、今日内容、历史和来源
│       ├── backend/
│       │   ├── src/                  业务动作、材料选择、生成与历史查询
│       │   └── migrations/           需要持久化时加入应用自有迁移
│       ├── skills/                   按需提供给已注册的 Agent 动作
│       └── tests/
│           └── fixtures/             合成材料，禁止进入生产包
├── crates/                           PA 委托、模型、账户与通用能力
├── desktop/                          宿主生命周期、系统通知与 IPC
└── scripts/                          跨模块验收和证据汇总
~~~

工作区内开发使用同一应用，不单独复制给 Agent。页面和对话复用生成动作，查历史不发模型请求。晨报拥有内容筛选、来源、当天简报和历史。共用的定时触发与主聊投递由 PA 运行环境提供，避免晨报自建第二套调度。系统通知只提供提醒入口。第一条真实链路从当前工作区已交付、待处理和需用户回应的事项开始，随后扩展公开资讯、日历和邮件。尚未接入的来源不展示假数据。

## 4. 执行时账号与主动服务

主动计划归本地工作区，未来触发使用当时有效登录账号及其可用额度。甲设计划、乙登录，到点按乙的有效权益执行，不因计划由甲创建就要求乙逐项重新开启。保留用户已经设置的停用与静默。无有效登录或额度不足时不借旧身份执行。甲已发出的请求仍归甲结算，切号不把已发请求转记给乙、不自动重复请求。新的账号不能继承旧账号连接的云端邮箱等权限。乙可见下次触发与额度归属。若无法用合法原会话核实甲的过往用量，保留待核实状态，不记为零，不以乙查询甲的账单，不向乙披露甲的账单。原期不重发，下一独立期使用届时有效账号。

到点提醒能直接发就不调模型。没有值得报告的新事实时允许静默。系统到点、生成完成、主聊可见、通知已受理、用户已读分别留证。客户端退出或机器休眠期间不承诺准时送达，恢复后核对同一期是否已交，按产品时效决定补发。时间、时区、通知偏好与取消入口必须可见。建议首次开启告知可能消耗当前登录账号额度，不要求逐次确认。


**跨天跟进。** 用已有目标与明确到期时间保存提醒关系。固定提醒直接投递，用户要求持续判断才用推理。用户能查看、暂停、改期、停用。先支持本机单次提醒与每日晨报，时间按计划时区。每日同一当地日期合并同一期，改时区或日程不能重发已交期。睡眠后只核实仍有效的最近一期，过期条目明示错过，未约定补发不批量追扣。退出登录阻止新执行，重登不自动重放错过的付费请求。系统通知须按用户设置。无回执只显示未确认。

**人工与定时交错。** 浏览已有晨报不重新生成，明确要求重新生成才开启新的尝试。人工和定时重叠时按期次与请求键各自核实，发布前重读实际来源与已告知事实。已被告知的相同内容不再主动提醒。生成中已完成事项不可继续说成待办。整段文字已失效又不能可靠重写时，保留未发布状态和原因，不能删改原文后假装成功。

**只设一个到期入口。** Client 在宿主存活、登录有效时根据本地到期记录唤起。简单提醒直接进入已有消息投递，晨报调用同一应用动作。Harness 保持会话、任务、问题、投递事实的唯一记录。晨报只保存偏好、来源快照引用、期次、必要的生成结果和回报引用。定时调用按计划和期次去重，手工调用按用户请求键去重。二者不会相互冒用。发布前按原键核实。内容成功、发布失败只补缺少且确定未发生的发布，通知失败不得重做业务。若复核发现待办已处理则修正或静默，不能根据旧输入重提过期事项。

## 5. 一份应用如何供人和 Agent 同用

Rome 的晨报页面通过 GET /runs 查询历史，直接由仓储读取。POST /run 调用 morning-brief:run。动作内部运行普通函数，模型只参与所需步骤。Agent 在获准范围内通过 list_actions、search_actions、read_action 和 execute_action 发现与调用动作。页面不需要先向 Main 发一条聊天。每次执行动作不必新建 Task Chat。未安装样例不能假定能直接发现。

建议页面经 Tauri IPC 接业务查询或动作，Agent 通过已注册的可用动作进入相同领域逻辑。两入口分别校验来源与权限，复用业务实现。需要独立跟进或持续交付的委托由 Harness 管理。同一任务可使用多个动作，应用运行记录不充当任务状态。先用正式晨报验证一读一写，不引入 Node 服务、动态插件市场或通用工作流引擎。

证据见 [页面请求](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/example_apps/morning-brief/src/web/App.tsx#L189)、[晨报 API](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/example_apps/morning-brief/src/api/index.ts#L31)、[动作实现](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/example_apps/morning-brief/src/actions/run/index.ts#L35)、[Agent 工具](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/agent/application/action-tools.ts#L106)、[Flowy 当前动作范围](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-harness/src/actions.rs#L14)。


### 5.1 开发者与 Agent 查看不同内容

- 编译时明确一次接入。frontend 由 assistant-web 导航静态挂载，frontend/morning-brief-api.ts 拥有自身 DTO，调用 desktop-bridge。desktop 只校验和转交到 Rust。backend/src/brief_history.rs 处理查询，generate_brief.rs 处理生成，两个文件名是建议。业务包使用传入的已授权材料和推理能力，不能导入宿主或控制 PA 生命周期。Client 组合能力，Harness 通过已有动作调用点接受本轮获准的操作，不在 prompts 内写业务逻辑。
- app.yaml 说明稳定 ID、入口、动作摘要、参数与示例的来源。业务 Rust 定义真实动作与参数，清单不再手抄第二套类型。静态注册和当前授权共同决定可发现集合。沿用 list_actions、search_actions、read_action、execute_action 的发现语义，扩展已有实现，按需取一条说明。例如 morning-brief:history 只读，morning-brief:generate 可能消费当前额度。不存在的动作不可推荐。不能执行清单文本。
- README 与 AGENTS 面向开发者，skills 只放可复用的调用条件、样例、失败解释和核验方法。Agent Loop 不会因磁盘存在 YAML 就自动读它。按需装入简短帮助，不预塞整个仓库和手册。停用后从发现结果移除并拒绝旧调用。静态声明漂移由契约测试阻止。
- 上游示例用固定数据，真实调用 system:summon，模拟投递。dryRun 不能证明零费用。核对 [示例工作流](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/example_apps/morning-brief/src/workflow/definition.ts#L125)、[正式安装](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/concierge/brief-install.ts#L78)、[正式来源](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/concierge/brief.ts#L6)。Flowy 使用本机可见事项，CI 在模型和通知边界替换外部依赖，禁止生产样本降级。

## 6. 后续应用生态的边界

以下是避免将来推翻首版的边界。首版只有静态内置晨报，动态安装、运行外部应用和跨进程协议都没有实施排期。

| 从使用到运行 | Rome 固定源码的事实 | 对 Flowy 的选择 |
|---|---|---|
| 判断需求 | [创建技能](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/rome_apps/coding/src/skills/app_creation/SKILL.md#L15) 把有独立数据和操作的应用与输入到结果的工作流分开 | 生成一次报表只交文件。多次使用的做法可沉淀 Skill。只有需要持续编辑、查询和操作自身数据，才考虑应用 |
| 保留源码 | [应用创作根](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/rome_apps/coding/src/skills/app_creation/SKILL.md#L28) 在用户配置下的 `projects/apps/<appId>` 建独立 Git 项目，按显式 source 安装 | 官方 App 与用户生成 App 的契约尽量一致，保存位置和信任级别分开。用户 App 不修改主程序仓库 |
| 安装升级 | [创作流程](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/rome_apps/coding/src/skills/app_creation/AUTHORING.md#L194) 生成 `.rome/artifact`。[安装器](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/apps/installer.ts#L143) 在 `installed/<appId>/<hash>` 准备版本并切换 active | 只启用验证过的产物。编辑源文件不直接改变当前运行版本。构建失败保持旧版 |
| 页面使用 | [前端宿主](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/web/src/components/rome-app-host.tsx#L151) 加载样式和模块并挂载、卸载。[应用 SDK](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/app-web-sdk/src/runtime/index.ts#L509) 使用当前应用的 API 基址 | 复用按需打开、统一主题和页面退出的体验。Shadow DOM 只处理界面样式，不提供权限隔离 |
| 普通请求 | [AppApiDispatcher](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/app-host/api.ts#L53) 查目录、载入应用入口、注入上下文，在 HTTP 服务进程处理请求 | Rome 的普通 API 未必进子进程。Flowy 不为每个 App 开端口，也不直接把用户脚本载入主窗口 |
| Agent 调用 | [能力发现](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/rome_apps/coding/src/skills/app_creation/AUTHORING.md#L19) 先查已授权动作。应用也能使用 `runAction`。[执行模式](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/apps/actions/engine.ts#L2037) 对主进程的普通根动作选择子进程，部分协调动作在进程内。嵌套动作另判 | App、Agent 任务、执行进程三者分别计数。复用同一领域操作，允许不同入口。没有“一 App 一常驻进程”的要求 |
| 跨进程与数据 | [Worker RPC](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/apps/actions/worker-rpc-client.ts#L14) 让子进程回调主服务。[数据目录](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/paths.ts#L201) 与[应用表前缀](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/rome_apps/coding/src/skills/app_creation/REFERENCE.md#L1179) 分别处理磁盘和数据库 | 文件夹和 SQLite 表前缀都不能独立保证授权隔离。先定谁能访问哪些数据，再决定物理存储。退出页面不得删除业务数据 |

### 6.1 Node 按需使用，分清三种机器

| 场景 | 决定 |
|---|---|
| Flowy 开发与打包 | 使用仓库的 Bun 与 Rust 工具链。构建前端得到静态资源。上游包管理器只作参考，不给产品再配一套 pnpm 工作区 |
| 普通用户运行首版 PA | 仅桌面产品及其正常平台依赖。无需本机 Node、npm、pnpm、Bun、Git。运行时不探测、不下载、不启动 Node。模型请求仍走现有网关 |
| 未来运行已安装应用 | 仅需要 JS 后端时，优先复用已授权、版本匹配的本机 Node。纯静态展示不强制 Node。若安装包还需解析运行依赖，则单独声明准备步骤，不许把安装成本藏进每次启动 |
| 未来从源码创建或改版 | 除 Node 外，检查包管理器、锁文件、SDK、编译与依赖条件。离线可使用组织提供的工具链或已验证产物。缺失、版本不符或禁止安装时只停该操作，保留原应用与 PA，不自动升级全局环境 |

Rome 的[仓库清单](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/package.json) 标明 Node ≥24 和 pnpm 11.6.0，[应用模板](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/app-template/template/package.json) 固定包管理器与构建脚本，[准备代码](https://github.com/rome-os/rome/blob/d3451761b94131da2c5c827a6b735261fe1df8ad/packages/core/src/apps/prepare.ts#L94) 在存在运行依赖时还可能安装生产依赖。这些事实不能直接变成 Flowy 的最低版本要求。版本范围由未来兼容性实验确定。上游 prepare.ts 214 行允许重新解析生产依赖。源包摘要本身不能证明安装后内容相同。未来安装要固定或复核实际依赖、运行时版本及最终可执行产物摘要，不满足时不切换 active。

### 6.2 IPC 与 RPC 的分工

首版接线以 [IPC 契约](IPC-CONTRACT.md)为准。内置与跨进程调用见 [RPC 契约](RPC-CONTRACT.md)。下表的未来方案不作为首版依赖。

| 调用 | 首版或未来 | 具体约束 |
|---|---|---|
| React ↔ Tauri | 首版 | 业务模块给出类型与操作，公共桥接负责传输。Rust 核对身份和实际授权。借助请求结果和可重新取得的公开视图恢复页面 |
| Rust 宿主 ↔ PA Client ↔ Harness | 首版 | 进程内接口、现有通道。无需再包 JSON-RPC。Main 与 Work 继续使用 Task Chat |
| 动态安装的应用前端 ↔ 自己的后端 | 暂缓 | 未来 SDK 只提供已授权的应用调用入口。业务路径和数据归应用，平台核对实际调用方，不能信任页面自行声明的 appId |
| Rust ↔ 动态应用运行时 | 暂缓 | 若独立 JS 后端获批，先验证子进程标准输入输出上的 JSON-RPC 2.0。stdio 属于进程间传输，RPC 定义请求和答复。此为 Flowy 方案，不宣称 Rome 也采用相同线协议 |
| Agent ↔ 内置应用 | P3 | 按需查询被允许的 Action 契约并复用现有工具入口。Rust 重新核实调用方、参数、版本和许可。应用动作与传输协议分开 |
| 外部协议 | 暂缓 | 自有应用不需要 A2A 或 ACP。出现独立外部 Agent 或工具服务时再评估 A2A、ACP、MCP。无现成消费者则不建接口层。Cordis 不作为依赖 |

**未来 RPC 的最少约束。** 请求 ID 只配对单次收发。动作名说明做什么。已有业务操作键用于重试对账，执行尝试用于追踪某一次运行。不得用 RPC 请求号代替持久化去重。启动时核对版本与可用能力，响应与日志分流。超时、断连、取消请求都不证明写入失败。先按原操作键查效果，已成功就读回，未知则保持待核实，禁止重复写。切号撤销旧云授权，本地应用不卸载。更新或停用分别回收对应能力。按需启动、空闲回收，不提前引入常驻池。

**隔离前提。** 用户生成的源码、依赖安装脚本和运行产物均按不可信内容处理。普通 Node 子进程可能继承用户文件和网络访问权。Shadow DOM、stdio、SDK 封装、单独目录都不能解决这件事。若不能对构建与执行分别实施可验证的权限隔离，保留草稿或受控静态阅读，不安装执行。不能把下载生成的 JS 动态导入持有 Tauri 权限的主 WebView。
