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

function Invoke-TauriCommandParityCheck {
    $issues = [System.Collections.Generic.List[string]]::new()

    $guiText = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'crates/app/src/gui.rs')).Replace("`r`n", "`n")
    $handlerMatch = [regex]::Match($guiText, '(?s)tauri::generate_handler!\s*\[(.*?)\]')
    if (-not $handlerMatch.Success) {
        throw 'Could not locate tauri::generate_handler![...] in crates/app/src/gui.rs'
    }
    $rustCmds = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    foreach ($m in [regex]::Matches($handlerMatch.Groups[1].Value, '\b(desktop_[a-z0-9_]+)\b')) {
        $null = $rustCmds.Add($m.Groups[1].Value)
    }
    if ($rustCmds.Count -eq 0) {
        throw 'No desktop_* commands found in tauri::generate_handler![...]'
    }

    $bridgeText = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'apps/desktop/src/desktopBridge.ts')).Replace("`r`n", "`n")
    $bridgeCmds = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    foreach ($m in [regex]::Matches($bridgeText, "invoke(?:<[^(\r\n]+>)?\(\s*['`"](desktop_[a-z0-9_]+)['`"]")) {
        $null = $bridgeCmds.Add($m.Groups[1].Value)
    }

    $viteText = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'apps/desktop/vite.config.ts')).Replace("`r`n", "`n")
    $shimMatch = [regex]::Match($viteText, '(?s)function\s+devBridgeTauriShim\b(.*?)^export\s+default\b', [System.Text.RegularExpressions.RegexOptions]::Multiline)
    if (-not $shimMatch.Success) {
        throw 'Could not locate devBridgeTauriShim in apps/desktop/vite.config.ts'
    }
    $shimCmds = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    foreach ($m in [regex]::Matches($shimMatch.Groups[1].Value, "['`"](desktop_[a-z0-9_]+)['`"]")) {
        $null = $shimCmds.Add($m.Groups[1].Value)
    }

    foreach ($cmd in ($rustCmds | Sort-Object)) {
        if (-not $bridgeCmds.Contains($cmd)) { $issues.Add("apps/desktop/src/desktopBridge.ts is missing Tauri command '$cmd'") }
        if (-not $shimCmds.Contains($cmd)) { $issues.Add("apps/desktop/vite.config.ts devBridgeTauriShim is missing Tauri command '$cmd'") }
    }
    foreach ($cmd in ($bridgeCmds | Sort-Object)) {
        if (-not $rustCmds.Contains($cmd)) { $issues.Add("apps/desktop/src/desktopBridge.ts invokes unregistered Tauri command '$cmd'") }
    }
    foreach ($cmd in ($shimCmds | Sort-Object)) {
        if (-not $rustCmds.Contains($cmd)) { $issues.Add("apps/desktop/vite.config.ts devBridgeTauriShim handles unregistered Tauri command '$cmd'") }
    }

    if ($issues.Count -gt 0) {
        foreach ($issue in $issues) { Write-Host "  $issue" -ForegroundColor Red }
        Write-Host '  FIX FOR AGENT: Keep crates/app/src/gui.rs generate_handler!, apps/desktop/src/desktopBridge.ts, and apps/desktop/vite.config.ts devBridgeTauriShim in exact 1:1 command parity.' -ForegroundColor Yellow
        throw "Tauri command parity check failed ($($issues.Count) issue(s))."
    }
    Write-Host "  Tauri command parity verified ($($rustCmds.Count) commands across gui.rs, desktopBridge.ts, vite.config.ts)"
}

function Invoke-DesktopDirectDepsCheck {
    $issues = [System.Collections.Generic.List[string]]::new()
    $pkg = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'apps/desktop/package.json')) | ConvertFrom-Json
    $directDeps = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    foreach ($prop in $pkg.dependencies.PSObject.Properties) {
        $null = $directDeps.Add([string]$prop.Name)
    }

    $srcDir = Join-Path $repoRoot 'apps/desktop/src'
    $tsFiles = @(Get-ChildItem -Path $srcDir -Recurse -File | Where-Object {
        $_.Extension -in @('.ts', '.tsx') -and $_.Name -ne 'protocol.generated.ts'
    } | Sort-Object FullName)

    $importPattern = "(?m)(?:^\s*(?:import|export)\s+(?:type\s+)?(?:[^;]*?\s+from\s+)?['`"]([^'`"]+)['`"]|\bimport\(\s*['`"]([^'`"]+)['`"]\s*\))"
    $checkedImports = 0
    foreach ($tf in $tsFiles) {
        $rel = Get-RepoRelativePath $repoRoot $tf.FullName
        $raw = [System.IO.File]::ReadAllText($tf.FullName).Replace("`r`n", "`n")
        $stripped = [regex]::Replace($raw, '/\*[\s\S]*?\*/', {
            param($m)
            "`n" * ([regex]::Matches($m.Value, "`n").Count)
        })
        foreach ($m in [regex]::Matches($stripped, $importPattern)) {
            $spec = if ($m.Groups[1].Success) { $m.Groups[1].Value } else { $m.Groups[2].Value }
            if (-not $spec -or $spec.StartsWith('.') -or $spec.StartsWith('/')) { continue }
            $checkedImports++
            $pkgName = if ($spec.StartsWith('@')) {
                ($spec -split '/', 3)[0..1] -join '/'
            } else {
                ($spec -split '/', 2)[0]
            }
            if (-not $directDeps.Contains($pkgName)) {
                $lineNo = Get-LineNumberAt $stripped $m.Index
                $issues.Add("${rel}:${lineNo} imports bare package '$pkgName' (from '$spec') not declared in apps/desktop/package.json dependencies")
            }
        }
    }

    if ($issues.Count -gt 0) {
        foreach ($issue in $issues) { Write-Host "  $issue" -ForegroundColor Red }
        Write-Host '  FIX FOR AGENT: Declare every bare package imported by apps/desktop/src/** in apps/desktop/package.json dependencies (no phantom transitive deps or devDependencies in prod).' -ForegroundColor Yellow
        throw "Frontend direct-dependency check failed ($($issues.Count) issue(s))."
    }
    Write-Host "  Frontend direct dependencies verified ($checkedImports bare imports across $($tsFiles.Count) files)"
}

function Invoke-RustRawToolNameCheck {
    $issues = [System.Collections.Generic.List[string]]::new()
    $toolRs = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'crates/protocol/src/tool.rs')).Replace("`r`n", "`n")
    $toolNames = [System.Collections.Generic.List[string]]::new()
    foreach ($m in [regex]::Matches($toolRs, 'Self::[A-Za-z0-9_]+\s*=>\s*"([a-z0-9_]+)"')) {
        $toolNames.Add($m.Groups[1].Value)
    }
    if ($toolNames.Count -eq 0) {
        throw 'Could not extract BuiltinToolName variants from crates/protocol/src/tool.rs'
    }
    $allAlt = ($toolNames | ForEach-Object { [regex]::Escape($_) }) -join '|'
    $compoundNames = @($toolNames | Where-Object { $_.Contains('_') })
    $compoundAlt = ($compoundNames | ForEach-Object { [regex]::Escape($_) }) -join '|'

    $matchesPattern = "matches!\s*\([^;]*?`"($allAlt)`""
    $eqPattern = "(?:(?:==|!=)\s*`"($allAlt)`"|`"($allAlt)`"\s*(?:==|!=))"
    $armPattern = "(?m)^\s*(?:\|\s*)?`"($allAlt)`"(?:\s*\|\s*`"[^`"]+`")*\s*=>"
    $compoundPattern = "`"($compoundAlt)`""

    $rsFiles = @()
    foreach ($crateRoot in @('crates/agent/src', 'crates/app/src')) {
        $fullRoot = Join-Path $repoRoot $crateRoot
        if (-not (Test-Path -LiteralPath $fullRoot)) { continue }
        $rsFiles += @(Get-ChildItem -Path $fullRoot -Filter '*.rs' -Recurse -File | ForEach-Object {
            $rel = Get-RepoRelativePath $repoRoot $_.FullName
            if ($rel -notmatch '(^|/)property_tests\.rs$') {
                [pscustomobject]@{ Rel = $rel; FullName = $_.FullName }
            }
        })
    }
    $rsFiles = @($rsFiles | Sort-Object Rel)

    foreach ($rf in $rsFiles) {
        $raw = [System.IO.File]::ReadAllText($rf.FullName).Replace("`r`n", "`n")
        $lines = $raw -split "`n"
        $codeLines = for ($i = 0; $i -lt $lines.Length; $i++) { ($lines[$i] -split '//', 2)[0] }
        $code = $codeLines -join "`n"
        foreach ($pat in @($matchesPattern, $eqPattern, $armPattern)) {
            foreach ($m in [regex]::Matches($code, $pat)) {
                $lineNo = Get-LineNumberAt $code $m.Index
                $issues.Add("$($rf.Rel):$lineNo matches raw built-in tool name literal ('$($m.Value.Trim())'); use protocol::BuiltinToolName instead")
            }
        }
        if ($compoundAlt) {
            foreach ($m in [regex]::Matches($code, $compoundPattern)) {
                $lineNo = Get-LineNumberAt $code $m.Index
                $issues.Add("$($rf.Rel):$lineNo uses raw compound built-in tool name literal $($m.Value); use protocol::BuiltinToolName instead")
            }
        }
    }

    if ($issues.Count -gt 0) {
        foreach ($issue in $issues) { Write-Host "  $issue" -ForegroundColor Red }
        Write-Host '  FIX FOR AGENT: Parse/match built-in tools via protocol::BuiltinToolName::from_name / BuiltinToolName::as_str instead of raw string literals.' -ForegroundColor Yellow
        throw "Rust raw built-in tool name check failed ($($issues.Count) issue(s))."
    }
    Write-Host "  Rust built-in tool name guard verified ($($toolNames.Count) tools across $($rsFiles.Count) production .rs files)"
}
