$ErrorActionPreference = "Stop"
$outDir = Join-Path $PSScriptRoot "..\src-tauri\resources"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$files = @(
    @{
        Name = "GeoSite.dat"
        Urls = @(
            "https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geosite.dat",
            "https://fastly.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geosite.dat",
            "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geosite.dat"
        )
        MinBytes = 1000000
    },
    @{
        Name = "GeoIP.dat"
        Urls = @(
            "https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.dat",
            "https://fastly.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.dat",
            "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geoip.dat"
        )
        MinBytes = 5000000
    }
)

foreach ($item in $files) {
    $dest = Join-Path $outDir $item.Name
    $tmp = "$dest.tmp"
    $ok = $false
    foreach ($url in $item.Urls) {
        Write-Host "Downloading $($item.Name) from $url ..."
        if (Test-Path $tmp) { Remove-Item $tmp -Force }
        & curl.exe -fsSL --retry 2 --connect-timeout 15 --max-time 180 -o $tmp $url
        if ($LASTEXITCODE -eq 0 -and (Test-Path $tmp)) {
            $size = (Get-Item $tmp).Length
            if ($size -ge $item.MinBytes) {
                Move-Item -Path $tmp -Destination $dest -Force
                Write-Host "Installed $($item.Name) ($size bytes) -> $dest"
                $ok = $true
                break
            }
            Write-Warning "Downloaded $($item.Name) is too small ($size bytes), trying next mirror..."
            Remove-Item $tmp -Force
        }
    }
    if (-not $ok) {
        throw "Failed to download $($item.Name) from all mirrors"
    }
}
