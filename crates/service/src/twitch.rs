//! C-7: Twitch ingest servers, read from Twitch's public directory only when
//! the user asks for it (`POST /api/v1/twitch/ingests`). Nothing is sent but
//! a plain `GET` with a generic User-Agent; no request at startup or in the
//! background, and the result only lives in memory for a few minutes.
use open_delay_core::Config;
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};

/// Twitch's public ingest directory (https, certificates verified).
pub const TWITCH_INGESTS_URL: &str = "https://ingest.twitch.tv/ingests";
/// The real answer is about 20 KB; anything far bigger is refused.
pub const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_HEADER_BYTES: usize = 16 * 1024;
/// Connection, TLS, request and whole response together.
const FETCH_TIMEOUT: Duration = Duration::from_secs(6);
const CACHE_TTL: Duration = Duration::from_secs(300);
const MAX_INGESTS: usize = 200;

/// One server, ready for the route's server field.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Ingest {
    pub name: String,
    /// Twitch's template (secure one when published), `{stream_key}` included.
    pub url_template: String,
    /// The template without `/{stream_key}`: the key stays in OBS.
    pub rtmps_url: String,
    /// Twitch's order for the requesting network (lowest first).
    pub priority: i64,
    /// Twitch's own `default` flag.
    pub default: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IngestError {
    Unreachable,
    Timeout,
    Status,
    TooLarge,
    Invalid,
}
impl IngestError {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Unreachable => "twitch_unreachable",
            Self::Timeout => "twitch_timeout",
            Self::Status => "twitch_http_error",
            Self::TooLarge => "twitch_response_too_large",
            Self::Invalid => "twitch_invalid_response",
        }
    }
    pub fn message(self) -> &'static str {
        match self {
            Self::Unreachable => "Twitch could not be reached; check the internet connection",
            Self::Timeout => "Twitch did not answer in time",
            Self::Status => "Twitch refused the request",
            Self::TooLarge => "Twitch's answer is larger than expected",
            Self::Invalid => "Twitch's answer could not be read",
        }
    }
}

enum Endpoint {
    Twitch,
    /// Plain HTTP on loopback, only built by `for_local_test`.
    Local {
        port: u16,
        path: String,
    },
}

/// Fetches and caches the list. One fetch at a time: simultaneous clicks
/// share the answer.
pub struct IngestDirectory {
    endpoint: Endpoint,
    timeout: Duration,
    cache: tokio::sync::Mutex<Option<(Instant, Arc<Vec<Ingest>>)>>,
    requests: AtomicU64,
}

impl Default for IngestDirectory {
    fn default() -> Self {
        Self::new(Endpoint::Twitch, FETCH_TIMEOUT)
    }
}

impl IngestDirectory {
    fn new(endpoint: Endpoint, timeout: Duration) -> Self {
        Self {
            endpoint,
            timeout,
            cache: tokio::sync::Mutex::new(None),
            requests: AtomicU64::new(0),
        }
    }
    /// Test seam: a plain-HTTP directory on `http://127.0.0.1:<port>/<path>`.
    /// Any other address is refused, so it can never reach the network.
    #[doc(hidden)]
    pub fn for_local_test(url: &str, timeout: Duration) -> Result<Self, String> {
        let parsed = url::Url::parse(url).map_err(|e| e.to_string())?;
        match (parsed.scheme(), parsed.host_str(), parsed.port()) {
            ("http", Some("127.0.0.1"), Some(port)) => Ok(Self::new(
                Endpoint::Local {
                    port,
                    path: parsed.path().to_owned(),
                },
                timeout,
            )),
            _ => Err("test directory must be http://127.0.0.1:<port>/...".into()),
        }
    }
    /// Network fetches started since this engine started.
    pub fn requests(&self) -> u64 {
        self.requests.load(Ordering::SeqCst)
    }
    /// The servers, sorted by Twitch's priority, and whether they came from
    /// the in-memory cache.
    pub async fn list(&self) -> Result<(Arc<Vec<Ingest>>, bool), IngestError> {
        let mut cache = self.cache.lock().await;
        if let Some((at, ingests)) = cache.as_ref() {
            if at.elapsed() < CACHE_TTL {
                return Ok((ingests.clone(), true));
            }
        }
        self.requests.fetch_add(1, Ordering::SeqCst);
        let body = tokio::time::timeout(self.timeout, self.fetch())
            .await
            .map_err(|_| IngestError::Timeout)??;
        let ingests = Arc::new(parse_ingests(&body)?);
        *cache = Some((Instant::now(), ingests.clone()));
        Ok((ingests, false))
    }
    async fn fetch(&self) -> Result<Vec<u8>, IngestError> {
        match &self.endpoint {
            Endpoint::Twitch => {
                let host = "ingest.twitch.tv";
                let socket = TcpStream::connect((host, 443))
                    .await
                    .map_err(|_| IngestError::Unreachable)?;
                let roots = rustls::RootCertStore::from_iter(
                    webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
                );
                let config = rustls::ClientConfig::builder_with_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()
                .map_err(|_| IngestError::Unreachable)?
                .with_root_certificates(roots)
                .with_no_client_auth();
                let name = rustls::pki_types::ServerName::try_from(host)
                    .map_err(|_| IngestError::Unreachable)?;
                let stream = tokio_rustls::TlsConnector::from(Arc::new(config))
                    .connect(name, socket)
                    .await
                    .map_err(|_| IngestError::Unreachable)?;
                http_get(stream, host, "/ingests").await
            }
            Endpoint::Local { port, path } => {
                let socket = TcpStream::connect(("127.0.0.1", *port))
                    .await
                    .map_err(|_| IngestError::Unreachable)?;
                http_get(socket, "127.0.0.1", path).await
            }
        }
    }
}

/// HTTP/1.1 `GET` with `Connection: close`; returns the decoded body.
async fn http_get<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    host: &str,
    path: &str,
) -> Result<Vec<u8>, IngestError> {
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Open-Delay\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|_| IngestError::Unreachable)?;
    let limit = MAX_RESPONSE_BYTES + MAX_HEADER_BYTES;
    let mut response = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                response.extend_from_slice(&chunk[..n]);
                if response.len() > limit {
                    return Err(IngestError::TooLarge);
                }
                if let Some(done) = framed_body(&response) {
                    return done;
                }
            }
            // A TLS peer closing without close_notify: the framing check
            // below still refuses a truncated body.
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(_) => return Err(IngestError::Unreachable),
        }
    }
    decode_response(&response)
}

/// AGY minor 8: the answer once its framing (`Content-Length`, or the last
/// chunk) says it is complete, without waiting for the peer to close; `None`
/// while more bytes are needed or only EOF can end the body.
fn framed_body(response: &[u8]) -> Option<Result<Vec<u8>, IngestError>> {
    let end = response.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&response[..end]).to_ascii_lowercase();
    let framed = head.split("\r\n").skip(1).any(|line| {
        line.starts_with("content-length:")
            || line.starts_with("transfer-encoding:") && line.contains("chunked")
    });
    match decode_response(response) {
        // Truncated framing: keep reading.
        Err(IngestError::Invalid) => None,
        Ok(_) if !framed => None,
        done => Some(done),
    }
}

fn decode_response(response: &[u8]) -> Result<Vec<u8>, IngestError> {
    let end = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or(IngestError::Invalid)?;
    if end > MAX_HEADER_BYTES {
        return Err(IngestError::TooLarge);
    }
    let head = std::str::from_utf8(&response[..end]).map_err(|_| IngestError::Invalid)?;
    let body = &response[end + 4..];
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or_default();
    let mut parts = status.split_whitespace();
    if !parts.next().is_some_and(|v| v.starts_with("HTTP/1.")) {
        return Err(IngestError::Invalid);
    }
    if parts.next() != Some("200") {
        return Err(IngestError::Status);
    }
    let (mut chunked, mut length) = (false, None);
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
        if name == "transfer-encoding" {
            chunked = value.to_ascii_lowercase().contains("chunked");
        } else if name == "content-length" {
            length = Some(value.parse::<usize>().map_err(|_| IngestError::Invalid)?);
        } else if name == "content-encoding" && !value.eq_ignore_ascii_case("identity") {
            return Err(IngestError::Invalid);
        }
    }
    let body = if chunked {
        decode_chunked(body)?
    } else if let Some(length) = length {
        if length > MAX_RESPONSE_BYTES {
            return Err(IngestError::TooLarge);
        }
        body.get(..length).ok_or(IngestError::Invalid)?.to_vec()
    } else {
        body.to_vec()
    };
    if body.len() > MAX_RESPONSE_BYTES {
        return Err(IngestError::TooLarge);
    }
    Ok(body)
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, IngestError> {
    let mut body = Vec::new();
    loop {
        let line = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or(IngestError::Invalid)?;
        let size = std::str::from_utf8(&data[..line]).map_err(|_| IngestError::Invalid)?;
        let size = size.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size, 16).map_err(|_| IngestError::Invalid)?;
        data = &data[line + 2..];
        if size == 0 {
            return Ok(body);
        }
        if body.len().saturating_add(size) > MAX_RESPONSE_BYTES {
            return Err(IngestError::TooLarge);
        }
        let chunk = data.get(..size).ok_or(IngestError::Invalid)?;
        body.extend_from_slice(chunk);
        data = data
            .get(size..)
            .and_then(|rest| rest.strip_prefix(b"\r\n"))
            .ok_or(IngestError::Invalid)?;
    }
}

#[derive(Deserialize)]
struct RawDirectory {
    ingests: Vec<RawIngest>,
}
#[derive(Deserialize)]
struct RawIngest {
    name: String,
    // SR5: the plain `url_template` is ignored (unknown fields are skipped).
    #[serde(default)]
    url_template_secure: Option<String>,
    #[serde(default)]
    priority: Option<f64>,
    #[serde(default)]
    default: bool,
    #[serde(default)]
    availability: Option<f64>,
}

/// Keeps the servers whose address passes the route validation (scheme,
/// no credentials, SEC7 stream-key check) once `/{stream_key}` is removed.
/// SR5: only `rtmps://` servers (`url_template_secure`) are kept; plain
/// `rtmp://` entries would send the stream key in clear text.
pub fn parse_ingests(body: &[u8]) -> Result<Vec<Ingest>, IngestError> {
    let raw: RawDirectory = serde_json::from_slice(body).map_err(|_| IngestError::Invalid)?;
    let mut check = Config::initial()
        .routes
        .into_iter()
        .find(|route| route.platform == "twitch")
        .ok_or(IngestError::Invalid)?;
    check.enabled = true;
    let mut ingests: Vec<Ingest> = raw
        .ingests
        .into_iter()
        .filter(|raw| raw.availability.is_none_or(|a| a > 0.0))
        .filter_map(|raw| {
            // SR5: RTMPS only; the stream key never travels in clear text.
            let template = raw.url_template_secure?.trim().to_owned();
            if !template.starts_with("rtmps://") {
                return None;
            }
            let server = template.strip_suffix("/{stream_key}")?.to_owned();
            check.upstream_url.clone_from(&server);
            Config::validate_route(&check).ok()?;
            let name: String = raw
                .name
                .chars()
                .filter(|c| !c.is_control())
                .take(80)
                .collect();
            let name = name.trim().to_owned();
            (!name.is_empty()).then_some(Ingest {
                name,
                url_template: template,
                rtmps_url: server,
                priority: raw.priority.map_or(i64::MAX, |p| p as i64),
                default: raw.default,
            })
        })
        .collect();
    // Stable: equal priorities keep Twitch's order.
    ingests.sort_by_key(|ingest| ingest.priority);
    ingests.truncate(MAX_INGESTS);
    if ingests.is_empty() {
        return Err(IngestError::Invalid);
    }
    Ok(ingests)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_and_length_framing() {
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nabcd\r\n2;x=y\r\nef\r\n0\r\n\r\n";
        assert_eq!(decode_response(chunked).unwrap(), b"abcdef");
        let truncated = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10\r\nabcd";
        assert_eq!(decode_response(truncated), Err(IngestError::Invalid));
        let length = b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabcdef";
        assert_eq!(decode_response(length).unwrap(), b"abc");
        let short = b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc";
        assert_eq!(decode_response(short), Err(IngestError::Invalid));
        let refused = b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(decode_response(refused), Err(IngestError::Status));
        let gzip = b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\n\r\n..";
        assert_eq!(decode_response(gzip), Err(IngestError::Invalid));
    }

    #[test]
    fn keeps_only_valid_rtmps_servers_in_priority_order() {
        let body = br#"{"ingests":[
            {"_id":2,"availability":1.0,"default":false,"name":"Europe (Paris)","url_template":"rtmp://euw30.contribute.live-video.net/app/{stream_key}","url_template_secure":"rtmps://euw30.contribute.live-video.net/app/{stream_key}","priority":1},
            {"_id":0,"availability":1.0,"default":false,"name":"Default","url_template":"rtmp://ingest.global-contribute.live-video.net/app/{stream_key}","url_template_secure":"rtmps://ingest.global-contribute.live-video.net/app/{stream_key}","priority":0},
            {"name":"Plain only","url_template":"rtmp://plain.example/app/{stream_key}","priority":5},
            {"name":"Down","availability":0.0,"url_template_secure":"rtmps://down.example/app/{stream_key}","priority":2},
            {"name":"No key slot","url_template_secure":"rtmps://odd.example/app","priority":3},
            {"name":"Key-like","url_template_secure":"rtmps://odd.example/live_123456789_AbCdEfGhIjKlMnOpQrStUv/{stream_key}","priority":4},
            {"name":"Credentials","url_template_secure":"rtmps://user:pass@odd.example/app/{stream_key}","priority":4},
            {"name":"Plain as secure","url_template_secure":"rtmp://plain2.example/app/{stream_key}","priority":6}
        ]}"#;
        let ingests = parse_ingests(body).unwrap();
        let names: Vec<_> = ingests.iter().map(|i| i.name.as_str()).collect();
        // SR5: only RTMPS servers; a plain rtmp:// entry is left out.
        assert_eq!(names, ["Default", "Europe (Paris)"]);
        assert_eq!(
            ingests[0].rtmps_url,
            "rtmps://ingest.global-contribute.live-video.net/app"
        );
        assert_eq!(
            ingests[0].url_template,
            "rtmps://ingest.global-contribute.live-video.net/app/{stream_key}"
        );
        assert!(ingests.iter().all(|i| i.rtmps_url.starts_with("rtmps://")));
        assert_eq!(
            parse_ingests(br#"{"ingests":[]}"#),
            Err(IngestError::Invalid)
        );
        assert_eq!(parse_ingests(b"<html>"), Err(IngestError::Invalid));
    }

    /// AGY minor 8: a framed answer (`Content-Length` or chunked end) is
    /// complete without EOF, behind a proxy that ignores `Connection: close`.
    #[tokio::test]
    async fn agy_m8_framed_answer_completes_without_eof() {
        for answer in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc"[..],
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n"[..],
        ] {
            let (client, mut server) = tokio::io::duplex(64 * 1024);
            server.write_all(answer).await.unwrap();
            let body = tokio::time::timeout(
                Duration::from_secs(1),
                http_get(client, "127.0.0.1", "/ingests"),
            )
            .await
            .expect("waited for EOF after a complete answer");
            assert_eq!(body.unwrap(), b"abc");
            drop(server);
        }
    }

    #[test]
    fn test_seam_only_accepts_loopback_http() {
        for url in [
            "https://ingest.twitch.tv/ingests",
            "http://ingest.twitch.tv/ingests",
            "http://localhost:80/ingests",
            "http://127.0.0.1/ingests",
        ] {
            assert!(IngestDirectory::for_local_test(url, FETCH_TIMEOUT).is_err());
        }
        assert!(
            IngestDirectory::for_local_test("http://127.0.0.1:9/ingests", FETCH_TIMEOUT).is_ok()
        );
    }
}
