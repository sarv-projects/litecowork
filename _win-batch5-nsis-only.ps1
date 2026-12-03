$ErrorActionPreference = "Continue"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\apps\litecowork-ui"
pnpm run tauri -- build --bundles nsis 2>&1 | Tee-Object -FilePath "$env:TEMP\litecowork-tauri-nsis2.log"
Write-Host "NSIS_EXIT=$LASTEXITCODE"
Get-ChildItem -Recurse ".\src-tauri\target\release\bundle\nsis" -File -ErrorAction SilentlyContinue |
  ForEach-Object { Write-Host ("BUNDLE {0} {1}" -f $_.Length, $_.FullName) }
exit $LASTEXITCODE
