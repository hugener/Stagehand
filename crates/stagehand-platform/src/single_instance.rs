//! Keeping Stagehand to one running process per signed-in user.
//!
//! The first process to start owns a named event. A later process finds the event
//! already there, can signal it to ask the first one to come forward, and exits.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::thread;

use windows::Win32::Foundation::{CloseHandle, HLOCAL, LocalFree};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::HSTRING;
use windows::core::w;

pub enum Instance {
    /// No other instance is running; this process is the one that stays.
    Primary(PrimaryInstance),
    /// Another instance is already running.
    Secondary(SecondaryInstance),
}

pub struct PrimaryInstance {
    event: Arc<OwnedHandle>,
}

pub struct SecondaryInstance {
    // `None` when the running instance has more rights than this one and Windows will
    // not let it be spoken to.
    event: Option<OwnedHandle>,
}

/// Claims the single instance slot for `app_id`, or finds out that it is taken.
///
/// The slot is per sign-in session, so two users signed in to the same machine each get
/// their own Stagehand.
pub fn acquire(app_id: &str) -> io::Result<Instance> {
    let name = HSTRING::from(format!(r"Local\{app_id}.SingleInstance"));
    // An instance run as administrator makes the slot out of reach of one that is not,
    // unless it says otherwise: then a start from the Start menu could neither take
    // the slot nor ask the running instance to come forward. So the slot is open to
    // anyone signed in, at the level of an ordinary program. It is in the namespace of
    // this sign-in session, which nobody else's programs see.
    let descriptor = SecurityDescriptor::parse(w!("D:(A;;0x1F0003;;;AU)S:(ML;;NW;;;ME)"));
    let attributes = descriptor.as_ref().map(|descriptor| SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0.0,
        bInheritHandle: false.into(),
    });
    // SAFETY: `name` is a valid, nul-terminated wide string, and the attributes and the
    // descriptor they point to, when there are any, outlive the call.
    let handle = match unsafe {
        CreateEventW(
            attributes.as_ref().map(std::ptr::from_ref),
            false,
            false,
            &name,
        )
    } {
        Ok(handle) => handle,
        // The slot is taken by an instance run as administrator by an older version,
        // which one that is not may not touch. It is running all the same.
        Err(error) if error.code() == ERROR_ACCESS_DENIED.to_hresult() => {
            return Ok(Instance::Secondary(SecondaryInstance { event: None }));
        }
        Err(error) => return Err(error.into()),
    };
    // SAFETY: reading the calling thread's last error has no preconditions. It still
    // holds the result of CreateEventW, which sets ERROR_ALREADY_EXISTS when it opened
    // an existing event instead of creating one.
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    // SAFETY: `handle` was just returned by CreateEventW, is valid, and is owned by
    // nothing else.
    let event = unsafe { OwnedHandle::from_raw_handle(handle.0) };

    Ok(if already_exists {
        Instance::Secondary(SecondaryInstance { event: Some(event) })
    } else {
        Instance::Primary(PrimaryInstance {
            event: Arc::new(event),
        })
    })
}

impl PrimaryInstance {
    /// Calls `on_activate` every time another instance asks this one to come forward.
    ///
    /// The callback runs on a background thread that lives as long as the process.
    pub fn on_activate(&self, on_activate: impl Fn() + Send + 'static) -> io::Result<()> {
        // The thread shares ownership of the event so the handle stays open for as long
        // as it is waiting on it, whatever happens to `self`.
        let event = Arc::clone(&self.event);
        thread::Builder::new()
            .name("single-instance".to_owned())
            .spawn(move || {
                loop {
                    // SAFETY: `event` keeps the handle open for the duration of the wait.
                    let result = unsafe { WaitForSingleObject(raw(&event), INFINITE) };
                    if result != WAIT_OBJECT_0 {
                        break;
                    }
                    on_activate();
                }
            })?;
        Ok(())
    }
}

impl SecondaryInstance {
    /// Asks the instance that is already running to come forward.
    pub fn activate_primary(&self) -> io::Result<()> {
        // Windows only lets the process the user just started take the foreground.
        // That is this one, so it hands the right on; otherwise the running instance's
        // window would only flash in the taskbar. Failing to is harmless.
        // SAFETY: the call takes no pointers and has no preconditions.
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        let Some(event) = &self.event else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Stagehand is already running as administrator",
            ));
        };
        // SAFETY: `event` is an open event handle.
        unsafe { SetEvent(raw(event)) }.map_err(io::Error::from)
    }
}

/// Waits for the process `process_id` to end, for at most `timeout`. Returns at once
/// when there is no such process.
pub fn wait_for_exit(process_id: u32, timeout: std::time::Duration) {
    // SAFETY: asks only to wait for the process.
    let Ok(process) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, process_id) }) else {
        return;
    };
    let milliseconds = u32::try_from(timeout.as_millis()).unwrap_or(INFINITE - 1);
    // SAFETY: `process` was opened just above and is closed once, after the wait.
    unsafe {
        WaitForSingleObject(process, milliseconds);
        let _ = CloseHandle(process);
    }
}

/// A security descriptor made from its text form, freed when dropped.
struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

impl SecurityDescriptor {
    fn parse(text: windows::core::PCWSTR) -> Option<Self> {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the text is a nul-terminated constant and `descriptor` a valid place
        // for the result, which is freed in `drop`.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text,
                SDDL_REVISION_1,
                &raw mut descriptor,
                None,
            )
        }
        .ok()?;
        Some(Self(descriptor))
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: the memory was allocated by the conversion above and is freed once.
        let _ = unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    HANDLE(handle.as_raw_handle())
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    fn unique_id(test: &str) -> String {
        format!("Stagehand.Tests.{test}.{}", std::process::id())
    }

    #[test]
    fn second_acquire_is_secondary_and_can_activate_the_first() {
        let id = unique_id("activate");
        let Instance::Primary(primary) = acquire(&id).unwrap() else {
            panic!("the first instance should be the primary one");
        };
        let (sender, receiver) = mpsc::channel();
        primary
            .on_activate(move || {
                let _ = sender.send(());
            })
            .unwrap();

        let Instance::Secondary(secondary) = acquire(&id).unwrap() else {
            panic!("the second instance should be secondary");
        };
        secondary.activate_primary().unwrap();

        receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("the primary instance should have been activated");
    }

    #[test]
    fn a_secondary_that_does_not_activate_leaves_the_primary_alone() {
        let id = unique_id("quiet");
        let Instance::Primary(primary) = acquire(&id).unwrap() else {
            panic!("the first instance should be the primary one");
        };
        let (sender, receiver) = mpsc::channel();
        primary
            .on_activate(move || {
                let _ = sender.send(());
            })
            .unwrap();

        let second = acquire(&id).unwrap();
        assert!(matches!(second, Instance::Secondary(_)));
        drop(second);

        assert!(receiver.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn waiting_for_a_process_that_is_not_there_returns_at_once() {
        let started = std::time::Instant::now();
        wait_for_exit(u32::MAX - 3, Duration::from_secs(10));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn different_ids_do_not_see_each_other() {
        let first = acquire(&unique_id("one")).unwrap();
        let second = acquire(&unique_id("two")).unwrap();

        assert!(matches!(first, Instance::Primary(_)));
        assert!(matches!(second, Instance::Primary(_)));
    }
}
