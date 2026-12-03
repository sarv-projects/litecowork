$ErrorActionPreference = "Continue"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\apps\litecowork-ui"
Write-Host "OPENCODE=$(opencode --version 2>&1)"
Write-Host "CWD=$(Get-Location)"
# Sidecar already staged; skip rebuild via env if supported — otherwise build uses existing binary after cargo --target
# Unsigned packaged build for Batch-5 evidence (signing is B-43)
$env:TAURI_SIGNING_PRIVATE_KEY = $null
pnpm run tauri -- build --no-bundle 2>&1 | Tee-Object -FilePath "$env:TEMP\litecowork-tauri-build.log"
Write-Host "TAURI_EXIT=$LASTEXITCODE"
# Also try NSIS if no-bundle succeeded and time allows — owner signing still open
if ($LASTEXITCODE -eq 0) {
  Write-Host "NO_BUNDLE_OK"
}
exit $LASTEXITCODE
