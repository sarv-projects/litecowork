$ErrorActionPreference = "Continue"
$exe = "C:\Users\Sonali\AppData\Local\pi-node\current\node_modules\@opencode\cli\bin\opencode.exe"
$root = Join-Path $env:LOCALAPPDATA ("lc-idle-" + [guid]::NewGuid().ToString("N").Substring(0,8))
New-Item -ItemType Directory -Force -Path $root | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $root ".opencode") | Out-Null
[IO.File]::WriteAllText((Join-Path $root ".opencode\opencode.json"), '{"$schema":"https://opencode.ai/config.json","model":"opencode/big-pickle"}')
$port = Get-Random -Minimum 41000 -Maximum 45000
$user = "opencode"
$pass = "idleprobe12abcdef"
$env:OPENCODE_SERVER_USERNAME = $user
$env:OPENCODE_SERVER_PASSWORD = $pass
$proc = Start-Process -FilePath $exe -ArgumentList @("serve","--hostname","127.0.0.1","--port","$port") -WorkingDirectory $root -PassThru -WindowStyle Hidden
Start-Sleep 8
$out = Join-Path $env:TEMP "lc-idle-sse.txt"
Remove-Item $out -ErrorAction SilentlyContinue
# Capture for 25s idle - if Keep-Alive timeout=5 kills SSE we'll see early EOF
$p = Start-Process -FilePath "curl.exe" -ArgumentList @("-sS","-u","${user}:${pass}","-N","--max-time","25","-w","`nCURL_EXIT=%{exitcode} BYTES=%{size_download}`n","http://127.0.0.1:$port/api/event","-o",$out) -PassThru -NoNewWindow -Wait
Write-Host "CURL_PROC_EXIT=$($p.ExitCode)"
if (Test-Path $out) {
  Write-Host "FILE_BYTES=$((Get-Item $out).Length)"
  Get-Content $out
}
Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
Write-Host DONE
