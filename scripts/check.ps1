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
        ($p -match '^apps/desktop/src/.+\.(ts|tsx)$' -and $p -ne 'apps/desktop/src/protocol.generated.ts') -or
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

    $roots = @('crates', 'apps/desktop/src', 'scripts')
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

    if (Get-Command git -ErrorAction SilentlyContinue) {
        $headRef = (& git rev-parse --verify HEAD 2>$null)
        if ($LASTEXITCODE -eq 0 -and $headRef) {
            $headSha = ([string]$headRef).Trim()
            $diffBase = 'HEAD'
            $deltaLabel = 'Working-tree delta vs HEAD'
            $testDeltaRef = 'HEAD'
            $null = & git rev-parse --verify origin/main 2>$null
            if ($LASTEXITCODE -eq 0) {
                $mb = (& git merge-base origin/main HEAD 2>$null)
                if ($LASTEXITCODE -eq 0 -and $mb) {
                    $mbSha = ([string]$mb).Trim()
                    if ($mbSha -cne $headSha) {
                        $diffBase = $mbSha
                        $deltaLabel = 'Branch/unpushed delta vs origin/main'
                        $testDeltaRef = 'origin/main'
                    }
                }
            }
            $gitOpts = @('-c', 'core.quotepath=false', '-c', 'core.safecrlf=false')
            $ins = 0; $del = 0; $newFiles = 0
            $testIns = 0; $testDel = 0; $newTestFiles = 0
            foreach ($line in @(& git @gitOpts diff --numstat --no-renames $diffBase)) {
                $parts = $line -split "`t", 3
                if ($parts.Count -ne 3) { continue }
                $rel = $parts[2]
                if (Test-BusinessPath $rel) { $hasBusinessChange = $true }
                if (Test-WorkflowPath $rel) { $hasWorkflowChange = $true }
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

    $overLimit = @($files | Where-Object { $_.Lines -gt $maxLines } | Sort-Object Lines -Descending)
    if ($overLimit.Count -gt 0) {
        foreach ($item in $overLimit) {
            Write-Host "  $($item.Path) ($($item.Lines) > $maxLines)" -ForegroundColor Red
        }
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
            if ($null -ne $dep.kind -and $dep.kind -ne 'normal') { continue }
            $depName = [string]$dep.name
            if ($workspaceNames.Contains($depName) -and $seen.Add($depName) -and ($depName -cnotin $allowed)) {
                $allowedText = if ($allowed.Count -gt 0) { $allowed -join ', ' } else { 'none' }
                $violations.Add("forbidden workspace dependency: $name -> $depName (allowed: $allowedText)")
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

function Invoke-DocMapParityCheck {
    $issues = [System.Collections.Generic.List[string]]::new()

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

    $mdFiles = @((Join-Path $repoRoot 'AGENTS.md')) + @(Get-ChildItem -Path (Join-Path $repoRoot 'docs') -Filter '*.md' -File | ForEach-Object { $_.FullName })
    foreach ($mf in $mdFiles) {
        $baseDir = Split-Path -Parent $mf
        $relMd = Get-RepoRelativePath $repoRoot $mf
        $mdLines = [System.IO.File]::ReadAllLines($mf)
        for ($i = 0; $i -lt $mdLines.Length; $i++) {
            foreach ($m in [regex]::Matches($mdLines[$i], '\[[^\]]+\]\(([^)#]+)(?:#[^)]*)?\)')) {
                $target = $m.Groups[1].Value.Trim()
                if ($target -match '^(?:https?://|mailto:|file://)') { continue }
                $resolved = [System.IO.Path]::GetFullPath((Join-Path $baseDir $target))
                if (-not (Test-Path -LiteralPath $resolved)) {
                    $issues.Add("${relMd}:$($i + 1) has broken relative link '$target'")
                }
            }
        }
    }

    $dirText = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'directory.html')).Replace("`r`n", "`n")
    $listed = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    foreach ($pre in [regex]::Matches($dirText, '(?s)<pre>(.*?)</pre>')) {
        $lines = $pre.Groups[1].Value -split "`n"
        if ($lines.Count -eq 0) { continue }
        $stack = [System.Collections.Generic.List[string]]::new()
        $stack.Add($lines[0].Trim())
        for ($i = 1; $i -lt $lines.Count; $i++) {
            $m = [regex]::Match($lines[$i], '^((?:\u2502   |    )*)(?:\u251c\u2500\u2500 |\u2514\u2500\u2500 )(.+?)(?:\s*<span|$)')
            if (-not $m.Success) { continue }
            $depth = [int]($m.Groups[1].Value.Length / 4) + 1
            $entry = $m.Groups[2].Value.Trim()
            while ($stack.Count -gt $depth) { $stack.RemoveAt($stack.Count - 1) }
            if ($entry.EndsWith('/')) {
                $stack.Add($entry)
            } else {
                $prefix = ($stack -join '')
                foreach ($part in ($entry -split '\s+/\s+')) {
                    $p = $part.Trim()
                    if ($p -match '^[A-Za-z0-9_./-]+\.(?:rs|ts|tsx|mjs|sql|html|json)$') {
                        $null = $listed.Add($prefix + $p)
                    }
                }
            }
        }
    }

    foreach ($p in ($listed | Sort-Object)) {
        if (-not (Test-Path -LiteralPath (Join-Path $repoRoot $p) -PathType Leaf)) {
            $issues.Add("directory.html lists missing file '$p'")
        }
    }
    $diskFiles = [System.Collections.Generic.List[string]]::new()
    foreach ($f in (Get-ChildItem -Path (Join-Path $repoRoot 'crates') -Recurse -File -Filter '*.rs')) {
        $rel = Get-RepoRelativePath $repoRoot $f.FullName
        if ($rel -match '^crates/[^/]+/(?:src|tests)/.+$') { $diskFiles.Add($rel) }
    }
    foreach ($f in (Get-ChildItem -Path (Join-Path $repoRoot 'apps/desktop/src') -Recurse -File)) {
        $rel = Get-RepoRelativePath $repoRoot $f.FullName
        if ($rel -match '\.(?:ts|tsx)$' -and $rel -ne 'apps/desktop/src/protocol.generated.ts') { $diskFiles.Add($rel) }
    }
    foreach ($rel in ($diskFiles | Sort-Object)) {
        if (-not $listed.Contains($rel)) {
            $issues.Add("directory.html is missing source/test file '$rel'")
        }
    }

    if ($issues.Count -gt 0) {
        foreach ($issue in $issues) { Write-Host "  $issue" -ForegroundColor Red }
        throw "Documentation/map parity check failed ($($issues.Count) issue(s))."
    }
    Write-Host "  Doc/map parity verified ($archRefCount arch refs, $($listed.Count) directory entries)"
}

function Test-CargoManifestOrLockChanged {
    if (-not (Get-Command git -ErrorAction SilentlyContinue)) { return $false }
    $headRef = (& git rev-parse --verify HEAD 2>$null)
    if ($LASTEXITCODE -ne 0 -or -not $headRef) { return $false }
    $headSha = ([string]$headRef).Trim()
    $diffBase = 'HEAD'
    $null = & git rev-parse --verify origin/main 2>$null
    if ($LASTEXITCODE -eq 0) {
        $mb = (& git merge-base origin/main HEAD 2>$null)
        if ($LASTEXITCODE -eq 0 -and $mb) {
            $mbSha = ([string]$mb).Trim()
            if ($mbSha -cne $headSha) { $diffBase = $mbSha }
        }
    }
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
    }

    if ($Scope -in @('arch', 'protocol', 'desktop', 'all')) {
        Invoke-Step 'Verify Rust/TypeScript identity constant parity' {
            Invoke-IdentityParityCheck
        }
    }

    if ($Scope -in @('arch', 'rust', 'desktop', 'all')) {
        Invoke-Step 'Verify architecture/directory maps and doc links' {
            Invoke-DocMapParityCheck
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
        if ($Scope -eq 'rust' -and -not (Test-Path -LiteralPath (Join-Path $repoRoot 'apps/desktop/dist/index.html') -PathType Leaf)) {
            throw "apps/desktop/dist/index.html is missing; run 'npm --prefix apps/desktop run build' before -Scope rust."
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
        if ((Test-CargoManifestOrLockChanged) -and (Get-Command cargo-deny -ErrorAction SilentlyContinue)) {
            Invoke-Step 'Check Cargo supply-chain policy (cargo-deny)' {
                cargo deny --workspace --all-features --locked check advisories bans licenses sources
            }
        }
    }

    if ($Scope -in @('desktop', 'all') -and -not $SkipE2E) {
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
