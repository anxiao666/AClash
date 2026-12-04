$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $resDir = Join-Path $root "src-tauri\resources"
    if (-not (Test-Path (Join-Path $resDir "GeoSite.dat")) -or -not (Test-Path (Join-Path $resDir "GeoIP.dat"))) {
        & (Join-Path $PSScriptRoot "download-geodata.ps1")
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    npm run tauri build
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    $nsisDir = Join-Path $root "src-tauri\target\release\bundle\nsis"
    $releaseDir = Join-Path $root "release"
    New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null

    $installers = Get-ChildItem -Path $nsisDir -Filter "*-setup.exe" | Sort-Object LastWriteTime -Descending
    if (-not $installers) {
        Write-Error "No NSIS installer found in $nsisDir"
    }
    $latest = $installers[0]
    $dest = Join-Path $releaseDir $latest.Name
    Move-Item -Path $latest.FullName -Destination $dest -Force
    Write-Host "Moved installer -> $dest"
} finally {
    Pop-Location
}
