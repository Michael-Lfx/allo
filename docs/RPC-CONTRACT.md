# Flowy PA · RPC v1 的调用边界

**本版冻结业务调用与失败语义。** 桌面界面唯一传输见 [IPC v1](IPC-CONTRACT.md)。P0/P1 没有第二个监听端口、通用 rpc_call、跨进程消息总线或运行时插件。P3 晨报用同一 Rust 进程内的具名业务调用。首版不实现独立 Worker RPC，未来传输格式尚未选定。

## Rome 的三个事实

| 固定提交 7b03f5ff | 可复用的原则 | 不照搬的内容 |
|---|---|---|
| [worker-rpc-client.ts](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/core/src/apps/actions/worker-rpc-client.ts#L15) 的 callMain 由执行环境选择子进程 IPC 或进程内直接分派。两条路径都有截止条件 | 进程内直接复用原处理函数。超时与断连无法证明写入没有发生 | 不把一次 PA 任务变成 Node 子进程，不要求用户安装 Node |
| [worker-rpc.ts](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/core/src/apps/actions/worker-rpc.ts#L197) 注册处理函数，[同进程分派](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/core/src/apps/actions/worker-rpc.ts#L214)拒绝未知方法 | 具体动作有输入、返回值、授权和缺项处理。客户端与工具只调用已注册能力 | 首版不克隆整张方法表，不提供任意服务名或路径调用 |
| [ipc.ts](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/core/src/apps/actions/ipc.ts#L22) 使用 rpc_request、rpc_response 和 reqId，调用来源由宿主绑定。[流消息](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/core/src/apps/actions/ipc.ts#L60)另用 channelId | 请求关联、业务操作、运行尝试、持续事件相互独立。上游也区分明确拒绝与[传输未决](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/core/src/apps/actions/worker-rpc-client.ts#L42) | 这些类型是上游 Node IPC。不能声称它们就是 JSON-RPC 2.0，也不要求 Rust 与旧进程互通 |

## 谁可以调用谁

| 来源 | 目标 | 约束 |
|---|---|---|
| 主聊指派与转达 | Harness 既有 Task Chat | 先确定目标，再记录转达与实收。模型工具不能把已关联说成已执行，不向 UI 暴露 chat_start 等内部工具 |
| React 任务页 | Tauri 具名入口 → Client → 同一 Harness | 用户在侧栏指定的 taskId、版本与原输入直接核对，不经新的自然语言分派。查询、重挂无写副作用 |
| Work 内需要联网或应用动作 | Client 装配的已授权工具 → 对应实现 | Harness 不依赖 Client 或应用包。保留当前调用上下文，不反向等待发起它的 Main 轮次，不从页面或模型接收可信调用身份 |
| 晨报页面、Agent、到期触发 | 不同来源校验 → 同一晨报领域函数 | 页面通过具名 IPC，Agent 走已有工具，到期由既有执行入口触发。共享一次业务效果和历史读取，三者不相互模拟用户点击 |

## 操作及结果的约定

1. 调用来源、当前登录代际、工作区、原会话和授权范围由宿主从真实调用点绑定。目标、版本、材料引用和期次由接收端核实。传入的 appId、actor、权限声明不构成授权。用户数据范围和安全条件不随传输变化。
2. requestId 只配对一次请求，超时后新查询使用新 requestId。一次委托的 inputId 不变。应用写入复用原操作键，定时按计划和期次识别，手动按原始输入或独立用户操作识别。attempt 仅作单次执行追溯。任务 ID、模型调用 ID 和系统通知回执不能互换。不得新设平行操作账本。
3. 读请求失败可以按有限预算重查；写入明确拒绝返回事实与原因。写后中断或超时先查原记录与实物。已确认成功只读回，已证明没有生效才可在原授权与同键下按业务规则处理，仍未知保持待核实。断开、关闭界面、取消等待与暂停任务分开处理，不能用超时自动切换写通道。
4. 读成功只代表读到结果，注册成功不代表动作可执行。生成、发布、在原对话可读、通知已被接收分别举证。迟到结果不得覆盖新版本或以新账号重复消费。展示使用 [E 错误语义](IPC-CONTRACT.md)，不透出内部 RPC 异常栈。

## 第一位消费方与验收

P3 用正式晨报验证一读一写。下面是语义签名，方法名与前端字段在任务 32 实装前用真实业务样本对齐。它们不属于 P0/P1 的桌面命令。

| 场景 | 对齐的输入和结果 | 必须失败的反例 |
|---|---|---|
| 查历史 | 有效范围、期次或分页 → 已有期次与来源引用，空历史可辨 | 重挂启动模型或生成新一期，停用后旧卡仍能调用 |
| 生成本期 | 手动操作键或计划期次、获准来源标识 → 受理事实、已生成结果引用或待核实 | 用新 requestId 重试而二次扣费，旧账号回执归给新账号 |
| 确认效果 | 原操作键与现有业务记录 → 已生成、未生效或待核实 | 丢失通知回执导致再次生成，把未知当成没有内容 |
| 执行隔离 | 慢动作未结束时另一任务仍能提交、查询和交付 | 循环等待、越权访问、提示词冒充审批或旧稿覆盖 |

对照 [ACT01、MB01–07、PV12、DB01](TDD.md)，只登记原场景的新增观察点，不另计一次业务通过。若将来需要动态应用，先另行决定隔离、调用授权、版本协商、取消、超时、帧大小与日志分离。没有实际第二进程前不开发传输。
