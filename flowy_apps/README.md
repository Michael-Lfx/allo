# 在 Flowy 中接入一个应用动作

先接通一个只读动作，再让用户明确发起一次写入。用[晨报](morning-brief/README.md)对照你的实现。页面用 TypeScript，业务代码用 Rust。宿主为页面、主聊和定时触发分别核对权限。三个入口复用同一份业务代码。

## 定义动作和验收用例

1. 按[应用目录约定](AGENTS.md)把清单、页面、后端和测试放在同一应用目录。把登录、模型授权、通知和定时交给宿主。
2. 挑一个用户能核实的结果。例如用户生成晨报后，能在主聊和晨报历史中找到同一条消息，点开来源后能定位原问题。
3. 在[清单](morning-brief/app.yaml)里写明动作名、读写性质、用途和参数。用[动作测试](morning-brief/tests/actions.rs)核对清单与 [Rust 注册项](morning-brief/backend/src/lib.rs)。把其中一项改错时，测试应失败。
4. 在[验收矩阵](../docs/TDD.md)中找到对应的权限和恢复用例。先写一个能暴露问题的测试，保留失败输入，再实现动作。

## 分别接入调用方

选择本次需要的入口。主聊用动作名，页面用具名桌面命令。调用方提交业务参数。宿主从当前登录和工作区取得身份，拒绝调用方自报的权限。

| 入口 | 晨报示例 | 如何核对 |
| --- | --- | --- |
| 页面读取 | 在[页面 API](morning-brief/frontend/morning-brief-api.ts)调用 `pa_brief_history` | 连续挂载空历史两次。两次都应返回空页，不应创建任务或发起推理。 |
| 主聊读取 | 在[客户端](../crates/flowy-pa-client/src/workspace/actions.rs)提供 `morning-brief:history` | 用 `list_actions` 核对当前授权。停用晨报后再用旧工具，读取应被拒绝。 |
| 主动生成 | 让 `pa_brief_generate` 和 `morning-brief:generate` 复用 [`Running::generate`](../crates/flowy-pa-client/src/workspace/brief.rs) | 分别发起一次。即使两份内容相同，发布消息编号也应不同。 |
| 计划到点 | 通过[工作区定时检查](../crates/flowy-pa-client/src/workspace/calendar.rs)进入[当期判断](../crates/flowy-pa-client/src/due/schedule.rs) | 让同一计划在同一当地日期多次唤醒。核对原操作和实际调用次数。 |
| 个人用量 | 用 `pa_usage_get` 传递周期和发布消息编号，由[客户端](../crates/flowy-pa-client/src/workspace/brief/usage.rs)查原任务 | 用两份同文晨报交叉查询。缺回执时保留已核小计或未知。切换账号后不得显示前一账号的费用。 |

新增桌面命令时，先对照 [IPC v1](../docs/IPC-CONTRACT.md) 和[共同样本](../docs/contract-v1.examples.json)。与桌面桥维护者同步具名命令和回包结构。用 Rust 实际回包测试 TypeScript 解码。不要把任意方法名透传给页面。

## 保存原操作并处理丢回包

按[操作和结果约定](../docs/RPC-CONTRACT.md)区分本次请求与用户原操作。

1. 给每次桌面请求分配新的 `requestId`。为一次主动生成固定一个 `inputId`。主聊沿用用户原输入编号，页面为一次用户确认分配一个编号。定时触发用计划编号和计划时区的日期。
2. 从可见快照选取来源。保存任务编号、修订号和问题编号。需要推理时，在启动独立任务前提交本地记录。等待模型期间释放数据库事务。
3. 在[发布前](morning-brief/backend/src/run.rs)重新核对来源和授权。让用户在生成中处理原问题，核对晨报不再催办该问题。
4. 如果生成回包丢失，用原 `inputId` 调 `pa_brief_get`。返回 `pending` 时保持待核实。重启后，即使私有任务已有结果，查询也不能借用新登录授权重新发布。只有用户再次明确发起生成才分配新编号。
5. 用主聊消息编号核对消息和历史。另查系统通知回执。回执丢失时保留未确认状态，避免重复发送。

## 在仓库根目录复验

先检查当前候选的 Bun 工作区是否包含应用前端，然后安装锁定依赖。仅有后端工作区时可单独运行下面的 Rust 测试。

```powershell
cargo test --locked -p flowy-morning-brief --test actions
cargo test --locked -p flowy-pa-client --lib workspace::tests::actions
cargo test --locked -p flowy-pa-client --lib due::
cargo test --locked -p flowy-pa-client --lib gateway::billing_tests::brief::ipc
bun test ./flowy_apps/morning-brief/frontend
```

按照[交接约定](../docs/TEAM.md)附上提交、首败、复跑和未验证项。请非作者复核。将受控测试、跨端回包、获准的真实调用和安装后点击分别记录。只提交合成材料和脱敏结果。
