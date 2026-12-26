param(
    [string]$DbPath = ".\data\orbit.db",
    [string]$BackupDir = ".\backups",
    [int]$RetainCount = 14
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path $DbPath)) {
    throw "Database file not found: $DbPath"
}

if (-not (Test-Path $BackupDir)) {
    New-Item -ItemType Directory -Path $BackupDir -Force | Out-Null
}

$stamp = (Get-Date).ToUniversalTime().ToString("yyyyMMddTHHmmssZ")
$dest = Join-Path $BackupDir "orbit-$stamp.db"

if (-not (Get-Command sqlite3 -ErrorAction SilentlyContinue)) {
    throw "sqlite3 CLI is required for WAL-safe SQLite backups (VACUUM INTO)"
}

& sqlite3 $DbPath "VACUUM INTO '$($dest -replace "'", "''")';"
if ($LASTEXITCODE -ne 0) { throw "sqlite3 VACUUM INTO failed" }
$integrity = & sqlite3 $dest "PRAGMA integrity_check;"
if ($integrity -ne "ok") { throw "Backup integrity_check failed: $integrity" }

$hash = (Get-FileHash -Path $dest -Algorithm SHA256).Hash.ToLowerInvariant()
Set-Content -Path "$dest.sha256" -Value "$hash  $(Split-Path -Leaf $dest)" -Encoding UTF8

# Retention pruning
$existing = Get-ChildItem -Path $BackupDir -Filter "orbit-*.db" | Sort-Object LastWriteTimeUtc -Descending
if ($existing.Count -gt $RetainCount) {
    $existing | Select-Object -Skip $RetainCount | ForEach-Object {
        Remove-Item $_.FullName -Force -ErrorAction SilentlyContinue
        Remove-Item "$($_.FullName).sha256" -Force -ErrorAction SilentlyContinue
    }
}

Write-Host "SQLite backup verified: $dest (sha256=$hash)"
