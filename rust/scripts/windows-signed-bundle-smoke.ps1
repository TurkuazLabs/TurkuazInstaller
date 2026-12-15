# Dosya Yolu: REPO_ROOT/rust/scripts/windows-signed-bundle-smoke.ps1
# Amac: Windows CI'da detached CMS imzali offline bundle lifecycle'ini calistirmak
# Modul - PowerShell Acceptance Script
# Version: 0.3.21
# Aciklama: Imzali lifecycle ve tek Rust TurkuazSetup EXE'yi test eder, opsiyonel QA ornegi
# Bagimli Oldugu Katman: QA | Tool
param(
    [Parameter(Mandatory = $true)]
    [ValidateNotNullOrEmpty()]
    [string]$InstallerPath,
    [Parameter(Mandatory = $true)]
    [ValidateNotNullOrEmpty()]
    [string]$GuiStubPath,
    [Parameter(Mandatory = $false)]
    [ValidateNotNullOrEmpty()]
    [string]$RetainDistributionPath
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$script:InstallerPath = (Resolve-Path -LiteralPath $InstallerPath -ErrorAction Stop).ProviderPath
$script:GuiStubPath = (Resolve-Path -LiteralPath $GuiStubPath -ErrorAction Stop).ProviderPath
$script:PackageId = 'ci.smoke'
$script:TargetPath = Join-Path $env:RUNNER_TEMP ('turkuaz-ci-target-' + [Guid]::NewGuid().ToString('N'))
$script:DataRoot = Join-Path $env:RUNNER_TEMP ('turkuaz-ci-data-' + [Guid]::NewGuid().ToString('N'))
$script:WorkDirectory = Join-Path $env:RUNNER_TEMP ('turkuaz-signed-bundle-smoke-' + [Guid]::NewGuid().ToString('N'))
$script:TestCertificate = $null
$script:SignToolPath = $null
$script:FixtureExecutable = Join-Path $script:WorkDirectory 'smoke-app.exe'

function Invoke-ExternalProcess {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Step,
        [Parameter(Mandatory = $true)]
        [string]$FilePath,
        [Parameter(Mandatory = $true)]
        [string[]]$Arguments,
        [int]$TimeoutSeconds = 300
    )

    Write-Host "==> $Step (timeout: $TimeoutSeconds seconds)"
    $startInfo = [System.Diagnostics.ProcessStartInfo]::new()
    $startInfo.FileName = $FilePath
    $startInfo.UseShellExecute = $false
    $startInfo.CreateNoWindow = $true
    $startInfo.RedirectStandardOutput = $true
    $startInfo.RedirectStandardError = $true
    foreach ($argument in $Arguments) {
        [void]$startInfo.ArgumentList.Add($argument)
    }

    $process = [System.Diagnostics.Process]::new()
    $process.StartInfo = $startInfo
    $timer = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        if (!$process.Start()) {
            throw "Could not start external process '$Step'."
        }
        $stdoutTask = $process.StandardOutput.ReadToEndAsync()
        $stderrTask = $process.StandardError.ReadToEndAsync()
        if (!$process.WaitForExit($TimeoutSeconds * 1000)) {
            try {
                $process.Kill($true)
            }
            catch {
            }
            $null = $process.WaitForExit(15000)
            throw "External process '$Step' timed out after $TimeoutSeconds seconds."
        }
        $process.WaitForExit()
        $stdout = $stdoutTask.GetAwaiter().GetResult()
        $stderr = $stderrTask.GetAwaiter().GetResult()
        foreach ($line in ($stdout -split "\r?\n")) {
            if ($line) {
                Write-Host "    $line"
            }
        }
        foreach ($line in ($stderr -split "\r?\n")) {
            if ($line) {
                Write-Host "    [stderr] $line"
            }
        }
        $durationSeconds = $timer.Elapsed.TotalSeconds
        Write-Host ("    Finished in {0:N1}s." -f $durationSeconds)
        return [PSCustomObject]@{
            ExitCode = $process.ExitCode
            Output = ($stdout + [Environment]::NewLine + $stderr).Trim()
        }
    }
    finally {
        $process.Dispose()
    }
}

function Invoke-Installer {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Step,
        [Parameter(Mandatory = $true)]
        [string[]]$Arguments
    )

    $result = Invoke-ExternalProcess -Step $Step -FilePath $script:InstallerPath -Arguments $Arguments
    if ($result.ExitCode -ne 0) {
        throw "Installer command '$Step' exited with code $($result.ExitCode)."
    }
    return $result.Output
}

function Invoke-InstallerExpectFailure {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Step,
        [Parameter(Mandatory = $true)]
        [string[]]$Arguments
    )

    $result = Invoke-ExternalProcess -Step "$Step (expected rejection)" -FilePath $script:InstallerPath -Arguments $Arguments
    if ($result.ExitCode -eq 0) {
        throw "Installer unexpectedly accepted '$Step'."
    }
    return $result.Output
}

# @dev-id TI-SIGNED-JOURNAL-FAULT-001
# Compare active deployment, state and unmanaged files byte-for-byte.
function Get-ManagedStateFingerprint {
    $records = @(
        foreach ($root in @($script:TargetPath, (Join-Path $script:DataRoot 'state'))) {
            if (Test-Path -LiteralPath $root -PathType Container) {
                foreach ($file in (Get-ChildItem -LiteralPath $root -Recurse -Force -File)) {
                    $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash
                    "$($file.FullName)|$($file.Length)|$hash"
                }
            }
        }
    )
    return (($records | Sort-Object -CaseSensitive) -join "`n")
}

function Assert-JournalStorageRejection {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string[]]$Arguments
    )

    # Isolated CI data root only. A regular file at journal/ deterministically
    # simulates unavailable journal storage without changing ACLs or filling a disk.
    New-Item -ItemType Directory -Path $script:DataRoot -Force | Out-Null
    $journal = Join-Path $script:DataRoot 'journal'
    $backup = Join-Path $script:DataRoot ('journal-ci-backup-' + [Guid]::NewGuid().ToString('N'))
    $hadJournal = Test-Path -LiteralPath $journal -PathType Container
    if ((Test-Path -LiteralPath $journal) -and !$hadJournal) {
        throw 'Unexpected preexisting journal storage obstruction.'
    }
    if ($hadJournal) {
        Move-Item -LiteralPath $journal -Destination $backup
    }
    $marker = 'turkuaz-ci-journal-storage-obstruction'
    try {
        [IO.File]::WriteAllText($journal, $marker)
        $before = Get-ManagedStateFingerprint
        $failure = Invoke-InstallerExpectFailure -Step "journal storage unavailable: $Label" -Arguments $Arguments
        if ($failure -notmatch '(?i)journal') {
            throw "Expected a journal-related failure for $Label."
        }
        if (!(Test-Path -LiteralPath $journal -PathType Leaf) -or
            [IO.File]::ReadAllText($journal) -cne $marker) {
            throw "Journal obstruction was modified during $Label."
        }
        $after = Get-ManagedStateFingerprint
        if ($before -cne $after) {
            throw "Managed deployment, installed state or user files changed during rejected $Label."
        }
        Write-Host "PASS: journal storage failure rejected $Label; existing files unchanged."
    }
    finally {
        if (Test-Path -LiteralPath $journal -PathType Leaf) {
            Remove-Item -LiteralPath $journal -Force
        }
        if ($hadJournal -and !(Test-Path -LiteralPath $journal)) {
            Move-Item -LiteralPath $backup -Destination $journal
        }
    }
}

# @dev-id TI-SIGNED-RECOVERY-FAULT-001
# Synthesize only documented interruption boundaries using disposable CI files.
function Write-RecoveryJournal {
    param(
        [Parameter(Mandatory = $true)][int]$Operation,
        [Parameter(Mandatory = $true)][int]$Phase,
        [AllowNull()][string]$Version
    )
    $root = Join-Path $script:DataRoot 'journal'
    New-Item -ItemType Directory -Path $root -Force | Out-Null
    $now = [DateTimeOffset]::UtcNow.ToString('o')
    $entry = [ordered]@{
        OperationId = [Guid]::NewGuid().ToString()
        PackageId = $script:PackageId
        Operation = $Operation
        Version = $Version
        TargetPath = $script:TargetPath
        Phase = $Phase
        StartedAtUtc = $now
        UpdatedAtUtc = $now
        Failure = $null
        PendingPrerequisiteId = $null
    }
    $path = Join-Path $root ($script:PackageId + '.json')
    [IO.File]::WriteAllText($path, ($entry | ConvertTo-Json), [Text.UTF8Encoding]::new($false))
}

function Invoke-RecoveryCheck {
    param([Parameter(Mandatory = $true)][string]$Label)
    Invoke-Installer -Step $Label -Arguments @(
        'recover', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot
    ) | Out-Null
}

function Assert-RecoveryRejection {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string]$Expected
    )
    $before = Get-ManagedStateFingerprint
    $journal = Join-Path (Join-Path $script:DataRoot 'journal') ($script:PackageId + '.json')
    $journalBefore = if (Test-Path -LiteralPath $journal -PathType Leaf) {
        (Get-FileHash -LiteralPath $journal -Algorithm SHA256).Hash
    } else { 'absent' }
    $failure = Invoke-InstallerExpectFailure -Step $Label -Arguments @(
        'recover', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot
    )
    if (!$failure.Contains($Expected)) {
        throw "Unexpected recovery diagnostic for $Label."
    }
    $journalAfter = if (Test-Path -LiteralPath $journal -PathType Leaf) {
        (Get-FileHash -LiteralPath $journal -Algorithm SHA256).Hash
    } else { 'absent' }
    if ($before -cne (Get-ManagedStateFingerprint) -or $journalBefore -cne $journalAfter) {
        throw "Rejected recovery changed files or journal for $Label."
    }
}

# @dev-id TI-SIGNED-STATE-FAULT-001
# Permit reads while preventing replacement/deletion of the existing state file.
function Assert-StateWriteCompensation {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][string[]]$Arguments
    )
    $statePath = Join-Path (Join-Path $script:DataRoot 'state') ($script:PackageId + '.json')
    $activePath = Join-Path (Join-Path (Join-Path $script:TargetPath '.turkuaz-installer') $script:PackageId) 'active.json'
    $stateHash = (Get-FileHash -LiteralPath $statePath -Algorithm SHA256).Hash
    $activeBefore = Get-Content -LiteralPath $activePath -Raw | ConvertFrom-Json
    $activeHash = (Get-FileHash -LiteralPath $activePath -Algorithm SHA256).Hash
    $handle = [IO.File]::Open($statePath, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        $failure = Invoke-InstallerExpectFailure -Step "state write failure: $Label" -Arguments $Arguments
        if (!$failure.Contains('Install state I/O failed') -or $failure.Contains('activation rollback also failed')) {
            throw "Expected compensated state write failure for $Label."
        }
    }
    finally {
        $handle.Dispose()
    }
    if ((Get-FileHash -LiteralPath $statePath -Algorithm SHA256).Hash -cne $stateHash -or
        (Get-FileHash -LiteralPath $activePath -Algorithm SHA256).Hash -cne $activeHash) {
        throw "State compensation changed the prior state or active history for $Label."
    }
    $journalPath = Join-Path (Join-Path $script:DataRoot 'journal') ($script:PackageId + '.json')
    $journal = Get-Content -LiteralPath $journalPath -Raw | ConvertFrom-Json
    if ($journal.Phase -ne 10 -or !$journal.Failure.Contains('Install state I/O failed')) {
        throw "State failure did not leave a Failed recovery record for $Label."
    }
    Invoke-RecoveryCheck -Label "recover compensated $Label"
    if (Test-Path -LiteralPath $journalPath) { throw "Recovery left a pending journal for $Label." }
    $verified = Invoke-Installer -Step "verify compensated $Label" -Arguments @(
        'verify', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot
    )
    if (!$verified.Contains("version=$($activeBefore.version)")) {
        throw "Compensated $Label selected the wrong active version."
    }
    $sentinel = Join-Path $script:TargetPath 'keep-me.txt'
    if ([IO.File]::ReadAllText($sentinel) -cne 'unmanaged') {
        throw "Compensated $Label changed the unmanaged sentinel."
    }
}

function Invoke-AppLaunchCheck {
    param([Parameter(Mandatory = $true)][string]$Label)

    $markerPath = Join-Path $script:WorkDirectory ('launch-' + [Guid]::NewGuid().ToString('N') + '.txt')
    try {
        $env:TURKUAZ_CI_SMOKE_MARKER = $markerPath
        Invoke-Installer -Step "launch $Label" -Arguments @(
            'launch', '--package-id', $script:PackageId,
            '--target', $script:TargetPath, '--data-root', $script:DataRoot
        ) | Out-Null

        for ($attempt = 0; $attempt -lt 100 -and !(Test-Path -LiteralPath $markerPath -PathType Leaf); $attempt++) {
            Start-Sleep -Milliseconds 100
        }
        if (!(Test-Path -LiteralPath $markerPath -PathType Leaf)) {
            throw "The launched application did not create its marker for $Label."
        }
        $marker = [IO.File]::ReadAllText($markerPath)
        if ($marker -ne 'launched') {
            throw "The launched application wrote an unexpected marker for $Label."
        }
        Write-Host '    Application launch marker verified.'
    }
    finally {
        Remove-Item Env:TURKUAZ_CI_SMOKE_MARKER -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $markerPath -Force -ErrorAction SilentlyContinue
    }
}

function New-SignedBundle {
    param([Parameter(Mandatory = $true)][string]$Version)

    $sourceDirectory = Join-Path $script:WorkDirectory ('source-' + $Version)
    New-Item -ItemType Directory -Path $sourceDirectory -Force | Out-Null
    Copy-Item -LiteralPath $script:FixtureExecutable -Destination (Join-Path $sourceDirectory 'smoke-app.exe')
    [IO.File]::WriteAllText(
        (Join-Path $sourceDirectory 'release.txt'),
        ('v{0}{1}' -f $Version, [Environment]::NewLine),
        [Text.UTF8Encoding]::new($false)
    )

    $packagePath = Join-Path $script:WorkDirectory ('package-' + $Version + '.tzpkg')
    $manifestPath = Join-Path $script:WorkDirectory ('manifest-' + $Version + '.yaml')
    $signaturePath = Join-Path $script:WorkDirectory ('manifest-' + $Version + '.p7s')
    $bundlePath = Join-Path $script:WorkDirectory ('bundle-' + $Version + '.tzsetup')
    $artifactUri = ([Uri]::new([IO.Path]::GetFullPath($packagePath))).AbsoluteUri

    Invoke-Installer -Step "build package $Version" -Arguments @(
        'build-package', '--package-id', $script:PackageId,
        '--version', $Version, '--source', $sourceDirectory,
        '--output', $packagePath, '--executable', 'smoke-app.exe'
    ) | Out-Null

    Invoke-Installer -Step "describe package $Version" -Arguments @(
        'describe-package', '--package-id', $script:PackageId,
        '--version', $Version, '--channel', 'stable', '--package', $packagePath,
        '--uri', $artifactUri, '--target', $script:TargetPath, '--output', $manifestPath
    ) | Out-Null

    $manifestText = [IO.File]::ReadAllText($manifestPath)
    $rollbackManifest = [regex]::Replace($manifestText, '(?m)^  supported: false$', '  supported: true')
    if ($rollbackManifest -eq $manifestText) {
        throw "Could not enable the signed rollback policy for $Version."
    }
    [IO.File]::WriteAllText($manifestPath, $rollbackManifest, [Text.UTF8Encoding]::new($false))

    Write-Host "==> CMS-sign release manifest $Version"
    $contentInfo = [System.Security.Cryptography.Pkcs.ContentInfo]::new(
        [IO.File]::ReadAllBytes($manifestPath)
    )
    $signedCms = [System.Security.Cryptography.Pkcs.SignedCms]::new($contentInfo, $true)
    $cmsSigner = [System.Security.Cryptography.Pkcs.CmsSigner]::new($script:TestCertificate)
    $cmsSigner.IncludeOption = [System.Security.Cryptography.X509Certificates.X509IncludeOption]::EndCertOnly
    $cmsSigner.DigestAlgorithm = [System.Security.Cryptography.Oid]::new('2.16.840.1.101.3.4.2.1')
    $signedCms.ComputeSignature($cmsSigner)
    [IO.File]::WriteAllBytes($signaturePath, $signedCms.Encode())
    Write-Host "    CMS signature written for $Version."

    Invoke-Installer -Step "build signed offline bundle $Version" -Arguments @(
        'build-setup-bundle', '--package-id', $script:PackageId,
        '--manifest', $manifestPath, '--signature', $signaturePath,
        '--trust-store', $script:TrustStorePath, '--package', $packagePath,
        '--output', $bundlePath
    ) | Out-Null

    return [PSCustomObject]@{
        Version = $Version
        Package = $packagePath
        Manifest = $manifestPath
        Signature = $signaturePath
        Bundle = $bundlePath
    }
}

function Invoke-AuthenticodeSignCheck {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Label,
        [Parameter(Mandatory = $true)]
        [string]$SetupPath
    )

    $signResult = Invoke-ExternalProcess -Step "sign $Label with the ephemeral CI certificate" -FilePath $script:SignToolPath -Arguments @(
        'sign', '/fd', 'SHA256', '/sha1', $script:TestCertificate.Thumbprint, '/s', 'My', $SetupPath
    )
    if ($signResult.ExitCode -ne 0) {
        throw "signtool sign failed for $Label with exit code $($signResult.ExitCode)."
    }

    Write-Host "==> inspect Authenticode signature for $Label without trusting the test signer"
    $signature = Get-AuthenticodeSignature -LiteralPath $SetupPath
    $status = [string]$signature.Status
    $statusMessage = [string]$signature.StatusMessage
    $untrustedRootOnly = $statusMessage -match 'A certificate chain processed,\s*but terminated in a root certificate which is not trusted by the trust provider\.'
    if ($status -notin @('Valid', 'NotTrusted') -and
        !($status -eq 'UnknownError' -and $untrustedRootOnly)) {
        throw "The $Label Authenticode signature is invalid: status=$status message=$statusMessage"
    }
    if (!$signature.SignerCertificate -or
        $signature.SignerCertificate.Thumbprint -ne $script:TestCertificate.Thumbprint) {
        throw "The $Label Authenticode signer does not match the ephemeral CI certificate."
    }
    Write-Host "    Authenticode digest and signer identity verified for $Label; status=$status."
}

function Invoke-SignedSetupInstall {
    param([Parameter(Mandatory = $true)][string]$SetupPath)

    $arguments = @(
        'install-self', '--package-id', $script:PackageId,
        '--trust-store', $script:TrustStorePath,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--operation', 'install'
    )
    $result = Invoke-ExternalProcess -Step 'install from signed self-extracting setup' -FilePath $SetupPath -Arguments $arguments
    if ($result.ExitCode -ne 0) {
        throw "Signed self-extracting setup exited with code $($result.ExitCode)."
    }
}

try {
    if ([string]::IsNullOrWhiteSpace($env:RUNNER_TEMP)) {
        throw 'RUNNER_TEMP is required for this CI smoke test.'
    }
    New-Item -ItemType Directory -Path $script:WorkDirectory -Force | Out-Null
    Write-Host "Using temporary smoke directory: $script:WorkDirectory"

    Write-Host '==> load certificate and CMS assemblies'
    Add-Type -AssemblyName System.Security
    Add-Type -AssemblyName System.Security.Cryptography.Pkcs

    Write-Host '==> create ephemeral test certificate'
    $script:TestCertificate = New-SelfSignedCertificate -Subject 'CN=TurkuazInstaller CI Smoke,O=TurkuazLabs,C=US' -CertStoreLocation 'Cert:\CurrentUser\My' -Type CodeSigningCert -KeyAlgorithm RSA -KeyLength 2048 -HashAlgorithm SHA256 -NotAfter (Get-Date).AddDays(30)

    Write-Host '    Ephemeral test certificate created.'
    Write-Host '==> keep the ephemeral signer out of trusted stores'

    $programFilesX86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
    $sdkBin = Join-Path $programFilesX86 'Windows Kits\10\bin'
    Write-Host '==> locate Windows SDK x64 signtool.exe'
    if (!(Test-Path -LiteralPath $sdkBin -PathType Container)) {
        throw "Windows SDK bin directory was not found: $sdkBin"
    }
    $sdkVersions = Get-ChildItem -LiteralPath $sdkBin -Directory | Sort-Object Name -Descending
    foreach ($sdkVersion in $sdkVersions) {
        $candidate = Join-Path $sdkVersion.FullName 'x64\signtool.exe'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $script:SignToolPath = $candidate
            break
        }
    }
    if (!$script:SignToolPath) {
        throw 'Windows SDK x64 signtool.exe was not found in a versioned SDK directory.'
    }

    Write-Host '==> prepare deterministic trust policy for the fixed CI signer subject'
    $subject = 'CN=TurkuazInstaller CI Smoke, O=TurkuazLabs, C=US'
    $hasher= [System.Security.Cryptography.SHA256]::Create()
    try {
        $certificatePin = [BitConverter]::ToString($hasher.ComputeHash($script:TestCertificate.RawData)).Replace('-', '').ToLowerInvariant()
    }
    finally {
        $hasher.Dispose()
    }

    $script:TrustStorePath = Join-Path $script:WorkDirectory 'manifest-trust.yaml'
    $trustYaml = @"
schema_version: 1
packages:
  - id: $script:PackageId
    publisher_subject: "$subject"
    certificate_sha256: "$certificatePin"
"@
    [IO.File]::WriteAllText($script:TrustStorePath, $trustYaml, [Text.UTF8Encoding]::new($false))

    $fixtureSource = Join-Path $script:WorkDirectory 'smoke-app.rs'
    $rustSource = @'
#![windows_subsystem = "windows"]
use std::{env, fs};

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(
        hwnd: *mut std::ffi::c_void,
        text: *const u16,
        caption: *const u16,
        kind: u32,
    ) -> i32;
}

fn main() {
    if let Some(marker) = env::var_os("TURKUAZ_CI_SMOKE_MARKER") {
        fs::write(marker, "launched").expect("could not write the launch marker");
        if env::var_os("TURKUAZ_CI_SMOKE_HOLD").is_some() {
            std::thread::sleep(std::time::Duration::from_secs(120));
        }
        return;
    }

    let caption: Vec<u16> = "Turkuaz Installer test app\0".encode_utf16().collect();
    let text: Vec<u16> = "Turkuaz Installer test uygulamasi basariyla calisti.\nKurulum ve uygulama baslatma akisinin ornek testi.\0"
        .encode_utf16()
        .collect();
    unsafe {
        let _ = MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), 0);
    }
}
'@
    [IO.File]::WriteAllText($fixtureSource, $rustSource, [Text.UTF8Encoding]::new($false))
    $rustcResult = Invoke-ExternalProcess -Step 'compile launch fixture' -FilePath 'rustc' -Arguments @(
        '--edition=2021', $fixtureSource, '-o', $script:FixtureExecutable
    )
    if ($rustcResult.ExitCode -ne 0) {
        throw "Could not compile the launch fixture; rustc exit code $($rustcResult.ExitCode)."
    }

    $versionOne = New-SignedBundle -Version '1.0.0'
    $versionTwo = New-SignedBundle -Version '1.1.0'

    # A valid CMS signature and an identical publisher pin for a different
    # requested package cannot authorize installation of this signed bundle.
    $otherPackage = 'ci.other'
    $otherTrustPath = Join-Path $script:WorkDirectory 'other-package-trust.yaml'
    $otherTrustYaml = $trustYaml.Replace("id: $script:PackageId", "id: $otherPackage")
    [IO.File]::WriteAllText($otherTrustPath, $otherTrustYaml, [Text.UTF8Encoding]::new($false))
    $beforeIdentityRejection = Get-ManagedStateFingerprint
    $identityRejection = Invoke-InstallerExpectFailure -Step 'reject signed bundle for another package' -Arguments @(
        'install-bundle', '--package-id', $otherPackage,
        '--bundle', $versionOne.Bundle, '--trust-store', $otherTrustPath,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--operation', 'install'
    )
    if ($identityRejection -notmatch 'Signed manifest package ID does not match the requested package' -or
        (Get-ManagedStateFingerprint) -cne $beforeIdentityRejection) {
        throw 'Signed package identity rejection did not preserve managed state.'
    }

    Assert-JournalStorageRejection -Label 'install' -Arguments @(
        'install-bundle', '--package-id', $script:PackageId,
        '--bundle', $versionOne.Bundle, '--trust-store', $script:TrustStorePath,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--operation', 'install'
    )
    Invoke-Installer -Step 'install version 1.0.0 from offline bundle' -Arguments @(
        'install-bundle', '--package-id', $script:PackageId,
        '--bundle', $versionOne.Bundle, '--trust-store', $script:TrustStorePath,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--operation', 'install'
    ) | Out-Null

    New-Item -ItemType Directory -Path $script:TargetPath -Force | Out-Null
    $sentinelPath = Join-Path $script:TargetPath 'keep-me.txt'
    [IO.File]::WriteAllText($sentinelPath, 'unmanaged', [Text.UTF8Encoding]::new($false))
    Invoke-AppLaunchCheck -Label 'version 1.0.0'
    $statePath = Join-Path (Join-Path $script:DataRoot 'state') ($script:PackageId + '.json')
    $preUpdateState = [IO.File]::ReadAllBytes($statePath)
    # Fail the exact update that will be retried; the inactive publication
    # must remain untouched and must not become the next active payload.
    Assert-StateWriteCompensation -Label 'update' -Arguments @(
        'install-bundle', '--package-id', $script:PackageId,
        '--bundle', $versionTwo.Bundle, '--trust-store', $script:TrustStorePath,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--operation', 'update'
    )

    $orphanRoot = Join-Path (Join-Path (Join-Path $script:TargetPath '.turkuaz-installer') $script:PackageId) 'versions'
    $orphanPath = Join-Path $orphanRoot '1.1.0'
    $orphanRelease = Join-Path $orphanPath 'release.txt'
    if (!(Test-Path -LiteralPath $orphanRelease -PathType Leaf)) {
        throw 'Failed update did not leave the expected inactive publication.'
    }
    $auditArgs = @(
        'retention-plan', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--audit-key', '1.1.0', '--audit-version', '1.1.0'
    )
    $beforeAudit = Get-ManagedStateFingerprint
    $scopedArgs = @(
        'uninstall', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--preview-scoped', 'YES', '--receipt-folder', $script:WorkDirectory,
        '--current-trust-store', $script:TrustStorePath,
        '--previous-trust-store', $script:TrustStorePath
    )
    $partialPair = Invoke-InstallerExpectFailure -Step 'reject incomplete scoped preview sources' -Arguments $scopedArgs
    if (!$partialPair.Contains('Scoped preview requires --preview-scoped YES and all five source options')) {
        throw 'Incomplete scoped source group was not rejected by the CLI.'
    }
    $reversePair = Invoke-InstallerExpectFailure -Step 'reject reversed signed release pair' -Arguments ($scopedArgs + @(
        '--current-bundle', $versionOne.Bundle, '--previous-bundle', $versionTwo.Bundle
    ))
    if (!$reversePair.Contains('Scoped release pair requires an older previous version in the same channel') -or
        $beforeAudit -cne (Get-ManagedStateFingerprint) -or
        @(Get-ChildItem -LiteralPath $script:DataRoot -Directory -Force -Filter '.setup-bundle-*').Count -ne 0) {
        throw 'Reversed release pair changed managed state or left an extraction directory.'
    }
    $reserveArgs = @(
        'uninstall', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--reserve-scoped', 'YES', '--receipt-folder', $script:WorkDirectory,
        '--current-trust-store', $script:TrustStorePath,
        '--previous-trust-store', $script:TrustStorePath,
        '--current-bundle', $versionTwo.Bundle, '--previous-bundle', $versionOne.Bundle
    )
    $missingConfirmation = Invoke-InstallerExpectFailure -Step 'reject scoped reservation without confirmation' -Arguments $reserveArgs
    if (!$missingConfirmation.Contains('Scoped reservation requires')) {
        throw 'Unconfirmed scoped reservation was not rejected.'
    }
    $resumeArgs = @(
        'recover', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--resume-scoped', 'YES', '--receipt-folder', $script:WorkDirectory,
        '--current-trust-store', $script:TrustStorePath,
        '--previous-trust-store', $script:TrustStorePath,
        '--current-bundle', $versionTwo.Bundle, '--previous-bundle', $versionOne.Bundle,
        '--operation-id', '00000000-0000-0000-0000-000000000001'
    )
    $missingJournal = Invoke-InstallerExpectFailure -Step 'reject scoped recovery without reservation' -Arguments $resumeArgs
    if (!$missingJournal.Contains('Reserved scoped removal journal is missing') -or
        $beforeAudit -cne (Get-ManagedStateFingerprint)) {
        throw 'Missing scoped reservation did not fail closed.'
    }
    $missingCompleteJournal = Invoke-InstallerExpectFailure -Step 'reject automatic scoped completion without reservation' -Arguments ($resumeArgs + @('--complete-scoped', 'YES'))
    if (!$missingCompleteJournal.Contains('Reserved scoped removal journal is missing') -or
        $beforeAudit -cne (Get-ManagedStateFingerprint)) {
        throw 'Automatic completion without reservation did not fail closed.'
    }
    $installRecoveryArgs = @(
        'recover', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--resume-install', 'YES', '--receipt-folder', $script:WorkDirectory,
        '--install-bundle', $versionTwo.Bundle, '--install-trust-store', $script:TrustStorePath,
        '--operation-id', '00000000-0000-0000-0000-000000000001'
    )
    $missingInstallJournal = Invoke-InstallerExpectFailure -Step 'reject terminal install recovery without journal' -Arguments $installRecoveryArgs
    if (!$missingInstallJournal.Contains('Install recovery journal is missing') -or
        $beforeAudit -cne (Get-ManagedStateFingerprint)) {
        throw 'Missing install checkpoint did not fail closed.'
    }
    $mixedRecovery = Invoke-InstallerExpectFailure -Step 'reject mixed install and removal recovery' -Arguments ($installRecoveryArgs + @('--resume-scoped', 'YES'))
    if (!$mixedRecovery.Contains('Install and scoped removal recovery options cannot be combined') -or
        $beforeAudit -cne (Get-ManagedStateFingerprint)) {
        throw 'Mixed recovery options did not fail closed.'
    }
    $audit = Invoke-Installer -Step 'audit intact inactive publication' -Arguments $auditArgs
    if (!$audit.Contains('Inactive publication matches local inventory') -or
        $beforeAudit -cne (Get-ManagedStateFingerprint)) {
        throw 'Inactive audit did not preserve intact publication.'
    }
    $signedAuditArgs = $auditArgs + @(
        '--audit-bundle', $versionTwo.Bundle, '--audit-trust-store', $script:TrustStorePath
    )
    $signedAudit = Invoke-Installer -Step 'audit inactive publication against signed package' -Arguments $signedAuditArgs
    if (!$signedAudit.Contains('Inactive publication matches verified signed package') -or
        $beforeAudit -cne (Get-ManagedStateFingerprint)) {
        throw 'Signed inactive audit did not preserve existing files.'
    }
    $wrongVersionArgs = $auditArgs + @(
        '--audit-bundle', $versionOne.Bundle, '--audit-trust-store', $script:TrustStorePath
    )
    $wrongVersionAudit = Invoke-InstallerExpectFailure -Step 'signed audit rejects wrong release source' -Arguments $wrongVersionArgs
    if (!$wrongVersionAudit.Contains('Signed audit bundle version does not match the requested version') -or
        $beforeAudit -cne (Get-ManagedStateFingerprint) -or
        @(Get-ChildItem -LiteralPath $script:DataRoot -Directory -Force -Filter '.setup-bundle-*').Count -ne 0) {
        throw 'Wrong signed release source changed managed state or left an extraction directory.'
    }
    $previewArgs = $signedAuditArgs + @('--preview-cleanup', 'YES')
    $previewOne = Invoke-Installer -Step 'preview signed cleanup plan' -Arguments $previewArgs
    $previewTwo = Invoke-Installer -Step 'repeat signed cleanup plan' -Arguments $previewArgs
    $previewPattern = '(?m)^Cleanup preview: files=(\d+) plan-sha256=([a-f0-9]{64})'
    $one = [regex]::Match($previewOne, $previewPattern)
    $two = [regex]::Match($previewTwo, $previewPattern)
    if (!$one.Success -or !$two.Success -or $one.Value -cne $two.Value -or
        [int]$one.Groups[1].Value -lt 1 -or
        $beforeAudit -cne (Get-ManagedStateFingerprint)) {
        throw 'Cleanup preview is not deterministic or changed installed files.'
    }
    # Keep the original file object alive so its ID cannot be recycled.
    # Copy identical bytes to the original name and require a different plan.
    $originalIdentityFixture = Join-Path $script:WorkDirectory ('retention-original-' + [Guid]::NewGuid().ToString('N') + '.txt')
    Move-Item -LiteralPath $orphanRelease -Destination $originalIdentityFixture -ErrorAction Stop
    try {
        Copy-Item -LiteralPath $originalIdentityFixture -Destination $orphanRelease -ErrorAction Stop
        if ($beforeAudit -cne (Get-ManagedStateFingerprint)) {
            throw 'Replacement fixture did not preserve managed content bytes.'
        }
        $replacementPreview = Invoke-Installer -Step 'preview byte-identical replacement identity' -Arguments $previewArgs
        $replacement = [regex]::Match($replacementPreview, $previewPattern)
        if (!$replacement.Success -or $replacement.Value -ceq $one.Value) {
            throw 'Cleanup preview did not distinguish a byte-identical replacement.'
        }
    }
    finally {
        if (Test-Path -LiteralPath $orphanRelease) {
            Remove-Item -LiteralPath $orphanRelease -ErrorAction Stop
        }
        Move-Item -LiteralPath $originalIdentityFixture -Destination $orphanRelease -ErrorAction Stop
    }
    $restoredPreview = Invoke-Installer -Step 'preview restored original identity' -Arguments $previewArgs
    if ([regex]::Match($restoredPreview, $previewPattern).Value -cne $one.Value -or
        $beforeAudit -cne (Get-ManagedStateFingerprint)) {
        throw 'Original object restoration did not restore the preview.'
    }
    $previewJournal = Join-Path (Join-Path $script:DataRoot 'journal') ($script:PackageId + '.json')
    if (Test-Path -LiteralPath $previewJournal) {
        throw 'Read-only cleanup preview created a journal.'
    }
    Invoke-InstallerExpectFailure -Step 'reject unsigned cleanup preview' -Arguments ($auditArgs + @('--preview-cleanup', 'YES')) | Out-Null
    if (!$signedAudit.Contains('Windows handle preflight: verified DELETE access')) {
        throw 'Signed inactive audit did not report handle preflight.'
    }
    $lockedHandle = [IO.File]::Open($orphanRelease, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        $beforeLockedAudit = Get-ManagedStateFingerprint
        $lockedAudit = Invoke-InstallerExpectFailure -Step 'signed audit rejects locked inactive data file' -Arguments $signedAuditArgs
        if (!$lockedAudit.Contains('Retention handle preflight failed') -or
            $beforeLockedAudit -cne (Get-ManagedStateFingerprint)) {
            throw 'Handle preflight did not reject locked data without changing files.'
        }
    }
    finally {
        $lockedHandle.Dispose()
    }
    Invoke-Installer -Step 'signed audit succeeds after data handle release' -Arguments $signedAuditArgs | Out-Null
    if ($beforeAudit -cne (Get-ManagedStateFingerprint)) {
        throw 'Handle preflight modified deployment or installed state.'
    }
    $externalLink = Join-Path $script:WorkDirectory 'external-retention-hardlink.txt'
    New-Item -ItemType HardLink -Path $externalLink -Target $orphanRelease | Out-Null
    try {
        $beforeLinkAudit = Get-ManagedStateFingerprint
        $linkHash = (Get-FileHash -LiteralPath $externalLink -Algorithm SHA256).Hash
        $linkAudit = Invoke-InstallerExpectFailure -Step 'signed audit rejects externally linked inactive file' -Arguments $signedAuditArgs
        if (!$linkAudit.Contains('hard links') -or
            $beforeLinkAudit -cne (Get-ManagedStateFingerprint) -or
            (Get-FileHash -LiteralPath $externalLink -Algorithm SHA256).Hash -cne $linkHash) {
            throw 'Hard-link preflight did not preserve both names.'
        }
    }
    finally {
        Remove-Item -LiteralPath $externalLink -ErrorAction Stop
    }
    Invoke-Installer -Step 'signed audit succeeds after hard link removal' -Arguments $signedAuditArgs | Out-Null
    # Start only the disposable fixture from the inactive publication.
    $runningMarker = Join-Path $script:WorkDirectory ('retention-running-' + [Guid]::NewGuid().ToString('N') + '.txt')
    $runningFixture = $null
    try {
        $env:TURKUAZ_CI_SMOKE_MARKER = $runningMarker
        $env:TURKUAZ_CI_SMOKE_HOLD = '1'
        $runningFixture = Start-Process -FilePath (Join-Path $orphanPath 'smoke-app.exe') -PassThru
        for ($attempt = 0; $attempt -lt 100 -and !(Test-Path -LiteralPath $runningMarker -PathType Leaf); $attempt++) {
            Start-Sleep -Milliseconds 100
        }
        if (!(Test-Path -LiteralPath $runningMarker -PathType Leaf) -or $runningFixture.HasExited) {
            throw 'Inactive running fixture did not start.'
        }
        $beforeRunningAudit = Get-ManagedStateFingerprint
        $runningAudit = Invoke-InstallerExpectFailure -Step 'inactive audit rejects running application' -Arguments $auditArgs
        if ($runningAudit -notmatch '(?i)running|in use|close' -or $runningFixture.HasExited -or
            $beforeRunningAudit -cne (Get-ManagedStateFingerprint)) {
            throw 'Running inactive audit did not reject safely.'
        }
    }
    finally {
        Remove-Item Env:TURKUAZ_CI_SMOKE_MARKER -ErrorAction SilentlyContinue
        Remove-Item Env:TURKUAZ_CI_SMOKE_HOLD -ErrorAction SilentlyContinue
        if ($null -ne $runningFixture) {
            if (!$runningFixture.HasExited) {
                $runningFixture.Kill()
                $runningFixture.WaitForExit()
            }
            $runningFixture.Dispose()
        }
    }
    Invoke-Installer -Step 'inactive audit succeeds after fixture exit' -Arguments $auditArgs | Out-Null
    [IO.File]::WriteAllText($orphanRelease, 'untrusted-old-publication', [Text.UTF8Encoding]::new($false))
    $beforeAudit = Get-ManagedStateFingerprint
    $audit = Invoke-InstallerExpectFailure -Step 'audit rejects changed inactive publication' -Arguments $auditArgs
    if (!$audit.Contains('Deployment files do not match') -or
        $beforeAudit -cne (Get-ManagedStateFingerprint)) {
        throw 'Inactive audit did not reject changed bytes without mutation.'
    }
    # A locally modified inventory can agree with modified payload bytes.
    # The independent signed package comparison must still reject them.
    $inventoryPath = Join-Path (Join-Path (Split-Path -Parent $orphanRoot) 'integrity') '1.1.0.json'
    $inventoryBytes = [IO.File]::ReadAllBytes($inventoryPath)
    try {
        $forged = Get-Content -LiteralPath $inventoryPath -Raw | ConvertFrom-Json
        $entry = @($forged.files | Where-Object { $_.path -ceq 'release.txt' })
        if ($entry.Count -ne 1) { throw 'Inactive inventory fixture is missing release.txt.' }
        $entry[0].sizeBytes = (Get-Item -LiteralPath $orphanRelease).Length
        $entry[0].sha256 = (Get-FileHash -LiteralPath $orphanRelease -Algorithm SHA256).Hash.ToLowerInvariant()
        [IO.File]::WriteAllText($inventoryPath, ($forged | ConvertTo-Json -Depth 10), [Text.UTF8Encoding]::new($false))
        $beforeForgedAudit = Get-ManagedStateFingerprint
        Invoke-Installer -Step 'local audit accepts internally consistent altered inventory' -Arguments $auditArgs | Out-Null
        $failure = Invoke-InstallerExpectFailure -Step 'signed audit rejects altered inventory and payload' -Arguments $signedAuditArgs
        if (!$failure.Contains('differs from the verified signed package') -or
            $beforeForgedAudit -cne (Get-ManagedStateFingerprint)) {
            throw 'Signed inactive audit did not independently reject modified content.'
        }
    }
    finally {
        [IO.File]::WriteAllBytes($inventoryPath, $inventoryBytes)
    }
    $orphanHash = (Get-FileHash -LiteralPath $orphanRelease -Algorithm SHA256).Hash

    Assert-JournalStorageRejection -Label 'update' -Arguments @(
        'install-bundle', '--package-id', $script:PackageId,
        '--bundle', $versionTwo.Bundle, '--trust-store', $script:TrustStorePath,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--operation', 'update'
    )
    Invoke-Installer -Step 'update to version 1.1.0 from offline bundle' -Arguments @(
        'install-bundle', '--package-id', $script:PackageId,
        '--bundle', $versionTwo.Bundle, '--trust-store', $script:TrustStorePath,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--operation', 'update'
    ) | Out-Null

    # Simulate interruption after active version switch, before installed-state write.
    [IO.File]::WriteAllBytes($statePath, $preUpdateState)
    Write-RecoveryJournal -Operation 1 -Phase 4 -Version '1.1.0'
    Assert-RecoveryRejection -Label 'reject pre-apply update journal' -Expected 'does not prove a safe update/rollback recovery'
    Write-RecoveryJournal -Operation 1 -Phase 5 -Version '1.1.0'
    Invoke-RecoveryCheck -Label 'recover interrupted signed update'
    $recovered = Get-Content -LiteralPath $statePath -Raw | ConvertFrom-Json
    if ($recovered.Version -cne '1.1.0') { throw 'Update recovery did not persist the active version.' }
    $journalPath = Join-Path (Join-Path $script:DataRoot 'journal') ($script:PackageId + '.json')
    if (Test-Path -LiteralPath $journalPath) { throw 'Update recovery left a pending journal.' }
    Invoke-RecoveryCheck -Label 'repeat update recovery without journal'

    $verification = Invoke-Installer -Step 'verify version 1.1.0' -Arguments @(
        'verify', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot
    )
    if ($verification -notmatch 'version=1\.1\.0\b') {
        throw 'The active deployment is not version 1.1.0 after update.'
    }
    $directoryMatch = [regex]::Match($verification, '(?m)\bdirectory=(.+)$')
    if (!$directoryMatch.Success) {
        throw 'Could not identify the active package directory from verify output.'
    }
    $activeDirectory = $directoryMatch.Groups[1].Value.Trim()
    if ([IO.Path]::GetFileName($activeDirectory) -notlike 'retry-*' -or
        (Get-FileHash -LiteralPath $orphanRelease -Algorithm SHA256).Hash -cne $orphanHash) {
        throw 'Same-version retry selected or modified the inactive publication.'
    }
    Write-Host 'PASS: same signed update retried with a fresh verified publication; inactive bytes preserved.'
    $foreignEntry = Join-Path $orphanRoot 'foreign.txt'
    [IO.File]::WriteAllText($foreignEntry, 'unmanaged-retention-fixture')
    $beforePlan = Get-ManagedStateFingerprint
    $plan = Invoke-Installer -Step 'read-only retention classification' -Arguments @(
        'retention-plan', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot
    )
    foreach ($role in @('active', 'rollback', 'inactive-unverified', 'unknown')) {
        if ($plan -notmatch "(?m)^role=$role directory=") {
            throw "Retention plan did not report $role."
        }
    }
    if ($beforePlan -cne (Get-ManagedStateFingerprint)) {
        throw 'Retention planning modified deployment or installed state.'
    }
    Write-RecoveryJournal -Operation 1 -Phase 0 -Version '1.2.0'
    $journalBeforePlan = (Get-FileHash -LiteralPath $journalPath -Algorithm SHA256).Hash
    $rejectedPlan = Invoke-InstallerExpectFailure -Step 'retention blocked by pending journal' -Arguments @(
        'retention-plan', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot
    )
    if (!$rejectedPlan.Contains('Pending journal') -or
        (Get-FileHash -LiteralPath $journalPath -Algorithm SHA256).Hash -cne $journalBeforePlan -or
        $beforePlan -cne (Get-ManagedStateFingerprint)) {
        throw 'Retention planning changed pending recovery evidence.'
    }
    Invoke-RecoveryCheck -Label 'clear retention test journal'

    # Reserved retention operation records must not be silently cleared even
    # when active.json and installed state agree. These are synthetic records;
    # only the test harness removes them after validating refusal.
    foreach ($phase in @(0, 5, 8, 10)) {
        Write-RecoveryJournal -Operation 5 -Phase $phase -Version '1.1.0'
        Assert-RecoveryRejection -Label "retain cleanup evidence phase $phase" -Expected 'Retention cleanup journal requires dedicated recovery'
        $cleanupJournalHash = (Get-FileHash -LiteralPath $journalPath -Algorithm SHA256).Hash
        $blocked = Invoke-InstallerExpectFailure -Step "verify blocks pending cleanup phase $phase" -Arguments @(
            'verify', '--package-id', $script:PackageId,
            '--target', $script:TargetPath, '--data-root', $script:DataRoot
        )
        if (!$blocked.Contains('Retention cleanup journal requires dedicated recovery') -or
            (Get-FileHash -LiteralPath $journalPath -Algorithm SHA256).Hash -cne $cleanupJournalHash -or
            $beforePlan -cne (Get-ManagedStateFingerprint)) {
            throw 'Legacy recovery cleared or changed a retention cleanup record.'
        }
        Remove-Item -LiteralPath $journalPath -ErrorAction Stop
    }

    # A matching deployed version does not authorize clearing integration
    # intent. Exercise every legacy operation kind without mutating shortcuts.
    foreach ($operation in @(0, 1, 2, 3, 4)) {
        Write-RecoveryJournal -Operation $operation -Phase 13 -Version '1.1.0'
        Assert-RecoveryRejection -Label "retain integration checkpoint operation $operation" -Expected 'Integration checkpoint requires dedicated recovery'
        $integrationJournalHash = (Get-FileHash -LiteralPath $journalPath -Algorithm SHA256).Hash
        $blocked = Invoke-InstallerExpectFailure -Step "verify blocks integration operation $operation" -Arguments @(
            'verify', '--package-id', $script:PackageId,
            '--target', $script:TargetPath, '--data-root', $script:DataRoot
        )
        if (!$blocked.Contains('Integration checkpoint requires dedicated recovery') -or
            (Get-FileHash -LiteralPath $journalPath -Algorithm SHA256).Hash -cne $integrationJournalHash -or
            $beforePlan -cne (Get-ManagedStateFingerprint)) {
            throw 'Legacy recovery changed an integration checkpoint.'
        }
        Remove-Item -LiteralPath $journalPath -ErrorAction Stop
    }

    $releasePath = Join-Path $activeDirectory 'release.txt'
    if (!(Test-Path -LiteralPath $releasePath -PathType Leaf)) {
        throw 'The active deployment is missing release.txt.'
    }
    [IO.File]::WriteAllText($releasePath, 'tampered', [Text.UTF8Encoding]::new($false))
    Invoke-InstallerExpectFailure -Step 'reject tampered deployment during verify' -Arguments @(
        'verify', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot
    ) | Out-Null

    Assert-JournalStorageRejection -Label 'repair' -Arguments @(
        'install-bundle', '--package-id', $script:PackageId,
        '--bundle', $versionTwo.Bundle, '--trust-store', $script:TrustStorePath,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--operation', 'repair'
    )
    Invoke-Installer -Step 'repair version 1.1.0 from offline bundle' -Arguments @(
        'install-bundle', '--package-id', $script:PackageId,
        '--bundle', $versionTwo.Bundle, '--trust-store', $script:TrustStorePath,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--operation', 'repair'
    ) | Out-Null
    $verification = Invoke-Installer -Step 'verify repaired version 1.1.0' -Arguments @(
        'verify', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot
    )
    if ($verification -notmatch 'version=1\.1\.0\b') {
        throw 'Repair did not restore version 1.1.0.'
    }

    $rollbackRelease = Join-Path (Join-Path $orphanRoot '1.0.0') 'release.txt'
    $rollbackBytes = [IO.File]::ReadAllBytes($rollbackRelease)
    try {
        [IO.File]::WriteAllText($rollbackRelease, 'tampered-rollback')
        $beforeRollback = Get-ManagedStateFingerprint
        $failure = Invoke-InstallerExpectFailure -Step 'reject tampered rollback publication' -Arguments @(
            'install-bundle', '--package-id', $script:PackageId,
            '--bundle', $versionTwo.Bundle, '--trust-store', $script:TrustStorePath,
            '--target', $script:TargetPath, '--data-root', $script:DataRoot,
            '--operation', 'rollback'
        )
        if (!$failure.Contains('Deployment files do not match') -or
            $beforeRollback -cne (Get-ManagedStateFingerprint)) {
            throw 'Tampered rollback did not fail closed.'
        }
    }
    finally {
        [IO.File]::WriteAllBytes($rollbackRelease, $rollbackBytes)
    }
    Invoke-RecoveryCheck -Label 'clear rejected rollback record'
    Assert-StateWriteCompensation -Label 'rollback' -Arguments @(
        'install-bundle', '--package-id', $script:PackageId,
        '--bundle', $versionTwo.Bundle, '--trust-store', $script:TrustStorePath,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--operation', 'rollback'
    )
    Assert-JournalStorageRejection -Label 'rollback' -Arguments @(
        'install-bundle', '--package-id', $script:PackageId,
        '--bundle', $versionTwo.Bundle, '--trust-store', $script:TrustStorePath,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--operation', 'rollback'
    )
    Invoke-Installer -Step 'rollback to version 1.0.0 under signed policy' -Arguments @(
        'install-bundle', '--package-id', $script:PackageId,
        '--bundle', $versionTwo.Bundle, '--trust-store', $script:TrustStorePath,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--operation', 'rollback'
    ) | Out-Null
    $verification = Invoke-Installer -Step 'verify rolled back version 1.0.0' -Arguments @(
        'verify', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot
    )
    if ($verification -notmatch 'version=1\.0\.0\b') {
        throw 'Rollback did not restore version 1.0.0.'
    }
    Invoke-AppLaunchCheck -Label 'version 1.0.0 after rollback'

    Assert-StateWriteCompensation -Label 'uninstall' -Arguments @(
        'uninstall', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--confirm-uninstall', 'YES'
    )
    Assert-JournalStorageRejection -Label 'uninstall' -Arguments @(
        'uninstall', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--confirm-uninstall', 'YES'
    )
    Invoke-Installer -Step 'uninstall managed package' -Arguments @(
        'uninstall', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot,
        '--confirm-uninstall', 'YES'
    ) | Out-Null
    $listOutput = Invoke-Installer -Step 'confirm package is uninstalled' -Arguments @(
        'list', '--data-root', $script:DataRoot
    )
    if ($listOutput -notmatch 'No installed packages\.') {
        throw 'The package is still listed after uninstall.'
    }
    if (!(Test-Path -LiteralPath $sentinelPath -PathType Leaf) -or
        [IO.File]::ReadAllText($sentinelPath) -ne 'unmanaged') {
        throw 'Uninstall removed or changed the unmanaged sentinel file.'
    }

    $distributionDirectory = Join-Path $script:WorkDirectory 'distribution'
    New-Item -ItemType Directory -Path $distributionDirectory -Force | Out-Null
    $primarySetup = Join-Path $distributionDirectory 'TurkuazSetup.exe'
    Invoke-Installer -Step 'build single Rust primary self-extracting setup' -Arguments @(
        'build-self-extracting-setup',
        '--stub', $script:GuiStubPath, '--bundle', $versionTwo.Bundle,
        '--output', $primarySetup
    ) | Out-Null
    if (!(Test-Path -LiteralPath $primarySetup -PathType Leaf)) {
        throw 'Rust primary self-extracting setup is missing'
    }
    Invoke-AuthenticodeSignCheck -Label 'single Rust primary setup' -SetupPath $primarySetup
    # The public test trust policy is a sidecar, not another installer.
    Copy-Item -LiteralPath $script:TrustStorePath -Destination (Join-Path $distributionDirectory 'manifest-trust.yaml')

    # BRK-WEB-SETUP-SIGNED-ACCEPTANCE: Authenticode appends a PE certificate table.
    # Verify signed WebSetup config survives the signing overlay and remains readable.
    # This fixture uses non-resolving example.test URLs and never installs anything.
    $webSetupPath = Join-Path $script:WorkDirectory 'TurkuazWebSetup-signed-test.exe'
    $webManifestUrl = 'https://updates.example.test/ci-smoke.yaml'
    $webSignatureUrl = 'https://updates.example.test/ci-smoke.yaml.p7s'
    Invoke-Installer -Step 'create unsigned WebSetup with pinned public trust' -Arguments @(
        'build-web-setup',
        '--stub', $script:GuiStubPath,
        '--package-id', $script:PackageId,
        '--manifest-url', $webManifestUrl,
        '--signature-url', $webSignatureUrl,
        '--trust-store', $script:TrustStorePath,
        '--target', $script:TargetPath,
        '--output', $webSetupPath
    ) | Out-Null
    if (!(Test-Path -LiteralPath $webSetupPath -PathType Leaf)) {
        throw 'WebSetup build command did not produce an EXE.'
    }
    Invoke-AuthenticodeSignCheck -Label 'WebSetup (test-only)' -SetupPath $webSetupPath
    $webSetupDetails = Invoke-Installer -Step 'read Authenticode-signed WebSetup metadata' -Arguments @(
        'web-setup-info', '--file', $webSetupPath
    )
    if ($webSetupDetails -notmatch 'WebSetup package: ci\.smoke' -or
        !$webSetupDetails.Contains($webManifestUrl)) {
        throw 'Signed WebSetup does not preserve its embedded HTTPS release configuration.'
    }
    Write-Host '    Signed WebSetup configuration read-back succeeded (no HTTPS download).'

    Invoke-SignedSetupInstall -SetupPath $primarySetup
    $listOutput = Invoke-Installer -Step 'confirm install-self package state' -Arguments @(
        'list', '--data-root', $script:DataRoot
    )
    if ($listOutput -notmatch 'ci\.smoke') {
        throw 'The signed self-extracting setup did not install the package.'
    }
    $verification = Invoke-Installer -Step 'verify install-self deployment' -Arguments @(
        'verify', '--package-id', $script:PackageId,
        '--target', $script:TargetPath, '--data-root', $script:DataRoot
    )
    if ($verification -notmatch 'version=1\.1\.0\b') {
        throw 'The signed self-extracting setup installed the wrong version.'
    }
    Invoke-AppLaunchCheck -Label 'version 1.1.0 from signed self-extracting setup'
    # Simulate interruption immediately after the managed directory was quarantined.
    $deploymentRoot = Join-Path $script:TargetPath '.turkuaz-installer'
    $packageRoot = Join-Path $deploymentRoot $script:PackageId
    $quarantine = Join-Path $deploymentRoot ('.uninstall-' + $script:PackageId)
    Move-Item -LiteralPath $packageRoot -Destination $quarantine
    Assert-RecoveryRejection -Label 'reject orphan uninstall quarantine' -Expected 'no recovery journal'
    Write-RecoveryJournal -Operation 4 -Phase 0 -Version $null
    Assert-RecoveryRejection -Label 'reject pre-apply uninstall journal' -Expected 'does not authorize quarantine cleanup'
    Write-RecoveryJournal -Operation 4 -Phase 5 -Version $null
    Invoke-RecoveryCheck -Label 'recover interrupted signed uninstall'
    if ((Test-Path -LiteralPath $quarantine) -or (Test-Path -LiteralPath $statePath) -or
        (Test-Path -LiteralPath $journalPath)) {
        throw 'Uninstall recovery did not clear quarantine, state and journal.'
    }
    Invoke-RecoveryCheck -Label 'repeat uninstall recovery without journal'
    $listOutput = Invoke-Installer -Step 'confirm self-extractor smoke package is uninstalled' -Arguments @(
        'list', '--data-root', $script:DataRoot
    )
    if ($listOutput -notmatch 'No installed packages\.') {
        throw 'The self-extractor smoke package remains installed.'
    }
    if (!(Test-Path -LiteralPath $sentinelPath -PathType Leaf) -or
        [IO.File]::ReadAllText($sentinelPath) -ne 'unmanaged') {
        throw 'The second uninstall removed or changed the unmanaged sentinel file.'
    }

    if (![string]::IsNullOrWhiteSpace($RetainDistributionPath)) {
        $retainedDirectory = [IO.Path]::GetFullPath($RetainDistributionPath)
        $normalizedRetained = $retainedDirectory.TrimEnd([IO.Path]::DirectorySeparatorChar, [IO.Path]::AltDirectorySeparatorChar)
        foreach ($ephemeralPath in @($script:WorkDirectory, $script:TargetPath, $script:DataRoot)) {
            $normalizedEphemeral = [IO.Path]::GetFullPath($ephemeralPath).TrimEnd([IO.Path]::DirectorySeparatorChar, [IO.Path]::AltDirectorySeparatorChar)
            if ($normalizedRetained.Equals($normalizedEphemeral, [StringComparison]::OrdinalIgnoreCase) -or
                $normalizedRetained.StartsWith($normalizedEphemeral + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
                throw 'The retained distribution path must be outside the disposable smoke-test paths.'
            }
        }
        if (Test-Path -LiteralPath $retainedDirectory) {
            throw "Refusing to overwrite retained test distribution: $retainedDirectory"
        }
        New-Item -ItemType Directory -Path $retainedDirectory -Force | Out-Null
        foreach ($sourcePath in @(
            (Join-Path $distributionDirectory 'TurkuazSetup.exe'),
            $script:TrustStorePath,
            $script:InstallerPath
        )) {
            Copy-Item -LiteralPath $sourcePath -Destination $retainedDirectory
        }
        $readme = @'
# Turkuaz Installer ornek test kurulumu

Bu arsiv yalnizca gelistirme testi icindir. Paket kimligi ci.smoke, paket surumu 1.1.0'dur.

## Deneme

1. Arsivi ayri bir klasore cikartin.
2. TurkuazSetup.exe dosyasini calistirin. CI test sertifikasi self-signed ve Windows guven magazasina eklenmemistir; Windows yayinci uyarisi gosterebilir. Bu production imzasi degildir.
3. Sihirbazda `Kur` islemini secip `İleri`'ye basin. Paket kimligini ci.smoke birakin; yayin guven dosyasinin bu arsivdeki test YAML dosyasi oldugunu kontrol edin. Kurulum dizinini `%LOCALAPPDATA%\TurkuazInstaller-Test\App`, veri dizinini `%LOCALAPPDATA%\TurkuazInstaller-Test\Data` secin ve son kontrol ekraninda `Kur ve doğrula`'ya basin.
4. Kurulumdan sonra ornek uygulamayi baslatmak icin PowerShell'de:

```powershell
$root = Join-Path $env:LOCALAPPDATA 'TurkuazInstaller-Test'
& '.\__CLI_FILE__' launch --package-id ci.smoke --target (Join-Path $root 'App') --data-root (Join-Path $root 'Data')
```

## Temizleme

Ayni App ve Data yollarini kullandiysaniz, GUI kaldirma akisini deneyin:

1. TurkuazSetup.exe dosyasini yeniden calistirin ve ilk adimda `Kaldır` islemini secin.
2. Paket kimligini ci.smoke, kurulum ve veri klasorlerini ayni degerlerde birakin.
3. Son kontrol ekraninda kaldirma onay kutusunu isaretleyip `Paketi kaldır`'a basin.

CLI ile kaldirmak icin alternatif komut:

```powershell
$root = Join-Path $env:LOCALAPPDATA 'TurkuazInstaller-Test'
& '.\__CLI_FILE__' uninstall --package-id ci.smoke --target (Join-Path $root 'App') --data-root (Join-Path $root 'Data') --confirm-uninstall YES
```

Bu dagitim, CI tarafinda olusturulan gecici test sertifikasi ile imzalanmistir. `manifest-trust.yaml` yalnizca test manifestinin dogrulanmasi icindir; production guven politikasi olarak kullanmayin ve sertifikayi Windows Trusted Root deposuna eklemeyin. Artifact yedi gun tutulur.
'@
        $readme = $readme.Replace('__CLI_FILE__', [IO.Path]::GetFileName($script:InstallerPath))
        [IO.File]::WriteAllText((Join-Path $retainedDirectory 'README-TR.txt'), $readme, [Text.UTF8Encoding]::new($false))
        Write-Host "Retained test-only distribution at: $retainedDirectory"
        Write-Host 'The retained sample contains ONE test-only Rust setup, public test trust policy and CLI for launch/uninstall.'
    }

    Write-Host 'Signed offline bundle and self-extracting distribution smoke passed.'
}
finally {
    Remove-Item Env:TURKUAZ_CI_SMOKE_MARKER -ErrorAction SilentlyContinue
    if ($script:TestCertificate) {
        $certificatePath = 'Cert:\CurrentUser\My\' + $script:TestCertificate.Thumbprint
        Remove-Item -LiteralPath $certificatePath -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path -LiteralPath $script:WorkDirectory) {
        Remove-Item -LiteralPath $script:WorkDirectory -Recurse -Force -ErrorAction SilentlyContinue
    }
    foreach ($temporaryPath in @($script:TargetPath, $script:DataRoot)) {
        if (Test-Path -LiteralPath $temporaryPath) {
            Remove-Item -LiteralPath $temporaryPath -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}
