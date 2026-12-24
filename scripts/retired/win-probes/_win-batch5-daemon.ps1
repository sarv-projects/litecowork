$ErrorActionPreference = "Continue"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"
$cargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
Write-Host "OPENCODE=$(opencode --version 2>&1)"
Write-Host "CARGO=$cargo"
# Build daemon only (faster than full Tauri) as Batch-5 packaging prerequisite
& $cargo build -j 1 -p litecoworkd --locked --release
Write-Host "DAEMON_EXIT=$LASTEXITCODE"
if (Test-Path "target\release\litecoworkd.exe") {
  Write-Host "DAEMON_BIN=target\release\litecoworkd.exe"
  (Get-Item "target\release\litecoworkd.exe").Length
} else {
  Write-Host "DAEMON_BIN=missing"
}
exit $LASTEXITCODE
