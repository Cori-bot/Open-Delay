//! Signed updates stay native: the webview never supplies a package URL or bytes.
use crate::{DesktopState, NativeProblem, ServiceInfo};
use serde::Serialize;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    configured: bool,
    phase: &'static str,
    current_version: String,
    version: Option<String>,
    notes: Option<String>,
    downloaded: u64,
    total: Option<u64>,
    error: Option<String>,
}
struct Inner {
    snapshot: Snapshot,
    pending: Option<Update>,
}
pub struct UpdaterState {
    inner: Mutex<Inner>,
    operation: tokio::sync::Mutex<()>,
    installing: AtomicBool,
    settings: Option<tauri_plugin_updater::Config>,
}
impl UpdaterState {
    pub fn new(app: &tauri::AppHandle) -> Self {
        let settings = app
            .config()
            .plugins
            .0
            .get("updater")
            .cloned()
            .map(serde_json::from_value::<tauri_plugin_updater::Config>)
            .transpose();
        let (settings, error) = match settings {
            Ok(Some(settings)) if secure_config(&settings) => (Some(settings), None),
            Ok(None) => (None, None),
            _ => (
                None,
                Some(
                    "The updater configuration must use a public key, signed versions, and secure HTTPS endpoints"
                        .into(),
                ),
            ),
        };
        Self {
            inner: Mutex::new(Inner {
                snapshot: Snapshot {
                    configured: settings.is_some(),
                    phase: if error.is_some() { "error" } else { "idle" },
                    current_version: app.package_info().version.to_string(),
                    version: None,
                    notes: None,
                    downloaded: 0,
                    total: None,
                    error,
                },
                pending: None,
            }),
            operation: tokio::sync::Mutex::new(()),
            installing: AtomicBool::new(false),
            settings,
        }
    }
    pub fn is_installing(&self) -> bool {
        self.installing.load(Ordering::Acquire)
    }
    fn snapshot(&self) -> Result<Snapshot, NativeProblem> {
        self.inner
            .lock()
            .map(|inner| inner.snapshot.clone())
            .map_err(|_| state_unavailable())
    }
    fn change(
        &self,
        app: &tauri::AppHandle,
        edit: impl FnOnce(&mut Inner),
    ) -> Result<Snapshot, NativeProblem> {
        let snapshot = {
            let mut inner = self.inner.lock().map_err(|_| state_unavailable())?;
            edit(&mut inner);
            inner.snapshot.clone()
        };
        app.emit("update-status", &snapshot).map_err(|e| {
            NativeProblem::new(
                "update_notification_failed",
                format!("Cannot notify the update view: {e}"),
            )
        })?;
        Ok(snapshot)
    }
    fn failure(
        &self,
        app: &tauri::AppHandle,
        error: impl ToString,
    ) -> Result<Snapshot, NativeProblem> {
        self.change(app, |inner| {
            inner.snapshot.phase = "error";
            inner.snapshot.error = Some(error.to_string());
        })
    }
}
/// An operation that ends (error, early return, failed
/// notification) while its phase still says it is running reports an error
/// instead of leaving the view on "checking"/"downloading" forever.
/// Returns whether the phase changed.
fn settle(inner: &mut Inner) -> bool {
    if !matches!(
        inner.snapshot.phase,
        "checking" | "downloading" | "installing"
    ) {
        return false;
    }
    inner.snapshot.phase = "error";
    inner.snapshot.error = Some("The update operation stopped unexpectedly; retry it".into());
    true
}
/// Settles the phase when an update command returns, whatever the path.
struct Settle<'a> {
    state: &'a UpdaterState,
    app: &'a tauri::AppHandle,
}
impl Drop for Settle<'_> {
    fn drop(&mut self) {
        let snapshot = {
            let Ok(mut inner) = self.state.inner.lock() else {
                return;
            };
            if !settle(&mut inner) {
                return;
            }
            inner.snapshot.clone()
        };
        if let Err(error) = self.app.emit("update-status", &snapshot) {
            eprintln!("Cannot notify the update view: {error}");
        }
    }
}
/// Whether to publish download progress; `None` before the
/// first report (no `Instant` arithmetic that panics right after boot).
fn progress_due(last: Option<Instant>, downloaded: u64, total: Option<u64>) -> bool {
    last.is_none_or(|last| last.elapsed() >= Duration::from_millis(100))
        || total == Some(downloaded)
}
/// Command refusals carry a stable code translated by the window, like `NativeProblem`
/// elsewhere in the shell. Failures of the update itself stay in `Snapshot::error`.
fn state_unavailable() -> NativeProblem {
    NativeProblem::new("updater_state_unavailable", "Updater state unavailable")
}
fn busy() -> NativeProblem {
    NativeProblem::new("update_busy", "An update operation is already running")
}
fn secure_config(config: &tauri_plugin_updater::Config) -> bool {
    !config.pubkey.trim().is_empty()
        && !config.endpoints.is_empty()
        && config.endpoints.iter().all(|url| {
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        })
        && !config.dangerous_insecure_transport_protocol
        && !config.dangerous_accept_invalid_certs
        && !config.dangerous_accept_invalid_hostnames
        && !config.allow_downgrades
        && config.require_signed_version
}
fn any_route_connected(service: &open_delay_service::Service) -> Result<bool, String> {
    // A poisoned controller is recovered (and reported) as everywhere else.
    Ok(active_output(&service.lock_controller().snapshot()))
}
fn active_output(status: &open_delay_core::Status) -> bool {
    status.routes.iter().any(|route| route.is_connected)
}
fn ensure_idle(app: &tauri::AppHandle) -> Result<(), String> {
    let state = app.state::<DesktopState>();
    let running = state
        .running
        .lock()
        .map_err(|_| "Desktop state unavailable")?;
    if let Some(running) = running.as_ref() {
        if any_route_connected(&running.service)? {
            return Err("Stop every streaming output before installing an update".into());
        }
    }
    Ok(())
}
struct Installing<'a>(&'a AtomicBool);
impl Drop for Installing<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[tauri::command]
pub fn update_status(app: tauri::AppHandle) -> Result<Snapshot, NativeProblem> {
    app.state::<UpdaterState>().snapshot()
}
#[tauri::command]
pub async fn check_update(app: tauri::AppHandle) -> Result<Snapshot, NativeProblem> {
    let state = app.state::<UpdaterState>();
    let _operation = state.operation.try_lock().map_err(|_| busy())?;
    let _settle = Settle {
        state: &state,
        app: &app,
    };
    let Some(settings) = state.settings.as_ref() else {
        return state.failure(&app, "Updates are not configured in this build");
    };
    state.change(&app, |inner| {
        inner.pending = None;
        inner.snapshot.phase = "checking";
        inner.snapshot.error = None;
        inner.snapshot.version = None;
        inner.snapshot.notes = None;
        inner.snapshot.downloaded = 0;
        inner.snapshot.total = None;
    })?;
    let result = async {
        let updater = app
            .updater_builder()
            .pubkey(settings.pubkey.clone())
            .endpoints(settings.endpoints.clone())
            .map_err(|e| e.to_string())?
            .timeout(Duration::from_secs(30))
            .configure_client(|client| client.https_only(true))
            .build()
            .map_err(|e| e.to_string())?;
        updater.check().await.map_err(|e| e.to_string())
    }
    .await;
    match result {
        Ok(update) => {
            if update.as_ref().is_some_and(|update| {
                update.download_url.scheme() != "https"
                    || !update.download_url.username().is_empty()
                    || update.download_url.password().is_some()
            }) {
                return state.failure(
                    &app,
                    "The update package must use a secure HTTPS URL without credentials",
                );
            }
            state.change(&app, |inner| {
                inner.snapshot.phase = if update.is_some() {
                    "available"
                } else {
                    "up_to_date"
                };
                inner.snapshot.version = update.as_ref().map(|update| update.version.clone());
                inner.snapshot.notes = update.as_ref().and_then(|update| update.body.clone());
                inner.pending = update;
            })
        }
        Err(error) => state.failure(&app, error),
    }
}

#[tauri::command]
pub async fn install_update(app: tauri::AppHandle) -> Result<Snapshot, NativeProblem> {
    let state = app.state::<UpdaterState>();
    let _operation = state.operation.try_lock().map_err(|_| busy())?;
    let _settle = Settle {
        state: &state,
        app: &app,
    };
    if state.settings.is_none() {
        return state.failure(&app, "Updates are not configured in this build");
    }
    if let Err(error) = ensure_idle(&app) {
        return state.failure(&app, error);
    }
    let update = state
        .inner
        .lock()
        .map_err(|_| state_unavailable())?
        .pending
        .clone();
    let Some(mut update) = update else {
        return state.failure(&app, "Check for an update before installing it");
    };
    update.timeout = Some(Duration::from_secs(300));
    state.installing.store(true, Ordering::Release);
    let _installing = Installing(&state.installing);
    state.change(&app, |inner| {
        inner.snapshot.phase = "downloading";
        inner.snapshot.error = None;
        inner.snapshot.downloaded = 0;
        inner.snapshot.total = None;
    })?;
    let mut downloaded = 0u64;
    let mut last_progress = None;
    let bytes = match update
        .download(
            |chunk, total| {
                downloaded = downloaded.saturating_add(chunk as u64);
                if progress_due(last_progress, downloaded, total) {
                    let _ = state.change(&app, |inner| {
                        inner.snapshot.downloaded = downloaded;
                        inner.snapshot.total = total;
                    });
                    last_progress = Some(Instant::now());
                }
            },
            || {},
        )
        .await
    {
        Ok(bytes) => bytes,
        Err(error) => return state.failure(&app, error),
    };
    // Download verifies the signature. Recheck every route after the wait, then
    // cancel admission under the same controller lock before draining the engine.
    let desktop = app.state::<DesktopState>();
    let lifecycle = desktop.lifecycle.lock().await;
    // The refusal is reported (an IPC emit) after both the desktop
    // and the controller locks are released.
    let previous = {
        let mut guard = desktop
            .running
            .lock()
            .map_err(|_| NativeProblem::state_unavailable())?;
        let streaming = guard.as_ref().is_some_and(|running| {
            let controller = running.service.lock_controller();
            let streaming = active_output(&controller.snapshot());
            if !streaming {
                running.service.shutdown.cancel();
            }
            streaming
        });
        if streaming {
            None
        } else {
            Some(guard.take())
        }
    };
    let Some(previous) = previous else {
        return state.failure(&app, "A streaming output started during download. Stop every output and retry the installation");
    };
    // Like `retry_service`, the stopped engine's address is never
    // advertised while it stops (the window then asks again).
    desktop
        .info
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .api_base
        .clear();
    let recovery_ports = previous
        .as_ref()
        .map(|running| (running.api_addr.port(), running.rtmp_addr.port()));
    // The snapshot remains readable even if a webview event cannot be delivered.
    // Never abandon a stopped engine solely because a UI notification failed.
    if let Err(error) = state.change(&app, |inner| {
        inner.snapshot.phase = "installing";
        inner.snapshot.downloaded = bytes.len() as u64;
    }) {
        eprintln!("{}", error.message);
    }
    if let Some(previous) = previous {
        previous.stop().await;
    }
    let result = tauri::async_runtime::spawn_blocking(move || update.install(bytes)).await;
    let error = match result {
        Ok(Ok(())) => {
            // `restart` goes through `RunEvent::Exit`, which waits
            // for the lifecycle lock: release it first.
            drop(lifecycle);
            app.restart();
        }
        Ok(Err(error)) => error.to_string(),
        Err(error) => format!("Update installer interrupted: {error}"),
    };
    let recovery = if let Some(ports) = recovery_ports {
        recover_service(&app, ports).await.err()
    } else {
        None
    };
    state.failure(
        &app,
        match recovery {
            Some(recovery) => format!("{error}. Local engine recovery failed: {recovery}"),
            None => error,
        },
    )
}

async fn recover_service(app: &tauri::AppHandle, ports: (u16, u16)) -> Result<(), String> {
    let desktop = app.state::<DesktopState>();
    let result = crate::start_engine(&desktop.data, &desktop.web, Some(ports)).await;
    match result {
        Ok(running) => {
            let prefs = running
                .service
                .lock_controller()
                .config()
                .preferences
                .clone();
            let info = ServiceInfo::running(
                running.api_addr.port(),
                crate::apply_engine_preferences(app, &running.service, &prefs),
            );
            crate::watch_engine(app, &running.service);
            crate::attach_window(app, &running.service);
            *desktop
                .running
                .lock()
                .map_err(|_| "Desktop state unavailable")? = Some(running);
            *desktop
                .info
                .lock()
                .map_err(|_| "Desktop state unavailable")? = info.clone();
            crate::emit_desktop_status(app, &info.native_errors);
            Ok(())
        }
        Err(error) => {
            crate::mark_engine_down(
                app,
                &format!("The local engine could not restart after the failed update: {error}"),
            );
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use open_delay_core::Config;
    #[test]
    fn configuration_requires_secure_endpoints_and_no_bypasses() {
        let value = serde_json::json!({
            "pubkey": "public",
            "endpoints": ["https://github.com/Cori-bot/Open-Delay/releases/latest/download/latest.json"],
            "requireSignedVersion": true
        });
        let config: tauri_plugin_updater::Config = serde_json::from_value(value.clone()).unwrap();
        assert!(secure_config(&config));
        for key in [
            "dangerousInsecureTransportProtocol",
            "dangerousAcceptInvalidCerts",
            "dangerousAcceptInvalidHostnames",
            "allowDowngrades",
        ] {
            let mut invalid = value.clone();
            invalid[key] = true.into();
            assert!(!secure_config(&serde_json::from_value(invalid).unwrap()));
        }
        // Omitting requireSignedVersion or setting it to false must be rejected.
        let mut missing_signed_version = value.clone();
        missing_signed_version
            .as_object_mut()
            .unwrap()
            .remove("requireSignedVersion");
        assert!(!secure_config(
            &serde_json::from_value(missing_signed_version).unwrap()
        ));
        let mut false_signed_version = value.clone();
        false_signed_version["requireSignedVersion"] = false.into();
        assert!(!secure_config(
            &serde_json::from_value(false_signed_version).unwrap()
        ));
        let mut invalid = value;
        invalid["pubkey"] = "".into();
        assert!(!secure_config(&serde_json::from_value(invalid).unwrap()));
    }
    #[test]
    fn update_command_refusals_are_coded_not_plain_text() {
        for (problem, code) in [
            (busy(), "update_busy"),
            (state_unavailable(), "updater_state_unavailable"),
        ] {
            let value = serde_json::to_value(problem).unwrap();
            assert_eq!(value["code"], code);
            assert!(value["message"].as_str().is_some_and(|m| !m.is_empty()));
        }
    }
    fn inner(phase: &'static str) -> Inner {
        Inner {
            snapshot: Snapshot {
                configured: true,
                phase,
                current_version: "0.0.0".into(),
                version: None,
                notes: None,
                downloaded: 0,
                total: None,
                error: None,
            },
            pending: None,
        }
    }
    #[test]
    fn an_interrupted_operation_never_stays_in_progress() {
        for phase in ["checking", "downloading", "installing"] {
            let mut state = inner(phase);
            assert!(settle(&mut state), "{phase}");
            assert_eq!(state.snapshot.phase, "error");
            assert!(state
                .snapshot
                .error
                .as_deref()
                .is_some_and(|e| !e.is_empty()));
        }
        for phase in ["idle", "available", "up_to_date", "error"] {
            let mut state = inner(phase);
            assert!(!settle(&mut state), "{phase}");
            assert_eq!(state.snapshot.phase, phase);
        }
    }
    #[test]
    fn first_progress_needs_no_instant_arithmetic() {
        assert!(progress_due(None, 1, None));
        assert!(!progress_due(Some(Instant::now()), 1, None));
        assert!(progress_due(Some(Instant::now()), 10, Some(10)));
    }
    #[test]
    fn installation_flag_resets_after_a_failed_operation() {
        let flag = AtomicBool::new(true);
        {
            let _guard = Installing(&flag);
            assert!(flag.load(Ordering::Acquire));
        }
        assert!(!flag.load(Ordering::Acquire));
    }
    #[test]
    fn connected_outputs_outside_the_control_group_still_block_installation() {
        let mut config = Config::initial();
        config.routes[0].include_in_group = false;
        let mut controller = open_delay_core::Controller::new(config).unwrap();
        assert!(!active_output(&controller.snapshot()));
        let generation = controller.connect("twitch").unwrap();
        assert!(!controller.snapshot().routes[0].include_in_group);
        assert!(active_output(&controller.snapshot()));
        controller.disconnect("twitch", generation).unwrap();
        assert!(!active_output(&controller.snapshot()));
    }
}
