<#
.SYNOPSIS
    Run local quality checks aligned with .github/workflows/ci.yml.
.PARAMETER Scope
    Check scope: rust, desktop, size, arch, or all (default: all).
.PARAMETER Check
    Run in read-only mode without modifying working-tree files (cargo fmt --check).
.PARAMETER BaseRef
    Optional explicit Git base ref/commit for diff-based checks (size, GATE_DECISION, cargo-deny trigger).
    Fails immediately if the ref cannot be resolved.
.PARAMETER HeadRef
    Optional explicit Git head ref/commit. When set, diffs BaseRef..HeadRef without including working-tree edits.
.PARAMETER DirectBase
    Use BaseRef directly as the diff base instead of computing merge-base with HeadRef (handles non-ancestor push ranges).
.PARAMETER BaseUnknown
    Mark the CI diff base as unavailable; skips zero-delta claims, enforces conservative gate/scope, and still checks repo hard limits.
.PARAMETER BaseUnknownReason
    Optional explanation logged when -BaseUnknown is set.
.PARAMETER CiScopeOutput
    Optional file path (e.g. $env:GITHUB_OUTPUT) to write CI scope output (`rust=true|false`) from the same resolved diff range.
#>
[CmdletBinding()]
param(
    [ValidateSet('rust', 'desktop', 'size', 'arch', 'all')]
    [string]$Scope = 'all',

    [switch]$Check,

    [string]$BaseRef = '',

    [string]$HeadRef = '',

    [switch]$DirectBase,

    [switch]$BaseUnknown,

    [string]$BaseUnknownReason = '',

    [string]$CiScopeOutput = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'rust-source.ps1')

function Invoke-Step {
    param(
        [string]$Label,
        [scriptblock]$Command
    )
    Write-Host "==> $Label" -ForegroundColor Cyan
    $global:LASTEXITCODE = 0
    & $Command
    if ($LASTEXITCODE -ne 0) {
        throw "Check failed ($LASTEXITCODE): $Label"
    }
}

function Test-ProdSourcePath([string]$RelPath) {
    if (-not $RelPath) { return $false }
    $p = $RelPath.Replace('\', '/')
    if ($p -match '(^|/)(tests|target)(/|$)') { return $false }
    ($p -match '^crates/[^/]+/src/.+\.rs$' -and -not (Test-RustModuleTestFile $p)) -or
        ($p -eq 'crates/desktop/build.rs') -or
        ($p -match '^scripts/.+\.ps1$')
}

function Test-TestSourcePath([string]$RelPath) {
    if (-not $RelPath) { return $false }
    $p = $RelPath.Replace('\', '/')
    if ($p -match '(^|/)target(/|$)') { return $false }
    ($p -match '^crates/[^/]+/src/' -and (Test-RustModuleTestFile $p)) -or
        ($p -match '^crates/[^/]+/tests/.+\.rs$')
}

function Test-WorkflowPath([string]$RelPath) {
    if (-not $RelPath) { return $false }
    $p = $RelPath.Replace('\', '/')
    ($p -eq 'AGENTS.md') -or
        ($p -match '^scripts/.+\.ps1$') -or
        ($p -match '^\.agents/.+') -or
        ($p -match '^\.github/workflows/.+')
}

function Test-BusinessPath([string]$RelPath) {
    if (-not $RelPath) { return $false }
    $p = $RelPath.Replace('\', '/')
    $p -match '^crates/'
}

function Test-DepOrCiPath([string]$RelPath) {
    if (-not $RelPath) { return $false }
    $p = $RelPath.Replace('\', '/')
    ($p -match '(^|/)Cargo\.(toml|lock)$') -or
        ($p -match '^\.github/workflows/.+')
}

function Test-HighRiskPath([string]$RelPath) {
    if (-not $RelPath) { return $false }
    $p = $RelPath.Replace('\', '/')
    if (Test-TestSourcePath $p) { return $false }
    (Test-DepOrCiPath $p) -or
        ($p -match '^crates/protocol/') -or
        ($p -match '^crates/app/src/((local_ops|embedded|desktop|runtime)(/|\.rs$)|startup\.rs$)') -or
        ($p -match '^crates/agent/src/(agent|session|compaction|tools)/') -or
        ($p -match '^crates/mcp/src/') -or
        ($p -match '^crates/model/src/(messages|responses)(/|\.rs$)') -or
        ($p -match '^crates/desktop/src/(bridge|state|ui/dispatch)/') -or
        ($p -match '^scripts/.+\.ps1$')
}

function New-DiffBaseInfo([string]$Sha, [string]$Label, [string]$TestRef, [bool]$IsAncestor) {
    return [pscustomobject]@{
        Base         = $Sha
        BaseShort    = $Sha.Substring(0, [Math]::Min(12, $Sha.Length))
        DeltaLabel   = $Label
        TestDeltaRef = $TestRef
        IsAncestor   = $IsAncestor
    }
}

function Get-GitDiffBase([string]$HeadSha, [string]$ExplicitBaseRef, [bool]$UseDirectBase) {
    $trimmedExplicit = if ($null -ne $ExplicitBaseRef) { $ExplicitBaseRef.Trim() } else { '' }
    if ($trimmedExplicit) {
        $resolved = (& git rev-parse --verify "${trimmedExplicit}^{commit}" 2>$null)
        if ($LASTEXITCODE -ne 0 -or -not $resolved) {
            throw "Invalid -BaseRef '$trimmedExplicit': Git commit or ref could not be resolved."
        }
        $resolvedSha = ([string]$resolved).Trim()
        $null = & git merge-base --is-ancestor $resolvedSha $HeadSha 2>$null
        $isAncestor = ($LASTEXITCODE -eq 0)
        $global:LASTEXITCODE = 0

        if ($UseDirectBase) {
            $label = if ($isAncestor) { "Explicit direct delta vs $trimmedExplicit" } else { "Non-ancestor direct delta vs $trimmedExplicit" }
            return New-DiffBaseInfo $resolvedSha $label $trimmedExplicit $isAncestor
        }
        if ($isAncestor) {
            return New-DiffBaseInfo $resolvedSha "Explicit delta vs $trimmedExplicit" $trimmedExplicit $true
        }
        $mb = (& git merge-base $resolvedSha $HeadSha 2>$null)
        $hasMb = ($LASTEXITCODE -eq 0 -and $mb)
        $global:LASTEXITCODE = 0
        $baseSha = if ($hasMb) { ([string]$mb).Trim() } else { $resolvedSha }
        $label = if ($hasMb) {
            "Explicit delta vs $trimmedExplicit (merge-base)"
        } else {
            "Non-ancestor direct delta vs $trimmedExplicit (no common ancestor)"
        }
        return New-DiffBaseInfo $baseSha $label $trimmedExplicit $hasMb
    }

    $candidates = [System.Collections.Generic.List[string]]::new()
    if ($env:GITHUB_BASE_REF) {
        $baseRef = $env:GITHUB_BASE_REF.Trim()
        if ($baseRef) {
            $candidates.Add("origin/$baseRef")
            $candidates.Add($baseRef)
        }
    }
    $candidates.Add('origin/main')
    $candidates.Add('main')

    $foundMergeBase = $false
    foreach ($ref in $candidates) {
        $null = & git rev-parse --verify "${ref}^{commit}" 2>$null
        if ($LASTEXITCODE -eq 0) {
            $mb = (& git merge-base $ref $HeadSha 2>$null)
            if ($LASTEXITCODE -eq 0 -and $mb) {
                $foundMergeBase = $true
                $mbSha = ([string]$mb).Trim()
                if ($mbSha -cne $HeadSha) {
                    return New-DiffBaseInfo $mbSha "Branch/unpushed delta vs $ref" $ref $true
                }
                break
            }
        }
    }

    if (-not $foundMergeBase) {
        $prev = (& git rev-parse --verify "${HeadSha}~1^{commit}" 2>$null)
        if ($LASTEXITCODE -eq 0 -and $prev) {
            return New-DiffBaseInfo ([string]$prev).Trim() 'Fallback delta vs HEAD~1 (shallow/no base ref)' 'HEAD~1' $true
        }
    }

    $global:LASTEXITCODE = 0
    return New-DiffBaseInfo $HeadSha 'Working-tree delta vs HEAD' 'HEAD' $true
}

$script:CachedGitChangeSet = $null

function Get-GitChangeSet([string]$ExplicitBaseRef) {
    if ($null -ne $script:CachedGitChangeSet) {
        return $script:CachedGitChangeSet
    }
    if ($BaseUnknown) {
        $reason = if ($BaseUnknownReason -and $BaseUnknownReason.Trim()) {
            $BaseUnknownReason.Trim()
        } else {
            'base commit unavailable'
        }
        $script:CachedGitChangeSet = [pscustomobject]@{
            Available = $false
            Unknown   = $true
            Reason    = $reason
            AllPaths  = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
        }
        return $script:CachedGitChangeSet
    }
    if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
        if ($ExplicitBaseRef -and $ExplicitBaseRef.Trim()) {
            throw "Cannot resolve -BaseRef '$ExplicitBaseRef': 'git' is not available."
        }
        $script:CachedGitChangeSet = [pscustomobject]@{ Available = $false; Unknown = $false; Reason = 'git unavailable' }
        return $script:CachedGitChangeSet
    }

    $trimmedHead = if ($null -ne $HeadRef) { $HeadRef.Trim() } else { '' }
    $headSpec = if ($trimmedHead) { $trimmedHead } else { 'HEAD' }
    $headRef = (& git rev-parse --verify "${headSpec}^{commit}" 2>$null)
    if ($LASTEXITCODE -ne 0 -or -not $headRef) {
        if ($trimmedHead) {
            throw "Invalid -HeadRef '$trimmedHead': Git commit or ref could not be resolved."
        }
        if ($ExplicitBaseRef -and $ExplicitBaseRef.Trim()) {
            throw "Cannot resolve -BaseRef '$ExplicitBaseRef': HEAD is not a valid Git commit."
        }
        $global:LASTEXITCODE = 0
        $script:CachedGitChangeSet = [pscustomobject]@{ Available = $false; Unknown = $false; Reason = 'HEAD unavailable' }
        return $script:CachedGitChangeSet
    }
    $headSha = ([string]$headRef).Trim()
    $headShort = $headSha.Substring(0, [Math]::Min(12, $headSha.Length))
    $includesWorkingTree = [string]::IsNullOrEmpty($trimmedHead)

    $baseInfo = Get-GitDiffBase $headSha $ExplicitBaseRef $DirectBase.IsPresent
    $diffBase = $baseInfo.Base
    $gitOpts = @('-c', 'core.quotepath=false', '-c', 'core.safecrlf=false')
    $numstat = if ($includesWorkingTree) {
        @(& git @gitOpts diff --numstat --no-renames $diffBase)
    } else {
        @(& git @gitOpts diff --numstat --no-renames $diffBase $headSha)
    }
    if ($LASTEXITCODE -ne 0) {
        throw "git diff --numstat failed against base '$diffBase'."
    }
    $added = if ($includesWorkingTree) {
        @(& git @gitOpts diff --name-only --no-renames --diff-filter=A $diffBase)
    } else {
        @(& git @gitOpts diff --name-only --no-renames --diff-filter=A $diffBase $headSha)
    }
    if ($LASTEXITCODE -ne 0) {
        throw "git diff --diff-filter=A failed against base '$diffBase'."
    }
    $untracked = if ($includesWorkingTree) {
        $u = @(& git @gitOpts ls-files --others --exclude-standard)
        if ($LASTEXITCODE -ne 0) {
            throw 'git ls-files --others failed.'
        }
        $u
    } else {
        @()
    }
    $allPaths = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($line in $numstat) {
        $parts = $line -split "`t", 3
        if ($parts.Count -eq 3 -and $parts[2]) { $null = $allPaths.Add($parts[2].Replace('\', '/')) }
    }
    foreach ($rel in $untracked) {
        if ($rel) { $null = $allPaths.Add($rel.Replace('\', '/')) }
    }
    $global:LASTEXITCODE = 0
    $script:CachedGitChangeSet = [pscustomobject]@{
        Available           = $true
        Unknown             = $false
        Reason              = ''
        Base                = $diffBase
        BaseShort           = $baseInfo.BaseShort
        Head                = $headSha
        HeadShort           = $headShort
        DeltaLabel          = $baseInfo.DeltaLabel
        TestDeltaRef        = $baseInfo.TestDeltaRef
        IsAncestor          = $baseInfo.IsAncestor
        IncludesWorkingTree = $includesWorkingTree
        Numstat             = $numstat
        Added               = $added
        Untracked           = $untracked
        AllPaths            = $allPaths
    }
    return $script:CachedGitChangeSet
}

function Get-RepoRelativePath([string]$BaseDir, [string]$FullPath) {
    $prefix = $BaseDir.TrimEnd('\', '/') + [System.IO.Path]::DirectorySeparatorChar
    if ($FullPath.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase)) {
        return $FullPath.Substring($prefix.Length).Replace('\', '/')
    }
    return $FullPath.Replace('\', '/')
}

function Invoke-SizeCheck {
    $warnLines = 600
    $maxLines = 800
    $testFileWarnLines = 800
    $testDeltaWarnLines = 150
    $prodNetPruneNoteLines = 150
    $batchFileWarnCount = 20
    $batchNetWarnLines = 500

    $roots = @(@('crates', 'scripts') | Where-Object { Test-Path -LiteralPath $_ })
    $files = @(Get-ChildItem -Path $roots -Recurse -File | ForEach-Object {
        $rel = Get-RepoRelativePath $repoRoot $_.FullName
        if (Test-ProdSourcePath $rel) {
            [pscustomobject]@{ Path = $rel; Lines = [System.IO.File]::ReadAllLines($_.FullName).Length }
        }
    })
    $totalLines = [int]($files | Measure-Object -Property Lines -Sum).Sum
    $largest = $files | Sort-Object Lines -Descending | Select-Object -First 1
    $largestText = if ($largest) { "$($largest.Path): $($largest.Lines)/$maxLines" } else { 'none' }
    Write-Host "  Production source: $($files.Count) files, $totalLines lines (largest: $largestText)"

    $testRoots = @(@('crates') | Where-Object { Test-Path -LiteralPath $_ })
    $testFiles = @(if ($testRoots.Count -gt 0) {
        Get-ChildItem -Path $testRoots -Recurse -File | ForEach-Object {
            $rel = Get-RepoRelativePath $repoRoot $_.FullName
            if (Test-TestSourcePath $rel) {
                [pscustomobject]@{ Path = $rel; Lines = [System.IO.File]::ReadAllLines($_.FullName).Length }
            }
        }
    })
    $totalTestLines = if ($testFiles.Count -gt 0) { [int]($testFiles | Measure-Object -Property Lines -Sum).Sum } else { 0 }
    $largestTest = $testFiles | Sort-Object Lines -Descending | Select-Object -First 1
    $largestTestText = if ($largestTest) { "$($largestTest.Path): $($largestTest.Lines)/$testFileWarnLines" } else { 'none' }
    Write-Host "  Test source: $($testFiles.Count) files, $totalTestLines lines (largest: $largestTestText)"

    $net = 0; $testNet = 0; $changedProdFiles = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    $hasBusinessChange = $false; $hasWorkflowChange = $false
    $hasHighRiskChange = $false; $hasDepOrCiChange = $false

    $changeSet = Get-GitChangeSet $BaseRef
    if ($changeSet.Available) {
        $ins = 0; $del = 0; $newFiles = 0
        $testIns = 0; $testDel = 0; $newTestFiles = 0
        foreach ($line in $changeSet.Numstat) {
            $parts = $line -split "`t", 3
            if ($parts.Count -ne 3) { continue }
            $rel = $parts[2]
            if (Test-BusinessPath $rel) { $hasBusinessChange = $true }
            if (Test-WorkflowPath $rel) { $hasWorkflowChange = $true }
            if (Test-HighRiskPath $rel) { $hasHighRiskChange = $true }
            if (Test-DepOrCiPath $rel) { $hasDepOrCiChange = $true }
            if ($parts[0] -match '^\d+$') {
                if (Test-ProdSourcePath $rel) {
                    $ins += [int]$parts[0]; $del += [int]$parts[1]
                    $null = $changedProdFiles.Add($rel)
                } elseif (Test-TestSourcePath $rel) {
                    $testIns += [int]$parts[0]; $testDel += [int]$parts[1]
                }
            }
        }
        foreach ($rel in $changeSet.Added) {
            if (Test-ProdSourcePath $rel) { $newFiles++; $null = $changedProdFiles.Add($rel) }
            elseif (Test-TestSourcePath $rel) { $newTestFiles++ }
        }
        foreach ($rel in $changeSet.Untracked) {
            if (Test-BusinessPath $rel) { $hasBusinessChange = $true }
            if (Test-WorkflowPath $rel) { $hasWorkflowChange = $true }
            if (Test-HighRiskPath $rel) { $hasHighRiskChange = $true }
            if (Test-DepOrCiPath $rel) { $hasDepOrCiChange = $true }
            if (Test-ProdSourcePath $rel) {
                $newFiles++
                $null = $changedProdFiles.Add($rel)
                $ins += [System.IO.File]::ReadAllLines((Join-Path $repoRoot $rel)).Length
            } elseif (Test-TestSourcePath $rel) {
                $newTestFiles++
                $testIns += [System.IO.File]::ReadAllLines((Join-Path $repoRoot $rel)).Length
            }
        }
        $wtFlag = if ($changeSet.IncludesWorkingTree) { 'yes' } else { 'no' }
        Write-Host "  Diff base: $($changeSet.BaseShort) -> $($changeSet.HeadShort) ($($changeSet.DeltaLabel); includes working tree: $wtFlag)"
        Write-Host "  Changed files (no-renames): $($changeSet.AllPaths.Count)"
        $net = $ins - $del
        $netText = if ($net -gt 0) { "+$net" } else { "$net" }
        Write-Host "  $($changeSet.DeltaLabel): +$ins / -$del (net $netText), touched prod files: $($changedProdFiles.Count), new files: $newFiles"

        $testNet = $testIns - $testDel
        $testNetText = if ($testNet -gt 0) { "+$testNet" } else { "$testNet" }
        Write-Host "  Test delta vs $($changeSet.TestDeltaRef): +$testIns / -$testDel (net $testNetText), new test files: $newTestFiles"
    } elseif ($changeSet.Unknown) {
        $hasHighRiskChange = $true
        $hasDepOrCiChange = $true
        Write-Host "  Diff base: unknown ($($changeSet.Reason)); diff delta unavailable, applying conservative gate." -ForegroundColor Yellow
    }

    $overWarn = @($files | Where-Object { $_.Lines -gt $warnLines -and $_.Lines -le $maxLines } | Sort-Object Lines -Descending)
    if ($overWarn.Count -gt 0) {
        Write-Host "  Note: $($overWarn.Count) production source file(s) above the ~$warnLines-line soft guideline (not a limit; do not shrink mechanically; hard limit: $maxLines):" -ForegroundColor Yellow
        foreach ($item in $overWarn) {
            Write-Host "    $($item.Path) ($($item.Lines) > $warnLines)" -ForegroundColor Yellow
        }
    }

    $overTestWarn = @($testFiles | Where-Object { $_.Lines -gt $testFileWarnLines } | Sort-Object Lines -Descending)
    if ($overTestWarn.Count -gt 0) {
        Write-Host "  Warning: $($overTestWarn.Count) test file(s) exceed $testFileWarnLines-line review threshold (check docs/development.md test retention standard):" -ForegroundColor Yellow
        foreach ($item in $overTestWarn) {
            Write-Host "    $($item.Path) ($($item.Lines) > $testFileWarnLines)" -ForegroundColor Yellow
        }
    }

    if ($testNet -gt $testDeltaWarnLines) {
        Write-Host "  Warning: Test net delta (+$testNet > +$testDeltaWarnLines lines); verify user confirmation and docs/development.md test retention standard." -ForegroundColor Yellow
    }

    if ($net -gt $prodNetPruneNoteLines -and $net -le $batchNetWarnLines) {
        Write-Host "  Note: Production net delta (+$net > +$prodNetPruneNoteLines lines); review diff for removable defensive code, one-off wrappers, or stale branches." -ForegroundColor Yellow
    }

    if ($changedProdFiles.Count -gt $batchFileWarnCount -or $net -gt $batchNetWarnLines) {
        Write-Host "  Warning: Large change batch ($($changedProdFiles.Count) prod files, net $netText lines; $($changeSet.DeltaLabel); threshold: >$batchFileWarnCount files or >+$batchNetWarnLines lines). Review diff for removable bloat or split by topic." -ForegroundColor Yellow
    }

    if ($hasBusinessChange -and $hasWorkflowChange) {
        Write-Host "  Warning: Mixed business code and workflow/rule changes (AGENTS.md / scripts / .agents / .github/workflows); keep single-topic commits separate." -ForegroundColor Yellow
    }

    # Path-based minimums only. Assess behavior and rollback risk in wf-dev.
    $reviewFlag = $hasHighRiskChange.ToString().ToLowerInvariant()
    $prFlag = $hasDepOrCiChange.ToString().ToLowerInvariant()
    if ($changeSet.Unknown) {
        Write-Host '  Diff range unknown; cannot claim zero risk (conservative review/PR flags enabled).'
    } else {
        Write-Host '  Path-based minimums only; assess behavior and rollback risk separately.'
    }
    Write-Host "GATE_DECISION: review_required=$reviewFlag pr_required=$prFlag"

    if ($CiScopeOutput) {
        Write-CiScopeOutput $changeSet $CiScopeOutput
    }

    $overLimit = @($files | Where-Object { $_.Lines -gt $maxLines } | Sort-Object Lines -Descending)
    if ($overLimit.Count -gt 0) {
        foreach ($item in $overLimit) {
            Write-Host "  $($item.Path) ($($item.Lines) > $maxLines)" -ForegroundColor Red
        }
        Write-Host "  FIX FOR AGENT: Split oversized file(s) along cohesive module/responsibility boundaries rather than mechanically compacting formatting." -ForegroundColor Yellow
        throw "Production source files exceed $maxLines-line hard limit ($($overLimit.Count) file(s))."
    }
}

function Invoke-WorkspaceDagCheck {
    $allowedEdges = @{
        app_core = @()
        protocol = @()
        model    = @('app_core', 'protocol')
        mcp      = @('app_core', 'protocol')
        agent    = @('app_core', 'protocol', 'model', 'mcp')
        app      = @('app_core', 'protocol', 'model', 'mcp', 'agent')
        desktop  = @('app', 'app_core', 'protocol')
    }
    $raw = (& cargo metadata --locked --no-deps --format-version 1) -join "`n"
    if ($LASTEXITCODE -ne 0) {
        throw "cargo metadata failed ($LASTEXITCODE)"
    }
    $meta = $raw | ConvertFrom-Json
    $workspaceNames = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    foreach ($pkg in @($meta.packages)) { $null = $workspaceNames.Add([string]$pkg.name) }

    $violations = [System.Collections.Generic.List[string]]::new()
    foreach ($pkg in @($meta.packages)) {
        $name = [string]$pkg.name
        if (-not $allowedEdges.ContainsKey($name)) {
            $violations.Add("unexpected workspace crate '$name'")
            continue
        }
        $allowed = @($allowedEdges[$name])
        $seen = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
        foreach ($dep in @($pkg.dependencies)) {
            $depName = [string]$dep.name
            $depKind = if ($null -ne $dep.kind -and [string]$dep.kind) { [string]$dep.kind } else { 'normal' }
            if ($workspaceNames.Contains($depName) -and $seen.Add("${depName}|${depKind}") -and ($depName -cnotin $allowed)) {
                $allowedText = if ($allowed.Count -gt 0) { $allowed -join ', ' } else { 'none' }
                $violations.Add("forbidden workspace $depKind dependency: $name -> $depName (allowed: $allowedText)")
            }
        }
    }
    foreach ($expected in $allowedEdges.Keys) {
        if (-not $workspaceNames.Contains($expected)) {
            $violations.Add("missing expected workspace crate '$expected'")
        }
    }
    if ($violations.Count -gt 0) {
        foreach ($v in $violations) { Write-Host "  $v" -ForegroundColor Red }
        Write-Host "  FIX FOR AGENT: Respect workspace DAG (desktop -> app -> agent -> {model, mcp} -> {app_core, protocol}) across normal, dev, and build dependencies; move shared types to protocol or app_core." -ForegroundColor Yellow
        throw "Workspace crate-DAG check failed ($($violations.Count) violation(s))."
    }
    Write-Host "  Workspace crate DAG verified ($($workspaceNames.Count) crates)"
}

function ConvertTo-GfmHeadingSlug([string]$Heading) {
    $text = $Heading.Trim()
    $text = [regex]::Replace($text, '\[([^\]]+)\]\([^)]*\)', '$1')
    $text = [regex]::Replace($text, '<[^>]+>', '')
    $text = $text -replace '[`*~]', ''
    $text = $text -replace '(?<![\p{L}\p{N}_])_+|_+(?![\p{L}\p{N}_])', ''
    $text = $text.Trim().ToLowerInvariant()
    $text = [regex]::Replace($text, '[^\p{L}\p{N}\s_-]', '')
    return ($text -replace ' ', '-')
}

function Get-MarkdownHeadingSlugs([string]$FilePath) {
    $slugs = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    $counts = @{}
    $inFence = $false
    foreach ($line in [System.IO.File]::ReadAllLines($FilePath)) {
        if ($line -match '^\s{0,3}(`{3,}|~{3,})') {
            $inFence = -not $inFence
            continue
        }
        if ($inFence) { continue }
        $hm = [regex]::Match($line, '^\s{0,3}#{1,6}\s+(.+?)\s*#*\s*$')
        if (-not $hm.Success) { continue }
        $baseSlug = ConvertTo-GfmHeadingSlug $hm.Groups[1].Value
        if (-not $baseSlug) { continue }
        if ($counts.ContainsKey($baseSlug)) {
            $counts[$baseSlug]++
            $null = $slugs.Add("$baseSlug-$($counts[$baseSlug])")
        } else {
            $counts[$baseSlug] = 0
            $null = $slugs.Add($baseSlug)
        }
    }
    return $slugs
}

function Invoke-DocMapParityCheck {
    $issues = [System.Collections.Generic.List[string]]::new()

    $archPath = Join-Path $repoRoot 'architecture.html'
    $archLines = [System.IO.File]::ReadAllLines($archPath)
    $archRefCount = 0
    $archSeen = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    for ($i = 0; $i -lt $archLines.Length; $i++) {
        foreach ($m in [regex]::Matches($archLines[$i], '(?:crates|scripts|docs)/[A-Za-z0-9_./-]+\.[A-Za-z0-9]+')) {
            $rel = $m.Value
            if ($archSeen.Add($rel)) { $archRefCount++ }
            if (-not (Test-Path -LiteralPath (Join-Path $repoRoot $rel) -PathType Leaf)) {
                $issues.Add("architecture.html:$($i + 1) references missing file '$rel'")
            }
        }
    }

    $mdFiles = @()
    foreach ($rootDoc in @('README.md', 'AGENTS.md')) {
        $docPath = Join-Path $repoRoot $rootDoc
        if (Test-Path -LiteralPath $docPath -PathType Leaf) { $mdFiles += $docPath }
    }
    $docsDir = Join-Path $repoRoot 'docs'
    if (Test-Path -LiteralPath $docsDir -PathType Container) {
        $mdFiles += @(Get-ChildItem -Path $docsDir -Filter '*.md' -File | ForEach-Object { $_.FullName })
    }
    $skillsDir = Join-Path $repoRoot '.agents/skills'
    if (Test-Path -LiteralPath $skillsDir -PathType Container) {
        $mdFiles += @(Get-ChildItem -Path $skillsDir -Filter '*.md' -Recurse -File | ForEach-Object { $_.FullName })
    }
    $slugCache = @{}
    foreach ($mf in $mdFiles) {
        $baseDir = Split-Path -Parent $mf
        $relMd = Get-RepoRelativePath $repoRoot $mf
        $mdLines = [System.IO.File]::ReadAllLines($mf)
        $inFence = $false
        for ($i = 0; $i -lt $mdLines.Length; $i++) {
            if ($mdLines[$i] -match '^\s{0,3}(`{3,}|~{3,})') {
                $inFence = -not $inFence
                continue
            }
            if ($inFence) { continue }
            $scanLine = [regex]::Replace($mdLines[$i], '`[^`]*`', 'CODE')
            foreach ($m in [regex]::Matches($scanLine, '\[[^\]]+\]\(([^)#]*)(?:#([^)]+))?\)')) {
                $target = $m.Groups[1].Value.Trim()
                $anchor = if ($m.Groups[2].Success) { $m.Groups[2].Value.Trim() } else { '' }
                if (-not $target -and -not $anchor) { continue }
                if ($target -match '^(?:https?://|mailto:|file://)') { continue }
                $resolved = if ($target) { [System.IO.Path]::GetFullPath((Join-Path $baseDir $target)) } else { [System.IO.Path]::GetFullPath($mf) }
                if ($target -and -not (Test-Path -LiteralPath $resolved)) {
                    $issues.Add("${relMd}:$($i + 1) has broken relative link '$target'")
                    continue
                }
                if ($anchor -and $resolved.EndsWith('.md', [System.StringComparison]::OrdinalIgnoreCase) -and (Test-Path -LiteralPath $resolved -PathType Leaf)) {
                    $cacheKey = $resolved.ToLowerInvariant()
                    if (-not $slugCache.ContainsKey($cacheKey)) {
                        $slugCache[$cacheKey] = Get-MarkdownHeadingSlugs $resolved
                    }
                    $decodedAnchor = [System.Uri]::UnescapeDataString($anchor).ToLowerInvariant()
                    if (-not $slugCache[$cacheKey].Contains($decodedAnchor)) {
                        $issues.Add("${relMd}:$($i + 1) has broken anchor '#$anchor' in '$(Get-RepoRelativePath $repoRoot $resolved)'")
                    }
                }
            }
        }
    }

    if ($issues.Count -gt 0) {
        foreach ($issue in $issues) { Write-Host "  $issue" -ForegroundColor Red }
        throw "Documentation/map parity check failed ($($issues.Count) issue(s))."
    }
    Write-Host "  Doc/map parity verified ($archRefCount arch refs, $($mdFiles.Count) markdown docs)"
}

function Invoke-VersionAndSchemaPinCheck {
    $issues = [System.Collections.Generic.List[string]]::new()

    $cargoText = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'Cargo.toml')).Replace("`r`n", "`n")
    $cargoMatch = [regex]::Match($cargoText, '(?ms)^\[workspace\.package\]\s*(?:[^\[]*?)^version\s*=\s*"([^"]+)"')
    if (-not $cargoMatch.Success -or $cargoMatch.Groups[1].Value -cne '0.1.0') {
        $found = if ($cargoMatch.Success) { $cargoMatch.Groups[1].Value } else { '<missing>' }
        $issues.Add("Cargo.toml [workspace.package].version must stay pinned at '0.1.0' (found '$found')")
    }

    $storeText = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'crates/agent/src/session/store.rs')).Replace("`r`n", "`n")
    $dbMatch = [regex]::Match($storeText, '(?m)^\s*const\s+DATABASE_VERSION\s*:\s*u32\s*=\s*(\d+)\s*;')
    if (-not $dbMatch.Success -or $dbMatch.Groups[1].Value -cne '1') {
        $found = if ($dbMatch.Success) { $dbMatch.Groups[1].Value } else { '<missing>' }
        $issues.Add("crates/agent/src/session/store.rs DATABASE_VERSION must stay pinned at 1 (found '$found')")
    }

    if ($issues.Count -gt 0) {
        foreach ($issue in $issues) { Write-Host "  $issue" -ForegroundColor Red }
        throw "Version/schema pin check failed ($($issues.Count) issue(s))."
    }
    Write-Host "  Version (0.1.0) and SQLite schema (v1) pins verified"
}

function Get-LineNumberAt([string]$Text, [int]$Index) {
    if ($Index -le 0) { return 1 }
    return ([regex]::Matches($Text.Substring(0, $Index), "`n").Count + 1)
}

. (Join-Path $PSScriptRoot 'check-arch.ps1')

function Write-CiScopeOutput([object]$ChangeSet, [string]$OutputFile) {
    $runRust = $false
    if (-not $ChangeSet.Available) {
        $reason = if ($ChangeSet.Reason) { $ChangeSet.Reason } else { 'diff unavailable' }
        Write-Host "  Changed scope: unknown ($reason); falling back to full CI." -ForegroundColor Yellow
        $runRust = $true
    } else {
        $sortedPaths = @($ChangeSet.AllPaths | Sort-Object)
        Write-Host "  Changed files ($($sortedPaths.Count)):"
        foreach ($p in $sortedPaths) {
            Write-Host "    $p"
            if ($p -match '^((README\.md|AGENTS\.md|LICENSE|\.gitignore|architecture\.html)$|(docs|\.agents|\.reviews)/)') {
                continue
            }
            $runRust = $true
        }
    }
    $rustOut = if ($runRust) { 'true' } else { 'false' }
    Write-Host "Scope outputs: rust=$rustOut"
    Add-Content -LiteralPath $OutputFile -Value "rust=$rustOut"
}

function Test-CargoManifestOrLockChanged {
    $changeSet = Get-GitChangeSet $BaseRef
    if (-not $changeSet.Available) { return [bool]$changeSet.Unknown }
    foreach ($rel in $changeSet.AllPaths) {
        if ($rel -match '(^|/)Cargo\.(toml|lock)$') {
            return $true
        }
    }
    return $false
}

Push-Location $repoRoot
try {
    if (($BaseRef -and $BaseRef.Trim()) -or ($HeadRef -and $HeadRef.Trim())) {
        $null = Get-GitChangeSet $BaseRef
    }
    if ($Scope -in @('rust', 'desktop', 'size', 'all')) {
        Invoke-Step 'Check production source size (soft guideline ~600, hard limit <= 800 lines)' {
            Invoke-SizeCheck
        }
    }

    if ($Scope -in @('arch', 'rust', 'desktop', 'all')) {
        Invoke-Step 'Verify Rust workspace crate DAG' {
            Invoke-WorkspaceDagCheck
        }
        Invoke-Step 'Verify no inline tests in production Rust sources' {
            Invoke-RustInlineTestGuardCheck
        }
        Invoke-Step 'Verify architecture map and doc links' {
            Invoke-DocMapParityCheck
        }
        Invoke-Step 'Verify version and SQLite schema pins' {
            Invoke-VersionAndSchemaPinCheck
        }
    }

    if ($Scope -eq 'desktop') {
        if ($Check) {
            Invoke-Step 'Check Rust desktop formatting' {
                cargo fmt -p desktop -- --check
            }
        } else {
            Invoke-Step 'Format Rust desktop crate' {
                cargo fmt -p desktop
            }
        }
        Invoke-Step 'Clippy desktop crate (CI flags)' {
            cargo clippy -p desktop --all-targets --all-features --locked --no-deps -- -D warnings
        }
        Invoke-Step 'Run desktop unit tests' {
            cargo test -p desktop --locked
        }
    }

    if ($Scope -in @('rust', 'all')) {
        if ($Check) {
            Invoke-Step 'Check Rust workspace formatting' {
                cargo fmt --all -- --check
            }
        } else {
            Invoke-Step 'Format Rust workspace' {
                cargo fmt --all
            }
        }
        Invoke-Step 'Clippy Rust workspace (CI flags)' {
            cargo clippy --workspace --all-targets --all-features --locked --no-deps -- -D warnings
        }
        Invoke-Step 'Run Rust workspace tests' {
            cargo test --workspace --locked
        }
        $cargoDepsChanged = Test-CargoManifestOrLockChanged
        if ($cargoDepsChanged) {
            if (Get-Command cargo-deny -ErrorAction SilentlyContinue) {
                Invoke-Step 'Check Cargo supply-chain policy (cargo-deny)' {
                    cargo deny --workspace --all-features --locked check advisories bans licenses sources
                }
            } else {
                Write-Host "  Warning: 'cargo-deny' is not installed; skipping local supply-chain check (CI enforces it). Install with: cargo install cargo-deny --locked" -ForegroundColor Yellow
            }
        }
    }

    if ($IsWindows -and $Scope -in @('desktop', 'all')) {
        Invoke-Step 'Build native desktop binary' {
            if ($Scope -eq 'all') {
                cargo build --workspace --bin singularity-desktop --locked
            } else {
                cargo build -p desktop --bin singularity-desktop --locked
            }
        }
    }

    Write-Host "All requested checks passed ($Scope)." -ForegroundColor Green
}
finally {
    Pop-Location
}
