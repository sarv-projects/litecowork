$ErrorActionPreference = "Continue"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"
$cargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
$meta = Get-Content (Join-Path $env:TEMP "lc-ready-meta.txt") -EA SilentlyContinue
Write-Host "META=$meta"
Get-Process -Id 7860 -EA SilentlyContinue | Format-List Id,ProcessName
& $cargo build -j 1 -p windows-operator-smoke --locked 2>&1 | Tee-Object -FilePath "$env:TEMP\op-smoke-build.log"
Write-Host "BUILD_EXIT=$LASTEXITCODE"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$bin = (Resolve-Path "target\debug\windows-operator-smoke.exe").Path
$data = "C:\Users\Sonali\AppData\Local\Temp\litecowork-batch5-ready"

function Invoke-Smoke {
  param(
    [string]$Method,
    [string]$Path,
    [string]$Body = "",
    [string]$IdempotencyKey = "",
    [string]$WorkspaceId = "",
    [string]$OutFile
  )
  $env:LITECOWORK_SMOKE_BODY = $Body
  if ($IdempotencyKey) { $env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY = $IdempotencyKey }
  else { Remove-Item Env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY -EA SilentlyContinue }
  if ($WorkspaceId) { $env:LITECOWORK_SMOKE_WORKSPACE_ID = $WorkspaceId }
  else { Remove-Item Env:LITECOWORK_SMOKE_WORKSPACE_ID -EA SilentlyContinue }
  & $bin $data $Method $Path 2>&1 | Tee-Object -FilePath $OutFile
  Write-Host ("{0}_{1}_EXIT={2}" -f $Method, ($Path -replace '[^A-Za-z0-9]+','_'), $LASTEXITCODE)
}

Invoke-Smoke -Method GET -Path /v1/workspaces -OutFile "$env:TEMP\op-smoke-get.txt"

$wsKey = "batch5-smoke-ws-" + [guid]::NewGuid().ToString("N").Substring(0,12)
Invoke-Smoke -Method POST -Path /v1/workspaces -Body '{"name":"Batch5 Smoke"}' -IdempotencyKey $wsKey -OutFile "$env:TEMP\op-smoke-post-ws.txt"

Write-Host "---- RESULTS ----"
Get-Content "$env:TEMP\op-smoke-get.txt","$env:TEMP\op-smoke-post-ws.txt" -EA SilentlyContinue
exit 0
