# Provider 迁移裁决 · main-latest v5

**P0 先冻结账号、模型能力、异常状态、用量四类公开数据，再接入上游界面。** 公开指可向当前登录用户的渲染层披露。登录前只给登录所需状态。只有既有 Rust → Tauri → desktop-bridge → assistant-api → React 这一条链。四类数据可组合在已有快照、事件或查询结果中，不规定四个命令、四个服务或四套缓存。下文为拟定契约，未运行。

## 一、按职责保留、替换、不迁入

| 裁决 | 取什么 | 责任落点 |
|---|---|---|
| 保留 | TSX 布局、主题、提示、回复草稿、实时任务卡、头像和用量展示结构、滚动与图表交互。只带实际依赖的 React Context | 桌面前端。QueryClient 仅承载视图，任务状态读 Rust。第三方组件许可与来源单列 |
| 保留 | Flowy 登录、授权目录、网关传输、Pi-Rust、单一 PA 受理与成果记录。协议需要的合法厂商枚举和适配保留在 Rust | 沿用 [现有包裁决](CRATES.md)。不将旧 GPUI 组装、全局选模或整包工具带入 |
| 替换 | AuthGate、头像、切号、模型就绪和输入能力、错误卡与重试、余额及用量、计费时区、提示词与晨报停工解释 | 以四类数据替换上游取数及决策，保留任务卡、指向原任务、可信恢复体验。对应 [逐文件表](PROVIDER-INVENTORY.md) |
| 不迁入 | Rome Cloud 账户和积分、团队/实例切换、厂商登录、API Key、CLI 探活/安装、默认供应商菜单、跨历史批量换模型、美元估价、上游服务轮询、SDK、公共分享旁路 | 干净产品根从未引入这些依赖，不靠 CSS、隐藏按钮或空接口兼容。历史源码与审计材料留存 |
| 暂缓 | 显式厂商点名选模、第三方自带 Key、本机节点实调、智能端云优化及多来源对比 | 牧马人将来只是计算节点。无真实消费者不建注册中心。联网搜索、阅读网址、外部应用授权各按其实际能力，不能由推理来源推断 |

**不要全局替换 Provider 字符串。** 示例中的厂商名称、用户上传、代码协议、许可证保留原文。Flowy 自己生成的引导、异常、提示词和默认统计只讲实际可执行的 Flowy 操作。品牌替换不能掩盖缺失功能。

## 二、00A 的最小交接件

字段为含义和最小约束，优先复用已有名称。共同部分只引用当前连接的登录代际、必要的请求或对象标识。切换、登出或重新登录后，同账号旧异步响应也失效。渲染层清理旧视图和缓存，重挂按当前身份重读。服务端保留原尝试归属和本地历史，不把迟到结果记给新账号。错误、用量与请求重试都不能改变任务所有权。

| 公开类型 | 唯一事实来源 → 消费者 | 最少公开信息 | 失败语义 |
|---|---|---|---|
| A 账号 | 账号模块确认当前会话，Client 组装 → 登录门、头像、登出及切号 | 登录中、已登录、需重新登录、暂无法核验。有效时提供展示身份和有效权益摘要，另带登录代际 | 暂不可查不伪报未付费。无有效登录只显示登录与帮助，不能用余额替代登录。切号保留本机资料 |
| M 模型能力 | Client 综合有效权益、当前目录、目标与实际工具支持 → 输入框、附件、任务详情 | 当前目标或主聊、能力项、可用/明确不支持/待确认、可展示原因。按需给出 Flowy 云端等来源，不发候选链 | 收资料、解析文本、视觉理解、联网分别判断。未知不能当允许，也不误禁不依赖该项的文字输入。执行前 Rust 再核实 |
| E 异常状态 | Client 分类请求事实，Harness 提供受理及交付证据，桌面只报告连接中断 → 原消息、任务卡、晨报 | 请求关联、作用范围、可用的任务与版本引用、故障类别、受理事实、允许的下一步及本地化消息键。任务状态仅引用现有记录 | 未受理、已受理、无法确认分开。已受理不等于已交付。丢响应先查原键，未知保留待核实。无凭据、原始响应体、内部地址或任意执行指令 |
| U 用量 | 连接席从 Flowy 账户及可对账调用读取 → 头像、用量中心、任务与晨报只读明细 | 当前账户范围、时间段/时区、更新时间、余额、个人实际消耗、Token 分量与可用性，按项表示缺失/部分/待核实。只回当前视图必要列 | 不借其他账号账单或团队总额补齐。余额未知不能显示 0。图表失败不阻塞正常交付。口径及真实缺项只在[用量中心](USAGE-CENTER.md)维护 |

无额外配置面板。Rust 保留凭据、内部路由、原始诊断与计费归属。页面不得持有第三方登录、任意模型 ID、价格或授权决策。应用只经宿主获得自身所需投影，晨报不得查询整本账单。assistant-api 负责解码与显示语义，desktop-bridge 只运送数据和报告传输错误，断线不能自行宣布任务失败。冻结样本覆盖成功、空值、明确拒绝、过期或错序、部分数据与未知值。未知状态降级到不可确认，不能触发写入。

## 三、从调用点看容易遗漏的行为

1. **输入与历史。** ChatComposer 内 OpenCode 的纯文本、提及和 Gemini 修订条件、快捷栏及默认供应商钩子是独立行为，隐藏菜单仍会运行。改用 M 和任务自身能力。任务 A 缺能力也不能改变任务 B 的附件状态。历史任务按原任务读取，切换登录不批量重写。
2. **异常和进度。** chat-view 与 entries/render 可能因专用卡片抑制普通报错。移除厂商卡时一并清理这条过滤路径，用 E 在原消息处保留可操作原因。单轮错误只展示一次，已交付文件与未受影响的任务继续可读。用户重新登录不等于重发。受理不明先查原请求，不能自动重复提交。
3. **网关与权限。** [三档目录](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-agent/src/model_directory.rs#L28)的 Max/Standard 与 Lite 等级不同，底层优先顺序相同，依次为 AIPC-deepseek-v4.1-flash、AIPC-qwen3.8-flash、AIPC-deepseek-v4-flash。只在授权目录可用时选取。[别名](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-client/src/gateway.rs#L30)按已核实的 Qwen 映射处理，不删所有前缀猜同一模型，也不自动合并账单。[旧宿主](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-app/src/app/studio_bridge.rs#L41)另做档位校验，[刷新路径](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-client/src/gateway.rs#L464)存在传 0 的调用。迁出前先测有效权益、所选档位和路由自身限制的交集，刷新、回退与发出前同样检查。这里是移植风险，未证实现网越权。
4. **已发请求，流开始前明确拒绝才考虑换路。** [错误分类](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-client/src/gateway.rs#L255)与[流状态](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-client/src/gateway.rs#L648)共同决定。现码判断尚无流开始事件、错误结束、优先表后面仍有位置，并同时符合现有状态码集合 400/404/429/500/502/503/529 和结构化模型不可用码 model_not_found、model_unavailable、model_overloaded、no_available_channel 才进入回退分支。failure_class 是记录分类，不参与该判定。仅有位置不保证还有可用候选。新线要求再次核实下一项仍被授权和实际可用，矛盾信号或无候选时保留首败并停止。拒绝的实发也计请求预算，余额读取失败与明确拒绝分别展示。401、纯 429、余额不足、一般超时、已开始或影响不明均不能按该规则换路。每次尝试单列，React 不重试写操作。历史 unauthorized 与限定 Qwen 成功分列。
5. **实际出站。** [模型构造](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-client/src/gateway.rs#L190)写入 Deepseek 思考格式，[传输](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-client/src/gateway.rs#L713)使用 OpenAI 兼容实现。验证各候选实际编码、工具回传和用量解析，不能从品牌断定协议不兼容。仅在有差异证据时调整现有适配。
6. **工作深度。** [Main](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-harness/src/concierge.rs#L247)与[Work](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-harness/src/work.rs#L104)当前共用宿主模型和流。[委派](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-harness/src/concierge.rs#L313)尚无独立深度字段。chat_start 和 chat_send 均需核对输入。沿一次委派携带 quick、standard、deep 意图，缺省 standard 表示判断深度，不强制选择收费 Standard 档。首次缺省才取 standard。普通补充、改稿和重开沿用目标原深度意图，确需调整由 Main 针对该目标明确变更，重开不触发调用。不能保证用户明确要求的唯一来源时只暂停该项并告知，绝不偷偷升级、换云或补跑。P1 可用相同授权模型，按工作隔离执行。P2 核对每次实际模型和流绑定。保留上游先查原任务再恢复的提示词，不照搬厂商命令和任意 model 覆盖。
7. **消费和主动服务。** 不迁入云余额微单位、美元定价、按厂商品牌分组。当前单来源显示 Flowy 云端，不绘制 100% 占比。总 Token 为 Σ(P + O)，命中率 ΣC / ΣP，缓存已在输入中。单轮可能含团队，不能冒充个人扣费。晨报读取当时有效账号和原任务证据，停工原因不能引导安装上游 CLI。

## 四、实施条件与回退

00A 与 U0 共用同一份用量约定。先冻结样本和失败预期，再接 01–03，首次实调前先验 PV09/10 的受控负例，P1 真双任务，P2 实际选路与账单，P3 主动服务，G 同候选总验收。验收见 [B9](TDD.md)，逐阶段交接见[任务书](WORK-ORDERS.md)。不把全量页面、真实扣费或新模型服务前置到 P0。契约不明时保留不可确认和失败样本，阻止对应能力放行。回退只撤回出问题的界面或回到已验证的同线版本，不恢复上游登录、旧引擎、重放请求或改写用户资料。
