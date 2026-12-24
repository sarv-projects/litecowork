$ErrorActionPreference = "Continue"
$daemon = Get-CimInstance Win32_Process -Filter "Name='litecoworkd.exe'" | Select-Object -First 1
if (-not $daemon) { Write-Host "NO_DAEMON"; exit 1 }
$cmd = $daemon.CommandLine
$dd = $null
if ($cmd -match '--data-dir "([^"]+)"') { $dd = $Matches[1] }
elseif ($cmd -match '--data-dir\s+(\S+)') { $dd = $Matches[1] }
if (-not $dd) { Write-Host "NO_DATA $cmd"; exit 1 }
$pidm = $daemon.ProcessId
$bin = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\release\litecoworkd.exe"
$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
Write-Host "PID=$pidm DATA=$dd"
Set-Content "$env:TEMP\lc-ready-meta.txt" @("PID=$pidm", "DATA=$dd", "DAEMON=$bin") -Encoding ascii
& $bin status --data-dir $dd 2>&1 | Write-Host

function Inv([string]$Label, [string]$Method, [string]$Path, [string]$Body = "", [string]$Idem = "", [string]$Ws = "", [string]$If = "") {
  $env:LITECOWORK_SMOKE_BODY = $Body
  if ($Idem) { $env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY = $Idem } else { Remove-Item Env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY -ErrorAction SilentlyContinue }
  if ($Ws) { $env:LITECOWORK_SMOKE_WORKSPACE_ID = $Ws } else { Remove-Item Env:LITECOWORK_SMOKE_WORKSPACE_ID -ErrorAction SilentlyContinue }
  if ($If) { $env:LITECOWORK_SMOKE_IF_MATCH = $If } else { Remove-Item Env:LITECOWORK_SMOKE_IF_MATCH -ErrorAction SilentlyContinue }
  Remove-Item Env:LITECOWORK_SMOKE_DESCRIPTOR_REVISION -ErrorAction SilentlyContinue
  $raw = & $smoke $dd $Method $Path 2>&1 | Out-String
  $alive = [bool](Get-Process -Id $pidm -ErrorAction SilentlyContinue)
  Write-Host "==== $Label alive=$alive ===="
  Write-Host ($raw.Trim().Substring(0, [Math]::Min(350, $raw.Trim().Length)))
  return $raw
}

$raw = Inv "ws" "POST" "/v1/workspaces" '{"name":"turn2"}' ("ws-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
$ws = if ($raw -match 'workspace_id":"([^"]+)"') { $Matches[1] } else { exit 2 }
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
if ($raw -notmatch '"compatible":true') { Write-Host "FAIL_PROBE"; exit 6 }
$bindBody = (@{ workspace_id = $ws; agent_profile_id = "agent_profile_opencode_server"; lead_eligible = $true } | ConvertTo-Json -Compress)
$raw = Inv "bind" "POST" "/v1/agent-bindings" $bindBody ("ab-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws
$bindingId = if ($raw -match 'agent_binding_id":"([^"]+)"') { $Matches[1] } else { exit 7 }
$bindingVer = 1
if ($raw -match '"version":(\d+)') { $bindingVer = [int]$Matches[1] }
$raw = Inv "desc" "POST" "/v1/agent-profiles/agent_profile_opencode_server/refresh" "" ("desc-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws
$digest = if ($raw -match 'descriptor_digest":"(sha256:[a-f0-9]+)"') { $Matches[1] } else { exit 8 }
$env:LITECOWORK_SMOKE_DESCRIPTOR_REVISION = $digest
$raw = Inv "enable" "POST" "/v1/agent-bindings/$bindingId/enable" "" ("enbl-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws "$bindingVer"
Remove-Item Env:LITECOWORK_SMOKE_DESCRIPTOR_REVISION -ErrorAction SilentlyContinue
if ($raw -match '"version":(\d+)') { $bindingVer = [int]$Matches[1] }
$raw = Inv "list" "GET" "/v1/workspaces"
$wsVer = 1
$m = [regex]::Match($raw, [regex]::Escape($ws) + '[\s\S]{0,500}?"version":(\d+)')
if ($m.Success) { $wsVer = [int]$m.Groups[1].Value }
$defBody = (@{ agent_binding_id = $bindingId } | ConvertTo-Json -Compress)
Inv "default" "PATCH" "/v1/workspaces/$ws/default-agent-binding" $defBody ("def-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws "$wsVer" | Out-Null
$firstBody = (@{
  workspace_id = $ws
  title = "t"
  content = @(@{ kind = "TEXT"; text = "Reply with exactly the word pong and nothing else." })
  resource_refs = @()
  agent_binding_id = $bindingId
  presentation_preference = "AUTO"
} | ConvertTo-Json -Compress -Depth 6)
$raw = Inv "first" "POST" "/v1/conversations/first-turn" $firstBody ("ft-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws
$con = if ($raw -match 'conversation_id":"(con_[^"]+)"') { $Matches[1] } else { "" }
Write-Host "CON=$con"
for ($i = 0; $i -lt 40; $i++) {
  Start-Sleep 3
  $alive = [bool](Get-Process -Id $pidm -ErrorAction SilentlyContinue)
  $oc = @(Get-CimInstance Win32_Process -Filter "Name = 'opencode.exe'" -ErrorAction SilentlyContinue)
  Write-Host ("t={0}s alive={1} oc={2}" -f ($i * 3), $alive, $oc.Count)
  if (-not $alive) {
    & $bin status --data-dir $dd 2>&1 | Write-Host
    Get-Content (Join-Path $env:TEMP "lc-wmi-err.log") -ErrorAction SilentlyContinue | Write-Host
    break
  }
  if ($con) {
    $env:LITECOWORK_SMOKE_WORKSPACE_ID = $ws
    $pres = & $smoke $dd GET "/v1/conversations/$con/presentation" 2>&1 | Out-String
    if ($pres -match 'turn_status":"([^"]+)"') { Write-Host "status=$($Matches[1])" }
    if ($pres -match 'reason_code":"([^"]+)"') { Write-Host "reason=$($Matches[1])" }
    if ($pres -match '(?i)\bpong\b') {
      Write-Host "GOT_PONG"
      Write-Host $pres.Trim().Substring(0, [Math]::Min(900, $pres.Trim().Length))
      break
    }
    if ($pres -match 'turn_status":"(COMPLETED|FAILED|CANCELLED)"') {
      Write-Host $pres.Trim().Substring(0, [Math]::Min(1000, $pres.Trim().Length))
      break
    }
  }
}
