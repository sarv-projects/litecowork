$ErrorActionPreference = "Stop"
$exe = "C:\Users\Sonali\AppData\Local\pi-node\current\node_modules\@opencode\cli\bin\opencode.exe"
$root = Join-Path $env:LOCALAPPDATA ("lc-raw-" + [guid]::NewGuid().ToString("N").Substring(0,8))
New-Item -ItemType Directory -Force -Path $root | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $root ".opencode") | Out-Null
[IO.File]::WriteAllText((Join-Path $root ".opencode\opencode.json"), '{"$schema":"https://opencode.ai/config.json","model":"opencode/big-pickle"}')
$port = Get-Random -Minimum 41000 -Maximum 45000
$user = "opencode"; $pass = "rawchunk12abcdef"
$env:OPENCODE_SERVER_USERNAME = $user; $env:OPENCODE_SERVER_PASSWORD = $pass
$proc = Start-Process -FilePath $exe -ArgumentList @("serve","--hostname","127.0.0.1","--port","$port") -WorkingDirectory $root -PassThru -WindowStyle Hidden
Start-Sleep 8

# Raw TCP capture of first ~2KB of SSE to inspect chunk terminators
$auth = [Convert]::ToBase64String([Text.Encoding]::ASCII.GetBytes("${user}:${pass}"))
$client = New-Object System.Net.Sockets.TcpClient
$client.Connect("127.0.0.1", $port)
$stream = $client.GetStream()
$req = "GET /api/event HTTP/1.1`r`nHost: 127.0.0.1:$port`r`nAuthorization: Basic $auth`r`nAccept: text/event-stream`r`nConnection: keep-alive`r`nContent-Length: 0`r`n`r`n"
$bytes = [Text.Encoding]::ASCII.GetBytes($req)
$stream.Write($bytes, 0, $bytes.Length)
$stream.ReadTimeout = 3000
$buf = New-Object byte[] 4096
try { $n = $stream.Read($buf, 0, $buf.Length) } catch { $n = 0 }
$raw = $buf[0..([Math]::Max(0,$n-1))]
$out = Join-Path $env:TEMP "lc-raw-sse.bin"
[IO.File]::WriteAllBytes($out, $raw)
Write-Host "READ=$n OUT=$out"
# Show hex of first 200 bytes after headers
$text = [Text.Encoding]::ASCII.GetString($raw)
$idx = $text.IndexOf("`r`n`r`n")
Write-Host "HEADER_END=$idx"
if ($idx -ge 0) {
  $body = $raw[($idx+4)..($raw.Length-1)]
  $hex = ($body | Select-Object -First 120 | ForEach-Object { "{0:x2}" -f $_ }) -join " "
  Write-Host "BODY_HEX=$hex"
  $bodyText = [Text.Encoding]::ASCII.GetString($body)
  Write-Host "BODY_PREVIEW=$($bodyText.Substring(0, [Math]::Min(200, $bodyText.Length)))"
}
$client.Close()
Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
Write-Host DONE
