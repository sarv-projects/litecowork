$ErrorActionPreference = "Continue"
Set-Location "C:\Users\Sonali\Desktop\projectwork\business_Dev\litecowork"
$cargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
Write-Host "CWD=$(Get-Location)"
Write-Host "CARGO=$cargo"
& $cargo test -j 1 -p windows-local-security --locked direct_child_exit_does_not_prove_job_tree_quiescence -- --nocapture
Write-Host "EXIT=$LASTEXITCODE"
exit $LASTEXITCODE
