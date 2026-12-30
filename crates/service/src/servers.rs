//! Read-only OBS server discovery and bounded, pinned RTMP connectivity probes.
use serde::{Deserialize, Serialize};
use std::{
    net::IpAddr,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::{
    net::{lookup_host, TcpStream},
    sync::Semaphore,
    time::timeout,
};

const MAX_URLS: usize = 16;
const MAX_PARALLEL: usize = 6;
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_PORTS: &[u16] = &[80, 443, 1935, 2096];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Server {
    pub name: String,
    pub url: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProbeResult {
    pub url: String,
    pub rtt_ms: Option<u64>,
}
#[derive(Deserialize)]
struct Services {
    #[serde(default)]
    services: Vec<ServiceEntry>,
}
#[derive(Deserialize)]
struct ServiceEntry {
    name: String,
    #[serde(default)]
    servers: Vec<ServiceServer>,
}
#[derive(Deserialize)]
struct ServiceServer {
    name: String,
    url: String,
    #[serde(default)]
    recommended: bool,
}
#[derive(Deserialize)]
struct ServiceConfig {
    settings: ServiceSettings,
}
#[derive(Deserialize)]
struct ServiceSettings {
    service: String,
    server: String,
}

/// Local OBS install and per-user service plugin locations, followed by small built-in suggestions.
pub fn discover(
    platform: &str,
    profile: &str,
    data_dir: Option<&Path>,
) -> (Vec<Server>, Option<String>) {
    let platform = platform.trim().to_ascii_lowercase();
    let mut files = Vec::new();
    if let Some(data_dir) = data_dir {
        files.push(data_dir.join("obs-studio/plugin_config/rtmp-services/services.json"));
    }
    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        files.push(
            PathBuf::from(program_files)
                .join("obs-studio/data/obs-plugins/rtmp-services/services.json"),
        );
    }
    if let Some(program_files) = std::env::var_os("ProgramFiles(x86)") {
        files.push(
            PathBuf::from(program_files)
                .join("obs-studio/data/obs-plugins/rtmp-services/services.json"),
        );
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        files.push(
            PathBuf::from(appdata).join("obs-studio/plugin_config/rtmp-services/services.json"),
        );
    }
    let mut servers = Vec::new();
    for path in files {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(catalogue) = serde_json::from_slice::<Services>(&bytes) {
                for service in catalogue
                    .services
                    .into_iter()
                    .filter(|s| service_matches(&s.name, &platform))
                {
                    let mut service_servers = service.servers;
                    service_servers.sort_by_key(|server| !server.recommended);
                    for server in service_servers {
                        if valid_public_server_url(&server.url) {
                            servers.push(Server {
                                name: if server.name.is_empty() {
                                    service.name.clone()
                                } else {
                                    server.name
                                },
                                url: server.url,
                            });
                        }
                    }
                }
            }
        }
    }
    for (name, url) in suggestions(&platform) {
        if valid_public_server_url(url) {
            servers.push(Server {
                name: (*name).into(),
                url: (*url).into(),
            });
        }
    }
    servers.sort_by(|a, b| a.name.cmp(&b.name).then(a.url.cmp(&b.url)));
    let mut seen_urls = std::collections::HashSet::new();
    servers.retain(|server| seen_urls.insert(server.url.to_ascii_lowercase()));
    // Read the active OBS service server only; never deserialize or return the key.
    let active_url = data_dir
        .and_then(|root| active_profile_server_at(root, profile, &platform))
        .filter(|url| valid_public_server_url(url));
    if let Some(url) = active_url.as_ref() {
        if !servers
            .iter()
            .any(|server| server.url.eq_ignore_ascii_case(url))
        {
            servers.push(Server {
                name: "Active OBS server".into(),
                url: url.clone(),
            });
            servers.sort_by(|a, b| a.name.cmp(&b.name).then(a.url.cmp(&b.url)));
        }
    }
    (servers, active_url)
}

fn service_matches(name: &str, platform: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let aliases: &[&str] = match platform {
        "twitch" => &["twitch"],
        "youtube" => &["youtube", "you tube"],
        "kick" => &["kick"],
        "tiktok" => &["tiktok", "tik tok"],
        "restream" => &["restream"],
        _ => &["custom"],
    };
    aliases.iter().any(|needle| name.contains(needle))
}
fn suggestions(platform: &str) -> &'static [(&'static str, &'static str)] {
    match platform {
        "twitch" => &[("Twitch Auto", "rtmp://live.twitch.tv/app")],
        "youtube" => &[("YouTube Primary", "rtmps://a.rtmps.youtube.com/live2")],
        "kick" => &[(
            "Kick",
            "rtmps://fa723fc1b171.global-contribute.live-video.net:443/app",
        )],
        "tiktok" => &[("TikTok", "rtmp://push.tiktok.com/live")],
        "restream" => &[("Restream", "rtmp://live.restream.io/live")],
        _ => &[],
    }
}
fn active_profile_server_at(appdata: &Path, profile: &str, platform: &str) -> Option<String> {
    let profile = safe_profile_path(profile)?;
    if profile.as_os_str().is_empty() {
        return None;
    }
    let file = appdata
        .join("obs-studio/basic/profiles")
        .join(profile)
        .join("service.json");
    let config: ServiceConfig = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    if !service_matches(&config.settings.service, platform)
        || config.settings.server.eq_ignore_ascii_case("auto")
    {
        return None;
    }
    Some(config.settings.server)
}

fn safe_profile_path(value: &str) -> Option<PathBuf> {
    use std::path::Component;
    let path = Path::new(value.trim());
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return None;
    }
    Some(path.to_path_buf())
}

pub fn valid_public_server_url(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw) else {
        return false;
    };
    if !matches!(url.scheme(), "rtmp" | "rtmps")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host_str().is_none()
    {
        return false;
    }
    let port = url
        .port()
        .unwrap_or(if url.scheme() == "rtmps" { 443 } else { 1935 });
    PROBE_PORTS.contains(&port)
        && url
            .host_str()
            .and_then(|host| host.parse::<IpAddr>().ok())
            .is_none_or(public_ip)
        && url.path().len() <= 256
        && !url.path().split('/').any(|s| s.len() >= 19)
}

pub async fn probe(urls: Vec<String>) -> (Vec<ProbeResult>, Option<String>) {
    let semaphore = std::sync::Arc::new(Semaphore::new(MAX_PARALLEL));
    let tasks = urls.into_iter().take(MAX_URLS).map(|url| {
        let semaphore = semaphore.clone();
        tokio::spawn(async move {
            let Ok(_permit) = semaphore.acquire_owned().await else {
                return ProbeResult { url, rtt_ms: None };
            };
            let rtt_ms = probe_one(&url).await;
            ProbeResult { url, rtt_ms }
        })
    });
    let mut results = futures_util::future::join_all(tasks)
        .await
        .into_iter()
        .filter_map(Result::ok)
        .collect::<Vec<_>>();
    results.sort_by(|a, b| {
        a.rtt_ms
            .unwrap_or(u64::MAX)
            .cmp(&b.rtt_ms.unwrap_or(u64::MAX))
    });
    let recommended = results
        .iter()
        .find(|r| r.rtt_ms.is_some())
        .map(|r| r.url.clone());
    (results, recommended)
}

async fn probe_one(raw: &str) -> Option<u64> {
    if !valid_public_server_url(raw) {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    let host = url.host_str()?.to_owned();
    let port = url
        .port()
        .unwrap_or(if url.scheme() == "rtmps" { 443 } else { 1935 });
    let addresses = timeout(ATTEMPT_TIMEOUT, lookup_host((host.as_str(), port)))
        .await
        .ok()?
        .ok()?
        .collect::<Vec<_>>();
    if addresses.is_empty() || addresses.iter().any(|a| !public_ip(a.ip())) {
        return None;
    }
    let mut measured = Vec::new();
    for _ in 0..2 {
        let address = *addresses.first()?;
        let start = Instant::now();
        let result = timeout(ATTEMPT_TIMEOUT, async {
            let socket = TcpStream::connect(address).await.ok()?;
            if url.scheme() == "rtmps" {
                let roots = rustls::RootCertStore::from_iter(
                    webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
                );
                let config = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()
                .ok()?
                .with_root_certificates(roots)
                .with_no_client_auth();
                let name = rustls::pki_types::ServerName::try_from(host.clone()).ok()?;
                let mut stream = tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
                    .connect(name, socket)
                    .await
                    .ok()?;
                open_delay_rtmp::client_handshake(&mut stream).await.ok()?;
            } else {
                let mut stream = socket;
                open_delay_rtmp::client_handshake(&mut stream).await.ok()?;
            }
            Some(start.elapsed().as_millis() as u64)
        })
        .await
        .ok()
        .flatten();
        if let Some(ms) = result {
            measured.push(ms);
        }
    }
    if measured.is_empty() {
        None
    } else {
        Some(measured.iter().sum::<u64>() / measured.len() as u64)
    }
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_multicast()
                || ip.is_unspecified()
                || a == 0
                || a == 10
                || (a == 100 && (64..=127).contains(&b))
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
                || (a == 192 && b == 0 && (c == 0 || c == 2))
                || (a == 192 && b == 88 && c == 99)
                || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
                || (a == 203 && b == 0 && c == 113)
                || a >= 240)
        }
        IpAddr::V6(ip) => {
            let segments = ip.segments();
            if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
                return false;
            }
            if (segments[0] & 0xe000) != 0x2000 {
                return false;
            }
            !(segments[0] == 0x2001
                && (segments[1] == 0x0000 || segments[1] == 0x0002 || segments[1] == 0x0db8))
                && segments[0] != 0x2002
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_private_hosts_keys_credentials_and_unusual_ports() {
        for value in [
            "rtmp://127.0.0.1:1935/app",
            "rtmp://10.1.2.3/app",
            "rtmp://user@public.example/app",
            "rtmp://public.example/app/this_is_a_stream_key",
            "rtmp://public.example:4444/app",
            "rtmp://public.example/app?key=x",
        ] {
            assert!(!valid_public_server_url(value), "{value}");
        }
        assert!(valid_public_server_url(
            "rtmps://ingest.example.com:443/app"
        ));
    }

    #[test]
    fn reads_only_matching_local_catalogue_server_fields() {
        let root = tempfile::tempdir().unwrap();
        let file = root
            .path()
            .join("obs-studio/plugin_config/rtmp-services/services.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            file,
            r#"{"services":[{"name":"YouTube - RTMPS","servers":[{"name":"Primary","url":"rtmps://a.rtmps.youtube.com/live2","recommended":true}]}]}"#,
        )
        .unwrap();
        let (servers, _) = discover("youtube", "", Some(root.path()));
        assert!(servers.iter().any(|server| {
            server.name == "Primary" && server.url == "rtmps://a.rtmps.youtube.com/live2"
        }));
    }

    #[test]
    fn active_server_is_validated_key_is_ignored_and_missing_profile_has_no_fallback() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("obs-studio/basic/profiles/Live");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("service.json"),
            r#"{"key":"outer parasite","other":{"service":"Twitch"},"settings":{"key":"must never be materialized","service":"Twitch","server":"rtmps://custom.example/live"}}"#,
        )
        .unwrap();
        assert_eq!(
            active_profile_server_at(root.path(), "Live", "twitch").as_deref(),
            Some("rtmps://custom.example/live")
        );
        assert_eq!(discover("twitch", "Missing", Some(root.path())).1, None);
        let (servers, active) = discover("twitch", "Live", Some(root.path()));
        assert_eq!(active.as_deref(), Some("rtmps://custom.example/live"));
        assert!(servers
            .iter()
            .any(|server| server.url == "rtmps://custom.example/live"));
    }

    #[test]
    fn obs_auto_does_not_choose_an_arbitrary_active_server() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("obs-studio/basic/profiles/Live");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("service.json"),
            r#"{"settings":{"service":"Twitch","server":"Auto"}}"#,
        )
        .unwrap();
        let (servers, active) = discover("twitch", "Live", Some(root.path()));
        assert!(!servers.is_empty());
        assert_eq!(active, None);
    }

    #[tokio::test]
    async fn probe_refuses_private_ip_before_opening_a_socket() {
        assert_eq!(probe_one("rtmp://127.0.0.1:1935/app").await, None);
    }
}
