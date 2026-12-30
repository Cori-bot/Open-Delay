use crate::{Config, CoreError, Mode, Preferences, Route, MAX_DELAY_MS, MAX_HISTORY_ENTRIES};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    time::Instant,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Command {
    pub id: String,
    #[serde(default)]
    pub route_ids: Option<Vec<String>>,
    #[serde(flatten)]
    pub action: Action,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    SetDelay {
        delay_ms: u64,
    },
    PrepareDelay {
        delay_ms: u64,
    },
    GoLive,
    SetMode {
        mode: Mode,
    },
    ToggleDelay {
        #[serde(default = "default_delay")]
        delay_ms: u64,
    },
    ToggleOverlay,
    /// Skip `seconds` forward in the delayed output; that content is
    /// never sent. Refused when it would reach the live edge.
    Dump {
        seconds: u64,
    },
    /// Immediate live return that sends no delayed packet while it
    /// waits for the live keyframe (the output freezes instead).
    Panic,
    /// Stop the delayed output after a confirmed publisher stop.
    CancelDrain,
}
fn default_delay() -> u64 {
    15_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandResult {
    pub success: bool,
    pub reason: Option<String>,
    pub message: String,
    pub status: Status,
    pub results: Vec<RouteResult>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteResult {
    pub route_id: String,
    pub success: bool,
    pub reason: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BufferStatus {
    pub fill_ms: u64,
    pub target_ms: u64,
    pub ready: bool,
    pub degraded: bool,
    pub capacity_reason: Option<String>,
    pub size_bytes: u64,
}
/// How urgently a stream diagnostic should be acted on (contract K5).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum WarningSeverity {
    /// Compatible, worth knowing.
    Info,
    /// The platform may degrade the stream or ignore the setting.
    Warning,
    /// The platform is expected to refuse or break the stream.
    Error,
}

/// One live diagnostic of the encoder settings measured on a route's
/// incoming stream (contract K5). `code` and `params` are stable and
/// translated by clients; `detail` is an English summary.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RouteWarning {
    pub code: String,
    pub severity: WarningSeverity,
    pub detail: String,
    #[serde(default)]
    pub params: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteStatus {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub enabled: bool,
    pub include_in_group: bool,
    pub is_connected: bool,
    pub generation: u64,
    pub revision: u64,
    pub transport_state: String,
    pub effective_mode: String,
    pub desired_delay_ms: u64,
    pub effective_delay_ms: u64,
    /// Measured source-to-output lag, including ordinary live transport latency.
    pub actual_latency_ms: u64,
    pub buffer: BufferStatus,
    pub bytes_received: u64,
    pub bytes_sent: u64,
    pub recovery: String,
    pub error: Option<String>,
    /// `"transport"` or `"capacity"` when `error` is set.
    pub error_kind: Option<String>,
    /// Why the route is recovering: `"publisher_reconnect"` while a delay is
    /// rebuilt after the source reconnected, `"upstream_retry"` while the
    /// destination is being retried.
    pub recovery_reason: Option<String>,
    /// True while a delay intent kept across a publisher reconnect is being
    /// rebuilt (the route is never reported live/protected meanwhile).
    pub resume_build: bool,
    /// True while the retained tail is being played after OBS stopped.
    #[serde(default)]
    pub draining: bool,
    /// Estimated time until the retained tail reaches the end.
    #[serde(default)]
    pub drain_remaining_ms: u64,
    /// The upstream URL is plain `rtmp://` (stream key sent in clear text).
    pub cleartext_transport: bool,
    /// OBS bandwidth test mode observed on the publisher connect application.
    #[serde(default)]
    pub bandwidth_test: bool,
    /// Aggregated per-route state: `"recovering"` when retrying, otherwise
    /// `effective_mode`.
    pub state: String,
    /// Live encoder diagnostics of the connected session (contract K5);
    /// always empty for a disconnected route. Independent of the delay state.
    #[serde(default)]
    pub warnings: Vec<RouteWarning>,
    #[serde(default)]
    pub mirrors: Vec<MirrorStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MirrorStatus {
    pub id: String,
    pub state: String,
    pub key_set: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub sequence: u64,
    pub mode: Mode,
    pub overlay_hidden: bool,
    pub buffer_ms: u64,
    pub is_connected: bool,
    pub effective_mode: String,
    pub desired_delay_ms: u64,
    pub effective_delay_ms: u64,
    pub transition_in_progress: bool,
    pub routes: Vec<RouteStatus>,
    pub preferences: Preferences,
    /// Most severe `RouteStatus::state` among selected routes (`"idle"` if none).
    pub worst_route_state: String,
    /// Number of selected routes per `RouteStatus::state`.
    pub route_state_counts: BTreeMap<String, usize>,
    /// History duration the engine must retain (see `Controller::retention_ms`).
    pub retention_ms: u64,
}

/// Delay kept across a publisher reconnect (contract K1).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResumeIntent {
    pub target_ms: u64,
    pub mode: Mode,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MediaProgress {
    pub latest_source_ms: u64,
    pub oldest_source_ms: u64,
    pub bytes_received: u64,
    pub bytes_sent: u64,
    pub stored_bytes: u64,
}
#[derive(Debug, Clone)]
pub struct TimelineAction {
    pub route_id: String,
    pub generation: u64,
    pub revision: u64,
    pub kind: TimelineActionKind,
}
#[derive(Debug, Clone)]
pub enum TimelineActionKind {
    Seek {
        target_source_ms: u64,
        requested_delay_ms: u64,
    },
    Live,
    /// K6 `panic`: like `Live`, but no delayed packet is sent while the live
    /// keyframe is awaited.
    Panic,
    /// K6 `dump`: resume on the first keyframe at or after the current
    /// output position + `skip_ms`; nothing in between is sent. `delay_ms`
    /// is the effective delay when the dump was accepted.
    Dump {
        skip_ms: u64,
        delay_ms: u64,
    },
    Stop,
    Drain {
        final_source_ms: u64,
        timeout_ms: u64,
    },
    CancelDrain,
}

#[derive(Debug, Clone, Default)]
struct Runtime {
    generation: u64,
    revision: u64,
    connected: bool,
    bandwidth_test: bool,
    recovering: bool,
    progress: MediaProgress,
    has_media: bool,
    desired: u64,
    effective: u64,
    actual_latency: u64,
    pending: Option<Pending>,
    seeking: bool,
    /// Upstream/transport failure, cleared by `set_error(None, ..)`.
    transport_error: Option<String>,
    /// Delay capacity failure, cleared only when the delay state is reset.
    delay_error: Option<String>,
    degraded: bool,
    capacity_reason: Option<&'static str>,
    stored_entries: u64,
    resume: Option<ResumeIntent>,
    warnings: Vec<RouteWarning>,
    mirror_statuses: BTreeMap<String, MirrorStatus>,
    /// Delay selected before a dump in flight; applied by `applied`.
    dump_target: Option<u64>,
    /// The output was stopped for lack of history (once per delay choice; reset when a delay is chosen or applied, or
    /// when `degraded` is lifted).
    stopped: bool,
    draining: bool,
    drain_deadline: Option<Instant>,
}
#[derive(Debug, Clone)]
struct Pending {
    delay: u64,
    started_source: Option<u64>,
    overlay_wait: bool,
}

#[derive(Clone)]
pub struct Controller {
    config: Config,
    runtime: BTreeMap<String, Runtime>,
    mirror_key_presence: BTreeMap<(String, String), bool>,
    sequence: u64,
    overlay_hidden: bool,
    actions: Vec<TimelineAction>,
    dedup: VecDeque<(Command, CommandResult)>,
    entry_capacity: usize,
}
fn severity(state: &str) -> u8 {
    match state {
        "recovering" => 6,
        "degraded" => 5,
        "building_delay" => 4,
        "transitioning" => 3,
        "delayed" | "instant_delayed" => 2,
        "live" => 1,
        _ => 0,
    }
}
impl Controller {
    /// Updates the cached presence of a mirror key without retaining the key.
    pub fn set_mirror_key_presence(&mut self, route_id: &str, mirror_id: &str, present: bool) {
        let Some(()) = self
            .config
            .routes
            .iter()
            .find(|route| route.id == route_id)
            .and_then(|route| route.mirrors.iter().find(|mirror| mirror.id == mirror_id))
            .map(|_| ())
        else {
            return;
        };
        let key = (route_id.to_owned(), mirror_id.to_owned());
        if self.mirror_key_presence.get(&key).copied().unwrap_or(false) != present {
            self.mirror_key_presence.insert(key, present);
            self.sequence += 1;
        }
    }
    /// Marks every configured mirror key absent after the credential store is cleared.
    pub fn clear_mirror_key_presence(&mut self) {
        if self.mirror_key_presence.values().any(|present| *present) {
            self.mirror_key_presence.clear();
            self.sequence += 1;
        }
    }
    /// Updates one mirror's engine-reported status, ignoring stale sessions.
    pub fn set_mirror_status(&mut self, route_id: &str, generation: u64, status: MirrorStatus) {
        if ![
            "disabled",
            "missing_key",
            "connecting",
            "connected",
            "retrying",
            "error",
        ]
        .contains(&status.state.as_str())
        {
            return;
        }
        let Some(route) = self.config.routes.iter().find(|route| route.id == route_id) else {
            return;
        };
        if !route.mirrors.iter().any(|mirror| mirror.id == status.id) {
            return;
        }
        let Some(runtime) = self.runtime.get_mut(route_id) else {
            return;
        };
        if runtime.generation != generation {
            return;
        }
        if runtime.mirror_statuses.get(&status.id) != Some(&status) {
            runtime.mirror_statuses.insert(status.id.clone(), status);
            self.sequence += 1;
        }
    }
    pub fn new(config: Config) -> Result<Self, CoreError> {
        config.validate()?;
        let runtime = config
            .routes
            .iter()
            .map(|r| (r.id.clone(), Runtime::default()))
            .collect();
        Ok(Self {
            config,
            runtime,
            mirror_key_presence: BTreeMap::new(),
            sequence: 0,
            overlay_hidden: false,
            actions: vec![],
            dedup: VecDeque::new(),
            entry_capacity: MAX_HISTORY_ENTRIES,
        })
    }
    pub fn config(&self) -> &Config {
        &self.config
    }
    /// A copy to try a configuration edit on: configuration and route
    /// state, without the command deduplication history or pending actions.
    pub fn edit_draft(&self) -> Self {
        Self {
            config: self.config.clone(),
            runtime: self.runtime.clone(),
            mirror_key_presence: self.mirror_key_presence.clone(),
            sequence: self.sequence,
            overlay_hidden: self.overlay_hidden,
            actions: Vec::new(),
            dedup: VecDeque::new(),
            entry_capacity: self.entry_capacity,
        }
    }
    pub fn snapshot(&self) -> Status {
        let routes: Vec<_> =
            self.config
                .routes
                .iter()
                .map(|r| {
                    // Every configured route has a runtime entry; a missing
                    // one reads as idle instead of panicking.
                    let idle = Runtime::default();
                    let s = self.runtime.get(&r.id).unwrap_or(&idle);
                    let available = Self::available(s);
                    let target = if s.desired > 0 {
                        s.desired
                    } else {
                        self.config.preferences.buffer_ms
                    };
                    let displayed_fill = s
                        .pending
                        .as_ref()
                        .filter(|pending| pending.overlay_wait)
                        .map(|pending| {
                            pending
                                .started_source
                                .map(|start| s.progress.latest_source_ms.saturating_sub(start))
                                .unwrap_or(0)
                                .min(pending.delay)
                        })
                        .unwrap_or(available);
                    let effective_mode = if s.degraded {
                        "degraded"
                    } else if s.pending.is_some() {
                        "building_delay"
                    } else if s.seeking {
                        "transitioning"
                    } else if s.effective > 0 {
                        if self.config.preferences.mode == Mode::Instant {
                            "instant_delayed"
                        } else {
                            "delayed"
                        }
                    } else {
                        "live"
                    };
                    let resume_build = s.connected && s.resume.is_some() && !s.degraded;
                    RouteStatus {
                        id: r.id.clone(),
                        name: r.name.clone(),
                        platform: r.platform.clone(),
                        enabled: r.enabled,
                        include_in_group: r.include_in_group,
                        is_connected: s.connected,
                        generation: s.generation,
                        revision: s.revision,
                        transport_state: if s.recovering {
                            "recovering"
                        } else if s.connected {
                            "connected"
                        } else if s.transport_error.is_some() {
                            "error"
                        } else {
                            "disconnected"
                        }
                        .into(),
                        effective_mode: effective_mode.into(),
                        desired_delay_ms: s.desired,
                        effective_delay_ms: s.effective,
                        actual_latency_ms: s.actual_latency,
                        buffer: BufferStatus {
                            fill_ms: displayed_fill,
                            target_ms: target,
                            ready: s.has_media && displayed_fill >= target,
                            degraded: s.degraded,
                            capacity_reason: s
                                .degraded
                                .then(|| s.capacity_reason.unwrap_or("byte_budget").into()),
                            size_bytes: s.progress.stored_bytes,
                        },
                        bytes_received: s.progress.bytes_received,
                        bytes_sent: s.progress.bytes_sent,
                        recovery: if s.recovering { "retrying" } else { "idle" }.into(),
                        error: s.transport_error.clone().or_else(|| s.delay_error.clone()),
                        error_kind: if s.transport_error.is_some() {
                            Some("transport".into())
                        } else if s.delay_error.is_some() {
                            Some("capacity".into())
                        } else {
                            None
                        },
                        recovery_reason: if resume_build {
                            Some("publisher_reconnect".into())
                        } else if s.recovering {
                            Some("upstream_retry".into())
                        } else {
                            None
                        },
                        resume_build,
                        draining: s.draining,
                        drain_remaining_ms: s
                            .drain_deadline
                            .map(|deadline| {
                                deadline
                                    .saturating_duration_since(Instant::now())
                                    .as_millis() as u64
                            })
                            .unwrap_or(0),
                        cleartext_transport: r.is_cleartext(),
                        bandwidth_test: s.bandwidth_test,
                        state: if s.recovering {
                            "recovering"
                        } else {
                            effective_mode
                        }
                        .into(),
                        mirrors: r
                            .mirrors
                            .iter()
                            .map(|mirror| {
                                let mut status =
                                    s.mirror_statuses.get(&mirror.id).cloned().unwrap_or_else(
                                        || MirrorStatus {
                                            id: mirror.id.clone(),
                                            state: if !mirror.enabled {
                                                "disabled"
                                            } else {
                                                "missing_key"
                                            }
                                            .into(),
                                            key_set: false,
                                        },
                                    );
                                status.key_set = self
                                    .mirror_key_presence
                                    .get(&(r.id.clone(), mirror.id.clone()))
                                    .copied()
                                    .unwrap_or(false);
                                if !mirror.enabled {
                                    status.state = "disabled".into();
                                } else if !status.key_set && !s.connected {
                                    status.state = "missing_key".into();
                                }
                                status
                            })
                            .collect(),
                        warnings: if s.connected {
                            s.warnings.clone()
                        } else {
                            Vec::new()
                        },
                    }
                })
                .collect();
        let mut selected: Vec<_> = routes
            .iter()
            .filter(|r| r.is_connected && r.include_in_group)
            .collect();
        let mut route_state_counts = BTreeMap::new();
        for r in &selected {
            *route_state_counts.entry(r.state.clone()).or_insert(0) += 1;
        }
        let worst_route_state = selected
            .iter()
            .map(|r| r.state.as_str())
            .max_by_key(|state| severity(state))
            .unwrap_or("idle")
            .to_string();
        // A route retrying its destination outputs nothing: aggregate the
        // healthy routes so one retry does not mask their real state. Only
        // when every selected route is retrying is the group "recovering".
        let all_recovering =
            !selected.is_empty() && selected.iter().all(|r| r.recovery == "retrying");
        selected.retain(|r| all_recovering || r.recovery != "retrying");
        let transition = selected.iter().any(|r| {
            matches!(
                r.effective_mode.as_str(),
                "building_delay" | "transitioning"
            )
        });
        let effective = selected
            .iter()
            .map(|r| r.effective_delay_ms)
            .min()
            .unwrap_or(0);
        let desired = selected
            .iter()
            .map(|r| r.desired_delay_ms)
            .max()
            .unwrap_or(0);
        let mode = if all_recovering {
            "recovering"
        } else if selected.iter().any(|r| r.buffer.degraded) {
            "degraded"
        } else if transition {
            "building_delay"
        } else if effective > 0 {
            if self.config.preferences.mode == Mode::Instant {
                "instant_delayed"
            } else {
                "delayed"
            }
        } else {
            "live"
        };
        Status {
            sequence: self.sequence,
            mode: self.config.preferences.mode,
            overlay_hidden: self.overlay_hidden,
            buffer_ms: self.config.preferences.buffer_ms,
            is_connected: routes.iter().any(|r| r.is_connected),
            effective_mode: mode.into(),
            desired_delay_ms: desired,
            effective_delay_ms: effective,
            transition_in_progress: transition,
            routes,
            // Statuses reach SSE, command responses and diagnostics; the
            // LAN secret stays in the configuration (it serializes only when set).
            preferences: Preferences {
                lan_secret: String::new(),
                ..self.config.preferences.clone()
            },
            worst_route_state,
            route_state_counts,
            retention_ms: self.retention_ms(),
        }
    }
    /// Delay to rebuild for `id` after a publisher reconnect (contract K1).
    /// `Some` from the disconnect of a route that had a delay selected until
    /// the rebuilt delay is applied or abandoned (go-live, mode change,
    /// route disabled). A failed rebuild keeps the intent for the next session.
    pub fn resume_intent(&self, id: &str) -> Option<ResumeIntent> {
        self.runtime.get(id).and_then(|s| s.resume)
    }
    /// History the engine must keep for `id`: the user preference or any
    /// larger delay currently selected, applied, being built or resumed. The
    /// preference itself is never changed by delay commands.
    pub fn route_retention_ms(&self, id: &str) -> u64 {
        let base = self.config.preferences.buffer_ms;
        self.runtime.get(id).map_or(base, |s| {
            base.max(s.desired)
                .max(s.effective)
                .max(s.pending.as_ref().map_or(0, |p| p.delay))
                .max(s.resume.map_or(0, |r| r.target_ms))
        })
    }
    /// Largest `route_retention_ms` over all routes.
    pub fn retention_ms(&self) -> u64 {
        self.runtime
            .keys()
            .map(|id| self.route_retention_ms(id))
            .max()
            .unwrap_or(self.config.preferences.buffer_ms)
    }
    /// Packet capacity of the shared history used to admit delays.
    pub fn entry_capacity(&self) -> usize {
        self.entry_capacity
    }
    /// Align admission with the real history bound (`History::entry_capacity`).
    pub fn set_entry_capacity(&mut self, capacity: usize) {
        self.entry_capacity = capacity.max(1);
    }
    /// Generate, store and return a new LAN secret (contract K3).
    pub fn regenerate_lan_secret(&mut self) -> String {
        let secret = self.config.preferences.regenerate_lan_secret();
        self.sequence += 1;
        secret
    }
    fn intent_of(s: &Runtime, mode: Mode) -> Option<ResumeIntent> {
        if let Some(intent) = s.resume {
            return Some(intent);
        }
        (s.connected && s.desired > 0).then_some(ResumeIntent {
            target_ms: s.desired,
            mode,
        })
    }
    pub fn connect(&mut self, id: &str) -> Result<u64, CoreError> {
        let route = self
            .config
            .routes
            .iter()
            .find(|r| r.id == id)
            .ok_or(CoreError::UnknownRoute)?;
        if !route.enabled {
            return Err(CoreError::Invalid("Route is disabled".into()));
        }
        let mode = self.config.preferences.mode;
        let s = self.runtime.get_mut(id).ok_or(CoreError::UnknownRoute)?;
        let generation = s
            .generation
            .checked_add(1)
            .ok_or_else(|| CoreError::Invalid("Session counter exhausted".into()))?;
        let resume = Self::intent_of(s, mode).or(s.resume);
        *s = Runtime {
            generation,
            connected: true,
            ..Default::default()
        };
        if let Some(intent) = resume {
            // Rebuild the delay the previous session had selected. The new
            // session starts in building_delay (never live/protected) and the
            // usual admission/activation path emits the Seek once history for
            // the target exists.
            s.resume = Some(intent);
            s.desired = intent.target_ms;
            s.pending = Some(Pending {
                delay: intent.target_ms,
                started_source: None,
                overlay_wait: intent.mode == Mode::Overlay,
            });
        }
        self.actions.retain(|a| a.route_id != id);
        self.sequence += 1;
        Ok(generation)
    }
    pub fn disconnect(&mut self, id: &str, generation: u64) -> Result<(), CoreError> {
        let mode = self.config.preferences.mode;
        let s = self.session(id, generation)?;
        let revision = s.revision.saturating_add(1);
        let resume = Self::intent_of(s, mode).or(s.resume);
        *s = Runtime {
            generation,
            revision,
            resume,
            ..Default::default()
        };
        self.actions.retain(|a| a.route_id != id);
        self.sequence += 1;
        Ok(())
    }
    /// Enter a bounded drain after an unambiguous publisher stop.
    pub fn begin_drain(
        &mut self,
        id: &str,
        generation: u64,
        final_source_ms: u64,
    ) -> Result<Option<u64>, CoreError> {
        let mode = self.config.preferences.mode;
        let enabled = self.config.preferences.drain_on_stop;
        let s = self.session(id, generation)?;
        if !enabled || s.draining {
            return Ok(None);
        }
        let remaining = s.effective.max(s.actual_latency);
        s.draining = true;
        s.drain_deadline = Some(Instant::now() + std::time::Duration::from_millis(remaining));
        s.resume = Self::intent_of(s, mode).or(s.resume);
        s.revision += 1;
        let revision = s.revision;
        let _ = s;
        self.actions.retain(|a| a.route_id != id);
        self.actions.push(TimelineAction {
            route_id: id.into(),
            generation,
            revision,
            kind: TimelineActionKind::Drain {
                final_source_ms,
                timeout_ms: remaining.saturating_add(15_000),
            },
        });
        self.sequence += 1;
        Ok(Some(remaining.saturating_add(15_000)))
    }
    pub fn set_bandwidth_test(
        &mut self,
        id: &str,
        generation: u64,
        enabled: bool,
    ) -> Result<(), CoreError> {
        let session = self.session(id, generation)?;
        if session.bandwidth_test != enabled {
            session.bandwidth_test = enabled;
            self.sequence += 1;
        }
        Ok(())
    }
    pub fn disconnect_with_error(
        &mut self,
        id: &str,
        generation: u64,
        message: String,
    ) -> Result<(), CoreError> {
        self.disconnect(id, generation)?;
        self.runtime
            .get_mut(id)
            .ok_or(CoreError::UnknownRoute)?
            .transport_error = Some(message);
        Ok(())
    }
    pub fn set_error(
        &mut self,
        id: &str,
        generation: u64,
        message: Option<String>,
        recovering: bool,
    ) -> Result<(), CoreError> {
        // Only transport errors are owned by the caller; a capacity
        // degradation message stays until the delay state is reset.
        let s = self.session(id, generation)?;
        s.transport_error = message;
        s.recovering = recovering;
        self.sequence += 1;
        Ok(())
    }
    /// Replaces the stream diagnostics of the session `generation` (contract
    /// K5). Returns whether they changed: an unchanged list does not bump the
    /// status sequence, so no status event is published for it.
    pub fn set_warnings(
        &mut self,
        id: &str,
        generation: u64,
        warnings: Vec<RouteWarning>,
    ) -> Result<bool, CoreError> {
        let s = self.session(id, generation)?;
        if s.warnings == warnings {
            return Ok(false);
        }
        s.warnings = warnings;
        self.sequence += 1;
        Ok(true)
    }
    pub fn progress(
        &mut self,
        id: &str,
        generation: u64,
        progress: MediaProgress,
    ) -> Result<(), CoreError> {
        self.record_progress(id, generation, progress, None)
    }
    /// Report both media progress and history occupancy for delay admission.
    pub fn progress_with_entries(
        &mut self,
        id: &str,
        generation: u64,
        progress: MediaProgress,
        stored_entries: u64,
    ) -> Result<(), CoreError> {
        self.record_progress(id, generation, progress, Some(stored_entries))
    }
    fn record_progress(
        &mut self,
        id: &str,
        generation: u64,
        progress: MediaProgress,
        stored_entries: Option<u64>,
    ) -> Result<(), CoreError> {
        let s = self.session(id, generation)?;
        if progress.oldest_source_ms > progress.latest_source_ms {
            return Err(CoreError::Invalid("Invalid media bounds".into()));
        }
        if let Some(stored_entries) = stored_entries {
            s.stored_entries = stored_entries;
        }
        s.progress = progress;
        s.has_media = true;
        if let Some(pending) = s.pending.as_mut() {
            if pending.started_source.is_none() {
                pending.started_source = Some(progress.latest_source_ms);
            }
        }
        self.maybe_activate(id)?;
        self.sequence += 1;
        Ok(())
    }
    pub fn applied(
        &mut self,
        id: &str,
        generation: u64,
        revision: u64,
        actual_source_ms: u64,
    ) -> Result<(), CoreError> {
        let latest = self
            .runtime
            .get(id)
            .map_or(0, |s| s.progress.latest_source_ms);
        self.applied_at(id, generation, revision, actual_source_ms, latest)
    }
    /// `applied` measured against the engine's live edge `latest_source_ms`
    /// (the last progress tick may predate the applied keyframe).
    pub fn applied_at(
        &mut self,
        id: &str,
        generation: u64,
        revision: u64,
        actual_source_ms: u64,
        latest_source_ms: u64,
    ) -> Result<(), CoreError> {
        let mode = self.config.preferences.mode;
        let s = self.session(id, generation)?;
        if s.revision != revision || (s.resume.is_some() && !s.seeking) {
            return Err(CoreError::StaleSession);
        }
        s.progress.latest_source_ms = s.progress.latest_source_ms.max(latest_source_ms);
        s.actual_latency = s.progress.latest_source_ms.saturating_sub(actual_source_ms);
        s.effective = s.actual_latency;
        if s.desired == 0 {
            s.effective = 0;
        }
        s.seeking = false;
        s.pending = None;
        if let Some(target) = s.dump_target.take() {
            // After a dump the output stays delayed by what remains. In
            // overlay mode the selected delay is rebuilt behind the overlay
            // (the replayed interval is overlay content, never the cut);
            // instant mode would replay the cut itself, so the reduced delay
            // becomes the selected one.
            if mode == Mode::Overlay && target > s.effective {
                s.desired = target;
                s.pending = Some(Pending {
                    delay: target,
                    started_source: Some(s.progress.latest_source_ms),
                    overlay_wait: true,
                });
            } else {
                s.desired = s.effective;
            }
        }
        // The latest requested timeline is now in effect: any earlier
        // capacity degradation no longer describes the output.
        s.degraded = false;
        s.stopped = false;
        s.delay_error = None;
        s.capacity_reason = None;
        s.resume = None;
        self.sequence += 1;
        Ok(())
    }
    /// Whether a queued transition still matches the connected source and its latest command.
    pub fn transition_is_current(&self, id: &str, generation: u64, revision: u64) -> bool {
        self.runtime.get(id).is_some_and(|s| {
            s.connected && s.generation == generation && s.revision == revision && s.seeking
        })
    }
    pub fn observed_output(
        &mut self,
        id: &str,
        generation: u64,
        actual_source_ms: u64,
    ) -> Result<(), CoreError> {
        let s = self.session(id, generation)?;
        s.actual_latency = s.progress.latest_source_ms.saturating_sub(actual_source_ms);
        // Only `applied` turns a live output into a delayed one; the
        // transport latency of a live output is never an effective delay.
        // Nor does an observation turn an applied delay back into live
        // (a sample taken before the Seek reports the old live edge); later
        // samples refine the delay.
        s.effective = if s.resume.is_some() || s.effective == 0 || (s.desired == 0 && !s.seeking) {
            0
        } else if s.actual_latency == 0 {
            s.effective
        } else {
            s.actual_latency
        };
        self.sequence += 1;
        Ok(())
    }
    pub fn drain_actions(&mut self) -> Vec<TimelineAction> {
        std::mem::take(&mut self.actions)
    }
    pub fn execute(&mut self, command: Command) -> CommandResult {
        if let Some((previous, result)) = self.dedup.iter().find(|(c, _)| c.id == command.id) {
            return if previous == &command {
                result.clone()
            } else {
                self.refusal(
                    "command_id_conflict",
                    "Command id was already used for a different action",
                )
            };
        }
        if command.id.is_empty() || command.id.len() > 128 {
            return self.refusal(
                "invalid_command_id",
                "Command id must contain 1–128 characters",
            );
        }
        let result = self.execute_new(&command);
        if self.dedup.len() == 1024 {
            self.dedup.pop_front();
        }
        self.dedup.push_back((command, result.clone()));
        result
    }
    fn execute_new(&mut self, command: &Command) -> CommandResult {
        let delay = match command.action {
            Action::SetDelay { delay_ms }
            | Action::PrepareDelay { delay_ms }
            | Action::ToggleDelay { delay_ms } => Some(delay_ms),
            _ => None,
        };
        if delay.is_some_and(|d| d > MAX_DELAY_MS) {
            return self.refusal("invalid_delay", "Delay must be between 0 and 600 seconds");
        }
        if let Action::ToggleOverlay = command.action {
            self.overlay_hidden = !self.overlay_hidden;
            self.sequence += 1;
            return self.ok(vec![]);
        }
        if !matches!(command.action, Action::CancelDrain | Action::Panic)
            && self.runtime.iter().any(|(id, state)| {
                state.draining
                    && command
                        .route_ids
                        .as_ref()
                        .is_none_or(|ids| ids.is_empty() || ids.contains(id))
            })
        {
            return self.refusal("route_draining", "Route is draining after OBS stopped");
        }
        if let Action::Dump { seconds } = command.action {
            return self.dump(command.route_ids.as_ref(), seconds);
        }
        if matches!(command.action, Action::CancelDrain) {
            let ids = command.route_ids.clone().unwrap_or_else(|| {
                self.runtime
                    .iter()
                    .filter(|(_, s)| s.draining)
                    .map(|(id, _)| id.clone())
                    .collect()
            });
            let mut results = Vec::new();
            for id in ids {
                match self.runtime.get(&id) {
                    Some(s) if s.draining && s.connected => self.end_drain(&id, false),
                    Some(_) => results.push(RouteResult {
                        route_id: id,
                        success: false,
                        reason: Some("not_draining".into()),
                    }),
                    None => results.push(RouteResult {
                        route_id: id,
                        success: false,
                        reason: Some("unknown_route".into()),
                    }),
                }
            }
            return self.ok(results);
        }
        if let Action::SetMode { mode } = command.action {
            if self.config.preferences.mode == mode {
                return self.ok(vec![]);
            }
            let ids: Vec<_> = self
                .runtime
                .iter()
                .filter(|(_, s)| s.connected || s.resume.is_some())
                .map(|(id, _)| id.clone())
                .collect();
            for id in ids {
                self.live(&id);
            }
            self.config.preferences.mode = mode;
            self.sequence += 1;
            return self.ok(vec![]);
        }
        let panic = matches!(command.action, Action::Panic);
        let return_live = delay == Some(0) || panic || matches!(command.action, Action::GoLive);
        let ids = command.route_ids.clone().unwrap_or_else(|| {
            self.config
                .routes
                .iter()
                .filter(|r| {
                    self.runtime.get(&r.id).is_some_and(|s| {
                        r.include_in_group && (s.connected || (return_live && s.resume.is_some()))
                    })
                })
                .map(|r| r.id.clone())
                .collect()
        });
        if ids.is_empty() {
            return self.refusal("stream_disconnected", "No connected routes selected");
        }
        if ids.len() > 32 {
            return self.refusal("invalid_routes", "Too many route selectors");
        }
        let mut results = vec![];
        let mut seen = std::collections::HashSet::new();
        for id in ids {
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(s) = self.runtime.get(&id) else {
                results.push(RouteResult {
                    route_id: id,
                    success: false,
                    reason: Some("unknown_route".into()),
                });
                continue;
            };
            if !(s.connected || return_live && s.resume.is_some()) {
                results.push(RouteResult {
                    route_id: id,
                    success: false,
                    reason: Some("stream_disconnected".into()),
                });
                continue;
            }
            let target = match command.action {
                Action::GoLive | Action::Panic => 0,
                Action::ToggleDelay { delay_ms } => {
                    if s.desired > 0 || s.effective > 0 {
                        0
                    } else {
                        delay_ms
                    }
                }
                _ => delay.unwrap_or(0),
            };
            if target == 0 {
                self.live_with(&id, panic);
                results.push(RouteResult {
                    route_id: id,
                    success: true,
                    reason: None,
                });
                continue;
            }
            if s.recovering || s.degraded {
                results.push(RouteResult {
                    route_id: id,
                    success: false,
                    reason: Some(
                        if s.recovering {
                            "recovering"
                        } else {
                            "buffer_degraded"
                        }
                        .into(),
                    ),
                });
                continue;
            }
            if let Err(reason) = self.can_prepare(&id, target) {
                results.push(RouteResult {
                    route_id: id,
                    success: false,
                    reason: Some(reason.into()),
                });
                continue;
            }
            let mode = self.config.preferences.mode;
            let Some(s) = self.runtime.get_mut(&id) else {
                results.push(RouteResult {
                    route_id: id,
                    success: false,
                    reason: Some("unknown_route".into()),
                });
                continue;
            };
            s.revision += 1;
            s.desired = target;
            s.seeking = false;
            s.stopped = false;
            s.dump_target = None;
            if let Some(intent) = s.resume.as_mut() {
                *intent = ResumeIntent {
                    target_ms: target,
                    mode,
                };
            }
            // Any extra delay is built behind the overlay, also from an
            // applied delay: seeking back at once would replay content
            // viewers already saw. Lowering a delay only skips forward.
            let overlay_wait = mode == Mode::Overlay && target > s.effective;
            s.pending = Some(Pending {
                delay: target,
                started_source: s.has_media.then_some(s.progress.latest_source_ms),
                overlay_wait,
            });
            self.actions.retain(|a| a.route_id != id);
            // Retention for a larger delay is runtime state
            // (`route_retention_ms`); the user's buffer preference is kept.
            let reason = match self.maybe_activate(&id) {
                Err(error) => Some(match error {
                    CoreError::UnknownRoute => "unknown_route".to_string(),
                    _ => "activation_failed".to_string(),
                }),
                Ok(()) if self.runtime.get(&id).is_some_and(|s| s.degraded) => {
                    Some("buffer_degraded".into())
                }
                Ok(()) => None,
            };
            results.push(RouteResult {
                route_id: id,
                success: reason.is_none(),
                reason,
            });
        }
        self.sequence += 1;
        self.ok(results)
    }
    /// Admission of `delay` for `id` against the shared byte budget and the
    /// shared history entry capacity, projected from the observed rates.
    fn can_prepare(&self, id: &str, delay: u64) -> Result<(), &'static str> {
        // Callers checked the route; never panic on a miss.
        let Some(requested) = self.runtime.get(id) else {
            return Ok(());
        };
        let span = Self::available(requested);
        if span < 1000 {
            return Ok(());
        }
        let window = delay.saturating_add(10_000);
        let others = |f: fn(&Runtime) -> u64| -> u64 {
            self.runtime
                .iter()
                .filter(|(route, _)| route.as_str() != id)
                .map(|(_, s)| f(s))
                .sum()
        };
        if requested.progress.stored_bytes > 0 {
            let projected = requested.progress.stored_bytes.saturating_mul(window) / span;
            if projected.saturating_add(others(|s| s.progress.stored_bytes))
                > self.config.preferences.disk_bytes
            {
                return Err("byte_budget");
            }
        }
        if requested.stored_entries > 0 {
            let projected = requested.stored_entries.saturating_mul(window) / span;
            if projected.saturating_add(others(|s| s.stored_entries)) > self.entry_capacity as u64 {
                return Err("entry_budget");
            }
        }
        Ok(())
    }
    fn maybe_activate(&mut self, id: &str) -> Result<(), CoreError> {
        // The first command may arrive before any bitrate is observable. Recheck
        // that admission as media accumulates instead of preparing forever while
        // the bounded ring repeatedly expires the requested history.
        let pending_fits = self
            .runtime
            .get(id)
            .ok_or(CoreError::UnknownRoute)?
            .pending
            .as_ref()
            .map(|pending| self.can_prepare(id, pending.delay))
            .unwrap_or(Ok(()));
        let s = self.runtime.get_mut(id).ok_or(CoreError::UnknownRoute)?;
        let available = Self::available(s);
        // A live return in progress (desired 0) is left to complete;
        // the stop is queued once, replacing any older queued action.
        if !s.stopped
            && s.desired > 0
            && s.effective > 0
            && available.saturating_add(2000) < s.effective
        {
            s.stopped = true;
            s.degraded = true;
            s.capacity_reason = Some("byte_budget");
            s.delay_error =
                Some("Insufficient retained history to sustain the active delay".into());
            s.resume = None;
            s.pending = None;
            s.seeking = false;
            s.revision += 1;
            let action = TimelineAction {
                route_id: id.into(),
                generation: s.generation,
                revision: s.revision,
                kind: TimelineActionKind::Stop,
            };
            self.actions.retain(|a| a.route_id != id);
            self.actions.push(action);
            return Ok(());
        }
        if let Err(reason) = pending_fits {
            // Keep any previously applied delay selected. A failed larger
            // preparation must never silently switch the output to live.
            if s.resume.is_none() {
                s.desired = s.effective;
            }
            s.pending = None;
            s.seeking = false;
            s.degraded = true;
            s.capacity_reason = Some(reason);
            s.delay_error = Some(
                if reason == "entry_budget" {
                    "Requested delay cannot be sustained within the shared history packet capacity"
                } else {
                    "Requested delay cannot be sustained within the shared byte budget"
                }
                .into(),
            );
            s.revision += 1;
            self.actions.retain(|action| action.route_id != id);
            if s.resume.is_some() {
                self.actions.push(TimelineAction {
                    route_id: id.into(),
                    generation: s.generation,
                    revision: s.revision,
                    kind: TimelineActionKind::Stop,
                });
            }
            return Ok(());
        }
        // A publisher rebuilding a delay may still need a fresh Seek after
        // its first attempt to connect to the destination failed.
        if s.recovering && s.resume.is_none() {
            return Ok(());
        }
        if let Some(p) = &s.pending {
            let waited = p
                .started_source
                .map(|start| s.progress.latest_source_ms.saturating_sub(start))
                .unwrap_or(0);
            if available >= p.delay && (!p.overlay_wait || waited >= p.delay) {
                let delay = p.delay;
                s.pending = None;
                s.seeking = true;
                self.actions.push(TimelineAction {
                    route_id: id.into(),
                    generation: s.generation,
                    revision: s.revision,
                    kind: TimelineActionKind::Seek {
                        target_source_ms: s.progress.latest_source_ms.saturating_sub(delay),
                        requested_delay_ms: delay,
                    },
                });
            }
        }
        Ok(())
    }
    fn live(&mut self, id: &str) {
        self.live_with(id, false);
    }
    /// Live return; `freeze` (K6 panic) sends no delayed packet meanwhile
    /// when the output is, or may still be, delayed.
    fn live_with(&mut self, id: &str, freeze: bool) {
        if let Some(s) = self.runtime.get_mut(id) {
            if s.draining {
                self.end_drain(id, freeze);
                return;
            }
            s.resume = None;
            s.dump_target = None;
            if !s.connected {
                return;
            }
            let kind = if freeze && (s.effective > 0 || s.seeking) {
                TimelineActionKind::Panic
            } else {
                TimelineActionKind::Live
            };
            s.revision += 1;
            s.desired = 0;
            s.pending = None;
            s.seeking = true;
            s.degraded = false;
            s.stopped = false;
            s.delay_error = None;
            s.capacity_reason = None;
            self.actions.retain(|a| a.route_id != id);
            self.actions.push(TimelineAction {
                route_id: id.into(),
                generation: s.generation,
                revision: s.revision,
                kind,
            });
        }
    }
    fn end_drain(&mut self, id: &str, clear_resume: bool) {
        if let Some(s) = self.runtime.get_mut(id) {
            s.draining = false;
            s.drain_deadline = None;
            if clear_resume {
                s.resume = None;
                s.desired = 0;
                s.effective = 0;
                s.pending = None;
                s.seeking = false;
            }
            s.revision += 1;
            let generation = s.generation;
            let revision = s.revision;
            self.actions.retain(|a| a.route_id != id);
            self.actions.push(TimelineAction {
                route_id: id.into(),
                generation,
                revision,
                kind: TimelineActionKind::CancelDrain,
            });
            self.sequence += 1;
        }
    }
    /// K6 `dump`: per selected route, skip `seconds` of the delayed output.
    fn dump(&mut self, route_ids: Option<&Vec<String>>, seconds: u64) -> CommandResult {
        if seconds == 0 || seconds > MAX_DELAY_MS / 1000 {
            return self.refusal("invalid_dump", "Dump must be between 1 and 600 seconds");
        }
        let skip = seconds * 1000;
        let ids = route_ids.cloned().unwrap_or_else(|| {
            self.config
                .routes
                .iter()
                .filter(|r| {
                    r.include_in_group && self.runtime.get(&r.id).is_some_and(|s| s.connected)
                })
                .map(|r| r.id.clone())
                .collect()
        });
        if ids.is_empty() {
            return self.refusal("stream_disconnected", "No connected routes selected");
        }
        if ids.len() > 32 {
            return self.refusal("invalid_routes", "Too many route selectors");
        }
        let mut results = vec![];
        let mut seen = std::collections::HashSet::new();
        for id in ids {
            if !seen.insert(id.clone()) {
                continue;
            }
            let reason = match self.runtime.get(&id) {
                None => Some("unknown_route"),
                Some(s) if !s.connected => Some("stream_disconnected"),
                Some(s) if s.recovering => Some("recovering"),
                Some(s) if s.degraded => Some("buffer_degraded"),
                Some(s) if s.seeking => Some("transition_in_progress"),
                Some(s) if s.effective == 0 => Some("no_active_delay"),
                // Reaching the live edge is what `panic` is for: a dump
                // never returns to live silently.
                Some(s) if skip >= s.effective => Some("dump_exceeds_delay"),
                Some(_) => None,
            };
            if let Some(reason) = reason {
                results.push(RouteResult {
                    route_id: id,
                    success: false,
                    reason: Some(reason.into()),
                });
                continue;
            }
            let Some(s) = self.runtime.get_mut(&id) else {
                results.push(RouteResult {
                    route_id: id,
                    success: false,
                    reason: Some("unknown_route".into()),
                });
                continue;
            };
            s.revision += 1;
            s.dump_target = Some(s.desired.max(s.effective));
            s.pending = None;
            s.seeking = true;
            let action = TimelineAction {
                route_id: id.clone(),
                generation: s.generation,
                revision: s.revision,
                kind: TimelineActionKind::Dump {
                    skip_ms: skip,
                    delay_ms: s.effective,
                },
            };
            self.actions.retain(|a| a.route_id != id);
            self.actions.push(action);
            results.push(RouteResult {
                route_id: id,
                success: true,
                reason: None,
            });
        }
        self.sequence += 1;
        self.ok(results)
    }
    fn available(s: &Runtime) -> u64 {
        if s.has_media {
            s.progress
                .latest_source_ms
                .saturating_sub(s.progress.oldest_source_ms)
        } else {
            0
        }
    }
    fn session(&mut self, id: &str, generation: u64) -> Result<&mut Runtime, CoreError> {
        let s = self.runtime.get_mut(id).ok_or(CoreError::UnknownRoute)?;
        if !s.connected || s.generation != generation {
            return Err(CoreError::StaleSession);
        }
        Ok(s)
    }
    fn refusal(&self, reason: &str, message: &str) -> CommandResult {
        CommandResult {
            success: false,
            reason: Some(reason.into()),
            message: message.into(),
            status: self.snapshot(),
            results: vec![],
        }
    }
    fn ok(&self, results: Vec<RouteResult>) -> CommandResult {
        let success = results.iter().all(|r| r.success);
        CommandResult {
            success,
            reason: (!success).then(|| "partial_failure".into()),
            message: if success {
                "Command accepted"
            } else {
                "Some selected routes refused the command"
            }
            .into(),
            status: self.snapshot(),
            results,
        }
    }
    pub fn save_route(&mut self, route: Route) -> Result<(), CoreError> {
        Config::validate_route(&route)?;
        if self.runtime.get(&route.id).is_some_and(|s| s.connected) {
            return Err(CoreError::Connected);
        }
        let previous = self
            .config
            .routes
            .iter()
            .find(|r| r.id == route.id)
            .cloned();
        let mut next = self.config.clone();
        if let Some(r) = next.routes.iter_mut().find(|r| r.id == route.id) {
            *r = route.clone();
        } else {
            next.routes.push(route.clone());
        }
        next.validate()?;
        self.mirror_key_presence.retain(|(id, mirror_id), _| {
            id != &route.id || route.mirrors.iter().any(|mirror| &mirror.id == mirror_id)
        });
        for mirror in &route.mirrors {
            let retained = previous
                .as_ref()
                .and_then(|old| {
                    old.mirrors
                        .iter()
                        .find(|candidate| candidate.id == mirror.id)
                })
                .is_some_and(|old| {
                    old.upstream_url == mirror.upstream_url && old.key_storage == mirror.key_storage
                });
            if !retained {
                self.mirror_key_presence
                    .remove(&(route.id.clone(), mirror.id.clone()));
            }
        }
        self.config = next;
        let runtime = self.runtime.entry(route.id).or_default();
        if !route.enabled {
            runtime.resume = None;
        }
        self.sequence += 1;
        Ok(())
    }
    pub fn delete_route(&mut self, id: &str) -> Result<(), CoreError> {
        if id == "twitch" {
            return Err(CoreError::Invalid(
                "Default Twitch route cannot be deleted".into(),
            ));
        }
        let runtime = self.runtime.get(id).ok_or(CoreError::UnknownRoute)?;
        if runtime.connected {
            return Err(CoreError::Connected);
        }
        self.runtime.remove(id);
        self.mirror_key_presence
            .retain(|(route_id, _), _| route_id != id);
        self.config.routes.retain(|r| r.id != id);
        self.actions.retain(|a| a.route_id != id);
        self.sequence += 1;
        Ok(())
    }
    pub fn set_preferences(&mut self, mut preferences: Preferences) -> Result<(), CoreError> {
        if preferences.lan_secret.is_empty() {
            // Payloads from clients unaware of the LAN secret keep it.
            preferences
                .lan_secret
                .clone_from(&self.config.preferences.lan_secret);
        }
        let mut next = self.config.clone();
        next.preferences = preferences;
        next.validate()?;
        if self.runtime.values().any(|s| s.connected)
            && (next.preferences.disk_bytes != self.config.preferences.disk_bytes
                || next.preferences.cache_bytes != self.config.preferences.cache_bytes
                || next.preferences.mode != self.config.preferences.mode
                || next.preferences.api_port != self.config.preferences.api_port
                || next.preferences.rtmp_port != self.config.preferences.rtmp_port
                || next.preferences.lan_ingest != self.config.preferences.lan_ingest)
        {
            return Err(CoreError::Connected);
        }
        if next.preferences.mode != self.config.preferences.mode {
            for runtime in self.runtime.values_mut() {
                runtime.resume = None;
            }
        }
        self.config = next;
        self.sequence += 1;
        Ok(())
    }
    pub fn update_preferences(&mut self, preferences: Preferences) -> Result<(), CoreError> {
        self.set_preferences(preferences)
    }
    pub fn upsert_route(&mut self, route: Route) -> Result<(), CoreError> {
        self.save_route(route)
    }
    pub fn remove_route(&mut self, id: &str) -> Result<(), CoreError> {
        self.delete_route(id)
    }
    pub fn set_recovery(
        &mut self,
        id: &str,
        generation: u64,
        reason: &str,
    ) -> Result<(), CoreError> {
        self.set_error(id, generation, Some(reason.into()), true)
    }
}
