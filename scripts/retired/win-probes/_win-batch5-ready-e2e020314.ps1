$ErrorActionPreference = "Continue"
$bin = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\release\litecoworkd.exe"
$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
if (-not (Test-Path $bin)) { Write-Host "MISSING_DAEMON=$bin"; exit 1 }
if (-not (Test-Path $smoke)) { Write-Host "MISSING_SMOKE=$smoke"; exit 1 }

Get-Process litecoworkd,opencode -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep 2
$data = Join-Path $env:LOCALAPPDATA ("litecowork-e2e-" + [guid]::NewGuid().ToString("N").Substring(0,8))
New-Item -ItemType Directory -Force -Path $data | Out-Null
$out = Join-Path $env:TEMP "lc-wmi-out-e2e020314.log"
$err = Join-Path $env:TEMP "lc-wmi-err-e2e020314.log"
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

Write-Host '==== RUN E2E-03 ===='
& "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\_win-batch5-e2e03-continue.ps1"
$e3 = $LASTEXITCODE
Write-Host "E2E03_EXIT=$e3"

Write-Host '==== RUN E2E-14 PARTIAL ===='
# e2e14 restarts daemon against same DATA; meta rewritten on success
& "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\_win-batch5-e2e14-continue.ps1"
$e14 = $LASTEXITCODE
Write-Host "E2E14_EXIT=$e14"

Write-Host '==== RUN E2E-02 GATE (after journeys; foreign probes must not poison them) ===='
& "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\_win-batch5-e2e02-gate.ps1"
$e2 = $LASTEXITCODE
Write-Host "E2E02_GATE_EXIT=$e2"

Write-Host "SUMMARY E2E03=$e3 E2E14=$e14 E2E02=$e2"
Write-Host "---ERR---"
Get-Content $err -Tail 80 -ErrorAction SilentlyContinue
if ($e2 -ne 0 -or $e3 -ne 0 -or $e14 -ne 0) { exit 1 }
exit 0
