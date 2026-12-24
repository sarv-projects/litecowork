$ErrorActionPreference = "Continue"

# Quarantine OpenCode MCP/plugins for host-gated probe/turn.
# Pin free opencode/big-pickle so turns do not inherit OpenRouter 402-quota.
$minimal = @"
{
  "`$schema": "https://opencode.ai/config.json",
  "model": "opencode/big-pickle"
}
"@
Set-Content "C:\Users\Sonali\.config\opencode\opencode.jsonc" -Value $minimal -Encoding utf8
if (Test-Path "C:\Users\Sonali\.config\opencode\plugins") {
  Remove-Item "C:\Users\Sonali\.config\opencode\plugins" -Recurse -Force -ErrorAction SilentlyContinue
}
# Prefer pi-node 2.0.32 via resolve_opencode_executable; do not rename bun
# shims — that races PATH and can leave the host without a fallback binary.
$piVer = cmd /c "C:\Users\Sonali\AppData\Local\pi-node\current\opencode.cmd --version" 2>&1 | Out-String
if ($piVer -notmatch "2\.0\.32") {
  Write-Host "WARN_OPENCODE_VERSION=$piVer"
}

Get-Process litecoworkd,opencode -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep 2

$env:CARGO_TERM_COLOR = "never"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"
& "C:\Users\Sonali\.cargo\bin\cargo.exe" build --release -p litecoworkd -p operator-ipc 2>&1 |
  Tee-Object -FilePath "$env:TEMP\lc-build-pipehard.log" |
  Select-Object -Last 30
if ($LASTEXITCODE -ne 0) {
  Write-Host "BUILD_FAIL=$LASTEXITCODE"
  Get-Content "$env:TEMP\lc-build-pipehard.log" -Tail 40
  exit $LASTEXITCODE
}
Write-Host "BUILD_OK"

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
Get-Content $err -ErrorAction SilentlyContinue | Select-Object -Last 20
exit $code
