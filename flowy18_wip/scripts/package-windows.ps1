# Windows x64 per-user installer. Consumes an existing binary. Requires PowerShell 7.
#requires -Version 7.0
[CmdletBinding()]
param(
    [ValidateSet('Preview','Stable')][string]$Channel = 'Preview',
    [Parameter(Mandatory)][string]$InputExe,
    [Parameter(Mandatory)][string]$PackageVersion,
    [Parameter(Mandatory)][ValidatePattern('^[A-Fa-f0-9]{64}$')][string]$ExpectedSha256,
    [Parameter(Mandatory)][string]$Compiler,
    [Parameter(Mandatory)][string]$OutputDirectory
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Run on Windows' }
if ($PackageVersion -cnotmatch '\A(?:0|[1-9][0-9]{0,4})(?:\.(?:0|[1-9][0-9]{0,4})){3}\z' -or
    ($PackageVersion.Split('.') | Where-Object { [int]$_ -gt 65535 })) {
    throw 'Invalid package version (four decimal 0..65535 parts required)'
}

function Assert-Amd64Image([string]$Path, [switch]$Dll) {
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Path))
    try {
        $stream = $reader.BaseStream
        if ($stream.Length -lt 64 -or $reader.ReadUInt16() -ne 0x5a4d) { throw 'Invalid AMD64 DOS header' }
        $stream.Position = 60
        $offset = $reader.ReadUInt32()
        if ($offset -lt 64 -or $offset + 136 -gt $stream.Length) { throw 'Invalid AMD64 PE offset' }
        $stream.Position = $offset
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) { throw 'Invalid AMD64 image' }
        $stream.Position = $offset + 22
        $flags = $reader.ReadUInt16()
        $expected = $Dll ? 0x2002 : 2
        if (($flags -band 0x2002) -ne $expected -or $reader.ReadUInt16() -ne 0x20b) { throw 'Invalid AMD64 application' }
        $stream.Position = $offset + 24 + 68
        if (!$Dll -and $reader.ReadUInt16() -ne 2) { throw 'Expected a Windows GUI application' }
    } finally {
        $reader.Dispose()
    }
}

function Get-ImageImports([string]$Dumpbin, [string]$Image) {
    $lines = & $Dumpbin /nologo /dependents $Image
    if ($LASTEXITCODE -ne 0) { throw 'Cannot inspect PE dependencies' }
    $names = @($lines | ForEach-Object {
        if ($_ -match '^\s+(\S+\.(dll|drv))\s*$') { $Matches[1].ToLowerInvariant() }
    } | Sort-Object -Unique)
    if ('kernel32.dll' -notin $names) { throw 'Incomplete PE dependency list' }
    # Review changes to either image's dependency closure before shipping.
    $system = @(
        'advapi32','bcrypt','bcryptprimitives','combase','comctl32','d3d11','d3dcompiler_47',
        'dcomp','dwmapi','dwrite','dxgi','gdi32','icuuc','imm32','kernel32','ntdll','ole32',
        'oleaut32','shell32','uiautomationcore','user32','userenv','winmm','ws2_32'
    )
    foreach ($name in $names) {
        if ($name -eq 'vcruntime140.dll' -or $name -match '^api-ms-win-[a-z0-9-]+\.dll$') { continue }
        if (![IO.Path]::GetExtension($name).Equals('.dll') -or [IO.Path]::GetFileNameWithoutExtension($name) -notin $system) {
            throw "Unexpected dependency: $name"
        }
    }
    return $names
}

function Copy-ApplicationRuntime([string]$Application, [string]$Directory) {
    $where = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    $vs = & $where -latest -version '[17,18)' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($LASTEXITCODE -ne 0 -or !$vs) { throw 'Visual Studio 2022 x64 MSVC is required' }
    $tools = (Get-Content -LiteralPath "$vs/VC/Auxiliary/Build/Microsoft.VCToolsVersion.default.txt" -Raw).Trim()
    $redist = (Get-Content -LiteralPath "$vs/VC/Auxiliary/Build/Microsoft.VCRedistVersion.default.txt" -Raw).Trim()
    $dumpbin = Join-Path $vs "VC/Tools/MSVC/$tools/bin/Hostx64/x64/dumpbin.exe"
    $imports = @(Get-ImageImports $dumpbin $Application)
    $dll = 'vcruntime140.dll'
    if ($dll -notin $imports) { throw 'Review changed VC runtime requirements' }
    $origin = "VC/Redist/MSVC/$redist/x64/Microsoft.VC143.CRT/$dll"
    $local = Join-Path $Directory $dll
    [IO.File]::Copy((Join-Path $vs $origin), $local)
    Assert-Amd64Image $local -Dll
    $sig = Get-AuthenticodeSignature -LiteralPath $local
    if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
        throw 'Redist must have a valid Microsoft signature'
    }
    $version = [Diagnostics.FileVersionInfo]::GetVersionInfo($local)
    if ($version.OriginalFilename -ine $dll -or $version.IsDebug -or $version.FileMajorPart -ne 14 -or
        $version.FileMinorPart -lt ([version]$tools).Minor -or [version]$version.FileVersion -lt [version]$redist) {
        throw 'Unexpected or outdated VC runtime'
    }
    $deps = @(Get-ImageImports $dumpbin $local)
    if ($dll -in $deps) { throw 'Unexpected recursive dependency' }
    [pscustomobject]@{
        Imports = $imports
        Toolset = $tools
        Runtime = @([pscustomobject]@{
            Name = $dll
            Source = $origin
            Version = $version.FileVersion
            Sha256 = (Get-FileHash -LiteralPath $local).Hash
            Signer = $sig.SignerCertificate.Subject
            Imports = $deps
        })
    }
}

$tool = (Resolve-Path -LiteralPath $Compiler).Path
$toolHash = (Get-FileHash -LiteralPath $tool).Hash
if ($toolHash -ne '65343C225EC88393CC4453B0963CAF63F763F42F48CB55736D51893FF2E29D4A') {
    throw 'Compiler digest mismatch (expected NSIS 3.13 Bin/makensis.exe)'
}
$toolVersion = & $tool /NOCONFIG /VERSION
if ($LASTEXITCODE -ne 0 -or "$toolVersion".Trim() -cne 'v3.13') { throw 'Expected NSIS v3.13' }

$source = Join-Path $PSScriptRoot '../packaging/windows'
$dir = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)).FullName
$preview = $Channel -eq "Preview"
$base = $preview ? "FlowyPreview" : "FlowyStudio"
$product = $preview ? "Flowy Studio 1.8 Preview" : "Flowy Studio"
$identity = $preview ? "com.Flowy.Studio.Preview" : "com.Flowy.Studio"
$name = "$base-$PackageVersion-x64-setup.exe"
$file = Join-Path $dir $name
$zipName = "$base-$PackageVersion-x64.zip"
$zip = Join-Path $dir $zipName
if ((Test-Path -LiteralPath $file) -or (Test-Path -LiteralPath "$file.json") -or (Test-Path -LiteralPath $zip)) {
    throw "Output exists: $name or $zipName"
}
$temp = Join-Path $dir ([guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($temp)
try {
    $payload = Join-Path $temp "$base.exe"
    [IO.File]::Copy((Resolve-Path -LiteralPath $InputExe).Path, $payload)
    $hash = (Get-FileHash -LiteralPath $payload).Hash
    if ($hash -ne $ExpectedSha256) { throw 'Payload digest mismatch' }
    Assert-Amd64Image $payload
    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($payload)
    if ($info.OriginalFilename -cne "$base.exe" -or $info.InternalName -cne $identity -or $info.ProductName -cne $product) {
        throw 'Channel mismatch or missing Windows package build identity'
    }
    if ($info.FileVersion -cne $PackageVersion -or $info.ProductVersion -cne $PackageVersion) {
        throw 'Package version must match the compiled application version'
    }
    $dependencies = Copy-ApplicationRuntime $payload $temp
    $archive = Join-Path $temp $zipName
    Compress-Archive -LiteralPath $payload,(Join-Path $temp 'vcruntime140.dll') -DestinationPath $archive
    foreach ($script in 'channel.nsh','installer.nsi') {
        Copy-Item -LiteralPath (Join-Path $source $script) -Destination $temp
    }
    $log = Join-Path $dir "$name.installer.log"
    & $tool /NOCONFIG /WX /V4 /OUTPUTCHARSET UTF8 /INPUTCHARSET UTF8 "/D$($Channel.ToUpperInvariant())" "/DPACKAGE_VERSION=$PackageVersion" (Join-Path $temp 'installer.nsi') 2>&1 |
        Out-File -LiteralPath $log -Encoding utf8
    if ($LASTEXITCODE -ne 0) {
        throw "NSIS failed. See $log. $((Get-Content -LiteralPath $log -Tail 5) -join ' ')"
    }
    $compiled = Join-Path $temp $name
    $manifest = [pscustomobject]@{
        PackageVersion = $PackageVersion
        Channel = $preview ? 'Preview' : 'Stable'
        ProductName = $product
        Executable = "$base.exe"
        Architecture = 'x64'
        Subsystem = 'Windows GUI'
        Toolset = $dependencies.Toolset
        Imports = $dependencies.Imports
        Runtime = $dependencies.Runtime
        ZipName = $zipName
        ZipSha256 = (Get-FileHash -LiteralPath $archive).Hash
        Compiler = "$toolVersion".Trim()
        CompilerSha256 = $toolHash
        InputFileVersion = $info.FileVersion
        InputProductVersion = $info.ProductVersion
        InputSha256 = $hash
        OutputName = $name
        OutputSha256 = (Get-FileHash -LiteralPath $compiled).Hash
    }
    $meta = Join-Path $temp 'manifest.json'
    $manifest | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $meta -Encoding utf8NoBOM
    [IO.File]::Move($archive, $zip)
    [IO.File]::Move($compiled, $file)
    [IO.File]::Move($meta, "$file.json")
    $manifest
} finally {
    # Remove only known files created in this invocation's private directory.
    foreach ($leaf in "$base.exe",'vcruntime140.dll','installer.nsi','channel.nsh',$name,$zipName,'manifest.json') {
        [IO.File]::Delete((Join-Path $temp $leaf))
    }
    [IO.Directory]::Delete($temp)
}
