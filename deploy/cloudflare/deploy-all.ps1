param(
  [switch]$DryRun,
  [ValidateSet("all", "site", "cloud", "admin")]
  [string]$Only = "all"
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path

$Targets = if ($Only -eq "all") { @("site", "cloud", "admin") } else { @($Only) }

foreach ($Target in $Targets) {
  $TargetDir = Join-Path $RepoRoot $Target
  $WranglerPath = Join-Path $TargetDir "wrangler.jsonc"
  if (-not (Test-Path $WranglerPath)) {
    throw "Missing wrangler.jsonc at $WranglerPath"
  }

  Write-Host "==> [$Target] Validating wrangler.jsonc..."
  $RawJsonc = Get-Content -Raw -Path $WranglerPath
  $CleanJson = ($RawJsonc -split "`n" | Where-Object { $_ -notmatch '^\s*//' }) -join "`n"
  $Parsed = $CleanJson | ConvertFrom-Json
  if (-not $Parsed.name) {
    throw "Invalid wrangler.jsonc in $($Target): missing 'name'"
  }
  Write-Host "    Worker name: $($Parsed.name)"

  Write-Host "==> [$Target] Building..."
  & npm --prefix $TargetDir run build
  if ($LASTEXITCODE -ne 0) {
    throw "Build failed for $Target (exit $LASTEXITCODE)"
  }

  if ($DryRun) {
    Write-Host "==> [$Target] DRY-RUN: would execute: npx --prefix $TargetDir wrangler deploy"
  } else {
    Write-Host "==> [$Target] Deploying to Cloudflare Workers..."
    & npx --prefix $TargetDir wrangler deploy
    if ($LASTEXITCODE -ne 0) {
      throw "Wrangler deploy failed for $Target (exit $LASTEXITCODE)"
    }
  }
}

Write-Host "Done ($($Targets -join ', '), DryRun=$DryRun)."
