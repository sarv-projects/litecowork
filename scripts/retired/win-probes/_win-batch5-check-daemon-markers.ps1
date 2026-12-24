$paths = @(
  'C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\apps\litecowork-ui\src-tauri\binaries\litecoworkd-x86_64-pc-windows-msvc.exe',
  'C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork\target\release\litecoworkd.exe'
)
foreach ($p in $paths) {
  if (-not (Test-Path $p)) { Write-Host "MISSING $p"; continue }
  $b = [IO.File]::ReadAllBytes($p)
  $a = [Text.Encoding]::ASCII.GetString($b)
  Write-Host ("PATH=$p LEN=$($b.Length) WIN_MARKER=$($a -match 'windows-path-u16le-b64') STUB=$($a -match 'Persistent folder access is not qualified')")
}
