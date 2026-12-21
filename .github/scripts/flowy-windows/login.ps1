param([Parameter(Mandatory)][int]$AppId)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:HOST_KIND -ne 'github-hosted') { throw 'Runner only' }
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes,WindowsBase
$app = Get-Process -Id $AppId
$labels = Get-ChildItem "$env:GITHUB_WORKSPACE/flowy18_wip/crates/flowy-i18n/locales/*.json" |
    ForEach-Object { Get-Content $_.FullName -Encoding UTF8 -Raw | ConvertFrom-Json }
$limit = (Get-Date).AddSeconds(40)
do {
    $app.Refresh()
    if ($app.HasExited) { throw 'Studio exited before sign-in' }
    $window = [Windows.Automation.AutomationElement]::FromHandle($app.MainWindowHandle)
    if ($window.Current.ProcessId -ne $AppId) { throw 'Unexpected window' }
    $email = $send = $false
    $items = $window.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
    foreach ($item in $items) {
        try {
            if ($item.Current.IsOffscreen) { continue }
            $name = $item.Current.Name
            $id = $item.Current.AutomationId
            if ($name -in $labels.'login.email' -or $name -in $labels.'login.email_placeholder' -or $id -eq 'email') { $email = $true }
            # Send is disabled until the user types a valid address.
            if ($name -in $labels.'login.send_code' -or $id -eq 'sign-in') { $send = $true }
        } catch [Windows.Automation.ElementNotAvailableException] { continue }
    }
    if ($email -and $send) { exit 0 }
    Start-Sleep -Milliseconds 300
} while ((Get-Date) -lt $limit)
throw "Sign-in UI timeout email=$email code=$send"
