<#
.SYNOPSIS
    Manage an isolated SINGULARITY_HOME environment for wf-qa exploratory testing of the native desktop client.
.PARAMETER Action
    prepare : verify build freshness, clean prior worktree QA process, create temp home/workspace Git fixture, copy config.json, write state JSON.
    launch  : start singularity-desktop.exe in a background terminal, wait for [desktop-ready] in logs/singularity.log, then Wait-Process.
    status  : print current worktree QA state JSON and process liveness without modifying state.
    cleanup : terminate lingering desktop process, retry-delete temp dir (up to 12s), and remove state JSON.
.PARAMETER BuildProfile
    Binary directory selected at prepare time (debug by default).
.PARAMETER StateFile
    Optional path to the QA state JSON file (default: $env:TEMP\singularity-qa-state-<worktree-hash>.json).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('prepare', 'launch', 'status', 'cleanup')]
    [string]$Action,

    [string]$StateFile = '',

    [ValidateSet('debug', 'release-fast', 'release', 'dist')]
    [string]$BuildProfile = 'debug'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'rust-source.ps1')
$utf8NoBom = [System.Text.UTF8Encoding]::new($false)

function Get-WorktreeHash([string]$RootPath) {
    $normalized = [System.IO.Path]::GetFullPath($RootPath).TrimEnd('\', '/').Replace('\', '/').ToLowerInvariant()
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($normalized)
    $hashBytes = [System.Security.Cryptography.SHA256]::HashData($bytes)
    return ([System.BitConverter]::ToString($hashBytes).Replace('-', '').ToLowerInvariant()).Substring(0, 8)
}

$worktreeHash = Get-WorktreeHash $repoRoot
$defaultSessionName = "qa-$worktreeHash"
if (-not $StateFile) {
    $StateFile = Join-Path $env:TEMP "singularity-qa-state-$worktreeHash.json"
}

function Write-Utf8File([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText($Path, $Text, $utf8NoBom)
}

function Get-NewestFileUtc([string]$BaseDir, [scriptblock]$Filter = { $true }) {
    if (-not (Test-Path -LiteralPath $BaseDir -PathType Container)) { return $null }
    $newest = $null
    foreach ($f in Get-ChildItem -Path $BaseDir -Recurse -File) {
        if (-not (& $Filter $f)) { continue }
        if ($null -eq $newest -or $f.LastWriteTimeUtc -gt $newest.LastWriteTimeUtc) {
            $newest = $f
        }
    }
    return $newest
}

function Stop-QaDesktopProcess([object]$PidValue) {
    if ($null -eq $PidValue) { return }
    $pidInt = 0
    if (-not [int]::TryParse([string]$PidValue, [ref]$pidInt) -or $pidInt -le 0) { return }
    $p = Get-Process -Id $pidInt -ErrorAction SilentlyContinue
    if ($p -and $p.ProcessName -like 'singularity-desktop*') {
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        Wait-Process -Id $p.Id -Timeout 5 -ErrorAction SilentlyContinue
    }
}

function Remove-QaDirWithRetry([string]$DirPath) {
    if (-not $DirPath -or -not (Test-Path -LiteralPath $DirPath)) { return }
    for ($i = 0; $i -lt 60; $i++) {
        try {
            Remove-Item -LiteralPath $DirPath -Recurse -Force -ErrorAction Stop
            return
        } catch {
            if ($i -eq 59) { throw "Failed to remove QA temp dir '$DirPath': $_" }
            Start-Sleep -Milliseconds 200
        }
    }
}

function Invoke-Prepare {
    Push-Location $repoRoot
    try {
        $metaRaw = (& cargo metadata --no-deps --locked --format-version 1) -join "`n"
        if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed ($LASTEXITCODE)" }
        $targetDir = ($metaRaw | ConvertFrom-Json).target_directory
    } finally {
        Pop-Location
    }
    $exe = Join-Path $targetDir "$BuildProfile\singularity-desktop.exe"
    $build = 'cargo build -p desktop --bin singularity-desktop --locked'
    if ($BuildProfile -ne 'debug') { $build += " --profile $BuildProfile" }
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw "Desktop binary missing: $exe; run '$build' first."
    }
    $exeTimeUtc = (Get-Item -LiteralPath $exe).LastWriteTimeUtc
    $newestCrate = Get-NewestFileUtc (Join-Path $repoRoot 'crates') {
        param($f)
        $rel = $f.FullName.Replace('\', '/')
        if ($rel -match '/(tests|gen|examples)/' -or (Test-RustModuleTestFile $f.Name) -or $rel -match '/crates/app/src/main\.rs$') { return $false }
        $f.Extension -eq '.rs' -or $f.Name -eq 'Cargo.toml'
    }
    if ($null -ne $newestCrate -and $newestCrate.LastWriteTimeUtc -gt $exeTimeUtc) {
        throw "Desktop binary is stale ($exe is older than $($newestCrate.FullName)); run '$build' first."
    }

    if (Test-Path -LiteralPath $StateFile -PathType Leaf) {
        try {
            $prevState = [System.IO.File]::ReadAllText($StateFile, $utf8NoBom) | ConvertFrom-Json
            Stop-QaDesktopProcess $prevState.pid
            Remove-QaDirWithRetry ([string]$prevState.qaRoot)
        } catch {
            Write-Warning "Failed to clean previous QA state '$StateFile': $_"
        }
        Remove-Item -LiteralPath $StateFile -Force -ErrorAction SilentlyContinue
    }

    $srcConfig = $null
    if ($env:SINGULARITY_HOME) {
        $envConfig = Join-Path $env:SINGULARITY_HOME 'config.json'
        if (Test-Path -LiteralPath $envConfig -PathType Leaf) {
            $srcConfig = $envConfig
        }
    }
    if (-not $srcConfig) {
        $fallbackConfig = Join-Path $env:USERPROFILE '.singularity\config.json'
        if (Test-Path -LiteralPath $fallbackConfig -PathType Leaf) {
            $srcConfig = $fallbackConfig
        }
    }
    if (-not $srcConfig) {
        throw "User model config not found in `$env:SINGULARITY_HOME\config.json or $(Join-Path $env:USERPROFILE '.singularity\config.json')"
    }

    $id = [guid]::NewGuid().ToString('N').Substring(0, 8)
    $qaRoot = Join-Path $env:TEMP "singularity-qa-$worktreeHash-$id"
    $qaHome = Join-Path $qaRoot 'home'
    $qaWs = Join-Path $qaRoot 'workspace'
    [void][System.IO.Directory]::CreateDirectory($qaHome)
    [void][System.IO.Directory]::CreateDirectory($qaWs)

    Copy-Item -LiteralPath $srcConfig -Destination (Join-Path $qaHome 'config.json') -Force

    $sample = @'
export function clampPercent(value) {
  if (value < 0) return 0;
  if (value > 100) return 99;
  return value;
}
'@
    Write-Utf8File (Join-Path $qaWs 'math.js') ($sample + "`n")

    Push-Location $qaWs
    try {
        & git init -q
        if ($LASTEXITCODE -ne 0) { throw 'git init failed' }
        & git -c core.autocrlf=false add -A
        & git -c user.name='QA Tester' -c user.email='qa@example.invalid' commit -q -m 'init'
        if ($LASTEXITCODE -ne 0) { throw 'git commit failed' }
    } finally {
        Pop-Location
    }

    $state = [ordered]@{
        id          = $id
        sessionName = $defaultSessionName
        stateFile   = $StateFile
        exe         = $exe
        qaRoot      = $qaRoot
        qaHome      = $qaHome
        qaWs        = $qaWs
        pid         = $null
    }
    $json = $state | ConvertTo-Json -Depth 4
    Write-Utf8File $StateFile $json
    Write-Output $json
}

function Invoke-Launch {
    if (-not (Test-Path -LiteralPath $StateFile -PathType Leaf)) {
        throw "State file not found: $StateFile; run '-Action prepare' first."
    }
    $state = [System.IO.File]::ReadAllText($StateFile, $utf8NoBom) | ConvertFrom-Json
    $sessionName = if ($state.PSObject.Properties['sessionName'] -and $state.sessionName) { [string]$state.sessionName } else { $defaultSessionName }
    Stop-QaDesktopProcess $state.pid

    $env:SINGULARITY_HOME = [string]$state.qaHome
    # An inherited warn-only filter would hide the INFO readiness marker.
    $filter = if ($env:SINGULARITY_LOG) { $env:SINGULARITY_LOG } else { $env:RUST_LOG }
    if ($filter) { $env:SINGULARITY_LOG = "$filter,desktop::ui::events=info" }

    # Keep earlier launches for diagnosis, but only accept a marker from this launch.
    $logPath = Join-Path $state.qaHome 'logs\singularity.log'
    if (Test-Path -LiteralPath $logPath -PathType Leaf) {
        Move-Item -LiteralPath $logPath -Destination (Join-Path $state.qaRoot "previous-$([guid]::NewGuid()).log")
    }
    $proc = Start-Process -FilePath ([string]$state.exe) -PassThru
    $state.pid = $proc.Id
    Write-Utf8File $StateFile ($state | ConvertTo-Json -Depth 4)

    $deadline = (Get-Date).AddSeconds(20)
    $ready = $false
    $failReason = "Timed out waiting for [desktop-ready] in $logPath."
    while ((Get-Date) -lt $deadline) {
        if ($proc.HasExited) {
            $failReason = "singularity-desktop.exe exited early with code $($proc.ExitCode)."
            break
        }
        if ((Test-Path -LiteralPath $logPath -PathType Leaf) -and (Select-String -LiteralPath $logPath -SimpleMatch '[desktop-ready]' -Quiet)) {
            $ready = $true
            break
        }
        Start-Sleep -Milliseconds 150
    }
    if (-not $ready) {
        if (-not $proc.HasExited) {
            Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
            Wait-Process -Id $proc.Id -Timeout 5 -ErrorAction SilentlyContinue
        }
        throw $failReason
    }
    Write-Host "QA_READY sessionName=$sessionName pid=$($proc.Id) qaRoot=$($state.qaRoot)"
    Wait-Process -Id $proc.Id
}

function Invoke-Status {
    if (-not (Test-Path -LiteralPath $StateFile -PathType Leaf)) {
        $empty = [ordered]@{
            sessionName = $defaultSessionName
            stateFile   = $StateFile
            exists      = $false
            running     = $false
        }
        Write-Output ($empty | ConvertTo-Json -Depth 4)
        return
    }
    $state = [System.IO.File]::ReadAllText($StateFile, $utf8NoBom) | ConvertFrom-Json
    $sessionName = if ($state.PSObject.Properties['sessionName'] -and $state.sessionName) { [string]$state.sessionName } else { $defaultSessionName }
    $running = $false
    if ($null -ne $state.pid) {
        $p = Get-Process -Id ([int]$state.pid) -ErrorAction SilentlyContinue
        if ($p -and $p.ProcessName -like 'singularity-desktop*') { $running = $true }
    }
    $report = [ordered]@{
        sessionName = $sessionName
        stateFile   = $StateFile
        exists      = $true
        running     = $running
        exe         = $state.exe
        pid         = $state.pid
        qaRoot      = $state.qaRoot
        qaHome      = $state.qaHome
        qaWs        = $state.qaWs
    }
    Write-Output ($report | ConvertTo-Json -Depth 4)
}

function Invoke-Cleanup {
    if (-not (Test-Path -LiteralPath $StateFile -PathType Leaf)) {
        Write-Host "QA_CLEANED sessionName=$defaultSessionName state_exists=False (already clean)"
        return
    }
    $state = [System.IO.File]::ReadAllText($StateFile, $utf8NoBom) | ConvertFrom-Json
    $sessionName = if ($state.PSObject.Properties['sessionName'] -and $state.sessionName) { [string]$state.sessionName } else { $defaultSessionName }
    Stop-QaDesktopProcess $state.pid
    $qaRoot = [string]$state.qaRoot
    Remove-QaDirWithRetry $qaRoot
    Remove-Item -LiteralPath $StateFile -Force -ErrorAction SilentlyContinue
    Write-Host "QA_CLEANED sessionName=$sessionName qaRoot_exists=$(Test-Path -LiteralPath $qaRoot) state_exists=$(Test-Path -LiteralPath $StateFile)"
}

switch ($Action) {
    'prepare' { Invoke-Prepare }
    'launch'  { Invoke-Launch }
    'status'  { Invoke-Status }
    'cleanup' { Invoke-Cleanup }
}
