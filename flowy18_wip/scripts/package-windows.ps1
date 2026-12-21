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

function Assert-Amd64Application([string]$Path) {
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
        if (($flags -band 0x2002) -ne 2 -or $reader.ReadUInt16() -ne 0x20b) { throw 'Invalid AMD64 application' }
    } finally {
        $reader.Dispose()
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
if ((Test-Path -LiteralPath $file) -or (Test-Path -LiteralPath "$file.json")) { throw "Output exists: $name" }
$temp = Join-Path $dir ([guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($temp)
try {
    $payload = Join-Path $temp "$base.exe"
    [IO.File]::Copy((Resolve-Path -LiteralPath $InputExe).Path, $payload)
    $hash = (Get-FileHash -LiteralPath $payload).Hash
    if ($hash -ne $ExpectedSha256) { throw 'Payload digest mismatch' }
    Assert-Amd64Application $payload
    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($payload)
    if ($info.OriginalFilename -cne "$base.exe" -or $info.InternalName -cne $identity -or $info.ProductName -cne $product) {
        throw 'Channel mismatch or missing Windows package build identity'
    }
    if ($info.FileVersion -cne $PackageVersion -or $info.ProductVersion -cne $PackageVersion) {
        throw 'Package version must match the compiled application version'
    }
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
        Compiler = "$toolVersion".Trim()
        CompilerSha256 = $toolHash
        InputFileVersion = $info.FileVersion
        InputProductVersion = $info.ProductVersion
        InputSha256 = $hash
        OutputName = $name
        OutputSha256 = (Get-FileHash -LiteralPath $compiled).Hash
    }
    $meta = Join-Path $temp 'manifest.json'
    $manifest | ConvertTo-Json | Set-Content -LiteralPath $meta -Encoding utf8NoBOM
    [IO.File]::Move($compiled, $file)
    [IO.File]::Move($meta, "$file.json")
    $manifest
} finally {
    # Remove only known files created in this invocation's private directory.
    foreach ($leaf in "$base.exe",'installer.nsi','channel.nsh',$name,'manifest.json') {
        [IO.File]::Delete((Join-Path $temp $leaf))
    }
    [IO.Directory]::Delete($temp)
}
