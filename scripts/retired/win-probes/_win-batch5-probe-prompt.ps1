$ErrorActionPreference = "Continue"
$exe = "C:\Users\Sonali\AppData\Local\pi-node\current\node_modules\@opencode\cli\bin\opencode.exe"
$root = Join-Path $env:TEMP ("lc-prompt-probe-" + [guid]::NewGuid().ToString("N").Substring(0,8))
New-Item -ItemType Directory -Force -Path $root | Out-Null
$port = Get-Random -Minimum 41000 -Maximum 45000
$user = "opencode"
$pass = -join ((1..32) | ForEach-Object { "{0:x2}" -f (Get-Random -Maximum 256) })
$pair = [Convert]::ToBase64String([Text.Encoding]::ASCII.GetBytes("${user}:${pass}"))
$headers = @{ Authorization = "Basic $pair" }
$out = Join-Path $env:TEMP "lc-prompt-probe-out.log"
$err = Join-Path $env:TEMP "lc-prompt-probe-err.log"
Remove-Item $out,$err -ErrorAction SilentlyContinue
$env:OPENCODE_SERVER_USERNAME = $user
$env:OPENCODE_SERVER_PASSWORD = $pass
$proc = Start-Process -FilePath $exe -ArgumentList @("serve","--hostname","127.0.0.1","--port","$port") -WorkingDirectory $root -RedirectStandardOutput $out -RedirectStandardError $err -PassThru -WindowStyle Hidden
Start-Sleep 10

function Try-Req([string]$Method, [string]$Url, [string]$Body = $null) {
  try {
    if ($Body) {
      return Invoke-WebRequest -Method $Method -Uri $Url -Body $Body -ContentType "application/json" -Headers $headers -UseBasicParsing
    }
    return Invoke-WebRequest -Method $Method -Uri $Url -Headers $headers -UseBasicParsing
  } catch {
    $resp = $_.Exception.Response
    if (-not $resp) { Write-Host "ERR=$($_.Exception.Message)"; return $null }
    $stream = $resp.GetResponseStream()
    $reader = New-Object System.IO.StreamReader($stream)
    $text = $reader.ReadToEnd()
    Write-Host "STATUS=$([int]$resp.StatusCode) BODY=$text"
    return $null
  }
}

Write-Host "PORT=$port ROOT=$root"
$info = Try-Req 'GET' "http://127.0.0.1:$port/api/info"
if ($info) { Write-Host "INFO=$($info.Content)" }

$dirJson = ($root -replace '\\','/') | ConvertTo-Json
$sessionBody = "{`"location`":{`"directory`":$dirJson}}"
Write-Host "CREATE=$sessionBody"
$sess = Try-Req 'POST' "http://127.0.0.1:$port/api/session" $sessionBody
if (-not $sess) {
  # try without location
  $sess = Try-Req 'POST' "http://127.0.0.1:$port/api/session" '{}'
}
if ($sess) {
  Write-Host "SESS=$($sess.Content)"
  $parsed = $sess.Content | ConvertFrom-Json
  $sid = if ($parsed.data.id) { $parsed.data.id } elseif ($parsed.id) { $parsed.id } else { $null }
  Write-Host "SID=$sid"
  if ($sid) {
    $bodies = @(
      '{"id":"msg_test_one","prompt":{"text":"Reply with pong"}}',
      '{"messageID":"msg_test_one","parts":[{"type":"text","text":"Reply with pong"}]}',
      '{"messageID":"msg_test_one","parts":[{"type":"text","text":"Reply with pong"}],"model":{"providerID":"opencode","modelID":"big-pickle"}}',
      '{"prompt":{"text":"Reply with pong"}}',
      '{"parts":[{"type":"text","text":"Reply with pong"}]}',
      '{"parts":[{"type":"text","text":"Reply with pong"}],"model":{"providerID":"opencode","modelID":"big-pickle"}}'
    )
    $i = 0
    foreach ($b in $bodies) {
      $i++
      Write-Host "==== BODY $i ===="
      Write-Host $b
      $r = Try-Req 'POST' "http://127.0.0.1:$port/api/session/$sid/prompt" $b
      if ($r) { Write-Host "OK=$($r.StatusCode) $($r.Content.Substring(0,[Math]::Min(500,$r.Content.Length)))" }
    }
  }
}

Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
Get-Process -Id $proc.Id -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Write-Host "DONE"
