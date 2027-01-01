param(
  [Parameter(Mandatory = $false)][string]$SiteUrl = "",
  [Parameter(Mandatory = $false)][string]$CloudUrl = "",
  [Parameter(Mandatory = $false)][string]$AdminUrl = "",
  [Parameter(Mandatory = $false)][string]$ApiUrl = "",
  [switch]$Help
)

$ErrorActionPreference = "Stop"

if ($Help -or (-not $SiteUrl -and -not $CloudUrl -and -not $AdminUrl -and -not $ApiUrl)) {
  Write-Output "Usage: verify-cloudflare.ps1 -SiteUrl https://yourdomain.com -CloudUrl https://app.yourdomain.com -AdminUrl https://admin.yourdomain.com -ApiUrl https://api.yourdomain.com"
  exit 0
}

function Assert-Status([string]$Url, [string]$Method, [int[]]$Allowed, [string]$Label) {
  try {
    $resp = Invoke-WebRequest -Uri $Url -Method $Method -MaximumRedirection 0 -UseBasicParsing -ErrorAction Stop
    $code = [int]$resp.StatusCode
    $hsts = $resp.Headers["Strict-Transport-Security"]
  } catch {
    if ($_.Exception.Response) {
      $code = [int]$_.Exception.Response.StatusCode
      $hsts = $_.Exception.Response.Headers["Strict-Transport-Security"]
    } else {
      throw "$Label failed: $($_.Exception.Message)"
    }
  }
  if ($Allowed -notcontains $code) {
    throw "$Label returned HTTP $code (expected $($Allowed -join '/'))"
  }
  Write-Output "[OK] $Label -> HTTP $code (HSTS=$($null -ne $hsts))"
}

if ($ApiUrl) {
  Assert-Status "$ApiUrl/v1/health/ready" "GET" @(200) "Kernel /v1/health/ready"
}
if ($SiteUrl) {
  Assert-Status "$SiteUrl/" "GET" @(200) "Site /"
  Assert-Status "$SiteUrl/llms.txt" "GET" @(200) "Site /llms.txt"
}
if ($CloudUrl) {
  Assert-Status "$CloudUrl/api/public/status" "GET" @(200) "Cloud /api/public/status"
  Assert-Status "$CloudUrl/api/cloud/bootstrap" "POST" @(401, 403) "Cloud unauth /api/cloud/bootstrap"
}
if ($AdminUrl) {
  Assert-Status "$AdminUrl/api/admin/overview" "GET" @(302, 401, 403) "Admin unauth /api/admin/overview"
}

Write-Output "All Cloudflare live smoke checks PASSED!"
