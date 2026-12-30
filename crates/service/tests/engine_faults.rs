//! Engine fault injection with a local fake upstream: ports 0, temporary data,
//! never a real platform.
use open_delay_core::{
    Action, Command, CommandResult, Config, Controller, DiskHistory, RouteStatus,
};
use open_delay_rtmp::{
    self as rtmp,
    amf0::{self, Value},
    ChunkReader, ChunkWriter, Message,
};
use open_delay_service::{engine, Service};
use sha2::Digest;
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    net::{
        tcp::{OwnedReadHalf, OwnedWriteHalf},
        TcpListener, TcpStream,
    },
    sync::{broadcast, oneshot, watch},
    task::JoinHandle,
    time::{timeout, timeout_at, Instant},
};
use tokio_util::sync::CancellationToken;

type Reader = ChunkReader<OwnedReadHalf>;
type Writer = ChunkWriter<OwnedWriteHalf>;

fn service(dir: &std::path::Path, upstream: SocketAddr) -> Service {
    let history = DiskHistory::new(dir.join("faults.ring"), 64 * 1024 * 1024, 1024 * 1024).unwrap();
    service_with(
        dir,
        upstream,
        &["custom"],
        engine::History::new(history).unwrap(),
    )
}

/// `routes` are enabled and all publish to the same fake platform.
fn service_with(
    dir: &std::path::Path,
    upstream: SocketAddr,
    routes: &[&str],
    history: engine::History,
) -> Service {
    service_with_mirrors(dir, upstream, routes, history, Vec::new())
}

fn service_with_mirrors(
    dir: &std::path::Path,
    upstream: SocketAddr,
    routes: &[&str],
    history: engine::History,
    mirrors: Vec<open_delay_core::MirrorTarget>,
) -> Service {
    let mut config = Config::initial();
    for route in config
        .routes
        .iter_mut()
        .filter(|route| routes.contains(&route.id.as_str()))
    {
        route.enabled = true;
        route.upstream_url = format!("rtmp://{upstream}/live");
        route.mirrors = mirrors.clone();
    }
    let (events, _) = broadcast::channel(64);
    let (wake, _) = watch::channel(0);
    let service = Service {
        controller: Arc::new(Mutex::new(Controller::new(config).unwrap())),
        history: Arc::new(history),
        token: Arc::new("test-token".into()),
        config_path: Arc::new(dir.join("config.json")),
        ui_dir: Arc::new(dir.into()),
        events,
        wake,
        shutdown: CancellationToken::new(),
        api_port: 1,
        rtmp_port: 0,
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
    };
    for mirror in &mirrors {
        let account = sha2::Sha256::digest(
            format!("custom\0{}\0{}", mirror.id, mirror.upstream_url).as_bytes(),
        );
        let account = format!(
            "mirror.{}",
            account
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        service.mirror_session_keys.lock().unwrap().insert(
            account,
            (
                mirror.upstream_url.clone(),
                open_delay_core::Zeroizing::new(format!("mirror-key-{}", mirror.id)),
            ),
        );
    }
    service
}

async fn start_ingest(service: &Service) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    (
        address,
        tokio::spawn(engine::serve(listener, service.clone())),
    )
}

fn route_status(service: &Service) -> RouteStatus {
    status_of(service, "custom")
}
async fn wait_route_status(
    service: &Service,
    limit: Duration,
    done: impl Fn(&RouteStatus) -> bool,
) -> RouteStatus {
    let deadline = Instant::now() + limit;
    loop {
        let status = route_status(service);
        if done(&status) {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "route state not reached: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
fn status_of(service: &Service, id: &str) -> RouteStatus {
    service
        .lock_controller()
        .snapshot()
        .routes
        .into_iter()
        .find(|route| route.id == id)
        .unwrap()
}

async fn send(writer: &mut Writer, message: Message) {
    timeout(Duration::from_secs(10), writer.write_message(&message))
        .await
        .expect("write timed out")
        .expect("write failed");
}

async fn command(reader: &mut Reader) -> (Message, amf0::Command) {
    loop {
        let message = timeout(Duration::from_secs(10), reader.read_message())
            .await
            .expect("read timed out")
            .expect("read failed");
        if matches!(message.type_id, rtmp::COMMAND_AMF0 | rtmp::COMMAND_AMF3) {
            if let Ok(command) = amf0::command(&message) {
                return (message, command);
            }
        }
    }
}

fn media(type_id: u8, timestamp: u32, payload: Vec<u8>) -> Message {
    Message {
        csid: if type_id == rtmp::VIDEO { 6 } else { 4 },
        timestamp,
        type_id,
        stream_id: 1,
        payload: payload.into(),
    }
}
fn video_config() -> Message {
    media(rtmp::VIDEO, 0, vec![0x17, 0, 0, 0, 0, 1, 0x64, 0, 0x1f])
}
fn audio_config() -> Message {
    media(rtmp::AUDIO, 0, vec![0xaf, 0, 0x12, 0x10])
}
/// An AVC keyframe carrying its own source timestamp after the AVC header.
fn keyframe(timestamp: u32, padding: usize) -> Message {
    let mut payload = vec![0x17, 1, 0, 0, 0];
    payload.extend_from_slice(&u64::from(timestamp).to_be_bytes());
    payload.resize(payload.len() + padding, 0);
    media(rtmp::VIDEO, timestamp, payload)
}
fn embedded_source(message: &Message) -> u64 {
    u64::from_be_bytes(message.payload[5..13].try_into().unwrap())
}
fn is_coded_video(message: &Message) -> bool {
    message.type_id == rtmp::VIDEO && message.payload.len() > 1 && message.payload[1] == 1
}

/// OBS-like publisher on the local ingest; the reader is drained in background.
async fn publish(ingest: SocketAddr) -> Writer {
    publish_app(ingest, "custom").await
}
async fn publish_app(ingest: SocketAddr, app: &str) -> Writer {
    publish_named(ingest, app, "local-test-key").await
}
async fn publish_named(ingest: SocketAddr, app: &str, name: &str) -> Writer {
    let mut socket = TcpStream::connect(ingest).await.unwrap();
    rtmp::client_handshake(&mut socket).await.unwrap();
    let (read, write_half) = socket.into_split();
    let mut reader = ChunkReader::new(read);
    let mut writer = ChunkWriter::new(write_half);
    send(
        &mut writer,
        rtmp::command_message(
            "connect",
            1.0,
            0,
            vec![Value::object([("app", Value::String(app.into()))])],
        )
        .unwrap(),
    )
    .await;
    while command(&mut reader).await.1.name != "_result" {}
    send(
        &mut writer,
        rtmp::command_message("createStream", 2.0, 0, vec![Value::Null]).unwrap(),
    )
    .await;
    while command(&mut reader).await.1.transaction_id != 2.0 {}
    send(
        &mut writer,
        rtmp::command_message(
            "publish",
            3.0,
            1,
            vec![
                Value::Null,
                Value::String(name.into()),
                Value::String("live".into()),
            ],
        )
        .unwrap(),
    )
    .await;
    loop {
        let (_, status) = command(&mut reader).await;
        let code = status
            .arguments
            .get(1)
            .and_then(|value| value.get("code"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if code.as_deref() == Some("NetStream.Publish.Start") {
            break;
        }
    }
    tokio::spawn(async move { while reader.read_message().await.is_ok() {} });
    writer
}

/// Fake platform: accepts connect/createStream/publish and optionally waits
/// for `gate` before confirming the publication.
async fn accept_publish(
    listener: &TcpListener,
    gate: Option<oneshot::Receiver<()>>,
) -> (Reader, Writer) {
    let (mut socket, _) = listener.accept().await.unwrap();
    rtmp::server_handshake(&mut socket).await.unwrap();
    let (read, write_half) = socket.into_split();
    let mut reader = ChunkReader::new(read);
    let mut writer = ChunkWriter::new(write_half);
    loop {
        let (message, command) = command(&mut reader).await;
        match command.name.as_str() {
            "connect" => {
                send(
                    &mut writer,
                    rtmp::connect_result(command.transaction_id).unwrap(),
                )
                .await
            }
            "createStream" => {
                send(
                    &mut writer,
                    rtmp::create_stream_result(command.transaction_id, 1).unwrap(),
                )
                .await
            }
            "publish" => {
                if let Some(gate) = gate {
                    let _ = gate.await;
                }
                send(
                    &mut writer,
                    rtmp::on_status(message.stream_id, "NetStream.Publish.Start", "Ready").unwrap(),
                )
                .await;
                return (reader, writer);
            }
            _ => {}
        }
    }
}

/// Fake upstream that records the exact RTMP publish name it receives.
async fn accept_publish_key(listener: &TcpListener) -> (Reader, Writer, String) {
    let (mut socket, _) = listener.accept().await.unwrap();
    rtmp::server_handshake(&mut socket).await.unwrap();
    let (read, write_half) = socket.into_split();
    let mut reader = ChunkReader::new(read);
    let mut writer = ChunkWriter::new(write_half);
    loop {
        let (message, command) = command(&mut reader).await;
        match command.name.as_str() {
            "connect" => {
                send(
                    &mut writer,
                    rtmp::connect_result(command.transaction_id).unwrap(),
                )
                .await
            }
            "createStream" => {
                send(
                    &mut writer,
                    rtmp::create_stream_result(command.transaction_id, 1).unwrap(),
                )
                .await
            }
            "publish" => {
                let key = command
                    .arguments
                    .get(1)
                    .and_then(Value::as_str)
                    .expect("upstream publish name")
                    .to_owned();
                send(
                    &mut writer,
                    rtmp::on_status(message.stream_id, "NetStream.Publish.Start", "Ready").unwrap(),
                )
                .await;
                return (reader, writer, key);
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn one_obs_publish_fans_out_to_primary_and_two_independent_mirrors() {
    let dir = tempfile::tempdir().unwrap();
    let primary = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mirrors = [
        ("m1", first.local_addr().unwrap()),
        ("m2", second.local_addr().unwrap()),
    ]
    .into_iter()
    .map(|(id, address)| open_delay_core::MirrorTarget {
        id: id.into(),
        name: format!("Mirror {id}"),
        platform: "test".into(),
        upstream_url: format!("rtmp://{address}/live"),
        enabled: true,
        key_storage: open_delay_core::MirrorKeyStorage::SessionOnly,
    })
    .collect();
    let service = service_with_mirrors(
        dir.path(),
        primary.local_addr().unwrap(),
        &["custom"],
        engine::History::new(
            DiskHistory::new(
                dir.path().join("mirror.ring"),
                64 * 1024 * 1024,
                1024 * 1024,
            )
            .unwrap(),
        )
        .unwrap(),
        mirrors,
    );
    let (ingest, server) = start_ingest(&service).await;
    let collect = |destination: &'static str, listener: TcpListener| {
        let service = service.clone();
        tokio::spawn(async move {
            let (mut reader, writer, key) = accept_publish_key(&listener).await;
            let config = timeout(Duration::from_secs(8), reader.read_message())
                .await
                .unwrap_or_else(|_| panic!("{destination}: timed out waiting for codec config"))
                .unwrap_or_else(|error| panic!("{destination}: codec config read failed: {error}"));
            let mut coded = None;
            for _ in 0..8 {
                let message = timeout(Duration::from_secs(8), reader.read_message())
                    .await
                    .unwrap_or_else(|_| {
                        panic!(
                            "{destination}: timed out waiting for keyframe; mirrors={:?}",
                            route_status(&service).mirrors
                        )
                    })
                    .unwrap_or_else(|error| panic!("{destination}: keyframe read failed: {error}"));
                if is_coded_video(&message) {
                    coded = Some(message);
                    break;
                }
            }
            // Keep both socket halves open until every destination has
            // received its keyframe. Dropping the primary reader here makes
            // the next engine write fail and resets mirror queues while
            // their workers may still be connecting.
            (
                key,
                config,
                coded.expect("keyframe reached destination"),
                reader,
                writer,
            )
        })
    };
    let primary_out = collect("primary", primary);
    let first_out = collect("mirror m1", first);
    let second_out = collect("mirror m2", second);
    let mut publisher = publish(ingest).await;
    send(&mut publisher, video_config()).await;
    send(&mut publisher, keyframe(0, 0)).await;
    send(&mut publisher, keyframe(100, 0)).await;
    let outputs = timeout(Duration::from_secs(12), async {
        (
            primary_out.await.unwrap(),
            first_out.await.unwrap(),
            second_out.await.unwrap(),
        )
    })
    .await
    .expect("fan-out should reach all destinations");
    assert_eq!(outputs.0 .0, "local-test-key");
    assert_eq!(outputs.1 .0, "mirror-key-m1");
    assert_eq!(outputs.2 .0, "mirror-key-m2");
    for output in [&outputs.0, &outputs.1, &outputs.2] {
        assert_eq!(output.1.payload, video_config().payload);
        assert!(is_coded_video(&output.2));
    }
    service.shutdown.cancel();
    drop(publisher);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn failed_mirror_does_not_stop_the_primary_or_expose_its_key() {
    let dir = tempfile::tempdir().unwrap();
    let primary = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let unavailable = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mirror_address = unavailable.local_addr().unwrap();
    drop(unavailable);
    let mirror_key = "mirror-secret-never-logged";
    let service = service_with_mirrors(
        dir.path(),
        primary.local_addr().unwrap(),
        &["custom"],
        engine::History::new(
            DiskHistory::new(
                dir.path().join("isolated.ring"),
                64 * 1024 * 1024,
                1024 * 1024,
            )
            .unwrap(),
        )
        .unwrap(),
        vec![open_delay_core::MirrorTarget {
            id: "unavailable".into(),
            name: "Unavailable".into(),
            platform: "test".into(),
            upstream_url: format!("rtmp://{mirror_address}/live"),
            enabled: true,
            key_storage: open_delay_core::MirrorKeyStorage::SessionOnly,
        }],
    );
    service
        .mirror_session_keys
        .lock()
        .unwrap()
        .values_mut()
        .for_each(|(_, key)| *key = open_delay_core::Zeroizing::new(mirror_key.into()));
    let (ingest, server) = start_ingest(&service).await;
    let primary_out = tokio::spawn(async move {
        let (mut reader, _writer, key) = accept_publish_key(&primary).await;
        let config = timeout(Duration::from_secs(8), reader.read_message())
            .await
            .unwrap()
            .unwrap();
        let mut frame = None;
        for _ in 0..8 {
            let message = timeout(Duration::from_secs(8), reader.read_message())
                .await
                .unwrap()
                .unwrap();
            if is_coded_video(&message) {
                frame = Some(message);
                break;
            }
        }
        (key, config, frame.expect("primary frame"))
    });
    let mut publisher = publish(ingest).await;
    send(&mut publisher, video_config()).await;
    send(&mut publisher, keyframe(0, 0)).await;
    let (primary_key, config, frame) = timeout(Duration::from_secs(12), primary_out)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(primary_key, "local-test-key");
    assert_eq!(config.payload, video_config().payload);
    assert!(is_coded_video(&frame));
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut saw_retrying = false;
    while Instant::now() < deadline && !saw_retrying {
        saw_retrying = route_status(&service)
            .mirrors
            .iter()
            .any(|mirror| mirror.state == "retrying");
        if saw_retrying {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(route_status(&service).bytes_sent > 0);
    assert!(saw_retrying, "failed mirror never entered retrying state");
    assert!(service
        .diagnostics
        .lock()
        .unwrap()
        .iter()
        .all(|entry| !entry.message.contains(mirror_key)));
    assert!(!service.snapshot().unwrap().to_string().contains(mirror_key));
    service.shutdown.cancel();
    drop(publisher);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn obs_bandwidth_test_never_connects_a_configured_mirror() {
    let dir = tempfile::tempdir().unwrap();
    let primary = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mirror = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service_with_mirrors(
        dir.path(),
        primary.local_addr().unwrap(),
        &["custom"],
        engine::History::new(
            DiskHistory::new(
                dir.path().join("bandwidth-mirror.ring"),
                64 * 1024 * 1024,
                1024 * 1024,
            )
            .unwrap(),
        )
        .unwrap(),
        vec![open_delay_core::MirrorTarget {
            id: "test-mirror".into(),
            name: "Test mirror".into(),
            platform: "test".into(),
            upstream_url: format!("rtmp://{}/live", mirror.local_addr().unwrap()),
            enabled: true,
            key_storage: open_delay_core::MirrorKeyStorage::SessionOnly,
        }],
    );
    let (ingest, server) = start_ingest(&service).await;
    let primary_out = tokio::spawn(async move { accept_publish_key(&primary).await });
    let mut publisher = try_publish_named(
        TcpStream::connect(ingest).await.unwrap(),
        "custom",
        "local-test-key?bandwidthtest=true",
    )
    .await
    .unwrap();
    send(&mut publisher, video_config()).await;
    send(&mut publisher, keyframe(0, 0)).await;
    let (_reader, _writer, key) = timeout(Duration::from_secs(8), primary_out)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(key, "local-test-key?bandwidthtest=true");
    assert!(route_status(&service).bandwidth_test);
    assert!(timeout(Duration::from_millis(250), mirror.accept())
        .await
        .is_err());
    service.shutdown.cancel();
    drop(publisher);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn mirror_follows_dump_and_panic_without_replaying_old_epoch_packets() {
    const DELAY: u64 = 1200;
    let (h, mirror) = mirrored_harness().await;
    let mut obs = h.publish(1).await;
    obs.feed_for(Duration::from_millis(2200)).await;
    assert!(
        h.execute("mirror-delay", Action::SetDelay { delay_ms: DELAY })
            .success
    );
    obs.feed_until(&h.service, Duration::from_secs(8), &mut vec![], |status| {
        status.effective_delay_ms >= 900
    })
    .await;
    obs.feed_for(Duration::from_millis(700)).await;
    assert!(
        h.execute("mirror-dump", Action::Dump { seconds: 1 })
            .success
    );
    obs.feed_for(Duration::from_millis(400)).await;
    assert!(h.execute("mirror-panic", Action::Panic).success);
    let panic_at = Instant::now();
    obs.feed_for(Duration::from_millis(600)).await;

    let frames: Vec<_> = mirror
        .session(1)
        .into_iter()
        .filter(|frame| frame.at >= panic_at)
        .collect();
    assert!(
        frames.len() >= 5,
        "mirror did not continue after Panic: all={:?}, status={:?}",
        mirror.session(1),
        route_status(&h.service).mirrors
    );
    for pair in frames.windows(2) {
        assert!(
            pair[1].source >= pair[0].source,
            "obsolete pre-Panic packets replayed: {frames:?}"
        );
    }
    let latest = h.latest.load(Ordering::SeqCst) % SESSION_SPAN;
    let last = frames.last().unwrap().source;
    assert!(
        latest.saturating_sub(last) <= 200,
        "Panic did not reach mirror live: latest={latest}, last={last}"
    );
    h.shutdown().await;
    mirror.task.abort();
}

#[tokio::test]
async fn mirror_delivers_normal_drain_tail_and_cancel_drain_cuts_it_quickly() {
    const DELAY: u64 = 1200;
    let (h, mirror) = mirrored_harness().await;
    let mut obs = h.protected_session(DELAY).await;
    obs.feed_for(Duration::from_millis(300)).await;
    let final_source = h.latest.load(Ordering::SeqCst) % SESSION_SPAN;
    obs.stop_cleanly().await;
    wait_route_status(&h.service, Duration::from_secs(2), |status| status.draining).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while route_status(&h.service).is_connected {
        assert!(Instant::now() < deadline, "normal drain did not finish");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let drained = mirror.session(1);
    assert_eq!(
        drained.last().map(|frame| frame.source),
        Some(final_source),
        "frames={drained:?}, status={:?}",
        route_status(&h.service).mirrors
    );

    let mut next = h.publish(2).await;
    next.feed_for(Duration::from_millis(2500)).await;
    let before_cancel = mirror.session(2).len();
    next.stop_cleanly().await;
    wait_route_status(&h.service, Duration::from_secs(2), |status| status.draining).await;
    let cancelled_at = Instant::now();
    assert!(
        h.execute("mirror-cancel-drain", Action::CancelDrain)
            .success
    );
    let stop_deadline = Instant::now() + Duration::from_secs(2);
    while route_status(&h.service).is_connected {
        assert!(
            Instant::now() < stop_deadline,
            "CancelDrain did not stop output quickly"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let after: Vec<_> = mirror
        .session(2)
        .into_iter()
        .filter(|frame| frame.at >= cancelled_at)
        .collect();
    assert!(
        after.len() < 8,
        "mirror tail continued after CancelDrain: {after:?}; before={before_cancel}"
    );
    h.shutdown().await;
    mirror.task.abort();
}

/// An upstream reset during the very first frame must not leave the
/// output connected but silent forever.
#[tokio::test]
async fn upstream_reset_on_first_frame_still_streams_after_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let (delivered_tx, delivered) = oneshot::channel();
    let platform = tokio::spawn(async move {
        let (mut reader, writer) = accept_publish(&upstream, None).await;
        // Reset immediately after receiving the decoder configuration.
        let context = reader.read_message().await.unwrap();
        assert_eq!(context, video_config());
        let socket = reader.into_inner().reunite(writer.into_inner()).unwrap();
        socket.set_zero_linger().unwrap();
        drop(socket);
        let (mut reader, _writer) = accept_publish(&upstream, None).await;
        loop {
            let message = reader.read_message().await.unwrap();
            if is_coded_video(&message) {
                let _ = delivered_tx.send(());
                break;
            }
        }
        while reader.read_message().await.is_ok() {}
    });
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    // Large enough to still be in flight when the platform resets.
    send(&mut writer, keyframe(0, 7 * 1024 * 1024)).await;
    let mut delivered = delivered;
    let mut source = 0u32;
    let deadline = Instant::now() + Duration::from_secs(12);
    let ok = loop {
        if Instant::now() > deadline {
            break false;
        }
        tokio::select! {
            result=&mut delivered=>break result.is_ok(),
            _=tokio::time::sleep(Duration::from_millis(100))=>{
                source += 100;
                send(&mut writer, keyframe(source, 0)).await;
            }
        }
    };
    assert!(ok, "no frame reached the platform after the reconnect");
    tokio::time::sleep(Duration::from_millis(300)).await;
    send(&mut writer, keyframe(source + 100, 0)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(route_status(&service).bytes_sent > 0);
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

/// A platform that is slow to confirm publication must not make the
/// initial "live" output start at the oldest buffered keyframe.
#[tokio::test]
async fn slow_upstream_start_begins_output_near_live() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let latest = Arc::new(AtomicU64::new(0));
    let (gate_tx, gate) = oneshot::channel();
    let (first_tx, first) = oneshot::channel();
    let observed = latest.clone();
    let platform = tokio::spawn(async move {
        let (mut reader, _writer) = accept_publish(&upstream, Some(gate)).await;
        loop {
            let message = reader.read_message().await.unwrap();
            if is_coded_video(&message) {
                let _ = first_tx.send((embedded_source(&message), observed.load(Ordering::SeqCst)));
                break;
            }
        }
        while reader.read_message().await.is_ok() {}
    });
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    let mut gate = Some(gate_tx);
    let mut first = first;
    let mut source = 0u32;
    let started = Instant::now();
    let (output_source, live_source) = loop {
        assert!(started.elapsed() < Duration::from_secs(12), "no output");
        send(&mut writer, keyframe(source, 0)).await;
        latest.store(u64::from(source), Ordering::SeqCst);
        if started.elapsed() >= Duration::from_secs(3) {
            if let Some(gate) = gate.take() {
                let _ = gate.send(());
            }
        }
        tokio::select! {
            result=&mut first=>break result.unwrap(),
            _=tokio::time::sleep(Duration::from_millis(200))=>{}
        }
        source += 200;
    };
    assert!(
        output_source + 1000 >= live_source,
        "output started at source {output_source} ms while live was {live_source} ms"
    );
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

/// Packets that are already due must be flushed in bursts, not one per
/// scheduler wake-up.
#[tokio::test]
async fn due_backlog_is_flushed_without_one_packet_per_wakeup() {
    const BACKLOG: usize = 400;
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let (gate_tx, gate) = oneshot::channel();
    let platform = tokio::spawn(async move {
        let (mut reader, _writer) = accept_publish(&upstream, Some(gate)).await;
        let mut first = None;
        let mut audio = 0;
        loop {
            let message = timeout(Duration::from_secs(20), reader.read_message())
                .await
                .expect("backlog stalled")
                .unwrap();
            if is_coded_video(&message) {
                first = Some(Instant::now());
            }
            if message.type_id == rtmp::AUDIO && message.payload[1] == 1 {
                audio += 1;
                if audio == BACKLOG {
                    return first.unwrap().elapsed();
                }
            }
        }
    });
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    send(&mut writer, audio_config()).await;
    send(&mut writer, keyframe(1000, 0)).await;
    for index in 0..BACKLOG {
        send(
            &mut writer,
            media(rtmp::AUDIO, 1000, vec![0xaf, 1, (index % 251) as u8, 0x21]),
        )
        .await;
    }
    // Let the ingest store the whole backlog before the platform confirms.
    tokio::time::sleep(Duration::from_millis(700)).await;
    gate_tx.send(()).unwrap();
    let elapsed = timeout(Duration::from_secs(25), platform)
        .await
        .unwrap()
        .unwrap();
    assert!(
        elapsed < Duration::from_millis(1000),
        "{BACKLOG} due packets took {elapsed:?}"
    );
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
}

/// A platform refusing the publication mid-stream is not a transport failure.
#[tokio::test]
async fn platform_rejection_is_reported_distinctly_from_transport_failure() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let platform = tokio::spawn(async move {
        let (mut reader, mut writer) = accept_publish(&upstream, None).await;
        loop {
            if is_coded_video(&reader.read_message().await.unwrap()) {
                break;
            }
        }
        send(
            &mut writer,
            rtmp::on_status(1, "NetStream.Publish.Rejected", "Stream key revoked").unwrap(),
        )
        .await;
        // Keep the connection and listener open: only the rejection speaks.
        while reader.read_message().await.is_ok() {}
        tokio::time::sleep(Duration::from_secs(30)).await;
        drop(upstream);
    });
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    let mut source = 0u32;
    let started = Instant::now();
    let error = loop {
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "no error reported"
        );
        send(&mut writer, keyframe(source, 0)).await;
        source += 100;
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Some(error) = route_status(&service).error {
            break error;
        }
    };
    let lower = error.to_lowercase();
    assert!(lower.contains("rejected"), "{error}");
    assert!(!lower.contains("transport"), "{error}");
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

// ---------------------------------------------------------------------------
// Publisher (OBS) reconnect while a delay is active.
// ---------------------------------------------------------------------------

/// Embedded source tags carry the publisher session in their high bits so the
/// fake platform can tell which session a delivered frame came from.
const SESSION_SPAN: u64 = 1 << 32;
const FRAME_MS: u32 = 100;

fn tagged_keyframe(session: u64, timestamp: u32) -> Message {
    let mut payload = vec![0x17, 1, 0, 0, 0];
    payload.extend_from_slice(&(session * SESSION_SPAN + u64::from(timestamp)).to_be_bytes());
    media(rtmp::VIDEO, timestamp, payload)
}

/// One coded frame received by the fake platform.
#[derive(Debug, Clone, Copy)]
struct Delivered {
    connection: u64,
    session: u64,
    source: u64,
    /// Source lag behind the latest frame the same publisher session has sent.
    lag: Option<u64>,
    at: Instant,
}

/// Fake platform accepting every (re)connection. `open` gates the
/// publication confirmation of new connections.
struct Platform {
    delivered: Arc<Mutex<Vec<Delivered>>>,
    connections: Arc<AtomicU64>,
    task: JoinHandle<()>,
}
impl Platform {
    fn start(listener: TcpListener, latest: Arc<AtomicU64>, open: watch::Receiver<bool>) -> Self {
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let connections = Arc::new(AtomicU64::new(0));
        let (log, count) = (delivered.clone(), connections.clone());
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let connection = count.fetch_add(1, Ordering::SeqCst) + 1;
                let (log, latest, mut open) = (log.clone(), latest.clone(), open.clone());
                tokio::spawn(async move {
                    if rtmp::server_handshake(&mut socket).await.is_err() {
                        return;
                    }
                    let (read, write_half) = socket.into_split();
                    let mut reader = ChunkReader::new(read);
                    let mut writer = ChunkWriter::new(write_half);
                    loop {
                        let Ok(message) = reader.read_message().await else {
                            return;
                        };
                        if !matches!(message.type_id, rtmp::COMMAND_AMF0 | rtmp::COMMAND_AMF3) {
                            continue;
                        }
                        let Ok(command) = amf0::command(&message) else {
                            continue;
                        };
                        let reply = match command.name.as_str() {
                            "connect" => rtmp::connect_result(command.transaction_id).unwrap(),
                            "createStream" => {
                                rtmp::create_stream_result(command.transaction_id, 1).unwrap()
                            }
                            "publish" => {
                                if open.wait_for(|open| *open).await.is_err() {
                                    return;
                                }
                                rtmp::on_status(
                                    message.stream_id,
                                    "NetStream.Publish.Start",
                                    "Ready",
                                )
                                .unwrap()
                            }
                            _ => continue,
                        };
                        let started = command.name == "publish";
                        if writer.write_message(&reply).await.is_err() {
                            return;
                        }
                        if started {
                            break;
                        }
                    }
                    while let Ok(message) = reader.read_message().await {
                        if !is_coded_video(&message) {
                            continue;
                        }
                        let tag = embedded_source(&message);
                        let current = latest.load(Ordering::SeqCst);
                        let session = tag / SESSION_SPAN;
                        let source = tag % SESSION_SPAN;
                        let lag = (current / SESSION_SPAN == session)
                            .then(|| (current % SESSION_SPAN).saturating_sub(source));
                        log.lock().unwrap().push(Delivered {
                            connection,
                            session,
                            source,
                            lag,
                            at: Instant::now(),
                        });
                    }
                });
            }
        });
        Self {
            delivered,
            connections,
            task,
        }
    }
    fn session(&self, session: u64) -> Vec<Delivered> {
        self.delivered
            .lock()
            .unwrap()
            .iter()
            .filter(|frame| frame.session == session)
            .copied()
            .collect()
    }
}

/// OBS-like publisher sending one tagged keyframe every `FRAME_MS`, its
/// timestamps restarting at zero for every session like a real encoder.
struct Obs {
    writer: Writer,
    session: u64,
    source: u32,
    latest: Arc<AtomicU64>,
}
impl Obs {
    async fn stop_cleanly(&mut self) {
        let command = rtmp::command_message(
            "FCUnpublish",
            3.0,
            0,
            vec![Value::Null, Value::String(PUBLISH_KEY.into())],
        )
        .unwrap();
        send(&mut self.writer, command).await;
    }
    async fn delete_stream(&mut self) {
        let command =
            rtmp::command_message("deleteStream", 4.0, 0, vec![Value::Number(1.0)]).unwrap();
        send(&mut self.writer, command).await;
    }
    async fn frame(&mut self) {
        let frame = tagged_keyframe(self.session, self.source);
        send(&mut self.writer, frame).await;
        self.latest.store(
            self.session * SESSION_SPAN + u64::from(self.source),
            Ordering::SeqCst,
        );
        self.source += FRAME_MS;
        tokio::time::sleep(Duration::from_millis(u64::from(FRAME_MS))).await;
    }
    /// A tagged inter frame (no keyframe) one `FRAME_MS` later.
    async fn inter_frame(&mut self) {
        let mut frame = tagged_keyframe(self.session, self.source);
        let mut payload = frame.payload.to_vec();
        payload[0] = 0x27;
        frame.payload = payload.into();
        send(&mut self.writer, frame).await;
        self.latest.store(
            self.session * SESSION_SPAN + u64::from(self.source),
            Ordering::SeqCst,
        );
        self.source += FRAME_MS;
        tokio::time::sleep(Duration::from_millis(u64::from(FRAME_MS))).await;
    }
    async fn feed_for(&mut self, duration: Duration) {
        let end = Instant::now() + duration;
        while Instant::now() < end {
            self.frame().await;
        }
    }
    /// Feed until `done` holds for the route, recording every sampled status.
    async fn feed_until(
        &mut self,
        service: &Service,
        limit: Duration,
        seen: &mut Vec<RouteStatus>,
        done: impl Fn(&RouteStatus) -> bool,
    ) -> RouteStatus {
        let end = Instant::now() + limit;
        loop {
            let status = route_status(service);
            seen.push(status.clone());
            if done(&status) {
                return status;
            }
            assert!(
                Instant::now() < end,
                "condition not reached; last status {status:?}"
            );
            self.frame().await;
        }
    }
}

#[tokio::test]
async fn confirmed_obs_stop_drains_history_and_cancel_cuts_the_tail() {
    const DELAY: u64 = 1200;
    let h = Harness::new().await;
    let mut obs = h.publish(1).await;
    obs.feed_for(Duration::from_millis(2200)).await;
    assert!(
        h.execute("drain-delay", Action::SetDelay { delay_ms: DELAY })
            .success
    );
    obs.feed_until(&h.service, Duration::from_secs(8), &mut vec![], |status| {
        status.effective_delay_ms >= 900
    })
    .await;
    obs.feed_for(Duration::from_millis(300)).await;
    obs.stop_cleanly().await;
    let draining =
        wait_route_status(&h.service, Duration::from_secs(2), |status| status.draining).await;
    assert!(draining.drain_remaining_ms > 0);
    let before_cancel = h.platform.session(1).len();
    assert!(h.execute("cancel-tail", Action::CancelDrain).success);
    let deadline = Instant::now() + Duration::from_secs(3);
    while route_status(&h.service).is_connected {
        assert!(Instant::now() < deadline, "cancelled drain did not stop");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let after_cancel = h.platform.session(1).len();
    assert!(
        after_cancel.saturating_sub(before_cancel) < 8,
        "tail continued after cancel"
    );
    assert!(
        h.resume_target().is_some(),
        "cancel removed the delay resume intent"
    );
    h.shutdown().await;
}

#[tokio::test]
async fn confirmed_obs_stop_drains_the_identifiable_tail_at_playback_rate() {
    const DELAY: u64 = 1200;
    let h = Harness::new().await;
    let mut events = h.service.events.subscribe();
    let mut obs = h.protected_session(DELAY).await;
    obs.feed_for(Duration::from_millis(300)).await;

    // The clean stop is ordered behind the final media message on the RTMP
    // connection, so this tag is the last source frame the engine can drain.
    let final_source = h.latest.load(Ordering::SeqCst) % SESSION_SPAN;
    obs.stop_cleanly().await;
    let draining =
        wait_route_status(&h.service, Duration::from_secs(2), |status| status.draining).await;
    assert!(draining.drain_remaining_ms > 0);
    let drain_started = Instant::now();

    // Observe SSE directly: no status polling should be needed for the
    // countdown to advance while the normal drain is in progress.
    let mut previous_remaining = None;
    let mut published_remaining = Vec::new();
    let event_deadline = Instant::now() + Duration::from_secs(3);
    while published_remaining.len() < 2 {
        let json = timeout_at(event_deadline, events.recv())
            .await
            .expect("drain progress was not published")
            .expect("service event stream closed");
        let snapshot: serde_json::Value = serde_json::from_str(&json).unwrap();
        let Some(status) = snapshot["routes"]
            .as_array()
            .and_then(|routes| routes.iter().find(|route| route["id"] == "custom"))
        else {
            continue;
        };
        if status["draining"] == true {
            let remaining = status["drain_remaining_ms"].as_u64().unwrap();
            if let Some(previous) = previous_remaining {
                published_remaining = vec![previous, remaining];
                break;
            }
            previous_remaining = Some(remaining);
        }
    }
    assert!(
        published_remaining[1] < published_remaining[0],
        "drain countdown did not decrease in successive SSE statuses: {published_remaining:?}"
    );

    let deadline = drain_started + Duration::from_secs(5);
    while route_status(&h.service).is_connected {
        assert!(
            Instant::now() < deadline,
            "natural drain did not close the route"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let closed = route_status(&h.service);
    assert!(
        !closed.draining,
        "route remained in drain after natural close"
    );

    let frames: Vec<_> = h
        .platform
        .session(1)
        .into_iter()
        .filter(|frame| frame.at >= drain_started)
        .collect();
    assert!(
        frames.len() >= 8,
        "too few tail frames delivered: {frames:?}"
    );
    assert_eq!(
        frames.last().map(|frame| frame.source),
        Some(final_source),
        "the last identifiable source frame was not delivered"
    );

    let first = frames.first().unwrap();
    let last = frames.last().unwrap();
    let source_span = last.source.saturating_sub(first.source);
    let wall_span = last.at.duration_since(first.at);
    assert!(
        source_span >= 700,
        "drain tail was unexpectedly short: {source_span} ms"
    );
    assert!(
        wall_span >= Duration::from_millis(source_span * 65 / 100)
            && wall_span <= Duration::from_millis(source_span * 160 / 100),
        "drain cadence was not approximately 1x: {source_span} ms of media in {wall_span:?}"
    );
    for pair in frames.windows(2) {
        let media_gap = pair[1].source.saturating_sub(pair[0].source);
        let wall_gap = pair[1].at.duration_since(pair[0].at);
        if media_gap >= u64::from(FRAME_MS) {
            assert!(
                wall_gap >= Duration::from_millis(media_gap / 3),
                "tail was delivered in a burst: {media_gap} ms of media in {wall_gap:?}"
            );
        }
    }
    assert!(
        drain_started.elapsed() < Duration::from_secs(5),
        "natural drain exceeded its close bound"
    );
    h.shutdown().await;
}

#[tokio::test]
async fn drain_disabled_stops_on_confirmed_obs_end() {
    let h = Harness::new().await;
    {
        let mut controller = h.service.lock_controller();
        let mut preferences = controller.config().preferences.clone();
        preferences.drain_on_stop = false;
        controller.set_preferences(preferences).unwrap();
    }
    let mut obs = h.publish(1).await;
    obs.feed_for(Duration::from_millis(250)).await;
    obs.stop_cleanly().await;
    let deadline = Instant::now() + Duration::from_secs(3);
    while route_status(&h.service).is_connected {
        assert!(
            Instant::now() < deadline,
            "disabled drain held the route open"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!route_status(&h.service).draining);
    h.shutdown().await;
}

#[tokio::test]
async fn publisher_loss_does_not_start_a_drain() {
    let h = Harness::new().await;
    let obs = h.publish(1).await;
    h.end(obs).await;
    assert!(!route_status(&h.service).draining);
    h.shutdown().await;
}

#[tokio::test]
async fn obs_reconnect_during_drain_rebuilds_the_saved_delay() {
    let h = Harness::new().await;
    let mut obs = h.protected_session(1200).await;
    obs.stop_cleanly().await;
    wait_route_status(&h.service, Duration::from_secs(2), |status| status.draining).await;
    let mut reconnected = h.publish(2).await;
    assert_eq!(h.resume_target(), Some(1200));
    let rebuilding = wait_route_status(&h.service, Duration::from_secs(2), |status| {
        status.resume_build
    })
    .await;
    assert_rebuilding(&rebuilding);
    let protected = reconnected
        .feed_until(&h.service, Duration::from_secs(10), &mut vec![], |status| {
            !status.resume_build && status.effective_mode == "instant_delayed"
        })
        .await;
    assert!(protected.effective_delay_ms + 300 >= 1200);
    assert!(!protected.draining);
    h.shutdown().await;
}

#[tokio::test]
async fn panic_during_drain_does_not_wait_for_a_live_keyframe() {
    let h = Harness::new().await;
    let mut obs = h.protected_session(1200).await;
    obs.stop_cleanly().await;
    wait_route_status(&h.service, Duration::from_secs(2), |status| status.draining).await;
    assert!(h.execute("panic-tail", Action::Panic).success);
    wait_route_status(&h.service, Duration::from_secs(2), |status| {
        !status.is_connected
    })
    .await;
    assert!(!route_status(&h.service).draining);
    assert!(
        h.resume_target().is_none(),
        "panic retained the delay intent"
    );
    h.shutdown().await;
}

#[tokio::test]
async fn matching_delete_stream_is_a_confirmed_obs_stop() {
    let h = Harness::new().await;
    let mut obs = h.protected_session(1200).await;
    obs.delete_stream().await;
    wait_route_status(&h.service, Duration::from_secs(2), |status| status.draining).await;
    h.shutdown().await;
}

struct Harness {
    service: Service,
    ingest: SocketAddr,
    server: JoinHandle<()>,
    platform: Platform,
    latest: Arc<AtomicU64>,
    open: watch::Sender<bool>,
    _dir: tempfile::TempDir,
}
impl Harness {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service = service(dir.path(), upstream.local_addr().unwrap());
        let (ingest, server) = start_ingest(&service).await;
        let latest = Arc::new(AtomicU64::new(0));
        let (open, gate) = watch::channel(true);
        let platform = Platform::start(upstream, latest.clone(), gate);
        Self {
            service,
            ingest,
            server,
            platform,
            latest,
            open,
            _dir: dir,
        }
    }
    async fn publish(&self, session: u64) -> Obs {
        let mut writer = publish(self.ingest).await;
        send(&mut writer, video_config()).await;
        Obs {
            writer,
            session,
            source: 0,
            latest: self.latest.clone(),
        }
    }
    fn execute(&self, id: &str, action: Action) -> CommandResult {
        self.service.lock_controller().execute(Command {
            id: id.into(),
            route_ids: None,
            action,
        })
    }
    fn resume_target(&self) -> Option<u64> {
        self.service
            .lock_controller()
            .resume_intent("custom")
            .map(|intent| intent.target_ms)
    }
    /// Session 1 with `delay` applied and protecting the output.
    async fn protected_session(&self, delay: u64) -> Obs {
        let mut obs = self.publish(1).await;
        obs.feed_for(Duration::from_millis(300)).await;
        assert!(
            self.execute("protect", Action::SetDelay { delay_ms: delay })
                .success
        );
        obs.feed_until(&self.service, Duration::from_secs(10), &mut vec![], |r| {
            r.effective_mode == "instant_delayed" && r.effective_delay_ms + 300 >= delay
        })
        .await;
        obs
    }
    /// OBS drops its connection; the route must be released promptly.
    async fn end(&self, obs: Obs) {
        drop(obs.writer);
        let end = Instant::now() + Duration::from_secs(3);
        while route_status(&self.service).is_connected {
            assert!(
                Instant::now() < end,
                "publisher session was not released within 3 s"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    fn diagnostics(&self) -> Vec<String> {
        self.service
            .diagnostics
            .lock()
            .unwrap()
            .iter()
            .map(|entry| entry.message.clone())
            .collect()
    }
    async fn shutdown(self) {
        self.service.shutdown.cancel();
        timeout(Duration::from_secs(5), self.server)
            .await
            .expect("engine did not stop within 5 s")
            .unwrap();
        self.platform.task.abort();
    }
}

async fn mirrored_harness() -> (Harness, Platform) {
    let dir = tempfile::tempdir().unwrap();
    let primary = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mirror = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mirrors = vec![open_delay_core::MirrorTarget {
        id: "command-mirror".into(),
        name: "Command mirror".into(),
        platform: "test".into(),
        upstream_url: format!("rtmp://{}/live", mirror.local_addr().unwrap()),
        enabled: true,
        key_storage: open_delay_core::MirrorKeyStorage::SessionOnly,
    }];
    let service = service_with_mirrors(
        dir.path(),
        primary.local_addr().unwrap(),
        &["custom"],
        engine::History::new(
            DiskHistory::new(
                dir.path().join("command-mirror.ring"),
                64 * 1024 * 1024,
                1024 * 1024,
            )
            .unwrap(),
        )
        .unwrap(),
        mirrors,
    );
    let (ingest, server) = start_ingest(&service).await;
    let latest = Arc::new(AtomicU64::new(0));
    let (open, gate) = watch::channel(true);
    let primary = Platform::start(primary, latest.clone(), gate.clone());
    let mirrored = Platform::start(mirror, latest.clone(), gate);
    (
        Harness {
            service,
            ingest,
            server,
            platform: primary,
            latest,
            open,
            _dir: dir,
        },
        mirrored,
    )
}

/// While the delay is rebuilt the route says so and never claims protection
/// or live output.
fn assert_rebuilding(status: &RouteStatus) {
    assert!(
        matches!(
            status.effective_mode.as_str(),
            "building_delay" | "transitioning"
        ),
        "{status:?}"
    );
    assert_eq!(status.effective_delay_ms, 0, "{status:?}");
    assert_eq!(
        status.recovery_reason.as_deref(),
        Some("publisher_reconnect"),
        "{status:?}"
    );
}

/// After OBS reconnects with a delay of N s, no frame of the new
/// session reaches the platform less than N s behind the source, and the
/// route goes through the rebuild before it is protected again.
#[tokio::test]
async fn publisher_reconnect_never_outputs_below_the_active_delay() {
    const DELAY: u64 = 2000;
    let h = Harness::new().await;
    let obs = h.protected_session(DELAY).await;
    h.end(obs).await;
    let reconnected = Instant::now();
    let mut obs = h.publish(2).await;
    let mut seen = vec![];
    let protected = obs
        .feed_until(&h.service, Duration::from_secs(12), &mut seen, |r| {
            !r.resume_build && r.effective_mode == "instant_delayed"
        })
        .await;
    obs.feed_for(Duration::from_millis(1000)).await;
    assert!(seen.first().unwrap().resume_build, "{seen:?}");
    for status in seen.iter().filter(|status| status.resume_build) {
        assert_rebuilding(status);
    }
    assert!(seen.iter().all(|status| status.effective_mode != "live"));
    assert_eq!(protected.recovery_reason, None);
    assert!(protected.effective_delay_ms + 300 >= DELAY, "{protected:?}");
    assert_eq!(protected.desired_delay_ms, DELAY);
    assert_eq!(h.resume_target(), None);
    let frames = h.platform.session(2);
    assert!(!frames.is_empty(), "the rebuilt delay produced no output");
    // The lag is measured against the last frame already sent, which can be
    // up to one frame period older than the wall clock.
    let margin = u64::from(FRAME_MS) + 50;
    for frame in &frames {
        let lag = frame.lag.expect("frame from a different session");
        assert!(lag + margin >= DELAY, "frame sent {lag} ms behind source");
    }
    let first = frames[0].at.duration_since(reconnected);
    assert!(
        first + Duration::from_millis(margin) >= Duration::from_millis(DELAY),
        "first frame {first:?} after the reconnect"
    );
    h.shutdown().await;
}

/// An explicit go-live during the rebuild switches to live output
/// cleanly, abandons the intent and never resumes the delay afterwards.
#[tokio::test]
async fn go_live_during_rebuild_goes_live_without_phantom_resume() {
    const DELAY: u64 = 2000;
    let h = Harness::new().await;
    let obs = h.protected_session(DELAY).await;
    h.end(obs).await;
    let mut obs = h.publish(2).await;
    obs.feed_for(Duration::from_millis(500)).await;
    assert_rebuilding(&route_status(&h.service));
    assert!(h.execute("live", Action::GoLive).success);
    assert_eq!(h.resume_target(), None);
    obs.feed_until(&h.service, Duration::from_secs(5), &mut vec![], |r| {
        r.effective_mode == "live" && r.bytes_sent > 0
    })
    .await;
    let went_live = h.platform.session(2).len();
    assert!(went_live > 0, "go-live produced no output");
    // Longer than the abandoned delay: nothing may rebuild it.
    let mut after = vec![];
    let end = Instant::now() + Duration::from_millis(DELAY + 1500);
    while Instant::now() < end {
        after.push(route_status(&h.service));
        obs.frame().await;
    }
    for status in &after {
        assert_eq!(status.effective_mode, "live", "{status:?}");
        assert_eq!(status.desired_delay_ms, 0);
        assert!(!status.resume_build);
        assert_eq!(status.recovery_reason, None);
    }
    assert_eq!(h.resume_target(), None);
    let frames = h.platform.session(2);
    assert!(frames.len() > went_live + 10, "live output stalled");
    let connection = frames[0].connection;
    let mut previous = None;
    for frame in &frames {
        assert_eq!(frame.connection, connection, "destination reconnected");
        let lag = frame.lag.unwrap();
        assert!(lag <= 1000, "frame {lag} ms behind source after go-live");
        assert!(previous < Some(frame.source), "source went backwards");
        previous = Some(frame.source);
    }
    h.shutdown().await;
}

/// Without an active delay a publisher reconnect stays a plain live
/// restart.
#[tokio::test]
async fn reconnect_without_delay_keeps_direct_output() {
    let h = Harness::new().await;
    let mut obs = h.publish(1).await;
    obs.feed_until(&h.service, Duration::from_secs(5), &mut vec![], |r| {
        r.bytes_sent > 0
    })
    .await;
    h.end(obs).await;
    assert_eq!(h.resume_target(), None);
    let reconnected = Instant::now();
    let mut obs = h.publish(2).await;
    let mut seen = vec![];
    let end = Instant::now() + Duration::from_secs(5);
    while h.platform.session(2).is_empty() {
        assert!(Instant::now() < end, "no live output after the reconnect");
        seen.push(route_status(&h.service));
        obs.frame().await;
    }
    obs.feed_for(Duration::from_millis(500)).await;
    let first = h.platform.session(2)[0].at.duration_since(reconnected);
    assert!(
        first < Duration::from_millis(1500),
        "live restart took {first:?}"
    );
    for frame in h.platform.session(2) {
        assert!(frame.lag.unwrap() <= 1000, "{frame:?}");
    }
    for status in &seen {
        assert!(!status.resume_build, "{status:?}");
        assert_ne!(
            status.recovery_reason.as_deref(),
            Some("publisher_reconnect")
        );
        assert_eq!(status.desired_delay_ms, 0);
    }
    assert_eq!(route_status(&h.service).effective_mode, "live");
    h.shutdown().await;
}

/// OBS stopping for good while the delay is being rebuilt must not
/// leave the playback waiting for a command: the session is released at once
/// and nothing reaches the platform.
#[tokio::test]
async fn publisher_ending_during_rebuild_releases_the_session() {
    const DELAY: u64 = 2000;
    let h = Harness::new().await;
    let obs = h.protected_session(DELAY).await;
    h.end(obs).await;
    let mut obs = h.publish(2).await;
    obs.feed_for(Duration::from_millis(500)).await;
    assert_rebuilding(&route_status(&h.service));
    let connections = h.platform.connections.load(Ordering::SeqCst);
    h.end(obs).await;
    tokio::time::sleep(Duration::from_millis(DELAY)).await;
    assert!(h.platform.session(2).is_empty());
    assert_eq!(
        h.platform.connections.load(Ordering::SeqCst),
        connections,
        "the destination was contacted without decodable delayed media"
    );
    let status = route_status(&h.service);
    assert!(!status.is_connected);
    assert!(!status.resume_build);
    // The intent survives for the next session (contract K1).
    assert_eq!(h.resume_target(), Some(DELAY));
    let diagnostics = h.diagnostics();
    assert!(
        !diagnostics
            .iter()
            .any(|message| message.contains("did not stop")),
        "{diagnostics:?}"
    );
    h.shutdown().await;
}

/// A delay change while the destination is still confirming the rebuilt
/// transition drops that connection (AwaitingResume) and reconnects once for
/// the new target, without a reconnect storm or any frame below the target.
#[tokio::test]
async fn delay_change_while_destination_connects_rebuilds_the_new_target() {
    const DELAY: u64 = 2000;
    const NEW_DELAY: u64 = 3500;
    let h = Harness::new().await;
    let obs = h.protected_session(DELAY).await;
    h.end(obs).await;
    let before = h.platform.connections.load(Ordering::SeqCst);
    h.open.send_replace(false);
    let mut obs = h.publish(2).await;
    let mut seen = vec![];
    // The Seek for the restored delay is emitted and the engine is now
    // waiting for the platform to confirm the publication.
    obs.feed_until(&h.service, Duration::from_secs(8), &mut seen, |r| {
        r.effective_mode == "transitioning"
    })
    .await;
    let end = Instant::now() + Duration::from_secs(2);
    while h.platform.connections.load(Ordering::SeqCst) == before {
        assert!(Instant::now() < end, "engine never contacted the platform");
        obs.frame().await;
    }
    assert!(
        h.execute(
            "longer",
            Action::SetDelay {
                delay_ms: NEW_DELAY
            }
        )
        .success
    );
    h.open.send_replace(true);
    let protected = obs
        .feed_until(&h.service, Duration::from_secs(12), &mut seen, |r| {
            !r.resume_build && r.effective_mode == "instant_delayed"
        })
        .await;
    obs.feed_for(Duration::from_millis(800)).await;
    assert!(
        protected.effective_delay_ms + 300 >= NEW_DELAY,
        "{protected:?}"
    );
    for status in seen.iter().filter(|status| status.resume_build) {
        assert_rebuilding(status);
    }
    assert!(seen.iter().all(|status| status.effective_mode != "live"));
    let frames = h.platform.session(2);
    assert!(!frames.is_empty());
    for frame in &frames {
        let lag = frame.lag.unwrap();
        assert!(
            lag + u64::from(FRAME_MS) + 50 >= NEW_DELAY,
            "frame sent {lag} ms behind source"
        );
    }
    let reconnects = h.platform.connections.load(Ordering::SeqCst) - before;
    assert!(
        (2..=3).contains(&reconnects),
        "{reconnects} destination connections for one delay change"
    );
    h.shutdown().await;
}

/// A go-live superseded by a longer delay before its live keyframe
/// exists is never executed: the output stays at the applied delay until the
/// new one is built, and never returns to live.
#[tokio::test]
async fn superseded_go_live_never_returns_the_output_to_live() {
    const DELAY: u64 = 2000;
    const NEW_DELAY: u64 = 4000;
    let h = Harness::new().await;
    let mut obs = h.protected_session(DELAY).await;
    // Inter frames only: the go-live waits for a live keyframe.
    obs.inter_frame().await;
    assert!(h.execute("live", Action::GoLive).success);
    for _ in 0..3 {
        obs.inter_frame().await;
    }
    assert!(
        h.execute(
            "longer",
            Action::SetDelay {
                delay_ms: NEW_DELAY
            }
        )
        .success
    );
    let superseded = h.platform.session(1).len();
    let mut seen = vec![];
    obs.feed_until(&h.service, Duration::from_secs(12), &mut seen, |r| {
        r.effective_mode == "instant_delayed" && r.effective_delay_ms + 300 >= NEW_DELAY
    })
    .await;
    obs.feed_for(Duration::from_millis(500)).await;
    // The applied delay lands on a keyframe a few frames short of DELAY.
    let margin = 500;
    for frame in &h.platform.session(1)[superseded..] {
        let lag = frame.lag.unwrap();
        assert!(
            lag + margin >= DELAY,
            "frame sent {lag} ms behind source after the go-live was superseded"
        );
    }
    for status in &seen {
        assert_ne!(status.effective_mode, "live", "{status:?}");
        assert_eq!(status.desired_delay_ms, NEW_DELAY, "{status:?}");
    }
    h.shutdown().await;
}

/// A seek superseded while its keyframe is read from
/// the history is abandoned before any configuration is sent: the newer
/// delay is built on the same destination connection, without the
/// `TRANSITION_SUPERSEDED` reconnection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn seek_superseded_during_its_keyframe_read_does_not_reconnect() {
    const DELAY: u64 = 1000;
    const SUPERSEDED: u64 = 3000;
    const NEW_DELAY: u64 = 2500;
    let dir = tempfile::tempdir().unwrap();
    let disk = DiskHistory::new(dir.path().join("minor2.ring"), 64 * 1024 * 1024, 0).unwrap();
    let mut history = engine::History::new(disk).unwrap();
    // Armed, the next keyframe read from disk reports itself and waits.
    let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (reading, mut read_started) = tokio::sync::mpsc::unbounded_channel::<()>();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = Arc::new(Mutex::new(released));
    let hook_armed = armed.clone();
    history.set_read_hook(Arc::new(move |meta| {
        if meta.keyframe && hook_armed.swap(false, Ordering::SeqCst) {
            let _ = reading.send(());
            let _ = released
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5));
        }
    }));
    let (service, ingest, server, platform, latest) =
        history_harness(dir.path(), &["custom"], history).await;
    let execute = |id: &str, delay_ms| {
        service.lock_controller().execute(Command {
            id: id.into(),
            route_ids: None,
            action: Action::SetDelay { delay_ms },
        })
    };
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    let mut obs = Obs {
        writer,
        session: 1,
        source: 0,
        latest,
    };
    obs.feed_for(Duration::from_millis(300)).await;
    assert!(execute("protect", DELAY).success);
    obs.feed_until(&service, Duration::from_secs(10), &mut vec![], |r| {
        r.effective_mode == "instant_delayed" && r.effective_delay_ms + 300 >= DELAY
    })
    .await;
    obs.feed_for(Duration::from_millis(1000)).await;
    // Inter frames only: the output itself reads no keyframe meanwhile.
    for _ in 0..(1500 / FRAME_MS) {
        obs.inter_frame().await;
    }
    assert_eq!(platform.connections.load(Ordering::SeqCst), 1);
    armed.store(true, Ordering::SeqCst);
    assert!(execute("superseded", SUPERSEDED).success);
    timeout(Duration::from_secs(5), read_started.recv())
        .await
        .expect("the seek keyframe was never read from disk")
        .unwrap();
    assert!(execute("newer", NEW_DELAY).success);
    release.send(()).unwrap();
    let mut seen = vec![];
    loop {
        let status = route_status(&service);
        seen.push(status.clone());
        if status.effective_mode == "instant_delayed"
            && status.effective_delay_ms + 300 >= NEW_DELAY
        {
            break;
        }
        assert!(seen.len() < 400, "newer delay never applied: {status:?}");
        obs.inter_frame().await;
    }
    let reconnects = platform.connections.load(Ordering::SeqCst) - 1;
    let superseded: Vec<String> = service
        .diagnostics
        .lock()
        .unwrap()
        .iter()
        .map(|entry| entry.message.clone())
        .filter(|message| message.contains("superseded"))
        .collect();
    assert_eq!(
        reconnects, 0,
        "destination reconnected for a superseded seek: {superseded:?}"
    );
    service.shutdown.cancel();
    drop(obs);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.task.abort();
}

/// Platform, ingest and the service for the history tests.
async fn history_harness(
    dir: &std::path::Path,
    routes: &[&str],
    history: engine::History,
) -> (
    Service,
    SocketAddr,
    JoinHandle<()>,
    Platform,
    Arc<AtomicU64>,
) {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service_with(dir, upstream.local_addr().unwrap(), routes, history);
    let (ingest, server) = start_ingest(&service).await;
    let latest = Arc::new(AtomicU64::new(0));
    let (_, open) = watch::channel(true);
    let platform = Platform::start(upstream, latest.clone(), open);
    (service, ingest, server, platform, latest)
}

/// The engine reports the real packet occupancy, so a delay the shared
/// history cannot hold is refused up front instead of being accepted and
/// later failing (refused append or expired playback cursor).
#[tokio::test]
async fn delay_beyond_the_history_entry_capacity_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut disk = DiskHistory::new(dir.path().join("r5.ring"), 64 * 1024 * 1024, 0).unwrap();
    // ~10 packets/s here: 200 entries hold ~20 s, never 60 s.
    disk.set_entry_capacity(200).unwrap();
    let (service, ingest, server, platform, latest) =
        history_harness(dir.path(), &["custom"], engine::History::new(disk).unwrap()).await;
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    let mut obs = Obs {
        writer,
        session: 1,
        source: 0,
        latest,
    };
    obs.feed_for(Duration::from_millis(1600)).await;
    let result = service.controller.lock().unwrap().execute(Command {
        id: "too-long".into(),
        route_ids: None,
        action: Action::SetDelay { delay_ms: 60_000 },
    });
    assert!(!result.success, "{result:?}");
    assert_eq!(
        result.results[0].reason.as_deref(),
        Some("entry_budget"),
        "{result:?}"
    );
    obs.feed_for(Duration::from_millis(500)).await;
    let status = route_status(&service);
    // Nothing was prepared: the output stays live and the route healthy.
    assert!(status.is_connected, "{status:?}");
    assert_eq!(status.desired_delay_ms, 0, "{status:?}");
    assert_eq!(status.effective_mode, "live", "{status:?}");
    assert!(status.error.is_none(), "{status:?}");
    service.shutdown.cancel();
    drop(obs);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.task.abort();
}

/// A slow history disk for route "custom" must not stall the ingest
/// or the output of route "kick".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slow_history_disk_on_one_route_does_not_stall_another() {
    let dir = tempfile::tempdir().unwrap();
    let disk = DiskHistory::new(dir.path().join("r4.ring"), 64 * 1024 * 1024, 0).unwrap();
    let hook: engine::WriteHook = Box::new(|meta| {
        if meta.route_id == "custom" {
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    let history = engine::History::with_writer(disk, 64 * 1024 * 1024, Some(hook)).unwrap();
    let (service, ingest, server, platform, latest) =
        history_harness(dir.path(), &["custom", "kick"], history).await;
    let mut slow = publish_app(ingest, "custom").await;
    send(&mut slow, video_config()).await;
    let mut fast = publish_app(ingest, "kick").await;
    send(&mut fast, video_config()).await;
    // Route "custom" keeps publishing (and keeps its history writes slow).
    let slow_task = tokio::spawn(async move {
        let mut source = 0;
        loop {
            if timeout(
                Duration::from_secs(10),
                slow.write_message(&tagged_keyframe(1, source)),
            )
            .await
            .map_or(true, |written| written.is_err())
            {
                return;
            }
            source += FRAME_MS;
            tokio::time::sleep(Duration::from_millis(u64::from(FRAME_MS))).await;
        }
    });
    const FRAMES: u32 = 30;
    let mut worst_send = Duration::ZERO;
    for index in 0..FRAMES {
        let source = index * FRAME_MS;
        let started = Instant::now();
        send(&mut fast, tagged_keyframe(2, source)).await;
        worst_send = worst_send.max(started.elapsed());
        latest.store(2 * SESSION_SPAN + u64::from(source), Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(u64::from(FRAME_MS))).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let frames = platform.session(2);
    let mut worst_gap = Duration::ZERO;
    for pair in frames.windows(2) {
        worst_gap = worst_gap.max(pair[1].at - pair[0].at);
    }
    let worst_lag = frames.iter().filter_map(|frame| frame.lag).max();
    slow_task.abort();
    assert!(
        worst_send < Duration::from_millis(200),
        "route kick ingest blocked for {worst_send:?}"
    );
    assert!(
        frames.len() as u32 + 3 >= FRAMES,
        "route kick delivered {} of {FRAMES} frames",
        frames.len()
    );
    assert!(
        worst_gap < Duration::from_millis(400),
        "route kick output stalled for {worst_gap:?}"
    );
    assert!(
        worst_lag.is_some_and(|lag| lag <= 400),
        "route kick output lagged {worst_lag:?} ms"
    );
    assert!(status_of(&service, "custom").is_connected);
    assert!(status_of(&service, "kick").is_connected);
    service.shutdown.cancel();
    drop(fast);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.task.abort();
}

/// When the disk cannot keep up and the bounded write queue is
/// full, the route stops with an explicit error: never a blocked ingest,
/// never silently dropped media.
#[tokio::test]
async fn full_history_write_queue_stops_the_route_explicitly() {
    let dir = tempfile::tempdir().unwrap();
    let disk = DiskHistory::new(dir.path().join("r4b.ring"), 64 * 1024 * 1024, 0).unwrap();
    let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stuck = released.clone();
    let hook: engine::WriteHook = Box::new(move |_| {
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while !stuck.load(Ordering::SeqCst) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let history = engine::History::with_writer(disk, 16 * 1024, Some(hook)).unwrap();
    let (service, ingest, server, platform, _) =
        history_harness(dir.path(), &["custom"], history).await;
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    let started = Instant::now();
    let mut source = 0;
    let status = loop {
        let status = route_status(&service);
        if !status.is_connected || started.elapsed() > Duration::from_secs(5) {
            break status;
        }
        // A stopped route closes the socket; later writes may fail.
        let _ = timeout(
            Duration::from_secs(1),
            writer.write_message(&keyframe(source, 4 * 1024)),
        )
        .await;
        source += FRAME_MS;
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    released.store(true, Ordering::SeqCst);
    assert!(!status.is_connected, "route kept running: {status:?}");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the full queue was detected only after {:?}",
        started.elapsed()
    );
    let error = status.error.clone().unwrap_or_default();
    assert!(error.contains("write queue is full"), "{status:?}");
    assert!(service
        .diagnostics
        .lock()
        .unwrap()
        .iter()
        .any(|entry| entry.level == "error" && entry.message.contains("write queue is full")));
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.task.abort();
}

// ---- K3 / LAN admission. A second loopback address stands in for a LAN
// peer through the engine's loopback-classification seam.

const LAN_PEER: std::net::IpAddr = std::net::IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 2));
/// A second LAN address, distinct from the attacking one.
const OTHER_LAN_PEER: std::net::IpAddr =
    std::net::IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 4));
/// Stands in for a public (non-private) peer.
const PUBLIC_PEER: std::net::IpAddr = std::net::IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 3));
const PUBLISH_KEY: &str = "local-test-key";

fn test_peers(ip: std::net::IpAddr) -> engine::PeerClass {
    if ip == std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST) {
        engine::PeerClass::Loopback
    } else if ip == PUBLIC_PEER {
        engine::PeerClass::Public
    } else {
        engine::PeerClass::Lan
    }
}

struct LanIngest {
    service: Service,
    ingest: SocketAddr,
    server: JoinHandle<()>,
    _upstream: TcpListener,
    _dir: tempfile::TempDir,
}
impl LanIngest {
    async fn new() -> Self {
        Self::with_routes(&["custom"]).await
    }
    async fn with_routes(routes: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let history = DiskHistory::new(
            dir.path().join("faults.ring"),
            64 * 1024 * 1024,
            1024 * 1024,
        )
        .unwrap();
        let service = service_with(
            dir.path(),
            upstream.local_addr().unwrap(),
            routes,
            engine::History::new(history).unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ingest = listener.local_addr().unwrap();
        let server = tokio::spawn(engine::serve_with_peer_classifier(
            listener,
            service.clone(),
            test_peers,
        ));
        Self {
            service,
            ingest,
            server,
            _upstream: upstream,
            _dir: dir,
        }
    }
    async fn connect_lan(&self) -> TcpStream {
        self.connect_from(LAN_PEER).await
    }
    async fn connect_from(&self, ip: std::net::IpAddr) -> TcpStream {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind(SocketAddr::new(ip, 0)).unwrap();
        socket.connect(self.ingest).await.unwrap()
    }
    async fn connect_loopback(&self) -> TcpStream {
        TcpStream::connect(self.ingest).await.unwrap()
    }
    fn secret(&self) -> String {
        self.service
            .lock_controller()
            .config()
            .preferences
            .lan_secret
            .clone()
    }
    fn diagnostics(&self) -> Vec<String> {
        self.service
            .diagnostics
            .lock()
            .unwrap()
            .iter()
            .map(|entry| entry.message.clone())
            .collect()
    }
    async fn shutdown(self) {
        self.service.shutdown.cancel();
        timeout(Duration::from_secs(15), self.server)
            .await
            .expect("engine did not stop within 15 s")
            .unwrap();
    }
}

async fn try_command(reader: &mut Reader) -> Option<amf0::Command> {
    loop {
        let message = timeout(Duration::from_secs(10), reader.read_message())
            .await
            .expect("read timed out")
            .ok()?;
        if matches!(message.type_id, rtmp::COMMAND_AMF0 | rtmp::COMMAND_AMF3) {
            if let Ok(command) = amf0::command(&message) {
                return Some(command);
            }
        }
    }
}
fn status_code(command: &amf0::Command) -> Option<String> {
    command
        .arguments
        .get(1)
        .and_then(|value| value.get("code"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Full OBS-like publish on `socket`; the error is the refusal status code,
/// or `closed` when the engine dropped the connection.
async fn try_publish(socket: TcpStream, app: &str) -> Result<Writer, String> {
    try_publish_named(socket, app, PUBLISH_KEY).await
}

async fn try_publish_named(
    mut socket: TcpStream,
    app: &str,
    publish_name: &str,
) -> Result<Writer, String> {
    rtmp::client_handshake(&mut socket)
        .await
        .map_err(|_| "closed".to_string())?;
    let (read, write_half) = socket.into_split();
    let mut reader = ChunkReader::new(read);
    let mut writer = ChunkWriter::new(write_half);
    let steps = [
        (
            "connect",
            0,
            vec![Value::object([("app", Value::String(app.into()))])],
        ),
        ("createStream", 0, vec![Value::Null]),
        (
            "publish",
            1,
            vec![
                Value::Null,
                Value::String(publish_name.into()),
                Value::String("live".into()),
            ],
        ),
    ];
    for (index, (name, stream, arguments)) in steps.into_iter().enumerate() {
        let transaction = index as f64 + 1.0;
        let message = rtmp::command_message(name, transaction, stream, arguments).unwrap();
        writer
            .write_message(&message)
            .await
            .map_err(|_| "closed".to_string())?;
        loop {
            let reply = try_command(&mut reader).await.ok_or("closed")?;
            match status_code(&reply) {
                Some(code) if code == "NetStream.Publish.Start" => {
                    tokio::spawn(async move { while reader.read_message().await.is_ok() {} });
                    return Ok(writer);
                }
                Some(code) if code.contains("Rejected") || code.contains("BadName") => {
                    return Err(code)
                }
                _ if name != "publish" && reply.transaction_id == transaction => break,
                _ => {}
            }
        }
    }
    Err("closed".into())
}

async fn wait_connected(service: &Service, connected: bool) -> RouteStatus {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let status = route_status(service);
        if status.is_connected == connected {
            return status;
        }
        assert!(Instant::now() < end, "route state not reached: {status:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A LAN peer without the right secret is refused at connect, before it
/// can occupy the route, and neither the secret nor the key is logged.
#[tokio::test]
async fn lan_publisher_without_the_secret_is_refused_before_the_route() {
    let lan = LanIngest::new().await;
    let secret = lan.secret();
    for app in ["custom", "custom~", "custom~wrong-secret", "custom~~"] {
        let refused = try_publish(lan.connect_lan().await, app).await;
        assert_eq!(
            refused.err().as_deref(),
            Some("NetConnection.Connect.Rejected"),
            "app {app:?}"
        );
        assert!(!route_status(&lan.service).is_connected, "app {app:?}");
    }
    let diagnostics = lan.diagnostics();
    assert!(
        diagnostics
            .iter()
            .any(|message| message.contains("LAN") && message.contains("secret")),
        "{diagnostics:?}"
    );
    let _admitted = try_publish(lan.connect_lan().await, &format!("custom~{secret}"))
        .await
        .expect("a LAN publisher with the secret is admitted");
    wait_connected(&lan.service, true).await;
    for message in lan.diagnostics() {
        assert!(!message.contains(&secret), "secret logged: {message}");
        assert!(!message.contains(PUBLISH_KEY), "key logged: {message}");
    }
    lan.shutdown().await;
}

/// The bandwidth flag comes from the publish name and reaches the upstream
/// intact; it stays out of logs and clears when the publisher disconnects.
#[tokio::test]
async fn bandwidth_test_comes_from_publish_name_and_is_relayed_without_leaks() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut service = service(dir.path(), upstream.local_addr().unwrap());
    service.logger = Arc::new(open_delay_service::logging::FileLogger::open(
        dir.path().join("logs"),
    ));
    let (ingest, server) = start_ingest(&service).await;
    let accept = tokio::spawn(async move { accept_publish_key(&upstream).await });
    let mut publisher = try_publish_named(
        TcpStream::connect(ingest).await.unwrap(),
        "custom",
        "local-test-key?bandwidthtest=true",
    )
    .await
    .expect("publisher accepted");
    send(&mut publisher, video_config()).await;
    send(&mut publisher, keyframe(0, 0)).await;
    let (reader, _writer, received_key) = accept.await.unwrap();
    assert_eq!(received_key, "local-test-key?bandwidthtest=true");
    let status = wait_connected(&service, true).await;
    assert!(status.bandwidth_test, "{status:?}");
    assert!(service
        .diagnostics
        .lock()
        .unwrap()
        .iter()
        .map(|entry| &entry.message)
        .all(|message| {
            !message.contains("bandwidthtest") && !message.contains("local-test-key")
        }));
    drop(publisher);
    drop(reader);
    wait_connected(&service, false).await;
    assert!(!route_status(&service).bandwidth_test);
    service.shutdown.cancel();
    timeout(Duration::from_secs(15), server)
        .await
        .expect("engine did not stop")
        .unwrap();
    service.logger.flush_and_close(Duration::from_secs(2));
    let log = std::fs::read_to_string(dir.path().join("logs/open-delay.log")).unwrap();
    assert!(
        !log.contains("bandwidthtest"),
        "bandwidth flag logged: {log}"
    );
    assert!(!log.contains("local-test-key"), "publish key logged: {log}");
}

#[tokio::test]
async fn app_only_bandwidth_test_flag_is_refused_before_route_admission() {
    let lan = LanIngest::new().await;
    let refused = try_publish_named(
        lan.connect_loopback().await,
        "custom?bandwidthtest=true",
        PUBLISH_KEY,
    )
    .await;
    assert_eq!(refused.err().as_deref(), Some("NetStream.Publish.BadName"));
    let status = route_status(&lan.service);
    assert!(!status.is_connected, "{status:?}");
    assert!(!status.bandwidth_test, "{status:?}");
    assert!(lan
        .diagnostics()
        .iter()
        .all(|message| !message.contains("bandwidthtest") && !message.contains(PUBLISH_KEY)));
    lan.shutdown().await;
}

/// OBS on the same machine keeps publishing on the plain application.
#[tokio::test]
async fn loopback_publisher_needs_no_secret() {
    let lan = LanIngest::new().await;
    let _obs = try_publish(lan.connect_loopback().await, "custom")
        .await
        .expect("loopback publishing is unchanged");
    wait_connected(&lan.service, true).await;
    lan.shutdown().await;
}

/// A regenerated secret applies to the next LAN connection.
#[tokio::test]
async fn regenerated_secret_applies_to_new_lan_connections() {
    let lan = LanIngest::new().await;
    let old = lan.secret();
    let new = lan.service.lock_controller().regenerate_lan_secret();
    assert_ne!(old, new);
    assert_eq!(
        try_publish(lan.connect_lan().await, &format!("custom~{old}"))
            .await
            .err()
            .as_deref(),
        Some("NetConnection.Connect.Rejected")
    );
    let _admitted = try_publish(lan.connect_lan().await, &format!("custom~{new}"))
        .await
        .expect("the new secret is accepted");
    wait_connected(&lan.service, true).await;
    lan.shutdown().await;
}

/// Regenerating the secret (API path) disconnects the LAN publishers
/// admitted with the previous one, with a visible error; OBS on loopback on
/// another route keeps streaming; only the new secret is admitted afterwards.
#[tokio::test]
async fn regeneration_revokes_connected_lan_publishers_only() {
    let lan = LanIngest::with_routes(&["custom", "kick"]).await;
    let old = lan.secret();
    let _remote = try_publish(lan.connect_lan().await, &format!("custom~{old}"))
        .await
        .expect("admitted with the current secret");
    wait_connected(&lan.service, true).await;
    let mut local = try_publish(lan.connect_loopback().await, "kick")
        .await
        .expect("loopback publisher admitted");
    let local_generation = status_of(&lan.service, "kick").generation;
    assert!(status_of(&lan.service, "kick").is_connected);

    lan.service.regenerate_lan_secret().await.unwrap();
    let new = lan.secret();
    assert_ne!(new, old);
    let status = wait_connected(&lan.service, false).await;
    assert_eq!(
        status.error.as_deref(),
        Some("LAN secret regenerated; reconnect with the new URL"),
        "{status:?}"
    );
    send(&mut local, video_config()).await;
    send(&mut local, keyframe(0, 16)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let kick = status_of(&lan.service, "kick");
    assert!(kick.is_connected, "loopback publisher was cut: {kick:?}");
    assert_eq!(kick.generation, local_generation);

    assert_eq!(
        try_publish(lan.connect_lan().await, &format!("custom~{old}"))
            .await
            .err()
            .as_deref(),
        Some("NetConnection.Connect.Rejected"),
        "the previous secret is refused"
    );
    let _again = try_publish(lan.connect_lan().await, &format!("custom~{new}"))
        .await
        .expect("the new secret is admitted");
    wait_connected(&lan.service, true).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(route_status(&lan.service).is_connected);
    lan.shutdown().await;
}

/// Repeated refusals from one LAN address give one diagnostic per window.
#[tokio::test]
async fn repeated_lan_refusals_are_grouped_in_the_journal() {
    let lan = LanIngest::new().await;
    for _ in 0..8 {
        let refused = try_publish(lan.connect_lan().await, "custom~wrong").await;
        assert_eq!(
            refused.err().as_deref(),
            Some("NetConnection.Connect.Rejected")
        );
    }
    let refusals: Vec<_> = lan
        .diagnostics()
        .into_iter()
        .filter(|message| message.contains("refused"))
        .collect();
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    lan.shutdown().await;
}

/// Idle LAN connections use their own small pool and can never take
/// the places of OBS on loopback.
#[tokio::test]
async fn idle_lan_connections_cannot_starve_loopback() {
    use tokio::io::AsyncReadExt;
    const IDLE: usize = 40;
    let lan = LanIngest::new().await;
    let mut idle = Vec::new();
    // One address per connection, so the pool limit (not the
    // per-address cap) is what closes them.
    for index in 0..IDLE {
        let ip = std::net::Ipv4Addr::new(127, 0, 1, 10 + index as u8);
        idle.push(lan.connect_from(ip.into()).await);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _obs = timeout(
        Duration::from_secs(5),
        try_publish(lan.connect_loopback().await, "custom"),
    )
    .await
    .expect("loopback publish timed out")
    .expect("loopback must still be admitted");
    wait_connected(&lan.service, true).await;
    // Connections over the LAN pool were closed at once; the others wait in
    // the bounded handshake.
    let mut closed = 0;
    for socket in &mut idle {
        let mut byte = [0u8; 1];
        if let Ok(read) = timeout(Duration::from_millis(200), socket.read(&mut byte)).await {
            if read.map_or(true, |n| n == 0) {
                closed += 1;
            }
        }
    }
    assert!(closed < IDLE, "every LAN connection was closed");
    assert!(
        closed >= IDLE - 8,
        "LAN pool is larger than 8: closed {closed}"
    );
    lan.shutdown().await;
}

/// Whether the engine closed `socket` within `wait` (EOF or reset).
async fn closed_within(socket: &mut TcpStream, wait: Duration) -> bool {
    use tokio::io::AsyncReadExt;
    let mut byte = [0u8; 1];
    match timeout(wait, socket.read(&mut byte)).await {
        Ok(read) => read.map_or(true, |n| n == 0),
        Err(_) => false,
    }
}

/// One LAN address holds at most two connections before admission; the
/// third is closed at once and logged (grouped), while a publisher from
/// another LAN address is still admitted during the attack.
#[tokio::test]
async fn lan_connections_are_capped_per_address() {
    let lan = LanIngest::new().await;
    let secret = lan.secret();
    let mut first = lan.connect_lan().await;
    let mut second = lan.connect_lan().await;
    let mut third = lan.connect_lan().await;
    assert!(
        closed_within(&mut third, Duration::from_secs(1)).await,
        "the third connection from one LAN address must be refused at once"
    );
    assert!(!closed_within(&mut first, Duration::from_millis(200)).await);
    assert!(!closed_within(&mut second, Duration::from_millis(200)).await);
    let _admitted = try_publish(
        lan.connect_from(OTHER_LAN_PEER).await,
        &format!("custom~{secret}"),
    )
    .await
    .expect("a LAN publisher from another address is still admitted");
    wait_connected(&lan.service, true).await;
    for _ in 0..5 {
        let mut extra = lan.connect_lan().await;
        assert!(closed_within(&mut extra, Duration::from_secs(1)).await);
    }
    let refusals: Vec<_> = lan
        .diagnostics()
        .into_iter()
        .filter(|message| message.contains("127.0.0.2") && message.contains("refused"))
        .collect();
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert!(refusals[0].contains("too many"), "{refusals:?}");
    lan.shutdown().await;
}

/// A LAN peer that completes the handshake and then stays silent is
/// closed about 10 s after it connected (handshake included), not 40 s.
#[tokio::test]
async fn silent_lan_connection_is_closed_after_ten_seconds() {
    let lan = LanIngest::new().await;
    let started = Instant::now();
    let mut socket = lan.connect_lan().await;
    rtmp::client_handshake(&mut socket).await.unwrap();
    assert!(
        closed_within(&mut socket, Duration::from_secs(14)).await,
        "silent LAN connection still open after 14 s"
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(9) && elapsed <= Duration::from_secs(12),
        "closed after {elapsed:?}"
    );
    lan.shutdown().await;
}

/// A non-private, non-loopback peer is closed before the handshake and
/// logged; a private LAN peer with the secret is still admitted.
#[tokio::test]
async fn public_peer_is_refused_before_the_handshake() {
    let lan = LanIngest::new().await;
    let secret = lan.secret();
    let mut public = lan.connect_from(PUBLIC_PEER).await;
    assert!(
        closed_within(&mut public, Duration::from_secs(1)).await,
        "a public peer must be closed before the handshake"
    );
    let diagnostics = lan.diagnostics();
    assert!(
        diagnostics
            .iter()
            .any(|message| message.contains("127.0.0.3") && message.contains("private")),
        "{diagnostics:?}"
    );
    let _admitted = try_publish(lan.connect_lan().await, &format!("custom~{secret}"))
        .await
        .expect("a private LAN peer is still admitted");
    wait_connected(&lan.service, true).await;
    lan.shutdown().await;
}

/// The LAN partial-message budget is sized from the largest legal
/// message, so a 4K keyframe above 4 MiB is accepted, not cut off.
#[tokio::test]
async fn lan_publisher_accepts_a_keyframe_above_four_mebibytes() {
    let lan = LanIngest::new().await;
    let secret = lan.secret();
    let mut writer = try_publish(lan.connect_lan().await, &format!("custom~{secret}"))
        .await
        .unwrap();
    wait_connected(&lan.service, true).await;
    writer.write_message(&video_config()).await.unwrap();
    writer.write_message(&audio_config()).await.unwrap();
    let large = keyframe(0, 5 * 1024 * 1024);
    timeout(Duration::from_secs(20), writer.write_message(&large))
        .await
        .expect("write in time")
        .expect("the large keyframe is sent");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        route_status(&lan.service).is_connected,
        "cut off: {:?}",
        lan.diagnostics()
    );
    let diagnostics = lan.diagnostics();
    assert!(
        diagnostics
            .iter()
            .all(|message| !message.contains("framing")),
        "{diagnostics:?}"
    );
    lan.shutdown().await;
}

/// A panic while holding the controller lock must not stop the engine:
/// publishers are still admitted, delay commands still reach playback and
/// the degraded state stays visible.
#[tokio::test]
async fn poisoned_controller_keeps_admission_and_dispatch_running() {
    const DELAY: u64 = 1500;
    let h = Harness::new().await;
    let controller = h.service.controller.clone();
    let _ = std::thread::spawn(move || {
        let _guard = controller.lock().unwrap();
        panic!("poison controller for test");
    })
    .join();
    assert!(h.service.controller.is_poisoned());
    let mut obs = h.publish(1).await;
    obs.feed_for(Duration::from_millis(300)).await;
    assert!(
        h.execute("delay-after-poison", Action::SetDelay { delay_ms: DELAY })
            .success
    );
    obs.feed_until(&h.service, Duration::from_secs(10), &mut vec![], |r| {
        r.effective_mode == "instant_delayed" && r.effective_delay_ms + 300 >= DELAY
    })
    .await;
    assert_eq!(
        h.service.degraded_reason(),
        Some(open_delay_service::CONTROLLER_POISONED)
    );
    assert!(
        h.diagnostics()
            .iter()
            .any(|message| message.contains("internal panic")),
        "{:?}",
        h.diagnostics()
    );
    h.shutdown().await;
}

/// One A/V message received by the B-frame recorder platform.
#[derive(Debug, Clone, Copy)]
struct Timed {
    type_id: u8,
    /// Output DTS (RTMP message timestamp).
    dts: u64,
    /// Composition time offset (PTS - DTS); zero for audio and AV1.
    cts: u64,
    /// Source DTS embedded by the publisher.
    source: u64,
}

const FPS: u64 = 30;
/// Closed GOP of 15 frames with two B-frames between references, like
/// x264 `-bf 2` (decode order I0 P3 B1 B2 P6 B4 B5 ... P14 B13).
const GOP: u64 = 15;

/// Video bitstream framing of the recorder tests.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Codec {
    /// Legacy FLV AVC: `[frame << 4 | 7, AVCPacketType, CTS SI24]`.
    Avc,
    /// E-RTMP `hvc1`: `[0x80 | frame << 4 | PacketType, FourCC, CTS SI24]`.
    Hevc,
    /// E-RTMP `av01`: no CTS and no reordering on the RTMP timeline.
    Av1,
}
impl Codec {
    fn fourcc(self) -> &'static [u8; 4] {
        match self {
            Codec::Avc => b"avc1",
            Codec::Hevc => b"hvc1",
            Codec::Av1 => b"av01",
        }
    }
    fn reorders(self) -> bool {
        self != Codec::Av1
    }
    /// Header of a video message; `packet` is the E-RTMP VideoPacketType
    /// (0 SequenceStart, 1 CodedFrames), mapped to AVCPacketType for AVC.
    fn header(self, keyframe: bool, packet: u8, cts: u64) -> Vec<u8> {
        let frame: u8 = if keyframe { 1 } else { 2 };
        let cts = [(cts >> 16) as u8, (cts >> 8) as u8, cts as u8];
        let mut header = match self {
            Codec::Avc => vec![frame << 4 | 7, packet],
            _ => {
                let mut header = vec![0x80 | frame << 4 | packet];
                header.extend_from_slice(self.fourcc());
                header
            }
        };
        if packet == 1 && self.reorders() {
            header.extend_from_slice(&cts);
        }
        header
    }
    fn config(self) -> Message {
        if self == Codec::Avc {
            return video_config();
        }
        let mut payload = self.header(true, 0, 0);
        payload.extend_from_slice(&[1, 2, 3, 4]);
        media(rtmp::VIDEO, 0, payload)
    }
    /// (composition offset, header length) of a coded video message.
    fn parse(self, payload: &[u8]) -> Option<(u64, usize)> {
        match self {
            Codec::Avc if payload.len() > 5 && payload[0] & 0x0f == 7 && payload[1] == 1 => Some((
                u64::from(payload[2]) << 16 | u64::from(payload[3]) << 8 | u64::from(payload[4]),
                5,
            )),
            Codec::Hevc | Codec::Av1
                if payload.len() > 5
                    && payload[0] & 0x8f == 0x81
                    && &payload[1..5] == self.fourcc() =>
            {
                Some(if self.reorders() {
                    (
                        u64::from(payload[5]) << 16
                            | u64::from(payload[6]) << 8
                            | u64::from(payload[7]),
                        8,
                    )
                } else {
                    (0, 5)
                })
            }
            _ => None,
        }
    }
}

fn gop_decode_order() -> Vec<u64> {
    let mut order = vec![0];
    let mut next = 1;
    while next < GOP {
        let reference = (next + 2).min(GOP - 1);
        order.push(reference);
        order.extend(next..reference);
        next = reference + 1;
    }
    order
}
fn frame_ms(index: u64) -> u64 {
    (index * 1000 + FPS / 2) / FPS
}
/// Video at decode slot `slot`: millisecond DTS/PTS rounded like an encoder
/// with a two-frame reorder delay (none for AV1), CTS in the codec header.
fn bframe_video(codec: Codec, slot: u64, order: &[u64]) -> (Message, u64) {
    let (dts, pts) = if codec.reorders() {
        let display = slot / GOP * GOP + order[(slot % GOP) as usize];
        (frame_ms(slot), frame_ms(display + 2))
    } else {
        (frame_ms(slot), frame_ms(slot))
    };
    let mut payload = codec.header(slot.is_multiple_of(GOP), 1, pts - dts);
    payload.extend_from_slice(&dts.to_be_bytes());
    (media(rtmp::VIDEO, dts as u32, payload), dts)
}
fn tagged_audio(index: u64) -> (Message, u64) {
    let ts = (index * 1024 * 1000 + 24_000) / 48_000;
    let mut payload = vec![0xaf, 1];
    payload.extend_from_slice(&ts.to_be_bytes());
    (media(rtmp::AUDIO, ts as u32, payload), ts)
}

/// Fake platform recording the destination `connect` command object.
async fn accept_publish_recording_connect(listener: &TcpListener) -> (Reader, Writer, Value) {
    let (mut socket, _) = listener.accept().await.unwrap();
    rtmp::server_handshake(&mut socket).await.unwrap();
    let (read, write_half) = socket.into_split();
    let mut reader = ChunkReader::new(read);
    let mut writer = ChunkWriter::new(write_half);
    let mut connect = Value::Null;
    loop {
        let (message, command) = command(&mut reader).await;
        match command.name.as_str() {
            "connect" => {
                connect = command.arguments.first().cloned().unwrap_or(Value::Null);
                send(
                    &mut writer,
                    rtmp::connect_result(command.transaction_id).unwrap(),
                )
                .await
            }
            "createStream" => {
                send(
                    &mut writer,
                    rtmp::create_stream_result(command.transaction_id, 1).unwrap(),
                )
                .await
            }
            "publish" => {
                send(
                    &mut writer,
                    rtmp::on_status(message.stream_id, "NetStream.Publish.Start", "Ready").unwrap(),
                )
                .await;
                return (reader, writer, connect);
            }
            _ => {}
        }
    }
}

/// OBS 30+ style Enhanced publisher: `fourCcList` in its `connect`.
async fn publish_enhanced(ingest: SocketAddr, fourcc: &str) -> (Writer, Value) {
    publish_with(
        ingest,
        vec![(
            "fourCcList",
            Value::StrictArray(vec![Value::String(fourcc.into())]),
        )],
    )
    .await
}

/// Publisher whose `connect` object carries `fields` after `app`.
async fn publish_with(ingest: SocketAddr, fields: Vec<(&str, Value)>) -> (Writer, Value) {
    let mut socket = TcpStream::connect(ingest).await.unwrap();
    rtmp::client_handshake(&mut socket).await.unwrap();
    let (read, write_half) = socket.into_split();
    let mut reader = ChunkReader::new(read);
    let mut writer = ChunkWriter::new(write_half);
    send(
        &mut writer,
        rtmp::command_message(
            "connect",
            1.0,
            0,
            vec![Value::Object(
                [("app", Value::String("custom".into()))]
                    .into_iter()
                    .chain(fields)
                    .map(|(name, value)| (name.to_owned(), value))
                    .collect(),
            )],
        )
        .unwrap(),
    )
    .await;
    let result = loop {
        let (_, result) = command(&mut reader).await;
        if result.name == "_result" {
            break result;
        }
    };
    let properties = result.arguments.first().cloned().unwrap_or(Value::Null);
    for (transaction, name, stream, args) in [
        (2.0, "createStream", 0, vec![Value::Null]),
        (
            3.0,
            "publish",
            1,
            vec![
                Value::Null,
                Value::String("local-test-key".into()),
                Value::String("live".into()),
            ],
        ),
    ] {
        send(
            &mut writer,
            rtmp::command_message(name, transaction, stream, args).unwrap(),
        )
        .await;
    }
    loop {
        let (_, status) = command(&mut reader).await;
        if status
            .arguments
            .get(1)
            .and_then(|value| value.get("code"))
            .and_then(Value::as_str)
            == Some("NetStream.Publish.Start")
        {
            break;
        }
    }
    tokio::spawn(async move { while reader.read_message().await.is_ok() {} });
    (writer, properties)
}

/// Every seek / go-live re-anchor of a B-frame stream keeps, per track,
/// strictly increasing output DTS, unique video PTS that never fall on the
/// same 1/fps tick (what FFmpeg's CFR timebase and platforms require) and
/// the same output-minus-source offset for audio and video.
#[tokio::test]
async fn reanchoring_a_bframe_stream_keeps_monotonic_dts_and_unique_pts() {
    reanchoring_keeps_monotonic_dts_and_unique_pts(Codec::Avc).await;
}

/// C-1: an OBS Enhanced RTMP HEVC publisher is accepted; the platform
/// connect announces `hvc1` and receives every ExHeader payload intact,
/// with the timing guarantees across seek and go-live.
#[tokio::test]
async fn enhanced_hevc_is_forwarded_intact_with_monotonic_reanchoring() {
    reanchoring_keeps_monotonic_dts_and_unique_pts(Codec::Hevc).await;
}

/// C-1: same for AV1, which carries no composition offset.
#[tokio::test]
async fn enhanced_av1_is_forwarded_intact_with_monotonic_reanchoring() {
    reanchoring_keeps_monotonic_dts_and_unique_pts(Codec::Av1).await;
}

async fn reanchoring_keeps_monotonic_dts_and_unique_pts(codec: Codec) {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let received = Arc::new(Mutex::new(Vec::<Timed>::new()));
    let payloads = Arc::new(Mutex::new(Vec::<Message>::new()));
    let (connect_tx, connect_rx) = oneshot::channel();
    let (log, raw) = (received.clone(), payloads.clone());
    let platform = tokio::spawn(async move {
        let (mut reader, _writer, connect) = accept_publish_recording_connect(&upstream).await;
        let _ = connect_tx.send(connect);
        while let Ok(message) = reader.read_message().await {
            let (cts, tag) = match message.type_id {
                rtmp::VIDEO => match codec.parse(&message.payload) {
                    Some(parsed) => parsed,
                    None => continue,
                },
                rtmp::AUDIO if message.payload.len() > 2 && message.payload[1] == 1 => (0, 2),
                _ => continue,
            };
            log.lock().unwrap().push(Timed {
                type_id: message.type_id,
                dts: u64::from(message.timestamp),
                cts,
                source: u64::from_be_bytes(message.payload[tag..tag + 8].try_into().unwrap()),
            });
            raw.lock().unwrap().push(message);
        }
    });
    let mut writer = if codec == Codec::Avc {
        publish(ingest).await
    } else {
        let fourcc = std::str::from_utf8(codec.fourcc()).unwrap();
        let (writer, properties) = publish_enhanced(ingest, fourcc).await;
        // The ingest states its E-RTMP support in its connect result.
        assert_eq!(
            properties
                .get("videoFourCcInfoMap")
                .and_then(|map| map.get(fourcc))
                .and_then(Value::as_number),
            Some(4.0),
            "{properties:?}"
        );
        writer
    };
    send(&mut writer, codec.config()).await;
    send(&mut writer, audio_config()).await;
    let order = gop_decode_order();
    let execute = |id: &str, action: Action| {
        service.lock_controller().execute(Command {
            id: id.into(),
            route_ids: None,
            action,
        })
    };
    // Audio is sent 40 ms behind video, so packets older than a keyframe
    // follow it in arrival order (legal RTMP: no cross-track ordering).
    const AUDIO_LAG: u64 = 40;
    let schedule = [
        (1200, "seek1", Action::SetDelay { delay_ms: 800 }),
        (2400, "seek2", Action::SetDelay { delay_ms: 1500 }),
        (3600, "live", Action::GoLive),
    ];
    let (mut slot, mut audio, mut done) = (0u64, 0u64, 0usize);
    let mut sent = std::collections::HashMap::new();
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(4800) {
        let (video_message, video_at) = bframe_video(codec, slot, &order);
        let (audio_message, audio_ts) = tagged_audio(audio);
        let audio_at = audio_ts + AUDIO_LAG;
        let (message, at) = if video_at <= audio_at {
            slot += 1;
            (video_message, video_at)
        } else {
            audio += 1;
            (audio_message, audio_at)
        };
        sent.insert(
            (message.type_id, message.timestamp),
            message.payload.clone(),
        );
        tokio::time::sleep_until(started + Duration::from_millis(at)).await;
        send(&mut writer, message).await;
        if let Some((when, id, action)) = schedule.get(done) {
            if at >= *when {
                assert!(execute(id, action.clone()).success, "{id} refused");
                done += 1;
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let connect = timeout(Duration::from_secs(1), connect_rx)
        .await
        .unwrap()
        .unwrap();
    let announced = connect.get("fourCcList");
    if codec == Codec::Avc {
        assert_eq!(announced, None, "legacy connect must stay unchanged");
    } else {
        assert_eq!(
            announced,
            Some(&Value::StrictArray(vec![Value::String(
                std::str::from_utf8(codec.fourcc()).unwrap().into()
            )])),
            "{connect:?}"
        );
    }
    let frames = received.lock().unwrap().clone();
    // Passthrough: every forwarded payload is byte-identical to its source.
    for (message, frame) in payloads.lock().unwrap().iter().zip(&frames) {
        assert_eq!(
            sent.get(&(message.type_id, frame.source as u32)),
            Some(&message.payload),
            "payload of {frame:?} altered"
        );
    }
    let (video, sound): (Vec<Timed>, Vec<Timed>) = frames
        .iter()
        .partition(|frame| frame.type_id == rtmp::VIDEO);
    assert!(video.len() > 60 && sound.len() > 100, "too little output");
    if codec.reorders() {
        assert!(video.iter().any(|frame| frame.cts > 0), "no reordering");
    }
    let jumps: Vec<i64> = video
        .windows(2)
        .map(|pair| pair[1].source as i64 - pair[0].source as i64)
        .filter(|jump| jump.abs() > 300)
        .collect();
    assert!(
        jumps.iter().filter(|jump| **jump < 0).count() >= 2 && jumps.iter().any(|jump| *jump > 0),
        "expected two replays and one live return, source jumps {jumps:?}"
    );
    for (name, track) in [("video", &video), ("audio", &sound)] {
        for pair in track.windows(2) {
            assert!(
                pair[1].dts > pair[0].dts,
                "{name} output DTS not strictly increasing: {:?} then {:?}",
                pair[0],
                pair[1]
            );
        }
    }
    let mut pts: Vec<u64> = video.iter().map(|frame| frame.dts + frame.cts).collect();
    pts.sort_unstable();
    for pair in pts.windows(2) {
        assert_ne!(pair[0], pair[1], "two frames share PTS {}", pair[0]);
        let tick = |ms: u64| (ms * FPS + 500) / 1000;
        assert_ne!(
            tick(pair[0]),
            tick(pair[1]),
            "frames at PTS {} and {} ms share one 1/{FPS} s tick",
            pair[0],
            pair[1]
        );
    }
    let offsets: std::collections::HashSet<i64> = video
        .iter()
        .map(|frame| frame.dts as i64 - frame.source as i64)
        .collect();
    for frame in &sound {
        let offset = frame.dts as i64 - frame.source as i64;
        assert!(
            offsets.contains(&offset),
            "audio {frame:?} uses output offset {offset} ms that no video segment uses {offsets:?}"
        );
    }
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

/// C-1: out-of-scope E-RTMP features are refused with an explicit,
/// codec-naming route error rather than a generic one.
#[tokio::test]
async fn unsupported_enhanced_codec_and_multitrack_type_are_refused_explicitly() {
    for (payload, expected) in [
        (
            vec![0x80, b'v', b'v', b'c', b'1', 1, 2, 3],
            "Unsupported Enhanced RTMP video codec 'vvc1'",
        ),
        // C-2: multitrack is accepted; a reserved AvMultitrackType is not.
        (
            vec![0x96, 0x30, b'h', b'v', b'c', b'1', 0, 1, 2, 3],
            "multitrack type",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service = service(dir.path(), upstream.local_addr().unwrap());
        let (ingest, server) = start_ingest(&service).await;
        let (mut writer, _) = publish_enhanced(ingest, "hvc1").await;
        send(&mut writer, media(rtmp::VIDEO, 0, payload)).await;
        let deadline = Instant::now() + Duration::from_secs(5);
        let error = loop {
            let status = route_status(&service);
            if let Some(error) = status.error.filter(|_| !status.is_connected) {
                break error;
            }
            assert!(Instant::now() < deadline, "publisher not refused");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(error.contains(expected), "{error}");
        service.shutdown.cancel();
        drop(writer);
        timeout(Duration::from_secs(15), server)
            .await
            .unwrap()
            .unwrap();
    }
}

/// C-1: a publisher that does not declare its Enhanced codec (no
/// `fourCcList`) still reaches the platform with `hvc1` announced: no HEVC
/// frame is ever written on a connection whose connect lacked it.
#[tokio::test]
async fn undeclared_enhanced_codec_is_announced_before_any_frame() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let frames_by_announcement = Arc::new(Mutex::new(Vec::<(bool, usize)>::new()));
    let log = frames_by_announcement.clone();
    let platform = tokio::spawn(async move {
        loop {
            let (mut reader, _writer, connect) = accept_publish_recording_connect(&upstream).await;
            let announced = connect.get("fourCcList")
                == Some(&Value::StrictArray(vec![Value::String("hvc1".into())]));
            let index = {
                let mut log = log.lock().unwrap();
                log.push((announced, 0));
                log.len() - 1
            };
            while let Ok(message) = reader.read_message().await {
                if Codec::Hevc.parse(&message.payload).is_some() {
                    log.lock().unwrap()[index].1 += 1;
                }
            }
        }
    });
    let mut writer = publish(ingest).await;
    send(&mut writer, Codec::Hevc.config()).await;
    send(&mut writer, audio_config()).await;
    let order = gop_decode_order();
    let started = Instant::now();
    let mut slot = 0;
    while started.elapsed() < Duration::from_millis(3500) {
        let (message, at) = bframe_video(Codec::Hevc, slot, &order);
        slot += 1;
        tokio::time::sleep_until(started + Duration::from_millis(at)).await;
        send(&mut writer, message).await;
    }
    let connections = frames_by_announcement.lock().unwrap().clone();
    assert!(
        connections
            .iter()
            .all(|(announced, frames)| *announced || *frames == 0),
        "HEVC written on a connection that did not announce it: {connections:?}"
    );
    assert!(
        connections
            .iter()
            .any(|(announced, frames)| *announced && *frames > 0),
        "no HEVC output: {connections:?}"
    );
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

/// A self-describing Enhanced audio codec sent without any
/// SequenceStart (Opus) is announced in the destination connect before any
/// of its frames is written.
#[tokio::test]
async fn audio_codec_without_sequence_start_is_announced() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    // (Opus announced, Opus frames written) per destination connection.
    let by_connection = Arc::new(Mutex::new(Vec::<(bool, usize)>::new()));
    let log = by_connection.clone();
    let platform = tokio::spawn(async move {
        loop {
            let (mut reader, _writer, connect) = accept_publish_recording_connect(&upstream).await;
            let announced = matches!(
                connect.get("fourCcList"),
                Some(Value::StrictArray(list)) if list.contains(&Value::String("Opus".into()))
            );
            let index = {
                let mut log = log.lock().unwrap();
                log.push((announced, 0));
                log.len() - 1
            };
            while let Ok(message) = reader.read_message().await {
                if message.type_id == rtmp::AUDIO && message.payload.first() == Some(&0x91) {
                    log.lock().unwrap()[index].1 += 1;
                }
            }
        }
    });
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    let started = Instant::now();
    for frame in 0..40u32 {
        let at = frame * 50;
        tokio::time::sleep_until(started + Duration::from_millis(u64::from(at))).await;
        if frame % 2 == 0 {
            send(&mut writer, keyframe(at, 0)).await;
        }
        send(
            &mut writer,
            media(rtmp::AUDIO, at, vec![0x91, b'O', b'p', b'u', b's', 1, 2]),
        )
        .await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let connections = by_connection.lock().unwrap().clone();
    assert!(
        connections
            .iter()
            .all(|(announced, frames)| *announced || *frames == 0),
        "Opus written on a connection that did not announce it: {connections:?}"
    );
    assert!(
        connections
            .iter()
            .any(|(announced, frames)| *announced && *frames > 0),
        "no Opus output: {connections:?}"
    );
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

/// A publisher without capsEx that switches an already
/// announced FourCC (Opus) to Multitrack midstream: no Multitrack message is
/// written on a destination connection whose connect lacks capsEx
/// Multitrack.
#[tokio::test]
async fn late_multitrack_on_an_announced_codec_is_announced() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    // (capsEx Multitrack announced, Multitrack frames written) per connection.
    let by_connection = Arc::new(Mutex::new(Vec::<(bool, usize)>::new()));
    let log = by_connection.clone();
    let platform = tokio::spawn(async move {
        loop {
            let (mut reader, _writer, connect) = accept_publish_recording_connect(&upstream).await;
            let announced = connect
                .get("capsEx")
                .and_then(Value::as_number)
                .is_some_and(|caps| caps as u32 & 0x02 != 0);
            let index = {
                let mut log = log.lock().unwrap();
                log.push((announced, 0));
                log.len() - 1
            };
            while let Ok(message) = reader.read_message().await {
                if message.type_id == rtmp::AUDIO && message.payload.first() == Some(&0x95) {
                    log.lock().unwrap()[index].1 += 1;
                }
            }
        }
    });
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    let started = Instant::now();
    for frame in 0..60u32 {
        let at = frame * 50;
        tokio::time::sleep_until(started + Duration::from_millis(u64::from(at))).await;
        if frame % 2 == 0 {
            send(&mut writer, keyframe(at, 0)).await;
        }
        let audio = if frame < 20 {
            // Single-track Enhanced Opus first...
            vec![0x91, b'O', b'p', b'u', b's', 1, 2]
        } else {
            // ...then Multitrack/OneTrack Opus, track 0.
            vec![0x95, 0x01, b'O', b'p', b'u', b's', 0, 1, 2]
        };
        send(&mut writer, media(rtmp::AUDIO, at, audio)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let connections = by_connection.lock().unwrap().clone();
    assert!(
        connections
            .iter()
            .all(|(announced, frames)| *announced || *frames == 0),
        "Multitrack written on a connection that did not announce it: {connections:?}"
    );
    assert!(
        connections
            .iter()
            .any(|(announced, frames)| *announced && *frames > 0),
        "no Multitrack output: {connections:?}"
    );
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

/// One forwarded A/V message of the multitrack tests: configuration or coded
/// frame (keyframe flag, embedded source DTS).
#[derive(Debug, Clone, Copy, PartialEq)]
enum TrackEvent {
    Config,
    Coded { keyframe: bool, source: u64 },
}

/// Parses the fixtures below: legacy AVC/AAC (track 0) and E-RTMP
/// Multitrack/OneTrack (`0x80|frame<<4|6` video, `0x95` audio, FourCC,
/// trackId). Coded bodies are `[trackId, source DTS u64]`.
fn track_event(message: &Message) -> Option<((u8, u8), TrackEvent)> {
    let p = &message.payload[..];
    let (track, packet, keyframe, body) = match message.type_id {
        rtmp::VIDEO if p.len() > 1 && p[0] & 0x80 == 0 => (0, p[1], p[0] >> 4 == 1, 5),
        rtmp::VIDEO if p.len() > 6 && p[0] & 0x0f == 6 => {
            (p[6], p[1] & 0x0f, (p[0] >> 4) & 7 == 1, 7)
        }
        rtmp::AUDIO if p.len() > 1 && p[0] == 0xaf => (0, p[1], false, 2),
        rtmp::AUDIO if p.len() > 6 && p[0] == 0x95 => (p[6], p[1] & 0x0f, false, 7),
        _ => return None,
    };
    let key = (message.type_id, track);
    Some(match packet {
        0 => (key, TrackEvent::Config),
        1 | 3 => (
            key,
            TrackEvent::Coded {
                keyframe,
                source: u64::from_be_bytes(p.get(body + 1..body + 9)?.try_into().ok()?),
            },
        ),
        _ => return None,
    })
}

/// Twitch Enhanced Broadcasting as OBS sends it: video track 0 legacy AVC
/// and track 1 `hvc1` Multitrack/OneTrack (trackId 1), audio track 0 legacy
/// AAC and track 1 `Opus` Multitrack/OneTrack, every track in its own
/// message, aligned GOPs.
fn twitch_configs() -> Vec<Message> {
    vec![
        video_config(),
        media(
            rtmp::VIDEO,
            0,
            vec![0x96, 0x00, b'h', b'v', b'c', b'1', 1, 0xc1, 0xc2],
        ),
        audio_config(),
        media(
            rtmp::AUDIO,
            0,
            vec![
                0x95, 0x00, b'O', b'p', b'u', b's', 1, b'O', b'p', b'u', b's',
            ],
        ),
    ]
}
fn twitch_video(track: u8, keyframe: bool, dts: u64) -> Message {
    let frame: u8 = if keyframe { 1 } else { 2 };
    let mut payload = if track == 0 {
        vec![frame << 4 | 7, 1, 0, 0, 0]
    } else {
        // CodedFramesX: no composition offset.
        vec![0x80 | frame << 4 | 6, 0x03, b'h', b'v', b'c', b'1', track]
    };
    payload.push(track);
    payload.extend_from_slice(&dts.to_be_bytes());
    media(rtmp::VIDEO, dts as u32, payload)
}
fn twitch_audio(track: u8, ts: u64) -> Message {
    let mut payload = if track == 0 {
        vec![0xaf, 1]
    } else {
        vec![0x95, 0x01, b'O', b'p', b'u', b's', track]
    };
    payload.push(track);
    payload.extend_from_slice(&ts.to_be_bytes());
    media(rtmp::AUDIO, ts as u32, payload)
}

/// C-2: a multitrack OBS publisher (2 video + 2 audio tracks) reaches the
/// platform byte-identical; every seek / go-live re-emits the configuration
/// of every track, each video track restarts on its own keyframe (track 1's
/// keyframe sometimes precedes track 0's in arrival order) and the output
/// DTS increases strictly per (type, track).
#[tokio::test]
async fn multitrack_obs_is_relayed_intact_and_reanchors_every_track() {
    multitrack_reanchors(
        vec![
            (1200, "seek1", Action::SetDelay { delay_ms: 800 }),
            (2400, "seek2", Action::SetDelay { delay_ms: 1500 }),
            (3600, "live", Action::GoLive),
        ],
        4800,
        (4, 2, 1),
    )
    .await;
}

/// K6 (d): dump and panic keep the C-2 guarantees on a multitrack stream:
/// configurations of every track at each re-anchor, each video track
/// restarting on its own keyframe, strictly increasing DTS per track.
#[tokio::test]
async fn multitrack_dump_and_panic_keep_every_track_guarantee() {
    multitrack_reanchors(
        vec![
            (1200, "seek1", Action::SetDelay { delay_ms: 800 }),
            (2400, "seek2", Action::SetDelay { delay_ms: 2500 }),
            (3600, "dump", Action::Dump { seconds: 1 }),
            (4300, "panic", Action::Panic),
        ],
        5200,
        // Initial + four re-anchors; two replays, then the
        // dump and the panic both jump forward.
        (5, 2, 2),
    )
    .await;
}

/// `expected`: configurations per track, backward and forward source jumps.
async fn multitrack_reanchors(
    schedule: Vec<(u64, &str, Action)>,
    run_ms: u64,
    expected: (usize, usize, usize),
) {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let received = Arc::new(Mutex::new(Vec::<Message>::new()));
    let connects = Arc::new(Mutex::new(Vec::<Value>::new()));
    let (log, announced) = (received.clone(), connects.clone());
    let platform = tokio::spawn(async move {
        loop {
            let (mut reader, _writer, connect) = accept_publish_recording_connect(&upstream).await;
            announced.lock().unwrap().push(connect);
            while let Ok(message) = reader.read_message().await {
                if message.is_media() {
                    log.lock().unwrap().push(message);
                }
            }
        }
    });
    // OBS declares nothing in its connect: codecs and capsEx Multitrack are
    // deduced from the received tracks before the destination connect.
    let mut writer = publish(ingest).await;
    let mut sent = std::collections::HashSet::new();
    for config in twitch_configs() {
        sent.insert(config.payload.clone());
        send(&mut writer, config).await;
    }
    let execute = |id: &str, action: Action| {
        service.lock_controller().execute(Command {
            id: id.into(),
            route_ids: None,
            action,
        })
    };
    let (mut slot, mut audio, mut done) = (0u64, 0u64, 0usize);
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(run_ms) {
        let video_at = frame_ms(slot);
        let audio_at = (audio * 1024 * 1000 + 24_000) / 48_000;
        let (batch, at) = if video_at <= audio_at {
            let keyframe = slot.is_multiple_of(GOP);
            // Odd GOPs: track 1's keyframe arrives before track 0's.
            let tracks = if (slot / GOP) % 2 == 1 {
                [1, 0]
            } else {
                [0, 1]
            };
            slot += 1;
            (
                tracks.map(|track| twitch_video(track, keyframe, video_at)),
                video_at,
            )
        } else {
            audio += 1;
            ([0, 1].map(|track| twitch_audio(track, audio_at)), audio_at)
        };
        tokio::time::sleep_until(started + Duration::from_millis(at)).await;
        for message in batch {
            sent.insert(message.payload.clone());
            send(&mut writer, message).await;
        }
        if let Some((when, id, action)) = schedule.get(done) {
            if at >= *when {
                assert!(execute(id, action.clone()).success, "{id} refused");
                done += 1;
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let status = route_status(&service);
    assert!(status.error.is_none(), "{:?}", status.error);
    let connects = connects.lock().unwrap().clone();
    assert_eq!(connects.len(), 1, "unexpected reconnects: {connects:?}");
    assert_eq!(
        connects[0].get("fourCcList"),
        Some(&Value::StrictArray(vec![
            Value::String("hvc1".into()),
            Value::String("Opus".into())
        ])),
        "{connects:?}"
    );
    assert_eq!(
        connects[0].get("capsEx").and_then(Value::as_number),
        Some(2.0),
        "capsEx Multitrack announced"
    );
    let messages = received.lock().unwrap().clone();
    let mut events = Vec::new();
    for message in &messages {
        assert!(
            sent.contains(&message.payload),
            "altered payload {message:?}"
        );
        if let Some((key, event)) = track_event(message) {
            events.push((key, u64::from(message.timestamp), event));
        }
    }
    let keys = [
        (rtmp::VIDEO, 0),
        (rtmp::VIDEO, 1),
        (rtmp::AUDIO, 0),
        (rtmp::AUDIO, 1),
    ];
    let configs: Vec<usize> = keys
        .iter()
        .map(|key| {
            events
                .iter()
                .filter(|(k, _, e)| k == key && *e == TrackEvent::Config)
                .count()
        })
        .collect();
    assert!(
        configs.iter().all(|count| *count == expected.0),
        "configs per track {configs:?}: every re-anchor must send all four"
    );
    for key in keys {
        let mut last = None;
        let mut after_config = false;
        let mut coded = 0;
        for (_, dts, event) in events.iter().filter(|(k, _, _)| *k == key) {
            match event {
                TrackEvent::Config => after_config = key.0 == rtmp::VIDEO,
                TrackEvent::Coded { keyframe, .. } => {
                    assert!(
                        !after_config || *keyframe,
                        "{key:?} restarted on a non-keyframe at {dts}"
                    );
                    after_config = false;
                    assert!(
                        last.is_none_or(|last| *dts > last),
                        "{key:?} output DTS {dts} not after {last:?}"
                    );
                    last = Some(*dts);
                    coded += 1;
                }
            }
        }
        assert!(coded > 40, "{key:?}: too little output ({coded})");
    }
    let sources: Vec<u64> = events
        .iter()
        .filter_map(|(key, _, event)| match event {
            TrackEvent::Coded { source, .. } if *key == (rtmp::VIDEO, 0) => Some(*source),
            _ => None,
        })
        .collect();
    let jumps: Vec<i64> = sources
        .windows(2)
        .map(|pair| pair[1] as i64 - pair[0] as i64)
        .filter(|jump| jump.abs() > 300)
        .collect();
    assert_eq!(
        (
            jumps.iter().filter(|jump| **jump < 0).count(),
            jumps.iter().filter(|jump| **jump > 0).count()
        ),
        (expected.1, expected.2),
        "backward and forward source jumps {jumps:?}"
    );
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

/// A lower video track configured after keyframes of a higher one
/// were indexed does not make a seek to those keyframes fatal: the anchor
/// message's own tracks must be configured, not the new reference track.
#[tokio::test]
async fn late_lower_video_track_keeps_earlier_seek_points_usable() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let platform = tokio::spawn(async move {
        loop {
            let (mut reader, _writer, _) = accept_publish_recording_connect(&upstream).await;
            while reader.read_message().await.is_ok() {}
        }
    });
    let mut writer = publish(ingest).await;
    // Video track 1 (hvc1) first, alone, with keyframes every 500 ms.
    send(&mut writer, twitch_configs().remove(1)).await;
    let started = Instant::now();
    let mut delayed = false;
    for frame in 0..70u64 {
        let at = frame * 50;
        tokio::time::sleep_until(started + Duration::from_millis(at)).await;
        let keyframe = frame % 10 == 0;
        if frame == 30 {
            // Video track 0 (legacy AVC) joins: the lowest configured track.
            send(&mut writer, video_config()).await;
        }
        send(&mut writer, twitch_video(1, keyframe, at)).await;
        if frame >= 30 {
            send(&mut writer, twitch_video(0, keyframe, at)).await;
        }
        if frame == 50 && !delayed {
            // Target 500 ms: a keyframe of track 1 alone.
            let result = service.lock_controller().execute(Command {
                id: "seek".into(),
                route_ids: None,
                action: Action::SetDelay { delay_ms: 2000 },
            });
            assert!(result.success, "{result:?}");
            delayed = true;
        }
    }
    let status = route_status(&service);
    assert!(status.error.is_none(), "{status:?}");
    assert!(status.is_connected, "{status:?}");
    assert_eq!(status.effective_mode, "instant_delayed", "{status:?}");
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

/// A new AVC sequence header midstream is accepted. Output emits, in
/// source order, the configuration valid for every frame: a replay that
/// starts before the change re-sends the old one (not the latest received),
/// then the new one before the first frame encoded with it.
#[tokio::test]
async fn midstream_configuration_change_precedes_the_frames_that_use_it() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let received = Arc::new(Mutex::new(Vec::<Message>::new()));
    let log = received.clone();
    let platform = tokio::spawn(async move {
        let (mut reader, _writer) = accept_publish(&upstream, None).await;
        while let Ok(message) = reader.read_message().await {
            if message.type_id == rtmp::VIDEO {
                log.lock().unwrap().push(message);
            }
        }
    });
    let config = |tag: u8| media(rtmp::VIDEO, 0, vec![0x17, 0, 0, 0, 0, 1, 0x64, 0, tag]);
    let frame = |tag: u8, slot: u64| {
        let dts = frame_ms(slot);
        let mut payload = vec![
            if slot.is_multiple_of(GOP) { 0x17 } else { 0x27 },
            1,
            0,
            0,
            0,
        ];
        payload.push(tag);
        payload.extend_from_slice(&dts.to_be_bytes());
        (media(rtmp::VIDEO, dts as u32, payload), dts)
    };
    let mut writer = publish(ingest).await;
    send(&mut writer, config(0xa)).await;
    let schedule = [
        (2600, "replay", Action::SetDelay { delay_ms: 1500 }),
        (3600, "live", Action::GoLive),
    ];
    let mut done = 0;
    let started = Instant::now();
    let mut slot = 0u64;
    // The encoder switches configuration at the keyframe of t = 2 s.
    let change = 60;
    while started.elapsed() < Duration::from_millis(4500) {
        let tag = if slot < change { 0xa } else { 0xb };
        let (message, at) = frame(tag, slot);
        tokio::time::sleep_until(started + Duration::from_millis(at)).await;
        if slot == change {
            send(&mut writer, config(0xb)).await;
        }
        send(&mut writer, message).await;
        slot += 1;
        if let Some((when, id, action)) = schedule.get(done) {
            if at >= *when {
                assert!(
                    service
                        .lock_controller()
                        .execute(Command {
                            id: (*id).into(),
                            route_ids: None,
                            action: action.clone(),
                        })
                        .success,
                    "{id} refused"
                );
                done += 1;
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let status = route_status(&service);
    assert!(status.error.is_none(), "{:?}", status.error);
    let messages = received.lock().unwrap().clone();
    let mut current = None;
    let (mut frames, mut back_to_old) = (Vec::new(), false);
    for message in &messages {
        match message.payload[1] {
            0 => current = Some(message.payload[8]),
            1 => {
                let tag = message.payload[5];
                assert_eq!(
                    current,
                    Some(tag),
                    "frame at {} of configuration {tag:#x} sent under {current:?}",
                    message.timestamp
                );
                back_to_old |= tag == 0xa && frames.contains(&0xb);
                frames.push(tag);
            }
            _ => {}
        }
    }
    assert!(
        frames.contains(&0xb),
        "the new configuration never reached output"
    );
    assert!(
        back_to_old,
        "the replay did not start before the change: {frames:?}"
    );
    assert_eq!(frames.last(), Some(&0xb));
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

/// FLV tag of an Aggregate message: header (11), payload, PreviousTagSize.
fn flv_tag(message: &Message, timestamp: u32) -> Vec<u8> {
    let size = message.payload.len() as u32;
    let mut tag = vec![message.type_id];
    tag.extend_from_slice(&size.to_be_bytes()[1..]);
    tag.extend_from_slice(&timestamp.to_be_bytes()[1..]);
    tag.push((timestamp >> 24) as u8);
    tag.extend_from_slice(&[0, 0, 0]);
    tag.extend_from_slice(&message.payload);
    tag.extend_from_slice(&(11 + size).to_be_bytes());
    tag
}

/// Aggregate (type 22): its FLV sub-messages are relayed one by one on the
/// aggregate's clock (tag timestamps relative to the first tag); a
/// malformed aggregate stops the route with an explicit error.
#[tokio::test]
async fn aggregate_sub_messages_are_relayed_and_malformed_ones_refused() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let received = Arc::new(Mutex::new(Vec::<Message>::new()));
    let log = received.clone();
    let platform = tokio::spawn(async move {
        let (mut reader, _writer) = accept_publish(&upstream, None).await;
        while let Ok(message) = reader.read_message().await {
            if message.is_media() {
                log.lock().unwrap().push(message);
            }
        }
    });
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    send(&mut writer, audio_config()).await;
    let mut sent = Vec::new();
    let started = Instant::now();
    for index in 0..30u64 {
        // A keyframe, an inter frame and an audio packet per aggregate.
        let base = index * 100;
        let mut inter = keyframe(base as u32 + 33, 0);
        inter.payload = [&[0x27u8][..], &inter.payload[1..]].concat().into();
        let parts = [
            (keyframe(base as u32, 0), base),
            (inter, base + 33),
            (
                media(rtmp::AUDIO, 0, vec![0xaf, 1, index as u8, 7]),
                base + 50,
            ),
        ];
        let mut payload = Vec::new();
        for (message, at) in &parts {
            // Tag clock with an arbitrary origin: only differences count.
            payload.extend(flv_tag(message, 90_000 + *at as u32));
            sent.push((message.type_id, *at, message.payload.clone()));
        }
        tokio::time::sleep_until(started + Duration::from_millis(base)).await;
        send(
            &mut writer,
            Message {
                csid: 5,
                timestamp: base as u32,
                type_id: rtmp::AGGREGATE,
                stream_id: 1,
                payload: payload.into(),
            },
        )
        .await;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let messages = received.lock().unwrap().clone();
    let coded: Vec<&Message> = messages
        .iter()
        .filter(|message| message.payload.len() > 1 && message.payload[1] == 1)
        .collect();
    assert!(
        coded.len() > 60,
        "too few sub-messages relayed: {}",
        coded.len()
    );
    let origin_of = |message: &Message| {
        sent.iter()
            .find(|(kind, _, payload)| *kind == message.type_id && *payload == message.payload)
            .map(|(_, at, _)| *at as i64)
            .unwrap_or_else(|| panic!("altered sub-message {message:?}"))
    };
    let origin = origin_of(coded[0]);
    for message in &coded {
        assert_eq!(
            i64::from(message.timestamp) - i64::from(coded[0].timestamp),
            origin_of(message) - origin,
            "sub-message {message:?} lost its relative timing"
        );
    }
    assert!(route_status(&service).error.is_none());
    // Truncated: the tag announces more bytes than the aggregate holds.
    let mut malformed = flv_tag(&keyframe(3000, 0), 3000);
    malformed.truncate(malformed.len() - 6);
    send(
        &mut writer,
        Message {
            csid: 5,
            timestamp: 3000,
            type_id: rtmp::AGGREGATE,
            stream_id: 1,
            payload: malformed.into(),
        },
    )
    .await;
    let deadline = Instant::now() + Duration::from_secs(5);
    let error = loop {
        let status = route_status(&service);
        if let Some(error) = status.error.filter(|_| !status.is_connected) {
            break error;
        }
        assert!(Instant::now() < deadline, "malformed aggregate not refused");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(error.contains("Malformed RTMP aggregate"), "{error}");
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

/// One AVC frame (key or inter) tagged with its source time for the fake
/// platform, on the session of `obs`.
async fn gop_frame(obs: &mut Obs, keyframe: bool) {
    let mut frame = tagged_keyframe(obs.session, obs.source);
    if !keyframe {
        let mut payload = frame.payload.to_vec();
        payload[0] = 0x27;
        frame.payload = payload.into();
    }
    send(&mut obs.writer, frame).await;
    obs.source += FRAME_MS;
    tokio::time::sleep(Duration::from_millis(2)).await;
}
/// `intervals` GOPs of `gop_ms`, one frame every `FRAME_MS`.
async fn feed_gops(obs: &mut Obs, gop_ms: u32, intervals: u32) {
    for _ in 0..intervals {
        for index in 0..gop_ms / FRAME_MS {
            gop_frame(obs, index == 0).await;
        }
    }
    // Close the last interval with its keyframe.
    gop_frame(obs, true).await;
}
async fn wait_status(
    service: &Service,
    what: &str,
    done: impl Fn(&RouteStatus) -> bool,
) -> RouteStatus {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = route_status(service);
        if done(&status) {
            return status;
        }
        assert!(Instant::now() < deadline, "{what}; last status {status:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// C-3/K5: a 5 s GOP sent by OBS is diagnosed live on the route, then the
/// warning disappears once the encoder is back to 2 s, and never outlives
/// the session.
#[tokio::test]
async fn live_keyframe_interval_warning_follows_the_encoder_gop() {
    let harness = Harness::new().await;
    let mut obs = harness.publish(1).await;
    feed_gops(&mut obs, 5000, 3).await;
    let status = wait_status(&harness.service, "no keyframe_interval warning", |r| {
        r.warnings.iter().any(|w| w.code == "keyframe_interval")
    })
    .await;
    let gop = status
        .warnings
        .iter()
        .find(|w| w.code == "keyframe_interval")
        .unwrap();
    assert_eq!(gop.params["interval_ms"], 5000);
    // The diagnostic never changes the delay state.
    assert_eq!(status.effective_mode, "live");
    feed_gops(&mut obs, 2000, 3).await;
    wait_status(&harness.service, "warning did not clear at 2 s GOP", |r| {
        r.is_connected && r.warnings.is_empty()
    })
    .await;
    feed_gops(&mut obs, 5000, 1).await;
    wait_status(&harness.service, "warning not raised again", |r| {
        !r.warnings.is_empty()
    })
    .await;
    harness.end(obs).await;
    assert!(route_status(&harness.service).warnings.is_empty());
    harness.shutdown().await;
}

/// Waits until `id` is disconnected with an error, which is returned.
async fn route_fault(service: &Service, id: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = status_of(service, id);
        if let Some(error) = status.error.filter(|_| !status.is_connected) {
            return error;
        }
        assert!(Instant::now() < deadline, "route {id} was not stopped");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A publisher opening 40 E-RTMP video tracks stops its own route with
/// an explicit error; another route keeps streaming untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn too_many_tracks_stop_only_their_route() {
    let dir = tempfile::tempdir().unwrap();
    let disk = DiskHistory::new(dir.path().join("sec9.ring"), 64 * 1024 * 1024, 0).unwrap();
    let (service, ingest, server, platform, latest) = history_harness(
        dir.path(),
        &["custom", "kick"],
        engine::History::new(disk).unwrap(),
    )
    .await;
    let mut kick = publish_app(ingest, "kick").await;
    send(&mut kick, video_config()).await;
    let mut obs = Obs {
        writer: kick,
        session: 2,
        source: 0,
        latest,
    };
    obs.feed_for(Duration::from_millis(500)).await;
    let mut hostile = publish_app(ingest, "custom").await;
    for track in 0..40u8 {
        let config = media(
            rtmp::VIDEO,
            0,
            vec![0x96, 0x00, b'h', b'v', b'c', b'1', track, 0xc1, track],
        );
        if timeout(Duration::from_secs(5), hostile.write_message(&config))
            .await
            .map_or(true, |written| written.is_err())
        {
            break;
        }
    }
    let error = route_fault(&service, "custom").await;
    assert!(error.contains("Too many media tracks"), "{error}");
    let before = platform.session(2).len();
    obs.feed_for(Duration::from_millis(800)).await;
    let kick = status_of(&service, "kick");
    assert!(kick.is_connected && kick.error.is_none(), "{kick:?}");
    assert!(
        platform.session(2).len() >= before + 5,
        "route kick stopped delivering"
    );
    service.shutdown.cancel();
    drop((obs, hostile));
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.task.abort();
}

/// Giant distinct configurations, including ones carried in
/// Aggregates, stop the route once the retained context budget is spent.
#[tokio::test]
async fn giant_configurations_exhaust_the_context_budget_explicitly() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let platform = tokio::spawn(async move {
        let (mut reader, _writer) = accept_publish(&upstream, None).await;
        while reader.read_message().await.is_ok() {}
    });
    let mut writer = publish(ingest).await;
    for version in 0..12u8 {
        let mut payload = vec![0x17, 0, 0, 0, 0, 1, version];
        payload.resize(1024 * 1024 - 64, version);
        let config = media(rtmp::VIDEO, 0, payload);
        let message = if version % 2 == 0 {
            config
        } else {
            Message {
                csid: 5,
                timestamp: 0,
                type_id: rtmp::AGGREGATE,
                stream_id: 1,
                payload: flv_tag(&config, 0).into(),
            }
        };
        if timeout(Duration::from_secs(5), writer.write_message(&message))
            .await
            .map_or(true, |written| written.is_err())
        {
            break;
        }
    }
    let error = route_fault(&service, "custom").await;
    assert!(error.contains("Codec context budget exceeded"), "{error}");
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

/// One media message received by the K6 fake platform.
#[derive(Debug, Clone)]
struct Received {
    at: Instant,
    type_id: u8,
    dts: u64,
    /// `None` for a decoder configuration.
    coded: Option<K6Frame>,
}
#[derive(Debug, Clone, Copy)]
struct K6Frame {
    source: u64,
    cts: u64,
    keyframe: bool,
}

/// K6 (a)+(b)+(d): on an AVC B-frame + AAC stream delayed by 3 s (scaled
/// from 30 s), `dump 1` never sends the cut interval and resumes on the
/// next keyframe at least 1 s ahead, leaving ~2 s of delay that stays
/// selected (instant mode); `panic` then sends no delayed packet at all:
/// the output freezes until the live keyframe, which follows the
/// configurations of every track. DTS stay strictly increasing per track
/// and video PTS unique across both re-anchors.
#[tokio::test]
async fn dump_never_sends_the_cut_and_panic_never_sends_delayed_packets() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let received = Arc::new(Mutex::new(Vec::<Received>::new()));
    let log = received.clone();
    let platform = tokio::spawn(async move {
        let (mut reader, _writer) = accept_publish(&upstream, None).await;
        while let Ok(message) = reader.read_message().await {
            let p = &message.payload;
            let coded = match message.type_id {
                rtmp::VIDEO if p.len() > 1 && p[1] == 0 => None,
                rtmp::VIDEO => match Codec::Avc.parse(p) {
                    Some((cts, tag)) => Some(K6Frame {
                        source: u64::from_be_bytes(p[tag..tag + 8].try_into().unwrap()),
                        cts,
                        keyframe: p[0] >> 4 == 1,
                    }),
                    None => continue,
                },
                rtmp::AUDIO if p.len() > 1 && p[1] == 0 => None,
                rtmp::AUDIO if p.len() > 9 => Some(K6Frame {
                    source: u64::from_be_bytes(p[2..10].try_into().unwrap()),
                    cts: 0,
                    keyframe: false,
                }),
                _ => continue,
            };
            log.lock().unwrap().push(Received {
                at: Instant::now(),
                type_id: message.type_id,
                dts: u64::from(message.timestamp),
                coded,
            });
        }
    });
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    send(&mut writer, audio_config()).await;
    let order = gop_decode_order();
    let execute = |id: &str, action: Action| {
        service.lock_controller().execute(Command {
            id: id.into(),
            route_ids: None,
            action,
        })
    };
    const AUDIO_LAG: u64 = 40;
    let schedule = [
        (300, "delay", Some(Action::SetDelay { delay_ms: 3000 })),
        (5000, "dump", Some(Action::Dump { seconds: 1 })),
        (5500, "probe-dump", None),
        // Next keyframe at 7000: a 400 ms freeze.
        (6600, "panic", Some(Action::Panic)),
        (7700, "probe-live", None),
    ];
    let mut issued = std::collections::HashMap::new();
    let mut probes = std::collections::HashMap::new();
    let (mut slot, mut audio, mut done) = (0u64, 0u64, 0usize);
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(7800) {
        let (video_message, video_at) = bframe_video(Codec::Avc, slot, &order);
        let (audio_message, audio_ts) = tagged_audio(audio);
        let audio_at = audio_ts + AUDIO_LAG;
        let (message, at) = if video_at <= audio_at {
            slot += 1;
            (video_message, video_at)
        } else {
            audio += 1;
            (audio_message, audio_at)
        };
        tokio::time::sleep_until(started + Duration::from_millis(at)).await;
        send(&mut writer, message).await;
        if let Some((when, id, action)) = schedule.get(done) {
            if at >= *when {
                match action {
                    Some(action) => {
                        let result = execute(id, action.clone());
                        assert!(result.success, "{id} refused: {:?}", result.results);
                        issued.insert(*id, (Instant::now(), at));
                    }
                    None => {
                        probes.insert(*id, route_status(&service));
                    }
                }
                done += 1;
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let log = received.lock().unwrap().clone();
    let coded: Vec<(usize, &Received, K6Frame)> = log
        .iter()
        .enumerate()
        .filter_map(|(i, r)| r.coded.map(|frame| (i, r, frame)))
        .collect();
    let video: Vec<&(usize, &Received, K6Frame)> = coded
        .iter()
        .filter(|(_, r, _)| r.type_id == rtmp::VIDEO)
        .collect();
    // The 3 s delay starts with a replay (backward jump).
    let replay = video
        .windows(2)
        .position(|pair| pair[1].2.source + 300 < pair[0].2.source)
        .expect("no delay replay")
        + 1;
    // (a) The dump is the first forward jump after it.
    let jump = (replay..video.len() - 1)
        .find(|&i| video[i + 1].2.source > video[i].2.source + 300)
        .expect("no dump jump");
    let (before, resumed) = (video[jump], video[jump + 1]);
    assert!(
        resumed.2.keyframe,
        "dump resumed on a non-keyframe {resumed:?}"
    );
    let last_sent = coded
        .iter()
        .filter(|(i, _, _)| *i < resumed.0 && *i >= video[replay].0)
        .map(|(_, _, f)| f.source)
        .max()
        .unwrap();
    assert!(
        resumed.2.source >= before.2.source + 1000,
        "cut shorter than 1 s: {} -> {}",
        before.2.source,
        resumed.2.source
    );
    for (_, r, frame) in coded.iter().filter(|(i, _, _)| *i >= video[replay].0) {
        assert!(
            !(frame.source > last_sent && frame.source < resumed.2.source),
            "cut content sent after the dump: {r:?} in ({last_sent}, {})",
            resumed.2.source
        );
    }
    let after_dump = &probes["probe-dump"];
    assert_eq!(
        after_dump.effective_mode, "instant_delayed",
        "{after_dump:?}"
    );
    assert!(
        (1500..=2200).contains(&after_dump.effective_delay_ms),
        "delay after dump {after_dump:?}"
    );
    assert!(
        after_dump
            .desired_delay_ms
            .abs_diff(after_dump.effective_delay_ms)
            < 200,
        "instant mode keeps the reduced delay selected: {after_dump:?}"
    );
    // (b) Panic: nothing delayed is sent once the command is processed.
    let (panic_at, panic_latest) = issued["panic"];
    let grace = panic_at + Duration::from_millis(100);
    for (_, r, frame) in &coded {
        assert!(
            r.at <= grace || frame.source >= panic_latest,
            "delayed packet sent after panic: {r:?} (live edge {panic_latest})"
        );
    }
    let live = coded
        .iter()
        .find(|(_, r, f)| r.type_id == rtmp::VIDEO && f.source >= panic_latest)
        .expect("no live output after panic");
    assert!(live.2.keyframe, "live return on a non-keyframe {live:?}");
    let last_delayed = coded
        .iter()
        .filter(|(i, _, f)| *i < live.0 && f.source < panic_latest)
        .map(|(i, _, _)| *i)
        .max()
        .unwrap();
    for type_id in [rtmp::VIDEO, rtmp::AUDIO] {
        assert!(
            log[last_delayed..live.0]
                .iter()
                .any(|r| r.type_id == type_id && r.coded.is_none()),
            "configuration of type {type_id} not re-sent before the live keyframe"
        );
    }
    assert_eq!(probes["probe-live"].effective_mode, "live");
    assert!(route_status(&service).error.is_none());
    // (d) across both re-anchors.
    for type_id in [rtmp::VIDEO, rtmp::AUDIO] {
        let dts: Vec<u64> = coded
            .iter()
            .filter(|(_, r, _)| r.type_id == type_id)
            .map(|(_, r, _)| r.dts)
            .collect();
        assert!(
            dts.windows(2).all(|pair| pair[1] > pair[0]),
            "type {type_id} output DTS not strictly increasing: {dts:?}"
        );
    }
    let mut pts: Vec<u64> = video.iter().map(|(_, r, f)| r.dts + f.cts).collect();
    pts.sort_unstable();
    assert!(
        pts.windows(2).all(|pair| pair[0] != pair[1]),
        "repeated PTS"
    );
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

/// K6 (c): a panic whose live keyframe never comes stops the route with an
/// explicit error after the bounded freeze (2 x the 100 ms keyframe
/// interval, floored at 2 s) and sends nothing delayed meanwhile.
#[tokio::test]
async fn panic_without_a_live_keyframe_fails_within_the_freeze_bound() {
    let harness = Harness::new().await;
    let mut obs = harness.protected_session(1500).await;
    // The live edge must be newer than the last keyframe: a keyframe at
    // the live edge itself is a valid live return.
    for _ in 0..3 {
        gop_frame(&mut obs, false).await;
        tokio::time::sleep(Duration::from_millis(98)).await;
    }
    let panic_at = Instant::now();
    assert!(harness.execute("panic", Action::Panic).success);
    let feeder = tokio::spawn(async move {
        loop {
            gop_frame(&mut obs, false).await;
            tokio::time::sleep(Duration::from_millis(98)).await;
        }
    });
    let error = route_fault(&harness.service, "custom").await;
    let elapsed = panic_at.elapsed();
    feeder.abort();
    assert!(error.contains("Panic: no live keyframe"), "{error}");
    assert!(
        elapsed >= Duration::from_millis(1900) && elapsed < Duration::from_secs(6),
        "freeze not bounded as documented: {elapsed:?}"
    );
    let grace = panic_at + Duration::from_millis(100);
    let late: Vec<_> = harness
        .platform
        .session(1)
        .into_iter()
        .filter(|frame| frame.at > grace)
        .collect();
    assert!(
        late.is_empty(),
        "delayed frames sent while frozen: {late:?}"
    );
    harness.shutdown().await;
}

/// A panic in a publisher task still runs its cleanup: the route is
/// disconnected with a visible error, the stream is no longer active and the
/// same publisher can connect again.
#[tokio::test]
async fn a_panicking_publisher_is_disconnected_with_a_visible_error() {
    // Hidden seam: panics only on this test's marked payload.
    engine::set_media_hook(|_, message| {
        if message.payload.ends_with(b"PANIC-MARKER") {
            panic!("injected publisher panic");
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let mut writer = publish(ingest).await;
    wait_connected(&service, true).await;
    send(&mut writer, video_config()).await;
    let mut poisoned = keyframe(0, 0);
    let mut payload = poisoned.payload.to_vec();
    payload.extend_from_slice(b"PANIC-MARKER");
    poisoned.payload = payload.into();
    send(&mut writer, poisoned).await;
    let status = wait_connected(&service, false).await;
    assert!(
        status.error.as_deref().is_some_and(|e| e.contains("panic")),
        "{status:?}"
    );
    assert!(!service.stream_active());
    let diagnostics: Vec<String> = service
        .diagnostics
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| entry.level == "error")
        .map(|entry| entry.message.clone())
        .collect();
    assert!(
        diagnostics
            .iter()
            .any(|m| m.contains("custom") && m.contains("panic")),
        "{diagnostics:?}"
    );
    // The route (and its publish name) is free again.
    let _again = publish(ingest).await;
    wait_connected(&service, true).await;
    service.shutdown.cancel();
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
}

/// After a re-anchor, every forwarded track gets its configuration
/// before its first coded packet, including an audio track configured after
/// the anchor keyframe (late audio configuration).
#[tokio::test]
async fn reanchor_sends_every_track_configuration_before_its_media() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let received = Arc::new(Mutex::new(Vec::<Message>::new()));
    let log = received.clone();
    let platform = tokio::spawn(async move {
        loop {
            let (mut reader, _writer, _) = accept_publish_recording_connect(&upstream).await;
            while let Ok(message) = reader.read_message().await {
                if message.is_media() {
                    log.lock().unwrap().push(message);
                }
            }
        }
    });
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    let (mut slot, mut audio, mut audio_configured, mut seeked) = (0u64, 0u64, false, false);
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(3200) {
        let video_at = frame_ms(slot);
        let audio_at = 700 + audio * 21;
        let (message, at) = if !audio_configured && video_at >= 700 {
            audio_configured = true;
            (audio_config(), 700)
        } else if !audio_configured || video_at <= audio_at {
            slot += 1;
            (
                twitch_video(0, (slot - 1).is_multiple_of(GOP), video_at),
                video_at,
            )
        } else {
            audio += 1;
            (twitch_audio(0, audio_at), audio_at)
        };
        tokio::time::sleep_until(started + Duration::from_millis(at)).await;
        send(&mut writer, message).await;
        if !seeked && at >= 1600 {
            // Target source 400: the anchor keyframe (0) precedes the audio
            // configuration (700).
            let result = service.lock_controller().execute(Command {
                id: "rr9-seek".into(),
                route_ids: None,
                action: Action::SetDelay { delay_ms: 1200 },
            });
            assert!(result.success, "{result:?}");
            seeked = true;
        }
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let status = route_status(&service);
    assert!(status.error.is_none(), "{:?}", status.error);
    let events: Vec<_> = received
        .lock()
        .unwrap()
        .iter()
        .filter_map(track_event)
        .collect();
    // A video configuration opens each segment (start, then every re-anchor).
    let mut segments = 0;
    let mut configured = std::collections::HashSet::new();
    let mut coded_audio_after_reanchor = 0;
    for (key, event) in &events {
        match event {
            TrackEvent::Config if *key == (rtmp::VIDEO, 0) => {
                segments += 1;
                configured.clear();
                configured.insert(*key);
            }
            TrackEvent::Config => {
                configured.insert(*key);
            }
            TrackEvent::Coded { .. } => {
                assert!(
                    configured.contains(key),
                    "{key:?} coded before its configuration in segment {segments}"
                );
                if segments > 1 && key.0 == rtmp::AUDIO {
                    coded_audio_after_reanchor += 1;
                }
            }
        }
    }
    assert!(segments >= 2, "no re-anchor observed ({segments} segments)");
    assert!(
        coded_audio_after_reanchor > 0,
        "no audio forwarded after the re-anchor"
    );
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}

/// A publisher refused before admission (unknown application, disabled
/// route) is logged once per address, reason and window, without the path it
/// sent; the next window counts the attempts left out.
#[tokio::test]
async fn publisher_failures_before_admission_are_logged_and_grouped() {
    const SENT: &str = "unknown-app-sf1-private-path";
    let lan = LanIngest::new().await;
    let refused = try_publish(lan.connect_loopback().await, SENT).await;
    assert_eq!(
        refused.err().as_deref(),
        Some("NetConnection.Connect.Rejected")
    );
    let failures = |lan: &LanIngest| -> Vec<String> {
        lan.diagnostics()
            .into_iter()
            .filter(|message| message.contains("not admitted"))
            .collect()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while failures(&lan).is_empty() {
        assert!(Instant::now() < deadline, "{:?}", lan.diagnostics());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let logged = failures(&lan);
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(
        logged[0].contains("127.0.0.1") && logged[0].contains("Unknown local application"),
        "{logged:?}"
    );
    for _ in 0..9 {
        let _ = try_publish(lan.connect_loopback().await, SENT).await;
    }
    // "kick" exists but is disabled: its own reason, named.
    let _ = try_publish(lan.connect_loopback().await, "kick").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let logged = failures(&lan);
    assert_eq!(logged.len(), 2, "{logged:?}");
    assert!(
        logged[1].contains("Local route is disabled: Kick"),
        "{logged:?}"
    );
    for message in lan.diagnostics() {
        assert!(!message.contains(SENT), "sent path logged: {message}");
    }
    lan.service.note_publisher_failure(
        std::net::Ipv4Addr::LOCALHOST.into(),
        "Unknown local application",
        std::time::Instant::now() + open_delay_service::LAN_REFUSAL_WINDOW,
    );
    let logged = failures(&lan);
    assert_eq!(logged.len(), 3, "{logged:?}");
    assert!(logged[2].contains("9 more"), "{logged:?}");
    lan.shutdown().await;
}

/// A full loopback publisher pool is logged, once per window.
#[tokio::test]
async fn exhausted_publisher_pool_is_logged_once_per_window() {
    let lan = LanIngest::new().await;
    let mut silent = Vec::new();
    for _ in 0..40 {
        silent.push(lan.connect_loopback().await);
    }
    let full = |lan: &LanIngest| -> Vec<String> {
        lan.diagnostics()
            .into_iter()
            .filter(|message| message.contains("too many simultaneous connections (loopback)"))
            .collect()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while full(&lan).is_empty() {
        assert!(Instant::now() < deadline, "{:?}", lan.diagnostics());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(full(&lan).len(), 1, "{:?}", lan.diagnostics());
    drop(silent);
    lan.shutdown().await;
}

// ---------------------------------------------------------------------------
// The stream key never leaves through an upstream error.
// ---------------------------------------------------------------------------

/// The publish name is the destination key. Whatever the platform answers
/// (even an echo of the key) or however the transport dies, it must reach
/// neither the status, the diagnostics, the SSE stream nor the journal.
#[tokio::test]
async fn stream_key_never_leaks_through_upstream_errors() {
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    const KEY: &str = "live_SENTINEL_9f3a7c51d2e84b60";
    for rejected in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service = service(dir.path(), upstream.local_addr().unwrap());
        let (ingest, server) = start_ingest(&service).await;
        let events = Arc::new(Mutex::new(String::new()));
        let mut feed = service.events.subscribe();
        let collected = events.clone();
        let collector = tokio::spawn(async move {
            while let Ok(event) = feed.recv().await {
                collected.lock().unwrap().push_str(&event);
            }
        });
        let platform = tokio::spawn(async move {
            let (mut reader, mut writer) = accept_publish(&upstream, None).await;
            loop {
                if is_coded_video(&reader.read_message().await.unwrap()) {
                    break;
                }
            }
            if rejected {
                send(
                    &mut writer,
                    rtmp::on_status(
                        1,
                        "NetStream.Publish.BadName",
                        &format!("Stream {KEY} is already published"),
                    )
                    .unwrap(),
                )
                .await;
                while reader.read_message().await.is_ok() {}
            } else {
                let socket = reader.into_inner().reunite(writer.into_inner()).unwrap();
                socket.set_zero_linger().unwrap();
                drop(socket);
            }
            // Keep the listener alive for the reconnect attempts.
            tokio::time::sleep(Duration::from_secs(30)).await;
            drop(upstream);
        });
        let mut writer = publish_named(ingest, "custom", KEY).await;
        send(&mut writer, video_config()).await;
        let started = Instant::now();
        let mut source = 0u32;
        loop {
            assert!(started.elapsed() < Duration::from_secs(8), "no error");
            send(&mut writer, keyframe(source, 0)).await;
            source += 100;
            tokio::time::sleep(Duration::from_millis(100)).await;
            if route_status(&service).error.is_some()
                || (!rejected && started.elapsed() > Duration::from_secs(2))
            {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let app = open_delay_service::api::router(service.clone());
        let get = |path: &'static str| {
            Request::builder()
                .uri(path)
                .header("Host", "127.0.0.1:49155")
                .header("X-OpenDelay-Token", "test-token")
                .body(Body::empty())
                .unwrap()
        };
        let mut outputs = vec![];
        for path in ["/api/v1/status", "/api/v1/diagnostics"] {
            let response = app.clone().oneshot(get(path)).await.unwrap();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            outputs.push((
                path.to_string(),
                String::from_utf8_lossy(&bytes).into_owned(),
            ));
        }
        let sse = app.clone().oneshot(get("/api/v1/events")).await.unwrap();
        let mut body = sse.into_body();
        let frame = timeout(Duration::from_secs(5), body.frame())
            .await
            .expect("SSE frame timed out")
            .unwrap()
            .unwrap();
        outputs.push((
            "/api/v1/events".into(),
            String::from_utf8_lossy(&frame.into_data().unwrap()).into_owned(),
        ));
        outputs.push(("broadcast events".into(), events.lock().unwrap().clone()));
        let journal = service
            .diagnostics
            .lock()
            .unwrap()
            .iter()
            .map(|entry| entry.message.clone())
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        assert!(!journal.is_empty());
        outputs.push(("journal".into(), journal));
        outputs.push((
            "route status".into(),
            format!("{:?}", route_status(&service)),
        ));
        for (name, text) in &outputs {
            assert!(
                !text.contains(KEY) && !text.contains("SENTINEL"),
                "rejected={rejected}: {name} exposes the stream key: {text}"
            );
        }
        service.shutdown.cancel();
        drop(writer);
        timeout(Duration::from_secs(15), server)
            .await
            .unwrap()
            .unwrap();
        platform.abort();
        collector.abort();
    }
}

// ---------------------------------------------------------------------------
// A voluntary stop closes the publication cleanly.
// ---------------------------------------------------------------------------

/// Commands the fake platform saw: `(name, first string argument, stream id
/// argument)`, until the connection ends.
async fn record_commands(
    listener: &TcpListener,
    reject_after_media: bool,
) -> Vec<(String, Option<String>, Option<f64>)> {
    let (mut socket, _) = listener.accept().await.unwrap();
    rtmp::server_handshake(&mut socket).await.unwrap();
    let (read, write_half) = socket.into_split();
    let mut reader = ChunkReader::new(read);
    let mut writer = ChunkWriter::new(write_half);
    let mut seen = vec![];
    let mut published = false;
    loop {
        let message = match timeout(Duration::from_secs(10), reader.read_message()).await {
            Ok(Ok(message)) => message,
            _ => return seen,
        };
        if published && reject_after_media && is_coded_video(&message) {
            send(
                &mut writer,
                rtmp::on_status(1, "NetStream.Publish.BadName", "refused").unwrap(),
            )
            .await;
        }
        if !matches!(message.type_id, rtmp::COMMAND_AMF0 | rtmp::COMMAND_AMF3) {
            continue;
        }
        let Ok(command) = amf0::command(&message) else {
            continue;
        };
        seen.push((
            command.name.clone(),
            command
                .arguments
                .get(1)
                .and_then(Value::as_str)
                .map(str::to_owned),
            command.arguments.get(1).and_then(Value::as_number),
        ));
        match command.name.as_str() {
            "connect" => {
                send(
                    &mut writer,
                    rtmp::connect_result(command.transaction_id).unwrap(),
                )
                .await
            }
            "createStream" => {
                send(
                    &mut writer,
                    rtmp::create_stream_result(command.transaction_id, 1).unwrap(),
                )
                .await
            }
            "publish" => {
                published = true;
                send(
                    &mut writer,
                    rtmp::on_status(message.stream_id, "NetStream.Publish.Start", "Ready").unwrap(),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn run_until_streaming(service: &Service, ingest: SocketAddr, wait: Duration) -> Writer {
    let mut writer = publish_named(ingest, "custom", "p2-key").await;
    send(&mut writer, video_config()).await;
    let started = Instant::now();
    let mut source = 0u32;
    while started.elapsed() < wait {
        send(&mut writer, keyframe(source, 0)).await;
        source += 100;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(route_status(service).is_connected);
    writer
}

#[tokio::test]
async fn voluntary_stop_sends_fcunpublish_then_deletestream() {
    for quit in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service = service(dir.path(), upstream.local_addr().unwrap());
        let (ingest, server) = start_ingest(&service).await;
        let platform = tokio::spawn(async move { record_commands(&upstream, false).await });
        let writer = run_until_streaming(&service, ingest, Duration::from_millis(800)).await;
        if quit {
            service.shutdown.cancel();
        } else {
            drop(writer);
        }
        let seen = timeout(Duration::from_secs(5), platform)
            .await
            .unwrap()
            .unwrap();
        let names: Vec<&str> = seen.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(
            names,
            [
                "connect",
                "releaseStream",
                "FCPublish",
                "createStream",
                "publish",
                "FCUnpublish",
                "deleteStream"
            ],
            "quit={quit}"
        );
        assert_eq!(seen[5].1.as_deref(), Some("p2-key"));
        assert_eq!(seen[6].2, Some(1.0));
        service.shutdown.cancel();
        timeout(Duration::from_secs(15), server)
            .await
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn platform_rejection_does_not_send_a_goodbye() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let platform = tokio::spawn(async move { record_commands(&upstream, true).await });
    let mut writer = publish_named(ingest, "custom", "p2-key").await;
    send(&mut writer, video_config()).await;
    let started = Instant::now();
    let mut source = 0u32;
    while route_status(&service).error.is_none() {
        assert!(started.elapsed() < Duration::from_secs(8), "no error");
        send(&mut writer, keyframe(source, 0)).await;
        source += 100;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    service.shutdown.cancel();
    drop(writer);
    let seen = timeout(Duration::from_secs(15), platform)
        .await
        .unwrap()
        .unwrap();
    assert!(
        seen.iter()
            .all(|c| c.0 != "FCUnpublish" && c.0 != "deleteStream"),
        "{seen:?}"
    );
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
}

// ---------------------------------------------------------------------------
// Engine diagnostics ahead of a failure.
// ---------------------------------------------------------------------------

fn route_warning_codes(service: &Service) -> Vec<String> {
    route_status(service)
        .warnings
        .iter()
        .map(|warning| warning.code.clone())
        .collect()
}

/// A slow history disk is reported once its write queue passes ~75 %, while
/// the route still runs; the route is not stopped by the warning.
#[tokio::test]
async fn slow_history_disk_warns_before_the_write_queue_is_full() {
    let dir = tempfile::tempdir().unwrap();
    let disk = DiskHistory::new(dir.path().join("p5.ring"), 64 * 1024 * 1024, 0).unwrap();
    let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stuck = released.clone();
    let hook: engine::WriteHook = Box::new(move |_| {
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while !stuck.load(Ordering::SeqCst) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    // 100 KiB queue, 4 KiB packets: the warning shows between 75 and 100 KiB.
    let history = engine::History::with_writer(disk, 100 * 1024, Some(hook)).unwrap();
    let (service, ingest, server, platform, _) =
        history_harness(dir.path(), &["custom"], history).await;
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    let mut source = 0;
    // Well below 75 % first: no warning.
    for _ in 0..10 {
        send(&mut writer, keyframe(source, 4 * 1024)).await;
        source += FRAME_MS;
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        !route_warning_codes(&service).contains(&"history_disk_slow".into()),
        "{:?}",
        route_warning_codes(&service)
    );
    for _ in 0..12 {
        send(&mut writer, keyframe(source, 4 * 1024)).await;
        source += FRAME_MS;
    }
    let started = Instant::now();
    while !route_warning_codes(&service).contains(&"history_disk_slow".into()) {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "no slow disk warning: {:?}",
            route_status(&service)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        route_status(&service).is_connected,
        "the warning must not stop the route"
    );
    released.store(true, Ordering::SeqCst);
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.task.abort();
}

/// A delay above 120 s warns that OBS reconnecting may outlast the platform.
#[tokio::test]
async fn delay_above_two_minutes_warns_about_obs_reconnection() {
    let dir = tempfile::tempdir().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = service(dir.path(), upstream.local_addr().unwrap());
    let (ingest, server) = start_ingest(&service).await;
    let platform = tokio::spawn(async move {
        let (mut reader, _writer) = accept_publish(&upstream, None).await;
        while reader.read_message().await.is_ok() {}
    });
    let mut writer = publish(ingest).await;
    send(&mut writer, video_config()).await;
    let mut source = 0u32;
    let mut feed = |count: u32| {
        let frames: Vec<Message> = (0..count)
            .map(|_| {
                source += FRAME_MS;
                keyframe(source, 0)
            })
            .collect();
        frames
    };
    for frame in feed(5) {
        send(&mut writer, frame).await;
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!route_warning_codes(&service).contains(&"long_delay".into()));
    for (delay_ms, expected) in [(300_000, true), (120_000, false)] {
        let result = service.lock_controller().execute(Command {
            id: format!("p6-{delay_ms}"),
            route_ids: None,
            action: Action::SetDelay { delay_ms },
        });
        let _ = result;
        let started = Instant::now();
        loop {
            for frame in feed(1) {
                send(&mut writer, frame).await;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            if route_warning_codes(&service).contains(&"long_delay".into()) == expected {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(8),
                "delay {delay_ms}: {:?}",
                route_status(&service)
            );
        }
    }
    service.shutdown.cancel();
    drop(writer);
    timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap();
    platform.abort();
}
