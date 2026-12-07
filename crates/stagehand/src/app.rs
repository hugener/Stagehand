use std::cell::{Cell, RefCell};
use std::error::Error;
use std::rc::Rc;
use std::time::Duration;

use serde_json::Value;
use slint::winit_030::WinitWindowAccessor;
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, VecModel};
use stagehand_core::{Key, PluginHost, Settings, SettingsStore, Shortcut};
use stagehand_laser_pointer::LaserPointerSettings;
use stagehand_platform::rights::{self, Elevation};
use stagehand_platform::shell::{self, TaskbarWatch};
use stagehand_platform::shortcut_recorder::{self, Recorder};
use stagehand_platform::{autostart, package, paths, update};
use stagehand_presenter_window::PresenterWindowSettings;
use stagehand_taskbar_switch::TaskbarSwitchSettings;

use crate::{
    PluginEntry, SettingsWindow, ShortcutOptions, ShortcutRecording, Tray, icon, plugins, updates,
};

thread_local! {
    // The application lives on the main thread. Other threads reach it by posting to
    // the event loop, which is why it is found through here instead of being passed.
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

pub struct App {
    store: SettingsStore,
    settings: RefCell<Settings>,
    host: RefCell<PluginHost>,
    // The icon in the tray. Replaced by a new one when the taskbar has lost it.
    tray: RefCell<Option<Tray>>,
    _taskbar_watch: Option<TaskbarWatch>,
    // Looks for a while after starting whether the taskbar took the icon.
    tray_check: slint::Timer,
    tray_checks_left: Cell<u32>,
    // Created when the settings are opened and dropped again when they are closed, so
    // the background process does not carry a window it is not showing.
    window: RefCell<Option<SettingsWindow>>,
    // Alive while the settings window is recording a shortcut.
    recorder: RefCell<Option<Recorder>>,
}

/// Loads the settings, starts the enabled plugins and puts the icon in the tray.
/// Must be called on the main thread, before the event loop runs.
pub fn start() -> Result<(), Box<dyn Error>> {
    let directory = paths::config_dir().ok_or("the system did not say where to keep settings")?;
    let store = SettingsStore::new(directory.join("settings.json"));
    let settings = store.load()?;

    let mut host = PluginHost::new(plugins::all());
    for failure in host.start_enabled(&settings) {
        log::error!("{failure}");
    }

    refresh_sign_in(settings.run_as_administrator());

    let tray = create_tray()?;

    // The taskbar drops every icon when it starts, which may be after Stagehand did:
    // at sign-in, or when Explorer is restarted.
    let taskbar_watch = TaskbarWatch::start(|| {
        // Called from inside the message loop, which is no place to change the tray.
        let _ = slint::invoke_from_event_loop(|| {
            if let Some(app) = current() {
                log::info!("the taskbar has started; putting the tray icon back");
                app.replace_tray();
            }
        });
    });
    if let Err(error) = &taskbar_watch {
        log::error!("could not watch for the taskbar starting: {error}");
    }

    let app = Rc::new(App {
        store,
        settings: RefCell::new(settings),
        host: RefCell::new(host),
        tray: RefCell::new(Some(tray)),
        _taskbar_watch: taskbar_watch.ok(),
        tray_check: slint::Timer::default(),
        tray_checks_left: Cell::new(TRAY_CHECKS),
        window: RefCell::new(None),
        recorder: RefCell::new(None),
    });
    app.tray_check
        .start(slint::TimerMode::Repeated, TRAY_CHECK_INTERVAL, || {
            if let Some(app) = current() {
                app.check_tray();
            }
        });
    let check_for_updates = updates::enabled(&app.settings.borrow());
    APP.with_borrow_mut(|slot| *slot = Some(app));
    updates::schedule(check_for_updates);
    Ok(())
}

/// The rights to start Stagehand with at sign-in: an administrator's when it is to run
/// with them, has them now, which setting that up takes, and is somewhere it is safe
/// to start with them from.
fn sign_in_rights(run_as_administrator: bool) -> autostart::Rights {
    if run_as_administrator
        && rights::elevation() == Elevation::Elevated
        && autostart::can_start_as_administrator()
    {
        autostart::Rights::Administrator
    } else {
        autostart::Rights::Ordinary
    }
}

/// Where a copy that cannot run as administrator sends people who need it: the website,
/// whose download is the installer and which says what it can do that this cannot.
const INSTALLER_PAGE: &str = "https://hugener.github.io/Stagehand/";

/// Whether "Run as administrator" is offered: not to an account without those rights,
/// and not from a package, unless it is one that may ask for them.
pub fn can_run_as_administrator() -> bool {
    (!package::is_packaged() || package::may_elevate())
        && rights::elevation() != Elevation::Unavailable
}

/// Points starting at sign-in, when it is on, at this program and the rights it is to
/// run with. The app may have been moved or updated since it was registered, or the
/// rights changed.
fn refresh_sign_in(run_as_administrator: bool) {
    // A package's program started by its path has none of the package's settings to go
    // by, so whatever it did here would be wrong.
    if package::started_outside_package() {
        log::warn!(
            "started from a package's folder but outside the package, so starting at sign-in is left as it is"
        );
        return;
    }
    if rights::elevation() == Elevation::Elevated
        && let Err(error) = autostart::follow_windows_setting()
    {
        log::error!("could not remove starting as administrator at sign-in: {error}");
    }
    if !autostart::is_enabled() {
        return;
    }
    // Starting as administrator can be neither changed nor taken away without those
    // rights. The next time Stagehand has them it sees to it.
    if rights::elevation() != Elevation::Elevated && autostart::starts_as_administrator() {
        return;
    }
    let rights = sign_in_rights(run_as_administrator);
    // A package started with ordinary rights is started by its own name, which does
    // not change, so there is nothing to repair.
    if package::is_packaged()
        && rights == autostart::Rights::Ordinary
        && !autostart::starts_as_administrator()
    {
        return;
    }
    if run_as_administrator
        && rights == autostart::Rights::Ordinary
        && rights::elevation() == Elevation::Elevated
    {
        log::info!(
            "Windows will ask at sign-in: Stagehand starts as administrator without asking only from under Program Files"
        );
    }
    if let Err(error) = autostart::set_enabled(true, rights) {
        log::error!("could not refresh starting at sign-in: {error}");
    }
}

/// Whether starting at sign-in is as administrator and this process lacks the rights
/// to change that.
fn sign_in_out_of_reach() -> bool {
    rights::elevation() != Elevation::Elevated && autostart::starts_as_administrator()
}

/// Makes a change to starting at sign-in that takes an administrator's rights, by
/// running Stagehand with them for just that, once Windows has asked. The switch shows
/// how things stand afterwards.
fn change_sign_in_as_administrator(enabled: bool) {
    let spawned = std::thread::Builder::new()
        .name("sign-in-change".to_owned())
        .spawn(move || {
            if let Err(error) = rights::run_elevated_and_wait(&autostart::change_arguments(enabled))
            {
                log::warn!("could not change starting at sign-in as administrator: {error}");
            }
            let _ = slint::invoke_from_event_loop(|| {
                let Some(app) = current() else { return };
                if let Some(window) = app.window.borrow().as_ref() {
                    window.set_start_at_login(autostart::is_enabled());
                }
            });
        });
    if let Err(error) = spawned {
        log::error!("could not change starting at sign-in: {error}");
    }
}

/// A busy taskbar, as at sign-in, can fail to take the icon without ever announcing
/// itself afterwards. So for the first minute Stagehand looks whether the icon is there.
const TRAY_CHECK_INTERVAL: Duration = Duration::from_secs(5);
const TRAY_CHECKS: u32 = 12;

fn create_tray() -> Result<Tray, slint::PlatformError> {
    let tray = Tray::new()?;
    tray.set_app_icon(icon::tray());
    tray.on_open_settings(show_settings);
    tray.on_share_window(|| {
        invoke_plugin(
            stagehand_presenter_window::ID,
            stagehand_presenter_window::ACTION_SHARE,
        );
    });
    tray.on_stop_sharing(|| {
        invoke_plugin(
            stagehand_presenter_window::ID,
            stagehand_presenter_window::ACTION_STOP,
        );
    });
    tray.on_quit(|| {
        let _ = slint::quit_event_loop();
    });
    tray.on_install_update(install_update);
    tray.set_update_title(updates::tray_title(&updates::state()).into());
    tray.show()?;
    Ok(tray)
}

/// Stops the plugins and removes the tray icon. Called once the event loop has ended.
pub fn shutdown() {
    if let Some(app) = APP.with_borrow_mut(Option::take) {
        app.host.borrow_mut().stop_all();
    }
}

/// Opens the settings window, or brings it to the front when it is already open.
/// Must be called on the main thread.
pub fn show_settings() {
    let Some(app) = current() else { return };
    if let Err(error) = app.show_settings() {
        log::error!("could not open the settings window: {error}");
    }
}

/// Asks a plugin to do something, as from the tray menu. Nothing happens when the
/// plugin is switched off.
fn invoke_plugin(id: &str, action: &str) {
    let Some(app) = current() else { return };
    if let Err(error) = app.host.borrow_mut().invoke(id, action) {
        log::error!("{error}");
    }
}

/// Installs the update that was found. The new copy starts with the rights this one
/// has.
fn install_update() {
    updates::install();
}

/// Shows what is known about updates, in the tray menu and the settings. Must be called
/// on the main thread.
pub fn show_update_state() {
    let Some(app) = current() else { return };
    let state = updates::state();
    if let Some(tray) = app.tray.borrow().as_ref() {
        tray.set_update_title(updates::tray_title(&state).into());
    }
    if let Some(window) = app.window.borrow().as_ref() {
        let (status, action) = updates::describe(&state);
        window.set_update_status(status.into());
        window.set_update_action(action.into());
    }
}

fn current() -> Option<Rc<App>> {
    APP.with_borrow(Clone::clone)
}

impl App {
    /// Takes the icon out of the tray and puts a new one in. The toolkit only asks the
    /// taskbar to show an icon when the icon is made, so this is how to ask again.
    fn replace_tray(&self) {
        // The old one has to be gone before the new one is made: they are the same
        // icon as far as the taskbar is concerned.
        self.tray.borrow_mut().take();
        match create_tray() {
            Ok(tray) => *self.tray.borrow_mut() = Some(tray),
            Err(error) => log::error!("could not put the icon in the tray: {error}"),
        }
        // The toolkit hands the icon to the taskbar when the event loop next turns,
        // which it may not do for a long time when nothing else is going on.
        slint::Timer::single_shot(Duration::ZERO, || {});
    }

    /// One of the looks, soon after starting, at whether the taskbar took the icon.
    fn check_tray(&self) {
        if !shell::tray_icon_window_exists() {
            log::warn!("the taskbar did not take the tray icon; trying again");
            self.replace_tray();
        }
        let left = self.tray_checks_left.get().saturating_sub(1);
        self.tray_checks_left.set(left);
        if left == 0 {
            self.tray_check.stop();
        }
    }

    fn show_settings(&self) -> Result<(), slint::PlatformError> {
        if self.window.borrow().is_none() {
            let window = self.create_window()?;
            *self.window.borrow_mut() = Some(window);
        }
        let window = self.window.borrow();
        let window = window.as_ref().expect("the window was created above");
        window.show()?;
        window.window().set_minimized(false);
        let reached = window.window().with_winit_window(|native| {
            icon::set_on_window(native);
            native.focus_window();
        });
        if reached.is_none() {
            // The first time, the native window only comes into being when the event
            // loop next turns.
            let _ = slint::invoke_from_event_loop(|| {
                let Some(app) = current() else { return };
                if let Some(window) = app.window.borrow().as_ref() {
                    window.window().with_winit_window(|native| {
                        icon::set_on_window(native);
                        native.focus_window();
                    });
                }
            });
        }
        Ok(())
    }

    fn create_window(&self) -> Result<SettingsWindow, slint::PlatformError> {
        let window = SettingsWindow::new()?;
        window.set_version(env!("CARGO_PKG_VERSION").into());
        window.set_start_at_login(autostart::is_enabled());
        window.set_can_run_as_administrator(can_run_as_administrator());
        window.set_run_as_administrator(self.settings.borrow().run_as_administrator());
        window.set_administrator_elsewhere(package::is_packaged() && !package::may_elevate());
        window.on_get_installer_clicked(|| {
            if let Err(error) = update::open_in_browser(INSTALLER_PAGE) {
                log::error!("could not open {INSTALLER_PAGE}: {error}");
            }
        });
        window.set_plugins(self.plugin_entries());

        window.set_can_check_for_updates(updates::applies());
        window.set_check_for_updates(updates::enabled(&self.settings.borrow()));
        let (status, action) = updates::describe(&updates::state());
        window.set_update_status(status.into());
        window.set_update_action(action.into());
        window.on_check_for_updates_toggled(|enabled| {
            let Some(app) = current() else { return };
            app.set_check_for_updates(enabled);
        });
        window.on_update_action_clicked(|| {
            if matches!(updates::state(), updates::State::Available(_)) {
                install_update();
            } else {
                updates::check();
            }
        });

        window.on_run_as_administrator_toggled(|enabled| {
            if let Some(app) = current() {
                app.set_run_as_administrator(enabled);
            }
        });

        window.on_start_at_login_toggled(|enabled| {
            let Some(app) = current() else { return };
            if sign_in_out_of_reach() {
                change_sign_in_as_administrator(enabled);
                return;
            }
            let rights = sign_in_rights(app.settings.borrow().run_as_administrator());
            if let Err(error) = autostart::set_enabled(enabled, rights) {
                log::error!("could not change the sign-in entry: {error}");
            }
            // Show what the system now says, which is the old state if the change failed.
            if let Some(window) = app.window.borrow().as_ref() {
                window.set_start_at_login(autostart::is_enabled());
            }
        });

        window.on_plugin_toggled(|id, enabled| {
            let Some(app) = current() else { return };
            app.set_plugin_enabled(&id, enabled);
        });

        let taskbar_switch = TaskbarSwitchSettings::from_value(
            self.settings
                .borrow()
                .plugin_settings(stagehand_taskbar_switch::ID),
        );
        window.set_taskbar_switch(plugins::taskbar_switch_options(&taskbar_switch));
        window.on_taskbar_switch_changed(|options| {
            let Some(app) = current() else { return };
            let settings = plugins::taskbar_switch_settings(&options);
            app.set_plugin_settings(stagehand_taskbar_switch::ID, settings.to_value());
        });

        let laser_pointer = LaserPointerSettings::from_value(
            self.settings
                .borrow()
                .plugin_settings(stagehand_laser_pointer::ID),
        );
        window.set_shortcut_keys(plugins::shortcut_keys());
        window.set_laser_pointer(plugins::laser_pointer_options(&laser_pointer));
        window.on_laser_pointer_changed(|options| {
            let Some(app) = current() else { return };
            app.save_laser_pointer(&options);
        });

        let presenter_window = PresenterWindowSettings::from_value(
            self.settings
                .borrow()
                .plugin_settings(stagehand_presenter_window::ID),
        );
        window.set_presenter_window(plugins::presenter_window_options(&presenter_window));
        window.on_presenter_window_changed(|options| {
            let Some(app) = current() else { return };
            app.save_presenter_window(&options);
        });

        let recording = window.global::<ShortcutRecording>();
        recording.on_start(|target| {
            let Some(app) = current() else { return };
            app.start_recording(&target);
        });
        recording.on_stop(|| {
            let Some(app) = current() else { return };
            app.stop_recording();
        });

        window.window().on_close_requested(|| {
            // The window cannot be dropped from inside its own callback, so that is
            // left to the event loop's next turn.
            let _ = slint::invoke_from_event_loop(|| {
                if let Some(app) = current() {
                    app.recorder.borrow_mut().take();
                    app.window.borrow_mut().take();
                }
            });
            CloseRequestResponse::HideWindow
        });

        Ok(window)
    }

    /// Stores whether to look for updates, and starts or stops looking.
    fn set_check_for_updates(&self, enabled: bool) {
        let mut settings = self.settings.borrow_mut();
        settings.set_check_for_updates(enabled);
        if let Err(error) = self.store.save(&settings) {
            log::error!("could not save the settings: {error}");
        }
        drop(settings);
        if let Some(window) = self.window.borrow().as_ref() {
            window.set_check_for_updates(enabled);
        }
        updates::schedule(enabled);
    }

    /// Stores whether Stagehand runs as administrator. Switching it on starts
    /// Stagehand again with those rights there and then, after Windows has asked.
    /// Switching it off is for the next start: rights cannot be given back.
    fn set_run_as_administrator(&self, enabled: bool) {
        let store = |enabled: bool| {
            let mut settings = self.settings.borrow_mut();
            settings.set_run_as_administrator(enabled);
            if let Err(error) = self.store.save(&settings) {
                log::error!("could not save the settings: {error}");
            }
            drop(settings);
            // The switch shows what is stored, which it does not change by itself.
            if let Some(window) = self.window.borrow().as_ref() {
                window.set_run_as_administrator(enabled);
            }
        };
        store(enabled);
        // With the rights already, sign-in can be set to start with them, or without,
        // at once. Without, an instance that has them takes care of starting with them;
        // starting without them is asked for now, or the next sign-in would still be
        // as administrator.
        if !enabled && sign_in_out_of_reach() {
            change_sign_in_as_administrator(true);
        } else {
            refresh_sign_in(enabled);
        }
        if !enabled || rights::elevation() != Elevation::Available {
            return;
        }
        match rights::restart_elevated(&crate::restart_arguments()) {
            Ok(()) => {
                log::info!("starting again as administrator");
                let _ = slint::quit_event_loop();
            }
            Err(error) => {
                // The user said no to Windows, so the switch goes back.
                log::warn!("could not start as administrator: {error}");
                store(false);
            }
        }
    }

    fn save_laser_pointer(&self, options: &crate::LaserPointerOptions) {
        let settings = plugins::laser_pointer_settings(options);
        self.set_plugin_settings(stagehand_laser_pointer::ID, settings.to_value());
    }

    fn save_presenter_window(&self, options: &crate::PresenterWindowOptions) {
        let settings = plugins::presenter_window_settings(options);
        self.set_plugin_settings(stagehand_presenter_window::ID, settings.to_value());
    }

    /// Starts listening for the keys of the shortcut the settings window calls `target`.
    fn start_recording(&self, target: &str) {
        let window = self.window.borrow();
        let Some(window) = window.as_ref() else {
            return;
        };
        // Only one shortcut is recorded at a time.
        self.recorder.borrow_mut().take();
        let recorder = Recorder::start(|event| {
            // Called in the middle of the system handing over a key, which is no place
            // to change the window from.
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(app) = current() {
                    app.recorded(event);
                }
            });
        });
        let recording = window.global::<ShortcutRecording>();
        match recorder {
            Ok(recorder) => {
                *self.recorder.borrow_mut() = Some(recorder);
                recording.set_held(ShortcutOptions::default());
                recording.set_hint("".into());
                recording.set_target(target.into());
            }
            Err(error) => {
                log::error!("could not record a shortcut: {error}");
                recording.set_target("".into());
            }
        }
    }

    fn stop_recording(&self) {
        self.recorder.borrow_mut().take();
        if let Some(window) = self.window.borrow().as_ref() {
            window.global::<ShortcutRecording>().set_target("".into());
        }
    }

    /// Handles a key pressed while a shortcut is being recorded.
    fn recorded(&self, event: shortcut_recorder::Event) {
        // A key that was already on its way when recording stopped.
        if self.recorder.borrow().is_none() {
            return;
        }
        let (modifiers, virtual_key) = match event {
            shortcut_recorder::Event::Held(modifiers) => (modifiers, None),
            shortcut_recorder::Event::Pressed {
                modifiers,
                virtual_key,
            } => (modifiers, Some(virtual_key)),
        };
        if virtual_key == Some(shortcut_recorder::ESCAPE) && !modifiers.any() {
            self.stop_recording();
            return;
        }

        let hint = {
            let window = self.window.borrow();
            let Some(window) = window.as_ref() else {
                return;
            };
            let recording = window.global::<ShortcutRecording>();
            recording.set_held(ShortcutOptions {
                win: modifiers.win,
                ctrl: modifiers.ctrl,
                alt: modifiers.alt,
                shift: modifiers.shift,
                key: 0,
            });
            let Some(virtual_key) = virtual_key else {
                return;
            };
            let target = recording.get_target();
            let key = Key::all().find(|key| key.virtual_key() == virtual_key);
            let shortcut = key.map(|key| Shortcut {
                win: modifiers.win,
                ctrl: modifiers.ctrl,
                alt: modifiers.alt,
                shift: modifiers.shift,
                key,
            });
            match shortcut {
                None => Some("Use a letter, a digit or F1 to F24 as the key.".to_owned()),
                Some(shortcut) if !shortcut.is_usable() => {
                    Some("Hold Win, Ctrl or Alt together with a letter or a digit.".to_owned())
                }
                Some(shortcut) => match plugins::shortcut_user(window, shortcut, &target) {
                    Some(user) => Some(format!("{shortcut} is already used to {user}.")),
                    None => {
                        self.set_shortcut(window, &target, shortcut);
                        None
                    }
                },
            }
        };
        match hint {
            Some(hint) => {
                if let Some(window) = self.window.borrow().as_ref() {
                    window.global::<ShortcutRecording>().set_hint(hint.into());
                }
            }
            None => self.stop_recording(),
        }
    }

    /// Makes `shortcut` the one the settings window calls `target`, and saves it.
    fn set_shortcut(&self, window: &SettingsWindow, target: &str, shortcut: Shortcut) {
        let shortcut = plugins::shortcut_options(Some(shortcut));
        let mut laser_pointer = window.get_laser_pointer();
        let mut presenter_window = window.get_presenter_window();
        match target {
            plugins::LASER_MOUSE_SHORTCUT => laser_pointer.mouse_shortcut = shortcut,
            plugins::LASER_PEN_SHORTCUT => laser_pointer.pen_shortcut = shortcut,
            plugins::PRESENTER_SHARE_SHORTCUT => presenter_window.share_shortcut = shortcut,
            plugins::PRESENTER_STOP_SHORTCUT => presenter_window.stop_shortcut = shortcut,
            _ => {
                log::error!("the settings window recorded an unknown shortcut: {target}");
                return;
            }
        }
        if target.starts_with(stagehand_laser_pointer::ID) {
            self.save_laser_pointer(&laser_pointer);
            window.set_laser_pointer(laser_pointer);
        } else {
            self.save_presenter_window(&presenter_window);
            window.set_presenter_window(presenter_window);
        }
    }

    fn set_plugin_enabled(&self, id: &str, enabled: bool) {
        let mut settings = self.settings.borrow_mut();
        let result = self
            .host
            .borrow_mut()
            .set_running(id, enabled, settings.plugin_settings(id));
        match result {
            Ok(()) => {
                settings.set_plugin_enabled(id, enabled);
                if let Err(error) = self.store.save(&settings) {
                    log::error!("could not save the settings: {error}");
                }
            }
            Err(error) => log::error!("{error}"),
        }
        drop(settings);
        // Redraw the list from what is actually running, so a plugin that failed to
        // start does not keep its switch on.
        if let Some(window) = self.window.borrow().as_ref() {
            window.set_plugins(self.plugin_entries());
        }
    }

    /// Stores a plugin's settings and hands them to the plugin if it is running.
    fn set_plugin_settings(&self, id: &str, value: Value) {
        let mut settings = self.settings.borrow_mut();
        if let Err(error) = self.host.borrow_mut().apply_settings(id, &value) {
            log::error!("{error}");
        }
        // Stored even when the plugin refused them, so that what the window shows and
        // what is saved stay the same.
        settings.set_plugin_settings(id, value);
        if let Err(error) = self.store.save(&settings) {
            log::error!("could not save the settings: {error}");
        }
    }

    fn plugin_entries(&self) -> ModelRc<PluginEntry> {
        let entries: Vec<PluginEntry> = self
            .host
            .borrow()
            .statuses()
            .into_iter()
            .map(|status| PluginEntry {
                id: status.info.id.into(),
                name: status.info.name.into(),
                description: status.info.description.into(),
                enabled: status.running,
                supported: status.supported,
            })
            .collect();
        ModelRc::new(VecModel::from(entries))
    }
}
