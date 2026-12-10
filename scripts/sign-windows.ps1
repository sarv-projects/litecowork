<#
.SYNOPSIS
    Authenticode cloud-HSM signing wrapper for LiteCowork Windows release artifacts (019-T09, B-43).

.DESCRIPTION
    Signs Windows PE binaries and installers (LiteCowork.exe, litecoworkd-x86_64-pc-windows-msvc.exe,
    NSIS LiteCowork_*_x64-setup.exe, MSI LiteCowork_*_x64_en-US.msi) using an organization-validated
    cloud-HSM signing service with SHA-256 digests and RFC 3161 timestamping.

    Security invariants (B-43 items 1 & 5, AC-008):
    - Never creates or uses self-signed certificates.
    - Never hardcodes, reads from disk, or prints private key material or credential values.
    - Fails closed (exit 1) when required cloud-HSM environment variables or signing tools are missing.
    - In -DryRun mode, validates target files, checks tool availability, computes SHA-256 digests,
      and prints the exact signing plan without mutating any files.

.PARAMETER Files
    One or more target file paths to sign (e.g. LiteCowork.exe, litecoworkd-x86_64-pc-windows-msvc.exe,
    NSIS/MSI installers).

.PARAMETER Mode
    Signing backend: AzureTrustedSigning (default) or SignTool (cloud-HSM KSP-backed certificate).

.PARAMETER TimestampUrl
    RFC 3161 timestamp authority URL. Defaults to http://timestamp.acs.microsoft.com for
    AzureTrustedSigning and http://timestamp.digicert.com for SignTool.

.PARAMETER DryRun
    Validate inputs, check tool availability, compute SHA-256 digests, and print the signing plan
    without mutating files or requiring live HSM credentials.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string[]]$Files,

    [ValidateSet('AzureTrustedSigning', 'SignTool')]
    [string]$Mode = 'AzureTrustedSigning',

    [string]$TimestampUrl = '',

    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Resolve-DefaultTimestampUrl {
    param([string]$SelectedMode, [string]$ExplicitUrl)

    if (-not [string]::IsNullOrWhiteSpace($ExplicitUrl)) {
        if ($ExplicitUrl -notmatch '^https?://') {
            Write-Error "Invalid -TimestampUrl '$ExplicitUrl': must start with http:// or https://"
            exit 1
        }
        return $ExplicitUrl.Trim()
    }

    if ($SelectedMode -eq 'AzureTrustedSigning') {
        return 'http://timestamp.acs.microsoft.com'
    }
    return 'http://timestamp.digicert.com'
}

function Find-SignTool {
    $cmd = Get-Command -Name 'signtool.exe' -ErrorAction SilentlyContinue
    if ($null -ne $cmd) {
        return $cmd.Source
    }

    $kitsRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    if (Test-Path -LiteralPath $kitsRoot -PathType Container) {
        $candidates = @(
            Get-ChildItem -Path $kitsRoot -Filter 'signtool.exe' -Recurse -ErrorAction SilentlyContinue |
                Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' } |
                Sort-Object -Property FullName -Descending
        )
        if ($candidates.Count -gt 0) {
            return $candidates[0].FullName
        }
    }

    return $null
}

function Find-TrustedSigningTool {
    $invokeCmd = Get-Command -Name 'Invoke-TrustedSigning' -ErrorAction SilentlyContinue
    if ($null -ne $invokeCmd) {
        return [PSCustomObject]@{
            Available = $true
            Backend   = 'PowerShellModule'
            Detail    = "Invoke-TrustedSigning ($($invokeCmd.Source))"
        }
    }

    $mod = Get-Module -ListAvailable -Name 'TrustedSigning' -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -ne $mod) {
        return [PSCustomObject]@{
            Available = $true
            Backend   = 'PowerShellModule'
            Detail    = "TrustedSigning module v$($mod.Version)"
        }
    }

    $dlibPath = $env:AZURE_TRUSTED_SIGNING_DLIB
    if (-not [string]::IsNullOrWhiteSpace($dlibPath) -and (Test-Path -LiteralPath $dlibPath -PathType Leaf)) {
        return [PSCustomObject]@{
            Available = $true
            Backend   = 'SignToolDlib'
            Detail    = $dlibPath
        }
    }

    return [PSCustomObject]@{
        Available = $false
        Backend   = 'None'
        Detail    = 'Neither TrustedSigning PowerShell module nor AZURE_TRUSTED_SIGNING_DLIB found'
    }
}

function Get-EnvPresence {
    param([string[]]$VarNames)

    $results = @()
    foreach ($name in $VarNames) {
        $val = [Environment]::GetEnvironmentVariable($name)
        $isSet = -not [string]::IsNullOrWhiteSpace($val)
        $results += [PSCustomObject]@{
            Name  = $name
            IsSet = $isSet
            State = if ($isSet) { 'SET' } else { 'MISSING' }
        }
    }
    return $results
}

# 1. Validate target files exist and compute SHA-256 digests
if ($null -eq $Files -or $Files.Count -eq 0) {
    [Console]::Error.WriteLine('error: at least one target file must be supplied via -Files')
    exit 1
}

$resolvedTargets = @()
foreach ($rawPath in $Files) {
    if ([string]::IsNullOrWhiteSpace($rawPath)) {
        [Console]::Error.WriteLine('error: empty file path in -Files')
        exit 1
    }
    if (-not (Test-Path -LiteralPath $rawPath -PathType Leaf)) {
        [Console]::Error.WriteLine("error: target file not found: $rawPath")
        exit 1
    }
    $fullPath = (Resolve-Path -LiteralPath $rawPath).ProviderPath
    $hashHex = (Get-FileHash -LiteralPath $fullPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $sizeBytes = (Get-Item -LiteralPath $fullPath).Length
    $resolvedTargets += [PSCustomObject]@{
        Path      = $fullPath
        Name      = Split-Path -Leaf $fullPath
        Sha256    = $hashHex
        SizeBytes = $sizeBytes
    }
}

$resolvedTimestampUrl = Resolve-DefaultTimestampUrl -SelectedMode $Mode -ExplicitUrl $TimestampUrl
$signToolPath = Find-SignTool
$trustedSigningInfo = Find-TrustedSigningTool

# 2. Check required cloud-HSM environment variables (never print raw values)
$requiredVars = if ($Mode -eq 'AzureTrustedSigning') {
    @(
        'AZURE_TRUSTED_SIGNING_ENDPOINT',
        'AZURE_TRUSTED_SIGNING_ACCOUNT',
        'AZURE_TRUSTED_SIGNING_CERT_PROFILE'
    )
} else {
    @(
        'LITECOWORK_SIGNTOOL_THUMBPRINT'
    )
}

$envChecks = @(Get-EnvPresence -VarNames $requiredVars)
$missingVars = @($envChecks | Where-Object { -not $_.IsSet } | ForEach-Object { $_.Name })

# 3. Dry-run mode: print exact plan, tool availability, and SHA-256 digests without mutating files
if ($DryRun) {
    Write-Output '=== LiteCowork Windows Signing Plan (DRY-RUN) ==='
    Write-Output "Mode           : $Mode"
    Write-Output 'FileDigest     : SHA256'
    Write-Output "TimestampUrl   : $resolvedTimestampUrl (RFC 3161, SHA256)"
    Write-Output "SignTool       : $(if ($null -ne $signToolPath) { "AVAILABLE ($signToolPath)" } else { 'NOT_FOUND' })"
    Write-Output "TrustedSigning : $(if ($trustedSigningInfo.Available) { "AVAILABLE ($($trustedSigningInfo.Detail))" } else { "NOT_FOUND ($($trustedSigningInfo.Detail))" })"
    Write-Output 'Environment    :'
    foreach ($entry in $envChecks) {
        Write-Output "  - $($entry.Name): [$($entry.State)]"
    }
    Write-Output "Targets ($($resolvedTargets.Count)):"
    foreach ($target in $resolvedTargets) {
        Write-Output "  - $($target.Path)"
        Write-Output "    SHA256: $($target.Sha256) ($($target.SizeBytes) bytes)"
        if ($Mode -eq 'AzureTrustedSigning') {
            Write-Output "    Plan  : Azure Trusted Signing (SHA256 + RFC 3161 TSA $resolvedTimestampUrl)"
        } else {
            Write-Output "    Plan  : signtool.exe sign /fd SHA256 /tr $resolvedTimestampUrl /td SHA256 /sha1 <LITECOWORK_SIGNTOOL_THUMBPRINT> `"$($target.Path)`""
        }
    }
    Write-Output 'Dry-run complete: no files were modified.'
    exit 0
}

# 4. Live signing mode: fail closed if required cloud-HSM env vars are missing
if ($missingVars.Count -gt 0) {
    [Console]::Error.WriteLine("error: missing required cloud-HSM signing environment variable(s) for mode '$Mode': $($missingVars -join ', ')")
    if ($Mode -eq 'AzureTrustedSigning') {
        [Console]::Error.WriteLine('hint : configure AZURE_TRUSTED_SIGNING_ENDPOINT, AZURE_TRUSTED_SIGNING_ACCOUNT, and AZURE_TRUSTED_SIGNING_CERT_PROFILE in the protected release environment (OIDC / DefaultAzureCredential). Self-signed certificates are forbidden (B-43).')
    } else {
        [Console]::Error.WriteLine('hint : configure LITECOWORK_SIGNTOOL_THUMBPRINT for a cloud-HSM KSP-backed certificate in the protected release environment. Self-signed certificates are forbidden (B-43).')
    }
    exit 1
}

# 5. Execute cloud-HSM signing (sign once per file, never fall back to self-signed certs)
if ($Mode -eq 'AzureTrustedSigning') {
    $endpoint = $env:AZURE_TRUSTED_SIGNING_ENDPOINT.Trim()
    $account = $env:AZURE_TRUSTED_SIGNING_ACCOUNT.Trim()
    $certProfile = $env:AZURE_TRUSTED_SIGNING_CERT_PROFILE.Trim()

    if ($trustedSigningInfo.Available -and $trustedSigningInfo.Backend -eq 'PowerShellModule') {
        Import-Module TrustedSigning -ErrorAction Stop
        $fileList = @($resolvedTargets | ForEach-Object { $_.Path })
        Invoke-TrustedSigning `
            -Endpoint $endpoint `
            -CodeSigningAccountName $account `
            -CertificateProfileName $certProfile `
            -TimestampRfc3161 $resolvedTimestampUrl `
            -TimestampDigest 'SHA256' `
            -FileDigest 'SHA256' `
            -Files $fileList
    } elseif ($trustedSigningInfo.Available -and $trustedSigningInfo.Backend -eq 'SignToolDlib') {
        if ($null -eq $signToolPath) {
            [Console]::Error.WriteLine('error: signtool.exe is required when using AZURE_TRUSTED_SIGNING_DLIB, but signtool.exe was not found in PATH or Windows Kits.')
            exit 1
        }
        $dlibPath = $trustedSigningInfo.Detail
        $metadataPath = Join-Path ([System.IO.Path]::GetTempPath()) ("litecowork-ts-meta-" + [Guid]::NewGuid().ToString('N') + '.json')
        try {
            $metadataJson = @{
                Endpoint               = $endpoint
                CodeSigningAccountName = $account
                CertificateProfileName = $certProfile
            } | ConvertTo-Json -Depth 2
            Set-Content -LiteralPath $metadataPath -Value $metadataJson -Encoding UTF8

            foreach ($target in $resolvedTargets) {
                & $signToolPath sign /v /fd SHA256 /tr $resolvedTimestampUrl /td SHA256 /dlib $dlibPath /dmdf $metadataPath $target.Path
                if ($LASTEXITCODE -ne 0) {
                    [Console]::Error.WriteLine("error: signtool Azure Trusted Signing failed for $($target.Path) with exit code $LASTEXITCODE")
                    exit 1
                }
            }
        } finally {
            if (Test-Path -LiteralPath $metadataPath) {
                Remove-Item -LiteralPath $metadataPath -Force -ErrorAction SilentlyContinue
            }
        }
    } else {
        [Console]::Error.WriteLine('error: Azure Trusted Signing tooling is not available on this host.')
        [Console]::Error.WriteLine('hint : install the TrustedSigning PowerShell module (Install-Module TrustedSigning) or provide signtool.exe with AZURE_TRUSTED_SIGNING_DLIB pointing to Azure.CodeSigning.Dlib.dll.')
        exit 1
    }
} else {
    # SignTool mode with cloud-HSM KSP-backed certificate thumbprint
    if ($null -eq $signToolPath) {
        [Console]::Error.WriteLine('error: signtool.exe was not found in PATH or Windows Kits.')
        exit 1
    }
    $thumbprint = $env:LITECOWORK_SIGNTOOL_THUMBPRINT.Trim()
    if ($thumbprint -notmatch '^[0-9a-fA-F]{40}$' -and $thumbprint -notmatch '^[0-9a-fA-F]{64}$') {
        [Console]::Error.WriteLine('error: LITECOWORK_SIGNTOOL_THUMBPRINT must be a valid 40-character (SHA-1) or 64-character (SHA-256) hexadecimal certificate thumbprint.')
        exit 1
    }

    foreach ($target in $resolvedTargets) {
        & $signToolPath sign /v /sha1 $thumbprint /fd SHA256 /tr $resolvedTimestampUrl /td SHA256 $target.Path
        if ($LASTEXITCODE -ne 0) {
            [Console]::Error.WriteLine("error: signtool failed for $($target.Path) with exit code $LASTEXITCODE")
            exit 1
        }
    }
}

Write-Output "signed $($resolvedTargets.Count) artifact(s) successfully using $Mode"
exit 0
