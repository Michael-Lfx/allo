# Flowy PA · 桌面 IPC v1

**冻结范围**　以 main-latest 的 b56ede8f2 为起点。前后端按下列字段、行为和[合成样本](contract-v1.examples.json)分工，00A 仍需双方和非作者核对。本文未注册命令，也未验证产品。P0 先验身份和投影，再接 P1 双文档。P2、P3 只冻结需要保持的边界。验收依据仍是 [TDD B1–B9](TDD.md)。

## 1. 先区分三条调用链

| Rome 7b03f5ff 的事实 | Flowy 的选择 |
|---|---|
| [Electron preload](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/desktop/src/preload/index.ts#L31) 逐项暴露桌面操作与订阅 | 仅 desktop-bridge 调用 Tauri 具名命令、监听事件和释放监听。页面只用 assistant-api。无任意方法转发、无前端密钥 |
| [发送](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/web/src/lib/chat-api.ts#L728)、[上传与流](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/web/src/lib/chat-api.ts#L855)、[受理类型](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/web/src/lib/chat-types.ts#L218)分开。inputId 可随请求提交，turnId 可空，started、queued、steering 描述处理方式 | 保留一次输入一个身份、回复分流及断开后读取的行为。用 Tauri IPC 传递；无本机聊天 HTTP 服务、SSE 兼容层或 Electron 依赖 |
| [任务列表](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/web/src/components/concierge/TaskList.tsx#L87)按所属会话读取刷新。[委派](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/core/src/concierge/tools.ts#L1627)与[转达](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/core/src/concierge/tools.ts#L2039)分开 | 返回原委托、直接进入指定任务对话。页面不直接创建 Work 或推断已实收。主聊和任务共用发送与分页 |
| [应用 Worker](https://github.com/rome-os/rome/blob/7b03f5ff89f5b4b891e5d7517f740455916e5db4/packages/core/src/apps/actions/worker-rpc-client.ts#L15)可跨进程或直接分派 | 见 [RPC 边界](RPC-CONTRACT.md)。普通 Work 不走这条通道 |

**分工约定。** 本地样本以 caseId 标识，每项的 command、request、response 是同一次往返。purpose、expect、sourceUtf8 和独立事件属于测试描述，不进入请求。合成的孤立记录分别从注明的起点读取，不可作为真实调用回执。先用样本写解码与拒绝测试，接线后必须用实际 Rust 输出反向复验。

**已有 Rust 能力与缺口。** [Client](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-client/src/client.rs#L21) 的 Submitted、FileError 缺少可靠逐次关联，submit_once 的 bool 只说明发送入通道。[Harness](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-harness/src/lib.rs#L131) 先写后入队，队列出错可能已经持久受理。现有键只校验 UUIDv7 和文本，尚需比较目标、版本、附件等完整内容。[Task](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-harness/src/chat.rs#L40) 已有 revision、received、pending_input、staged 等内部字段，不得直接序列化给页面。snapshot_since 使用本次打开有效的计数，不能充当跨重启游标。新增的是公开投影和现有受理链缺失的事实，不建第二份任务表或前端状态机。

## 2. 两人共同遵守的线格式

- 后端负责 Rust 类型、具名命令、数据校验、事件、实际序列化样本。前端负责 desktop-bridge 和 assistant-api 解码、视图与展示测试。上游供应商信息、任务私稿、原始诊断、原始路径、令牌、模型推理过程不进公开数据。
- 命令一律以 `invoke(command, { request })` 调用。request = `{v:1,requestId,epoch,body}`。下表列 body 的字段。requestId 每次调用重建，非空且窗口内唯一。epoch 为宿主生成的不透明连接代际，pa_session_get 初次及代际失效后可空；其余调用必须带宿主最近确认的值，含登录前操作。身份切换、失效、宿主重启更换代际，代际值不能代替授权。
- 成功返回 `{v:1,requestId,epoch,ok:true,data}`，业务拒绝返回 `{v:1,requestId,epoch,ok:false,error}`，互斥。响应 epoch 回显原 request.epoch。只有最新会话查询或登录、登出确认可用 data.epoch 建立新代际。身份操作串行，失效时先锁屏再查；过时响应含过时登录查询必须丢弃。invoke 拒绝、断连、解码失败属于传输或协议异常，不能据此断言写入失败。
- 字段 lowerCamelCase。下文不标 ? 的字段必须出现。T? 表示字段必有且可为 null。ID 为不透明非空字符串。inputId 为小写规范 UUIDv7，沿用现有 Rust 约束。序号、版本、字节、积分与 Token 用非负十进制字符串传输，按数值比较。时间用带时区的 RFC3339。页 page = `{items,nextCursor}`，末页 nextCursor=null。cursor 绑定查询、代际与读取边界，失效重新取首屏，不跨范围拼接。
- 同版仅允许新增可忽略字段，未知能力、状态或动作降级为待核实且不触发写入。缺必填、类型变化、错误版本或枚举语义变化不得静默接受。写请求拒绝未定义的控制字段。破坏性变更先共同修改本契约、样本与双方测试，再进入接线。

## 3. P0 具名命令

| command | body | data 与实际行为 |
|---|---|---|
| pa_session_get | {} | Session，只读。首次、唤回及失效时优先确认，未确认前不得绘制历史 |
| pa_login_begin | {email} | {challengeId}。按 [Flowy 邮箱入口](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-auth/src/client.rs#L92) 开始验证，宿主保存上游 req_no，仅给当前窗口短期引用 |
| pa_login_finish | {challengeId,code} | Session。验证码仅作一次输入，不记录、不回显。未完成会话确认不能开放业务 |
| pa_logout | {} | Session。立即遮蔽资料，清理失败仍锁定并可重试。切号沿登出、登录完成，不复用旧请求 |
| pa_capabilities_get | {taskId:ID?} | Capabilities。null 指主聊；当前用户可见的具体任务才可指定。只读，不发模型请求 |
| pa_usage_get | {period} | Usage。P0 契约样本和余额读取，period=month。P2 再开 days14、all 与图表明细。未知不得补零 |
| pa_snapshot_get | {} 或 {cursor:ID} | Workspace。P0 可用真实空工作区，不能在生产填模拟任务。命令不得驱动推进 |

**样本导航。** L1–4 覆盖邮箱登录和退出，A1–2 覆盖会话，M1、U1、E1 分别是能力、用量、迟到错误。F1–8 核对附件到原消息的路径，H1–2 核对等待，B1–6 与 D1–5 分别验证改稿和读回。测试按 caseId 选取，不能按数组顺序当作真实云端脚本执行。

**四类公开数据。** 这里固定字段，[Provider 裁决](PROVIDER.md)规定事实来源，[用量口径](USAGE-CENTER.md)规定计算。禁止另开同义命令。

- A · Session = `{epoch,state,profile}`。state 为 signedOut、checking、signedIn、reauthRequired、unverified。只有 signedIn 有 profile = `{displayName,plan}`，plan 为可空展示文本，其他状态 profile=null。锁定时仅允许会话确认、合适的登录或退出动作及本地帮助。切号保留同机历史，清理展示缓存和订阅。
- M · Capabilities = `{taskId,features}`。features 固定 text、upload、parseText、vision、search、fetch，各值 `{state,reasonKey}`；state 为 available、denied、unknown，reasonKey 为可空本地化键。不从品牌推断，不因未知视觉误禁已确认可用的文字。执行前 Rust 重新核验。
- E · error = `{code,messageKey,scope,inputId,taskId,revision,intake,action}`。三个关联字段可空。scope 为 session、input、task、asset、usage。intake 为 notApplicable、notAccepted、accepted、unknown。action 为 none、signIn、lookup、refresh、edit，提示动作不扩大权限。首批 code 见下表。页面按身份、对象和同一故障去重，禁止按正文子串吞掉别的错误。
- U · Usage = `{scope,period,timeZone,asOf,balance,spent,inputTokens,outputTokens,cachedTokens}`。scope 固定 personal，timeZone 与 asOf 未证可空。各指标独立为 `{state,value}`；state 为 complete、partial、unknown，unknown 时 value=null，partial 的值只表示已知小计。积分按服务端原单位，未证单位不换算。inputTokens 含缓存，不重复相加。P2 的流水、分页与归因见 UC01–11，接线前另补明细形状，不占用第二套统计接口。

| code | 页面应做什么 |
|---|---|
| AUTH_REQUIRED、STALE_EPOCH | 当前会话失效锁定，旧代际的迟到包直接舍弃。重新确认，不自动复投 |
| INVALID_INPUT、FORBIDDEN、UNSUPPORTED | 在对应位置显示原因，可用能力互不牵连 |
| INPUT_CONFLICT、STALE_REVISION、STALE_WAIT | 保留草稿，读原键、当前任务或原问题。不得自动改用新目标、新版本重发 |
| UNCONFIRMED、UNAVAILABLE | 写效果未知先 lookup；只读临时不可用可 refresh。未经证实不报未受理 |
| NOT_FOUND、PREVIEW_LIMIT、ASSET_CHANGED、CURSOR_EXPIRED | 明示缺件、限制、变化或刷新分页。不得打开同名文件替代 |

## 4. P1 业务命令与回读

| command | body | data 与边界 |
|---|---|---|
| pa_input_submit | Input | Receipt。主聊和任务侧栏同入口。成功只证明已落库，未承诺开始、实收或交付 |
| pa_input_get | {inputId} | Receipt。查原键，不派工。未知结果不允许换键自动重做 |
| pa_messages_get | {taskId:ID?,cursor:ID?} | page of Message。null 为主聊，任务只返回可公开消息，倒序按入库顺序取页，渲染按时间正序 |
| pa_upload_select | {source} | {selections}。source 为 picker 或 paste，须由用户操作触发。拖入由宿主捕获后向当前窗口派发 `pa-selected`，事件为 {v:1,epoch,selections,dropId?,position?}。Windows 松手时先发带 dropId、客户区物理像素 position={x,y} 和空 selections 的定位事件，随后以同一 dropId 发无 position 的选择结果。只在同一代际、同一落点两次都命中同一可用输入区时接收，后一次投放取代未完成的前一次。无 dropId 的旧事件仍按原目标处理。selections 每项 {selectionId,name}，取消选择得空数组，不传绝对路径 |
| pa_upload_accept | {uploadId,selectionId} | Upload。selectionId 来自宿主受控选择、拖入或粘贴，绑定本次窗口与授权。按文件独立幂等，不能由网页任填路径 |
| pa_upload_get | {uploadId} | Upload。接收中、取消、缺失、重试及解析状态以宿主为准 |
| pa_upload_cancel | {uploadId} | Upload。仅撤销未提交材料，晚到副本不可见。已关联原消息的文件不可通过取消移除 |
| pa_upload_open | {messageId,uploadId} | {ref,text}。ref 为 Upload，只读已经受理消息所关联的原料副本并校验一致性。不可解析或超限不返回正文 |
| pa_library_get | {cursor:ID?,query:string?} | page of LibraryItem。只读已受理上传与公开成果，不扫描外部工作文件夹。query 按名称查，空值读全部。 |
| pa_asset_open | {parentId,assetId} | Preview。原消息和资产同时匹配，再核实版本和字节。仅预览，不触发生成或另存 |

**P1 上传约定。** uploadId 由调用方为一次逻辑上传生成 UUIDv7。selectionId 是窗口内的短期引用，向同一 uploadId 重试先查原接收事实，不能凭过期选择读取任意文件。取消不删除用户原件。选中仅进入草稿，受理后才入资料库。解析状态与用于哪条任务分别记录，不凭上传成功声称已阅读。2 MiB 仅限预览，独立于上传限制。

**输入与实收。** Input = `{inputId,taskId,expectedRevision,kind,text,uploadIds,waitId}`。taskId、expectedRevision、waitId 可空。kind 为 message、pause、resume、stop、approve、decline。主聊只收 message，taskId 与版本均为 null，由 Main 识别范围。侧栏必带所选 taskId 与已读版本，直达原任务。控制意图只对明确目标生效。等待答复携带当前 waitId；批准与拒绝还要求用户明确操作并由后端按已有授权校验，不猜测、不跨问题。点击审批必须绑定当前问题；普通会话的 waitId=null，缺目标或版本时拒绝控制动作。用户补充可修改已暂停目标但不隐式恢复。输入至少有文字、有效附件或明确动作之一。

- 身份校验后，在同一本地工作区内先查 inputId。绑定首次意图的目标、预期版本、动作、原文、附件有序引用及实际范围、问题和来源，不把 requestId、当前 epoch 或重试时间算作业务内容。相同键内容相同只返回已存事实，不能因后来版本改变又执行一次。不同则 INPUT_CONFLICT。新键才校验当前目标版本并尝试写入。同文新委托必须使用新键。INPUT_CONFLICT 的 intake 描述原键事实，与冲突负载无关；不得把原键已受理展示为新要求已受理。
- Receipt = `{inputId,intake,messageId,turnId,disposition,links}`。messageId、turnId、disposition 可空。intake 为 accepted、notAccepted、unknown。accepted 必有持久 messageId。disposition 只在有事实时给出 queued、started 或 steering，不能将通道成功映射成持久排队。links 可空数组，允许一轮对应多个目标，每项 `{taskId,revision,received}`，received 为该任务已有实收版本。未确认关联不能猜测。notAccepted 仅限能证明未提交；尚未查到、查询失败或写后入队中断先保持 unknown 或返回已证实的受理。
- 例子：主聊发出 A、B，普通问答和查进度均不得重置两项。界面查看进度只读快照，用户在主聊自然提问可由 Main 回答，不得再次派发已有目标。只改 B 后，B revision=2、received=1 表示修改已关联但尚未实收，不展示“已按新版完成”。A 可以独立交付。主聊早到而晚解析的要求保留原输入顺序，不能覆盖较晚的侧栏改稿。通过原输入查回关联，运行中不靠前端时间戳裁决。

**界面读取。** Workspace = `{seq,mainChatId,tasks,nextCursor}`，任务按稳定顺序给首批，nextCursor 非空时通过同一 pa_snapshot_get 传 `{cursor}` 续读同一视图，过期重取。Task = `{taskId,sourceId,title,revision,received,state,progress,waiting,latest}`。taskId 就是独立会话身份，不加并行 Work ID。sourceId 指主聊原委托消息。state 为 queued、running、waiting、paused、stopped、failed、finished、unknown。progress 为可空事实摘要。waiting 为 null 或 `{waitId,kind,prompt}`，kind 为 information 或 approval。latest 为当前要求对应的已发布 AssetRef 或 null。finished 只表示运行结束。

Message = `{messageId,taskId,turnId,replyTo,origin,text,uploadIds,assets,createdAt}`。taskId、turnId、replyTo 可空。origin 为 user、main、work、forward、report 或 notice，分别表示用户、主聊、任务、转达、回报和系统通知。uploadIds 是已绑定的上传引用列表，assets 是已公开的 AssetRef 列表。历史消息绑定不可变引用，原委托的最新入口根据 Task.latest 解析到真实发布父项。任务标题、路径、列表下标不可作身份。

**资料与成品。** Upload = `{uploadId,name,state,parseState}`。state 为 receiving、accepted、cancelled、failed、unknown，parseState 为 pending、parsed、unsupported、failed。已接收不代表已解析或已使用。状态为 cancelled 的 parseState 不再推进，忽略迟到结果。LibraryItem = `{kind,messageId,ref}`，kind 为 upload 或 output，ref 分别为 Upload 或 AssetRef。AssetRef = `{parentId,assetId,taskId,revision,name,mediaType,sha256}`。parentId 是 [read_document](https://github.com/Michael-Lfx/allo/blob/1ba408ef24eece039cd5552c64713558aa78b231/flowy18_wip/crates/flowy-pa-harness/src/lib.rs#L203) 可核验的发布父引用，不从标题、最新文件或用户路径反推。Preview = `{ref,text}`，ref 是核验过的 AssetRef，text 为受限文本阅读内容。HTML 只返回惰性阅读结果，不把未受信任内容作为特权 WebView 页面执行。2 MiB 阅读边界、原始文件、可见正文和系统打开分别验收。上传原件的查看走原消息与 uploadId 的授权引用，不能伪造成品。

### P3 本地计划和晨报

仅在已确认的登录代际开放。下列新增命令由应用自己的解码器消费。沿用 E，增加仅用于这些命令的 scope 值 app，登录与代际错误仍属 session。合成样本放在共同样本的 applicationCases 中。只读历史不请求模型目录、不触发生成。日期与时钟字段是用户设置的当地时间，nextAt 为带时区的绝对时间。

| 命令 | 请求体 | 成功数据 |
|---|---|---|
| pa_schedules_get | {planId:ID?,cursor:ID?} | page of Schedule。planId 为空时分页，指定 ID 时只查此项且 cursor 必须为空。不存在时返回空页。 |
| pa_schedule_save | {expectedRevision:decimal,plan:Plan} | Schedule。创建用 0，修改用当前版本。重复或过期写入返回 STALE_REVISION，按 planId 查回。取消后不能复活。 |
| pa_brief_history | {cursor:ID?} | page of Brief。最近发布在前。无记录时返回空页，停用时拒绝。 |
| pa_brief_settings_get | {} | {enabled:boolean,revision:decimal}。读取应用开关，不查目录。 |
| pa_brief_settings_save | {enabled:boolean,expectedRevision:decimal} | {enabled:boolean,revision:decimal}。版本过期先查现值。停用后保留计划和历史，拒绝旧卡。 |
| pa_brief_generate | {inputId,expectedRevision:decimal} | BriefResult。明确生成一次使用一个独立操作键和当前开关版本。日期取宿主本地当天。无需模型时直接给出静默原因。 |
| pa_brief_get | {inputId} | BriefResult。只查原操作，缺记录用 NOT_FOUND，不自动重发。 |

- BriefResult = `{inputId,state,brief}`。state 为 pending、published、failed、noNewSources 或 sourcesChanged。只有 published 带已发布 Brief，其余 brief 均为 null。丢回包保留同键查询，待核实不得当作静默或失败。不同的主动生成必须更换 inputId。

- Plan = `{planId,kind,text,mode,startDate,time,timeZone,graceSeconds,notify}`。新计划 ID 为小写规范 UUIDv7。kind 是 once 或 dailyBrief。前者 text 必须是非空提醒，后者必须为 null。mode 是 active、paused 或 cancelled。startDate 用 YYYY-MM-DD，time 用 HH:mm，timeZone 必须是已知时区名。graceSeconds 是 0 至 86400 的十进制字符串，notify 是布尔值。每日晨报可能使用执行时登录账号的额度。
- Schedule = `{plan,revision,nextAt,phase,lastPeriod,lastEffect}`。phase 是 next、due、missed 或 inactive。后两者 nextAt 为空。lastPeriod 和 lastEffect 表示最近一次已登记的当地日期与效果，尚无记录时均为空。效果为 `{state,messageId,notification}`。state 是 delivered、missed、noNewSources、sourcesChanged 或 failed。仅 delivered 带消息 ID 和通知状态 off、skipped、unknown、accepted 或 failed，其余两字段为空。accepted 只代表系统受理。
- Brief = `{period,messageId,text,sources}`。period 为当地日期，messageId 关联主聊通知。sources 的元素为 `{taskId,revision,waitId,prompt}`，revision 用十进制字符串。来源按原标识定位，不能把历史问题当成当前待办。

### P2 个人用量趋势

- 在用量页调用既有 `pa_usage_get`。P2 的普通查询与趋势查询均支持 month、days14 或 all。按需传入 `{period,detail:"trend"}`。该请求与普通 `{period}`、单份晨报 `{period,briefMessageId}` 互斥。旧请求和响应保持原形。趋势请求在外层或 body 中夹带额外字段、自带身份、空值或未知 detail 时返回 INVALID_INPUT。
- 趋势请求成功时，U 增添 `trend = {from,days:[{day,spent,totalTokens}]}`。from 与 day 是统计时区的 YYYY-MM-DD 日期。区间从 from 到 asOf 当日，按日升序连续排列。month 从当月 1 日开始，days14 含当日与此前 13 天。all 暂只展示可证的近 14 天，已知期间小计标 partial，界面标注实际范围。无法确认日界时 from 为 null、days 为空数组。余额始终取当前值。
- 每日两项独立沿用 U 的三态十进制指标。spent 按个人扣款日，缺日保留 unknown。totalTokens 按调用日取输入加输出，缓存不重复加。分页未齐时只显示已加载小计，没有该日证据就保留未知。只有完整确认的空结果可以显示零。切号、重登或切换周期后丢弃旧包，读取不启动模型或恢复任务。共同样本见 `usageTrendCases`，验 UC04–06、UC09。

### P2 本机任务用量

- 在用量页按需发送 `pa_usage_get` 的 `{period,detail:"tasks"}`。周期同趋势。仅接受这两个字段，不能指定身份、任务或调用编号。普通、趋势和单份晨报请求保持原形。切号、重新登录、关闭页面、切换周期或明细种类后丢弃旧包。
- 成功时 U 增添 `taskUsage = {items:[{taskId,calls,spent,sharePercent}],unassigned:{calls,spent}}`。两项指标沿用 U 三态十进制值。只用当前工作区公开 taskId 回到任务，不能按标题合并。个人支出按调用日核对个人明细，U 的消费按扣款日统计，不用两者互补。主聊、别处的调用及无法证实的关联留在未归属，不分摊给任务。应用视图与任务视图不得相加。
- 只查当前登录身份在本机最近 16 笔任务尝试的回执。超界、冲突、金额缺证或未归属时只给已核部分，不能假设完整。任务至少有一条可关联的调用才出现。仅在全部归属明确、同范围金额完整且有至少两个正额任务时提供 sharePercent，取整后的百分数字符串，其余为 null。不要用 Token 替代。读取不执行任务，不启动模型。共同样本见 `usageTaskCases` 的 UC08A–C。

### P3 晨报个人用量

- 仅在用户点选某份晨报的用量时调用已有 `pa_usage_get`。普通请求 `{period}` 维持 U 原形。定向请求为 `{period,briefMessageId}`，period 取 month、days14 或 all，第二项只能取该份 Brief 的 messageId。拒绝空值、额外字段和客户端提供的身份、工作或调用凭证。应用停用时返回 FORBIDDEN，历史记录不存在时返回 NOT_FOUND。沿用 usage 和 session 错误范围。
- 定向成功数据在 U 上增添 `brief = {messageId,calls,spent}`。后两项分别表示本机可核实的个人调用次数和积分，沿用 U 的三态十进制指标。仅有部分证据时显示已核小计。没有可证的关联时两项均为 unknown，value 为 null，允许不查账号，此时其余指标亦未知。顶层 spent 是账号范围的消费，绝不展示为该份晨报的费用。应用仅取 brief，按调用日归入所选周期。
- 只接受当前代际中本次请求、周期、发布消息全部匹配的结果。切号、停用、收起或重挂撤下旧数据。不得以材料日期、同名任务、相同正文或客户端提供的调用编号猜测归属。读取及补通知不得启动生成。共同样本见 `briefUsageCases`，验 UC04、UC08、UC10。

## 5. 事件、重挂和失败

1. bridge 先订阅窗口事件 `pa-changed`，再读会话及快照。事件仅发已授权窗口。负载 `{v:1,epoch,seq,kind,taskId,turnId}`，最后两项可空，kind 为 session、workspace、message、task、asset、usage。切号或失效只通知旧视图重新核实会话，不携带新账号资料。登录前无业务事件。
2. seq 是同一有效代际内已发布视图的单调水位，读取本身不推进。无需连续；仅用于刷新，不能作消息 ID。业务通知先于快照返回时保留最高水位，旧结果不得回盖。事件可合并，按对象刷新受影响页；发现缺口或重连重读快照和当前消息页。过时分页、错误和预览按 epoch、对象与最新 requestId 丢弃。会话失效优先于水位判断。
3. 可见且有在途任务时，用有界低频只读对账覆盖末次事件丢失。恢复焦点和重挂也重读。停止订阅或关闭窗口只释放 UI 监听，不取消 Work。宿主停止后重新打开按已持久事实恢复，未证实效果不自动重做。进度查询、资料阅读、刷新与图表均不得隐式触发业务运行。
4. 流式文本如接入，使用独立 `pa-text`，负载 `{v:1,epoch,taskId,turnId,messageId,part,text}`。taskId 可空，part 是本条消息递增的十进制序号，text 给出当前累计预览。仅替换同条较新片段，正式消息到达后丢弃迟到片段。临时预览不构成接收或交付回执。

## 6. 合入前的正反例

| 同一批证据 | 最低观察要求 |
|---|---|
| PV01–04、W01–06 | 真 Rust 序列化 → TS 解码；账号切换、旧包迟到、缺值与明确零有别。未登录无资料，重登录可读本地历史 |
| IN01/02、PV07/08 | 只进通道、写后断流、丢最后事件、同键改内容、重挂；原键查回、无重复派工、状态不会误报 |
| TC01–03、B2 | 两个同名目标、两种改稿顺序、只停一项、暂停期间补充、信息与审批卡重启；实收、结束、交付分别核对 |
| AT01/02、LIB01、FS01、W09 | 同名上传、取消迟到、路径变化、历史首稿与改稿、缺件及摘要不符、过期阅读结果。独立读真实文件，禁止私稿泄露 |
| PV09–13、UC01–11 | 授权及非法换路的受控反例前移真实调用前。P2 核实际路由和个人积分。P3 验同一期触发及跨账号。正式候选另验 |

本次冻结的是两人可以先行核对的设计。示例数据不得进入生产，不能代替真实输出、负例首败、前后台重叠、真实文件或独立验收。
