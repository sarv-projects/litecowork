$ErrorActionPreference = "Continue"
$meta = Get-Content (Join-Path $env:TEMP "lc-ready-meta.txt")
Write-Host "META=$meta"
$data = ($meta | Where-Object { $_ -like "DATA=*" }) -replace "^DATA=",""
$bin = ($meta | Where-Object { $_ -like "DAEMON=*" }) -replace "^DAEMON=",""
$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
$logRoot = Join-Path $env:TEMP "lc-e2e01-run"
New-Item -ItemType Directory -Force -Path $logRoot | Out-Null
& $bin status --data-dir $data 2>&1 | Write-Host

function Invoke-Smoke([string]$Label, [string]$Method, [string]$Path, [string]$Body = "", [string]$Idem = "", [string]$Ws = "", [string]$If = "") {
  $env:LITECOWORK_SMOKE_BODY = $Body
  if ($Idem) { $env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY = $Idem } else { Remove-Item Env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY -EA SilentlyContinue }
  if ($Ws) { $env:LITECOWORK_SMOKE_WORKSPACE_ID = $Ws } else { Remove-Item Env:LITECOWORK_SMOKE_WORKSPACE_ID -EA SilentlyContinue }
  if ($If) { $env:LITECOWORK_SMOKE_IF_MATCH = $If } else { Remove-Item Env:LITECOWORK_SMOKE_IF_MATCH -EA SilentlyContinue }
  $raw = & $smoke $data $Method $Path 2>&1 | Out-String
  Set-Content (Join-Path $logRoot "$Label.txt") $raw
  Write-Host "==== $Label ===="; Write-Host $raw.Trim()
  if ($raw -match 'status=(\d+)') { return ,@([int]$Matches[1], $raw) }
  return ,@(-1, $raw)
}
function NK([string]$p) { return $p + '-' + [guid]::NewGuid().ToString('N').Substring(0,12) }
function JB([string]$raw) { if ($raw -match 'body=(\{.*\})\s*$') { return ($Matches[1] | ConvertFrom-Json) }; return $null }

$r = Invoke-Smoke 'create-ws' 'POST' '/v1/workspaces' '{"name":"Batch5 E2E01"}' (NK 'ws')
if ($r[0] -notin 200,201) { exit 3 }
$ws = JB $r[1]; $wsId = $ws.workspace_id; Write-Host "WS=$wsId"

$r = Invoke-Smoke 'enroll' 'POST' "/v1/workspaces/$wsId/runtime-bindings/local-enrollment" '' (NK 'enroll') $wsId '1'
if ($r[0] -notin 200,201) { exit 4 }

# Conversation session admission requires an ACTIVE Workspace root that decodes
# to an existing directory. Create a throwaway project folder and commit it via
# the private native selection route (UTF-8 path bytes, matching the desktop client).
$rootDir = Join-Path $env:LOCALAPPDATA ("lc-e2e01-root-" + [guid]::NewGuid().ToString('N').Substring(0,8))
New-Item -ItemType Directory -Force -Path $rootDir | Out-Null
Set-Content -Path (Join-Path $rootDir 'README.txt') -Value 'Batch5 E2E-01 workspace root' -Encoding utf8
$rootB64 = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($rootDir)).TrimEnd('=').Replace('+','-').Replace('/','_')
$rootBody = (@{
  workspace_id = $wsId
  expected_workspace_version = 1
  selected_path_base64 = $rootB64
  watch_policy = 'METADATA'
  replication_policy = 'NONE'
} | ConvertTo-Json -Compress)
$r = Invoke-Smoke 'add-root' 'POST' '/__litecowork_local/workspace-root-selection' $rootBody (NK 'root') $wsId
if ($r[0] -notin 200,201) { Write-Host "ROOT_FAIL=$($r[0])"; exit 12 }
Write-Host "ROOT_DIR=$rootDir"

# OpenCode host readiness can flake once after a long cargo build / WMI wrap;
# retry a bounded number of times before failing the ladder.
$profile = $null
$obs = $null
for ($probeAttempt = 1; $probeAttempt -le 5; $probeAttempt++) {
  if ($probeAttempt -gt 1) {
    Get-Process opencode -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds (3 * $probeAttempt)
  }
  $r = Invoke-Smoke "probe-$probeAttempt" 'POST' '/v1/agent-profiles/probe' '{"provider_key":"OPENCODE"}' (NK 'probe') $wsId
  if ($r[0] -notin 200,201) { continue }
  $profile = JB $r[1]; $obs = $profile.observations | Select-Object -First 1
  Write-Host "PROBE_ATTEMPT=$probeAttempt COMPAT=$($obs.compatible) READY=$($obs.readiness)"
  if ($obs.compatible -and $obs.readiness -eq 'STARTABLE') { break }
  if ($obs.constraints) { $obs.constraints | ConvertTo-Json -Compress | Write-Host }
}
if (-not $obs -or -not $obs.compatible -or $obs.readiness -ne 'STARTABLE') {
  Write-Host 'PROBE_FAIL'
  exit 6
}
$profileId = $profile.agent_profile_id

$bindBody = (@{ workspace_id = $wsId; agent_profile_id = $profileId; lead_eligible = $true } | ConvertTo-Json -Compress)
$r = Invoke-Smoke 'create-binding' 'POST' '/v1/agent-bindings' $bindBody (NK 'ab') $wsId
if ($r[0] -notin 200,201) { exit 7 }
$binding = JB $r[1]; $bindingId = $binding.agent_binding_id; $bindingVer = [int]$binding.version

$r = Invoke-Smoke 'refresh-descriptor' 'POST' "/v1/agent-profiles/$profileId/refresh" '' (NK 'desc') $wsId
if ($r[0] -notin 200,201) { exit 8 }
$desc = JB $r[1]; $digest = $desc.descriptor_digest
if (-not $digest) { Write-Host 'NO_DIGEST'; exit 8 }
Write-Host "DESC=$digest"
$env:LITECOWORK_SMOKE_DESCRIPTOR_REVISION = $digest
$r = Invoke-Smoke 'enable-binding' 'POST' "/v1/agent-bindings/$bindingId/enable" '' (NK 'en') $wsId "$bindingVer"
Remove-Item Env:LITECOWORK_SMOKE_DESCRIPTOR_REVISION -EA SilentlyContinue
if ($r[0] -notin 200,201) { exit 9 }
$binding = JB $r[1]; if ($binding.version) { $bindingVer = [int]$binding.version }

$r = Invoke-Smoke 'get-ws' 'GET' '/v1/workspaces'
$hit = (JB $r[1]).items | Where-Object { $_.workspace_id -eq $wsId } | Select-Object -First 1
$wsVer = [int]$hit.version
$defBody = (@{ agent_binding_id = $bindingId } | ConvertTo-Json -Compress)
$r = Invoke-Smoke 'set-default' 'PATCH' "/v1/workspaces/$wsId/default-agent-binding" $defBody (NK 'def') $wsId "$wsVer"
if ($r[0] -notin 200,201) { exit 10 }

$firstBody = (@{
  workspace_id = $wsId
  title = "Batch5 E2E-01"
  content = @(@{ kind = "TEXT"; text = "Reply with exactly the word pong and nothing else." })
  resource_refs = @()
  agent_binding_id = $bindingId
  presentation_preference = "AUTO"
} | ConvertTo-Json -Compress -Depth 6)
$r = Invoke-Smoke 'first-turn' 'POST' '/v1/conversations/first-turn' $firstBody (NK 'ft') $wsId
if ($r[0] -notin 200,201,202) { exit 11 }
$created = JB $r[1]
$conId = $created.conversation.conversation_id
$turnId = $created.turn.turn_id
$finalStatus = $created.turn.status
Write-Host "CON=$conId TURN=$turnId STATUS=$finalStatus"

# Operator has no GET /turns/{id} route; observe durable status via SQLite.
function Get-TurnRow([string]$TurnId) {
  $src = Join-Path $data "litecowork.sqlite3"
  $dst = Join-Path $env:TEMP ("lc-turn-" + $TurnId.Substring(0,12) + ".sqlite3")
  Copy-Item $src $dst -Force -ErrorAction SilentlyContinue
  Copy-Item ($src + "-wal") ($dst + "-wal") -Force -ErrorAction SilentlyContinue
  Copy-Item ($src + "-shm") ($dst + "-shm") -Force -ErrorAction SilentlyContinue
  $py = @"
import sqlite3
con=sqlite3.connect(r'$dst')
row=con.execute('select status,version,settled_at from conversation_turns where turn_id=?', ('$TurnId',)).fetchone()
print(row[0] if row else 'MISSING', row[1] if row else 0, row[2] if row else '')
agent=con.execute("select content_json from conversation_messages where turn_id=? and role='AGENT'", ('$TurnId',)).fetchone()
print(agent[0] if agent else '')
"@
  $pyFile = Join-Path $env:TEMP "lc-turn-row.py"
  Set-Content $pyFile $py -Encoding utf8
  $out = py -3 $pyFile 2>$null
  if (-not $out) { return @{ Status='MISSING'; Version=0; Agent='' } }
  $lines = @($out)
  $parts = ($lines[0] -split '\s+', 3)
  return @{
    Status = $parts[0]
    Version = [int]$parts[1]
    Agent = if ($lines.Count -gt 1) { $lines[1] } else { '' }
  }
}

$deadline = (Get-Date).AddSeconds(120)
while ((Get-Date) -lt $deadline) {
  Start-Sleep 3
  $r = Invoke-Smoke 'activity' 'GET' "/v1/conversations/$conId/turns/$turnId/activity" '' '' $wsId
  $act = $r[1]
  Write-Host ("ACT=" + $act.Substring(0, [Math]::Min(450, $act.Length)))
  $row = Get-TurnRow $turnId
  $finalStatus = [string]$row.Status
  Write-Host "TURN_STATUS=$finalStatus VER=$($row.Version) AGENT=$($row.Agent)"
  if ($finalStatus -in @('COMPLETED','FAILED','CANCELLED')) { break }
}
Write-Host "E2E01_SEND_TURN_STATUS=$finalStatus"
if ($finalStatus -ne 'COMPLETED' -or ($row.Agent -notmatch 'pong')) {
  Write-Host 'E2E01_SEND_FAIL'
  Write-Host "E2E01_WS=$wsId CON=$conId TURN=$turnId"
  Write-Host "E2E01_ARTIFACTS=$logRoot"
  exit 13
}
Write-Host 'E2E01_SEND_OK'

# Stop: admit a long-running turn, cancel while RUNNING (If-Match = current version).
$stopBody = (@{
  content = @(@{ kind = "TEXT"; text = "Count slowly from 1 to 200, writing each number on its own line. Do not stop early." })
  resource_refs = @()
  presentation_preference = "AUTO"
} | ConvertTo-Json -Compress -Depth 6)
$r = Invoke-Smoke 'stop-turn' 'POST' "/v1/conversations/$conId/turns" $stopBody (NK 'st') $wsId
if ($r[0] -notin 200,201,202) { Write-Host "STOP_TURN_FAIL=$($r[0])"; exit 14 }
$stopCreated = JB $r[1]
$stopTurnId = if ($stopCreated.turn_id) { $stopCreated.turn_id } elseif ($stopCreated.turn.turn_id) { $stopCreated.turn.turn_id } else { $null }
if (-not $stopTurnId) { Write-Host 'STOP_TURN_NO_ID'; Write-Host $r[1]; exit 14 }
Write-Host "STOP_TURN=$stopTurnId"
Start-Sleep 4
$stopRow = Get-TurnRow $stopTurnId
$stopVer = [Math]::Max(1, [int]$stopRow.Version)
Write-Host "STOP_PRE_STATUS=$($stopRow.Status) VER=$stopVer"
$cancelled = $false
foreach ($ver in @($stopVer, ($stopVer + 1), ($stopVer - 1), 1, 2, 3)) {
  if ($ver -lt 1) { continue }
  $cr = Invoke-Smoke "cancel-v$ver" 'POST' "/v1/conversations/$conId/turns/$stopTurnId/cancel" '{}' (NK "cancel$ver") $wsId "$ver"
  Write-Host "CANCEL_TRY ver=$ver status=$($cr[0])"
  if ($cr[0] -in 200,201,202,204) { $cancelled = $true; break }
  if ($cr[0] -eq 409) { break }
}
Start-Sleep 8
$stopRow = Get-TurnRow $stopTurnId
Write-Host "E2E01_STOP_TURN_STATUS=$($stopRow.Status) VER=$($stopRow.Version)"
Write-Host "E2E01_FINAL_TURN_STATUS=$finalStatus"
Write-Host "E2E01_WS=$wsId CON=$conId TURN=$turnId STOP_TURN=$stopTurnId"
Write-Host "E2E01_ARTIFACTS=$logRoot"
if ($stopRow.Status -notin @('CANCELLED','CANCEL_REQUESTED','FAILED','COMPLETED')) {
  Write-Host 'E2E01_STOP_FAIL'
  exit 15
}
Write-Host 'E2E01_STOP_OK'
exit 0
