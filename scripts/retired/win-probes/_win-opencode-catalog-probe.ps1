$ErrorActionPreference = "Continue"
$exe = "C:\Users\Sonali\AppData\Local\pi-node\current\node_modules\@opencode\cli\bin\opencode.exe"
$port = 4099
$pwd = "probe-pass"
$env:OPENCODE_SERVER_PASSWORD = $pwd
# Start serve
$proc = Start-Process -FilePath $exe -ArgumentList @("serve","--port",$port.ToString(),"--hostname","127.0.0.1") -PassThru -WindowStyle Hidden -RedirectStandardError "$env:TEMP\oc-cat.err" -RedirectStandardOutput "$env:TEMP\oc-cat.out"
Start-Sleep 4
Write-Host "SERVE_PID=$($proc.Id) EXITED=$($proc.HasExited)"
if ($proc.HasExited) {
  Get-Content "$env:TEMP\oc-cat.err" -EA SilentlyContinue
  Get-Content "$env:TEMP\oc-cat.out" -EA SilentlyContinue
  exit 1
}
$pair = "opencode:${pwd}"
$b64 = [Convert]::ToBase64String([Text.Encoding]::ASCII.GetBytes($pair))
$headers = @{ Authorization = "Basic $b64" }
try {
  $prov = Invoke-RestMethod -Uri "http://127.0.0.1:$port/api/provider" -Headers $headers -TimeoutSec 10
  Write-Host "PROVIDER_TYPE=$($prov.GetType().FullName)"
  $prov | ConvertTo-Json -Depth 4 | Out-File "$env:TEMP\oc-provider.json" -Encoding utf8
  Write-Host "PROVIDER_SNIP=$((Get-Content "$env:TEMP\oc-provider.json" -Raw).Substring(0,[Math]::Min(800,(Get-Item "$env:TEMP\oc-provider.json").Length)))"
} catch { Write-Host "PROVIDER_ERR=$_" }
try {
  $model = Invoke-RestMethod -Uri "http://127.0.0.1:$port/api/model" -Headers $headers -TimeoutSec 10
  Write-Host "MODEL_TYPE=$($model.GetType().FullName)"
  $model | ConvertTo-Json -Depth 5 | Out-File "$env:TEMP\oc-model.json" -Encoding utf8
  $len = (Get-Item "$env:TEMP\oc-model.json").Length
  Write-Host "MODEL_LEN=$len"
  Write-Host "MODEL_SNIP=$((Get-Content "$env:TEMP\oc-model.json" -Raw).Substring(0,[Math]::Min(1200,$len)))"
} catch { Write-Host "MODEL_ERR=$_" }
Stop-Process -Id $proc.Id -Force -EA SilentlyContinue
exit 0
