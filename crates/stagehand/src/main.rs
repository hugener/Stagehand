// Release builds are a background app with no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod icon;
mod logging;
mod plugins;
mod updates;

use std::error::Error;
use std::process::ExitCode;

use slint::winit_030::winit::event_loop::{ActiveEventLoop, DeviceEvents};
use slint::winit_030::{CustomApplicationHandler, EventResult};
use std::time::Duration;

use stagehand_core::SettingsStore;
use stagehand_platform::rights::Elevation;
use stagehand_platform::single_instance::{self, Instance};
use stagehand_platform::{autostart, package, paths, rights};

slint::include_modules!();

/// Keeps the window toolkit from asking Windows for raw keyboard and mouse input, which
/// it does by default and Stagehand has no use for. While a program receives raw
/// keyboard input and its window is in front, Windows no longer calls that program's
/// own keyboard hook, which is what the settings window records shortcuts with.
struct NoRawInput;

impl CustomApplicationHandler for NoRawInput {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) -> EventResult {
        event_loop.listen_device_events(DeviceEvents::Never);
        EventResult::Propagate
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log::error!("Stagehand could not start: {error}");
            eprintln!("stagehand: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Says this instance was started by another one that is stopping, to change the
/// rights Stagehand runs with. It is followed by that one's process id.
const RESTARTED_ARG: &str = "--restarted";
/// How long such an instance waits for the other one to be gone.
const RESTART_WAIT: Duration = Duration::from_secs(30);

/// The arguments that tell an instance started by this one to take over from it.
pub fn restart_arguments() -> Vec<String> {
    vec![RESTARTED_ARG.to_owned(), std::process::id().to_string()]
}

/// The process this instance takes over from, if it was started to do that.
fn restarted_from() -> Option<u32> {
    let mut arguments = std::env::args().skip(1);
    arguments.find(|argument| argument == RESTARTED_ARG)?;
    arguments.next()?.parse().ok()
}

/// Whether the settings say to run as administrator and this instance does not.
fn wants_elevation() -> bool {
    if !app::can_run_as_administrator() || rights::elevation() != Elevation::Available {
        return false;
    }
    paths::config_dir()
        .and_then(|directory| {
            SettingsStore::new(directory.join("settings.json"))
                .load()
                .ok()
        })
        .is_some_and(|settings| settings.run_as_administrator())
}

fn run() -> Result<(), Box<dyn Error>> {
    // Started as administrator by another instance only to change starting at sign-in.
    if let Some(enabled) = autostart::requested_change() {
        // Outside its package it would change another copy's start at sign-in.
        if package::started_outside_package() {
            return Err(
                "started outside its package, so starting at sign-in is left as it is".into(),
            );
        }
        return Ok(autostart::set_enabled(
            enabled,
            autostart::Rights::Ordinary,
        )?);
    }

    // A background start is the system launching Stagehand at sign-in. Any other start
    // is the user asking for it, which opens the settings.
    let at_sign_in = package::started_at_sign_in();
    let background = at_sign_in
        || std::env::args()
            .skip(1)
            .any(|argument| argument == autostart::BACKGROUND_ARG);

    // The package's own start at sign-in stands behind the task that starts Stagehand
    // as administrator, for when an update has left that task nothing to start. When
    // it has not, this start leaves it to the task, before it could get in its way.
    if at_sign_in && autostart::backstop_stands_down() {
        return Ok(());
    }

    // An instance that was started again to change its rights takes over from the one
    // that started it, which is on its way out.
    if let Some(previous) = restarted_from() {
        single_instance::wait_for_exit(previous, RESTART_WAIT);
    }

    let instance = match single_instance::acquire("Stagehand")? {
        Instance::Primary(instance) => instance,
        Instance::Secondary(running) => {
            if !background {
                running.activate_primary()?;
            }
            return Ok(());
        }
    };

    // Only the instance that stays asks for the rights: one that only brings the
    // running one forward has no use for them.
    let mut elevation_refused = None;
    if wants_elevation() {
        let mut arguments = restart_arguments();
        if background {
            arguments.push(autostart::BACKGROUND_ARG.to_owned());
        }
        match rights::restart_elevated(&arguments) {
            Ok(()) => {
                drop(instance);
                return Ok(());
            }
            // The user said no to Windows. Stagehand is still useful without.
            Err(error) => elevation_refused = Some(error),
        }
    }

    // Stagehand is still useful without a log, so failing to start one is not fatal.
    let _ = logging::start();
    // A release build stops dead on a panic and has no console to say why on.
    std::panic::set_hook(Box::new(|panic| {
        log::error!("Stagehand stopped unexpectedly: {panic}");
        log::logger().flush();
    }));
    log::info!(
        "Stagehand {} started {}",
        env!("CARGO_PKG_VERSION"),
        if at_sign_in {
            "by Windows at sign-in"
        } else if background {
            "in the background"
        } else {
            "by the user"
        }
    );
    // Decides whether the laser pointer works over programs run as administrator.
    if let (Some(ui_access), Some(trust)) = (rights::has_ui_access(), rights::trust_level()) {
        log::info!(
            "running {} UI Access, {} a package, from {}, with rights that are {trust}",
            if ui_access { "with" } else { "without" },
            if package::is_packaged() {
                "in"
            } else {
                "outside"
            },
            std::env::current_exe()
                .map_or_else(|_| "?".to_owned(), |path| path.display().to_string()),
        );
    }
    if let Some(error) = elevation_refused {
        log::warn!("could not start as administrator, so started without: {error}");
    }
    if let Some(state) = package::startup_task_state() {
        log::info!("starting at sign-in is {state}");
    }

    slint::BackendSelector::new()
        .with_winit_custom_application_handler(NoRawInput)
        .select()?;
    app::start()?;
    instance.on_activate(|| {
        let _ = slint::invoke_from_event_loop(app::show_settings);
    })?;
    if !background {
        app::show_settings();
    }

    slint::run_event_loop_until_quit()?;
    app::shutdown();
    log::info!("Stagehand stopped");
    Ok(())
}
