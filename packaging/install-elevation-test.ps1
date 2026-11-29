<#
.SYNOPSIS
    Installs, or removes, the package of Stagehand made by build-elevation-test.ps1.

.DESCRIPTION
    Run it as administrator, from the folder it came in, on the machine to try it on.

    Installing does two things, both of which -Remove undoes:
      - makes this machine trust the certificate the package is signed with
        (stagehand-ui-access-test.cer, added to the machine's trusted root authorities);
      - installs the package, Stagehand.ElevationTest, for the user signed in.

    Trusting the certificate means this machine trusts everything signed with it, so
    remove it again when the trial is over.

    It stops every Stagehand that is running first, the one from the Store included:
    the one started first keeps the shortcuts. Turn off starting at sign-in in the
    Store one, or it is the one that starts at the next sign-in.

    The package keeps its own settings, so its shortcuts have to be set again.

.PARAMETER Remove
    Removes the package, the task it may have made to start at sign-in, and the trust
    in the certificate.

.EXAMPLE
    .\install-elevation-test.ps1

.EXAMPLE
    .\install-elevation-test.ps1 -Remove
#>
#Requires -RunAsAdministrator
[CmdletBinding()]
param([switch]$Remove)

$ErrorActionPreference = 'Stop'
$subject = 'CN=Stagehand UI Access Test'
$name = 'Stagehand.ElevationTest'

function Stop-Stagehand {
    $running = Get-Process stagehand -ErrorAction Ignore
    if ($running) {
        $running | Stop-Process -Force
        $running | Wait-Process -Timeout 10 -ErrorAction Ignore
    }
}

if ($Remove) {
    Stop-Stagehand
    # Only this package's task: the copy from the Store has one of its own.
    foreach ($installed in Get-AppxPackage -Name $name) {
        Get-ScheduledTask -TaskPath '\' -ErrorAction Ignore |
            Where-Object TaskName -eq "Stagehand at sign-in for $env:USERNAME ($($installed.PackageFamilyName))" |
            Unregister-ScheduledTask -Confirm:$false
    }
    Get-AppxPackage -Name $name | Remove-AppxPackage
    Get-ChildItem Cert:\LocalMachine\Root |
        Where-Object Subject -eq $subject |
        Remove-Item
    Write-Host 'Removed the package, its sign-in task and the certificate.'
    return
}

$certificate = Join-Path $PSScriptRoot 'stagehand-ui-access-test.cer'
$package = Join-Path $PSScriptRoot 'Stagehand-elevation-test.msix'
foreach ($file in $certificate, $package) {
    if (-not (Test-Path $file)) { throw "There is no $file. Run this from the folder it came in." }
}

Stop-Stagehand
Import-Certificate -FilePath $certificate -CertStoreLocation Cert:\LocalMachine\Root | Out-Null
# A newer version is installed over the one there, as an update from the Store would
# be, which moves it to a folder of its own. The same version again is put back from
# scratch.
try {
    Add-AppxPackage -Path $package -ForceApplicationShutdown
}
catch {
    Get-AppxPackage -Name $name | Remove-AppxPackage
    Add-AppxPackage -Path $package
}
$installed = Get-AppxPackage -Name $name
if (-not $installed) { throw 'Windows did not install the package.' }
Write-Host "Installed $($installed.PackageFullName) in $($installed.InstallLocation)"
Write-Host 'Start "Stagehand Elevation Test" from the Start menu.'
