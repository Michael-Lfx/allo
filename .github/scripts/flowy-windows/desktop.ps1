param([switch]$Probe)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:HOST_KIND -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or !$env:ImageOS) { throw 'Disposable Windows runner required' }
$dir = if ($Probe) { "$env:RUNNER_TEMP/probe" } else { "$env:RUNNER_TEMP/flowy" }
function Record([string]$Text) { Add-Content "$dir/progress.txt" $Text }
function Require($Condition, [string]$Name) { if (!$Condition) { throw "Check $Name" } }
function Until([scriptblock]$Condition, [string]$Name, [int]$Seconds=30) {
    $limit = (Get-Date).AddSeconds($Seconds)
    do {
        if (& $Condition) { return }
        Start-Sleep -Milliseconds 250
    } while ((Get-Date) -lt $limit)
    throw "Timeout $Name"
}
function Hash($Path) { (Get-FileHash -LiteralPath $Path).Hash }
function Standard($Process) {
    $elevated = [WindowProbe]::Elevation($Process.Handle)
    Record "pid=$($Process.Id) elevated=$elevated"
    Require ($elevated -eq 0) 'token'
}
function Test-Locked($File) {
    if (!(Test-Path $File)) { return $false }
    try {
        $lock = [IO.File]::Open($File,'Open','ReadWrite','ReadWrite')
        try { $lock.Lock(0,1) } finally { $lock.Dispose() }
        return $false
    } catch [IO.IOException] {
        if (($_.Exception.HResult -band 65535) -notin 32,33) { throw }
        return $true
    }
}
function Channel([string]$Name) {
    $preview = $Name -eq 'Preview'
    $id = $preview ? 'FlowyStudio.1.8.Preview' : 'FlowyStudio'
    $title = $preview ? 'Flowy Studio 1.8 Preview' : 'Flowy Studio'
    $stem = $preview ? 'FlowyPreview' : 'FlowyStudio'
    $root = "$env:LOCALAPPDATA\Programs\$id"
    $data = Join-Path ($preview ? $env:LOCALAPPDATA : $env:APPDATA) "$id\data"
    $packages = @(Get-ChildItem "$dir/$stem-*-setup.exe.json" | ForEach-Object {
        $p = Get-Content $_.FullName -Raw | ConvertFrom-Json
        Require ($p.Channel -ceq $Name -and $p.ProductName -ceq $title -and $p.Runtime.Count -gt 0 -and
            $p.ZipSha256 -eq (Hash "$dir/$($p.ZipName)") -and
            $p.Executable -ceq "$stem.exe" -and $p.OutputSha256 -eq (Hash "$dir/$($p.OutputName)")) 'manifest'
        $p
    } | Sort-Object { [version]$_.PackageVersion })
    Require ($packages.Count -eq 2 -and $packages[0].InputSha256 -ne $packages[1].InputSha256 -and
        [version]$packages[0].PackageVersion -lt [version]$packages[1].PackageVersion) 'distinct payloads'
    $latest = $packages[1]
    $portable = Join-Path $dir "$stem-portable"
    Expand-Archive -LiteralPath "$dir/$($latest.ZipName)" -DestinationPath $portable
    Require ((Hash "$portable/$stem.exe") -eq $latest.InputSha256) 'portable executable'
    foreach ($dll in $latest.Runtime) {
        Require ((Hash "$portable/$($dll.Name)") -eq $dll.Sha256) 'portable DLL'
    }
    Record "$Name portable ZIP matches installation payload"
    [pscustomobject]@{
        Name=$Name; Id=$id; Title=$title; Stem=$stem; Root=$root; Data=$data; Exe="$root\$stem.exe"
        Key="$uninstall\$id"; Old=$packages[0]; New=$packages[1]; Menu="$programs\$title.lnk"
        Desktop="$desktop\$title.lnk"; Lock="$data\instance.lock"
    }
}
function Check-Installed($c,$p) {
    Require ((Hash $c.Exe) -eq $p.InputSha256) 'installed hash'
    foreach ($dll in $p.Runtime) {
        Require ((Hash "$($c.Root)\$($dll.Name)") -eq $dll.Sha256) 'installed runtime hash'
    }
    $props = Get-ItemProperty $c.Key
    $un = '"' + $c.Root + '\Uninstall.exe"'
    Require ($props.DisplayName -ceq $c.Title -and $props.DisplayVersion -eq $p.PackageVersion -and
        $props.InstallLocation -eq $c.Root -and $props.Owner -ceq $c.Id -and $props.DisplayIcon -eq $c.Exe -and
        $props.UninstallString -eq $un -and $props.QuietUninstallString -eq "$un /S") 'uninstall entry'
    $found = @(Get-ChildItem $uninstall | Where-Object { $_.GetValue('DisplayName') -eq $c.Title })
    Require ($found.Count -eq 1) 'single registration'
    Require ((Test-Path $c.Menu) -and $shell.CreateShortcut($c.Menu).TargetPath -eq $c.Exe) 'start menu'
    $owned = @($p.Executable, 'Uninstall.exe', 'unrelated.txt') + $p.Runtime.Name
    Require (!(Get-ChildItem $c.Root -Force | Where-Object Name -NotIn $owned)) 'no staging leftovers'
    Check-Sentinels
}
function Install($c,$p,[int]$Expected=0) {
    Record "$($c.Name) setup $($p.PackageVersion) expected=$Expected"
    $setup = "$dir/$($p.OutputName)"
    Require ((Hash $setup) -eq $p.OutputSha256) 'installer unchanged'
    $proc = Start-Process $setup -ArgumentList '/S' -PassThru
    Standard $proc
    Require ($proc.WaitForExit(90000) -and $proc.ExitCode -eq $Expected) "setup rc $($proc.ExitCode)"
    Check-Installed $c ($Expected -eq 0 ? $p : $c.Old)
    Record "$($c.Name) setup actual=$($proc.ExitCode), verified executable, runtime, shortcut and registry"
}
function Open-Studio($c,[switch]$Shortcut,[switch]$Portable) {
    $folder = $Portable ? (Join-Path $dir "$($c.Stem)-portable") : $c.Root
    $binary = Join-Path $folder "$($c.Stem).exe"
    $entry = $Shortcut ? $c.Menu : $binary
    Record "$($c.Name) shortcut=$Shortcut portable=$Portable launching"
    Require (!(Test-Locked $c.Lock)) 'free before launch'
    $proc = Start-Process $entry -PassThru -WorkingDirectory $folder
    Standard $proc
    Until {
        $proc.Refresh()
        if ($proc.HasExited) { throw "Exited $($proc.ExitCode)" }
        $proc.MainWindowTitle -eq $c.Title -and [WindowProbe]::Visible($proc.MainWindowHandle,$proc.Id)
    } 'GPUI window' 60
    $productWindow = $proc.MainWindowHandle
    # MainModule can be unavailable during process startup. Check the same
    # process once its own window exists, before probing any controls.
    $proc.Refresh()
    if ($proc.HasExited) { throw "Exited $($proc.ExitCode)" }
    Require ($proc.Path -eq $binary) 'launch path'
    Until { (Test-Locked $c.Lock) -and (Test-Path "$($c.Data)\logs") -and
        (Test-Path "$($c.Data)\sessions\workspaces" -PathType Container) -and
        (Test-Path "$($c.Data)\runtime\prepare.lock" -PathType Leaf) } 'default workspace and runtime initialization'
    Record "$($c.Name) pid=$($proc.Id) path and title matched HWND=$productWindow client=$([WindowProbe]::Size) instance lock held"
    $manifest = if ((Hash $binary) -eq $c.New.InputSha256) { $c.New } else { $c.Old }
    foreach ($dll in $manifest.Runtime) {
        $loaded = @($proc.Modules | Where-Object ModuleName -eq $dll.Name)
        Require ($loaded.Count -eq 1 -and $loaded[0].FileName -eq "$folder\$($dll.Name)" -and
            $loaded[0].FileVersionInfo.FileVersion -eq $dll.Version -and
            (Hash $loaded[0].FileName) -eq $dll.Sha256) 'app-local DLL'
        Record "$($c.Name) loaded $($loaded[0].FileName) version=$($loaded[0].FileVersionInfo.FileVersion) sha256=$($dll.Sha256)"
    }
    # The UI Automation client is part of Windows PowerShell on the hosted runner.
    & "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -File "$PSScriptRoot/login.ps1" -AppId $proc.Id -WindowId $productWindow.ToInt64()
    Require ($LASTEXITCODE -eq 0) 'login controls'
    Record "$($c.Name) sign-in form visible with no account"
    Check-Sentinels
    return $proc
}
function Close-Studio($c,$Proc) {
    Require ($Proc.CloseMainWindow() -and $Proc.WaitForExit(30000) -and $Proc.ExitCode -eq 0) 'normal exit'
    Require (!(Test-Locked $c.Lock)) 'released lock'
    Record "$($c.Name) normal exit and lock released"
}
function Check-BusyUninstall($c,$manifest,[int]$Expected) {
    # Suppress NSIS self-copy to observe the inner uninstaller exit code.
    $un = Join-Path $c.Root 'Uninstall.exe'
    $check = Join-Path $dir "$($c.Name)-$Expected-uninstall.exe"
    Copy-Item $un $check
    Require ((Hash $un) -eq (Hash $check)) 'uninstaller bytes'
    $attempt = Start-Process $check -ArgumentList "/S _?=$($c.Root)" -Wait -PassThru
    Require ($attempt.ExitCode -eq $Expected) "busy uninstall expected $Expected"
    Check-Installed $c $manifest
    Require (Test-Path $un) 'still removable'
    Record "$($c.Name) busy uninstall returned $Expected with installation intact"
}
function Uninstall($c) {
    $un = Join-Path $c.Root 'Uninstall.exe'
    $proc = Start-Process $un -ArgumentList '/S' -PassThru -Wait
    Require ($proc.ExitCode -eq 0) 'uninstaller exit'
    Until { !(Test-Path $c.Exe) -and !(Test-Path $un) -and !(Test-Path $c.Menu) -and
        !((Get-ItemProperty $c.Key).PSObject.Properties.Name -contains 'Owner') } 'uninstall'
    $key = Get-Item $c.Key
    Require ($key.ValueCount -eq 1 -and $key.GetValue('Unrelated') -eq 'keep') 'unrelated registry'
    Require ((Get-Content "$($c.Root)\unrelated.txt") -eq 'keep') 'unrelated file'
    foreach ($dll in $c.New.Runtime) {
        Require (!(Test-Path "$($c.Root)\$($dll.Name)")) 'runtime removed'
    }
    Check-Sentinels
    Record "$($c.Name) uninstalled, data and foreign entries preserved"
}
function Protect-File($Path) {
    $files[$Path] = Hash $Path
}
function Check-Sentinels {
    foreach ($c in $preview,$stable) {
        Require (!(Test-Path "$($c.Data)\runtime\downloads") -and
            !(Test-Path "$($c.Data)\runtime\*.active")) 'no runtime downloads or activation'
    }
    foreach ($file in $files.Keys) { Require ((Hash $file) -eq $files[$file]) 'file sentinel' }
    Require ((Get-Item "$uninstall\Flowy").GetValue('DisplayName') -ceq 'Legacy fixture') 'legacy uninstall'
    Require ((Get-Item $run).GetValue('Flowy') -eq 'fixture') 'legacy autorun'
    foreach ($name in 'flowy','flowystudio','flowystudio-preview') {
        Require ((Get-Item "HKCU:\Software\Classes\$name\shell\open\command").GetValue('') -ceq "fixture-$name") 'protocol'
    }
    Require (!(Test-Path "$legacy\wake.request") -and !(Test-Path "$legacy\wake")) 'no legacy wake'
}
try {
    Record 'Checking effective privileges and desktop'
    [void][IO.Directory]::CreateDirectory($env:TEMP)
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class WindowProbe {
  [DllImport("advapi32", SetLastError=true)] static extern bool OpenProcessToken(IntPtr p, int access, out IntPtr token);
  [DllImport("advapi32", SetLastError=true)] static extern bool GetTokenInformation(IntPtr h, int kind, out int value, int size, out int len);
  [DllImport("kernel32")] static extern bool CloseHandle(IntPtr h);
  [DllImport("user32")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32")] static extern bool GetClientRect(IntPtr h, out Rect rect);
  [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h, out int pid);
  struct Rect { public int left,top,right,bottom; }
  public static string Size;
  public static int Elevation(IntPtr p) {
    IntPtr h;
    if(!OpenProcessToken(p,8,out h)) return -1;
    try { int v,len; return GetTokenInformation(h,20,out v,4,out len) ? v : -1; }
    finally { CloseHandle(h); }
  }
  public static bool Visible(IntPtr h, int id) {
    int pid; Rect r;
    if(!IsWindowVisible(h) || GetWindowThreadProcessId(h,out pid)==0 || pid!=id ||
      !GetClientRect(h,out r) || r.right<300 || r.bottom<200) return false;
    Size = r.right+"x"+r.bottom;
    return true;
  }
}
"@
    Standard (Get-Process -Id $PID)
    $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    Require (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) 'administrator'
    Require ([Environment]::UserInteractive -and (Get-Process -Id $PID).SessionId -gt 0) 'interactive desktop'
    # Verify the inherited paths against Windows' registration for this SID.
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $profileRoot = Get-ItemPropertyValue "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\$sid" ProfileImagePath
    Require ($profileRoot -and (Test-Path $profileRoot -PathType Container) -and
        (Split-Path $profileRoot -Leaf) -eq [Environment]::UserName) 'registered user profile'
    Require ($env:USERPROFILE -eq $profileRoot) 'profile environment'
    $folders = @{}
    foreach ($kind in 'ApplicationData','LocalApplicationData','Programs','DesktopDirectory','Startup') {
        $folder = [Environment]::GetFolderPath($kind,'Create')
        $inside = $folder -and $folder.StartsWith("$profileRoot\",[StringComparison]::OrdinalIgnoreCase)
        $exists = $folder -and (Test-Path -LiteralPath $folder -PathType Container)
        Record "$kind path=[$folder] inProfile=$inside exists=$exists"
        Require ($inside -and $exists) "private shell directory $kind"
        $folders[$kind] = $folder
    }
    Require ($folders.ApplicationData -eq $env:APPDATA -and $folders.LocalApplicationData -eq $env:LOCALAPPDATA) 'own user profile'
    $programs = $folders.Programs
    $desktop = $folders.DesktopDirectory
    $startup = $folders.Startup
    Record "Standard user, private profile, interactive session $((Get-Process -Id $PID).SessionId)"
    if ($Probe) {
        "PASS $env:GITHUB_SHA" | Set-Content "$dir/result.txt"
        return
    }
    foreach ($v in Get-ChildItem Env:) {
        if ($v.Name -match '^(FLOWY_.*|SENTRY_DSN|GITHUB_TOKEN|GH_TOKEN)$') {
            [Environment]::SetEnvironmentVariable($v.Name,$null,'Process')
        }
    }
    # Reject all requests. Count only CONNECTs to package hosts, never store headers.
    $catalog = Get-Content "$env:GITHUB_WORKSPACE/flowy18_wip/crates/flowy-runtime/windows-x64.json" -Raw | ConvertFrom-Json
    $hosts = @($catalog.packages.urls | ForEach-Object { ([uri]$_).Host })
    Require ($hosts.Count -gt 0) 'runtime catalog'
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0)
    $listener.Start()
    $proxy = Start-ThreadJob -ArgumentList $listener,$hosts -ScriptBlock {
        param($Listener, $Hosts)
        $ErrorActionPreference = 'Stop'
        while ($true) {
            $conn = $Listener.AcceptTcpClient()
            try {
                $conn.ReceiveTimeout = 3000
                $reader = [IO.StreamReader]::new($conn.GetStream())
                $request = $reader.ReadLine()
                if ($request -match '^CONNECT ([^: ]+):\d+ ' -and $Matches[1] -in $Hosts) {
                    throw 'Unexpected component host request'
                }
            } finally { $conn.Dispose() }
        }
    }
    Until { $proxy.State -eq 'Running' } 'proxy started'
    $env:HTTP_PROXY = $env:HTTPS_PROXY = $env:ALL_PROXY = "http://127.0.0.1:$($listener.LocalEndpoint.Port)"
    $env:NO_PROXY = 'localhost,127.0.0.1'
    $shell = New-Object -ComObject WScript.Shell
    $files = @{}
    $uninstall = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall'
    $run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    $legacy = "$env:APPDATA\Flowy\Flowy\data"
    $preview = Channel Preview
    $stable = Channel Stable
    foreach ($root in $legacy,$preview.Data,$stable.Data) {
        Require (!(Test-Path $root)) 'clean profile'
    }
    [void](New-Item $legacy -ItemType Directory -Force)
    Set-Content "$legacy\sentinel.txt" ([guid]::NewGuid().ToString())
    Protect-File "$legacy\sentinel.txt"
    $legacyLock = [IO.File]::Open("$legacy\instance.lock",'CreateNew','ReadWrite','None')
    foreach ($name in 'flowy','flowystudio','flowystudio-preview') {
        $key = "HKCU:\Software\Classes\$name\shell\open\command"
        Require (!(Test-Path $key)) 'fresh protocol'
        [void](New-Item $key -Force -Value "fixture-$name")
        Set-Content "$startup\$name.cmd" 'rem foreign fixture'
        Protect-File "$startup\$name.cmd"
    }
    if (!(Test-Path $run)) { [void](New-Item $run -Force) }
    [void](New-ItemProperty $run -Name Flowy -Value fixture)
    [void](New-Item "$uninstall\Flowy" -Force)
    [void](New-ItemProperty "$uninstall\Flowy" -Name DisplayName -Value 'Legacy fixture')
    foreach ($path in "$programs\Flowy.lnk","$desktop\Flowy.lnk",$preview.Desktop,$stable.Desktop) {
        $link = $shell.CreateShortcut($path)
        $link.TargetPath = "$env:SystemRoot\System32\notepad.exe"
        $link.Save()
        Protect-File $path
    }
    Check-Sentinels
    $running = @{}
    foreach ($c in $preview,$stable) {
        Require (!(Test-Path $c.Root) -and !(Test-Path $c.Key)) 'clean installation'
        Install $c $c.Old
        Require (!(Test-Path $c.Data)) 'no data before first launch'
        $running[$c.Name] = Open-Studio $c
        Record "$($c.Name) created its own data directory"
        Set-Content "$($c.Data)\sentinel.txt" ([guid]::NewGuid().ToString())
        Protect-File "$($c.Data)\sentinel.txt"
        [void][IO.Directory]::CreateDirectory("$($c.Data)\wake")
        Install $c $c.New 32
        Require (!$running[$c.Name].HasExited) 'original still running'
    }
    Require ((Test-Locked $preview.Lock) -and (Test-Locked $stable.Lock)) 'coexistence'
    Record 'Both channels live with distinct instance locks'
    Start-Sleep -Seconds 10
    Check-Sentinels
    Record 'Idle with initialized workspaces and no component downloads on disk'
    foreach ($c in $preview,$stable) {
        $other = $c.Name -eq 'Preview' ? $stable : $preview
        $before = (Get-Item "$($c.Data)\wake").LastWriteTimeUtc
        $unchanged = (Get-Item "$($other.Data)\wake").LastWriteTimeUtc
        $second = Start-Process $c.Exe -PassThru
        Require ($second.WaitForExit(30000) -and $second.ExitCode -eq 0) 'repeat launch'
        Until { (Get-Item "$($c.Data)\wake").LastWriteTimeUtc -ne $before -and
            !(Get-ChildItem "$($c.Data)\wake" -Filter 'ping-*.req') } 'wake signal consumed'
        Require ((Get-Item "$($other.Data)\wake").LastWriteTimeUtc -eq $unchanged -and
            !$running[$c.Name].HasExited -and !$running[$other.Name].HasExited) 'wake only own channel'
        Check-Sentinels
        Record "$($c.Name) repeat launch only woke original instance"
    }
    foreach ($c in $preview,$stable) {
        $other = $c.Name -eq 'Preview' ? $stable : $preview
        $otherHash = Hash $other.Exe
        Close-Studio $c $running[$c.Name]
        $busy = [IO.File]::Open("$($c.Root)\$($c.Old.Runtime[0].Name)",'Open','Read','Read')
        try {
            Install $c $c.New 32
            Check-BusyUninstall $c $c.Old 32
        } finally { $busy.Dispose() }
        Install $c $c.New
        $p = Open-Studio $c -Shortcut
        Close-Studio $c $p
        $p = Open-Studio $c
        Close-Studio $c $p
        [void](New-ItemProperty $c.Key -Name Unrelated -Value keep)
        Set-Content "$($c.Root)\unrelated.txt" 'keep'
        $busy = [IO.File]::Open($c.Menu,'Open','Read','Read')
        try { Check-BusyUninstall $c $c.New 1603 } finally { $busy.Dispose() }
        Uninstall $c
        $p = Open-Studio $c -Portable
        Close-Studio $c $p
        Install $c $c.New
        $p = Open-Studio $c
        Close-Studio $c $p
        Require ((Hash $other.Exe) -eq $otherHash) 'sibling installation'
        Record "$($c.Name) upgrade, shortcut, direct start and reinstall verified"
    }
    foreach ($c in $preview,$stable) {
        Check-Installed $c $c.New
        Uninstall $c
    }
    $legacyLock.Dispose()
    Check-Sentinels
    Require ($proxy.State -eq 'Running' -and !$listener.Pending()) 'component network monitor'
    Record 'No connections to component hosts through the test proxy'
    Record 'All installation gates passed'
    $result = "PASS $env:GITHUB_SHA"
} catch {
    $message = $_.Exception.Message
    if ($message -notmatch '^(Check |Timeout |Exited )[\w .-]+$') { $message = $_.Exception.GetType().Name }
    Record "Failed $message at $([IO.Path]::GetFileName($_.InvocationInfo.ScriptName)) line $($_.InvocationInfo.ScriptLineNumber)"
    $result = 'FAIL'
} finally {
    if ($listener) { $listener.Stop() }
}
$result | Set-Content "$dir/result.txt"
