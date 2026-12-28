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

function New-DesktopStartInfo([string]$ExePath, [string]$AppHome) {
    $start = [System.Diagnostics.ProcessStartInfo]::new($ExePath)
    $start.UseShellExecute = $false
    $start.WorkingDirectory = (Get-Location -PSProvider FileSystem).ProviderPath
    $start.Environment['SINGULARITY_HOME'] = $AppHome
    return $start
}

function Wait-DesktopReady([System.Diagnostics.Process]$Process, [string]$LogPath, [int]$TimeoutSeconds) {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline -and -not $Process.HasExited) {
        if ((Test-Path -LiteralPath $LogPath -PathType Leaf) -and (Select-String -LiteralPath $LogPath -SimpleMatch '[desktop-ready]' -Quiet)) {
            return $true
        }
        Start-Sleep -Milliseconds 150
    }
    return $false
}

function Build-DesktopArtifact([string]$Root, [string]$ProfileName, [switch]$Tooling) {
    Push-Location -LiteralPath $Root
    try {
        $cargoArgs = @('build', '-p', 'desktop', '--bin', 'singularity-desktop', '--locked', '--message-format=json-render-diagnostics')
        if ($ProfileName -ne 'debug') { $cargoArgs += '--profile', $ProfileName }
        if ($Tooling) { $cargoArgs += '--features', 'tooling' }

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
