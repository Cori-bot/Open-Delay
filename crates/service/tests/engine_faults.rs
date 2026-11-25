//! Engine fault injection with a local fake upstream: ports 0, temporary data,
//! never a real platform.
use open_delay_core::{Config, Controller, DiskHistory, RouteStatus};
use open_delay_rtmp::{
    self as rtmp,
    amf0::{self, Value},
    ChunkReader, ChunkWriter, Message,
};
use open_delay_service::{engine, Service};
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
    time::{timeout, Instant},
};
use tokio_util::sync::CancellationToken;

type Reader = ChunkReader<OwnedReadHalf>;
type Writer = ChunkWriter<OwnedWriteHalf>;

fn service(dir: &std::path::Path, upstream: SocketAddr) -> Service {
    let mut config = Config::initial();
    let route = config
        .routes
        .iter_mut()
        .find(|route| route.id == "custom")
        .unwrap();
    route.enabled = true;
    route.upstream_url = format!("rtmp://{upstream}/live");
    let (events, _) = broadcast::channel(64);
    let (wake, _) = watch::channel(0);
    Service {
        controller: Arc::new(Mutex::new(Controller::new(config).unwrap())),
        history: Arc::new(Mutex::new(
            DiskHistory::new(dir.join("faults.ring"), 64 * 1024 * 1024, 1024 * 1024).unwrap(),
        )),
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
    }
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
    service
        .controller
        .lock()
        .unwrap()
        .snapshot()
        .routes
        .into_iter()
        .find(|route| route.id == "custom")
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
            vec![Value::object([("app", Value::String("custom".into()))])],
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
                Value::String("local-test-key".into()),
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

/// R2: an upstream reset during the very first frame must not leave the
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

/// R3: a platform that is slow to confirm publication must not make the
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

/// R15: packets that are already due must be flushed in bursts, not one per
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

/// R19: a platform refusing the publication mid-stream is not a transport failure.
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
