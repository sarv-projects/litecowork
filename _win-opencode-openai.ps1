$ErrorActionPreference = "Continue"
Write-Host "OPENCODE=$(opencode --version 2>&1)"
if (-not $env:OPENAI_API_KEY) { Write-Host "NO_OPENAI_KEY"; exit 2 }
Write-Host "HAS_OPENAI_KEY=1"
$out = Join-Path $env:TEMP "opencode-openai-pong.jsonl"
Remove-Item $out -ErrorAction SilentlyContinue
& opencode run --standalone --format json -m openai/gpt-4o-mini "Reply with exactly the word PONG and nothing else." 1>$out 2>$null
Write-Host "EXIT=$LASTEXITCODE"
Write-Host "OUT_BYTES=$((Get-Item $out -ErrorAction SilentlyContinue).Length)"
# Print only type/error.type/status — never full bodies with potential tokens
Get-Content $out | ForEach-Object {
  try {
    $o = $_ | ConvertFrom-Json
    $etype = $null
    if ($o.error) { $etype = $o.error.type }
    Write-Host ("type={0} err={1} status={2}" -f $o.type, $etype, $(if ($o.error) { $o.error.status } else { '' }))
  } catch {
    Write-Host ("NONJSON len={0}" -f $_.ToString().Length)
  }
}
