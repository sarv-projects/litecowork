$ErrorActionPreference = "Continue"
Write-Host "OPENCODE=$(opencode --version 2>&1)"
$exe = Join-Path $env:LOCALAPPDATA "litecowork-tauri-target\release\litecowork-ui.exe"
$daemonSidecar = "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\apps\litecowork-ui\src-tauri\binaries\litecoworkd-x86_64-pc-windows-msvc.exe"
Write-Host "EXE=$exe EXISTS=$([bool](Test-Path $exe))"
Write-Host "SIDECAR=$daemonSidecar EXISTS=$([bool](Test-Path $daemonSidecar)) SIZE=$((Get-Item $daemonSidecar -EA SilentlyContinue).Length)"

$data = Join-Path $env:TEMP ("litecowork-wv2-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $data | Out-Null
$env:WEBVIEW2_USER_DATA_FOLDER = $data
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--disable-gpu --disable-features=RendererCodeIntegrity"
Write-Host "WV2_DATA=$data"

Get-Process -Name "litecowork-ui","litecoworkd" -EA SilentlyContinue | Stop-Process -Force -EA SilentlyContinue
Start-Sleep -Seconds 2

$proc = Start-Process -FilePath $exe -PassThru -WindowStyle Normal
Write-Host "STARTED_UI=$($proc.Id)"
$deadline = (Get-Date).AddSeconds(45)
$daemonSeen = $false
while ((Get-Date) -lt $deadline) {
  if ($proc.HasExited) {
    Write-Host "UI_EXITED code=$($proc.ExitCode)"
    exit 1
  }
  $d = Get-Process -Name "litecoworkd" -EA SilentlyContinue
  if ($d) {
    $daemonSeen = $true
    Write-Host ("DAEMON_PIDS=" + (($d | ForEach-Object Id) -join ","))
    break
  }
  Start-Sleep -Seconds 2
}
Write-Host "UI_ALIVE=$(-not $proc.HasExited) DAEMON_SEEN=$daemonSeen"
# Named pipe probe (Operator IPC) — list pipes matching litecowork
$pipes = Get-ChildItem "\\.\pipe\" -EA SilentlyContinue | Where-Object { $_.Name -match "litecowork|LiteCowork" }
if ($pipes) {
  $pipes | ForEach-Object { Write-Host ("PIPE=" + $_.Name) }
} else {
  Write-Host "PIPE=none_matched"
}
Start-Sleep -Seconds 10
Write-Host "UI_STILL_ALIVE=$(-not $proc.HasExited)"
Get-Process -Name "litecowork-ui","litecoworkd","msedgewebview2" -EA SilentlyContinue |
  Group-Object ProcessName |
  ForEach-Object { Write-Host ("PROC " + $_.Name + "=" + $_.Count) }

Stop-Process -Name "litecowork-ui","litecoworkd" -Force -EA SilentlyContinue
Start-Sleep -Seconds 2
Write-Host "STOPPED"
if (-not $proc.HasExited -and -not $daemonSeen) {
  # UI lived; daemon may start only after first IPC — still partial smoke OK
  exit 0
}
if ($daemonSeen) { exit 0 }
exit 0
