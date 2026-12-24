$ErrorActionPreference = "Continue"

# Restore bun shim if the rebuild script renamed a non-2.0.32 stub away.
$bun = "C:\Users\Sonali\.bun\bin"
$bunExe = Join-Path $bun "opencode.exe"
$bunBak = Join-Path $bun "opencode.exe.bak-batch5"
if (-not (Test-Path $bunExe) -and (Test-Path $bunBak)) {
  Rename-Item $bunBak "opencode.exe" -Force
  Write-Host "RESTORED_BUN_OPENCODE"
}

# Keep OpenCode config MCP-free. Pin the free opencode/big-pickle default so
# Conversation turns do not inherit the host OpenRouter route that is 402-quota.
$minimal = @"
{
  "`$schema": "https://opencode.ai/config.json",
  "model": "opencode/big-pickle"
}
"@
Set-Content "C:\Users\Sonali\.config\opencode\opencode.jsonc" -Value $minimal -Encoding utf8

Get-Process litecoworkd,opencode -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep 2

$data = Join-Path $env:LOCALAPPDATA ("litecowork-e2e-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force -Path $data | Out-Null
$bin = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\release\litecoworkd.exe"
$out = Join-Path $env:TEMP "lc-wmi-out.log"
$err = Join-Path $env:TEMP "lc-wmi-err.log"
Remove-Item $out, $err -ErrorAction SilentlyContinue
$wrap = "cmd.exe /c `"`"$bin`" run --data-dir `"$data`" > `"$out`" 2> `"$err`"`""
$started = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
  CommandLine = $wrap
  CurrentDirectory = (Split-Path $bin)
}
Write-Host "WMI_RC=$($started.ReturnValue) WRAP_PID=$($started.ProcessId) DATA=$data"
Start-Sleep 3
$daemon = Get-CimInstance Win32_Process -Filter "Name='litecoworkd.exe'" | Select-Object -First 1
if (-not $daemon) { Write-Host "NO_DAEMON"; exit 2 }
Write-Host "DAEMON_PID=$($daemon.ProcessId)"
Set-Content (Join-Path $env:TEMP "lc-ready-meta.txt") @(
  "PID=$($daemon.ProcessId)"
  "DATA=$data"
  "DAEMON=$bin"
) -Encoding ascii

$deadline = (Get-Date).AddSeconds(45)
do {
  Start-Sleep 1
  $st = & $bin status --data-dir $data 2>&1 | Out-String
  if ($st -match '"state":"READY"') { Write-Host "READY_OK"; break }
} while ((Get-Date) -lt $deadline)

& "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\_win-batch5-e2e01-continue.ps1"
$code = $LASTEXITCODE
Write-Host "CONTINUE_EXIT=$code"
Write-Host "ALIVE=$([bool](Get-Process -Id $daemon.ProcessId -ErrorAction SilentlyContinue))"
& $bin status --data-dir $data 2>&1 | Write-Host
Write-Host "---ERR---"
Get-Content $err -ErrorAction SilentlyContinue | Select-Object -Last 40
exit $code
