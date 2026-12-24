<#
.SYNOPSIS
    Manage an isolated SINGULARITY_HOME environment for wf-qa exploratory testing of the native desktop client.
.PARAMETER Action
    prepare : build/verify current worktree desktop binary via Cargo, clean prior owned QA environment, create temp home/workspace Git fixture, copy config.json, write state JSON.
    launch  : verify owned QA state, stop prior owned desktop process, start singularity-desktop.exe, wait for [desktop-ready] in logs/singularity.log, then wait on the process handle and fail on non-zero exit.
    status  : print current worktree QA state JSON, ownership status, and process liveness without modifying state.
    inspect : send one or a batch of Rune --inspect-socket JSON-RPC 2.0 requests to the running owned tooling instance.
    cleanup : verify owned QA state, terminate owned desktop process, retry-delete owned temp dir (up to 12s), and remove state JSON.
.PARAMETER StateFile
    Optional path to the QA state JSON file (default: <QaParentDir>\singularity-qa-state-<worktree-hash>.json).
.PARAMETER BuildProfile
    Cargo profile used to build and locate singularity-desktop.exe (debug by default).
.PARAMETER Tooling
    Enable desktop crate 'tooling' feature when building/verifying the binary (also enables --inspect-socket on launch).
.PARAMETER QaParentDir
    Expected parent directory for isolated QA temp directories (default: $env:TEMP). Must match across prepare/launch/status/inspect/cleanup when customized.
.PARAMETER Method
    JSON-RPC method name for '-Action inspect' (e.g. hello, tree, tree.diff, find, input, action, wait, snap, window.resize, window.appearance, a11y.audit, quit).
.PARAMETER ParamsJson
    Optional JSON object string for '-Action inspect -Method <name>'.
.PARAMETER BatchFile
    Optional path to a JSON array file of {"method":"...","params":{...}} steps for inspect or launch. Launch runs the batch on readiness, then waits for exit. End with quit for unattended runs.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('prepare', 'launch', 'status', 'inspect', 'cleanup')]
    [string]$Action,

    [string]$StateFile = '',

    [ValidateSet('debug', 'release-fast', 'release', 'dist')]
    [string]$BuildProfile = 'debug',

    [switch]$Tooling,

    [string]$QaParentDir = '',

    [string]$Method = '',

    [string]$ParamsJson = '',

    [string]$BatchFile = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$utf8NoBom = [System.Text.UTF8Encoding]::new($false)

function Get-NormalizedPath([string]$Path) {
    if ([string]::IsNullOrWhiteSpace($Path)) { return '' }
    $full = [System.IO.Path]::GetFullPath($Path)
    if ($full.Length -gt 3) { $full = $full.TrimEnd('\', '/') }
    return $full
}

function Get-WorktreeHash([string]$RootPath) {
    $normalized = (Get-NormalizedPath $RootPath).Replace('\', '/').ToLowerInvariant()
    $hashBytes = [System.Security.Cryptography.SHA256]::HashData([System.Text.Encoding]::UTF8.GetBytes($normalized))
    return ([System.BitConverter]::ToString($hashBytes).Replace('-', '').ToLowerInvariant()).Substring(0, 8)
}

function Test-PathsEqual([string]$Left, [string]$Right) {
    if ([string]::IsNullOrWhiteSpace($Left) -or [string]::IsNullOrWhiteSpace($Right)) { return $false }
    return [string]::Equals((Get-NormalizedPath $Left), (Get-NormalizedPath $Right), [System.StringComparison]::OrdinalIgnoreCase)
}

function Test-IsReparsePoint([string]$Path) {
    if ([string]::IsNullOrWhiteSpace($Path) -or -not (Test-Path -LiteralPath $Path)) { return $false }
    return (([System.IO.File]::GetAttributes($Path) -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)
}

function Get-Prop([object]$Obj, [string]$Name) {
    if ($null -eq $Obj) { return $null }
    $prop = $Obj.PSObject.Properties[$Name]
    if ($null -eq $prop) { return $null }
    return $prop.Value
}

$normalizedRepoRoot = Get-NormalizedPath $repoRoot
$worktreeHash = Get-WorktreeHash $normalizedRepoRoot
$defaultSessionName = "qa-$worktreeHash"
$expectedQaParent = Get-NormalizedPath $(if ($QaParentDir) { $QaParentDir } else { [System.IO.Path]::GetTempPath() })
if (-not $StateFile) {
    $StateFile = Join-Path $expectedQaParent "singularity-qa-state-$worktreeHash.json"
}
$normalizedStateFile = Get-NormalizedPath $StateFile

function Write-Utf8File([string]$Path, [string]$Text) {
    $parent = Split-Path -Parent $Path
    if ($parent -and -not (Test-Path -LiteralPath $parent -PathType Container)) {
        [void][System.IO.Directory]::CreateDirectory($parent)
    }
    [System.IO.File]::WriteAllText($Path, $Text, $utf8NoBom)
}

function Read-QaStateFile([string]$Path) {
    try {
        return ([System.IO.File]::ReadAllText($Path, $utf8NoBom) | ConvertFrom-Json)
    } catch {
        throw "Failed to parse QA state file '$Path': $_"
    }
}

function Test-OwnedQaState([object]$State) {
    $reasons = [System.Collections.Generic.List[string]]::new()
    $stateRoot = [string](Get-Prop $State 'worktreeRoot')
    $stateId = [string](Get-Prop $State 'id')
    $stateQaRoot = [string](Get-Prop $State 'qaRoot')

    if (-not (Test-PathsEqual $stateRoot $normalizedRepoRoot)) {
        $reasons.Add("worktreeRoot mismatch (expected '$normalizedRepoRoot', found '$stateRoot')")
    }
    if ($stateId -notmatch '^[0-9a-f]{8}$') {
        $reasons.Add("invalid instance id '$stateId'")
    } else {
        $expectedQaRoot = Join-Path $expectedQaParent "singularity-qa-$worktreeHash-$stateId"
        if (-not (Test-PathsEqual $stateQaRoot $expectedQaRoot)) {
            $reasons.Add("qaRoot '$stateQaRoot' does not match expected '$expectedQaRoot'")
        } elseif (Test-IsReparsePoint $expectedQaRoot) {
            $reasons.Add("qaRoot '$expectedQaRoot' is a reparse point (symlink/junction)")
        } else {
            if (-not (Test-PathsEqual ([string](Get-Prop $State 'qaHome')) (Join-Path $expectedQaRoot 'home'))) {
                $reasons.Add('qaHome does not match qaRoot/home')
            }
            if (-not (Test-PathsEqual ([string](Get-Prop $State 'qaWs')) (Join-Path $expectedQaRoot 'workspace'))) {
                $reasons.Add('qaWs does not match qaRoot/workspace')
            }
        }
    }

    return [pscustomobject]@{ Owned = ($reasons.Count -eq 0); Reasons = @($reasons) }
}

function Assert-OwnedQaState([object]$State, [string]$Context) {
    $check = Test-OwnedQaState $State
    if (-not $check.Owned) {
        throw "Refusing $Context for '$normalizedStateFile': QA state ownership check failed ($($check.Reasons -join '; ')). State and files were preserved."
    }
}

function New-ProcInfo([bool]$Running, [bool]$Verified, [object]$ProcessId, [string]$Reason) {
    return [pscustomobject]@{ Running = $Running; Verified = $Verified; Pid = $ProcessId; Reason = $Reason }
}

function Inspect-QaDesktopProcess([object]$State) {
    $pidValue = Get-Prop $State 'pid'
    if ($null -eq $pidValue -or [string]::IsNullOrWhiteSpace([string]$pidValue)) {
        return New-ProcInfo $false $true $null 'no recorded pid'
    }
    $pidInt = 0
    if (-not [int]::TryParse([string]$pidValue, [ref]$pidInt) -or $pidInt -le 0) {
        return New-ProcInfo $false $false $pidValue "invalid recorded pid '$pidValue'"
    }
    $proc = Get-Process -Id $pidInt -ErrorAction SilentlyContinue
    if (-not $proc) {
        return New-ProcInfo $false $true $pidInt 'process already exited'
    }

    $expectedPath = [string](Get-Prop $State 'exe')
    $expectedTicksRaw = Get-Prop $State 'processStartTicks'
    $expectedTicks = [int64]0
    if (-not $expectedPath -or $null -eq $expectedTicksRaw -or -not [int64]::TryParse([string]$expectedTicksRaw, [ref]$expectedTicks)) {
        return New-ProcInfo $true $false $pidInt "missing or invalid exe/processStartTicks for live PID $pidInt"
    }

    try {
        $actualPath = [string]$proc.MainModule.FileName
        $actualTicks = $proc.StartTime.ToUniversalTime().Ticks
    } catch {
        return New-ProcInfo $true $false $pidInt "unable to inspect live PID $pidInt ($($proc.ProcessName)): $_"
    }

    if (-not (Test-PathsEqual $actualPath $expectedPath)) {
        return New-ProcInfo $true $false $pidInt "PID $pidInt executable mismatch (expected '$expectedPath', actual '$actualPath')"
    }
    if ([Math]::Abs($actualTicks - $expectedTicks) -gt [TimeSpan]::FromSeconds(2).Ticks) {
        return New-ProcInfo $true $false $pidInt "PID $pidInt start time mismatch"
    }
    return New-ProcInfo $true $true $pidInt 'verified owned process'
}

function Stop-OwnedQaDesktopProcess([object]$State, [string]$Context) {
    $info = Inspect-QaDesktopProcess $State
    if (-not $info.Verified) {
        throw "Refusing to stop process during ${Context}: $($info.Reason). State file '$normalizedStateFile' was preserved."
    }
    if (-not $info.Running) { return }
    Stop-Process -Id $info.Pid -Force -ErrorAction SilentlyContinue
    Wait-Process -Id $info.Pid -Timeout 5 -ErrorAction SilentlyContinue
    if (Get-Process -Id $info.Pid -ErrorAction SilentlyContinue) {
        throw "Timed out waiting for owned QA process $($info.Pid) to exit during ${Context}."
    }
}

function Remove-QaDirWithRetry([string]$DirPath) {
    if (-not $DirPath -or -not (Test-Path -LiteralPath $DirPath)) { return }
    $normDir = Get-NormalizedPath $DirPath
    if (Test-IsReparsePoint $normDir) {
        throw "Refusing to remove reparse point directory '$normDir'."
    }
    for ($i = 0; $i -lt 60; $i++) {
        try {
            Remove-Item -LiteralPath $normDir -Recurse -Force -ErrorAction Stop
            return
        } catch {
            if ($i -eq 59) { throw "Failed to remove QA temp dir '$normDir': $_" }
            Start-Sleep -Milliseconds 200
        }
    }
}

function Get-WorktreeGitHead {
    Push-Location $normalizedRepoRoot
    try {
        $head = (& git rev-parse HEAD 2>$null)
        if ($LASTEXITCODE -eq 0 -and $head) { return ([string]$head).Trim() }
        $global:LASTEXITCODE = 0
        return ''
    } finally {
        Pop-Location
    }
}

function Build-WorktreeDesktopBinary {
    Push-Location $normalizedRepoRoot
    try {
        $cargoArgs = [System.Collections.Generic.List[string]]::new()
        foreach ($arg in @('build', '-p', 'desktop', '--bin', 'singularity-desktop', '--locked', '--message-format=json-render-diagnostics')) {
            $cargoArgs.Add($arg)
        }
        if ($BuildProfile -ne 'debug') {
            $cargoArgs.Add('--profile'); $cargoArgs.Add($BuildProfile)
        }
        if ($Tooling) {
            $cargoArgs.Add('--features'); $cargoArgs.Add('tooling')
        }

        $stdoutLines = @(& cargo @cargoArgs)
        if ($LASTEXITCODE -ne 0) {
            throw "Cargo build failed ($LASTEXITCODE): cargo $($cargoArgs -join ' ')"
        }

        $exePath = ''
        foreach ($line in $stdoutLines) {
            if (-not $line -or -not $line.TrimStart().StartsWith('{')) { continue }
            $msg = try { $line | ConvertFrom-Json } catch { continue }
            if ((Get-Prop $msg 'reason') -cne 'compiler-artifact') { continue }
            $target = Get-Prop $msg 'target'
            $exe = [string](Get-Prop $msg 'executable')
            if ($target -and ([string](Get-Prop $target 'name') -ceq 'singularity-desktop') -and $exe) {
                $exePath = Get-NormalizedPath $exe
            }
        }
        if (-not $exePath -or -not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
            throw 'Cargo build succeeded but did not report an existing singularity-desktop executable.'
        }
        return $exePath
    } finally {
        Pop-Location
    }
}

function Invoke-Prepare {
    if (-not (Test-Path -LiteralPath $expectedQaParent -PathType Container)) {
        [void][System.IO.Directory]::CreateDirectory($expectedQaParent)
    }

    $srcConfig = $null
    foreach ($candidate in @(
        $(if ($env:SINGULARITY_HOME) { Join-Path $env:SINGULARITY_HOME 'config.json' }),
        (Join-Path $env:USERPROFILE '.singularity\config.json')
    )) {
        if ($candidate -and (Test-Path -LiteralPath $candidate -PathType Leaf)) {
            $srcConfig = Get-NormalizedPath $candidate
            break
        }
    }
    if (-not $srcConfig) {
        throw "User model config not found in `$env:SINGULARITY_HOME\config.json or $(Join-Path $env:USERPROFILE '.singularity\config.json')"
    }

    $prevState = $null
    if (Test-Path -LiteralPath $normalizedStateFile -PathType Leaf) {
        $prevState = Read-QaStateFile $normalizedStateFile
        Assert-OwnedQaState $prevState 'prepare cleanup of previous state'
        $prevProc = Inspect-QaDesktopProcess $prevState
        if (-not $prevProc.Verified) {
            throw "Refusing prepare cleanup of previous process: $($prevProc.Reason). State file '$normalizedStateFile' was preserved."
        }
    }

    $exePath = Build-WorktreeDesktopBinary
    $gitHead = Get-WorktreeGitHead

    if ($null -ne $prevState) {
        Stop-OwnedQaDesktopProcess $prevState 'prepare cleanup of previous process'
        Remove-QaDirWithRetry ([string]$prevState.qaRoot)
        Remove-Item -LiteralPath $normalizedStateFile -Force -ErrorAction Stop
    }

    $id = [guid]::NewGuid().ToString('N').Substring(0, 8)
    $qaRoot = Get-NormalizedPath (Join-Path $expectedQaParent "singularity-qa-$worktreeHash-$id")
    $qaHome = Join-Path $qaRoot 'home'
    $qaWs = Join-Path $qaRoot 'workspace'

    try {
        [void][System.IO.Directory]::CreateDirectory($qaHome)
        [void][System.IO.Directory]::CreateDirectory($qaWs)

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
            if ($LASTEXITCODE -ne 0) { throw 'git add failed' }
            & git -c user.name='QA Tester' -c user.email='qa@example.invalid' commit -q -m 'init'
            if ($LASTEXITCODE -ne 0) { throw 'git commit failed' }
        } finally {
            Pop-Location
        }

        Copy-Item -LiteralPath $srcConfig -Destination (Join-Path $qaHome 'config.json') -Force

        $state = [ordered]@{
            id                = $id
            worktreeRoot      = $normalizedRepoRoot
            worktreeHash      = $worktreeHash
            gitHead           = $gitHead
            sessionName       = $defaultSessionName
            stateFile         = $normalizedStateFile
            buildProfile      = $BuildProfile
            tooling           = [bool]$Tooling
            inspectPipe       = $(if ($Tooling) { "\\.\pipe\singularity-qa-$worktreeHash-$id" } else { $null })
            exe               = $exePath
            qaRoot            = $qaRoot
            qaHome            = $qaHome
            qaWs              = $qaWs
            pid               = $null
            processStartTicks = $null
        }
        $json = $state | ConvertTo-Json -Depth 4
        Write-Utf8File $normalizedStateFile $json
        Write-Output $json
    } catch {
        if (Test-Path -LiteralPath $qaRoot) {
            try { Remove-QaDirWithRetry $qaRoot } catch { Write-Warning "Failed to roll back partial QA dir '$qaRoot': $_" }
        }
        throw
    }
}

function Invoke-Launch {
    if (-not (Test-Path -LiteralPath $normalizedStateFile -PathType Leaf)) {
        throw "State file not found: $normalizedStateFile; run '-Action prepare' first."
    }
    $state = Read-QaStateFile $normalizedStateFile
    Assert-OwnedQaState $state 'launch'
    $sessionName = if (Get-Prop $state 'sessionName') { [string]$state.sessionName } else { $defaultSessionName }

    if ($BatchFile -and -not (Get-Prop $state 'inspectPipe')) {
        throw "Launch batches require prepare -Tooling."
    }
    Stop-OwnedQaDesktopProcess $state 'launch restart'

    $exePath = Get-NormalizedPath ([string]$state.exe)
    if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
        throw "Prepared desktop binary is missing: $exePath; re-run '-Action prepare'."
    }

    $env:SINGULARITY_HOME = [string]$state.qaHome
    # An inherited warn-only filter would hide the INFO readiness marker.
    $filter = if ($env:SINGULARITY_LOG) { $env:SINGULARITY_LOG } else { $env:RUST_LOG }
    if ($filter) { $env:SINGULARITY_LOG = "$filter,desktop::ui::events=info" }

    # Keep earlier launches for diagnosis, but only accept a marker from this launch.
    $logPath = Join-Path $state.qaHome 'logs\singularity.log'
    if (Test-Path -LiteralPath $logPath -PathType Leaf) {
        Move-Item -LiteralPath $logPath -Destination (Join-Path $state.qaRoot "previous-$([guid]::NewGuid()).log")
    }

    $inspectPipe = [string](Get-Prop $state 'inspectPipe')
    $startArgs = @()
    if ($inspectPipe) {
        $startArgs = @('--inspect-socket', $inspectPipe)
    }
    $proc = if ($startArgs.Count -gt 0) {
        Start-Process -FilePath $exePath -ArgumentList $startArgs -PassThru
    } else {
        Start-Process -FilePath $exePath -PassThru
    }
    $state.pid = $proc.Id
    $state.processStartTicks = $proc.StartTime.ToUniversalTime().Ticks
    Write-Utf8File $normalizedStateFile ($state | ConvertTo-Json -Depth 4)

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
    $pipeNote = if ($inspectPipe) { " inspectPipe=$inspectPipe" } else { '' }
    Write-Host "QA_READY sessionName=$sessionName pid=$($proc.Id) qaRoot=$($state.qaRoot) gitHead=$(Get-Prop $state 'gitHead')$pipeNote"
    if ($BatchFile) {
        try {
            Invoke-Inspect
        } catch {
            Stop-OwnedQaDesktopProcess $state 'failed launch batch'
            throw
        }
    }
    $proc.WaitForExit()
    $exitCode = $proc.ExitCode
    Write-Host "QA_EXITED sessionName=$sessionName pid=$($proc.Id) exitCode=$exitCode"
    if ($exitCode -ne 0) {
        throw "QA desktop process $($proc.Id) exited with non-zero code $exitCode."
    }
}

function Invoke-Inspect {
    if (-not (Test-Path -LiteralPath $normalizedStateFile -PathType Leaf)) {
        throw "State file not found: $normalizedStateFile; run '-Action prepare -Tooling' and '-Action launch' first."
    }
    $state = Read-QaStateFile $normalizedStateFile
    Assert-OwnedQaState $state 'inspect'
    $procInfo = Inspect-QaDesktopProcess $state
    if (-not ($procInfo.Running -and $procInfo.Verified)) {
        throw "Owned QA desktop process is not running ($($procInfo.Reason)); run '-Action launch' first."
    }
    $inspectPipe = [string](Get-Prop $state 'inspectPipe')
    if (-not $inspectPipe) {
        throw "QA environment was prepared without '-Tooling' (no inspectPipe); re-run '-Action prepare -Tooling'."
    }
    $pipeName = $inspectPipe -replace '^\\\\\.\\pipe\\', ''

    $steps = [System.Collections.Generic.List[object]]::new()
    if ($BatchFile) {
        $parsed = [System.IO.File]::ReadAllText($BatchFile, $utf8NoBom) | ConvertFrom-Json
        foreach ($item in @($parsed)) { $steps.Add($item) }
    } elseif ($Method) {
        $paramsObj = if ($ParamsJson) { $ParamsJson | ConvertFrom-Json } else { [pscustomobject]@{} }
        $steps.Add([pscustomobject]@{ method = $Method; params = $paramsObj })
    } else {
        throw "'-Action inspect' requires either '-Method <name>' or '-BatchFile <path>'."
    }

    $client = [System.IO.Pipes.NamedPipeClientStream]::new('.', $pipeName, [System.IO.Pipes.PipeDirection]::InOut)
    try {
        $client.Connect(5000)
        $writer = [System.IO.StreamWriter]::new($client, $utf8NoBom); $writer.AutoFlush = $true
        $reader = [System.IO.StreamReader]::new($client, $utf8NoBom)
        $results = [System.Collections.Generic.List[object]]::new()
        $id = 0
        foreach ($step in $steps) {
            $id++
            $m = [string](Get-Prop $step 'method')
            if (-not $m) { throw "Inspect step #$id is missing 'method'." }
            $p = Get-Prop $step 'params'
            if ($null -eq $p) { $p = [pscustomobject]@{} }
            $req = [ordered]@{ jsonrpc = '2.0'; id = $id; method = $m; params = $p } | ConvertTo-Json -Depth 12 -Compress
            $timer = [Diagnostics.Stopwatch]::StartNew()
            $writer.WriteLine($req)
            $line = $reader.ReadLine()
            if (-not $line) { throw "Inspect pipe closed while waiting for reply to '$m' (step #$id)." }
            Write-Verbose "Inspect #$id $m $($timer.ElapsedMilliseconds) ms"
            $resp = $line | ConvertFrom-Json
            if ($null -ne $resp.PSObject.Properties['error']) {
                throw "Inspect RPC '$m' (step #$id) failed: $($resp.error | ConvertTo-Json -Depth 6 -Compress)"
            }
            $results.Add($resp.result)
        }
        if ($BatchFile) {
            Write-Output ($results | ConvertTo-Json -Depth 12)
        } else {
            Write-Output ($results[0] | ConvertTo-Json -Depth 12)
        }
    } finally {
        $client.Dispose()
    }
}

function Invoke-Status {
    if (-not (Test-Path -LiteralPath $normalizedStateFile -PathType Leaf)) {
        Write-Output ([ordered]@{
            sessionName  = $defaultSessionName
            worktreeRoot = $normalizedRepoRoot
            worktreeHash = $worktreeHash
            stateFile    = $normalizedStateFile
            exists       = $false
            owned        = $true
            running      = $false
        } | ConvertTo-Json -Depth 4)
        return
    }
    $state = Read-QaStateFile $normalizedStateFile
    $ownership = Test-OwnedQaState $state
    $procInfo = Inspect-QaDesktopProcess $state
    $sessionName = if (Get-Prop $state 'sessionName') { [string]$state.sessionName } else { $defaultSessionName }
    Write-Output ([ordered]@{
        sessionName     = $sessionName
        worktreeRoot    = Get-Prop $state 'worktreeRoot'
        worktreeHash    = Get-Prop $state 'worktreeHash'
        gitHead         = Get-Prop $state 'gitHead'
        stateFile       = $normalizedStateFile
        exists          = $true
        owned           = $ownership.Owned
        ownershipIssues = $ownership.Reasons
        running         = ($procInfo.Running -and $procInfo.Verified)
        processVerified = $procInfo.Verified
        processDetail   = $procInfo.Reason
        buildProfile    = Get-Prop $state 'buildProfile'
        tooling         = Get-Prop $state 'tooling'
        inspectPipe     = Get-Prop $state 'inspectPipe'
        exe             = Get-Prop $state 'exe'
        pid             = Get-Prop $state 'pid'
        qaRoot          = Get-Prop $state 'qaRoot'
        qaHome          = Get-Prop $state 'qaHome'
        qaWs            = Get-Prop $state 'qaWs'
    } | ConvertTo-Json -Depth 4)
}

function Invoke-Cleanup {
    if (-not (Test-Path -LiteralPath $normalizedStateFile -PathType Leaf)) {
        Write-Host "QA_CLEANED sessionName=$defaultSessionName state_exists=False (already clean)"
        return
    }
    $state = Read-QaStateFile $normalizedStateFile
    Assert-OwnedQaState $state 'cleanup'
    $sessionName = if (Get-Prop $state 'sessionName') { [string]$state.sessionName } else { $defaultSessionName }
    Stop-OwnedQaDesktopProcess $state 'cleanup'
    $qaRoot = [string]$state.qaRoot
    Remove-QaDirWithRetry $qaRoot
    Remove-Item -LiteralPath $normalizedStateFile -Force -ErrorAction Stop
    Write-Host "QA_CLEANED sessionName=$sessionName qaRoot_exists=$(Test-Path -LiteralPath $qaRoot) state_exists=$(Test-Path -LiteralPath $normalizedStateFile)"
}

switch ($Action) {
    'prepare' { Invoke-Prepare }
    'launch' {
        $previousHome = $env:SINGULARITY_HOME
        $previousLog = $env:SINGULARITY_LOG
        try { Invoke-Launch } finally {
            $env:SINGULARITY_HOME = $previousHome
            $env:SINGULARITY_LOG = $previousLog
        }
    }
    'status'  { Invoke-Status }
    'inspect' { Invoke-Inspect }
    'cleanup' { Invoke-Cleanup }
}
