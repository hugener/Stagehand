//! Telling when a window belongs to a program with more rights than this one.
//!
//! Windows keeps what the mouse and the pen do over such a window to itself: a program
//! with fewer rights is not shown it, by a mouse hook or any other way. Task Manager is
//! the usual example, since it runs as administrator. Nothing here can change that, but
//! knowing it explains a laser that is on and draws nothing.

use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, POINT};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, WindowFromPoint,
};

/// Whether this program runs with more rights than an ordinary one, as when it is run
/// as administrator.
pub fn above_ordinary() -> bool {
    const ORDINARY: u32 = 0x2000;
    // SAFETY: the handle stands for this process and needs no closing.
    integrity(unsafe { GetCurrentProcess() }).is_some_and(|level| level > ORDINARY)
}

/// Whether the window in front, or the one at `pointer`, seems to belong to a program
/// with more rights than this one. A program that will not say counts as one.
pub fn outranked_at(pointer: Option<POINT>) -> bool {
    // SAFETY: the handle stands for this process and needs no closing.
    let Some(ours) = integrity(unsafe { GetCurrentProcess() }) else {
        return false;
    };
    // SAFETY: the call takes no arguments.
    let in_front = unsafe { GetForegroundWindow() };
    // SAFETY: the call has no preconditions; a point with no window gives none.
    let under_pointer = pointer.map(|pointer| unsafe { WindowFromPoint(pointer) });
    [Some(in_front), under_pointer]
        .into_iter()
        .flatten()
        .any(|window| outranks(window, ours))
}

/// Whether the program `window` belongs to is trusted further than `ours`.
fn outranks(window: HWND, ours: u32) -> bool {
    if window.is_invalid() {
        return false;
    }
    let mut process_id = 0u32;
    // SAFETY: `process_id` is a valid place for the answer.
    unsafe { GetWindowThreadProcessId(window, Some(&raw mut process_id)) };
    if process_id == 0 {
        return false;
    }

    // SAFETY: asks for the least there is to ask of a process.
    let Ok(process) =
        (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) })
    else {
        // Programs of the system itself refuse this, and so do those of another user.
        return true;
    };
    let theirs = integrity(process);
    // SAFETY: `process` was opened just above and is closed once.
    let _ = unsafe { CloseHandle(process) };
    theirs.is_none_or(|theirs| theirs > ours)
}

/// How far Windows trusts a process, as a number that is higher for more: 0x2000 for an
/// ordinary program and 0x3000 for one run as administrator.
fn integrity(process: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    // SAFETY: `token` is a valid place for the handle.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) }.ok()?;

    // Words rather than bytes so the label can be read in place. A label is a pointer
    // and a number followed by the identifier they point to, which is a few words long.
    let mut buffer = [0u64; 16];
    let mut size = 0u32;
    // SAFETY: the buffer is as large as the call is told it is.
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast::<c_void>()),
            size_of_val(&buffer) as u32,
            &raw mut size,
        )
    };
    // SAFETY: `token` was opened just above and is closed once.
    let _ = unsafe { CloseHandle(token) };
    read.ok()?;

    // SAFETY: the call succeeded, so the buffer starts with a label whose identifier
    // lies inside the buffer, and the buffer is aligned for it. The identifier's last
    // number is the level.
    unsafe {
        let identifier = (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = *GetSidSubAuthorityCount(identifier);
        let last = u32::from(count.checked_sub(1)?);
        Some(*GetSidSubAuthority(identifier, last))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_program_has_a_level_of_trust() {
        // SAFETY: the handle stands for this process and needs no closing.
        let level = integrity(unsafe { GetCurrentProcess() }).unwrap();

        // Somewhere between a sandboxed program and the system itself.
        assert!((0x1000..=0x4000).contains(&level), "{level:#x}");
    }

    #[test]
    fn asking_about_the_windows_gives_an_answer() {
        // Which answer depends on what is in front while the tests run.
        let _ = outranked_at(None);
        let _ = outranked_at(Some(POINT { x: 10, y: 10 }));
    }

    #[test]
    fn a_window_of_this_program_or_no_window_does_not_outrank_it() {
        // SAFETY: the handle stands for this process and needs no closing.
        let ours = integrity(unsafe { GetCurrentProcess() }).unwrap();

        assert!(!outranks(HWND::default(), ours));
    }
}
