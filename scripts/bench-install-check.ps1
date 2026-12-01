param(
    [Parameter(Mandatory)][string]$Exe,
    [string]$ExpectedPlatform,
    [string]$ExpectedArch,
    [switch]$ExpectedInstalled,
    [string[]]$ExpectedDependencies = @(),
    [Parameter(Mandatory)][string]$Mirror,
    [Parameter(Mandatory)][string]$Device,
    [Parameter(Mandatory)][string]$Spec,
    [int]$Runs = 30,
    [string]$ExpectedFailure
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$tick = [Diagnostics.Stopwatch]
$uia = [Windows.Automation.AutomationElement]
$tree = [Windows.Automation.TreeScope]::Descendants
$profile = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
$previousProfile = $env:WEBVIEW2_USER_DATA_FOLDER
$proc = $null
function Wait-For($action) {
    $start = $tick::GetTimestamp()
    do {
        $value = & $action
        if ($value) { return $value }
        if ($proc.HasExited -or $tick::GetElapsedTime($start).TotalSeconds -gt 40) {
            if ($root) {
                $names = @($root.FindAll($tree,[Windows.Automation.Condition]::TrueCondition) | ForEach-Object { $_.Current.Name } | Where-Object { $_ -match '设备|FTP|Telnet|SSH|预检|版本|依赖|系统|安装条件|镜像请求' } | Select-Object -Unique -Last 18)
                throw "Desktop control timed out during $action : $($names -join ' | ')"
            }
            throw 'Desktop control timed out'
        }
        Start-Sleep -Milliseconds 15
    } while ($true)
}
function Named($name) {
    $root.FindFirst($tree,[Windows.Automation.PropertyCondition]::new($uia::NameProperty,$name))
}
function Activate($element) {
    $label = $element.Current.Name
    try { $element.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke() }
    catch { throw "Cannot activate $label : $($_.Exception.Message)" }
}
try {
    $env:WEBVIEW2_USER_DATA_FOLDER = $profile
    $proc = Start-Process -FilePath $Exe -PassThru
    $null = Wait-For { $proc.Refresh(); $proc.MainWindowHandle -ne [IntPtr]::Zero -and $proc.MainWindowTitle -eq 'Armory Desktop' }
    $root = $uia::FromHandle($proc.MainWindowHandle)
    $tab = Wait-For { Named $Mirror }
    $tab.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Select()
    $null = Wait-For { $b = Named '刷新'; if ($b -and $b.Current.IsEnabled) { $b } }
    if (!(Named "安装 $Spec")) {
        $field = Wait-For { $root.FindFirst($tree, [Windows.Automation.PropertyCondition]::new($uia::ControlTypeProperty, [Windows.Automation.ControlType]::ComboBox)) }
        $keyword = ($Spec -split '/')[-1] -replace '@[^@]+$',''
        $field.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue($keyword)
        Activate (Wait-For { Named '搜索' })
    }
    $open = Wait-For { $b = Named "安装 $Spec"; if ($b -and $b.Current.IsEnabled) { $b } }
    Activate $open
    $check = Wait-For { Named '检查安装' }
    if ($check.Current.IsEnabled) { throw 'Device was preselected' }
    $board = Wait-For {
        $boxes = $root.FindAll($tree,[Windows.Automation.PropertyCondition]::new($uia::ControlTypeProperty,[Windows.Automation.ControlType]::CheckBox))
        $boxes | Where-Object { $_.Current.Name -like "*$Device*" } | Select-Object -First 1
    }
    $board.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
    for ($i=0; $i -lt $Runs; $i++) {
        $t = $tick::GetTimestamp()
        if (!$ExpectedFailure -and (!$ExpectedPlatform -or !$ExpectedArch)) { throw 'Specify the expected device platform and architecture' }
        Activate (Wait-For { $b=Named '检查安装'; if ($b -and $b.Current.IsEnabled) { $b } })
        if ($i -gt 0) { $null=Wait-For { Named '正在检查安装条件' } }
        $result = Wait-For {
            if ($ExpectedFailure) { Named $ExpectedFailure }
            else {
                $status = if ($ExpectedInstalled) { '已装同版' } else { '预检通过' }
                Named "$status · $ExpectedPlatform / $ExpectedArch"
            }
        }
        $dependencyRows = @($root.FindAll($tree,[Windows.Automation.Condition]::TrueCondition) | ForEach-Object { $_.Current.Name } | Where-Object { $_ -like '依赖：*' } | Select-Object -Unique)
        if (!$ExpectedFailure -and ($dependencyRows -join '') -cne $(if ($ExpectedDependencies.Count) { "依赖：$($ExpectedDependencies -join '、')" } else { '' })) {
            throw 'Unexpected preflight dependencies'
        }
        [ordered]@{run=$i+1;uiMs=[int]($tick::GetElapsedTime($t).TotalMilliseconds);result=$result.Current.Name} | ConvertTo-Json -Compress
    }
    'PASS: native read-only preflight matched expected device result'
} finally {
    $env:WEBVIEW2_USER_DATA_FOLDER = $previousProfile
    if ($proc -and !$proc.HasExited) { $proc.Kill(); $proc.WaitForExit() }
    for ($i=0; $i -lt 20 -and (Test-Path -LiteralPath $profile); $i++) {
        Remove-Item -LiteralPath $profile -Recurse -Force -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $profile) { Start-Sleep -Milliseconds 150 }
    }
    if (Test-Path -LiteralPath $profile) { throw 'Cannot remove test WebView profile' }
}
