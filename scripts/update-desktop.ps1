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

. (Join-Path $PSScriptRoot 'desktop-common.ps1')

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

function Inspect-SameNameProcesses([string]$NormalizedTarget) {
    $targetFileName = [System.IO.Path]::GetFileName($NormalizedTarget)
    $targetBaseName = [System.IO.Path]::GetFileNameWithoutExtension($NormalizedTarget)
    $escapedName = $targetFileName.Replace("'", "''")

    $candidates = [System.Collections.Generic.HashSet[int]]::new()
    try {
        foreach ($wmi in @(Get-CimInstance -ClassName Win32_Process -Filter "Name = '$escapedName'" -ErrorAction Stop)) {
            [void]$candidates.Add([int]$wmi.ProcessId)
        }
    } catch {
        throw "Unable to enumerate processes for '$targetFileName' via Win32_Process: $_"
    }
    $name = [System.Management.Automation.WildcardPattern]::Escape($targetBaseName)
    foreach ($p in @(Get-Process -Name $name -ErrorAction SilentlyContinue)) {
        [void]$candidates.Add($p.Id)
    }

    $matched = [System.Collections.Generic.List[object]]::new()
    $otherCount = 0
    $unverifiable = [System.Collections.Generic.List[string]]::new()
    foreach ($procId in $candidates) {
        $proc = Get-Process -Id $procId -ErrorAction SilentlyContinue
        if (-not $proc) { continue }
        # The PID may have been reused since enumeration. Check the live process we would close.
        $actualPath = try { $proc.MainModule.FileName } catch { '' }
        if ([string]::IsNullOrWhiteSpace($actualPath)) {
            if (-not $proc.HasExited) {
                $unverifiable.Add("PID $procId ($($proc.ProcessName): executable path unavailable)")
            }
        } elseif (Test-PathsEqual $actualPath $NormalizedTarget) {
            $matched.Add($proc)
        } else {
            $otherCount++
        }
    }

    return [pscustomobject]@{
        Matched       = @($matched)
        OtherCount    = $otherCount
        Unverifiable  = @($unverifiable)
    }
}

function Request-WindowClose([System.Diagnostics.Process]$Process, [int]$WaitSeconds) {
    $deadline = (Get-Date).AddSeconds($WaitSeconds)
    while ((Get-Date) -lt $deadline -and -not $Process.HasExited) {
        $Process.Refresh()
        if ($Process.MainWindowHandle -ne [IntPtr]::Zero) {
            return $Process.CloseMainWindow()
        }
        Start-Sleep -Milliseconds 100
    }
    return $Process.HasExited
}

function Request-GracefulExitForTarget([string]$NormalizedTarget, [int]$TimeoutSeconds) {
    $scan = Inspect-SameNameProcesses $NormalizedTarget
    if ($scan.Unverifiable.Count -gt 0) {
        $details = $scan.Unverifiable -join ', '
        throw "Blocked: cannot verify executable path for same-name process(es) [$details]. Original package and all processes were preserved."
    }
    if ($scan.Matched.Count -eq 0) {
        return [pscustomobject]@{ ClosedPids = @(); UntouchedOtherCount = $scan.OtherCount }
    }

    $closedPids = [System.Collections.Generic.List[int]]::new()
    foreach ($proc in $scan.Matched) {
        if ($proc.HasExited) { continue }
        if (-not (Request-WindowClose $proc ([Math]::Min(2, $TimeoutSeconds))) -and -not $proc.HasExited) {
            throw "Blocked: target process PID $($proc.Id) ('$NormalizedTarget') has no closable main window or declined CloseMainWindow. Refusing to force-kill; original package preserved."
        }
        $closedPids.Add($proc.Id)
    }

    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    foreach ($proc in $scan.Matched) {
        $remaining = [Math]::Max(0, [int]($deadline - (Get-Date)).TotalMilliseconds)
        [void]$proc.WaitForExit($remaining)
    }
    $stuck = @($scan.Matched | Where-Object { -not $_.HasExited } | ForEach-Object Id)
    if ($stuck.Count -gt 0) {
        throw "Blocked: target process PID(s) [$($stuck -join ', ')] at '$NormalizedTarget' did not exit gracefully within ${TimeoutSeconds}s. Refusing to force-kill; original package preserved."
    }

    $after = Inspect-SameNameProcesses $NormalizedTarget
    if ($after.Unverifiable.Count -gt 0 -or $after.Matched.Count -gt 0) {
        throw "Blocked: target '$NormalizedTarget' is still occupied or unverifiable after graceful close. Original package preserved."
    }

    return [pscustomobject]@{ ClosedPids = @($closedPids); UntouchedOtherCount = $scan.OtherCount }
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

    $proc = $null

    try {
        $logPath = Join-Path $verifyHome 'logs\singularity.log'
        $start = New-DesktopStartInfo $ExePath $verifyHome
        $start.Environment['SINGULARITY_NO_TRAY'] = '1'
        # Caller filters can hide WARN/ERROR and the startup marker.
        [void]$start.Environment.Remove('SINGULARITY_LOG')
        [void]$start.Environment.Remove('RUST_LOG')
        $proc = [System.Diagnostics.Process]::Start($start)

        if (-not (Wait-DesktopReady $proc $logPath $ReadySeconds)) {
            if ($proc.HasExited) {
                throw "Verification launch exited early with code $($proc.ExitCode)."
            }
            throw "Verification launch timed out waiting for [desktop-ready] in '$logPath'."
        }

        try {
            # ParentProcessId can outlive its owner. Keep ambiguous timestamps, including WMI rounding.
            $earliest = $proc.StartTime.AddMilliseconds(-1)
            $children = @(Get-CimInstance -ClassName Win32_Process -Filter "ParentProcessId = $($proc.Id)" -ErrorAction Stop |
                Where-Object { $null -eq $_.CreationDate -or $_.CreationDate -ge $earliest })
        } catch {
            throw "Verification launch failed: unable to query child processes for PID $($proc.Id): $_"
        }
        $childCount = $children.Count
        if ($childCount -gt 0) {
            $childNames = ($children | ForEach-Object { "$($_.Name)($($_.ProcessId))" }) -join ', '
            throw "Verification launch spawned unexpected child process(es): $childNames"
        }

        if (-not (Request-WindowClose $proc ([Math]::Min(3, $GracefulSeconds))) -and -not $proc.HasExited) {
            throw "Verification launch did not expose a closable main window for graceful exit."
        }

        if (-not $proc.WaitForExit($GracefulSeconds * 1000)) {
            throw "Verification launch did not exit gracefully within ${GracefulSeconds}s."
        }
        $exitCode = $proc.ExitCode
        if ($exitCode -ne 0) {
            throw "Verification launch exited with non-zero code $exitCode."
        }

        if (-not (Test-Path -LiteralPath $logPath -PathType Leaf)) {
            throw "Verification log file is missing after exit: '$logPath'."
        }
        $logLines = [System.IO.File]::ReadAllLines($logPath)
        if (-not ($logLines | Where-Object { $_.Contains('[desktop-ready]') })) {
            throw "Verification log at '$logPath' does not contain [desktop-ready]."
        }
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
                if (-not $proc.HasExited) {
                    $proc.Kill()
                    [void]$proc.WaitForExit(5000)
                }
            } catch {
                Write-Warning "Failed to clean up verification process: $_"
            } finally {
                $proc.Dispose()
            }
        }
        Remove-DirWithRetry $verifyRoot
    }
}

function Format-FileDiagnostic([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return '' }
    $hashNote = try { "sha256=$(Get-Sha256 $Path)" } catch { "sha256=unreadable ($($_.Exception.Message))" }
    return "'$Path' ($hashNote)"
}

function Restore-VerifiedBackup([string]$TargetPath, [string]$BackupPath, [string]$FailedCopyPath, [string]$ExpectedOriginalHash) {
    $targetDiag = Format-FileDiagnostic $TargetPath
    $backupExists = Test-Path -LiteralPath $BackupPath -PathType Leaf
    if (-not $backupExists) {
        $surviving = if ($targetDiag) {
            "Preserved current file at $targetDiag."
        } else {
            "Target '$TargetPath' is also absent."
        }
        Write-Warning "Rollback skipped: backup '$BackupPath' is missing. $surviving"
        return
    }

    $backupHash = try { Get-Sha256 $BackupPath } catch {
        $targetNote = if ($targetDiag) { " target=$targetDiag" } else { '' }
        Write-Warning "Rollback aborted: unable to read backup '$BackupPath' ($($_.Exception.Message)). Preserved recoverable files: backup='$BackupPath'$targetNote."
        return
    }
    if ($backupHash -cne $ExpectedOriginalHash) {
        $targetNote = if ($targetDiag) { " target=$targetDiag" } else { '' }
        Write-Warning "Rollback aborted: backup '$BackupPath' hash ($backupHash) does not match original ($ExpectedOriginalHash). Preserved recoverable files: backup='$BackupPath'$targetNote."
        return
    }

    $restored = $false
    $lastErr = ''
    for ($i = 0; $i -lt 15; $i++) {
        try {
            if (Test-Path -LiteralPath $TargetPath -PathType Leaf) {
                [System.IO.File]::Replace($BackupPath, $TargetPath, $FailedCopyPath, $true)
            } else {
                [System.IO.File]::Move($BackupPath, $TargetPath)
            }
            $restored = $true
            break
        } catch {
            $lastErr = $_.Exception.Message
            if ($i -lt 14) { Start-Sleep -Milliseconds 150 }
        }
    }

    if (-not $restored) {
        $afterTargetDiag = Format-FileDiagnostic $TargetPath
        $targetNote = if ($afterTargetDiag) { " target=$afterTargetDiag" } else { '' }
        Write-Warning "Rollback failed for '$TargetPath' ($lastErr). Preserved recoverable files: backup='$BackupPath' (sha256=$backupHash)$targetNote."
        return
    }

    $restoredHash = Get-Sha256 $TargetPath
    if ($restoredHash -cne $ExpectedOriginalHash) {
        $failedNote = if (Test-Path -LiteralPath $FailedCopyPath -PathType Leaf) { " previousAttempt='$FailedCopyPath'" } else { '' }
        Write-Warning "Rollback restored '$TargetPath' but hash ($restoredHash) differed from original ($ExpectedOriginalHash).$failedNote"
        return
    }

    if (Test-Path -LiteralPath $FailedCopyPath -PathType Leaf) {
        Remove-Item -LiteralPath $FailedCopyPath -Force -ErrorAction SilentlyContinue
    }
}

function Remove-FileWithRetry([string]$FilePath) {
    if (-not (Test-Path -LiteralPath $FilePath -PathType Leaf)) { return $true }
    for ($i = 0; $i -lt 15; $i++) {
        try {
            Remove-Item -LiteralPath $FilePath -Force -ErrorAction Stop
            return $true
        } catch {
            if ($i -lt 14) { Start-Sleep -Milliseconds 150 }
        }
    }
    return $false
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
    Build-DesktopArtifact $repoRoot $BuildProfile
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
$rollbackFailedPath = "$normalizedTarget.failed-$runId.tmp"
$hadOriginal = Test-Path -LiteralPath $normalizedTarget -PathType Leaf
$originalHash = if ($hadOriginal) { Get-Sha256 $normalizedTarget } else { '' }
$targetHash = ''
$verify = $null

$installed = $false
try {
    Copy-Item -LiteralPath $resolvedSource -Destination $stagePath -Force -ErrorAction Stop
    $stagedHash = Get-Sha256 $stagePath
    if ($stagedHash -cne $sourceHash) {
        throw "Staged hash mismatch (expected $sourceHash, got $stagedHash)."
    }

    if ($hadOriginal) {
        # Atomic same-directory replacement keeps the target continuously available.
        [System.IO.File]::Replace($stagePath, $normalizedTarget, $backupPath, $true)
    } else {
        [System.IO.File]::Move($stagePath, $normalizedTarget)
    }
    $installed = $true

    $targetHash = Get-Sha256 $normalizedTarget
    if ($targetHash -cne $sourceHash) {
        $operation = if ($hadOriginal) { 'replace' } else { 'first install' }
        throw "Target hash mismatch after $operation (expected $sourceHash, got $targetHash)."
    }
    $verify = Test-IsolatedDesktopStartup $normalizedTarget $verifyParent $runId $ReadyTimeoutSeconds $GracefulTimeoutSeconds
} catch {
    $err = $_
    if ($installed) {
        if ($hadOriginal) {
            Restore-VerifiedBackup $normalizedTarget $backupPath $rollbackFailedPath $originalHash
        } elseif (-not (Remove-FileWithRetry $normalizedTarget)) {
            Write-Warning "First-install cleanup could not remove unverified file at '$normalizedTarget'."
        }
    }
    if (Test-Path -LiteralPath $stagePath -PathType Leaf) {
        Remove-Item -LiteralPath $stagePath -Force -ErrorAction SilentlyContinue
    }
    throw $err
}

# Verification succeeded: rollback scope is closed; never delete or roll back the verified target below.
if ($hadOriginal -and (Test-Path -LiteralPath $backupPath -PathType Leaf)) {
    try {
        Remove-Item -LiteralPath $backupPath -Force -ErrorAction Stop
    } catch {
        Write-Warning "Verified new package at '$normalizedTarget' was kept, but removing backup '$backupPath' failed: $_"
    }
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
