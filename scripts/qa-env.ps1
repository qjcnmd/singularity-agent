<#
.SYNOPSIS
    Manage an isolated SINGULARITY_HOME + WebView2 CDP environment for wf-qa exploratory testing.
.PARAMETER Action
    prepare : create temp home/workspace Git fixture, copy config.json, pick free CDP port, write state JSON.
    launch  : start singularity-desktop.exe (run with IsDaemon: true), wait for CDP ready, then Wait-Process.
    cleanup : terminate lingering desktop process, retry-delete temp dir (up to 12s), and remove state JSON.
.PARAMETER StateFile
    Optional path to the QA state JSON file (default: $env:TEMP\singularity-qa-state.json).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('prepare', 'launch', 'cleanup')]
    [string]$Action,

    [string]$StateFile = (Join-Path $env:TEMP 'singularity-qa-state.json')
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$utf8NoBom = [System.Text.UTF8Encoding]::new($false)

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

function Invoke-Prepare {
    $distIndex = Join-Path $repoRoot 'apps/desktop/dist/index.html'
    if (-not (Test-Path -LiteralPath $distIndex -PathType Leaf)) {
        throw "apps/desktop/dist/index.html is missing; run 'npm --prefix apps/desktop run build' first."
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

    $srcConfig = Join-Path $env:USERPROFILE '.singularity\config.json'
    if (-not (Test-Path -LiteralPath $srcConfig -PathType Leaf)) {
        throw "User model config not found: $srcConfig"
    }

    $id = [guid]::NewGuid().ToString('N').Substring(0, 8)
    $qaRoot = Join-Path $env:TEMP "singularity-qa-$id"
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
        id     = $id
        port   = Get-FreeTcpPort
        exe    = $exe
        qaRoot = $qaRoot
        qaHome = $qaHome
        qaWs   = $qaWs
        pid    = $null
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
    $env:SINGULARITY_HOME = [string]$state.qaHome
    $env:SINGULARITY_CDP_PORT = [string]$state.port

    $proc = Start-Process -FilePath ([string]$state.exe) -PassThru
    $state.pid = $proc.Id
    Write-Utf8File $StateFile ($state | ConvertTo-Json -Depth 4)

    $cdpUrl = "http://127.0.0.1:$($state.port)/json/list"
    $deadline = (Get-Date).AddSeconds(30)
    $ready = $false
    while ((Get-Date) -lt $deadline) {
        if ($proc.HasExited) {
            throw "singularity-desktop.exe exited early with code $($proc.ExitCode)."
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
    if (-not $ready) {
        if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
        throw "Timed out waiting for WebView2 CDP at $cdpUrl."
    }
    Write-Host "QA_READY port=$($state.port) pid=$($proc.Id) qaRoot=$($state.qaRoot)"
    Wait-Process -Id $proc.Id
}

function Invoke-Cleanup {
    if (-not (Test-Path -LiteralPath $StateFile -PathType Leaf)) {
        Write-Host "QA_CLEANED state_exists=False (already clean)"
        return
    }
    $state = [System.IO.File]::ReadAllText($StateFile, $utf8NoBom) | ConvertFrom-Json
    if ($null -ne $state.pid) {
        $p = Get-Process -Id ([int]$state.pid) -ErrorAction SilentlyContinue
        if ($p) {
            Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
            Wait-Process -Id $p.Id -Timeout 5 -ErrorAction SilentlyContinue
        }
    }
    $qaRoot = [string]$state.qaRoot
    if ($qaRoot -and (Test-Path -LiteralPath $qaRoot)) {
        for ($i = 0; $i -lt 60; $i++) {
            try {
                Remove-Item -LiteralPath $qaRoot -Recurse -Force -ErrorAction Stop
                break
            } catch {
                if ($i -eq 59) { throw "Failed to remove QA temp dir '$qaRoot': $_" }
                Start-Sleep -Milliseconds 200
            }
        }
    }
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
    Write-Host "QA_CLEANED qaRoot_exists=$(Test-Path -LiteralPath $qaRoot) state_exists=$(Test-Path -LiteralPath $StateFile)"
}

switch ($Action) {
    'prepare' { Invoke-Prepare }
    'launch'  { Invoke-Launch }
    'cleanup' { Invoke-Cleanup }
}
