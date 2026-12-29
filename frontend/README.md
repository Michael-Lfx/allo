# Flowy PA 前端 · 任务 00

在仓根使用 Bun 1.4.0。首次开发先执行 `bun install --frozen-lockfile`。只有仓根维护 Bun 工作区、清单入口与 `bun.lock`。

| 仓根命令 | 用途 |
|---|---|
| `bun run dev` | Vite 6 开发入口，固定为 `http://127.0.0.1:1420`，端口占用时失败 |
| `bun run check:frontend` | 供本地和集成席调用的 B1 前端检查。依次执行冻结锁安装、测试、类型检查和生产构建，任一步失败返回非零 |
| `bun run build` | 检查源码边界并生成 `frontend/assistant-web/dist/`，校验实际模块和发布资源 |
| `bun run preview` | 构建后从 `http://127.0.0.1:1421` 查看本地静态包 |

入口保持锁定。可切换中英文，查看运行环境，按 Escape 关闭弹窗并恢复焦点。系统深浅色仅用于此工程入口。尚未迁入 Rome 主题和字体，也未接入登录、模型、样本或业务命令。

## 包与检查

- `assistant-web` 组合另外两包的公开入口。后续由内部 `assistant-api/` 负责公开数据解码。
- `design-system` 仅有展示依赖。根 overrides 与组件包锁定同一份 Radix Dialog 1.1.15。
- `desktop-bridge` 是唯一可依赖 Tauri API 的包。当前只读取环境提示，不提供授权判断。
- `checks/` 为仓库检查脚本。新增依赖、别名、资源类型或宿主能力时，先在对应测试中记录越界反例，再逐项更新允许范围。生产构建不复制 public 目录，不读取环境文件。

复验 B1-FE-01 可在隔离检出中的 `frontend/assistant-web/src/` 增加一个未被入口引用的 TS 文件，内容为 `import { invoke } from "@tauri-apps/api/core";`。执行 `bun run check:frontend` 应报告文件名和 B1-FE-01。去掉该反例后同命令应成功。B1-FE-02 检查导入方向与路径，03 检查渲染层能力访问，04 检查实际模块图与产物。静态检查不替代运行时授权。

集成席负责共享 CI、pre-push 路径调度和桌面装配。按 [B1](../docs/TDD.md) 对桥、接口、根锁及工作流变更追加跨端验证。独立前端检查不代表宿主、00A 或 Windows 安装验收通过。
