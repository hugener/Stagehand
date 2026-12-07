; The installer for the GitHub release, built with Inno Setup by build-installer.ps1,
; which passes Version, Architecture, Allowed, Source and Output.
;
; It puts Stagehand under Program Files. That is what lets "Run as administrator" start
; it at sign-in without Windows asking: Stagehand only sets that up from where nobody but
; an administrator can replace the program.

#ifndef Version
  #error Run build-installer.ps1, which says which version this is.
#endif

[Setup]
; Never to be changed: it is how an update finds the installation it replaces.
AppId={{6E2B6C1D-52B1-4A0E-9C1B-7D3B3D1C6A54}
AppName=Stagehand
AppVersion={#Version}
AppVerName=Stagehand {#Version}
AppPublisher=Sundews
AppPublisherURL=https://github.com/hugener/Stagehand
AppSupportURL=https://github.com/hugener/Stagehand/issues
DefaultDirName={autopf}\Stagehand
; Not for the user to change: anywhere else, starting as administrator at sign-in is off.
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed={#Allowed}
ArchitecturesInstallIn64BitMode={#Allowed}
OutputDir={#Output}
OutputBaseFilename=Stagehand_{#Version}_{#Architecture}_setup
SetupIconFile=..\crates\stagehand\assets\stagehand.ico
UninstallDisplayIcon={app}\stagehand.exe
UninstallDisplayName=Stagehand
LicenseFile=licence-notice.txt
; Shown before the next page asks whether to check for updates, which is what it
; describes.
InfoBeforeFile=privacy-notice.txt
; The same product name and version on everything that is signed.
VersionInfoProductName=Stagehand
VersionInfoDescription=Stagehand installer
VersionInfoVersion={#Version}
VersionInfoProductVersion={#Version}
VersionInfoCompany=Sundews
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
; A running Stagehand is in the way of replacing it, and has no window to ask.
CloseApplications=force
RestartApplications=no

[Tasks]
; On unless unticked. An update, run silently, keeps the answer given the last time.
Name: "updatecheck"; Description: "Check GitHub for a newer version when Stagehand starts and once a day"

[Files]
Source: "{#Source}"; DestDir: "{app}"; DestName: "stagehand.exe"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\LICENSES\GPL-3.0-only.txt"; DestDir: "{app}"; Flags: ignoreversion

[Registry]
; The answer, for every user of this computer. Stagehand goes by it until a user
; switches checking on or off in its settings.
Root: HKLM; Subkey: "Software\Stagehand"; ValueType: dword; ValueName: "CheckForUpdates"; ValueData: 1; Tasks: updatecheck; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Stagehand"; ValueType: dword; ValueName: "CheckForUpdates"; ValueData: 0; Tasks: not updatecheck; Flags: uninsdeletevalue uninsdeletekeyifempty

[Icons]
Name: "{autoprograms}\Stagehand"; Filename: "{app}\stagehand.exe"

[Run]
; As the user and not as the installer: started with the installer's rights it would
; run as administrator whatever its settings say.
Filename: "{app}\stagehand.exe"; Description: "Start Stagehand"; Flags: nowait postinstall skipifsilent runasoriginaluser
; A silent run, as when Stagehand updates itself or winget installs it, starts nothing:
; Stagehand starts the new copy itself, with the rights it had.

[UninstallDelete]
; What an update Stagehand ran as administrator left behind: the installer it was
; started from, which could not be removed while it ran.
Type: filesandordirs; Name: "{app}\Stagehand update *"

[UninstallRun]
; This copy only: one from the Store may be running too, under the same name.
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; \
  Parameters: "-NoProfile -Command ""Get-Process stagehand -ErrorAction Ignore | Where-Object Path -eq '{app}\stagehand.exe' | Stop-Process -Force"""; \
  Flags: runhidden; RunOnceId: "StopStagehand"
; Takes away starting at sign-in for the account the uninstaller runs as, which is the
; one that gave the administrator's rights: its entry in the Run key and its task.
; Nothing would be left to start.
Filename: "{app}\stagehand.exe"; Parameters: "--sign-in off"; Flags: runhidden; RunOnceId: "SignInOff"
; The task of every other user who had Stagehand start as administrator, which only an
; administrator can remove. The tasks of copies from the Store end in their package's
; name in brackets and are left alone. Another user's entry in the Run key is out of
; reach: it stays, starting nothing, until that user takes it out of Startup apps.
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; \
  Parameters: "-NoProfile -Command ""Get-ScheduledTask -TaskPath '\' -ErrorAction Ignore | Where-Object {{ $_.TaskName -like 'Stagehand at sign-in for *' -and $_.TaskName -notlike '*)' } | Unregister-ScheduledTask -Confirm:$false"""; \
  Flags: runhidden; RunOnceId: "RemoveSignInTasks"
