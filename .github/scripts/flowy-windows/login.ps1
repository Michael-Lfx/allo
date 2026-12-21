param([Parameter(Mandatory)][int]$AppId, [Parameter(Mandatory)][long]$WindowId)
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
    # Use the verified product HWND. Input-method overlay windows share its PID.
    $window = [Windows.Automation.AutomationElement]::FromHandle([IntPtr]$WindowId)
    if ($window.Current.ProcessId -ne $AppId) { throw 'Unexpected window' }
    $panel = $send = $diagnose = $false
    $items = $window.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
    foreach ($item in $items) {
        try {
            $node = $item.Current
            if ($node.IsOffscreen) { continue }
            # The editable field has no standalone UIA node. The login panel,
            # disabled send button and enabled diagnostics identify the email step.
            if ($node.Name -in $labels.'a11y.scroll_login_panel') { $panel = $true }
            if ($node.ControlType -ne [Windows.Automation.ControlType]::Button) { continue }
            if ($node.Name -in $labels.'login.send_code' -and !$node.IsEnabled) { $send = $true }
            if ($node.Name -in $labels.'login.diagnose' -and $node.IsEnabled) { $diagnose = $true }
        } catch [Windows.Automation.ElementNotAvailableException] { continue }
    }
    if ($panel -and $send -and $diagnose) { exit 0 }
    Start-Sleep -Milliseconds 300
} while ((Get-Date) -lt $limit)
throw "Sign-in UI timeout panel=$panel send=$send diagnose=$diagnose"
