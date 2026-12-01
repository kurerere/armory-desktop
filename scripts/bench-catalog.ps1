param(
    [Parameter(Mandatory)][int]$ProcessId,
    [Parameter(Mandatory)][string]$ExpectedFile,
    [int]$Runs = 30,
    [long]$StartTicks = 0,
    [string]$FirstMirror
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$scope = [Windows.Automation.TreeScope]::Descendants
$uia = [Windows.Automation.AutomationElement]
$expected = Get-Content -Raw -LiteralPath $ExpectedFile | ConvertFrom-Json -AsHashtable
$process = Get-Process -Id $ProcessId
$timer = [Diagnostics.Stopwatch]
function Millis($start) { ($timer::GetTimestamp() - $start) * 1000 / $timer::Frequency }
while ($process.MainWindowHandle -eq [IntPtr]::Zero -or $process.MainWindowTitle -ne 'Armory Desktop') {
    if ($process.HasExited -or ($StartTicks -and (Millis $StartTicks) -gt 15000)) { throw 'No desktop window' }
    Start-Sleep -Milliseconds 10
    $process.Refresh()
}
$root = $uia::FromHandle($process.MainWindowHandle)
function Named($name) {
    $root.FindFirst($scope, [Windows.Automation.PropertyCondition]::new($uia::NameProperty, $name))
}
function Invoke-Button($el) {
    $el.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
}
$button = [Windows.Automation.PropertyCondition]::new($uia::ControlTypeProperty, [Windows.Automation.ControlType]::Button)
$actionName = '^(下载|安装) .+@.+$'
$noVersion = '暂无版本'
$unknownCapability = '安装能力未知'
$checkingCapability = '正在查询 '
$rowMarker = [Windows.Automation.OrCondition]::new([Windows.Automation.Condition[]]@(
    $button
    [Windows.Automation.PropertyCondition]::new($uia::ControlTypeProperty, [Windows.Automation.ControlType]::ProgressBar)
    [Windows.Automation.PropertyCondition]::new($uia::NameProperty, $noVersion)
    [Windows.Automation.PropertyCondition]::new($uia::NameProperty, $unknownCapability)
))
$cache = [Windows.Automation.CacheRequest]::new()
$cache.Add($uia::NameProperty)
$cache.Add($uia::IsOffscreenProperty)

function Get-Reference($mirror, $action) {
    if ($expected[$mirror].Contains('unpublished')) {
        throw 'The virtual-list benchmark requires ordered row markers with 暂无版本 inline, not the historical unpublished field.'
    }
    $rows = $expected[$mirror][$action]
    if ($rows -isnot [array] -or !$rows.Count -or ($rows | Where-Object { $_ -cne $noVersion -and $_ -notmatch $actionName })) {
        throw "Invalid reference rows: $mirror $action"
    }
    $rows
}

function Get-ListScroll($list) {
    $pattern = $null
    if ($list.TryGetCurrentPattern([Windows.Automation.ScrollPattern]::Pattern, [ref]$pattern)) { $pattern }
}

function Get-VisibleRows($list) {
    $cache.Push()
    try { $elements = $list.FindAll($scope, $rowMarker) } finally { $cache.Pop() }
    foreach ($element in $elements) {
        if ($element.Cached.IsOffscreen) { continue }
        $name = [string]$element.Cached.Name
        if ($name -match $actionName -or $name -ceq $noVersion -or $name -ceq $unknownCapability -or $name.StartsWith($checkingCapability)) {
            $name
        }
    }
}

function Test-Window([string[]]$actual, [string[]]$want, [int]$offset) {
    $count = [math]::Min($actual.Count, $want.Count - $offset)
    if ($count -le 0) { return $false }
    for ($i=0; $i -lt $count; $i++) {
        if ($actual[$i] -cne $want[$offset + $i]) { return $false }
    }
    return $true
}

function Write-Sample($mirror, $action, $check, $elapsed, $rows) {
    $buttons = @($rows | Where-Object { $_ -match $actionName }).Count
    [ordered]@{ mirror=$mirror; action=$action; ms=[math]::Round($elapsed); rows=$buttons; check=$check } | ConvertTo-Json -Compress
}

function Wait-Viewport($mirror, $action, $start) {
    $want = @(Get-Reference $mirror $action)
    do {
        $actual = @()
        try {
            $list = Named '制品列表'
            if ($list) {
                $scroll = Get-ListScroll $list
                $scrollable = $scroll -and $scroll.Current.VerticallyScrollable
                if (!$scrollable -or $scroll.Current.VerticalScrollPercent -eq 0) {
                    # Equal-height rows let ScrollPattern bound the number of complete rows in the first viewport.
                    $minimum = if ($scrollable) { [math]::Floor($want.Count * $scroll.Current.VerticalViewSize / 100) } else { $want.Count }
                    $actual = @(Get-VisibleRows $list)
                    if ($actual.Count -ge $minimum -and $actual.Count -le $want.Count -and (Test-Window $actual $want 0) -and ($actual -match $actionName)) {
                        return @{ list=$list; visible=$actual; ms=(Millis $start) }
                    }
                }
            }
        } catch [Windows.Automation.ElementNotAvailableException] {
            # The previous list can disappear while the mirror or search changes.
        }
        if ((Millis $start) -gt 25000) { throw "Incomplete ${mirror}/${action} top viewport: $($actual -join ', ')" }
        Start-Sleep -Milliseconds 12
    } while ($true)
}

function Move-NextViewport {
    if ([CatalogBenchmarkInput]::GetForegroundWindow() -ne $process.MainWindowHandle) {
        throw 'Keep the benchmark window in the foreground during page sampling.'
    }
    [CatalogBenchmarkInput]::keybd_event(0x22, 0, 1, [UIntPtr]::Zero)
    [CatalogBenchmarkInput]::keybd_event(0x22, 0, 3, [UIntPtr]::Zero)
}

function Wait-AppendedPage($mirror, $top) {
    $firstPage = @(Get-Reference $mirror mirror)
    $want = @(Get-Reference $mirror page)
    $distinctButtons = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($name in $want) {
        if ($name -match $actionName -and !$distinctButtons.Add($name)) { throw "Duplicate reference action: $name" }
    }
    if ($want.Count -le $firstPage.Count -or !(Test-Window $firstPage $want 0) -or !($want[$firstPage.Count..($want.Count - 1)] -match $actionName)) {
        throw "Expected $mirror page to start with mirror and add at least one new versioned row"
    }

    $scroll = Get-ListScroll $top.list
    if (!$scroll -or !$scroll.Current.VerticallyScrollable) { throw "制品列表 has no vertical UIA ScrollPattern: $mirror" }
    $covered = $top.visible.Count
    $top.list.SetFocus()
    $start = $timer::GetTimestamp()
    Move-NextViewport
    $lastMove = Millis $start
    do {
        $actual = @(Get-VisibleRows $top.list)
        # A unique action anchors the window. Identical 暂无版本 markers cannot advance coverage on their own.
        for ($i=0; $i -lt $actual.Count; $i++) {
            if ($actual[$i] -notmatch $actionName) { continue }
            $index = [Array]::IndexOf($want, $actual[$i])
            if ($index -lt 0) { continue }
            $offset = $index - $i
            if ($offset -ge 0 -and $offset -le $covered -and (Test-Window $actual $want $offset)) {
                $covered = [math]::Max($covered, [math]::Min($want.Count, $offset + $actual.Count))
                if ($covered -eq $want.Count) {
                    Write-Sample $mirror page merged-pages (Millis $start) $want
                    return
                }
            }
            break
        }
        if ((Millis $start) - $lastMove -ge 190) {
            Move-NextViewport
            $lastMove = Millis $start
        }
        if ((Millis $start) -gt 25000) { throw "Incomplete ${mirror}/page: verified $covered of $($want.Count) ordered rows; viewport=$($actual -join ', ')" }
        Start-Sleep -Milliseconds 12
    } while ($true)
}
$first = if ($FirstMirror) { $FirstMirror } else { $expected.Keys | Select-Object -First 1 }
$second = $expected.Keys | Where-Object { $_ -ne $first } | Select-Object -First 1
if ($Runs -gt 0) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class CatalogBenchmarkInput {
    [DllImport("user32.dll")]
    public static extern IntPtr GetForegroundWindow();

    [DllImport("user32.dll")]
    public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
}
'@
}
if ($StartTicks -or $Runs -gt 0) {
    $waitStart = $timer::GetTimestamp()
    while (!($filter = Named '仅显示可安装')) {
        if ((Millis $waitStart) -gt 15000) { throw 'Installability filter not found' }
        Start-Sleep -Milliseconds 10
    }
    $toggle = $filter.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
    if ($toggle.Current.ToggleState -eq [Windows.Automation.ToggleState]::On) { $toggle.Toggle() }
    $entry = Wait-Viewport $first entry $(if ($StartTicks) { $StartTicks } else { $timer::GetTimestamp() })
    if ($StartTicks) { Write-Sample $first entry viewport $entry.ms $entry.visible }
}
for ($i=0; $i -lt $Runs; $i++) {
    foreach ($mirror in @($second,$first)) {
        $tab = Named $mirror
        $selection = $tab.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern)
        $start = $timer::GetTimestamp()
        $selection.Select()
        $top = Wait-Viewport $mirror mirror $start
        Write-Sample $mirror mirror viewport $top.ms $top.visible
        Wait-AppendedPage $mirror $top
        foreach ($action in @('search','clear')) {
            $combo = $root.FindFirst($scope,[Windows.Automation.PropertyCondition]::new($uia::ControlTypeProperty,[Windows.Automation.ControlType]::ComboBox))
            $value = $combo.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
            $value.SetValue($(if ($action -eq 'search') {'sylixos'} else {''}))
            $search = Named '搜索'
            $start = $timer::GetTimestamp()
            Invoke-Button $search
            $top = Wait-Viewport $mirror $action $start
            Write-Sample $mirror $action viewport $top.ms $top.visible
        }
    }
}
