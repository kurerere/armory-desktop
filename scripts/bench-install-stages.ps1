param([Parameter(Mandatory)][string]$Exe, [ValidateSet('Empty','Account','Download','Redirect','Native','Lifecycle','Upgrade')][string]$Scenario = 'Empty', [string]$EvidenceDir)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$savedEnvironment = @{}
foreach ($name in 'USERPROFILE','HOME','WEBVIEW2_USER_DATA_FOLDER','ARMORY_FIXTURE_CLOCK','ARMORY_DOWNLOAD_FIXTURE','ARMORY_REDIRECT_FIXTURE','ARMORY_LIFECYCLE_FIXTURE','ARMORY_UPGRADE_FIXTURE') {
    $savedEnvironment[$name] = [Environment]::GetEnvironmentVariable($name)
}
$scratch = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
$null = New-Item -ItemType Directory -Path $scratch
$desktop = $null
$server = $null
$directories = [Collections.Generic.List[string]]::new()
try {
    $fixture = "$scratch/catalog-fixture.exe"
    if ($Scenario -ne 'Empty') {
        & rustc --edition 2021 "$PSScriptRoot/fixtures/catalog.rs" -o $fixture
        if ($LASTEXITCODE) { throw 'Fixture compilation failed' }
    }
    Copy-Item -LiteralPath $Exe -Destination "$scratch/desktop.exe"
    $env:USERPROFILE = $scratch
    $env:HOME = $scratch
    $env:WEBVIEW2_USER_DATA_FOLDER = "$scratch/webview"
    $env:ARMORY_FIXTURE_CLOCK = "$scratch/stage"
    $env:ARMORY_DOWNLOAD_FIXTURE = 'qa-' + [guid]::NewGuid().ToString('N')
    if ($Scenario -eq 'Redirect') {
        $env:ARMORY_REDIRECT_FIXTURE = "$scratch/storage-requests"
    } else {
        Remove-Item Env:ARMORY_REDIRECT_FIXTURE -ErrorAction SilentlyContinue
    }
    if ($Scenario -eq 'Upgrade') {
        $env:ARMORY_UPGRADE_FIXTURE = "$scratch/upgrade-requests"
    } else {
        Remove-Item Env:ARMORY_UPGRADE_FIXTURE -ErrorAction SilentlyContinue
    }
    if ($Scenario -eq 'Lifecycle') {
        $env:ARMORY_LIFECYCLE_FIXTURE = '1'
    } else {
        Remove-Item Env:ARMORY_LIFECYCLE_FIXTURE -ErrorAction SilentlyContinue
    }
    if ($Scenario -ne 'Empty') {
        $null = New-Item -ItemType Directory "$scratch/.armory"
        $server = Start-Process $fixture -RedirectStandardOutput "$scratch/port" -NoNewWindow -PassThru
    }
    $timer = [Diagnostics.Stopwatch]
    function Wait-Value($read) {
        $t = $timer::GetTimestamp()
        do {
            $v = & $read
            if ($v) { return $v }
            if ($timer::GetElapsedTime($t).TotalSeconds -gt 15) {
                if ($root -and $Scenario -ne 'Upgrade') {
                    $controls = $root.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
                    $names = @($controls | ForEach-Object { $_.Current.Name } | Where-Object { $_ } | Select-Object -Unique -First 60)
                    throw "Timeout: $read; fixture controls: $($names -join ' | ')"
                }
                throw "Timeout: $read"
            }
            Start-Sleep -Milliseconds 8
        } while ($true)
    }
    if ($Scenario -ne 'Empty') {
        $port = Wait-Value { if (Test-Path "$scratch/port") { Get-Content "$scratch/port" } }
        $board = @{url='remote://qa@127.0.0.1';platform='fixture';arch='fixture'}
        if ($Scenario -in 'Native','Lifecycle','Upgrade') {
            if ($env:ARMORY_QA_SSH_PASSWORD -notmatch '^[a-f0-9]{48}$' -or
                $env:ARMORY_QA_SSH_CHALLENGE -notmatch '^[a-f0-9]{32}$' -or
                [int]$env:ARMORY_QA_SSH_PORT -le 1024 -or
                !(Test-Path -LiteralPath "$env:ARMORY_QA_SSH_ROOT/opt/$env:ARMORY_QA_SSH_CHALLENGE")) { throw 'Requires isolated ssh-device.sh fixture' }
            $null = New-Item -ItemType Directory "$scratch/.ssh"
            Copy-Item -LiteralPath "$env:ARMORY_QA_SSH_ROOT/home/.ssh/known_hosts" -Destination "$scratch/.ssh/known_hosts"
            $pass=[Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($env:ARMORY_QA_SSH_PASSWORD))
            $board=@{url="remote://qa:$([uri]::EscapeDataString($pass))@127.0.0.1?sshPort=$env:ARMORY_QA_SSH_PORT";platform='Linux'}
        }
        $mirror = @{url="http://127.0.0.1:$port"}
        $config = @{repo_use='fixture';repo=@{fixture=$mirror};remote_use='fixture-board';remote=@{'fixture-board'=$board}}
        if ($Scenario -eq 'Redirect') {
            $mirror.token = 'fixture-download-token'
            $config.localRepoCachePath = ''
        }
        $config | ConvertTo-Json -Depth 4 | Set-Content "$scratch/.armory/config.json" -Encoding utf8NoBOM
    }
    function Start-FixtureWindow {
        $beforePath=$env:Path
        try {
            $env:Path = "$env:SystemRoot/system32;$env:SystemRoot"
            if (Get-Command armory -ErrorAction SilentlyContinue) { throw 'Test PATH exposes an Armory executable' }
            $script:desktop = Start-Process "$scratch/desktop.exe" -PassThru
        } finally { $env:Path = $beforePath }
        $script:root = Wait-Value {
            $desktop.Refresh()
            if ($desktop.MainWindowTitle -eq 'Armory Desktop') { [Windows.Automation.AutomationElement]::FromHandle($desktop.MainWindowHandle) }
        }
    }
    Start-FixtureWindow
    function Named($name) { $root.FindFirst([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty,$name)) }
    function Activate($el) {
        $pattern = $null
        if ($el.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern,[ref]$pattern)) {
            Write-Host "Invoke $($el.Current.ControlType.ProgrammaticName) $($el.Current.Name)"
            $pattern.Invoke(); return
        }
        if ($el.TryGetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern,[ref]$pattern)) {
            Write-Host "Expand $($el.Current.ControlType.ProgrammaticName) $($el.Current.Name)"
            $pattern.Expand(); return
        }
        throw "Cannot activate $($el.Current.Name): $($el.GetSupportedPatterns().ProgrammaticName -join ', ')"
    }
    function Save-Window($name) {
        if (!$EvidenceDir) { return }
        Start-Sleep -Milliseconds 250
        if (!('ArmoryQa.Capture' -as [type])) {
            Add-Type -AssemblyName System.Drawing
            Add-Type -Namespace ArmoryQa -Name Capture -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("user32.dll")] public static extern bool PrintWindow(System.IntPtr window, System.IntPtr dc, uint flags);
'@
        }
        $bounds=$root.Current.BoundingRectangle
        $image=[Drawing.Bitmap]::new([int]$bounds.Width,[int]$bounds.Height)
        try {
            $graphics=[Drawing.Graphics]::FromImage($image)
            try {
                $dc=$graphics.GetHdc()
                try {
                    if (![ArmoryQa.Capture]::PrintWindow($desktop.MainWindowHandle,$dc,2)) { throw 'Fixture screenshot failed' }
                } finally { $graphics.ReleaseHdc($dc) }
            } finally { $graphics.Dispose() }
            $image.Save((Join-Path $EvidenceDir "$name.png"),[Drawing.Imaging.ImageFormat]::Png)
        } finally { $image.Dispose() }
    }
    if ($Scenario -eq 'Empty') {
        $null=Wait-Value { Named 'default' }
        if (Test-Path "$scratch/.armory/config.json") { throw 'Browsing defaults unexpectedly wrote a config file' }
        Activate (Wait-Value { Named '设置' })
        $entry=Wait-Value { $root.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ControlTypeProperty,[Windows.Automation.ControlType]::Edit)) | Where-Object { $_.Current.Name -eq '本地缓存路径' } | Select-Object -First 1 }
        $null=Wait-Value { Named '应用更新' }
        $null=Wait-Value { Named '检查更新' }
        $entry.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue("$scratch/cache")
        Activate (Wait-Value { Named '保存路径' })
        $null=Wait-Value { Named '已保存设置' }
        $saved=Get-Content -Raw -LiteralPath "$scratch/.armory/config.json" | ConvertFrom-Json
        if ($saved.localRepoCachePath -cne "$scratch/cache" -or $saved.repo_use -cne 'default' -or !$saved.repo.default) { throw 'Incorrect persisted native settings' }
        Save-Window settings
        'PASS: empty HOME, no sidecar or PATH Armory, default mirror and persistent native settings'
        return
    }
    if ($Scenario -in 'Download','Redirect') {
        $download = "下载 @qa/$($env:ARMORY_DOWNLOAD_FIXTURE)@1.0.0"
        function Show-AllPackages {
            $filter = Wait-Value { Named '仅显示可安装' }
            $null = Wait-Value { Named '安装 @qa/stage@1.0.0' }
            if (Named $download) { throw 'A download-only package is visible by default' }
            $pattern = $null
            if ($filter.TryGetCurrentPattern([Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
                if ($pattern.Current.ToggleState -ne [Windows.Automation.ToggleState]::On) { throw 'Installability filter is off by default' }
                $pattern.Toggle()
            } else {
                Activate $filter
            }
        }
        Show-AllPackages
        Activate (Wait-Value { Named $download })
        if ($Scenario -eq 'Redirect') {
            $cancel = Wait-Value { Named '取消取件' }
            if ((Test-Path $env:ARMORY_REDIRECT_FIXTURE) -or !(Named '允许明文 HTTP 取件？')) { throw 'Missing prompt or storage contacted before confirmation' }
            Save-Window redirect
            Activate $cancel
            $null = Wait-Value { Named '已取消 HTTP 取件' }
            if (Test-Path $env:ARMORY_REDIRECT_FIXTURE) { throw 'Storage contacted after cancellation' }
            Activate (Wait-Value { $button = Named $download; if ($button -and $button.Current.IsEnabled) { $button } })
            $allow = Wait-Value { Named '仅允许本次' }
            if (Test-Path $env:ARMORY_REDIRECT_FIXTURE) { throw 'Storage contacted before the second decision' }
            Activate $allow
        }
        function Wait-VerifiedDownload($previous) {
            $notice = Wait-Value {
                $root.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition) |
                    Where-Object { $_.Current.ControlType -eq [Windows.Automation.ControlType]::StatusBar -or $_.Current.Name.StartsWith('已下载至 ') } | ForEach-Object {
                        if ($_.Current.Name) { $_.Current.Name }
                        else { $_.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition) | ForEach-Object { $_.Current.Name } }
                    } | Where-Object { $_ -and $_ -ne $previous -and ($Scenario -ne 'Redirect' -or $_.StartsWith('已下载至 ')) } | Select-Object -First 1
            }
            if (!$notice.StartsWith('已下载至 ')) { throw "Download status: $notice" }
            $output = $notice.Substring('已下载至 '.Length)
            if ((Split-Path -Leaf $output) -notlike "armory-$($env:ARMORY_DOWNLOAD_FIXTURE)-*") { throw 'Unexpected download directory' }
            $directories.Add($output)
            $manifest = Get-Content -Raw -LiteralPath "$output/armory.json" | ConvertFrom-Json
            if ($manifest.name -cne "@qa/$env:ARMORY_DOWNLOAD_FIXTURE" -or $manifest.version -cne '1.0.0') { throw 'Unexpected downloaded manifest' }
            if ([IO.File]::ReadAllText("$output/native.txt") -cne 'native-fixture') { throw 'Incorrect downloaded content' }
            $checksum = Get-Content -Raw -LiteralPath "$output/checksum.json" | ConvertFrom-Json
            if ($checksum.files[0].checksum -cne 'sha256:3e4bbea917c3bae108e167b7e11d8b838753583b9148707091bcb1aee4a54331') { throw 'Incorrect downloaded checksum' }
            if ((Get-FileHash -LiteralPath "$output/native.txt").Hash.ToLowerInvariant() -cne $checksum.files[0].checksum.Substring(7)) { throw 'Downloaded file failed SHA-256 check' }
            $notice
        }
        $firstDownload = Wait-VerifiedDownload
        if ($Scenario -eq 'Redirect') {
            $requests = @(Get-Content -LiteralPath $env:ARMORY_REDIRECT_FIXTURE)
            if ($requests.Count -ne 1 -or $requests[0] -cne 'clean') { throw 'Expected one storage request with no mirror credential' }

            Activate (Wait-Value { $button = Named $download; if ($button -and $button.Current.IsEnabled) { $button } })
            $remember = Wait-Value { Named '允许并记住' }
            if (@(Get-Content -LiteralPath $env:ARMORY_REDIRECT_FIXTURE).Count -ne 1) { throw 'One-time approval was reused' }
            Activate $remember
            $null = Wait-VerifiedDownload $firstDownload
            if (!$desktop.CloseMainWindow() -or !$desktop.WaitForExit(10000)) { throw 'The fixture desktop did not close normally' }
            Start-FixtureWindow
            Show-AllPackages
            Activate (Wait-Value { Named $download })
            $null = Wait-VerifiedDownload

            Activate (Wait-Value { Named '设置' })
            $revoke = Wait-Value {
                $root.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition) |
                    Where-Object { $_.Current.Name.StartsWith('撤销授权') -and $_.Current.IsEnabled } | Select-Object -First 1
            }
            Save-Window redirect-settings
            Activate $revoke
            $null = Wait-Value { if (!(Named 'HTTP 取件授权')) { $true } }
            Activate (Wait-Value { Named '制品仓库' })
            Activate (Wait-Value { Named $download })
            $cancelAgain = Wait-Value { Named '取消取件' }
            $requests = @(Get-Content -LiteralPath $env:ARMORY_REDIRECT_FIXTURE)
            if ($requests.Count -ne 3 -or @($requests | Where-Object { $_ -cne 'clean' }).Count) { throw 'Expected three credential-free requests, none after revocation' }
            Activate $cancelAgain
            $null = Wait-Value { Named '已取消 HTTP 取件' }
            'PASS: one-time confirmation, remembered approval across restart, revocation and credential isolation'
        }
        'PASS: native download button produced verified file, manifest and checksum'
        return
    }
    if ($Scenario -eq 'Account') {
        Activate (Wait-Value { Named '镜像配置' })
        Activate (Wait-Value { Named '登录镜像源 fixture' })
        function Entry($name) {
            $root.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.PropertyCondition]::new(
                [Windows.Automation.AutomationElement]::ControlTypeProperty,[Windows.Automation.ControlType]::Edit)) |
                Where-Object { $_.Current.Name -eq $name } | Select-Object -First 1
        }
        (Wait-Value { Entry '用户名' }).GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue('fixture-user')
        (Wait-Value { Entry '密码' }).GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue('fixture-password')
        Activate (Wait-Value { $b=Named '登录'; if ($b -and $b.Current.IsEnabled) { $b } })
        $null = Wait-Value { Named 'fixture-verified' }
        Activate (Wait-Value { Named '管理镜像源账号 fixture' })
        Activate (Wait-Value { Named '退出登录' })
        $null = Wait-Value { if (!(Named '关闭') -and !(Named '退出登录')) { Named '登录镜像源 fixture' } }
        'PASS: native login, ticket exchange, gateway identity and local logout'
        return
    }
    function Assert-StageRegistration($path) {
        $receipt = Get-Content -Raw -LiteralPath $path | ConvertFrom-Json
        if ($receipt.namespace -cne 'qa' -or $receipt.name -cne 'stage' -or $receipt.version -cne '1.0.0') { throw 'Incorrect installed package identity' }
        if ('repositoryUrl' -in $receipt.PSObject.Properties.Name) { throw 'Registration contains a Desktop-only repository URL' }
        if (@($receipt.files).Count -ne 1 -or $receipt.files[0] -cne '/opt/armory-qa/tool') { throw 'Incorrect installed file inventory' }
        if ($receipt.scripts.uninst -cne '/var/lib/amr/@qa/stage@1.0.0/uninst.sh') { throw 'Incorrect uninstall script registration' }
    }
    function Open-StageInstall {
        $null = Wait-Value {
            $board = Named 'fixture-board'
            if ($board) { return $board }
            $trigger = Named '安装 @qa/stage@1.0.0'
            if ($trigger -and $trigger.Current.IsEnabled) { Activate $trigger }
            Start-Sleep -Milliseconds 250
        }
        (Wait-Value { Named 'fixture-board' }).GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
    }
    function Close-InstallResult {
        $null = Wait-Value { Named '安装结果' }
        if ((Named '开始安装 (1)') -or (Named '检查安装')) { throw 'Install actions remain available after the batch ended' }
        Activate (Wait-Value { Named '关闭' })
        $null = Wait-Value {
            $trigger = Named '安装 @qa/stage@1.0.0'
            $trigger -and $trigger.Current.HasKeyboardFocus -and !(Named '关闭安装窗口')
        }
    }
    Open-StageInstall
    if ($Scenario -eq 'Upgrade') {
        $registry = "$env:ARMORY_QA_SSH_ROOT/var/lib/amr/@qa"
        $payloadDir = "$env:ARMORY_QA_SSH_ROOT/opt/armory-qa"
        $tool = "$payloadDir/tool"
        $consumer = "$registry/consumer@2.0.0/amr.json"
        $consumerHash = (Get-FileHash -LiteralPath $consumer).Hash
        function Device-State {
            Get-ChildItem -LiteralPath "$env:ARMORY_QA_SSH_ROOT/var/lib/amr",$payloadDir -Recurse -Force |
                Sort-Object FullName | ForEach-Object {
                    $hash = if (!$_.PSIsContainer) { (Get-FileHash -LiteralPath $_.FullName).Hash }
                    '{0}|{1}|{2}' -f $_.FullName,$_.LastWriteTimeUtc.Ticks,$hash
                }
        }
        $initial = @(Device-State)
        if (!(Test-Path -LiteralPath "$registry/stage@0.9.0/amr.json") -or [IO.File]::ReadAllText($tool) -cne 'old-stage-content') { throw 'Missing seeded upgrade fixture' }
        function Assert-NoUpgradeWrites {
            $events = @(Get-Content -LiteralPath $env:ARMORY_UPGRADE_FIXTURE)
            if ('old-dependents' -notin $events -or @($events | Where-Object { $_ -cne 'old-dependents' }).Count) { throw 'Expected only old-version dependents requests, no release lookup or payload' }
            if ((Test-Path -LiteralPath $env:ARMORY_FIXTURE_CLOCK) -or (Compare-Object $initial @(Device-State))) { throw 'Upgrade changed the device or downloaded before confirmation' }
        }
        function Assert-UpgradePrompt {
            $null = Wait-Value { Named '升级已安装的软件包？' }
            $null = Wait-Value { Named '@qa/consumer@2.0.0' }
            $unexpected = $root.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition) |
                Where-Object { $_.Current.Name -like '*@qa/consumer@2.1.0*' }
            if ($unexpected) { throw 'Upgrade listed a dependent version not installed on the device' }
            Assert-NoUpgradeWrites
        }
        Activate (Wait-Value { $b=Named '开始安装 (1)'; if ($b -and $b.Current.IsEnabled) { $b } })
        Assert-UpgradePrompt
        Save-Window upgrade-dependents
        Activate (Wait-Value { Named '取消安装' })
        Close-InstallResult
        Assert-NoUpgradeWrites
        Activate (Wait-Value { Named '设备配置' })
        Activate (Wait-Value { Named 'fixture-board 已安装软件包' })
        $upgradeRow = '升级 @qa/stage@0.9.0 至 v1.0.0'
        Activate (Wait-Value { Named $upgradeRow })
        Activate (Wait-Value { Named '取消' })
        Assert-NoUpgradeWrites
        Activate (Wait-Value { Named $upgradeRow })
        Activate (Wait-Value { Named '开始升级' })
        Assert-UpgradePrompt
        Activate (Wait-Value { Named '确认升级' })
        $null = Wait-Value { Named '@qa/stage@1.0.0 已是最新版' }
        Assert-StageRegistration "$registry/stage@1.0.0/amr.json"
        $events = @(Get-Content -LiteralPath $env:ARMORY_UPGRADE_FIXTURE)
        if ('unexpected-old-request' -in $events -or 'payload' -notin $events -or !(Test-Path -LiteralPath $env:ARMORY_FIXTURE_CLOCK)) { throw 'Incorrect upgrade requests' }
        if (Test-Path -LiteralPath "$registry/stage@0.9.0") { throw 'Upgrade left the old registration active' }
        if ((Get-FileHash -LiteralPath $consumer).Hash -cne $consumerHash) { throw 'Upgrade changed the installed dependent' }
        if ([IO.File]::ReadAllText($tool) -cne 'native-fixture') { throw 'Upgrade did not publish the new file' }
        Save-Window upgraded
        'PASS: old-version dependents only, installed-version intersection, cancel without fetch or device changes, confirmed upgrade published'
        return
    }
    if ($Scenario -in 'Native','Lifecycle') {
        $trace="$env:ARMORY_QA_SSH_ROOT/opt/armory-qa/lifecycle"
        $record="$env:ARMORY_QA_SSH_ROOT/var/lib/amr/@qa/stage@1.0.0/amr.json"
        $tool="$env:ARMORY_QA_SSH_ROOT/opt/armory-qa/tool"
        if ($Scenario -eq 'Native') {
            $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($tool))
            [IO.File]::WriteAllText($tool, 'existing-unregistered-file')
        }
        $watch=[Diagnostics.Stopwatch]::StartNew()
        Activate (Wait-Value { $b=Named '开始安装 (1)'; if ($b -and $b.Current.IsEnabled) { $b } })
        $null=Wait-Value { if ((Test-Path $env:ARMORY_FIXTURE_CLOCK) -and (Named '[2/4] 正在下载制品')) { $true } }
        $downloadMs=$watch.ElapsedMilliseconds
        if ($Scenario -eq 'Native') {
            $cancel = Wait-Value { Named '取消安装' }
            $null = Wait-Value { Named '/opt/armory-qa/tool' }
            Save-Window overwrite
            Activate $cancel
            Close-InstallResult
            if ([IO.File]::ReadAllText($tool) -cne 'existing-unregistered-file' -or (Test-Path -LiteralPath $record)) { throw 'Declined overwrite modified device' }
            Open-StageInstall
            Activate (Named '开始安装 (1)')
            Activate (Wait-Value { Named '仅本次覆盖' })
        }
        $null=Wait-Value { Named '已安装' }
        $terminalMs=$watch.ElapsedMilliseconds
        Save-Window installed
        Assert-StageRegistration $record
        if ([IO.File]::ReadAllText($tool) -cne 'native-fixture') { throw 'Incorrect installed file contents' }
        if ($Scenario -eq 'Lifecycle' -and [IO.File]::ReadAllText($trace) -cne "preinst`npostinst`n") { throw 'Incorrect installation hook order' }
        $fetchTime=(Get-Item -LiteralPath $env:ARMORY_FIXTURE_CLOCK).LastWriteTimeUtc
        if ($Scenario -eq 'Native') { [IO.File]::WriteAllText($tool, 'modified-on-device') }
        Close-InstallResult
        Open-StageInstall
        Activate (Wait-Value { $b=Named '开始安装 (1)'; if ($b -and $b.Current.IsEnabled) { $b } })
        $null=Wait-Value { Named '同版已跳过' }
        if ((Get-Item -LiteralPath $env:ARMORY_FIXTURE_CLOCK).LastWriteTimeUtc -ne $fetchTime) { throw 'Same-version install fetched a second payload' }
        if ($Scenario -eq 'Native') {
            if ([IO.File]::ReadAllText($tool) -cne 'modified-on-device') { throw 'Default same-version install changed the device file' }
            Close-InstallResult
            Open-StageInstall
            $overwrite = (Wait-Value { Named '覆盖安装同版本' }).GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern)
            if ($overwrite.Current.ToggleState -ne [Windows.Automation.ToggleState]::Off) { throw 'Same-version overwrite was enabled by default' }
            $overwrite.Toggle()
            Save-Window reinstall
            Activate (Wait-Value { $b=Named '开始安装 (1)'; if ($b -and $b.Current.IsEnabled) { $b } })
            $null=Wait-Value { Named '已安装' }
            if ([IO.File]::ReadAllText($tool) -cne 'native-fixture' -or
                (Get-Content -LiteralPath $record -Raw | ConvertFrom-Json).version -cne '1.0.0') { throw 'Same-version overwrite did not restore the package file and retain its version' }
        }
        Activate (Wait-Value { Named '关闭安装窗口' })
        $null=Wait-Value {
            $trigger=Named '安装 @qa/stage@1.0.0'
            $trigger -and $trigger.Current.HasKeyboardFocus -and !(Named '关闭安装窗口')
        }
        if (!$desktop.CloseMainWindow() -or !$desktop.WaitForExit(10000)) { throw 'The fixture desktop did not close normally' }
        Start-FixtureWindow
        Activate (Wait-Value { Named '设备配置' })
        Activate (Wait-Value { Named '清理设备缓存 fixture-board' })
        $null=Wait-Value { Named '已清理设备 fixture-board 平台缓存' }
        $cleared=Get-Content -LiteralPath "$scratch/.armory/config.json" -Raw | ConvertFrom-Json
        if ($cleared.remote.'fixture-board'.platform) { throw 'Device platform cache remained after clearing' }
        Activate (Wait-Value { Named 'fixture-board 已安装软件包' })
        if ($Scenario -eq 'Native') { [IO.File]::WriteAllText($tool, 'edited-before-uninstall') }
        Activate (Wait-Value { Named '从 fixture-board 卸载 @qa/stage@1.0.0' })
        Activate (Wait-Value { Named '确认卸载' })
        $null=Wait-Value { Named '暂无已安装软件包' }
        Save-Window uninstalled
        $after=Get-Content -LiteralPath "$scratch/.armory/config.json" -Raw | ConvertFrom-Json
        if ($after.remote.'fixture-board'.platform -cne 'Linux') { throw 'Device platform was not rediscovered after clearing' }
        if ((Test-Path -LiteralPath $tool) -or (Test-Path -LiteralPath $record)) { throw 'Uninstall left active file or registration' }
        if ($Scenario -eq 'Lifecycle') {
            if ([IO.File]::ReadAllText($trace) -cne "preinst`npostinst`nprerm`npostrm`n") { throw 'Incorrect lifecycle hook order' }
            'PASS: desktop ran exact-version install and uninstall hooks in order and removed the payload and registration'
            return
        }
        "PASS: desktop native Linux install, same-version skip and overwrite, uninstall removes the modified file and exact registration; actual fetch phase ${downloadMs}ms, installed receipt ${terminalMs}ms"
        return
    }
} finally {
    foreach ($p in @($desktop,$server)) { if ($p -and !$p.HasExited) { $p.Kill(); $p.WaitForExit() } }
    foreach ($name in $savedEnvironment.Keys) {
        if ($null -eq $savedEnvironment[$name]) {
            Remove-Item -LiteralPath "Env:$name" -ErrorAction SilentlyContinue
        } else {
            [Environment]::SetEnvironmentVariable($name, $savedEnvironment[$name])
        }
    }
    for ($i=0;$i -lt 20 -and (Test-Path $scratch);$i++) {
        Remove-Item -LiteralPath $scratch -Recurse -Force -ErrorAction SilentlyContinue
        if (Test-Path $scratch) { Start-Sleep -Milliseconds 150 }
    }
    if (Test-Path $scratch) { throw 'Cannot remove fixture directory' }
    foreach ($output in $directories) {
        if (!(Test-Path -LiteralPath $output)) { continue }
        foreach ($file in 'armory.json','native.txt','checksum.json') {
            $path = Join-Path $output $file
            if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path }
        }
        [IO.Directory]::Delete($output)
    }
}
