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
        if ($ch -ceq 'r' -and ($i -eq 0 -or ($Text[$i - 1] -notmatch '[A-Za-z0-9_]') -or (($Text[$i - 1] -ceq 'b' -or $Text[$i - 1] -ceq 'c') -and ($i -eq 1 -or $Text[$i - 2] -notmatch '[A-Za-z0-9_]')))) {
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

function Invoke-RustInlineTestGuardCheck {
    $issues = [System.Collections.Generic.List[string]]::new()
    $rsFiles = @(Get-ChildItem -LiteralPath (Join-Path $repoRoot 'crates') -Filter '*.rs' -Recurse -File | ForEach-Object {
        $rel = Get-RepoRelativePath $repoRoot $_.FullName
        if ($rel -match '^crates/[^/]+/src/.+\.rs$' -and -not (Test-RustModuleTestFile $rel)) {
            [pscustomobject]@{ Rel = $rel; FullName = $_.FullName }
        }
    } | Sort-Object Rel)
    $pattern = '(?:#\s*\[\s*(?:tokio::)?test\b|\bmod\s+(?:property_)?tests\s*\{)'
    foreach ($rf in $rsFiles) {
        $raw = [System.IO.File]::ReadAllText($rf.FullName).Replace("`r`n", "`n")
        $origLines = $raw -split "`n"
        $stripped = Remove-RustCommentsAndStrings $raw
        foreach ($match in [regex]::Matches($stripped, $pattern)) {
            $lineNo = Get-LineNumberAt $stripped $match.Index
            $issues.Add("$($rf.Rel):$lineNo contains inline test marker ('$($origLines[$lineNo - 1].Trim())')")
        }
    }
    if ($issues.Count -gt 0) {
        foreach ($issue in $issues) { Write-Host "  $issue" -ForegroundColor Red }
        Write-Host "  FIX FOR AGENT: Production crates/*/src/**/*.rs files forbid inline #[test], #[tokio::test], and inline test modules; move tests into tests.rs, property_tests.rs, or crates/<crate>/tests/." -ForegroundColor Yellow
        throw "Rust inline-test guard check failed ($($issues.Count) issue(s))."
    }
    Write-Host "  Rust inline-test guard verified ($($rsFiles.Count) production .rs files)"
}
