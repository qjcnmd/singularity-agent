<#
.SYNOPSIS
    Safely update a target Windows singularity-desktop single-file executable.
.DESCRIPTION
    Builds (or accepts an explicit Cargo artifact path), verifies target path and process ownership,
    requests graceful exit ONLY for processes running the exact target executable, replaces atomically
    with backup/rollback, and validates isolated startup before removing the backup.
.PARAMETER TargetPath
    Mandatory full path to the target desktop executable (e.g. a local package or isolated test path).
.PARAMETER BuildProfile
    Cargo profile used when building from the current worktree (default: release-fast). Ignored when -SourcePath is set.
.PARAMETER SourcePath
    Optional explicit executable path produced by Cargo. When omitted, builds singularity-desktop from the current worktree.
.PARAMETER GracefulTimeoutSeconds
    Seconds to wait for verified target processes to exit gracefully after CloseMainWindow (default: 10).
.PARAMETER ReadyTimeoutSeconds
    Seconds to wait for [desktop-ready] during isolated post-replace verification (default: 20).
.PARAMETER VerifyParentDir
    Optional parent directory for the isolated verification SINGULARITY_HOME (default: $env:TEMP).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$TargetPath,

    [ValidateSet('debug', 'release-fast', 'release', 'dist')]
    [string]$BuildProfile = 'release-fast',

    [string]$SourcePath = '',

    [ValidateRange(1, 120)]
    [int]$GracefulTimeoutSeconds = 10,

    [ValidateRange(5, 120)]
    [int]$ReadyTimeoutSeconds = 20,

    [string]$VerifyParentDir = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if (-not $IsWindows) {
    throw 'scripts/update-desktop.ps1 is Windows-only.'
}

$repoRoot = Split-Path -Parent $PSScriptRoot

function Get-NormalizedPath([string]$Path) {
    if ([string]::IsNullOrWhiteSpace($Path)) { return '' }
    $full = [System.IO.Path]::GetFullPath($Path, (Get-Location -PSProvider FileSystem).ProviderPath)
    if ($full.Length -gt 3) { $full = $full.TrimEnd('\', '/') }
    return $full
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

function Get-Sha256([string]$Path) {
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Remove-DirWithRetry([string]$DirPath) {
    if (-not $DirPath -or -not (Test-Path -LiteralPath $DirPath)) { return }
    $normDir = Get-NormalizedPath $DirPath
    if (Test-IsReparsePoint $normDir) {
        throw "Refusing to remove reparse point directory '$normDir'."
    }
    for ($i = 0; $i -lt 50; $i++) {
        try {
            Remove-Item -LiteralPath $normDir -Recurse -Force -ErrorAction Stop
            return
        } catch {
            if ($i -eq 49) { Write-Warning "Failed to clean up temp dir '$normDir': $_"; return }
            Start-Sleep -Milliseconds 150
        }
    }
}

function Build-DesktopArtifact([string]$ProfileName) {
    Push-Location $repoRoot
    try {
        $cargoArgs = [System.Collections.Generic.List[string]]::new()
        foreach ($arg in @('build', '-p', 'desktop', '--bin', 'singularity-desktop', '--locked', '--message-format=json-render-diagnostics')) {
            $cargoArgs.Add($arg)
        }
        if ($ProfileName -ne 'debug') {
            $cargoArgs.Add('--profile'); $cargoArgs.Add($ProfileName)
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

function Inspect-SameNameProcesses([string]$NormalizedTarget) {
    $targetFileName = [System.IO.Path]::GetFileName($NormalizedTarget)
    $targetBaseName = [System.IO.Path]::GetFileNameWithoutExtension($NormalizedTarget)
    $escapedName = $targetFileName.Replace("'", "''")

    $candidates = @{}
    try {
        foreach ($wmi in @(Get-CimInstance -ClassName Win32_Process -Filter "Name = '$escapedName'" -ErrorAction Stop)) {
            $pidInt = [int]$wmi.ProcessId
            $candidates[$pidInt] = [string]$wmi.ExecutablePath
        }
    } catch {
        throw "Unable to enumerate processes for '$targetFileName' via Win32_Process: $_"
    }
    foreach ($p in @(Get-Process -Name $targetBaseName -ErrorAction SilentlyContinue)) {
        if (-not $candidates.ContainsKey($p.Id)) {
            $candidates[$p.Id] = ''
        }
    }

    $matched = [System.Collections.Generic.List[object]]::new()
    $otherSameName = [System.Collections.Generic.List[object]]::new()
    $unverifiable = [System.Collections.Generic.List[object]]::new()

    foreach ($entry in $candidates.GetEnumerator()) {
        $procId = [int]$entry.Key
        $proc = Get-Process -Id $procId -ErrorAction SilentlyContinue
        if (-not $proc) { continue }

        $actualPath = [string]$entry.Value
        if ([string]::IsNullOrWhiteSpace($actualPath)) {
            try {
                $actualPath = [string]$proc.MainModule.FileName
            } catch {
                $actualPath = ''
            }
        }
        if ([string]::IsNullOrWhiteSpace($actualPath)) {
            $unverifiable.Add([pscustomobject]@{ Pid = $procId; Name = $proc.ProcessName; Reason = 'executable path unavailable' })
            continue
        }

        $normActual = Get-NormalizedPath $actualPath
        if (Test-PathsEqual $normActual $NormalizedTarget) {
            $matched.Add([pscustomobject]@{ Pid = $procId; Path = $normActual; Process = $proc })
        } else {
            $otherSameName.Add([pscustomobject]@{ Pid = $procId; Path = $normActual })
        }
    }

    return [pscustomobject]@{
        Matched       = @($matched)
        OtherSameName = @($otherSameName)
        Unverifiable  = @($unverifiable)
    }
}

function Request-GracefulExitForTarget([string]$NormalizedTarget, [int]$TimeoutSeconds) {
    $scan = Inspect-SameNameProcesses $NormalizedTarget
    if ($scan.Unverifiable.Count -gt 0) {
        $details = ($scan.Unverifiable | ForEach-Object { "PID $($_.Pid) ($($_.Name): $($_.Reason))" }) -join ', '
        throw "Blocked: cannot verify executable path for same-name process(es) [$details]. Original package and all processes were preserved."
    }
    if ($scan.Matched.Count -eq 0) {
        return [pscustomobject]@{ ClosedPids = @(); UntouchedOtherCount = $scan.OtherSameName.Count }
    }

    $closedPids = [System.Collections.Generic.List[int]]::new()
    foreach ($item in $scan.Matched) {
        $proc = $item.Process
        $proc.Refresh()
        if ($proc.HasExited) { continue }

        $closeRequested = $false
        $handleDeadline = (Get-Date).AddSeconds([Math]::Min(2, $TimeoutSeconds))
        while ((Get-Date) -lt $handleDeadline -and -not $proc.HasExited) {
            $proc.Refresh()
            if ($proc.MainWindowHandle -ne [IntPtr]::Zero) {
                $closeRequested = $proc.CloseMainWindow()
                break
            }
            Start-Sleep -Milliseconds 100
        }
        if (-not $proc.HasExited -and -not $closeRequested) {
            throw "Blocked: target process PID $($item.Pid) ('$NormalizedTarget') has no closable main window or declined CloseMainWindow. Refusing to force-kill; original package preserved."
        }
        $closedPids.Add($item.Pid)
    }

    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        $stillRunning = @()
        foreach ($item in $scan.Matched) {
            $item.Process.Refresh()
            if (-not $item.Process.HasExited) { $stillRunning += $item.Pid }
        }
        if ($stillRunning.Count -eq 0) { break }
        Start-Sleep -Milliseconds 150
    }

    $stuck = @()
    foreach ($item in $scan.Matched) {
        $item.Process.Refresh()
        if (-not $item.Process.HasExited) { $stuck += $item.Pid }
    }
    if ($stuck.Count -gt 0) {
        throw "Blocked: target process PID(s) [$($stuck -join ', ')] at '$NormalizedTarget' did not exit gracefully within ${TimeoutSeconds}s. Refusing to force-kill; original package preserved."
    }

    $after = Inspect-SameNameProcesses $NormalizedTarget
    if ($after.Unverifiable.Count -gt 0 -or $after.Matched.Count -gt 0) {
        throw "Blocked: target '$NormalizedTarget' is still occupied or unverifiable after graceful close. Original package preserved."
    }

    return [pscustomobject]@{ ClosedPids = @($closedPids); UntouchedOtherCount = $scan.OtherSameName.Count }
}

function Assert-TargetUnlocked([string]$NormalizedTarget, [int]$Retries = 1) {
    if (-not (Test-Path -LiteralPath $NormalizedTarget -PathType Leaf)) { return }
    $lastErr = ''
    for ($i = 0; $i -lt $Retries; $i++) {
        $stream = $null
        try {
            $stream = [System.IO.File]::Open(
                $NormalizedTarget,
                [System.IO.FileMode]::Open,
                [System.IO.FileAccess]::ReadWrite,
                [System.IO.FileShare]::None
            )
            return
        } catch {
            $lastErr = $_.Exception.Message
            if ($i -lt ($Retries - 1)) { Start-Sleep -Milliseconds 150 }
        } finally {
            if ($null -ne $stream) { $stream.Dispose() }
        }
    }
    throw "Blocked: target file '$NormalizedTarget' is locked or not writable ($lastErr). Original package preserved."
}

function Test-IsolatedDesktopStartup([string]$ExePath, [string]$ParentDir, [string]$RunId, [int]$ReadySeconds, [int]$GracefulSeconds) {
    $verifyRoot = Get-NormalizedPath (Join-Path $ParentDir "singularity-pkg-verify-$RunId")
    $verifyHome = Join-Path $verifyRoot 'home'
    [void][System.IO.Directory]::CreateDirectory($verifyHome)

    $prevHome = $env:SINGULARITY_HOME
    $prevLog = $env:SINGULARITY_LOG
    $proc = $null
    $procStartTicks = [int64]0

    try {
        $env:SINGULARITY_HOME = $verifyHome
        $filter = if ($env:SINGULARITY_LOG) { $env:SINGULARITY_LOG } else { $env:RUST_LOG }
        if ($filter) { $env:SINGULARITY_LOG = "$filter,desktop::ui::events=info" }

        $logPath = Join-Path $verifyHome 'logs\singularity.log'
        $proc = Start-Process -FilePath $ExePath -PassThru
        $procStartTicks = $proc.StartTime.ToUniversalTime().Ticks

        $deadline = (Get-Date).AddSeconds($ReadySeconds)
        $ready = $false
        while ((Get-Date) -lt $deadline) {
            $proc.Refresh()
            if ($proc.HasExited) {
                throw "Verification launch exited early with code $($proc.ExitCode)."
            }
            if ((Test-Path -LiteralPath $logPath -PathType Leaf) -and (Select-String -LiteralPath $logPath -SimpleMatch '[desktop-ready]' -Quiet)) {
                $ready = $true
                break
            }
            Start-Sleep -Milliseconds 150
        }
        if (-not $ready) {
            throw "Verification launch timed out waiting for [desktop-ready] in '$logPath'."
        }

        $children = @(Get-CimInstance -ClassName Win32_Process -Filter "ParentProcessId = $($proc.Id)" -ErrorAction SilentlyContinue)
        $childCount = $children.Count
        if ($childCount -gt 0) {
            $childNames = ($children | ForEach-Object { "$($_.Name)($($_.ProcessId))" }) -join ', '
            throw "Verification launch spawned unexpected child process(es): $childNames"
        }

        $closedSent = $false
        $handleDeadline = (Get-Date).AddSeconds([Math]::Min(3, $GracefulSeconds))
        while ((Get-Date) -lt $handleDeadline -and -not $proc.HasExited) {
            $proc.Refresh()
            if ($proc.MainWindowHandle -ne [IntPtr]::Zero) {
                $closedSent = $proc.CloseMainWindow()
                break
            }
            Start-Sleep -Milliseconds 100
        }
        if (-not $proc.HasExited -and -not $closedSent) {
            throw "Verification launch did not expose a closable main window for graceful exit."
        }

        $exitDeadline = (Get-Date).AddSeconds($GracefulSeconds)
        while ((Get-Date) -lt $exitDeadline) {
            $proc.Refresh()
            if ($proc.HasExited) { break }
            Start-Sleep -Milliseconds 100
        }
        $proc.Refresh()
        if (-not $proc.HasExited) {
            throw "Verification launch did not exit gracefully within ${GracefulSeconds}s."
        }
        $proc.WaitForExit()
        $exitCode = $proc.ExitCode
        if ($exitCode -ne 0) {
            throw "Verification launch exited with non-zero code $exitCode."
        }

        $logLines = if (Test-Path -LiteralPath $logPath -PathType Leaf) { [System.IO.File]::ReadAllLines($logPath) } else { @() }
        $errLines = @($logLines | Where-Object { $_ -cmatch '^\S+\s+ERROR(?:\s|$)' })
        $warnLines = @($logLines | Where-Object { $_ -cmatch '^\S+\s+WARN(?:\s|$)' })
        if ($errLines.Count -gt 0 -or $warnLines.Count -gt 0) {
            $sample = (@($errLines + $warnLines) | Select-Object -First 3) -join ' | '
            throw "Verification log contained $($errLines.Count) ERROR and $($warnLines.Count) WARN line(s): $sample"
        }

        return [pscustomobject]@{
            Ready          = $true
            ExitCode       = $exitCode
            ChildProcesses = $childCount
            LogErrors      = $errLines.Count
            LogWarnings    = $warnLines.Count
        }
    } finally {
        if ($null -ne $proc) {
            try {
                $proc.Refresh()
                if (-not $proc.HasExited) {
                    $live = Get-Process -Id $proc.Id -ErrorAction SilentlyContinue
                    if ($live -and ($live.StartTime.ToUniversalTime().Ticks -eq $procStartTicks)) {
                        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
                        Wait-Process -Id $proc.Id -Timeout 5 -ErrorAction SilentlyContinue
                    }
                }
            } catch {
                Write-Warning "Failed to clean up verification process: $_"
            }
        }
        if ($null -eq $prevHome) { Remove-Item Env:SINGULARITY_HOME -ErrorAction SilentlyContinue } else { $env:SINGULARITY_HOME = $prevHome }
        if ($null -eq $prevLog) { Remove-Item Env:SINGULARITY_LOG -ErrorAction SilentlyContinue } else { $env:SINGULARITY_LOG = $prevLog }
        Remove-DirWithRetry $verifyRoot
    }
}

# --- Main flow ---
$normalizedTarget = Get-NormalizedPath $TargetPath
if (-not $normalizedTarget -or -not $normalizedTarget.EndsWith('.exe', [System.StringComparison]::OrdinalIgnoreCase)) {
    throw "TargetPath must be an .exe file path (got '$TargetPath')."
}
if (Test-Path -LiteralPath $normalizedTarget -PathType Container) {
    throw "TargetPath '$normalizedTarget' is a directory."
}
if (Test-IsReparsePoint $normalizedTarget) {
    throw "Refusing to overwrite reparse point '$normalizedTarget'."
}

$targetParent = Split-Path -Parent $normalizedTarget
if (-not $targetParent) {
    throw "TargetPath '$normalizedTarget' has no parent directory."
}
if (Test-Path -LiteralPath $targetParent) {
    if (Test-IsReparsePoint $targetParent) {
        throw "Refusing to operate inside reparse point directory '$targetParent'."
    }
} else {
    [void][System.IO.Directory]::CreateDirectory($targetParent)
}

$verifyParent = Get-NormalizedPath $(if ($VerifyParentDir) { $VerifyParentDir } else { [System.IO.Path]::GetTempPath() })
if (-not (Test-Path -LiteralPath $verifyParent -PathType Container)) {
    [void][System.IO.Directory]::CreateDirectory($verifyParent)
}

$resolvedSource = if ($SourcePath) {
    $normSrc = Get-NormalizedPath $SourcePath
    if (-not (Test-Path -LiteralPath $normSrc -PathType Leaf)) {
        throw "SourcePath does not exist: '$normSrc'."
    }
    if (Test-IsReparsePoint $normSrc) {
        throw "Refusing reparse point SourcePath '$normSrc'."
    }
    $normSrc
} else {
    Build-DesktopArtifact $BuildProfile
}

if (Test-PathsEqual $resolvedSource $normalizedTarget) {
    throw "SourcePath and TargetPath resolve to the same file ('$normalizedTarget')."
}

$sourceHash = Get-Sha256 $resolvedSource
$closeInfo = Request-GracefulExitForTarget $normalizedTarget $GracefulTimeoutSeconds
$unlockRetries = if ($closeInfo.ClosedPids.Count -gt 0) { 10 } else { 1 }
Assert-TargetUnlocked $normalizedTarget $unlockRetries

$runId = [guid]::NewGuid().ToString('N').Substring(0, 8)
$stagePath = "$normalizedTarget.stage-$runId.tmp"
$backupPath = "$normalizedTarget.bak-$runId.tmp"
$hadOriginal = Test-Path -LiteralPath $normalizedTarget -PathType Leaf
$originalHash = if ($hadOriginal) { Get-Sha256 $normalizedTarget } else { '' }
$swapped = $false

try {
    Copy-Item -LiteralPath $resolvedSource -Destination $stagePath -Force -ErrorAction Stop
    $stagedHash = Get-Sha256 $stagePath
    if ($stagedHash -cne $sourceHash) {
        throw "Staged hash mismatch (expected $sourceHash, got $stagedHash)."
    }

    if ($hadOriginal) {
        [System.IO.File]::Move($normalizedTarget, $backupPath)
    }
    [System.IO.File]::Move($stagePath, $normalizedTarget)
    $swapped = $true

    $targetHash = Get-Sha256 $normalizedTarget
    if ($targetHash -cne $sourceHash) {
        throw "Target hash mismatch after replace (expected $sourceHash, got $targetHash)."
    }

    $verify = Test-IsolatedDesktopStartup $normalizedTarget $verifyParent $runId $ReadyTimeoutSeconds $GracefulTimeoutSeconds

    if ($hadOriginal -and (Test-Path -LiteralPath $backupPath -PathType Leaf)) {
        Remove-Item -LiteralPath $backupPath -Force -ErrorAction SilentlyContinue
    }

    [ordered]@{
        targetPath          = $normalizedTarget
        sourcePath          = $resolvedSource
        sha256              = $targetHash
        replaced            = $true
        hadOriginal         = $hadOriginal
        closedTargetPids    = $closeInfo.ClosedPids
        untouchedOtherCount = $closeInfo.UntouchedOtherCount
        verification        = $verify
    } | ConvertTo-Json -Depth 4
} catch {
    $err = $_
    if ($swapped) {
        try {
            for ($i = 0; $i -lt 15; $i++) {
                if (-not (Test-Path -LiteralPath $normalizedTarget -PathType Leaf)) { break }
                try {
                    Remove-Item -LiteralPath $normalizedTarget -Force -ErrorAction Stop
                    break
                } catch {
                    if ($i -eq 14) { throw }
                    Start-Sleep -Milliseconds 150
                }
            }
            if ($hadOriginal -and (Test-Path -LiteralPath $backupPath -PathType Leaf)) {
                [System.IO.File]::Move($backupPath, $normalizedTarget)
                $restoredHash = Get-Sha256 $normalizedTarget
                if ($restoredHash -cne $originalHash) {
                    Write-Warning "Rollback restored '$normalizedTarget' but hash ($restoredHash) differed from original ($originalHash)."
                }
            }
        } catch {
            Write-Warning "Rollback failed for '$normalizedTarget' (backup at '$backupPath'): $_"
        }
    } elseif ($hadOriginal -and -not (Test-Path -LiteralPath $normalizedTarget -PathType Leaf) -and (Test-Path -LiteralPath $backupPath -PathType Leaf)) {
        try { [System.IO.File]::Move($backupPath, $normalizedTarget) } catch { Write-Warning "Failed to restore backup '$backupPath': $_" }
    }
    if (Test-Path -LiteralPath $stagePath -PathType Leaf) {
        Remove-Item -LiteralPath $stagePath -Force -ErrorAction SilentlyContinue
    }
    throw $err
}
