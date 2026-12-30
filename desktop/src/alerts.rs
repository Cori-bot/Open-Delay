// In-memory synthesized alert sounds and live incident watcher for the desktop shell.
use open_delay_core::{RouteStatus, Status};
use open_delay_service::Service;
use std::{
    collections::{HashMap, HashSet},
    f64::consts::{PI, TAU},
    sync::OnceLock,
    time::{Duration, Instant},
};
use tauri_plugin_notification::NotificationExt;

pub const SAMPLE_RATE: u32 = 44_100;
pub const INCIDENT_COALESCE_WINDOW: Duration = Duration::from_secs(10);
const MAX_COALESCE_ENTRIES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cue {
    Hotkey,
    Incident,
}

impl Cue {
    pub fn parse(kind: &str) -> Option<Self> {
        match kind {
            "hotkey" => Some(Self::Hotkey),
            "incident" => Some(Self::Incident),
            _ => None,
        }
    }
}

static HOTKEY_WAV: OnceLock<Vec<u16>> = OnceLock::new();
static INCIDENT_WAV: OnceLock<Vec<u16>> = OnceLock::new();

fn ms_to_samples(ms: u32) -> usize {
    ((u64::from(SAMPLE_RATE) * u64::from(ms)) / 1000) as usize
}

// Raised-cosine ramp in [0.0, 1.0] to avoid clicks at segment boundaries.
fn raised_cosine(position: f64) -> f64 {
    0.5 - 0.5 * (PI * position.clamp(0.0, 1.0)).cos()
}

fn append_tone(
    out: &mut Vec<i16>,
    duration_ms: u32,
    start_freq_hz: f64,
    end_freq_hz: f64,
    amplitude: f64,
    attack_ms: u32,
    release_ms: u32,
) {
    let count = ms_to_samples(duration_ms);
    if count == 0 {
        return;
    }
    let attack_samples = ms_to_samples(attack_ms).min(count);
    let release_samples = ms_to_samples(release_ms).min(count);
    let denom = count.saturating_sub(1).max(1) as f64;
    let mut phase = 0.0_f64;

    for i in 0..count {
        let progress = i as f64 / denom;
        let freq = start_freq_hz + (end_freq_hz - start_freq_hz) * progress;
        let attack = if attack_samples > 1 && i < attack_samples {
            raised_cosine(i as f64 / (attack_samples - 1) as f64)
        } else if i == 0 {
            0.0
        } else {
            1.0
        };
        let from_end = count - 1 - i;
        let release = if release_samples > 1 && from_end < release_samples {
            raised_cosine(from_end as f64 / (release_samples - 1) as f64)
        } else if from_end == 0 {
            0.0
        } else {
            1.0
        };
        let sample = phase.sin() * amplitude * attack.min(release);
        let quantized = (sample * f64::from(i16::MAX))
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        out.push(quantized);
        // Integrate instantaneous frequency so pitch sweeps keep continuous phase.
        phase = (phase + TAU * freq / f64::from(SAMPLE_RATE)) % TAU;
    }
}

fn append_silence(out: &mut Vec<i16>, duration_ms: u32) {
    out.resize(out.len() + ms_to_samples(duration_ms), 0);
}

fn synthesize_hotkey() -> Vec<i16> {
    let mut samples = Vec::with_capacity(ms_to_samples(72));
    append_tone(&mut samples, 72, 880.0, 1046.5, 0.22, 5, 25);
    samples
}

fn synthesize_incident() -> Vec<i16> {
    let mut samples = Vec::with_capacity(ms_to_samples(220));
    append_tone(&mut samples, 85, 660.0, 660.0, 0.28, 6, 18);
    append_silence(&mut samples, 30);
    append_tone(&mut samples, 105, 494.0, 494.0, 0.28, 6, 18);
    samples
}

// Encodes mono 16-bit PCM into a RIFF/WAVE buffer stored as `u16` words so
// `PlaySoundW` receives a naturally 2-byte aligned `PCWSTR` pointer.
fn encode_wav_words(samples: &[i16]) -> Vec<u16> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36u32 + data_bytes;
    let byte_rate = SAMPLE_RATE * 2;

    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&riff_size.to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes());
    header[22..24].copy_from_slice(&1u16.to_le_bytes());
    header[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    header[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    header[32..34].copy_from_slice(&2u16.to_le_bytes());
    header[34..36].copy_from_slice(&16u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_bytes.to_le_bytes());

    let mut words = Vec::with_capacity(22 + samples.len());
    for pair in header.chunks_exact(2) {
        words.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    for &sample in samples {
        words.push(u16::from_le_bytes(sample.to_le_bytes()));
    }
    words
}

fn cue_wav_words(cue: Cue) -> &'static [u16] {
    match cue {
        Cue::Hotkey => HOTKEY_WAV.get_or_init(|| encode_wav_words(&synthesize_hotkey())),
        Cue::Incident => INCIDENT_WAV.get_or_init(|| encode_wav_words(&synthesize_incident())),
    }
}

#[cfg(test)]
pub fn wav_bytes(cue: Cue) -> Vec<u8> {
    let words = cue_wav_words(cue);
    let mut bytes = Vec::with_capacity(words.len() * 2);
    for word in words {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes
}

#[cfg(windows)]
pub fn play_cue(cue: Cue) -> bool {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    let words = cue_wav_words(cue);
    // Safety: `words` is stored in a `'static` `OnceLock<Vec<u16>>`, guaranteeing
    // valid 2-byte aligned memory for the lifetime of asynchronous playback.
    unsafe {
        PlaySoundW(
            words.as_ptr(),
            std::ptr::null_mut(),
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        ) != 0
    }
}

#[cfg(not(windows))]
pub fn play_cue(_cue: Cue) -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IncidentKind {
    Error,
    Degraded,
    Recovering,
    Recovered,
    HistoryDiskSlow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveIncident {
    pub route_id: String,
    pub route_name: String,
    pub kind: IncidentKind,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
struct RouteSnapshot {
    connected: bool,
    error: bool,
    degraded: bool,
    recovering: bool,
    disk_slow: bool,
}

impl RouteSnapshot {
    fn from_status(route: &RouteStatus) -> Self {
        let error =
            route.transport_state == "error" || (!route.is_connected && route.error.is_some());
        let degraded = route.is_connected && route.buffer.degraded;
        let recovering = route.is_connected
            && (route.recovery == "retrying" || route.transport_state == "recovering");
        let disk_slow = route.is_connected
            && route
                .warnings
                .iter()
                .any(|warning| warning.code == "history_disk_slow");
        Self {
            connected: route.is_connected,
            error,
            degraded,
            recovering,
            disk_slow,
        }
    }
}

#[derive(Debug, Default)]
pub struct IncidentTracker {
    routes: HashMap<String, RouteSnapshot>,
    last_emitted: HashMap<(String, IncidentKind), Instant>,
}

impl IncidentTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&mut self, status: &Status, now: Instant) -> Vec<LiveIncident> {
        let mut emitted = Vec::new();
        let mut active_ids = HashSet::with_capacity(status.routes.len());

        for route in &status.routes {
            active_ids.insert(route.id.as_str());
            let prev = self.routes.get(&route.id).copied().unwrap_or_default();
            let curr = RouteSnapshot::from_status(route);

            if prev.connected && !prev.error && curr.error {
                self.push_coalesced(
                    &mut emitted,
                    route,
                    IncidentKind::Error,
                    route.error.clone(),
                    now,
                );
            }
            if !prev.degraded && curr.degraded {
                self.push_coalesced(
                    &mut emitted,
                    route,
                    IncidentKind::Degraded,
                    route.buffer.capacity_reason.clone(),
                    now,
                );
            }
            if !prev.recovering && curr.recovering {
                self.push_coalesced(
                    &mut emitted,
                    route,
                    IncidentKind::Recovering,
                    route.recovery_reason.clone(),
                    now,
                );
            }
            if curr.connected
                && (prev.degraded || prev.recovering)
                && !curr.degraded
                && !curr.recovering
            {
                self.push_coalesced(&mut emitted, route, IncidentKind::Recovered, None, now);
            }
            if !prev.disk_slow && curr.disk_slow {
                let detail = route
                    .warnings
                    .iter()
                    .find(|warning| warning.code == "history_disk_slow")
                    .map(|warning| warning.code.clone());
                self.push_coalesced(
                    &mut emitted,
                    route,
                    IncidentKind::HistoryDiskSlow,
                    detail,
                    now,
                );
            }

            self.routes.insert(route.id.clone(), curr);
        }

        self.routes.retain(|id, _| active_ids.contains(id.as_str()));
        emitted
    }

    fn push_coalesced(
        &mut self,
        out: &mut Vec<LiveIncident>,
        route: &RouteStatus,
        kind: IncidentKind,
        detail: Option<String>,
        now: Instant,
    ) {
        if self.should_emit(&route.id, kind, now) {
            out.push(LiveIncident {
                route_id: route.id.clone(),
                route_name: route.name.clone(),
                kind,
                detail,
            });
        }
    }

    fn should_emit(&mut self, route_id: &str, kind: IncidentKind, now: Instant) -> bool {
        let key = (route_id.to_owned(), kind);
        if let Some(&last) = self.last_emitted.get(&key) {
            if now.saturating_duration_since(last) < INCIDENT_COALESCE_WINDOW {
                return false;
            }
        }
        if !self.last_emitted.contains_key(&key) && self.last_emitted.len() >= MAX_COALESCE_ENTRIES
        {
            self.last_emitted
                .retain(|_, last| now.saturating_duration_since(*last) < INCIDENT_COALESCE_WINDOW);
            if self.last_emitted.len() >= MAX_COALESCE_ENTRIES {
                if let Some(oldest) = self
                    .last_emitted
                    .iter()
                    .min_by_key(|(_, last)| *last)
                    .map(|(entry_key, _)| entry_key.clone())
                {
                    self.last_emitted.remove(&oldest);
                }
            }
        }
        self.last_emitted.insert(key, now);
        true
    }
}

pub fn cue_for_incident(kind: IncidentKind) -> Cue {
    match kind {
        IncidentKind::Recovered => Cue::Hotkey,
        IncidentKind::Error
        | IncidentKind::Degraded
        | IncidentKind::Recovering
        | IncidentKind::HistoryDiskSlow => Cue::Incident,
    }
}

// Formats a localized notification body without exposing raw transport details or secrets.
pub fn notification_body(incident: &LiveIncident, language: &str) -> String {
    let name = if incident.route_name.trim().is_empty() {
        incident.route_id.as_str()
    } else {
        incident.route_name.as_str()
    };
    let english = language == "en";
    match incident.kind {
        IncidentKind::Error if english => {
            format!("Route \"{name}\" encountered an error. Open Open-Delay to check diagnostics.")
        }
        IncidentKind::Error => {
            format!("Route « {name} » en erreur. Ouvrez Open-Delay pour consulter le diagnostic.")
        }
        IncidentKind::Degraded if english => {
            format!(
                "Route \"{name}\" is degraded. The requested delay can no longer be guaranteed."
            )
        }
        IncidentKind::Degraded => {
            format!("Route « {name} » en mode dégradé. Le délai demandé ne peut plus être garanti.")
        }
        IncidentKind::Recovering if english => {
            format!("Route \"{name}\" is reconnecting to the destination.")
        }
        IncidentKind::Recovering => {
            format!("Route « {name} » en reconnexion vers la destination.")
        }
        IncidentKind::Recovered if english => format!("Route \"{name}\" has recovered."),
        IncidentKind::Recovered => format!("Route « {name} » rétablie."),
        IncidentKind::HistoryDiskSlow if english => {
            format!("Route \"{name}\": the history disk is too slow to keep up with the stream.")
        }
        IncidentKind::HistoryDiskSlow => {
            format!("Route « {name} » : le disque d'historique est trop lent pour suivre le flux.")
        }
    }
}

pub fn watch_incidents(app: &tauri::AppHandle, service: &Service) {
    let app = app.clone();
    let service = service.clone();
    let shutdown = service.shutdown.clone();
    let mut rx = service.events.subscribe();
    let mut tracker = IncidentTracker::new();
    let initial = service.lock_controller().snapshot();
    let _ = tracker.observe(&initial, Instant::now());

    tauri::async_runtime::spawn(async move {
        loop {
            let status = tokio::select! {
                _ = shutdown.cancelled() => break,
                received = rx.recv() => match received {
                    Ok(payload) => match serde_json::from_str::<Status>(&payload) {
                        Ok(status) => status,
                        Err(_) => continue,
                    },
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        service.lock_controller().snapshot()
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
            };
            let incidents = tracker.observe(&status, Instant::now());
            if incidents.is_empty() {
                continue;
            }
            let (alerts, language) = {
                let controller = service.lock_controller();
                let prefs = &controller.config().preferences;
                (prefs.alerts.clone(), prefs.language.clone())
            };
            if !alerts.sound_on_incident && !alerts.notify_on_incident {
                continue;
            }
            let mut played_hotkey = false;
            let mut played_incident = false;
            for incident in &incidents {
                if alerts.sound_on_incident {
                    let cue = cue_for_incident(incident.kind);
                    let already_played = match cue {
                        Cue::Hotkey => &mut played_hotkey,
                        Cue::Incident => &mut played_incident,
                    };
                    if !*already_played {
                        *already_played = true;
                        if !play_cue(cue) {
                            service.record("warning", "Cannot play incident alert sound");
                        }
                    }
                }
                if alerts.notify_on_incident {
                    let body = notification_body(incident, &language);
                    if let Err(error) = app
                        .notification()
                        .builder()
                        .title("Open-Delay")
                        .body(&body)
                        .show()
                    {
                        service.record(
                            "warning",
                            &format!("Cannot show incident notification: {error}"),
                        );
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use open_delay_core::{Config, Controller, RouteWarning, WarningSeverity};
    use std::collections::BTreeMap;

    fn base_status() -> Status {
        Controller::new(Config::initial()).unwrap().snapshot()
    }

    fn connected_route<'a>(status: &'a mut Status, id: &str) -> &'a mut RouteStatus {
        let route = status.routes.iter_mut().find(|r| r.id == id).unwrap();
        route.is_connected = true;
        route.transport_state = "connected".into();
        route.recovery = "idle".into();
        route.buffer.degraded = false;
        route.error = None;
        route.warnings.clear();
        route
    }

    fn read_u16(bytes: &[u8], offset: usize) -> u16 {
        u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
    }

    fn read_u32(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    }

    #[test]
    fn cue_parse_matches_contract() {
        assert_eq!(Cue::parse("hotkey"), Some(Cue::Hotkey));
        assert_eq!(Cue::parse("incident"), Some(Cue::Incident));
        assert_eq!(Cue::parse("Hotkey"), None);
        assert_eq!(Cue::parse("unknown"), None);
        assert_eq!(Cue::parse(""), None);
    }

    #[test]
    fn wav_buffers_are_valid_pcm_mono_44k_without_clicks() {
        for (cue, expected_ms_range) in [(Cue::Hotkey, 70..=74), (Cue::Incident, 218..=222)] {
            let bytes = wav_bytes(cue);
            assert!(bytes.len() > 44);
            assert_eq!(bytes.len() % 2, 0);
            assert_eq!(&bytes[0..4], b"RIFF");
            assert_eq!(read_u32(&bytes, 4) as usize, bytes.len() - 8);
            assert_eq!(&bytes[8..12], b"WAVE");
            assert_eq!(&bytes[12..16], b"fmt ");
            assert_eq!(read_u32(&bytes, 16), 16);
            assert_eq!(read_u16(&bytes, 20), 1);
            assert_eq!(read_u16(&bytes, 22), 1);
            assert_eq!(read_u32(&bytes, 24), SAMPLE_RATE);
            assert_eq!(read_u32(&bytes, 28), SAMPLE_RATE * 2);
            assert_eq!(read_u16(&bytes, 32), 2);
            assert_eq!(read_u16(&bytes, 34), 16);
            assert_eq!(&bytes[36..40], b"data");
            let data_len = read_u32(&bytes, 40) as usize;
            assert_eq!(data_len, bytes.len() - 44);

            let samples: Vec<i16> = bytes[44..]
                .chunks_exact(2)
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            let duration_ms = (samples.len() as u64 * 1000) / u64::from(SAMPLE_RATE);
            assert!(
                expected_ms_range.contains(&duration_ms),
                "cue={cue:?}, duration_ms={duration_ms}"
            );
            assert!(
                samples.iter().any(|&s| s.unsigned_abs() > 1000),
                "cue={cue:?} must contain audible signal"
            );
            assert!(samples[0].unsigned_abs() <= 10, "start click on {cue:?}");
            assert!(
                samples[samples.len() - 1].unsigned_abs() <= 10,
                "end click on {cue:?}"
            );
        }
    }

    #[test]
    fn tracker_detects_all_five_transitions() {
        let mut tracker = IncidentTracker::new();
        let t0 = Instant::now();

        let mut status = base_status();
        connected_route(&mut status, "twitch");
        assert!(tracker.observe(&status, t0).is_empty());

        // Degraded transition.
        let mut status = base_status();
        let twitch = connected_route(&mut status, "twitch");
        twitch.buffer.degraded = true;
        twitch.buffer.capacity_reason = Some("byte_budget".into());
        let incidents = tracker.observe(&status, t0 + Duration::from_secs(1));
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].kind, IncidentKind::Degraded);
        assert_eq!(incidents[0].detail.as_deref(), Some("byte_budget"));

        // Recovering transition.
        let mut status = base_status();
        let twitch = connected_route(&mut status, "twitch");
        twitch.buffer.degraded = true;
        twitch.recovery = "retrying".into();
        twitch.transport_state = "recovering".into();
        twitch.recovery_reason = Some("upstream_retry".into());
        let incidents = tracker.observe(&status, t0 + Duration::from_secs(2));
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].kind, IncidentKind::Recovering);
        assert_eq!(incidents[0].detail.as_deref(), Some("upstream_retry"));

        // Recovered transition.
        let mut status = base_status();
        connected_route(&mut status, "twitch");
        let incidents = tracker.observe(&status, t0 + Duration::from_secs(3));
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].kind, IncidentKind::Recovered);
        assert_eq!(cue_for_incident(incidents[0].kind), Cue::Hotkey);

        // History disk slow warning transition.
        let mut status = base_status();
        let twitch = connected_route(&mut status, "twitch");
        twitch.warnings.push(RouteWarning {
            code: "history_disk_slow".into(),
            severity: WarningSeverity::Warning,
            detail: "disk write lagging".into(),
            params: BTreeMap::new(),
        });
        let incidents = tracker.observe(&status, t0 + Duration::from_secs(4));
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].kind, IncidentKind::HistoryDiskSlow);
        assert_eq!(cue_for_incident(incidents[0].kind), Cue::Incident);

        // Connected -> error transition.
        let mut status = base_status();
        let twitch = status.routes.iter_mut().find(|r| r.id == "twitch").unwrap();
        twitch.is_connected = false;
        twitch.transport_state = "error".into();
        twitch.error = Some("upstream rejected connection".into());
        let incidents = tracker.observe(&status, t0 + Duration::from_secs(5));
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].kind, IncidentKind::Error);
        assert_eq!(cue_for_incident(incidents[0].kind), Cue::Incident);
    }

    #[test]
    fn tracker_coalesces_per_route_and_kind_for_ten_seconds() {
        let mut tracker = IncidentTracker::new();
        let t0 = Instant::now();

        let mut healthy = base_status();
        connected_route(&mut healthy, "twitch");
        connected_route(&mut healthy, "youtube");
        assert!(tracker.observe(&healthy, t0).is_empty());

        let mut twitch_degraded = healthy.clone();
        twitch_degraded
            .routes
            .iter_mut()
            .find(|r| r.id == "twitch")
            .unwrap()
            .buffer
            .degraded = true;
        assert_eq!(tracker.observe(&twitch_degraded, t0).len(), 1);

        // Reset state to healthy so the next transition would normally fire.
        let _ = tracker.observe(&healthy, t0 + Duration::from_secs(1));

        // Duplicate (twitch, Degraded) at t+5s must be suppressed.
        assert!(tracker
            .observe(&twitch_degraded, t0 + Duration::from_secs(5))
            .is_empty());

        // Different kind on the same route at t+5s passes.
        let mut twitch_recovering = twitch_degraded.clone();
        twitch_recovering
            .routes
            .iter_mut()
            .find(|r| r.id == "twitch")
            .unwrap()
            .recovery = "retrying".into();
        let incidents = tracker.observe(&twitch_recovering, t0 + Duration::from_secs(5));
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].kind, IncidentKind::Recovering);

        // Same kind on a different route at t+5s passes.
        let mut youtube_degraded = twitch_recovering.clone();
        youtube_degraded
            .routes
            .iter_mut()
            .find(|r| r.id == "youtube")
            .unwrap()
            .buffer
            .degraded = true;
        let incidents = tracker.observe(&youtube_degraded, t0 + Duration::from_secs(5));
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].route_id, "youtube");
        assert_eq!(incidents[0].kind, IncidentKind::Degraded);

        // Reset twitch to healthy, then re-degrade at exactly t+10s -> passes.
        let _ = tracker.observe(&healthy, t0 + Duration::from_secs(9));
        let incidents = tracker.observe(&twitch_degraded, t0 + Duration::from_secs(10));
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].route_id, "twitch");
        assert_eq!(incidents[0].kind, IncidentKind::Degraded);
    }

    #[test]
    fn tracker_bounds_coalesce_map() {
        let mut tracker = IncidentTracker::new();
        let t0 = Instant::now();
        for idx in 0..300 {
            let route_id = format!("route-{idx}");
            tracker.should_emit(&route_id, IncidentKind::Degraded, t0);
        }
        assert!(tracker.last_emitted.len() <= MAX_COALESCE_ENTRIES);
    }

    #[test]
    fn notification_bodies_are_bilingual_and_exclude_secrets() {
        let secret = "live_123456789_AbCdEfGhIjKlMnOpQrStUv";
        for kind in [
            IncidentKind::Error,
            IncidentKind::Degraded,
            IncidentKind::Recovering,
            IncidentKind::Recovered,
            IncidentKind::HistoryDiskSlow,
        ] {
            let incident = LiveIncident {
                route_id: "twitch".into(),
                route_name: "Twitch".into(),
                kind,
                detail: Some(format!("rtmp://example.com/app/{secret}")),
            };
            let fr = notification_body(&incident, "fr");
            let en = notification_body(&incident, "en");
            assert!(fr.contains("Twitch"), "fr={fr}");
            assert!(en.contains("Twitch"), "en={en}");
            assert_ne!(fr, en);
            assert!(!fr.contains(secret));
            assert!(!en.contains(secret));
        }
    }
}
