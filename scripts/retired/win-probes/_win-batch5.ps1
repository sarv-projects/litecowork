$ErrorActionPreference = "Continue"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"
$cargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
Write-Host "CWD=$(Get-Location)"
Write-Host "OPENCODE=$(opencode --version 2>&1)"
Write-Host "CARGO=$cargo"
& $cargo test -j 1 -p windows-local-security --locked -- --nocapture
Write-Host "EXIT=$LASTEXITCODE"
exit $LASTEXITCODE
