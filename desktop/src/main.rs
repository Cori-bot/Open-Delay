#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod alerts;
mod low_level_hotkeys;
mod updates;
use open_delay_core::{Action, Command, CommandResult, Preferences};
use open_delay_service::{default_data_dir, RunningService, Service, CONFIG_NOT_SAVED};
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
};
use tauri::{Emitter, Manager, State};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogResult};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tauri_plugin_notification::NotificationExt;

/// A desktop diagnostic or command refusal. `code` is stable and translated by the
/// window; `message` is English detail kept for logs and older windows.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
struct NativeProblem {
    code: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    subject: Option<String>,
}
impl NativeProblem {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            subject: None,
        }
    }
    fn shortcut(key: &str, error: impl std::fmt::Display) -> Self {
        Self {
            subject: Some(key.to_owned()),
            ..Self::new("shortcut_unavailable", format!("Shortcut {key}: {error}"))
        }
    }
    fn state_unavailable() -> Self {
        Self::new("desktop_state_unavailable", "Desktop state unavailable")
    }
}
/// `desktop-status` payload: coded `problems`, plus their text in `errors` for older windows.
fn status_payload(problems: &[NativeProblem]) -> serde_json::Value {
    let errors: Vec<_> = problems.iter().map(|problem| &problem.message).collect();
    serde_json::json!({"errors": errors, "problems": problems})
}

#[derive(Clone, Serialize)]
struct ServiceInfo {
    api_base: String,
    error: Option<String>,
    native_errors: Vec<NativeProblem>,
}
struct DesktopState {
    running: Mutex<Option<RunningService>>,
    info: Mutex<ServiceInfo>,
    data: PathBuf,
    web: PathBuf,
    lifecycle: tokio::sync::Mutex<()>,
    native_commands: tokio::sync::mpsc::Sender<NativeCommand>,
    native_command_drops: Arc<std::sync::atomic::AtomicU64>,
    low_level_hotkeys: Mutex<Option<low_level_hotkeys::HookWorker>>,
    quit_after_drain: Mutex<bool>,
}

/// Longest wait at exit for a restart, update or API stop to finish.
const EXIT_LIFECYCLE_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Native commands (shortcuts, tray) waiting for the single worker.
const NATIVE_COMMAND_QUEUE: usize = 32;

struct NativeCommand {
    service: Service,
    label: &'static str,
    name: &'static str,
}

impl ServiceInfo {
    fn running(port: u16, native_errors: Vec<NativeProblem>) -> Self {
        Self {
            api_base: format!("http://127.0.0.1:{port}"),
            error: None,
            native_errors,
        }
    }

    fn mark_down(&mut self, error: &str) {
        self.api_base.clear();
        self.error = Some(error.to_owned());
    }

    fn errors(&self) -> Vec<NativeProblem> {
        let mut errors = self.native_errors.clone();
        errors.extend(
            self.error
                .as_ref()
                .map(|error| NativeProblem::new("engine_unavailable", error)),
        );
        errors
    }
}

/// Opens the Stream Deck plugin built for this exact app version, from the
/// official GitHub release, in the default browser. The URL is fixed here so
/// the window can never ask to open an arbitrary address.
#[tauri::command]
fn open_streamdeck_plugin_download(app: tauri::AppHandle) -> Result<(), NativeProblem> {
    use tauri_plugin_opener::OpenerExt;
    let version = env!("CARGO_PKG_VERSION");
    let url = format!(
        "https://github.com/Cori-bot/Open-Delay/releases/download/v{version}/Open-Delay_{version}.streamDeckPlugin"
    );
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|error| NativeProblem::new("open_failed", error.to_string()))
}

#[tauri::command]
fn test_alert_sound(kind: String) -> Result<(), NativeProblem> {
    let cue = alerts::Cue::parse(&kind).ok_or_else(|| {
        NativeProblem::new("invalid_alert_kind", format!("Unknown alert kind: {kind}"))
    })?;
    if alerts::play_cue(cue) {
        Ok(())
    } else {
        Err(NativeProblem::new(
            "alert_sound_failed",
            "Could not play alert sound",
        ))
    }
}

#[tauri::command]
fn service_info(state: State<'_, DesktopState>) -> Result<ServiceInfo, NativeProblem> {
    state
        .info
        .lock()
        .map(|s| s.clone())
        .map_err(|_| NativeProblem::state_unavailable())
}

#[tauri::command]
fn desktop_status(state: State<'_, DesktopState>) -> Result<serde_json::Value, NativeProblem> {
    let info = state
        .info
        .lock()
        .map_err(|_| NativeProblem::state_unavailable())?;
    Ok(status_payload(&info.errors()))
}

#[tauri::command]
async fn retry_service(
    app: tauri::AppHandle,
    api_port: u16,
    rtmp_port: u16,
) -> Result<ServiceInfo, NativeProblem> {
    let state = app.state::<DesktopState>();
    let _lifecycle = state.lifecycle.lock().await;
    if app.state::<updates::UpdaterState>().is_installing() {
        return Err(NativeProblem::new(
            "update_in_progress",
            "An update installation is in progress",
        ));
    }
    let previous = {
        let mut guard = state
            .running
            .lock()
            .map_err(|_| NativeProblem::state_unavailable())?;
        // The idle check and the stop share the controller lock that
        // publisher admission takes, so no publisher is admitted in between.
        if let Some(running) = guard.as_ref() {
            if !running.service.stop_unless_streaming(false) {
                return Err(NativeProblem::new(
                    "stream_active",
                    "Stop the stream before restarting the local engine",
                ));
            }
        }
        guard.take()
    };
    state
        .info
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .api_base
        .clear();
    if let Some(previous) = previous {
        previous.stop().await;
    }
    let started = start_engine(&state.data, &state.web, Some((api_port, rtmp_port))).await;
    let running = match started {
        Ok(running) => running,
        Err(error) => {
            // The previous engine is already stopped: never keep advertising its address.
            mark_engine_down(&app, &error);
            return Err(NativeProblem::new("engine_unavailable", error));
        }
    };
    watch_engine(&app, &running.service);
    alerts::watch_incidents(&app, &running.service);
    attach_window(&app, &running.service);
    let preferences = running
        .service
        .lock_controller()
        .config()
        .preferences
        .clone();
    let native_errors = apply_engine_preferences(&app, &running.service, &preferences);
    let info = ServiceInfo::running(running.api_addr.port(), native_errors);
    *state
        .running
        .lock()
        .map_err(|_| NativeProblem::state_unavailable())? = Some(running);
    *state
        .info
        .lock()
        .map_err(|_| NativeProblem::state_unavailable())? = info.clone();
    emit_desktop_status(&app, &info.native_errors);
    Ok(info)
}

async fn start_engine(
    data: &std::path::Path,
    web: &std::path::Path,
    ports: Option<(u16, u16)>,
) -> Result<RunningService, String> {
    let (api_port, rtmp_port) = ports.unzip();
    open_delay_service::start_from_disk(
        data.join("config.json"),
        data.into(),
        web.into(),
        api_port,
        rtmp_port,
    )
    .await
    .map_err(|e| e.to_string())
}

fn service(app: &tauri::AppHandle) -> Option<Service> {
    app.state::<DesktopState>()
        .running
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|r| r.service.clone())
}

/// Invalidates the advertised engine address and exposes `error` to the window.
fn mark_engine_down(app: &tauri::AppHandle, error: &str) {
    let state = app.state::<DesktopState>();
    let mut info = state.info.lock().unwrap_or_else(PoisonError::into_inner);
    info.mark_down(error);
    let errors = info.errors();
    drop(info);
    emit_desktop_status(app, &errors);
}

/// An engine stopped from outside the desktop lifecycle (`POST /api/v1/shutdown`) must
/// not leave a stale `running` entry: release it, invalidate the address and notify.
fn watch_engine(app: &tauri::AppHandle, service: &Service) {
    let app = app.clone();
    let shutdown = service.shutdown.clone();
    let instance = service.token.clone();
    tauri::async_runtime::spawn(async move {
        shutdown.cancelled().await;
        let state = app.state::<DesktopState>();
        let _lifecycle = state.lifecycle.lock().await;
        let stopped = {
            let mut running = state.running.lock().unwrap_or_else(PoisonError::into_inner);
            if running
                .as_ref()
                .is_some_and(|r| Arc::ptr_eq(&r.service.token, &instance))
            {
                running.take()
            } else {
                None // Restarted or exiting through the desktop lifecycle.
            }
        };
        if let Some(stopped) = stopped {
            let message = "Le moteur local s'est arrêté (arrêt demandé via l'API) ; relancez-le depuis les réglages. / The local engine stopped after an API shutdown request; restart it from settings.";
            mark_engine_down(&app, message);
            report_native_failure(&app, Some(&stopped.service), message);
            stopped.stop().await;
        }
    });
}

/// Command sent by a native shortcut or tray entry (pure, unit-tested).
fn native_action(name: &str, prefs: &Preferences) -> Action {
    match name {
        "start_delay" => Action::PrepareDelay {
            delay_ms: prefs.buffer_ms,
        },
        "custom_delay" => Action::PrepareDelay {
            delay_ms: prefs.hotkeys.custom_delay_ms,
        },
        "toggle_overlay" => Action::ToggleOverlay,
        "dump" => Action::Dump {
            seconds: prefs.hotkeys.dump_seconds,
        },
        "panic" => Action::Panic,
        _ => Action::GoLive,
    }
}

/// Message to surface when a native command did not fully succeed (pure, unit-tested).
fn native_failure(label: &str, result: &CommandResult, degraded: Option<&str>) -> Option<String> {
    if !result.success {
        let routes: Vec<_> = result
            .results
            .iter()
            .filter(|route| !route.success)
            .map(|route| {
                format!(
                    "{}: {}",
                    route.route_id,
                    route.reason.as_deref().unwrap_or("refused")
                )
            })
            .collect();
        let detail = if routes.is_empty() {
            String::new()
        } else {
            format!(" ({})", routes.join(", "))
        };
        return Some(format!(
            "{label} refusé / refused: {}{detail}",
            result.message
        ));
    }
    if result.reason.as_deref() == Some(CONFIG_NOT_SAVED) {
        return Some(format!("{label}: {}", result.message));
    }
    degraded.map(|reason| {
        format!("{label} exécuté, moteur dégradé / executed, engine degraded ({reason})")
    })
}

/// Logs, records and shows a native notification: never a silent failure.
fn report_native_failure(app: &tauri::AppHandle, service: Option<&Service>, message: &str) {
    eprintln!("{message}");
    if let Some(service) = service {
        service.record("error", message);
    }
    if let Err(error) = app
        .notification()
        .builder()
        .title("Open-Delay")
        .body(message)
        .show()
    {
        eprintln!("Cannot show native notification: {error}");
        if let Some(service) = service {
            service.record(
                "error",
                &format!("Cannot show native notification: {error}"),
            );
        }
    }
}

/// Tray "Open": a missing window or a failed `show` is reported, never
/// silent (unminimize and focus are cosmetic once the window is shown).
fn show_main_window(app: &tauri::AppHandle) -> bool {
    let Some(window) = app.get_webview_window("main") else {
        report_native_failure(
            app,
            service(app).as_ref(),
            "Ouvrir / Open: the Open-Delay window is unavailable; restart the application",
        );
        return false;
    };
    if let Err(error) = window.show() {
        report_native_failure(
            app,
            service(app).as_ref(),
            &format!("Ouvrir / Open: the Open-Delay window could not be shown: {error}"),
        );
        return false;
    }
    let _ = window.unminimize();
    let _ = window.set_focus();
    true
}

/// Event telling the window which page `POST /api/v1/focus` asked for.
const FOCUS_PAGE_EVENT: &str = "focus-page";

/// G: the OBS dock's "open" link (`POST /api/v1/focus`) brings this window forward,
/// on the requested page, instead of opening a second copy of the UI in a browser.
/// The API handler runs on a Tokio worker: it only posts the work to the main thread
/// (`run_on_main_thread` never waits), so it cannot block on the event loop, even
/// while `RunEvent::Exit` stops the engine there. A stopping engine takes nothing.
pub(crate) fn attach_window(app: &tauri::AppHandle, service: &Service) {
    let app = app.clone();
    let shutdown = service.shutdown.clone();
    service.desktop.attach(Arc::new(move |page: Option<&str>| {
        if shutdown.is_cancelled() {
            return false;
        }
        let handle = app.clone();
        let page = page.map(str::to_owned);
        app.run_on_main_thread(move || focus_window(&handle, page.as_deref()))
            .is_ok()
    }));
}

/// Main thread: show, restore and focus the window, then tell it which page to open.
fn focus_window(app: &tauri::AppHandle, page: Option<&str>) {
    if !show_main_window(app) {
        return;
    }
    if let Some(page) = page {
        if let Err(error) = app.emit_to("main", FOCUS_PAGE_EVENT, page) {
            eprintln!("Cannot send the requested page to the window: {error}");
        }
    }
}

fn run_native_command(app: &tauri::AppHandle, label: &'static str, name: &'static str) {
    let Some(service) = service(app) else {
        report_native_failure(
            app,
            None,
            &format!("{label}: moteur local indisponible / local engine unavailable"),
        );
        return;
    };
    let command = NativeCommand {
        service,
        label,
        name,
    };
    // Bounded queue; a refused command is reported, never queued forever.
    match app.state::<DesktopState>().native_commands.try_send(command) {
        Ok(()) => {}
        Err(tokio::sync::mpsc::error::TrySendError::Full(command)) => report_native_failure(
            app,
            Some(&command.service),
            &format!("{label}: trop de commandes en attente, ignorée / too many pending commands, ignored"),
        ),
        Err(tokio::sync::mpsc::error::TrySendError::Closed(command)) => report_native_failure(
            app,
            Some(&command.service),
            "Commande native indisponible / Native command worker unavailable",
        ),
    }
}

async fn dispatch_native_commands(
    app: tauri::AppHandle,
    mut commands: tokio::sync::mpsc::Receiver<NativeCommand>,
) {
    // A single receiver preserves input order, including a Go Live after Prepare.
    while let Some(NativeCommand {
        service,
        label,
        name,
    }) = commands.recv().await
    {
        if service.shutdown.is_cancelled() {
            report_native_failure(
                &app,
                Some(&service),
                &format!("{label}: moteur local indisponible / local engine unavailable"),
            );
            continue;
        }
        let (action, alerts) = {
            let controller = service.lock_controller();
            let prefs = &controller.config().preferences;
            (native_action(name, prefs), prefs.alerts.clone())
        };
        let result = service
            .execute_and_persist(Command {
                id: uuid::Uuid::new_v4().to_string(),
                route_ids: None,
                action,
            })
            .await;
        // The window receives the same full status as from `POST /api/v1/commands`.
        if let Err(error) = app.emit("command-result", service.command_response(&result)) {
            service.record(
                "error",
                &format!("Cannot forward the {name} result to the window: {error}"),
            );
        }
        if let Some(problem) = native_failure(label, &result, service.degraded_reason()) {
            if alerts.sound_on_incident {
                let _ = alerts::play_cue(alerts::Cue::Incident);
            }
            report_native_failure(&app, Some(&service), &problem);
        } else if result.success && alerts.sound_on_hotkey {
            let _ = alerts::play_cue(alerts::Cue::Hotkey);
        }
    }
}

async fn watch_native_command_drops(
    app: tauri::AppHandle,
    drops: Arc<std::sync::atomic::AtomicU64>,
) {
    use std::sync::atomic::Ordering;
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        interval.tick().await;
        let dropped = drops.swap(0, Ordering::Relaxed);
        if dropped > 0 {
            let message = format!(
                "Raccourcis ignorés / Shortcuts ignored: {dropped} native commands could not be queued"
            );
            report_native_failure(&app, service(&app).as_ref(), &message);
        }
    }
}

fn apply_native(
    app: &tauri::AppHandle,
    service: &Service,
    prefs: &Preferences,
) -> Vec<NativeProblem> {
    let mut errors = Vec::new();
    let standard = prefs.hotkeys.mode == open_delay_core::HotkeyMode::Standard;
    if let Err(error) = app.global_shortcut().unregister_all() {
        errors.push(NativeProblem::new(
            "shortcut_reset_failed",
            format!("Cannot unregister old shortcuts: {error}"),
        ));
        return errors;
    }
    let desktop_state = app.state::<DesktopState>();
    let mut low_level = desktop_state
        .low_level_hotkeys
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(mut worker) = low_level.take() {
        if let Err(error) = worker.stop() {
            errors.push(NativeProblem::new(
                "shortcut_reset_failed",
                format!("Cannot stop the low-level keyboard hook: {error}"),
            ));
            *low_level = Some(worker);
            return errors;
        }
    }
    if !standard {
        let bindings = hotkey_actions(prefs)
            .into_iter()
            .filter_map(|(key, name, label)| key.map(|key| (key, name, label)))
            .filter_map(|(key, name, label)| {
                match low_level_hotkeys::Binding::parse(&key, name, label) {
                    Ok(binding) => Some(binding),
                    Err(error) => {
                        errors.push(NativeProblem::shortcut(&key, error));
                        None
                    }
                }
            })
            .collect();
        match low_level_hotkeys::HookWorker::start(
            bindings,
            service.clone(),
            desktop_state.native_commands.clone(),
            desktop_state.native_command_drops.clone(),
        ) {
            Ok(worker) => *low_level = Some(worker),
            Err(error) => errors.push(NativeProblem::new(
                "low_level_shortcuts_unavailable",
                format!("Low-level shortcuts unavailable: {error}"),
            )),
        }
        drop(low_level);
        let startup = if prefs.startup {
            app.autolaunch().enable()
        } else {
            app.autolaunch().disable()
        };
        if let Err(error) = startup {
            errors.push(NativeProblem::new(
                "startup_registration_failed",
                format!("Windows startup: {error}"),
            ));
        }
        return errors;
    }
    drop(low_level);
    let actions = hotkey_actions(prefs);
    for (key, action, label) in actions {
        if let Some(key) = key {
            let result = app
                .global_shortcut()
                .on_shortcut(key.as_str(), move |app, _, event| {
                    if event.state() == ShortcutState::Pressed {
                        run_native_command(app, label, action);
                    }
                });
            if let Err(error) = result {
                errors.push(NativeProblem::shortcut(&key, error));
            }
        }
    }
    let startup = if prefs.startup {
        app.autolaunch().enable()
    } else {
        app.autolaunch().disable()
    };
    if let Err(error) = startup {
        errors.push(NativeProblem::new(
            "startup_registration_failed",
            format!("Windows startup: {error}"),
        ));
    }
    errors
}

fn hotkey_actions(prefs: &Preferences) -> [(Option<String>, &'static str, &'static str); 6] {
    [
        (
            prefs.hotkeys.start_delay.clone(),
            "start_delay",
            "Raccourci délai / Delay hotkey",
        ),
        (
            prefs.hotkeys.go_live.clone(),
            "go_live",
            "Raccourci direct / Go live hotkey",
        ),
        (
            prefs.hotkeys.toggle_overlay.clone(),
            "toggle_overlay",
            "Raccourci overlay / Overlay hotkey",
        ),
        (
            prefs.hotkeys.custom_delay.clone(),
            "custom_delay",
            "Raccourci délai perso / Custom delay hotkey",
        ),
        (
            prefs.hotkeys.dump.clone(),
            "dump",
            "Raccourci couper / Dump hotkey",
        ),
        (
            prefs.hotkeys.panic.clone(),
            "panic",
            "Raccourci panique / Panic hotkey",
        ),
    ]
}

fn emit_desktop_status(app: &tauri::AppHandle, errors: &[NativeProblem]) {
    if let Err(error) = app.emit("desktop-status", status_payload(errors)) {
        eprintln!("Cannot notify native settings status: {error}");
    }
}

fn apply_engine_preferences(
    app: &tauri::AppHandle,
    service: &Service,
    prefs: &Preferences,
) -> Vec<NativeProblem> {
    let mut errors = apply_native(app, service, prefs);
    if let Some(warning) = service.configuration_warning_once() {
        errors.extend(configuration_problems(&warning));
    }
    errors
}

/// One problem per kind of startup configuration warning, so the window does
/// not call every one of them "invalid configuration".
fn configuration_problems(warning: &str) -> Vec<NativeProblem> {
    use open_delay_core::{WARN_RECOVERY_UNSAVED, WARN_ROUTE_DISABLED, WARN_SECRET_UNSAVED};
    let kinds = [
        (WARN_ROUTE_DISABLED, "configuration_route_disabled"),
        (WARN_SECRET_UNSAVED, "configuration_secret_unsaved"),
        (WARN_RECOVERY_UNSAVED, "configuration_save_failed"),
    ];
    let mut problems: Vec<_> = kinds
        .iter()
        .filter(|(marker, _)| warning.contains(marker))
        .map(|(_, code)| NativeProblem::new(code, warning))
        .collect();
    if problems.is_empty() {
        problems.push(NativeProblem::new("configuration_recovered", warning));
    }
    problems
}

#[tauri::command]
fn apply_desktop_preferences(app: tauri::AppHandle) -> Result<serde_json::Value, NativeProblem> {
    let service = service(&app)
        .ok_or_else(|| NativeProblem::new("engine_unavailable", "Local engine unavailable"))?;
    let prefs = service.lock_controller().config().preferences.clone();
    let errors = apply_engine_preferences(&app, &service, &prefs);
    app.state::<DesktopState>()
        .info
        .lock()
        .map_err(|_| NativeProblem::state_unavailable())?
        .native_errors = errors.clone();
    emit_desktop_status(&app, &errors);
    Ok(status_payload(&errors))
}

/// What a quit request does (pure, unit-tested).
#[derive(Debug, PartialEq, Eq)]
enum QuitPlan {
    /// Quit at once.
    Now,
    /// A stream is active: ask first.
    Confirm,
    /// An update is being installed: quitting would cut it.
    Refuse,
}
fn quit_plan(installing: bool, streaming: bool) -> QuitPlan {
    if installing {
        QuitPlan::Refuse
    } else if streaming {
        QuitPlan::Confirm
    } else {
        QuitPlan::Now
    }
}

/// The engine to stop at exit, once no lifecycle operation (restart,
/// update, API stop) still holds it: one waiting for `stop()` has taken it
/// out of `running`. Bounded, so a stuck operation cannot block the exit.
async fn engine_for_exit<T>(
    lifecycle: &tokio::sync::Mutex<()>,
    running: &Mutex<Option<T>>,
    wait: std::time::Duration,
) -> Option<T> {
    // A timeout still stops whatever engine is registered.
    let _lifecycle = tokio::time::timeout(wait, lifecycle.lock()).await;
    running
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
}

fn request_quit(app: &tauri::AppHandle) {
    if let Some(service) = service(app) {
        let status = service.lock_controller().snapshot();
        if status.preferences.drain_on_stop && drain_quit_is_safe(&status) {
            prompt_drain_quit(app);
            return;
        }
    }
    let active = service(app)
        .map(|s| s.lock_controller().snapshot().is_connected)
        .unwrap_or(false);
    let installing = app.state::<updates::UpdaterState>().is_installing();
    if quit_plan(installing, active) == QuitPlan::Refuse {
        report_native_failure(
            app,
            service(app).as_ref(),
            "Quitter / Quit : mise à jour en cours d’installation / an update is being installed",
        );
        return;
    }
    if active {
        let handle = app.clone();
        app.dialog().message("Un stream est actif. Quitter coupe la sortie. / A stream is active. Quitting stops the output.")
            .title("Open-Delay").buttons(MessageDialogButtons::OkCancel)
            .show(move |confirmed|if confirmed {handle.exit(0);});
    } else {
        app.exit(0);
    }
}

/// A pending drain exit is safe only while every connected route is draining
/// and no route is rebuilding after a publisher reconnect.
fn drain_quit_is_safe(status: &open_delay_core::Status) -> bool {
    drain_quit_conditions(status.routes.iter().map(|route| {
        (
            route.is_connected,
            route.draining,
            route.resume_build || route.recovery_reason.as_deref() == Some("publisher_reconnect"),
        )
    }))
}

fn drain_quit_conditions(routes: impl IntoIterator<Item = (bool, bool, bool)>) -> bool {
    let mut active = 0;
    for (connected, draining, reconnecting) in routes {
        if reconnecting || (connected && !draining) {
            return false;
        }
        if connected {
            active += 1;
        }
    }
    active > 0
}

fn prompt_drain_quit(app: &tauri::AppHandle) {
    // A new close prompt supersedes any previous delayed exit. In particular,
    // cancelling this prompt must not leave the old countdown armed.
    cancel_quit_after_drain(app);
    app.dialog()
        .message("Le vidage est en cours. / The buffer is draining.")
        .title("Open-Delay")
        .buttons(MessageDialogButtons::YesNoCancelCustom(
            "Quitter après le vidage / Quit after drain".into(),
            "Quitter maintenant / Quit now".into(),
            "Annuler / Cancel".into(),
        ))
        .show_with_result({
            let app = app.clone();
            move |choice| match drain_quit_choice(choice) {
                DrainQuitChoice::AfterDrain => begin_quit_after_drain(&app),
                DrainQuitChoice::Now => quit_now_after_drain(&app),
                DrainQuitChoice::Cancel => cancel_quit_after_drain(&app),
            }
        });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrainQuitChoice {
    AfterDrain,
    Now,
    Cancel,
}

fn drain_quit_choice(choice: MessageDialogResult) -> DrainQuitChoice {
    match choice {
        MessageDialogResult::Custom(label)
            if label == "Quitter après le vidage / Quit after drain" =>
        {
            DrainQuitChoice::AfterDrain
        }
        MessageDialogResult::Custom(label) if label == "Quitter maintenant / Quit now" => {
            DrainQuitChoice::Now
        }
        _ => DrainQuitChoice::Cancel,
    }
}

fn cancel_quit_after_drain(app: &tauri::AppHandle) {
    *app.state::<DesktopState>()
        .quit_after_drain
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = false;
}

fn drain_quit_has_unsafe_route(status: &open_delay_core::Status) -> bool {
    drain_quit_unsafe_routes(status.routes.iter().map(|route| {
        (
            route.is_connected,
            route.draining,
            route.resume_build || route.recovery_reason.as_deref() == Some("publisher_reconnect"),
        )
    }))
}

fn drain_quit_unsafe_routes(routes: impl IntoIterator<Item = (bool, bool, bool)>) -> bool {
    routes
        .into_iter()
        .any(|(connected, draining, reconnecting)| reconnecting || (connected && !draining))
}

fn begin_quit_after_drain(app: &tauri::AppHandle) {
    let state = app.state::<DesktopState>();
    *state
        .quit_after_drain
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = true;
    let Some(service) = service(app) else {
        app.exit(0);
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            let pending = *app
                .state::<DesktopState>()
                .quit_after_drain
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !pending {
                return;
            }
            let status = service.lock_controller().snapshot();
            if drain_quit_has_unsafe_route(&status) {
                cancel_quit_after_drain(&app);
                return;
            }
            if !status.routes.iter().any(|route| route.draining) {
                if !status.is_connected {
                    quit_now_after_drain(&app);
                } else {
                    cancel_quit_after_drain(&app);
                }
                return;
            }
        }
    });
}

fn quit_now_after_drain(app: &tauri::AppHandle) {
    cancel_quit_after_drain(app);
    if app.state::<updates::UpdaterState>().is_installing() {
        report_native_failure(
            app,
            service(app).as_ref(),
            "Quitter : mise à jour en cours d’installation / Quit: an update is being installed",
        );
        return;
    }
    app.exit(0);
}

fn main() {
    open_delay_service::logging::install_panic_hook(default_data_dir().join("logs"));
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            service_info,
            desktop_status,
            retry_service,
            apply_desktop_preferences,
            open_streamdeck_plugin_download,
            test_alert_sound,
            updates::update_status,
            updates::check_update,
            updates::install_update
        ])
        .setup(|app| {
            app.manage(updates::UpdaterState::new(app.handle()));
            let data = default_data_dir();
            let web = if cfg!(debug_assertions) {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui/dist")
            } else {
                app.path().resource_dir()?.join("web")
            };
            let result = tauri::async_runtime::block_on(start_engine(&data, &web, None));
            let mut watched_engine = None;
            let (running, info) = match result {
                Ok(running) => {
                    watched_engine = Some(running.service.clone());
                    let info = ServiceInfo::running(running.api_addr.port(), Vec::new());
                    (Some(running), info)
                }
                Err(error) => (
                    None,
                    ServiceInfo {
                        api_base: String::new(),
                        error: Some(error),
                        native_errors: vec![],
                    },
                ),
            };
            let (native_commands, commands) = tokio::sync::mpsc::channel(NATIVE_COMMAND_QUEUE);
            let native_command_drops = Arc::new(std::sync::atomic::AtomicU64::new(0));
            app.manage(DesktopState {
                running: Mutex::new(running),
                info: Mutex::new(info),
                data,
                web,
                lifecycle: tokio::sync::Mutex::new(()),
                native_commands,
                native_command_drops,
                low_level_hotkeys: Mutex::new(None),
                quit_after_drain: Mutex::new(false),
            });
            tauri::async_runtime::spawn(dispatch_native_commands(app.handle().clone(), commands));
            tauri::async_runtime::spawn(watch_native_command_drops(
                app.handle().clone(),
                app.state::<DesktopState>().native_command_drops.clone(),
            ));
            if let Some(service) = watched_engine {
                watch_engine(app.handle(), &service);
                alerts::watch_incidents(app.handle(), &service);
                attach_window(app.handle(), &service);
            }
            let show =
                tauri::menu::MenuItem::with_id(app, "show", "Ouvrir / Open", true, None::<&str>)?;
            let live = tauri::menu::MenuItem::with_id(
                app,
                "live",
                "Retour au direct / Go live",
                true,
                None::<&str>,
            )?;
            let quit =
                tauri::menu::MenuItem::with_id(app, "quit", "Quitter / Quit", true, None::<&str>)?;
            let menu = tauri::menu::Menu::with_items(app, &[&show, &live, &quit])?;
            let mut tray = tauri::tray::TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("Open-Delay")
                .show_menu_on_left_click(true);
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.on_menu_event(|app, event| match event.id.as_ref() {
                "show" => {
                    show_main_window(app);
                }
                "live" => run_native_command(app, "Retour au direct / Go live", "go_live"),
                "quit" => request_quit(app),
                _ => {}
            })
            .build(app)?;
            if let Some(s) = service(app.handle()) {
                let prefs = s.lock_controller().config().preferences.clone();
                let errors = apply_engine_preferences(app.handle(), &s, &prefs);
                emit_desktop_status(app.handle(), &errors);
                app.state::<DesktopState>()
                    .info
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .native_errors = errors;
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let app = window.app_handle();
                let quit = service(app)
                    .map(|s| s.lock_controller().config().preferences.quit_on_close)
                    .unwrap_or(true);
                if quit {
                    request_quit(app);
                } else {
                    let _ = window.hide();
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("Cannot create the Open-Delay desktop window");
    app.run(|handle, event| {
        if let tauri::RunEvent::Exit = event {
            let state = handle.state::<DesktopState>();
            if let Some(mut worker) = state
                .low_level_hotkeys
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
                if let Err(error) = worker.stop() {
                    eprintln!("Cannot stop the low-level keyboard hook: {error}");
                }
            }
            // The engine is stopped even if a panic poisoned the state.
            let running = tauri::async_runtime::block_on(engine_for_exit(
                &state.lifecycle,
                &state.running,
                EXIT_LIFECYCLE_WAIT,
            ));
            if let Some(running) = running {
                tauri::async_runtime::block_on(running.stop());
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use open_delay_core::{Config, Controller};

    #[test]
    fn main_window_has_explicit_application_permissions() {
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        let permissions = capability["permissions"].as_array().unwrap();
        for command in [
            "service_info",
            "desktop_status",
            "retry_service",
            "apply_desktop_preferences",
            "update_status",
            "check_update",
            "install_update",
            "open_streamdeck_plugin_download",
            "test_alert_sound",
        ] {
            let permission = format!("allow-{}", command.replace('_', "-"));
            assert!(
                permissions.iter().any(|entry| entry == &permission),
                "{permission}"
            );
        }
    }

    #[test]
    fn configuration_warnings_get_one_code_per_kind() {
        let code = |warning: &str| -> Vec<&'static str> {
            configuration_problems(warning)
                .iter()
                .map(|p| p.code)
                .collect()
        };
        assert_eq!(
            code("Route(s) custom disabled: the server URL path looked like it contained a stream key"),
            ["configuration_route_disabled"]
        );
        assert_eq!(
            code("A new LAN secret was generated but could not be saved: denied"),
            ["configuration_secret_unsaved"]
        );
        assert_eq!(
            code("Configuration was invalid (x); it was moved to y and defaults were restored"),
            ["configuration_recovered"]
        );
    }

    #[test]
    fn failed_restart_invalidates_old_address_and_reports_error() {
        let mut info = ServiceInfo {
            api_base: "http://127.0.0.1:34000".into(),
            error: None,
            native_errors: vec![NativeProblem::shortcut(
                "Ctrl+L",
                "HotKey already registered",
            )],
        };
        info.mark_down("restart failed");
        assert!(info.api_base.is_empty());
        assert_eq!(info.error.as_deref(), Some("restart failed"));
        let codes: Vec<_> = info.errors().iter().map(|problem| problem.code).collect();
        assert_eq!(codes, ["shortcut_unavailable", "engine_unavailable"]);
    }

    #[test]
    fn desktop_diagnostics_carry_a_stable_code_and_the_legacy_text() {
        let problems = [
            NativeProblem::shortcut("Ctrl+L", "HotKey already registered"),
            NativeProblem::new(
                "stream_active",
                "Stop the stream before restarting the local engine",
            ),
        ];
        let payload = status_payload(&problems);
        assert_eq!(payload["problems"][0]["code"], "shortcut_unavailable");
        assert_eq!(payload["problems"][0]["subject"], "Ctrl+L");
        assert_eq!(payload["problems"][1]["code"], "stream_active");
        assert!(payload["problems"][1].get("subject").is_none());
        // Older windows only read `errors`: keep the English text there.
        assert_eq!(
            payload["errors"][0],
            "Shortcut Ctrl+L: HotKey already registered"
        );
        let refused = serde_json::to_value(&problems[1]).unwrap();
        assert_eq!(refused["code"], "stream_active");
        assert_eq!(
            refused["message"],
            "Stop the stream before restarting the local engine"
        );
    }

    #[test]
    fn quitting_is_refused_while_an_update_installs() {
        assert_eq!(quit_plan(true, false), QuitPlan::Refuse);
        assert_eq!(quit_plan(true, true), QuitPlan::Refuse);
        assert_eq!(quit_plan(false, true), QuitPlan::Confirm);
        assert_eq!(quit_plan(false, false), QuitPlan::Now);
    }

    #[test]
    fn drain_quit_requires_all_active_routes_draining_without_obs_reconnect() {
        assert!(!drain_quit_conditions([]));
        assert!(drain_quit_conditions([(true, true, false)]));
        assert!(!drain_quit_conditions([
            (true, true, false),
            (true, false, false)
        ]));
        assert!(!drain_quit_conditions([(true, true, true)]));
        assert!(drain_quit_unsafe_routes([
            (true, true, false),
            (true, false, false)
        ]));
        assert!(!drain_quit_unsafe_routes([(false, false, false)]));
    }

    #[test]
    fn drain_dialog_custom_labels_map_to_the_three_real_choices() {
        assert_eq!(
            drain_quit_choice(MessageDialogResult::Custom(
                "Quitter après le vidage / Quit after drain".into()
            )),
            DrainQuitChoice::AfterDrain
        );
        assert_eq!(
            drain_quit_choice(MessageDialogResult::Custom(
                "Quitter maintenant / Quit now".into()
            )),
            DrainQuitChoice::Now
        );
        assert_eq!(
            drain_quit_choice(MessageDialogResult::Custom("Annuler / Cancel".into())),
            DrainQuitChoice::Cancel
        );
        assert_eq!(
            drain_quit_choice(MessageDialogResult::Cancel),
            DrainQuitChoice::Cancel
        );
    }

    /// An exit during a lifecycle operation that has taken the engine
    /// out of `running` (stopping it) waits for it instead of exiting at once.
    #[tokio::test]
    async fn exit_waits_for_a_lifecycle_operation_in_progress() {
        let lifecycle = Arc::new(tokio::sync::Mutex::new(()));
        let running = Arc::new(Mutex::new(None::<u32>));
        let operation = lifecycle.clone().lock_owned().await;
        let exit = {
            let (lifecycle, running) = (lifecycle.clone(), running.clone());
            tokio::spawn(async move {
                engine_for_exit(&lifecycle, &running, std::time::Duration::from_secs(5)).await
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!exit.is_finished(), "exit did not wait for the operation");
        // The operation ends with a restarted engine: exit stops that one.
        *running.lock().unwrap() = Some(7);
        drop(operation);
        assert_eq!(exit.await.unwrap(), Some(7));
        // A stuck operation delays the exit only up to the bound.
        let _stuck = lifecycle.clone().lock_owned().await;
        *running.lock().unwrap() = Some(8);
        let started = std::time::Instant::now();
        let taken =
            engine_for_exit(&lifecycle, &running, std::time::Duration::from_millis(200)).await;
        assert_eq!(taken, Some(8));
        assert!(started.elapsed() >= std::time::Duration::from_millis(200));
    }

    fn result(command: Action) -> CommandResult {
        let mut controller = Controller::new(Config::initial()).unwrap();
        controller.execute(Command {
            id: "native-test".into(),
            route_ids: None,
            action: command,
        })
    }

    #[test]
    fn hotkeys_resolve_delays_from_current_preferences() {
        let mut prefs = Config::initial().preferences;
        prefs.buffer_ms = 12_000;
        prefs.hotkeys.custom_delay_ms = 45_000;
        assert!(matches!(
            native_action("start_delay", &prefs),
            Action::PrepareDelay { delay_ms: 12_000 }
        ));
        assert!(matches!(
            native_action("custom_delay", &prefs),
            Action::PrepareDelay { delay_ms: 45_000 }
        ));
        assert!(matches!(
            native_action("toggle_overlay", &prefs),
            Action::ToggleOverlay
        ));
        assert!(matches!(native_action("go_live", &prefs), Action::GoLive));
        prefs.hotkeys.dump_seconds = 10;
        assert!(matches!(
            native_action("dump", &prefs),
            Action::Dump { seconds: 10 }
        ));
        assert!(matches!(native_action("panic", &prefs), Action::Panic));
    }

    #[test]
    fn native_failures_are_never_silent() {
        let ok = result(Action::ToggleOverlay);
        assert!(ok.success);
        assert_eq!(native_failure("Go live", &ok, None), None);
        assert!(
            native_failure("Go live", &ok, Some("controller_lock_poisoned"))
                .unwrap()
                .contains("controller_lock_poisoned")
        );
        let mut unsaved = ok.clone();
        unsaved.reason = Some(CONFIG_NOT_SAVED.into());
        unsaved.message = "applied, but not saved".into();
        assert!(native_failure("Delay", &unsaved, None)
            .unwrap()
            .contains("not saved"));
        let refused = result(Action::SetDelay {
            delay_ms: 10_000_000,
        });
        assert!(!refused.success);
        assert!(native_failure("Delay", &refused, None)
            .unwrap()
            .contains(&refused.message));
    }
}
