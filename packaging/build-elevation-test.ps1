<#
.SYNOPSIS
    Builds a signed package of Stagehand to install on one machine, for trying what the
    package does as it would come from the Store: "Run as administrator" and starting
    that way at sign-in, and what an update does to that.

.DESCRIPTION
    A package from the Store is installed under Program Files\WindowsApps, where only an
    administrator can change it. With the allowElevation capability it may ask for an
    administrator's rights, and Stagehand then has a scheduled task start it with them
    at sign-in. A package registered from a folder with build-msix.ps1 -Register is not
    installed there, so it cannot show this.

    This builds the package with build-msix.ps1, signs it with the
    certificate build-ui-access-test.ps1 makes (made here too when it is not there yet),
    and puts it in target\elevation-test\<architecture> together with the public half of
    the certificate and install-elevation-test.ps1, which is what is run on the machine
    it is tried on.

    The package has a name of its own, Stagehand.ElevationTest, so it is installed next
    to the one from the Store and not over it. It is signed by the test certificate,
    which is the publisher the package names, and so it is nothing the Store would take.

.PARAMETER Architecture
    x64 or arm64: the architecture of the machine it is tried on. Defaults to the
    architecture of this machine.

.PARAMETER Version
    The package version, as four numbers. Give one higher than the version installed
    to try what an update does. Defaults to the version in Cargo.toml with a fourth
    number of 0.

.EXAMPLE
    packaging\build-elevation-test.ps1 -Architecture arm64 -Version 0.1.3.1
#>
[CmdletBinding()]
param(
    [ValidateSet('x64', 'arm64')]
    [string]$Architecture,
    [ValidatePattern('^\d+\.\d+\.\d+\.\d+$')]
    [string]$Version
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$subject = 'CN=Stagehand UI Access Test'

$hostArchitecture = switch ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture) {
    'X64' { 'x64' }
    'Arm64' { 'arm64' }
    default { throw "Stagehand cannot be built on a $_ machine." }
}
if (-not $Architecture) { $Architecture = $hostArchitecture }

$packaging = @{
    Architecture         = $Architecture
    DisplayName          = 'Stagehand Elevation Test'
    AllowElevation       = $true
    IdentityName         = 'Stagehand.ElevationTest'
    Publisher            = $subject
    PublisherDisplayName = 'Stagehand Elevation Test'
}
if ($Version) { $packaging.Version = $Version }
& (Join-Path $PSScriptRoot 'build-msix.ps1') @packaging

$built = (Get-ChildItem (Join-Path $root 'target\msix') -Filter "Stagehand_*_$Architecture.msix" |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1)
if (-not $built) { throw 'build-msix.ps1 made no package.' }

$output = Join-Path $root "target\elevation-test\$Architecture"
if (Test-Path $output) { Remove-Item $output -Recurse -Force }
New-Item $output -ItemType Directory -Force | Out-Null
$package = Join-Path $output 'Stagehand-elevation-test.msix'
Copy-Item $built.FullName $package

$certificate = Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert |
    Where-Object { $_.Subject -eq $subject -and $_.NotAfter -gt (Get-Date) } |
    Select-Object -First 1
if (-not $certificate) {
    $certificate = New-SelfSignedCertificate -Type CodeSigningCert -Subject $subject `
        -CertStoreLocation Cert:\CurrentUser\My -KeyUsage DigitalSignature `
        -KeyExportPolicy NonExportable -NotAfter (Get-Date).AddMonths(6)
    Write-Host "Made the certificate '$subject' ($($certificate.Thumbprint))."
}

$kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$signTool = Get-ChildItem $kits -Directory -Filter '10.*' -ErrorAction Ignore |
    Sort-Object { [version]$_.Name } -Descending |
    ForEach-Object { foreach ($tools in $hostArchitecture, 'x64', 'x86') { Join-Path $_.FullName "$tools\signtool.exe" } } |
    Where-Object { Test-Path $_ } |
    Select-Object -First 1
if (-not $signTool) { throw "signtool.exe was not found under $kits. Install the Windows SDK." }

# No timestamp: that would send the signature to a server, and the certificate does
# not outlive the trial anyway.
& $signTool sign /sha1 $certificate.Thumbprint /fd SHA256 $package | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'Signing failed.' }

Export-Certificate -Cert $certificate -FilePath (Join-Path $output 'stagehand-ui-access-test.cer') | Out-Null
Copy-Item (Join-Path $PSScriptRoot 'install-elevation-test.ps1') $output

Write-Host "Built $output"
Write-Host 'Copy that folder to the machine to try it on and run install-elevation-test.ps1 there, as administrator.'
