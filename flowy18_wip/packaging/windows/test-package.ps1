# Run with pwsh. Compiles installers and extracts files, never runs a payload.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Compiler,
    [Parameter(Mandatory)][string]$SevenZip,
    [Parameter(Mandatory)][string]$PreviewExe,
    [Parameter(Mandatory)][string]$StableExe,
    [Parameter(Mandatory)][string]$OutputDirectory
)
$ErrorActionPreference = 'Stop'
function Assert-UserImage([string]$Path) {
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Path))
    try {
        $stub = [Text.Encoding]::ASCII.GetString($reader.ReadBytes(65536))
        if ($stub -notmatch '<requestedExecutionLevel level="asInvoker" uiAccess="false"') {
            throw 'Missing current-user manifest'
        }
    } finally {
        $reader.Dispose()
    }
}

function Assert-Channel([string]$Name, [string]$Product, [string]$Exe, [string]$Id) {
    $setupLog = Get-Content -LiteralPath "$Name.installer.log" -Raw
    foreach ($fragment in 'WriteUninstaller:', 'CreateFileW(', 'MoveFileExW(', 'SetErrorLevel: 32',
        ('Uninstall\' + $Id),
        ('$SMPROGRAMS\' + $Product + '.lnk'), ('$DESKTOP\' + $Product + '.lnk'), ('$INSTDIR\' + $Exe)) {
        if (!$setupLog.Contains($fragment)) { throw "Missing setup contract $fragment" }
    }
    if ($setupLog -match 'HKLM|HKEY_LOCAL_MACHINE|Software\\Classes\\|CurrentVersion\\Run\\|/REBOOTOK') {
        throw 'Unexpected system integration'
    }
    $instructions = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'installer.nsi') -Raw
    if ($instructions -match 'Sysnative\\vcruntime' -or $instructions -notmatch 'RuntimeTime') {
        throw 'Runtime must be app-local and ownership checked'
    }
    if ($instructions -match '(?im)^\s*(RMDir\s+/r|DeleteRegKey\s+HKCU|Exec(?:Wait|Shell)?\s|Delete\s+.*\*)') {
        throw 'Installer has broad cleanup or starts an application'
    }
}

$package = Join-Path $PSScriptRoot '../../scripts/package-windows.ps1'
if (!(Test-Path -LiteralPath $package)) { throw 'No standalone packaging entry' }
$dir = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)).FullName
if (Get-ChildItem -LiteralPath $dir -Force) { throw 'Use an empty output directory' }
$src = @($PreviewExe, $StableExe)
$versions = @($src | ForEach-Object { [Diagnostics.FileVersionInfo]::GetVersionInfo((Resolve-Path -LiteralPath $_).Path).FileVersion })
$seen = @()
foreach ($i in 0,1) {
    $inputPath = (Resolve-Path -LiteralPath $src[$i]).Path
    $hash = (Get-FileHash -LiteralPath $inputPath).Hash
    if ($hash -in $seen) { throw 'Channels must use distinct program bytes' }
    $seen += $hash
    $version = $versions[$i]
    $channel = @('Preview','Stable')[$i]
    $stem = @('FlowyPreview','FlowyStudio')[$i]
    $id = @('FlowyStudio.1.8.Preview','FlowyStudio')[$i]
    $product = @('Flowy Studio 1.8 Preview','Flowy Studio')[$i]
    $result = & $package -Channel $channel -Compiler $Compiler -InputExe $inputPath -PackageVersion $version -OutputDirectory $dir -ExpectedSha256 $hash
    $base = "$stem-$version-x64-setup.exe"
    $setup = Join-Path $dir $base
    $manifest = Get-Content -LiteralPath "$setup.json" -Raw | ConvertFrom-Json
    if ($manifest.OutputSha256 -ne $result.OutputSha256 -or
        $result.OutputSha256 -ne (Get-FileHash -LiteralPath $setup).Hash -or $result.InputSha256 -ne $hash) {
        throw 'Manifest mismatch'
    }
    $extracted = Join-Path $dir "extracted-$i"
    if (Test-Path -LiteralPath $extracted) { throw 'Use an empty output directory' }
    & $SevenZip x -bd -y "-o$extracted" $setup | Out-File (Join-Path $dir "archive-$i.log")
    if ($LASTEXITCODE -ne 0) { throw "Extraction failed for $version" }
    $app = @(Get-ChildItem -LiteralPath $extracted -Recurse -File -Filter "$stem.exe")
    if ($app.Count -ne 1 -or (Get-FileHash -LiteralPath $app[0].FullName).Hash -ne $hash) {
        throw 'Extracted file mismatch'
    }
    $zip = Join-Path $dir $manifest.ZipName
    $portable = Join-Path $dir "portable-$i"
    Expand-Archive -LiteralPath $zip -DestinationPath $portable
    $dll = 'vcruntime140.dll'
    $runtime = $manifest.Runtime[0]
    if ($manifest.Subsystem -ne 'Windows GUI' -or $dll -notin $manifest.Imports -or
        $manifest.Runtime.Count -ne 1 -or $runtime.Name -ne $dll -or 'kernel32.dll' -notin $runtime.Imports -or
        $manifest.ZipSha256 -ne (Get-FileHash -LiteralPath $zip).Hash -or
        (Get-FileHash -LiteralPath "$portable/$stem.exe").Hash -ne $hash -or
        @(Get-ChildItem -LiteralPath $portable -Force -Recurse).Count -ne 2 -or
        @(Get-ChildItem -LiteralPath $extracted -Force -Recurse -File | Where-Object Name -ne 'System.dll').Count -ne 2) {
        throw 'Expected the GUI application and its VC runtime only'
    }
    foreach ($folder in $portable, $app[0].DirectoryName) {
        $local = Join-Path $folder $dll
        if ($runtime.Sha256 -ne (Get-FileHash -LiteralPath $local).Hash -or
            $runtime.Version -ne [Diagnostics.FileVersionInfo]::GetVersionInfo($local).FileVersion -or
            (Get-AuthenticodeSignature -LiteralPath $local).Status -ne 'Valid') {
            throw 'Runtime mismatch'
        }
    }
    Assert-UserImage $setup
    if ([Diagnostics.FileVersionInfo]::GetVersionInfo($setup).FileVersion -ne $version) {
        throw 'Setup version mismatch'
    }
    Assert-Channel $setup $product "$stem.exe" $id
    "PASS archive $version $hash $($result.OutputSha256)"
}
function Assert-PackagingRejection($Name, $Path, $Version, $Sha, $Tool, $ErrorPattern) {
    try {
        & $package -Compiler $Tool -InputExe $Path -PackageVersion $Version -OutputDirectory $dir -ExpectedSha256 $Sha | Out-Null
    } catch {
        if ($_.Exception.Message -notmatch $ErrorPattern) { throw }
        "PASS rejection $Name"
        return
    }
    throw "Unexpected success for $Name"
}
Assert-PackagingRejection version $PreviewExe '../1' $seen[0] $Compiler 'Invalid package version'
Assert-PackagingRejection overflow $PreviewExe '65536.0.0.0' $seen[0] $Compiler 'Invalid package version'
Assert-PackagingRejection duplicate $PreviewExe $versions[0] $seen[0] $Compiler 'Output exists'
Assert-PackagingRejection channel $StableExe '1.8.9100.0' $seen[1] $Compiler 'Channel mismatch'
Assert-PackagingRejection metadata $PreviewExe '1.8.9100.0' $seen[0] $Compiler 'must match'
Assert-PackagingRejection digest $PreviewExe '1.8.9100.0' $seen[1] $Compiler 'Payload digest mismatch'
$bad = Join-Path $dir 'invalid.exe'
[IO.File]::WriteAllText($bad, 'Not a portable executable')
Assert-PackagingRejection compiler $PreviewExe '1.8.9100.0' $seen[0] $bad 'Compiler digest mismatch'
Assert-PackagingRejection format $bad '1.8.9100.0' (Get-FileHash $bad).Hash $Compiler 'Invalid AMD64'
$x86 = [byte[]]::new(240)
$x86[0] = 0x4d
$x86[1] = 0x5a
$x86[60] = 64
$x86[64] = 0x50
$x86[65] = 0x45
$x86[68] = 0x4c
$x86[69] = 1
[IO.File]::WriteAllBytes($bad, $x86)
Assert-PackagingRejection x86 $bad '1.8.9100.0' (Get-FileHash $bad).Hash $Compiler 'Invalid AMD64 image'
$x86[68] = 0x64
$x86[69] = 0x86
$x86[86] = 2
$x86[88] = 11
$x86[89] = 2
$x86[156] = 3
[IO.File]::WriteAllBytes($bad, $x86)
Assert-PackagingRejection console $bad '1.8.9100.0' (Get-FileHash $bad).Hash $Compiler 'Windows GUI'
if ((Get-ChildItem -LiteralPath $dir -Filter '*-setup.exe').Count -ne 2) { throw 'Unexpected packages' }
