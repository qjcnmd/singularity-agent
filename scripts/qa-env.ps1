<#
.SYNOPSIS
    Manage an isolated SINGULARITY_HOME environment for wf-qa exploratory testing of the native desktop client.
.PARAMETER Action
    prepare : build/verify current worktree desktop binary via Cargo, clean prior owned QA environment, create temp home/workspace Git fixture, copy config.json, write state JSON.
    launch  : verify owned QA state, stop prior owned desktop process, start singularity-desktop.exe, wait for [desktop-ready] in logs/singularity.log, then Wait-Process.
    status  : print current worktree QA state JSON, ownership status, and process liveness without modifying state.
    cleanup : verify owned QA state, terminate owned desktop process, retry-delete owned temp dir (up to 12s), and remove state JSON.
.PARAMETER StateFile
    Optional path to the QA state JSON file (default: <QaParentDir>\singularity-qa-state-<worktree-hash>.json).
.PARAMETER BuildProfile
    Cargo profile used to build and locate singularity-desktop.exe (debug by default).
.PARAMETER Tooling
    Enable desktop crate 'tooling' feature when building/verifying the binary.
.PARAMETER QaParentDir
    Expected parent directory for isolated QA temp directories (default: $env:TEMP).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('prepare', 'launch', 'status', 'cleanup')]
    [string]$Action,

    [string]$StateFile = '',

    [ValidateSet('debug', 'release-fast', 'release', 'dist')]
    [string]$BuildProfile = 'debug',

    [switch]$Tooling,

    [string]$QaParentDir = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$utf8NoBom = [System.Text.UTF8Encoding]::new($false)

function Get-NormalizedPath([string]$Path) {
    if ([string]::IsNullOrWhiteSpace($Path)) { return '' }
    $full = [System.IO.Path]::GetFullPath($Path)
    if ($full.Length -gt 3) {
        $full = $full.TrimEnd('\', '/')
    }
    return $full
}

function Get-WorktreeHash([string]$RootPath) {
    $normalized = (Get-NormalizedPath $RootPath).Replace('\', '/').ToLowerInvariant()
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($normalized)
    $hashBytes = [System.Security.Cryptography.SHA256]::HashData($bytes)
    return ([System.BitConverter]::ToString($hashBytes).Replace('-', '').ToLowerInvariant()).Substring(0, 8)
}

function Test-PathsEqual([string]$Left, [string]$Right) {
    if ([string]::IsNullOrWhiteSpace($Left) -or [string]::IsNullOrWhiteSpace($Right)) { return $false }
    return [string]::Equals((Get-NormalizedPath $Left), (Get-NormalizedPath $Right), [System.StringComparison]::OrdinalIgnoreCase)
}

function Test-IsReparsePoint([string]$Path) {
    if ([string]::IsNullOrWhiteSpace($Path) -or -not (Test-Path -LiteralPath $Path)) { return $false }
    $attr = [System.IO.File]::GetAttributes($Path)
    return (($attr -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)
}

function Get-OptionalProp([object]$Obj, [string]$Name) {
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

    $stateWorktreeHash = [string](Get-OptionalProp $State 'worktreeHash')
    $stateWorktreeRoot = [string](Get-OptionalProp $State 'worktreeRoot')
    $stateId = [string](Get-OptionalProp $State 'id')
    $stateQaRoot = [string](Get-OptionalProp $State 'qaRoot')
    $stateQaHome = [string](Get-OptionalProp $State 'qaHome')
    $stateQaWs = [string](Get-OptionalProp $State 'qaWs')
    $stateParent = [string](Get-OptionalProp $State 'qaParentDir')

    if ($stateWorktreeHash -cne $worktreeHash) {
        $reasons.Add("worktreeHash mismatch (expected '$worktreeHash', found '$stateWorktreeHash')")
    }
    if (-not (Test-PathsEqual $stateWorktreeRoot $normalizedRepoRoot)) {
        $reasons.Add("worktreeRoot mismatch (expected '$normalizedRepoRoot', found '$stateWorktreeRoot')")
    }
    if ($stateId -notmatch '^[0-9a-f]{8}$') {
        $reasons.Add("invalid instance id '$stateId'")
    }

    if ($stateParent -and -not (Test-PathsEqual $stateParent $expectedQaParent)) {
        $reasons.Add("qaParentDir mismatch (expected '$expectedQaParent', found '$stateParent')")
    }

    $expectedRootName = "singularity-qa-$worktreeHash-$stateId"
    $expectedQaRoot = if ($stateId -match '^[0-9a-f]{8}$') { Join-Path $expectedQaParent $expectedRootName } else { '' }
    if (-not $stateQaRoot) {
        $reasons.Add('qaRoot is empty')
    } elseif ($expectedQaRoot -and -not (Test-PathsEqual $stateQaRoot $expectedQaRoot)) {
        $reasons.Add("qaRoot '$stateQaRoot' is outside expected owned path '$expectedQaRoot'")
    } else {
        $normRoot = Get-NormalizedPath $stateQaRoot
        if (Test-IsReparsePoint $normRoot) {
            $reasons.Add("qaRoot '$normRoot' is a reparse point (symlink/junction)")
        }
        $expectedHome = Join-Path $normRoot 'home'
        $expectedWs = Join-Path $normRoot 'workspace'
        if (-not (Test-PathsEqual $stateQaHome $expectedHome)) {
            $reasons.Add("qaHome '$stateQaHome' does not match expected '$expectedHome'")
        } elseif (Test-IsReparsePoint $expectedHome) {
            $reasons.Add("qaHome '$expectedHome' is a reparse point")
        }
        if (-not (Test-PathsEqual $stateQaWs $expectedWs)) {
            $reasons.Add("qaWs '$stateQaWs' does not match expected '$expectedWs'")
        } elseif (Test-IsReparsePoint $expectedWs) {
            $reasons.Add("qaWs '$expectedWs' is a reparse point")
        }
    }

    return [pscustomobject]@{
        Owned   = ($reasons.Count -eq 0)
        Reasons = @($reasons)
    }
}

function Assert-OwnedQaState([object]$State, [string]$Context) {
    $check = Test-OwnedQaState $State
    if (-not $check.Owned) {
        $detail = $check.Reasons -join '; '
        throw "Refusing $Context for '$normalizedStateFile': QA state ownership check failed ($detail). State and files were preserved."
    }
}

function Inspect-QaDesktopProcess([object]$State) {
    $pidValue = Get-OptionalProp $State 'pid'
    if ($null -eq $pidValue -or [string]::IsNullOrWhiteSpace([string]$pidValue)) {
        return [pscustomobject]@{
            HasPid   = $false
            Running  = $false
            Verified = $true
            Pid      = $null
            Reason   = 'no recorded pid'
        }
    }
    $pidInt = 0
    if (-not [int]::TryParse([string]$pidValue, [ref]$pidInt) -or $pidInt -le 0) {
        return [pscustomobject]@{
            HasPid   = $true
            Running  = $false
            Verified = $false
            Pid      = $pidValue
            Reason   = "invalid recorded pid '$pidValue'"
        }
    }
    $proc = Get-Process -Id $pidInt -ErrorAction SilentlyContinue
    if (-not $proc) {
        return [pscustomobject]@{
            HasPid   = $true
            Running  = $false
            Verified = $true
            Pid      = $pidInt
            Reason   = 'process already exited'
        }
    }

    $expectedPath = [string](Get-OptionalProp $State 'processPath')
    if (-not $expectedPath) { $expectedPath = [string](Get-OptionalProp $State 'exe') }
    $expectedStartVal = Get-OptionalProp $State 'processStartUtc'

    if (-not $expectedPath -or $null -eq $expectedStartVal -or ([string]$expectedStartVal -eq '')) {
        return [pscustomobject]@{
            HasPid   = $true
            Running  = $true
            Verified = $false
            Pid      = $pidInt
            Reason   = "missing recorded processPath or processStartUtc for live PID $pidInt"
        }
    }

    $expectedStartUtc = [datetime]::MinValue
    if ($expectedStartVal -is [datetime]) {
        $expectedStartUtc = $expectedStartVal.ToUniversalTime()
    } elseif ($expectedStartVal -is [datetimeoffset]) {
        $expectedStartUtc = $expectedStartVal.UtcDateTime
    } else {
        $dto = [datetimeoffset]::MinValue
        $parsedStart = [datetimeoffset]::TryParse(
            [string]$expectedStartVal,
            [System.Globalization.CultureInfo]::InvariantCulture,
            [System.Globalization.DateTimeStyles]::RoundtripKind,
            [ref]$dto
        )
        if (-not $parsedStart) {
            return [pscustomobject]@{
                HasPid   = $true
                Running  = $true
                Verified = $false
                Pid      = $pidInt
                Reason   = "unparseable recorded processStartUtc '$expectedStartVal' for PID $pidInt"
            }
        }
        $expectedStartUtc = $dto.UtcDateTime
    }

    $actualPath = ''
    $actualStartUtc = $null
    try {
        $actualPath = [string]$proc.MainModule.FileName
        $actualStartUtc = $proc.StartTime.ToUniversalTime()
    } catch {
        return [pscustomobject]@{
            HasPid   = $true
            Running  = $true
            Verified = $false
            Pid      = $pidInt
            Reason   = "unable to inspect executable path/start time for live PID $pidInt ($($proc.ProcessName)): $_"
        }
    }

    if (-not (Test-PathsEqual $actualPath $expectedPath)) {
        return [pscustomobject]@{
            HasPid   = $true
            Running  = $true
            Verified = $false
            Pid      = $pidInt
            Reason   = "PID $pidInt executable path mismatch (expected '$expectedPath', actual '$actualPath')"
        }
    }

    $deltaSec = [Math]::Abs(($actualStartUtc - $expectedStartUtc).TotalSeconds)
    if ($deltaSec -gt 2.0) {
        return [pscustomobject]@{
            HasPid   = $true
            Running  = $true
            Verified = $false
            Pid      = $pidInt
            Reason   = "PID $pidInt start time mismatch (expected '$($expectedStartUtc.ToString('o'))', actual '$($actualStartUtc.ToString('o'))')"
        }
    }

    return [pscustomobject]@{
        HasPid   = $true
        Running  = $true
        Verified = $true
        Pid      = $pidInt
        Reason   = 'verified owned process'
    }
}

function Stop-OwnedQaDesktopProcess([object]$State, [string]$Context) {
    $info = Inspect-QaDesktopProcess $State
    if (-not $info.Verified) {
        throw "Refusing to stop process during ${Context}: $($info.Reason). State file '$normalizedStateFile' was preserved."
    }
    if (-not $info.Running) {
        return
    }
    Stop-Process -Id $info.Pid -Force -ErrorAction SilentlyContinue
    $deadline = (Get-Date).AddSeconds(5)
    while ((Get-Date) -lt $deadline) {
        if (-not (Get-Process -Id $info.Pid -ErrorAction SilentlyContinue)) {
            return
        }
        Start-Sleep -Milliseconds 100
    }
    throw "Timed out waiting for owned QA process $($info.Pid) to exit during ${Context}."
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
        if ($LASTEXITCODE -eq 0 -and $head) {
            return ([string]$head).Trim()
        }
        $global:LASTEXITCODE = 0
        return ''
    } finally {
        Pop-Location
    }
}

function Build-WorktreeDesktopBinary {
    Push-Location $normalizedRepoRoot
    try {
        $metaRaw = (& cargo metadata --no-deps --locked --format-version 1) -join "`n"
        if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed ($LASTEXITCODE)" }
        $targetDir = Get-NormalizedPath ([string]($metaRaw | ConvertFrom-Json).target_directory)

        $cargoArgs = [System.Collections.Generic.List[string]]::new()
        $cargoArgs.Add('build')
        $cargoArgs.Add('-p')
        $cargoArgs.Add('desktop')
        $cargoArgs.Add('--bin')
        $cargoArgs.Add('singularity-desktop')
        $cargoArgs.Add('--locked')
        $cargoArgs.Add('--message-format=json-render-diagnostics')
        if ($BuildProfile -ne 'debug') {
            $cargoArgs.Add('--profile')
            $cargoArgs.Add($BuildProfile)
        }
        if ($Tooling) {
            $cargoArgs.Add('--features')
            $cargoArgs.Add('tooling')
        }

        $stdoutLines = @(& cargo @cargoArgs)
        if ($LASTEXITCODE -ne 0) {
            throw "Cargo build failed ($LASTEXITCODE): cargo $($cargoArgs -join ' ')"
        }

        $exePath = ''
        foreach ($line in $stdoutLines) {
            if (-not $line -or -not $line.TrimStart().StartsWith('{')) { continue }
            $msg = $null
            try { $msg = $line | ConvertFrom-Json } catch { continue }
            if ((Get-OptionalProp $msg 'reason') -cne 'compiler-artifact') { continue }
            $target = Get-OptionalProp $msg 'target'
            $exe = [string](Get-OptionalProp $msg 'executable')
            if ($target -and ([string](Get-OptionalProp $target 'name') -ceq 'singularity-desktop') -and $exe) {
                $exePath = Get-NormalizedPath $exe
            }
        }

        if (-not $exePath -or -not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
            throw "Cargo build succeeded but did not report an existing singularity-desktop executable (target_directory='$targetDir')."
        }

        return [pscustomobject]@{
            TargetDir = $targetDir
            Exe       = $exePath
        }
    } finally {
        Pop-Location
    }
}

function Invoke-Prepare {
    if (-not (Test-Path -LiteralPath $expectedQaParent -PathType Container)) {
        [void][System.IO.Directory]::CreateDirectory($expectedQaParent)
    }

    $srcConfig = $null
    if ($env:SINGULARITY_HOME) {
        $envConfig = Join-Path $env:SINGULARITY_HOME 'config.json'
        if (Test-Path -LiteralPath $envConfig -PathType Leaf) {
            $srcConfig = Get-NormalizedPath $envConfig
        }
    }
    if (-not $srcConfig) {
        $fallbackConfig = Join-Path $env:USERPROFILE '.singularity\config.json'
        if (Test-Path -LiteralPath $fallbackConfig -PathType Leaf) {
            $srcConfig = Get-NormalizedPath $fallbackConfig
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

    $buildInfo = Build-WorktreeDesktopBinary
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
            schemaVersion   = 2
            id              = $id
            worktreeRoot    = $normalizedRepoRoot
            worktreeHash    = $worktreeHash
            gitHead         = $gitHead
            sessionName     = $defaultSessionName
            stateFile       = $normalizedStateFile
            qaParentDir     = $expectedQaParent
            buildProfile    = $BuildProfile
            tooling         = [bool]$Tooling
            targetDir       = $buildInfo.TargetDir
            exe             = $buildInfo.Exe
            qaRoot          = $qaRoot
            qaHome          = $qaHome
            qaWs            = $qaWs
            pid             = $null
            processStartUtc = $null
            processPath     = $null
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
    $sessionName = if (Get-OptionalProp $state 'sessionName') { [string]$state.sessionName } else { $defaultSessionName }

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

    $proc = Start-Process -FilePath $exePath -PassThru
    $procStartUtc = $proc.StartTime.ToUniversalTime().ToString('o')
    $procPath = $exePath
    try {
        if ($proc.MainModule -and $proc.MainModule.FileName) {
            $procPath = Get-NormalizedPath ([string]$proc.MainModule.FileName)
        }
    } catch {
        $procPath = $exePath
    }

    $state.pid = $proc.Id
    if ($null -eq $state.PSObject.Properties['processStartUtc']) {
        $state | Add-Member -NotePropertyName 'processStartUtc' -NotePropertyValue $procStartUtc
    } else {
        $state.processStartUtc = $procStartUtc
    }
    if ($null -eq $state.PSObject.Properties['processPath']) {
        $state | Add-Member -NotePropertyName 'processPath' -NotePropertyValue $procPath
    } else {
        $state.processPath = $procPath
    }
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
    Write-Host "QA_READY sessionName=$sessionName pid=$($proc.Id) qaRoot=$($state.qaRoot) gitHead=$(Get-OptionalProp $state 'gitHead')"
    Wait-Process -Id $proc.Id
}

function Invoke-Status {
    if (-not (Test-Path -LiteralPath $normalizedStateFile -PathType Leaf)) {
        $empty = [ordered]@{
            sessionName  = $defaultSessionName
            worktreeRoot = $normalizedRepoRoot
            worktreeHash = $worktreeHash
            stateFile    = $normalizedStateFile
            exists       = $false
            owned        = $true
            running      = $false
        }
        Write-Output ($empty | ConvertTo-Json -Depth 4)
        return
    }
    $state = Read-QaStateFile $normalizedStateFile
    $ownership = Test-OwnedQaState $state
    $procInfo = Inspect-QaDesktopProcess $state
    $sessionName = if (Get-OptionalProp $state 'sessionName') { [string]$state.sessionName } else { $defaultSessionName }
    $report = [ordered]@{
        sessionName     = $sessionName
        worktreeRoot    = Get-OptionalProp $state 'worktreeRoot'
        worktreeHash    = Get-OptionalProp $state 'worktreeHash'
        gitHead         = Get-OptionalProp $state 'gitHead'
        stateFile       = $normalizedStateFile
        exists          = $true
        owned           = $ownership.Owned
        ownershipIssues = $ownership.Reasons
        running         = ($procInfo.Running -and $procInfo.Verified)
        processVerified = $procInfo.Verified
        processDetail   = $procInfo.Reason
        buildProfile    = Get-OptionalProp $state 'buildProfile'
        tooling         = Get-OptionalProp $state 'tooling'
        exe             = Get-OptionalProp $state 'exe'
        pid             = Get-OptionalProp $state 'pid'
        processStartUtc = Get-OptionalProp $state 'processStartUtc'
        qaRoot          = Get-OptionalProp $state 'qaRoot'
        qaHome          = Get-OptionalProp $state 'qaHome'
        qaWs            = Get-OptionalProp $state 'qaWs'
    }
    Write-Output ($report | ConvertTo-Json -Depth 4)
}

function Invoke-Cleanup {
    if (-not (Test-Path -LiteralPath $normalizedStateFile -PathType Leaf)) {
        Write-Host "QA_CLEANED sessionName=$defaultSessionName state_exists=False (already clean)"
        return
    }
    $state = Read-QaStateFile $normalizedStateFile
    Assert-OwnedQaState $state 'cleanup'
    $sessionName = if (Get-OptionalProp $state 'sessionName') { [string]$state.sessionName } else { $defaultSessionName }
    Stop-OwnedQaDesktopProcess $state 'cleanup'
    $qaRoot = [string]$state.qaRoot
    Remove-QaDirWithRetry $qaRoot
    Remove-Item -LiteralPath $normalizedStateFile -Force -ErrorAction Stop
    Write-Host "QA_CLEANED sessionName=$sessionName qaRoot_exists=$(Test-Path -LiteralPath $qaRoot) state_exists=$(Test-Path -LiteralPath $normalizedStateFile)"
}

switch ($Action) {
    'prepare' { Invoke-Prepare }
    'launch'  { Invoke-Launch }
    'status'  { Invoke-Status }
    'cleanup' { Invoke-Cleanup }
}
