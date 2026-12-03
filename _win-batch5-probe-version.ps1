$ErrorActionPreference = "Continue"
$exe = "C:\Users\Sonali\AppData\Local\pi-node\current\node_modules\@opencode\cli\bin\opencode.exe"
Write-Host "EXE_EXISTS=$([IO.File]::Exists($exe))"
# Mimic daemon: cleared env with only PATH + SystemRoot
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $exe
$psi.Arguments = "--version"
$psi.UseShellExecute = $false
$psi.RedirectStandardOutput = $true
$psi.RedirectStandardError = $true
$psi.CreateNoWindow = $true
$psi.EnvironmentVariables.Clear()
$psi.EnvironmentVariables["PATH"] = "C:\Windows\System32;C:\Windows;C:\Users\Sonali\AppData\Local\pi-node\current;C:\Users\Sonali\AppData\Local\pi-node\current\node_modules\@opencode\cli\bin"
$psi.EnvironmentVariables["SystemRoot"] = "C:\Windows"
$p = [Diagnostics.Process]::Start($psi)
$out = $p.StandardOutput.ReadToEnd()
$err = $p.StandardError.ReadToEnd()
$p.WaitForExit(5000) | Out-Null
Write-Host "EXIT=$($p.ExitCode)"
Write-Host "OUT=$out"
Write-Host "ERR=$err"

# Also try the .cmd shim
$cmd = "C:\Users\Sonali\AppData\Local\pi-node\current\opencode.cmd"
Write-Host "CMD_EXISTS=$([IO.File]::Exists($cmd))"
cmd /c "`"$cmd`" --version"
