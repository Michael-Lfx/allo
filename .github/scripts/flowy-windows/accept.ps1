param([switch]$Probe)
# Never invoke the installer on a developer workstation.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:HOST_KIND -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or !$env:ImageOS) { throw 'Disposable Windows runner required' }

$flag = ''
if ($Probe) {
    $dir = (New-Item "$env:RUNNER_TEMP/probe" -ItemType Directory).FullName
    $flag = '-Probe'
} else {
    $dir = "$env:RUNNER_TEMP/flowy"
}
$evidence = "$dir/progress.txt"
$done = "$dir/result.txt"
$script = Join-Path $PSScriptRoot 'desktop.ps1'
if (Test-Path $done) { throw 'Stale result' }
$admin = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
"Runner interactive=$([Environment]::UserInteractive) admin=$admin"
# Use the built-in Basic User level for the complete child process tree.
if ($admin) {
    if ($script -match '\s') { throw 'Unexpected checkout path' }
    # runas writes to a console, which an Actions step does not provide.
    $argsLine = '/trustlevel:0x20000 "pwsh.exe -NoProfile -NonInteractive -STA -File {0} {1}"' -f $script,$flag
    $launcher = Start-Process "$env:SystemRoot\System32\runas.exe" -ArgumentList $argsLine -WindowStyle Hidden -PassThru
    if (!$launcher.WaitForExit(30000) -or $launcher.ExitCode -ne 0) {
        throw "Basic User launch failed rc=$($launcher.ExitCode)"
    }
} else {
    Start-Process pwsh -ArgumentList "-NoProfile -NonInteractive -STA -File `"$script`" $flag" -NoNewWindow
}
$start = Get-Date
$lines = 0
do {
    if (Test-Path $evidence) {
        $progress = @(Get-Content $evidence)
        $progress | Select-Object -Skip $lines | ForEach-Object { Write-Output "Acceptance $_" }
        $lines = $progress.Count
    } elseif ((Get-Date) -gt $start.AddMinutes(1)) { throw 'No standard-user evidence' }
    if (Test-Path $done) { break }
    Start-Sleep -Seconds 1
} while ((Get-Date) -lt $start.AddMinutes(20))
if (!(Test-Path $done) -or (Get-Content $done -Raw).Trim() -cne "PASS $env:GITHUB_SHA") {
    throw 'Desktop acceptance incomplete'
}
Get-Content $evidence >> $env:GITHUB_STEP_SUMMARY
