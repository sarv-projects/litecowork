$ErrorActionPreference = "Continue"
Write-Host "OPENCODE=$(opencode --version 2>&1)"
$setup = Join-Path $env:LOCALAPPDATA "litecowork-tauri-target\release\bundle\nsis\LiteCowork_0.1.0_x64-setup.exe"
$msi = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\apps\litecowork-ui\src-tauri\target\release\bundle\msi\LiteCowork_0.1.0_x64_en-US.msi"
$exe = Join-Path $env:LOCALAPPDATA "litecowork-tauri-target\release\litecowork-ui.exe"
Write-Host "SETUP=$setup EXISTS=$([bool](Test-Path $setup)) SIZE=$((Get-Item $setup -EA SilentlyContinue).Length)"
Write-Host "MSI=$msi EXISTS=$([bool](Test-Path $msi)) SIZE=$((Get-Item $msi -EA SilentlyContinue).Length)"
Write-Host "EXE=$exe EXISTS=$([bool](Test-Path $exe)) SIZE=$((Get-Item $exe -EA SilentlyContinue).Length)"

# Prefer launching the built app EXE (no install elevation) for a bounded smoke.
# Packaged install USER journey remains separate (may need admin / SmartScreen).
if (-not (Test-Path $exe)) { Write-Host "NO_EXE"; exit 2 }
$log = Join-Path $env:TEMP "litecowork-ui-smoke.log"
Remove-Item $log -EA SilentlyContinue
$proc = Start-Process -FilePath $exe -PassThru -WindowStyle Normal -RedirectStandardError $log
Write-Host "STARTED_PID=$($proc.Id)"
Start-Sleep -Seconds 20
if ($proc.HasExited) {
  Write-Host "EXITED_EARLY code=$($proc.ExitCode)"
  Get-Content $log -EA SilentlyContinue | Select-Object -First 40
  exit 1
}
Write-Host "STILL_RUNNING_AFTER_20S=1"
# Stop without claiming USER qualification
Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 2
Write-Host "STOPPED"
exit 0
