$ErrorActionPreference = "Continue"
$env:CARGO_TERM_COLOR = "never"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"
Write-Host "REBUILD_START=$(Get-Date -Format o)"
# Prefer release for host-gated E2E parity with prior ladder; -j 1 reduces OOM on this host.
& "C:\Users\Sonali\.cargo\bin\cargo.exe" build --release -j 1 -p litecoworkd --locked 2>&1 |
  Tee-Object -FilePath "$env:TEMP\lc-rebuild-daemon.log"
Write-Host "REBUILD_EXIT=$LASTEXITCODE"
Write-Host "REBUILD_END=$(Get-Date -Format o)"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$bin = Resolve-Path "target\release\litecoworkd.exe"
Write-Host "DAEMON=$bin LEN=$((Get-Item $bin).Length) TIME=$((Get-Item $bin).LastWriteTime)"
# Confirm Windows root handler is present (stub-only builds also contain this string historically;
# also require the Windows-specific private locator prefix encoded in the handler).
$bytes = [IO.File]::ReadAllBytes($bin.Path)
$text = [Text.Encoding]::Unicode.GetString($bytes) + [Text.Encoding]::ASCII.GetString($bytes)
if ($text -match 'windows-path-u16le-b64') {
  Write-Host 'WINDOWS_ROOT_HANDLER_MARKER=present'
} else {
  Write-Host 'WINDOWS_ROOT_HANDLER_MARKER=missing'
}
Copy-Item $bin.Path "apps\litecowork-ui\src-tauri\binaries\litecoworkd-x86_64-pc-windows-msvc.exe" -Force
Write-Host 'SIDECAR_STAGED'
exit 0
