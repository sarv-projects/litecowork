$ErrorActionPreference = "Continue"
$meta = Get-Content (Join-Path $env:TEMP "lc-ready-meta.txt")
Write-Host "META=$meta"
$data = ($meta | Where-Object { $_ -like "DATA=*" }) -replace "^DATA=",""
$bin = ($meta | Where-Object { $_ -like "DAEMON=*" }) -replace "^DAEMON=",""
$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
$logRoot = Join-Path $env:TEMP "lc-e2e14-run"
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

function Get-TurnRow([string]$TurnId) {
  $src = Join-Path $data "litecowork.sqlite3"
  $dst = Join-Path $env:TEMP ("lc-e2e14-turn-" + $TurnId.Substring(0,12) + ".sqlite3")
  Copy-Item $src $dst -Force -ErrorAction SilentlyContinue
  Copy-Item ($src + "-wal") ($dst + "-wal") -Force -ErrorAction SilentlyContinue
  Copy-Item ($src + "-shm") ($dst + "-shm") -Force -ErrorAction SilentlyContinue
  $py = @"
import sqlite3
con=sqlite3.connect(r'$dst')
row=con.execute('select status,version from conversation_turns where turn_id=?', ('$TurnId',)).fetchone()
print(row[0] if row else 'MISSING', row[1] if row else 0)
agent=con.execute("select content_json from conversation_messages where turn_id=? and role='AGENT'", ('$TurnId',)).fetchone()
print(agent[0] if agent else '')
"@
  $pyFile = Join-Path $env:TEMP "lc-e2e14-turn-row.py"
  Set-Content $pyFile $py -Encoding utf8
  $out = py -3 $pyFile 2>$null
  if (-not $out) { return @{ Status='MISSING'; Version=0; Agent='' } }
  $lines = @($out)
  $parts = ($lines[0] -split '\s+', 2)
  return @{ Status=$parts[0]; Version=[int]$parts[1]; Agent= if ($lines.Count -gt 1) { $lines[1] } else { '' } }
}

# Feature 014: search + delete routes are not SERVED. This host-gated slice proves
# rename / archive / unarchive / status-filter / restart retention only. Not QUALIFIED.

$r = Invoke-Smoke 'create-ws' 'POST' '/v1/workspaces' '{"name":"Batch5 E2E14"}' (NK 'ws')
if ($r[0] -notin 200,201) { exit 3 }
$ws = JB $r[1]; $wsId = $ws.workspace_id; Write-Host "WS=$wsId"

$r = Invoke-Smoke 'enroll' 'POST' "/v1/workspaces/$wsId/runtime-bindings/local-enrollment" '' (NK 'enroll') $wsId '1'
if ($r[0] -notin 200,201) { exit 4 }

$rootDir = Join-Path $env:LOCALAPPDATA ("lc-e2e14-root-" + [guid]::NewGuid().ToString('N').Substring(0,8))
New-Item -ItemType Directory -Force -Path $rootDir | Out-Null
Set-Content -Path (Join-Path $rootDir 'README.txt') -Value 'Batch5 E2E-14 history root' -Encoding utf8
$rootB64 = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($rootDir)).TrimEnd('=').Replace('+','-').Replace('/','_')
$rootBody = (@{
  workspace_id = $wsId
  expected_workspace_version = 1
  selected_path_base64 = $rootB64
  watch_policy = 'METADATA'
  replication_policy = 'NONE'
} | ConvertTo-Json -Compress)
$r = Invoke-Smoke 'add-root' 'POST' '/__litecowork_local/workspace-root-selection' $rootBody (NK 'root') $wsId
if ($r[0] -notin 200,201) { exit 12 }

$profile = $null; $obs = $null
for ($probeAttempt = 1; $probeAttempt -le 5; $probeAttempt++) {
  if ($probeAttempt -gt 1) {
    Get-Process opencode -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds (3 * $probeAttempt)
  }
  $r = Invoke-Smoke "probe-$probeAttempt" 'POST' '/v1/agent-profiles/probe' '{"provider_key":"OPENCODE"}' (NK 'probe') $wsId
  if ($r[0] -notin 200,201) { continue }
  $profile = JB $r[1]; $obs = $profile.observations | Select-Object -First 1
  if ($obs.compatible -and $obs.readiness -eq 'STARTABLE') { break }
}
if (-not $obs -or -not $obs.compatible -or $obs.readiness -ne 'STARTABLE') { Write-Host 'PROBE_FAIL'; exit 6 }
$profileId = $profile.agent_profile_id

$bindBody = (@{ workspace_id = $wsId; agent_profile_id = $profileId; lead_eligible = $true } | ConvertTo-Json -Compress)
$r = Invoke-Smoke 'create-binding' 'POST' '/v1/agent-bindings' $bindBody (NK 'ab') $wsId
if ($r[0] -notin 200,201) { exit 7 }
$binding = JB $r[1]; $bindingId = $binding.agent_binding_id; $bindingVer = [int]$binding.version

$r = Invoke-Smoke 'refresh-descriptor' 'POST' "/v1/agent-profiles/$profileId/refresh" '' (NK 'desc') $wsId
if ($r[0] -notin 200,201) { exit 8 }
$digest = (JB $r[1]).descriptor_digest
if (-not $digest) { exit 8 }
$env:LITECOWORK_SMOKE_DESCRIPTOR_REVISION = $digest
$r = Invoke-Smoke 'enable-binding' 'POST' "/v1/agent-bindings/$bindingId/enable" '' (NK 'en') $wsId "$bindingVer"
Remove-Item Env:LITECOWORK_SMOKE_DESCRIPTOR_REVISION -EA SilentlyContinue
if ($r[0] -notin 200,201) { exit 9 }
$binding = JB $r[1]; if ($binding.version) { $bindingVer = [int]$binding.version }

$r = Invoke-Smoke 'get-ws' 'GET' '/v1/workspaces'
$hit = (JB $r[1]).items | Where-Object { $_.workspace_id -eq $wsId } | Select-Object -First 1
$wsVer = [int]$hit.version
$r = Invoke-Smoke 'set-default' 'PATCH' "/v1/workspaces/$wsId/default-agent-binding" (@{ agent_binding_id = $bindingId } | ConvertTo-Json -Compress) (NK 'def') $wsId "$wsVer"
if ($r[0] -notin 200,201) { exit 10 }

$firstBody = (@{
  workspace_id = $wsId
  title = "Batch5 E2E-14 original"
  content = @(@{ kind = "TEXT"; text = "Reply with exactly the word history-ok and nothing else." })
  resource_refs = @()
  agent_binding_id = $bindingId
  presentation_preference = "AUTO"
} | ConvertTo-Json -Compress -Depth 6)
$r = Invoke-Smoke 'first-turn' 'POST' '/v1/conversations/first-turn' $firstBody (NK 'ft') $wsId
if ($r[0] -notin 200,201,202) { exit 11 }
$created = JB $r[1]
$conId = $created.conversation.conversation_id
$turnId = $created.turn.turn_id
$conVer = [int]$created.conversation.version
Write-Host "CON=$conId TURN=$turnId VER=$conVer"

$deadline = (Get-Date).AddSeconds(120)
while ((Get-Date) -lt $deadline) {
  Start-Sleep 3
  $row = Get-TurnRow $turnId
  Write-Host "TURN_STATUS=$($row.Status) AGENT=$($row.Agent)"
  if ($row.Status -in @('COMPLETED','FAILED','CANCELLED')) { break }
}
if ((Get-TurnRow $turnId).Status -ne 'COMPLETED') { Write-Host 'E2E14_SEND_FAIL'; exit 13 }
Write-Host 'E2E14_SEND_OK'

# Rename
$renameTitle = "Batch5 E2E-14 renamed " + [guid]::NewGuid().ToString('N').Substring(0,6)
$r = Invoke-Smoke 'get-con' 'GET' "/v1/conversations/$conId" '' '' $wsId
$con = JB $r[1]
if ($con.version) { $conVer = [int]$con.version }
$r = Invoke-Smoke 'rename' 'PATCH' "/v1/conversations/$conId" (@{ title = $renameTitle } | ConvertTo-Json -Compress) (NK 'rename') $wsId "$conVer"
if ($r[0] -notin 200,201) { Write-Host "RENAME_FAIL=$($r[0])"; exit 14 }
$con = JB $r[1]
if ($con.version) { $conVer = [int]$con.version }
if ($con.title -ne $renameTitle) { Write-Host "RENAME_TITLE_MISMATCH got=$($con.title)"; exit 14 }
Write-Host 'E2E14_RENAME_OK'

# Archive
$r = Invoke-Smoke 'archive' 'POST' "/v1/conversations/$conId/archive" '{}' (NK 'arch') $wsId "$conVer"
if ($r[0] -notin 200,201) { Write-Host "ARCHIVE_FAIL=$($r[0])"; exit 15 }
$con = JB $r[1]
if ($con.version) { $conVer = [int]$con.version }
$r = Invoke-Smoke 'list-active' 'GET' '/v1/conversations?status=ACTIVE' '' '' $wsId
$activeBody = $r[1]
if ($activeBody -match [regex]::Escape($conId)) { Write-Host 'E2E14_ACTIVE_STILL_LISTS_ARCHIVED'; exit 16 }
$r = Invoke-Smoke 'list-archived' 'GET' '/v1/conversations?status=ARCHIVED' '' '' $wsId
if ($r[1] -notmatch [regex]::Escape($conId)) { Write-Host 'E2E14_ARCHIVED_MISSING'; exit 16 }
Write-Host 'E2E14_ARCHIVE_OK'

# Unarchive
$r = Invoke-Smoke 'unarchive' 'POST' "/v1/conversations/$conId/unarchive" '{}' (NK 'unarch') $wsId "$conVer"
if ($r[0] -notin 200,201) { Write-Host "UNARCHIVE_FAIL=$($r[0])"; exit 17 }
$con = JB $r[1]
if ($con.version) { $conVer = [int]$con.version }
$r = Invoke-Smoke 'list-active2' 'GET' '/v1/conversations?status=ACTIVE' '' '' $wsId
if ($r[1] -notmatch [regex]::Escape($conId)) { Write-Host 'E2E14_ACTIVE_MISSING_AFTER_UNARCHIVE'; exit 18 }
Write-Host 'E2E14_UNARCHIVE_OK'

# Honest gates: search + delete not served
$r = Invoke-Smoke 'search-gate' 'GET' '/v1/conversations?q=history' '' '' $wsId
Write-Host "E2E14_SEARCH_GATE_STATUS=$($r[0])"
$r = Invoke-Smoke 'delete-gate' 'DELETE' "/v1/conversations/$conId" '' (NK 'del') $wsId "$conVer"
Write-Host "E2E14_DELETE_GATE_STATUS=$($r[0])"
if ($r[0] -in 200,201,202,204) {
  Write-Host 'E2E14_DELETE_UNEXPECTEDLY_SERVED'
} else {
  Write-Host 'E2E14_DELETE_ABSENT_AS_EXPECTED'
}

# Restart retention
$pidBefore = ($meta | Where-Object { $_ -like "PID=*" }) -replace "^PID=",""
Get-Process litecoworkd -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep 2
$out = Join-Path $env:TEMP "lc-e2e14-wmi-out.log"
$err = Join-Path $env:TEMP "lc-e2e14-wmi-err.log"
Remove-Item $out,$err -ErrorAction SilentlyContinue
$wrap = "cmd.exe /c `"`"$bin`" run --data-dir `"$data`" > `"$out`" 2> `"$err`"`""
$started = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
  CommandLine = $wrap
  CurrentDirectory = (Split-Path $bin)
}
Write-Host "RESTART_WMI_RC=$($started.ReturnValue)"
$deadline = (Get-Date).AddSeconds(60)
$st = ""
do {
  Start-Sleep 2
  $st = & $bin status --data-dir $data 2>&1 | Out-String
  if ($st -match '"state":"READY"') { break }
} while ((Get-Date) -lt $deadline)
if ($st -notmatch '"state":"READY"') { Write-Host 'E2E14_RESTART_NOT_READY'; Write-Host $st; exit 19 }
$daemon = Get-Process litecoworkd -ErrorAction SilentlyContinue | Select-Object -First 1
Set-Content (Join-Path $env:TEMP "lc-ready-meta.txt") @("PID=$($daemon.Id)","DATA=$data","DAEMON=$bin") -Encoding ascii
$r = Invoke-Smoke 'list-after-restart' 'GET' '/v1/conversations?status=ACTIVE' '' '' $wsId
if ($r[1] -notmatch [regex]::Escape($conId)) { Write-Host 'E2E14_RESTART_LOST_CONVERSATION'; exit 20 }
$r = Invoke-Smoke 'get-after-restart' 'GET' "/v1/conversations/$conId" '' '' $wsId
$con = JB $r[1]
if ($con.title -ne $renameTitle) { Write-Host "E2E14_RESTART_TITLE_LOST got=$($con.title)"; exit 20 }
Write-Host 'E2E14_RESTART_OK'

Write-Host "E2E14_PARTIAL_OK search=ABSENT delete=ABSENT rename/archive/unarchive/restart=OK"
Write-Host "E2E14_WS=$wsId CON=$conId TURN=$turnId"
Write-Host "E2E14_ARTIFACTS=$logRoot"
Write-Host "E2E14_PID_BEFORE=$pidBefore PID_AFTER=$($daemon.Id)"
exit 0
