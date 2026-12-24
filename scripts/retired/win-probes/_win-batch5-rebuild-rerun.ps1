$ErrorActionPreference = "Continue"
Get-Process litecoworkd -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep 2

$env:CARGO_TERM_COLOR = "never"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"
& "C:\Users\Sonali\.cargo\bin\cargo.exe" build --release -p litecoworkd 2>&1 |
  Tee-Object -FilePath "$env:TEMP\lc-build-incarnation.log" |
  Select-Object -Last 25
if ($LASTEXITCODE -ne 0) {
  Write-Host "BUILD_FAIL=$LASTEXITCODE"
  exit $LASTEXITCODE
}
Write-Host "BUILD_OK"

$data = Join-Path $env:LOCALAPPDATA ("litecowork-e2e-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force -Path $data | Out-Null
$bin = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\release\litecoworkd.exe"
$cmd = "`"$bin`" run --data-dir `"$data`""
$started = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
  CommandLine = $cmd
  CurrentDirectory = (Split-Path $bin)
}
Write-Host "WMI_RC=$($started.ReturnValue) PID=$($started.ProcessId) DATA=$data"
Set-Content (Join-Path $env:TEMP "lc-ready-meta.txt") @(
  "PID=$($started.ProcessId)"
  "DATA=$data"
  "DAEMON=$bin"
) -Encoding ascii

$deadline = (Get-Date).AddSeconds(45)
do {
  Start-Sleep 2
  $st = & $bin status --data-dir $data 2>&1 | Out-String
  if ($st -match '"state":"READY"') {
    Write-Host "READY_OK"
    break
  }
} while ((Get-Date) -lt $deadline)

& "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\_win-batch5-e2e01-continue.ps1"
exit $LASTEXITCODE
