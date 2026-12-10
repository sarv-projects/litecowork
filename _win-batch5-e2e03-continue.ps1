$ErrorActionPreference = "Continue"
$meta = Get-Content (Join-Path $env:TEMP "lc-ready-meta.txt")
Write-Host "META=$meta"
$data = ($meta | Where-Object { $_ -like "DATA=*" }) -replace "^DATA=",""
$bin = ($meta | Where-Object { $_ -like "DAEMON=*" }) -replace "^DAEMON=",""
$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
$logRoot = Join-Path $env:TEMP "lc-e2e03-run"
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
  $dst = Join-Path $env:TEMP ("lc-e2e03-turn-" + $TurnId.Substring(0,12) + ".sqlite3")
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
  $pyFile = Join-Path $env:TEMP "lc-e2e03-turn-row.py"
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

$marker = "LITCOWORK_E2E03_MARKER_" + [guid]::NewGuid().ToString('N').Substring(0,8).ToUpper()
$r = Invoke-Smoke 'create-ws' 'POST' '/v1/workspaces' '{"name":"Batch5 E2E03"}' (NK 'ws')
if ($r[0] -notin 200,201) { exit 3 }
$ws = JB $r[1]; $wsId = $ws.workspace_id; Write-Host "WS=$wsId MARKER=$marker"

$r = Invoke-Smoke 'enroll' 'POST' "/v1/workspaces/$wsId/runtime-bindings/local-enrollment" '' (NK 'enroll') $wsId '1'
if ($r[0] -notin 200,201) { exit 4 }

$rootDir = Join-Path $env:LOCALAPPDATA ("lc-e2e03-root-" + [guid]::NewGuid().ToString('N').Substring(0,8))
New-Item -ItemType Directory -Force -Path $rootDir | Out-Null
Set-Content -Path (Join-Path $rootDir 'project-notes.txt') -Value "Project notes for E2E-03. Secret token: $marker" -Encoding utf8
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
$root = JB $r[1]
$rootId = $root.workspace_root_id
$rootVer = 1
if ($root.version) { $rootVer = [int]$root.version }
Write-Host "ROOT_DIR=$rootDir ROOT_ID=$rootId VER=$rootVer"

$r = Invoke-Smoke 'scan' 'POST' "/v1/workspace-roots/$rootId/scan" '{}' (NK 'scan') $wsId "$rootVer"
$scanGate = 'OK'
if ($r[0] -in 200,201) {
  $scan = JB $r[1]
  Write-Host "SCAN_STATUS=$($scan.status) FILES=$($scan.files_observed) ENTRIES=$($scan.entries_examined)"
  if ($scan.status -ne 'COMPLETE') { Write-Host 'SCAN_INCOMPLETE'; exit 13 }
} elseif ($r[0] -eq 501 -and $r[1] -match 'SCAN_UNSUPPORTED_PLATFORM') {
  # Honest Windows host gate: folder attach works; metadata scan is not served on this OS yet.
  $scanGate = 'UNSUPPORTED_PLATFORM'
  Write-Host 'E2E03_SCAN_GATE=UNSUPPORTED_PLATFORM'
} else {
  Write-Host "SCAN_FAIL=$($r[0])"
  exit 13
}

$r = Invoke-Smoke 'list-roots' 'GET' '/v1/workspace-roots' '' '' $wsId
Write-Host "ROOTS_LIST=$($r[1].Substring(0, [Math]::Min(500, $r[1].Length)))"

# Grounded text Resource via quick-import (scan is metadata-only; materializer needs content).
$contentBytes = [Text.Encoding]::UTF8.GetBytes("E2E-03 grounded source. Quote the token exactly: $marker")
$contentB64 = [Convert]::ToBase64String($contentBytes)
$qiBody = (@{
  display_name = 'grounded-notes.txt'
  media_type = 'text/plain'
  content_base64 = $contentB64
} | ConvertTo-Json -Compress)
$r = Invoke-Smoke 'quick-import' 'POST' '/v1/resources/quick-import' $qiBody (NK 'qi') $wsId
if ($r[0] -notin 200,201) { Write-Host "QUICK_IMPORT_FAIL=$($r[0])"; exit 14 }
$qi = JB $r[1]
$resourceId = $qi.resourceId
if (-not $resourceId) { $resourceId = $qi.resource_id }
$revisionId = $qi.resourceRevisionId
if (-not $revisionId) { $revisionId = $qi.resource_revision_id }
if (-not $revisionId) { $revisionId = $qi.current_revision_id }
Write-Host "RESOURCE=$resourceId REVISION=$revisionId"
if (-not $resourceId) { Write-Host 'NO_RESOURCE_ID'; exit 14 }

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
}
if (-not $obs -or -not $obs.compatible -or $obs.readiness -ne 'STARTABLE') { Write-Host 'PROBE_FAIL'; exit 6 }
$profileId = $profile.agent_profile_id

$bindBody = (@{ workspace_id = $wsId; agent_profile_id = $profileId; lead_eligible = $true } | ConvertTo-Json -Compress)
$r = Invoke-Smoke 'create-binding' 'POST' '/v1/agent-bindings' $bindBody (NK 'ab') $wsId
if ($r[0] -notin 200,201) { exit 7 }
$binding = JB $r[1]; $bindingId = $binding.agent_binding_id; $bindingVer = [int]$binding.version

$r = Invoke-Smoke 'refresh-descriptor' 'POST' "/v1/agent-profiles/$profileId/refresh" '' (NK 'desc') $wsId
if ($r[0] -notin 200,201) { exit 8 }
$desc = JB $r[1]; $digest = $desc.descriptor_digest
if (-not $digest) { Write-Host 'NO_DIGEST'; exit 8 }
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

$ref = @{ workspace_id = $wsId; resource_id = $resourceId }
if ($revisionId) { $ref.revision_id = $revisionId }
$firstBody = (@{
  workspace_id = $wsId
  title = "Batch5 E2E-03"
  content = @(@{ kind = "TEXT"; text = "Using only the attached resource, reply with exactly the secret token and nothing else." })
  resource_refs = @($ref)
  agent_binding_id = $bindingId
  presentation_preference = "AUTO"
} | ConvertTo-Json -Compress -Depth 6)
$r = Invoke-Smoke 'grounded-turn' 'POST' '/v1/conversations/first-turn' $firstBody (NK 'ft') $wsId
if ($r[0] -notin 200,201,202) { Write-Host "GROUNDED_TURN_FAIL=$($r[0])"; exit 15 }
$created = JB $r[1]
$conId = $created.conversation.conversation_id
$turnId = $created.turn.turn_id
Write-Host "CON=$conId TURN=$turnId"

$deadline = (Get-Date).AddSeconds(120)
$row = @{ Status='MISSING'; Agent='' }
while ((Get-Date) -lt $deadline) {
  Start-Sleep 3
  $act = Invoke-Smoke 'activity' 'GET' "/v1/conversations/$conId/turns/$turnId/activity" '' '' $wsId
  Write-Host ("ACT=" + $act[1].Substring(0, [Math]::Min(350, $act[1].Length)))
  $row = Get-TurnRow $turnId
  Write-Host "TURN_STATUS=$($row.Status) AGENT=$($row.Agent)"
  if ($row.Status -in @('COMPLETED','FAILED','CANCELLED')) { break }
}
Write-Host "E2E03_GROUNDED_TURN_STATUS=$($row.Status)"
if ($row.Status -ne 'COMPLETED' -or ($row.Agent -notmatch [regex]::Escape($marker))) {
  Write-Host 'E2E03_GROUNDED_FAIL'
  Write-Host "E2E03_WS=$wsId CON=$conId TURN=$turnId ROOT=$rootId"
  Write-Host "E2E03_ARTIFACTS=$logRoot"
  exit 16
}
Write-Host 'E2E03_GROUNDED_OK'

# Refresh root version before revoke if list exposes it.
$r = Invoke-Smoke 'list-roots-pre-revoke' 'GET' '/v1/workspace-roots' '' '' $wsId
$roots = JB $r[1]
$active = $null
if ($roots.items) { $active = $roots.items | Where-Object { $_.workspace_root_id -eq $rootId } | Select-Object -First 1 }
elseif ($roots -is [System.Array]) { $active = $roots | Where-Object { $_.workspace_root_id -eq $rootId } | Select-Object -First 1 }
if ($active -and $active.version) { $rootVer = [int]$active.version }
$r = Invoke-Smoke 'revoke' 'POST' "/v1/workspace-roots/$rootId/revoke" '{}' (NK 'revoke') $wsId "$rootVer"
if ($r[0] -notin 200,201) {
  foreach ($ver in @(($rootVer+1), ($rootVer-1), 1, 2, 3)) {
    if ($ver -lt 1) { continue }
    $r = Invoke-Smoke "revoke-v$ver" 'POST' "/v1/workspace-roots/$rootId/revoke" '{}' (NK "rev$ver") $wsId "$ver"
    if ($r[0] -in 200,201) { break }
  }
}
if ($r[0] -notin 200,201) { Write-Host "REVOKE_FAIL=$($r[0])"; exit 17 }
Write-Host 'E2E03_REVOKE_OK'

$r = Invoke-Smoke 'list-roots-post-revoke' 'GET' '/v1/workspace-roots' '' '' $wsId
Write-Host "ROOTS_AFTER=$($r[1].Substring(0, [Math]::Min(500, $r[1].Length)))"
$afterRaw = $r[1]
if ($afterRaw -match $rootId -and $afterRaw -match '"status"\s*:\s*"ACTIVE"') {
  # Still present as ACTIVE would be a fail; REVOKED listing may still include id.
  $after = JB $afterRaw
  $stillActive = $false
  $candidates = @()
  if ($after.items) { $candidates = @($after.items) }
  foreach ($item in $candidates) {
    if ($item.workspace_root_id -eq $rootId -and $item.status -eq 'ACTIVE') { $stillActive = $true }
  }
  if ($stillActive) { Write-Host 'E2E03_REVOKE_STILL_ACTIVE'; exit 18 }
}
Write-Host 'E2E03_REVOKE_EXCLUDED_OK'
Write-Host "E2E03_WS=$wsId CON=$conId TURN=$turnId ROOT=$rootId RESOURCE=$resourceId SCAN=$scanGate"
Write-Host "E2E03_ARTIFACTS=$logRoot"
if ($scanGate -eq 'UNSUPPORTED_PLATFORM') {
  Write-Host 'E2E03_PARTIAL_OK attach+grounded+revoke=OK scan=HOST_GATED'
} else {
  Write-Host 'E2E03_OK'
}
exit 0
