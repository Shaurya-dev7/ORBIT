param(
  [switch]$DryRun,
  [ValidateSet("all", "site", "cloud", "admin")]
  [string]$Only = "all",
  [string]$SiteUrl = "",
  [string]$CloudUrl = "",
  [string]$NeonAuthUrl = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$Targets = if ($Only -eq "all") { @("site", "cloud", "admin") } else { @($Only) }

if ($SiteUrl) { $env:PUBLIC_SITE_URL = $SiteUrl }
if ($CloudUrl) { $env:VITE_CLOUD_URL = $CloudUrl; $env:PUBLIC_CLOUD_URL = $CloudUrl }
if ($NeonAuthUrl) { $env:VITE_NEON_AUTH_URL = $NeonAuthUrl }

foreach ($Target in $Targets) {
  $TargetDir = Join-Path $RepoRoot $Target
  $WranglerPath = Join-Path $TargetDir "wrangler.jsonc"
  if (-not (Test-Path $WranglerPath)) {
    throw "Missing wrangler.jsonc at $WranglerPath"
  }

  Write-Host "==> [$Target] Validating wrangler.jsonc..."
  $RawJsonc = Get-Content -Raw -Path $WranglerPath
  if ($RawJsonc -match "CLOUD_DEV_AUTH_BYPASS|ADMIN_DEV_AUTH_BYPASS") {
    throw "SECURITY BLOCK: Dev auth bypass flag detected in $WranglerPath"
  }
  $CleanJson = ($RawJsonc -split "`n" | Where-Object { $_ -notmatch '^\s*//' }) -join "`n"
  $Parsed = $CleanJson | ConvertFrom-Json
  if (-not $Parsed.name) {
    throw "Invalid wrangler.jsonc in $($Target): missing 'name'"
  }
  Write-Host "    Worker name: $($Parsed.name)"

  if ($DryRun) {
    Write-Host "==> [$Target] DRY-RUN: would run npm --prefix $TargetDir run build && npx --prefix $TargetDir wrangler deploy"
    continue
  }

  if ($Target -in @("cloud", "admin")) {
    if ($env:CLOUD_DEV_AUTH_BYPASS -or $env:ADMIN_DEV_AUTH_BYPASS) {
      throw "SECURITY BLOCK: DEV_AUTH_BYPASS env var is set in current shell!"
    }
    Write-Host "==> [$Target] Checking wrangler auth..."
    & npx --prefix $TargetDir wrangler whoami | Out-Null
    if ($LASTEXITCODE -ne 0) {
      throw "Wrangler not authenticated. Run: npx wrangler login"
    }
  }

  Write-Host "==> [$Target] Building..."
  & npm --prefix $TargetDir run build
  if ($LASTEXITCODE -ne 0) {
    throw "Build failed for $Target (exit $LASTEXITCODE)"
  }

  Write-Host "==> [$Target] Deploying to Cloudflare Workers..."
  & npx --prefix $TargetDir wrangler deploy
  if ($LASTEXITCODE -ne 0) {
    throw "Wrangler deploy failed for $Target (exit $LASTEXITCODE)"
  }
}

Write-Host "Done ($($Targets -join ', '), DryRun=$DryRun)."
