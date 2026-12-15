# Dosya Yolu: REPO_ROOT/rust/scripts/windows-uac-resume-smoke.ps1
# Amac: UAC yeniden acilis parametrelerinin onaysiz yetkili islemlere izin vermedigini dogrulamak
# Modul - PowerShell QA Script
# Version: 0.1.6
# Aciklama: Masaustu kisayol tercihi resume protokolunun reddedilen argumanlarini test eder
# Bagimli Oldugu Katman: QA | Tool

param(
    [Parameter(Mandatory = $true)]
    [string]$SetupPath
)

$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'This smoke test requires Windows and PowerShell 7.' }
$setup = (Resolve-Path -LiteralPath $SetupPath -ErrorAction Stop).ProviderPath
$processTimeoutMilliseconds = 45000
Write-Host "UAC resume smoke executable SHA-256: $((Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash)"

function Assert-UacResumeRejected {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Scenario,
        [Parameter(Mandatory = $true)]
        [string[]]$Arguments,
        [Parameter(Mandatory = $true)]
        [string]$ExpectedError
    )

    $startInfo = [System.Diagnostics.ProcessStartInfo]::new()
    $startInfo.FileName = $setup
    $startInfo.UseShellExecute = $false
    $startInfo.CreateNoWindow = $true
    $startInfo.RedirectStandardError = $true
    $startInfo.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    foreach ($argument in $Arguments) {
        [void]$startInfo.ArgumentList.Add($argument)
    }

    $timer = [System.Diagnostics.Stopwatch]::StartNew()
    Write-Host "UAC_RESUME_POLICY_START: $Scenario"
    $process = [System.Diagnostics.Process]::Start($startInfo)
    if ($null -eq $process) { throw "Could not start $Scenario." }
    try {
        $stderrReader = $process.StandardError.ReadToEndAsync()
        if (-not $process.WaitForExit($processTimeoutMilliseconds)) {
            Write-Warning "UAC resume timed out: $Scenario; pid=$($process.Id); elapsedMs=$($timer.ElapsedMilliseconds)"
            try {
                if (-not $process.HasExited) {
                    Write-Host "UAC process CPU ms: $($process.TotalProcessorTime.TotalMilliseconds)"
                    $process.Kill($true)
                }
            } catch {
                Write-Warning "Unable to inspect or stop isolated test process: $($_.Exception.Message)"
            }
            if ($process.WaitForExit(5000) -and $stderrReader.Wait(5000)) {
                Write-Host "UAC timeout stderr: $($stderrReader.GetAwaiter().GetResult())"
            }
            throw "Invalid UAC resume did not stop: $Scenario"
        }
        if (-not $stderrReader.Wait(5000)) {
            throw "UAC resume stderr did not close: $Scenario"
        }
        $stderrText = $stderrReader.GetAwaiter().GetResult()
        Write-Host "UAC_RESUME_POLICY_EXIT: $Scenario; code=$($process.ExitCode); elapsedMs=$($timer.ElapsedMilliseconds)"
        if ($process.ExitCode -eq 0) {
            throw "Invalid UAC resume was accepted: $Scenario"
        }
        if (-not $stderrText.Contains($ExpectedError)) {
            throw "UAC resume failed for an unexpected reason: $Scenario"
        }
    } finally {
        $process.Dispose()
    }
    Write-Host "UAC_RESUME_POLICY_REJECTED: $Scenario"
}

$base = [string[]]@(
    'resume-local-wizard',
    '--package-id', 'qa.uac',
    '--target', 'C:\Program Files\qa.uac',
    '--language', 'tr',
    '--desktop-shortcut', '1'
)

Assert-UacResumeRejected -Scenario 'consent-smuggling-license' -Arguments ([string[]]($base + @('--accept-license', '1'))) -ExpectedError 'UAC yeniden başlatma parametreleri geçersiz.'
Assert-UacResumeRejected -Scenario 'consent-smuggling-recycle' -Arguments ([string[]]($base + @('--recycle-approved', '1'))) -ExpectedError 'UAC yeniden başlatma parametreleri geçersiz.'

$wrongFlag = [string[]]$base.Clone()
$wrongFlag[1] = '--target'
Assert-UacResumeRejected -Scenario 'flag-order' -Arguments $wrongFlag -ExpectedError 'UAC parametre sırası geçersiz.'

$wrongTarget = [string[]]$base.Clone()
$wrongTarget[4] = 'relative\qa.uac'
Assert-UacResumeRejected -Scenario 'relative-target' -Arguments $wrongTarget -ExpectedError 'UAC paket kimliği veya hedef klasör yolu geçersiz.'

$traversalTarget = [string[]]$base.Clone()
$traversalTarget[4] = 'C:\Program Files\..\qa.uac'
Assert-UacResumeRejected -Scenario 'traversal-target' -Arguments $traversalTarget -ExpectedError 'UAC paket kimliği veya hedef klasör yolu geçersiz.'

$invalidLanguage = [string[]]$base.Clone()
$invalidLanguage[6] = 'xx'
Assert-UacResumeRejected -Scenario 'invalid-language' -Arguments $invalidLanguage -ExpectedError 'Geçersiz UAC dili.'

$invalidDesktop = [string[]]$base.Clone()
$invalidDesktop[8] = 'true'
Assert-UacResumeRejected -Scenario 'invalid-desktop-choice' -Arguments $invalidDesktop -ExpectedError 'Geçersiz masaüstü kısayol tercihi.'

Write-Host 'UAC_RESUME_ARGUMENT_SMOKE_PASS'
