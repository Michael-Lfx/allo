# Flowy PA 前端 · 00 / 00A / 03

在仓根使用 Bun 1.4.0。首次开发先执行 `bun install --frozen-lockfile`。只有仓根维护 Bun 工作区、清单入口与 `bun.lock`。

| 仓根命令 | 用途 |
|---|---|
| `bun run dev` | Vite 6 开发入口，固定为 `http://127.0.0.1:1420`，端口占用时失败 |
| `bun run check:frontend` | 供本地和集成席调用的 B1 前端检查。依次执行冻结锁安装、测试、类型检查和生产构建，任一步失败返回非零 |
| `bun run build` | 检查源码边界并生成 `frontend/assistant-web/dist/`，校验实际模块和发布资源 |
| `bun run preview` | 构建后从 `http://127.0.0.1:1421` 查看本地静态包 |

入口保持锁定。可切换中英文、Ember / Slate 和明暗模式，刷新后保留偏好。字体随包提供，中文字形使用系统回退。打开运行信息，按 Escape 关闭并恢复焦点。尚未接入登录、模型或业务命令。

参见[执行计划](PLAN.md)。应用按功能归档，组件库分为 components、theme 和 markdown。W09 独立扫描三个包的 src，排除逐项列出的自研文件和单独核验的字体。迁入 Rome 的源码按用途存放，在 [JSON 清单](provenance/rome-sources.json) 登记。仓根运行 `bun frontend/checks/provenance.ts --print > frontend/provenance/README.md` 更新明细，检查只读。字体另见[来源表](provenance/fonts.json)及 [NOTICE](../NOTICE)。

## 包与检查

- `assistant-web` 组合另外两包的公开入口。内部 `assistant-api/` 使用共同样本离线验证四类解码，测试数据不进入应用。
- `design-system` 仅有展示依赖。根 overrides 与组件包锁定同一份 Radix Dialog 1.1.15。
- `desktop-bridge` 是唯一可依赖 Tauri API 的包。提供具名命令和事件传输，正式入口只读取环境提示。会话和公开数据由 assistant-api 处理。
- `checks/` 为仓库检查脚本。新增依赖、别名、资源类型或宿主能力时，先在对应测试中记录越界反例，再逐项更新允许范围。生产构建不复制 public 目录，不读取环境文件。

复验 B1-FE-01 可在隔离检出中的 `frontend/assistant-web/src/` 增加一个未被入口引用的 TS 文件，内容为 `import { invoke } from "@tauri-apps/api/core";`。执行 `bun run check:frontend` 应报告文件名和 B1-FE-01。去掉该反例后同命令应成功。B1-FE-02 检查导入方向与路径，03 检查渲染层能力访问，04 检查实际模块图与产物。静态检查不替代运行时授权。

集成席负责共享 CI、pre-push 路径调度和桌面装配。按 [B1](../docs/TDD.md) 对桥、接口、根锁及工作流变更追加跨端验证。独立前端检查不代表宿主、00A 或 Windows 安装验收通过。

## T2 离线复验

运行 `bun run dev` 后访问 [开发预览](http://127.0.0.1:1420/tests/preview.html#/usage)。仅用 demo@example.invalid 和合成验证码 000000。不会发送邮件或调用桌面。先输入不同数字验证拒绝和锁屏，再重新申请并正确提交，检查个人余额 0、主聊文字能力、资料未就绪状态、设置和退出。验证码长度依据旧 PA 交互暂用六位，真实接线前由连接席确认。

此入口位于 tests 下，禁止把预览适配器或合成数据引入生产。生产包继续锁定，待 00A 会签及真实输出对照后再绑定桌面。运行 `bun test frontend/assistant-web/tests` 复验迟到错误、旧快照、注册晚于卸载、重复点击和退出失败。

## Rust → TypeScript 对照

仓根运行 `bun run check:ipc`。命令串行运行 flowy-pa-client 的库与 session 集成测试，从 stdout 读取 pa_case 行，直接调用应用解码器。期望 A1/A2、L1–4、E1、M1、M1-UNKNOWN、U1、U1-BALANCE 各一次。测试服务使用回环地址和临时目录。生产包不读测试样本。此命令需要 Rust 工具链，与单独的前端构建分开执行。通过不代表桌面命令已正式接线或非作者已签收。

离线预览登录后，在主聊输入 `[drop]` 可模拟回包丢失。待核实时仅点查询原请求，确认只出现一条消息。此触发词仅存在于测试适配器。
