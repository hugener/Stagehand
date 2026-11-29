//! What Windows lets this process do, for the log.
//!
//! Windows keeps the mouse and the pen over a program run as administrator from
//! programs with fewer rights. Which side of that Stagehand is on explains a laser
//! pointer that is on and draws nothing, and cannot be seen from the outside.

use std::ffi::c_void;
use std::io;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_INFORMATION_CLASS,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenElevationType, TokenIntegrityLevel,
    TokenUIAccess, TokenUser,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

/// How a process stands to the rights of an administrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevation {
    /// The account has those rights and this process was started without them. It can
    /// be started again with them, after Windows has asked.
    Available,
    /// This process has them.
    Elevated,
    /// The account does not have them to give, or Windows does not hold them back.
    /// Asking would mean signing in as somebody else, with somebody else's settings.
    Unavailable,
}

/// How this process stands to the rights of an administrator.
pub fn elevation() -> Elevation {
    let mut buffer = [0u64; 16];
    if read_token(TokenElevationType, &mut buffer).is_none() {
        return Elevation::Unavailable;
    }
    // The answer is a 32-bit number at the start of the buffer.
    elevation_from_type(buffer[0] as u32)
}

/// The numbers Windows gives a token: 2 for all of an administrator's rights and 3 for
/// the same account with them held back. 1 is an account with nothing held back, which
/// is either not an administrator or one on a machine that never asks.
fn elevation_from_type(elevation_type: u32) -> Elevation {
    match elevation_type {
        2 => Elevation::Elevated,
        3 => Elevation::Available,
        _ => Elevation::Unavailable,
    }
}

/// Starts this program again with the rights of an administrator, handing it
/// `arguments`. Windows asks the user first; an error is what comes back when the
/// answer is no. The caller is expected to stop once this has worked.
pub fn restart_elevated(arguments: &[String]) -> io::Result<()> {
    let executable = HSTRING::from(launch_target()?.as_os_str());
    let arguments = HSTRING::from(arguments.join(" "));
    // SAFETY: every string is nul-terminated and outlives the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            &executable,
            &arguments,
            None,
            SW_SHOWNORMAL,
        )
    };
    // What comes back is not a handle but a number, which says it worked when it is
    // more than 32.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Runs this program with the rights of an administrator, handing it `arguments`, and
/// waits for it to finish. Windows asks the user first; an error is what comes back
/// when the answer is no, and when the program says it failed.
pub fn run_elevated_and_wait(arguments: &[String]) -> io::Result<()> {
    let executable = HSTRING::from(launch_target()?.as_os_str());
    let arguments = HSTRING::from(arguments.join(" "));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(executable.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: `info` is filled in as the call expects, and every string it points to
    // outlives the call.
    unsafe { ShellExecuteExW(&raw mut info) }?;
    let process = info.hProcess;
    if process.is_invalid() {
        return Err(io::Error::other("Windows did not say what it started"));
    }
    let mut code = 1u32;
    // SAFETY: `process` was handed over by the call above and is closed once, after it
    // has been waited for and asked how it ended.
    let ended = unsafe {
        WaitForSingleObject(process, INFINITE);
        let ended = GetExitCodeProcess(process, &raw mut code);
        let _ = CloseHandle(process);
        ended
    };
    ended?;
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "Stagehand run as administrator failed with code {code}"
        )))
    }
}

/// What to start this program again by: the package's command when it runs from one,
/// so the new process is in the package too, and otherwise the program itself.
fn launch_target() -> io::Result<std::path::PathBuf> {
    if !crate::package::is_packaged() {
        return std::env::current_exe();
    }
    // Started by its path, a package's program would run outside the package, with
    // none of its settings, and could take another copy's start at sign-in for its own.
    crate::package::alias().ok_or_else(|| {
        io::Error::other(
            "the package's command is not there to start Stagehand again by; it may be \
             switched off under Settings > Apps > Advanced app settings > App execution aliases",
        )
    })
}

/// Whether this process has UI Access, which lets it see and hold back input over the
/// windows of programs with more rights than its own. `None` when Windows will not say.
pub fn has_ui_access() -> Option<bool> {
    let mut buffer = [0u64; 16];
    read_token(TokenUIAccess, &mut buffer)?;
    // The answer is a 32-bit number at the start of the buffer.
    Some(buffer[0] as u32 != 0)
}

/// The text form of the identifier of the user this process runs for, such as
/// `S-1-5-21-…`. `None` when Windows will not say.
pub fn user_sid() -> Option<String> {
    let mut buffer = [0u64; 16];
    read_token(TokenUser, &mut buffer)?;
    let mut text = PWSTR::null();
    // SAFETY: the call succeeded, so the buffer starts with the user, whose identifier
    // lies inside the buffer, and the buffer is aligned for it. The text Windows makes
    // of it is read once and freed once.
    unsafe {
        let identifier = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        ConvertSidToStringSidW(identifier, &raw mut text).ok()?;
        let sid = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        sid
    }
}

/// How far Windows trusts this process, in words. `None` when Windows will not say.
pub fn trust_level() -> Option<&'static str> {
    let mut buffer = [0u64; 16];
    read_token(TokenIntegrityLevel, &mut buffer)?;
    // SAFETY: the call succeeded, so the buffer starts with a label whose identifier
    // lies inside the buffer, and the buffer is aligned for it. The identifier's last
    // number is the level.
    let level = unsafe {
        let identifier = (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = *GetSidSubAuthorityCount(identifier);
        let last = u32::from(count.checked_sub(1)?);
        *GetSidSubAuthority(identifier, last)
    };
    Some(trust_level_name(level))
}

fn trust_level_name(level: u32) -> &'static str {
    match level {
        0..0x2000 => "fewer than an ordinary program",
        0x2000 => "those of an ordinary program",
        0x2001..0x3000 => "more than an ordinary program, less than an administrator",
        0x3000..0x4000 => "those of an administrator",
        _ => "those of the system",
    }
}

/// Reads one piece of information about this process into `buffer`, which is made of
/// words so that what is read can be looked at in place.
fn read_token(class: TOKEN_INFORMATION_CLASS, buffer: &mut [u64; 16]) -> Option<()> {
    let mut token = HANDLE::default();
    // SAFETY: the process handle stands for this process and needs no closing, and
    // `token` is a valid place for the handle.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) }.ok()?;
    let mut size = 0u32;
    // SAFETY: the buffer is as large as the call is told it is.
    let read = unsafe {
        GetTokenInformation(
            token,
            class,
            Some(buffer.as_mut_ptr().cast::<c_void>()),
            size_of_val(buffer) as u32,
            &raw mut size,
        )
    };
    // SAFETY: `token` was opened just above and is closed once.
    let _ = unsafe { CloseHandle(token) };
    read.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_says_what_this_process_may_do() {
        // The tests are not run with UI Access: that takes a signed program under
        // Program Files.
        assert_eq!(has_ui_access(), Some(false));
        assert!(trust_level().is_some());
        assert!(user_sid().is_some_and(|sid| sid.starts_with("S-1-5-")));
    }

    #[test]
    fn only_an_administrator_held_back_can_be_started_again_with_more() {
        assert_eq!(elevation_from_type(1), Elevation::Unavailable);
        assert_eq!(elevation_from_type(2), Elevation::Elevated);
        assert_eq!(elevation_from_type(3), Elevation::Available);
        assert_eq!(elevation_from_type(0), Elevation::Unavailable);
    }

    #[test]
    fn every_level_has_a_name() {
        assert_eq!(trust_level_name(0x1000), "fewer than an ordinary program");
        assert_eq!(trust_level_name(0x2000), "those of an ordinary program");
        assert_eq!(
            trust_level_name(0x2010),
            "more than an ordinary program, less than an administrator"
        );
        assert_eq!(trust_level_name(0x3000), "those of an administrator");
        assert_eq!(trust_level_name(0x4000), "those of the system");
    }
}
