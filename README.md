# Stagehand

Small desktop tools that stay out of the way. Stagehand runs in the background, lives in
the system tray, and hosts a set of tools you can switch on and off.

It is at an early stage: the tools are being ported in one at a time.

## Tools

- **Laser Pointer** – draw a fading trail on screen with the mouse or a pen while
  presenting. Press Win+Shift+L to turn it on, then hold the left mouse button to draw.
- **Presenter Window** – mirrors a window into one you can share in a call, with the
  laser trail on it, so viewers see the trail without you sharing the whole screen. Point
  at a window and press Win+Ctrl+Shift+W, then share "Presenter Window" in the call.
  Win+Ctrl+Shift+Q stops it.
- **Taskbar Switch** – moves the Windows taskbar to a different edge when the keyboard is
  detached or folded away. Off until you switch it on.

## Building

Stagehand is written in Rust with a [Slint](https://slint.dev) user interface, and
currently supports Windows only.

```
cargo run -p stagehand
```

Starting Stagehand opens its settings. Starting it again while it is running brings the
settings back to the front. `--background` starts it in the tray without opening them.
They are kept in `%APPDATA%\Stagehand\settings.json` and the log in
`%LOCALAPPDATA%\Stagehand\logs`.

Stagehand starts at sign-in from the `Run` registry key. With "Run as administrator" on
as well, and `stagehand.exe` under Program Files, it uses a scheduled task named
`Stagehand at sign-in for <user>` instead, which Windows starts with an administrator's
rights without asking. Anywhere else any program could replace `stagehand.exe` and have
those rights, so there Windows asks at sign-in as well. Switching either setting off
removes the task again; when Stagehand is not running as administrator, Windows asks
first.

## Packaging for the Microsoft Store

```
packaging\build-msix.ps1
```

builds `target\msix\Stagehand_<version>_<architecture>.msix` from the manifest and logos
in `packaging`. It needs the Windows SDK for `makeappx.exe` and `makepri.exe`.

- **For a Store release**, pass the identity Partner Center shows under Product identity:
  `-IdentityName`, `-Publisher` and `-PublisherDisplayName`. The package is not signed;
  the Store signs what is submitted to it.
- **To try the packaged app on your own machine**, add `-Register`. Windows will not
  install an unsigned package, so this registers the layout folder directly, which
  needs Developer Mode. `Get-AppxPackage -Name Stagehand.Development | Remove-AppxPackage`
  removes it again.

Packaged, Stagehand starts at sign-in through the package's startup task instead of the
`Run` registry key, and Windows keeps its settings and log in the package's own folder
under `%LOCALAPPDATA%\Packages`, unless a copy outside a package made the folders
first, which the package then shares. The first time a window is shared, Windows asks
whether Stagehand may capture without its yellow outline.

"Run as administrator" takes the restricted capability `allowElevation` in a package,
which `build-msix.ps1 -AllowElevation` declares. The Store decides on it when it
certifies each submission, from the package and the justification given with it. The
release workflow declares it unless
`ALLOW_ELEVATION` at its top says `'false'`, and Stagehand from a package without it
does not offer the setting, but says where to get the installer, which always has it.
From a package that declares it, Stagehand starts at sign-in from a scheduled task named
`Stagehand at sign-in for <user> (<package family name>)`, with the package's own
startup task on behind it, which asks once and repairs the task after an update.
`packaging\build-elevation-test.ps1` builds such a package signed with a test
certificate, to install on one machine with the `install-elevation-test.ps1` it comes
with. A package registered with `-Register` cannot show this: it is not installed under
Program Files\WindowsApps.

## The installer

```
packaging\build-installer.ps1
```

builds `target\installer\Stagehand_<version>_<architecture>_setup.exe` with
[Inno Setup 6](https://jrsoftware.org/isinfo.php). It installs Stagehand under Program
Files, which is where "Run as administrator" can start it at sign-in without Windows
asking. It is not signed, so Windows warns about an unknown publisher when it is run.

Outside the Store, Stagehand asks GitHub shortly after it starts, and once a day while it runs, whether a newer release is out
(Settings > General > Check for updates). An installed copy offers to install it: it
downloads that release's installer, checks it against the SHA-256 GitHub gives for it,
and runs it, which takes an administrator's rights once. The installer replaces the
running copy and starts the new one. The program on its own only points at the release.

## winget

The `Release` workflow sends each release to [winget](https://github.com/microsoft/winget-pkgs)
as `Sundews.Stagehand`, with [Komac](https://github.com/russellbanks/Komac). That needs,
once:

1. A classic personal access token with the `public_repo` scope, stored in this
   repository as the secret `WINGET_TOKEN`. Komac opens the pull request from a fork of
   winget-pkgs under the token's account, which it makes if there is none.
2. The first version submitted by hand, after a release has the installers attached:
   `komac new Sundews.Stagehand --version <version> --urls <x64 installer URL> <arm64 installer URL> --submit`.
   It asks for the rest, such as the description and the licence.

Microsoft's checks then merge the pull request, which can take a few days. Without the
secret, the workflow skips this step with a warning.
## Releasing

1. Set the new version in `Cargo.toml` and get that onto `main`.
2. Publish a release on GitHub with the tag `v<version>`, such as `v0.2.0`.

The `Release` workflow then builds both architectures and attaches to the release, for
each one, the Store package, the installer and the program on its own. It stops if the tag and the
version in `Cargo.toml` differ. Running the workflow by hand from the Actions tab does
the same build without attaching anything, to check beforehand that a release will work.

The packages carry the Store identity, which is set at the top of
`.github\workflows\release.yml`. Submitting them to the Store is done by hand in Partner
Center: upload both `.msix` files to one submission.

## Icons

The logo is drawn in `assets\logo.svg`, with a bolder `assets\logo-small.svg` for
sizes of 32 pixels and under. After changing either, run

```
assets\make-icons.ps1
```

which renders them with Microsoft Edge into the package logos in `packaging\Assets`
and the program, notification area and window icons in `crates\stagehand\assets`.
Those files are checked in, so a build does not need to run it.

## Layout

| Crate | Contents |
|---|---|
| `crates/stagehand-core` | Plugin contract, plugin host and settings storage; no OS or UI dependencies |
| `crates/stagehand-platform` | Operating system integration: single instance, start at sign-in, paths |
| `crates/presenter-window` | The Presenter Window plugin: window capture, the mirror and its outline |
| `crates/taskbar-switch` | The Taskbar Switch plugin |
| `crates/laser-pointer` | The Laser Pointer plugin: trail model, overlay, mouse and pen input |
| `crates/stagehand` | The application: tray icon, settings window and log |
| `packaging` | The Microsoft Store package: manifest, logos and build script |
| `assets` | The logo drawings and the script that makes the icon files from them |

Tools are plugins compiled into the application and registered in
`crates/stagehand/src/plugins.rs`.

## Licence

Stagehand's source code is released under the [MIT licence](LICENSE).

The user interface is built with Slint, used under the
[GNU General Public License, version 3](LICENSES/GPL-3.0-only.txt). The program as
built and distributed, from GitHub, the Microsoft Store or winget, contains Slint and
is therefore distributed under GPL-3.0-only. The installer and the Store package carry
both licences next to `stagehand.exe`. Code taken from this repository on its own stays
under MIT.
