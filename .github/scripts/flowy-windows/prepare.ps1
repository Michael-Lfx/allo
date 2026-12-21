$ErrorActionPreference = 'Stop'
$archive = "$env:RUNNER_TEMP/nsis.zip"
$url = 'https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.13/nsis-3.13.zip'
Invoke-WebRequest $url -OutFile $archive
if ((Get-FileHash $archive).Hash -ne 'ba63dffc4410ee89193e1cb5a41989991bd77c61068da17e3156d136b7b0b3d8') {
    throw 'NSIS 3.13 archive digest mismatch'
}
Expand-Archive $archive "$env:RUNNER_TEMP/nsis"
$tools = @(Get-ChildItem "$env:RUNNER_TEMP/nsis" -Recurse -Filter makensis.exe |
    Where-Object { $_.Directory.Name -eq 'Bin' })
if ($tools.Count -ne 1 -or (Get-FileHash $tools[0].FullName).Hash -ne '65343C225EC88393CC4453B0963CAF63F763F42F48CB55736D51893FF2E29D4A') {
    throw 'Unexpected NSIS tool'
}
"NSIS=$($tools[0].FullName)" >> $env:GITHUB_ENV
"NSIS 3.13 verified. Desktop interactive=$([Environment]::UserInteractive)"
Get-CimInstance Win32_VideoController | Select-Object Name,CurrentHorizontalResolution,CurrentVerticalResolution
$vc = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64' -ErrorAction SilentlyContinue
"Runner preinstalled VC++ x64 installed=$($vc.Installed) version=$($vc.Version)"
"System VC runtime present=$(Test-Path "$env:SystemRoot/System32/vcruntime140.dll")"
foreach ($dll in 'ucrtbase.dll','icuuc.dll','d3d11.dll','dxgi.dll','d3dcompiler_47.dll') {
    (Get-Item "$env:SystemRoot/System32/$dll").VersionInfo | Select-Object OriginalFilename,FileVersion
}
