$ErrorActionPreference = "Continue"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"
$cargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
$metaLines = @(Get-Content (Join-Path $env:TEMP "lc-ready-meta.txt") -EA SilentlyContinue)
$meta = ($metaLines -join " ")
Write-Host "META=$meta"
$data = "C:\Users\Sonali\AppData\Local\Temp\litecowork-batch5-ready"
foreach ($line in $metaLines) {
  if ($line -match '^DATA=(.+)$') { $data = $Matches[1].Trim() }
}
$logRoot = Join-Path $env:TEMP "lc-e2e01"
New-Item -ItemType Directory -Force -Path $logRoot | Out-Null

Get-Process litecoworkd* -EA SilentlyContinue | Format-Table Id,ProcessName -AutoSize
if (-not (Test-Path "target\debug\windows-operator-smoke.exe")) {
  & $cargo build -j 1 -p windows-operator-smoke --locked 2>&1 | Out-File (Join-Path $logRoot "build.log")
  if ($LASTEXITCODE -ne 0) { Write-Host "BUILD_FAIL"; Get-Content (Join-Path $logRoot "build.log") -Tail 20; exit 1 }
}
$bin = (Resolve-Path "target\debug\windows-operator-smoke.exe").Path

function Invoke-Smoke {
  param(
    [string]$Label,
    [string]$Method,
    [string]$Path,
    [string]$Body = "",
    [string]$Idem = "",
    [string]$WorkspaceId = "",
    [string]$IfMatch = ""
  )
  $env:LITECOWORK_SMOKE_BODY = $Body
  if ($Idem) { $env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY = $Idem } else { Remove-Item Env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY -EA SilentlyContinue }
  if ($WorkspaceId) { $env:LITECOWORK_SMOKE_WORKSPACE_ID = $WorkspaceId } else { Remove-Item Env:LITECOWORK_SMOKE_WORKSPACE_ID -EA SilentlyContinue }
  if ($IfMatch) { $env:LITECOWORK_SMOKE_IF_MATCH = $IfMatch } else { Remove-Item Env:LITECOWORK_SMOKE_IF_MATCH -EA SilentlyContinue }
  $out = Join-Path $logRoot ("{0}.txt" -f $Label)
  $raw = & $bin $data $Method $Path 2>&1 | Out-String
  Set-Content -Path $out -Value $raw -Encoding utf8
  Write-Host "==== $Label ===="
  Write-Host $raw.Trim()
  if ($raw -match 'status=(\d+)') { return [int]$Matches[1] }
  return -1
}

function Get-SmokeJson {
  param([string]$Label)
  $raw = Get-Content (Join-Path $logRoot ("{0}.txt" -f $Label)) -Raw
  if ($raw -match 'body=(\{.*\})\s*$') {
    try { return ($Matches[1] | ConvertFrom-Json) } catch { return $null }
  }
  return $null
}

function New-Key([string]$prefix) {
  return ("{0}-{1}" -f $prefix, [guid]::NewGuid().ToString("N").Substring(0, 12))
}

# Fresh workspace for this incarnation
$status = Invoke-Smoke -Label "create-ws" -Method POST -Path /v1/workspaces `
  -Body '{"name":"Batch5 E2E01"}' -Idem (New-Key "ws")
if ($status -notin 200,201) { Write-Host "WS_FAIL"; exit 2 }
$ws = Get-SmokeJson "create-ws"
$wsId = $ws.workspace_id
$wsVer = [int]$ws.version
Write-Host "WS_ID=$wsId VER=$wsVer"

$status = Invoke-Smoke -Label "enroll" -Method POST `
  -Path "/v1/workspaces/$wsId/runtime-bindings/local-enrollment" `
  -Body "" -Idem (New-Key "enroll") -WorkspaceId $wsId -IfMatch "$wsVer"
if ($status -notin 200,201) { Write-Host "ENROLL_FAIL status=$status"; exit 3 }

$status = Invoke-Smoke -Label "probe-opencode" -Method POST `
  -Path /v1/agent-profiles/probe `
  -Body '{"provider_key":"OPENCODE"}' -Idem (New-Key "probe") -WorkspaceId $wsId
if ($status -notin 200,201) { Write-Host "PROBE_FAIL status=$status"; exit 4 }
$profile = Get-SmokeJson "probe-opencode"
$profileId = $profile.agent_profile_id
Write-Host "PROFILE_ID=$profileId readiness=$($profile | ConvertTo-Json -Compress)"

$bindBody = (@{
  workspace_id = $wsId
  agent_profile_id = $profileId
  lead_eligible = $true
} | ConvertTo-Json -Compress)
$status = Invoke-Smoke -Label "create-binding" -Method POST `
  -Path /v1/agent-bindings -Body $bindBody -Idem (New-Key "ab-create") -WorkspaceId $wsId
if ($status -notin 200,201) { Write-Host "BINDING_CREATE_FAIL status=$status"; exit 5 }
$binding = Get-SmokeJson "create-binding"
$bindingId = $binding.agent_binding_id
$bindingVer = [int]$binding.version
Write-Host "BINDING_ID=$bindingId VER=$bindingVer"

$status = Invoke-Smoke -Label "enable-binding" -Method POST `
  -Path "/v1/agent-bindings/$bindingId/enable" `
  -Body "" -Idem (New-Key "ab-enable") -WorkspaceId $wsId -IfMatch "$bindingVer"
if ($status -notin 200,201) { Write-Host "BINDING_ENABLE_FAIL status=$status"; exit 6 }
$binding = Get-SmokeJson "enable-binding"
if ($binding -and $binding.version) { $bindingVer = [int]$binding.version }

Invoke-Smoke -Label "get-ws2" -Method GET -Path /v1/workspaces | Out-Null
$wsList = Get-SmokeJson "get-ws2"
$wsVer = 2
if ($wsList -and $wsList.items) {
  $hit = $wsList.items | Where-Object { $_.workspace_id -eq $wsId } | Select-Object -First 1
  if ($hit) { $wsVer = [int]$hit.version }
}
$defBody = (@{ agent_binding_id = $bindingId } | ConvertTo-Json -Compress)
$status = -1
foreach ($tryVer in @($wsVer, ($wsVer+1), ($wsVer-1), 1, 2, 3, 4, 5, 6)) {
  if ($tryVer -lt 1) { continue }
  $status = Invoke-Smoke -Label ("set-default-v{0}" -f $tryVer) -Method PATCH `
    -Path "/v1/workspaces/$wsId/default-agent-binding" `
    -Body $defBody -Idem (New-Key "ws-default") -WorkspaceId $wsId -IfMatch "$tryVer"
  if ($status -in 200,201) { break }
}
if ($status -notin 200,201) { Write-Host "SET_DEFAULT_FAIL status=$status"; exit 7 }

$turnText = "Reply with exactly the word pong and nothing else."
$firstBody = (@{
  workspace_id = $wsId
  title = "Batch5 E2E-01"
  content = @(@{ kind = "TEXT"; text = $turnText })
  resource_refs = @()
  agent_binding_id = $bindingId
  presentation_preference = "AUTO"
} | ConvertTo-Json -Compress -Depth 6)
$status = Invoke-Smoke -Label "first-turn" -Method POST `
  -Path /v1/conversations/first-turn `
  -Body $firstBody -Idem (New-Key "first-turn") -WorkspaceId $wsId
if ($status -notin 200,201) { Write-Host "FIRST_TURN_FAIL status=$status"; exit 8 }
$created = Get-SmokeJson "first-turn"
$conId = $created.conversation.conversation_id
$turnId = $created.turn.turn_id
$finalStatus = $created.turn.status
Write-Host "CONVERSATION_ID=$conId TURN_ID=$turnId STATUS=$finalStatus"

$deadline = (Get-Date).AddSeconds(120)
while ((Get-Date) -lt $deadline) {
  Start-Sleep -Seconds 4
  Invoke-Smoke -Label "activity" -Method GET `
    -Path "/v1/conversations/$conId/turns/$turnId/activity" `
    -WorkspaceId $wsId | Out-Null
  $actRaw = Get-Content (Join-Path $logRoot "activity.txt") -Raw
  $snip = $actRaw.Substring(0, [Math]::Min(500, $actRaw.Length))
  Write-Host "ACTIVITY_SNIP=$snip"
  if ($actRaw -match '"status"\s*:\s*"(COMPLETED|FAILED|CANCELLED)"') {
    $finalStatus = $Matches[1]
    break
  }
  if ($actRaw -match '"turn_status"\s*:\s*"(COMPLETED|FAILED|CANCELLED)"') {
    $finalStatus = $Matches[1]
    break
  }
}

if ($finalStatus -notin @("COMPLETED","FAILED","CANCELLED")) {
  $status = Invoke-Smoke -Label "cancel" -Method POST `
    -Path "/v1/conversations/$conId/turns/$turnId/cancel" `
    -Body "{}" -Idem (New-Key "cancel") -WorkspaceId $wsId
  Write-Host "CANCEL_STATUS=$status"
  Start-Sleep -Seconds 5
  Invoke-Smoke -Label "activity-final" -Method GET `
    -Path "/v1/conversations/$conId/turns/$turnId/activity" `
    -WorkspaceId $wsId | Out-Null
}

Write-Host "E2E01_FINAL_TURN_STATUS=$finalStatus"
Write-Host "E2E01_WS=$wsId"
Write-Host "E2E01_CON=$conId"
Write-Host "E2E01_TURN=$turnId"
Write-Host "E2E01_ARTIFACTS=$logRoot"
exit 0
