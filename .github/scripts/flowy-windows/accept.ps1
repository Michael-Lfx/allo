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
# Hosted images can keep an elevated token even at the Basic User trust level.
# Use a fresh disposable local user and require the actual process checks below.
$account = $null
try {
    $options = @{
        FilePath = "$PSHOME\pwsh.exe"
        ArgumentList = "-NoProfile -NonInteractive -STA -File `"$script`" $flag"
        WorkingDirectory = $dir
        PassThru = $true
    }
    if ($admin) {
        $name = 'flowy' + [guid]::NewGuid().ToString('N').Substring(0,10)
        $secret = ConvertTo-SecureString ([guid]::NewGuid().ToString('N') + 'Q!6w') -AsPlainText -Force
        $account = New-LocalUser -Name $name -Password $secret -Description 'Temporary desktop acceptance'
        Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $account
        $options.Credential = [pscredential]::new("$env:COMPUTERNAME\$name",$secret)
        $options.LoadUserProfile = $true
        # Only this job's throwaway test directory needs write access.
        & icacls.exe $dir /grant "*$($account.SID.Value):(OI)(CI)M"
        if ($LASTEXITCODE) { throw 'Cannot prepare acceptance directory' }
    }
    $child = Start-Process @options
    $start = Get-Date
    $lines = 0
    do {
        if (Test-Path $evidence) {
            $progress = @(Get-Content $evidence)
            $progress | Select-Object -Skip $lines | ForEach-Object { Write-Output "Acceptance $_" }
            $lines = $progress.Count
        } elseif ((Get-Date) -gt $start.AddMinutes(1)) { throw 'No standard-user evidence' }
        if ($child.HasExited) { break }
        Start-Sleep -Seconds 1
    } while ((Get-Date) -lt $start.AddMinutes(20))
    if (!$child.HasExited -or $child.ExitCode -ne 0 -or !(Test-Path $done) -or
        (Get-Content $done -Raw).Trim() -cne "PASS $env:GITHUB_SHA") {
        throw "Desktop acceptance incomplete rc=$($child.ExitCode)"
    }
    Get-Content $evidence >> $env:GITHUB_STEP_SUMMARY
} finally {
    if ($account) { Remove-LocalUser -SID $account.SID }
}
