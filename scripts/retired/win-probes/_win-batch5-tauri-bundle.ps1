$ErrorActionPreference = "Continue"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\apps\litecowork-ui"
Write-Host "OPENCODE=$(opencode --version 2>&1)"

$nsis = ".\src-tauri\target\release\bundle\nsis\LiteCowork_0.1.0_x64-setup.exe"
$msi = ".\src-tauri\target\release\bundle\msi\LiteCowork_0.1.0_x64_en-US.msi"
foreach ($path in @($nsis, $msi)) {
  if (Test-Path $path) {
    $bak = "$path.bak-$(Get-Date -Format 'yyyyMMddHHmmss')"
    try {
      Move-Item -Force $path $bak
      Write-Host "MOVED $path -> $bak"
    } catch {
      Write-Host "MOVE_FAIL $path : $($_.Exception.Message)"
      Remove-Item -Force $path -ErrorAction SilentlyContinue
    }
  }
}

# Separate --bundles tokens (comma form collapses under pnpm/ps)
pnpm run tauri -- build --bundles nsis 2>&1 | Tee-Object -FilePath "$env:TEMP\litecowork-tauri-nsis.log"
Write-Host "NSIS_EXIT=$LASTEXITCODE"
pnpm run tauri -- build --bundles msi 2>&1 | Tee-Object -FilePath "$env:TEMP\litecowork-tauri-msi.log"
Write-Host "MSI_EXIT=$LASTEXITCODE"

Get-ChildItem -Recurse ".\src-tauri\target\release\bundle" -File -ErrorAction SilentlyContinue |
  ForEach-Object { Write-Host ("BUNDLE {0} {1}" -f $_.Length, $_.FullName) }

if ((Test-Path $nsis) -and (Test-Path $msi)) { exit 0 }
exit 1
