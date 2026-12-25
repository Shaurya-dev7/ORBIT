param(
    [switch]$NoSpawnVite,
    [int]$Port = 8080
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$OrbitdExe = Join-Path $RepoRoot "target\release\orbitd.exe"
$DataDir = Join-Path $RepoRoot "target\local_self_test"
$CloudDevVars = Join-Path $RepoRoot "cloud\.dev.vars"
$AdminDevVars = Join-Path $RepoRoot "admin\.dev.vars"
$WebDist = Join-Path $RepoRoot "web\dist"

function New-RandomHex {
    param([int]$ByteCount = 32)
    $bytes = New-Object byte[] $ByteCount
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    try {
        $rng.GetBytes($bytes)
    } finally {
        $rng.Dispose()
    }
    return ([System.BitConverter]::ToString($bytes) -replace "-", "").ToLowerInvariant()
}

function Get-OrSetDevVar {
    param(
        [string]$FilePath,
        [string]$Key,
        [string]$DefaultValue
    )
    if (Test-Path $FilePath) {
        $lines = Get-Content -Path $FilePath
        foreach ($line in $lines) {
            if ($line -match "^\s*$([regex]::Escape($Key))\s*=\s*(.+)$") {
                $val = $Matches[1].Trim().Trim('"').Trim("'")
                if ($val.Length -gt 0) {
                    return $val
                }
            }
        }
    } else {
        $parent = Split-Path -Parent $FilePath
        if (-not (Test-Path $parent)) {
            New-Item -ItemType Directory -Path $parent -Force | Out-Null
        }
        Set-Content -Path $FilePath -Value "" -Encoding UTF8
    }
    Add-Content -Path $FilePath -Value "$Key=$DefaultValue" -Encoding UTF8
    return $DefaultValue
}

if (-not (Test-Path $OrbitdExe)) {
    Write-Host "[dev-stack] Building release orbitd.exe..." -ForegroundColor Cyan
    Push-Location $RepoRoot
    try {
        cargo build --release --bin orbitd
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release --bin orbitd failed"
        }
    } finally {
        Pop-Location
    }
}

if (-not (Test-Path $DataDir)) {
    New-Item -ItemType Directory -Path $DataDir -Force | Out-Null
}

# Resolve or provision local dev admin key & vault key without printing raw secrets
$generatedAdminKey = "orb_admin_" + (New-RandomHex -ByteCount 24)
$adminKey = Get-OrSetDevVar -FilePath $CloudDevVars -Key "ORBIT_ADMIN_API_KEY" -DefaultValue $generatedAdminKey
[void](Get-OrSetDevVar -FilePath $CloudDevVars -Key "ORBIT_API_BASE_URL" -DefaultValue "http://127.0.0.1:$Port")
[void](Get-OrSetDevVar -FilePath $AdminDevVars -Key "ORBIT_ADMIN_API_KEY" -DefaultValue $adminKey)
[void](Get-OrSetDevVar -FilePath $AdminDevVars -Key "ORBIT_API_BASE_URL" -DefaultValue "http://127.0.0.1:$Port")
[void](Get-OrSetDevVar -FilePath $AdminDevVars -Key "ADMIN_DEV_AUTH_BYPASS" -DefaultValue "1")
[void](Get-OrSetDevVar -FilePath $AdminDevVars -Key "REQUIRE_CF_ACCESS" -DefaultValue "0")

$vaultKeyFile = Join-Path $DataDir ".vault_master_key"
if (Test-Path $vaultKeyFile) {
    $vaultMasterKey = (Get-Content -Path $vaultKeyFile -Raw).Trim()
} else {
    $vaultMasterKey = New-RandomHex -ByteCount 32
    Set-Content -Path $vaultKeyFile -Value $vaultMasterKey -NoNewline -Encoding UTF8
}

Write-Host ""
Write-Host "=== ORBIT Local Self-Test Stack ===" -ForegroundColor Green
Write-Host "  orbitd Kernel + Ops UI : http://127.0.0.1:$Port"
Write-Host "  ORBIT Cloud Portal     : http://127.0.0.1:5173"
Write-Host "  God-Mode Admin Console : http://127.0.0.1:5174"
Write-Host "  Data Directory         : $DataDir"
Write-Host "  Secrets                : Loaded from cloud/.dev.vars & admin/.dev.vars (redacted)"
Write-Host ""

if ($NoSpawnVite) {
    Write-Host "Run these in two additional terminals:" -ForegroundColor Yellow
    Write-Host "  Tab 2: npm --prefix cloud run dev -- --port 5173"
    Write-Host "  Tab 3: npm --prefix admin run dev -- --port 5174"
    Write-Host ""
} else {
    Write-Host "[dev-stack] Launching Cloud Portal (5173) and Admin Console (5174)..." -ForegroundColor Cyan
    Start-Process -FilePath "powershell.exe" -WorkingDirectory $RepoRoot -ArgumentList @(
        "-NoExit", "-NoProfile", "-Command",
        "npm --prefix cloud run dev -- --port 5173"
    ) | Out-Null
    Start-Process -FilePath "powershell.exe" -WorkingDirectory $RepoRoot -ArgumentList @(
        "-NoExit", "-NoProfile", "-Command",
        "npm --prefix admin run dev -- --port 5174"
    ) | Out-Null
}

$env:ORBIT_BIND_ADDR = "127.0.0.1:$Port"
$env:ORBIT_DATA_DIR = $DataDir
$env:ORBIT_VAULT_MASTER_KEY = $vaultMasterKey
$env:ORBIT_BOOTSTRAP_ADMIN_KEY = $adminKey
$env:ORBIT_REQUIRE_TENANT_BYOK = "1"
$env:ORBIT_ENFORCE_CREDITS = "1"

$orbitArgs = @("--auth-mode", "api_key")
if (Test-Path (Join-Path $WebDist "index.html")) {
    $orbitArgs += @("--ui-dir", $WebDist)
}

Write-Host "[dev-stack] Starting orbitd.exe on 127.0.0.1:$Port (Ctrl+C to stop)..." -ForegroundColor Cyan
& $OrbitdExe @orbitArgs
