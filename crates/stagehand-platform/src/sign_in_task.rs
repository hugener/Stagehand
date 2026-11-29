//! The scheduled task that starts Stagehand as administrator when the user signs in.
//!
//! Windows starts what the `Run` key names with ordinary rights, so a Stagehand that is
//! to run as administrator would have to ask for them at every sign-in. A task set to
//! run with the highest rights the user has is started with them without asking. Only
//! an administrator can make, change or remove such a task, which is what keeps other
//! programs from turning it to their own ends.

use std::io;
use std::path::Path;

use windows::Win32::Foundation::{E_ACCESSDENIED, ERROR_FILE_NOT_FOUND, RPC_E_CHANGED_MODE};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::core::BSTR;
use windows_registry::CURRENT_USER;

use crate::autostart::BACKGROUND_ARG;
use crate::rights;

/// Whether the task is there. One that this process may not read is there all the same.
pub fn exists() -> io::Result<bool> {
    let root = Root::open()?;
    // SAFETY: the folder is a live interface and the name a valid string.
    match unsafe { root.folder.GetTask(&task_name()) } {
        Ok(_) => Ok(true),
        Err(error) if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(false),
        Err(error) if error.code() == E_ACCESSDENIED => Ok(true),
        Err(error) => Err(error.into()),
    }
}

/// Whether `executable` lies where only an administrator can change it, under Program
/// Files. The task starts whatever is at its path with an administrator's rights and
/// without asking, so anywhere the user can write, any program they run could swap in
/// its own and have those rights.
pub fn is_protected(executable: &Path) -> bool {
    let Ok(executable) = executable.canonicalize() else {
        return false;
    };
    let executable = executable.to_string_lossy().to_lowercase();
    [FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86]
        .iter()
        .filter_map(known_folder)
        .filter_map(|folder| folder.canonicalize().ok())
        .any(|folder| {
            let folder = folder.to_string_lossy().to_lowercase();
            executable
                .strip_prefix(&folder)
                .is_some_and(|rest| rest.starts_with('\\'))
        })
}

fn known_folder(id: &windows::core::GUID) -> Option<std::path::PathBuf> {
    // SAFETY: the identifier is a valid known folder, and the text Windows returns is
    // read once and freed once.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = text.to_string().ok().map(std::path::PathBuf::from);
        CoTaskMemFree(Some(text.0.cast()));
        path
    }
}

/// Makes the task start `executable` in the background at sign-in, or points it there
/// when it is already made. Takes the rights of an administrator, and an executable
/// that [`is_protected`].
pub fn register(executable: &Path) -> io::Result<()> {
    if !is_protected(executable) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Stagehand starts as administrator at sign-in only from under Program Files",
        ));
    }
    let sid = rights::user_sid()
        .ok_or_else(|| io::Error::other("Windows did not say who the user is"))?;
    let definition = BSTR::from(definition(&sid, executable));
    let root = Root::open()?;
    let none = VARIANT::default();
    // SAFETY: the folder is a live interface, and the strings and values outlive the
    // call. With an interactive token the task needs no password: it runs only while
    // the user is signed in, as them.
    unsafe {
        root.folder.RegisterTask(
            &task_name(),
            &definition,
            TASK_CREATE_OR_UPDATE.0,
            &none,
            &none,
            TASK_LOGON_INTERACTIVE_TOKEN,
            &none,
        )
    }
    .map_err(refusal)?;
    // Not something to fail over: without it, the worst is a question too many.
    let _ = record().write(&executable.display().to_string());
    Ok(())
}

/// Removes the task, if it is there. Takes the rights of an administrator.
pub fn remove() -> io::Result<()> {
    if !exists()? {
        let _ = record().remove();
        return Ok(());
    }
    let root = Root::open()?;
    // SAFETY: the folder is a live interface and the name a valid string.
    match unsafe { root.folder.DeleteTask(&task_name(), 0) } {
        Ok(()) => {}
        Err(error) if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() => {}
        Err(error) => return Err(refusal(error)),
    }
    let _ = record().remove();
    Ok(())
}

/// Whether the task is there and starts `executable`. Can be told without an
/// administrator's rights, which reading the task itself would take: what the task
/// starts is noted down where the user can read it whenever the task is made.
///
/// The note is only ever trusted to save a question, never to start anything.
pub fn starts(executable: &Path) -> bool {
    record()
        .read()
        .is_some_and(|recorded| Path::new(&recorded) == executable)
        && exists().unwrap_or(false)
}

/// What the task was last made to start, kept apart for each package as the task is.
fn record() -> Record {
    Record {
        key: r"Software\Stagehand".to_owned(),
        name: match crate::package::family_name() {
            Some(family) => format!("SignInTaskCommand ({family})"),
            None => "SignInTaskCommand".to_owned(),
        },
    }
}

struct Record {
    key: String,
    name: String,
}

impl Record {
    fn read(&self) -> Option<String> {
        CURRENT_USER
            .open(self.key.as_str())
            .and_then(|key| key.get_string(self.name.as_str()))
            .ok()
    }

    fn write(&self, value: &str) -> io::Result<()> {
        CURRENT_USER
            .create(self.key.as_str())
            .and_then(|key| key.set_string(self.name.as_str(), value))
            .map_err(io::Error::from)
    }

    fn remove(&self) -> io::Result<()> {
        if self.read().is_none() {
            return Ok(());
        }
        CURRENT_USER
            .create(self.key.as_str())
            .and_then(|key| key.remove_value(self.name.as_str()))
            .map_err(io::Error::from)
    }
}

/// Tasks share one list for the whole machine, so each user who has one gets their own,
/// and so does each package: a copy from the Store, a test package and one from
/// elsewhere may all be there, and none may take another's task for its own.
fn task_name() -> BSTR {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "this user".to_owned());
    BSTR::from(match crate::package::family_name() {
        Some(family) => format!("Stagehand at sign-in for {user} ({family})"),
        None => format!("Stagehand at sign-in for {user}"),
    })
}

fn refusal(error: windows::core::Error) -> io::Error {
    if error.code() == E_ACCESSDENIED {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "only Stagehand running as administrator can change how it starts at sign-in as administrator",
        )
    } else {
        error.into()
    }
}

/// What the task does, in the form Task Scheduler reads.
fn definition(sid: &str, executable: &Path) -> String {
    let sid = escape(sid);
    let executable = escape(&executable.display().to_string());
    // Task Scheduler's own defaults would not start Stagehand on a laptop running on
    // its battery, would stop it after three days, and would run it at a lower priority
    // than the programs it is used with.
    format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>Stagehand</Author>
    <Description>Starts Stagehand as administrator when you sign in, without Windows asking. Stagehand made this task because both "Start when I sign in" and "Run as administrator" are on, and removes it when either is switched off.</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{sid}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{sid}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>false</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{executable}</Command>
      <Arguments>{BACKGROUND_ARG}</Arguments>
    </Exec>
  </Actions>
</Task>"#
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// The top folder of Task Scheduler, open for as long as this lives.
struct Root {
    // Declared before `_com`, so it is let go of before COM is.
    folder: ITaskFolder,
    _com: Com,
}

impl Root {
    fn open() -> io::Result<Self> {
        let com = Com::start()?;
        // SAFETY: COM is started on this thread for as long as `com` lives, which is
        // longer than the interfaces made here.
        let folder = unsafe {
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let none = VARIANT::default();
            service.Connect(&none, &none, &none, &none)?;
            service.GetFolder(&BSTR::from("\\"))?
        };
        Ok(Self { folder, _com: com })
    }
}

/// COM started on this thread, and stopped again when this is dropped if it was this
/// that started it.
struct Com {
    started: bool,
}

impl Com {
    fn start() -> io::Result<Self> {
        // SAFETY: the call takes no pointers; it is balanced in `drop` when it worked.
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        // The window toolkit may have started COM on this thread its own way already,
        // which serves just as well.
        if result == RPC_E_CHANGED_MODE {
            return Ok(Self { started: false });
        }
        result.ok()?;
        Ok(Self { started: true })
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.started {
            // SAFETY: balances the call in `start` that worked, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_definition_runs_the_program_in_the_background_with_the_highest_rights() {
        let text = definition(
            "S-1-5-21-1-2-3-1001",
            Path::new(r"C:\Tools & More\stagehand.exe"),
        );

        assert!(text.contains(r"<Command>C:\Tools &amp; More\stagehand.exe</Command>"));
        assert!(text.contains("<Arguments>--background</Arguments>"));
        assert!(text.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(text.contains("<LogonType>InteractiveToken</LogonType>"));
        assert_eq!(
            text.matches("<UserId>S-1-5-21-1-2-3-1001</UserId>").count(),
            2
        );
        assert!(text.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(text.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
    }

    #[test]
    fn only_program_files_is_safe_to_start_with_rights_from() {
        let windows = std::env::var("SystemRoot").unwrap();
        assert!(!is_protected(&std::env::current_exe().unwrap()));
        assert!(!is_protected(&Path::new(&windows).join("notepad.exe")));
        let program_files = known_folder(&FOLDERID_ProgramFiles).unwrap();
        // Any file that is there will do; one that is not cannot be checked.
        if let Some(file) = std::fs::read_dir(&program_files)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .next()
        {
            assert!(is_protected(&file));
        }
        // A folder whose name only begins like Program Files' is not under it.
        let lookalike = program_files.with_file_name("Program Files Lookalike\\x.exe");
        assert!(!is_protected(&lookalike));
    }

    #[test]
    fn a_record_can_be_written_read_and_removed() {
        let record = Record {
            // Not under the key other tests remove while this one may be running.
            key: r"Software\Stagehand.Tests.SignInTask".to_owned(),
            name: "Command".to_owned(),
        };
        record.remove().unwrap();
        assert_eq!(record.read(), None);
        record
            .write(r"C:\Program Files\Stagehand\stagehand.exe")
            .unwrap();
        assert_eq!(
            record.read().as_deref(),
            Some(r"C:\Program Files\Stagehand\stagehand.exe")
        );
        record.remove().unwrap();
        assert_eq!(record.read(), None);
        let _ = CURRENT_USER.remove_tree(r"Software\Stagehand.Tests.SignInTask");
    }

    #[test]
    fn text_is_escaped() {
        assert_eq!(escape(r#"a<b>&"c'"#), "a&lt;b&gt;&amp;&quot;c&apos;");
    }

    #[test]
    fn task_scheduler_takes_the_definition() {
        // Making the task takes rights the tests do not have, but reading it does not.
        let definition = BSTR::from(definition(
            &rights::user_sid().unwrap(),
            Path::new(r"C:\Program Files\Stagehand\stagehand.exe"),
        ));
        let _com = Com::start().unwrap();
        // SAFETY: COM is started on this thread for as long as `_com` lives.
        unsafe {
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).unwrap();
            let none = VARIANT::default();
            service.Connect(&none, &none, &none, &none).unwrap();
            let task = service.NewTask(0).unwrap();
            task.SetXmlText(&definition).unwrap();
        }
    }

    #[test]
    fn task_scheduler_can_be_asked() {
        // The tests run without the rights to make a task, but asking is allowed.
        assert!(exists().is_ok());
    }
}
