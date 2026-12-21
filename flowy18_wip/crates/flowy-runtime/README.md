# Windows x64 本地运行环境

桌面宿主在应用数据目录下创建 `sessions/workspaces` 和 `runtime`。启动时仅在工作线程验证工作区可写性、检查已安装组件，不下载或续传 Core 和 LibreOffice，也不拦截登录或首页。用户可以在设置的「数据」页单独安装、修复任一组件并查看进度。隔离 E2E 默认跳过初始化，显式设置 `FLOWY_E2E_PREPARE_RUNTIME=1` 可在隔离数据目录中走真实流程。

## 安装与重试

- 宿主启动调用 `Environment::prepare(None, ...)`。只有从设置中选定组件才调用 `prepare(Some(component), ...)`，不会连带安装另一项。`Phase::Ready` 表示本轮工作完成，实际可用性由 `Status.core` 和 `Status.office` 分别表示。
- 下载文件按完整 SHA-256 命名。支持 HTTP Range 和强 ETag，服务端返回完整内容时从头写入。固定版本标识和最终摘要共同约束内容。两个下载入口都在 ModelScope 国际站。
- 每个组件在独立目录构建。就绪指针仅在自检成功后原子写入。不要移动已激活目录，Python 启动器可能包含绝对路径。修复失败时原指针不变。手动清理旧版本之前需要确认没有进程再使用这些目录。
- 核心只使用包内 wheels 和 tgz。随代码提交的 npm 锁文件使用相对文件 URL 和 SHA-512，安装禁用生命周期脚本、审计和更新通知。无需全局安装 Python、Node 或 npm。
- LibreOffice 使用 Windows Installer 管理映像模式 `msiexec /a`，目标为应用数据目录。需要该目录可写且系统策略允许 Windows Installer。没有请求提权或修改文件关联、系统 PATH。办公转换使用独立用户配置。受管环境不依赖 Microsoft Office。
- 资源版本、客户端兼容范围、地址、长度和摘要固定在 `windows-x64.json`。这是客户端自带的签名目录，远端 manifest.json 无权改变它。签名使用 Ed25519，输入为含末尾换行的 UTF-8 LF 字节，公钥和签名为十六进制。公钥随客户端受信任发布。此版本使用一次性目录密钥，不复用应用 OTA 密钥。下一次发布须重新审核并在客户端版本中一起更新信任材料和 npm 锁文件。私钥不得提交。
- 此包使用 Visual Studio 2022 x64 可再分发目录的原版运行库，须遵守 [Microsoft 分发条款](https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution)。LibreOffice 以未修改的 MSI 随附，保留 [许可证及来源](https://www.libreoffice.org/about-us/licenses/)。分发方仍需确认其 Visual Studio 许可资格及上游源码提供义务。

## 自检与故障定位

自检只在 LibreOffice 子进程中设置 `SAL_DISABLE_DEFAULTPRINTER=1` 和 `SAL_DISABLE_PRINTERLIST=1`，避免无界面转换等待断开的网络打印机。转换结果须包含 PDF 文件头。其他文档工具调用应使用各自独立的用户配置目录。

启动时检查组件指针、版本和关键文件。若其他文件受损，可从设置单独修复相应组件。应用关闭后下载暂停，下次手动安装或修复该组件时恢复。磁盘空间不足时请在应用数据目录所在卷腾出空间。

## Windows x64 Agent 脚本

桌面端把同一个环境服务交给 Agent。具备写权限的 Worker 和已授权的 Skill 脚本从现有 PowerShell 入口执行。只读任务和锁定单个文件的任务没有这个入口。每次执行重新读取就绪路径，无需重启会话。执行文档转换前可传入 `requires_office: true`。直接调用 `soffice` 同样要求 LibreOffice。受管命令必须有 Core，文档转换还需要 LibreOffice。缺少所需组件时，`Environment::programs` 立即返回不可用原因，命令不执行、不等待、不触发下载。

每次执行使用独立临时目录和私有用户配置，标准输出和标准错误各保留最多 64 KiB。返回的 `changed_files` 只用于提示可能的产物，最多扫描 2048 项并返回 32 个候选项。交付仍须验证实际文件并通过现有发布流程。脚本出错后由 Agent 根据错误决定是否修正，宿主不会自动重放可能有副作用的命令。

使用以下形式申请安装，每次只申请一个固定版本。Python 只接受二进制 wheel，npm 禁用生命周期脚本。宿主会在项目独立目录中重新解析该语言的直接依赖，导入成功后再切换清单。项目由工作区规范路径标识，使用同一工作区的 Skill 共享该项目的包。

```powershell
uv pip install seaborn==0.13.2
npm install lodash@4.17.21
```

Windows 当前没有强制的操作系统沙箱。授权执行任意脚本意味着它能以当前用户身份访问文件和网络。环境变量白名单、默认离线配置、安装命令限制和项目目录分离无法阻止已授权的任意代码自行访问其他位置。脚本产生的外部副作用也无法保证回滚。

## 本地验证

在 Flowy 1.8 工作区依次运行以下命令。最后一项要求 Windows x64、允许管理映像安装以及本地完整资源目录。测试使用临时的中文含空格路径，验证安装、自检、重启复用，测试完成后移除临时环境。

```powershell
cargo test -p flowy-runtime --locked
$env:FLOWY_TEST_KIT = 'C:\temp\python\flowy18_wip\runtime\windows\x64\v1.0.1'
cargo test -p flowy-runtime offline_kit --locked -- --ignored --nocapture
```

Agent 测试使用已解包的运行环境。离线安装测试还会读取该目录旁的 `stage/1/wheels` 和 `stage/1/js`。没有本地资源时去掉 `--include-ignored`。

```powershell
$env:FLOWY_TEST_RUNTIME = 'C:\temp\python\test-runtime-101\runtime'
cargo test -p flowy-agent -p flowy-agent-core --lib --locked -- managed_shell skill_tools --include-ignored
```
