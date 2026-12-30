// Bounded per-stream summary tracking and atomic persistence (last-stream.json).
use crate::logging::utc_now_iso;
use open_delay_core::{Action, Status};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::PathBuf,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

pub const SUMMARY_SCHEMA_VERSION: u32 = 1;
pub const MAX_TIMELINE_EVENTS: usize = 128;
pub const MAX_SUMMARY_BYTES: usize = 64 * 1024;
const DELAY_COMMAND_DEDUP_WINDOW: Duration = Duration::from_secs(2);
const MAX_DETAIL_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TimelineEventKind {
    Started,
    Ended,
    DelayChanged,
    GoLive,
    Dump,
    Panic,
    Drain,
    Disconnect,
    Degraded,
    Recovering,
    Recovered,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TimelineEvent {
    pub at: String,
    pub offset_ms: u64,
    pub kind: TimelineEventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RouteSummary {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub connected_ms: u64,
    pub bytes_received: u64,
    pub bytes_sent: u64,
    pub peak_delay_ms: u64,
    pub incidents: u32,
    pub ended_with_error: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StreamSummary {
    pub schema_version: u32,
    pub started_at: String,
    pub ended_at: String,
    pub duration_ms: u64,
    pub active: bool,
    pub peak_delay_ms: u64,
    pub dump_count: u32,
    pub panic_count: u32,
    pub incident_count: u32,
    pub routes: Vec<RouteSummary>,
    pub timeline: Vec<TimelineEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SummarySnapshot {
    pub active: Option<StreamSummary>,
    pub last: Option<StreamSummary>,
}

struct ActiveRoute {
    id: String,
    name: String,
    platform: String,
    current_generation: Option<u64>,
    connected_since: Option<Instant>,
    accumulated_connected_ms: u64,
    accumulated_bytes_received: u64,
    accumulated_bytes_sent: u64,
    last_gen_bytes_received: u64,
    last_gen_bytes_sent: u64,
    peak_delay_ms: u64,
    incidents: u32,
    ended_with_error: bool,
    was_degraded: bool,
    was_recovering: bool,
    last_error: Option<String>,
}

impl ActiveRoute {
    fn new(id: String, name: String, platform: String) -> Self {
        Self {
            id,
            name,
            platform,
            current_generation: None,
            connected_since: None,
            accumulated_connected_ms: 0,
            accumulated_bytes_received: 0,
            accumulated_bytes_sent: 0,
            last_gen_bytes_received: 0,
            last_gen_bytes_sent: 0,
            peak_delay_ms: 0,
            incidents: 0,
            ended_with_error: false,
            was_degraded: false,
            was_recovering: false,
            last_error: None,
        }
    }

    fn close_generation(&mut self, now: Instant) {
        if let Some(since) = self.connected_since.take() {
            let elapsed =
                u64::try_from(now.saturating_duration_since(since).as_millis()).unwrap_or(u64::MAX);
            self.accumulated_connected_ms = self.accumulated_connected_ms.saturating_add(elapsed);
        }
        self.accumulated_bytes_received = self
            .accumulated_bytes_received
            .saturating_add(self.last_gen_bytes_received);
        self.accumulated_bytes_sent = self
            .accumulated_bytes_sent
            .saturating_add(self.last_gen_bytes_sent);
        self.last_gen_bytes_received = 0;
        self.last_gen_bytes_sent = 0;
        self.current_generation = None;
    }

    fn to_summary(&self, now: Instant) -> RouteSummary {
        let live_ms = self
            .connected_since
            .map(|since| {
                u64::try_from(now.saturating_duration_since(since).as_millis()).unwrap_or(u64::MAX)
            })
            .unwrap_or(0);
        RouteSummary {
            id: self.id.clone(),
            name: self.name.clone(),
            platform: self.platform.clone(),
            connected_ms: self.accumulated_connected_ms.saturating_add(live_ms),
            bytes_received: self
                .accumulated_bytes_received
                .saturating_add(self.last_gen_bytes_received),
            bytes_sent: self
                .accumulated_bytes_sent
                .saturating_add(self.last_gen_bytes_sent),
            peak_delay_ms: self.peak_delay_ms,
            incidents: self.incidents,
            ended_with_error: self.ended_with_error,
        }
    }
}

struct ActiveStream {
    started_at: String,
    started_instant: Instant,
    peak_delay_ms: u64,
    dump_count: u32,
    panic_count: u32,
    incident_count: u32,
    last_desired_delay_ms: u64,
    last_delay_command: Option<(TimelineEventKind, u64, Instant)>,
    routes: BTreeMap<String, ActiveRoute>,
    timeline: Vec<TimelineEvent>,
}

impl ActiveStream {
    fn offset_ms(&self, now: Instant) -> u64 {
        u64::try_from(
            now.saturating_duration_since(self.started_instant)
                .as_millis(),
        )
        .unwrap_or(u64::MAX)
    }

    fn push_event(&mut self, event: TimelineEvent, is_ended: bool) {
        if is_ended {
            while self.timeline.len() >= MAX_TIMELINE_EVENTS {
                if self.timeline.len() > 1 {
                    self.timeline.remove(1);
                } else {
                    self.timeline.remove(0);
                }
            }
            self.timeline.push(event);
            return;
        }
        // Always reserve slot 0 for Started and one trailing slot for Ended.
        let active_cap = MAX_TIMELINE_EVENTS.saturating_sub(1);
        while self.timeline.len() >= active_cap {
            if self.timeline.len() > 1 {
                self.timeline.remove(1);
            } else {
                return;
            }
        }
        self.timeline.push(event);
    }

    fn to_summary(&self, now: Instant, ended_at: String, active: bool) -> StreamSummary {
        let mut routes: Vec<RouteSummary> = self
            .routes
            .values()
            .map(|route| route.to_summary(now))
            .collect();
        routes.sort_by(|left, right| left.id.cmp(&right.id));
        StreamSummary {
            schema_version: SUMMARY_SCHEMA_VERSION,
            started_at: self.started_at.clone(),
            ended_at,
            duration_ms: self.offset_ms(now),
            active,
            peak_delay_ms: self.peak_delay_ms,
            dump_count: self.dump_count,
            panic_count: self.panic_count,
            incident_count: self.incident_count,
            routes,
            timeline: self.timeline.clone(),
        }
    }
}

#[derive(Default)]
struct TrackerState {
    active: Option<ActiveStream>,
    last: Option<StreamSummary>,
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

impl TimelineEvent {
    fn new(at: String, offset_ms: u64, kind: TimelineEventKind) -> Self {
        Self {
            at,
            offset_ms,
            kind,
            route_id: None,
            route_name: None,
            delay_ms: None,
            seconds: None,
            detail: None,
        }
    }

    fn with_route(mut self, id: String, name: String) -> Self {
        self.route_id = Some(id);
        self.route_name = Some(name);
        self
    }

    fn with_delay(mut self, delay_ms: Option<u64>) -> Self {
        self.delay_ms = delay_ms;
        self
    }

    fn with_seconds(mut self, seconds: u64) -> Self {
        self.seconds = Some(seconds);
        self
    }

    fn with_detail(mut self, detail: Option<String>) -> Self {
        self.detail = detail.map(|text| truncate_chars(&text, MAX_DETAIL_CHARS));
        self
    }
}

fn clamp_timeline(timeline: &mut Vec<TimelineEvent>) {
    while timeline.len() > MAX_TIMELINE_EVENTS {
        if timeline.len() > 2 {
            timeline.remove(1);
        } else {
            timeline.pop();
        }
    }
}

pub fn serialize_bounded(summary: &StreamSummary) -> Result<Vec<u8>, String> {
    let mut disk = summary.clone();
    disk.active = false;
    clamp_timeline(&mut disk.timeline);
    let mut bytes = serde_json::to_vec(&disk).map_err(|error| error.to_string())?;
    if bytes.len() <= MAX_SUMMARY_BYTES {
        return Ok(bytes);
    }

    // First shrink detail strings progressively before dropping events.
    for limit in [64usize, 0usize] {
        for event in &mut disk.timeline {
            if limit == 0 {
                event.detail = None;
            } else if let Some(detail) = event.detail.as_mut() {
                *detail = truncate_chars(detail, limit);
            }
        }
        bytes = serde_json::to_vec(&disk).map_err(|error| error.to_string())?;
        if bytes.len() <= MAX_SUMMARY_BYTES {
            return Ok(bytes);
        }
    }

    // Next shorten route_name on timeline events if still oversized.
    for event in &mut disk.timeline {
        event.route_name = event
            .route_name
            .as_deref()
            .map(|name| truncate_chars(name, 24));
    }
    bytes = serde_json::to_vec(&disk).map_err(|error| error.to_string())?;
    if bytes.len() <= MAX_SUMMARY_BYTES {
        return Ok(bytes);
    }

    // Finally drop middle timeline events while preserving Started (index 0) and Ended (last).
    while disk.timeline.len() > 2 && bytes.len() > MAX_SUMMARY_BYTES {
        disk.timeline.remove(1);
        bytes = serde_json::to_vec(&disk).map_err(|error| error.to_string())?;
    }

    if bytes.len() <= MAX_SUMMARY_BYTES {
        Ok(bytes)
    } else {
        Err(format!(
            "Stream summary exceeds {MAX_SUMMARY_BYTES} byte limit ({} bytes)",
            bytes.len()
        ))
    }
}

fn finalize_active(mut active: ActiveStream, now: Instant, at: String) -> StreamSummary {
    for route in active.routes.values_mut() {
        if route.current_generation.is_some() {
            route.close_generation(now);
        }
    }
    let offset = active.offset_ms(now);
    active.push_event(
        TimelineEvent::new(at.clone(), offset, TimelineEventKind::Ended),
        true,
    );
    active.to_summary(now, at, false)
}

pub struct StreamTracker {
    path: Option<PathBuf>,
    state: Mutex<TrackerState>,
}

impl StreamTracker {
    pub fn in_memory() -> Self {
        Self {
            path: None,
            state: Mutex::new(TrackerState::default()),
        }
    }

    pub fn load(path: PathBuf) -> (Self, Option<String>) {
        let meta = match fs::metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (
                    Self {
                        path: Some(path),
                        state: Mutex::new(TrackerState::default()),
                    },
                    None,
                );
            }
            Err(error) => {
                return (
                    Self {
                        path: Some(path),
                        state: Mutex::new(TrackerState::default()),
                    },
                    Some(format!(
                        "Last stream summary could not be inspected ({error}); starting empty"
                    )),
                );
            }
        };
        if meta.len() > MAX_SUMMARY_BYTES as u64 {
            return (
                Self {
                    path: Some(path),
                    state: Mutex::new(TrackerState::default()),
                },
                Some(format!(
                    "Last stream summary exceeded {MAX_SUMMARY_BYTES} bytes and was ignored"
                )),
            );
        }
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                return (
                    Self {
                        path: Some(path),
                        state: Mutex::new(TrackerState::default()),
                    },
                    Some(format!(
                        "Last stream summary could not be read ({error}); starting empty"
                    )),
                );
            }
        };
        if bytes.len() > MAX_SUMMARY_BYTES {
            return (
                Self {
                    path: Some(path),
                    state: Mutex::new(TrackerState::default()),
                },
                Some(format!(
                    "Last stream summary exceeded {MAX_SUMMARY_BYTES} bytes and was ignored"
                )),
            );
        }
        match serde_json::from_slice::<StreamSummary>(&bytes) {
            Ok(mut summary) => {
                if summary.schema_version != SUMMARY_SCHEMA_VERSION {
                    return (
                        Self {
                            path: Some(path),
                            state: Mutex::new(TrackerState::default()),
                        },
                        Some(format!(
                            "Last stream summary has unsupported schema version {}; starting empty",
                            summary.schema_version
                        )),
                    );
                }
                summary.active = false;
                clamp_timeline(&mut summary.timeline);
                (
                    Self {
                        path: Some(path),
                        state: Mutex::new(TrackerState {
                            active: None,
                            last: Some(summary),
                        }),
                    },
                    None,
                )
            }
            Err(error) => (
                Self {
                    path: Some(path),
                    state: Mutex::new(TrackerState::default()),
                },
                Some(format!(
                    "Last stream summary was invalid JSON ({error}); starting empty"
                )),
            ),
        }
    }

    pub fn observe_status(&self, status: &Status) -> Option<StreamSummary> {
        let now = Instant::now();
        let at = utc_now_iso();
        let connected_count = status
            .routes
            .iter()
            .filter(|route| route.is_connected)
            .count();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);

        if state.active.is_none() {
            if connected_count == 0 {
                return None;
            }
            let initial_delay = status.desired_delay_ms;
            let mut active = ActiveStream {
                started_at: at.clone(),
                started_instant: now,
                peak_delay_ms: status.effective_delay_ms.max(initial_delay),
                dump_count: 0,
                panic_count: 0,
                incident_count: 0,
                last_desired_delay_ms: initial_delay,
                last_delay_command: None,
                routes: BTreeMap::new(),
                timeline: Vec::new(),
            };
            active.push_event(
                TimelineEvent::new(at.clone(), 0, TimelineEventKind::Started)
                    .with_delay((initial_delay > 0).then_some(initial_delay)),
                false,
            );
            update_routes(&mut active, status, now, &at);
            state.active = Some(active);
            return None;
        }

        let active = state.active.as_mut()?;

        let mut peak = status.effective_delay_ms.max(status.desired_delay_ms);
        for route in status.routes.iter().filter(|route| route.is_connected) {
            peak = peak.max(route.effective_delay_ms.max(route.desired_delay_ms));
        }
        active.peak_delay_ms = active.peak_delay_ms.max(peak);

        if status.desired_delay_ms != active.last_desired_delay_ms {
            let new_delay = status.desired_delay_ms;
            let kind = if new_delay == 0 {
                TimelineEventKind::GoLive
            } else {
                TimelineEventKind::DelayChanged
            };
            let duplicated =
                active
                    .last_delay_command
                    .as_ref()
                    .is_some_and(|(cmd_kind, cmd_delay, cmd_at)| {
                        *cmd_kind == kind
                            && *cmd_delay == new_delay
                            && now.saturating_duration_since(*cmd_at) < DELAY_COMMAND_DEDUP_WINDOW
                    });
            active.last_delay_command = None;
            active.last_desired_delay_ms = new_delay;
            if !duplicated {
                let offset = active.offset_ms(now);
                active.push_event(
                    TimelineEvent::new(at.clone(), offset, kind)
                        .with_delay((new_delay > 0).then_some(new_delay)),
                    false,
                );
            }
        }

        update_routes(active, status, now, &at);

        if connected_count == 0 {
            let finished = state.active.take()?;
            let completed = finalize_active(finished, now, at);
            state.last = Some(completed.clone());
            return Some(completed);
        }

        None
    }

    pub fn on_command(&self, action: &Action) {
        let now = Instant::now();
        let at = utc_now_iso();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(active) = state.active.as_mut() else {
            return;
        };
        let offset = active.offset_ms(now);
        match action {
            Action::SetDelay { delay_ms } | Action::PrepareDelay { delay_ms } => {
                let kind = if *delay_ms == 0 {
                    TimelineEventKind::GoLive
                } else {
                    TimelineEventKind::DelayChanged
                };
                active.last_desired_delay_ms = *delay_ms;
                active.last_delay_command = Some((kind, *delay_ms, now));
                active.peak_delay_ms = active.peak_delay_ms.max(*delay_ms);
                active.push_event(
                    TimelineEvent::new(at, offset, kind)
                        .with_delay((*delay_ms > 0).then_some(*delay_ms)),
                    false,
                );
            }
            Action::GoLive => {
                active.last_desired_delay_ms = 0;
                active.last_delay_command = Some((TimelineEventKind::GoLive, 0, now));
                active.push_event(
                    TimelineEvent::new(at, offset, TimelineEventKind::GoLive),
                    false,
                );
            }
            Action::ToggleDelay { delay_ms } => {
                let (kind, next_delay) = if active.last_desired_delay_ms > 0 || *delay_ms == 0 {
                    (TimelineEventKind::GoLive, 0)
                } else {
                    (TimelineEventKind::DelayChanged, *delay_ms)
                };
                active.last_desired_delay_ms = next_delay;
                active.last_delay_command = Some((kind, next_delay, now));
                active.peak_delay_ms = active.peak_delay_ms.max(next_delay);
                active.push_event(
                    TimelineEvent::new(at, offset, kind)
                        .with_delay((next_delay > 0).then_some(next_delay)),
                    false,
                );
            }
            Action::Dump { seconds } => {
                active.dump_count = active.dump_count.saturating_add(1);
                active.push_event(
                    TimelineEvent::new(at, offset, TimelineEventKind::Dump).with_seconds(*seconds),
                    false,
                );
            }
            Action::Panic => {
                active.panic_count = active.panic_count.saturating_add(1);
                active.last_desired_delay_ms = 0;
                active.last_delay_command = Some((TimelineEventKind::GoLive, 0, now));
                active.push_event(
                    TimelineEvent::new(at, offset, TimelineEventKind::Panic),
                    false,
                );
            }
            Action::SetMode { .. } | Action::ToggleOverlay | Action::CancelDrain => {}
        }
    }

    pub fn finalize_if_active(&self) -> Option<StreamSummary> {
        let now = Instant::now();
        let at = utc_now_iso();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let active = state.active.take()?;
        let completed = finalize_active(active, now, at);
        state.last = Some(completed.clone());
        Some(completed)
    }

    pub fn save_summary(&self, summary: &StreamSummary) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let bytes = serialize_bounded(summary)?;
        open_delay_core::write_atomic(path, &bytes).map_err(|error| error.to_string())
    }

    pub fn clear_and_remove(&self) -> Result<(), String> {
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.active = None;
            state.last = None;
        }
        if let Some(path) = &self.path {
            if let Err(error) = fs::remove_file(path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    return Err(error.to_string());
                }
            }
        }
        Ok(())
    }

    pub fn snapshot(&self) -> SummarySnapshot {
        let now = Instant::now();
        let at = utc_now_iso();
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        SummarySnapshot {
            active: state
                .active
                .as_ref()
                .map(|active| active.to_summary(now, at, true)),
            last: state.last.clone(),
        }
    }
}

fn update_routes(active: &mut ActiveStream, status: &Status, now: Instant, at: &str) {
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut pending_events: Vec<TimelineEvent> = Vec::new();
    let mut new_incidents: u32 = 0;
    let offset = active.offset_ms(now);

    for route in &status.routes {
        seen_ids.insert(route.id.clone());
        if route.is_connected {
            let entry = active.routes.entry(route.id.clone()).or_insert_with(|| {
                ActiveRoute::new(route.id.clone(), route.name.clone(), route.platform.clone())
            });
            entry.name.clone_from(&route.name);
            entry.platform.clone_from(&route.platform);
            entry.peak_delay_ms = entry
                .peak_delay_ms
                .max(route.effective_delay_ms.max(route.desired_delay_ms));
            let now_degraded = route.buffer.degraded;
            let now_recovering = route.recovery == "retrying";

            match entry.current_generation {
                None => {
                    entry.current_generation = Some(route.generation);
                    entry.connected_since = Some(now);
                    entry.last_gen_bytes_received = route.bytes_received;
                    entry.last_gen_bytes_sent = route.bytes_sent;
                    entry.was_degraded = false;
                    entry.was_recovering = false;
                    entry.last_error = route.error.clone();
                }
                Some(prev_gen) if prev_gen != route.generation => {
                    let prev_error = entry.last_error.take();
                    if prev_error.is_some() {
                        entry.ended_with_error = true;
                        if !entry.was_degraded && !entry.was_recovering {
                            entry.incidents = entry.incidents.saturating_add(1);
                            new_incidents = new_incidents.saturating_add(1);
                        }
                    }
                    entry.close_generation(now);
                    pending_events.push(
                        TimelineEvent::new(at.to_owned(), offset, TimelineEventKind::Disconnect)
                            .with_route(entry.id.clone(), entry.name.clone())
                            .with_detail(prev_error),
                    );
                    entry.current_generation = Some(route.generation);
                    entry.connected_since = Some(now);
                    entry.last_gen_bytes_received = route.bytes_received;
                    entry.last_gen_bytes_sent = route.bytes_sent;
                    entry.was_degraded = false;
                    entry.was_recovering = false;
                    entry.last_error = route.error.clone();
                }
                Some(_) => {
                    entry.last_gen_bytes_received =
                        entry.last_gen_bytes_received.max(route.bytes_received);
                    entry.last_gen_bytes_sent = entry.last_gen_bytes_sent.max(route.bytes_sent);
                    entry.last_error = route.error.clone();
                }
            }

            if !entry.was_degraded && now_degraded {
                entry.incidents = entry.incidents.saturating_add(1);
                new_incidents = new_incidents.saturating_add(1);
                pending_events.push(
                    TimelineEvent::new(at.to_owned(), offset, TimelineEventKind::Degraded)
                        .with_route(entry.id.clone(), entry.name.clone())
                        .with_detail(
                            route
                                .buffer
                                .capacity_reason
                                .clone()
                                .or_else(|| route.error.clone()),
                        ),
                );
            }
            if !entry.was_recovering && now_recovering {
                entry.incidents = entry.incidents.saturating_add(1);
                new_incidents = new_incidents.saturating_add(1);
                pending_events.push(
                    TimelineEvent::new(at.to_owned(), offset, TimelineEventKind::Recovering)
                        .with_route(entry.id.clone(), entry.name.clone())
                        .with_detail(
                            route
                                .recovery_reason
                                .clone()
                                .or_else(|| route.error.clone()),
                        ),
                );
            }
            if (entry.was_degraded || entry.was_recovering) && !now_degraded && !now_recovering {
                pending_events.push(
                    TimelineEvent::new(at.to_owned(), offset, TimelineEventKind::Recovered)
                        .with_route(entry.id.clone(), entry.name.clone()),
                );
            }
            entry.was_degraded = now_degraded;
            entry.was_recovering = now_recovering;
        } else if let Some(entry) = active.routes.get_mut(&route.id) {
            if entry.current_generation.is_some() {
                let error = route.error.clone().or_else(|| entry.last_error.clone());
                if error.is_some() {
                    entry.ended_with_error = true;
                    if !entry.was_degraded && !entry.was_recovering {
                        entry.incidents = entry.incidents.saturating_add(1);
                        new_incidents = new_incidents.saturating_add(1);
                    }
                }
                entry.close_generation(now);
                entry.was_degraded = false;
                entry.was_recovering = false;
                entry.last_error = None;
                pending_events.push(
                    TimelineEvent::new(at.to_owned(), offset, TimelineEventKind::Disconnect)
                        .with_route(entry.id.clone(), entry.name.clone())
                        .with_detail(error),
                );
            }
        }
    }

    // Handle routes removed from config while connected.
    for entry in active.routes.values_mut() {
        if !seen_ids.contains(&entry.id) && entry.current_generation.is_some() {
            let error = entry.last_error.take();
            if error.is_some() {
                entry.ended_with_error = true;
                if !entry.was_degraded && !entry.was_recovering {
                    entry.incidents = entry.incidents.saturating_add(1);
                    new_incidents = new_incidents.saturating_add(1);
                }
            }
            entry.close_generation(now);
            entry.was_degraded = false;
            entry.was_recovering = false;
            pending_events.push(
                TimelineEvent::new(at.to_owned(), offset, TimelineEventKind::Disconnect)
                    .with_route(entry.id.clone(), entry.name.clone())
                    .with_detail(error),
            );
        }
    }

    active.incident_count = active.incident_count.saturating_add(new_incidents);
    for event in pending_events {
        active.push_event(event, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use open_delay_core::{Config, Controller, MediaProgress};

    #[test]
    fn full_lifecycle_persists_and_reloads_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("last-stream.json");
        let (tracker, warning) = StreamTracker::load(path.clone());
        assert!(warning.is_none());

        let mut config = Config::initial();
        config.routes[0].enabled = true;
        config.routes[0].upstream_url = "rtmps://ingest.example.com/app".into();
        let mut controller = Controller::new(config).unwrap();

        let generation = controller.connect("twitch").unwrap();
        controller
            .progress(
                "twitch",
                generation,
                MediaProgress {
                    latest_source_ms: 20_000,
                    oldest_source_ms: 0,
                    bytes_received: 1_000,
                    bytes_sent: 900,
                    stored_bytes: 100,
                },
            )
            .unwrap();
        assert!(tracker.observe_status(&controller.snapshot()).is_none());
        assert!(tracker.snapshot().active.is_some());

        let delay = Action::SetDelay { delay_ms: 15_000 };
        let delay_res = controller.execute(open_delay_core::Command {
            id: "c1".into(),
            route_ids: None,
            action: delay.clone(),
        });
        assert!(delay_res.success);
        for action in controller.drain_actions() {
            controller
                .applied(&action.route_id, action.generation, action.revision, 5_000)
                .unwrap();
        }
        tracker.on_command(&delay);
        assert!(tracker.observe_status(&controller.snapshot()).is_none());

        let dump = Action::Dump { seconds: 5 };
        let dump_res = controller.execute(open_delay_core::Command {
            id: "c2".into(),
            route_ids: None,
            action: dump.clone(),
        });
        assert!(dump_res.success);
        tracker.on_command(&dump);
        assert!(tracker.observe_status(&controller.snapshot()).is_none());

        let panic = Action::Panic;
        let panic_res = controller.execute(open_delay_core::Command {
            id: "c3".into(),
            route_ids: None,
            action: panic.clone(),
        });
        assert!(panic_res.success);
        tracker.on_command(&panic);
        assert!(tracker.observe_status(&controller.snapshot()).is_none());

        controller
            .set_error("twitch", generation, Some("network reset".into()), true)
            .unwrap();
        assert!(tracker.observe_status(&controller.snapshot()).is_none());

        controller
            .set_error("twitch", generation, None, false)
            .unwrap();
        assert!(tracker.observe_status(&controller.snapshot()).is_none());

        controller
            .disconnect_with_error("twitch", generation, "upstream closed".into())
            .unwrap();
        let completed = tracker
            .observe_status(&controller.snapshot())
            .expect("stream should finalize when last route disconnects");
        assert!(!completed.active);
        assert_eq!(completed.schema_version, SUMMARY_SCHEMA_VERSION);
        assert_eq!(completed.dump_count, 1);
        assert_eq!(completed.panic_count, 1);
        assert_eq!(completed.incident_count, 2);
        assert_eq!(completed.peak_delay_ms, 15_000);
        assert_eq!(completed.routes.len(), 1);
        assert_eq!(completed.routes[0].bytes_received, 1_000);
        assert_eq!(completed.routes[0].bytes_sent, 900);
        assert!(completed.routes[0].ended_with_error);
        assert_eq!(
            completed.timeline.first().unwrap().kind,
            TimelineEventKind::Started
        );
        assert_eq!(
            completed.timeline.last().unwrap().kind,
            TimelineEventKind::Ended
        );
        assert_eq!(
            completed
                .timeline
                .iter()
                .filter(|event| event.kind == TimelineEventKind::DelayChanged)
                .count(),
            1,
            "on_command should deduplicate immediate observe_status delay transition"
        );

        tracker.save_summary(&completed).unwrap();
        let (reloaded, warning) = StreamTracker::load(path);
        assert!(warning.is_none());
        let snap = reloaded.snapshot();
        assert!(snap.active.is_none());
        assert_eq!(snap.last.unwrap(), completed);
    }

    #[test]
    fn tracks_multiple_routes_and_reconnection_generations() {
        let tracker = StreamTracker::in_memory();
        let mut config = Config::initial();
        for route in &mut config.routes {
            if matches!(route.id.as_str(), "twitch" | "youtube") {
                route.enabled = true;
                route.upstream_url = "rtmps://ingest.example.com/app".into();
            }
        }
        let mut controller = Controller::new(config).unwrap();
        let twitch_g1 = controller.connect("twitch").unwrap();
        let yt_g1 = controller.connect("youtube").unwrap();
        controller
            .progress(
                "twitch",
                twitch_g1,
                MediaProgress {
                    latest_source_ms: 1_000,
                    oldest_source_ms: 0,
                    bytes_received: 500,
                    bytes_sent: 400,
                    stored_bytes: 0,
                },
            )
            .unwrap();
        controller
            .progress(
                "youtube",
                yt_g1,
                MediaProgress {
                    latest_source_ms: 1_000,
                    oldest_source_ms: 0,
                    bytes_received: 700,
                    bytes_sent: 650,
                    stored_bytes: 0,
                },
            )
            .unwrap();
        assert!(tracker.observe_status(&controller.snapshot()).is_none());

        controller.disconnect("twitch", twitch_g1).unwrap();
        assert!(tracker.observe_status(&controller.snapshot()).is_none());

        let twitch_g2 = controller.connect("twitch").unwrap();
        controller
            .progress(
                "twitch",
                twitch_g2,
                MediaProgress {
                    latest_source_ms: 2_000,
                    oldest_source_ms: 0,
                    bytes_received: 300,
                    bytes_sent: 250,
                    stored_bytes: 0,
                },
            )
            .unwrap();
        assert!(tracker.observe_status(&controller.snapshot()).is_none());

        controller.disconnect("twitch", twitch_g2).unwrap();
        controller.disconnect("youtube", yt_g1).unwrap();
        let completed = tracker.observe_status(&controller.snapshot()).unwrap();
        assert_eq!(completed.routes.len(), 2);
        let twitch = completed.routes.iter().find(|r| r.id == "twitch").unwrap();
        assert_eq!(twitch.bytes_received, 800);
        assert_eq!(twitch.bytes_sent, 650);
        let youtube = completed.routes.iter().find(|r| r.id == "youtube").unwrap();
        assert_eq!(youtube.bytes_received, 700);
        assert_eq!(youtube.bytes_sent, 650);
    }

    #[test]
    fn enforces_timeline_event_cap_and_64kib_size_cap() {
        let tracker = StreamTracker::in_memory();
        let mut config = Config::initial();
        config.routes[0].enabled = true;
        config.routes[0].upstream_url = "rtmps://ingest.example.com/app".into();
        let mut controller = Controller::new(config).unwrap();
        let generation = controller.connect("twitch").unwrap();
        assert!(tracker.observe_status(&controller.snapshot()).is_none());

        for seconds in 1..=200 {
            tracker.on_command(&Action::Dump { seconds });
        }
        controller.disconnect("twitch", generation).unwrap();
        let completed = tracker.observe_status(&controller.snapshot()).unwrap();
        assert_eq!(completed.dump_count, 200);
        assert_eq!(completed.timeline.len(), MAX_TIMELINE_EVENTS);
        assert_eq!(completed.timeline[0].kind, TimelineEventKind::Started);
        assert_eq!(
            completed.timeline.last().unwrap().kind,
            TimelineEventKind::Ended
        );

        let mut oversized = completed.clone();
        for event in &mut oversized.timeline {
            event.detail = Some("x".repeat(2048));
        }
        let encoded = serialize_bounded(&oversized).unwrap();
        assert!(encoded.len() <= MAX_SUMMARY_BYTES);
        let decoded: StreamSummary = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(
            decoded.timeline.first().unwrap().kind,
            TimelineEventKind::Started
        );
        assert_eq!(
            decoded.timeline.last().unwrap().kind,
            TimelineEventKind::Ended
        );
    }

    #[test]
    fn load_recovers_from_corrupt_or_oversized_file() {
        let dir = tempfile::tempdir().unwrap();
        let corrupt = dir.path().join("corrupt.json");
        fs::write(&corrupt, b"{ bad json").unwrap();
        let (tracker, warning) = StreamTracker::load(corrupt);
        assert!(warning.is_some());
        assert!(tracker.snapshot().last.is_none());

        let oversized = dir.path().join("oversized.json");
        fs::write(&oversized, vec![b' '; MAX_SUMMARY_BYTES + 1]).unwrap();
        let (tracker, warning) = StreamTracker::load(oversized);
        assert!(warning.is_some());
        assert!(tracker.snapshot().last.is_none());
    }
}
