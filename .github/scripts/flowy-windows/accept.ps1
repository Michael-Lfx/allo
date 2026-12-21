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
        # Set the profile before PowerShell or the shell can cache known folders.
        $profiles = Get-ItemPropertyValue 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList' ProfilesDirectory
        $homePath = Join-Path $profiles $name
        if (Test-Path $homePath) { throw 'Expected a new profile' }
        $options.Environment = @{
            USERNAME = $name
            USERPROFILE = $homePath
            HOME = $homePath
            HOMEDRIVE = $homePath.Substring(0,2)
            HOMEPATH = $homePath.Substring(2)
            APPDATA = "$homePath\AppData\Roaming"
            LOCALAPPDATA = "$homePath\AppData\Local"
            TEMP = "$homePath\AppData\Local\Temp"
            TMP = "$homePath\AppData\Local\Temp"
        }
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
