$ErrorActionPreference = "Continue"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"

Get-Process litecoworkd*,opencode -EA SilentlyContinue | Stop-Process -Force -EA SilentlyContinue
Start-Sleep 2
Unregister-ScheduledTask -TaskName "LiteCoworkBatch5Ready" -Confirm:$false -EA SilentlyContinue

$bin = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\release\litecoworkd.exe"
$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
$data = Join-Path $env:LOCALAPPDATA ("litecowork-e2e-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Path $data | Out-Null
$logRoot = Join-Path $env:TEMP "lc-e2e01-fresh"
New-Item -ItemType Directory -Force -Path $logRoot | Out-Null
$workdir = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"
$logOut = Join-Path $env:TEMP "lc-e2e01-daemon-out.txt"
$logErr = Join-Path $env:TEMP "lc-e2e01-daemon-err.txt"
"" | Set-Content $logOut
"" | Set-Content $logErr

# Start-Process keeps an interactive logon SID. Agent hosts break away from any
# parent Job via CREATE_BREAKAWAY_FROM_JOB in windows-local-security.
$proc = Start-Process -FilePath $bin -ArgumentList @("run","--data-dir",$data) `
  -WorkingDirectory $workdir -RedirectStandardOutput $logOut -RedirectStandardError $logErr `
  -PassThru -WindowStyle Hidden
Write-Host "STARTED=$($proc.Id)"

$ready = $false
foreach ($i in 1..30) {
  Start-Sleep 1
  if ($proc.HasExited) {
    Write-Host "DAEMON_EXITED"
    Get-Content $logErr -Tail 40 -EA SilentlyContinue
    exit 2
  }
  $status = & $bin status --data-dir $data 2>&1 | Out-String
  Write-Host "STATUS_TICK=$i $status"
  if ($status -match '"state"\s*:\s*"READY"' -and $status -match '"process_running"\s*:\s*true') {
    $ready = $true
    break
  }
}
if (-not $ready) { Write-Host "DAEMON_NOT_READY"; exit 2 }
@(
  "PID=$($proc.Id)"
  "DATA=$data"
  "DAEMON=$bin"
) | Set-Content (Join-Path $env:TEMP "lc-ready-meta.txt")

function Invoke-Smoke([string]$Label, [string]$Method, [string]$Path, [string]$Body = "", [string]$Idem = "", [string]$Ws = "", [string]$If = "") {
  $env:LITECOWORK_SMOKE_BODY = $Body
  if ($Idem) { $env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY = $Idem } else { Remove-Item Env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY -EA SilentlyContinue }
  if ($Ws) { $env:LITECOWORK_SMOKE_WORKSPACE_ID = $Ws } else { Remove-Item Env:LITECOWORK_SMOKE_WORKSPACE_ID -EA SilentlyContinue }
  if ($If) { $env:LITECOWORK_SMOKE_IF_MATCH = $If } else { Remove-Item Env:LITECOWORK_SMOKE_IF_MATCH -EA SilentlyContinue }
  $out = Join-Path $logRoot ("{0}.txt" -f $Label)
  $raw = & $smoke $data $Method $Path 2>&1 | Out-String
  Set-Content -Path $out -Value $raw -Encoding utf8
  Write-Host "==== $Label ===="
  Write-Host $raw.Trim()
  if ($raw -match 'status=(\d+)') { return ,@([int]$Matches[1], $raw) }
  return ,@(-1, $raw)
}
function New-Key([string]$prefix) { return ("{0}-{1}" -f $prefix, [guid]::NewGuid().ToString("N").Substring(0, 12)) }
function Get-JsonBody([string]$raw) {
  if ($raw -match 'body=(\{.*\})\s*$') { return ($Matches[1] | ConvertFrom-Json) }
  return $null
}

$r = Invoke-Smoke "create-ws" "POST" "/v1/workspaces" '{"name":"Batch5 E2E01"}' (New-Key "ws")
if ($r[0] -notin 200,201) { exit 3 }
$ws = Get-JsonBody $r[1]
$wsId = $ws.workspace_id
$wsVer = [int]$ws.version
Write-Host "WS_ID=$wsId"

$r = Invoke-Smoke "enroll" "POST" "/v1/workspaces/$wsId/runtime-bindings/local-enrollment" "" (New-Key "enroll") $wsId "$wsVer"
if ($r[0] -notin 200,201) { exit 4 }

$r = Invoke-Smoke "probe" "POST" "/v1/agent-profiles/probe" '{"provider_key":"OPENCODE"}' (New-Key "probe") $wsId
if ($r[0] -notin 200,201) { exit 5 }
$profile = Get-JsonBody $r[1]
$obs = $profile.observations | Select-Object -First 1
Write-Host "COMPATIBLE=$($obs.compatible) READINESS=$($obs.readiness)"
if (-not $obs.compatible) { $obs.constraints | ConvertTo-Json -Compress | Write-Host; exit 6 }
$profileId = $profile.agent_profile_id

$bindBody = (@{ workspace_id = $wsId; agent_profile_id = $profileId; lead_eligible = $true } | ConvertTo-Json -Compress)
$r = Invoke-Smoke "create-binding" "POST" "/v1/agent-bindings" $bindBody (New-Key "ab") $wsId
if ($r[0] -notin 200,201) { exit 7 }
$binding = Get-JsonBody $r[1]
$bindingId = $binding.agent_binding_id
$bindingVer = [int]$binding.version

$r = Invoke-Smoke "refresh-descriptor" "POST" "/v1/agent-profiles/$profileId/refresh" "" (New-Key "desc") $wsId
if ($r[0] -notin 200,201) { exit 8 }
$desc = Get-JsonBody $r[1]
$digest = $desc.descriptor_digest
if (-not $digest) { Write-Host "DESCRIPTOR_DIGEST_MISSING"; exit 8 }
Write-Host "DESCRIPTOR=$digest"
$env:LITECOWORK_SMOKE_DESCRIPTOR_REVISION = $digest
$r = Invoke-Smoke "enable-binding" "POST" "/v1/agent-bindings/$bindingId/enable" "" (New-Key "en") $wsId "$bindingVer"
Remove-Item Env:LITECOWORK_SMOKE_DESCRIPTOR_REVISION -EA SilentlyContinue
if ($r[0] -notin 200,201) { exit 9 }
$binding = Get-JsonBody $r[1]
if ($binding.version) { $bindingVer = [int]$binding.version }

$r = Invoke-Smoke "get-ws" "GET" "/v1/workspaces"
$wsList = Get-JsonBody $r[1]
$hit = $wsList.items | Where-Object { $_.workspace_id -eq $wsId } | Select-Object -First 1
$wsVer = [int]$hit.version
$defBody = (@{ agent_binding_id = $bindingId } | ConvertTo-Json -Compress)
$r = Invoke-Smoke "set-default" "PATCH" "/v1/workspaces/$wsId/default-agent-binding" $defBody (New-Key "def") $wsId "$wsVer"
if ($r[0] -notin 200,201) { exit 10 }

$firstBody = (@{
  workspace_id = $wsId
  title = "Batch5 E2E-01"
  content = @(@{ kind = "TEXT"; text = "Reply with exactly the word pong and nothing else." })
  resource_refs = @()
  agent_binding_id = $bindingId
  presentation_preference = "AUTO"
} | ConvertTo-Json -Compress -Depth 6)
$r = Invoke-Smoke "first-turn" "POST" "/v1/conversations/first-turn" $firstBody (New-Key "ft") $wsId
if ($r[0] -notin 200,201) { exit 11 }
$created = Get-JsonBody $r[1]
$conId = $created.conversation.conversation_id
$turnId = $created.turn.turn_id
$finalStatus = $created.turn.status
Write-Host "CON=$conId TURN=$turnId STATUS=$finalStatus"

$deadline = (Get-Date).AddSeconds(180)
while ((Get-Date) -lt $deadline) {
  Start-Sleep -Seconds 5
  $r = Invoke-Smoke "activity" "GET" "/v1/conversations/$conId/turns/$turnId/activity" "" "" $wsId
  $act = $r[1]
  Write-Host ("ACT_SNIP=" + $act.Substring(0, [Math]::Min(450, $act.Length)))
  if ($act -match '"(?:status|turn_status)"\s*:\s*"(COMPLETED|FAILED|CANCELLED)"') {
    $finalStatus = $Matches[1]
    break
  }
}

if ($finalStatus -notin @("COMPLETED","FAILED","CANCELLED")) {
  $null = Invoke-Smoke "cancel" "POST" "/v1/conversations/$conId/turns/$turnId/cancel" "{}" (New-Key "cancel") $wsId
  Start-Sleep 5
  $null = Invoke-Smoke "activity-final" "GET" "/v1/conversations/$conId/turns/$turnId/activity" "" "" $wsId
}

Write-Host "E2E01_FINAL_TURN_STATUS=$finalStatus"
Write-Host "E2E01_WS=$wsId CON=$conId TURN=$turnId"
Write-Host "E2E01_ARTIFACTS=$logRoot"
exit 0
