$ErrorActionPreference = "Continue"
$exe = "C:\Users\Sonali\AppData\Local\pi-node\current\node_modules\@opencode\cli\bin\opencode.exe"
$root = Join-Path $env:TEMP ("lc-prompt-probe2-" + [guid]::NewGuid().ToString("N").Substring(0,8))
New-Item -ItemType Directory -Force -Path $root | Out-Null
$port = Get-Random -Minimum 41000 -Maximum 45000
$user = "opencode"
$pass = -join ((1..16) | ForEach-Object { "{0:x2}" -f (Get-Random -Maximum 256) })
$auth = [Convert]::ToBase64String([Text.Encoding]::ASCII.GetBytes("${user}:${pass}"))
$env:OPENCODE_SERVER_USERNAME = $user
$env:OPENCODE_SERVER_PASSWORD = $pass
$proc = Start-Process -FilePath $exe -ArgumentList @("serve","--hostname","127.0.0.1","--port","$port") -WorkingDirectory $root -PassThru -WindowStyle Hidden
Start-Sleep 10
$dirJson = ($root | ConvertTo-Json)
$sessionBody = "{`"location`":{`"directory`":$dirJson}}"
$sessFile = Join-Path $env:TEMP "lc-sess.json"
$promptFile = Join-Path $env:TEMP "lc-prompt.json"
Set-Content $sessFile $sessionBody -Encoding ascii
Write-Host "PORT=$port"
curl.exe -sS -u "${user}:${pass}" "http://127.0.0.1:$port/api/info"
Write-Host ""
Write-Host "==== CREATE ===="
curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$sessFile" "http://127.0.0.1:$port/api/session"
Write-Host ""
$sid = (curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$sessFile" "http://127.0.0.1:$port/api/session" | ConvertFrom-Json).data.id
Write-Host "SID=$sid"

$candidates = @(
  @{ path = "/api/session/$sid/prompt"; body = '{"id":"msg_test_one","prompt":{"text":"pong"}}' },
  @{ path = "/api/session/$sid/prompt"; body = '{"messageID":"msg_test_one","parts":[{"type":"text","text":"pong"}]}' },
  @{ path = "/api/session/$sid/prompt"; body = '{"parts":[{"type":"text","text":"pong"}],"model":{"providerID":"opencode","modelID":"big-pickle"}}' },
  @{ path = "/api/session/$sid/message"; body = '{"parts":[{"type":"text","text":"pong"}],"model":{"providerID":"opencode","modelID":"big-pickle"}}' },
  @{ path = "/api/session/$sid/prompt_async"; body = '{"parts":[{"type":"text","text":"pong"}],"model":{"providerID":"opencode","modelID":"big-pickle"}}' },
  @{ path = "/session/$sid/prompt"; body = '{"parts":[{"type":"text","text":"pong"}]}' },
  @{ path = "/api/session/$sid/prompt"; body = '{"text":"pong"}' },
  @{ path = "/api/session/$sid/prompt"; body = '{"content":"pong"}' },
  @{ path = "/api/session/$sid/prompt"; body = '{"prompt":"pong"}' }
)
$i = 0
foreach ($c in $candidates) {
  $i++
  Set-Content $promptFile $c.body -Encoding ascii
  Write-Host "==== $i $($c.path) ===="
  Write-Host $c.body
  curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$promptFile" -w "`nHTTP=%{http_code}`n" "http://127.0.0.1:$port$($c.path)"
}

# Dump openapi if present
Write-Host "==== OPENAPI ===="
curl.exe -sS -u "${user}:${pass}" -w "`nHTTP=%{http_code}`n" "http://127.0.0.1:$port/api/doc" | Select-Object -First 5
curl.exe -sS -u "${user}:${pass}" -w "`nHTTP=%{http_code}`n" "http://127.0.0.1:$port/doc" | Select-Object -First 5
curl.exe -sS -u "${user}:${pass}" -w "`nHTTP=%{http_code}`n" "http://127.0.0.1:$port/openapi.json" | Select-Object -First 5

Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
Write-Host DONE
