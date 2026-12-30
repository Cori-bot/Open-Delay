use crate::Service;
use axum::{
    extract::{rejection::JsonRejection, DefaultBodyLimit, Path, Query, State},
    http::{header, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{
        sse::{Event, KeepAlive},
        IntoResponse, Response, Sse,
    },
    routing::{delete, get, post},
    Json, Router,
};
use futures_util::StreamExt;
use open_delay_core::{Command, Config, Preferences, Route};
use serde_json::{json, Value};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio_stream::wrappers::BroadcastStream;
use tower_http::services::{ServeDir, ServeFile};

fn failure(code: StatusCode, message: impl ToString) -> Response {
    (
        code,
        Json(json!({"success":false,"message":message.to_string()})),
    )
        .into_response()
}

fn refusal(code: StatusCode, reason: &str, message: impl ToString) -> Response {
    (
        code,
        Json(json!({"success":false,"reason":reason,"message":message.to_string()})),
    )
        .into_response()
}

/// `reason` of a malformed `POST /api/v1/commands` body.
const INVALID_COMMAND: &str = "invalid_command";
/// `reason` of a malformed body on the other JSON endpoints.
const INVALID_BODY: &str = "invalid_body";

/// Axum's JSON rejection as the engine's JSON refusal: `415` without a JSON
/// `Content-Type`, the extractor's own status for an unreadable or oversized
/// body (`413`), `400` for invalid JSON or a body of the wrong shape (unknown
/// `action`, missing field). `detail` is the extractor's explanation.
fn bad_body(rejection: JsonRejection, reason: &str) -> Response {
    let (code, message) = match &rejection {
        JsonRejection::MissingJsonContentType(_) => (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json",
        ),
        JsonRejection::BytesRejection(_) => (rejection.status(), "Request body unreadable"),
        _ => (StatusCode::BAD_REQUEST, "Request body is not valid"),
    };
    malformed(code, reason, message, rejection.body_text())
}
/// A POST preferences/routes body as its type, refusing (`400`
/// `invalid_body`) any field the type does not have (a typo would otherwise
/// be dropped silently). `extras` are top-level fields the endpoint reads
/// itself. Loading `config.json` stays tolerant of unknown fields.
fn strict_body<T>(body: Value, extras: &[&str], what: &str) -> Result<T, String>
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    let parsed: T =
        serde_json::from_value(body.clone()).map_err(|error| format!("Invalid {what}: {error}"))?;
    let known = serde_json::to_value(&parsed).unwrap_or_default();
    let mut unknown = Vec::new();
    unknown_fields(&body, &known, "", &mut unknown);
    unknown.retain(|path| !extras.contains(&path.as_str()));
    if unknown.is_empty() {
        Ok(parsed)
    } else {
        Err(format!("Unknown {what} field(s): {}", unknown.join(", ")))
    }
}
/// `400` `invalid_body` with the `strict_body` detail.
fn invalid_body(detail: String) -> Response {
    malformed(
        StatusCode::BAD_REQUEST,
        INVALID_BODY,
        "Request body is not valid",
        detail,
    )
}
/// Paths of `body` object keys that `known` (the parsed value, serialised)
/// does not have, at any depth.
fn unknown_fields(body: &Value, known: &Value, prefix: &str, found: &mut Vec<String>) {
    let (Value::Object(body), Value::Object(known)) = (body, known) else {
        return;
    };
    for (key, value) in body {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match known.get(key) {
            Some(known) => unknown_fields(value, known, &path, found),
            None => found.push(path),
        }
    }
}
fn malformed(code: StatusCode, reason: &str, message: &str, detail: impl ToString) -> Response {
    (
        code,
        Json(
            json!({"success":false,"reason":reason,"message":message,"detail":detail.to_string()}),
        ),
    )
        .into_response()
}

fn allowed_origin(origin: &str, port: u16) -> bool {
    origin == format!("http://127.0.0.1:{port}")
        || origin == format!("http://localhost:{port}")
        || matches!(
            origin,
            "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
        )
        || cfg!(debug_assertions)
            && matches!(origin, "http://localhost:5173" | "http://127.0.0.1:5173")
}

#[derive(Clone)]
struct Guard {
    service: Service,
    rate: Arc<Mutex<(Instant, u32)>>,
    public_rate: Arc<Mutex<(Instant, u32)>>,
    /// The OBS overlay polls overlay-status; its own quota keeps a
    /// burst on it from refusing health and session.
    overlay_rate: Arc<Mutex<(Instant, u32)>>,
}

/// The session token compared in constant time (SHA-256 digests, so
/// the length of the token is not revealed either).
fn token_matches(given: Option<&str>, token: &str) -> bool {
    use sha2::{Digest, Sha256};
    given.is_some_and(|given| {
        crate::engine::same_publish_name(
            &Sha256::digest(given.as_bytes()).into(),
            &Sha256::digest(token.as_bytes()).into(),
        )
    })
}

/// Every answer, the guard's own refusals included (`401` stale
/// token, `429`, `403`, the `204` preflight), carries the security headers,
/// and CORS for an allowed `Origin`: without it WebView2/fetch hides a `401`
/// behind a `TypeError` and the window never renews its session.
async fn guard(
    State(state): State<Guard>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let port = state.service.api_port;
    let origin = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|h| h.to_str().ok())
        .map(str::to_owned);
    let mut response = admit(&state, request, next, origin.as_deref()).await;
    if origin.as_deref().is_some_and(|o| allowed_origin(o, port)) {
        cors(&mut response, origin.as_deref());
    }
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        "X-Content-Type-Options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("X-Frame-Options", HeaderValue::from_static("DENY"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(SERVED_CSP),
    );
    response
}

/// How long a browser may reuse a preflight answer (Chromium caps it at 2 h).
const PREFLIGHT_MAX_AGE: &str = "600";

async fn admit(
    state: &Guard,
    request: axum::extract::Request,
    next: Next,
    origin: Option<&str>,
) -> Response {
    let port = state.service.api_port;
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    if host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}") {
        return failure(StatusCode::FORBIDDEN, "Invalid local host");
    }
    if origin.is_some_and(|o| !allowed_origin(o, port)) {
        return failure(StatusCode::FORBIDDEN, "Origin is not permitted");
    }
    if request.uri().path().starts_with("/api/")
        && origin.is_none()
        && request
            .headers()
            .get("Sec-Fetch-Site")
            .and_then(|h| h.to_str().ok())
            == Some("cross-site")
    {
        return failure(
            StatusCode::FORBIDDEN,
            "Cross-site local API access is not permitted",
        );
    }
    // A preflight carries no token by specification and does no
    // work (a constant `204`): it is not charged to any quota, so saturating
    // the public one cannot cancel the window's authenticated commands.
    if request.method() == Method::OPTIONS {
        let mut response = StatusCode::NO_CONTENT.into_response();
        response.headers_mut().insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static(PREFLIGHT_MAX_AGE),
        );
        return response;
    }
    if request.uri().path().starts_with("/api/") {
        let authenticated = token_matches(
            request
                .headers()
                .get("X-OpenDelay-Token")
                .and_then(|h| h.to_str().ok()),
            &state.service.token,
        );
        let bucket = if request.uri().path() == "/api/v1/overlay-status" {
            &state.overlay_rate
        } else if authenticated {
            &state.rate
        } else {
            &state.public_rate
        };
        let mut rate = bucket.lock().unwrap_or_else(|e| e.into_inner());
        if rate.0.elapsed() >= Duration::from_secs(1) {
            *rate = (Instant::now(), 0);
        }
        rate.1 += 1;
        if rate.1 > 120 {
            return failure(
                StatusCode::TOO_MANY_REQUESTS,
                "Local request limit exceeded",
            );
        }
    }
    let path = request.uri().path();
    let public = matches!(
        path,
        "/api/v1/session" | "/api/v1/overlay-status" | "/api/v1/health"
    );
    let same_origin_browser = request
        .headers()
        .get("Sec-Fetch-Site")
        .and_then(|h| h.to_str().ok())
        == Some("same-origin");
    if path == "/api/v1/session" && origin.is_none() && !same_origin_browser {
        return failure(
            StatusCode::FORBIDDEN,
            "Session requires an explicit local Origin",
        );
    }
    if path.starts_with("/api/") && !public {
        let token = request
            .headers()
            .get("X-OpenDelay-Token")
            .and_then(|h| h.to_str().ok());
        if !token_matches(token, &state.service.token) {
            return failure(StatusCode::UNAUTHORIZED, "Invalid session token");
        }
    }
    next.run(request).await
}

/// Applied to every engine response (dock UI, OBS overlay, API). Same-origin only:
/// the UI bundle ships its fonts and scripts locally and SSE uses `/api/v1/events`.
const SERVED_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'";

fn cors(response: &mut Response, origin: Option<&str>) {
    if let Some(origin) = origin.and_then(|o| HeaderValue::from_str(o).ok()) {
        response
            .headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        response
            .headers_mut()
            .insert(header::VARY, HeaderValue::from_static("Origin"));
        response.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET,POST,DELETE,OPTIONS"),
        );
        response.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("Content-Type,X-OpenDelay-Token,If-Match"),
        );
        response.headers_mut().insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("ETag"),
        );
    }
}

pub fn router(service: Service) -> Router {
    let ui = service.ui_dir.as_ref();
    let index = ServeFile::new(ui.join("index.html"));
    // Unknown paths still get index.html with a 404; the views OBS loads answer 200.
    let assets = ServeDir::new(ui).not_found_service(index.clone());
    let guard_state = Guard {
        service: service.clone(),
        rate: Arc::new(Mutex::new((Instant::now(), 0))),
        public_rate: Arc::new(Mutex::new((Instant::now(), 0))),
        overlay_rate: Arc::new(Mutex::new((Instant::now(), 0))),
    };
    Router::new()
        .route(
            "/api/v1/health",
            get(|State(service): State<Service>| async move {
                Json(
                    json!({"name":"Open-Delay","version":env!("CARGO_PKG_VERSION"),"instance_id":service.instance_id()}),
                )
            }),
        )
        .route("/api/v1/session", get(session))
        .route("/api/v1/status", get(status))
        .route("/api/v1/overlay-status", get(overlay_status))
        .route(
            "/api/v1/overlay-control",
            get(overlay_control).post(save_overlay_control),
        )
        .route("/api/v1/overlay-test", post(test_overlay))
        .route("/api/v1/events", get(events))
        .route("/api/v1/commands", post(command))
        .route("/api/v1/routes", get(routes).post(upsert_route))
        .route("/api/v1/routes/{id}", delete(remove_route))
        .route("/api/v1/routes/{id}/mirrors/{mirror_id}/key", post(set_mirror_key).delete(delete_mirror_key))
        .route(
            "/api/v1/preferences",
            get(preferences).post(save_preferences),
        )
        .route("/api/v1/diagnostics", get(diagnostics))
        .route("/api/v1/summary", get(summary))
        .route("/api/v1/support-report", get(support_report))
        .route("/api/v1/lan", get(lan))
        .route("/api/v1/lan/regenerate", post(regenerate_lan))
        .route("/api/v1/twitch/ingests", post(twitch_ingests))
        .route("/api/v1/servers/discover", post(discover_servers))
        .route("/api/v1/servers/probe", post(probe_servers))
        .route("/api/v1/metrics", get(metrics))
        .route("/api/v1/focus", get(focus_available).post(focus))
        .route("/api/v1/backup/export", get(backup_export))
        .route("/api/v1/backup/import", post(backup_import))
        .route("/api/v1/reset", post(reset))
        .route("/api/v1/shutdown", post(shutdown))
        .route_service("/dock", index.clone())
        .route_service("/dock/", index.clone())
        .route_service("/overlay", index)
        .fallback_service(assets)
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::from_fn_with_state(guard_state, guard))
        .with_state(service)
}

async fn session(State(service): State<Service>) -> Json<Value> {
    Json(json!({"token": service.token.as_str(), "instance_id": service.instance_id()}))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoverRequest {
    platform: String,
    online: bool,
}

async fn discover_servers(
    State(service): State<Service>,
    body: Result<Json<DiscoverRequest>, JsonRejection>,
) -> Response {
    let Json(request) = match body {
        Ok(body) => body,
        Err(error) => return bad_body(error, INVALID_BODY),
    };
    if request.platform.len() > 32 || request.platform.trim().is_empty() {
        return invalid_body("platform must be a non-empty platform id".into());
    }
    let profile = active_obs_profile();
    let data_dir = std::env::var_os("APPDATA").map(std::path::PathBuf::from);
    let (mut servers, active_url) = crate::servers::discover(
        &request.platform,
        profile.as_deref().unwrap_or(""),
        data_dir.as_deref(),
    );
    // Twitch's public list is fetched only by an explicit online discovery request.
    if request.online && request.platform.eq_ignore_ascii_case("twitch") {
        if let Ok((ingests, _)) = service.twitch.list().await {
            for ingest in ingests.iter() {
                servers.push(crate::servers::Server {
                    name: ingest.name.clone(),
                    url: ingest.rtmps_url.clone(),
                });
            }
        }
    }
    servers.sort_by(|a, b| a.name.cmp(&b.name));
    let mut seen_urls = std::collections::HashSet::new();
    servers.retain(|server| seen_urls.insert(server.url.to_ascii_lowercase()));
    Json(json!({"servers":servers,"active_url":active_url})).into_response()
}

fn active_obs_profile() -> Option<String> {
    let root = std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("obs-studio");
    active_obs_profile_in(&root)
}

fn active_obs_profile_in(root: &std::path::Path) -> Option<String> {
    for file in [root.join("user.ini"), root.join("global.ini")] {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        let mut in_basic = false;
        let mut profile_dir = None;
        let mut profile = None;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') && line.ends_with(']') {
                in_basic = line[1..line.len() - 1].trim().eq_ignore_ascii_case("Basic");
                continue;
            }
            if !in_basic {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            if key.trim().eq_ignore_ascii_case("ProfileDir") {
                profile_dir = safe_profile_path(value);
            } else if key.trim().eq_ignore_ascii_case("Profile") {
                profile = safe_profile_path(value);
            }
        }
        if profile_dir.is_some() || profile.is_some() {
            return profile_dir.or(profile);
        }
    }
    None
}

fn safe_profile_path(value: &str) -> Option<String> {
    use std::path::Component;
    let path = std::path::Path::new(value.trim());
    let mut components = path.components();
    if path.as_os_str().is_empty()
        || components
            .next()
            .is_none_or(|part| !matches!(part, Component::Normal(_)))
        || components.any(|part| !matches!(part, Component::Normal(_)))
    {
        return None;
    }
    Some(value.trim().to_owned())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ServersProbeRequest {
    urls: Vec<String>,
}
async fn probe_servers(
    State(_service): State<Service>,
    body: Result<Json<ServersProbeRequest>, JsonRejection>,
) -> Response {
    let Json(request) = match body {
        Ok(body) => body,
        Err(error) => return bad_body(error, INVALID_BODY),
    };
    if request.urls.len() > 16
        || request
            .urls
            .iter()
            .any(|url| !crate::servers::valid_public_server_url(url))
    {
        return invalid_body(
            "urls must contain at most 16 validated public RTMP(S) server URLs".into(),
        );
    }
    let (results, recommended_url) = crate::servers::probe(request.urls).await;
    Json(json!({"results":results,"recommended_url":recommended_url})).into_response()
}
async fn status(State(service): State<Service>) -> Response {
    match service.snapshot() {
        Some(snapshot) => Json(snapshot).into_response(),
        None => failure(StatusCode::INTERNAL_SERVER_ERROR, "Controller unavailable"),
    }
}
#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FocusRequest {
    #[serde(default)]
    page: Option<String>,
}
/// G: whether a desktop window is attached, so the OBS dock knows before a click
/// whether its link brings that window forward or opens a browser tab.
async fn focus_available(State(service): State<Service>) -> Json<Value> {
    Json(json!({"available": service.desktop.attached()}))
}
/// G: `POST /api/v1/focus` `{page?}` asks the desktop window to come to the front
/// (and open `page`). The answer means "request accepted": the window is shown
/// asynchronously on its own thread. `409` `no_desktop` for an engine running
/// without the desktop app, `503` `stopping` while the engine stops.
async fn focus(
    State(service): State<Service>,
    body: Result<Option<Json<FocusRequest>>, JsonRejection>,
) -> Response {
    let request = match body {
        Ok(body) => body.map(|Json(request)| request).unwrap_or_default(),
        Err(rejection) => return bad_body(rejection, INVALID_BODY),
    };
    let page = request.page.as_deref();
    if page.is_some_and(|page| !crate::FOCUS_PAGES.contains(&page)) {
        return refusal(StatusCode::BAD_REQUEST, "invalid_page", "Unknown page");
    }
    let refused = |code: StatusCode, reason: &str, message: &str| {
        (
            code,
            Json(json!({"success":false,"accepted":false,"reason":reason,"message":message})),
        )
            .into_response()
    };
    if service.shutdown.is_cancelled() {
        return refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "stopping",
            "The engine is stopping",
        );
    }
    match service.desktop.focus(page) {
        Some(true) => Json(json!({"success":true,"accepted":true})).into_response(),
        Some(false) => refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "window_unavailable",
            "The desktop window cannot take the request",
        ),
        None => refused(
            StatusCode::CONFLICT,
            "no_desktop",
            "No desktop window is attached to this engine",
        ),
    }
}
#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ShutdownRequest {
    #[serde(default)]
    force: bool,
}
/// Refused while a stream is active, unless `{"force":true}`. A request
/// without a body (and without `Content-Type`) is the unforced form.
async fn shutdown(
    State(service): State<Service>,
    body: Result<Option<Json<ShutdownRequest>>, JsonRejection>,
) -> Response {
    let request = match body {
        Ok(body) => body.map(|Json(request)| request).unwrap_or_default(),
        Err(rejection) => return bad_body(rejection, INVALID_BODY),
    };
    // Checked and cancelled under the controller lock that admission takes.
    if !service.stop_unless_streaming(request.force) {
        return refusal(
            StatusCode::CONFLICT,
            "stream_active",
            r#"A stream is active; stopping the engine would cut the output. Send {"force":true} to stop anyway"#,
        );
    }
    service.record(
        "info",
        if request.force {
            "Engine stop requested through the API (forced)"
        } else {
            "Engine stop requested through the API"
        },
    );
    Json(json!({"success":true})).into_response()
}
#[derive(serde::Deserialize)]
struct OverlayQuery {
    viewer: Option<String>,
}
// The visual-control mutex is only held for in-memory work (a
// save writes the disk outside it), so readers take it directly instead of
// occupying a blocking-pool thread behind a save stuck in `sync_all`.
fn access_overlay<T>(
    service: &Service,
    work: impl FnOnce(&mut crate::overlay::OverlayControl) -> Result<T, (StatusCode, &'static str)>,
) -> Result<T, (StatusCode, &'static str)> {
    let mut control = service.overlay.lock().map_err(|_| {
        service.record("error", "Overlay control lock was poisoned");
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Overlay controls unavailable",
        )
    })?;
    work(&mut control)
}
fn overlay_response(
    result: Result<crate::overlay::ControlSnapshot, (StatusCode, &'static str)>,
) -> Response {
    match result {
        Ok(snapshot) => Json(snapshot).into_response(),
        Err((status, message)) => failure(status, message),
    }
}
async fn overlay_control(State(service): State<Service>) -> Response {
    overlay_response(access_overlay(&service, |control| Ok(control.snapshot())))
}
async fn save_overlay_control(
    State(service): State<Service>,
    body: Result<Json<crate::overlay::OverlayConfig>, JsonRejection>,
) -> Response {
    let config = match body {
        Ok(Json(config)) => config,
        Err(rejection) => return bad_body(rejection, INVALID_BODY),
    };
    if let Err(error) = config.validate() {
        return failure(StatusCode::BAD_REQUEST, error);
    }
    const NOT_SAVED: (StatusCode, &str) = (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Cannot save overlay settings; previous settings are still active",
    );
    let target = access_overlay(&service, |control| {
        Ok((control.write_gate(), control.path().to_owned()))
    });
    let (gate, path) = match target {
        Ok(target) => target,
        Err((status, message)) => return failure(status, message),
    };
    // Saves are serialised by an async gate: a write stuck on the disk holds
    // neither the state mutex nor a waiting thread per queued save.
    let _writing = gate.lock().await;
    let written =
        tokio::task::spawn_blocking(move || crate::overlay::write(&path, &config).map(|()| config))
            .await;
    let result = match written {
        Ok(Ok(config)) => access_overlay(&service, move |control| {
            control.install(config);
            Ok(control.snapshot())
        }),
        Ok(Err(error)) => {
            service.record("error", &format!("Cannot save overlay settings: {error}"));
            Err(NOT_SAVED)
        }
        Err(error) => {
            service.record("error", &format!("Overlay save interrupted: {error}"));
            Err(NOT_SAVED)
        }
    };
    overlay_response(result)
}
async fn test_overlay(
    State(service): State<Service>,
    body: Result<Json<crate::overlay::TestRequest>, JsonRejection>,
) -> Response {
    let request = match body {
        Ok(Json(request)) => request,
        Err(rejection) => return bad_body(rejection, INVALID_BODY),
    };
    overlay_response(access_overlay(&service, move |control| {
        control
            .test(request)
            .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
        Ok(control.snapshot())
    }))
}
async fn overlay_status(
    State(service): State<Service>,
    Query(query): Query<OverlayQuery>,
) -> Response {
    if query
        .viewer
        .as_ref()
        .is_some_and(|viewer| viewer.len() > 36 || uuid::Uuid::parse_str(viewer).is_err())
    {
        return failure(StatusCode::BAD_REQUEST, "Invalid source identifier");
    }
    let control = match access_overlay(&service, move |control| {
        if query.viewer.is_some() {
            control.heartbeat();
        }
        Ok(control.snapshot())
    }) {
        Ok(control) => control,
        Err((status, message)) => return failure(status, message),
    };
    let snapshot = service.lock_controller().snapshot();
    let selected: Vec<_> = snapshot
        .routes
        .iter()
        .filter(|route| route.is_connected && route.include_in_group)
        .collect();
    let buffer = json!({"fill_ms":selected.iter().map(|route|route.buffer.fill_ms).min().unwrap_or(0),"target_ms":selected.iter().map(|route|route.buffer.target_ms).max().unwrap_or(0)});
    let (value, control) = match (
        serde_json::to_value(&snapshot),
        serde_json::to_value(control),
    ) {
        (Ok(value), Ok(Value::Object(control))) => (value, control),
        (value, control) => {
            service.record(
                "error",
                &format!(
                    "Cannot encode overlay status: {:?} / {:?}",
                    value.err(),
                    control.map(|_| "control is not an object")
                ),
            );
            return failure(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Overlay status unavailable",
            );
        }
    };
    let keys = [
        "sequence",
        "mode",
        "effective_mode",
        "is_connected",
        "desired_delay_ms",
        "effective_delay_ms",
        "transition_in_progress",
        "buffer",
        "overlay_hidden",
    ];
    let mut result = serde_json::Map::new();
    for key in keys {
        if let Some(v) = value.get(key) {
            result.insert(key.into(), v.clone());
        }
    }
    result.insert("buffer".into(), buffer);
    result.extend(control);
    Json(Value::Object(result)).into_response()
}
async fn command(
    State(service): State<Service>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    // An unknown field (`route_id`, `delay`) is refused like any other unknown command field,
    // never dropped (it would widen the command to every route).
    let command: Command = match body {
        Ok(Json(body)) => match strict_body(body, &[], "command") {
            Ok(command) => command,
            Err(detail) => {
                return malformed(
                    StatusCode::BAD_REQUEST,
                    INVALID_COMMAND,
                    "Request body is not valid",
                    detail,
                )
            }
        },
        Err(rejection) => return bad_body(rejection, INVALID_COMMAND),
    };
    let result = service.execute_and_persist(command).await;
    service.record(
        if result.success { "info" } else { "warning" },
        if result.success {
            "Control command accepted"
        } else {
            "Control command refused; inspect the route status"
        },
    );
    // The command ran (see `success`) but its configuration is not on disk: say so.
    let code = if result.reason.as_deref() == Some(crate::CONFIG_NOT_SAVED) {
        StatusCode::INTERNAL_SERVER_ERROR
    } else {
        StatusCode::OK
    };
    (code, Json(service.command_response(&result))).into_response()
}
/// What a refused configuration edit is about, for its HTTP answer.
#[derive(Clone, Copy)]
enum Section {
    Routes,
    Preferences,
}
/// A refused value is `422`, a state conflict `409`, each with its `reason`.
fn edit_response(result: Result<Value, crate::EditError>, section: Section) -> Response {
    use crate::RefusalKind;
    match result {
        Ok(value) => Json(value).into_response(),
        Err(crate::EditError::Rejected(refused)) => {
            let (code, reason) = match (refused.kind, section) {
                (RefusalKind::Invalid, Section::Routes) => {
                    (StatusCode::UNPROCESSABLE_ENTITY, "invalid_route")
                }
                (RefusalKind::Invalid, Section::Preferences) => {
                    (StatusCode::UNPROCESSABLE_ENTITY, "invalid_preferences")
                }
                (RefusalKind::Connected, Section::Routes) => {
                    (StatusCode::CONFLICT, "route_connected")
                }
                (RefusalKind::Connected, Section::Preferences) => {
                    (StatusCode::CONFLICT, "stream_active")
                }
                (RefusalKind::UnknownRoute, _) => (StatusCode::NOT_FOUND, "unknown_route"),
                (RefusalKind::Conflict, Section::Routes) => {
                    (StatusCode::CONFLICT, "routes_conflict")
                }
                (RefusalKind::Conflict, Section::Preferences) => {
                    (StatusCode::CONFLICT, PREFERENCES_CONFLICT)
                }
                (RefusalKind::ShuttingDown, _) => {
                    (StatusCode::SERVICE_UNAVAILABLE, "shutting_down")
                }
                (RefusalKind::Other, _) => (StatusCode::CONFLICT, "rejected"),
            };
            refusal(code, reason, refused.message)
        }
        Err(crate::EditError::NotSaved(e)) => failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Cannot save the configuration: {e}"),
        ),
    }
}
async fn routes(State(service): State<Service>) -> Response {
    let routes = service.lock_controller().config().routes.clone();
    let revision = crate::revision_of(&routes);
    Json(json!({"routes": routes, "revision": revision})).into_response()
}
fn route_edit_response(result: Result<(Config, Config), crate::EditError>) -> Response {
    let result = result.map(|(_, after)| {
        json!({"success":true,"revision":crate::revision_of(&after.routes),"routes":after.routes})
    });
    edit_response(result, Section::Routes)
}
async fn upsert_route(
    State(service): State<Service>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let route: Route = match body {
        Ok(Json(body)) => match strict_body(body, &[], "route") {
            Ok(route) => route,
            Err(detail) => return invalid_body(detail),
        },
        Err(rejection) => return bad_body(rejection, INVALID_BODY),
    };
    let result = service
        .edit_config(move |c| c.upsert_route(route.clone()).map_err(crate::Refusal::from))
        .await;
    route_edit_response(result)
}
async fn remove_route(State(service): State<Service>, Path(id): Path<String>) -> Response {
    let result = service
        .edit_config(move |c| c.remove_route(&id).map_err(crate::Refusal::from))
        .await;
    route_edit_response(result)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MirrorKeyRequest {
    key: String,
}

async fn set_mirror_key(
    State(service): State<Service>,
    Path((id, mirror_id)): Path<(String, String)>,
    body: Result<Json<MirrorKeyRequest>, JsonRejection>,
) -> Response {
    let Json(body) = match body {
        Ok(body) => body,
        Err(rejection) => return bad_body(rejection, INVALID_BODY),
    };
    let _config_gate = crate::config_write_gate().lock().await;
    if service.stream_active() {
        return refusal(
            StatusCode::CONFLICT,
            "stream_active",
            "A stream is active; cannot change mirror keys while streaming",
        );
    }
    let mirror = service
        .lock_controller()
        .config()
        .routes
        .iter()
        .find(|route| route.id == id)
        .and_then(|route| route.mirrors.iter().find(|mirror| mirror.id == mirror_id))
        .cloned();
    let Some(mirror) = mirror else {
        return refusal(
            StatusCode::NOT_FOUND,
            "mirror_not_found",
            "Mirror not found",
        );
    };
    match service.set_mirror_key(&id, &mirror, &body.key) {
        Ok(()) => {
            service.publish();
            Json(json!({"success":true})).into_response()
        }
        Err(_) => failure(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid mirror key or credential store unavailable",
        ),
    }
}

async fn delete_mirror_key(
    State(service): State<Service>,
    Path((id, mirror_id)): Path<(String, String)>,
) -> Response {
    let _config_gate = crate::config_write_gate().lock().await;
    if service.stream_active() {
        return refusal(
            StatusCode::CONFLICT,
            "stream_active",
            "A stream is active; cannot change mirror keys while streaming",
        );
    }
    let mirror = service
        .lock_controller()
        .config()
        .routes
        .iter()
        .find(|route| route.id == id)
        .and_then(|route| route.mirrors.iter().find(|mirror| mirror.id == mirror_id))
        .cloned();
    let Some(mirror) = mirror else {
        return refusal(
            StatusCode::NOT_FOUND,
            "mirror_not_found",
            "Mirror not found",
        );
    };
    match service.delete_mirror_key(&id, &mirror) {
        Ok(()) => {
            service.publish();
            Json(json!({"success":true})).into_response()
        }
        Err(_) => failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Credential store unavailable",
        ),
    }
}
/// `ETag` value for a preferences revision (a strong, quoted entity tag).
fn etag(revision: &str) -> HeaderValue {
    HeaderValue::from_str(&format!("\"{revision}\"")).unwrap_or(HeaderValue::from_static("\"\""))
}
/// `reason` of the 409 answered when a conditional preferences write is stale.
const PREFERENCES_CONFLICT: &str = "preferences_conflict";
async fn lan(State(service): State<Service>) -> Response {
    let view = tokio::task::spawn_blocking(move || service.lan_view()).await;
    match view {
        Ok(view) => Json(view).into_response(),
        Err(_) => failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "LAN addresses unavailable",
        ),
    }
}
async fn regenerate_lan(State(service): State<Service>) -> Response {
    match service.regenerate_lan_secret().await {
        Ok(()) => lan(State(service)).await,
        Err(error) => edit_response(Err(error), Section::Preferences),
    }
}
/// C-7: the only call that reaches Twitch, and only when the user asks.
async fn twitch_ingests(State(service): State<Service>) -> Response {
    match service.twitch.list().await {
        Ok((ingests, cached)) => Json(json!({
            "source": crate::twitch::TWITCH_INGESTS_URL,
            "cached": cached,
            "ingests": *ingests,
        }))
        .into_response(),
        Err(error) => {
            service.record(
                "warning",
                &format!("Twitch server list unavailable: {}", error.message()),
            );
            let code = if error == crate::twitch::IngestError::Timeout {
                StatusCode::GATEWAY_TIMEOUT
            } else {
                StatusCode::BAD_GATEWAY
            };
            (
                code,
                Json(json!({"success":false,"reason":error.reason(),"message":error.message()})),
            )
                .into_response()
        }
    }
}
/// C-8: measured on request (the dashboard polls it while visible).
async fn metrics(State(service): State<Service>) -> Response {
    Json(json!({
        "process": service.metrics.process(),
        "history": service.history.usage(),
    }))
    .into_response()
}
async fn preferences(State(service): State<Service>) -> Response {
    let preferences = service.lock_controller().config().preferences.clone();
    let revision = crate::preferences_revision(&preferences);
    let mut response = Json(crate::public_preferences(&preferences)).into_response();
    response.headers_mut().insert(header::ETAG, etag(&revision));
    response
}
/// The revision a client based its write on: `If-Match` first, then a `revision`
/// field in the body. `Ok(None)` (no revision, or `If-Match: *`) keeps the
/// unconditional write that older clients and the Stream Deck plugin rely on.
/// An empty revision is compared (a stale write, `409`), and a
/// `revision` that is not a string is a malformed body.
fn expected_revision(
    headers: &axum::http::HeaderMap,
    body: &Value,
) -> Result<Option<String>, String> {
    if let Some(value) = headers.get(header::IF_MATCH) {
        let value = value
            .to_str()
            .map_err(|_| "If-Match is not a valid revision".to_owned())?
            .trim();
        if value == "*" {
            return Ok(None);
        }
        return Ok(Some(
            value.trim_start_matches("W/").trim_matches('"').to_owned(),
        ));
    }
    match body.get("revision") {
        None => Ok(None),
        Some(Value::String(revision)) => Ok(Some(revision.clone())),
        Some(_) => Err("Invalid preferences: revision must be a string".into()),
    }
}
async fn save_preferences(
    State(service): State<Service>,
    headers: axum::http::HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let body = match body {
        Ok(Json(body)) => body,
        Err(rejection) => return bad_body(rejection, INVALID_BODY),
    };
    let expected = match expected_revision(&headers, &body) {
        Ok(expected) => expected,
        Err(detail) => return invalid_body(detail),
    };
    let preferences: Preferences =
        match strict_body(body, &["revision", "lan_secret"], "preferences") {
            // This write never sets the LAN secret (`POST /api/v1/lan/regenerate`
            // does); an empty one keeps the current secret.
            Ok(preferences) => Preferences {
                lan_secret: String::new(),
                ..preferences
            },
            Err(detail) => return invalid_body(detail),
        };
    let result = service
        .edit_config(move |c| {
            // Checked inside the edit: the write gate makes check-and-save atomic.
            if let Some(expected) = &expected {
                if &crate::preferences_revision(&c.config().preferences) != expected {
                    return Err(crate::Refusal::new(
                        crate::RefusalKind::Conflict,
                        PREFERENCES_CONFLICT,
                    ));
                }
            }
            c.update_preferences(preferences.clone())
                .map_err(crate::Refusal::from)
        })
        .await
        .map(|(before, after)| {
            let restart =
                crate::preferences_require_restart(&before.preferences, &after.preferences);
            let new = &after.preferences;
            json!({"success":true,"restart_required":restart,"revision":crate::preferences_revision(new),"preferences":crate::public_preferences(new)})
        });
    match result {
        Err(crate::EditError::Rejected(refused))
            if refused.kind == crate::RefusalKind::Conflict =>
        {
            let current =
                crate::preferences_revision(&service.lock_controller().config().preferences);
            let mut response = (
                StatusCode::CONFLICT,
                Json(json!({"success":false,"reason":PREFERENCES_CONFLICT,"revision":current,"message":"Preferences changed since they were read; reload them and retry"})),
            )
                .into_response();
            response.headers_mut().insert(header::ETAG, etag(&current));
            response
        }
        Ok(value) => {
            let revision = value["revision"].as_str().unwrap_or_default().to_owned();
            let mut response = Json(value).into_response();
            response.headers_mut().insert(header::ETAG, etag(&revision));
            response
        }
        other => edit_response(other, Section::Preferences),
    }
}
const BACKUP_SCHEMA_VERSION: u32 = 1;
const BACKUP_APP_NAME: &str = "Open-Delay";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupPayload {
    schema_version: u32,
    app: String,
    #[serde(default)]
    #[allow(dead_code)]
    version: Option<String>,
    preferences: Value,
    routes: Value,
    #[serde(default)]
    overlay: Option<Value>,
}

#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ResetRequest {}

async fn backup_export(State(service): State<Service>) -> Response {
    let overlay = match access_overlay(&service, |control| Ok(control.snapshot().config)) {
        Ok(overlay) => overlay,
        Err((status, message)) => return failure(status, message),
    };
    let (preferences, routes) = {
        let controller = service.lock_controller();
        let config = controller.config();
        (
            crate::public_preferences(&config.preferences),
            config.routes.clone(),
        )
    };
    Json(json!({
        "schema_version": BACKUP_SCHEMA_VERSION,
        "app": BACKUP_APP_NAME,
        "version": env!("CARGO_PKG_VERSION"),
        "preferences": preferences,
        "routes": routes,
        "overlay": overlay,
    }))
    .into_response()
}

async fn backup_import(
    State(service): State<Service>,
    body: Result<Json<BackupPayload>, JsonRejection>,
) -> Response {
    let payload = match body {
        Ok(Json(payload)) => payload,
        Err(rejection) => return bad_body(rejection, INVALID_BODY),
    };
    if service.stream_active() {
        return refusal(
            StatusCode::CONFLICT,
            "stream_active",
            "A stream is active; cannot import a backup while streaming",
        );
    }
    if payload.schema_version != BACKUP_SCHEMA_VERSION || payload.app != BACKUP_APP_NAME {
        return refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_backup",
            "Unsupported backup schema or application identifier",
        );
    }
    let preferences: Preferences =
        match strict_body(payload.preferences, &["lan_secret"], "preferences") {
            Ok(parsed) => Preferences {
                lan_secret: String::new(),
                ..parsed
            },
            Err(detail) => {
                return refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_backup", detail)
            }
        };
    let raw_routes = match payload.routes {
        Value::Array(items) => items,
        _ => {
            return refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_backup",
                "Backup routes must be an array",
            )
        }
    };
    let mut routes = Vec::with_capacity(raw_routes.len());
    for item in raw_routes {
        let route: Route = match strict_body(item, &[], "route") {
            Ok(route) => route,
            Err(detail) => {
                return refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_backup", detail)
            }
        };
        if let Err(error) = Config::validate_route(&route) {
            return refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_backup", error);
        }
        routes.push(route);
    }
    let overlay = match payload.overlay {
        None => None,
        Some(value) => {
            let parsed: crate::overlay::OverlayConfig = match serde_json::from_value(value) {
                Ok(parsed) => parsed,
                Err(error) => {
                    return refusal(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "invalid_backup",
                        format!("Invalid overlay configuration: {error}"),
                    )
                }
            };
            if let Err(error) = parsed.validate() {
                return refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_backup", error);
            }
            Some(parsed)
        }
    };
    match service.import_backup(preferences, routes, overlay).await {
        Ok((before, after)) => {
            let restart =
                crate::preferences_require_restart(&before.preferences, &after.preferences);
            Json(json!({
                "success": true,
                "restart_required": restart,
                "preferences": crate::public_preferences(&after.preferences),
                "routes": after.routes,
            }))
            .into_response()
        }
        Err(crate::EditError::Rejected(refused)) => {
            let (code, reason) = match refused.kind {
                crate::RefusalKind::Invalid => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_backup"),
                crate::RefusalKind::Connected => (StatusCode::CONFLICT, "stream_active"),
                crate::RefusalKind::Conflict => (StatusCode::CONFLICT, "backup_conflict"),
                crate::RefusalKind::ShuttingDown => {
                    (StatusCode::SERVICE_UNAVAILABLE, "shutting_down")
                }
                _ => (StatusCode::CONFLICT, "rejected"),
            };
            refusal(code, reason, refused.message)
        }
        Err(crate::EditError::NotSaved(error)) => failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Cannot import backup: {error}"),
        ),
    }
}

async fn reset(
    State(service): State<Service>,
    body: Result<Option<Json<ResetRequest>>, JsonRejection>,
) -> Response {
    if let Err(rejection) = body {
        return bad_body(rejection, INVALID_BODY);
    }
    if service.stream_active() {
        return refusal(
            StatusCode::CONFLICT,
            "stream_active",
            "A stream is active; cannot reset while streaming",
        );
    }
    match service.reset_all().await {
        Ok((before, after, secrets_cleared)) => {
            let restart =
                crate::preferences_require_restart(&before.preferences, &after.preferences);
            Json(json!({
                "success": true,
                "restart_required": restart,
                "secrets_cleared": secrets_cleared,
            }))
            .into_response()
        }
        Err(crate::EditError::Rejected(refused)) => {
            let (code, reason) = match refused.kind {
                crate::RefusalKind::Connected => (StatusCode::CONFLICT, "stream_active"),
                crate::RefusalKind::Conflict => (StatusCode::CONFLICT, "reset_conflict"),
                crate::RefusalKind::ShuttingDown => {
                    (StatusCode::SERVICE_UNAVAILABLE, "shutting_down")
                }
                _ => (StatusCode::CONFLICT, "rejected"),
            };
            refusal(code, reason, refused.message)
        }
        Err(crate::EditError::NotSaved(error)) => failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Cannot reset configuration: {error}"),
        ),
    }
}

async fn summary(State(service): State<Service>) -> Json<crate::summary::SummarySnapshot> {
    Json(service.summary.snapshot())
}
async fn support_report(State(service): State<Service>) -> Response {
    let generated =
        tokio::task::spawn_blocking(move || crate::logging::build_support_report(&service)).await;
    match generated {
        Ok((generated_at, report)) => {
            Json(json!({"generated_at": generated_at, "report": report})).into_response()
        }
        Err(_) => failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Support report unavailable",
        ),
    }
}
async fn diagnostics(State(service): State<Service>) -> Response {
    let Some(status) = service.snapshot() else {
        return failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Diagnostic status unavailable",
        );
    };
    let logs = service
        .diagnostics
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    Json(json!({"version":env!("CARGO_PKG_VERSION"),"status":status,"degraded":service.degraded_reason(),"diagnostics_degraded":service.diagnostics.is_poisoned(),"capabilities":{"h264_aac":true,"enhanced_rtmp":true,"enhanced_video":["avc1","hvc1","av01","vp09"],"enhanced_audio":["mp4a","Opus","fLaC","ac-3","ec-3",".mp3"],"multitrack":true,"aggregate":true,"dump":true,"panic":true,"updates":"desktop_only"},"logs":logs})).into_response()
}
async fn events(State(service): State<Service>) -> Response {
    let subscription = service.events.subscribe();
    let Some(snapshot) = service.snapshot() else {
        return failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Initial status unavailable",
        );
    };
    let first = futures_util::stream::once(async move {
        Ok::<_, Infallible>(Event::default().event("status").data(snapshot.to_string()))
    });
    let rest = BroadcastStream::new(subscription).filter_map(|event| async move {
        event
            .ok()
            .map(|data| Ok(Event::default().event("status").data(data)))
    });
    Sse::new(
        first
            .chain(rest)
            .take_until(service.shutdown.cancelled_owned()),
    )
    .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::{active_obs_profile_in, token_matches};

    #[test]
    fn obs_profile_reads_user_basic_first_and_prefers_safe_profile_dir() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("user.ini"),
            "[Other]\nProfile=WrongSection\n[Basic]\nProfile=UserProfile\nProfileDir=UserDir\n",
        )
        .unwrap();
        std::fs::write(
            root.path().join("global.ini"),
            "[Basic]\nProfile=GlobalProfile\n",
        )
        .unwrap();
        assert_eq!(
            active_obs_profile_in(root.path()).as_deref(),
            Some("UserDir")
        );
    }

    #[test]
    fn obs_profile_falls_back_to_profile_and_rejects_unsafe_paths() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("user.ini"),
            "[Basic]\nProfileDir=../escape\nProfile=SafeProfile\n[Other]\nProfile=WrongSection\n",
        )
        .unwrap();
        assert_eq!(
            active_obs_profile_in(root.path()).as_deref(),
            Some("SafeProfile")
        );
    }

    /// The constant-time comparison keeps the exact-match semantics.
    #[test]
    fn token_comparison_is_exact() {
        assert!(token_matches(Some("abc123"), "abc123"));
        for wrong in ["", "abc12", "abc1234", "ABC123", "abc124"] {
            assert!(!token_matches(Some(wrong), "abc123"), "{wrong}");
        }
        assert!(!token_matches(None, "abc123"));
    }
}
