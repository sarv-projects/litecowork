$ErrorActionPreference = "Continue"
$bin = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\release\litecoworkd.exe"
$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
Get-Process litecoworkd,opencode -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep 2
$data = Join-Path $env:LOCALAPPDATA ("litecowork-smoke-" + [guid]::NewGuid().ToString("N").Substring(0,8))
New-Item -ItemType Directory -Force -Path $data | Out-Null
$out = Join-Path $env:TEMP "lc-min-out.log"
$err = Join-Path $env:TEMP "lc-min-err.log"
Remove-Item $out,$err -ErrorAction SilentlyContinue
$wrap = "cmd.exe /c `"`"$bin`" run --data-dir `"$data`" > `"$out`" 2> `"$err`"`""
$started = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
  CommandLine = $wrap
  CurrentDirectory = (Split-Path $bin)
}
Write-Host "WMI=$($started.ReturnValue) DATA=$data"
$deadline = (Get-Date).AddSeconds(45)
$st = ""
do {
  Start-Sleep 2
  $st = & $bin status --data-dir $data 2>&1 | Out-String
  if ($st -match '"state":"READY"') { break }
} while ((Get-Date) -lt $deadline)
Write-Host "STATUS=$($st.Trim())"
$env:LITECOWORK_SMOKE_BODY = '{"name":"min"}'
$env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY = "min-" + [guid]::NewGuid().ToString("N").Substring(0,8)
$raw = & $smoke $data POST /v1/workspaces 2>&1 | Out-String
Write-Host "SMOKE=$($raw.Trim())"
Write-Host "ALIVE=$([bool](Get-Process litecoworkd -ErrorAction SilentlyContinue))"
Write-Host "ERRTAIL="
Get-Content $err -Tail 40 -ErrorAction SilentlyContinue
if ($raw -match 'status=20') { Write-Host 'MIN_CONNECT_OK'; exit 0 }
Write-Host 'MIN_CONNECT_FAIL'
exit 1
