#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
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
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tauri_plugin_notification::NotificationExt;

#[derive(Clone, Serialize)]
struct ServiceInfo {
    api_base: String,
    error: Option<String>,
    native_errors: Vec<String>,
}
struct DesktopState {
    running: Mutex<Option<RunningService>>,
    info: Mutex<ServiceInfo>,
    data: PathBuf,
    web: PathBuf,
    lifecycle: tokio::sync::Mutex<()>,
    native_commands: tokio::sync::mpsc::UnboundedSender<NativeCommand>,
}

struct NativeCommand {
    service: Service,
    label: &'static str,
    name: &'static str,
}

impl ServiceInfo {
    fn mark_down(&mut self, error: &str) {
        self.api_base.clear();
        self.error = Some(error.to_owned());
    }

    fn errors(&self) -> Vec<String> {
        let mut errors = self.native_errors.clone();
        errors.extend(self.error.clone());
        errors
    }
}

#[tauri::command]
fn service_info(state: State<'_, DesktopState>) -> Result<ServiceInfo, String> {
    state
        .info
        .lock()
        .map(|s| s.clone())
        .map_err(|_| "Desktop state unavailable".into())
}

#[tauri::command]
fn desktop_status(state: State<'_, DesktopState>) -> Result<serde_json::Value, String> {
    let info = state.info.lock().map_err(|_| "Desktop state unavailable")?;
    Ok(serde_json::json!({"errors": info.errors()}))
}

#[tauri::command]
async fn retry_service(
    app: tauri::AppHandle,
    api_port: u16,
    rtmp_port: u16,
) -> Result<ServiceInfo, String> {
    let state = app.state::<DesktopState>();
    let _lifecycle = state.lifecycle.lock().await;
    if app.state::<updates::UpdaterState>().is_installing() {
        return Err("An update installation is in progress".into());
    }
    let previous = {
        let mut guard = state
            .running
            .lock()
            .map_err(|_| "Desktop state unavailable")?;
        if let Some(running) = guard.as_ref() {
            if running
                .service
                .controller
                .lock()
                .map_err(|_| "Controller unavailable")?
                .snapshot()
                .routes
                .iter()
                .any(|route| route.is_connected)
            {
                return Err("Stop the stream before restarting the local engine".into());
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
            return Err(error);
        }
    };
    watch_engine(&app, &running.service);
    let preferences = running
        .service
        .lock_controller()
        .config()
        .preferences
        .clone();
    let native_errors = apply_engine_preferences(&app, &running.service, &preferences);
    let info = ServiceInfo {
        api_base: format!("http://127.0.0.1:{}", running.api_addr.port()),
        error: None,
        native_errors,
    };
    *state
        .running
        .lock()
        .map_err(|_| "Desktop state unavailable")? = Some(running);
    *state.info.lock().map_err(|_| "Desktop state unavailable")? = info.clone();
    emit_desktop_status(&app, &info.native_errors);
    Ok(info)
}

async fn start_engine(
    data: &std::path::Path,
    web: &std::path::Path,
    ports: Option<(u16, u16)>,
) -> Result<RunningService, String> {
    open_delay_service::start_from_disk(
        data.join("config.json"),
        data.into(),
        web.into(),
        ports.map(|pair| pair.0),
        ports.map(|pair| pair.1),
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
    if let Err(error) = app.state::<DesktopState>().native_commands.send(command) {
        report_native_failure(
            app,
            Some(&error.0.service),
            "Commande native indisponible / Native command worker unavailable",
        );
    }
}

async fn dispatch_native_commands(
    app: tauri::AppHandle,
    mut commands: tokio::sync::mpsc::UnboundedReceiver<NativeCommand>,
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
        let action = native_action(name, &service.lock_controller().config().preferences);
        let result = service
            .execute_and_persist(Command {
                id: uuid::Uuid::new_v4().to_string(),
                route_ids: None,
                action,
            })
            .await;
        if let Err(error) = app.emit("command-result", &result) {
            service.record(
                "error",
                &format!("Cannot forward the {name} result to the window: {error}"),
            );
        }
        if let Some(problem) = native_failure(label, &result, service.degraded_reason()) {
            report_native_failure(&app, Some(&service), &problem);
        }
    }
}

fn apply_native(app: &tauri::AppHandle, prefs: &Preferences) -> Vec<String> {
    let mut errors = Vec::new();
    if let Err(error) = app.global_shortcut().unregister_all() {
        errors.push(format!("Cannot unregister old shortcuts: {error}"));
        return errors;
    }
    let actions = [
        (
            &prefs.hotkeys.start_delay,
            "start_delay",
            "Raccourci délai / Delay hotkey",
        ),
        (
            &prefs.hotkeys.go_live,
            "go_live",
            "Raccourci direct / Go live hotkey",
        ),
        (
            &prefs.hotkeys.toggle_overlay,
            "toggle_overlay",
            "Raccourci overlay / Overlay hotkey",
        ),
        (
            &prefs.hotkeys.custom_delay,
            "custom_delay",
            "Raccourci délai perso / Custom delay hotkey",
        ),
    ];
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
                errors.push(format!("Shortcut {key}: {error}"));
            }
        }
    }
    let startup = if prefs.startup {
        app.autolaunch().enable()
    } else {
        app.autolaunch().disable()
    };
    if let Err(error) = startup {
        errors.push(format!("Windows startup: {error}"));
    }
    errors
}

fn emit_desktop_status(app: &tauri::AppHandle, errors: &[String]) {
    if let Err(error) = app.emit("desktop-status", serde_json::json!({"errors": errors})) {
        eprintln!("Cannot notify native settings status: {error}");
    }
}

fn apply_engine_preferences(
    app: &tauri::AppHandle,
    service: &Service,
    prefs: &Preferences,
) -> Vec<String> {
    let mut errors = apply_native(app, prefs);
    errors.extend(service.configuration_warning());
    errors
}

#[tauri::command]
fn apply_desktop_preferences(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let service = service(&app).ok_or("Local engine unavailable")?;
    let prefs = service.lock_controller().config().preferences.clone();
    let errors = apply_engine_preferences(&app, &service, &prefs);
    app.state::<DesktopState>()
        .info
        .lock()
        .map_err(|_| "Desktop state unavailable")?
        .native_errors = errors.clone();
    emit_desktop_status(&app, &errors);
    Ok(serde_json::json!({"errors":errors}))
}

fn request_quit(app: &tauri::AppHandle) {
    let active = service(app)
        .map(|s| s.lock_controller().snapshot().is_connected)
        .unwrap_or(false);
    if active {
        let handle = app.clone();
        app.dialog().message("Un stream est actif. Quitter coupe la sortie. / A stream is active. Quitting stops the output.")
            .title("Open-Delay").buttons(MessageDialogButtons::OkCancel)
            .show(move |confirmed|if confirmed {handle.exit(0);});
    } else {
        app.exit(0);
    }
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    request_quit(&app);
}

fn main() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            service_info,
            desktop_status,
            retry_service,
            apply_desktop_preferences,
            quit_app,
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
                    let info = ServiceInfo {
                        api_base: format!("http://127.0.0.1:{}", running.api_addr.port()),
                        error: None,
                        native_errors: vec![],
                    };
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
            let (native_commands, commands) = tokio::sync::mpsc::unbounded_channel();
            app.manage(DesktopState {
                running: Mutex::new(running),
                info: Mutex::new(info),
                data,
                web,
                lifecycle: tokio::sync::Mutex::new(()),
                native_commands,
            });
            tauri::async_runtime::spawn(dispatch_native_commands(app.handle().clone(), commands));
            if let Some(service) = watched_engine {
                watch_engine(app.handle(), &service);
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
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.show();
                        let _ = window.unminimize();
                        let _ = window.set_focus();
                    }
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
                if let Ok(mut info) = app.state::<DesktopState>().info.lock() {
                    info.native_errors = errors;
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let quit = service(window.app_handle())
                    .map(|s| s.lock_controller().config().preferences.quit_on_close)
                    .unwrap_or(true);
                if quit {
                    request_quit(window.app_handle());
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
            let running = state.running.lock().ok().and_then(|mut r| r.take());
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
        ] {
            let permission = format!("allow-{}", command.replace('_', "-"));
            assert!(
                permissions.iter().any(|entry| entry == &permission),
                "{permission}"
            );
        }
    }

    #[test]
    fn failed_restart_invalidates_old_address_and_reports_error() {
        let mut info = ServiceInfo {
            api_base: "http://127.0.0.1:34000".into(),
            error: None,
            native_errors: vec!["shortcut unavailable".into()],
        };
        info.mark_down("restart failed");
        assert!(info.api_base.is_empty());
        assert_eq!(info.error.as_deref(), Some("restart failed"));
        assert_eq!(info.errors(), ["shortcut unavailable", "restart failed"]);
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
