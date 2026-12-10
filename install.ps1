# dakun installer for Windows.
#   irm https://raw.githubusercontent.com/HiteshRohira/dakun/main/install.ps1 | iex
# Options (environment variables):
#   $env:DAKUN_VERSION = "v0.2.0"      install a specific release (default: latest)
#   $env:DAKUN_INSTALL_DIR = "C:\path"  install location (default: %LOCALAPPDATA%\dakun\bin)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$repo = "HiteshRohira/dakun"
$version = if ($env:DAKUN_VERSION) { $env:DAKUN_VERSION } else { "latest" }
$dir = if ($env:DAKUN_INSTALL_DIR) { $env:DAKUN_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "dakun\bin" }

$arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64" -or $env:PROCESSOR_ARCHITEW6432 -eq "ARM64") { "aarch64" } else { "x86_64" }
$asset = "dakun-$arch-pc-windows-msvc.zip"
$base = if ($version -eq "latest") { "https://github.com/$repo/releases/latest/download" } else { "https://github.com/$repo/releases/download/$version" }

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("dakun-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    Write-Host "Downloading $asset ($version)..."
    Invoke-WebRequest -UseBasicParsing "$base/$asset" -OutFile "$tmp\$asset"
    Invoke-WebRequest -UseBasicParsing "$base/$asset.sha256" -OutFile "$tmp\$asset.sha256"

    $expected = ((Get-Content "$tmp\$asset.sha256" -Raw).Trim() -split "\s+")[0].ToLower()
    $actual = (Get-FileHash "$tmp\$asset" -Algorithm SHA256).Hash.ToLower()
    if ($expected -ne $actual) { throw "checksum mismatch (expected $expected, got $actual)" }

    Expand-Archive "$tmp\$asset" -DestinationPath $tmp -Force
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
    Copy-Item "$tmp\dakun.exe" (Join-Path $dir "dakun.exe") -Force
} finally {
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if (-not (($userPath -split ";") -contains $dir)) {
    [Environment]::SetEnvironmentVariable("Path", (($userPath.TrimEnd(";"), $dir) -join ";").TrimStart(";"), "User")
    $env:Path = "$env:Path;$dir"
    Write-Host "Added $dir to your user PATH (open a new terminal to pick it up)."
}
Write-Host "Installed $(& (Join-Path $dir 'dakun.exe') --version) to $dir\dakun.exe"
