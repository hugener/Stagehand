<#
.SYNOPSIS
    Builds the installer of Stagehand for the GitHub release.

.DESCRIPTION
    Builds stagehand.exe and packs it with Inno Setup into
    target\installer\Stagehand_<version>_<architecture>_setup.exe, which installs it
    under Program Files with a Start menu entry and an uninstaller.

    It needs Inno Setup 6 (https://jrsoftware.org/isinfo.php) for ISCC.exe.

    The installer is not signed, so Windows warns about an unknown publisher when it is
    run. Signing it is a matter of signing stagehand.exe before this runs with
    -SkipBuild, and the installer after.

.PARAMETER Architecture
    x64 or arm64. Defaults to the architecture of this machine.

.PARAMETER SkipBuild
    Pack the stagehand.exe that is already built instead of building it.

.EXAMPLE
    packaging\build-installer.ps1
#>
[CmdletBinding()]
param(
    [ValidateSet('x64', 'arm64')]
    [string]$Architecture,
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent

$hostArchitecture = switch ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture) {
    'X64' { 'x64' }
    'Arm64' { 'arm64' }
    default { throw "Stagehand cannot be built on a $_ machine." }
}
if (-not $Architecture) { $Architecture = $hostArchitecture }

$cargo = Get-Content (Join-Path $root 'Cargo.toml') -Raw
if ($cargo -notmatch '(?ms)^\[workspace\.package\].*?^version\s*=\s*"(\d+\.\d+\.\d+)"') {
    throw 'Could not find the version in Cargo.toml.'
}
$version = $Matches[1]

# The same folders as build-msix.ps1, so one build serves both.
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

$compiler = @(
    (Get-Command ISCC.exe -ErrorAction Ignore).Source
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $compiler) { throw 'ISCC.exe was not found. Install Inno Setup 6 from https://jrsoftware.org/isinfo.php.' }

# An x64 program also runs on ARM, an ARM one only there.
$allowed = @{ x64 = 'x64compatible'; arm64 = 'arm64' }[$Architecture]
$output = Join-Path $root 'target\installer'
New-Item $output -ItemType Directory -Force | Out-Null

& $compiler /Qp "/DVersion=$version" "/DArchitecture=$Architecture" "/DAllowed=$allowed" `
    "/DSource=$executable" "/DOutput=$output" (Join-Path $PSScriptRoot 'installer.iss')
if ($LASTEXITCODE -ne 0) { throw 'Making the installer failed.' }
Write-Host "Made $(Join-Path $output "Stagehand_${version}_${Architecture}_setup.exe")"
