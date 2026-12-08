<#
.SYNOPSIS
    Builds the Stagehand package for the Microsoft Store.

.DESCRIPTION
    Builds stagehand.exe, lays it out next to the package manifest and the logos, and
    packs that into an .msix file under target\msix.

    The package is not signed. The Store signs what is submitted to it, so nothing more
    is needed for a Store release. Windows will not install an unsigned package, so to
    try the packaged app on this machine use -Register, which registers the layout
    folder directly. That needs Developer Mode (Settings > System > For developers).

.PARAMETER Architecture
    x64 or arm64. Defaults to the architecture of this machine.

.PARAMETER IdentityName
    The package identity name. For a Store release, use the value shown in Partner
    Center under Product identity.

.PARAMETER Publisher
    The package publisher. For a Store release, use the "CN=..." value shown in Partner
    Center under Product identity.

.PARAMETER PublisherDisplayName
    The publisher name shown to users. For a Store release, use the value shown in
    Partner Center under Product identity.

.PARAMETER Version
    The package version, as four numbers. Defaults to the version in Cargo.toml with a
    fourth number of 0, which the Store requires.

.PARAMETER SkipBuild
    Package the stagehand.exe that is already built instead of building it.

.PARAMETER Register
    Register the layout folder as an installed app for the current user, replacing a
    previous registration. Remove it again with:
        Get-AppxPackage -Name <IdentityName> | Remove-AppxPackage

.PARAMETER DisplayName
    The name shown in the Start menu and in Windows' list of what starts at sign-in.
    Defaults to Stagehand; a test package gets another, so it is not mistaken for the
    one from the Store.

.PARAMETER AllowElevation
    Declare the restricted capability allowElevation and a command to start the package
    by, which makes Stagehand offer "Run as administrator" from the package. The Store
    decides on the capability when it certifies a submission, so a Store release may
    declare it, as the release workflow does unless told not to. A package installed
    some other way, as by build-elevation-test.ps1, can declare it too.

.EXAMPLE
    packaging\build-msix.ps1 -Register

.EXAMPLE
    packaging\build-msix.ps1 -IdentityName 12345Publisher.Stagehand -Publisher 'CN=0A1B2C3D-...' -PublisherDisplayName 'Publisher'
#>
[CmdletBinding()]
param(
    [ValidateSet('x64', 'arm64')]
    [string]$Architecture,
    [string]$IdentityName = 'Stagehand.Development',
    [string]$Publisher = 'CN=Stagehand Development',
    [string]$PublisherDisplayName = 'Stagehand Development',
    [ValidatePattern('^\d+\.\d+\.\d+\.\d+$')]
    [string]$Version,
    [switch]$SkipBuild,
    [switch]$Register,
    [string]$DisplayName = 'Stagehand',
    [switch]$AllowElevation
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent

$hostArchitecture = switch ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture) {
    'X64' { 'x64' }
    'Arm64' { 'arm64' }
    default { throw "Stagehand cannot be packaged on a $_ machine." }
}
if (-not $Architecture) { $Architecture = $hostArchitecture }

if (-not $Version) {
    $cargo = Get-Content (Join-Path $root 'Cargo.toml') -Raw
    if ($cargo -notmatch '(?ms)^\[workspace\.package\].*?^version\s*=\s*"(\d+\.\d+\.\d+)"') {
        throw 'Could not find the version in Cargo.toml.'
    }
    $Version = "$($Matches[1]).0"
}

# Building for the architecture of this machine uses the ordinary target folder, so the
# build is shared with everyday development. Any other architecture gets its own.
$target = @{ x64 = 'x86_64-pc-windows-msvc'; arm64 = 'aarch64-pc-windows-msvc' }[$Architecture]
$crossBuild = $Architecture -ne $hostArchitecture
$releaseFolder = if ($crossBuild) { "target\$target\release" } else { 'target\release' }
$executable = Join-Path $root "$releaseFolder\stagehand.exe"

if (-not $SkipBuild) {
    $arguments = @('build', '--release', '--locked', '-p', 'stagehand')
    if ($crossBuild) { $arguments += @('--target', $target) }
    Push-Location $root
    try {
        & cargo @arguments
        if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }
    }
    finally { Pop-Location }
}
if (-not (Test-Path $executable)) {
    throw "There is no $executable. Run without -SkipBuild to build it."
}

$output = Join-Path $root 'target\msix'
$layout = Join-Path $output "layout-$Architecture"
if (Test-Path $layout) { Remove-Item $layout -Recurse -Force }
New-Item (Join-Path $layout 'Assets') -ItemType Directory -Force | Out-Null

Copy-Item $executable $layout
Copy-Item (Join-Path $PSScriptRoot 'Assets\*.png') (Join-Path $layout 'Assets')
# The licences the program is distributed under go with it.
Copy-Item (Join-Path $root 'LICENSE') (Join-Path $layout 'LICENSE.txt')
Copy-Item (Join-Path $root 'LICENSES\GPL-3.0-only.txt') $layout

$manifest = Get-Content (Join-Path $PSScriptRoot 'AppxManifest.xml') -Raw
# What a package that may run as administrator declares on top of the rest. These are
# markup, so they go in as they are, before the values, which are escaped.
$elevationAlias = @'

        <!--
          A command to start the package by. Starting Stagehand again as administrator
          goes through it, which keeps the new process in the package.
        -->
        <uap5:Extension Category="windows.appExecutionAlias" Executable="stagehand.exe" EntryPoint="Windows.FullTrustApplication">
          <uap5:AppExecutionAlias>
            <uap5:ExecutionAlias Alias="stagehand.exe" />
          </uap5:AppExecutionAlias>
        </uap5:Extension>
'@
$elevationCapability = @'

    <!--
      Lets "Run as administrator" in Stagehand's settings start it again with an
      administrator's rights, after Windows has asked.
    -->
    <rescap:Capability Name="allowElevation" />
'@
$manifest = $manifest.Replace('{{ElevationAlias}}', $(if ($AllowElevation) { $elevationAlias.TrimEnd() } else { '' }))
$manifest = $manifest.Replace('{{ElevationCapability}}', $(if ($AllowElevation) { $elevationCapability.TrimEnd() } else { '' }))
$values = @{
    IdentityName         = $IdentityName
    Publisher            = $Publisher
    PublisherDisplayName = $PublisherDisplayName
    Version              = $Version
    Architecture         = $Architecture
    DisplayName          = $DisplayName
}
foreach ($name in $values.Keys) {
    $manifest = $manifest.Replace("{{$name}}", [Security.SecurityElement]::Escape($values[$name]))
}
if ($manifest -match '\{\{\w+\}\}') { throw "The manifest still has a placeholder: $($Matches[0])" }
# Without a byte order mark, which the packaging tool reads as part of the document.
[IO.File]::WriteAllText((Join-Path $layout 'AppxManifest.xml'), $manifest, [Text.UTF8Encoding]::new($false))

# The packaging tool comes with the Windows SDK; the newest one installed is used.
$kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
# Not every SDK has the tool built for ARM, where the x64 one runs just as well.
$makeAppx = Get-ChildItem $kits -Directory -Filter '10.*' -ErrorAction Ignore |
    Sort-Object { [version]$_.Name } -Descending |
    ForEach-Object { foreach ($tools in $hostArchitecture, 'x64', 'x86') { Join-Path $_.FullName "$tools\makeappx.exe" } } |
    Where-Object { Test-Path $_ } |
    Select-Object -First 1
if (-not $makeAppx) { throw "makeappx.exe was not found under $kits. Install the Windows SDK." }
$makePri = Join-Path (Split-Path $makeAppx -Parent) 'makepri.exe'
if (-not (Test-Path $makePri)) { throw "makepri.exe was not found next to $makeAppx." }

# An index of the logos, without which Windows only knows the files the manifest names
# and not the versions of each at other sizes and for the taskbar, which it then makes
# by scaling and puts on a plate of colour.
$priConfig = Join-Path $output "priconfig-$Architecture.xml"
& $makePri createconfig /cf $priConfig /dq en-US /pv 10.0.0 /o | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'Making the resource index configuration failed.' }
& $makePri new /pr $layout /cf $priConfig /mn (Join-Path $layout 'AppxManifest.xml') /of (Join-Path $layout 'resources.pri') /o | Out-Null
if ($LASTEXITCODE -ne 0) {
    & $makePri new /pr $layout /cf $priConfig /mn (Join-Path $layout 'AppxManifest.xml') /of (Join-Path $layout 'resources.pri') /o
    throw 'Making the resource index failed.'
}

$package = Join-Path $output "Stagehand_${Version}_$Architecture.msix"
& $makeAppx pack /d $layout /p $package /o | Out-Null
if ($LASTEXITCODE -ne 0) {
    # Run again with its output shown, which says what is wrong with the package.
    & $makeAppx pack /d $layout /p $package /o
    throw 'Packing failed.'
}
Write-Host "Packaged $package"

if ($Register) {
    if ($crossBuild) { throw "A $Architecture package cannot be registered on this $hostArchitecture machine." }
    # Windows refuses to register a changed manifest over one of the same version, so an
    # earlier registration made this way is removed first. An installed copy from the
    # Store is not a development registration and is left alone.
    Get-AppxPackage -Name $IdentityName |
        Where-Object IsDevelopmentMode |
        Remove-AppxPackage
    Add-AppxPackage -Register (Join-Path $layout 'AppxManifest.xml') -ForceApplicationShutdown
    Write-Host "Registered $IdentityName for the current user. Start it from the Start menu."
}
