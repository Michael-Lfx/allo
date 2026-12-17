# Windows x64 本地运行环境

桌面宿主在应用数据目录下创建 `sessions/workspaces` 和 `runtime`。启动页完成核心检查后允许转入后台。再次启动时，已有核心的用户沿用原有登录和首页路由。设置的「数据」页展示当前进度与修复入口。单元测试不会自动下载。隔离 E2E 默认跳过初始化，显式设置 `FLOWY_E2E_PREPARE_RUNTIME=1` 可在隔离数据目录中走真实流程。

## 安装与重试

- 宿主在工作线程调用 `Environment::prepare`，通过同一实例的 `subscribe()` 获取进度和受管程序路径。需要 Office 的任务可异步等待 `wait_for(Component::Office)`，失败时由界面发起重试。任务取消时丢弃等待的 future 即可。
- 下载文件按完整 SHA-256 命名。支持 HTTP Range 和强 ETag，服务端返回完整内容时从头写入。固定版本标识和最终摘要共同约束内容。两个下载入口都在 ModelScope 国际站。
- 每个组件在独立目录构建。就绪指针仅在自检成功后原子写入。不要移动已激活目录，Python 启动器可能包含绝对路径。修复失败时原指针不变。手动清理旧版本之前需要确认没有进程再使用这些目录。
- 核心只使用包内 wheels 和 tgz。随代码提交的 npm 锁文件使用相对文件 URL 和 SHA-512，安装禁用生命周期脚本、审计和更新通知。无需全局安装 Python、Node 或 npm。
- LibreOffice 使用 Windows Installer 管理映像模式 `msiexec /a`，目标为应用数据目录。需要该目录可写且系统策略允许 Windows Installer。没有请求提权或修改文件关联、系统 PATH。办公转换使用独立用户配置。受管环境不依赖 Microsoft Office。
- 资源版本、客户端兼容范围、地址、长度和摘要固定在 `windows-x64.json`。这是客户端自带的签名目录，远端 manifest.json 无权改变它。签名使用 Ed25519，输入为含末尾换行的 UTF-8 LF 字节，公钥和签名为十六进制。公钥随客户端受信任发布。此版本使用一次性目录密钥，不复用应用 OTA 密钥。下一次发布须重新审核并在客户端版本中一起更新信任材料和 npm 锁文件。私钥不得提交。
- 此包使用 Visual Studio 2022 x64 可再分发目录的原版运行库，须遵守 [Microsoft 分发条款](https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution)。LibreOffice 以未修改的 MSI 随附，保留 [许可证及来源](https://www.libreoffice.org/about-us/licenses/)。分发方仍需确认其 Visual Studio 许可资格及上游源码提供义务。

## 自检与故障定位

自检只在 LibreOffice 子进程中设置 `SAL_DISABLE_DEFAULTPRINTER=1` 和 `SAL_DISABLE_PRINTERLIST=1`，避免无界面转换等待断开的网络打印机。转换结果须包含 PDF 文件头。其他文档工具调用应使用各自独立的用户配置目录。

启动时检查组件指针、版本和关键文件。若其他文件受损，可从设置单独修复相应组件。应用关闭后下载暂停，下次启动时恢复。磁盘空间不足时请在应用数据目录所在卷腾出空间。

## 本地验证

在 Flowy 1.8 工作区依次运行以下命令。最后一项要求 Windows x64、允许管理映像安装以及本地完整资源目录。测试使用临时的中文含空格路径，验证安装、自检、重启复用，测试完成后移除临时环境。

```powershell
cargo test -p flowy-runtime --locked
$env:FLOWY_TEST_KIT = 'C:\temp\python\flowy18_wip\runtime\windows\x64\v1.0.1'
cargo test -p flowy-runtime offline_kit --locked -- --ignored --nocapture
```
