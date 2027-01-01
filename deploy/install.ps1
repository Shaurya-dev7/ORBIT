param(
    [string]$Version = $(if ($env:ORBIT_VERSION) { $env:ORBIT_VERSION } else { "latest" }),
    [string]$InstallDir = $(if ($env:ORBIT_INSTALL_DIR) { $env:ORBIT_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "orbit\bin" }),
    [switch]$DryRun,
    [switch]$Help
)

$ErrorActionPreference = "Stop"

if ($Help) {
    Write-Output "Usage: install.ps1 [-Version <tag|latest>] [-InstallDir <path>] [-DryRun] [-Help]"
    exit 0
}

$Archive = "orbit-windows-x86_64.zip"
$BaseUrl = if ($Version -eq "latest") {
    "https://github.com/Shaurya-dev7/ORBIT/releases/latest/download"
} else {
    "https://github.com/Shaurya-dev7/ORBIT/releases/download/$Version"
}

Write-Output "ORBIT installer: $BaseUrl/$Archive -> $InstallDir"
if ($DryRun) {
    Write-Output "Dry run complete (no files downloaded)."
    exit 0
}

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("orbit-install-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TmpDir | Out-Null
try {
    $ArchivePath = Join-Path $TmpDir $Archive
    $SumsPath = Join-Path $TmpDir "SHA256SUMS"
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath -UseBasicParsing
    Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS" -OutFile $SumsPath -UseBasicParsing

    $ExpectedLine = Get-Content $SumsPath | Where-Object { $_ -match "\s+$([regex]::Escape($Archive))$" } | Select-Object -First 1
    if (-not $ExpectedLine) {
        throw "SHA256SUMS missing entry for $Archive"
    }
    $ExpectedHash = ($ExpectedLine -split "\s+")[0].ToLowerInvariant()
    $ActualHash = (Get-FileHash -Algorithm SHA256 -Path $ArchivePath).Hash.ToLowerInvariant()
    if ($ExpectedHash -ne $ActualHash) {
        throw "SHA-256 mismatch for ${Archive}: expected $ExpectedHash, got $ActualHash"
    }

    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Expand-Archive -Path $ArchivePath -DestinationPath $InstallDir -Force
    Write-Output "Installed ORBIT to $InstallDir. Try: orbit guide quickstart"
} finally {
    Remove-Item -Recurse -Force -Path $TmpDir -ErrorAction SilentlyContinue
}
