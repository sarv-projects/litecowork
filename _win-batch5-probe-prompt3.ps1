$ErrorActionPreference = "Continue"
$exe = "C:\Users\Sonali\AppData\Local\pi-node\current\node_modules\@opencode\cli\bin\opencode.exe"
$root = Join-Path $env:TEMP ("lc-prompt-probe3-" + [guid]::NewGuid().ToString("N").Substring(0,8))
New-Item -ItemType Directory -Force -Path $root | Out-Null
$port = Get-Random -Minimum 41000 -Maximum 45000
$user = "opencode"
$pass = -join ((1..16) | ForEach-Object { "{0:x2}" -f (Get-Random -Maximum 256) })
$env:OPENCODE_SERVER_USERNAME = $user
$env:OPENCODE_SERVER_PASSWORD = $pass
$proc = Start-Process -FilePath $exe -ArgumentList @("serve","--hostname","127.0.0.1","--port","$port") -WorkingDirectory $root -PassThru -WindowStyle Hidden
Start-Sleep 8
$dirJson = ($root | ConvertTo-Json)
$sessionBody = "{`"location`":{`"directory`":$dirJson}}"
$sessFile = Join-Path $env:TEMP "lc-sess3.json"
$promptFile = Join-Path $env:TEMP "lc-prompt3.json"
Set-Content $sessFile $sessionBody -Encoding ascii
$sid = (curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$sessFile" "http://127.0.0.1:$port/api/session" | ConvertFrom-Json).data.id
Write-Host "SID=$sid"
$bodies = @(
  '{"text":"pong"}',
  '{"id":"msg_test_one","text":"pong"}',
  '{"messageID":"msg_test_one","text":"pong"}',
  '{"id":"msg_test_one","text":"pong","model":{"providerID":"opencode","modelID":"big-pickle"}}',
  '{"text":"pong","model":{"providerID":"opencode","modelID":"big-pickle"}}',
  '{"text":"pong","resume":false}',
  '{"text":"Reply with exactly the word pong and nothing else.","model":{"providerID":"opencode","modelID":"big-pickle"}}'
)
$i=0
foreach ($b in $bodies) {
  $i++
  # fresh session each time so prior prompts don't collide
  $sid = (curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$sessFile" "http://127.0.0.1:$port/api/session" | ConvertFrom-Json).data.id
  Set-Content $promptFile $b -Encoding ascii
  Write-Host "==== $i SID=$sid ===="
  Write-Host $b
  curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$promptFile" -w "`nHTTP=%{http_code}`n" "http://127.0.0.1:$port/api/session/$sid/prompt"
}
Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
Write-Host DONE
