$ErrorActionPreference = "Continue"
$meta = Get-Content (Join-Path $env:TEMP "lc-ready-meta.txt")
$data = ($meta | Where-Object { $_ -like "DATA=*" }) -replace "^DATA=",""
$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"

function Invoke-Smoke([string]$Method, [string]$Path, [string]$Body = "", [string]$Idem = "", [string]$Ws = "", [string]$If = "") {
  $env:LITECOWORK_SMOKE_BODY = $Body
  if ($Idem) { $env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY = $Idem } else { Remove-Item Env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY -EA SilentlyContinue }
  if ($Ws) { $env:LITECOWORK_SMOKE_WORKSPACE_ID = $Ws } else { Remove-Item Env:LITECOWORK_SMOKE_WORKSPACE_ID -EA SilentlyContinue }
  if ($If) { $env:LITECOWORK_SMOKE_IF_MATCH = $If } else { Remove-Item Env:LITECOWORK_SMOKE_IF_MATCH -EA SilentlyContinue }
  return (& $smoke $data $Method $Path 2>&1 | Out-String)
}

$raw = Invoke-Smoke 'POST' '/v1/workspaces' '{"name":"probe-recheck"}' ('ws-' + [guid]::NewGuid().ToString('N').Substring(0,8))
Write-Host $raw.Trim()
if ($raw -notmatch 'workspace_id":"([^"]+)"') { Write-Host 'NO_WS'; exit 1 }
$ws = $Matches[1]
Write-Host "WS=$ws"
$null = Invoke-Smoke 'POST' "/v1/workspaces/$ws/runtime-bindings/local-enrollment" '' ('en-' + [guid]::NewGuid().ToString('N').Substring(0,8)) $ws '1'
$pr = Invoke-Smoke 'POST' '/v1/agent-profiles/probe' '{"provider_key":"OPENCODE"}' ('pr-' + [guid]::NewGuid().ToString('N').Substring(0,8)) $ws
Write-Host $pr.Trim()
Write-Host '----ERR----'
Get-Content (Join-Path $env:TEMP 'lc-wmi-err.log') -Tail 50 -ErrorAction SilentlyContinue
Write-Host '----OUT----'
Get-Content (Join-Path $env:TEMP 'lc-wmi-out.log') -Tail 20 -ErrorAction SilentlyContinue
