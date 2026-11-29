//! What Windows lets this process do, for the log.
//!
//! Windows keeps the mouse and the pen over a program run as administrator from
//! programs with fewer rights. Which side of that Stagehand is on explains a laser
//! pointer that is on and draws nothing, and cannot be seen from the outside.

use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_INFORMATION_CLASS,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel, TokenUIAccess,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Whether this process has UI Access, which lets it see and hold back input over the
/// windows of programs with more rights than its own. `None` when Windows will not say.
pub fn has_ui_access() -> Option<bool> {
    let mut buffer = [0u64; 16];
    read_token(TokenUIAccess, &mut buffer)?;
    // The answer is a 32-bit number at the start of the buffer.
    Some(buffer[0] as u32 != 0)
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
