<#
.SYNOPSIS
    Installs, or removes, the copy of Stagehand with UI Access made by
    build-ui-access-test.ps1.

.DESCRIPTION
    Run it as administrator, from the folder it came in, on the machine to try it on.

    Installing does two things, both of which -Remove undoes:
      - makes this machine trust the certificate the program is signed with
        (stagehand-ui-access-test.cer, added to the machine's trusted root authorities);
      - copies stagehand.exe to "C:\Program Files\Stagehand UI Access Test".

    Trusting the certificate means this machine trusts every program signed with it,
    so remove it again when the trial is over.

    It then stops every other Stagehand that is running, the one from the Store
    included, and starts this one. The two can run side by side, and the one that was
    started first keeps the shortcuts, so with the Store one running it is the Store
    one that answers the pen. The Store one starts again at the next sign-in; run this
    script again then, or stop it by hand.

    This copy keeps its own settings, so its shortcuts have to be set again.

.PARAMETER Remove
    Removes the program and stops trusting the certificate.

.EXAMPLE
    .\install-ui-access-test.ps1

.EXAMPLE
    .\install-ui-access-test.ps1 -Remove
#>
#Requires -RunAsAdministrator
[CmdletBinding()]
param([switch]$Remove)

$ErrorActionPreference = 'Stop'
$subject = 'CN=Stagehand UI Access Test'
$folder = Join-Path $env:ProgramFiles 'Stagehand UI Access Test'
$installed = Join-Path $folder 'stagehand.exe'

if ($Remove) {
    $running = Get-Process stagehand -ErrorAction Ignore | Where-Object { $_.Path -eq $installed }
    if ($running) {
        $running | Stop-Process -Force
        $running | Wait-Process -Timeout 10 -ErrorAction Ignore
    }
    # The certificate first: it is what must not be left behind if the folder cannot
    # be removed.
    Get-ChildItem Cert:\LocalMachine\Root |
        Where-Object Subject -eq $subject |
        Remove-Item
    if (Test-Path $folder) { Remove-Item $folder -Recurse -Force }
    Write-Host 'Removed the program and the certificate.'
    return
}

$certificate = Join-Path $PSScriptRoot 'stagehand-ui-access-test.cer'
$executable = Join-Path $PSScriptRoot 'stagehand.exe'
foreach ($file in $certificate, $executable) {
    if (-not (Test-Path $file)) { throw "There is no $file. Run this from the folder it came in." }
}

# Every Stagehand, the installed test copy included: it cannot be replaced while it
# runs, and any other one would keep the shortcuts to itself.
$running = Get-Process stagehand -ErrorAction Ignore
if ($running) {
    $running | Stop-Process -Force
    $running | Wait-Process -Timeout 10 -ErrorAction Ignore
}

Import-Certificate -FilePath $certificate -CertStoreLocation Cert:\LocalMachine\Root | Out-Null
New-Item $folder -ItemType Directory -Force | Out-Null
Copy-Item $executable $installed -Force

$signature = Get-AuthenticodeSignature $installed
if ($signature.Status -ne 'Valid') {
    throw "Windows does not accept the signature of $installed ($($signature.Status)), so it will not start."
}
Write-Host "Installed $installed"

# Started through Explorer, as a click on it would: started from this administrator
# window it would not be the same as the one the user starts.
$log = Join-Path $env:LOCALAPPDATA 'Stagehand\logs\stagehand.log'
$before = if (Test-Path $log) { (Get-Content $log).Count } else { 0 }
Start-Process explorer.exe -ArgumentList "`"$installed`""
Start-Sleep -Seconds 5
$lines = @(if (Test-Path $log) { Get-Content $log })
# Stagehand starts a new log when the old one has grown large.
if ($lines.Count -ge $before) { $lines = @($lines | Select-Object -Skip $before) }
Write-Host 'Started it. What it says about itself:'
$lines | Where-Object { $_ -match 'UI Access|shortcut' } | ForEach-Object { Write-Host "    $($_ -replace '^\S+ \S+ \S+\s+\[[^\]]+\] ', '')" }
if ($lines -match 'could not register') {
    Write-Warning 'A shortcut could not be registered: something else still has it. The laser will not answer it.'
}
elseif (-not ($lines -match 'pen shortcut is')) {
    Write-Host 'No pen shortcut is set in this copy yet: set it in its settings.'
}
