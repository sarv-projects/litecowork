$ErrorActionPreference = "Continue"
Get-Process litecoworkd* -EA SilentlyContinue | Stop-Process -Force -EA SilentlyContinue
Start-Sleep 2

$bin = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\release\litecoworkd.exe"
$data = Join-Path $env:TEMP "litecowork-batch5-fresh"
$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
$workdir = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"

# Prefer WMI Create so the daemon is less likely to inherit a Cursor/WSL job that
# blocks nested OpenCode Job Object assignment.
$commandLine = "`"$bin`" run --data-dir `"$data`""
$created = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
  CommandLine = $commandLine
  CurrentDirectory = $workdir
}
Write-Host "WMI_RET=$($created.ReturnValue) PID=$($created.ProcessId)"
if ($created.ReturnValue -ne 0 -or -not $created.ProcessId) { exit 2 }
Start-Sleep 8
$proc = Get-Process -Id $created.ProcessId -EA SilentlyContinue
Write-Host "EXISTS=$([bool]$proc) HAS_EXITED=$(if ($proc) { $proc.HasExited } else { 'n/a' })"
& $bin status --data-dir $data 2>&1 | Write-Host
@(
  "PID=$($created.ProcessId)"
  "DATA=$data"
  "DAEMON=$bin"
) | Set-Content (Join-Path $env:TEMP "lc-ready-meta.txt")

function Invoke-Smoke([string]$Label, [string]$Method, [string]$Path, [string]$Body = "", [string]$Idem = "", [string]$Ws = "", [string]$If = "") {
  $env:LITECOWORK_SMOKE_BODY = $Body
  if ($Idem) { $env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY = $Idem } else { Remove-Item Env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY -EA SilentlyContinue }
  if ($Ws) { $env:LITECOWORK_SMOKE_WORKSPACE_ID = $Ws } else { Remove-Item Env:LITECOWORK_SMOKE_WORKSPACE_ID -EA SilentlyContinue }
  if ($If) { $env:LITECOWORK_SMOKE_IF_MATCH = $If } else { Remove-Item Env:LITECOWORK_SMOKE_IF_MATCH -EA SilentlyContinue }
  Write-Host "==== $Label ===="
  & $smoke $data $Method $Path 2>&1 | Write-Host
}

$wsKey = "ws-ba-" + [guid]::NewGuid().ToString("N").Substring(0, 8)
Invoke-Smoke "create-ws" "POST" "/v1/workspaces" '{"name":"Breakaway Probe"}' $wsKey
$raw = & $smoke $data GET /v1/workspaces 2>&1 | Out-String
$wsId = ([regex]::Match($raw, 'workspace_id":"(ws_[a-f0-9]+)"')).Groups[1].Value
Write-Host "WS_ID=$wsId"
if (-not $wsId) { exit 3 }

Invoke-Smoke "enroll" "POST" "/v1/workspaces/$wsId/runtime-bindings/local-enrollment" "" ("enroll-" + [guid]::NewGuid().ToString("N").Substring(0,8)) $wsId "1"
Invoke-Smoke "probe" "POST" "/v1/agent-profiles/probe" '{"provider_key":"OPENCODE"}' ("probe-" + [guid]::NewGuid().ToString("N").Substring(0,8)) $wsId

python -c @"
import sqlite3
c=sqlite3.connect(r'$($data -replace '\\','\\')\litecowork.sqlite3'.replace('\\\\','\\'))
print('endpoint_ref', c.execute('select endpoint_ref from agent_endpoint_bindings').fetchone())
row=c.execute('select compatible,readiness,constraints_json from runtime_offers order by observed_at desc limit 1').fetchone()
print('offer', row[0], row[1])
print(row[2][:500])
"@

exit 0
