# 旧自动化历史的离线恢复

首次使用有效账号登录后，应用在数据目录的 `automation/unassigned` 保留旧共享库快照。旧版本再次写入后，下次登录会将变化保存到新的 `unassigned-<UUID>` 目录。原库及旧快照均不覆盖。归档不会绑定账号，也不会调度任务。

以下命令仅供已获授权、能够读取原始数据目录的保管人使用。退出桌面程序，备份整个自动化目录（含 WAL 和所有归档），在 `flowy18_wip` 目录运行。将占位路径替换为实际路径。

```sh
cargo run --locked -p flowy-automation --bin flowy-recover-automation -- list "<数据目录>/automation"
cargo run --locked -p flowy-automation --bin flowy-recover-automation -- export "<数据目录>/automation" "<任务 UUID>" "<私有目录>/history.json" --ownership-verified
```

第一条只列归档任务 ID。用原账号已有的任务或运行记录核对所选 ID 的归属。当前登录、标题、时间或“只有一个用户”都不能作为证明。无法核实则停止。第二条的确认参数是保管人的声明，工具本身没有独立身份凭据。

报告包含所选任务标题、原任务 ID、各次运行 ID、状态、时间、错误和输出。相同 ID 在多个快照出现时采用较新快照中的对应记录。历史报告不含授权、调度或可执行任务定义，不能导入运行。需要再次执行时，所有者须在目标账号重新创建并确认权限。报告可能含敏感输出，请以纯文本查看，仅保存至受限目录。目标文件须为不存在的 .json 文件，所在文件系统须支持硬链接。
