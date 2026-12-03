$ErrorActionPreference = "Continue"
$repo = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"
$ui = Join-Path $repo "apps\litecowork-ui"
$target = Join-Path $env:LOCALAPPDATA "litecowork-tauri-target"
New-Item -ItemType Directory -Force -Path $target | Out-Null
# Sidecar must still be visible to Tauri from repo binaries/
Write-Host "CARGO_TARGET_DIR=$target"
$env:CARGO_TARGET_DIR = $target
Set-Location $ui
pnpm run tauri -- build --bundles nsis 2>&1 | Tee-Object -FilePath "$env:TEMP\litecowork-tauri-nsis-temp.log"
Write-Host "NSIS_EXIT=$LASTEXITCODE"
Get-ChildItem -Recurse (Join-Path $target "release\bundle") -File -ErrorAction SilentlyContinue |
  ForEach-Object { Write-Host ("BUNDLE {0} {1}" -f $_.Length, $_.FullName) }
exit $LASTEXITCODE
