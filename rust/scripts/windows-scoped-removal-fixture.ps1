# Dosya Yolu: REPO_ROOT/rust/scripts/windows-scoped-removal-fixture.ps1
# Amac: Gercek CMS imzali iki bundle ile kanonik CLI removal recovery testi
# Modul - PowerShell Acceptance Script
# Version: 0.1.0
# Aciklama: Sadece izole Known Folders test fixture'i icin gecici sertifika kullanir
# Bagimli Oldugu Katman: QA | Tool

param(
    [Parameter(Mandatory = $true)][string]$InstallerPath,
    [Parameter(Mandatory = $true)][string]$FixtureRoot,
    [Parameter(Mandatory = $true)][string]$ShortcutName
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$InstallerPath = (Resolve-Path -LiteralPath $InstallerPath).ProviderPath
$FixtureRoot = (Resolve-Path -LiteralPath $FixtureRoot).ProviderPath
$packageId = 'qa.shortcut-acceptance'
$target = Join-Path $FixtureRoot 'target'
$receiptFolder = Join-Path $FixtureRoot 'receipts'
$trustPath = Join-Path $FixtureRoot 'scoped-trust.yaml'
$utf8 = [Text.UTF8Encoding]::new($false)
$certificate = $null

function Invoke-ScopedCli {
    param([string[]]$Arguments, [string]$ExpectedFailure)
    $output = (& $InstallerPath @Arguments 2>&1 | Out-String)
    $exitCode = $LASTEXITCODE
    Write-Host $output
    if ($ExpectedFailure) {
        if ($exitCode -eq 0 -or !$output.Contains($ExpectedFailure)) {
            throw "Expected rejection did not occur: $ExpectedFailure"
        }
    }
    elseif ($exitCode -ne 0) {
        throw "Scoped CLI failed: $exitCode"
    }
    return $output
}

function New-ScopedBundle {
    param([string]$Version, [string]$Archive)
    $manifest = Join-Path $FixtureRoot "scoped-$Version.yaml"
    $signature = Join-Path $FixtureRoot "scoped-$Version.p7s"
    $bundle = Join-Path $FixtureRoot "scoped-$Version.tzsetup"
    Invoke-ScopedCli -Arguments @(
        'describe-package', '--package-id', $packageId, '--version', $Version,
        '--channel', 'stable', '--package', $Archive,
        '--uri', "https://example.invalid/$Version.tzpkg", '--target', $target,
        '--output', $manifest
    ) | Out-Null
    $integration = @"
  windows:
    shortcuts:
      - id: desktop
        name: '$ShortcutName'
        location: desktop
        executable: App.exe
      - id: programs
        name: '$ShortcutName'
        location: start_menu
        executable: App.exe
"@
    $draft = [IO.File]::ReadAllText($manifest)
    $signedText = $draft.Replace("rollback:", "$integration`nrollback:")
    if ($signedText -eq $draft) { throw 'Manifest integration insertion failed.' }
    [IO.File]::WriteAllText($manifest, $signedText, $utf8)
    $content = [System.Security.Cryptography.Pkcs.ContentInfo]::new([IO.File]::ReadAllBytes($manifest))
    $cms = [System.Security.Cryptography.Pkcs.SignedCms]::new($content, $true)
    $signer = [System.Security.Cryptography.Pkcs.CmsSigner]::new($certificate)
    $signer.IncludeOption = [System.Security.Cryptography.X509Certificates.X509IncludeOption]::EndCertOnly
    $signer.DigestAlgorithm = [System.Security.Cryptography.Oid]::new('2.16.840.1.101.3.4.2.1')
    $cms.ComputeSignature($signer)
    [IO.File]::WriteAllBytes($signature, $cms.Encode())
    Invoke-ScopedCli -Arguments @(
        'build-setup-bundle', '--package-id', $packageId, '--manifest', $manifest,
        '--signature', $signature, '--trust-store', $trustPath, '--package', $Archive,
        '--output', $bundle
    ) | Out-Null
    return $bundle
}

try {
    Add-Type -AssemblyName System.Security.Cryptography.Pkcs
    # A unique signer is never installed into a trusted root store.
    $subject = 'CN=Turkuaz Scoped Removal QA ' + [Guid]::NewGuid().ToString('N')
    $certificate = New-SelfSignedCertificate -Subject $subject -CertStoreLocation 'Cert:\CurrentUser\My' -Type CodeSigningCert -KeyAlgorithm RSA -KeyLength 2048 -HashAlgorithm SHA256 -NotAfter (Get-Date).AddDays(1)
    $pin = [Convert]::ToHexString([System.Security.Cryptography.SHA256]::HashData($certificate.RawData)).ToLowerInvariant()
    $trust = @"
schema_version: 1
packages:
  - id: $packageId
    publisher_subject: "$subject"
    certificate_sha256: "$pin"
"@
    [IO.File]::WriteAllText($trustPath, $trust, $utf8)
    $previous = New-ScopedBundle -Version '1.0.0' -Archive (Join-Path $FixtureRoot 'app.tzpkg')
    $current = New-ScopedBundle -Version '1.1.0' -Archive (Join-Path $FixtureRoot 'next.tzpkg')
    $common = @(
        '--package-id', $packageId, '--target', $target, '--data-root', $FixtureRoot,
        '--current-bundle', $current, '--previous-bundle', $previous,
        '--current-trust-store', $trustPath, '--previous-trust-store', $trustPath,
        '--receipt-folder', $receiptFolder
    )
    $journal = Join-Path (Join-Path $FixtureRoot 'journal') "$packageId.json"
    $preview = Invoke-ScopedCli -Arguments (@('uninstall', '--preview-scoped', 'YES') + $common)
    if (!$preview.Contains('Scoped removal preview: current=1.1.0 previous=1.0.0 shortcuts=2') -or (Test-Path -LiteralPath $journal)) {
        throw 'Signed preview did not preserve the unreserved fixture.'
    }
    $reserved = Invoke-ScopedCli -Arguments (@('uninstall', '--reserve-scoped', 'YES', '--confirm-uninstall', 'YES') + $common)
    $match = [regex]::Match($reserved, 'Scoped removal reserved: operation=([0-9a-f-]{36})')
    if (!$match.Success -or !(Test-Path -LiteralPath $journal -PathType Leaf)) {
        throw 'Signed reservation did not create a recoverable operation.'
    }
    $operation = $match.Groups[1].Value
    $resume = @('recover', '--resume-scoped', 'YES', '--operation-id', $operation) + $common
    $first = Invoke-ScopedCli -Arguments $resume
    if (!$first.Contains("Scoped removal checkpoint: operation=$operation; steps=1/6") -or !(Test-Path -LiteralPath $journal -PathType Leaf)) {
        throw 'Single-checkpoint invocation did not preserve its durable checkpoint.'
    }
    $before = [IO.File]::ReadAllBytes($journal)
    Invoke-ScopedCli -Arguments (@('recover', '--resume-scoped', 'YES', '--operation-id', '00000000-0000-0000-0000-000000000001', '--complete-scoped', 'YES') + $common) -ExpectedFailure 'Reserved scoped removal identity mismatch' | Out-Null
    if ([Convert]::ToBase64String($before) -cne [Convert]::ToBase64String([IO.File]::ReadAllBytes($journal))) {
        throw 'Wrong operation ID modified the journal.'
    }
    # A new CLI process must resume from the persisted checkpoint.
    $finished = Invoke-ScopedCli -Arguments ($resume + @('--complete-scoped', 'YES'))
    if (!$finished.Contains("Scoped removal complete: operation=$operation") -or (Test-Path -LiteralPath $journal)) {
        throw 'Signed completion did not retire the exact operation.'
    }
    Invoke-ScopedCli -Arguments ($resume + @('--complete-scoped', 'YES')) -ExpectedFailure 'Reserved scoped removal journal is missing' | Out-Null
}
finally {
    if ($null -ne $certificate) {
        Remove-Item -LiteralPath "Cert:\CurrentUser\My\$($certificate.Thumbprint)" -DeleteKey -ErrorAction Stop
    }
}
