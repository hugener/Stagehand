//! Looking for a newer Stagehand on GitHub after starting and once a day, and installing it when asked.
//!
//! A copy from the Store is updated by the Store and never looks. A copy put in place by
//! Stagehand's installer is updated by running the new installer, which takes an
//! administrator's rights once. Any other copy can only point at the release's page.

use std::cell::RefCell;
use std::time::Duration;

use stagehand_core::Settings;
use stagehand_platform::package;
use stagehand_platform::update::{self, Release};

/// How long after starting the first look is: not in the middle of signing in.
const FIRST_CHECK: Duration = Duration::from_secs(60);
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// A release is published before its installers are attached to it, which takes some
/// minutes. One found without them is looked at again after this.
const INSTALLER_WAIT: Duration = Duration::from_secs(30 * 60);

/// Where updating has got to.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum State {
    #[default]
    Unknown,
    Checking,
    UpToDate,
    Available(Release),
    Downloading(Release),
    Failed(String),
}

#[derive(Default)]
struct Updates {
    timer: slint::Timer,
    state: State,
}

thread_local! {
    // On the main thread, with the rest of the application.
    static UPDATES: RefCell<Updates> = RefCell::new(Updates::default());
}

/// Whether this copy looks for updates at all: a copy from the Store does not.
pub fn applies() -> bool {
    !package::is_packaged()
}

/// Whether to look for updates: as the user chose in Stagehand, or else as was chosen
/// when installing it.
pub fn enabled(settings: &Settings) -> bool {
    settings.check_for_updates(update::installation_checks_for_updates())
}

/// Whether a found update can be installed from here, by running its installer.
pub fn can_install() -> bool {
    applies() && update::installed_by_installer()
}

/// Looks soon and then once a day while `enabled`, and stops looking otherwise. Must be
/// called on the main thread.
pub fn schedule(enabled: bool) {
    UPDATES.with_borrow_mut(|updates| {
        updates.timer.stop();
        if !applies() || !enabled {
            return;
        }
        updates
            .timer
            .start(slint::TimerMode::SingleShot, FIRST_CHECK, || {
                check();
                UPDATES.with_borrow(|updates| {
                    updates
                        .timer
                        .start(slint::TimerMode::Repeated, CHECK_INTERVAL, check);
                });
            });
    });
}

pub fn state() -> State {
    UPDATES.with_borrow(|updates| updates.state.clone())
}

fn set_state(state: State) {
    UPDATES.with_borrow_mut(|updates| updates.state = state);
    crate::app::show_update_state();
}

/// Asks GitHub now, on a thread of its own. Must be called on the main thread.
pub fn check() {
    if !applies() || matches!(state(), State::Checking | State::Downloading(_)) {
        return;
    }
    set_state(State::Checking);
    let spawned = std::thread::Builder::new()
        .name("update-check".to_owned())
        .spawn(|| {
            update::remove_leftovers();
            let found = update::latest_release();
            let _ = slint::invoke_from_event_loop(move || {
                set_state(match found {
                    Ok(release)
                        if update::is_newer(&release.version, env!("CARGO_PKG_VERSION"))
                            && can_install()
                            && !has_checked_installer(&release) =>
                    {
                        log::info!(
                            "Stagehand {} is released, but not its installer yet",
                            release.version
                        );
                        // Only while looking now and then is on, which is when its
                        // timer runs: not after the user switched it off since, nor
                        // after a "Check now" while it is off.
                        slint::Timer::single_shot(INSTALLER_WAIT, || {
                            if UPDATES.with_borrow(|updates| updates.timer.running()) {
                                check();
                            }
                        });
                        State::UpToDate
                    }
                    Ok(release)
                        if update::is_newer(&release.version, env!("CARGO_PKG_VERSION")) =>
                    {
                        log::info!("Stagehand {} is available", release.version);
                        State::Available(release)
                    }
                    Ok(_) => State::UpToDate,
                    Err(error) => {
                        // Quietly: being offline is no news.
                        log::info!("could not look for updates: {error}");
                        State::Failed("Could not reach GitHub.".to_owned())
                    }
                });
            });
        });
    if spawned.is_err() {
        set_state(State::Failed("Could not look for updates.".to_owned()));
    }
}

fn has_checked_installer(release: &Release) -> bool {
    release
        .installer
        .as_ref()
        .is_some_and(|installer| installer.sha256.is_some())
}

/// Installs the update that was found, or opens its page where this copy cannot install
/// it. Must be called on the main thread.
pub fn install() {
    let State::Available(release) = state() else {
        return;
    };
    let installer = match (&release.installer, can_install()) {
        (Some(installer), true) => installer.clone(),
        _ => {
            if let Err(error) = update::open_in_browser(&release.page) {
                log::error!("could not open the release's page: {error}");
            }
            return;
        }
    };
    set_state(State::Downloading(release.clone()));
    let spawned = std::thread::Builder::new()
        .name("update-download".to_owned())
        .spawn(move || {
            let downloaded = update::download(&installer);
            let _ = slint::invoke_from_event_loop(move || match downloaded {
                Ok(downloaded) => match update::run_installer(&downloaded) {
                    Ok(()) => {
                        log::info!("installing Stagehand {}; stopping for it", release.version);
                        let _ = slint::quit_event_loop();
                    }
                    Err(error) => {
                        // Most likely the user said no to Windows.
                        log::warn!(
                            "the installer of Stagehand {} did not start: {error}",
                            release.version
                        );
                        set_state(State::Available(release));
                    }
                },
                Err(error) => {
                    log::error!("could not download Stagehand {}: {error}", release.version);
                    set_state(State::Failed("The download did not work.".to_owned()));
                }
            });
        });
    if spawned.is_err() {
        set_state(State::Failed("Could not download the update.".to_owned()));
    }
}

/// What to say about updates, and what the button next to it does, if there is one.
pub fn describe(state: &State) -> (String, String) {
    let install = if can_install() { "Install" } else { "Download" };
    match state {
        State::Unknown => (String::new(), "Check now".to_owned()),
        State::Checking => ("Looking for updates…".to_owned(), String::new()),
        State::UpToDate => (
            "Stagehand is up to date.".to_owned(),
            "Check now".to_owned(),
        ),
        State::Available(release) => (
            format!("Stagehand {} is available.", release.version),
            install.to_owned(),
        ),
        State::Downloading(release) => (
            format!("Downloading Stagehand {}…", release.version),
            String::new(),
        ),
        State::Failed(reason) => (reason.clone(), "Try again".to_owned()),
    }
}

/// The tray menu's entry for an update, empty when there is none to offer.
pub fn tray_title(state: &State) -> String {
    match state {
        State::Available(release) => format!("Update to Stagehand {}", release.version),
        _ => String::new(),
    }
}
