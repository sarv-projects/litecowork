$ErrorActionPreference = "Continue"
$exe = "C:\Users\Sonali\AppData\Local\pi-node\current\node_modules\@opencode\cli\bin\opencode.exe"
$root = Join-Path $env:LOCALAPPDATA ("lc-model-probe-" + [guid]::NewGuid().ToString("N").Substring(0,8))
New-Item -ItemType Directory -Force -Path $root | Out-Null
$port = Get-Random -Minimum 41000 -Maximum 45000
$user = "opencode"
$pass = -join ((1..16) | ForEach-Object { "{0:x2}" -f (Get-Random -Maximum 256) })
$env:OPENCODE_SERVER_USERNAME = $user
$env:OPENCODE_SERVER_PASSWORD = $pass
$proc = Start-Process -FilePath $exe -ArgumentList @("serve","--hostname","127.0.0.1","--port","$port") -WorkingDirectory $root -PassThru -WindowStyle Hidden
Start-Sleep 10
$dirJson = ($root | ConvertTo-Json)
$sessFile = Join-Path $env:TEMP "lc-model-sess.json"
Set-Content $sessFile "{`"location`":{`"directory`":$dirJson}}" -Encoding ascii
$sid = (curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$sessFile" "http://127.0.0.1:$port/api/session" | ConvertFrom-Json).data.id
Write-Host "SID=$sid"

$bodies = @(
  '{"model":{"providerID":"opencode","modelID":"big-pickle"}}',
  '{"providerID":"opencode","modelID":"big-pickle"}',
  '{"id":"opencode/big-pickle","providerID":"opencode"}'
)
$i=0
foreach ($b in $bodies) {
  $i++
  $f = Join-Path $env:TEMP "lc-model-$i.json"
  Set-Content $f $b -Encoding ascii
  Write-Host "==== set $i ===="
  Write-Host $b
  curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$f" -w "`nHTTP=%{http_code}`n" "http://127.0.0.1:$port/api/session/$sid/model"
}

# After correct set, prompt and poll messages
$prompt = Join-Path $env:TEMP "lc-model-prompt.json"
Set-Content $prompt '{"id":"msg_model_probe","text":"Reply with exactly the word pong and nothing else."}' -Encoding ascii
Write-Host "==== prompt ===="
curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$prompt" -w "`nHTTP=%{http_code}`n" "http://127.0.0.1:$port/api/session/$sid/prompt"
Start-Sleep 25
Write-Host "==== messages ===="
curl.exe -sS -u "${user}:${pass}" "http://127.0.0.1:$port/api/session/$sid/message"
Write-Host ""
Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
Write-Host DONE
