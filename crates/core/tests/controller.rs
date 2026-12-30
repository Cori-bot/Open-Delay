use open_delay_core::*;

fn controller(mode: Mode) -> Controller {
    let mut config = Config::initial();
    config.preferences.mode = mode;
    Controller::new(config).unwrap()
}
fn command(id: &str, action: Action) -> Command {
    Command {
        id: id.into(),
        action,
        route_ids: None,
    }
}

#[test]
fn overlay_countdown_uses_construction_progress_not_preexisting_history() {
    let mut c = controller(Mode::Overlay);
    let generation = c.connect("twitch").unwrap();
    progress(&mut c, generation, 60_000, 0);
    assert!(
        c.execute(command(
            "overlay-countdown",
            Action::SetDelay { delay_ms: 15_000 }
        ))
        .success
    );
    assert_eq!(c.snapshot().routes[0].buffer.fill_ms, 0);
    progress(&mut c, generation, 62_000, 0);
    assert_eq!(c.snapshot().routes[0].buffer.fill_ms, 2_000);
    assert!(!c.snapshot().routes[0].buffer.ready);
    c.set_error(
        "twitch",
        generation,
        Some("Upstream unavailable".into()),
        true,
    )
    .unwrap();
    assert_eq!(c.snapshot().effective_mode, "recovering");
}
fn progress(c: &mut Controller, g: u64, latest: u64, oldest: u64) {
    c.progress(
        "twitch",
        g,
        MediaProgress {
            latest_source_ms: latest,
            oldest_source_ms: oldest,
            bytes_received: 1000,
            bytes_sent: 1000,
            stored_bytes: 1000,
        },
    )
    .unwrap();
}

#[test]
fn replay_then_new_target_does_not_toggle_off() {
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 60_000, 0);
    assert!(
        c.execute(command("one", Action::SetDelay { delay_ms: 15_000 }))
            .success
    );
    let a = c.drain_actions().pop().unwrap();
    assert!(matches!(
        a.kind,
        TimelineActionKind::Seek {
            target_source_ms: 45_000,
            ..
        }
    ));
    c.applied("twitch", g, a.revision, 45_000).unwrap();
    assert!(
        c.execute(command("two", Action::SetDelay { delay_ms: 30_000 }))
            .success
    );
    let a = c.drain_actions().pop().unwrap();
    assert!(matches!(
        a.kind,
        TimelineActionKind::Seek {
            target_source_ms: 30_000,
            ..
        }
    ));
    c.applied("twitch", g, a.revision, 30_000).unwrap();
    assert_eq!(c.snapshot().effective_delay_ms, 30_000);
}

#[test]
fn go_live_interrupts_overlay_building_and_invalidates_stale_ack() {
    let mut c = controller(Mode::Overlay);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 40_000, 0);
    c.execute(command("delay", Action::SetDelay { delay_ms: 15_000 }));
    assert!(c.drain_actions().is_empty());
    assert!(c.snapshot().transition_in_progress);
    progress(&mut c, g, 55_000, 0);
    let old = c.drain_actions().pop().unwrap();
    let result = c.execute(command("live", Action::GoLive));
    assert!(result.success);
    let live = c.drain_actions().pop().unwrap();
    assert!(matches!(live.kind, TimelineActionKind::Live));
    assert!(matches!(
        c.applied("twitch", g, old.revision, 40_000),
        Err(CoreError::StaleSession)
    ));
    c.applied("twitch", g, live.revision, 55_000).unwrap();
    assert!(!c.snapshot().transition_in_progress);
    assert_eq!(c.snapshot().effective_delay_ms, 0);
}

#[test]
fn disconnect_clears_pending_and_old_generation_cannot_mutate_reconnect() {
    let mut c = controller(Mode::Overlay);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 1000, 0);
    c.execute(command("delay", Action::PrepareDelay { delay_ms: 15_000 }));
    c.disconnect("twitch", g).unwrap();
    assert!(!c.snapshot().transition_in_progress);
    assert_eq!(c.snapshot().desired_delay_ms, 0);
    let fresh = c.connect("twitch").unwrap();
    assert_ne!(fresh, g);
    assert!(matches!(
        c.progress("twitch", g, MediaProgress::default()),
        Err(CoreError::StaleSession)
    ));
    assert_eq!(
        c.snapshot()
            .routes
            .iter()
            .find(|r| r.id == "twitch")
            .unwrap()
            .generation,
        fresh
    );
}

#[test]
fn inactive_group_route_does_not_block_transition() {
    let mut c = controller(Mode::Instant);
    let mut custom = c
        .config()
        .routes
        .iter()
        .find(|r| r.id == "custom")
        .unwrap()
        .clone();
    custom.enabled = true;
    custom.upstream_url = "rtmp://127.0.0.1/test".into();
    c.save_route(custom).unwrap();
    let g = c.connect("custom").unwrap();
    c.progress(
        "custom",
        g,
        MediaProgress {
            latest_source_ms: 30_000,
            oldest_source_ms: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let result = c.execute(command("a", Action::SetDelay { delay_ms: 15_000 }));
    assert_eq!(result.results.len(), 1);
    let a = c.drain_actions().pop().unwrap();
    c.applied("custom", g, a.revision, 15_000).unwrap();
    assert!(!c.snapshot().transition_in_progress);
    assert_eq!(c.snapshot().effective_delay_ms, 15_000);
}

#[test]
fn idempotent_retry_does_not_double_toggle_and_mismatched_reuse_is_refused() {
    let mut c = controller(Mode::Instant);
    let cmd = command("toggle", Action::ToggleOverlay);
    let first = c.execute(cmd.clone());
    let second = c.execute(cmd);
    assert!(first.status.overlay_hidden);
    assert!(second.status.overlay_hidden);
    let refused = c.execute(command("toggle", Action::GoLive));
    assert!(!refused.success);
    assert_eq!(refused.reason.as_deref(), Some("command_id_conflict"));
}

#[test]
fn prepare_autoactivates_once_with_window_absent_and_zero_means_live() {
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 10_000, 0);
    c.execute(command(
        "prepare",
        Action::PrepareDelay { delay_ms: 30_000 },
    ));
    assert!(c.drain_actions().is_empty());
    progress(&mut c, g, 30_000, 0);
    assert_eq!(c.drain_actions().len(), 1);
    progress(&mut c, g, 31_000, 0);
    assert!(c.drain_actions().is_empty());
    c.execute(command("zero", Action::SetDelay { delay_ms: 0 }));
    assert!(matches!(
        c.drain_actions()[0].kind,
        TimelineActionKind::Live
    ));
}

#[test]
fn insufficient_shared_byte_budget_refuses_preparation() {
    let mut config = Config::initial();
    config.preferences.disk_bytes = 1024 * 1024;
    let mut c = Controller::new(config).unwrap();
    let g = c.connect("twitch").unwrap();
    c.progress(
        "twitch",
        g,
        MediaProgress {
            latest_source_ms: 1000,
            oldest_source_ms: 0,
            stored_bytes: 100_000,
            ..Default::default()
        },
    )
    .unwrap();
    let result = c.execute(command("big", Action::SetDelay { delay_ms: 60_000 }));
    assert!(!result.success);
    assert_eq!(result.results[0].reason.as_deref(), Some("byte_budget"));
    assert!(c.drain_actions().is_empty());
}

#[test]
fn stale_capacity_does_not_silently_resume_live() {
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 30_000, 0);
    c.execute(command("delay", Action::SetDelay { delay_ms: 15_000 }));
    let a = c.drain_actions().pop().unwrap();
    c.applied("twitch", g, a.revision, 15_000).unwrap();
    progress(&mut c, g, 40_000, 35_000);
    assert!(matches!(
        c.drain_actions()[0].kind,
        TimelineActionKind::Stop
    ));
    assert_eq!(c.snapshot().effective_mode, "degraded");
}

#[test]
fn config_roundtrip_drops_unknown_secret_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let config = Config::initial();
    config.save(&path).unwrap();
    config.save(&path).unwrap();
    assert_eq!(Config::load(&path).unwrap(), config);
    // Unknown fields are tolerated (forward compatibility) but never kept,
    // so a stray secret can not be persisted by a round-trip.
    let mut value = serde_json::to_value(&config).unwrap();
    value["routes"][0]["stream_key"] = serde_json::json!("not-allowed");
    let parsed = serde_json::from_value::<Config>(value).unwrap();
    assert!(!serde_json::to_string(&parsed)
        .unwrap()
        .contains("not-allowed"));
}

#[test]
fn drain_is_default_compatible_protects_media_and_cancel_is_terminal() {
    let cancel: Command = serde_json::from_value(serde_json::json!({
        "id": "cancel", "action": "cancel_drain"
    }))
    .unwrap();
    assert!(matches!(cancel.action, Action::CancelDrain));
    let mut config = Config::initial();
    assert!(config.preferences.drain_on_stop);
    let mut old = serde_json::to_value(&config).unwrap();
    old["preferences"]
        .as_object_mut()
        .unwrap()
        .remove("drain_on_stop");
    assert!(
        serde_json::from_value::<Config>(old)
            .unwrap()
            .preferences
            .drain_on_stop
    );

    let mut c = Controller::new(config.clone()).unwrap();
    let generation = c.connect("twitch").unwrap();
    progress(&mut c, generation, 30_000, 0);
    c.execute(command("delay", Action::SetDelay { delay_ms: 10_000 }));
    let seek = c.drain_actions().pop().unwrap();
    c.applied("twitch", generation, seek.revision, 20_000)
        .unwrap();
    let timeout = c
        .begin_drain("twitch", generation, 30_000)
        .unwrap()
        .unwrap();
    assert_eq!(timeout, 25_000);
    assert!(c.snapshot().routes[0].draining);
    assert!(c.snapshot().routes[0].drain_remaining_ms > 0);
    assert_eq!(
        c.execute(command("blocked", Action::GoLive))
            .reason
            .as_deref(),
        Some("route_draining")
    );
    assert!(c.execute(command("cancel", Action::CancelDrain)).success);
    assert!(matches!(
        c.drain_actions().pop().unwrap().kind,
        TimelineActionKind::CancelDrain
    ));
    assert!(!c.snapshot().routes[0].draining);
    assert!(c.resume_intent("twitch").is_some());

    config.preferences.drain_on_stop = false;
    let mut c = Controller::new(config).unwrap();
    let generation = c.connect("twitch").unwrap();
    assert_eq!(c.begin_drain("twitch", generation, 0).unwrap(), None);
}

#[test]
fn automatic_ports_are_valid_but_same_explicit_port_is_not() {
    let mut config = Config::initial();
    assert_eq!(config.preferences.api_port, 0);
    assert_eq!(config.preferences.rtmp_port, 0);
    assert!(config.validate().is_ok());
    config.preferences.api_port = 49155;
    config.preferences.rtmp_port = 49155;
    assert!(config.validate().is_err());
    config.preferences.rtmp_port = 0;
    assert!(config.validate().is_ok());
}

#[test]
fn early_preparation_is_cancelled_when_observed_bitrate_exceeds_capacity() {
    let mut config = Config::initial();
    config.preferences.disk_bytes = 1024 * 1024;
    let mut c = Controller::new(config).unwrap();
    let g = c.connect("twitch").unwrap();
    assert!(
        c.execute(command("early", Action::PrepareDelay { delay_ms: 60_000 }))
            .success
    );
    assert!(c.snapshot().transition_in_progress);
    c.progress(
        "twitch",
        g,
        MediaProgress {
            latest_source_ms: 2000,
            oldest_source_ms: 0,
            stored_bytes: 200_000,
            ..Default::default()
        },
    )
    .unwrap();
    let snapshot = c.snapshot();
    let route = snapshot.routes.iter().find(|r| r.id == "twitch").unwrap();
    assert!(!snapshot.transition_in_progress);
    assert_eq!(route.desired_delay_ms, 0);
    assert!(route.buffer.degraded);
    assert_eq!(route.buffer.capacity_reason.as_deref(), Some("byte_budget"));
    assert!(route
        .error
        .as_deref()
        .unwrap()
        .contains("shared byte budget"));
    assert!(c.drain_actions().is_empty());
}

#[test]
fn live_return_reports_existing_delay_until_new_keyframe_is_applied() {
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 60_000, 0);
    c.execute(command("delay", Action::SetDelay { delay_ms: 15_000 }));
    let seek = c.drain_actions().pop().unwrap();
    c.applied("twitch", g, seek.revision, 45_000).unwrap();
    c.execute(command("live", Action::GoLive));
    let live = c.drain_actions().pop().unwrap();
    c.observed_output("twitch", g, 45_000).unwrap();
    assert!(c.snapshot().transition_in_progress);
    assert_eq!(c.snapshot().effective_delay_ms, 15_000);
    c.applied("twitch", g, live.revision, 59_990).unwrap();
    c.observed_output("twitch", g, 59_990).unwrap();
    let snapshot = c.snapshot();
    assert!(!snapshot.transition_in_progress);
    assert_eq!(snapshot.effective_delay_ms, 0);
    assert_eq!(snapshot.effective_mode, "live");
    assert_eq!(
        snapshot
            .routes
            .iter()
            .find(|r| r.id == "twitch")
            .unwrap()
            .actual_latency_ms,
        10
    );
}

#[test]
fn failed_larger_preparation_keeps_the_already_applied_delay() {
    let mut config = Config::initial();
    config.preferences.disk_bytes = 1024 * 1024;
    let mut c = Controller::new(config).unwrap();
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 30_000, 0);
    c.execute(command("initial", Action::SetDelay { delay_ms: 15_000 }));
    let seek = c.drain_actions().pop().unwrap();
    c.applied("twitch", g, seek.revision, 15_000).unwrap();
    c.execute(command("larger", Action::PrepareDelay { delay_ms: 60_000 }));
    c.progress(
        "twitch",
        g,
        MediaProgress {
            latest_source_ms: 31_000,
            oldest_source_ms: 0,
            stored_bytes: 1_000_000,
            ..Default::default()
        },
    )
    .unwrap();
    let status = c.snapshot();
    assert!(!status.transition_in_progress);
    assert_eq!(status.desired_delay_ms, 15_000);
    assert_eq!(status.effective_delay_ms, 15_000);
    assert!(c.drain_actions().is_empty());
    c.observed_output("twitch", g, 16_000).unwrap();
    assert_eq!(c.snapshot().effective_delay_ms, 15_000);
}

// ---------------------------------------------------------------------------
// Audit 2026-11 (agent A2)
// ---------------------------------------------------------------------------

fn enable_custom(c: &mut Controller) {
    let mut custom = c
        .config()
        .routes
        .iter()
        .find(|r| r.id == "custom")
        .unwrap()
        .clone();
    custom.enabled = true;
    custom.upstream_url = "rtmp://127.0.0.1/test".into();
    c.save_route(custom).unwrap();
}
fn route<'a>(status: &'a Status, id: &str) -> &'a RouteStatus {
    status.routes.iter().find(|r| r.id == id).unwrap()
}
fn degrade_by_budget(c: &mut Controller, g: u64) {
    c.execute(command("early", Action::PrepareDelay { delay_ms: 60_000 }));
    c.progress(
        "twitch",
        g,
        MediaProgress {
            latest_source_ms: 2000,
            oldest_source_ms: 0,
            stored_bytes: 200_000,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(route(&c.snapshot(), "twitch").buffer.degraded);
}
fn small_disk() -> Controller {
    let mut config = Config::initial();
    config.preferences.disk_bytes = 1024 * 1024;
    Controller::new(config).unwrap()
}

#[test]
fn go_live_clears_stale_degradation_error() {
    let mut c = small_disk();
    let g = c.connect("twitch").unwrap();
    degrade_by_budget(&mut c, g);
    assert!(c.execute(command("live", Action::GoLive)).success);
    let live = c.drain_actions().pop().unwrap();
    let status = c.snapshot();
    assert!(!route(&status, "twitch").buffer.degraded);
    assert_eq!(route(&status, "twitch").error, None);
    c.applied("twitch", g, live.revision, 2000).unwrap();
    let status = c.snapshot();
    assert_eq!(route(&status, "twitch").error, None);
    assert_eq!(status.effective_mode, "live");
}

#[test]
fn clearing_transport_error_keeps_degradation_message() {
    let mut c = small_disk();
    let g = c.connect("twitch").unwrap();
    degrade_by_budget(&mut c, g);
    c.set_error("twitch", g, Some("Upstream unavailable".into()), true)
        .unwrap();
    c.set_error("twitch", g, None, false).unwrap();
    let status = c.snapshot();
    let r = route(&status, "twitch");
    assert!(r.buffer.degraded);
    assert!(r.error.as_deref().unwrap().contains("shared byte budget"));
}

#[test]
fn command_reports_failure_when_activation_degrades_route() {
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 30_000, 0);
    c.execute(command("d", Action::SetDelay { delay_ms: 15_000 }));
    let seek = c.drain_actions().pop().unwrap();
    c.applied("twitch", g, seek.revision, 15_000).unwrap();
    progress(&mut c, g, 30_000, 15_000);
    // Output stalls: the observed lag (25 s) now exceeds retained history (15 s)
    // and no progress report has re-evaluated capacity yet.
    c.observed_output("twitch", g, 5_000).unwrap();
    let result = c.execute(command("again", Action::SetDelay { delay_ms: 10_000 }));
    assert!(!result.success, "activation degraded the route: {result:?}");
    assert_eq!(result.results[0].reason.as_deref(), Some("buffer_degraded"));
}

#[test]
fn delay_command_does_not_overwrite_buffer_preference() {
    let mut c = controller(Mode::Instant);
    assert_eq!(c.config().preferences.buffer_ms, 60_000);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 10_000, 0);
    assert!(
        c.execute(command("max", Action::SetDelay { delay_ms: 600_000 }))
            .success
    );
    assert_eq!(c.config().preferences.buffer_ms, 60_000);
    assert_eq!(c.snapshot().preferences.buffer_ms, 60_000);
    assert_eq!(c.retention_ms(), 600_000);
    assert_eq!(c.route_retention_ms("twitch"), 600_000);
    c.execute(command("live", Action::GoLive));
    assert_eq!(c.retention_ms(), 60_000);
}

#[test]
fn one_recovering_route_does_not_mask_other_routes() {
    let mut c = controller(Mode::Instant);
    enable_custom(&mut c);
    let g = c.connect("twitch").unwrap();
    let gc = c.connect("custom").unwrap();
    progress(&mut c, g, 30_000, 0);
    c.execute(Command {
        id: "d".into(),
        route_ids: Some(vec!["twitch".into()]),
        action: Action::SetDelay { delay_ms: 15_000 },
    });
    let seek = c.drain_actions().pop().unwrap();
    c.applied("twitch", g, seek.revision, 15_000).unwrap();
    c.set_error("custom", gc, Some("Upstream unavailable".into()), true)
        .unwrap();
    let status = c.snapshot();
    assert_eq!(status.effective_mode, "instant_delayed");
    assert_eq!(status.worst_route_state, "recovering");
    assert_eq!(status.route_state_counts.get("recovering"), Some(&1));
    assert_eq!(status.route_state_counts.get("instant_delayed"), Some(&1));
    // Every selected route recovering: the aggregate says so explicitly.
    c.set_error("twitch", g, Some("Upstream unavailable".into()), true)
        .unwrap();
    assert_eq!(c.snapshot().effective_mode, "recovering");
}

#[test]
fn publisher_reconnect_rebuilds_the_protected_delay() {
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 30_000, 0);
    c.execute(command("d", Action::SetDelay { delay_ms: 15_000 }));
    let seek = c.drain_actions().pop().unwrap();
    c.applied("twitch", g, seek.revision, 15_000).unwrap();
    // OBS drops the connection.
    c.disconnect("twitch", g).unwrap();
    assert_eq!(
        c.resume_intent("twitch"),
        Some(ResumeIntent {
            target_ms: 15_000,
            mode: Mode::Instant
        })
    );
    let g2 = c.connect("twitch").unwrap();
    let status = c.snapshot();
    let r = route(&status, "twitch");
    assert_eq!(r.desired_delay_ms, 15_000);
    assert_eq!(r.effective_delay_ms, 0);
    assert_eq!(r.effective_mode, "building_delay");
    assert_eq!(r.recovery_reason.as_deref(), Some("publisher_reconnect"));
    assert!(r.resume_build);
    assert!(!r.buffer.ready);
    assert_ne!(status.effective_mode, "live");
    assert!(c.resume_intent("twitch").is_some());
    // History rebuilds; once the target is reachable a seek is emitted.
    progress(&mut c, g2, 5_000, 0);
    c.observed_output("twitch", g2, 0).unwrap();
    assert_eq!(route(&c.snapshot(), "twitch").effective_delay_ms, 0);
    assert!(c.drain_actions().is_empty());
    progress(&mut c, g2, 16_000, 0);
    let seek = c.drain_actions().pop().unwrap();
    assert!(matches!(
        seek.kind,
        TimelineActionKind::Seek {
            requested_delay_ms: 15_000,
            ..
        }
    ));
    c.applied("twitch", g2, seek.revision, 1_000).unwrap();
    let status = c.snapshot();
    let r = route(&status, "twitch");
    assert_eq!(r.recovery_reason, None);
    assert!(!r.resume_build);
    assert_eq!(r.effective_delay_ms, 15_000);
    assert_eq!(c.resume_intent("twitch"), None);
}

#[test]
fn reconnect_while_building_keeps_intent_and_go_live_abandons_it() {
    let mut c = controller(Mode::Overlay);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 1_000, 0);
    c.execute(command("p", Action::PrepareDelay { delay_ms: 20_000 }));
    c.disconnect_with_error("twitch", g, "publisher lost".into())
        .unwrap();
    assert_eq!(
        c.resume_intent("twitch"),
        Some(ResumeIntent {
            target_ms: 20_000,
            mode: Mode::Overlay
        })
    );
    let g2 = c.connect("twitch").unwrap();
    let status = c.snapshot();
    assert_eq!(route(&status, "twitch").effective_mode, "building_delay");
    // An explicit go-live abandons the intent.
    c.execute(command("live", Action::GoLive));
    assert_eq!(c.resume_intent("twitch"), None);
    c.disconnect("twitch", g2).unwrap();
    c.connect("twitch").unwrap();
    let status = c.snapshot();
    assert_eq!(route(&status, "twitch").desired_delay_ms, 0);
    assert_eq!(route(&status, "twitch").recovery_reason, None);
    assert_eq!(c.resume_intent("twitch"), None);
}

/// Reconnected session with a 15 s intent restored and its Seek emitted.
fn rebuilt_seek(c: &mut Controller) -> (u64, TimelineAction) {
    let g = c.connect("twitch").unwrap();
    progress(c, g, 30_000, 0);
    c.execute(command("d", Action::SetDelay { delay_ms: 15_000 }));
    let seek = c.drain_actions().pop().unwrap();
    c.applied("twitch", g, seek.revision, 15_000).unwrap();
    c.disconnect("twitch", g).unwrap();
    let g2 = c.connect("twitch").unwrap();
    progress(c, g2, 16_000, 0);
    let seek = c.drain_actions().pop().unwrap();
    assert!(matches!(seek.kind, TimelineActionKind::Seek { .. }));
    (g2, seek)
}

#[test]
fn transition_is_current_only_for_the_latest_connected_seek() {
    let mut c = controller(Mode::Instant);
    let (g2, seek) = rebuilt_seek(&mut c);
    assert!(c.transition_is_current("twitch", g2, seek.revision));
    assert!(!c.transition_is_current("twitch", g2 - 1, seek.revision));
    assert!(!c.transition_is_current("twitch", g2, seek.revision + 1));
    assert!(!c.transition_is_current("unknown", g2, seek.revision));
    // A newer target supersedes the queued Seek before any history exists for it.
    c.execute(command("longer", Action::SetDelay { delay_ms: 20_000 }));
    assert!(!c.transition_is_current("twitch", g2, seek.revision));
    let r = route(&c.snapshot(), "twitch").clone();
    assert_eq!(r.effective_mode, "building_delay");
    assert!(r.resume_build);
    assert_eq!(c.resume_intent("twitch").unwrap().target_ms, 20_000);
    c.disconnect("twitch", g2).unwrap();
    assert!(!c.transition_is_current("twitch", g2, seek.revision + 1));
}

#[test]
fn applied_transition_is_no_longer_current() {
    let mut c = controller(Mode::Instant);
    let (g2, seek) = rebuilt_seek(&mut c);
    c.applied("twitch", g2, seek.revision, 1_000).unwrap();
    assert!(!c.transition_is_current("twitch", g2, seek.revision));
}

#[test]
fn zero_delay_during_rebuild_goes_live_and_drops_the_intent() {
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 30_000, 0);
    c.execute(command("d", Action::SetDelay { delay_ms: 15_000 }));
    let seek = c.drain_actions().pop().unwrap();
    c.applied("twitch", g, seek.revision, 15_000).unwrap();
    c.disconnect("twitch", g).unwrap();
    let g2 = c.connect("twitch").unwrap();
    progress(&mut c, g2, 2_000, 0);
    assert!(
        c.execute(command("zero", Action::SetDelay { delay_ms: 0 }))
            .success
    );
    assert_eq!(c.resume_intent("twitch"), None);
    let live = c.drain_actions().pop().unwrap();
    assert!(matches!(live.kind, TimelineActionKind::Live));
    assert!(c.transition_is_current("twitch", g2, live.revision));
    c.applied("twitch", g2, live.revision, 2_000).unwrap();
    let status = c.snapshot();
    let r = route(&status, "twitch");
    assert_eq!(r.effective_mode, "live");
    assert_eq!(r.desired_delay_ms, 0);
    assert!(!r.resume_build);
    assert_eq!(r.recovery_reason, None);
}

#[test]
fn disabling_a_disconnected_route_discards_its_intent() {
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    c.execute(command(
        "prepare",
        Action::PrepareDelay { delay_ms: 15_000 },
    ));
    c.disconnect("twitch", g).unwrap();
    assert!(c.resume_intent("twitch").is_some());
    let mut twitch = c
        .config()
        .routes
        .iter()
        .find(|r| r.id == "twitch")
        .unwrap()
        .clone();
    twitch.enabled = false;
    c.save_route(twitch.clone()).unwrap();
    assert_eq!(c.resume_intent("twitch"), None);
    twitch.enabled = true;
    c.save_route(twitch).unwrap();
    c.connect("twitch").unwrap();
    let status = c.snapshot();
    assert_eq!(route(&status, "twitch").desired_delay_ms, 0);
    assert!(!route(&status, "twitch").resume_build);
}

#[test]
fn go_live_while_disconnected_abandons_group_intent() {
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    assert!(
        c.execute(command(
            "prepare",
            Action::PrepareDelay { delay_ms: 15_000 }
        ))
        .success
    );
    c.disconnect("twitch", g).unwrap();
    assert!(c.resume_intent("twitch").is_some());
    assert!(c.execute(command("live", Action::GoLive)).success);
    assert!(c.drain_actions().is_empty());
    c.connect("twitch").unwrap();
    assert_eq!(route(&c.snapshot(), "twitch").desired_delay_ms, 0);
}

#[test]
fn mode_change_discards_disconnected_intent() {
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    c.execute(command(
        "prepare",
        Action::PrepareDelay { delay_ms: 15_000 },
    ));
    c.disconnect("twitch", g).unwrap();
    let mut preferences = c.config().preferences.clone();
    preferences.mode = Mode::Overlay;
    c.set_preferences(preferences).unwrap();
    c.connect("twitch").unwrap();
    assert_eq!(c.resume_intent("twitch"), None);
}

#[test]
fn resume_that_no_longer_fits_degrades_instead_of_claiming_protection() {
    let mut c = small_disk();
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 30_000, 0);
    c.execute(command("d", Action::SetDelay { delay_ms: 15_000 }));
    let seek = c.drain_actions().pop().unwrap();
    c.applied("twitch", g, seek.revision, 15_000).unwrap();
    c.disconnect("twitch", g).unwrap();
    let g2 = c.connect("twitch").unwrap();
    c.progress(
        "twitch",
        g2,
        MediaProgress {
            latest_source_ms: 2_000,
            oldest_source_ms: 0,
            stored_bytes: 600_000,
            ..Default::default()
        },
    )
    .unwrap();
    let status = c.snapshot();
    let r = route(&status, "twitch");
    assert!(r.buffer.degraded);
    assert_eq!(r.effective_delay_ms, 0);
    assert_eq!(r.effective_mode, "degraded");
    assert!(!r.resume_build);
    let stop = c.drain_actions().pop().unwrap();
    assert_eq!(stop.generation, g2);
    assert!(matches!(stop.kind, TimelineActionKind::Stop));
    c.disconnect("twitch", g2).unwrap();
    c.connect("twitch").unwrap();
    assert_eq!(c.resume_intent("twitch").unwrap().target_ms, 15_000);
    assert!(route(&c.snapshot(), "twitch").resume_build);
}

#[test]
fn entry_budget_refuses_preparation() {
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    // 1 000 packets per second of tiny payloads: bytes fit, entries do not.
    c.progress_with_entries(
        "twitch",
        g,
        MediaProgress {
            latest_source_ms: 10_000,
            oldest_source_ms: 0,
            stored_bytes: 10_000,
            ..Default::default()
        },
        10_000,
    )
    .unwrap();
    assert_eq!(c.entry_capacity(), MAX_HISTORY_ENTRIES);
    let result = c.execute(command("big", Action::SetDelay { delay_ms: 600_000 }));
    assert!(!result.success);
    assert_eq!(result.results[0].reason.as_deref(), Some("entry_budget"));
    let ok = c.execute(command("small", Action::SetDelay { delay_ms: 60_000 }));
    assert!(ok.success);
}

#[test]
fn invalid_progress_preserves_last_entry_count() {
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 10_000, 0);
    assert!(c
        .progress_with_entries(
            "twitch",
            g,
            MediaProgress {
                latest_source_ms: 0,
                oldest_source_ms: 1,
                ..Default::default()
            },
            50_000
        )
        .is_err());
    assert!(
        c.execute(command("delay", Action::SetDelay { delay_ms: 60_000 }))
            .success
    );
}

#[test]
fn lan_secret_is_generated_valid_and_regenerable() {
    let config = Config::initial();
    let secret = config.preferences.lan_secret.clone();
    assert_eq!(secret.len(), 32);
    assert!(secret.bytes().all(|b| b.is_ascii_alphanumeric()));
    assert_ne!(Config::initial().preferences.lan_secret, secret);
    let mut c = Controller::new(config).unwrap();
    let fresh = c.regenerate_lan_secret();
    assert_ne!(fresh, secret);
    assert_eq!(c.config().preferences.lan_secret, fresh);
    // A preferences payload without the field keeps the existing secret.
    let mut value = serde_json::to_value(&c.config().preferences).unwrap();
    value.as_object_mut().unwrap().remove("lan_secret");
    let prefs: Preferences = serde_json::from_value(value).unwrap();
    c.set_preferences(prefs).unwrap();
    assert_eq!(c.config().preferences.lan_secret, fresh);
    // Invalid secrets are refused.
    let long = "a".repeat(65);
    for bad in ["short", "has-dash-0123456789", long.as_str()] {
        let mut p = c.config().preferences.clone();
        p.lan_secret = bad.to_string();
        assert!(c.set_preferences(p).is_err(), "{bad}");
    }
}

/// Statuses (SSE, command responses, diagnostics) never carry the
/// LAN secret; the configuration still saves it.
#[test]
fn status_never_serializes_the_lan_secret() {
    let config = Config::initial();
    let secret = config.preferences.lan_secret.clone();
    let mut c = Controller::new(config).unwrap();
    let status = serde_json::to_string(&c.snapshot()).unwrap();
    assert!(!status.contains(&secret) && !status.contains("lan_secret"));
    let result = c.execute(command("live", Action::GoLive));
    let result = serde_json::to_string(&result).unwrap();
    assert!(!result.contains(&secret) && !result.contains("lan_secret"));
    let saved = serde_json::to_string(c.config()).unwrap();
    assert!(saved.contains(&format!("\"lan_secret\":\"{secret}\"")));
}

#[test]
fn config_without_lan_secret_gets_one_persisted_on_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut value = serde_json::to_value(Config::initial()).unwrap();
    value["preferences"]
        .as_object_mut()
        .unwrap()
        .remove("lan_secret");
    std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    let first = Config::load_recovering(&path);
    assert!(first.config.validate().is_ok());
    let second = Config::load_recovering(&path);
    assert_eq!(
        first.config.preferences.lan_secret,
        second.config.preferences.lan_secret
    );
}

#[test]
fn unknown_fields_are_tolerated_and_not_persisted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let config = Config::initial();
    let mut value = serde_json::to_value(&config).unwrap();
    value["routes"][0]["stream_key"] = serde_json::json!("never-persisted");
    value["preferences"]["future_option"] = serde_json::json!(true);
    value["future_section"] = serde_json::json!({"a": 1});
    std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    let outcome = Config::load_recovering(&path);
    assert_eq!(outcome.warning, None);
    assert_eq!(outcome.config, config);
    outcome.config.save(&path).unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("never-persisted"));
}

#[test]
fn invalid_config_is_quarantined_and_initial_config_returned() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    std::fs::write(&path, b"{ not json").unwrap();
    let outcome = Config::load_recovering(&path);
    let warning = outcome.warning.expect("recoverable warning");
    assert!(warning.contains("config.json.bad-"), "{warning}");
    assert_eq!(outcome.config.routes, Config::initial().routes);
    assert!(!path.exists());
    let quarantined: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("config.json.bad-"))
        .collect();
    assert_eq!(quarantined.len(), 1);
    assert_eq!(
        std::fs::read(dir.path().join(&quarantined[0])).unwrap(),
        b"{ not json"
    );
    // Semantically invalid (fails validation) is quarantined too.
    let mut bad = serde_json::to_value(Config::initial()).unwrap();
    bad["preferences"]["buffer_ms"] = serde_json::json!(1);
    std::fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
    assert!(Config::load_recovering(&path).warning.is_some());
    // The strict loader keeps its previous contract.
    std::fs::write(&path, b"{ not json").unwrap();
    assert!(Config::load(&path).is_err());
    // Missing file: initial config, no warning.
    std::fs::remove_file(&path).unwrap();
    assert_eq!(Config::load_recovering(&path).warning, None);
}

#[test]
fn unreadable_config_path_is_left_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    std::fs::create_dir(&path).unwrap();
    assert!(Config::load_recovering(&path).warning.is_some());
    assert!(path.is_dir());
}

#[test]
fn config_without_preferences_gets_one_persisted_secret() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    std::fs::write(&path, b"{}").unwrap();
    let first = Config::load_recovering(&path);
    let second = Config::load_recovering(&path);
    assert_eq!(first.warning, None);
    assert_eq!(second.warning, None);
    assert_eq!(
        first.config.preferences.lan_secret,
        second.config.preferences.lan_secret
    );
}

#[test]
fn default_platforms_use_rtmps_and_cleartext_is_flagged() {
    let config = Config::initial();
    let url = |id: &str| {
        config
            .routes
            .iter()
            .find(|r| r.id == id)
            .unwrap()
            .upstream_url
            .clone()
    };
    assert_eq!(
        url("twitch"),
        "rtmps://ingest.global-contribute.live-video.net/app"
    );
    assert_eq!(url("youtube"), "rtmps://a.rtmps.youtube.com:443/live2");
    assert!(config.routes.iter().all(|r| !r.is_cleartext()));
    let mut legacy = config.routes[0].clone();
    legacy.upstream_url = "rtmp://live.twitch.tv/app".into();
    assert!(Config::validate_route(&legacy).is_ok());
    assert!(legacy.is_cleartext());
    let mut c = Controller::new(Config::initial()).unwrap();
    c.save_route(legacy).unwrap();
    assert!(route(&c.snapshot(), "twitch").cleartext_transport);
}

#[test]
fn stream_key_in_server_path_is_refused() {
    let mut r = Config::initial().routes[0].clone();
    for bad in [
        "rtmp://live.twitch.tv/app/live_123456789_AbCdEfGhIjKlMnOpQrStUv",
        "rtmps://a.rtmps.youtube.com/live2/x7k2-9mfp-3d1q-ab4c-8hz0",
        "rtmp://example.com/live/sk_us-west-2_aB3dE5fG7hI9",
        "rtmp://example.com/app/Q2xhdWRlS2V5U2VjcmV0MTIzNDU2",
    ] {
        r.upstream_url = bad.into();
        let error = Config::validate_route(&r).unwrap_err().to_string();
        assert!(error.contains("stream key"), "{bad}: {error}");
    }
    for good in [
        "rtmps://ingest.global-contribute.live-video.net/app",
        "rtmps://a.rtmps.youtube.com:443/live2",
        "rtmp://127.0.0.1/test",
        "rtmps://live.restream.io/live",
        "rtmp://example.com/my-company-streaming-server/live",
        "rtmp://example.com/2024-conference-live",
    ] {
        r.upstream_url = good.into();
        assert!(Config::validate_route(&r).is_ok(), "{good}");
    }
}

fn warning(code: &str, severity: WarningSeverity) -> RouteWarning {
    RouteWarning {
        code: code.into(),
        severity,
        detail: format!("{code} detail"),
        params: [("interval_ms".to_string(), serde_json::json!(5000))]
            .into_iter()
            .collect(),
    }
}

/// C-3/K5: stream diagnostics are published only when they change, never for
/// a disconnected route nor by a superseded session.
#[test]
fn route_warnings_publish_only_on_change_and_vanish_on_disconnect() {
    let mut c = controller(Mode::Instant);
    let generation = c.connect("twitch").unwrap();
    assert!(c.snapshot().routes[0].warnings.is_empty());
    let warnings = vec![warning("keyframe_interval", WarningSeverity::Warning)];
    let before = c.snapshot().sequence;
    assert!(c
        .set_warnings("twitch", generation, warnings.clone())
        .unwrap());
    let published = c.snapshot();
    assert_eq!(published.sequence, before + 1);
    assert_eq!(published.routes[0].warnings, warnings);
    // Unchanged: no new status sequence, so no SSE event.
    assert!(!c
        .set_warnings("twitch", generation, warnings.clone())
        .unwrap());
    assert_eq!(c.snapshot().sequence, before + 1);
    // A superseded session cannot write.
    assert!(matches!(
        c.set_warnings("twitch", generation + 1, vec![]),
        Err(CoreError::StaleSession)
    ));
    // Cleared once the stream is fixed.
    assert!(c.set_warnings("twitch", generation, vec![]).unwrap());
    assert!(c.snapshot().routes[0].warnings.is_empty());
    c.set_warnings("twitch", generation, warnings.clone())
        .unwrap();
    c.disconnect("twitch", generation).unwrap();
    assert!(c.snapshot().routes[0].warnings.is_empty());
    assert!(c
        .set_warnings("twitch", generation, warnings.clone())
        .is_err());
    let next = c.connect("twitch").unwrap();
    assert!(c.snapshot().routes[0].warnings.is_empty());
    c.set_warnings("twitch", next, warnings).unwrap();
    let json = serde_json::to_value(&c.snapshot().routes[0]).unwrap();
    assert_eq!(json["warnings"][0]["code"], "keyframe_interval");
    assert_eq!(json["warnings"][0]["severity"], "warning");
    assert_eq!(json["warnings"][0]["params"]["interval_ms"], 5000);
}

/// Older engines omit `warnings`: clients deserialize it as empty.
#[test]
fn route_status_without_warnings_deserializes_as_empty() {
    let mut value = serde_json::to_value(&controller(Mode::Instant).snapshot().routes[0]).unwrap();
    value.as_object_mut().unwrap().remove("warnings");
    value.as_object_mut().unwrap().remove("bandwidth_test");
    let status: RouteStatus = serde_json::from_value(value).unwrap();
    assert!(status.warnings.is_empty());
    assert!(!status.bandwidth_test);
}

/// Route "twitch" of an instant/overlay controller with `delay` applied
/// (output at `latest - delay`).
fn protected(mode: Mode, delay: u64) -> (Controller, u64) {
    let mut c = controller(mode);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 60_000, 0);
    assert!(
        c.execute(command("protect", Action::SetDelay { delay_ms: delay }))
            .success
    );
    if mode == Mode::Overlay {
        progress(&mut c, g, 60_000 + delay, 0);
    }
    let seek = c.drain_actions().pop().expect("seek");
    let latest = if mode == Mode::Overlay {
        60_000 + delay
    } else {
        60_000
    };
    c.applied("twitch", g, seek.revision, latest - delay)
        .unwrap();
    assert_eq!(route(&c.snapshot(), "twitch").effective_delay_ms, delay);
    (c, g)
}

#[test]
fn dump_skips_forward_and_instant_mode_keeps_the_reduced_delay() {
    let (mut c, g) = protected(Mode::Instant, 30_000);
    let result = c.execute(command("dump", Action::Dump { seconds: 10 }));
    assert!(result.success, "{:?}", result.results);
    let dump = c.drain_actions().pop().unwrap();
    assert!(matches!(
        dump.kind,
        TimelineActionKind::Dump {
            skip_ms: 10_000,
            delay_ms: 30_000
        }
    ));
    assert_eq!(
        route(&c.snapshot(), "twitch").effective_mode,
        "transitioning"
    );
    // A second dump while the first one is in flight is refused.
    let again = c.execute(command("dump-2", Action::Dump { seconds: 5 }));
    assert_eq!(
        again.results[0].reason.as_deref(),
        Some("transition_in_progress")
    );
    // GOP rounding: the engine resumed on the keyframe at 40.5 s (>= 30 + 10).
    c.applied("twitch", g, dump.revision, 40_500).unwrap();
    let status = route(&c.snapshot(), "twitch").clone();
    assert_eq!(status.effective_delay_ms, 19_500);
    assert_eq!(status.desired_delay_ms, 19_500);
    assert_eq!(status.effective_mode, "instant_delayed");
    // Instant mode never rebuilds by replaying the cut content.
    progress(&mut c, g, 120_000, 0);
    assert!(c.drain_actions().is_empty());
}

#[test]
fn dump_in_overlay_mode_rebuilds_the_target_behind_the_overlay() {
    let (mut c, g) = protected(Mode::Overlay, 30_000);
    assert!(
        c.execute(command("dump", Action::Dump { seconds: 10 }))
            .success
    );
    let dump = c.drain_actions().pop().unwrap();
    c.applied("twitch", g, dump.revision, 70_000).unwrap();
    let status = route(&c.snapshot(), "twitch").clone();
    assert_eq!(status.effective_delay_ms, 20_000);
    assert_eq!(status.desired_delay_ms, 30_000);
    assert_eq!(status.effective_mode, "building_delay");
    // With a smaller preference the retention is the target.
    let mut preferences = c.config().preferences.clone();
    preferences.buffer_ms = 1_000;
    c.set_preferences(preferences).unwrap();
    assert_eq!(c.route_retention_ms("twitch"), 30_000);
    progress(&mut c, g, 110_000, 0);
    assert!(
        c.drain_actions().is_empty(),
        "rebuild waits the whole target"
    );
    progress(&mut c, g, 120_000, 0);
    let seek = c.drain_actions().pop().unwrap();
    assert!(matches!(
        seek.kind,
        TimelineActionKind::Seek {
            target_source_ms: 90_000,
            requested_delay_ms: 30_000
        }
    ));
}

#[test]
fn dump_refusals_are_explicit() {
    // No route connected.
    let mut c = controller(Mode::Instant);
    let r = c.execute(command("d0", Action::Dump { seconds: 5 }));
    assert_eq!(r.reason.as_deref(), Some("stream_disconnected"));
    // Out of range.
    let (mut c, _) = protected(Mode::Instant, 15_000);
    for (id, seconds) in [("zero", 0), ("huge", 601)] {
        let r = c.execute(command(id, Action::Dump { seconds }));
        assert!(!r.success);
        assert_eq!(r.reason.as_deref(), Some("invalid_dump"));
    }
    // N >= effective delay: refused, never a silent live return.
    for (id, seconds) in [("equal", 15), ("over", 20)] {
        let r = c.execute(command(id, Action::Dump { seconds }));
        assert!(!r.success);
        assert_eq!(r.results[0].reason.as_deref(), Some("dump_exceeds_delay"));
    }
    assert!(c.drain_actions().is_empty());
    // Explicitly selected disconnected route.
    let r = c.execute(Command {
        id: "kick".into(),
        route_ids: Some(vec!["kick".into()]),
        action: Action::Dump { seconds: 1 },
    });
    assert_eq!(r.results[0].reason.as_deref(), Some("stream_disconnected"));
    // Delay 0.
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 60_000, 0);
    let r = c.execute(command("live-dump", Action::Dump { seconds: 1 }));
    assert_eq!(r.results[0].reason.as_deref(), Some("no_active_delay"));
    assert!(c.drain_actions().is_empty());
}

#[test]
fn dump_is_idempotent() {
    let (mut c, _) = protected(Mode::Instant, 30_000);
    let first = c.execute(command("dump", Action::Dump { seconds: 10 }));
    assert_eq!(c.drain_actions().len(), 1);
    let retry = c.execute(command("dump", Action::Dump { seconds: 10 }));
    assert_eq!(first.success, retry.success);
    assert!(c.drain_actions().is_empty());
    let conflict = c.execute(command("dump", Action::Dump { seconds: 5 }));
    assert_eq!(conflict.reason.as_deref(), Some("command_id_conflict"));
}

#[test]
fn panic_freezes_the_live_return_and_is_idempotent() {
    let (mut c, g) = protected(Mode::Instant, 15_000);
    assert!(c.execute(command("panic", Action::Panic)).success);
    let panic = c.drain_actions().pop().unwrap();
    assert!(matches!(panic.kind, TimelineActionKind::Panic));
    let status = route(&c.snapshot(), "twitch").clone();
    assert_eq!(status.desired_delay_ms, 0);
    assert_eq!(status.effective_mode, "transitioning");
    assert!(c.execute(command("panic", Action::Panic)).success);
    assert!(c.drain_actions().is_empty(), "retry must not replay");
    c.applied("twitch", g, panic.revision, 59_990).unwrap();
    assert_eq!(c.snapshot().effective_mode, "live");
    // Already live: an ordinary live return, nothing to freeze.
    assert!(c.execute(command("panic-2", Action::Panic)).success);
    assert!(matches!(
        c.drain_actions().pop().unwrap().kind,
        TimelineActionKind::Live
    ));
}

#[test]
fn panic_drops_the_resume_intent() {
    let (mut c, g) = protected(Mode::Instant, 15_000);
    c.disconnect("twitch", g).unwrap();
    assert!(c.resume_intent("twitch").is_some());
    assert!(c.execute(command("panic", Action::Panic)).success);
    assert!(c.resume_intent("twitch").is_none());
    c.connect("twitch").unwrap();
    assert_eq!(route(&c.snapshot(), "twitch").desired_delay_ms, 0);
}

#[test]
fn dump_and_panic_parse_from_json() {
    let dump: Command =
        serde_json::from_str(r#"{"id":"a","action":"dump","seconds":10,"route_ids":["twitch"]}"#)
            .unwrap();
    assert_eq!(dump.action, Action::Dump { seconds: 10 });
    let panic: Command = serde_json::from_str(r#"{"id":"b","action":"panic"}"#).unwrap();
    assert_eq!(panic.action, Action::Panic);
}

/// `set_mode` is the global `preferences.mode`, which every route's
/// state reads (`instant_delayed`/`delayed`, dump, K1 intent). A mode change
/// therefore resets every connected route to live, `route_ids` and group
/// included or not, so no route keeps a delay built under the other mode.
#[test]
fn set_mode_is_global_and_returns_every_connected_route_to_live() {
    let mut c = controller(Mode::Instant);
    enable_custom(&mut c);
    let mut custom = c
        .config()
        .routes
        .iter()
        .find(|r| r.id == "custom")
        .unwrap()
        .clone();
    custom.include_in_group = false;
    c.save_route(custom).unwrap();
    let twitch = c.connect("twitch").unwrap();
    let custom = c.connect("custom").unwrap();
    progress(&mut c, twitch, 60_000, 0);
    c.progress(
        "custom",
        custom,
        MediaProgress {
            latest_source_ms: 60_000,
            oldest_source_ms: 0,
            bytes_received: 1000,
            bytes_sent: 1000,
            stored_bytes: 1000,
        },
    )
    .unwrap();
    // Only the route outside the group is delayed.
    let delay = Command {
        route_ids: Some(vec!["custom".into()]),
        ..command("delay", Action::SetDelay { delay_ms: 15_000 })
    };
    let result = c.execute(delay);
    assert!(result.success, "{result:?}");
    let seek = c.drain_actions().pop().expect("seek");
    c.applied("custom", custom, seek.revision, 45_000).unwrap();
    assert_eq!(route(&c.snapshot(), "custom").state, "instant_delayed");
    let set_mode = Command {
        route_ids: Some(vec!["twitch".into()]),
        ..command(
            "mode",
            Action::SetMode {
                mode: Mode::Overlay,
            },
        )
    };
    let result = c.execute(set_mode);
    assert!(result.success);
    assert!(
        result.results.is_empty(),
        "no per-route selection is applied"
    );
    assert_eq!(c.config().preferences.mode, Mode::Overlay);
    // Each connected route gets its live return, and no
    // delay intent survives the mode change.
    let mut live: Vec<String> = c
        .drain_actions()
        .into_iter()
        .filter(|a| matches!(a.kind, TimelineActionKind::Live))
        .map(|a| a.route_id)
        .collect();
    live.sort();
    assert_eq!(live, ["custom", "twitch"]);
    assert_eq!(c.resume_intent("custom"), None);
    assert_eq!(c.resume_intent("twitch"), None);
    for id in ["twitch", "custom"] {
        let status = c.snapshot();
        let route = route(&status, id);
        assert_eq!(route.desired_delay_ms, 0, "{id}");
        assert_ne!(
            route.state, "delayed",
            "{id} kept a delay across the mode change"
        );
    }
}

/// SEC7 (a stream key pasted in the server URL) is refused when a route
/// is written, but an older saved route that trips the heuristic only
/// disables that route at load, with a warning; the rest of the file
/// (other routes, preferences, LAN secret) is kept, never quarantined.
#[test]
fn saved_route_with_a_key_like_path_is_disabled_not_quarantined() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut config = Config::initial();
    config.preferences.buffer_ms = 42_000;
    let secret = config.preferences.lan_secret.clone();
    let custom = config.routes.iter_mut().find(|r| r.id == "custom").unwrap();
    custom.enabled = true;
    custom.upstream_url = "rtmp://example.com/app/live_123456789_AbCdEfGhIjKlMnOpQrStUv".into();
    custom.name = "Legacy".into();
    std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    let outcome = Config::load_recovering(&path);
    let warning = outcome.warning.expect("the disabled route is reported");
    assert!(warning.contains("custom"), "{warning}");
    assert!(warning.contains("stream key"), "{warning}");
    assert!(
        !warning.contains("live_123456789"),
        "never echo the key: {warning}"
    );
    let loaded = outcome.config;
    assert_eq!(loaded.preferences.buffer_ms, 42_000);
    assert_eq!(loaded.preferences.lan_secret, secret);
    let route = loaded.routes.iter().find(|r| r.id == "custom").unwrap();
    assert!(!route.enabled, "the suspicious route is disabled");
    assert_eq!(route.name, "Legacy");
    assert_eq!(loaded.routes.len(), config.routes.len());
    assert!(path.exists(), "the file is not quarantined");
    assert!(std::fs::read_dir(dir.path()).unwrap().all(|e| !e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .contains(".bad-")));
    // The disabled state is saved and the rest of the controller works.
    let mut controller = Controller::new(loaded.clone()).unwrap();
    assert!(loaded.save(&path).is_ok());
    let mut twitch = loaded.routes[0].clone();
    twitch.name = "Twitch main".into();
    controller.save_route(twitch).unwrap();
    // Writing the route keeps refusing the key-like path (SEC7 at write).
    let mut rewrite = route.clone();
    rewrite.enabled = true;
    // Writing a key-like path is refused (SEC7 at write).
    rewrite.upstream_url = "rtmp://example.com/app/live_123456789_AbCdEfGhIjKlMnOpQrStUv".into();
    let error = controller.save_route(rewrite).unwrap_err().to_string();
    assert!(error.contains("stream key"), "{error}");
}

/// SEC7 at load: a key-like server path disables the route (enabled or not)
/// with a warning that never echoes it; the URL is not rewritten.
#[test]
fn saved_key_like_path_disables_route_without_rewriting_url() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut config = Config::initial();
    let key = "live_123456789_AbCdEfGhIjKlMnOpQrStUv";
    for (index, route) in config.routes.iter_mut().take(2).enumerate() {
        route.enabled = index == 0;
        route.upstream_url = format!("rtmp://example.com/app/{key}");
    }
    let ids: Vec<String> = config.routes.iter().take(2).map(|r| r.id.clone()).collect();
    std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    let outcome = Config::load_recovering(&path);
    let warning = outcome.warning.expect("the removed key is reported");
    assert!(!warning.contains(key), "never echo the key: {warning}");
    for id in &ids {
        assert!(warning.contains(id.as_str()), "{warning}");
        let route = outcome.config.routes.iter().find(|r| &r.id == id).unwrap();
        assert!(!route.enabled);
        assert_eq!(
            route.upstream_url,
            format!("rtmp://example.com/app/{key}"),
            "{id}"
        );
    }
}

/// A route still live while a delay is built never reports its
/// transport latency as an applied delay; only `applied` sets one.
#[test]
fn live_latency_during_building_is_not_an_effective_delay() {
    let mut c = controller(Mode::Overlay);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 60_000, 0);
    assert!(
        c.execute(command("thirty", Action::SetDelay { delay_ms: 30_000 }))
            .success
    );
    assert!(c.drain_actions().is_empty());
    // Live output 1.5 s behind the source (pipeline jitter).
    c.observed_output("twitch", g, 58_500).unwrap();
    let status = route(&c.snapshot(), "twitch").clone();
    assert_eq!(status.effective_delay_ms, 0, "{status:?}");
    assert_eq!(status.actual_latency_ms, 1_500);
    // Still live: a smaller delay keeps waiting behind the overlay.
    progress(&mut c, g, 60_200, 0);
    assert!(
        c.execute(command("fifteen", Action::SetDelay { delay_ms: 15_000 }))
            .success
    );
    assert!(
        c.drain_actions().is_empty(),
        "seeked without waiting behind the overlay"
    );
    // No dump of a live stream.
    let dump = c.execute(command("dump", Action::Dump { seconds: 1 }));
    assert_eq!(
        dump.results[0].reason.as_deref(),
        Some("no_active_delay"),
        "{dump:?}"
    );
}

/// History shrinking below the active delay while a panic or a
/// go-live waits for its live keyframe neither invalidates that live return
/// nor stops the output; once degraded, ticks do not queue more stops.
#[test]
fn shrinking_history_does_not_sabotage_a_live_return() {
    for action in [Action::Panic, Action::GoLive] {
        let (mut c, g) = protected(Mode::Instant, 30_000);
        assert!(c.execute(command("live", action.clone())).success);
        let live = c.drain_actions().pop().unwrap();
        progress(&mut c, g, 61_000, 33_500);
        assert!(
            c.drain_actions().is_empty(),
            "{action:?}: live return replaced"
        );
        c.applied("twitch", g, live.revision, 61_000).unwrap();
        assert_eq!(route(&c.snapshot(), "twitch").effective_mode, "live");
    }
    let (mut c, g) = protected(Mode::Instant, 30_000);
    progress(&mut c, g, 61_000, 33_500);
    let stops = c.drain_actions();
    assert_eq!(stops.len(), 1);
    assert!(matches!(stops[0].kind, TimelineActionKind::Stop));
    let revision = route(&c.snapshot(), "twitch").revision;
    progress(&mut c, g, 61_100, 33_600);
    progress(&mut c, g, 61_200, 33_700);
    assert!(c.drain_actions().is_empty(), "stop queued on every tick");
    assert_eq!(route(&c.snapshot(), "twitch").revision, revision);
}

/// A Stop that never completed must not disable the protection for the rest
/// of the session: once a new delay is chosen, a new lack of history stops
/// the output again.
#[test]
fn stop_flag_is_reset_when_a_new_delay_is_chosen() {
    let (mut c, g) = protected(Mode::Instant, 30_000);
    progress(&mut c, g, 61_000, 33_500);
    let stops = c.drain_actions();
    assert!(matches!(stops[0].kind, TimelineActionKind::Stop));
    // The Stop never succeeded: the output still plays its 30 s delay.
    assert!(c.execute(command("live", Action::GoLive)).success);
    c.drain_actions();
    // Refused as degraded, but the missing history is detected at once.
    c.execute(command("again", Action::SetDelay { delay_ms: 30_000 }));
    let again = c.drain_actions();
    assert!(
        again
            .iter()
            .any(|a| matches!(a.kind, TimelineActionKind::Stop)),
        "the protection must work again: {again:?}"
    );
}

/// An instant-mode dump acknowledged with the engine's fresh live
/// edge keeps the delay it really leaves, even when the last progress tick
/// is older than the resumed keyframe.
#[test]
fn dump_applied_with_a_stale_progress_keeps_the_remaining_delay() {
    let (mut c, g) = protected(Mode::Instant, 2_000);
    assert!(
        c.execute(command("dump", Action::Dump { seconds: 1 }))
            .success
    );
    let dump = c.drain_actions().pop().unwrap();
    // Last tick reported 60 000; a burst brought the source to 61 050.
    c.applied_at("twitch", g, dump.revision, 60_050, 61_050)
        .unwrap();
    let status = route(&c.snapshot(), "twitch").clone();
    assert_eq!(status.effective_delay_ms, 1_000, "{status:?}");
    assert_eq!(status.desired_delay_ms, 1_000, "{status:?}");
    assert_eq!(status.effective_mode, "instant_delayed");
}

/// A temporary file left by an earlier save (crash, failed cleanup,
/// reused process id) never blocks later saves.
#[test]
fn leftover_temporary_file_does_not_block_saves() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let leftover = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&leftover, b"leftover").unwrap();
    Config::initial()
        .save(&path)
        .expect("save despite a leftover");
    assert_eq!(Config::load(&path).unwrap().routes.len(), 6);
}

/// A leading space does not hide a clear-text upstream from SEC1,
/// and a written route refuses surrounding whitespace.
#[test]
fn cleartext_detection_follows_the_parsed_scheme() {
    let mut route = Config::initial().routes[0].clone();
    route.upstream_url = " rtmp://live.twitch.tv/app".into();
    assert!(route.is_cleartext());
    assert!(Config::validate_route(&route).is_err());
    route.upstream_url = "rtmps://live.twitch.tv/app ".into();
    assert!(!route.is_cleartext());
    assert!(Config::validate_route(&route).is_err());
}

/// Classic four-group YouTube keys (19 characters) trip SEC7.
#[test]
fn four_group_youtube_key_is_refused() {
    let mut route = Config::initial().routes[3].clone();
    route.upstream_url = "rtmps://a.rtmps.youtube.com/live2/x7k2-9mfp-3d1q-ab4c".into();
    assert!(Config::validate_route(&route).is_err());
    route.upstream_url = "rtmp://example.com/conference2024-live".into();
    assert!(Config::validate_route(&route).is_ok());
}

/// `report_progress` samples the output position before it takes the
/// controller lock; the playback may apply a Seek in between. That stale
/// observation (the live edge, measured before the seek) arrives after
/// `applied` and must never turn the applied delay back into a live output:
/// once fresh observations arrive the route reports its real delay.
#[test]
fn stale_live_observation_after_applied_seek_never_sticks_live() {
    let mut c = controller(Mode::Instant);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 10_000, 0);
    // go_live -> live applied on the live-edge keyframe.
    c.execute(command("live", Action::GoLive));
    let live = c.drain_actions().pop().unwrap();
    c.applied("twitch", g, live.revision, 10_000).unwrap();
    c.observed_output("twitch", g, 10_000).unwrap();
    assert_eq!(route(&c.snapshot(), "twitch").effective_delay_ms, 0);
    // set_delay 2000 ms with the buffer ready: the Seek is emitted at once.
    progress(&mut c, g, 10_100, 0);
    assert!(
        c.execute(command("delay", Action::SetDelay { delay_ms: 2_000 }))
            .success
    );
    let seek = c.drain_actions().pop().unwrap();
    assert!(matches!(seek.kind, TimelineActionKind::Seek { .. }));
    // The playback writes the seek keyframe and applies it...
    c.applied_at("twitch", g, seek.revision, 8_000, 10_150)
        .unwrap();
    assert_eq!(route(&c.snapshot(), "twitch").effective_delay_ms, 2_150);
    // ...then the ingest reports what it sampled before the seek: live edge.
    progress(&mut c, g, 10_100, 0);
    c.observed_output("twitch", g, 10_100).unwrap();
    // Fresh observations: the output really is ~2 s behind the source.
    for tick in 1..=5u64 {
        let latest = 10_100 + tick * 100;
        progress(&mut c, g, latest, 0);
        c.observed_output("twitch", g, latest - 2_100).unwrap();
    }
    let status = c.snapshot();
    let r = route(&status, "twitch");
    assert!(!status.transition_in_progress, "{r:?}");
    assert_eq!(r.desired_delay_ms, 2_000);
    assert!(
        r.effective_delay_ms >= 1_800,
        "delay requested and applied but reported live: {r:?}"
    );
    assert_ne!(r.effective_mode, "live");
}

// Live test 2026-11-28: raising an applied overlay delay (30 s → 45 s) sought
// back at once and re-sent 15 s viewers had already seen. The extra time is
// now built behind the overlay, like a first delay; lowering stays immediate.
#[test]
fn raising_an_applied_overlay_delay_replays_only_overlay_content() {
    let mut c = controller(Mode::Overlay);
    let g = c.connect("twitch").unwrap();
    progress(&mut c, g, 60_000, 0);
    c.execute(command("d30", Action::SetDelay { delay_ms: 30_000 }));
    assert!(c.drain_actions().is_empty());
    progress(&mut c, g, 90_000, 0);
    let seek = c.drain_actions().pop().unwrap();
    c.applied("twitch", g, seek.revision, 60_000).unwrap();
    assert_eq!(c.snapshot().effective_delay_ms, 30_000);

    assert!(
        c.execute(command("d45", Action::SetDelay { delay_ms: 45_000 }))
            .success
    );
    assert!(
        c.drain_actions().is_empty(),
        "no seek before the overlay covers the replay"
    );
    assert_eq!(
        c.snapshot().effective_delay_ms,
        30_000,
        "the applied delay stays protected"
    );
    progress(&mut c, g, 134_000, 0);
    assert!(c.drain_actions().is_empty());
    progress(&mut c, g, 135_000, 0);
    let seek = c.drain_actions().pop().unwrap();
    match seek.kind {
        TimelineActionKind::Seek {
            target_source_ms,
            requested_delay_ms,
        } => {
            assert_eq!(requested_delay_ms, 45_000);
            assert!(
                target_source_ms >= 90_000,
                "replay starts after the overlay appeared"
            );
        }
        _ => panic!("expected a seek"),
    }
    c.applied("twitch", g, seek.revision, 90_000).unwrap();

    c.execute(command("d15", Action::SetDelay { delay_ms: 15_000 }));
    assert!(
        matches!(
            c.drain_actions().pop().unwrap().kind,
            TimelineActionKind::Seek {
                requested_delay_ms: 15_000,
                ..
            }
        ),
        "lowering a delay needs no overlay wait"
    );
}
