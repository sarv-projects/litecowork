$ErrorActionPreference = "Continue"
$daemon = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\apps\litecowork-ui\src-tauri\binaries\litecoworkd-x86_64-pc-windows-msvc.exe"
$data = "C:\Users\Sonali\AppData\Local\app.litecowork.desktop"
Write-Host "DAEMON=$daemon"
Write-Host "DATA=$data"
Get-Process litecoworkd,litecowork-ui -EA SilentlyContinue | Stop-Process -Force -EA SilentlyContinue
Start-Sleep 2
# Ensure private dir ACL is owner-only enough for status/run
icacls $data 2>&1 | Select-Object -First 15
$proc = Start-Process -FilePath $daemon -ArgumentList @("run","--data-dir",$data) -PassThru -WindowStyle Hidden
Write-Host "STARTED=$($proc.Id)"
Start-Sleep 5
if ($proc.HasExited) {
  Write-Host "EXITED=$($proc.ExitCode)"
  exit 1
}
& $daemon status --data-dir $data 2>&1
Write-Host "STATUS_EXIT=$LASTEXITCODE"
# Leave running briefly then stop for cleanliness of this slice
Start-Sleep 3
Stop-Process -Id $proc.Id -Force -EA SilentlyContinue
Get-Process litecoworkd -EA SilentlyContinue | Stop-Process -Force -EA SilentlyContinue
Write-Host STOPPED
exit 0
