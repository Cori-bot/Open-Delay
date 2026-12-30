//! Local control service and independently implemented RTMP forwarding engine.
pub mod api;
pub mod diagnostics;
pub mod engine;
pub mod logging;
pub mod metrics;
pub mod mirror_keys;
pub mod overlay;
pub mod servers;
pub mod summary;
pub mod twitch;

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

type Diagnostics = Mutex<std::collections::VecDeque<DiagnosticEntry>>;
pub type MirrorSessionKeys =
    Arc<Mutex<std::collections::BTreeMap<String, (String, open_delay_core::Zeroizing<String>)>>>;

// Appends one bounded, redacted journal entry (`Service::record`) and queues it
// for persistent file logging; usable where no `Service` exists any more.
fn push_diagnostic_with_logger(
    diagnostics: &Diagnostics,
    logger: &logging::FileLogger,
    level: &str,
    message: &str,
) {
    let at = logging::utc_now_iso();
    let clean_level: String = level
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(12)
        .collect();
    let clean_message = logger.redact(message);
    let entry = DiagnosticEntry {
        at: at.clone(),
        level: clean_level.clone(),
        message: clean_message.clone(),
    };
    {
        let mut logs = diagnostics.lock().unwrap_or_else(PoisonError::into_inner);
        if logs.len() >= 256 {
            logs.pop_front();
        }
        logs.push_back(entry);
    }
    logger.enqueue(&at, &clean_level, &clean_message);
}

fn mebibytes(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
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
    /// LAN ingest state of this running engine.
    pub lan: Arc<LanState>,
    /// Twitch ingest directory, read only on an explicit request (C-7).
    pub twitch: Arc<twitch::IngestDirectory>,
    /// CPU/RAM of the process running the engine (C-8).
    pub metrics: Arc<metrics::ProcessMetrics>,
    /// Desktop window attached to this engine (`POST /api/v1/focus`); empty for a headless engine.
    pub desktop: Arc<DesktopLink>,
    /// OS-backed credential store on the default data directory, in-memory otherwise.
    pub secrets: Arc<dyn open_delay_core::SecretStore>,
    /// Session-only mirror credentials, zeroized on drop.
    pub mirror_session_keys: MirrorSessionKeys,
    /// Whether `config.json` keeps `preferences.lan_secret` (false when stored in `secrets`).
    pub persist_lan_secret_in_config: bool,
    // Persistent rotated file logger (redacts secrets asynchronously off the hot path).
    pub logger: Arc<logging::FileLogger>,
    // Bounded stream summary tracker persisted to `last-stream.json`.
    pub summary: Arc<summary::StreamTracker>,
}

/// Pages of the desktop window that `POST /api/v1/focus` can open.
pub const FOCUS_PAGES: [&str; 7] = [
    "dashboard",
    "routes",
    "overlay",
    "streamdeck",
    "setup",
    "help",
    "settings",
];

/// Asks the desktop window to come to the front, on `page` when given. It only queues the
/// request (the window is shown on its own thread, later): `false` when it was not accepted.
pub type FocusHandler = Arc<dyn Fn(Option<&str>) -> bool + Send + Sync>;

/// Link from the engine to the desktop app embedding it. The desktop registers its
/// handler right after starting the engine; a headless engine never has one.
#[derive(Default)]
pub struct DesktopLink(Mutex<Option<FocusHandler>>, std::sync::atomic::AtomicBool);
impl DesktopLink {
    /// True the first time only: the startup configuration warning is shown once.
    pub fn first_warning_report(&self) -> bool {
        !self.1.swap(true, std::sync::atomic::Ordering::AcqRel)
    }
    pub fn attach(&self, handler: FocusHandler) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(handler);
    }
    pub fn attached(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }
    /// `None` without a desktop window, otherwise whether the request was accepted.
    pub fn focus(&self, page: Option<&str>) -> Option<bool> {
        // Called outside the lock: the handler talks to the window event loop.
        let handler = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
        Some(handler(page))
    }
}

/// Refused LAN publishers are logged at most once per address and window.
pub const LAN_REFUSAL_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);
const LAN_REFUSAL_ADDRESSES: usize = 1024;

/// Why a LAN peer was refused; logged once per address and window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanRefusal {
    /// Missing or wrong LAN secret in the application path.
    Secret,
    /// Too many simultaneous connections from this address.
    TooManyConnections,
    /// The address is not on a private network.
    NotPrivate,
}
impl LanRefusal {
    fn text(self) -> &'static str {
        match self {
            Self::Secret => "missing or invalid LAN secret",
            Self::TooManyConnections => "too many simultaneous connections from this address",
            Self::NotPrivate => "not a private network address",
        }
    }
}

type RefusalWindows =
    std::collections::HashMap<(std::net::IpAddr, String), (std::time::Instant, u32)>;
const LAN_REFUSAL_GROUP: &str = "lan";

/// LAN ingest state that lives as long as one running engine.
#[derive(Default)]
pub struct LanState {
    /// Whether the RTMP listener was bound on every interface at startup. A saved
    /// `lan_ingest` preference only takes effect at the next start.
    pub bound: bool,
    /// Per address and reason group: start of the current logging window and
    /// refusals not logged in it. LAN refusals share one group per address.
    refusals: Mutex<RefusalWindows>,
    /// The secret the current LAN sessions were admitted with, and the
    /// token that ends them all once that secret is no longer the current one.
    admissions: Mutex<Option<(String, CancellationToken)>>,
}
impl LanState {
    pub fn new(bound: bool) -> Self {
        Self {
            bound,
            ..Self::default()
        }
    }
    /// The revocation token of a LAN session admitted with `secret`.
    /// The caller holds the controller lock under which it read `secret`, so a
    /// regeneration cannot commit between the check and this registration.
    pub fn admission(&self, secret: &str) -> CancellationToken {
        let mut admissions = self
            .admissions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match admissions.as_ref() {
            Some((admitted, token)) if admitted == secret => token.clone(),
            _ => {
                let token = CancellationToken::new();
                if let Some((_, stale)) = admissions.replace((secret.to_owned(), token.clone())) {
                    stale.cancel();
                }
                token
            }
        }
    }
    /// Ends every LAN session admitted with a secret other than `current`.
    pub fn revoke_except(&self, current: &str) {
        let mut admissions = self
            .admissions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if admissions
            .as_ref()
            .is_some_and(|(admitted, _)| admitted != current)
        {
            if let Some((_, stale)) = admissions.take() {
                stale.cancel();
            }
        }
    }
}

/// One address of this computer that LAN publishers can reach.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct LanAddress {
    pub ip: std::net::Ipv4Addr,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
}

/// Adapter names of virtual switches, VM host-only networks and container
/// bridges (Windows friendly names, Linux/macOS interface names): their private
/// addresses are not reachable from another computer of the LAN.
const VIRTUAL_ADAPTER_WORDS: [&str; 7] = [
    "vethernet",
    "hyper-v",
    "wsl",
    "virtualbox",
    "vmware",
    "docker",
    "loopback",
];
const VIRTUAL_ADAPTER_PREFIXES: [&str; 5] = ["vmnet", "vboxnet", "virbr", "br-", "veth"];

/// Whether an interface address is worth showing as a LAN ingest address:
/// a private IPv4 (RFC 1918) or link-local one (169.254/16, a direct cable
/// without DHCP: the same range `classify_peer` admits) on an adapter that is
/// not an obvious virtual one.
/// IPv6 is never offered: the ingest listener binds IPv4 only (`0.0.0.0`).
pub fn is_lan_candidate(ip: std::net::IpAddr, interface: &str) -> bool {
    let std::net::IpAddr::V4(ip) = ip else {
        return false;
    };
    let name = interface.to_ascii_lowercase();
    (ip.is_private() || ip.is_link_local())
        && !VIRTUAL_ADAPTER_WORDS.iter().any(|word| name.contains(word))
        && !VIRTUAL_ADAPTER_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// Private IPv4 addresses of this computer, read from the local interface table
/// (no network traffic). Wired and Wi-Fi adapters come first, in table order.
pub fn lan_addresses() -> Vec<LanAddress> {
    let interfaces = match if_addrs::get_if_addrs() {
        Ok(interfaces) => interfaces,
        Err(_) => return Vec::new(),
    };
    let mut addresses: Vec<LanAddress> = Vec::new();
    for interface in interfaces {
        if !interface.is_oper_up() || interface.is_p2p() {
            continue;
        }
        let ip = interface.ip();
        if !is_lan_candidate(ip, &interface.name) {
            continue;
        }
        let std::net::IpAddr::V4(ip) = ip else {
            continue;
        };
        if addresses.iter().any(|known| known.ip == ip) {
            continue;
        }
        let name = interface.name.trim();
        addresses.push(LanAddress {
            ip,
            interface: (!name.is_empty()).then(|| name.chars().take(64).collect()),
        });
    }
    // A link-local address is only useful when nothing better exists.
    addresses.sort_by_key(|address| address.ip.is_link_local());
    addresses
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
            // A task that panicked is reported, never ignored.
            if let Err(error) = task.await {
                let outcome = if error.is_panic() {
                    "panicked"
                } else {
                    "was cancelled"
                };
                let message = format!("Engine task {outcome} while stopping");
                eprintln!("{message}");
                self.service.record("error", &message);
            }
        }
        // Finalize and persist any active stream summary before closing the logger.
        if let Some(completed) = self.service.summary.finalize_if_active() {
            let summary = self.service.summary.clone();
            let saved = tokio::task::spawn_blocking(move || summary.save_summary(&completed)).await;
            match saved {
                Ok(Ok(())) => {}
                Ok(Err(error)) => self.service.record(
                    "warning",
                    &format!("Cannot save final stream summary: {error}"),
                ),
                Err(_) => self
                    .service
                    .record("warning", "Stream summary save panicked while stopping"),
            }
        }
        // The last history owner is dropped off the runtime workers and
        // waited for (bounded), so the ring file is gone when `stop` returns.
        let history = self.service.history.clone();
        let diagnostics = self.service.diagnostics.clone();
        let logger = self.service.logger.clone();
        drop(self.service);
        // Kept in the journal of the stopped engine (the desktop and
        // tests read it) besides stderr.
        let report = |message: &str| {
            eprintln!("{message}");
            push_diagnostic_with_logger(&diagnostics, &logger, "warning", message);
        };
        match std::sync::Arc::try_unwrap(history) {
            Ok(history) => {
                let closing = tokio::task::spawn_blocking(move || history.close());
                match tokio::time::timeout(std::time::Duration::from_secs(10), closing).await {
                    Err(_) => report(
                        "History writer did not finish within 10 seconds; the ring file is removed when it ends, or at the next start",
                    ),
                    Ok(Err(_)) => report(
                        "History shutdown panicked; the ring file is removed at the next start",
                    ),
                    Ok(Ok(())) => {}
                }
            }
            Err(history) => report(&format!(
                "History still in use by {} other owner(s) at stop; the ring file is removed when the last one ends, or at the next start",
                std::sync::Arc::strong_count(&history) - 1
            )),
        }
        let _ = tokio::task::spawn_blocking(move || {
            logger.flush_and_close(std::time::Duration::from_secs(2));
        })
        .await;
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

/// Revision of the preferences as clients see them: computed without the LAN
/// secret, so a regenerated secret never makes a settings form stale and the
/// revision reveals nothing about it.
pub fn preferences_revision(preferences: &open_delay_core::Preferences) -> String {
    let mut visible = preferences.clone();
    visible.lan_secret.clear();
    revision_of(&visible)
}

/// Preferences as returned to API clients: without the LAN secret, which
/// only `GET /api/v1/lan` exposes. A write without it keeps the current one.
pub fn public_preferences(preferences: &open_delay_core::Preferences) -> serde_json::Value {
    let mut value = serde_json::to_value(preferences).unwrap_or_default();
    if let Some(object) = value.as_object_mut() {
        object.remove("lan_secret");
    }
    value
}

/// True when any preference that only takes effect at engine startup changed.
pub fn preferences_require_restart(
    old: &open_delay_core::Preferences,
    new: &open_delay_core::Preferences,
) -> bool {
    old.api_port != new.api_port
        || old.rtmp_port != new.rtmp_port
        || old.lan_ingest != new.lan_ingest
        || old.disk_bytes != new.disk_bytes
        || old.cache_bytes != new.cache_bytes
}

fn save_config_file(
    path: &std::path::Path,
    config: &Config,
    persist_lan_secret: bool,
) -> Result<(), open_delay_core::CoreError> {
    if persist_lan_secret {
        config.save(path)
    } else {
        config.save_with_lan_secret_redacted(path)
    }
}

fn apply_full_config(
    controller: &mut Controller,
    target: &Config,
    clear_twitch_resume: bool,
) -> Result<(), Refusal> {
    let existing_ids: Vec<String> = controller
        .config()
        .routes
        .iter()
        .map(|route| route.id.clone())
        .filter(|id| id != "twitch")
        .collect();
    for id in existing_ids {
        controller.remove_route(&id).map_err(Refusal::from)?;
    }
    if let Some(twitch) = target.routes.iter().find(|route| route.id == "twitch") {
        // Disabling once clears any stale resume intent left by a disconnected session.
        if clear_twitch_resume && controller.resume_intent("twitch").is_some() {
            let mut disabled = twitch.clone();
            disabled.enabled = false;
            controller.upsert_route(disabled).map_err(Refusal::from)?;
        }
        controller
            .upsert_route(twitch.clone())
            .map_err(Refusal::from)?;
    }
    for route in target.routes.iter().filter(|route| route.id != "twitch") {
        controller
            .upsert_route(route.clone())
            .map_err(Refusal::from)?;
    }
    controller
        .update_preferences(target.preferences.clone())
        .map_err(Refusal::from)?;
    Ok(())
}

/// Why the controller refused a configuration edit: lets the API answer a
/// refused value (`422`) apart from a state conflict (`409`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalKind {
    /// A value failed validation (`CoreError::Invalid`).
    Invalid,
    /// The route is connected, or a running stream blocks the change.
    Connected,
    UnknownRoute,
    /// The configuration changed since the client read it (stale revision or a
    /// concurrent edit): reload and retry.
    Conflict,
    ShuttingDown,
    Other,
}

/// A refused configuration edit: its kind and the (English) message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub kind: RefusalKind,
    pub message: String,
}
impl Refusal {
    pub fn new(kind: RefusalKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}
impl From<open_delay_core::CoreError> for Refusal {
    fn from(error: open_delay_core::CoreError) -> Self {
        use open_delay_core::CoreError;
        let kind = match &error {
            CoreError::Invalid(_) => RefusalKind::Invalid,
            CoreError::Connected => RefusalKind::Connected,
            CoreError::UnknownRoute => RefusalKind::UnknownRoute,
            _ => RefusalKind::Other,
        };
        Self::new(kind, error.to_string())
    }
}
impl From<String> for Refusal {
    fn from(message: String) -> Self {
        Self::new(RefusalKind::Other, message)
    }
}
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Why a configuration edit did not complete.
#[derive(Debug)]
pub enum EditError {
    /// The controller refused the edit; nothing changed.
    Rejected(Refusal),
    /// A write failed before the edit was applied or while restoring the disk state.
    NotSaved(String),
}

impl Service {
    /// Public identity of this engine instance: random per started `Service`, stable for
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
    /// A publisher is connected on at least one route. Outputs only exist
    /// while their publisher is connected, so this is also "an output is active";
    /// the same test guards the desktop Quit and the update installation.
    pub fn stream_active(&self) -> bool {
        self.lock_controller().snapshot().is_connected
    }
    /// Stops the engine unless a stream is active (or `force`).
    /// The check and the cancellation share the controller lock, under which
    /// publisher admission refuses a cancelled engine: a publisher is either
    /// seen here (refusal) or never admitted.
    pub fn stop_unless_streaming(&self, force: bool) -> bool {
        let controller = self.lock_controller();
        if !force && controller.snapshot().is_connected {
            return false;
        }
        self.shutdown.cancel();
        true
    }
    /// A command result as clients receive it, its `status` being the same
    /// document as `GET /api/v1/status` and SSE (`snapshot()`, never the LAN secret).
    pub fn command_response(&self, result: &CommandResult) -> serde_json::Value {
        let mut value = serde_json::to_value(result).unwrap_or_default();
        if let Some(status) = self.snapshot() {
            value["status"] = status;
        }
        value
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
    /// The startup configuration warning, once per engine (never again on
    /// later preference applications).
    pub fn configuration_warning_once(&self) -> Option<String> {
        let warning = self.configuration_warning()?;
        self.desktop.first_warning_report().then_some(warning)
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
        let action = command.action.clone();
        let saves_config = matches!(action, Action::SetMode { .. });
        let mut result = self.lock_controller().execute(command);
        if result.success {
            self.summary.on_command(&action);
        }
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
    /// Persists `config` to `config.json`, redacting `lan_secret` when stored in `self.secrets`.
    pub fn save_config_to_disk(&self, config: &Config) -> Result<(), open_delay_core::CoreError> {
        save_config_file(
            self.config_path.as_ref(),
            config,
            self.persist_lan_secret_in_config,
        )
    }
    /// Writes the controller's *current* configuration. Writers are serialised by the
    /// gate and each re-reads the newest state, so out-of-order completions can never
    /// leave an older configuration on disk.
    async fn persist_latest(&self) -> Result<(), String> {
        let service = self.clone();
        // Waiting for the gate holds no blocking-pool thread; the guard
        // moves into the blocking write and is released when it ends.
        let gate = config_write_gate().lock().await;
        tokio::task::spawn_blocking(move || {
            let _gate = gate;
            if service.shutdown.is_cancelled() {
                return Err("The service is shutting down".into());
            }
            let config = service.lock_controller().config().clone();
            service
                .save_config_to_disk(&config)
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("configuration writer interrupted: {e}"))?
    }
    /// Validates the edit on a copy, saves without the controller lock, then
    /// revalidates against the current controller before making the edit visible.
    pub async fn edit_config<F>(&self, apply: F) -> Result<(Config, Config), EditError>
    where
        F: Fn(&mut Controller) -> Result<(), Refusal> + Send + 'static,
    {
        let service = self.clone();
        // See `persist_latest`.
        let gate = config_write_gate().lock().await;
        tokio::task::spawn_blocking(move || {
            let _gate = gate;
            if service.shutdown.is_cancelled() {
                return Err(EditError::Rejected(Refusal::new(
                    RefusalKind::ShuttingDown,
                    "The service is shutting down",
                )));
            }
            // Configuration and route state only, not the command history.
            let mut draft = service.lock_controller().edit_draft();
            let before = draft.config().clone();
            apply(&mut draft).map_err(EditError::Rejected)?;
            let after = draft.config().clone();
            if let Err(error) = service.purge_changed_mirror_keys(&before, &after) {
                service.record("error", &format!("Configuration edit not applied: {error}"));
                return Err(EditError::NotSaved(error));
            }
            let secret_changed = after.preferences.lan_secret != before.preferences.lan_secret;
            if let Err(error) = service.save_config_to_disk(&after) {
                service.record("error", &format!("Configuration edit not saved: {error}"));
                return Err(EditError::NotSaved(error.to_string()));
            }
            if secret_changed && !service.persist_lan_secret_in_config {
                if let Err(error) = service.secrets.set_secret(
                    open_delay_core::LAN_SECRET_ACCOUNT,
                    &after.preferences.lan_secret,
                ) {
                    service.record(
                        "error",
                        &format!("LAN secret could not be saved to secret store: {error}"),
                    );
                    return Err(EditError::NotSaved(error.to_string()));
                }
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
                    Refusal::new(
                        RefusalKind::Conflict,
                        "Configuration changed concurrently; reload and retry",
                    )
                };
                (reason, controller.config().clone())
            };
            if secret_changed && !service.persist_lan_secret_in_config {
                if let Err(error) = service.secrets.set_secret(
                    open_delay_core::LAN_SECRET_ACCOUNT,
                    &before.preferences.lan_secret,
                ) {
                    service.record(
                        "error",
                        &format!("LAN secret rollback failed after rejected edit: {error}"),
                    );
                }
            }
            if let Err(error) = service.save_config_to_disk(&current) {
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
    /// Replaces preferences, routes, and overlay settings from a validated backup while
    /// keeping the current `lan_secret`. Refuses while a stream is active.
    pub async fn import_backup(
        &self,
        preferences: open_delay_core::Preferences,
        routes: Vec<open_delay_core::Route>,
        overlay: Option<overlay::OverlayConfig>,
    ) -> Result<(Config, Config), EditError> {
        let overlay_gate = self
            .overlay
            .lock()
            .map_err(|_| EditError::NotSaved("Overlay controls unavailable".into()))?
            .write_gate();
        let service = self.clone();
        // Lock order: config_write_gate, then overlay write gate.
        let gate = config_write_gate().lock().await;
        let _overlay_guard = overlay_gate.lock().await;
        tokio::task::spawn_blocking(move || {
            let _gate = gate;
            if service.shutdown.is_cancelled() {
                return Err(EditError::Rejected(Refusal::new(
                    RefusalKind::ShuttingDown,
                    "The service is shutting down",
                )));
            }
            let (before, is_connected) = {
                let controller = service.lock_controller();
                (
                    controller.config().clone(),
                    controller.snapshot().is_connected,
                )
            };
            if is_connected {
                return Err(EditError::Rejected(Refusal::new(
                    RefusalKind::Connected,
                    "A stream is active; cannot import a backup while streaming",
                )));
            }
            let mut next_preferences = preferences;
            next_preferences
                .lan_secret
                .clone_from(&before.preferences.lan_secret);
            let after = Config {
                preferences: next_preferences,
                routes,
            };
            after
                .validate()
                .map_err(|e| EditError::Rejected(Refusal::from(e)))?;
            for route in &after.routes {
                Config::validate_route(route).map_err(|e| EditError::Rejected(Refusal::from(e)))?;
            }
            if !after.routes.iter().any(|route| route.id == "twitch") {
                return Err(EditError::Rejected(Refusal::new(
                    RefusalKind::Invalid,
                    "Default Twitch route must be included in backup",
                )));
            }
            if let Some(config) = &overlay {
                config
                    .validate()
                    .map_err(|msg| EditError::Rejected(Refusal::new(RefusalKind::Invalid, msg)))?;
            }
            if let Err(error) = service.purge_all_mirror_keys(&before) {
                service.record("error", &format!("Backup import not applied: {error}"));
                return Err(EditError::NotSaved(error));
            }
            if let Err(error) = service.save_config_to_disk(&after) {
                service.record("error", &format!("Backup config not saved: {error}"));
                return Err(EditError::NotSaved(error.to_string()));
            }
            let previous_overlay = {
                let mut control = service
                    .overlay
                    .lock()
                    .map_err(|_| EditError::NotSaved("Overlay controls unavailable".into()))?;
                let previous = control.snapshot().config;
                if let Err(error) = control.replace_config(overlay) {
                    drop(control);
                    let _ = service.save_config_to_disk(&before);
                    service.record("error", &format!("Backup overlay not saved: {error}"));
                    return Err(EditError::NotSaved(error));
                }
                previous
            };
            let (reason, current) = {
                let mut controller = service.lock_controller();
                let reason = if controller.snapshot().is_connected {
                    Refusal::new(
                        RefusalKind::Connected,
                        "A stream is active; cannot import a backup while streaming",
                    )
                } else if controller.config() != &before {
                    Refusal::new(
                        RefusalKind::Conflict,
                        "Configuration changed concurrently; reload and retry",
                    )
                } else {
                    match apply_full_config(&mut controller, &after, false) {
                        Ok(()) => {
                            drop(controller);
                            service.publish();
                            service.record("info", "Configuration backup imported");
                            return Ok((before, after));
                        }
                        Err(reason) => reason,
                    }
                };
                (reason, controller.config().clone())
            };
            if let Ok(mut control) = service.overlay.lock() {
                let _ = control.replace_config(previous_overlay);
            }
            if let Err(error) = service.save_config_to_disk(&current) {
                let error =
                    format!("Backup rejected ({reason}); disk reconciliation failed: {error}");
                service.record("error", &error);
                return Err(EditError::NotSaved(error));
            }
            Err(EditError::Rejected(reason))
        })
        .await
        .map_err(|e| EditError::NotSaved(format!("configuration writer interrupted: {e}")))?
    }
    /// Resets configuration, overlay settings, and secret store to defaults with a fresh
    /// LAN secret and revokes active LAN sessions. Refuses while a stream is active.
    pub async fn reset_all(&self) -> Result<(Config, Config, usize), EditError> {
        let overlay_gate = self
            .overlay
            .lock()
            .map_err(|_| EditError::NotSaved("Overlay controls unavailable".into()))?
            .write_gate();
        let service = self.clone();
        // Lock order: config_write_gate, then overlay write gate.
        let gate = config_write_gate().lock().await;
        let _overlay_guard = overlay_gate.lock().await;
        tokio::task::spawn_blocking(move || {
            let _gate = gate;
            if service.shutdown.is_cancelled() {
                return Err(EditError::Rejected(Refusal::new(
                    RefusalKind::ShuttingDown,
                    "The service is shutting down",
                )));
            }
            let (before, is_connected) = {
                let controller = service.lock_controller();
                (
                    controller.config().clone(),
                    controller.snapshot().is_connected,
                )
            };
            if is_connected {
                return Err(EditError::Rejected(Refusal::new(
                    RefusalKind::Connected,
                    "A stream is active; cannot reset while streaming",
                )));
            }
            let after = Config::initial();
            let secrets_cleared = service.secrets.clear_all().map_err(|error| {
                service.record("error", &format!("Cannot clear secret store: {error}"));
                EditError::NotSaved(error.to_string())
            })?;
            service
                .mirror_session_keys
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
            service.lock_controller().clear_mirror_key_presence();
            let persist_in_config = if service.secrets.is_persistent() {
                match service.secrets.set_secret(
                    open_delay_core::LAN_SECRET_ACCOUNT,
                    &after.preferences.lan_secret,
                ) {
                    Ok(()) => service.persist_lan_secret_in_config,
                    Err(error) => {
                        service.record(
                            "warning",
                            &format!(
                                "Secret store unavailable during reset ({error}); keeping new LAN secret in config.json"
                            ),
                        );
                        true
                    }
                }
            } else {
                service.persist_lan_secret_in_config
            };
            if let Err(error) =
                save_config_file(service.config_path.as_ref(), &after, persist_in_config)
            {
                service.record("error", &format!("Reset configuration not saved: {error}"));
                if service.secrets.is_persistent() {
                    let _ = service.secrets.set_secret(
                        open_delay_core::LAN_SECRET_ACCOUNT,
                        &before.preferences.lan_secret,
                    );
                }
                return Err(EditError::NotSaved(error.to_string()));
            }
            let previous_overlay = {
                let mut control = service
                    .overlay
                    .lock()
                    .map_err(|_| EditError::NotSaved("Overlay controls unavailable".into()))?;
                let previous = control.snapshot().config;
                if let Err(error) = control.reset() {
                    drop(control);
                    let _ = service.save_config_to_disk(&before);
                    if service.secrets.is_persistent() {
                        let _ = service.secrets.set_secret(
                            open_delay_core::LAN_SECRET_ACCOUNT,
                            &before.preferences.lan_secret,
                        );
                    }
                    service.record("error", &format!("Overlay reset failed: {error}"));
                    return Err(EditError::NotSaved(error));
                }
                previous
            };
            let (reason, current) = {
                let mut controller = service.lock_controller();
                let reason = if controller.snapshot().is_connected {
                    Refusal::new(
                        RefusalKind::Connected,
                        "A stream is active; cannot reset while streaming",
                    )
                } else if controller.config() != &before {
                    Refusal::new(
                        RefusalKind::Conflict,
                        "Configuration changed concurrently; reload and retry",
                    )
                } else {
                    match apply_full_config(&mut controller, &after, true) {
                        Ok(()) => {
                            drop(controller);
                            service.lan.revoke_except(&after.preferences.lan_secret);
                            service.logger.set_secrets(vec![
                                service.token.as_ref().clone(),
                                after.preferences.lan_secret.clone(),
                            ]);
                            let _ = service.summary.clear_and_remove();
                            service.publish();
                            service.record(
                                "info",
                                "Configuration, overlay, and stored secrets reset to defaults",
                            );
                            return Ok((before, after, secrets_cleared));
                        }
                        Err(reason) => reason,
                    }
                };
                (reason, controller.config().clone())
            };
            if let Ok(mut control) = service.overlay.lock() {
                let _ = control.replace_config(previous_overlay);
            }
            if service.secrets.is_persistent() {
                let _ = service.secrets.set_secret(
                    open_delay_core::LAN_SECRET_ACCOUNT,
                    &current.preferences.lan_secret,
                );
            }
            if let Err(error) = service.save_config_to_disk(&current) {
                let error =
                    format!("Reset rejected ({reason}); disk reconciliation failed: {error}");
                service.record("error", &error);
                return Err(EditError::NotSaved(error));
            }
            Err(EditError::Rejected(reason))
        })
        .await
        .map_err(|e| EditError::NotSaved(format!("configuration writer interrupted: {e}")))?
    }
    /// Logs a refused LAN publisher at most once per address and
    /// `LAN_REFUSAL_WINDOW`; the next entry counts the refusals left out.
    pub fn record_lan_refusal(&self, ip: std::net::IpAddr, reason: LanRefusal) {
        self.note_lan_refusal_because(ip, reason, std::time::Instant::now());
    }
    /// Logs a publisher session that ended before admission at most once
    /// per address, `reason` and `LAN_REFUSAL_WINDOW`. `reason` is a fixed
    /// engine text (or a route name), never the application the peer sent.
    pub fn record_publisher_failure(&self, ip: std::net::IpAddr, reason: &str) {
        self.note_publisher_failure(ip, reason, std::time::Instant::now());
    }
    /// Test seam of `record_publisher_failure` with an explicit clock.
    #[doc(hidden)]
    pub fn note_publisher_failure(
        &self,
        ip: std::net::IpAddr,
        reason: &str,
        now: std::time::Instant,
    ) {
        let Some(left_out) = self.refusal_window(ip, reason, now) else {
            return;
        };
        let mut message = format!("Publisher {ip} not admitted: {reason}");
        if left_out > 0 {
            message.push_str(&format!(
                " ({left_out} more attempts with this reason were not logged)"
            ));
        }
        self.record("warning", &message);
    }
    /// Grouping: `None` inside the current window of `(ip, group)`,
    /// otherwise the attempts left out of the previous window.
    fn refusal_window(
        &self,
        ip: std::net::IpAddr,
        group: &str,
        now: std::time::Instant,
    ) -> Option<u32> {
        let mut refusals = self
            .lan
            .refusals
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let key = (ip, group.to_owned());
        if let Some((start, left_out)) = refusals.get_mut(&key) {
            if now.saturating_duration_since(*start) < LAN_REFUSAL_WINDOW {
                *left_out = left_out.saturating_add(1);
                return None;
            }
        }
        if refusals.len() >= LAN_REFUSAL_ADDRESSES {
            refusals
                .retain(|_, (start, _)| now.saturating_duration_since(*start) < LAN_REFUSAL_WINDOW);
            if refusals.len() >= LAN_REFUSAL_ADDRESSES {
                refusals.clear();
            }
        }
        Some(
            refusals
                .insert(key, (now, 0))
                .map(|(_, left_out)| left_out)
                .unwrap_or(0),
        )
    }
    /// Test seam of `record_lan_refusal` with an explicit clock.
    #[doc(hidden)]
    pub fn note_lan_refusal(&self, ip: std::net::IpAddr, now: std::time::Instant) {
        self.note_lan_refusal_because(ip, LanRefusal::Secret, now);
    }
    fn note_lan_refusal_because(
        &self,
        ip: std::net::IpAddr,
        reason: LanRefusal,
        now: std::time::Instant,
    ) {
        let Some(left_out) = self.refusal_window(ip, LAN_REFUSAL_GROUP, now) else {
            return;
        };
        // Never log the requested application: it carries the proof.
        let mut message = format!("LAN publisher {ip} refused: {}", reason.text());
        if left_out > 0 {
            message.push_str(&format!(
                " ({left_out} more refusals from this address were not logged)"
            ));
        }
        self.record("warning", &message);
    }
    /// Generates a LAN secret and saves it. SEC11: LAN publishers admitted with
    /// the previous secret are disconnected at once; OBS on loopback is untouched.
    pub async fn regenerate_lan_secret(&self) -> Result<(), EditError> {
        let secret = open_delay_core::generate_lan_secret();
        self.edit_config(move |controller| {
            let mut preferences = controller.config().preferences.clone();
            preferences.lan_secret.clone_from(&secret);
            controller
                .update_preferences(preferences)
                .map_err(Refusal::from)
        })
        .await?;
        let current_secret = {
            let controller = self.lock_controller();
            controller.config().preferences.lan_secret.clone()
        };
        self.lan.revoke_except(&current_secret);
        self.logger
            .set_secrets(vec![self.token.as_ref().clone(), current_secret]);
        self.record(
            "info",
            "LAN secret regenerated; LAN publishers were disconnected and must use the new LAN address",
        );
        Ok(())
    }
    /// `GET /api/v1/lan`: the LAN ingest addresses of every route. URLs (which
    /// carry the LAN secret) are only built while the listener accepts the LAN.
    pub fn lan_view(&self) -> serde_json::Value {
        let (configured, secret, routes) = {
            let controller = self.lock_controller();
            let config = controller.config();
            (
                config.preferences.lan_ingest,
                config.preferences.lan_secret.clone(),
                config.routes.clone(),
            )
        };
        let enabled = self.lan.bound;
        let addresses = if enabled { lan_addresses() } else { Vec::new() };
        let routes: Vec<_> = if enabled {
            routes
                .iter()
                .map(|route| {
                    let urls: Vec<_> = addresses
                        .iter()
                        .map(|address| {
                            format!(
                                "rtmp://{}:{}/{}~{secret}",
                                address.ip, self.rtmp_port, route.local_app
                            )
                        })
                        .collect();
                    serde_json::json!({
                        "id": route.id,
                        "name": route.name,
                        "platform": route.platform,
                        "enabled": route.enabled,
                        "url": urls.first(),
                        "urls": urls,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        serde_json::json!({
            "enabled": enabled,
            "configured": configured,
            "restart_required": configured != enabled,
            "rtmp_port": self.rtmp_port,
            "addresses": addresses,
            "routes": routes,
        })
    }
    pub fn record(&self, level: &str, message: &str) {
        push_diagnostic_with_logger(&self.diagnostics, &self.logger, level, message);
    }
    pub fn publish(&self) {
        if let Some((status, snapshot)) = self.snapshot_with_status() {
            if let Some(completed) = self.summary.observe_status(&status) {
                if tokio::runtime::Handle::try_current().is_ok() {
                    let summary = self.summary.clone();
                    let diagnostics = self.diagnostics.clone();
                    let logger = self.logger.clone();
                    tokio::task::spawn_blocking(move || {
                        if let Err(error) = summary.save_summary(&completed) {
                            push_diagnostic_with_logger(
                                &diagnostics,
                                &logger,
                                "warning",
                                &format!("Cannot save stream summary: {error}"),
                            );
                        }
                    });
                } else if let Err(error) = self.summary.save_summary(&completed) {
                    self.record("warning", &format!("Cannot save stream summary: {error}"));
                }
            }
            match serde_json::to_string(&snapshot) {
                // A send error only means that no SSE client is connected.
                Ok(json) => {
                    let _ = self.events.send(json);
                }
                Err(error) => self.record("error", &format!("Cannot encode status: {error}")),
            }
        }
        self.wake
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }
    /// Status JSON. A poisoned controller is recovered and flagged with
    /// `"degraded": CONTROLLER_POISONED`; `None` only if serialisation fails (logged).
    pub fn snapshot(&self) -> Option<serde_json::Value> {
        self.snapshot_with_status().map(|(_, value)| value)
    }
    fn snapshot_with_status(&self) -> Option<(open_delay_core::Status, serde_json::Value)> {
        let (status, routes_revision, preferences_revision) = {
            let controller = self.lock_controller();
            let config = controller.config();
            (
                controller.snapshot(),
                revision_of(&config.routes),
                preferences_revision(&config.preferences),
            )
        };
        let mut value = match serde_json::to_value(&status) {
            Ok(value) => value,
            Err(error) => {
                self.record("error", &format!("Cannot encode status: {error}"));
                return None;
            }
        };
        value["version"] = serde_json::json!(env!("CARGO_PKG_VERSION"));
        value["instance_id"] = serde_json::json!(self.instance_id());
        // Clients compare these with the revision of what they loaded.
        value["routes_revision"] = serde_json::json!(routes_revision);
        value["preferences_revision"] = serde_json::json!(preferences_revision);
        value["endpoints"] = serde_json::json!({"api_base":format!("http://127.0.0.1:{}",self.api_port),"rtmp_port":self.rtmp_port});
        if let Some(reason) = self.degraded_reason() {
            value["degraded"] = serde_json::json!(reason);
        }
        if let Some(warning) = self.configuration_warning() {
            value["configuration_warning"] = serde_json::json!(warning);
        }
        Some((status, value))
    }
}

fn default_secret_store(data_dir: &std::path::Path) -> Arc<dyn open_delay_core::SecretStore> {
    #[cfg(windows)]
    if data_dir == default_data_dir() {
        return Arc::new(open_delay_core::WindowsCredentialStore::default());
    }
    let _ = data_dir;
    Arc::new(open_delay_core::MemorySecretStore::default())
}

fn file_has_valid_lan_secret(path: &std::path::Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    value
        .get("preferences")
        .and_then(|prefs| prefs.get("lan_secret"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(open_delay_core::is_valid_lan_secret)
}

/// Bind both ports before starting work; a collision never opens another app's page.
pub async fn start(
    config: Config,
    config_path: PathBuf,
    data_dir: PathBuf,
    ui_dir: PathBuf,
) -> Result<RunningService, Error> {
    let secrets = default_secret_store(&data_dir);
    start_with_config(config_path, data_dir, ui_dir, secrets, |_, _, _| {
        (config, None, true)
    })
    .await
}

/// Loads and recovers configuration only after acquiring the data-directory lock.
pub async fn start_from_disk(
    config_path: PathBuf,
    data_dir: PathBuf,
    ui_dir: PathBuf,
    api_port: Option<u16>,
    rtmp_port: Option<u16>,
) -> Result<RunningService, Error> {
    let secrets = default_secret_store(&data_dir);
    start_with_secret_store(config_path, data_dir, ui_dir, api_port, rtmp_port, secrets).await
}

/// Starts the engine from disk using an explicit `SecretStore` (useful for tests).
pub async fn start_with_secret_store(
    config_path: PathBuf,
    data_dir: PathBuf,
    ui_dir: PathBuf,
    api_port: Option<u16>,
    rtmp_port: Option<u16>,
    secrets: Arc<dyn open_delay_core::SecretStore>,
) -> Result<RunningService, Error> {
    start_with_config(
        config_path,
        data_dir,
        ui_dir,
        secrets,
        |path, persist_secret, fallback_secret| {
            let outcome =
                Config::load_recovering_with_secret(path, persist_secret, fallback_secret);
            let mut config = outcome.config;
            if let Some(port) = api_port {
                config.preferences.api_port = port;
            }
            if let Some(port) = rtmp_port {
                config.preferences.rtmp_port = port;
            }
            (config, outcome.warning, outcome.can_persist)
        },
    )
    .await
}

async fn start_with_config(
    config_path: PathBuf,
    data_dir: PathBuf,
    ui_dir: PathBuf,
    secrets: Arc<dyn open_delay_core::SecretStore>,
    load: impl FnOnce(&std::path::Path, bool, Option<&str>) -> (Config, Option<String>, bool),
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
    let had_file_secret = file_has_valid_lan_secret(&config_path);
    let mut secret_warning: Option<String> = None;
    let mut fallback_secret = None;
    if secrets.is_persistent() && !had_file_secret {
        match secrets.get_secret(open_delay_core::LAN_SECRET_ACCOUNT) {
            Ok(Some(secret)) if open_delay_core::is_valid_lan_secret(&secret) => {
                fallback_secret = Some(secret);
            }
            Ok(_) => {}
            Err(error) => {
                secret_warning = Some(format!(
                    "Secret store unavailable ({error}); keeping LAN secret in config.json"
                ));
            }
        }
    }
    let load_persist_secret = !secrets.is_persistent() || secret_warning.is_some();
    let (mut config, warning, can_persist) = load(
        &config_path,
        load_persist_secret,
        fallback_secret.as_deref().map(String::as_str),
    );
    config.validate()?;
    let persist_lan_secret_in_config = if !secrets.is_persistent() || secret_warning.is_some() {
        true
    } else if !had_file_secret
        && fallback_secret
            .as_deref()
            .is_some_and(|secret| secret.as_str() == config.preferences.lan_secret)
    {
        false
    } else if can_persist {
        // Either migrate the file's secret or persist the newly generated secret.
        match secrets.set_secret(
            open_delay_core::LAN_SECRET_ACCOUNT,
            &config.preferences.lan_secret,
        ) {
            Ok(()) => false,
            Err(error) => {
                secret_warning = Some(format!(
                    "Secret store unavailable ({error}); keeping LAN secret in config.json"
                ));
                true
            }
        }
    } else {
        true
    };
    let orphans = clean_abandoned_history(&data_dir)?;
    let lan_bound = config.preferences.lan_ingest;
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
    // An unread (or not moved aside) file stays as it is.
    if can_persist {
        save_config_file(&config_path, &config, persist_lan_secret_in_config)?;
    }
    drop(config_gate);
    let diagnostics: Arc<Diagnostics> = Arc::default();
    let token = Arc::new(uuid::Uuid::new_v4().to_string());
    let logger = Arc::new(logging::FileLogger::open(data_dir.join("logs")));
    logger.set_secrets(vec![
        token.as_ref().clone(),
        config.preferences.lan_secret.clone(),
    ]);
    let (summary_tracker, summary_warning) =
        summary::StreamTracker::load(data_dir.join("last-stream.json"));
    let mut history = engine::open_history(&data_dir, &config)?;
    let cleanup_log = diagnostics.clone();
    let cleanup_logger = logger.clone();
    history.on_cleanup_failure(Box::new(move |_, size, error| {
        push_diagnostic_with_logger(
            &cleanup_log,
            &cleanup_logger,
            "warning",
            &format!(
                "History ring file could not be removed ({}, {:?}: {error}); it is removed at the next start",
                mebibytes(size),
                error.kind()
            ),
        );
    }));
    let mut controller = Controller::new(config)?;
    // Delay admission must use the real packet bound of the shared history.
    controller.set_entry_capacity(history.entry_capacity());
    let (events, _) = broadcast::channel(32);
    let (wake, _) = watch::channel(0);
    let history = engine::History::new(history)?;
    let history_log = diagnostics.clone();
    let history_logger = logger.clone();
    history.set_reporter(Arc::new(move |level, message| {
        push_diagnostic_with_logger(&history_log, &history_logger, level, message)
    }));
    let (overlay_control, overlay_warning) =
        overlay::OverlayControl::load_recovering(data_dir.join("overlay.json"));
    let service = Service {
        controller: Arc::new(Mutex::new(controller)),
        history: Arc::new(history),
        token,
        config_path: Arc::new(config_path),
        ui_dir: Arc::new(ui_dir),
        events,
        wake,
        shutdown: CancellationToken::new(),
        api_port: api_addr.port(),
        rtmp_port: rtmp_addr.port(),
        overlay: Arc::new(Mutex::new(overlay_control)),
        diagnostics,
        lan: Arc::new(LanState::new(lan_bound)),
        twitch: Default::default(),
        metrics: Default::default(),
        desktop: Default::default(),
        secrets,
        mirror_session_keys: Arc::default(),
        persist_lan_secret_in_config,
        logger,
        summary: Arc::new(summary_tracker),
    };
    // Load only key presence into the controller. Secret values are discarded
    // immediately and are never copied into live status state.
    {
        let config = service.lock_controller().config().clone();
        let presence: Vec<_> = config
            .routes
            .iter()
            .flat_map(|route| {
                route.mirrors.iter().map(|mirror| {
                    (
                        route.id.clone(),
                        mirror.id.clone(),
                        service.mirror_key(&route.id, mirror).is_some(),
                    )
                })
            })
            .collect();
        let mut controller = service.lock_controller();
        for (route_id, mirror_id, present) in presence {
            controller.set_mirror_key_presence(&route_id, &mirror_id, present);
        }
    }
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
    if let Some(warning) = secret_warning {
        eprintln!("{warning}");
        service.record("warning", &warning);
    }
    if let Some(warning) = overlay_warning {
        eprintln!("{warning}");
        service.record("warning", &warning);
    }
    if let Some(warning) = summary_warning {
        eprintln!("{warning}");
        service.record("warning", &warning);
    }
    if let Some(orphans) = orphans {
        let message = format!(
            "{} abandoned history ring file(s) ({}) could not be removed from the data directory ({:?}); close the program holding them, the next start retries",
            orphans.count,
            mebibytes(orphans.bytes),
            orphans.kind
        );
        eprintln!("{message}");
        service.record("warning", &message);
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

/// Abandoned rings that could not be removed at start.
struct Orphans {
    count: usize,
    bytes: u64,
    kind: std::io::ErrorKind,
}

/// Only our strictly named ephemeral rings, while holding the data-directory lock.
/// A ring that cannot be removed never blocks the start: it is reported.
fn clean_abandoned_history(directory: &std::path::Path) -> std::io::Result<Option<Orphans>> {
    let mut orphans: Option<Orphans> = None;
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
                let size = entry.metadata().map_or(0, |m| m.len());
                if let Err(error) = std::fs::remove_file(entry.path()) {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        let left = orphans.get_or_insert(Orphans {
                            count: 0,
                            bytes: 0,
                            kind: error.kind(),
                        });
                        left.count += 1;
                        left.bytes += size;
                    }
                }
            }
        }
    }
    Ok(orphans)
}

pub fn default_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".local"))
        .join("Open-Delay")
}
