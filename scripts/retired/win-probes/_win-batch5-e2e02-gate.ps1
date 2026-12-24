$ErrorActionPreference = "Continue"
# E2E-02 requires a second production-dispatchable lead module (A→B→A).
# Current conformance: only OPENCODE is production_dispatchable. This script
# records the honest host gate — not QUALIFIED, not a false pass.

$metaPath = Join-Path $env:TEMP "lc-ready-meta.txt"
if (-not (Test-Path $metaPath)) {
  Write-Host 'E2E02_GATE_NO_DAEMON_META'
  Write-Host 'E2E02_BLOCKED reason=NO_SECOND_PRODUCTION_MODULE + daemon meta missing'
  exit 2
}
$meta = Get-Content $metaPath
$data = ($meta | Where-Object { $_ -like "DATA=*" }) -replace "^DATA=",""
$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
$logRoot = Join-Path $env:TEMP "lc-e2e02-gate"
New-Item -ItemType Directory -Force -Path $logRoot | Out-Null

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

$r = Invoke-Smoke 'create-ws' 'POST' '/v1/workspaces' '{"name":"Batch5 E2E02 gate"}' (NK 'ws')
if ($r[0] -notin 200,201) { exit 3 }
$wsId = (JB $r[1]).workspace_id
$r = Invoke-Smoke 'enroll' 'POST' "/v1/workspaces/$wsId/runtime-bindings/local-enrollment" '' (NK 'en') $wsId '1'
Write-Host "E2E02_ENROLL_STATUS=$($r[0])"

# Probe OpenCode first to confirm Operator still alive before foreign keys.
$r = Invoke-Smoke 'probe-OPENCODE' 'POST' '/v1/agent-profiles/probe' '{"provider_key":"OPENCODE"}' (NK 'poc') $wsId
$oc = JB $r[1]
$ocObs = $null
if ($oc -and $oc.observations) { $ocObs = $oc.observations | Select-Object -First 1 }
Write-Host "E2E02_PROBE key=OPENCODE status=$($r[0]) compatible=$($ocObs.compatible) readiness=$($ocObs.readiness)"
if ($r[0] -notin 200,201) {
  Write-Host 'E2E02_OPERATOR_DEAD_BEFORE_SECOND_PROBES'
  Write-Host "E2E02_ARTIFACTS=$logRoot"
  exit 4
}

$secondKeys = @('CLAUDE_CODE','CODEX','ANTHROPIC','OPENAI')
$startableSeconds = @()
foreach ($key in $secondKeys) {
  $body = (@{ provider_key = $key } | ConvertTo-Json -Compress)
  $r = Invoke-Smoke "probe-$key" 'POST' '/v1/agent-profiles/probe' $body (NK "p$key") $wsId
  if ($r[0] -lt 0) {
    Write-Host "E2E02_PROBE key=$key status=-1 (connect lost); treating as unavailable"
    continue
  }
  $profile = JB $r[1]
  $obs = $null
  if ($profile -and $profile.observations) { $obs = $profile.observations | Select-Object -First 1 }
  $compat = $false; $ready = ''
  if ($obs) { $compat = [bool]$obs.compatible; $ready = [string]$obs.readiness }
  Write-Host "E2E02_PROBE key=$key status=$($r[0]) compatible=$compat readiness=$ready"
  if ($compat -and $ready -eq 'STARTABLE') { $startableSeconds += $key }
}

# Confirm Operator still alive after foreign probes.
$r = Invoke-Smoke 'probe-OPENCODE-after' 'POST' '/v1/agent-profiles/probe' '{"provider_key":"OPENCODE"}' (NK 'poca') $wsId
Write-Host "E2E02_PROBE key=OPENCODE_AFTER status=$($r[0])"
if ($r[0] -notin 200,201) {
  Write-Host 'E2E02_OPERATOR_DIED_DURING_SECOND_PROBES'
  Write-Host "E2E02_ARTIFACTS=$logRoot"
  exit 5
}

if ($startableSeconds.Count -eq 0) {
  Write-Host 'E2E02_BLOCKED reason=NO_SECOND_PRODUCTION_DISPATCHABLE_MODULE'
  Write-Host 'E2E02_GATE_OK evidence=host-gated-not-qualified'
  Write-Host "E2E02_ARTIFACTS=$logRoot"
  exit 0
}
Write-Host "E2E02_UNEXPECTED_SECOND_MODULES=$($startableSeconds -join ',')"
Write-Host 'E2E02_NEEDS_RELAY_IMPLEMENTATION_RUN'
Write-Host "E2E02_ARTIFACTS=$logRoot"
exit 30
