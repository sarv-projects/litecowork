$ErrorActionPreference = "Continue"
$exe = "C:\Users\Sonali\AppData\Local\pi-node\current\node_modules\@opencode\cli\bin\opencode.exe"
$port = 41555
$pass = -join ((1..32) | ForEach-Object { "{0:x2}" -f (Get-Random -Max 256) })
$workdir = Join-Path $env:TEMP "oc-cat"
New-Item -ItemType Directory -Force -Path $workdir | Out-Null
$env:OPENCODE_SERVER_USERNAME = "opencode"
$env:OPENCODE_SERVER_PASSWORD = $pass
$out = Join-Path $env:TEMP "oc-cat-out.log"
$err = Join-Path $env:TEMP "oc-cat-err.log"
Get-Process -Name opencode -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep 1
$proc = Start-Process -FilePath $exe -ArgumentList @("serve","--hostname","127.0.0.1","--port","$port") -WorkingDirectory $workdir -PassThru -WindowStyle Hidden -RedirectStandardOutput $out -RedirectStandardError $err
Start-Sleep 4
Write-Host "ALIVE=$(-not $proc.HasExited) PID=$($proc.Id)"
$pair = [Convert]::ToBase64String([Text.Encoding]::ASCII.GetBytes("opencode:$pass"))
$headers = @{ Authorization = "Basic $pair" }
foreach ($path in @("/api/info","/api/provider","/api/model","/api/config")) {
  try {
    $r = Invoke-WebRequest -Uri "http://127.0.0.1:$port$path" -Headers $headers -UseBasicParsing -TimeoutSec 15
    $c = $r.Content
    Write-Host "GET $path => $($r.StatusCode) len=$($c.Length)"
    Write-Host $c.Substring(0, [Math]::Min(500, $c.Length))
  } catch {
    $resp = $_.Exception.Response
    if ($resp) {
      $sr = New-Object IO.StreamReader($resp.GetResponseStream())
      $body = $sr.ReadToEnd()
      Write-Host "GET $path => STATUS=$([int]$resp.StatusCode)"
      Write-Host $body.Substring(0, [Math]::Min(500, $body.Length))
    } else {
      Write-Host "GET $path => ERR $($_.Exception.Message)"
    }
  }
}
Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
Remove-Item Env:OPENCODE_SERVER_USERNAME,Env:OPENCODE_SERVER_PASSWORD -ErrorAction SilentlyContinue
Write-Host "STDOUT:"; Get-Content $out -ErrorAction SilentlyContinue | Select-Object -Last 10
