# Windows x64 独立安装包

| 通道 | 名称和快捷方式 | 相对 %LOCALAPPDATA%\Programs 的入口 | 数据根 |
| --- | --- | --- | --- |
| Preview（默认） | Flowy Studio 1.8 Preview | FlowyStudio.1.8.Preview\FlowyPreview.exe | %LOCALAPPDATA%\FlowyStudio.1.8.Preview\data |
| Stable | Flowy Studio | FlowyStudio\FlowyStudio.exe | %APPDATA%\FlowyStudio\data |

双击对应的 x64 安装器，按当前账户安装。默认创建开始菜单入口，首次交互安装可选桌面快捷方式。使用系统的“已安装的应用”卸载对应名称。升级前在应用内按 Ctrl+Q 完全退出。静默安装和升级使用同一安装器加 /S，成功退出码 0，程序占用返回 32，遇到同名程序或归属冲突返回 80。换版本时保持原目录和快捷方式。卸载保留用户资料和未认领的文件。重新安装允许保留不冲突的其他文件与注册值。

通道身份编入主程序。直接启动和快捷方式启动使用相同的数据、logs 子目录、实例锁和唤醒文件。安装包不接受 FLOWY_DATA_DIR 或 FLOWY_LOG_DIR 替换资料位置。两个通道分别使用 flowystudio-preview 和 flowystudio 的启动文件名和 URL scheme，安装器不注册协议。两个通道均关闭应用内更新操作，不改变生产更新源。本包未签名，不创建发布或标签。

Stable 沿用既有 FlowyStudio 资料。两个安装包都不会自动把旧版 %APPDATA%\Flowy\Flowy\data 迁入当前目录。旧版切换未完成时拒绝打开对应库。如需迁移，请先备份并退出相关实例，再按原有未设置 FLOWY_WINDOWS_CHANNEL 的 Windows 主机迁移流程单独处理，完成后再运行 Stable。不要手动删除迁移标记。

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

入口验证 AMD64、文件名资源、产品名称、内部标识与版本。输出 setup.exe、同名 JSON 清单与编译记录。请保留清单，勿上传明文内测包或日志到公开位置。

## 验证边界

运行 packaging\windows\test-package.ps1，传入 -Compiler、-SevenZip、-PreviewExe、-StableExe 和新的 -OutputDirectory。仅编译、解包、对账并检查错误输入。该命令不执行安装程序。

实际验收仅在一次性 Windows 普通权限环境。检查合成旧库、注册项、协议、启动项和快捷方式，逐通道验证安装后真实窗口、双开、运行中拒绝覆盖、正常退出后静默升级、再次启动、卸载和重装。原始 EXE 启动不得依赖隔离环境变量。使用本地回环单独检查文件、工作台和团队协作画布。不得使用真实用户资料或登录。
