param(
    [switch]$NoSpawnVite,
    [switch]$NoSpawnWorker,
    [int]$Port = 8080
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$OrbitdExe = Join-Path $RepoRoot "target\release\orbitd.exe"
$DataDir = Join-Path $RepoRoot "target\local_self_test"
$OrbitdStderrLog = Join-Path $DataDir "orbitd-stderr.log"
$CloudDir = Join-Path $RepoRoot "cloud"
$CloudDevVars = Join-Path $CloudDir ".dev.vars"
$CloudEnvLocal = Join-Path $CloudDir ".env.local"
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

function Read-EnvValue {
    param(
        [string]$FilePath,
        [string]$Key
    )
    if (-not (Test-Path $FilePath)) {
        return $null
    }
    $lines = Get-Content -Path $FilePath
    foreach ($line in $lines) {
        if ($line -match "^\s*$([regex]::Escape($Key))\s*=\s*(.*)$") {
            $val = $Matches[1].Trim().Trim('"').Trim("'")
            if ($val.Length -gt 0) {
                return $val
            }
            return ""
        }
    }
    return $null
}

function Get-OrSetDevVar {
    param(
        [string]$FilePath,
        [string]$Key,
        [string]$DefaultValue
    )
    if (Test-Path $FilePath) {
        $existing = Read-EnvValue -FilePath $FilePath -Key $Key
        if ($null -ne $existing -and $existing.Length -gt 0) {
            return $existing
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

function Clear-StalePortListeners {
    param([int[]]$Ports)
    $uniquePorts = $Ports | Select-Object -Unique
    $stoppedAny = $false

    foreach ($p in $uniquePorts) {
        $conns = Get-NetTCPConnection -LocalPort $p -State Listen -ErrorAction SilentlyContinue
        if (-not $conns) {
            continue
        }
        $pids = $conns | Select-Object -ExpandProperty OwningProcess -Unique | Where-Object { $_ -gt 0 }
        foreach ($procId in $pids) {
            $proc = Get-Process -Id $procId -ErrorAction SilentlyContinue
            $procName = if ($proc) { $proc.ProcessName } else { "unknown" }
            Write-Host "[dev-stack] Clearing stale process '$procName' (PID $procId) listening on port $p..." -ForegroundColor Yellow
            Stop-Process -Id $procId -Force -ErrorAction SilentlyContinue
            $stoppedAny = $true
        }
    }

    if ($stoppedAny) {
        Start-Sleep -Milliseconds 400
    }
}

function Test-CloudEnvConsistency {
    param(
        [string]$DevVarsPath,
        [string]$EnvLocalPath,
        [int]$KernelPort
    )
    $errors = New-Object System.Collections.Generic.List[string]
    $expectedApiBase = "http://127.0.0.1:$KernelPort"

    if (-not (Test-Path $DevVarsPath)) {
        $errors.Add("Missing $DevVarsPath. Run dev-stack setup or create cloud/.dev.vars with ORBIT_API_BASE_URL=$expectedApiBase.")
    } else {
        $apiBase = Read-EnvValue -FilePath $DevVarsPath -Key "ORBIT_API_BASE_URL"
        if ([string]::IsNullOrWhiteSpace($apiBase)) {
            $errors.Add("cloud/.dev.vars is missing ORBIT_API_BASE_URL (expected $expectedApiBase).")
        } elseif ($apiBase.TrimEnd("/") -ne $expectedApiBase) {
            $errors.Add("cloud/.dev.vars ORBIT_API_BASE_URL is '$apiBase', expected '$expectedApiBase'.")
        }
    }

    if (-not (Test-Path $EnvLocalPath)) {
        $errors.Add("Missing $EnvLocalPath. Create cloud/.env.local with VITE_NEON_AUTH_URL matching NEON_AUTH_BASE_URL in cloud/.dev.vars.")
    } else {
        $viteNeonUrl = Read-EnvValue -FilePath $EnvLocalPath -Key "VITE_NEON_AUTH_URL"
        $workerNeonUrl = Read-EnvValue -FilePath $DevVarsPath -Key "NEON_AUTH_BASE_URL"

        if ([string]::IsNullOrWhiteSpace($viteNeonUrl)) {
            $errors.Add("cloud/.env.local is missing or has empty VITE_NEON_AUTH_URL.")
        }
        if ([string]::IsNullOrWhiteSpace($workerNeonUrl)) {
            $errors.Add("cloud/.dev.vars is missing or has empty NEON_AUTH_BASE_URL.")
        }
        if (-not [string]::IsNullOrWhiteSpace($viteNeonUrl) -and -not [string]::IsNullOrWhiteSpace($workerNeonUrl)) {
            if ($viteNeonUrl.TrimEnd("/") -ne $workerNeonUrl.TrimEnd("/")) {
                $errors.Add("Neon Auth URL mismatch: cloud/.env.local VITE_NEON_AUTH_URL ('$viteNeonUrl') != cloud/.dev.vars NEON_AUTH_BASE_URL ('$workerNeonUrl').")
            }
        }
    }

    if ($errors.Count -gt 0) {
        Write-Host ""
        Write-Host "[dev-stack] Environment validation failed:" -ForegroundColor Red
        foreach ($err in $errors) {
            Write-Host "  ERROR: $err" -ForegroundColor Red
        }
        Write-Host ""
        exit 1
    }

    Write-Host "[dev-stack] Validated cloud/.dev.vars and cloud/.env.local consistency." -ForegroundColor Green
}

function Wait-HttpReady {
    param(
        [string]$Url,
        [string]$ServiceName,
        [int]$TimeoutSeconds = 30
    )
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        try {
            $resp = Invoke-WebRequest -Uri $Url -UseBasicParsing -TimeoutSec 2 -ErrorAction Stop
            if ($resp.StatusCode -ge 200 -and $resp.StatusCode -lt 500) {
                Write-Host "[dev-stack] $ServiceName ready ($Url -> HTTP $($resp.StatusCode))" -ForegroundColor Green
                return $true
            }
        } catch {
            # Service still starting
        }
        Start-Sleep -Milliseconds 400
    }
    Write-Host "[dev-stack] WARNING: $ServiceName did not become ready within ${TimeoutSeconds}s ($Url)" -ForegroundColor Yellow
    return $false
}

# 1. Clear stale listeners on local dev ports
Clear-StalePortListeners -Ports @($Port, 8080, 8787, 5173, 5174, 3000)

# 2. Build orbitd if missing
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

# 3. Resolve or provision local dev admin key & non-secret defaults without printing raw secrets
$generatedAdminKey = "orb_admin_" + (New-RandomHex -ByteCount 24)
$adminKey = Get-OrSetDevVar -FilePath $CloudDevVars -Key "ORBIT_ADMIN_API_KEY" -DefaultValue $generatedAdminKey
[void](Get-OrSetDevVar -FilePath $CloudDevVars -Key "ORBIT_API_BASE_URL" -DefaultValue "http://127.0.0.1:$Port")
[void](Get-OrSetDevVar -FilePath $AdminDevVars -Key "ORBIT_ADMIN_API_KEY" -DefaultValue $adminKey)
[void](Get-OrSetDevVar -FilePath $AdminDevVars -Key "ORBIT_API_BASE_URL" -DefaultValue "http://127.0.0.1:$Port")
[void](Get-OrSetDevVar -FilePath $AdminDevVars -Key "ADMIN_DEV_AUTH_BYPASS" -DefaultValue "1")
[void](Get-OrSetDevVar -FilePath $AdminDevVars -Key "REQUIRE_CF_ACCESS" -DefaultValue "0")

# 4. Validate cloud/.dev.vars and cloud/.env.local consistency
Test-CloudEnvConsistency -DevVarsPath $CloudDevVars -EnvLocalPath $CloudEnvLocal -KernelPort $Port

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
Write-Host "  Cloud Worker BFF       : http://127.0.0.1:8787"
Write-Host "  ORBIT Cloud Portal     : http://127.0.0.1:5173"
Write-Host "  God-Mode Admin Console : http://127.0.0.1:5174"
Write-Host "  Data Directory         : $DataDir"
Write-Host "  orbitd stderr log      : $OrbitdStderrLog"
Write-Host "  Secrets                : Loaded from cloud/.dev.vars & admin/.dev.vars (redacted)"
Write-Host ""

$spawnWorker = (-not $NoSpawnVite) -and (-not $NoSpawnWorker)
$childProcs = New-Object System.Collections.Generic.List[System.Diagnostics.Process]

if ($NoSpawnVite) {
    Write-Host "Run these in additional terminals:" -ForegroundColor Yellow
    Write-Host "  Tab 2 (Cloud BFF): npx --prefix cloud wrangler dev --port 8787 --ip 127.0.0.1"
    Write-Host "  Tab 3 (Cloud UI) : npm --prefix cloud run dev -- --port 5173"
    Write-Host "  Tab 4 (Admin UI) : npm --prefix admin run dev -- --port 5174"
    Write-Host ""
} else {
    Write-Host "[dev-stack] Launching Cloud Worker BFF (8787), Cloud Portal (5173), and Admin Console (5174)..." -ForegroundColor Cyan
    if ($spawnWorker) {
        $p = Start-Process -FilePath "powershell.exe" -PassThru -WorkingDirectory $CloudDir -ArgumentList @(
            "-NoExit", "-NoProfile", "-Command",
            "npx wrangler dev --port 8787 --ip 127.0.0.1"
        )
        $childProcs.Add($p)
    }
    $p = Start-Process -FilePath "powershell.exe" -PassThru -WorkingDirectory $RepoRoot -ArgumentList @(
        "-NoExit", "-NoProfile", "-Command",
        "npm --prefix cloud run dev -- --port 5173"
    )
    $childProcs.Add($p)
    $p = Start-Process -FilePath "powershell.exe" -PassThru -WorkingDirectory $RepoRoot -ArgumentList @(
        "-NoExit", "-NoProfile", "-Command",
        "npm --prefix admin run dev -- --port 5174"
    )
    $childProcs.Add($p)
}

$env:ORBIT_BIND_ADDR = "127.0.0.1:$Port"
$env:ORBIT_DATA_DIR = $DataDir
$env:ORBIT_VAULT_MASTER_KEY = $vaultMasterKey
$env:ORBIT_BOOTSTRAP_ADMIN_KEY = $adminKey
$env:ORBIT_REQUIRE_TENANT_BYOK = "1"
$env:ORBIT_CLOUD_CREDITS_ENABLED = "1"
$env:ORBIT_ENFORCE_CREDITS = "1"

$orbitArgs = @("--auth-mode", "api_key")
if (Test-Path (Join-Path $WebDist "index.html")) {
    $orbitArgs += @("--ui-dir", $WebDist)
}

# 5. Auto-restart supervisor loop for orbitd.exe with crash backoff 1s -> 2s -> 5s
$backoffSchedule = @(1, 2, 5)
$crashCount = 0
$firstBoot = $true

try {
while ($true) {
    # Rotate stderr log if it exceeds 5 MB so restarts do not lose prior crash diagnostics or grow unbounded
    if (Test-Path $OrbitdStderrLog) {
        $logItem = Get-Item $OrbitdStderrLog -ErrorAction SilentlyContinue
        if ($logItem -and $logItem.Length -gt 5MB) {
            Move-Item -Path $OrbitdStderrLog -Destination "$OrbitdStderrLog.prev" -Force -ErrorAction SilentlyContinue
        }
    }
    Write-Host "[dev-stack] Starting orbitd.exe on 127.0.0.1:$Port (stderr -> $OrbitdStderrLog)..." -ForegroundColor Cyan
    $startTime = Get-Date
    $orbitProc = $null

    try {
        $orbitProc = Start-Process `
            -FilePath $OrbitdExe `
            -ArgumentList $orbitArgs `
            -WorkingDirectory $RepoRoot `
            -NoNewWindow `
            -PassThru `
            -RedirectStandardError $OrbitdStderrLog

        $kernelReady = Wait-HttpReady -Url "http://127.0.0.1:$Port/v1/health/ready" -ServiceName "orbitd Kernel" -TimeoutSeconds 30
        if ($firstBoot -and $spawnWorker) {
            [void](Wait-HttpReady -Url "http://127.0.0.1:8787/api/health/ready" -ServiceName "Cloud Worker BFF" -TimeoutSeconds 30)
        }
        if ($firstBoot -and $kernelReady) {
            Write-Host "[dev-stack] Stack is READY (Ctrl+C to stop)." -ForegroundColor Green
            $firstBoot = $false
        }

        $orbitProc.WaitForExit()

        $exitCode = $orbitProc.ExitCode
        $uptimeSeconds = ((Get-Date) - $startTime).TotalSeconds
        if ($uptimeSeconds -ge 30) {
            $crashCount = 0
        } else {
            $crashCount++
        }

        $backoffIdx = [Math]::Min([Math]::Max($crashCount - 1, 0), $backoffSchedule.Length - 1)
        $delaySec = $backoffSchedule[$backoffIdx]

        Write-Host "[dev-stack] orbitd.exe exited unexpectedly (code=$exitCode, uptime=$([Math]::Round($uptimeSeconds, 1))s). Inspect stderr: $OrbitdStderrLog" -ForegroundColor Red
        Write-Host "[dev-stack] Restarting orbitd.exe in ${delaySec}s..." -ForegroundColor Yellow
        Start-Sleep -Seconds $delaySec
    } finally {
        if ($orbitProc -and -not $orbitProc.HasExited) {
            Stop-Process -Id $orbitProc.Id -Force -ErrorAction SilentlyContinue
        }
    }
}
} finally {
    foreach ($cp in $childProcs) {
        if ($cp -and -not $cp.HasExited) {
            try {
                & taskkill.exe /PID $cp.Id /T /F 2>$null | Out-Null
            } catch {
                Stop-Process -Id $cp.Id -Force -ErrorAction SilentlyContinue
            }
        }
    }
}
