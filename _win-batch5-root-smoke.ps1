$ErrorActionPreference = "Continue"
Get-Process litecoworkd -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep 1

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

$deadline = (Get-Date).AddSeconds(40)
do {
  Start-Sleep 2
  $st = & $bin status --data-dir $data 2>&1 | Out-String
  if ($st -match '"state":"READY"') {
    Write-Host "READY"
    break
  }
  Write-Host $st.Trim()
} while ((Get-Date) -lt $deadline)

$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
function Inv([string]$Label, [string]$Method, [string]$Path, [string]$Body = "", [string]$Idem = "", [string]$Ws = "", [string]$If = "") {
  $env:LITECOWORK_SMOKE_BODY = $Body
  if ($Idem) { $env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY = $Idem } else { Remove-Item Env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY -ErrorAction SilentlyContinue }
  if ($Ws) { $env:LITECOWORK_SMOKE_WORKSPACE_ID = $Ws } else { Remove-Item Env:LITECOWORK_SMOKE_WORKSPACE_ID -ErrorAction SilentlyContinue }
  if ($If) { $env:LITECOWORK_SMOKE_IF_MATCH = $If } else { Remove-Item Env:LITECOWORK_SMOKE_IF_MATCH -ErrorAction SilentlyContinue }
  $raw = & $smoke $data $Method $Path 2>&1 | Out-String
  Write-Host "==== $Label ===="
  Write-Host $raw.Trim()
  $alive = Get-Process -Id $started.ProcessId -ErrorAction SilentlyContinue
  Write-Host "DAEMON_ALIVE=$([bool]$alive)"
  return $raw
}

$raw = Inv "ws" "POST" "/v1/workspaces" '{"name":"root-test"}' ("ws-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
if ($raw -notmatch 'workspace_id":"([^"]+)"') { exit 2 }
$ws = $Matches[1]
Write-Host "WS=$ws"

$raw = Inv "enroll" "POST" "/v1/workspaces/$ws/runtime-bindings/local-enrollment" "" ("en-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws "1"
if ($raw -notmatch 'status=20') { exit 3 }

$rootDir = Join-Path $env:LOCALAPPDATA ("lc-root-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force -Path $rootDir | Out-Null
$rootB64 = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($rootDir)).TrimEnd("=").Replace("+", "-").Replace("/", "_")
$rootBody = (@{
  workspace_id = $ws
  expected_workspace_version = 1
  selected_path_base64 = $rootB64
  watch_policy = "METADATA"
  replication_policy = "NONE"
} | ConvertTo-Json -Compress)
$raw = Inv "root" "POST" "/__litecowork_local/workspace-root-selection" $rootBody ("root-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws
Write-Host "ROOT_DIR=$rootDir"
& $bin status --data-dir $data 2>&1 | Write-Host
if ($raw -match 'status=20') { Write-Host "ROOT_OK"; exit 0 } else { Write-Host "ROOT_FAIL"; exit 12 }
