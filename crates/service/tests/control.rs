use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use open_delay_core::{Config, Controller, DiskHistory, SecretStore};
use open_delay_service::{api, start, start_from_disk, EditError, Service};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{broadcast, watch},
};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

fn local_service(dir: &std::path::Path) -> Service {
    let config = Config::initial();
    let (events, _) = broadcast::channel(8);
    let (wake, _) = watch::channel(0);
    Service {
        controller: Arc::new(Mutex::new(Controller::new(config).unwrap())),
        history: Arc::new(
            open_delay_service::engine::History::new(
                // Unique per service: a History dropped on a runtime thread
                // removes its ring once its writer ends, not at once.
                DiskHistory::new(
                    dir.join(format!("test-{}.ring", uuid::Uuid::new_v4().simple())),
                    1024 * 1024,
                    4096,
                )
                .unwrap(),
            )
            .unwrap(),
        ),
        token: Arc::new("test-token".into()),
        config_path: Arc::new(dir.join("config.json")),
        ui_dir: Arc::new(dir.into()),
        events,
        wake,
        shutdown: CancellationToken::new(),
        api_port: 49155,
        rtmp_port: 49156,
        overlay: Arc::new(Mutex::new(
            open_delay_service::overlay::OverlayControl::load(dir.join("overlay.json")).unwrap(),
        )),
        diagnostics: Arc::new(Mutex::new(std::collections::VecDeque::new())),
        lan: Default::default(),
        twitch: Default::default(),
        metrics: Default::default(),
        desktop: Default::default(),
        secrets: Arc::new(open_delay_core::MemorySecretStore::default()),
        mirror_session_keys: Arc::default(),
        persist_lan_secret_in_config: true,
        logger: Arc::new(open_delay_service::logging::FileLogger::disabled()),
        summary: Arc::new(open_delay_service::summary::StreamTracker::in_memory()),
    }
}
fn request(path: &str) -> axum::http::request::Builder {
    Request::builder()
        .uri(path)
        .header("Host", "127.0.0.1:49155")
}

#[test]
fn service_snapshot_exposes_running_engine_version() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    assert_eq!(
        service.snapshot().unwrap()["version"],
        env!("CARGO_PKG_VERSION")
    );
}

#[tokio::test]
async fn session_auth_origin_and_overlay_redaction() {
    let dir = tempfile::tempdir().unwrap();
    let s = local_service(dir.path());
    let router = api::router(s);
    for origin in [None, Some("https://evil.example")] {
        let mut req = request("/api/v1/session");
        if let Some(origin) = origin {
            req = req.header("Origin", origin);
        }
        assert_eq!(
            router
                .clone()
                .oneshot(req.body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    let response = router
        .clone()
        .oneshot(
            request("/api/v1/session")
                .header("Sec-Fetch-Site", "same-origin")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value: serde_json::Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(value["token"], "test-token");
    let response = router
        .clone()
        .oneshot(
            request("/api/v1/session")
                .header("Origin", "http://tauri.localhost")
                .header("Sec-Fetch-Site", "cross-site")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "Bundled Tauri window is a trusted explicit origin"
    );
    assert_eq!(
        response.headers()["Access-Control-Allow-Origin"],
        "http://tauri.localhost"
    );
    assert_eq!(
        router
            .clone()
            .oneshot(
                request("/api/v1/overlay-status")
                    .header("Sec-Fetch-Site", "cross-site")
                    .body(Body::empty())
                    .unwrap()
            )
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        router
            .clone()
            .oneshot(request("/api/v1/routes").body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let response = router
        .oneshot(
            request("/api/v1/overlay-status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    for forbidden in ["hotkeys", "upstream_url", "token", "preferences", "routes"] {
        assert!(!text.contains(forbidden));
    }
}

/// Saturating the public quota (health, unauthenticated) never
/// blocks the desktop window's controls: the CORS preflight WebView2 sends
/// before `POST /api/v1/commands` (it carries no token) is not charged to it.
#[tokio::test]
async fn unauthenticated_rate_limit_cannot_exhaust_control_commands() {
    let dir = tempfile::tempdir().unwrap();
    let s = local_service(dir.path());
    let router = api::router(s);
    let mut limited = false;
    for _ in 0..150 {
        let response = router
            .clone()
            .oneshot(request("/api/v1/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        limited |= response.status() == StatusCode::TOO_MANY_REQUESTS;
    }
    assert!(limited, "the public quota must be saturated for this test");
    let preflight = router
        .clone()
        .oneshot(
            request("/api/v1/commands")
                .method("OPTIONS")
                .header("Origin", TAURI)
                .header("Access-Control-Request-Method", "POST")
                .header(
                    "Access-Control-Request-Headers",
                    "content-type,x-opendelay-token",
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
    assert_eq!(preflight.headers()["Access-Control-Allow-Origin"], TAURI);
    assert!(preflight.headers()["Access-Control-Allow-Headers"]
        .to_str()
        .unwrap()
        .contains("X-OpenDelay-Token"));
    assert!(preflight.headers().contains_key("Access-Control-Max-Age"));
    let response = router
        .clone()
        .oneshot(
            authenticated("/api/v1/commands")
                .method("POST")
                .header("Origin", TAURI)
                .header("Content-Type", "application/json")
                .body(Body::from(r#"{"id":"i11","action":"panic"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = router
        .oneshot(authenticated("/api/v1/routes").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}
const TAURI: &str = "http://tauri.localhost";

/// A refusal answered by the guard (401 stale token, 429 quota,
/// 204 preflight) to an allowed origin carries CORS, or WebView2/fetch hides
/// it behind a `TypeError` and the window never renews its session; every
/// guard answer carries the security headers.
#[tokio::test]
async fn guard_refusals_carry_cors_and_security_headers() {
    let dir = tempfile::tempdir().unwrap();
    let router = api::router(local_service(dir.path()));
    let secured = |response: &axum::response::Response, what: &str| {
        let headers = response.headers();
        assert_eq!(headers["Cache-Control"], "no-store", "{what}");
        assert_eq!(headers["X-Content-Type-Options"], "nosniff", "{what}");
        assert_eq!(headers["X-Frame-Options"], "DENY", "{what}");
        assert!(
            headers.contains_key("Content-Security-Policy"),
            "{what}: no CSP"
        );
    };
    let stale = router
        .clone()
        .oneshot(
            request("/api/v1/status")
                .header("Origin", TAURI)
                .header("X-OpenDelay-Token", "token-of-a-previous-engine")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(stale.headers()["Access-Control-Allow-Origin"], TAURI);
    secured(&stale, "401");
    let preflight = router
        .clone()
        .oneshot(
            request("/api/v1/status")
                .method("OPTIONS")
                .header("Origin", TAURI)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
    secured(&preflight, "204 preflight");
    let mut limited = None;
    for _ in 0..150 {
        let response = router
            .clone()
            .oneshot(
                request("/api/v1/health")
                    .header("Origin", TAURI)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            limited = Some(response);
            break;
        }
    }
    let limited = limited.expect("the public quota must refuse");
    assert_eq!(limited.headers()["Access-Control-Allow-Origin"], TAURI);
    secured(&limited, "429");
    // A refused origin gets no CORS grant, but the security headers.
    let foreign = router
        .oneshot(
            request("/api/v1/status")
                .header("Origin", "https://evil.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    assert!(!foreign
        .headers()
        .contains_key("Access-Control-Allow-Origin"));
    secured(&foreign, "403");
}

/// An unknown command field (a typo of `route_ids`, `delay` for
/// `delay_ms`) is refused instead of widening the command to every route or
/// applying the default delay.
#[tokio::test]
async fn unknown_command_fields_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let app = api::router(service.clone());
    let before = service.lock_controller().snapshot();
    for (body, field) in [
        (
            r#"{"id":"1","action":"panic","route_id":["twitch"]}"#,
            "route_id",
        ),
        (
            r#"{"id":"2","action":"toggle_delay","delay":60000}"#,
            "delay",
        ),
        (r#"{"id":"3","action":"go_live","seconds":5}"#, "seconds"),
    ] {
        let (status, _, value) = send(&app, "POST", "/api/v1/commands", JSON, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {value}");
        assert_eq!(value["reason"], "invalid_command", "{body}");
        assert!(
            value["detail"].as_str().is_some_and(|d| d.contains(field)),
            "{value}"
        );
    }
    assert_eq!(
        serde_json::to_value(service.lock_controller().snapshot()).unwrap(),
        serde_json::to_value(before).unwrap(),
        "nothing executed"
    );
    // Documented shapes stay accepted, `route_ids: null` included.
    for body in [
        r#"{"id":"4","action":"toggle_delay"}"#,
        r#"{"id":"5","action":"go_live","route_ids":null}"#,
        r#"{"id":"6","action":"dump","seconds":2,"route_ids":["twitch"]}"#,
        r#"{"id":"7","action":"set_mode","mode":"overlay"}"#,
    ] {
        let (status, _, value) = send(&app, "POST", "/api/v1/commands", JSON, body).await;
        assert_eq!(status, StatusCode::OK, "{body}: {value}");
    }
}

/// An empty `If-Match` or body `revision` is a stale revision
/// (409), a non-string `revision` a malformed body (400); neither turns into
/// an unconditional write.
#[tokio::test]
async fn empty_or_mistyped_revisions_are_not_unconditional() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let app = api::router(service.clone());
    let config = service.lock_controller().config().clone();
    let mut body = api_preferences(&config.preferences);
    body["buffer_ms"] = 5000.into();
    for if_match in ["", "\"\""] {
        let response = app
            .clone()
            .oneshot(
                authenticated("/api/v1/preferences")
                    .method("POST")
                    .header("Content-Type", "application/json")
                    .header("If-Match", if_match)
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::CONFLICT,
            "If-Match {if_match:?}"
        );
    }
    let mut empty = body.clone();
    empty["revision"] = "".into();
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/preferences",
        JSON,
        &empty.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{value}");
    for revision in [
        serde_json::json!(5),
        serde_json::json!(null),
        serde_json::json!({}),
    ] {
        let mut mistyped = body.clone();
        mistyped["revision"] = revision.clone();
        let (status, _, value) = send(
            &app,
            "POST",
            "/api/v1/preferences",
            JSON,
            &mistyped.to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{revision}: {value}");
        assert_eq!(value["reason"], "invalid_body");
    }
    assert_eq!(
        service.lock_controller().config(),
        &config,
        "nothing written"
    );
}

/// An unreadable `overlay.json` is moved aside with a visible
/// warning instead of preventing the whole engine from starting.
#[tokio::test]
async fn invalid_overlay_settings_do_not_block_startup() {
    let dir = tempfile::tempdir().unwrap();
    let invalid = b"{ not overlay settings";
    std::fs::write(dir.path().join("overlay.json"), invalid).unwrap();
    let running = start(
        test_start_config(),
        dir.path().join("config.json"),
        dir.path().into(),
        dir.path().into(),
    )
    .await
    .unwrap();
    let backup = std::fs::read_dir(dir.path())
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("overlay.json.bad-")
        })
        .expect("invalid overlay settings moved aside");
    assert_eq!(std::fs::read(backup.path()).unwrap(), invalid);
    let logged = messages(&running.service.diagnostics);
    assert!(
        logged
            .iter()
            .any(|m| m.starts_with("warning") && m.contains("Overlay settings")),
        "{logged:?}"
    );
    tokio::time::timeout(Duration::from_secs(15), running.stop())
        .await
        .unwrap();
}

/// An overlay save stuck on the disk holds no blocking-pool
/// thread and no lock the overlay readers need: OBS polling keeps answering
/// and history reads (`spawn_blocking`) are not starved.
#[test]
fn stuck_overlay_save_starves_neither_readers_nor_the_blocking_pool() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(2)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let service = local_service(dir.path());
        let app = api::router(service.clone());
        // Hook: holding the write gate simulates a save stuck in `sync_all`.
        let gate = service.overlay.lock().unwrap().write_gate();
        let stuck = gate.lock().await;
        let config = serde_json::json!({"theme":"minimal","color":"purple","position":"top-right","badgeSize":"s","popupSize":"m","radius":64,"text":"","badge":true,"popup":true,"icon":true,"circleIcon":false,"iconMatchText":false,"hideLive":false,"instantLive":false,"liveGreen":false,"motion":true,"overrideBadgeText":false,"lang":"fr"});
        let save = {
            let app = app.clone();
            tokio::spawn(async move {
                send(&app, "POST", "/api/v1/overlay-control", JSON, &config.to_string()).await
            })
        };
        for _ in 0..4 {
            let response = tokio::time::timeout(
                Duration::from_secs(2),
                app.clone()
                    .oneshot(request("/api/v1/overlay-status").body(Body::empty()).unwrap()),
            )
            .await
            .expect("overlay-status waited for the stuck save")
            .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
        let read =
            tokio::time::timeout(Duration::from_secs(2), tokio::task::spawn_blocking(|| 42)).await;
        assert!(matches!(read, Ok(Ok(42))), "blocking pool starved");
        drop(stuck);
        let (status, _, value) = tokio::time::timeout(Duration::from_secs(5), save)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["config"]["theme"], "minimal");
    });
}

/// Overlay-status (polled by the OBS overlay) has its own quota: a burst
/// on it never takes the public quota of health/session, and it stays capped.
#[tokio::test]
async fn overlay_status_has_its_own_rate_bucket() {
    let dir = tempfile::tempdir().unwrap();
    let router = api::router(local_service(dir.path()));
    let mut limited = false;
    for _ in 0..150 {
        let response = router
            .clone()
            .oneshot(
                request("/api/v1/overlay-status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        limited |= response.status() == StatusCode::TOO_MANY_REQUESTS;
    }
    assert!(limited, "overlay-status must stay rate limited");
    let health = router
        .oneshot(request("/api/v1/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);
}

#[tokio::test]
async fn failed_persistence_does_not_change_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = local_service(dir.path());
    let parent_file = dir.path().join("not-a-directory");
    std::fs::write(&parent_file, b"owned fixture").unwrap();
    s.config_path = Arc::new(parent_file.join("config.json"));
    let before = s.controller.lock().unwrap().config().clone();
    let status_before = s.snapshot().unwrap();
    let mut route = before
        .routes
        .iter()
        .find(|r| r.id == "custom")
        .unwrap()
        .clone();
    route.name = "Changed".into();
    let router = api::router(s.clone());
    let response = router
        .oneshot(
            request("/api/v1/routes")
                .method("POST")
                .header("X-OpenDelay-Token", "test-token")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_vec(&route).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(!response.status().is_success());
    assert_eq!(s.controller.lock().unwrap().config(), &before);
    assert_eq!(s.snapshot().unwrap(), status_before);
}

#[tokio::test]
async fn ports_are_allocated_without_stealing_occupied_listeners_and_sse_stops() {
    let occupied_api = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let occupied_ingest = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = Config::initial();
    config.preferences.api_port = occupied_api.local_addr().unwrap().port();
    config.preferences.rtmp_port = occupied_ingest.local_addr().unwrap().port();
    config.preferences.disk_bytes = 1024 * 1024;
    let dir = tempfile::tempdir().unwrap();
    let running = start(
        config.clone(),
        dir.path().join("config.json"),
        dir.path().into(),
        PathBuf::from("nonexistent-ui"),
    )
    .await
    .unwrap();
    assert_ne!(running.api_addr.port(), config.preferences.api_port);
    assert_ne!(running.rtmp_addr.port(), config.preferences.rtmp_port);
    assert_ne!(running.api_addr.port(), running.rtmp_addr.port());
    let mut stream = TcpStream::connect(running.api_addr).await.unwrap();
    let req = format!(
        "GET /api/v1/events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-OpenDelay-Token: {}\r\n\r\n",
        running.api_addr.port(),
        running.service.token
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut bytes = [0u8; 2048];
    let size = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&bytes[..size]).contains("200 OK"));
    tokio::time::timeout(Duration::from_secs(3), running.stop())
        .await
        .expect("SSE must not keep shutdown alive");
    assert!(!dir.path().join("runtime.json").exists());
    assert!(TcpStream::connect(occupied_api.local_addr().unwrap())
        .await
        .is_ok());
    assert!(TcpStream::connect(occupied_ingest.local_addr().unwrap())
        .await
        .is_ok());
}

fn history_rings(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("history-") && name.ends_with(".ring"))
        .collect()
}

/// A stopped engine leaves no history ring behind, and a start removes the
/// ring a killed engine abandoned in its own data directory (and nothing else).
#[tokio::test]
async fn history_ring_is_removed_on_stop_and_orphans_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let orphan = format!("history-{}.ring", uuid::Uuid::new_v4());
    std::fs::write(dir.path().join(&orphan), b"abandoned").unwrap();
    std::fs::write(dir.path().join("history-notes.ring"), b"kept").unwrap();
    let mut config = Config::initial();
    config.preferences.api_port = 0;
    config.preferences.rtmp_port = 0;
    config.preferences.disk_bytes = 1024 * 1024;
    let running = start(
        config,
        dir.path().join("config.json"),
        dir.path().into(),
        dir.path().into(),
    )
    .await
    .unwrap();
    let live = history_rings(dir.path());
    assert_eq!(live.len(), 2, "{live:?}");
    assert!(
        !live.contains(&orphan),
        "orphan ring removed at start: {live:?}"
    );
    tokio::time::timeout(Duration::from_secs(5), running.stop())
        .await
        .unwrap();
    assert_eq!(history_rings(dir.path()), vec!["history-notes.ring"]);
}

/// A configuration that cannot be read (here a directory in its
/// place) starts on defaults without writing over or failing on that path.
#[tokio::test]
async fn unreadable_config_starts_on_defaults_without_overwriting_it() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.json");
    std::fs::create_dir(&config_path).unwrap();
    std::fs::write(config_path.join("keep.txt"), b"kept").unwrap();
    let running = start_from_disk(
        config_path.clone(),
        dir.path().into(),
        dir.path().into(),
        Some(0),
        Some(0),
    )
    .await
    .expect("startup on defaults");
    assert!(config_path.is_dir());
    assert_eq!(
        std::fs::read(config_path.join("keep.txt")).unwrap(),
        b"kept"
    );
    let status = running.service.snapshot().unwrap();
    assert!(status["configuration_warning"]
        .as_str()
        .unwrap()
        .contains("could not be read"));
    tokio::time::timeout(Duration::from_secs(5), running.stop())
        .await
        .unwrap();
}

#[tokio::test]
async fn invalid_config_is_quarantined_and_warning_is_visible_after_startup() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.json");
    let invalid = b"{ invalid local fixture";
    std::fs::write(&config_path, invalid).unwrap();
    let running = start_from_disk(
        config_path.clone(),
        dir.path().into(),
        dir.path().into(),
        Some(0),
        Some(0),
    )
    .await
    .unwrap();
    let backup = std::fs::read_dir(dir.path())
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("config.json.bad-")
        })
        .unwrap();
    assert_eq!(std::fs::read(backup.path()).unwrap(), invalid);
    assert_eq!(
        Config::load(config_path).unwrap().preferences.api_port,
        running.api_addr.port()
    );
    let status = running.service.snapshot().unwrap();
    assert!(status["configuration_warning"]
        .as_str()
        .unwrap()
        .contains("defaults were restored"));
    assert!(running
        .service
        .diagnostics
        .lock()
        .unwrap()
        .iter()
        .any(|entry| entry.level == "warning" && entry.message.contains("defaults were restored")));
    running.stop().await;
}

#[tokio::test]
async fn route_edit_is_revalidated_if_publisher_connects_during_save() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let config = service.lock_controller().config().clone();
    config.save(service.config_path.as_ref()).unwrap();
    let mut route = config
        .routes
        .iter()
        .find(|route| route.id == "twitch")
        .unwrap()
        .clone();
    route.name = "Renamed".into();
    let live = service.clone();
    let first = std::sync::atomic::AtomicBool::new(true);
    let result = service
        .edit_config(move |draft| {
            draft
                .upsert_route(route.clone())
                .map_err(open_delay_service::Refusal::from)?;
            // This callback first edits the draft, before the write and live revalidation.
            if first.swap(false, std::sync::atomic::Ordering::Relaxed) {
                live.lock_controller().connect(&route.id).unwrap();
            }
            Ok(())
        })
        .await;
    assert!(matches!(result, Err(EditError::Rejected(_))));
    assert!(service.lock_controller().snapshot().is_connected);
    assert!(service.lock_controller().config() == &config);
    assert!(Config::load(service.config_path.as_ref()).unwrap() == config);
}

#[tokio::test]
async fn overlay_controls_are_authenticated_persistent_and_visual_only() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let before = service.snapshot().unwrap();
    let router = api::router(service.clone());
    let config = serde_json::json!({"theme":"minimal","color":"purple","position":"top-right","badgeSize":"s","popupSize":"m","radius":64,"text":"","badge":true,"popup":true,"icon":true,"circleIcon":false,"iconMatchText":false,"hideLive":false,"instantLive":false,"liveGreen":false,"motion":true,"overrideBadgeText":false,"lang":"fr"});
    for path in ["/api/v1/overlay-control", "/api/v1/overlay-test"] {
        let response = router
            .clone()
            .oneshot(
                request(path)
                    .method("POST")
                    .header("Content-Type", "application/json")
                    .body(Body::from(config.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    for radius in [64, 65] {
        let mut valid = config.clone();
        valid["radius"] = serde_json::json!(radius);
        let response = router
            .clone()
            .oneshot(
                request("/api/v1/overlay-control")
                    .method("POST")
                    .header("X-OpenDelay-Token", "test-token")
                    .header("Content-Type", "application/json")
                    .body(Body::from(valid.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let value: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(value["config"], valid);
        let mut loaded =
            open_delay_service::overlay::OverlayControl::load(dir.path().join("overlay.json"))
                .unwrap();
        assert_eq!(
            serde_json::to_value(loaded.snapshot()).unwrap()["config"],
            valid
        );
    }
    let mut invalid = config.clone();
    invalid["radius"] = serde_json::json!(101);
    let response = router
        .clone()
        .oneshot(
            request("/api/v1/overlay-control")
                .method("POST")
                .header("X-OpenDelay-Token", "test-token")
                .header("Content-Type", "application/json")
                .body(Body::from(invalid.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        service
            .overlay
            .lock()
            .unwrap()
            .snapshot()
            .config
            .unwrap()
            .radius,
        65
    );
    let response = router
        .clone()
        .oneshot(
            request("/api/v1/overlay-test")
                .method("POST")
                .header("X-OpenDelay-Token", "test-token")
                .header("Content-Type", "application/json")
                .body(Body::from(r#"{"state":"delayed","delay_ms":15000}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = router
        .clone()
        .oneshot(
            request("/api/v1/overlay-status?viewer=00000000-0000-4000-8000-000000000000")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let value: serde_json::Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(value["test"]["state"], "delayed");
    assert_eq!(value["source_recent"], true);
    assert!(value.get("routes").is_none());
    assert_eq!(
        service.snapshot().unwrap(),
        before,
        "visual tests never execute media commands"
    );
    let response = router
        .clone()
        .oneshot(
            request("/api/v1/overlay-test")
                .method("POST")
                .header("X-OpenDelay-Token", "test-token")
                .header("Content-Type", "application/json")
                .body(Body::from(r#"{"state":"stop"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(service.overlay.lock().unwrap().snapshot().test.is_none());
}

fn set_mode(id: &str, mode: open_delay_core::Mode) -> open_delay_core::Command {
    open_delay_core::Command {
        id: id.into(),
        route_ids: None,
        action: open_delay_core::Action::SetMode { mode },
    }
}

fn poison<T: Send + 'static>(mutex: Arc<Mutex<T>>) {
    let _ = std::thread::spawn(move || {
        let _guard = mutex.lock().unwrap();
        panic!("poison fixture");
    })
    .join();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn execute_and_persist_writes_outside_the_controller_lock() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let gate = open_delay_service::config_write_gate().lock().await;
    let worker = service.clone();
    let task = tokio::spawn(async move {
        worker
            .execute_and_persist(set_mode("persist-1", open_delay_core::Mode::Overlay))
            .await
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut unblocked = false;
    while std::time::Instant::now() < deadline {
        if let Ok(c) = service.controller.try_lock() {
            if c.config().preferences.mode == open_delay_core::Mode::Overlay {
                unblocked = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        unblocked,
        "command must be applied and the controller lock released while the disk write is pending"
    );
    assert!(service.snapshot().is_some());
    assert!(!task.is_finished(), "write is still blocked by the gate");
    drop(gate);
    let result = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert!(result.success);
    assert_eq!(result.reason, None);
    let saved = Config::load(dir.path().join("config.json")).unwrap();
    assert_eq!(saved.preferences.mode, open_delay_core::Mode::Overlay);
}

#[tokio::test]
async fn execute_and_persist_reports_save_failure_without_hiding_execution() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = local_service(dir.path());
    let parent_file = dir.path().join("not-a-directory");
    std::fs::write(&parent_file, b"owned fixture").unwrap();
    service.config_path = Arc::new(parent_file.join("config.json"));
    let result = service
        .execute_and_persist(set_mode("persist-fail", open_delay_core::Mode::Overlay))
        .await;
    assert!(result.success, "the command really executed");
    assert_eq!(
        result.reason.as_deref(),
        Some(open_delay_service::CONFIG_NOT_SAVED)
    );
    assert_eq!(
        service.controller.lock().unwrap().config().preferences.mode,
        open_delay_core::Mode::Overlay
    );
    assert!(service
        .diagnostics
        .lock()
        .unwrap()
        .iter()
        .any(|entry| entry.level == "error"));

    let retry = service
        .execute_and_persist(set_mode("persist-fail", open_delay_core::Mode::Overlay))
        .await;
    assert_eq!(
        retry.reason.as_deref(),
        Some(open_delay_service::CONFIG_NOT_SAVED)
    );
}

#[tokio::test]
async fn command_api_surfaces_persistence_failure_as_500() {
    let dir = tempfile::tempdir().unwrap();
    let mut service = local_service(dir.path());
    let parent_file = dir.path().join("not-a-directory");
    std::fs::write(&parent_file, b"owned fixture").unwrap();
    service.config_path = Arc::new(parent_file.join("config.json"));
    let response = api::router(service.clone())
        .oneshot(
            request("/api/v1/commands")
                .method("POST")
                .header("X-OpenDelay-Token", "test-token")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&set_mode("api-fail", open_delay_core::Mode::Overlay))
                        .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let value: serde_json::Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(value["success"], true);
    assert_eq!(value["reason"], open_delay_service::CONFIG_NOT_SAVED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn route_save_does_not_hold_controller_lock_during_disk_write() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let mut route = service
        .controller
        .lock()
        .unwrap()
        .config()
        .routes
        .iter()
        .find(|r| r.id == "custom")
        .unwrap()
        .clone();
    route.name = "Gated".into();
    let gate = open_delay_service::config_write_gate().lock().await;
    let router = api::router(service.clone());
    let task = tokio::spawn(async move {
        router
            .oneshot(
                request("/api/v1/routes")
                    .method("POST")
                    .header("X-OpenDelay-Token", "test-token")
                    .header("Content-Type", "application/json")
                    .body(Body::from(serde_json::to_vec(&route).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !task.is_finished(),
        "route writes are serialised with every other config write"
    );
    assert!(service.controller.try_lock().is_ok());
    assert!(service.snapshot().is_some());
    drop(gate);
    let response = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let saved = Config::load(dir.path().join("config.json")).unwrap();
    assert!(saved.routes.iter().any(|r| r.name == "Gated"));
}

#[tokio::test]
async fn poisoned_controller_is_reported_as_degraded_not_hidden() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let mut events = service.events.subscribe();
    poison(service.controller.clone());
    let snapshot = service
        .snapshot()
        .expect("a poisoned controller still yields a status");
    assert_eq!(snapshot["degraded"], "controller_lock_poisoned");
    service.publish();
    let published = events.try_recv().expect("publish must not go silent");
    assert!(published.contains("controller_lock_poisoned"));
    let response = api::router(service.clone())
        .oneshot(
            request("/api/v1/status")
                .header("X-OpenDelay-Token", "test-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    for path in ["/api/v1/routes", "/api/v1/preferences"] {
        let response = api::router(service.clone())
            .oneshot(
                request(path)
                    .header("X-OpenDelay-Token", "test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    assert!(service
        .diagnostics
        .lock()
        .unwrap()
        .iter()
        .any(|entry| entry.level == "error"));
}

#[tokio::test]
async fn diagnostics_survive_a_poisoned_log_lock() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    service.record("info", "before poison");
    poison(service.diagnostics.clone());
    service.record("info", "after poison");
    let response = api::router(service.clone())
        .oneshot(
            request("/api/v1/diagnostics")
                .header("X-OpenDelay-Token", "test-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value: serde_json::Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let logs = value["logs"].as_array().unwrap();
    assert_eq!(value["diagnostics_degraded"], true);
    assert!(logs.iter().any(|l| l["message"] == "before poison"));
    assert!(logs.iter().any(|l| l["message"] == "after poison"));
}

#[tokio::test]
async fn overlay_status_reports_unavailable_controls_as_500_with_a_diagnostic() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    poison(service.overlay.clone());
    let response = api::router(service.clone())
        .oneshot(
            request("/api/v1/overlay-status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(service.diagnostics.lock().unwrap().iter().any(
        |entry| entry.level == "error" && entry.message == "Overlay control lock was poisoned"
    ));
}

const SERVED_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'";

#[tokio::test]
async fn served_pages_carry_a_content_security_policy() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.html"),
        "<!doctype html><title>t</title>",
    )
    .unwrap();
    let service = local_service(dir.path());
    for path in ["/", "/overlay", "/api/v1/health"] {
        let response = api::router(service.clone())
            .oneshot(request(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_ne!(response.status(), StatusCode::FORBIDDEN, "{path}");
        assert_eq!(
            response.headers()["Content-Security-Policy"],
            SERVED_CSP,
            "{path}"
        );
    }
}

#[tokio::test]
async fn ui_views_are_served_with_ok_status() {
    // OBS docks and browser sources load these addresses: they must answer 200, not a
    // 404 page that happens to carry index.html. Unknown paths keep the 404 fallback.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.html"),
        "<!doctype html><title>open-delay-index</title>",
    )
    .unwrap();
    let service = local_service(dir.path());
    for path in [
        "/",
        "/dock",
        "/dock/",
        "/overlay",
        "/overlay?managed=true",
        "/?page=dashboard",
    ] {
        let response = api::router(service.clone())
            .oneshot(request(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(
            response.headers()["Content-Security-Policy"],
            SERVED_CSP,
            "{path}"
        );
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert!(
            String::from_utf8_lossy(&body).contains("open-delay-index"),
            "{path}"
        );
    }
    let missing = api::router(service)
        .oneshot(request("/missing-page").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

async fn json_body(response: axum::response::Response) -> serde_json::Value {
    serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

#[tokio::test]
async fn preferences_writes_are_conditional_on_their_revision() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let app = api::router(service.clone());
    let read = app
        .clone()
        .oneshot(
            request("/api/v1/preferences")
                .header("X-OpenDelay-Token", "test-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read.status(), StatusCode::OK);
    let etag = read.headers()["ETag"].to_str().unwrap().to_owned();
    let mut preferences = json_body(read).await;
    let revision = service.snapshot().unwrap()["preferences_revision"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(etag, format!("\"{revision}\""));

    let post = |body: serde_json::Value, if_match: Option<&str>| {
        let mut builder = request("/api/v1/preferences")
            .method("POST")
            .header("X-OpenDelay-Token", "test-token")
            .header("Content-Type", "application/json");
        if let Some(value) = if_match {
            builder = builder.header("If-Match", value);
        }
        app.clone()
            .oneshot(builder.body(Body::from(body.to_string())).unwrap())
    };
    // First client saves with the revision it read: accepted, new revision returned.
    preferences["language"] = "en".into();
    let saved = post(preferences.clone(), Some(&etag)).await.unwrap();
    assert_eq!(saved.status(), StatusCode::OK);
    let saved_etag = saved.headers()["ETag"].to_str().unwrap().to_owned();
    let saved = json_body(saved).await;
    assert_ne!(saved["revision"], revision.as_str());
    assert_eq!(
        saved_etag,
        format!("\"{}\"", saved["revision"].as_str().unwrap())
    );
    // Second client still holds the old revision: refused, nothing overwritten.
    preferences["language"] = "fr".into();
    preferences["buffer_ms"] = 30000.into();
    let stale = post(preferences.clone(), Some(&etag)).await.unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let stale = json_body(stale).await;
    assert_eq!(stale["reason"], "preferences_conflict");
    assert_eq!(stale["revision"], saved["revision"]);
    let mut body_revision = preferences.clone();
    body_revision["revision"] = revision.as_str().into();
    let stale = post(body_revision, None).await.unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let current = service.lock_controller().config().preferences.clone();
    assert_eq!(current.language, "en");
    assert_ne!(current.buffer_ms, 30000);
    // Clients without a revision (Stream Deck, older docks) keep working.
    let legacy = post(preferences, None).await.unwrap();
    assert_eq!(legacy.status(), StatusCode::OK);
    assert_eq!(
        service.lock_controller().config().preferences.buffer_ms,
        30000
    );
}

#[tokio::test]
async fn route_list_and_status_share_a_configuration_revision() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let app = api::router(service.clone());
    let list = |app: axum::Router| async move {
        json_body(
            app.oneshot(
                request("/api/v1/routes")
                    .header("X-OpenDelay-Token", "test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
        )
        .await
    };
    let before = list(app.clone()).await;
    let revision = service.snapshot().unwrap()["routes_revision"].clone();
    assert!(revision.is_string());
    assert_eq!(before["revision"], revision);
    let mut route = before["routes"][0].clone();
    // Only the address changes: name, platform and flags stay identical.
    route["upstream_url"] = "rtmps://changed.example/app".into();
    let saved = app
        .clone()
        .oneshot(
            request("/api/v1/routes")
                .method("POST")
                .header("X-OpenDelay-Token", "test-token")
                .header("Content-Type", "application/json")
                .body(Body::from(route.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::OK);
    let saved = json_body(saved).await;
    let after = service.snapshot().unwrap()["routes_revision"].clone();
    assert_ne!(after, revision);
    assert_eq!(saved["revision"], after);
    assert_eq!(list(app).await["revision"], after);
}

async fn instance_views(service: &Service) -> [String; 3] {
    let host = format!("127.0.0.1:{}", service.api_port);
    let origin = format!("http://{host}");
    let get = |path: &str, session: bool| {
        let mut req = Request::builder().uri(path).header("Host", &host);
        if session {
            req = req.header("Origin", &origin);
        }
        api::router(service.clone()).oneshot(req.body(Body::empty()).unwrap())
    };
    let health = json_body(get("/api/v1/health", false).await.unwrap()).await;
    let session = json_body(get("/api/v1/session", true).await.unwrap()).await;
    let status = service.snapshot().unwrap();
    [health, session, status].map(|value| {
        value["instance_id"]
            .as_str()
            .expect("instance_id is exposed")
            .to_owned()
    })
}

#[tokio::test]
async fn engine_restart_on_the_same_port_exposes_a_new_instance_id() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::initial();
    config.preferences.disk_bytes = 1024 * 1024;
    let launch = |config: Config| {
        start(
            config,
            dir.path().join("config.json"),
            dir.path().into(),
            PathBuf::from("nonexistent-ui"),
        )
    };
    let first = launch(config.clone()).await.unwrap();
    let [health, session, status] = instance_views(&first.service).await;
    assert!(health.len() >= 16, "{health}");
    assert_eq!(health, session, "stable within one Service");
    assert_eq!(health, status, "status/SSE carry the same identity");
    assert_eq!(instance_views(&first.service).await[0], health);
    assert!(!health.contains(first.service.token.as_str()));
    let port = first.api_addr.port();
    first.stop().await;
    config.preferences.api_port = port;
    let second = launch(config).await.unwrap();
    assert_eq!(second.api_addr.port(), port, "fixed port reused");
    let [restarted, ..] = instance_views(&second.service).await;
    assert_ne!(restarted, health, "a new Service is a new instance");
    second.stop().await;
}

fn lan_service(dir: &std::path::Path) -> Service {
    Service {
        lan: Arc::new(open_delay_service::LanState::new(true)),
        twitch: Default::default(),
        metrics: Default::default(),
        desktop: Default::default(),
        ..local_service(dir)
    }
}
fn authenticated(path: &str) -> axum::http::request::Builder {
    request(path).header("X-OpenDelay-Token", "test-token")
}
async fn body_text(response: axum::response::Response) -> String {
    String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}
fn lan_secret_of(service: &Service) -> String {
    service
        .lock_controller()
        .config()
        .preferences
        .lan_secret
        .clone()
}

#[tokio::test]
async fn mirror_keys_are_authenticated_hidden_and_purged_when_url_changes() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let mut route = service.lock_controller().config().routes[0].clone();
    route.mirrors.push(open_delay_core::MirrorTarget {
        id: "yt".into(),
        name: "YouTube".into(),
        platform: "youtube".into(),
        upstream_url: "rtmps://youtube.example/live".into(),
        enabled: true,
        key_storage: open_delay_core::MirrorKeyStorage::CredentialManager,
    });
    service
        .edit_config(move |controller| {
            controller
                .upsert_route(route.clone())
                .map_err(open_delay_service::Refusal::from)
        })
        .await
        .unwrap();
    let app = api::router(service.clone());
    let key = "mirror-secret-never-returned";
    let response = app
        .clone()
        .oneshot(
            authenticated("/api/v1/routes/twitch/mirrors/yt/key")
                .method("POST")
                .header("content-type", "application/json")
                .body(Body::from(format!("{{\"key\":\"{key}\"}}")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mirror = service.lock_controller().config().routes[0].mirrors[0].clone();
    assert_eq!(service.mirror_key("twitch", &mirror).unwrap().as_str(), key);
    for path in ["/api/v1/routes", "/api/v1/status", "/api/v1/backup/export"] {
        let response = app
            .clone()
            .oneshot(authenticated(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert!(!body_text(response).await.contains(key));
    }
    let changed = service.lock_controller().config().routes[0].clone();
    let mut changed = changed;
    changed.mirrors[0].upstream_url = "rtmps://other.example/live".into();
    service
        .edit_config(move |controller| {
            controller
                .upsert_route(changed.clone())
                .map_err(open_delay_service::Refusal::from)
        })
        .await
        .unwrap();
    let changed = service.lock_controller().config().routes[0].mirrors[0].clone();
    assert!(service.mirror_key("twitch", &changed).is_none());
}

#[tokio::test]
async fn mirror_key_purge_failures_abort_config_changes_and_key_mutations_are_serialized() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Arc::new(PersistentMockSecretStore::new(false));
    let mut service = local_service(dir.path());
    service.secrets = vault.clone();
    let mut route = service.lock_controller().config().routes[0].clone();
    route.mirrors.push(open_delay_core::MirrorTarget {
        id: "yt".into(),
        name: "YouTube".into(),
        platform: "youtube".into(),
        upstream_url: "rtmps://youtube.example/live".into(),
        enabled: true,
        key_storage: open_delay_core::MirrorKeyStorage::CredentialManager,
    });
    service
        .edit_config(move |controller| {
            controller
                .upsert_route(route.clone())
                .map_err(open_delay_service::Refusal::from)
        })
        .await
        .unwrap();
    let app = api::router(service.clone());
    let response = app
        .clone()
        .oneshot(
            authenticated("/api/v1/routes/twitch/mirrors/yt/key")
                .method("POST")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"key":"preserved-key"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let status = service.snapshot().unwrap();
    assert_eq!(status["routes"][0]["mirrors"][0]["key_set"], true);
    let reads = vault.gets.load(std::sync::atomic::Ordering::SeqCst);
    for _ in 0..20 {
        service.snapshot().unwrap();
    }
    assert_eq!(vault.gets.load(std::sync::atomic::Ordering::SeqCst), reads);

    vault
        .fail_delete
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let response = app
        .clone()
        .oneshot(
            authenticated("/api/v1/routes/twitch/mirrors/yt/key")
                .method("DELETE")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body_text(response)
        .await
        .contains("Credential store unavailable"));

    let (_, _, backup) = send(&app, "GET", "/api/v1/backup/export", None, "").await;
    let (status, _, import_error) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &backup.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{import_error}");
    assert!(import_error["message"]
        .as_str()
        .unwrap_or_default()
        .contains("purge"));

    let mut changed = service.lock_controller().config().routes[0].clone();
    changed.mirrors[0].upstream_url = "rtmps://other.example/live".into();
    let result = service
        .edit_config(move |controller| {
            controller
                .upsert_route(changed.clone())
                .map_err(open_delay_service::Refusal::from)
        })
        .await;
    assert!(matches!(result, Err(EditError::NotSaved(_))));
    assert_eq!(
        service.lock_controller().config().routes[0].mirrors[0].upstream_url,
        "rtmps://youtube.example/live"
    );
    vault
        .fail_delete
        .store(false, std::sync::atomic::Ordering::SeqCst);

    let response = app
        .clone()
        .oneshot(
            authenticated("/api/v1/routes/twitch/mirrors/yt/key")
                .method("DELETE")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        service.snapshot().unwrap()["routes"][0]["mirrors"][0]["key_set"],
        false
    );
    let response = app
        .clone()
        .oneshot(
            authenticated("/api/v1/routes/twitch/mirrors/yt/key")
                .method("POST")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"key":"preserved-key-again"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // Key writes and deletes refuse while a publisher is connected.
    let generation = service.lock_controller().connect("twitch").unwrap();
    let response = app
        .clone()
        .oneshot(
            authenticated("/api/v1/routes/twitch/mirrors/yt/key")
                .method("POST")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"key":"new-key"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let response = app
        .clone()
        .oneshot(
            authenticated("/api/v1/routes/twitch/mirrors/yt/key")
                .method("DELETE")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    service
        .lock_controller()
        .disconnect("twitch", generation)
        .unwrap();

    vault.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, _, reset_error) = send(&app, "POST", "/api/v1/reset", JSON, "{}").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{reset_error}");
    assert_eq!(
        service.snapshot().unwrap()["routes"][0]["mirrors"][0]["key_set"],
        true
    );
    assert_eq!(
        service.lock_controller().config().routes[0].mirrors[0].upstream_url,
        "rtmps://youtube.example/live"
    );
    vault.fail.store(false, std::sync::atomic::Ordering::SeqCst);
    let (status, _, reset) = send(&app, "POST", "/api/v1/reset", JSON, "{}").await;
    assert_eq!(status, StatusCode::OK, "{reset}");
    assert!(service.lock_controller().config().routes[0]
        .mirrors
        .is_empty());
}

#[tokio::test]
async fn session_mirror_keys_are_purged_on_url_change_and_import() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let mut route = service.lock_controller().config().routes[0].clone();
    route.mirrors.push(open_delay_core::MirrorTarget {
        id: "yt".into(),
        name: "YouTube".into(),
        platform: "youtube".into(),
        upstream_url: "rtmps://youtube.example/live".into(),
        enabled: true,
        key_storage: open_delay_core::MirrorKeyStorage::SessionOnly,
    });
    service
        .edit_config(move |controller| {
            controller
                .upsert_route(route.clone())
                .map_err(open_delay_service::Refusal::from)
        })
        .await
        .unwrap();
    let app = api::router(service.clone());
    let (status, _, saved) = send(
        &app,
        "POST",
        "/api/v1/routes/twitch/mirrors/yt/key",
        JSON,
        r#"{"key":"session-secret"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        service.snapshot().unwrap()["routes"][0]["mirrors"][0]["key_set"],
        true
    );
    let mirror = service.lock_controller().config().routes[0].mirrors[0].clone();
    assert_eq!(
        service.mirror_key("twitch", &mirror).unwrap().as_str(),
        "session-secret"
    );

    let mut changed = service.lock_controller().config().routes[0].clone();
    changed.mirrors[0].upstream_url = "rtmps://other.example/live".into();
    service
        .edit_config(move |controller| {
            controller
                .upsert_route(changed.clone())
                .map_err(open_delay_service::Refusal::from)
        })
        .await
        .unwrap();
    let mirror = service.lock_controller().config().routes[0].mirrors[0].clone();
    assert!(service.mirror_key("twitch", &mirror).is_none());
    assert_eq!(
        service.snapshot().unwrap()["routes"][0]["mirrors"][0]["key_set"],
        false
    );
    let (status, _, saved) = send(
        &app,
        "POST",
        "/api/v1/routes/twitch/mirrors/yt/key",
        JSON,
        r#"{"key":"session-secret-after-url-change"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        service.snapshot().unwrap()["routes"][0]["mirrors"][0]["key_set"],
        true
    );

    let exported = send(&app, "GET", "/api/v1/backup/export", None, "").await.2;
    let (status, _, imported) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &exported.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    let current = service.lock_controller().config().routes[0].mirrors[0].clone();
    assert!(service.mirror_key("twitch", &current).is_none());
    assert_eq!(
        service.snapshot().unwrap()["routes"][0]["mirrors"][0]["key_set"],
        false
    );
}

/// The LAN secret is only returned by the dedicated LAN endpoint.
#[tokio::test]
async fn lan_secret_never_leaves_through_status_sse_overlay_or_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let service = lan_service(dir.path());
    let secret = lan_secret_of(&service);
    assert_eq!(secret.len(), 32);
    service.record("info", "a diagnostic entry");
    let app = api::router(service.clone());
    let mut published = service.events.subscribe();
    for path in [
        "/api/v1/status",
        "/api/v1/overlay-status",
        "/api/v1/diagnostics",
        "/api/v1/preferences",
        "/api/v1/routes",
    ] {
        let response = app
            .clone()
            .oneshot(authenticated(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let text = body_text(response).await;
        assert!(!text.contains(&secret), "{path} exposes the LAN secret");
        assert!(!text.contains("lan_secret"), "{path}: {text}");
    }
    // A control command answers with the status too.
    let command = app
        .clone()
        .oneshot(
            authenticated("/api/v1/commands")
                .method("POST")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::json!({"id":"t11-go-live","action":"go_live"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let text = body_text(command).await;
    assert!(text.contains("preferences"), "{text}");
    assert!(
        !text.contains(&secret) && !text.contains("lan_secret"),
        "/api/v1/commands exposes the LAN secret"
    );
    let _ = published.try_recv();
    // First SSE frame (the initial status).
    let sse = app
        .clone()
        .oneshot(authenticated("/api/v1/events").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(sse.status(), StatusCode::OK);
    let mut body = sse.into_body();
    let frame = first_frame(&mut body).await;
    assert!(frame.contains("preferences"), "{frame}");
    assert!(!frame.contains(&secret) && !frame.contains("lan_secret"));
    // A preferences write: the response hides the secret, and a secret sent by a
    // client is ignored (only `POST /api/v1/lan/regenerate` changes it).
    let mut preferences =
        serde_json::to_value(&service.lock_controller().config().preferences).unwrap();
    preferences["language"] = "en".into();
    preferences["lan_secret"] = "0123456789abcdef0123456789abcdef".into();
    let saved = app
        .clone()
        .oneshot(
            authenticated("/api/v1/preferences")
                .method("POST")
                .header("Content-Type", "application/json")
                .body(Body::from(preferences.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::OK);
    let saved = body_text(saved).await;
    assert!(
        !saved.contains(&secret) && !saved.contains("lan_secret"),
        "{saved}"
    );
    let current = service.lock_controller().config().preferences.clone();
    assert_eq!(current.language, "en");
    assert_eq!(current.lan_secret, secret, "a client cannot set the secret");
    // Broadcast SSE status after the edit.
    let event = published.try_recv().expect("the edit publishes a status");
    assert!(!event.contains(&secret) && !event.contains("lan_secret"));
    for entry in service.diagnostics.lock().unwrap().iter() {
        assert!(!entry.message.contains(&secret), "{}", entry.message);
    }
}

async fn first_frame(body: &mut Body) -> String {
    let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
        .await
        .expect("SSE frame timed out")
        .unwrap()
        .unwrap();
    String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap()
}

/// The LAN endpoint is authenticated and builds URLs only while the
/// ingest listener accepts the LAN.
#[tokio::test]
async fn lan_endpoint_lists_lan_urls_only_while_lan_ingest_is_active() {
    let dir = tempfile::tempdir().unwrap();
    let local = api::router(local_service(dir.path()));
    let refused = local
        .clone()
        .oneshot(request("/api/v1/lan").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    let off = json_body(
        local
            .oneshot(authenticated("/api/v1/lan").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(off["enabled"], false);
    assert_eq!(off["restart_required"], false);
    assert_eq!(off["addresses"], serde_json::json!([]));
    assert_eq!(off["routes"], serde_json::json!([]));

    let dir = tempfile::tempdir().unwrap();
    let service = lan_service(dir.path());
    let secret = lan_secret_of(&service);
    let on = json_body(
        api::router(service.clone())
            .oneshot(authenticated("/api/v1/lan").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(on["enabled"], true);
    assert_eq!(on["configured"], false);
    assert_eq!(on["restart_required"], true, "preference saved as off");
    assert_eq!(on["rtmp_port"], 49156);
    let addresses = on["addresses"].as_array().unwrap();
    for address in addresses {
        let ip: std::net::Ipv4Addr = address["ip"].as_str().unwrap().parse().unwrap();
        assert!(ip.is_private(), "{ip}");
    }
    let routes = on["routes"].as_array().unwrap();
    let config = service.lock_controller().config().clone();
    assert_eq!(routes.len(), config.routes.len());
    for (route, configured) in routes.iter().zip(&config.routes) {
        assert_eq!(route["id"], configured.id.as_str());
        assert_eq!(route["name"], configured.name.as_str());
        assert_eq!(route["platform"], configured.platform.as_str());
        let urls = route["urls"].as_array().unwrap();
        assert_eq!(urls.len(), addresses.len());
        for (url, address) in urls.iter().zip(addresses) {
            assert_eq!(
                url,
                &serde_json::json!(format!(
                    "rtmp://{}:49156/{}~{secret}",
                    address["ip"].as_str().unwrap(),
                    configured.local_app
                ))
            );
        }
        assert_eq!(route["url"], urls.first().cloned().unwrap_or_default());
    }
}

/// Regeneration is authenticated, saved, and leaves the preferences
/// revision of open settings forms untouched.
#[tokio::test]
async fn lan_secret_regeneration_is_authenticated_saved_and_revision_neutral() {
    let dir = tempfile::tempdir().unwrap();
    let service = lan_service(dir.path());
    let app = api::router(service.clone());
    let old = lan_secret_of(&service);
    let revision = service.snapshot().unwrap()["preferences_revision"].clone();
    let refused = app
        .clone()
        .oneshot(
            request("/api/v1/lan/regenerate")
                .method("POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(lan_secret_of(&service), old);
    let response = app
        .clone()
        .oneshot(
            authenticated("/api/v1/lan/regenerate")
                .method("POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let view = json_body(response).await;
    assert_eq!(view["enabled"], true);
    let new = lan_secret_of(&service);
    assert_ne!(new, old);
    assert!(open_delay_core::is_valid_lan_secret(&new));
    for route in view["routes"].as_array().unwrap() {
        for url in route["urls"].as_array().unwrap() {
            assert!(url.as_str().unwrap().ends_with(&format!("~{new}")));
        }
    }
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(
        saved["preferences"]["lan_secret"],
        new.as_str(),
        "persisted"
    );
    assert_eq!(
        service.snapshot().unwrap()["preferences_revision"],
        revision,
        "a settings form opened before stays current"
    );
    for entry in service.diagnostics.lock().unwrap().iter() {
        assert!(!entry.message.contains(&new) && !entry.message.contains(&old));
    }
}

/// A LAN peer retrying without the secret cannot flood the journal.
#[test]
fn lan_refusals_are_logged_once_per_address_and_window() {
    let dir = tempfile::tempdir().unwrap();
    let service = lan_service(dir.path());
    let a: std::net::IpAddr = "192.168.1.20".parse().unwrap();
    let b: std::net::IpAddr = "192.168.1.21".parse().unwrap();
    let start = std::time::Instant::now();
    for second in 0..50 {
        service.note_lan_refusal(a, start + Duration::from_secs(second));
    }
    service.note_lan_refusal(b, start + Duration::from_secs(10));
    let refusals = |service: &Service| -> Vec<String> {
        service
            .diagnostics
            .lock()
            .unwrap()
            .iter()
            .map(|entry| entry.message.clone())
            .filter(|message| message.contains("refused"))
            .collect()
    };
    let logged = refusals(&service);
    assert_eq!(logged.len(), 2, "{logged:?}");
    assert!(logged[0].contains("192.168.1.20"));
    assert!(logged[1].contains("192.168.1.21"));
    service.note_lan_refusal(a, start + open_delay_service::LAN_REFUSAL_WINDOW);
    let logged = refusals(&service);
    assert_eq!(logged.len(), 3, "{logged:?}");
    assert!(
        logged[2].contains("192.168.1.20") && logged[2].contains("49 more refusals"),
        "{}",
        logged[2]
    );
}

/// Only private IPv4 addresses of physical-looking adapters are offered.
#[test]
fn lan_candidates_skip_loopback_public_ipv6_and_virtual_adapters() {
    use open_delay_service::is_lan_candidate;
    let ip = |text: &str| text.parse::<std::net::IpAddr>().unwrap();
    assert!(is_lan_candidate(ip("192.168.1.10"), "Ethernet"));
    assert!(is_lan_candidate(ip("10.0.0.2"), "Wi-Fi"));
    assert!(is_lan_candidate(ip("172.16.4.2"), "eth0"));
    assert!(is_lan_candidate(ip("192.168.1.10"), "en0"));
    // Admitted by `classify_peer` (direct cable), so it is offered too.
    assert!(is_lan_candidate(ip("169.254.10.3"), "Ethernet"));
    assert!(!is_lan_candidate(
        ip("169.254.10.3"),
        "vEthernet (Default Switch)"
    ));
    for (address, name) in [
        ("127.0.0.1", "Loopback Pseudo-Interface 1"),
        ("127.0.0.1", "Ethernet"),
        ("100.64.1.1", "Tailscale"),
        ("8.8.8.8", "Ethernet"),
        ("fd00::1", "Ethernet"),
        ("fe80::1", "Ethernet"),
        ("172.20.0.1", "vEthernet (WSL (Hyper-V firewall))"),
        ("172.17.0.1", "vEthernet (Default Switch)"),
        ("192.168.56.1", "VirtualBox Host-Only Network"),
        ("192.168.80.1", "VMware Network Adapter VMnet8"),
        ("172.17.0.1", "docker0"),
        ("192.168.122.1", "virbr0"),
        ("192.168.56.1", "vboxnet0"),
    ] {
        assert!(!is_lan_candidate(ip(address), name), "{address} on {name}");
    }
}

// ---- C-7: Twitch ingest servers, only on explicit request ----

const TWITCH_SAMPLE: &str = r#"{"ingests":[{"_id":1,"availability":1.0,"default":false,"name":"Europe (Paris)","url_template":"rtmp://euw30.contribute.live-video.net/app/{stream_key}","url_template_secure":"rtmps://euw30.contribute.live-video.net/app/{stream_key}","priority":1},{"_id":0,"availability":1.0,"default":false,"name":"Default","url_template":"rtmp://ingest.global-contribute.live-video.net/app/{stream_key}","url_template_secure":"rtmps://ingest.global-contribute.live-video.net/app/{stream_key}","priority":0}]}"#;

/// Fake Twitch directory on loopback: counts connections and answers each
/// with `respond(request)` (`None` = accept and never answer).
async fn fake_twitch(
    respond: impl Fn(&str) -> Option<Vec<u8>> + Send + Sync + 'static,
) -> (
    String,
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<Mutex<Vec<String>>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let respond = Arc::new(respond);
    let (counter, seen) = (hits.clone(), requests.clone());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (respond, seen) = (respond.clone(), seen.clone());
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 1024];
                while !buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                    }
                }
                let request = String::from_utf8_lossy(&buffer).into_owned();
                seen.lock().unwrap().push(request.clone());
                match respond(&request) {
                    Some(bytes) => {
                        let _ = socket.write_all(&bytes).await;
                        let _ = socket.shutdown().await;
                    }
                    None => tokio::time::sleep(Duration::from_secs(30)).await,
                }
            });
        }
    });
    (format!("http://127.0.0.1:{port}/ingests"), hits, requests)
}

type Responder = Box<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;

fn chunked_ok(body: &str) -> Vec<u8> {
    let mut out = String::from(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    for part in body.as_bytes().chunks(100) {
        out.push_str(&format!(
            "{:x}\r\n{}\r\n",
            part.len(),
            String::from_utf8_lossy(part)
        ));
    }
    out.push_str("0\r\n\r\n");
    out.into_bytes()
}

fn with_twitch(dir: &std::path::Path, url: &str, timeout: Duration) -> Service {
    let mut service = local_service(dir);
    service.twitch = Arc::new(
        open_delay_service::twitch::IngestDirectory::for_local_test(url, timeout).unwrap(),
    );
    service
}

async fn call(router: &axum::Router, method: &str, path: &str) -> (StatusCode, serde_json::Value) {
    let response = router
        .clone()
        .oneshot(
            request(path)
                .method(method)
                .header("X-OpenDelay-Token", "test-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

#[tokio::test]
async fn twitch_ingests_are_fetched_only_on_explicit_request() {
    let (url, hits, requests) = fake_twitch(|_| Some(chunked_ok(TWITCH_SAMPLE))).await;
    let dir = tempfile::tempdir().unwrap();
    let service = with_twitch(dir.path(), &url, Duration::from_secs(2));
    let router = api::router(service.clone());
    // Status, metrics, diagnostics, routes, preferences and SSE never reach Twitch.
    for path in [
        "/api/v1/health",
        "/api/v1/status",
        "/api/v1/metrics",
        "/api/v1/diagnostics",
        "/api/v1/routes",
        "/api/v1/preferences",
        "/api/v1/events",
    ] {
        let response = router
            .clone()
            .oneshot(
                request(path)
                    .header("X-OpenDelay-Token", "test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(service.twitch.requests(), 0);
    // Reading is not enough either: only POST, and only authenticated.
    assert_eq!(
        call(&router, "GET", "/api/v1/twitch/ingests").await.0,
        StatusCode::METHOD_NOT_ALLOWED
    );
    let anonymous = router
        .clone()
        .oneshot(
            request("/api/v1/twitch/ingests")
                .method("POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);

    let (code, value) = call(&router, "POST", "/api/v1/twitch/ingests").await;
    assert_eq!(code, StatusCode::OK, "{value}");
    assert_eq!(value["cached"], false);
    assert_eq!(value["source"], "https://ingest.twitch.tv/ingests");
    let ingests = value["ingests"].as_array().unwrap();
    assert_eq!(ingests.len(), 2);
    assert_eq!(ingests[0]["name"], "Default");
    assert_eq!(ingests[0]["priority"], 0);
    assert_eq!(ingests[0]["default"], false);
    assert_eq!(
        ingests[0]["rtmps_url"],
        "rtmps://ingest.global-contribute.live-video.net/app"
    );
    assert_eq!(
        ingests[1]["url_template"],
        "rtmps://euw30.contribute.live-video.net/app/{stream_key}"
    );
    // The returned server is accepted as-is by the route validation (SEC7, `/app`).
    let mut route = service.lock_controller().config().routes[0].clone();
    route.upstream_url = ingests[1]["rtmps_url"].as_str().unwrap().into();
    assert!(Config::validate_route(&route).is_ok());
    // Nothing about the user goes out: a bare GET with a generic User-Agent.
    let sent = requests.lock().unwrap()[0].clone();
    assert!(sent.starts_with("GET /ingests HTTP/1.1\r\n"), "{sent}");
    assert!(sent.contains("User-Agent: Open-Delay\r\n"));
    assert!(
        !sent.contains("test-token") && !sent.contains("Cookie") && !sent.contains("Authorization")
    );
    // A second click within minutes is served from memory.
    let (code, value) = call(&router, "POST", "/api/v1/twitch/ingests").await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(value["cached"], true);
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn twitch_ingest_failures_are_explicit_and_not_cached() {
    let dir = tempfile::tempdir().unwrap();
    let huge = format!(
        "{{\"ingests\":[{{\"name\":\"{}\"}}]}}",
        "x".repeat(open_delay_service::twitch::MAX_RESPONSE_BYTES)
    );
    let cases: Vec<(Responder, StatusCode, &str)> = vec![
        (
            Box::new(move |_| Some(chunked_ok(&huge))),
            StatusCode::BAD_GATEWAY,
            "twitch_response_too_large",
        ),
        (
            Box::new(|_| None),
            StatusCode::GATEWAY_TIMEOUT,
            "twitch_timeout",
        ),
        (
            Box::new(|_| Some(b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n".to_vec())),
            StatusCode::BAD_GATEWAY,
            "twitch_http_error",
        ),
        (
            Box::new(|_| Some(chunked_ok("<html>not json</html>"))),
            StatusCode::BAD_GATEWAY,
            "twitch_invalid_response",
        ),
        (
            Box::new(|_| {
                Some(b"HTTP/1.1 200 OK\r\nContent-Length: 999\r\n\r\n{\"ingests\":[".to_vec())
            }),
            StatusCode::BAD_GATEWAY,
            "twitch_invalid_response",
        ),
    ];
    for (respond, code, reason) in cases {
        let (url, hits, _) = fake_twitch(respond).await;
        let router = api::router(with_twitch(dir.path(), &url, Duration::from_millis(400)));
        let started = std::time::Instant::now();
        let (status, value) = call(&router, "POST", "/api/v1/twitch/ingests").await;
        assert_eq!(status, code, "{reason}: {value}");
        assert_eq!(value["reason"], reason);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{reason}: bounded in time"
        );
        // A failure is never cached: the next click asks again.
        call(&router, "POST", "/api/v1/twitch/ingests").await;
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "{reason}"
        );
    }
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://127.0.0.1:{}/ingests",
        closed.local_addr().unwrap().port()
    );
    drop(closed);
    // Windows retries a refused loopback connect for about 2 s.
    let router = api::router(with_twitch(dir.path(), &url, Duration::from_secs(6)));
    let (status, value) = call(&router, "POST", "/api/v1/twitch/ingests").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(value["reason"], "twitch_unreachable");
}

#[tokio::test]
async fn started_engine_makes_no_twitch_request() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::initial();
    config.preferences.api_port = 0;
    config.preferences.rtmp_port = 0;
    config.preferences.disk_bytes = 1024 * 1024;
    let running = start(
        config,
        dir.path().join("config.json"),
        dir.path().into(),
        PathBuf::from("nonexistent-ui"),
    )
    .await
    .unwrap();
    let router = api::router(running.service.clone());
    for path in ["/api/v1/status", "/api/v1/metrics", "/api/v1/diagnostics"] {
        let host = format!("127.0.0.1:{}", running.api_addr.port());
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header("Host", host)
                    .header("X-OpenDelay-Token", running.service.token.as_str())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        running.service.twitch.requests(),
        0,
        "no request at startup or on status"
    );
    running.stop().await;
}

// ---- C-8: process and history metrics ----

#[tokio::test]
async fn metrics_report_real_process_and_history_use() {
    let dir = tempfile::tempdir().unwrap();
    let router = api::router(local_service(dir.path()));
    let anonymous = router
        .clone()
        .oneshot(request("/api/v1/metrics").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let (code, first) = call(&router, "GET", "/api/v1/metrics").await;
    assert_eq!(code, StatusCode::OK);
    let history = &first["history"];
    assert_eq!(history["capacity_bytes"], 1024 * 1024);
    assert!(history["used_bytes"].as_u64().unwrap() <= 1024 * 1024);
    assert_eq!(history["write_queue_bytes"], 0);
    assert!(history["write_queue_limit_bytes"].as_u64().unwrap() > 0);
    if cfg!(windows) {
        tokio::time::sleep(Duration::from_millis(600)).await;
        let (_, second) = call(&router, "GET", "/api/v1/metrics").await;
        let process = &second["process"];
        assert!(
            process["working_set_bytes"].as_u64().unwrap() > 1024 * 1024,
            "{second}"
        );
        assert!(process["logical_cores"].as_u64().unwrap() >= 1);
        let cpu = process["cpu_percent"]
            .as_f64()
            .expect("CPU share over 600 ms");
        assert!((0.0..=100.0).contains(&cpu), "{cpu}");
        assert!(process["cpu_window_ms"].as_u64().unwrap() >= 250);
    } else {
        assert!(first["process"].is_null(), "no measurement is made up");
    }
}

/// One authenticated request with an optional `Content-Type`; returns the
/// status, the response `Content-Type` and the body (JSON, `Null` when it is not).
async fn send(
    router: &axum::Router,
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: &str,
) -> (StatusCode, String, serde_json::Value) {
    let mut builder = authenticated(path).method(method);
    if let Some(value) = content_type {
        builder = builder.header("Content-Type", value);
    }
    let response = router
        .clone()
        .oneshot(builder.body(Body::from(body.to_owned())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let kind = response
        .headers()
        .get("Content-Type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        kind,
        serde_json::from_slice(&bytes).unwrap_or_default(),
    )
}
const JSON: Option<&str> = Some("application/json");

/// `POST /api/v1/shutdown` never cuts a running stream unless the caller
/// explicitly forces it.
#[tokio::test]
async fn shutdown_refuses_an_active_stream_unless_forced() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    service.lock_controller().connect("twitch").unwrap();
    let app = api::router(service.clone());
    for (content_type, body) in [(None, ""), (JSON, "{}"), (JSON, r#"{"force":false}"#)] {
        let (status, _, value) = send(&app, "POST", "/api/v1/shutdown", content_type, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}: {value}");
        assert_eq!(value["success"], false);
        assert_eq!(value["reason"], "stream_active");
        assert!(value["message"].as_str().is_some_and(|m| !m.is_empty()));
        assert!(
            !service.shutdown.is_cancelled(),
            "{body} stopped the engine"
        );
    }
    let (status, _, value) =
        send(&app, "POST", "/api/v1/shutdown", JSON, r#"{"force":true}"#).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["success"], true);
    assert!(service.shutdown.is_cancelled());

    // Without a stream, the unconditional form keeps working.
    let idle_dir = tempfile::tempdir().unwrap();
    let idle = local_service(idle_dir.path());
    let (status, _, value) = send(
        &api::router(idle.clone()),
        "POST",
        "/api/v1/shutdown",
        None,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(idle.shutdown.is_cancelled());
}

/// A refused value is a 422 with an explicit reason; 409 stays for state
/// conflicts (connected route, stream active, stale revision).
#[tokio::test]
async fn validation_refusals_are_422_and_conflicts_stay_409() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let app = api::router(service.clone());
    let config = service.lock_controller().config().clone();
    let mut route = config
        .routes
        .iter()
        .find(|r| r.id == "custom")
        .unwrap()
        .clone();
    route.name = String::new();
    let body = serde_json::to_string(&route).unwrap();
    let (status, _, value) = send(&app, "POST", "/api/v1/routes", JSON, &body).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{value}");
    assert_eq!(value["success"], false);
    assert_eq!(value["reason"], "invalid_route");
    assert_eq!(value["message"], "Invalid route name");

    let (status, _, value) = send(&app, "DELETE", "/api/v1/routes/twitch", None, "").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{value}");
    assert_eq!(value["reason"], "invalid_route");
    let (status, _, value) = send(&app, "DELETE", "/api/v1/routes/nope", None, "").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{value}");
    assert_eq!(value["reason"], "unknown_route");

    let mut preferences = serde_json::to_value(&config.preferences).unwrap();
    preferences["language"] = "xx".into();
    let body = preferences.to_string();
    let (status, _, value) = send(&app, "POST", "/api/v1/preferences", JSON, &body).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{value}");
    assert_eq!(value["reason"], "invalid_preferences");

    service.lock_controller().connect("twitch").unwrap();
    let mut route = config
        .routes
        .iter()
        .find(|r| r.id == "twitch")
        .unwrap()
        .clone();
    route.name = "Renamed".into();
    let body = serde_json::to_string(&route).unwrap();
    let (status, _, value) = send(&app, "POST", "/api/v1/routes", JSON, &body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{value}");
    assert_eq!(value["reason"], "route_connected");
    let mut preferences = serde_json::to_value(&config.preferences).unwrap();
    preferences["mode"] = "overlay".into();
    let body = preferences.to_string();
    let (status, _, value) = send(&app, "POST", "/api/v1/preferences", JSON, &body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{value}");
    assert_eq!(value["reason"], "stream_active");
    assert_eq!(
        service.lock_controller().config(),
        &config,
        "nothing changed"
    );
}

/// Every JSON endpoint answers a malformed body with the engine's JSON
/// refusal, never Axum's plain-text rejection.
#[tokio::test]
async fn malformed_bodies_get_a_json_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let app = api::router(service.clone());
    let bad = StatusCode::BAD_REQUEST;
    let media = StatusCode::UNSUPPORTED_MEDIA_TYPE;
    let cases = [
        // Unknown action, missing field, invalid JSON, missing or wrong Content-Type.
        (
            "/api/v1/commands",
            JSON,
            r#"{"id":"a","action":"explode"}"#,
            bad,
            "invalid_command",
        ),
        (
            "/api/v1/commands",
            JSON,
            r#"{"id":"b","action":"set_delay"}"#,
            bad,
            "invalid_command",
        ),
        (
            "/api/v1/commands",
            JSON,
            r#"{"id":"c","action":"go_live""#,
            bad,
            "invalid_command",
        ),
        (
            "/api/v1/commands",
            None,
            r#"{"id":"d","action":"go_live"}"#,
            media,
            "invalid_command",
        ),
        (
            "/api/v1/commands",
            Some("text/plain"),
            r#"{"id":"e","action":"go_live"}"#,
            media,
            "invalid_command",
        ),
        ("/api/v1/routes", JSON, r#"{"id":"x"}"#, bad, "invalid_body"),
        ("/api/v1/routes", None, "{}", media, "invalid_body"),
        ("/api/v1/preferences", JSON, "not json", bad, "invalid_body"),
        (
            "/api/v1/preferences",
            JSON,
            r#"{"buffer_ms":"long"}"#,
            bad,
            "invalid_body",
        ),
        ("/api/v1/overlay-control", JSON, "[]", bad, "invalid_body"),
        (
            "/api/v1/overlay-test",
            JSON,
            r#"{"state":"nope"}"#,
            bad,
            "invalid_body",
        ),
        (
            "/api/v1/shutdown",
            JSON,
            r#"{"force":"yes"}"#,
            bad,
            "invalid_body",
        ),
    ];
    for (path, content_type, body, expected, reason) in cases {
        let (status, kind, value) = send(&app, "POST", path, content_type, body).await;
        assert_eq!(status, expected, "{path} {body}: {value}");
        assert!(
            kind.starts_with("application/json"),
            "{path} {body}: {kind}"
        );
        assert_eq!(value["success"], false, "{path} {body}");
        assert_eq!(value["reason"], reason, "{path} {body}");
        assert!(value["message"].as_str().is_some_and(|m| !m.is_empty()));
        assert!(
            value["detail"].as_str().is_some_and(|d| !d.is_empty()),
            "{value}"
        );
    }
    assert!(!service.shutdown.is_cancelled());
}

/// The `status` of a command response is the same document as `GET /status`.
#[tokio::test]
async fn command_status_is_the_full_status_document() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let app = api::router(service.clone());
    let body = r#"{"id":"d5","action":"toggle_overlay"}"#;
    let (status, _, value) = send(&app, "POST", "/api/v1/commands", JSON, body).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["success"], true);
    assert_eq!(value["status"], service.snapshot().unwrap());
    for key in [
        "version",
        "instance_id",
        "routes_revision",
        "preferences_revision",
        "endpoints",
    ] {
        assert!(value["status"].get(key).is_some(), "status lacks {key}");
    }
    assert!(!value.to_string().contains("lan_secret"));
}

/// Config writers waiting for the write gate hold no blocking-pool
/// thread, so a blocked disk never starves history reads (`spawn_blocking`).
#[test]
fn blocked_config_writes_do_not_starve_the_blocking_pool() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(2)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let service = local_service(dir.path());
        // Hook: holding the gate simulates a blocked disk write.
        let gate = open_delay_service::config_write_gate().lock().await;
        let mut writers = Vec::new();
        for index in 0..6 {
            let worker = service.clone();
            writers.push(tokio::spawn(async move {
                if index % 2 == 0 {
                    let mode = if index % 4 == 0 {
                        open_delay_core::Mode::Overlay
                    } else {
                        open_delay_core::Mode::Instant
                    };
                    let _ = worker
                        .execute_and_persist(set_mode(&format!("rr1-{index}"), mode))
                        .await;
                } else {
                    let _ = worker.edit_config(|_| Ok(())).await;
                }
            }));
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        // `History::read` runs its disk read on the same blocking pool.
        let read =
            tokio::time::timeout(Duration::from_secs(2), tokio::task::spawn_blocking(|| 42)).await;
        drop(gate);
        assert!(
            matches!(read, Ok(Ok(42))),
            "a blocking read starved behind config writers waiting for the gate"
        );
        for writer in writers {
            tokio::time::timeout(Duration::from_secs(5), writer)
                .await
                .unwrap()
                .unwrap();
        }
    });
}

/// The stop decision (no stream active, then cancel) is taken under the
/// controller lock that publisher admission holds, so a publisher admitted
/// while the decision waits is seen and the engine is not stopped under it.
#[test]
fn stop_decision_waits_for_an_admission_in_progress() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let mut admission = service.controller.lock().unwrap();
    let stopper = {
        let service = service.clone();
        std::thread::spawn(move || service.stop_unless_streaming(false))
    };
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !service.shutdown.is_cancelled(),
        "the stop decision must wait for the admission holding the controller lock"
    );
    admission.connect("twitch").unwrap();
    drop(admission);
    assert!(
        !stopper.join().unwrap(),
        "an active stream refuses the stop"
    );
    assert!(!service.shutdown.is_cancelled());
    assert!(service.stop_unless_streaming(true));
    assert!(service.shutdown.is_cancelled());
}

/// A typo in a POST preferences/routes body is refused (400
/// `invalid_body`) instead of being silently dropped; loading `config.json`
/// stays tolerant (r6_unknown_fields_are_tolerated_and_not_persisted).
#[tokio::test]
async fn unknown_fields_in_route_and_preference_writes_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let app = api::router(service.clone());
    let config = service.lock_controller().config().clone();
    let route = config.routes.iter().find(|r| r.id == "custom").unwrap();
    let mut body = serde_json::to_value(route).unwrap();
    body["enabeld"] = true.into();
    let (status, _, value) = send(&app, "POST", "/api/v1/routes", JSON, &body.to_string()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["reason"], "invalid_body");
    assert!(
        value["detail"]
            .as_str()
            .is_some_and(|d| d.contains("enabeld")),
        "{value}"
    );
    let mut preferences = api_preferences(&config.preferences);
    preferences["bufer_ms"] = 5000.into();
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/preferences",
        JSON,
        &preferences.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["reason"], "invalid_body");
    assert!(
        value["detail"]
            .as_str()
            .is_some_and(|d| d.contains("bufer_ms")),
        "{value}"
    );
    let mut nested = api_preferences(&config.preferences);
    nested["hotkeys"]["go_lve"] = "Ctrl+L".into();
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/preferences",
        JSON,
        &nested.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert!(
        value["detail"]
            .as_str()
            .is_some_and(|d| d.contains("hotkeys.go_lve")),
        "{value}"
    );
    assert_eq!(
        service.lock_controller().config(),
        &config,
        "nothing changed"
    );
    // Documented extras stay accepted: `revision`, and an ignored `lan_secret`.
    let mut accepted = api_preferences(&config.preferences);
    accepted["revision"] = open_delay_service::preferences_revision(&config.preferences).into();
    accepted["lan_secret"] = "".into();
    accepted["buffer_ms"] = 5000.into();
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/preferences",
        JSON,
        &accepted.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let mut renamed = serde_json::to_value(route).unwrap();
    renamed["name"] = "Renamed".into();
    let (status, _, value) = send(&app, "POST", "/api/v1/routes", JSON, &renamed.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{value}");
}
fn api_preferences(preferences: &open_delay_core::Preferences) -> serde_json::Value {
    open_delay_service::public_preferences(preferences)
}

fn test_start_config() -> Config {
    let mut config = Config::initial();
    config.preferences.api_port = 0;
    config.preferences.rtmp_port = 0;
    config.preferences.disk_bytes = 1024 * 1024;
    config
}
fn messages(
    diagnostics: &Mutex<std::collections::VecDeque<open_delay_service::DiagnosticEntry>>,
) -> Vec<String> {
    diagnostics
        .lock()
        .unwrap()
        .iter()
        .map(|entry| format!("{}: {}", entry.level, entry.message))
        .collect()
}

/// A ring that cannot be removed at stop is reported, and the next start
/// warns about the orphan it cannot remove, with its size.
#[cfg(windows)]
#[tokio::test]
async fn unremovable_history_ring_is_reported_at_stop_and_next_start() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    let dir = tempfile::tempdir().unwrap();
    let running = start(
        test_start_config(),
        dir.path().join("config.json"),
        dir.path().into(),
        dir.path().into(),
    )
    .await
    .unwrap();
    let ring = history_rings(dir.path()).pop().expect("a live ring");
    // Held open without delete sharing: the engine cannot remove it.
    let holder = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(dir.path().join(&ring))
        .unwrap();
    let diagnostics = running.service.diagnostics.clone();
    tokio::time::timeout(Duration::from_secs(15), running.stop())
        .await
        .unwrap();
    let logged = messages(&diagnostics);
    assert!(
        logged
            .iter()
            .any(|m| m.starts_with("warning")
                && m.contains("History ring file could not be removed")),
        "{logged:?}"
    );
    assert_eq!(history_rings(dir.path()), vec![ring.clone()]);

    let again = start(
        test_start_config(),
        dir.path().join("config.json"),
        dir.path().into(),
        dir.path().into(),
    )
    .await
    .expect("an orphan that cannot be removed never blocks the start");
    let logged = messages(&again.service.diagnostics);
    assert!(
        logged.iter().any(|m| m.starts_with("warning")
            && m.contains("1 abandoned history ring")
            && m.contains("1.0 MiB")),
        "{logged:?}"
    );
    drop(holder);
    tokio::time::timeout(Duration::from_secs(15), again.stop())
        .await
        .unwrap();
}

/// A history still shared when the engine stops is reported, not silent.
#[tokio::test]
async fn history_still_in_use_at_stop_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let running = start(
        test_start_config(),
        dir.path().join("config.json"),
        dir.path().into(),
        dir.path().into(),
    )
    .await
    .unwrap();
    let extra = running.service.history.clone();
    let diagnostics = running.service.diagnostics.clone();
    tokio::time::timeout(Duration::from_secs(15), running.stop())
        .await
        .unwrap();
    let logged = messages(&diagnostics);
    assert!(
        logged
            .iter()
            .any(|m| m.starts_with("warning") && m.contains("History still in use")),
        "{logged:?}"
    );
    drop(extra);
}

#[tokio::test]
async fn focus_requires_the_token_checks_the_page_and_reports_a_missing_desktop() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let post = |body: &str, token: Option<&str>| {
        let mut builder = request("/api/v1/focus")
            .method("POST")
            .header("Content-Type", "application/json");
        if let Some(token) = token {
            builder = builder.header("X-OpenDelay-Token", token);
        }
        builder.body(Body::from(body.to_owned())).unwrap()
    };
    let app = api::router(service.clone());
    // Like every command: no token or a wrong one is refused before any work.
    for token in [None, Some("wrong-token")] {
        let response = app.clone().oneshot(post("{}", token)).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    let unauthenticated_read = app
        .clone()
        .oneshot(request("/api/v1/focus").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(unauthenticated_read.status(), StatusCode::UNAUTHORIZED);
    // Headless engine: a clear refusal the dock falls back on.
    let response = app
        .clone()
        .oneshot(post(r#"{"page":"dashboard"}"#, Some("test-token")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = json_body(response).await;
    assert_eq!(body["accepted"], false);
    assert_eq!(body["reason"], "no_desktop");
    let available = app
        .clone()
        .oneshot(
            request("/api/v1/focus")
                .header("X-OpenDelay-Token", "test-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(json_body(available).await["available"], false);
    // Attached desktop: the handler receives the page.
    let seen = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let log = seen.clone();
    service.desktop.attach(Arc::new(move |page: Option<&str>| {
        log.lock().unwrap().push(page.map(str::to_owned));
        true
    }));
    for (body, page) in [(r#"{"page":"settings"}"#, Some("settings")), ("{}", None)] {
        let response = app
            .clone()
            .oneshot(post(body, Some("test-token")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{body}");
        // "Request accepted": the window comes forward later, on its own thread.
        assert_eq!(json_body(response).await["accepted"], true);
        assert_eq!(seen.lock().unwrap().last().unwrap().as_deref(), page);
    }
    let no_body = app
        .clone()
        .oneshot(
            request("/api/v1/focus")
                .method("POST")
                .header("X-OpenDelay-Token", "test-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(no_body.status(), StatusCode::OK);
    // Unknown pages and fields never reach the window.
    let before = seen.lock().unwrap().len();
    for body in [
        r#"{"page":"../admin"}"#,
        r#"{"page":"Dashboard"}"#,
        r#"{"tab":"x"}"#,
    ] {
        let response = app
            .clone()
            .oneshot(post(body, Some("test-token")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
    }
    let refused = app
        .clone()
        .oneshot(post(r#"{"page":"nowhere"}"#, Some("test-token")))
        .await
        .unwrap();
    assert_eq!(json_body(refused).await["reason"], "invalid_page");
    assert_eq!(seen.lock().unwrap().len(), before);
    let available = app
        .oneshot(
            request("/api/v1/focus")
                .header("X-OpenDelay-Token", "test-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(json_body(available).await["available"], true);
    // A window that cannot take the request: an honest refusal.
    service
        .desktop
        .attach(Arc::new(|_page: Option<&str>| false));
    let response = app_after(&service, post("{}", Some("test-token"))).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json_body(response).await["reason"], "window_unavailable");
    // Stopping engine: the request is ignored, the window is never asked.
    let asked = Arc::new(Mutex::new(0));
    let count = asked.clone();
    service.desktop.attach(Arc::new(move |_page: Option<&str>| {
        *count.lock().unwrap() += 1;
        true
    }));
    service.shutdown.cancel();
    let response = app_after(&service, post("{}", Some("test-token"))).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = json_body(response).await;
    assert_eq!(body["accepted"], false);
    assert_eq!(body["reason"], "stopping");
    assert_eq!(*asked.lock().unwrap(), 0);
}

async fn app_after(
    service: &Service,
    request: axum::http::Request<Body>,
) -> axum::response::Response {
    api::router(service.clone()).oneshot(request).await.unwrap()
}

struct PersistentMockSecretStore {
    inner: open_delay_core::MemorySecretStore,
    fail: std::sync::atomic::AtomicBool,
    fail_delete: std::sync::atomic::AtomicBool,
    gets: std::sync::atomic::AtomicUsize,
}

impl PersistentMockSecretStore {
    fn new(fail: bool) -> Self {
        Self {
            inner: open_delay_core::MemorySecretStore::default(),
            fail: std::sync::atomic::AtomicBool::new(fail),
            fail_delete: std::sync::atomic::AtomicBool::new(false),
            gets: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

impl open_delay_core::SecretStore for PersistentMockSecretStore {
    fn get_secret(
        &self,
        account: &str,
    ) -> Result<Option<open_delay_core::Zeroizing<String>>, open_delay_core::SecretError> {
        self.gets.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(open_delay_core::SecretError::Unavailable(
                "mock vault offline".into(),
            ));
        }
        self.inner.get_secret(account)
    }

    fn set_secret(&self, account: &str, value: &str) -> Result<(), open_delay_core::SecretError> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(open_delay_core::SecretError::Unavailable(
                "mock vault offline".into(),
            ));
        }
        self.inner.set_secret(account, value)
    }

    fn delete_secret(&self, account: &str) -> Result<(), open_delay_core::SecretError> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst)
            || self.fail_delete.load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(open_delay_core::SecretError::Unavailable(
                "mock vault offline".into(),
            ));
        }
        self.inner.delete_secret(account)
    }

    fn clear_all(&self) -> Result<usize, open_delay_core::SecretError> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(open_delay_core::SecretError::Unavailable(
                "mock vault offline".into(),
            ));
        }
        self.inner.clear_all()
    }

    fn is_persistent(&self) -> bool {
        true
    }
}

fn sample_overlay(theme: &str) -> serde_json::Value {
    serde_json::json!({
        "theme": theme,
        "color": "purple",
        "position": "top-right",
        "badgeSize": "s",
        "popupSize": "m",
        "radius": 64,
        "text": "",
        "badge": true,
        "popup": true,
        "icon": true,
        "circleIcon": false,
        "iconMatchText": false,
        "hideLive": false,
        "instantLive": false,
        "liveGreen": false,
        "motion": true,
        "overrideBadgeText": false,
        "lang": "fr"
    })
}

#[tokio::test]
async fn persistent_secret_store_migrates_reloads_and_regenerates_without_plaintext() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.json");
    let mut legacy = test_start_config();
    let legacy_secret = "abcdef0123456789abcdef0123456789".to_owned();
    legacy.preferences.lan_secret = legacy_secret.clone();
    legacy.save(&config_path).unwrap();

    let vault = Arc::new(PersistentMockSecretStore::new(false));
    let running = open_delay_service::start_with_secret_store(
        config_path.clone(),
        dir.path().into(),
        dir.path().into(),
        Some(0),
        Some(0),
        vault.clone(),
    )
    .await
    .unwrap();
    assert!(!running.service.persist_lan_secret_in_config);
    assert_eq!(lan_secret_of(&running.service), legacy_secret);
    assert_eq!(
        vault
            .inner
            .get_secret(open_delay_core::LAN_SECRET_ACCOUNT)
            .unwrap()
            .unwrap()
            .as_str(),
        legacy_secret
    );
    let saved_raw = std::fs::read_to_string(&config_path).unwrap();
    assert!(!saved_raw.contains("lan_secret"));
    assert!(!saved_raw.contains(&legacy_secret));
    running.stop().await;

    // Reloading reads the secret from the vault without rewriting plaintext to config.json.
    let restarted = open_delay_service::start_with_secret_store(
        config_path.clone(),
        dir.path().into(),
        dir.path().into(),
        Some(0),
        Some(0),
        vault.clone(),
    )
    .await
    .unwrap();
    assert!(!restarted.service.persist_lan_secret_in_config);
    assert_eq!(lan_secret_of(&restarted.service), legacy_secret);
    let saved_raw = std::fs::read_to_string(&config_path).unwrap();
    assert!(!saved_raw.contains("lan_secret"));
    assert!(!saved_raw.contains(&legacy_secret));

    // Regeneration updates the vault and keeps config.json free of lan_secret.
    let app = api::router(restarted.service.clone());
    let host = format!("127.0.0.1:{}", restarted.api_addr.port());
    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/lan/regenerate")
                .method("POST")
                .header("Host", host)
                .header("X-OpenDelay-Token", restarted.service.token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let regenerated = lan_secret_of(&restarted.service);
    assert_ne!(regenerated, legacy_secret);
    assert_eq!(
        vault
            .inner
            .get_secret(open_delay_core::LAN_SECRET_ACCOUNT)
            .unwrap()
            .unwrap()
            .as_str(),
        regenerated
    );
    let saved_raw = std::fs::read_to_string(&config_path).unwrap();
    assert!(!saved_raw.contains("lan_secret"));
    assert!(!saved_raw.contains(&regenerated));
    restarted.stop().await;
}

#[tokio::test]
async fn persistent_secret_store_failure_falls_back_to_config_file() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.json");
    let vault = Arc::new(PersistentMockSecretStore::new(true));
    let running = open_delay_service::start_with_secret_store(
        config_path.clone(),
        dir.path().into(),
        dir.path().into(),
        Some(0),
        Some(0),
        vault,
    )
    .await
    .unwrap();
    assert!(running.service.persist_lan_secret_in_config);
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&config_path).unwrap()).unwrap();
    assert_eq!(
        saved["preferences"]["lan_secret"].as_str(),
        Some(lan_secret_of(&running.service).as_str())
    );
    let logged = messages(&running.service.diagnostics);
    assert!(
        logged
            .iter()
            .any(|m| m.starts_with("warning") && m.contains("Secret store unavailable")),
        "{logged:?}"
    );
    running.stop().await;
}

#[tokio::test]
async fn backup_export_import_and_validation() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let app = api::router(service.clone());
    let initial_secret = lan_secret_of(&service);

    // Export requires auth.
    let unauth = app
        .clone()
        .oneshot(
            request("/api/v1/backup/export")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Configure custom preferences, route, and overlay before exporting.
    let mut prefs = api_preferences(&service.lock_controller().config().preferences);
    prefs["language"] = "en".into();
    prefs["buffer_ms"] = 30_000.into();
    let (status, _, _) = send(
        &app,
        "POST",
        "/api/v1/preferences",
        JSON,
        &prefs.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let extra_route = serde_json::json!({
        "id": "custom_b",
        "name": "Custom B",
        "platform": "custom",
        "local_app": "custom_b",
        "upstream_url": "rtmps://example.com/app",
        "enabled": false,
        "include_in_group": true
    });
    let (status, _, _) = send(
        &app,
        "POST",
        "/api/v1/routes",
        JSON,
        &extra_route.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(
        &app,
        "POST",
        "/api/v1/overlay-control",
        JSON,
        &sample_overlay("studio").to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let response = app
        .clone()
        .oneshot(
            authenticated("/api/v1/backup/export")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let exported_text = body_text(response).await;
    assert!(!exported_text.contains("lan_secret"));
    assert!(!exported_text.contains(&initial_secret));
    let exported: serde_json::Value = serde_json::from_str(&exported_text).unwrap();
    assert_eq!(exported["schema_version"], 1);
    assert_eq!(exported["app"], "Open-Delay");
    assert_eq!(exported["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(exported["overlay"]["theme"], "studio");

    // Mutate state so we can confirm invalid imports change nothing and valid import restores.
    let mut changed_prefs = api_preferences(&service.lock_controller().config().preferences);
    changed_prefs["language"] = "fr".into();
    changed_prefs["buffer_ms"] = 10_000.into();
    let (status, _, _) = send(
        &app,
        "POST",
        "/api/v1/preferences",
        JSON,
        &changed_prefs.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(&app, "DELETE", "/api/v1/routes/custom_b", None, "").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(
        &app,
        "POST",
        "/api/v1/overlay-control",
        JSON,
        &sample_overlay("minimal").to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mutated_config = service.lock_controller().config().clone();
    let mutated_overlay = service.overlay.lock().unwrap().snapshot().config;

    // Invalid schema version -> 422.
    let mut bad_schema = exported.clone();
    bad_schema["schema_version"] = 2.into();
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &bad_schema.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{value}");
    assert_eq!(value["reason"], "invalid_backup");

    // Invalid app -> 422.
    let mut bad_app = exported.clone();
    bad_app["app"] = "Other".into();
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &bad_app.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{value}");
    assert_eq!(value["reason"], "invalid_backup");

    // Invalid SEC7 route -> 422.
    let mut bad_route = exported.clone();
    bad_route["routes"][0]["upstream_url"] =
        "rtmp://example.com/app/live_123456789_AbCdEfGhIjKlMnOpQrStUv".into();
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &bad_route.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{value}");
    assert_eq!(value["reason"], "invalid_backup");

    // Invalid overlay -> 422.
    let mut bad_overlay = exported.clone();
    bad_overlay["overlay"]["theme"] = "not-a-theme".into();
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &bad_overlay.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{value}");
    assert_eq!(value["reason"], "invalid_backup");

    // Invalid preferences -> 422.
    let mut bad_prefs = exported.clone();
    bad_prefs["preferences"]["language"] = "zz".into();
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &bad_prefs.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{value}");
    assert_eq!(value["reason"], "invalid_backup");

    // Missing twitch route -> 422.
    let mut no_twitch = exported.clone();
    no_twitch["routes"]
        .as_array_mut()
        .unwrap()
        .retain(|r| r["id"] != "twitch");
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &no_twitch.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{value}");
    assert_eq!(value["reason"], "invalid_backup");

    // Unknown top-level field -> 400.
    let mut unknown_top = exported.clone();
    unknown_top["extra"] = true.into();
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &unknown_top.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["reason"], "invalid_body");

    // Verify none of the failed imports modified config or overlay.
    assert_eq!(service.lock_controller().config(), &mutated_config);
    assert_eq!(
        service.overlay.lock().unwrap().snapshot().config,
        mutated_overlay
    );

    // Active stream rejects import with 409.
    let generation = service.lock_controller().connect("twitch").unwrap();
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &exported.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{value}");
    assert_eq!(value["reason"], "stream_active");
    assert_eq!(service.lock_controller().config(), &mutated_config);
    service
        .lock_controller()
        .disconnect("twitch", generation)
        .unwrap();

    // Valid import restores preferences, routes, and overlay while preserving lan_secret.
    let mut published = service.events.subscribe();
    let mut with_fake_secret = exported.clone();
    with_fake_secret["preferences"]["lan_secret"] = "0123456789abcdef0123456789abcdef".into();
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &with_fake_secret.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["success"], true);
    assert_eq!(value["restart_required"], false);
    assert_eq!(lan_secret_of(&service), initial_secret);
    assert_eq!(
        service.lock_controller().config().preferences.language,
        "en"
    );
    assert_eq!(
        service.lock_controller().config().preferences.buffer_ms,
        30_000
    );
    assert!(service
        .lock_controller()
        .config()
        .routes
        .iter()
        .any(|r| r.id == "custom_b"));
    assert_eq!(
        service
            .overlay
            .lock()
            .unwrap()
            .snapshot()
            .config
            .unwrap()
            .theme,
        "studio"
    );
    let event = published.try_recv().expect("SSE event published on import");
    assert!(!event.contains(&initial_secret) && !event.contains("lan_secret"));

    // Changing disk_bytes reports restart_required = true.
    let mut needs_restart = exported;
    needs_restart["preferences"]["disk_bytes"] = (4 * 1024 * 1024 * 1024_u64).into();
    let (status, _, value) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &needs_restart.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["restart_required"], true);
}

#[tokio::test]
async fn reset_clears_secrets_restores_defaults_and_refuses_active_stream() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Arc::new(PersistentMockSecretStore::new(false));
    let mut service = local_service(dir.path());
    service.secrets = vault.clone();
    service.persist_lan_secret_in_config = false;
    let old_secret = lan_secret_of(&service);
    open_delay_core::SecretStore::set_secret(
        vault.as_ref(),
        open_delay_core::LAN_SECRET_ACCOUNT,
        &old_secret,
    )
    .unwrap();
    open_delay_core::SecretStore::set_secret(vault.as_ref(), "extra-key", "extra-value").unwrap();
    let lan_admission = service.lan.admission(&old_secret);
    let app = api::router(service.clone());

    // Change preferences, add custom route, save overlay.
    let mut prefs = api_preferences(&service.lock_controller().config().preferences);
    prefs["language"] = "en".into();
    prefs["api_port"] = 49999.into();
    let (status, _, _) = send(
        &app,
        "POST",
        "/api/v1/preferences",
        JSON,
        &prefs.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(
        &app,
        "POST",
        "/api/v1/overlay-control",
        JSON,
        &sample_overlay("studio").to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(dir.path().join("overlay.json").exists());

    // Auth check.
    let unauth = app
        .clone()
        .oneshot(
            request("/api/v1/reset")
                .method("POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Active stream rejects reset with 409 without touching secrets or overlay.
    let generation = service.lock_controller().connect("twitch").unwrap();
    let (status, _, value) = send(&app, "POST", "/api/v1/reset", None, "").await;
    assert_eq!(status, StatusCode::CONFLICT, "{value}");
    assert_eq!(value["reason"], "stream_active");
    assert!(dir.path().join("overlay.json").exists());
    assert!(vault.inner.get_secret("extra-key").unwrap().is_some());
    assert!(!lan_admission.is_cancelled());
    service
        .lock_controller()
        .disconnect("twitch", generation)
        .unwrap();

    // Reset succeeds, clears secrets, stores a fresh LAN secret, deletes overlay.json, revokes LAN.
    let mut published = service.events.subscribe();
    let (status, _, value) = send(&app, "POST", "/api/v1/reset", JSON, "{}").await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["success"], true);
    assert_eq!(value["restart_required"], true);
    assert_eq!(value["secrets_cleared"], 2);
    assert!(vault.inner.get_secret("extra-key").unwrap().is_none());
    let new_secret = lan_secret_of(&service);
    assert_ne!(new_secret, old_secret);
    assert_eq!(
        vault
            .inner
            .get_secret(open_delay_core::LAN_SECRET_ACCOUNT)
            .unwrap()
            .unwrap()
            .as_str(),
        new_secret
    );
    assert!(lan_admission.is_cancelled());
    assert!(!dir.path().join("overlay.json").exists());
    assert!(service.overlay.lock().unwrap().snapshot().config.is_none());
    let saved_raw = std::fs::read_to_string(dir.path().join("config.json")).unwrap();
    assert!(!saved_raw.contains("lan_secret"));
    assert!(!saved_raw.contains(&new_secret));
    let expected = Config::initial();
    let current = service.lock_controller().config().clone();
    assert_eq!(current.routes, expected.routes);
    assert_eq!(
        open_delay_service::public_preferences(&current.preferences),
        open_delay_service::public_preferences(&expected.preferences)
    );
    let event = published.try_recv().expect("SSE event published on reset");
    assert!(!event.contains(&new_secret) && !event.contains("lan_secret"));
}

#[tokio::test]
async fn persistent_log_file_redacts_secrets_and_flushes_on_stop() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::initial();
    config.preferences.api_port = 0;
    config.preferences.rtmp_port = 0;
    config.preferences.disk_bytes = 1024 * 1024;
    let lan_secret = config.preferences.lan_secret.clone();
    let running = start(
        config,
        dir.path().join("config.json"),
        dir.path().into(),
        dir.path().into(),
    )
    .await
    .unwrap();
    let token = running.service.token.as_ref().clone();
    let stream_key = "live_987654321_AbCdEfGhIjKlMnOpQrStUv";
    running.service.record(
        "warning",
        &format!(
            "Failed upstream rtmp://alice:hunter2@ingest.example.com/app/{stream_key}?bandwidthtest=true token={token} lan={lan_secret}"
        ),
    );
    running.stop().await;

    let log_path = dir.path().join("logs").join("open-delay.log");
    let content = std::fs::read_to_string(&log_path).expect("log file flushed on stop");
    assert!(content.contains("Local engine started"));
    assert!(content.contains("Failed upstream"));
    assert!(content.contains("[REDACTED]"));
    for forbidden in [
        "alice",
        "hunter2",
        stream_key,
        "bandwidthtest",
        token.as_str(),
        lan_secret.as_str(),
    ] {
        assert!(
            !content.contains(forbidden),
            "leaked {forbidden} in:\n{content}"
        );
    }
}

#[tokio::test]
async fn summary_endpoint_tracks_stream_persists_reloads_and_clears_on_reset() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::initial();
    config.preferences.api_port = 0;
    config.preferences.rtmp_port = 0;
    config.preferences.disk_bytes = 1024 * 1024;
    let running = start(
        config.clone(),
        dir.path().join("config.json"),
        dir.path().into(),
        dir.path().into(),
    )
    .await
    .unwrap();
    let app = api::router(running.service.clone());
    let token = running.service.token.as_ref().clone();
    let api_host = format!("127.0.0.1:{}", running.api_addr.port());
    let req = |path: &str| Request::builder().uri(path).header("Host", &api_host);

    // Unauthenticated call returns 401.
    let unauth = app
        .clone()
        .oneshot(req("/api/v1/summary").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Initially empty.
    let initial = app
        .clone()
        .oneshot(
            req("/api/v1/summary")
                .header("X-OpenDelay-Token", &token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(initial.status(), StatusCode::OK);
    let initial_json: serde_json::Value =
        serde_json::from_slice(&initial.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(initial_json["active"].is_null());
    assert!(initial_json["last"].is_null());

    // Connect -> progress -> delay -> apply -> dump -> panic -> disconnect.
    let generation = running.service.lock_controller().connect("twitch").unwrap();
    running
        .service
        .lock_controller()
        .progress(
            "twitch",
            generation,
            open_delay_core::MediaProgress {
                latest_source_ms: 20_000,
                oldest_source_ms: 0,
                bytes_received: 2_000,
                bytes_sent: 1_500,
                stored_bytes: 500,
            },
        )
        .unwrap();
    running.service.publish();
    let delay_res = running
        .service
        .execute_and_persist(open_delay_core::Command {
            id: "s-delay".into(),
            route_ids: None,
            action: open_delay_core::Action::SetDelay { delay_ms: 10_000 },
        })
        .await;
    assert!(delay_res.success);
    {
        let mut controller = running.service.lock_controller();
        for action in controller.drain_actions() {
            controller
                .applied(&action.route_id, action.generation, action.revision, 10_000)
                .unwrap();
        }
    }
    let dump_res = running
        .service
        .execute_and_persist(open_delay_core::Command {
            id: "s-dump".into(),
            route_ids: None,
            action: open_delay_core::Action::Dump { seconds: 5 },
        })
        .await;
    assert!(dump_res.success);
    let panic_res = running
        .service
        .execute_and_persist(open_delay_core::Command {
            id: "s-panic".into(),
            route_ids: None,
            action: open_delay_core::Action::Panic,
        })
        .await;
    assert!(panic_res.success);

    let live = app
        .clone()
        .oneshot(
            req("/api/v1/summary")
                .header("X-OpenDelay-Token", &token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(live.status(), StatusCode::OK);
    let live_json: serde_json::Value =
        serde_json::from_slice(&live.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(live_json["active"]["active"], true);
    assert_eq!(live_json["active"]["dump_count"], 1);
    assert_eq!(live_json["active"]["panic_count"], 1);
    assert_eq!(live_json["active"]["peak_delay_ms"], 10_000);

    running
        .service
        .lock_controller()
        .disconnect("twitch", generation)
        .unwrap();
    running.service.publish();

    let summary_path = dir.path().join("last-stream.json");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !summary_path.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "last-stream.json was not written after disconnect"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let disk_json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&summary_path).unwrap()).unwrap();
    assert_eq!(disk_json["schema_version"], 1);
    assert_eq!(disk_json["active"], false);
    assert_eq!(disk_json["dump_count"], 1);
    assert_eq!(disk_json["panic_count"], 1);
    running.stop().await;

    // Reload after restart.
    let restarted = start(
        config,
        dir.path().join("config.json"),
        dir.path().into(),
        dir.path().into(),
    )
    .await
    .unwrap();
    let restarted_app = api::router(restarted.service.clone());
    let restarted_token = restarted.service.token.as_ref().clone();
    let restarted_host = format!("127.0.0.1:{}", restarted.api_addr.port());
    let restarted_req = |path: &str| Request::builder().uri(path).header("Host", &restarted_host);
    let reloaded = restarted_app
        .clone()
        .oneshot(
            restarted_req("/api/v1/summary")
                .header("X-OpenDelay-Token", &restarted_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reloaded.status(), StatusCode::OK);
    let reloaded_json: serde_json::Value =
        serde_json::from_slice(&reloaded.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(reloaded_json["active"].is_null());
    assert_eq!(reloaded_json["last"]["dump_count"], 1);
    assert_eq!(reloaded_json["last"]["panic_count"], 1);
    assert_eq!(reloaded_json["last"]["active"], false);

    // Reset clears both memory and last-stream.json.
    let reset = restarted_app
        .clone()
        .oneshot(
            restarted_req("/api/v1/reset")
                .method("POST")
                .header("X-OpenDelay-Token", &restarted_token)
                .header("Content-Type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reset.status(), StatusCode::OK);
    assert!(!summary_path.exists());
    let after_reset = restarted_app
        .oneshot(
            restarted_req("/api/v1/summary")
                .header("X-OpenDelay-Token", &restarted_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let after_reset_json: serde_json::Value =
        serde_json::from_slice(&after_reset.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert!(after_reset_json["active"].is_null());
    assert!(after_reset_json["last"].is_null());
    restarted.stop().await;
}

#[tokio::test]
async fn support_report_requires_auth_and_redacts_all_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let app = api::router(service.clone());
    let token = service.token.as_ref().clone();
    let lan_secret = lan_secret_of(&service);
    let stream_key = "live_555666777_ZxCvBnMaSdFgHjKlQwEr";

    // Bypass route validation to ensure even legacy/corrupted route URLs are redacted.
    service.record(
        "warning",
        &format!(
            "Upstream failed rtmp://broadcaster:supersecret@ingest.example.com/live/{stream_key}?bandwidthtest=true token={token} lan={lan_secret}"
        ),
    );
    let unauth = app
        .clone()
        .oneshot(
            request("/api/v1/support-report")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let response = app
        .oneshot(
            authenticated("/api/v1/support-report")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let generated_at = body["generated_at"].as_str().expect("generated_at string");
    assert!(generated_at.ends_with('Z') && generated_at.len() == 20);
    let report = body["report"].as_str().expect("report string");
    assert!(report.starts_with("Open-Delay Support Report\n"));
    assert!(report.contains("[Metrics]"));
    assert!(report.contains("[Routes]"));
    assert!(report.contains("[Stream Summary]"));
    assert!(report.contains("[Diagnostics]"));
    for forbidden in [
        token.as_str(),
        lan_secret.as_str(),
        stream_key,
        "broadcaster",
        "supersecret",
        "bandwidthtest",
    ] {
        assert!(
            !report.contains(forbidden),
            "leaked {forbidden} in:\n{report}"
        );
    }
}

#[tokio::test]
async fn alerts_preferences_roundtrip_defaults_validation_and_backup() {
    let dir = tempfile::tempdir().unwrap();
    let service = local_service(dir.path());
    let app = api::router(service.clone());

    let (status, _, initial) = send(&app, "GET", "/api/v1/preferences", None, "").await;
    assert_eq!(status, StatusCode::OK, "{initial}");
    assert_eq!(
        initial["alerts"],
        serde_json::json!({
            "sound_on_hotkey": false,
            "sound_on_incident": true,
            "notify_on_incident": true,
        })
    );

    // Older payload omitting `alerts` stays accepted and keeps default values.
    let mut legacy = initial.clone();
    legacy.as_object_mut().unwrap().remove("alerts");
    let (status, _, saved_legacy) = send(
        &app,
        "POST",
        "/api/v1/preferences",
        JSON,
        &legacy.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved_legacy}");
    assert_eq!(saved_legacy["preferences"]["alerts"], initial["alerts"]);

    // Unknown field inside `alerts` is refused with 400 invalid_body.
    let mut unknown = initial.clone();
    unknown["alerts"]["extra_flag"] = serde_json::json!(true);
    let (status, _, refused) = send(
        &app,
        "POST",
        "/api/v1/preferences",
        JSON,
        &unknown.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["reason"], "invalid_body", "{refused}");
    assert!(
        refused["detail"]
            .as_str()
            .is_some_and(|d| d.contains("alerts.extra_flag")),
        "{refused}"
    );

    // Custom alerts survive GET/POST preferences and backup export/import.
    let custom_alerts = serde_json::json!({
        "sound_on_hotkey": true,
        "sound_on_incident": false,
        "notify_on_incident": false,
    });
    let mut updated = initial.clone();
    updated["alerts"] = custom_alerts.clone();
    let (status, _, saved) = send(
        &app,
        "POST",
        "/api/v1/preferences",
        JSON,
        &updated.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["preferences"]["alerts"], custom_alerts);
    let (status, _, reloaded) = send(&app, "GET", "/api/v1/preferences", None, "").await;
    assert_eq!(status, StatusCode::OK, "{reloaded}");
    assert_eq!(reloaded["alerts"], custom_alerts);

    let (status, _, exported) = send(&app, "GET", "/api/v1/backup/export", None, "").await;
    assert_eq!(status, StatusCode::OK, "{exported}");
    assert_eq!(exported["preferences"]["alerts"], custom_alerts);

    // Reset preferences to default alerts before testing backup import.
    let (status, _, _) = send(
        &app,
        "POST",
        "/api/v1/preferences",
        JSON,
        &initial.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Unknown field in backup alerts is rejected.
    let mut bad_backup = exported.clone();
    bad_backup["preferences"]["alerts"]["unknown"] = serde_json::json!(1);
    let (status, _, bad_resp) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &bad_backup.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad_resp}");
    assert_eq!(bad_resp["reason"], "invalid_backup", "{bad_resp}");

    // Valid backup import restores custom alerts.
    let (status, _, imported) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &exported.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    assert_eq!(imported["preferences"]["alerts"], custom_alerts);

    // Legacy backup omitting `preferences.alerts` imports with defaults.
    let mut legacy_backup = exported;
    legacy_backup["preferences"]
        .as_object_mut()
        .unwrap()
        .remove("alerts");
    let (status, _, imported_legacy) = send(
        &app,
        "POST",
        "/api/v1/backup/import",
        JSON,
        &legacy_backup.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{imported_legacy}");
    assert_eq!(imported_legacy["preferences"]["alerts"], initial["alerts"]);
}
