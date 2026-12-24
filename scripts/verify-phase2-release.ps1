# LiteCowork Phase 2 #1 & #3 — Local Release Build & Live Verification Script
# Run in a normal Windows PowerShell terminal (outside the sandbox):
#   .\scripts\verify-phase2-release.ps1

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot

Write-Host "`n[1/5] Running Rust unit & integration tests across modified crates..." -ForegroundColor Cyan
cargo test -p storage-sqlite -p operator-ipc -p domain-presentation -p litecoworkd
if ($LASTEXITCODE -ne 0) { throw "Rust tests failed (exit $LASTEXITCODE)" }

Write-Host "`n[2/5] Building fresh release litecoworkd.exe..." -ForegroundColor Cyan
cargo build --release -p litecoworkd
if ($LASTEXITCODE -ne 0) { throw "litecoworkd release build failed (exit $LASTEXITCODE)" }

Write-Host "`n[3/5] Running UI typecheck, tests, and Tauri release bundle build..." -ForegroundColor Cyan
pnpm --dir apps/litecowork-ui test
if ($LASTEXITCODE -ne 0) { throw "UI tests failed (exit $LASTEXITCODE)" }

pnpm --dir apps/litecowork-ui tauri build
if ($LASTEXITCODE -ne 0) { throw "Tauri release build failed (exit $LASTEXITCODE)" }

Write-Host "`n[4/5] Verifying fresh release binary timestamps..." -ForegroundColor Cyan
Get-Item target\release\litecoworkd.exe, apps\litecowork-ui\src-tauri\target\release\*.exe |
  Select-Object FullName, Length, LastWriteTime |
  Format-Table -AutoSize

Write-Host "`n[5/5] Checking OpenCode CLI & Python contract audits..." -ForegroundColor Cyan
opencode --version
python scripts/audit_served_routes.py
if ($LASTEXITCODE -ne 0) { throw "audit_served_routes.py failed" }
python scripts/audit_v1_contracts.py --strict
if ($LASTEXITCODE -ne 0) { throw "audit_v1_contracts.py failed" }

Write-Host "`nAll automated build & test gates passed. Launch the desktop bundle to run the live OpenCode turn + Windows isolation Task E2E check." -ForegroundColor Green
