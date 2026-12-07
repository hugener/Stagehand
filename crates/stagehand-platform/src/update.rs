//! Finding out whether a newer Stagehand has been released on GitHub, and fetching its
//! installer.
//!
//! Everything goes through Windows' own HTTP and hashing, so that checking for updates
//! adds no library to the program. What is fetched is the public list of releases; no
//! more is sent than any web browser sends to ask for it.

use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use windows::Win32::Foundation::{CloseHandle, HWND, NTSTATUS};
use windows::Win32::Networking::WinHttp::{
    URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_INTERNET_SCHEME_HTTPS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest,
};
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, GetProcessId};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};
use windows_registry::LOCAL_MACHINE;

/// Where releases are published.
const RELEASES: &str = "https://api.github.com/repos/hugener/Stagehand/releases/latest";

/// The installer's identity, as installer.iss gives it. Windows lists an installation
/// made by it under this key.
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{6E2B6C1D-52B1-4A0E-9C1B-7D3B3D1C6A54}_is1";

/// The newest release.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    /// As in Cargo.toml, such as `0.1.5`.
    pub version: String,
    /// The release's page, for reading what changed or downloading by hand.
    pub page: String,
    /// The installer for this machine's architecture, when the release has one.
    pub installer: Option<Installer>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Installer {
    pub name: String,
    pub url: String,
    /// As lowercase hexadecimal. GitHub works it out itself when the file is uploaded.
    pub sha256: Option<String>,
}

/// Asks GitHub for the newest release. Takes as long as the network does, so it is for a
/// thread of its own.
pub fn latest_release() -> io::Result<Release> {
    let body = get(RELEASES)?;
    let json: Value = serde_json::from_slice(&body).map_err(io::Error::other)?;
    parse_release(&json, ARCHITECTURE)
        .ok_or_else(|| io::Error::other("GitHub's answer did not describe a release"))
}

/// The architecture installers are named after.
const ARCHITECTURE: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x64"
};

fn parse_release(json: &Value, architecture: &str) -> Option<Release> {
    let version = json["tag_name"]
        .as_str()?
        .trim_start_matches('v')
        .to_owned();
    parse_version(&version)?;
    let page = json["html_url"].as_str()?.to_owned();
    let wanted = format!("Stagehand_{version}_{architecture}_setup.exe");
    let installer = json["assets"].as_array().and_then(|assets| {
        assets
            .iter()
            .find(|asset| asset["name"].as_str() == Some(wanted.as_str()))
            .and_then(|asset| {
                Some(Installer {
                    name: wanted.clone(),
                    url: asset["browser_download_url"].as_str()?.to_owned(),
                    sha256: asset["digest"]
                        .as_str()
                        .and_then(|digest| digest.strip_prefix("sha256:"))
                        .map(str::to_ascii_lowercase),
                })
            })
    });
    Some(Release {
        version,
        page,
        installer,
    })
}

fn parse_version(version: &str) -> Option<(u32, u32, u32)> {
    let mut parts = version.split('.').map(|part| part.parse::<u32>().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

/// Whether `candidate` is a later version than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

/// Whether this copy was put where it is by Stagehand's installer, which can then be run
/// again to update it. Copies from the Store, and the program on its own, are not.
pub fn installed_by_installer() -> bool {
    let Ok(executable) = std::env::current_exe() else {
        return false;
    };
    LOCAL_MACHINE
        .open(UNINSTALL_KEY)
        .and_then(|key| key.get_string("InstallLocation"))
        .is_ok_and(|location| same_folder(Path::new(&location), &executable))
}

/// Where installer.iss writes what was chosen when installing, for every user.
const INSTALLATION_KEY: &str = r"Software\Stagehand";
const CHECK_FOR_UPDATES_VALUE: &str = "CheckForUpdates";

/// Whether checking for updates was left on when Stagehand was installed. The installer
/// asks, and a user who has not chosen in Stagehand itself goes by its answer. A copy the
/// installer did not put in place, or one installed before it asked, checks.
pub fn installation_checks_for_updates() -> bool {
    !installed_by_installer()
        || LOCAL_MACHINE
            .open(INSTALLATION_KEY)
            .and_then(|key| key.get_u32(CHECK_FOR_UPDATES_VALUE))
            .ok()
            != Some(0)
}

fn same_folder(location: &Path, executable: &Path) -> bool {
    let (Ok(location), Some(Ok(folder))) = (
        location.canonicalize(),
        executable.parent().map(Path::canonicalize),
    ) else {
        return false;
    };
    location == folder
}

/// An installer that was downloaded, checked, and is held open so that nothing can
/// change or replace it until it has been started. Removed again when dropped, if it
/// can be by then.
pub struct Downloaded {
    path: PathBuf,
    // Opened to read and to be read by others only: while it is open nobody can write
    // to the file, or delete or rename it.
    held: Option<File>,
}

impl Drop for Downloaded {
    fn drop(&mut self) {
        self.held = None;
        let _ = std::fs::remove_file(&self.path);
        if let Some(folder) = self.path.parent() {
            let _ = std::fs::remove_dir(folder);
        }
    }
}

/// Fetches `installer` and checks it is the file GitHub was given. Takes as long as the
/// network does.
///
/// It is written to a folder made for it with a name nobody can guess, which is under
/// Program Files when this runs as administrator, where only an administrator can write,
/// and checked again through the handle that then keeps it from being changed.
pub fn download(installer: &Installer) -> io::Result<Downloaded> {
    let Some(expected) = &installer.sha256 else {
        return Err(io::Error::other(
            "the release does not say what its installer should be, so it cannot be checked",
        ));
    };
    let bytes = get(&installer.url)?;
    check(&bytes, expected)?;

    let base = if crate::rights::elevation() == crate::rights::Elevation::Elevated {
        std::env::current_exe()?
            .parent()
            .ok_or_else(|| io::Error::other("the program is in no folder"))?
            .to_path_buf()
    } else {
        std::env::temp_dir()
    };
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let folder = base.join(format!("Stagehand update {}-{unique}", std::process::id()));
    // Made here, so it is not one that was put in the way.
    std::fs::create_dir(&folder)?;
    let path = folder.join(&installer.name);
    let mut downloaded = Downloaded { path, held: None };

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(&downloaded.path)?;
    file.write_all(&bytes)?;
    drop(file);

    let mut held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(&downloaded.path)?;
    let mut written = Vec::with_capacity(bytes.len());
    held.read_to_end(&mut written)?;
    check(&written, expected)?;
    downloaded.held = Some(held);
    Ok(downloaded)
}

/// Removes the folders earlier updates were downloaded to. The installer that ran from
/// one could not be removed while it ran, which is right after.
pub fn remove_leftovers() {
    let mut places = vec![std::env::temp_dir()];
    if crate::rights::elevation() == crate::rights::Elevation::Elevated
        && let Some(folder) = std::env::current_exe()
            .ok()
            .and_then(|executable| executable.parent().map(Path::to_path_buf))
    {
        places.push(folder);
    }
    for place in places {
        let Ok(entries) = std::fs::read_dir(&place) else {
            continue;
        };
        for entry in entries.flatten() {
            let is_ours = entry
                .file_name()
                .to_string_lossy()
                .starts_with("Stagehand update ");
            // Only folders this made: a link is not followed into wherever it points.
            if is_ours && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

fn check(bytes: &[u8], expected: &str) -> io::Result<()> {
    let actual = sha256(bytes)?;
    if actual == expected {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "the installer is not the one released (SHA-256 {actual} instead of {expected})"
        )))
    }
}

/// Runs a downloaded installer to update this copy in place, without its pages, and
/// has this program started again once it is done. Windows asks for an administrator's
/// rights first; an error is what comes back when the answer is no. The caller is
/// expected to stop right after, so the installer can replace it.
///
/// The installer does not start Stagehand itself: it may run as another account, the
/// one whose password was given to Windows. The new copy is started by a small waiter
/// with this process's own rights, and so runs as this one did.
pub fn run_installer(downloaded: &Downloaded) -> io::Result<()> {
    let file = HSTRING::from(downloaded.path.as_os_str());
    let arguments = HSTRING::from("/SILENT /SUPPRESSMSGBOXES /NORESTART");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `info` is filled in as the call expects, and every string it points to
    // outlives the call.
    unsafe { ShellExecuteExW(&raw mut info) }?;
    if info.hProcess.is_invalid() {
        return Err(io::Error::other("Windows did not say what it started"));
    }
    // SAFETY: the handle was handed over by the call above and is closed once.
    let installer = unsafe {
        let id = GetProcessId(info.hProcess);
        let _ = CloseHandle(info.hProcess);
        id
    };
    start_after(installer)
}

/// Starts this program again, in the background, once the process `installer` has
/// ended, by way of a hidden PowerShell that inherits this process's rights.
fn start_after(installer: u32) -> io::Result<()> {
    let executable = std::env::current_exe()?;
    let executable = executable.display().to_string().replace('\'', "''");
    let script = format!(
        "Wait-Process -Id {installer} -ErrorAction SilentlyContinue; \
         if (Test-Path -LiteralPath '{executable}') {{ \
         Start-Process -FilePath '{executable}' -ArgumentList '--background' }}"
    );
    let powershell = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .map(drop)
}
/// Opens `url` in the user's browser.
pub fn open_in_browser(url: &str) -> io::Result<()> {
    let url = HSTRING::from(url);
    // SAFETY: every string is nul-terminated and outlives the call.
    let result =
        unsafe { ShellExecuteW(None::<HWND>, w!("open"), &url, None, None, SW_SHOWNORMAL) };
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn sha256(bytes: &[u8]) -> io::Result<String> {
    let mut digest = [0u8; 32];
    // SAFETY: the algorithm handle is a constant Windows provides, and the output is as
    // long as a SHA-256 digest.
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut digest) };
    if status != NTSTATUS(0) {
        return Err(io::Error::other(format!(
            "Windows could not work out a SHA-256 ({:#x})",
            status.0
        )));
    }
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// One open handle of Windows' HTTP stack, closed when dropped.
struct Handle(*mut c_void);

impl Handle {
    fn new(handle: *mut c_void) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by Windows' HTTP stack and is closed once.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// Fetches `url`, which must be https, following redirects, and returns its body when
/// the answer is a success.
fn get(url: &str) -> io::Result<Vec<u8>> {
    let wide: Vec<u16> = url.encode_utf16().collect();
    let mut parts = URL_COMPONENTS {
        dwStructSize: size_of::<URL_COMPONENTS>() as u32,
        // Asked for, so that Windows says where each part is in `wide`.
        dwHostNameLength: u32::MAX,
        dwUrlPathLength: u32::MAX,
        dwExtraInfoLength: u32::MAX,
        ..Default::default()
    };
    // SAFETY: `parts` is set up for the call, and the pointers it is given back point
    // into `wide`, which outlives every use of them below.
    unsafe { WinHttpCrackUrl(&wide, 0, &raw mut parts) }?;
    if parts.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS {
        return Err(io::Error::other("only https is fetched"));
    }
    // SAFETY: as above, each part lies within `wide`, at the length Windows gave.
    let (host, path) = unsafe {
        let host =
            std::slice::from_raw_parts(parts.lpszHostName.0, parts.dwHostNameLength as usize);
        let path = std::slice::from_raw_parts(parts.lpszUrlPath.0, parts.dwUrlPathLength as usize);
        let extra =
            std::slice::from_raw_parts(parts.lpszExtraInfo.0, parts.dwExtraInfoLength as usize);
        (
            HSTRING::from_wide(host),
            HSTRING::from_wide(&[path, extra].concat()),
        )
    };

    let agent = HSTRING::from(format!("Stagehand/{}", env!("CARGO_PKG_VERSION")));
    // SAFETY: every string is nul-terminated and outlives the calls; each handle is
    // closed when its value is dropped, the request first.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            &agent,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        let connection = Handle::new(WinHttpConnect(session.0, &host, parts.nPort, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &path,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        // GitHub's API wants to be told which version of it is meant.
        let headers: Vec<u16> =
            "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n"
                .encode_utf16()
                .collect();
        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;

        let mut status = 0u32;
        let mut size = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast::<c_void>()),
            &raw mut size,
            std::ptr::null_mut(),
        )?;
        if status != 200 {
            return Err(io::Error::other(format!("{url} answered {status}")));
        }

        let mut body = Vec::new();
        loop {
            let mut available = 0u32;
            WinHttpQueryDataAvailable(request.0, &raw mut available)?;
            if available == 0 {
                break;
            }
            let start = body.len();
            body.resize(start + available as usize, 0);
            let mut read = 0u32;
            WinHttpReadData(
                request.0,
                body[start..].as_mut_ptr().cast::<c_void>(),
                available,
                &raw mut read,
            )?;
            body.truncate(start + read as usize);
        }
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release_json() -> Value {
        serde_json::json!({
            "tag_name": "v0.1.5",
            "html_url": "https://github.com/hugener/Stagehand/releases/tag/v0.1.5",
            "assets": [
                { "name": "Stagehand_0.1.5_x64.msix", "browser_download_url": "https://example.invalid/a" },
                {
                    "name": "Stagehand_0.1.5_x64_setup.exe",
                    "browser_download_url": "https://example.invalid/x64",
                    "digest": "sha256:ABCDEF"
                },
                {
                    "name": "Stagehand_0.1.5_arm64_setup.exe",
                    "browser_download_url": "https://example.invalid/arm64"
                }
            ]
        })
    }

    #[test]
    fn a_release_gives_its_version_page_and_installer_for_this_architecture() {
        let release = parse_release(&release_json(), "x64").unwrap();
        assert_eq!(release.version, "0.1.5");
        assert_eq!(
            release.page,
            "https://github.com/hugener/Stagehand/releases/tag/v0.1.5"
        );
        let installer = release.installer.unwrap();
        assert_eq!(installer.name, "Stagehand_0.1.5_x64_setup.exe");
        assert_eq!(installer.url, "https://example.invalid/x64");
        assert_eq!(installer.sha256.as_deref(), Some("abcdef"));

        let arm = parse_release(&release_json(), "arm64").unwrap();
        assert_eq!(arm.installer.unwrap().sha256, None);
    }

    #[test]
    fn a_release_without_an_installer_still_has_a_page() {
        let mut json = release_json();
        json["assets"] = serde_json::json!([]);
        let release = parse_release(&json, "x64").unwrap();
        assert_eq!(release.installer, None);
    }

    #[test]
    fn a_tag_that_is_not_a_version_is_not_a_release() {
        let mut json = release_json();
        json["tag_name"] = Value::from("nightly");
        assert_eq!(parse_release(&json, "x64"), None);
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("0.1.4", "0.1.4"));
        assert!(!is_newer("0.1.3", "0.1.4"));
        assert!(!is_newer("0.1", "0.0.1"));
        assert!(!is_newer("0.1.4.1", "0.1.4"));
    }

    #[test]
    fn sha256_is_the_standard_one() {
        assert_eq!(
            sha256(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn this_copy_was_not_installed_by_the_installer() {
        assert!(!installed_by_installer());
    }

    /// Asks GitHub itself, so it is left out unless asked for:
    /// `cargo test -p stagehand-platform -- --ignored latest`.
    #[test]
    #[ignore = "needs the network"]
    fn the_latest_release_can_be_read() {
        let release = latest_release().unwrap();
        assert!(parse_version(&release.version).is_some());
        assert!(
            release
                .page
                .starts_with("https://github.com/hugener/Stagehand/")
        );
    }

    #[test]
    fn only_https_is_fetched() {
        assert!(get("http://example.invalid/").is_err());
    }
}
