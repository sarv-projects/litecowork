$ErrorActionPreference = "Continue"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"
$cargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
$sidecar = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\apps\litecowork-ui\src-tauri\binaries\litecoworkd-x86_64-pc-windows-msvc.exe"
$data = "C:\Users\Sonali\AppData\Local\Temp\litecowork-batch5-ready"
$logOut = Join-Path $env:TEMP "lc-ready-out.txt"
$logErr = Join-Path $env:TEMP "lc-ready-err.txt"

Write-Host "OPENCODE=$(opencode --version 2>&1)"
Write-Host "Stopping prior READY daemon..."
Get-Process -Id 7860 -EA SilentlyContinue | Stop-Process -Force -EA SilentlyContinue
Get-Process litecoworkd* -EA SilentlyContinue | Stop-Process -Force -EA SilentlyContinue
Start-Sleep 2

Write-Host "Building litecoworkd release..."
& $cargo build -j 1 -p litecoworkd --locked --release 2>&1 | Tee-Object -FilePath "$env:TEMP\lc-daemon-rebuild.log"
Write-Host "BUILD_EXIT=$LASTEXITCODE"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$built = "target\release\litecoworkd.exe"
if (-not (Test-Path $built)) { Write-Host "MISSING_BIN"; exit 2 }
Copy-Item -Force $built $sidecar
Write-Host "SIDECAR_LEN=$((Get-Item $sidecar).Length) TIME=$((Get-Item $sidecar).LastWriteTime)"

# Clear previous out/err
"" | Set-Content $logOut
"" | Set-Content $logErr

$proc = Start-Process -FilePath $sidecar -ArgumentList @("run","--data-dir",$data) `
  -RedirectStandardOutput $logOut -RedirectStandardError $logErr `
  -PassThru -WindowStyle Hidden
Write-Host "STARTED=$($proc.Id)"
Start-Sleep 6
if ($proc.HasExited) {
  Write-Host "EXITED=$($proc.ExitCode)"
  Get-Content $logErr -Tail 40 -EA SilentlyContinue
  exit 3
}
& $sidecar status --data-dir $data 2>&1 | Tee-Object -FilePath "$env:TEMP\lc-ready-status.json"
Write-Host "STATUS_EXIT=$LASTEXITCODE"
@(
  "PID=$($proc.Id)"
  "DATA=$data"
  "DAEMON=$sidecar"
) | Set-Content (Join-Path $env:TEMP "lc-ready-meta.txt")
Write-Host "META=$(Get-Content (Join-Path $env:TEMP 'lc-ready-meta.txt') -Raw)"
exit 0
