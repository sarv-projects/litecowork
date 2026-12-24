$ErrorActionPreference = "Continue"
$exe = "C:\Users\Sonali\AppData\Local\pi-node\current\node_modules\@opencode\cli\bin\opencode.exe"
$root = Join-Path $env:LOCALAPPDATA ("lc-turn-probe-" + [guid]::NewGuid().ToString("N").Substring(0,8))
New-Item -ItemType Directory -Force -Path $root | Out-Null
$port = Get-Random -Minimum 41000 -Maximum 45000
$user = "opencode"
$pass = -join ((1..16) | ForEach-Object { "{0:x2}" -f (Get-Random -Maximum 256) })
$env:OPENCODE_SERVER_USERNAME = $user
$env:OPENCODE_SERVER_PASSWORD = $pass
$proc = Start-Process -FilePath $exe -ArgumentList @("serve","--hostname","127.0.0.1","--port","$port") -WorkingDirectory $root -PassThru -WindowStyle Hidden
Start-Sleep 8
$dirJson = ($root | ConvertTo-Json)
$sessFile = Join-Path $env:TEMP "lc-turn-sess.json"
Set-Content $sessFile "{`"location`":{`"directory`":$dirJson}}" -Encoding ascii
$sid = (curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$sessFile" "http://127.0.0.1:$port/api/session" | ConvertFrom-Json).data.id
Write-Host "SID=$sid ROOT=$root"

Write-Host "==== default model ===="
curl.exe -sS -u "${user}:${pass}" "http://127.0.0.1:$port/api/model/default"
Write-Host ""

Write-Host "==== set model big-pickle ===="
$modelBody = Join-Path $env:TEMP "lc-model.json"
Set-Content $modelBody '{"providerID":"opencode","modelID":"big-pickle"}' -Encoding ascii
curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$modelBody" -w "`nHTTP=%{http_code}`n" "http://127.0.0.1:$port/api/session/$sid/model"

$promptFile = Join-Path $env:TEMP "lc-turn-prompt.json"
Set-Content $promptFile '{"id":"msg_turn_probe_1","text":"Reply with exactly the word pong and nothing else."}' -Encoding ascii

# Subscribe events in background briefly
$eventsOut = Join-Path $env:TEMP "lc-turn-events.txt"
Start-Job -ScriptBlock {
  param($u,$p,$port,$out)
  curl.exe -sS -u "${u}:${p}" -N --max-time 45 "http://127.0.0.1:$port/api/event" | Select-Object -First 40 | Set-Content $out
} -ArgumentList $user,$pass,$port,$eventsOut | Out-Null
Start-Sleep 1

Write-Host "==== prompt ===="
curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$promptFile" -w "`nHTTP=%{http_code}`n" "http://127.0.0.1:$port/api/session/$sid/prompt"
Start-Sleep 20
Write-Host "==== events ===="
if (Test-Path $eventsOut) { Get-Content $eventsOut | Select-Object -First 40 }
Write-Host "==== messages ===="
curl.exe -sS -u "${user}:${pass}" "http://127.0.0.1:$port/api/session/$sid/message" | Select-Object -First 1
Write-Host ""
Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
Get-Job | Stop-Job -ErrorAction SilentlyContinue
Get-Job | Remove-Job -Force -ErrorAction SilentlyContinue
Write-Host DONE
