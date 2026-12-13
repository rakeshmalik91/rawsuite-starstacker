<#
.SYNOPSIS
    Signs an MSI with Authenticode so Windows shows a publisher instead of
    "Unknown publisher".

.DESCRIPTION
    Certificate selection, in order:
      1. RAWSUITE_SIGN_PFX (+ RAWSUITE_SIGN_PASSWORD) - sign with a .pfx file
         (use a CA-issued code-signing certificate for SmartScreen trust).
      2. RAWSUITE_SIGN_THUMBPRINT - sign with that certificate from the
         CurrentUser or LocalMachine store.
      3. An existing CN=RawSuite code-signing certificate in CurrentUser\My,
         or a new self-signed CN=RawSuite certificate created there
         (10-year validity). A self-signed certificate shows the publisher
         name in signature details but does not build SmartScreen
         reputation the way a CA-issued (ideally EV) certificate does.

    signtool.exe is located on PATH / in the Windows SDK, or downloaded
    once from the Microsoft.Windows.SDK.BuildTools NuGet package into
    %LOCALAPPDATA%\RawSuite\tools\sdkbuildtools.

    Exit code is non-zero when the MSI ends up unsigned, so
    package-release.bat fails the release instead of silently shipping an
    unsigned installer. Set RAWSUITE_ALLOW_UNSIGNED_MSI=1 to downgrade
    signing failures to warnings (e.g. offline machines).
#>
param(
    [Parameter(Mandatory = $true)]
    [string]$MsiPath
)

$ErrorActionPreference = 'Continue'
$allowUnsigned = $env:RAWSUITE_ALLOW_UNSIGNED_MSI -eq '1'

function Warn([string]$Message) {
    Write-Host "[WARN] $Message"
}

function Fail([string]$Message) {
    Warn $Message
    exit ([int](-not $allowUnsigned))
}

if (-not (Test-Path -LiteralPath $MsiPath)) {
    Fail "sign-msi: MSI not found: $MsiPath"
}

# --- Locate signtool.exe ---------------------------------------------------
$signtool = (Get-Command signtool.exe -ErrorAction SilentlyContinue).Source
if (-not $signtool) {
    $kits = Get-ChildItem -Path 'C:\Program Files (x86)\Windows Kits\10\bin' -Recurse -Filter signtool.exe -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' } |
        Select-Object -First 1
    if ($kits) { $signtool = $kits.FullName }
}
if (-not $signtool) {
    $cache = Join-Path $env:LOCALAPPDATA 'RawSuite\tools\sdkbuildtools'
    $cached = Get-ChildItem -Path $cache -Recurse -Filter signtool.exe -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' } |
        Select-Object -First 1
    if ($cached) { $signtool = $cached.FullName }
}
if (-not $signtool) {
    try {
        New-Item -ItemType Directory -Force -Path $cache | Out-Null
        $nupkg = Join-Path $env:TEMP 'sdk-buildtools.zip'
        Invoke-WebRequest -Uri 'https://api.nuget.org/v3-flatcontainer/microsoft.windows.sdk.buildtools/10.0.26100.1742/microsoft.windows.sdk.buildtools.10.0.26100.1742.nupkg' -OutFile $nupkg
        Expand-Archive -LiteralPath $nupkg -DestinationPath $cache -Force
        Remove-Item -LiteralPath $nupkg -Force -ErrorAction SilentlyContinue
        $found = Get-ChildItem -Path $cache -Recurse -Filter signtool.exe -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' } |
            Select-Object -First 1
        if ($found) { $signtool = $found.FullName }
    } catch {
        Warn "sign-msi: signtool download failed: $($_.Exception.Message)"
    }
}
if (-not $signtool) {
    Fail 'sign-msi: signtool.exe unavailable; MSI would be left unsigned.'
}

# --- Select certificate -----------------------------------------------------
$signArgs = @('sign', '/fd', 'SHA256', '/tr', 'http://timestamp.digicert.com', '/td', 'SHA256')
if ($env:RAWSUITE_SIGN_PFX) {
    $signArgs += @('/f', $env:RAWSUITE_SIGN_PFX)
    if ($env:RAWSUITE_SIGN_PASSWORD) {
        $signArgs += @('/p', $env:RAWSUITE_SIGN_PASSWORD)
    }
} else {
    $cert = $null
    $isLocalMachine = $false
    if ($env:RAWSUITE_SIGN_THUMBPRINT) {
        $cert = Get-Item "Cert:\CurrentUser\My\$env:RAWSUITE_SIGN_THUMBPRINT" -ErrorAction SilentlyContinue
        if (-not $cert) {
            $cert = Get-Item "Cert:\LocalMachine\My\$env:RAWSUITE_SIGN_THUMBPRINT" -ErrorAction SilentlyContinue
            if ($cert) { $isLocalMachine = $true }
        }
        if (-not $cert) {
            Fail "sign-msi: certificate with thumbprint '$env:RAWSUITE_SIGN_THUMBPRINT' not found in CurrentUser\My or LocalMachine\My."
        }
    } else {
        $now = Get-Date
        $cert = Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert -ErrorAction SilentlyContinue |
            Where-Object { $_.Subject -match 'RawSuite' -and $_.HasPrivateKey -and $_.NotAfter -gt $now } |
            Select-Object -First 1
        if (-not $cert) {
            try {
                $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=RawSuite' `
                    -CertStoreLocation 'Cert:\CurrentUser\My' -NotAfter (Get-Date).AddYears(10) `
                    -KeyExportPolicy Exportable
                Write-Host 'sign-msi: created self-signed CN=RawSuite certificate in CurrentUser\My.'
            } catch {
                Fail "sign-msi: could not create signing certificate: $($_.Exception.Message)"
            }
        }
    }
    if (-not $cert) {
        Fail 'sign-msi: no signing certificate available.'
    }
    if ($isLocalMachine) {
        $signArgs += '/sm'
    }
    $signArgs += @('/sha1', $cert.Thumbprint)
}

# --- Sign -------------------------------------------------------------------
$signArgs += $MsiPath
& $signtool @signArgs
if ($LASTEXITCODE -ne 0) {
    Fail "sign-msi: signtool exited with $LASTEXITCODE; MSI left unsigned."
}
$sig = Get-AuthenticodeSignature -LiteralPath $MsiPath
if (-not $sig.SignerCertificate) {
    Fail 'sign-msi: signature missing after signtool reported success.'
}
Write-Host "Signed MSI: $MsiPath"
exit 0
