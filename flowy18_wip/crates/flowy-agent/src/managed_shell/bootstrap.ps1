$ProgressPreference = 'SilentlyContinue'
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$OutputEncoding = [Console]::OutputEncoding
$global:LASTEXITCODE = 0
& (Join-Path $PSScriptRoot 'command.ps1')
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
if (-not $?) { exit 1 }
exit 0
