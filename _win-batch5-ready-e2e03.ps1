$ErrorActionPreference = "Continue"
$bin = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\release\litecoworkd.exe"
$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
if (-not (Test-Path $bin)) { Write-Host "MISSING_DAEMON=$bin"; exit 1 }
if (-not (Test-Path $smoke)) { Write-Host "MISSING_SMOKE=$smoke"; exit 1 }

Get-Process litecoworkd,opencode -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep 2
$data = Join-Path $env:LOCALAPPDATA ("litecowork-e2e-" + [guid]::NewGuid().ToString("N").Substring(0,8))
New-Item -ItemType Directory -Force -Path $data | Out-Null
$out = Join-Path $env:TEMP "lc-wmi-out-e2e03.log"
$err = Join-Path $env:TEMP "lc-wmi-err-e2e03.log"
Remove-Item $out,$err -ErrorAction SilentlyContinue
$wrap = "cmd.exe /c `"`"$bin`" run --data-dir `"$data`" > `"$out`" 2> `"$err`"`""
$started = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
  CommandLine = $wrap
  CurrentDirectory = (Split-Path $bin)
}
Write-Host "WMI_RC=$($started.ReturnValue) DATA=$data"
$deadline = (Get-Date).AddSeconds(60)
$st = ""
do {
  Start-Sleep 2
  $st = & $bin status --data-dir $data 2>&1 | Out-String
  if ($st -match '"state":"READY"') { break }
} while ((Get-Date) -lt $deadline)
$daemon = Get-Process litecoworkd -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $daemon -or $st -notmatch '"state":"READY"') {
  Write-Host "NOT_READY"
  Write-Host $st
  Get-Content $err -Tail 80 -ErrorAction SilentlyContinue
  exit 2
}
Set-Content (Join-Path $env:TEMP "lc-ready-meta.txt") @("PID=$($daemon.Id)","DATA=$data","DAEMON=$bin") -Encoding ascii
Write-Host "DAEMON_PID=$($daemon.Id) READY_OK"
& "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\_win-batch5-e2e03-continue.ps1"
Write-Host "E2E03_EXIT=$LASTEXITCODE"
Get-Content $err -Tail 40 -ErrorAction SilentlyContinue
exit $LASTEXITCODE
