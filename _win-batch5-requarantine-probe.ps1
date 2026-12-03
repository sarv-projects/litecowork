$ErrorActionPreference = "Continue"
Write-Host "CONFIG_BEFORE:"
Get-Content "C:\Users\Sonali\.config\opencode\opencode.jsonc" -Raw | Write-Host
Write-Host "PLUGINS=$(Test-Path 'C:\Users\Sonali\.config\opencode\plugins')"

@'
{
  "$schema": "https://opencode.ai/config.json"
}
'@ | Set-Content "C:\Users\Sonali\.config\opencode\opencode.jsonc" -Encoding utf8

if (Test-Path "C:\Users\Sonali\.config\opencode\plugins") {
  if (Test-Path "C:\Users\Sonali\.config\opencode\plugins.bak-e2e01") {
    Remove-Item "C:\Users\Sonali\.config\opencode\plugins" -Recurse -Force
  } else {
    Rename-Item "C:\Users\Sonali\.config\opencode\plugins" "plugins.bak-e2e01"
  }
}

Write-Host "CONFIG_AFTER:"
Get-Content "C:\Users\Sonali\.config\opencode\opencode.jsonc" -Raw | Write-Host

$meta = Get-Content "$env:TEMP\lc-ready-meta.txt"
$data = ($meta | Where-Object { $_ -like "DATA=*" }) -replace "^DATA=", ""
$smoke = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\debug\windows-operator-smoke.exe"
$ws = "ws_6b69c1d06b141c0ed9a9c7c73a0677c8"
$env:LITECOWORK_SMOKE_WORKSPACE_ID = $ws
$env:LITECOWORK_SMOKE_BODY = '{"provider_key":"OPENCODE"}'
$env:LITECOWORK_SMOKE_IDEMPOTENCY_KEY = ("probe-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
$raw = & $smoke $data POST /v1/agent-profiles/probe 2>&1 | Out-String
Write-Host $raw.Trim()
