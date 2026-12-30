# 晨报

晨报从当前工作区里需要用户答复的问题生成行动清单。每条保留任务、修订号、问题编号和可见问题原文。打开历史不触发推理。读回历史和收到系统提醒都不能证明用户已读。

## 页面接入

宿主使用 `@flowy/morning-brief` 的 `MorningBriefApp` 或 `mountMorningBrief(element, props)`。后者返回卸载函数。由主界面负责导航、登录和任务定位，应用只渲染自身页面。依赖版本见 [package.json](frontend/package.json)。

| 属性 | 宿主负责的行为 |
| --- | --- |
| `port` | 传入会话期间稳定的桌面桥实例。按 [IPC v1](../../docs/IPC-CONTRACT.md) 原样转交应用的 7 个具名请求和已有的 `pa_usage_get`，返回原始回包。 |
| `epoch` | 传入当前已确认的窗口代际。切号、退出、会话失效时卸载旧页，重新确认后再挂载。 |
| `openSource(source)` | 用 `taskId` 打开任务，核对 `revision`、`waitId`。历史来源不得定位到另一个问题，找不到原任务时返回失败。 |
| `onSessionInvalid` | 可选。接到会话拒绝后，交给宿主重查登录状态。 |

挂载、刷新和查看历史只读。页面生成前说明额度并由用户确认。同一桥和代际内重挂可继续核实未决操作。等待超过 10 秒后只查原编号，停止等待不撤销后端操作。重新生成才使用新编号。

在历史中点「查看用量」后，页面用发布消息编号 `briefMessageId` 和周期 `period` 查询当前账号的个人用量。只显示回包中对应的 `brief` 小计。相同日期和正文的两份晨报各自核对。部分明细标为已核，缺失归属或换账号后不推算费用。切换周期、收起、重挂后旧回包失效。全部时间受限时以页面标出的已核区间为准。

## 动作与权限

[清单](app.yaml) 使用 YAML 兼容的 JSON 写法，测试逐项比较动作名、效果和说明。应用只处理受信宿主传来的材料。页面与 Agent 由宿主鉴权后调用相同入口，不能指定账号、代际、路径或任意方法。

| 动作 | Client 入口 | 输入和结果 |
| --- | --- | --- |
| `morning-brief:history` | `workspace::plans::history` | 首次不带游标，此后使用上一页的 `nextCursor`。每页最多 20 条已发布晨报，含主聊消息编号和来源。无记录返回空数组。 |
| `morning-brief:generate` | `Running::generate` | 参数为空对象。主聊使用原始输入编号，页面使用独立的用户操作编号。返回待核实、失败、静默或已发布及其内容。 |
| 每日触发 | `due::schedule::check` | 宿主按计划编号和当地日期核实本期。多次唤醒只认同一条业务记录。 |

工作区在建好真实 Harness 和已授权 Gateway 后绑定一次 `WorkspaceWork`。宿主以 `due::enabled` 检查应用状态。停用立即拒绝后续读取和生成，并在发布前再次核实。未登录、失权和过期代际不得启动新调用。客户端不能把上一次会话的生成借另一账号重新执行。

主聊可用 `list_actions`、`search_actions` 和 `read_action` 按需发现可用操作，再调用 `execute_action`。用户明确要求总结今天还要处理的事时使用 `{"action_name":"morning-brief:generate","json_args":{}}`。查历史用 `{"action_name":"morning-brief:history","json_args":{}}`。动作只在获准的用户轮次中出现。已回答、未定位任务或停用后的旧轮次不能启动生成。挂起时只告知待核实。

## 运行与恢复

1. Client 只读取公开任务快照中 `waiting` 状态的当前问题。普通提醒直接写主聊，完全跳过生成。每日晨报排除已经告知的同一修订和问题。没有新事项时记录静默原因。
2. 应用在工作区主库的 `morning-brief` 命名空间中先写原操作和来源，再由宿主启动 Work。执行期间不持有数据库事务。Work 只能返回所有来源任务编号的排序。后端按顺序引用问题原文，拒绝额外、重复或缺少的编号。
3. 结果未知时只查原 Work，查询也不确定则保持待核实。模型失败与无新事项分开显示。生成后和发布前重新读取来源，已处理、修订或刚被告知的事项使整份候选停止发布。
4. 主聊使用稳定投递键。历史只登记能从主聊查回的实际消息。通知由宿主提供，发出前先保留待核实状态。通知失败不删除历史，回执未知不重复通知。对账不再启动生成。
5. 计划由 Client 的 `due` 命名空间管理。改期、暂停、取消需要当前版本。检查时读取计划时区，跳过的夏令时钟点按时差顺延，重复的钟点取第一次。恢复时只核实最近一期。过了允许补发的时限或在本次登录前已错过的付费期次不自动补扣。

应用只通过宿主绑定的事务接口访问自己的记录。格式版本保存在 `schema` 键，首个写入使用版本 1。遇到不兼容版本时拒绝操作并回滚，保留原库。计划和通知状态不写入应用历史。费用归实际发起调用的账号，生成次数、通知次数和结算金额分别核实。

## 受控测试

在产品仓根执行以下命令。

```powershell
cargo test --locked -p flowy-morning-brief --test actions
cargo test --locked -p flowy-pa-client --lib due::
cargo test --locked -p flowy-pa-client --lib workspace::tests::actions
cargo test --locked -p flowy-pa-client --lib workspace::tests::brief
cargo test --locked -p flowy-pa-client --lib gateway::billing_tests::brief -- --nocapture
```

安装好应用依赖和 Bun 类型后运行 `bun test ./flowy_apps/morning-brief/frontend`。设置 `FLOWY_APP_WIRE` 指向同版桌面命令测试的原始输出，`FLOWY_BRIEF_USAGE_WIRE` 指向上述账单测试的原始输出，可额外核对 Rust 生产的应用回包和逐份用量。

测试使用隔离工作区、受控时间和外部能力替身。真实账号推理、费用核对、系统通知和窗口点击需在获准的桌面验收中单独验证。
