$ErrorActionPreference = "Continue"
Get-Process litecoworkd,opencode -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep 2
$env:CARGO_TERM_COLOR = "never"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"
& "C:\Users\Sonali\.cargo\bin\cargo.exe" build --release -p litecoworkd 2>&1 |
  Select-Object -Last 40
exit $LASTEXITCODE
