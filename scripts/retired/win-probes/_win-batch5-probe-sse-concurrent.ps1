$ErrorActionPreference = "Continue"
$exe = "C:\Users\Sonali\AppData\Local\pi-node\current\node_modules\@opencode\cli\bin\opencode.exe"
$root = Join-Path $env:LOCALAPPDATA ("lc-conc-" + [guid]::NewGuid().ToString("N").Substring(0,8))
New-Item -ItemType Directory -Force -Path $root | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $root ".opencode") | Out-Null
[IO.File]::WriteAllText((Join-Path $root ".opencode\opencode.json"), '{"$schema":"https://opencode.ai/config.json","model":"opencode/big-pickle"}')
$port = Get-Random -Minimum 41000 -Maximum 45000
$user = "opencode"; $pass = "concprobe12abcdef"
$env:OPENCODE_SERVER_USERNAME = $user; $env:OPENCODE_SERVER_PASSWORD = $pass
$proc = Start-Process -FilePath $exe -ArgumentList @("serve","--hostname","127.0.0.1","--port","$port") -WorkingDirectory $root -PassThru -WindowStyle Hidden
Start-Sleep 8
$dirJson = ($root | ConvertTo-Json)
$sessFile = Join-Path $env:TEMP "lc-conc-sess.json"
Set-Content $sessFile "{`"location`":{`"directory`":$dirJson}}" -Encoding ascii
$sid = (curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -d "@$sessFile" "http://127.0.0.1:$port/api/session" | ConvertFrom-Json).data.id
Write-Host "SID=$sid"

$eventsOut = Join-Path $env:TEMP "lc-conc-events.txt"
Remove-Item $eventsOut -EA SilentlyContinue
# SSE with Connection: keep-alive (default curl)
$sse = Start-Process -FilePath "curl.exe" -ArgumentList @("-sS","-u","${user}:${pass}","-N","--max-time","20","-H","Connection: keep-alive","-H","Accept: text/event-stream","http://127.0.0.1:$port/api/event","-o",$eventsOut) -PassThru -WindowStyle Hidden
Start-Sleep 1

$msgId = "msg_conc_" + [guid]::NewGuid().ToString("N").Substring(0,10)
$promptFile = Join-Path $env:TEMP "lc-conc-prompt.json"
Set-Content $promptFile ("{`"id`":`"$msgId`",`"text`":`"Reply with exactly the word pong and nothing else.`"}") -Encoding ascii
Write-Host "==== prompt with Connection: close ===="
# Mimic litecoworkd non-stream request
curl.exe -sS -u "${user}:${pass}" -H "Content-Type: application/json" -H "Connection: close" -H "Accept: application/json" -d "@$promptFile" -w "`nHTTP=%{http_code}`n" "http://127.0.0.1:$port/api/session/$sid/prompt"
Start-Sleep 12
Stop-Process -Id $sse.Id -Force -EA SilentlyContinue
Write-Host "==== SSE bytes=$((Get-Item $eventsOut).Length) ===="
Select-String -Path $eventsOut -Pattern '"type":"[^"]+"' -AllMatches | ForEach-Object { $_.Matches } | ForEach-Object { $_.Value } | Group-Object | Sort-Object Count -Descending | Format-Table Count,Name -AutoSize
Write-Host "==== has execution.succeeded? ===="
Select-String -Path $eventsOut -Pattern 'execution.succeeded' -Quiet
Stop-Process -Id $proc.Id -Force -EA SilentlyContinue
Write-Host DONE
