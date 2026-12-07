# Builds Perch and writes the two files a GitHub release needs for the in-app updater:
#   dist\perch.exe     the app (it installs itself the first time it runs)
#   dist\latest.json   what the updater reads: version, download URL, SHA-256, notes
# Then: create a release tagged v<version> and attach both files. The updater reads
#   https://github.com/<owner>/<repo>/releases/latest/download/latest.json
# (the repository, or a separate public one for releases, must be public).
param([string]$Notes = "", [string]$Repo = "raphael0002/Piko")
$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot)
cargo build --release
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\perch.exe dist\perch.exe -Force
$sha = (Get-FileHash dist\perch.exe -Algorithm SHA256).Hash.ToLower()
[ordered]@{
  version = $version
  url     = "https://github.com/$Repo/releases/download/v$version/perch.exe"
  sha256  = $sha
  notes   = $Notes
} | ConvertTo-Json | Set-Content -Encoding utf8 dist\latest.json
Write-Host "Perch $version -> dist\perch.exe ($sha)"
Write-Host "gh release create v$version dist\perch.exe dist\latest.json --title `"Perch $version`" --notes `"$Notes`""
