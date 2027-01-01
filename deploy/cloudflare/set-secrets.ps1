param(
  [ValidateSet("cloud", "admin", "all")]
  [string]$Target = "all",
  [switch]$DryRun
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path

$SecretSets = @{
  cloud = @(
    @{ Name = "ORBIT_API_BASE_URL"; Optional = $false },
    @{ Name = "ORBIT_ADMIN_API_KEY"; Optional = $false },
    @{ Name = "NEON_AUTH_BASE_URL"; Optional = $false },
    @{ Name = "NEON_AUTH_JWKS_URL"; Optional = $false },
    @{ Name = "RESEND_API_KEY"; Optional = $true },
    @{ Name = "RAZORPAY_WEBHOOK_SECRET"; Optional = $true },
    @{ Name = "DODO_WEBHOOK_SECRET"; Optional = $true }
  )
  admin = @(
    @{ Name = "ORBIT_API_BASE_URL"; Optional = $false },
    @{ Name = "ORBIT_ADMIN_API_KEY"; Optional = $false },
    @{ Name = "NEON_AUTH_BASE_URL"; Optional = $false },
    @{ Name = "NEON_AUTH_JWKS_URL"; Optional = $false },
    @{ Name = "ADMIN_EMAILS"; Optional = $false },
    @{ Name = "REQUIRE_CF_ACCESS"; Optional = $false },
    @{ Name = "CF_ACCESS_TEAM_DOMAIN"; Optional = $true },
    @{ Name = "CF_ACCESS_AUD"; Optional = $true }
  )
}

$Targets = if ($Target -eq "all") { @("cloud", "admin") } else { @($Target) }

foreach ($t in $Targets) {
  $TargetDir = Join-Path $RepoRoot $t
  Write-Host "==> [$t] Secrets:"
  foreach ($item in $SecretSets[$t]) {
    $k = $item.Name
    $opt = if ($item.Optional) { " (optional, blank to skip)" } else { "" }
    if ($DryRun) {
      Write-Host "    DRY-RUN: would prompt securely and pipe $k -> npx --prefix $TargetDir wrangler secret put $k$opt"
      continue
    }
    $sec = Read-Host -Prompt "Enter $t secret $k$opt" -AsSecureString
    $ptr = [System.Runtime.InteropServices.Marshal]::SecureStringToBSTR($sec)
    try {
      $plain = [System.Runtime.InteropServices.Marshal]::PtrToStringAuto($ptr)
      if ([string]::IsNullOrWhiteSpace($plain)) {
        if ($item.Optional) {
          Write-Host "    Skipped optional secret $k."
          continue
        }
        throw "Required secret $k cannot be blank."
      }
      $plain | & npx --prefix $TargetDir wrangler secret put $k
      if ($LASTEXITCODE -ne 0) {
        throw "Failed to upload secret $k for $t"
      }
    } finally {
      [System.Runtime.InteropServices.Marshal]::ZeroFreeBSTR($ptr)
    }
  }
}

Write-Host "Secret upload complete (DryRun=$DryRun)."
