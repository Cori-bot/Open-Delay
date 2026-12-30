use global_hotkey::hotkey::HotKey;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub const MAX_DELAY_MS: u64 = 600_000;
/// Upper bound on packets retained in the shared history ring (all routes).
/// `History` uses the same bound; the controller admits delays against it.
pub const MAX_HISTORY_ENTRIES: usize = crate::DEFAULT_ENTRY_CAPACITY;
pub const DEFAULT_DISK_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const DEFAULT_CACHE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("{0}")]
    Invalid(String),
    #[error("Unknown route")]
    UnknownRoute,
    #[error("Route is currently connected")]
    Connected,
    #[error("Stale route session")]
    StaleSession,
    #[error("Storage I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("Configuration JSON is invalid: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Instant,
    Overlay,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Preferences {
    pub language: String,
    pub mode: Mode,
    pub buffer_ms: u64,
    pub disk_bytes: u64,
    pub cache_bytes: usize,
    pub api_port: u16,
    pub rtmp_port: u16,
    pub lan_ingest: bool,
    pub startup: bool,
    pub quit_on_close: bool,
    /// Play retained output to the end after OBS confirms a clean stop.
    pub drain_on_stop: bool,
    pub onboarding_complete: bool,
    pub hotkeys: Hotkeys,
    pub alerts: AlertsPreferences,
    /// Shared secret LAN publishers must append to the local app
    /// (`{local_app}~{lan_secret}`). A payload without this field deserializes
    /// to an empty string, which `Controller::set_preferences` treats as "keep
    /// the current secret" and `Config::load_recovering` replaces with a fresh
    /// one; it is never persisted empty (validation refuses it). An empty value
    /// (status snapshots) is not serialized at all.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lan_secret: String,
}
/// Fresh LAN secret: UUID v4 rendered without dashes (32 alphanumerics).
pub fn generate_lan_secret() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
pub fn is_valid_lan_secret(secret: &str) -> bool {
    (16..=64).contains(&secret.len()) && secret.bytes().all(|b| b.is_ascii_alphanumeric())
}
impl Preferences {
    /// Replace the LAN secret and return the new value.
    pub fn regenerate_lan_secret(&mut self) -> String {
        self.lan_secret = generate_lan_secret();
        self.lan_secret.clone()
    }
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: "fr".into(),
            mode: Mode::Instant,
            buffer_ms: 60_000,
            disk_bytes: DEFAULT_DISK_BYTES,
            cache_bytes: DEFAULT_CACHE_BYTES,
            api_port: 0,
            rtmp_port: 0,
            lan_ingest: false,
            startup: false,
            quit_on_close: false,
            drain_on_stop: true,
            onboarding_complete: false,
            hotkeys: Hotkeys::default(),
            alerts: AlertsPreferences::default(),
            lan_secret: generate_lan_secret(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Hotkeys {
    pub mode: HotkeyMode,
    pub start_delay: Option<String>,
    pub go_live: Option<String>,
    pub toggle_overlay: Option<String>,
    pub custom_delay: Option<String>,
    pub custom_delay_ms: u64,
    /// Shortcut sending `dump` of `dump_seconds`.
    pub dump: Option<String>,
    /// Shortcut sending `panic`.
    pub panic: Option<String>,
    /// Seconds cut by the dump shortcut and the dashboard button (1–600).
    pub dump_seconds: u64,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyMode {
    #[default]
    Standard,
    LowLevel,
}
impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            mode: HotkeyMode::Standard,
            start_delay: None,
            go_live: None,
            toggle_overlay: None,
            custom_delay: None,
            custom_delay_ms: 60_000,
            dump: None,
            panic: None,
            dump_seconds: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AlertsPreferences {
    pub sound_on_hotkey: bool,
    pub sound_on_incident: bool,
    pub notify_on_incident: bool,
}
impl Default for AlertsPreferences {
    fn default() -> Self {
        Self {
            sound_on_hotkey: false,
            sound_on_incident: true,
            notify_on_incident: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Route {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub local_app: String,
    pub upstream_url: String,
    pub enabled: bool,
    pub include_in_group: bool,
    #[serde(default)]
    pub mirrors: Vec<MirrorTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MirrorTarget {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub upstream_url: String,
    pub enabled: bool,
    pub key_storage: MirrorKeyStorage,
}

impl Default for MirrorTarget {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            platform: String::new(),
            upstream_url: String::new(),
            enabled: false,
            key_storage: MirrorKeyStorage::CredentialManager,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MirrorKeyStorage {
    #[default]
    CredentialManager,
    SessionOnly,
}
impl Route {
    /// True when the configured upstream sends media (and the stream key) in
    /// clear text. Legacy `rtmp://` routes stay valid; the UI should warn.
    pub fn is_cleartext(&self) -> bool {
        // The scheme the engine connects with (the URL parser skips
        // surrounding whitespace), not the first seven characters.
        url::Url::parse(&self.upstream_url).is_ok_and(|url| url.scheme() == "rtmp")
    }

    pub fn validate_mirrors(&self) -> Result<(), CoreError> {
        if self.mirrors.len() > 7 {
            return Err(CoreError::Invalid("Too many mirrors".into()));
        }
        let mut ids = HashSet::new();
        for mirror in &self.mirrors {
            if mirror.id.is_empty()
                || mirror.id.len() > 64
                || !mirror
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
                || !ids.insert(&mirror.id)
            {
                return Err(CoreError::Invalid("Invalid or duplicate mirror id".into()));
            }
            if mirror.name.is_empty()
                || mirror.name.chars().count() > 80
                || mirror.platform.len() > 32
            {
                return Err(CoreError::Invalid("Invalid mirror name".into()));
            }
            if mirror.upstream_url.trim() != mirror.upstream_url {
                return Err(CoreError::Invalid(
                    "The mirror URL must not start or end with spaces".into(),
                ));
            }
            if mirror.upstream_url.is_empty() && !mirror.enabled {
                continue;
            }
            let url = url::Url::parse(&mirror.upstream_url)
                .map_err(|_| CoreError::Invalid("Invalid mirror URL".into()))?;
            if !matches!(url.scheme(), "rtmp" | "rtmps")
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
                || url.path().len() > 512
                || url
                    .path_segments()
                    .into_iter()
                    .flatten()
                    .any(looks_like_stream_key)
            {
                return Err(CoreError::Invalid("Mirror must be an RTMP(S) server URL without credentials, stream key, query or fragment".into()));
            }
        }
        Ok(())
    }
}

/// Result of [`Config::load_recovering`].
#[derive(Debug, Clone)]
pub struct LoadOutcome {
    pub config: Config,
    /// Recoverable problem worth surfacing to the user (quarantined file,
    /// regenerated secret that could not be saved, ...).
    pub warning: Option<String>,
    /// False when the file could not be read or moved aside: it is
    /// still at the path and must not be overwritten by the defaults.
    pub can_persist: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default = "Config::deserialization_defaults")]
pub struct Config {
    pub preferences: Preferences,
    pub routes: Vec<Route>,
}
impl Default for Config {
    fn default() -> Self {
        Self::initial()
    }
}

impl Config {
    fn deserialization_defaults() -> Self {
        let mut config = Self::initial();
        config.preferences.lan_secret.clear();
        config
    }

    pub fn initial() -> Self {
        let mut config = Self {
            preferences: Preferences::default(),
            routes: vec![],
        };
        for (id, name, upstream) in [
            (
                "twitch",
                "Twitch",
                // Twitch "Default" ingest (url_template_secure published by
                // https://ingest.twitch.tv/ingests).
                "rtmps://ingest.global-contribute.live-video.net/app",
            ),
            ("tiktok", "TikTok", ""),
            ("kick", "Kick", ""),
            (
                "youtube",
                "YouTube",
                "rtmps://a.rtmps.youtube.com:443/live2",
            ),
            ("restream", "Restream", ""),
            ("custom", "Custom RTMP", ""),
        ] {
            config.routes.push(Route {
                id: id.into(),
                name: name.into(),
                platform: id.into(),
                local_app: id.into(),
                upstream_url: upstream.into(),
                enabled: id == "twitch",
                include_in_group: true,
                mirrors: Vec::new(),
            });
        }
        config
    }
    pub fn validate(&self) -> Result<(), CoreError> {
        let p = &self.preferences;
        if !matches!(p.language.as_str(), "fr" | "en")
            || p.buffer_ms < 1_000
            || p.buffer_ms > MAX_DELAY_MS
            || p.hotkeys.custom_delay_ms < 1_000
            || p.hotkeys.custom_delay_ms > MAX_DELAY_MS
            || p.hotkeys.dump_seconds == 0
            || p.hotkeys.dump_seconds > MAX_DELAY_MS / 1000
            || p.disk_bytes < 1024 * 1024
            || p.disk_bytes > 32 * 1024 * 1024 * 1024
            || p.cache_bytes > 256 * 1024 * 1024
            || (p.api_port != 0 && p.api_port == p.rtmp_port)
            || !is_valid_lan_secret(&p.lan_secret)
        {
            return Err(CoreError::Invalid("Invalid preferences".into()));
        }
        let mut hotkeys = HashSet::new();
        for key in [
            &p.hotkeys.start_delay,
            &p.hotkeys.go_live,
            &p.hotkeys.toggle_overlay,
            &p.hotkeys.custom_delay,
            &p.hotkeys.dump,
            &p.hotkeys.panic,
        ]
        .into_iter()
        .flatten()
        {
            let parsed = (key.len() <= 80 && !key.trim().is_empty())
                .then(|| key.parse::<HotKey>().ok())
                .flatten();
            let Some(parsed) = parsed else {
                return Err(CoreError::Invalid("Invalid or duplicate hotkey".into()));
            };
            let naked_f13_f24 = parsed.mods.is_empty()
                && matches!(
                    parsed.key,
                    global_hotkey::hotkey::Code::F13
                        | global_hotkey::hotkey::Code::F14
                        | global_hotkey::hotkey::Code::F15
                        | global_hotkey::hotkey::Code::F16
                        | global_hotkey::hotkey::Code::F17
                        | global_hotkey::hotkey::Code::F18
                        | global_hotkey::hotkey::Code::F19
                        | global_hotkey::hotkey::Code::F20
                        | global_hotkey::hotkey::Code::F21
                        | global_hotkey::hotkey::Code::F22
                        | global_hotkey::hotkey::Code::F23
                        | global_hotkey::hotkey::Code::F24
                );
            if parsed.mods.is_empty() && !naked_f13_f24 || !hotkeys.insert(parsed.id) {
                return Err(CoreError::Invalid("Invalid or duplicate hotkey".into()));
            }
        }
        if self.routes.len() > 32 {
            return Err(CoreError::Invalid("Too many routes".into()));
        }
        let mut ids = HashSet::new();
        let mut apps = HashSet::new();
        for route in &self.routes {
            // SEC7 (key-like server path) is checked when a route is
            // written (`validate_route`), not on the whole configuration.
            Self::validate_route_shape(route)?;
            route.validate_mirrors()?;
            if !ids.insert(&route.id) || !apps.insert(&route.local_app) {
                return Err(CoreError::Invalid(
                    "Route ids and local paths must be unique".into(),
                ));
            }
        }
        Ok(())
    }
    /// Validation of a route being written: its shape, and SEC7 (no stream
    /// key pasted in the server URL path).
    pub fn validate_route(route: &Route) -> Result<(), CoreError> {
        Self::validate_route_shape(route)?;
        route.validate_mirrors()?;
        // What is saved is exactly what is connected to.
        if route.upstream_url.trim() != route.upstream_url {
            return Err(CoreError::Invalid(
                "The upstream URL must not start or end with spaces".into(),
            ));
        }
        if server_path_has_stream_key(route) {
            return Err(CoreError::Invalid(STREAM_KEY_IN_URL.into()));
        }
        Ok(())
    }
    fn validate_route_shape(route: &Route) -> Result<(), CoreError> {
        for value in [&route.id, &route.local_app] {
            if value.is_empty()
                || value.len() > 64
                || !value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            {
                return Err(CoreError::Invalid(
                    "Invalid route identity or local app".into(),
                ));
            }
        }
        if route.name.is_empty() || route.name.chars().count() > 80 || route.platform.len() > 32 {
            return Err(CoreError::Invalid("Invalid route name".into()));
        }
        if route.upstream_url.is_empty() && !route.enabled {
            return Ok(());
        }
        let url = url::Url::parse(&route.upstream_url)
            .map_err(|_| CoreError::Invalid("Invalid upstream URL".into()))?;
        if !matches!(url.scheme(), "rtmp" | "rtmps")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path().len() > 512
        {
            return Err(CoreError::Invalid(
                "Upstream must be an RTMP(S) server URL without credentials, query or fragment"
                    .into(),
            ));
        }
        Ok(())
    }
    /// Load at startup, returning defaults and a warning if recovery is needed.
    /// Invalid files are moved aside. Read failures leave the path intact.
    /// A missing or invalid LAN secret is regenerated and persisted.
    pub fn load_recovering(path: impl AsRef<Path>) -> LoadOutcome {
        Self::load_recovering_with_secret(path, true, None)
    }
    /// Variant of [`Config::load_recovering`] used when a persistent secret store
    /// owns `lan_secret`. When `persist_secret` is `false`, a missing secret is
    /// populated from `fallback_secret` (or freshly generated) without writing a
    /// plaintext secret to disk.
    pub fn load_recovering_with_secret(
        path: impl AsRef<Path>,
        persist_secret: bool,
        fallback_secret: Option<&str>,
    ) -> LoadOutcome {
        let path = path.as_ref();
        let valid_fallback = fallback_secret.filter(|secret| is_valid_lan_secret(secret));
        let initial = || {
            let mut config = Self::initial();
            if let Some(secret) = valid_fallback {
                secret.clone_into(&mut config.preferences.lan_secret);
            }
            config
        };
        let parsed = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<Self>(&bytes).map_err(CoreError::from),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return LoadOutcome {
                    config: initial(),
                    warning: None,
                    can_persist: true,
                }
            }
            Err(error) => {
                return LoadOutcome {
                    config: initial(),
                    warning: Some(format!(
                        "Configuration could not be read ({error}); defaults are used for this session"
                    )),
                    can_persist: false,
                };
            }
        };
        let mut config = match parsed {
            Ok(config) => config,
            Err(error) => {
                let mut outcome = Self::quarantine(path, error);
                if let Some(secret) = valid_fallback {
                    secret.clone_into(&mut outcome.config.preferences.lan_secret);
                }
                return outcome;
            }
        };
        let needs_secret = !is_valid_lan_secret(&config.preferences.lan_secret);
        if needs_secret {
            if let Some(secret) = valid_fallback {
                secret.clone_into(&mut config.preferences.lan_secret);
            } else {
                config.preferences.regenerate_lan_secret();
            }
        }
        if let Err(error) = config.validate() {
            let mut outcome = Self::quarantine(path, error);
            if let Some(secret) = valid_fallback {
                secret.clone_into(&mut outcome.config.preferences.lan_secret);
            }
            return outcome;
        }
        let disabled = config.disable_key_like_routes();
        let mut warnings = Vec::new();
        if !disabled.is_empty() {
            warnings.push(format!(
                "Route(s) {} disabled: the server URL path looked like it contained a stream key; enter only the server URL there and the stream key in its own field",
                disabled.join(", ")
            ));
        }
        let should_write = if persist_secret {
            needs_secret || !disabled.is_empty()
        } else {
            !disabled.is_empty()
        };
        if should_write {
            let saved = if persist_secret {
                config.save(path)
            } else {
                config.save_with_lan_secret_redacted(path)
            };
            if let Err(error) = saved {
                warnings.push(if disabled.is_empty() {
                    format!("{WARN_SECRET_UNSAVED}: {error}")
                } else {
                    format!("{WARN_RECOVERY_UNSAVED}: {error}")
                });
            }
        }
        let warning = (!warnings.is_empty()).then(|| warnings.join("; "));
        LoadOutcome {
            config,
            warning,
            can_persist: true,
        }
    }
    /// A saved route that trips SEC7 (older file) is kept but disabled
    /// until it is corrected; the rest of the file is used. The URL is left
    /// as saved (never rewritten). Returns the routes disabled.
    fn disable_key_like_routes(&mut self) -> Vec<String> {
        let mut disabled = Vec::new();
        for route in &mut self.routes {
            if server_path_has_stream_key(route) {
                route.enabled = false;
                disabled.push(route.id.clone());
            }
        }
        disabled
    }
    fn quarantine(path: &Path, error: CoreError) -> LoadOutcome {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let mut name = path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_else(|| "config.json".into());
        name.push(format!(".bad-{stamp}-{}", uuid::Uuid::new_v4().simple()));
        let backup: PathBuf = path.with_file_name(name);
        let (warning, can_persist) = match fs::rename(path, &backup) {
            Ok(()) => (
                format!(
                    "Configuration was invalid ({error}); it was moved to {} and defaults were restored",
                    backup.display()
                ),
                true,
            ),
            Err(rename) => (
                format!(
                    "Configuration was invalid ({error}) and could not be moved aside ({rename}); defaults are used for this session"
                ),
                false,
            ),
        };
        LoadOutcome {
            config: Self::initial(),
            warning: Some(warning),
            can_persist,
        }
    }
    pub fn load(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        let path = path.as_ref();
        match fs::read(path) {
            Ok(bytes) => {
                let mut config: Self = serde_json::from_slice(&bytes)?;
                // Files written before the LAN secret existed: create it
                // once and persist it so LAN publish URLs stay stable.
                let needs_secret = config.preferences.lan_secret.is_empty();
                if needs_secret {
                    config.preferences.regenerate_lan_secret();
                }
                config.validate()?;
                // The key-like route clean-up of `load_recovering`.
                let disabled = config.disable_key_like_routes();
                if needs_secret || !disabled.is_empty() {
                    config.save(path)?;
                }
                Ok(config)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::initial()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), CoreError> {
        self.validate()?;
        write_atomic(path.as_ref(), &serde_json::to_vec_pretty(self)?)
    }
    /// Validates `self`, then writes the configuration atomically with
    /// `preferences.lan_secret` cleared so it is omitted from the JSON file.
    pub fn save_with_lan_secret_redacted(&self, path: impl AsRef<Path>) -> Result<(), CoreError> {
        self.validate()?;
        let mut redacted = self.clone();
        redacted.preferences.lan_secret.clear();
        write_atomic(path.as_ref(), &serde_json::to_vec_pretty(&redacted)?)
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    // Unique per save, so a leftover never blocks the next one.
    let temporary = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)?;
    let result = (|| -> Result<(), CoreError> {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Markers of the load warnings, so the desktop can give each kind its own code.
pub const WARN_ROUTE_DISABLED: &str = "disabled: the server URL path looked like";
pub const WARN_SECRET_UNSAVED: &str = "A new LAN secret was generated but could not be saved";
pub const WARN_RECOVERY_UNSAVED: &str = "The recovered configuration could not be saved";

const STREAM_KEY_IN_URL: &str = "The server URL path looks like it contains a stream key; enter only the server URL here and the stream key in its own field";

/// A path segment of the route's server URL looks like a stream key.
fn server_path_has_stream_key(route: &Route) -> bool {
    url::Url::parse(&route.upstream_url).is_ok_and(|url| {
        url.path_segments()
            .into_iter()
            .flatten()
            .any(looks_like_stream_key)
    })
}

/// Several `-`/`_` separated parts, more than half of them plain words.
fn is_readable_words(text: &str) -> bool {
    let mut parts = 0;
    let mut words = 0;
    for part in text.split(['-', '_']) {
        parts += 1;
        if part.len() >= 2 && part.bytes().all(|b| b.is_ascii_alphabetic()) {
            words += 1;
        }
    }
    parts > 1 && words > parts / 2
}

/// Heuristic for SEC7: a path segment that is long and random-looking, or uses
/// a well-known key prefix, is almost certainly a pasted stream key.
pub fn looks_like_stream_key(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    let known_prefix = ["live_", "sk_", "fb-", "stream-", "key_", "upload_"]
        .iter()
        .any(|p| lower.starts_with(p));
    if known_prefix && segment.len() >= 12 {
        // A readable remainder ("stream-cluster-eu-west") is not a key.
        let rest = segment.split_once(['_', '-']).map_or("", |(_, rest)| rest);
        let has_digit = rest.bytes().any(|b| b.is_ascii_digit());
        let mixed_case = rest.bytes().any(|b| b.is_ascii_uppercase())
            && rest.bytes().any(|b| b.is_ascii_lowercase());
        if (has_digit || mixed_case) && !is_readable_words(rest) {
            return true;
        }
    }
    // Classic four-group YouTube keys have 19 characters.
    if segment.len() < 19 {
        return false;
    }
    let digits = segment.bytes().any(|b| b.is_ascii_digit());
    let letters = segment.bytes().any(|b| b.is_ascii_alphabetic());
    if !digits || !letters {
        return false;
    }
    // Structural: readable words joined by `-`/`_` ("ingest-prod-eu-west-1")
    // are a path, and a key has a minimum share of digits.
    if is_readable_words(segment) {
        return false;
    }
    let digit_count = segment.bytes().filter(u8::is_ascii_digit).count();
    if digit_count * 10 < segment.len() {
        return false;
    }
    let mut counts = std::collections::HashMap::new();
    for c in segment.chars() {
        *counts.entry(c).or_insert(0u32) += 1;
    }
    let len = segment.chars().count() as f64;
    let entropy: f64 = counts
        .values()
        .map(|&n| {
            let p = f64::from(n) / len;
            -p * p.log2()
        })
        .sum();
    entropy >= STREAM_KEY_ENTROPY_BITS
}
const STREAM_KEY_ENTROPY_BITS: f64 = 3.6;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirrors_default_validate_and_round_trip_without_keys() {
        let mut route = Config::initial().routes.remove(0);
        let mirror = MirrorTarget {
            id: "yt".into(),
            name: "YouTube".into(),
            platform: "youtube".into(),
            upstream_url: "rtmps://a.rtmps.youtube.com/live2".into(),
            enabled: true,
            key_storage: MirrorKeyStorage::default(),
        };
        route.mirrors.push(mirror.clone());
        assert!(Config::validate_route(&route).is_ok());
        assert_eq!(mirror.key_storage, MirrorKeyStorage::CredentialManager);
        route.mirrors.push(mirror);
        assert!(Config::validate_route(&route).is_err());
        route.mirrors.truncate(1);
        route.mirrors[0].upstream_url = "rtmp://example.com/live/abc123def456ghi7890".into();
        assert!(Config::validate_route(&route).is_err());
    }

    fn valid_config() -> Config {
        Config::initial()
    }

    #[test]
    fn hotkey_mode_defaults_to_standard_and_is_backward_compatible() {
        let prefs: Preferences = serde_json::from_str(r#"{"language":"en"}"#).unwrap();
        assert_eq!(prefs.hotkeys.mode, HotkeyMode::Standard);

        let encoded = serde_json::to_string(&Hotkeys {
            mode: HotkeyMode::LowLevel,
            ..Hotkeys::default()
        })
        .unwrap();
        assert!(encoded.contains("\"mode\":\"low_level\""));
    }

    #[test]
    fn hotkey_validation_is_canonical_and_allows_naked_f13_to_f24() {
        let mut config = valid_config();
        config.preferences.hotkeys.start_delay = Some("Ctrl + Shift + A".into());
        config.preferences.hotkeys.go_live = Some("shift+control+KeyA".into());
        assert!(config.validate().is_err());

        config.preferences.hotkeys.go_live = Some("F13".into());
        assert!(config.validate().is_ok());
        config.preferences.hotkeys.go_live = Some("F24".into());
        assert!(config.validate().is_ok());
        config.preferences.hotkeys.go_live = Some("F12".into());
        assert!(config.validate().is_err());
        config.preferences.hotkeys.go_live = Some("A".into());
        assert!(config.validate().is_err());
    }

    #[test]
    fn stream_key_heuristic() {
        assert!(looks_like_stream_key(
            "live_123456789_AbCdEfGhIjKlMnOpQrStUv"
        ));
        assert!(looks_like_stream_key("x7k2-9mfp-3d1q-ab4c-8hz0"));
        assert!(looks_like_stream_key("Q2xhdWRlS2V5U2VjcmV0MTIzNDU2"));
        assert!(!looks_like_stream_key("live2"));
        assert!(!looks_like_stream_key("app"));
        assert!(!looks_like_stream_key("my-company-streaming-server"));
        assert!(!looks_like_stream_key("2024-conference-live"));
        // Readable paths are not keys.
        for readable in [
            "streaming-cluster-eu-west-2",
            "ingest-prod-region-eu-west-1",
            "Open-Delay-Ingest-2024-EU",
            "stream-cluster-eu-west-2",
        ] {
            assert!(!looks_like_stream_key(readable), "{readable}");
        }
        // Known key shapes stay blocked.
        assert!(looks_like_stream_key("sk_us-west-2_a1B2c3D4e5F6g7H8"));
        assert!(looks_like_stream_key("live_AbCdEfGhIjKlMnOp"));
        assert!(looks_like_stream_key("a1b2-c3d4-e5f6-g7h8-i9j0"));
    }

    #[test]
    fn load_keeps_key_like_url_but_disables_route() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut config = Config::initial();
        let url = "rtmp://example.com/ingest-prod-region-eu-west-1";
        config.routes[0].upstream_url = url.into();
        config.routes[0].enabled = true;
        std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        assert!(Config::load(&path).unwrap().routes[0].enabled);
        let key_url = "rtmp://example.com/app/live_123456789_AbCdEfGhIjKlMnOpQrStUv";
        config.routes[0].upstream_url = key_url.into();
        std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert!(!loaded.routes[0].enabled);
        assert_eq!(loaded.routes[0].upstream_url, key_url);
    }

    #[test]
    fn lan_secret_validation() {
        assert!(is_valid_lan_secret(&generate_lan_secret()));
        assert!(!is_valid_lan_secret(""));
        assert!(!is_valid_lan_secret("0123456789abcde"));
        assert!(!is_valid_lan_secret("0123456789abcdef-"));
        assert!(is_valid_lan_secret(&"a".repeat(64)));
        assert!(!is_valid_lan_secret(&"a".repeat(65)));
    }

    #[test]
    fn cleartext_detection() {
        let mut route = Config::initial().routes[0].clone();
        assert!(!route.is_cleartext());
        route.upstream_url = "RTMP://host/app".into();
        assert!(route.is_cleartext());
        route.upstream_url.clear();
        assert!(!route.is_cleartext());
    }

    #[test]
    fn alerts_preferences_default_and_roundtrip() {
        let missing_alerts: Preferences =
            serde_json::from_str(r#"{"language":"en","buffer_ms":30000}"#).unwrap();
        assert_eq!(
            missing_alerts.alerts,
            AlertsPreferences {
                sound_on_hotkey: false,
                sound_on_incident: true,
                notify_on_incident: true,
            }
        );

        let partial: Preferences =
            serde_json::from_str(r#"{"alerts":{"sound_on_hotkey":true}}"#).unwrap();
        assert_eq!(
            partial.alerts,
            AlertsPreferences {
                sound_on_hotkey: true,
                sound_on_incident: true,
                notify_on_incident: true,
            }
        );

        let custom = Preferences {
            alerts: AlertsPreferences {
                sound_on_hotkey: true,
                sound_on_incident: false,
                notify_on_incident: false,
            },
            ..Preferences::default()
        };
        let encoded = serde_json::to_string(&custom).unwrap();
        let decoded: Preferences = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.alerts, custom.alerts);
    }
}
