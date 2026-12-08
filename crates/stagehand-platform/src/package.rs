//! Whether Stagehand runs from an installed package, as it does when it comes from the
//! Microsoft Store, and what that changes.
//!
//! A packaged app is still an ordinary desktop program, but a few things are done
//! through the package instead of directly: starting at sign-in is one of them.

use std::io;
use std::path::PathBuf;
use std::sync::OnceLock;

use windows::ApplicationModel::Activation::ActivationKind;
use windows::ApplicationModel::{AppInstance, StartupTask, StartupTaskState};
use windows::Win32::Foundation::{APPMODEL_ERROR_NO_PACKAGE, ERROR_SUCCESS};
use windows::Win32::Storage::Packaging::Appx::{
    GetCurrentPackageFamilyName, GetCurrentPackageFullName,
};
use windows::core::{PWSTR, h};

/// The startup task declared in the package manifest. The two have to match.
const STARTUP_TASK_ID: &windows::core::HSTRING = h!("StagehandStartup");

pub fn is_packaged() -> bool {
    let mut length = 0u32;
    // SAFETY: with no buffer the call only reports whether there is a package and how
    // long its name is.
    unsafe { GetCurrentPackageFullName(&mut length, None) != APPMODEL_ERROR_NO_PACKAGE }
}

/// Whether this start is the package's startup task running at sign-in, as opposed to
/// the user opening the app. Only meaningful when packaged; a startup task cannot be
/// given a command line to tell the two apart by.
pub fn started_at_sign_in() -> bool {
    is_packaged()
        && AppInstance::GetActivatedEventArgs()
            .and_then(|arguments| arguments.Kind())
            .is_ok_and(|kind| kind == ActivationKind::StartupTask)
}

/// Whether this runs from a package that may ask for an administrator's rights: one
/// whose manifest declares the `allowElevation` capability, as one built with
/// `build-msix.ps1 -AllowElevation` does. A package that does not leaves running as
/// administrator and the task that starts it so at sign-in alone. The Store certifies
/// the capability for each submission, so its package may come either way.
pub fn may_elevate() -> bool {
    static DECLARED: OnceLock<bool> = OnceLock::new();
    is_packaged()
        && *DECLARED.get_or_init(|| {
            // The manifest lies next to the program in an installed package.
            std::env::current_exe()
                .ok()
                .and_then(|executable| {
                    std::fs::read_to_string(executable.with_file_name("AppxManifest.xml")).ok()
                })
                .is_some_and(|manifest| declares_elevation(&manifest))
        })
}

fn declares_elevation(manifest: &str) -> bool {
    manifest.contains(r#"Capability Name="allowElevation""#)
}

/// The command this package can be started by, when it has one: a start by its path
/// may leave out the package, and with it where the settings are kept. The one in the
/// package's own folder, so that it is this package's and no other's.
pub fn alias() -> Option<PathBuf> {
    if !may_elevate() {
        return None;
    }
    let alias = PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
        .join(r"Microsoft\WindowsApps")
        .join(family_name()?)
        .join(ALIAS);
    // Not a file but a link to the package, which cannot be followed from outside it.
    std::fs::symlink_metadata(&alias).is_ok().then_some(alias)
}

/// The command declared in the package manifest, when it declares one.
const ALIAS: &str = "stagehand.exe";

/// The name the package goes by whatever its version, when this runs from one.
pub(crate) fn family_name() -> Option<String> {
    let mut buffer = [0u16; 256];
    let mut length = buffer.len() as u32;
    // SAFETY: the buffer is as long as the call is told it is.
    let result =
        unsafe { GetCurrentPackageFamilyName(&mut length, Some(PWSTR(buffer.as_mut_ptr()))) };
    if result != ERROR_SUCCESS {
        return None;
    }
    // The length counts the nul at the end.
    let length = (length as usize).saturating_sub(1).min(buffer.len());
    String::from_utf16(&buffer[..length]).ok()
}

/// Whether this is a package's program started by its path, outside the package: it
/// then has none of the package's settings, and is not what the package would do.
pub fn started_outside_package() -> bool {
    !is_packaged()
        && std::env::current_exe().is_ok_and(|path| {
            path.to_string_lossy()
                .to_lowercase()
                .contains(r"\windowsapps\")
        })
}

fn startup_task() -> io::Result<StartupTask> {
    Ok(StartupTask::GetAsync(STARTUP_TASK_ID)?.join()?)
}

fn is_on(state: StartupTaskState) -> bool {
    state == StartupTaskState::Enabled || state == StartupTaskState::EnabledByPolicy
}

/// Why a startup task in `state` cannot be switched on from here, if it cannot.
fn refusal(state: StartupTaskState) -> Option<&'static str> {
    if state == StartupTaskState::DisabledByUser {
        // Windows keeps the user's own choice and lets nobody else overrule it.
        Some(
            "starting at sign-in was turned off in Windows; turn it back on under \
             Settings > Apps > Startup",
        )
    } else if state == StartupTaskState::DisabledByPolicy {
        Some("starting at sign-in is turned off by your organisation")
    } else {
        None
    }
}

/// What Windows says about starting at sign-in, in words for the log. `None` when not
/// packaged, where there is no startup task to ask about.
pub fn startup_task_state() -> Option<String> {
    if !is_packaged() {
        return None;
    }
    Some(match startup_task().and_then(|task| Ok(task.State()?)) {
        Ok(state) => state_name(state).to_owned(),
        Err(error) => format!("unknown ({error})"),
    })
}

fn state_name(state: StartupTaskState) -> &'static str {
    match state {
        StartupTaskState::Disabled => "off",
        StartupTaskState::DisabledByUser => "turned off in Windows",
        StartupTaskState::Enabled => "on",
        StartupTaskState::DisabledByPolicy => "turned off by policy",
        StartupTaskState::EnabledByPolicy => "turned on by policy",
        _ => "in a state this version does not know",
    }
}

pub(crate) fn startup_task_enabled() -> bool {
    startup_task()
        .and_then(|task| Ok(task.State()?))
        .is_ok_and(is_on)
}

pub(crate) fn set_startup_task_enabled(enabled: bool) -> io::Result<()> {
    let task = startup_task()?;
    if !enabled {
        return Ok(task.Disable()?);
    }
    let state = task.RequestEnableAsync()?.join()?;
    match refusal(state) {
        Some(reason) => Err(io::Error::other(reason)),
        None if is_on(state) => Ok(()),
        None => Err(io::Error::other(
            "Windows did not turn on starting at sign-in",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_do_not_run_from_a_package() {
        assert!(!is_packaged());
        assert!(!started_at_sign_in());
    }

    #[test]
    fn only_a_manifest_that_declares_it_lets_a_package_elevate() {
        assert!(declares_elevation(
            r#"<rescap:Capability Name="runFullTrust" /><rescap:Capability Name="allowElevation" />"#
        ));
        assert!(!declares_elevation(
            r#"<rescap:Capability Name="runFullTrust" /> <!-- no allowElevation here -->"#
        ));
        assert!(!may_elevate());
    }

    #[test]
    fn only_enabled_states_count_as_on() {
        assert!(is_on(StartupTaskState::Enabled));
        assert!(is_on(StartupTaskState::EnabledByPolicy));
        assert!(!is_on(StartupTaskState::Disabled));
        assert!(!is_on(StartupTaskState::DisabledByUser));
        assert!(!is_on(StartupTaskState::DisabledByPolicy));
    }

    #[test]
    fn there_is_no_startup_task_to_describe_outside_a_package() {
        assert_eq!(startup_task_state(), None);
        assert_eq!(state_name(StartupTaskState::Enabled), "on");
        assert_eq!(
            state_name(StartupTaskState::DisabledByUser),
            "turned off in Windows"
        );
    }

    #[test]
    fn a_choice_made_in_windows_cannot_be_overruled() {
        assert!(refusal(StartupTaskState::DisabledByUser).is_some());
        assert!(refusal(StartupTaskState::DisabledByPolicy).is_some());
        assert!(refusal(StartupTaskState::Disabled).is_none());
        assert!(refusal(StartupTaskState::Enabled).is_none());
    }
}
