$ErrorActionPreference = "Continue"

# Quarantine user MCP/plugins for this host-gated run
@'
{
  "$schema": "https://opencode.ai/config.json"
}
'@ | Set-Content "C:\Users\Sonali\.config\opencode\opencode.jsonc" -Encoding utf8
if ((Test-Path "C:\Users\Sonali\.config\opencode\plugins") -and -not (Test-Path "C:\Users\Sonali\.config\opencode\plugins.bak-e2e01")) {
  Rename-Item "C:\Users\Sonali\.config\opencode\plugins" "plugins.bak-e2e01"
} elseif (Test-Path "C:\Users\Sonali\.config\opencode\plugins") {
  Remove-Item "C:\Users\Sonali\.config\opencode\plugins" -Recurse -Force
}
if (Test-Path "C:\Users\Sonali\.bun\bin\opencode.exe") {
  $v = cmd /c "`"C:\Users\Sonali\.bun\bin\opencode.exe`" --version" 2>&1 | Out-String
  if ($v -notmatch "2\.0\.32") {
    Rename-Item "C:\Users\Sonali\.bun\bin\opencode.exe" "opencode.exe.bak-batch5" -Force -ErrorAction SilentlyContinue
  }
}

Get-Process litecoworkd,opencode -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep 2

$data = Join-Path $env:LOCALAPPDATA ("litecowork-e2e-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force -Path $data | Out-Null
$bin = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\release\litecoworkd.exe"
$out = Join-Path $env:TEMP "lc-turn-crash-out.log"
$err = Join-Path $env:TEMP "lc-turn-crash-err.log"
Remove-Item $out, $err -ErrorAction SilentlyContinue

# WMI launch (not Cursor job)
$cmd = "`"$bin`" run --data-dir `"$data`""
$started = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
  CommandLine = $cmd
  CurrentDirectory = (Split-Path $bin)
}
Write-Host "WMI PID=$($started.ProcessId) DATA=$data RC=$($started.ReturnValue)"
Set-Content (Join-Path $env:TEMP "lc-ready-meta.txt") @(
  "PID=$($started.ProcessId)"
  "DATA=$data"
  "DAEMON=$bin"
) -Encoding ascii

$deadline = (Get-Date).AddSeconds(40)
do {
  Start-Sleep 1
  $st = & $bin status --data-dir $data 2>&1 | Out-String
  if ($st -match '"state":"READY"') { Write-Host "READY"; break }
} while ((Get-Date) -lt $deadline)
Start-Sleep 2

$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
function Inv([string]$Label, [string]$Method, [string]$Path, [string]$Body = "", [string]$Idem = "", [string]$Ws = "", [string]$If = "") {
  $env:LITECOWORK_SMOKE_BODY = $Body
  if ($Idem) { $env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY = $Idem } else { Remove-Item Env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY -EA SilentlyContinue }
  if ($Ws) { $env:LITECOWORK_SMOKE_WORKSPACE_ID = $Ws } else { Remove-Item Env:LITECOWORK_SMOKE_WORKSPACE_ID -EA SilentlyContinue }
  if ($If) { $env:LITECOWORK_SMOKE_IF_MATCH = $If } else { Remove-Item Env:LITECOWORK_SMOKE_IF_MATCH -EA SilentlyContinue }
  Remove-Item Env:LITECOWORK_SMOKE_DESCRIPTOR_REVISION -EA SilentlyContinue
  $raw = & $smoke $data $Method $Path 2>&1 | Out-String
  $alive = [bool](Get-Process -Id $started.ProcessId -EA SilentlyContinue)
  Write-Host "==== $Label alive=$alive ===="
  Write-Host ($raw.Trim().Substring(0, [Math]::Min(400, $raw.Trim().Length)))
  return $raw
}

$raw = Inv "ws" "POST" "/v1/workspaces" '{"name":"turn-crash"}' ("ws-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
if ($raw -notmatch 'workspace_id":"([^"]+)"') { exit 2 }
$ws = $Matches[1]
Inv "enroll" "POST" "/v1/workspaces/$ws/runtime-bindings/local-enrollment" "" ("en-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws "1" | Out-Null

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
Inv "root" "POST" "/__litecowork_local/workspace-root-selection" $rootBody ("root-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws | Out-Null

$raw = Inv "probe" "POST" "/v1/agent-profiles/probe" '{"provider_key":"OPENCODE"}' ("probe-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws
if ($raw -notmatch '"compatible":true') { Write-Host "PROBE_NOT_COMPAT"; exit 6 }
$profileId = "agent_profile_opencode_server"
if ($raw -match 'agent_profile_id":"([^"]+)"') { $profileId = $Matches[1] }

$bindBody = (@{ workspace_id = $ws; agent_profile_id = $profileId; lead_eligible = $true } | ConvertTo-Json -Compress)
$raw = Inv "bind" "POST" "/v1/agent-bindings" $bindBody ("ab-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws
$bindingId = ($raw | Select-String -Pattern 'agent_binding_id":"([^"]+)"').Matches[0].Groups[1].Value
$bindingVer = 1
if ($raw -match '"version":(\d+)') { $bindingVer = [int]$Matches[1] }

$raw = Inv "desc" "POST" "/v1/agent-profiles/$profileId/refresh" "" ("desc-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws
$digest = ($raw | Select-String -Pattern 'descriptor_digest":"(sha256:[a-f0-9]+)"').Matches[0].Groups[1].Value
$env:LITECOWORK_SMOKE_DESCRIPTOR_REVISION = $digest
$raw = Inv "enable" "POST" "/v1/agent-bindings/$bindingId/enable" "" ("en-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws "$bindingVer"
Remove-Item Env:LITECOWORK_SMOKE_DESCRIPTOR_REVISION -EA SilentlyContinue
if ($raw -match '"version":(\d+)') { $bindingVer = [int]$Matches[1] }

$raw = Inv "listws" "GET" "/v1/workspaces"
$wsVer = 1
if ($raw -match "workspace_id`":`"$ws`"[\s\S]*?`"version`":(\d+)") { $wsVer = [int]$Matches[1] }
# fallback parse
$hit = ($raw | Select-String -Pattern "workspace_id`":`"$([regex]::Escape($ws))`"[\s\S]{0,400}?`"version`":(\d+)" -AllMatches)
if ($hit) { $wsVer = [int]$hit.Matches[0].Groups[1].Value }
$defBody = (@{ agent_binding_id = $bindingId } | ConvertTo-Json -Compress)
Inv "default" "PATCH" "/v1/workspaces/$ws/default-agent-binding" $defBody ("def-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws "$wsVer" | Out-Null

$firstBody = (@{
  workspace_id = $ws
  title = "turn-crash"
  content = @(@{ kind = "TEXT"; text = "Reply with exactly the word pong and nothing else." })
  resource_refs = @()
  agent_binding_id = $bindingId
  presentation_preference = "AUTO"
} | ConvertTo-Json -Compress -Depth 6)

Write-Host "FIRST_TURN_AT=$(Get-Date -Format o)"
$raw = Inv "first-turn" "POST" "/v1/conversations/first-turn" $firstBody ("ft-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws
$con = if ($raw -match 'conversation_id":"(con_[^"]+)"') { $Matches[1] } else { "" }
$turn = if ($raw -match 'turn_id":"(turn_[^"]+)"') { $Matches[1] } else { "" }
Write-Host "CON=$con TURN=$turn"

for ($i = 0; $i -lt 24; $i++) {
  Start-Sleep 2
  $alive = [bool](Get-Process -Id $started.ProcessId -EA SilentlyContinue)
  $oc = @(Get-CimInstance Win32_Process -Filter "Name='opencode.exe'" -EA SilentlyContinue)
  Write-Host ("t={0}s alive={1} opencode={2}" -f ($i * 2), $alive, $oc.Count)
  if ($oc.Count -gt 0) {
    $oc | ForEach-Object { Write-Host ("  oc pid={0} ppid={1} cmd={2}" -f $_.ProcessId, $_.ParentProcessId, $_.CommandLine.Substring(0, [Math]::Min(160, $_.CommandLine.Length))) }
  }
  if (-not $alive) {
    Write-Host "DAEMON_DEAD"
    & $bin status --data-dir $data 2>&1 | Write-Host
    break
  }
  if ($con) {
    $env:LITECOWORK_SMOKE_WORKSPACE_ID = $ws
    $pres = & $smoke $data GET "/v1/conversations/$con/presentation" 2>&1 | Out-String
    if ($pres -match 'turn_status":"([^"]+)"') { Write-Host "turn_status=$($Matches[1])" }
    if ($pres -match 'reason_code":"([^"]+)"') { Write-Host "reason=$($Matches[1])" }
    if ($pres -match '"pong"') { Write-Host "GOT_PONG" }
    if ($pres -match 'turn_status":"(COMPLETED|FAILED|CANCELLED)"') { break }
  }
}

Write-Host "FINAL_ALIVE=$([bool](Get-Process -Id $started.ProcessId -EA SilentlyContinue))"
& $bin status --data-dir $data 2>&1 | Write-Host
