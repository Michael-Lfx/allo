[CmdletBinding()]
param(
    [string]$OutputDirectory = (Join-Path $PSScriptRoot '../.scratch/windows-export'),
    [switch]$DebugBuild
)

$ErrorActionPreference = 'Stop'
if (-not $IsWindows -and $env:OS -ne 'Windows_NT') {
    throw 'Run the FlowyStudio export on Windows.'
}
if ($env:FLOWY_BRAND -and $env:FLOWY_BRAND -cne 'flowy') {
    throw 'The FlowyStudio export requires the default flowy brand.'
}

$destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$profileArgs = @('--release')
if ($DebugBuild) { $profileArgs = @() }

$workspace = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
Push-Location -LiteralPath $workspace
try {
    $executables = @(cargo build --locked -p flowy-desktop --bin flowy-app @profileArgs --message-format=json-render-diagnostics |
        ForEach-Object {
            $message = ConvertFrom-Json -InputObject $_ -ErrorAction Stop
            if ($message.reason -eq 'compiler-artifact' -and $message.target.name -eq 'flowy-app' -and $message.executable) {
                $message.executable
            } elseif ($message.reason -eq 'compiler-message' -and $message.message.rendered) {
                Write-Host $message.message.rendered -NoNewline
            }
        })
    if ($LASTEXITCODE -ne 0) { throw "Cargo failed with exit code $LASTEXITCODE." }
    if ($executables.Count -ne 1) { throw 'Cargo did not report one desktop executable.' }
} finally {
    Pop-Location
}

$null = New-Item -ItemType Directory -Path $destination -Force
$export = Join-Path $destination 'FlowyStudio.exe'
Copy-Item -LiteralPath $executables[0] -Destination $export -Force
Get-Item -LiteralPath $export
