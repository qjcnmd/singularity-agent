param([switch]$Staged)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

function Read-Source([string]$Path) {
    if ($Staged) {
        $lines = git show ":$Path"
        if ($LASTEXITCODE) { throw "无法读取暂存文件 $Path" }
        return $lines -join "`n"
    }
    return (Get-Content -LiteralPath $Path -Raw -Encoding utf8).Replace("`r`n", "`n")
}

function Get-PromptDigest([string]$Source, [string[]]$Items) {
    # Match rustfmt item boundaries, including methods indented inside an impl.
    $parts = foreach ($item in $Items) {
        $name = $item.TrimStart('!')
        $pattern = "(?ms)^(?<indent> *)(?:pub(?:\([^)]+\))? )?(?:(?:async|const) )?(?:fn $name\b.*?^\k<indent>\} *`$|const $name\b.*?; *`$)"
        $matchesFound = [regex]::Matches($Source, $pattern)
        if ($matchesFound.Count -ne 1) { throw "无法唯一定位 $name" }
        $item
        if ($item.StartsWith('!')) {
            $matchesFound[0].Value -creplace '(?m)^ *//[^\n]*\n', ''
            continue
        }
        foreach ($token in [regex]::Matches($matchesFound[0].Value, '(?s)//[^\n]*|/\*.*?\*/|r(#+)".*?"\1|"(?:\\.|[^"\\])*"')) {
            if (!$token.Value.StartsWith('/')) { $token.Value }
        }
    }
    $bytes = [Text.Encoding]::UTF8.GetBytes(($parts -join "`n"))
    return [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
}

$manifest = 'scripts/prompts.lock'
if ($Staged) {
    git diff --cached --quiet HEAD -- $manifest scripts/check-prompts.ps1 .githooks/pre-commit
    if ($LASTEXITCODE -ne 0) {
        $approval = git rev-parse --git-path prompt-approval
        $tree = git write-tree
        if ($LASTEXITCODE -or !(Test-Path -LiteralPath $approval) -or (Get-Content -Raw $approval).Trim() -cne $tree) {
            throw '提示基线或门禁已变更。请先说明差异并取得用户对本次改动的明确同意。'
        }
    }
}
$entries = (Read-Source $manifest).Trim() -split "`n"
$changed = foreach ($line in $entries) {
    $expected, $file, $names = $line -split ' ', 3
    if (!$names -or $expected -cnotmatch '^[0-9A-F]{64}$') { throw "提示清单格式不正确: $line" }
    try {
        $actual = Get-PromptDigest (Read-Source $file) ($names -split ' ')
        if ($actual -cne $expected) { "$file ($names)" }
    } catch { "$file - $_" }
}
if ($changed) {
    throw "Harness 内置提示检查失败。禁止擅自改动，请说明原文、拟改内容和影响并取得用户明确同意。`n$($changed -join "`n")"
}
