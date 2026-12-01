param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$ExpectedFile,
    [int]$Runs = 30,
    [int]$InteractionRuns = 0
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$expected = Get-Content -Raw -LiteralPath $ExpectedFile | ConvertFrom-Json -AsHashtable
$config = Get-Content -Raw -LiteralPath (Join-Path $env:USERPROFILE '.armory/config.json') | ConvertFrom-Json -AsHashtable
$repos = $config.repo
$profile = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
$homeBefore = $env:USERPROFILE
$viewBefore = $env:WEBVIEW2_USER_DATA_FOLDER
function Remove-Profile($path) {
    for ($i=0; $i -lt 20 -and (Test-Path -LiteralPath $path); $i++) {
        Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $path) { Start-Sleep -Milliseconds 100 }
    }
    if (Test-Path -LiteralPath $path) { throw "Cannot remove temporary profile: $path" }
}
try {
    $null = New-Item -ItemType Directory -Path $profile
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    & icacls $profile /inheritance:r /grant:r "*${sid}:(OI)(CI)F" | Out-Null
    if ($LASTEXITCODE) { throw 'Cannot restrict temporary profile permissions' }
    $null = New-Item -ItemType Directory -Path (Join-Path $profile '.armory')
    $env:USERPROFILE = $profile
    foreach ($mirror in $expected.Keys) {
        if (!$repos.Contains($mirror)) { throw "Unknown mirror: $mirror" }
        $ordered = [ordered]@{}
        $ordered[$mirror] = $repos[$mirror]
        foreach ($alias in $repos.Keys) { $ordered[$alias] = $repos[$alias] }
        $config.repo = $ordered
        $config.repo_use = $mirror
        $config | ConvertTo-Json -Depth 64 -Compress | Set-Content -Encoding utf8NoBOM -LiteralPath (Join-Path $profile '.armory/config.json')
        for ($i=0; $i -lt $Runs; $i++) {
            $env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $profile ([guid]::NewGuid().ToString())
            $start = [Diagnostics.Stopwatch]::GetTimestamp()
            $proc = Start-Process -FilePath $Exe -PassThru
            try {
                $hot = if ($mirror -eq @($expected.Keys)[-1] -and $i -eq $Runs - 1) { $InteractionRuns } else { 0 }
                & "$PSScriptRoot/bench-catalog.ps1" -ProcessId $proc.Id -ExpectedFile $ExpectedFile -StartTicks $start -FirstMirror $mirror -Runs $hot
            } finally {
                if (!$proc.HasExited) { $proc.Kill(); $proc.WaitForExit() }
                Remove-Profile $env:WEBVIEW2_USER_DATA_FOLDER
            }
        }
    }
} finally {
    $env:USERPROFILE = $homeBefore
    $env:WEBVIEW2_USER_DATA_FOLDER = $viewBefore
    if (Test-Path -LiteralPath $profile) { Remove-Profile $profile }
}
