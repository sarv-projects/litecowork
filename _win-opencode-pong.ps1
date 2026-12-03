$ErrorActionPreference = "Continue"
Write-Host "OPENCODE=$(opencode --version 2>&1)"
$out = Join-Path $env:TEMP "opencode-pong.jsonl"
$err = Join-Path $env:TEMP "opencode-pong.err"
Remove-Item $out,$err -ErrorAction SilentlyContinue
# Prefer openai mini if key present; do not echo secrets
$args = @("run","--standalone","--format","json","Reply with exactly the word PONG and nothing else.")
if ($env:OPENAI_API_KEY) {
  $args = @("run","--standalone","--format","json","-m","openai/gpt-4o-mini","Reply with exactly the word PONG and nothing else.")
  Write-Host "MODEL=openai/gpt-4o-mini"
} else {
  Write-Host "MODEL=default"
}
& opencode @args 1>$out 2>$err
Write-Host "EXIT=$LASTEXITCODE"
Write-Host "OUT_BYTES=$((Get-Item $out -ErrorAction SilentlyContinue).Length)"
Get-Content $out -ErrorAction SilentlyContinue | Select-Object -First 20
Write-Host "ERR_SNIP:"
Get-Content $err -ErrorAction SilentlyContinue | Select-Object -First 20
