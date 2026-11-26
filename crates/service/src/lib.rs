//! Local control service and independently implemented RTMP forwarding engine.
pub mod api;
pub mod diagnostics;
pub mod engine;
pub mod overlay;

use fs2::FileExt;
use open_delay_core::{Action, Command, CommandResult, Config, Controller};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};
use tokio::{
    net::TcpListener,
    sync::{broadcast, watch},
};
use tokio_util::sync::CancellationToken;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, serde::Serialize)]
pub struct DiagnosticEntry {
    pub at: String,
    pub level: String,
    pub message: String,
}

#[derive(Clone)]
pub struct Service {
    pub controller: Arc<Mutex<Controller>>,
    pub history: Arc<engine::History>,
    pub token: Arc<String>,
    pub config_path: Arc<PathBuf>,
    pub ui_dir: Arc<PathBuf>,
    pub events: broadcast::Sender<String>,
    pub wake: watch::Sender<u64>,
    pub shutdown: CancellationToken,
    pub api_port: u16,
    pub rtmp_port: u16,
    pub overlay: Arc<Mutex<overlay::OverlayControl>>,
    pub diagnostics: Arc<Mutex<std::collections::VecDeque<DiagnosticEntry>>>,
}

pub struct RunningService {
    pub service: Service,
    pub api_addr: std::net::SocketAddr,
    pub rtmp_addr: std::net::SocketAddr,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    _instance_lock: std::fs::File,
    runtime_path: PathBuf,
}
impl RunningService {
    pub async fn stop(self) {
        self.service.shutdown.cancel();
        for task in self.tasks {
            let _ = task.await;
        }
        if let Err(error) = std::fs::remove_file(&self.runtime_path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!("Cannot remove local discovery file: {error}");
            }
        }
    }
}

/// `CommandResult.reason` when a command executed but its configuration change could not
/// be written to disk (the execution outcome itself is left untouched).
pub const CONFIG_NOT_SAVED: &str = "config_not_saved";
/// `snapshot()["degraded"]` once a panic poisoned the controller mutex.
pub const CONTROLLER_POISONED: &str = "controller_lock_poisoned";
const CONTROLLER_POISONED_MESSAGE: &str =
    "Controller state recovered after an internal panic; restart the engine when the stream allows it";
const CONFIG_WARNING_PREFIX: &str = "Startup configuration: ";

/// Serialises every write of `config.json` in this process (the atomic save uses a
/// per-process temporary name). Lock order: this gate, then the controller, never the
/// reverse. Hidden test hook: holding it simulates a slow or blocked disk.
#[doc(hidden)]
pub fn config_write_gate() -> &'static tokio::sync::Mutex<()> {
    static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    &GATE
}

/// Content revision of a configuration section (64-bit FNV-1a of its JSON, hex).
/// Equal contents always give the same revision, whichever path changed them
/// (API edit, mode command, another client), so clients can detect stale copies.
pub fn revision_of<T: serde::Serialize>(value: &T) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// Why a configuration edit did not complete.
#[derive(Debug)]
pub enum EditError {
    /// The controller refused the edit; nothing changed.
    Rejected(String),
    /// A write failed before the edit was applied or while restoring the disk state.
    NotSaved(String),
}

impl Service {
    /// Public identity of this engine instance (F2): random per started `Service`, stable for
    /// its lifetime, so clients can tell a restart on the same address and PID. Derived one-way
    /// from the random session token, it reveals nothing about the token itself.
    pub fn instance_id(&self) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(format!("open-delay-instance:{}", self.token).as_bytes());
        digest[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
    /// Locks the controller, recovering from a poisoned mutex so live controls keep
    /// working. The degraded state is logged once and exposed by `snapshot()`.
    pub fn lock_controller(&self) -> MutexGuard<'_, Controller> {
        self.controller.lock().unwrap_or_else(|poisoned| {
            self.report_degraded();
            poisoned.into_inner()
        })
    }
    pub fn degraded_reason(&self) -> Option<&'static str> {
        self.controller.is_poisoned().then_some(CONTROLLER_POISONED)
    }
    pub fn configuration_warning(&self) -> Option<String> {
        self.diagnostics
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find_map(|entry| {
                entry
                    .message
                    .strip_prefix(CONFIG_WARNING_PREFIX)
                    .map(str::to_owned)
            })
    }
    fn report_degraded(&self) {
        let already = self
            .diagnostics
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|entry| entry.message == CONTROLLER_POISONED_MESSAGE);
        if !already {
            eprintln!("{CONTROLLER_POISONED_MESSAGE}");
            self.record("error", CONTROLLER_POISONED_MESSAGE);
        }
    }
    /// Contract K2: executes `command` under the controller lock, releases the lock,
    /// then persists successful mode commands on a blocking thread. This includes
    /// retries with the same ID after a failed write.
    /// A failed save is logged (`error`) and reported with
    /// `reason = CONFIG_NOT_SAVED`; `success` still tells whether the command executed.
    /// Requires a Tokio runtime (API handlers, `tauri::async_runtime`).
    pub async fn execute_and_persist(&self, command: Command) -> CommandResult {
        // SetMode is the only command that changes the persisted configuration.
        let saves_config = matches!(command.action, Action::SetMode { .. });
        let mut result = self.lock_controller().execute(command);
        self.publish();
        if saves_config && result.success {
            if let Err(error) = self.persist_latest().await {
                self.record(
                    "error",
                    &format!("Command applied but the configuration was not saved: {error}"),
                );
                result.reason = Some(CONFIG_NOT_SAVED.into());
                result.message = format!(
                    "{} (applied, but the configuration could not be saved: {error})",
                    result.message
                );
            }
        }
        result
    }
    /// Writes the controller's *current* configuration. Writers are serialised by the
    /// gate and each re-reads the newest state, so out-of-order completions can never
    /// leave an older configuration on disk.
    async fn persist_latest(&self) -> Result<(), String> {
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let _gate = config_write_gate().blocking_lock();
            if service.shutdown.is_cancelled() {
                return Err("The service is shutting down".into());
            }
            let config = service.lock_controller().config().clone();
            config
                .save(service.config_path.as_ref())
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("configuration writer interrupted: {e}"))?
    }
    /// Validates the edit on a copy, saves without the controller lock, then
    /// revalidates against the current controller before making the edit visible.
    pub async fn edit_config<F>(&self, apply: F) -> Result<(Config, Config), EditError>
    where
        F: Fn(&mut Controller) -> Result<(), String> + Send + 'static,
    {
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let _gate = config_write_gate().blocking_lock();
            if service.shutdown.is_cancelled() {
                return Err(EditError::Rejected("The service is shutting down".into()));
            }
            let mut draft = service.lock_controller().clone();
            let before = draft.config().clone();
            apply(&mut draft).map_err(EditError::Rejected)?;
            let after = draft.config().clone();
            if let Err(error) = after.save(service.config_path.as_ref()) {
                service.record("error", &format!("Configuration edit not saved: {error}"));
                return Err(EditError::NotSaved(error.to_string()));
            }
            let (reason, current) = {
                let mut controller = service.lock_controller();
                let reason = if controller.config() == &before {
                    match apply(&mut controller) {
                        Ok(()) => {
                            drop(controller);
                            service.publish();
                            return Ok((before, after));
                        }
                        Err(reason) => reason,
                    }
                } else {
                    "Configuration changed concurrently; reload and retry".into()
                };
                (reason, controller.config().clone())
            };
            if let Err(error) = current.save(service.config_path.as_ref()) {
                let error =
                    format!("Edit rejected ({reason}); disk reconciliation failed: {error}");
                service.record("error", &error);
                return Err(EditError::NotSaved(error));
            }
            Err(EditError::Rejected(reason))
        })
        .await
        .map_err(|e| EditError::NotSaved(format!("configuration writer interrupted: {e}")))?
    }
    pub fn record(&self, level: &str, message: &str) {
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            % 86400;
        let entry = DiagnosticEntry {
            at: format!(
                "{:02}:{:02}:{:02} UTC",
                seconds / 3600,
                (seconds / 60) % 60,
                seconds % 60
            ),
            level: level.chars().take(12).collect(),
            message: message.chars().take(512).collect(),
        };
        let mut logs = self
            .diagnostics
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if logs.len() >= 256 {
            logs.pop_front();
        }
        logs.push_back(entry);
    }
    pub fn publish(&self) {
        match self
            .snapshot()
            .map(|snapshot| serde_json::to_string(&snapshot))
        {
            // A send error only means that no SSE client is connected.
            Some(Ok(json)) => {
                let _ = self.events.send(json);
            }
            Some(Err(error)) => self.record("error", &format!("Cannot encode status: {error}")),
            None => {} // `snapshot()` already logged why.
        }
        self.wake
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }
    /// Status JSON. A poisoned controller is recovered and flagged with
    /// `"degraded": CONTROLLER_POISONED`; `None` only if serialisation fails (logged).
    pub fn snapshot(&self) -> Option<serde_json::Value> {
        let (status, routes_revision, preferences_revision) = {
            let controller = self.lock_controller();
            let config = controller.config();
            (
                controller.snapshot(),
                revision_of(&config.routes),
                revision_of(&config.preferences),
            )
        };
        let mut value = match serde_json::to_value(status) {
            Ok(value) => value,
            Err(error) => {
                self.record("error", &format!("Cannot encode status: {error}"));
                return None;
            }
        };
        value["version"] = serde_json::json!(env!("CARGO_PKG_VERSION"));
        value["instance_id"] = serde_json::json!(self.instance_id());
        // Clients compare these with the revision of what they loaded (F3, U-I3).
        value["routes_revision"] = serde_json::json!(routes_revision);
        value["preferences_revision"] = serde_json::json!(preferences_revision);
        value["endpoints"] = serde_json::json!({"api_base":format!("http://127.0.0.1:{}",self.api_port),"rtmp_port":self.rtmp_port});
        if let Some(reason) = self.degraded_reason() {
            value["degraded"] = serde_json::json!(reason);
        }
        if let Some(warning) = self.configuration_warning() {
            value["configuration_warning"] = serde_json::json!(warning);
        }
        Some(value)
    }
}

/// Bind both ports before starting work; a collision never opens another app's page.
pub async fn start(
    config: Config,
    config_path: PathBuf,
    data_dir: PathBuf,
    ui_dir: PathBuf,
) -> Result<RunningService, Error> {
    start_with_config(config_path, data_dir, ui_dir, |_| (config, None)).await
}

/// Loads and recovers configuration only after acquiring the data-directory lock.
pub async fn start_from_disk(
    config_path: PathBuf,
    data_dir: PathBuf,
    ui_dir: PathBuf,
    api_port: Option<u16>,
    rtmp_port: Option<u16>,
) -> Result<RunningService, Error> {
    start_with_config(config_path, data_dir, ui_dir, |path| {
        let outcome = Config::load_recovering(path);
        let mut config = outcome.config;
        if let Some(port) = api_port {
            config.preferences.api_port = port;
        }
        if let Some(port) = rtmp_port {
            config.preferences.rtmp_port = port;
        }
        (config, outcome.warning)
    })
    .await
}

async fn start_with_config(
    config_path: PathBuf,
    data_dir: PathBuf,
    ui_dir: PathBuf,
    load: impl FnOnce(&std::path::Path) -> (Config, Option<String>),
) -> Result<RunningService, Error> {
    std::fs::create_dir_all(&data_dir)?;
    let instance_lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(data_dir.join("instance.lock"))?;
    instance_lock
        .try_lock_exclusive()
        .map_err(|_| "Open-Delay is already using this data directory")?;
    let config_gate = config_write_gate().lock().await;
    let (mut config, warning) = load(&config_path);
    config.validate()?;
    clean_abandoned_history(&data_dir)?;
    let api = bind_available(std::net::Ipv4Addr::LOCALHOST, config.preferences.api_port).await?;
    let ingest_ip = if config.preferences.lan_ingest {
        std::net::Ipv4Addr::UNSPECIFIED
    } else {
        std::net::Ipv4Addr::LOCALHOST
    };
    let rtmp = bind_available(ingest_ip, config.preferences.rtmp_port).await?;
    let api_addr = api.local_addr()?;
    let rtmp_addr = rtmp.local_addr()?;
    config.preferences.api_port = api_addr.port();
    config.preferences.rtmp_port = rtmp_addr.port();
    config.save(&config_path)?;
    drop(config_gate);
    let history = engine::open_history(&data_dir, &config)?;
    let mut controller = Controller::new(config)?;
    // Delay admission must use the real packet bound of the shared history.
    controller.set_entry_capacity(history.entry_capacity());
    let (events, _) = broadcast::channel(32);
    let (wake, _) = watch::channel(0);
    let service = Service {
        controller: Arc::new(Mutex::new(controller)),
        history: Arc::new(engine::History::new(history)?),
        token: Arc::new(uuid::Uuid::new_v4().to_string()),
        config_path: Arc::new(config_path),
        ui_dir: Arc::new(ui_dir),
        events,
        wake,
        shutdown: CancellationToken::new(),
        api_port: api_addr.port(),
        rtmp_port: rtmp_addr.port(),
        overlay: Arc::new(Mutex::new(overlay::OverlayControl::load(
            data_dir.join("overlay.json"),
        )?)),
        diagnostics: Arc::new(Mutex::new(std::collections::VecDeque::new())),
    };
    let runtime_path = data_dir.join("runtime.json");
    std::fs::write(
        &runtime_path,
        serde_json::to_vec(
            &serde_json::json!({"name":"Open-Delay","api_base":format!("http://127.0.0.1:{}",api_addr.port()),"rtmp_port":rtmp_addr.port(),"pid":std::process::id()}),
        )?,
    )?;
    if let Some(warning) = warning {
        eprintln!("{CONFIG_WARNING_PREFIX}{warning}");
        service.record("warning", &format!("{CONFIG_WARNING_PREFIX}{warning}"));
    }
    service.record(
        "info",
        "Local engine started; API and ingest ports allocated",
    );
    let api_service = service.clone();
    let api_shutdown = service.shutdown.clone();
    let api_task = tokio::spawn(async move {
        if let Err(error) = axum::serve(api, api::router(api_service))
            .with_graceful_shutdown(api_shutdown.cancelled_owned())
            .await
        {
            eprintln!("Control server stopped: {error}");
        }
    });
    let ingest_service = service.clone();
    let ingest_task = tokio::spawn(async move {
        engine::serve(rtmp, ingest_service).await;
    });
    Ok(RunningService {
        service,
        api_addr,
        rtmp_addr,
        tasks: vec![api_task, ingest_task],
        _instance_lock: instance_lock,
        runtime_path,
    })
}

async fn bind_available(ip: std::net::Ipv4Addr, preferred: u16) -> std::io::Result<TcpListener> {
    match TcpListener::bind((ip, preferred)).await {
        Ok(listener) => Ok(listener),
        Err(error)
            if preferred != 0
                && matches!(
                    error.kind(),
                    std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied
                ) =>
        {
            TcpListener::bind((ip, 0)).await
        }
        Err(error) => Err(error),
    }
}

/// Only our strictly named ephemeral rings, while holding the data-directory lock.
fn clean_abandoned_history(directory: &std::path::Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(id) = name
            .strip_prefix("history-")
            .and_then(|n| n.strip_suffix(".ring"))
        else {
            continue;
        };
        if let Ok(uuid) = uuid::Uuid::parse_str(id) {
            if uuid.get_version_num() == 4 && uuid.to_string() == id {
                std::fs::remove_file(entry.path())?;
            }
        }
    }
    Ok(())
}

pub fn default_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".local"))
        .join("Open-Delay")
}
