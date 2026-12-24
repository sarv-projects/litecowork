$ErrorActionPreference = "Continue"
$exe = "C:\Users\Sonali\AppData\Local\pi-node\current\node_modules\@opencode\cli\bin\opencode.exe"
$root = Join-Path $env:LOCALAPPDATA ("lc-sse-probe-" + [guid]::NewGuid().ToString("N").Substring(0,8))
New-Item -ItemType Directory -Force -Path $root | Out-Null
$port = Get-Random -Minimum 41000 -Maximum 45000
$user = "opencode"
$pass = -join ((1..16) | ForEach-Object { "{0:x2}" -f (Get-Random -Maximum 256) })
$env:OPENCODE_SERVER_USERNAME = $user
$env:OPENCODE_SERVER_PASSWORD = $pass

# Pin free model via config so plugin/default route is not required.
$configDir = Join-Path $root ".opencode"
New-Item -ItemType Directory -Force -Path $configDir | Out-Null
Set-Content (Join-Path $configDir "opencode.json") '{"$schema":"https://opencode.ai/config.json","model":"opencode/big-pickle"}' -Encoding ascii

$proc = Start-Process -FilePath $exe -ArgumentList @("serve","--hostname","127.0.0.1","--port","$port") -WorkingDirectory $root -PassThru -WindowStyle Hidden
Write-Host "Waiting for server..."
$ready = $false
for ($i=0; $i -lt 40; $i++) {
  Start-Sleep 1
  try {
    $r = curl.exe -sS -u "${user}:${pass}" --max-time 2 "http://127.0.0.1:$port/api/session" 2>$null
    if ($LASTEXITCODE -eq 0) { $ready = $true; break }
  } catch {}
}
if (-not $ready) { Write-Host "SERVER NOT READY"; Stop-Process -Id $proc.Id -Force; exit 1 }
Write-Host "READY after retries"

$dirJson = ($root | ConvertTo-Json)
$sessFile = Join-Path $env:TEMP "lc-sse-sess.json"
Set-Content $sessFile "{`"location`":{`"directory`":$dirJson}}" -Encoding ascii
$sid = (curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$sessFile" "http://127.0.0.1:$port/api/session" | ConvertFrom-Json).data.id
Write-Host "SID=$sid"

# Try both model body shapes
$modelBody = Join-Path $env:TEMP "lc-sse-model.json"
Write-Host "==== model flat ===="
Set-Content $modelBody '{"providerID":"opencode","modelID":"big-pickle"}' -Encoding ascii
curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$modelBody" -w "`nHTTP=%{http_code}`n" "http://127.0.0.1:$port/api/session/$sid/model"
Write-Host "==== model nested ===="
Set-Content $modelBody '{"model":{"providerID":"opencode","modelID":"big-pickle"}}' -Encoding ascii
curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$modelBody" -w "`nHTTP=%{http_code}`n" "http://127.0.0.1:$port/api/session/$sid/model"

$msgId = "msg_sse_" + [guid]::NewGuid().ToString("N").Substring(0,12)
$promptFile = Join-Path $env:TEMP "lc-sse-prompt.json"
Set-Content $promptFile ("{`"id`":`"$msgId`",`"text`":`"Reply with exactly the word pong and nothing else.`"}") -Encoding ascii

$eventsOut = Join-Path $env:TEMP "lc-sse-events.txt"
Remove-Item $eventsOut -ErrorAction SilentlyContinue
# Capture raw SSE with curl to file in background process
$curlProc = Start-Process -FilePath "curl.exe" -ArgumentList @("-sS","-u","${user}:${pass}","-N","--max-time","35","http://127.0.0.1:$port/api/event","-o",$eventsOut) -PassThru -WindowStyle Hidden
Start-Sleep 1

Write-Host "==== prompt id=$msgId ===="
curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$promptFile" -w "`nHTTP=%{http_code}`n" "http://127.0.0.1:$port/api/session/$sid/prompt"
Start-Sleep 18

Write-Host "==== raw SSE (first 80 lines) ===="
if (Test-Path $eventsOut) {
  Get-Content $eventsOut -TotalCount 80
  Write-Host "---- bytes=$((Get-Item $eventsOut).Length) ----"
} else {
  Write-Host "(no events file)"
}

Write-Host "==== messages ===="
curl.exe -sS -u "${user}:${pass}" "http://127.0.0.1:$port/api/session/$sid/message"
Write-Host ""

Stop-Process -Id $curlProc.Id -Force -ErrorAction SilentlyContinue
Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
Write-Host DONE
