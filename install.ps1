param(
    [switch]$SkipMcp,
    [switch]$SkipSkill,
    [switch]$SkipPath
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$CargoExe = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
if (-not (Test-Path $CargoExe)) {
    $CargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
    if ($null -eq $CargoCmd) {
        throw "cargo executable not found. Install Rust toolchain first: https://rustup.rs"
    }
    $CargoExe = $CargoCmd.Source
}

Write-Host "[1/4] Building cadx (--profile dist)..." -ForegroundColor Cyan
Push-Location $RepoRoot
try {
    & $CargoExe build --profile dist
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --profile dist failed with exit code $LASTEXITCODE"
    }
}
finally {
    Pop-Location
}

$BuiltExe = Join-Path $RepoRoot "target\dist\cadx.exe"
if (-not (Test-Path $BuiltExe)) {
    throw "Expected compiled binary at $BuiltExe"
}

$InstallDir = Join-Path $env:LOCALAPPDATA "cadx"
$InstalledExe = Join-Path $InstallDir "cadx.exe"
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
Copy-Item -Force $BuiltExe $InstalledExe
Write-Host "[2/4] Installed binary to $InstalledExe" -ForegroundColor Green

$CargoBinDir = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path $CargoBinDir) {
    $CargoInstalledExe = Join-Path $CargoBinDir "cadx.exe"
    Copy-Item -Force $BuiltExe $CargoInstalledExe
    Write-Host "      Also copied to $CargoInstalledExe" -ForegroundColor DarkGreen
}

if (-not $SkipPath) {
    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if ([string]::IsNullOrWhiteSpace($UserPath)) {
        [Environment]::SetEnvironmentVariable("Path", $InstallDir, "User")
        Write-Host "[3/4] Added $InstallDir to User PATH" -ForegroundColor Green
    }
    else {
        $Parts = $UserPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
        $NormalizedTarget = $InstallDir.TrimEnd('\').ToLowerInvariant()
        $Exists = $Parts | Where-Object { $_.TrimEnd('\').ToLowerInvariant() -eq $NormalizedTarget }
        if (-not $Exists) {
            $NewPath = ($Parts + $InstallDir) -join ';'
            [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
            Write-Host "[3/4] Added $InstallDir to User PATH" -ForegroundColor Green
        }
        else {
            Write-Host "[3/4] User PATH already contains $InstallDir" -ForegroundColor DarkGreen
        }
    }
}

$GeminiConfigDir = Join-Path $env:USERPROFILE ".gemini\config"
if (-not $SkipMcp -and (Test-Path $GeminiConfigDir)) {
    $McpConfigPath = Join-Path $GeminiConfigDir "mcp_config.json"
    if (Test-Path $McpConfigPath) {
        Copy-Item -Force $McpConfigPath "$McpConfigPath.cadx.bak"
        $ConfigObj = Get-Content -Raw -Encoding UTF8 $McpConfigPath | ConvertFrom-Json
    }
    else {
        $ConfigObj = [pscustomobject]@{}
    }
    if (-not ($ConfigObj.PSObject.Properties.Name -contains "mcpServers") -or $null -eq $ConfigObj.mcpServers) {
        $ConfigObj | Add-Member -NotePropertyName "mcpServers" -NotePropertyValue ([pscustomobject]@{}) -Force
    }
    $CadxServer = [pscustomobject]@{
        command = $InstalledExe
        args    = @("mcp")
    }
    $ConfigObj.mcpServers | Add-Member -NotePropertyName "cadx" -NotePropertyValue $CadxServer -Force
    $JsonOut = $ConfigObj | ConvertTo-Json -Depth 10
    [System.IO.File]::WriteAllText($McpConfigPath, "$JsonOut`n", [System.Text.UTF8Encoding]::new($false))
    Write-Host "[4/4] Registered cadx in $McpConfigPath" -ForegroundColor Green
}

if (-not $SkipSkill -and (Test-Path $GeminiConfigDir)) {
    $SkillSrc = Join-Path $RepoRoot "skills\cadx\SKILL.md"
    $SkillDstDir = Join-Path $GeminiConfigDir "skills\cadx"
    New-Item -ItemType Directory -Force -Path $SkillDstDir | Out-Null
    Copy-Item -Force $SkillSrc (Join-Path $SkillDstDir "SKILL.md")
    Write-Host "      Installed Antigravity skill to $SkillDstDir\SKILL.md" -ForegroundColor Green
}

Write-Host "`nDone! Verify with: `"$InstalledExe`" --version" -ForegroundColor Cyan
