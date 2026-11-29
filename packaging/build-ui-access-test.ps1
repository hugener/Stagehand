<#
.SYNOPSIS
    Builds a copy of Stagehand with UI Access, for trying it on one machine.

.DESCRIPTION
    Windows keeps the mouse and the pen over a program run as administrator, such as
    Task Manager, from programs with fewer rights, so the laser pointer draws nothing
    there. A program with UI Access is let past that. Windows only starts such a program
    when it is signed by someone the machine trusts and installed under Program Files.

    This builds stagehand.exe with UI Access, signs it with a certificate made for the
    purpose, and puts it in target\ui-access-test\<architecture> together with the
    public half of the certificate and install-ui-access-test.ps1, which is what is run
    on the machine it is tried on.

    The certificate is made once, in the certificate store of the current user, and is
    named "Stagehand UI Access Test". Its private half never leaves this machine. Any
    machine that is made to trust it trusts everything signed with it, so it is for
    trying things out and nothing else: remove it again with
        Get-ChildItem Cert:\CurrentUser\My | Where-Object Subject -eq 'CN=Stagehand UI Access Test' | Remove-Item

    This is not how a release is made. A Store release would ask for UI Access in the
    package manifest and be signed by the Store.

.PARAMETER Architecture
    x64 or arm64: the architecture of the machine it is tried on. Defaults to the
    architecture of this machine.

.EXAMPLE
    packaging\build-ui-access-test.ps1 -Architecture arm64
#>
[CmdletBinding()]
param(
    [ValidateSet('x64', 'arm64')]
    [string]$Architecture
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
$target = @{ x64 = 'x86_64-pc-windows-msvc'; arm64 = 'aarch64-pc-windows-msvc' }[$Architecture]

# A target folder of its own: a program with UI Access does not start from where it is
# built, and must never be mistaken for the ordinary build and packaged in its place.
$targetFolder = Join-Path $root 'target\ui-access'
Push-Location $root
try {
    & cargo build --release --locked -p stagehand --features ui-access --target $target --target-dir $targetFolder
    if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }
}
finally { Pop-Location }

$output = Join-Path $root "target\ui-access-test\$Architecture"
if (Test-Path $output) { Remove-Item $output -Recurse -Force }
New-Item $output -ItemType Directory -Force | Out-Null
$executable = Join-Path $output 'stagehand.exe'
Copy-Item (Join-Path $targetFolder "$target\release\stagehand.exe") $executable

$certificate = Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert |
    Where-Object { $_.Subject -eq $subject -and $_.NotAfter -gt (Get-Date) } |
    Select-Object -First 1
if (-not $certificate) {
    $certificate = New-SelfSignedCertificate -Type CodeSigningCert -Subject $subject `
        -CertStoreLocation Cert:\CurrentUser\My -KeyUsage DigitalSignature `
        -KeyExportPolicy NonExportable -NotAfter (Get-Date).AddMonths(6)
    Write-Host "Made the certificate '$subject' ($($certificate.Thumbprint))."
}

# The signing tool comes with the Windows SDK; the newest one installed is used.
$kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$signTool = Get-ChildItem $kits -Directory -Filter '10.*' -ErrorAction Ignore |
    Sort-Object { [version]$_.Name } -Descending |
    ForEach-Object { foreach ($tools in $hostArchitecture, 'x64', 'x86') { Join-Path $_.FullName "$tools\signtool.exe" } } |
    Where-Object { Test-Path $_ } |
    Select-Object -First 1
if (-not $signTool) { throw "signtool.exe was not found under $kits. Install the Windows SDK." }

# No timestamp: that would send the signature to a server, and the certificate does
# not outlive the trial anyway.
& $signTool sign /sha1 $certificate.Thumbprint /fd SHA256 $executable | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'Signing failed.' }

Export-Certificate -Cert $certificate -FilePath (Join-Path $output 'stagehand-ui-access-test.cer') | Out-Null
Copy-Item (Join-Path $PSScriptRoot 'install-ui-access-test.ps1') $output

Write-Host "Built $output"
Write-Host 'Copy that folder to the machine to try it on and run install-ui-access-test.ps1 there, as administrator.'
