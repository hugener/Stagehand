//! Starting Stagehand when the user signs in.
//!
//! On Windows this is the per-user `Run` registry key, or the package's startup task when
//! Stagehand runs from an installed package: Windows does not honour `Run` entries
//! written by packaged apps, and the user manages a startup task in Windows' own settings.
//! Stagehand run as administrator, and not from a package, is started by a scheduled
//! task instead, which Windows starts with those rights without asking.

use std::io;
use std::path::Path;

use windows_registry::CURRENT_USER;

use crate::{package, sign_in_task};

/// Passed on the command line when the system starts Stagehand at sign-in, so that it
/// comes up in the background without opening the settings window.
pub const BACKGROUND_ARG: &str = "--background";

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "Stagehand";

/// The rights Stagehand is started with at sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rights {
    /// Those of an ordinary program, from the `Run` key.
    Ordinary,
    /// Those of an administrator, from a scheduled task. Only a process with those
    /// rights itself can set this up, change it or take it away.
    Administrator,
}

/// Whether Stagehand starts at sign-in. For a package that is what Windows says of its
/// startup task, which the user can switch in Windows' own settings: behind the task
/// that starts it as administrator, the startup task is kept on, so the two agree.
pub fn is_enabled() -> bool {
    if package::is_packaged() {
        package::startup_task_enabled()
    } else {
        RunEntry::CURRENT_USER.exists() || starts_as_administrator()
    }
}

/// Whether this copy of Stagehand is a package that may not ask for an administrator's
/// rights. It leaves the sign-in task alone, which is another copy's if it is there.
fn task_out_of_bounds() -> bool {
    package::is_packaged() && !package::may_elevate()
}

/// Whether Stagehand is started at sign-in with the rights of an administrator. For a
/// package, only by a task it made itself for the program as it is now: one left from
/// a package since removed, or from before an update, is not.
pub fn starts_as_administrator() -> bool {
    if task_out_of_bounds() {
        return false;
    }
    if package::is_packaged() {
        return std::env::current_exe().is_ok_and(|executable| sign_in_task::starts(&executable));
    }
    sign_in_task::exists().unwrap_or(false)
}

/// For a package started as administrator: removes a task to start it at sign-in that
/// Windows' own setting says not to have, because the user switched Stagehand off
/// there, or because it was left from a package since removed. Without this, Stagehand
/// would go on starting at sign-in, unseen in Windows' list of what does.
pub fn follow_windows_setting() -> io::Result<()> {
    if !package::may_elevate() || package::startup_task_enabled() {
        return Ok(());
    }
    sign_in_task::remove()
}

/// Whether this copy of Stagehand may be started as administrator at sign-in: only
/// from where nobody but an administrator can replace it. An installed package is.
pub fn can_start_as_administrator() -> bool {
    !task_out_of_bounds()
        && std::env::current_exe().is_ok_and(|executable| sign_in_task::is_protected(&executable))
}

/// Passed, followed by `off` or `ordinary`, to a copy of Stagehand started as
/// administrator only to make that change to starting at sign-in, which one without
/// those rights cannot make while Stagehand starts as administrator.
pub const SIGN_IN_ARG: &str = "--sign-in";

/// The change to starting at sign-in that [`SIGN_IN_ARG`] asks for, if it does.
pub fn requested_change() -> Option<bool> {
    let mut arguments = std::env::args().skip(1);
    arguments.find(|argument| argument == SIGN_IN_ARG)?;
    match arguments.next()?.as_str() {
        "off" => Some(false),
        "ordinary" => Some(true),
        _ => None,
    }
}

/// The arguments that ask for that change: on, with ordinary rights, or off.
pub fn change_arguments(enabled: bool) -> Vec<String> {
    vec![
        SIGN_IN_ARG.to_owned(),
        if enabled { "ordinary" } else { "off" }.to_owned(),
    ]
}

/// Switches starting at sign-in on or off. Switching it on registers the executable
/// that is running now, so calling it again after the app has moved repairs the entry.
/// A package starts with ordinary rights from its own startup task, which Windows
/// starts on the package's terms.
pub fn set_enabled(enabled: bool, rights: Rights) -> io::Result<()> {
    if task_out_of_bounds() {
        return package::set_startup_task_enabled(enabled);
    }
    match (enabled, rights) {
        (false, _) => {
            set_ordinary(false)?;
            sign_in_task::remove()
        }
        // The task goes first: if it cannot, Stagehand is still started at sign-in,
        // once, with the rights it had.
        (true, Rights::Ordinary) => {
            sign_in_task::remove()?;
            set_ordinary(true)
        }
        (true, Rights::Administrator) if package::is_packaged() => {
            // The package's own startup task is on behind the task: an update moves the
            // package to a folder of the new version, and the task then has nothing to
            // start. See `backstop_stands_down`. It goes first, because Windows may
            // refuse it, when the user switched Stagehand off in Windows' settings,
            // and then nothing is to start at sign-in at all.
            set_ordinary(true)?;
            sign_in_task::register(&std::env::current_exe()?)
        }
        (true, Rights::Administrator) => {
            sign_in_task::register(&std::env::current_exe()?)?;
            set_ordinary(false)
        }
    }
}

/// Whether this start, by the package's own startup task at sign-in, is the backstop
/// for the task that starts Stagehand as administrator, and that task is there and
/// starts this very program. The task's start is then the one that counts, and this
/// one must not so much as take the single-instance slot from it.
pub fn backstop_stands_down() -> bool {
    package::may_elevate()
        && crate::rights::elevation() != crate::rights::Elevation::Elevated
        && std::env::current_exe().is_ok_and(|executable| sign_in_task::starts(&executable))
}

/// Starting at sign-in with ordinary rights, on or off.
fn set_ordinary(enabled: bool) -> io::Result<()> {
    if package::is_packaged() {
        // Asking a task that is off to be off again would be a needless call, which
        // could fail when Windows keeps the user's choice to itself.
        if enabled || package::startup_task_enabled() {
            return package::set_startup_task_enabled(enabled);
        }
        return Ok(());
    }
    let entry = RunEntry::CURRENT_USER;
    if enabled {
        entry.write(&command_line(&std::env::current_exe()?))
    } else {
        entry.remove()
    }
}

fn command_line(executable: &Path) -> String {
    format!("\"{}\" {BACKGROUND_ARG}", executable.display())
}

struct RunEntry {
    key: &'static str,
    name: &'static str,
}

impl RunEntry {
    const CURRENT_USER: Self = Self {
        key: RUN_KEY,
        name: VALUE_NAME,
    };

    fn exists(&self) -> bool {
        CURRENT_USER
            .open(self.key)
            .and_then(|key| key.get_string(self.name))
            .is_ok()
    }

    fn write(&self, command: &str) -> io::Result<()> {
        CURRENT_USER
            .create(self.key)
            .and_then(|key| key.set_string(self.name, command))
            .map_err(io::Error::from)
    }

    fn remove(&self) -> io::Result<()> {
        if !self.exists() {
            return Ok(());
        }
        CURRENT_USER
            .create(self.key)
            .and_then(|key| key.remove_value(self.name))
            .map_err(io::Error::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A key of our own, so the tests never touch the user's real startup entries.
    const TEST_KEY: &str = r"Software\Stagehand.Tests\Autostart";

    #[test]
    fn command_line_quotes_the_path_and_asks_for_a_background_start() {
        let command = command_line(Path::new(r"C:\Program Files\Stagehand\stagehand.exe"));

        assert_eq!(
            command,
            r#""C:\Program Files\Stagehand\stagehand.exe" --background"#
        );
    }

    #[test]
    fn entry_can_be_written_read_and_removed() {
        let entry = RunEntry {
            key: TEST_KEY,
            name: "RoundTrip",
        };
        entry.remove().unwrap();
        assert!(!entry.exists());

        entry.write("\"stagehand.exe\" --background").unwrap();
        assert!(entry.exists());
        let stored = CURRENT_USER
            .open(TEST_KEY)
            .and_then(|key| key.get_string("RoundTrip"))
            .unwrap();
        assert_eq!(stored, "\"stagehand.exe\" --background");

        entry.remove().unwrap();
        assert!(!entry.exists());
        // Removing an entry that is already gone is not an error.
        entry.remove().unwrap();

        let _ = CURRENT_USER.remove_tree(r"Software\Stagehand.Tests");
    }
}
