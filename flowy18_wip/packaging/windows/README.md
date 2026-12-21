# Windows x64 独立安装包

| 通道 | 名称和快捷方式 | 相对 %LOCALAPPDATA%\Programs 的入口 | 数据根 |
| --- | --- | --- | --- |
| Preview（默认） | Flowy Studio 1.8 Preview | FlowyStudio.1.8.Preview\FlowyPreview.exe | %LOCALAPPDATA%\FlowyStudio.1.8.Preview\data |
| Stable | Flowy Studio | FlowyStudio\FlowyStudio.exe | %APPDATA%\FlowyStudio\data |

双击对应的 x64 安装器，按当前账户安装。默认创建开始菜单入口，首次交互安装可选桌面快捷方式。使用系统的“已安装的应用”卸载对应名称。升级前在应用内按 Ctrl+Q 完全退出。静默安装和升级使用同一安装器加 /S，成功退出码 0，程序占用返回 32，遇到同名程序或归属冲突返回 80。换版本时保持原目录和快捷方式。卸载保留用户资料和未认领的文件。重新安装允许保留不冲突的其他文件与注册值。

通道身份编入主程序。直接启动和快捷方式启动使用相同的数据、logs 子目录、实例锁和唤醒文件。安装包不接受 FLOWY_DATA_DIR 或 FLOWY_LOG_DIR 替换资料位置。两个通道分别使用 flowystudio-preview 和 flowystudio 的启动文件名和 URL scheme，安装器不注册协议。两个通道均关闭应用内更新操作，不改变生产更新源。本包未签名，不创建发布或标签。

Stable 沿用既有 FlowyStudio 资料。两个安装包都不会自动把旧版 %APPDATA%\Flowy\Flowy\data 迁入当前目录。旧版切换未完成时拒绝打开对应库。如需迁移，请先备份并退出相关实例，再按原有未设置 FLOWY_WINDOWS_CHANNEL 的 Windows 主机迁移流程单独处理，完成后再运行 Stable。不要手动删除迁移标记。

## 运行环境和启动失败

建议使用更新到最新补丁的 Windows 11 x64，具备可用的 Direct3D 11 图形设备、DXGI、系统 ICU 和通用 C 运行库。安装包与 ZIP 只携带主程序和同目录的 x64 vcruntime140.dll。请完整解压 ZIP，保留两个文件在同一目录。无需管理员权限，不安装全局组件，不包含 Core 或 LibreOffice。托管机含开发工具和预装运行库，通过该机验证不证明未装运行库的电脑也能运行。

- 若提示缺少 VCRUNTIME140.dll，请核对压缩包和清单摘要，重新完整解压或重新安装，勿从第三方单独下载 DLL。静默安装预检缺少系统 UCRT、ICU、Direct3D、D3DCompiler 47 或 DXGI 时返回 1157。请通过 Windows 系统更新和设备厂商检查系统与驱动。文件存在不保证版本、图形设备或权限可用。
- 若启动后黑框闪过且没有主窗口，请先检查系统错误框、事件查看器的“Windows 日志 → 应用程序”和本通道数据根下的 logs。启动早期失败可能没有应用日志。请仅反馈脱敏后的时间、应用版本、系统版本、退出码和错误模块名。不要发账户、凭据或整个数据目录。
- 若提示无法打开资料目录，请确认安装来源与当前用户的 AppData 访问条件，请勿改用管理员启动、修改权限或删除实例锁。运行中请用 Ctrl+Q 完全退出后再升级。

## 构建与复打包

先在 Windows x64 MSVC 环境按仓库编译互斥规则构建。PowerShell 7 下从 flowy18_wip 目录执行，示例使用 Preview。改为 stable 可构建正式通道。版本前三段来自工作区，末段是显式的 0 至 65535 构建号。升级演练使用同一源码的不同构建号，仅验证文件更替。

~~~powershell
$env:FLOWY_WINDOWS_CHANNEL = 'preview'
$env:FLOWY_WINDOWS_BUILD = '2'
cargo build --locked --release -p flowy-desktop --bin flowy-app
~~~

仅改安装器时直接复用已核准的通道 EXE。下例使用默认 target 目录，若指定了 CARGO_TARGET_DIR 应改用其实际输出。确认 SHA-256 和版本来自目标构建。NSIS 使用 [3.13 便携包](https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.13/nsis-3.13.zip)，整包 SHA-256 为 ba63dffc4410ee89193e1cb5a41989991bd77c61068da17e3156d136b7b0b3d8。保留原配头文件、插件和存根，入口另核对编译器哈希。输出目录不得有同名产物。

~~~powershell
$inputPath = (Resolve-Path '.\target\release\flowy-app.exe').Path
$hash = (Get-FileHash $inputPath).Hash
$version = (Get-Item $inputPath).VersionInfo.FileVersion
$compiler = (Resolve-Path '.\NSIS-3.13\Bin\makensis.exe').Path
& .\scripts\package-windows.ps1 -Channel Preview -InputExe $inputPath -PackageVersion $version -ExpectedSha256 $hash -Compiler $compiler -OutputDirectory .\out
~~~

入口验证 AMD64、Windows GUI 子系统、文件名资源、产品名称、内部标识与版本。输出 setup.exe、ZIP、与安装程序同名的 JSON 清单和编译记录。请保留清单，勿上传明文内测包或日志到公开位置。无通道参数的开发构建保留控制台。

打包机须有获许可的 Visual Studio 2022 与 x64 MSVC。脚本使用 vswhere 和该实例默认工具集的 dumpbin，分别核对主程序与运行库的导入项。当前支持的非系统依赖只有 vcruntime140.dll，若依赖变化则停止打包并复核。原样取自 VC\Redist\MSVC 下的 x64\Microsoft.VC143.CRT，验证 AMD64、文件名、版本与 Microsoft 签名。清单记录相对来源、导入项、版本、签名者及各文件 SHA-256。禁止复制 System32、调试运行库或未核准的文件。分发前按[微软 VS 2022 再分发清单](https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution)与[运行库授权要求](https://learn.microsoft.com/en-us/cpp/windows/redistributing-visual-cpp-files?view=msvc-170)核实分发方适用的许可。应用本地 DLL 随后续应用版本维护更新。

## 验证边界

运行 packaging\windows\test-package.ps1，传入 -Compiler、-SevenZip、-PreviewExe、-StableExe 和新的 -OutputDirectory。仅编译、解包、对账并检查错误输入。该命令不执行安装程序。

分别检查 ZIP 和安装目录下运行中进程实际加载的 vcruntime140.dll 路径、版本和哈希，须与本目录和清单一致。单独占用该 DLL 后尝试升级和卸载，预期均返回 32，旧 EXE、DLL 和版本号保持不变。关闭占用后重试。若文件归属已变，先核查来源，勿强制覆盖。升级时在安装目录暂存新文件和旧文件副本，写入失败尝试恢复，强制断电或进程终止不保证自动恢复。

实际验收仅在一次性 Windows 普通权限环境。检查合成旧库、注册项、协议、启动项和快捷方式，逐通道验证安装后真实窗口、双开、运行中拒绝覆盖、正常退出后静默升级、再次启动、卸载和重装。原始 EXE 启动不得依赖隔离环境变量。使用本地回环单独检查文件、工作台和团队协作画布。不得使用真实用户资料或登录。
