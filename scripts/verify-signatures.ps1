<#
.SYNOPSIS
    Verifies Authenticode signatures and SHA-256 checksums for LiteCowork Windows artifacts (019-T09, B-43).

.DESCRIPTION
    Verifies shipped Windows PE binaries and installers (LiteCowork.exe,
    litecoworkd-x86_64-pc-windows-msvc.exe, NSIS/MSI installers):
    - Computes SHA-256 digest for each target file and checks it against -ChecksumsFile when provided
      (fails closed on missing entry or digest mismatch).
    - Runs Get-AuthenticodeSignature and verifies Status -eq 'Valid', SHA-256 digest algorithm, and
      RFC 3161 timestamp presence.
    - Default behavior: fails closed (exit 1) if ANY file is unsigned (NotSigned) or invalid.
    - With -AllowUnsignedDev: explicitly classifies NotSigned files as UNSIGNED-DEV (B-43 item 1)
      and exits 0 ONLY when all checksums match and no file has a tampered, revoked, or invalid
      signature (still fails closed exit 1 on HashMismatch/NotTrusted/UnknownError/Invalid/Revoked).

.PARAMETER Files
    One or more target file paths to verify.

.PARAMETER Path
    Optional directory path to scan recursively for Windows PE/installer artifacts (*.exe, *.dll, *.msi)
    when -Files is not specified.

.PARAMETER ChecksumsFile
    Optional path to a SHA256SUMS file (`<64-hex-sha256>  <filename>` or `<64-hex-sha256> *<filename>`).

.PARAMETER AllowUnsignedDev
    Permit NotSigned local development artifacts, classifying them explicitly as UNSIGNED-DEV.
    Tampered or invalid signatures and checksum mismatches still fail closed (exit 1).

.PARAMETER Json
    Emit machine-readable JSON output.
#>
[CmdletBinding()]
param(
    [string[]]$Files = @(),

    [string]$Path = '',

    [string]$ChecksumsFile = '',

    [switch]$AllowUnsignedDev,

    [switch]$Json
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Parse-ChecksumsFile {
    param([string]$FilePath)

    if (-not (Test-Path -LiteralPath $FilePath -PathType Leaf)) {
        throw "Checksums file not found: $FilePath"
    }

    $entries = @{}
    $lineNumber = 0
    $rawLines = @(Get-Content -LiteralPath $FilePath -Encoding UTF8)
    foreach ($line in $rawLines) {
        $lineNumber++
        $trimmed = $line.Trim()
        if ([string]::IsNullOrWhiteSpace($trimmed) -or $trimmed.StartsWith('#')) {
            continue
        }
        if ($trimmed -match '^([0-9a-fA-F]{64})\s+\*?(.+)$') {
            $digest = $Matches[1].ToLowerInvariant()
            $name = $Matches[2].Trim()
            $entries[$name] = $digest
            $leaf = Split-Path -Leaf $name
            if (-not $entries.ContainsKey($leaf)) {
                $entries[$leaf] = $digest
            }
        } else {
            throw "Malformed line $lineNumber in checksums file '$FilePath'"
        }
    }

    if ($entries.Count -eq 0) {
        throw "Checksums file is empty: $FilePath"
    }
    return $entries
}

function Emit-Result {
    param(
        [bool]$OverallPassed,
        [array]$FileResults,
        [string[]]$Errors,
        [string]$ChecksumsPath,
        [bool]$AllowDev,
        [bool]$AsJson
    )

    $payload = [ordered]@{
        overall_status     = if ($OverallPassed) { 'PASS' } else { 'FAIL' }
        allow_unsigned_dev = $AllowDev
        checksums_file     = if ([string]::IsNullOrWhiteSpace($ChecksumsPath)) { $null } else { $ChecksumsPath }
        file_count         = $FileResults.Count
        files              = $FileResults
        errors             = $Errors
    }

    if ($AsJson) {
        $payload | ConvertTo-Json -Depth 6 | Write-Output
    } else {
        Write-Output "=== LiteCowork Windows Signature Verification ($($payload.overall_status)) ==="
        foreach ($r in $FileResults) {
            $line = "[$($r.classification)] $($r.name) | sig=$($r.signature_status) | sha256=$($r.sha256) | checksum=$($r.checksum_status)"
            if ($r.timestamp_present) {
                $line += ' | rfc3161=YES'
            } else {
                $line += ' | rfc3161=NO'
            }
            Write-Output $line
            if (-not $r.passed -and -not [string]::IsNullOrWhiteSpace($r.reason)) {
                Write-Output "  reason: $($r.reason)"
            }
        }
        foreach ($err in $Errors) {
            [Console]::Error.WriteLine("error: $err")
        }
    }
}

# 1. Resolve target files from -Files or -Path
$targetPaths = @()
if ($null -ne $Files -and $Files.Count -gt 0) {
    $targetPaths = @($Files)
} elseif (-not [string]::IsNullOrWhiteSpace($Path)) {
    if (-not (Test-Path -LiteralPath $Path)) {
        Emit-Result -OverallPassed $false -FileResults @() -Errors @("Target path not found: $Path") -ChecksumsPath $ChecksumsFile -AllowDev ([bool]$AllowUnsignedDev) -AsJson ([bool]$Json)
        exit 1
    }
    if (Test-Path -LiteralPath $Path -PathType Leaf) {
        $targetPaths = @($Path)
    } else {
        $targetPaths = @(
            Get-ChildItem -LiteralPath $Path -Recurse -File -Include '*.exe', '*.dll', '*.msi' |
                Sort-Object -Property FullName |
                ForEach-Object { $_.FullName }
        )
    }
}

if ($targetPaths.Count -eq 0) {
    Emit-Result -OverallPassed $false -FileResults @() -Errors @('No target files provided. Specify -Files <path[]> or -Path <install-dir>.') -ChecksumsPath $ChecksumsFile -AllowDev ([bool]$AllowUnsignedDev) -AsJson ([bool]$Json)
    exit 1
}

# 2. Load checksums file if provided
$checksumMap = $null
$topErrors = @()
if (-not [string]::IsNullOrWhiteSpace($ChecksumsFile)) {
    try {
        $checksumMap = Parse-ChecksumsFile -FilePath $ChecksumsFile
    } catch {
        $topErrors += $_.Exception.Message
        Emit-Result -OverallPassed $false -FileResults @() -Errors $topErrors -ChecksumsPath $ChecksumsFile -AllowDev ([bool]$AllowUnsignedDev) -AsJson ([bool]$Json)
        exit 1
    }
}

# 3. Verify each file (SHA-256 + Authenticode + RFC 3161 timestamp)
$fileResults = @()
$allPassed = $true

foreach ($rawFile in $targetPaths) {
    if ([string]::IsNullOrWhiteSpace($rawFile) -or -not (Test-Path -LiteralPath $rawFile -PathType Leaf)) {
        $allPassed = $false
        $msg = "Target file not found: $rawFile"
        $topErrors += $msg
        $fileResults += [ordered]@{
            file              = $rawFile
            name              = if ([string]::IsNullOrWhiteSpace($rawFile)) { '' } else { Split-Path -Leaf $rawFile }
            sha256            = $null
            checksum_status   = 'NOT_EVALUATED'
            expected_sha256   = $null
            signature_status  = 'MissingFile'
            classification    = 'MISSING-FILE'
            digest_algorithm  = $null
            timestamp_present = $false
            signer_thumbprint = $null
            status_message    = $msg
            reason            = $msg
            passed            = $false
        }
        continue
    }

    $fullPath = (Resolve-Path -LiteralPath $rawFile).ProviderPath
    $leafName = Split-Path -Leaf $fullPath
    $actualSha256 = (Get-FileHash -LiteralPath $fullPath -Algorithm SHA256).Hash.ToLowerInvariant()

    # Checksum check
    $checksumStatus = 'SKIPPED'
    $expectedSha256 = $null
    $checksumOk = $true
    $failureReasons = @()

    if ($null -ne $checksumMap) {
        if ($checksumMap.ContainsKey($fullPath)) {
            $expectedSha256 = $checksumMap[$fullPath]
        } elseif ($checksumMap.ContainsKey($rawFile)) {
            $expectedSha256 = $checksumMap[$rawFile]
        } elseif ($checksumMap.ContainsKey($leafName)) {
            $expectedSha256 = $checksumMap[$leafName]
        }

        if ($null -eq $expectedSha256) {
            $checksumStatus = 'MISSING_ENTRY'
            $checksumOk = $false
            $failureReasons += "No SHA256SUMS entry found for '$leafName'"
        } elseif ($actualSha256 -ne $expectedSha256) {
            $checksumStatus = 'MISMATCH'
            $checksumOk = $false
            $failureReasons += "SHA-256 mismatch (expected $expectedSha256, got $actualSha256)"
        } else {
            $checksumStatus = 'MATCH'
        }
    }

    # Authenticode signature check
    $sig = Get-AuthenticodeSignature -LiteralPath $fullPath
    $sigStatus = $sig.Status.ToString()
    $sigMessage = $sig.StatusMessage
    $digestAlg = $null
    $signerThumbprint = $null
    if ($null -ne $sig.SignerCertificate) {
        $signerThumbprint = $sig.SignerCertificate.Thumbprint
        if ($null -ne $sig.SignerCertificate.SignatureAlgorithm) {
            $digestAlg = $sig.SignerCertificate.SignatureAlgorithm.FriendlyName
        }
    }
    $timestampPresent = ($null -ne $sig.TimeStamperCertificate)

    $classification = 'SIGNATURE-INVALID'
    $sigOk = $false

    if ($sigStatus -eq 'Valid') {
        $isSha256 = ($null -ne $digestAlg) -and ($digestAlg -match 'sha256')
        if (-not $isSha256) {
            $classification = 'SIGNATURE-INVALID'
            $failureReasons += "Signature digest algorithm '$digestAlg' is not SHA-256"
        } elseif (-not $timestampPresent) {
            $classification = 'SIGNATURE-INVALID'
            $failureReasons += 'Valid signature is missing an RFC 3161 timestamp'
        } else {
            $classification = 'SIGNED-VALID'
            $sigOk = $true
        }
    } elseif ($sigStatus -eq 'NotSigned') {
        if ($AllowUnsignedDev) {
            $classification = 'UNSIGNED-DEV'
            $sigOk = $true
        } else {
            $classification = 'UNSIGNED-FAIL'
            $failureReasons += 'File is not Authenticode-signed (pass -AllowUnsignedDev only for local dev builds)'
        }
    } else {
        # HashMismatch, NotTrusted, UnknownError, Incompatible, etc. ALWAYS fail closed even with -AllowUnsignedDev
        $classification = 'SIGNATURE-INVALID'
        $failureReasons += "Authenticode signature status is '$sigStatus': $sigMessage"
    }

    $filePassed = ($checksumOk -and $sigOk)
    if (-not $filePassed) {
        $allPassed = $false
    }

    $fileResults += [ordered]@{
        file              = $fullPath
        name              = $leafName
        sha256            = $actualSha256
        checksum_status   = $checksumStatus
        expected_sha256   = $expectedSha256
        signature_status  = $sigStatus
        classification    = $classification
        digest_algorithm  = $digestAlg
        timestamp_present = $timestampPresent
        signer_thumbprint = $signerThumbprint
        status_message    = $sigMessage
        reason            = ($failureReasons -join '; ')
        passed            = $filePassed
    }
}

Emit-Result -OverallPassed $allPassed -FileResults $fileResults -Errors $topErrors -ChecksumsPath $ChecksumsFile -AllowDev ([bool]$AllowUnsignedDev) -AsJson ([bool]$Json)

if ($allPassed) {
    exit 0
}
exit 1
