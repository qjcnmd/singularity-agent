<#
.SYNOPSIS
    Run local quality checks aligned with .github/workflows/ci.yml.
.PARAMETER Scope
    Check scope: rust, protocol, desktop, size, arch, or all (default: all).
.PARAMETER SkipE2E
    Skip the desktop WebView2 Playwright smoke test in desktop/all scopes.
.PARAMETER Check
    Run in read-only mode without modifying working-tree files (cargo fmt --check, export_types --check).
#>
[CmdletBinding()]
param(
    [ValidateSet('rust', 'protocol', 'desktop', 'size', 'arch', 'all')]
    [string]$Scope = 'all',

    [switch]$SkipE2E,

    [switch]$Check
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot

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
    if ($p -match '(^|/)(tests|e2e|node_modules|dist)(/|$)') { return $false }
    ($p -match '^crates/[^/]+/src/.+\.rs$' -and $p -notmatch '(^|/)property_tests\.rs$') -or
        ($p -eq 'crates/app/build.rs') -or
        ($p -eq 'crates/protocol/examples/export_types.rs') -or
        ($p -match '^apps/desktop/src/.+\.(ts|tsx)$' -and $p -ne 'apps/desktop/src/protocol.generated.ts') -or
        ($p -eq 'apps/desktop/vite.config.ts') -or
        ($p -match '^apps/desktop/scripts/.+\.mjs$') -or
        ($p -match '^apps/desktop/src/styles/.+\.css$') -or
        ($p -match '^scripts/.+\.ps1$')
}

function Test-TestSourcePath([string]$RelPath) {
    if (-not $RelPath) { return $false }
    $p = $RelPath.Replace('\', '/')
    if ($p -match '(^|/)(node_modules|dist)(/|$)') { return $false }
    ($p -match '^crates/[^/]+/src/(?:.+/)?property_tests\.rs$') -or
        ($p -match '^crates/[^/]+/tests/.+\.rs$') -or
        ($p -match '^apps/desktop/e2e/.+\.(mjs|js|ts)$')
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
    $p -match '^(crates|apps/desktop)/'
}

function Test-DepOrCiPath([string]$RelPath) {
    if (-not $RelPath) { return $false }
    $p = $RelPath.Replace('\', '/')
    ($p -match '(^|/)Cargo\.(toml|lock)$') -or
        ($p -match '^apps/desktop/package(-lock)?\.json$') -or
        ($p -match '^\.github/workflows/.+')
}

function Test-HighRiskPath([string]$RelPath) {
    if (-not $RelPath) { return $false }
    $p = $RelPath.Replace('\', '/')
    (Test-DepOrCiPath $p) -or
        ($p -match '^crates/protocol/') -or
        ($p -match '^crates/app/src/((gui|desktop|runtime)(/|\.rs$)|startup\.rs$)') -or
        ($p -match '^crates/agent/src/(agent|session|compaction)/') -or
        ($p -match '^crates/agent/src/tools/bash/') -or
        ($p -match '^crates/mcp/src/') -or
        ($p -match '^apps/desktop/(src/(sessionStore|appStore|sync|rpcClient)|vite\.config)\.ts$') -or
        ($p -match '^scripts/.+\.ps1$')
}

function Get-GitDiffBase([string]$HeadSha) {
    $candidates = [System.Collections.Generic.List[string]]::new()
    if ($env:GITHUB_BASE_REF) {
        $baseRef = $env:GITHUB_BASE_REF.Trim()
        if ($baseRef) {
            $candidates.Add("origin/$baseRef")
            $candidates.Add($baseRef)
        }
    }
    $candidates.Add('origin/main')

    $foundMergeBase = $false
    foreach ($ref in $candidates) {
        $null = & git rev-parse --verify $ref 2>$null
        if ($LASTEXITCODE -eq 0) {
            $mb = (& git merge-base $ref HEAD 2>$null)
            if ($LASTEXITCODE -eq 0 -and $mb) {
                $foundMergeBase = $true
                $mbSha = ([string]$mb).Trim()
                if ($mbSha -cne $HeadSha) {
                    return [pscustomobject]@{
                        Base         = $mbSha
                        DeltaLabel   = "Branch/unpushed delta vs $ref"
                        TestDeltaRef = $ref
                    }
                }
                break
            }
        }
    }

    if (-not $foundMergeBase) {
        $prev = (& git rev-parse --verify 'HEAD~1' 2>$null)
        if ($LASTEXITCODE -eq 0 -and $prev) {
            return [pscustomobject]@{
                Base         = ([string]$prev).Trim()
                DeltaLabel   = 'Fallback delta vs HEAD~1 (shallow/no base ref)'
                TestDeltaRef = 'HEAD~1'
            }
        }
    }

    $global:LASTEXITCODE = 0
    return [pscustomobject]@{
        Base         = 'HEAD'
        DeltaLabel   = 'Working-tree delta vs HEAD'
        TestDeltaRef = 'HEAD'
    }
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
    $batchFileWarnCount = 20
    $batchNetWarnLines = 500

    $roots = @(@('crates', 'apps/desktop/src', 'apps/desktop/vite.config.ts', 'apps/desktop/scripts', 'scripts') | Where-Object { Test-Path -LiteralPath $_ })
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

    $testRoots = @(@('crates', 'apps/desktop/e2e') | Where-Object { Test-Path -LiteralPath $_ })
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

    if (Get-Command git -ErrorAction SilentlyContinue) {
        $headRef = (& git rev-parse --verify HEAD 2>$null)
        if ($LASTEXITCODE -eq 0 -and $headRef) {
            $headSha = ([string]$headRef).Trim()
            $baseInfo = Get-GitDiffBase $headSha
            $diffBase = $baseInfo.Base
            $deltaLabel = $baseInfo.DeltaLabel
            $testDeltaRef = $baseInfo.TestDeltaRef
            $gitOpts = @('-c', 'core.quotepath=false', '-c', 'core.safecrlf=false')
            $ins = 0; $del = 0; $newFiles = 0
            $testIns = 0; $testDel = 0; $newTestFiles = 0
            foreach ($line in @(& git @gitOpts diff --numstat --no-renames $diffBase)) {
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
            foreach ($rel in @(& git @gitOpts diff --name-only --diff-filter=A $diffBase)) {
                if (Test-ProdSourcePath $rel) { $newFiles++; $null = $changedProdFiles.Add($rel) }
                elseif (Test-TestSourcePath $rel) { $newTestFiles++ }
            }
            foreach ($rel in @(& git @gitOpts ls-files --others --exclude-standard)) {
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
            $net = $ins - $del
            $netText = if ($net -gt 0) { "+$net" } else { "$net" }
            Write-Host "  ${deltaLabel}: +$ins / -$del (net $netText), touched prod files: $($changedProdFiles.Count), new files: $newFiles"

            $testNet = $testIns - $testDel
            $testNetText = if ($testNet -gt 0) { "+$testNet" } else { "$testNet" }
            Write-Host "  Test delta vs ${testDeltaRef}: +$testIns / -$testDel (net $testNetText), new test files: $newTestFiles"
        }
        $global:LASTEXITCODE = 0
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

    if ($changedProdFiles.Count -gt $batchFileWarnCount -or $net -gt $batchNetWarnLines) {
        Write-Host "  Warning: Large working-tree batch ($($changedProdFiles.Count) prod files, net $netText lines; threshold: >$batchFileWarnCount files or >+$batchNetWarnLines lines). Consider splitting by topic." -ForegroundColor Yellow
    }

    if ($hasBusinessChange -and $hasWorkflowChange) {
        Write-Host "  Warning: Mixed business code and workflow/rule changes (AGENTS.md / scripts / .agents / .github/workflows); keep single-topic commits separate." -ForegroundColor Yellow
    }

    $reviewRequired = $hasHighRiskChange -or ($net -gt 100) -or ($changedProdFiles.Count -gt 3)
    $prRequired = $hasDepOrCiChange -or ($net -gt 150) -or ($changedProdFiles.Count -gt 4)
    $reviewFlag = if ($reviewRequired) { 'true' } else { 'false' }
    $prFlag = if ($prRequired) { 'true' } else { 'false' }
    Write-Host "GATE_DECISION: review_required=$reviewFlag pr_required=$prFlag"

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
        Write-Host "  FIX FOR AGENT: Respect workspace DAG (app -> agent -> {model, mcp} -> {app_core, protocol}) across normal, dev, and build dependencies; move shared types to protocol or app_core." -ForegroundColor Yellow
        throw "Workspace crate-DAG check failed ($($violations.Count) violation(s))."
    }
    Write-Host "  Workspace crate DAG verified ($($workspaceNames.Count) crates)"
}

function Invoke-IdentityParityCheck {
    $rsText = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'crates/core/src/identity.rs')).Replace("`r`n", "`n")
    $tsText = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'apps/desktop/src/identity.ts')).Replace("`r`n", "`n")
    $pairs = @(
        @{ Rust = 'APP_NAME'; Ts = 'APP_NAME' }
    )
    $issues = [System.Collections.Generic.List[string]]::new()
    foreach ($pair in $pairs) {
        $rsMatch = [regex]::Match($rsText, "(?m)^\s*pub\s+const\s+$([regex]::Escape($pair.Rust))\s*:\s*&str\s*=\s*`"([^`"\r\n]*)`"\s*;")
        $tsMatch = [regex]::Match($tsText, "(?m)^\s*export\s+const\s+$([regex]::Escape($pair.Ts))(?:\s*:\s*\w+)?\s*=\s*(['`"])([^'`"\r\n]*)\1\s*;?\s*$")
        if (-not $rsMatch.Success) { $issues.Add("missing Rust constant $($pair.Rust) in crates/core/src/identity.rs") }
        if (-not $tsMatch.Success) { $issues.Add("missing TypeScript constant $($pair.Ts) in apps/desktop/src/identity.ts") }
        if ($rsMatch.Success -and $tsMatch.Success -and ($rsMatch.Groups[1].Value -cne $tsMatch.Groups[2].Value)) {
            $issues.Add("identity mismatch: Rust $($pair.Rust)='$($rsMatch.Groups[1].Value)' != TS $($pair.Ts)='$($tsMatch.Groups[2].Value)'")
        }
    }
    if ($issues.Count -gt 0) {
        foreach ($issue in $issues) { Write-Host "  $issue" -ForegroundColor Red }
        throw "Cross-language identity parity check failed ($($issues.Count) issue(s))."
    }
    Write-Host "  Cross-language identity constants verified ($($pairs.Count) pairs)"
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
    $hasReviewSchemaError = $false

    $archPath = Join-Path $repoRoot 'architecture.html'
    $archLines = [System.IO.File]::ReadAllLines($archPath)
    $archRefCount = 0
    $archSeen = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    for ($i = 0; $i -lt $archLines.Length; $i++) {
        foreach ($m in [regex]::Matches($archLines[$i], '(?:crates|apps/desktop|scripts|docs)/[A-Za-z0-9_./-]+\.[A-Za-z0-9]+')) {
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

    $reviewsDir = Join-Path $repoRoot '.reviews'
    $recentReviewCount = 0
    if (Test-Path -LiteralPath $reviewsDir -PathType Container) {
        $cutoff = (Get-Date).AddHours(-2)
        $shortHead = ''
        if (Get-Command git -ErrorAction SilentlyContinue) {
            $rawHead = (& git rev-parse --short HEAD 2>$null)
            if ($LASTEXITCODE -eq 0 -and $rawHead) { $shortHead = ([string]$rawHead).Trim() }
            $global:LASTEXITCODE = 0
        }
        $scopedReviews = @(Get-ChildItem -Path $reviewsDir -Filter '*.md' -File | Where-Object {
            ($_.LastWriteTime -ge $cutoff) -or
                ($shortHead -and ($_.Name -match "(?:^|[_-])$([regex]::Escape($shortHead))(?:[_-]|\.md$)"))
        })
        foreach ($rf in $scopedReviews) {
            $recentReviewCount++
            $relRf = Get-RepoRelativePath $repoRoot $rf.FullName
            $rfText = [System.IO.File]::ReadAllText($rf.FullName).Replace("`r`n", "`n")
            $fmMatch = [regex]::Match($rfText, '(?ms)\A---\n(.*?)\n---\n')
            $requiredFm = @('ts', 'reviewer', 'model', 'kind', 'round', 'head', 'verdict')
            $missingFm = @()
            if (-not $fmMatch.Success) {
                $missingFm = $requiredFm
            } else {
                foreach ($key in $requiredFm) {
                    if ($fmMatch.Groups[1].Value -notmatch "(?m)^${key}:\s*\S") { $missingFm += $key }
                }
            }
            if ($missingFm.Count -gt 0) {
                $issues.Add("$relRf is missing required YAML frontmatter field(s): $($missingFm -join ', ')")
                $hasReviewSchemaError = $true
            }
            if ($rfText -notmatch '(?m)^# Review Brief\b') {
                $issues.Add("$relRf is missing '# Review Brief' section")
                $hasReviewSchemaError = $true
            }
            if ($rfText -notmatch '(?m)^# Review Report\b') {
                $issues.Add("$relRf is missing '# Review Report' section")
                $hasReviewSchemaError = $true
            }
            if ($rfText -notmatch '(?m)^## Verdict\b') {
                $issues.Add("$relRf is missing '## Verdict' section")
                $hasReviewSchemaError = $true
            }
        }
    }

    if ($issues.Count -gt 0) {
        foreach ($issue in $issues) { Write-Host "  $issue" -ForegroundColor Red }
        if ($hasReviewSchemaError) {
            Write-Host "  FIX FOR AGENT: Ensure scoped .reviews/*.md files include YAML frontmatter (ts, reviewer, model, kind, round, head, verdict) plus '# Review Brief', '# Review Report', and '## Verdict' headings." -ForegroundColor Yellow
        }
        throw "Documentation/map parity check failed ($($issues.Count) issue(s))."
    }
    $reviewNote = if ($recentReviewCount -gt 0) { ", $recentReviewCount scoped review(s)" } else { '' }
    Write-Host "  Doc/map parity verified ($archRefCount arch refs, $($mdFiles.Count) markdown docs$reviewNote)"
}

function Invoke-VersionAndSchemaPinCheck {
    $issues = [System.Collections.Generic.List[string]]::new()

    $cargoText = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'Cargo.toml')).Replace("`r`n", "`n")
    $cargoMatch = [regex]::Match($cargoText, '(?ms)^\[workspace\.package\]\s*(?:[^\[]*?)^version\s*=\s*"([^"]+)"')
    if (-not $cargoMatch.Success -or $cargoMatch.Groups[1].Value -cne '0.1.0') {
        $found = if ($cargoMatch.Success) { $cargoMatch.Groups[1].Value } else { '<missing>' }
        $issues.Add("Cargo.toml [workspace.package].version must stay pinned at '0.1.0' (found '$found')")
    }

    $pkg = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'apps/desktop/package.json')) | ConvertFrom-Json
    if ([string]$pkg.version -cne '0.1.0') {
        $issues.Add("apps/desktop/package.json version must stay pinned at '0.1.0' (found '$($pkg.version)')")
    }
    foreach ($depName in @('katex', 'mermaid')) {
        $ver = [string]$pkg.dependencies.$depName
        if (-not $ver -or $ver -match '^[\^~*<>]') {
            $issues.Add("apps/desktop/package.json dependencies.$depName must be an exact pinned version without range prefix (found '$ver')")
        }
    }
    if ([string]$pkg.overrides.katex -cne '$katex') {
        $issues.Add("apps/desktop/package.json overrides.katex must equal '`$katex' so markdown plugin shares exact KaTeX version")
    }

    $tauri = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'crates/app/tauri.conf.json')) | ConvertFrom-Json
    if ([string]$tauri.version -cne '0.1.0') {
        $issues.Add("crates/app/tauri.conf.json version must stay pinned at '0.1.0' (found '$($tauri.version)')")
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
    Write-Host "  Version (0.1.0), SQLite schema (v1), and KaTeX/Mermaid exact pins verified"
}

function Get-LineNumberAt([string]$Text, [int]$Index) {
    if ($Index -le 0) { return 1 }
    return ([regex]::Matches($Text.Substring(0, $Index), "`n").Count + 1)
}

function Invoke-RustInlineTestGuardCheck {
    $issues = [System.Collections.Generic.List[string]]::new()
    $rsFiles = @(Get-ChildItem -Path (Join-Path $repoRoot 'crates') -Filter '*.rs' -Recurse -File | ForEach-Object {
        $rel = Get-RepoRelativePath $repoRoot $_.FullName
        if ($rel -match '^crates/[^/]+/src/.+\.rs$' -and $rel -notmatch '(^|/)property_tests\.rs$') {
            [pscustomobject]@{ Rel = $rel; FullName = $_.FullName }
        }
    } | Sort-Object Rel)
    $pattern = '(?:#\s*\[\s*(?:tokio::)?test\b|\bmod\s+tests\b)'
    foreach ($rf in $rsFiles) {
        $lines = [System.IO.File]::ReadAllLines($rf.FullName)
        for ($i = 0; $i -lt $lines.Length; $i++) {
            $code = ($lines[$i] -split '//', 2)[0]
            if ($code -match $pattern) {
                $issues.Add("$($rf.Rel):$($i + 1) contains inline test marker ('$($lines[$i].Trim())')")
            }
        }
    }
    if ($issues.Count -gt 0) {
        foreach ($issue in $issues) { Write-Host "  $issue" -ForegroundColor Red }
        Write-Host "  FIX FOR AGENT: Production crates/*/src/**/*.rs files forbid inline #[test], #[tokio::test], and 'mod tests'; move tests into property_tests.rs (declared via 'mod property_tests;') or crates/<crate>/tests/." -ForegroundColor Yellow
        throw "Rust inline-test guard check failed ($($issues.Count) issue(s))."
    }
    Write-Host "  Rust inline-test guard verified ($($rsFiles.Count) production .rs files)"
}

function Invoke-CssMotionGuardCheck {
    $issues = [System.Collections.Generic.List[string]]::new()
    $cssDir = Join-Path $repoRoot 'apps/desktop/src/styles'
    $cssFiles = @(Get-ChildItem -Path $cssDir -Filter '*.css' -File | Sort-Object Name)
    $transitionAllPattern = '(?i)(?<![A-Za-z0-9_-])transition(?:-property)?\s*:[^;{}]*?(?<![A-Za-z0-9_-])all(?![A-Za-z0-9_-])'
    $scaleFuncZeroPattern = '(?i)(?<![A-Za-z0-9_-])scale(?:[xyz]|3d)?\(\s*(?:[^)]*,\s*)?(?:0+(?:\.0+)?|\.0+)%?(?:\s*,|\s*\))'
    $scalePropZeroPattern = '(?i)(?<![A-Za-z0-9_-])scale\s*:\s*(?:[^;{}]*\s+)?(?:0+(?:\.0+)?|\.0+)%?(?=\s|[;}]|$)'
    foreach ($cf in $cssFiles) {
        $rel = Get-RepoRelativePath $repoRoot $cf.FullName
        $raw = [System.IO.File]::ReadAllText($cf.FullName).Replace("`r`n", "`n")
        $stripped = [regex]::Replace($raw, '/\*[\s\S]*?\*/', {
            param($m)
            "`n" * ([regex]::Matches($m.Value, "`n").Count)
        })
        foreach ($m in [regex]::Matches($stripped, $transitionAllPattern)) {
            $lineNo = Get-LineNumberAt $stripped $m.Index
            $issues.Add("${rel}:${lineNo} forbids 'transition: all'; transition explicit properties instead.")
        }
        foreach ($m in [regex]::Matches($stripped, $scaleFuncZeroPattern)) {
            $lineNo = Get-LineNumberAt $stripped $m.Index
            $issues.Add("${rel}:${lineNo} forbids zero scale ('$($m.Value.Trim())'); animate from a non-zero scale (e.g. 0.95) with opacity instead.")
        }
        foreach ($m in [regex]::Matches($stripped, $scalePropZeroPattern)) {
            $lineNo = Get-LineNumberAt $stripped $m.Index
            $issues.Add("${rel}:${lineNo} forbids zero 'scale' property ('$($m.Value.Trim())'); animate from a non-zero scale (e.g. 0.95) with opacity instead.")
        }
    }
    if ($issues.Count -gt 0) {
        foreach ($issue in $issues) { Write-Host "  $issue" -ForegroundColor Red }
        Write-Host "  FIX FOR AGENT: Replace 'transition: all' with explicit CSS properties (e.g. opacity, transform, background-color) and animate scale from a non-zero value (e.g. 0.95) with opacity instead of 0." -ForegroundColor Yellow
        throw "CSS motion guard check failed ($($issues.Count) issue(s))."
    }
    Write-Host "  CSS motion guard verified ($($cssFiles.Count) stylesheets)"
}

function Test-CargoManifestOrLockChanged {
    if (-not (Get-Command git -ErrorAction SilentlyContinue)) { return $false }
    $headRef = (& git rev-parse --verify HEAD 2>$null)
    if ($LASTEXITCODE -ne 0 -or -not $headRef) { return $false }
    $headSha = ([string]$headRef).Trim()
    $diffBase = (Get-GitDiffBase $headSha).Base
    $changed = @(& git -c core.quotepath=false diff --name-only $diffBase 2>$null) +
        @(& git -c core.quotepath=false ls-files --others --exclude-standard 2>$null)
    $global:LASTEXITCODE = 0
    foreach ($rel in $changed) {
        if ($rel -and ($rel.Replace('\', '/') -match '(^|/)Cargo\.(toml|lock)$')) {
            return $true
        }
    }
    return $false
}

Push-Location $repoRoot
try {
    if ($Scope -in @('rust', 'desktop', 'size', 'all')) {
        Invoke-Step 'Check production source size (soft guideline ~600, hard limit <= 800 lines)' {
            Invoke-SizeCheck
        }
    }

    if ($Scope -in @('arch', 'rust', 'all')) {
        Invoke-Step 'Verify Rust workspace crate DAG' {
            Invoke-WorkspaceDagCheck
        }
        Invoke-Step 'Verify no inline tests in production Rust sources' {
            Invoke-RustInlineTestGuardCheck
        }
    }

    if ($Scope -in @('arch', 'protocol', 'desktop', 'all')) {
        Invoke-Step 'Verify Rust/TypeScript identity constant parity' {
            Invoke-IdentityParityCheck
        }
    }

    if ($Scope -in @('arch', 'rust', 'desktop', 'all')) {
        Invoke-Step 'Verify architecture map and doc links' {
            Invoke-DocMapParityCheck
        }
        Invoke-Step 'Verify version, SQLite schema, and KaTeX/Mermaid pins' {
            Invoke-VersionAndSchemaPinCheck
        }
    }

    if ($Scope -in @('arch', 'desktop', 'all')) {
        Invoke-Step 'Verify CSS motion guards (no transition: all or scale(0))' {
            Invoke-CssMotionGuardCheck
        }
    }

    if ($Scope -in @('protocol', 'all')) {
        if ($Check) {
            Invoke-Step 'Verify TypeScript protocol bindings are up to date' {
                cargo run -p protocol --features typescript --example export_types --locked -- --check
            }
        } else {
            $generatedPath = Join-Path $repoRoot 'apps/desktop/src/protocol.generated.ts'
            $before = if (Test-Path -LiteralPath $generatedPath) {
                [System.IO.File]::ReadAllText($generatedPath).Replace("`r`n", "`n")
            } else {
                $null
            }
            Invoke-Step 'Export TypeScript protocol bindings' {
                cargo run -p protocol --features typescript --example export_types --locked
            }
            Invoke-Step 'Verify protocol.generated.ts has no drift' {
                $after = if (Test-Path -LiteralPath $generatedPath) {
                    [System.IO.File]::ReadAllText($generatedPath).Replace("`r`n", "`n")
                } else {
                    $null
                }
                if ($before -cne $after) {
                    throw 'apps/desktop/src/protocol.generated.ts drifted from crates/protocol and was updated; re-run after reviewing or updating callers.'
                }
            }
        }
    }

    if ($Scope -in @('desktop', 'all')) {
        Invoke-Step 'Lint desktop sources' {
            npm --prefix apps/desktop run lint
        }
        Invoke-Step 'Run desktop unit tests' {
            npm --prefix apps/desktop run test:unit
        }
        Invoke-Step 'Build desktop assets (strict TypeScript + Vite)' {
            npm --prefix apps/desktop run build
        }
    }

    if ($Scope -in @('rust', 'all')) {
        if ($IsWindows -and $Scope -eq 'rust' -and -not (Test-Path -LiteralPath (Join-Path $repoRoot 'apps/desktop/dist/index.html') -PathType Leaf)) {
            throw "apps/desktop/dist/index.html is missing; run 'npm --prefix apps/desktop run build' before -Scope rust."
        }
        if ($Scope -eq 'rust') {
            Invoke-Step 'Verify protocol.generated.ts has no drift' {
                cargo run -p protocol --features typescript --example export_types --locked -- --check
            }
        }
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
        if ($cargoDepsChanged -or $Scope -eq 'rust') {
            if (Get-Command cargo-deny -ErrorAction SilentlyContinue) {
                if ($cargoDepsChanged) {
                    Invoke-Step 'Check Cargo supply-chain policy (cargo-deny)' {
                        cargo deny --workspace --all-features --locked check advisories bans licenses sources
                    }
                }
            } else {
                Write-Host "  Warning: 'cargo-deny' is not installed; skipping local supply-chain check (CI enforces it). Install with: cargo install cargo-deny --locked" -ForegroundColor Yellow
            }
        }
    }

    if ($IsWindows -and $Scope -in @('desktop', 'all') -and -not $SkipE2E) {
        Invoke-Step 'Build Tauri desktop binary' {
            cargo build -p app --bin singularity-desktop --locked
        }
        Invoke-Step 'Run desktop E2E smoke suite' {
            npm --prefix apps/desktop run test:e2e
        }
    }

    Write-Host "All requested checks passed ($Scope)." -ForegroundColor Green
}
finally {
    Pop-Location
}
