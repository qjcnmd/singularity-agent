<#
.SYNOPSIS
    Manage an isolated SINGULARITY_HOME + WebView2 CDP environment for wf-qa exploratory testing.
.PARAMETER Action
    prepare : verify build freshness, clean prior worktree QA process, create temp home/workspace Git fixture, copy config.json, pick free CDP port, write state JSON.
    launch  : start singularity-desktop.exe (run with IsDaemon: true), retry CDP port bind up to 2 times on TOCTOU failure, wait for CDP ready, then Wait-Process.
    status  : print current worktree QA state JSON and process liveness without modifying state.
    cleanup : terminate lingering desktop process, retry-delete temp dir (up to 12s), and remove state JSON.
.PARAMETER StateFile
    Optional path to the QA state JSON file (default: $env:TEMP\singularity-qa-state-<worktree-hash>.json).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('prepare', 'launch', 'status', 'cleanup')]
    [string]$Action,

    [string]$StateFile = ''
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

function Get-FreeTcpPort {
    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $listener.Start()
    try {
        return ([System.Net.IPEndPoint]$listener.LocalEndpoint).Port
    } finally {
        $listener.Stop()
    }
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
    $distIndex = Join-Path $repoRoot 'apps/desktop/dist/index.html'
    if (-not (Test-Path -LiteralPath $distIndex -PathType Leaf)) {
        throw "apps/desktop/dist/index.html is missing; run 'npm --prefix apps/desktop run build' first."
    }
    $distTimeUtc = (Get-Item -LiteralPath $distIndex).LastWriteTimeUtc
    $newestFrontend = Get-NewestFileUtc (Join-Path $repoRoot 'apps/desktop/src')
    if ($null -ne $newestFrontend -and $newestFrontend.LastWriteTimeUtc -gt $distTimeUtc) {
        throw "apps/desktop/dist/index.html is stale (older than $($newestFrontend.FullName)); run 'npm --prefix apps/desktop run build' first."
    }

    Push-Location $repoRoot
    try {
        $metaRaw = (& cargo metadata --no-deps --locked --format-version 1) -join "`n"
        if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed ($LASTEXITCODE)" }
        $targetDir = ($metaRaw | ConvertFrom-Json).target_directory
    } finally {
        Pop-Location
    }
    $exe = Join-Path $targetDir 'debug\singularity-desktop.exe'
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw "Desktop debug binary missing: $exe; run 'cargo build -p app --bin singularity-desktop --locked' first."
    }
    $exeTimeUtc = (Get-Item -LiteralPath $exe).LastWriteTimeUtc
    $newestCrate = Get-NewestFileUtc (Join-Path $repoRoot 'crates') {
        param($f)
        $rel = $f.FullName.Replace('\', '/')
        if ($rel -match '/(tests|gen|examples)/' -or (Test-RustModuleTestFile $f.Name) -or $rel -match '/crates/app/src/main\.rs$') { return $false }
        $f.Extension -eq '.rs' -or $f.Name -in @('Cargo.toml', 'tauri.conf.json')
    }
    if ($null -ne $newestCrate -and $newestCrate.LastWriteTimeUtc -gt $exeTimeUtc) {
        throw "Desktop debug binary is stale ($exe is older than $($newestCrate.FullName)); run 'cargo build -p app --bin singularity-desktop --locked' first."
    }
    if ($distTimeUtc -gt $exeTimeUtc) {
        throw "Desktop debug binary is stale ($exe is older than $distIndex); run 'cargo build -p app --bin singularity-desktop --locked' first."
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
        port        = Get-FreeTcpPort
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

    $maxAttempts = 3
    $proc = $null
    for ($attempt = 1; $attempt -le $maxAttempts; $attempt++) {
        if ($attempt -gt 1) {
            $state.port = Get-FreeTcpPort
        }
        $env:SINGULARITY_HOME = [string]$state.qaHome
        $env:SINGULARITY_CDP_PORT = [string]$state.port

        $proc = Start-Process -FilePath ([string]$state.exe) -PassThru
        $state.pid = $proc.Id
        Write-Utf8File $StateFile ($state | ConvertTo-Json -Depth 4)

        $cdpUrl = "http://127.0.0.1:$($state.port)/json/list"
        $deadline = (Get-Date).AddSeconds(30)
        $ready = $false
        $failReason = "Timed out waiting for WebView2 CDP at $cdpUrl."
        while ((Get-Date) -lt $deadline) {
            if ($proc.HasExited) {
                $failReason = "singularity-desktop.exe exited early with code $($proc.ExitCode)."
                break
            }
            try {
                $resp = Invoke-RestMethod -Uri $cdpUrl -TimeoutSec 2
                if (@($resp) | Where-Object { $_.url -like 'https://tauri.localhost/*' }) {
                    $ready = $true
                    break
                }
            } catch {
                # WebView2 CDP not listening yet
            }
            Start-Sleep -Milliseconds 250
        }
        if ($ready) {
            Write-Host "QA_READY sessionName=$sessionName port=$($state.port) pid=$($proc.Id) qaRoot=$($state.qaRoot)"
            Wait-Process -Id $proc.Id
            return
        }
        if (-not $proc.HasExited) {
            Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
            Wait-Process -Id $proc.Id -Timeout 5 -ErrorAction SilentlyContinue
        }
        if ($attempt -lt $maxAttempts) {
            Write-Warning "Desktop CDP launch attempt $attempt/$maxAttempts failed on port $($state.port) ($failReason); retrying with a fresh port..."
        } else {
            throw $failReason
        }
    }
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
        port        = $state.port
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

    Push-Location $repoRoot
    try {
        $leftover = @(& git status -s 2>$null | Where-Object { $_ -match '\.playwright-cli' })
        if ($leftover.Count -gt 0) {
            Write-Warning "Found .playwright-cli residue in repo: $($leftover -join '; ')"
        }
    } finally {
        Pop-Location
    }
    Write-Host "QA_CLEANED sessionName=$sessionName qaRoot_exists=$(Test-Path -LiteralPath $qaRoot) state_exists=$(Test-Path -LiteralPath $StateFile)"
}

switch ($Action) {
    'prepare' { Invoke-Prepare }
    'launch'  { Invoke-Launch }
    'status'  { Invoke-Status }
    'cleanup' { Invoke-Cleanup }
}
