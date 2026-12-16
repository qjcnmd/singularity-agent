function Remove-RustCommentsAndStrings([string]$Text) {
    $sb = [System.Text.StringBuilder]::new($Text.Length)
    $len = $Text.Length
    $i = 0
    while ($i -lt $len) {
        $ch = $Text[$i]
        if ($ch -eq '/' -and ($i + 1) -lt $len) {
            $next = $Text[$i + 1]
            if ($next -eq '/') {
                $i += 2
                while ($i -lt $len -and $Text[$i] -ne "`n") { $i++ }
                continue
            }
            if ($next -eq '*') {
                $depth = 1
                $i += 2
                while ($i -lt $len -and $depth -gt 0) {
                    if ($Text[$i] -eq '/' -and ($i + 1) -lt $len -and $Text[$i + 1] -eq '*') {
                        $depth++; $i += 2; continue
                    }
                    if ($Text[$i] -eq '*' -and ($i + 1) -lt $len -and $Text[$i + 1] -eq '/') {
                        $depth--; $i += 2; continue
                    }
                    if ($Text[$i] -eq "`n") { $null = $sb.Append("`n") }
                    $i++
                }
                continue
            }
        }
        if ($ch -eq 'r' -and ($i -eq 0 -or ($Text[$i - 1] -notmatch '[A-Za-z0-9_]') -or (($Text[$i - 1] -eq 'b' -or $Text[$i - 1] -eq 'c') -and ($i -eq 1 -or $Text[$i - 2] -notmatch '[A-Za-z0-9_]')))) {
            $j = $i + 1
            $hashes = 0
            while ($j -lt $len -and $Text[$j] -eq '#') { $hashes++; $j++ }
            if ($j -lt $len -and $Text[$j] -eq '"') {
                $null = $sb.Append('""')
                $i = $j + 1
                while ($i -lt $len) {
                    if ($Text[$i] -eq '"') {
                        $k = 0
                        while ($k -lt $hashes -and ($i + 1 + $k) -lt $len -and $Text[$i + 1 + $k] -eq '#') { $k++ }
                        if ($k -eq $hashes) {
                            $i += 1 + $hashes
                            break
                        }
                    }
                    if ($Text[$i] -eq "`n") { $null = $sb.Append("`n") }
                    $i++
                }
                continue
            }
        }
        if ($ch -eq '"') {
            $null = $sb.Append('""')
            $i++
            while ($i -lt $len) {
                $c = $Text[$i]
                if ($c -eq '\' -and ($i + 1) -lt $len) {
                    if ($Text[$i + 1] -eq "`n") { $null = $sb.Append("`n") }
                    $i += 2
                    continue
                }
                if ($c -eq '"') { $i++; break }
                if ($c -eq "`n") { $null = $sb.Append("`n") }
                $i++
            }
            continue
        }
        if ($ch -eq "'") {
            if (($i + 3) -lt $len -and $Text[$i + 1] -eq '\' -and $Text[$i + 3] -eq "'") {
                $null = $sb.Append($Text.Substring($i, 4))
                $i += 4
                continue
            }
            if (($i + 2) -lt $len -and $Text[$i + 1] -ne '\' -and $Text[$i + 1] -ne "'" -and $Text[$i + 1] -ne "`n" -and $Text[$i + 2] -eq "'") {
                $null = $sb.Append($Text.Substring($i, 3))
                $i += 3
                continue
            }
        }
        $null = $sb.Append($ch)
        $i++
    }
    return $sb.ToString()
}

function Remove-JsComments([string]$Text, [switch]$PreserveBackticks) {
    $pattern = if ($PreserveBackticks) {
        '''(?:\\.|[^''\\])*''|"(?:\\.|[^"\\])*"|`(?:\\.|[^`\\])*`|/\*[\s\S]*?\*/|//[^\n]*'
    } else {
        '''(?:\\.|[^''\\])*''|"(?:\\.|[^"\\])*"|/\*[\s\S]*?\*/|//[^\n]*'
    }
    return [regex]::Replace($Text, $pattern, {
        param($m)
        $v = $m.Value
        if ($v.StartsWith('/*')) {
            return "`n" * ([regex]::Matches($v, "`n").Count)
        }
        if ($v.StartsWith('//')) {
            return ''
        }
        return $v
    })
}

function Get-JsFunctionBody([string]$Text, [string]$FunctionName) {
    $fnMatch = [regex]::Match($Text, "\bfunction\s+$([regex]::Escape($FunctionName))\b[^{]*\{")
    if (-not $fnMatch.Success) { return $null }
    $bodyStart = $fnMatch.Index + $fnMatch.Length
    $len = $Text.Length
    $i = $bodyStart
    $depth = 1
    $templateBraceDepths = [System.Collections.Generic.Stack[int]]::new()
    $inTemplate = $false
    while ($i -lt $len -and $depth -gt 0) {
        $ch = $Text[$i]
        if ($inTemplate) {
            if ($ch -eq '\' -and ($i + 1) -lt $len) { $i += 2; continue }
            if ($ch -eq '`') { $inTemplate = $false; $i++; continue }
            if ($ch -eq '$' -and ($i + 1) -lt $len -and $Text[$i + 1] -eq '{') {
                $templateBraceDepths.Push($depth)
                $depth++
                $inTemplate = $false
                $i += 2
                continue
            }
            $i++
            continue
        }
        if ($ch -eq '/' -and ($i + 1) -lt $len) {
            if ($Text[$i + 1] -eq '/') {
                $i += 2
                while ($i -lt $len -and $Text[$i] -ne "`n") { $i++ }
                continue
            }
            if ($Text[$i + 1] -eq '*') {
                $i += 2
                while (($i + 1) -lt $len -and -not ($Text[$i] -eq '*' -and $Text[$i + 1] -eq '/')) { $i++ }
                $i += 2
                continue
            }
        }
        if ($ch -eq "'" -or $ch -eq '"') {
            $quote = $ch
            $i++
            while ($i -lt $len) {
                if ($Text[$i] -eq '\' -and ($i + 1) -lt $len) { $i += 2; continue }
                if ($Text[$i] -eq $quote) { $i++; break }
                $i++
            }
            continue
        }
        if ($ch -eq '`') {
            $inTemplate = $true
            $i++
            continue
        }
        if ($ch -eq '{') { $depth++; $i++; continue }
        if ($ch -eq '}') {
            $depth--
            if ($templateBraceDepths.Count -gt 0 -and $depth -eq $templateBraceDepths.Peek()) {
                $null = $templateBraceDepths.Pop()
                $inTemplate = $true
            }
            $i++
            continue
        }
        $i++
    }
    if ($depth -ne 0) { return $null }
    return $Text.Substring($bodyStart, ($i - 1) - $bodyStart)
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
        $raw = [System.IO.File]::ReadAllText($rf.FullName).Replace("`r`n", "`n")
        $origLines = $raw -split "`n"
        $strippedLines = (Remove-RustCommentsAndStrings $raw) -split "`n"
        for ($i = 0; $i -lt $strippedLines.Length; $i++) {
            if ($strippedLines[$i] -match $pattern) {
                $issues.Add("$($rf.Rel):$($i + 1) contains inline test marker ('$($origLines[$i].Trim())')")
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

function Invoke-TauriCommandParityCheck {
    $issues = [System.Collections.Generic.List[string]]::new()

    $guiText = Remove-RustCommentsAndStrings ([System.IO.File]::ReadAllText((Join-Path $repoRoot 'crates/app/src/gui.rs')).Replace("`r`n", "`n"))
    $handlerMatch = [regex]::Match($guiText, '(?s)tauri::generate_handler!\s*\[(.*?)\]')
    if (-not $handlerMatch.Success) {
        throw 'Could not locate tauri::generate_handler![...] in crates/app/src/gui.rs'
    }
    $rustCmds = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    foreach ($entry in ($handlerMatch.Groups[1].Value -split ',')) {
        $trimmed = $entry.Trim()
        if (-not $trimmed) { continue }
        $cmdName = [regex]::Replace($trimmed, '^(?:[A-Za-z_][A-Za-z0-9_]*::)+', '')
        if ($cmdName -notmatch '^[A-Za-z_][A-Za-z0-9_]*$') {
            throw "Unexpected entry '$trimmed' in tauri::generate_handler![...] in crates/app/src/gui.rs"
        }
        $null = $rustCmds.Add($cmdName)
    }
    if ($rustCmds.Count -eq 0) {
        throw 'No commands found in tauri::generate_handler![...]'
    }

    $bridgeRaw = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'apps/desktop/src/desktopBridge.ts')).Replace("`r`n", "`n")
    $bridgeText = Remove-JsComments $bridgeRaw -PreserveBackticks
    $bridgeCmds = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    foreach ($m in [regex]::Matches($bridgeText, "invoke(?:<[^(\r\n]+>)?\(\s*['`"]([A-Za-z_][A-Za-z0-9_]*)['`"]")) {
        $null = $bridgeCmds.Add($m.Groups[1].Value)
    }

    $viteText = [System.IO.File]::ReadAllText((Join-Path $repoRoot 'apps/desktop/vite.config.ts')).Replace("`r`n", "`n")
    $shimBody = Get-JsFunctionBody $viteText 'devBridgeTauriShim'
    if ($null -eq $shimBody) {
        throw 'Could not locate devBridgeTauriShim in apps/desktop/vite.config.ts'
    }
    $shimClean = Remove-JsComments $shimBody
    $shimCmds = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    $shimCmdPattern = "(?:\bcmd\s*===\s*['`"]([A-Za-z_][A-Za-z0-9_]*)['`"]|['`"]([A-Za-z_][A-Za-z0-9_]*)['`"]\s*===\s*cmd\b|\bcase\s+['`"]([A-Za-z_][A-Za-z0-9_]*)['`"]\s*:)"
    foreach ($m in [regex]::Matches($shimClean, $shimCmdPattern)) {
        $cmdName = if ($m.Groups[1].Success) { $m.Groups[1].Value } elseif ($m.Groups[2].Success) { $m.Groups[2].Value } else { $m.Groups[3].Value }
        $null = $shimCmds.Add($cmdName)
    }
    if ($shimCmds.Count -eq 0) {
        throw 'No Tauri command handlers found in devBridgeTauriShim in apps/desktop/vite.config.ts'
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
        $stripped = Remove-JsComments $raw -PreserveBackticks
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
