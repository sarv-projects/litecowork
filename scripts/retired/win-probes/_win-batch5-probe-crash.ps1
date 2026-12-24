$ErrorActionPreference = "Continue"
Get-Process litecoworkd -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep 1

$data = Join-Path $env:LOCALAPPDATA ("litecowork-e2e-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force -Path $data | Out-Null
$bin = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\release\litecoworkd.exe"
$out = Join-Path $env:TEMP "lc-daemon-stdout.log"
$err = Join-Path $env:TEMP "lc-daemon-stderr.log"
Remove-Item $out, $err -ErrorAction SilentlyContinue

# Foreground-ish Start-Process so we capture stderr (not WMI)
$proc = Start-Process -FilePath $bin -ArgumentList @("run", "--data-dir", $data) -PassThru -WindowStyle Hidden -RedirectStandardOutput $out -RedirectStandardError $err
Write-Host "PID=$($proc.Id) DATA=$data"
Set-Content (Join-Path $env:TEMP "lc-ready-meta.txt") @("PID=$($proc.Id)", "DATA=$data", "DAEMON=$bin") -Encoding ascii

$deadline = (Get-Date).AddSeconds(40)
do {
  Start-Sleep 1
  if ($proc.HasExited) { Write-Host "DIED_EARLY exit=$($proc.ExitCode)"; Get-Content $err -ErrorAction SilentlyContinue | Select-Object -Last 40; exit 1 }
  $st = & $bin status --data-dir $data 2>&1 | Out-String
  if ($st -match '"state":"READY"') { Write-Host "READY"; break }
} while ((Get-Date) -lt $deadline)

$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
function Inv([string]$Label, [string]$Method, [string]$Path, [string]$Body = "", [string]$Idem = "", [string]$Ws = "", [string]$If = "") {
  $env:LITECOWORK_SMOKE_BODY = $Body
  if ($Idem) { $env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY = $Idem } else { Remove-Item Env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY -ErrorAction SilentlyContinue }
  if ($Ws) { $env:LITECOWORK_SMOKE_WORKSPACE_ID = $Ws } else { Remove-Item Env:LITECOWORK_SMOKE_WORKSPACE_ID -ErrorAction SilentlyContinue }
  if ($If) { $env:LITECOWORK_SMOKE_IF_MATCH = $If } else { Remove-Item Env:LITECOWORK_SMOKE_IF_MATCH -ErrorAction SilentlyContinue }
  $raw = & $smoke $data $Method $Path 2>&1 | Out-String
  Write-Host "==== $Label ===="; Write-Host $raw.Trim()
  Write-Host "ALIVE=$(-not $proc.HasExited)"
  return $raw
}

$raw = Inv "ws" "POST" "/v1/workspaces" '{"name":"probe-crash"}' ("ws-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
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

Write-Host "PROBING..."
$raw = Inv "probe" "POST" "/v1/agent-profiles/probe" '{"provider_key":"OPENCODE"}' ("probe-" + [guid]::NewGuid().ToString("N").Substring(0, 8)) $ws
Start-Sleep 2
Write-Host "HAS_EXITED=$($proc.HasExited) EXIT=$($proc.ExitCode)"
Write-Host "==== STDERR ===="
Get-Content $err -ErrorAction SilentlyContinue | Select-Object -Last 80
Write-Host "==== STDOUT ===="
Get-Content $out -ErrorAction SilentlyContinue | Select-Object -Last 40
& $bin status --data-dir $data 2>&1 | Write-Host
