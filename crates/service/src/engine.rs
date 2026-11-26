//! Independent RTMP ingest, upstream publication and disk-backed playback.
//! Raw connect/publish values and upstream errors are deliberately never logged.
use crate::{Error, Service};
use bytes::Bytes;
use open_delay_core::{
    Config, DiskHistory, HistoryError, HistoryReader, HistoryWriter, MediaProgress, PacketMeta,
    PendingWrite, Route, TimelineAction, TimelineActionKind,
};
use open_delay_rtmp::{
    self as rtmp,
    amf0::{self, Value},
    ChunkReader, ChunkWriter, Message,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadHalf, WriteHalf},
    net::{TcpListener, TcpStream},
    sync::{watch, Notify, Semaphore},
    task::JoinSet,
    time::{timeout, Instant},
};
use tokio_util::sync::CancellationToken;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const PUBLISHER_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CONTEXT_BYTES: usize = 1024 * 1024;
const MAX_PACKET_BYTES: usize = 8 * 1024 * 1024;
const ACK_WINDOW: u32 = 5_000_000;
/// R21: concurrent publisher connections per peer class (handshake included).
const LOOPBACK_PUBLISHERS: usize = 32;
const LAN_PUBLISHERS: usize = 8;
const RETRY_SECONDS: [u64; 6] = [1, 2, 4, 8, 15, 30];
const UPSTREAM_TRANSPORT_FAILED: &str = "Upstream transport failed";
const UPSTREAM_REJECTED: &str = "Upstream publication was rejected or stopped";

#[derive(Debug, Clone, Copy)]
struct Fault(&'static str);
impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Fault {}
type EngineResult<T> = std::result::Result<T, Fault>;

pub fn open_history(directory: &Path, config: &Config) -> Result<DiskHistory, Error> {
    let path = directory.join(format!("history-{}.ring", uuid::Uuid::new_v4()));
    Ok(DiskHistory::new(
        path,
        config.preferences.disk_bytes,
        config.preferences.cache_bytes,
    )?)
}

/// Payload bytes that may wait for the history disk, all routes together
/// (about 85 s of a 6 Mb/s stream). Beyond it the disk is not keeping up.
const WRITE_QUEUE_BYTES: usize = 64 * 1024 * 1024;
const HISTORY_QUEUE_FULL: &str =
    "History disk is too slow: the write queue is full; route stopped rather than dropping media";
const HISTORY_WRITE_FAILED: &str = "History disk write failed; restart the engine";
const HISTORY_ENTRY_LIMIT: &str =
    "History packet capacity reached; lower the buffer duration or the encoder packet rate";
const HISTORY_STORAGE_FAILED: &str = "History storage failed or capacity is insufficient";
const MEDIA_EXPIRED: &str = "Selected media expired; delay protection stopped";

/// Hidden test seam: runs on the history writer thread before each disk
/// write (e.g. to simulate a slow disk for one route).
#[doc(hidden)]
pub type WriteHook = Box<dyn Fn(&PacketMeta) + Send + Sync>;

/// Shared media history. The index lock only guards metadata: payloads are
/// written by one dedicated thread fed by a bounded queue (in ring order) and
/// read through a separate handle on the blocking pool, so a slow disk never
/// holds the lock or a runtime worker shared by every route.
pub struct History {
    queue: mpsc::Sender<PendingWrite>,
    queued_bytes: Arc<AtomicUsize>,
    queue_limit: usize,
    failed: Arc<AtomicBool>,
    reader: HistoryReader,
    index: Arc<Mutex<DiskHistory>>,
}
impl History {
    pub fn new(disk: DiskHistory) -> Result<Self, Error> {
        Self::with_writer(disk, WRITE_QUEUE_BYTES, None)
    }
    /// `queue_bytes` bounds the payload waiting for the disk.
    #[doc(hidden)]
    pub fn with_writer(
        disk: DiskHistory,
        queue_bytes: usize,
        hook: Option<WriteHook>,
    ) -> Result<Self, Error> {
        let writer = disk.writer()?;
        let reader = disk.reader()?;
        let index = Arc::new(Mutex::new(disk));
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let (queue, pending) = mpsc::channel();
        let worker = HistoryWorker {
            writer,
            hook,
            index: index.clone(),
            queued_bytes: queued_bytes.clone(),
            failed: failed.clone(),
        };
        std::thread::Builder::new()
            .name("open-delay-history-writer".into())
            .spawn(move || worker.run(pending))?;
        Ok(Self {
            queue,
            queued_bytes,
            queue_limit: queue_bytes,
            failed,
            reader,
            index,
        })
    }
    /// Metadata only: never hold it across disk I/O or an `.await`.
    fn index(&self) -> EngineResult<std::sync::MutexGuard<'_, DiskHistory>> {
        self.index.lock().map_err(|_| Fault("History unavailable"))
    }
    /// Index the packet and queue its write. Never waits for the disk: a
    /// failed disk or a full queue is an explicit error for this route.
    fn append(
        &self,
        id: &str,
        generation: u64,
        timestamp: u64,
        message: &Message,
        keyframe: bool,
        configuration: bool,
    ) -> EngineResult<()> {
        if self.failed.load(Ordering::SeqCst) {
            return Err(Fault(HISTORY_WRITE_FAILED));
        }
        let size = message.payload.len();
        // Reserve room first so a refused packet leaves no trace in the index.
        self.queued_bytes
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |queued| {
                queued
                    .checked_add(size)
                    .filter(|total| *total <= self.queue_limit)
            })
            .map_err(|_| Fault(HISTORY_QUEUE_FULL))?;
        let release = |fault| {
            self.queued_bytes.fetch_sub(size, Ordering::SeqCst);
            fault
        };
        let mut index = self.index().map_err(release)?;
        let pending = index
            .begin_append(
                id,
                generation,
                timestamp,
                message.type_id,
                message.csid,
                message.stream_id,
                Arc::from(&message.payload[..]),
                keyframe,
                configuration,
            )
            .map_err(|error| {
                release(Fault(match error {
                    HistoryError::EntryLimit => HISTORY_ENTRY_LIMIT,
                    _ => HISTORY_STORAGE_FAILED,
                }))
            })?;
        // Sent under the index lock, so writes reach the disk in ring order.
        // The payload stays readable from memory until it is written.
        self.queue.send(pending).map_err(|_| {
            self.failed.store(true, Ordering::SeqCst);
            Fault(HISTORY_WRITE_FAILED)
        })
    }
    async fn read(&self, sequence: u64) -> EngineResult<Arc<[u8]>> {
        let (meta, cached) = self
            .index()?
            .lookup(sequence)
            .map_err(|_| Fault(MEDIA_EXPIRED))?;
        if let Some(payload) = cached {
            return Ok(payload);
        }
        let (reader, target) = (self.reader.clone(), meta.clone());
        let bytes = tokio::task::spawn_blocking(move || reader.read(&target))
            .await
            .map_err(|_| Fault("History read was interrupted"))?
            .map_err(|_| Fault("History disk read failed"))?;
        // Bytes read while the packet was being overwritten are refused here.
        Ok(self
            .index()?
            .commit_read(&meta, bytes)
            .map_err(|_| Fault(MEDIA_EXPIRED))?
            .payload)
    }
}

struct HistoryWorker {
    writer: HistoryWriter,
    hook: Option<WriteHook>,
    index: Arc<Mutex<DiskHistory>>,
    queued_bytes: Arc<AtomicUsize>,
    failed: Arc<AtomicBool>,
}
impl HistoryWorker {
    /// Ends when the `History` (the only sender) is dropped.
    fn run(self, pending: mpsc::Receiver<PendingWrite>) {
        for write in pending {
            if let Some(hook) = &self.hook {
                hook(&write.meta);
            }
            if self.writer.write(&write).is_ok() {
                // A poisoned index already stops every route explicitly.
                if let Ok(mut index) = self.index.lock() {
                    index.finish_append(&write);
                }
            } else {
                // The payload stays in memory (still readable); new media is
                // refused with an explicit error instead of being lost.
                self.failed.store(true, Ordering::SeqCst);
            }
            self.queued_bytes
                .fetch_sub(write.meta.size, Ordering::SeqCst);
        }
    }
}

struct SessionHandle {
    generation: u64,
    commands: CommandSender,
    cancel: CancellationToken,
    publish_digest: [u8; 32],
}
type Sessions = Arc<Mutex<HashMap<String, SessionHandle>>>;

fn admit_route(
    controller: &mut open_delay_core::Controller,
    shutdown: &CancellationToken,
    route_id: &str,
) -> EngineResult<(u64, bool)> {
    // The caller holds the controller lock. The updater checks idle state and cancels shutdown under this same lock.
    // A publisher queued behind that check must never become an active route.
    if shutdown.is_cancelled() {
        return Err(Fault("Local engine is stopping"));
    }
    let generation = controller
        .connect(route_id)
        .map_err(|_| Fault("Route admission failed"))?;
    Ok((generation, controller.resume_intent(route_id).is_some()))
}

/// Minimal accept seam: transient accept failures must be testable without
/// exhausting real operating-system resources.
pub(crate) trait Ingest {
    fn accept_socket(&self)
        -> impl std::future::Future<Output = std::io::Result<TcpStream>> + Send;
}
impl Ingest for TcpListener {
    async fn accept_socket(&self) -> std::io::Result<TcpStream> {
        self.accept().await.map(|(socket, _)| socket)
    }
}

// Playback only ever acts on the newest controller revision, so the per-route
// command slot keeps the latest action: bounded, and never a reason to drop OBS.
type CommandSender = watch::Sender<Option<TimelineAction>>;
type CommandReceiver = watch::Receiver<Option<TimelineAction>>;
fn command_channel() -> (CommandSender, CommandReceiver) {
    watch::channel(None)
}
fn next_command(receiver: &mut CommandReceiver) -> Option<TimelineAction> {
    if receiver.has_changed().unwrap_or(false) {
        receiver.borrow_and_update().clone()
    } else {
        None
    }
}

fn dispatch_actions(sessions: &Sessions, actions: Vec<TimelineAction>) -> EngineResult<()> {
    let registry = sessions
        .lock()
        .map_err(|_| Fault("Session registry unavailable"))?;
    for action in actions {
        if let Some(session) = registry.get(&action.route_id) {
            if session.generation == action.generation {
                session.commands.send_modify(|slot| {
                    // A pending terminal stop is never coalesced away.
                    let stopping = slot.as_ref().is_some_and(|pending| {
                        matches!(pending.kind, TimelineActionKind::Stop)
                            && pending.generation == action.generation
                    });
                    if !stopping {
                        *slot = Some(action);
                    }
                });
            }
        }
    }
    Ok(())
}

/// All connection work is owned by this server and joined during shutdown.
pub async fn serve(listener: TcpListener, service: Service) {
    serve_ingest(listener, service, is_loopback_peer).await
}

/// Test seam: `is_loopback` decides which peers may publish without the LAN
/// secret, so LAN admission is testable on a machine without a LAN address.
#[doc(hidden)]
pub async fn serve_with_loopback_check(
    listener: TcpListener,
    service: Service,
    is_loopback: fn(std::net::IpAddr) -> bool,
) {
    serve_ingest(listener, service, is_loopback).await
}

fn is_loopback_peer(ip: std::net::IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

pub(crate) async fn serve_ingest<L: Ingest>(
    listener: L,
    service: Service,
    is_loopback: fn(std::net::IpAddr) -> bool,
) {
    let sessions: Sessions = Arc::new(Mutex::new(HashMap::new()));
    // R21: separate pools, so idle LAN sockets never take a place of local OBS.
    let loopback_permits = Arc::new(Semaphore::new(LOOPBACK_PUBLISHERS));
    let lan_permits = Arc::new(Semaphore::new(LAN_PUBLISHERS));
    let mut tasks = JoinSet::new();
    let mut dispatcher = tokio::time::interval(Duration::from_millis(20));
    dispatcher.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_accept_warning: Option<Instant> = None;
    let mut dispatch_failure_reported = false;
    loop {
        tokio::select! {
            _=service.shutdown.cancelled()=>break,
            accepted=listener.accept_socket()=>{
                let socket=match accepted {
                    Ok(socket)=>socket,
                    Err(error)=>{
                        // Transient accept failures (resets, descriptor pressure) must
                        // never stop the ingest; only cancellation leaves this loop.
                        if last_accept_warning.is_none_or(|at| at.elapsed()>=Duration::from_secs(5)) {
                            service.record("warning",&format!("RTMP ingest accept failed ({:?}); still listening",error.kind()));
                            last_accept_warning=Some(Instant::now());
                        }
                        tokio::select! {
                            _=service.shutdown.cancelled()=>break,
                            _=tokio::time::sleep(Duration::from_millis(50))=>{}
                        }
                        continue;
                    }
                };
                let Ok(peer)=socket.peer_addr() else {drop(socket);continue;};
                let lan_peer=(!is_loopback(peer.ip())).then_some(peer.ip());
                let pool=if lan_peer.is_some() {&lan_permits} else {&loopback_permits};
                let Ok(permit)=pool.clone().try_acquire_owned() else {drop(socket);continue;};
                let child=service.clone();let registry=sessions.clone();
                tasks.spawn(async move {let _permit=permit;let _=publisher(socket,child,registry,lan_peer).await;});
            }
            _=dispatcher.tick()=>{
                // S4: a poisoned controller is recovered (and reported as degraded)
                // so delay commands keep reaching active routes.
                // Admission locks the registry before the controller. Release
                // the controller guard before dispatch takes the registry.
                let actions=service.lock_controller().drain_actions();
                let dispatched=dispatch_actions(&sessions,actions);
                match dispatched {
                    Err(fault) if !dispatch_failure_reported=>{
                        service.record("error",&format!("Timeline command dispatch stopped: {fault}; delay commands cannot reach active routes"));
                        dispatch_failure_reported=true;
                    }
                    Ok(())=>dispatch_failure_reported=false,
                    Err(_)=>{}
                }
            }
            _=tasks.join_next(), if !tasks.is_empty()=>{}
        }
    }
    if let Ok(registry) = sessions.lock() {
        for session in registry.values() {
            session.cancel.cancel();
        }
    }
    // Socket handshakes and idle readers observe this cancellation branch as well.
    while !tasks.is_empty() {
        if timeout(Duration::from_secs(12), tasks.join_next())
            .await
            .is_err()
        {
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
            break;
        }
    }
}

#[derive(Default)]
struct SessionMedia {
    configs: HashMap<u8, Message>,
    latest_source: u64,
    bytes_received: u64,
    bytes_sent: u64,
    output_source: Option<u64>,
    received_media: bool,
    publisher_closed: bool,
    cadence: HashMap<u8, TrackCadence>,
    output_sequence: Option<u64>,
}

#[derive(Default)]
struct TrackCadence {
    previous: Option<u64>,
    intervals: VecDeque<u64>,
}
impl TrackCadence {
    fn observe(&mut self, source: u64) {
        if let Some(previous) = self.previous {
            if let Some(interval @ 1..=1000) = source.checked_sub(previous) {
                if self.intervals.len() == 16 {
                    self.intervals.pop_front();
                }
                self.intervals.push_back(interval);
            }
        }
        self.previous = Some(source);
    }
    fn spacing(&self) -> u64 {
        // RTMP has millisecond timestamps. A 30fps source alternates 33/34ms;
        // retain the upper interval so a new frame cannot round to the previous
        // frame in a receiver's coarser 1/fps timebase.
        self.intervals.iter().copied().max().unwrap_or(1)
    }
}

/// `lan_peer` is the address of a non-loopback publisher (contract K3).
async fn publisher(
    mut socket: TcpStream,
    service: Service,
    sessions: Sessions,
    lan_peer: Option<std::net::IpAddr>,
) -> EngineResult<()> {
    let _ = socket.set_nodelay(true);
    tokio::select! {
        _=service.shutdown.cancelled()=>return Ok(()),
        result=timeout(HANDSHAKE_TIMEOUT,rtmp::server_handshake(&mut socket))=>{
            result.map_err(|_|Fault("Publisher handshake timed out"))?.map_err(|_|Fault("Invalid publisher handshake"))?;
        }
    }
    let (read, write_half) = socket.into_split();
    let mut reader = match lan_peer {
        Some(_) => ChunkReader::with_max_partial_bytes(read, rtmp::LAN_MAX_PARTIAL_BYTES),
        None => ChunkReader::new(read),
    };
    let mut writer = ChunkWriter::new(write_half);
    let mut route = None;
    let mut published = None;
    let mut stream_created = false;
    // A client must connect and publish within a bounded setup window.
    let setup_deadline = Instant::now() + Duration::from_secs(30);
    while published.is_none() {
        let message = tokio::select! {
            _=service.shutdown.cancelled()=>return Ok(()),
            result=timeout_at(setup_deadline,reader.read_message())=>result.map_err(|_|Fault("Publisher setup timed out"))?.map_err(|_|Fault("Publisher setup read failed"))?,
        };
        if message.type_id == rtmp::USER_CONTROL {
            reply_ping(&mut writer, &message).await?;
            continue;
        }
        if !matches!(message.type_id, rtmp::COMMAND_AMF0 | rtmp::COMMAND_AMF3) {
            continue;
        }
        let command =
            amf0::command(&message).map_err(|_| Fault("Unsupported publisher command encoding"))?;
        match command.name.as_str() {
            "connect" => {
                if route.is_some() {
                    return Err(Fault("Duplicate publisher connect"));
                }
                let app = command
                    .arguments
                    .first()
                    .and_then(|v| v.get("app"))
                    .and_then(Value::as_str)
                    .ok_or(Fault("Publisher connect requires an application path"))?;
                let requested = app.split('?').next().unwrap_or(app).trim_matches('/');
                let authorized = {
                    let controller = service.lock_controller();
                    let config = controller.config();
                    // Read at every connect: a regenerated secret applies at once.
                    admitted_app(
                        requested,
                        &config.preferences.lan_secret,
                        lan_peer.is_some(),
                    )
                    .map(|local_app| {
                        config
                            .routes
                            .iter()
                            .find(|r| r.local_app == local_app && r.enabled)
                            .cloned()
                    })
                };
                let Some(chosen) = authorized else {
                    // Never log the requested application: it carries the proof.
                    service.record(
                        "warning",
                        &format!(
                            "LAN publisher {} refused: missing or invalid LAN secret",
                            lan_peer.map(|ip| ip.to_string()).unwrap_or_default()
                        ),
                    );
                    write(
                        &mut writer,
                        &rtmp::on_status(
                            0,
                            "NetConnection.Connect.Rejected",
                            "LAN publishing requires the LAN secret",
                        )
                        .map_err(|_| Fault("Command encoding failed"))?,
                    )
                    .await?;
                    return Err(Fault("LAN publisher refused: invalid LAN secret"));
                };
                let Some(chosen) = chosen else {
                    write(
                        &mut writer,
                        &rtmp::on_status(
                            0,
                            "NetConnection.Connect.Rejected",
                            "Local route is disabled or unknown",
                        )
                        .map_err(|_| Fault("Command encoding failed"))?,
                    )
                    .await?;
                    return Err(Fault("Local route is disabled or unknown"));
                };
                write(
                    &mut writer,
                    &rtmp::control(rtmp::WINDOW_ACK_SIZE, ACK_WINDOW.to_be_bytes().to_vec()),
                )
                .await?;
                let mut bandwidth = ACK_WINDOW.to_be_bytes().to_vec();
                bandwidth.push(2);
                write(
                    &mut writer,
                    &rtmp::control(rtmp::SET_PEER_BANDWIDTH, bandwidth),
                )
                .await?;
                write(
                    &mut writer,
                    &rtmp::control(rtmp::SET_CHUNK_SIZE, 4096u32.to_be_bytes().to_vec()),
                )
                .await?;
                write(
                    &mut writer,
                    &rtmp::connect_result(command.transaction_id)
                        .map_err(|_| Fault("Command encoding failed"))?,
                )
                .await?;
                route = Some(chosen);
            }
            "releaseStream" | "FCPublish" | "FCUnpublish" => {
                write(
                    &mut writer,
                    &rtmp::command_message(
                        "_result",
                        command.transaction_id,
                        0,
                        vec![Value::Null, Value::Undefined],
                    )
                    .map_err(|_| Fault("Command encoding failed"))?,
                )
                .await?;
            }
            "createStream" => {
                if route.is_none() {
                    return Err(Fault("createStream before connect"));
                }
                write(
                    &mut writer,
                    &rtmp::create_stream_result(command.transaction_id, 1)
                        .map_err(|_| Fault("Command encoding failed"))?,
                )
                .await?;
                stream_created = true;
            }
            "publish" => {
                if route.is_none() || !stream_created || message.stream_id != 1 {
                    return Err(Fault(
                        "publish before createStream or invalid message stream",
                    ));
                }
                let key = command
                    .arguments
                    .get(1)
                    .and_then(Value::as_str)
                    .ok_or(Fault("Missing publish name"))?;
                if key.is_empty() || key.len() > 4096 {
                    return Err(Fault("Invalid publish name length"));
                }
                published = Some((key.to_owned(), message.stream_id));
            }
            "deleteStream" | "closeStream" => return Ok(()),
            _ => {}
        }
    }
    let route = route.ok_or(Fault("Publisher route missing"))?;
    let (key, stream_id) = published.ok_or(Fault("Publisher name missing"))?;
    let cancel = service.shutdown.child_token();
    let _cancel_guard = cancel.clone().drop_guard();
    let (commands_tx, commands_rx) = command_channel();
    let publish_digest: [u8; 32] = Sha256::digest(key.as_bytes()).into();
    let admission = {
        let mut registry = sessions
            .lock()
            .map_err(|_| Fault("Session registry unavailable"))?;
        if registry
            .get(&route.id)
            .is_some_and(|current| !same_publish_name(&current.publish_digest, &publish_digest))
        {
            None
        } else {
            // Admission and replacement share the registry lock. A competing
            // publisher cannot increment generation before proving the same
            // ephemeral publish name as the currently active session.
            let (generation, restore_delay) =
                admit_route(&mut service.lock_controller(), &service.shutdown, &route.id)?;
            if let Some(previous) = registry.insert(
                route.id.clone(),
                SessionHandle {
                    generation,
                    commands: commands_tx,
                    cancel: cancel.clone(),
                    publish_digest,
                },
            ) {
                previous.cancel.cancel();
            }
            Some((generation, restore_delay))
        }
    };
    let Some((generation, restore_delay)) = admission else {
        write(
            &mut writer,
            &rtmp::on_status(
                stream_id,
                "NetStream.Publish.BadName",
                "This route already has a different active publisher",
            )
            .map_err(|_| Fault("Command encoding failed"))?,
        )
        .await?;
        return Err(Fault("A different publisher already owns this route"));
    };
    service.record("info", &format!("Route {}: publisher admitted", route.id));
    let media = Arc::new(Mutex::new(SessionMedia::default()));
    let notify = Arc::new(Notify::new());
    let mut output = tokio::spawn(playback(
        service.clone(),
        route.clone(),
        generation,
        key,
        media.clone(),
        notify.clone(),
        commands_rx,
        cancel.clone(),
        restore_delay,
    ));
    service.publish();
    let mut output_joined = false;
    let result=async {
        write(&mut writer,&rtmp::user_control(0,stream_id)).await?;
        write(&mut writer,&rtmp::on_status(stream_id,"NetStream.Publish.Start","Publishing to local delay route").map_err(|_|Fault("Command encoding failed"))?).await?;
        let mut clock=SourceClock::default();
        let mut ack=rtmp::AckTracker::new(ACK_WINDOW);
        let mut last_input=Instant::now();
        let mut progress_tick=tokio::time::interval(Duration::from_millis(100));
        progress_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _=cancel.cancelled()=>return Ok(()),
                result=&mut output=>{
                    output_joined=true;
                    return match result {
                        Ok(result)=>result,
                        Err(error)=>{
                            record_output_join_error(&service,&route.id,error);
                            Err(Fault("Playback task stopped unexpectedly"))
                        }
                    };
                }
                _=tokio::time::sleep_until(last_input+PUBLISHER_IDLE_TIMEOUT)=>return Err(Fault("Publisher has been idle for 30 seconds")),
                _=progress_tick.tick()=>{report_progress(&service,&route.id,generation,&media)?;}
                result=reader.read_message()=>{
                    let message=match result {Ok(message)=>message,Err(rtmp::Error::Io(e)) if e.kind()==std::io::ErrorKind::UnexpectedEof=>return Ok(()),Err(_)=>return Err(Fault("Publisher RTMP framing failed"))};
                    last_input=Instant::now();
                    let received=reader.total_bytes_read();
                    if let Some(sequence)=ack.poll(received) {
                        write(&mut writer,&rtmp::AckTracker::acknowledgement(sequence)).await?;
                    }
                    match message.type_id {
                        rtmp::USER_CONTROL=>reply_ping(&mut writer,&message).await?,
                        rtmp::COMMAND_AMF0|rtmp::COMMAND_AMF3=>{
                            let command=amf0::command(&message).map_err(|_|Fault("Unsupported publisher command encoding"))?;
                            if matches!(command.name.as_str(),"deleteStream"|"closeStream"|"FCUnpublish"){return Ok(());}
                        }
                        rtmp::AUDIO|rtmp::VIDEO|rtmp::DATA_AMF0|rtmp::DATA_AMF3=>{
                            if message.stream_id!=stream_id{return Err(Fault("Multiple message streams per route are unsupported"));}
                            append_media(&service,&route.id,generation,&media,&mut clock,&message,received)?;
                            notify.notify_one();
                        }
                        rtmp::AGGREGATE=>return Err(Fault("Aggregate RTMP media is not supported by this build")),
                        _=>{}
                    }
                }
            }
        }
    }.await;
    if let Ok(mut shared) = media.lock() {
        shared.publisher_closed = true;
    }
    // Notify before cancellation so a final complete message can be observed;
    // termination intentionally does not drain an obsolete delayed session.
    notify.notify_waiters();
    cancel.cancel();
    if !output_joined {
        stop_output(&service, &route.id, output).await;
    }
    if let Ok(mut registry) = sessions.lock() {
        if registry
            .get(&route.id)
            .is_some_and(|s| s.generation == generation)
        {
            registry.remove(&route.id);
        }
    } else {
        service.record(
            "error",
            &format!(
                "Route {}: session registry unavailable during publisher cleanup",
                route.id
            ),
        );
    }
    {
        let mut controller = service.lock_controller();
        match result {
            Err(fault) => {
                let _ = controller.disconnect_with_error(&route.id, generation, fault.0.into());
            }
            Ok(()) => {
                let _ = controller.disconnect(&route.id, generation);
            }
        }
    }
    if let Ok(mut history) = service.history.index() {
        history.remove_route(&route.id, generation);
    } else {
        service.record(
            "error",
            &format!(
                "Route {}: history unavailable during publisher cleanup",
                route.id
            ),
        );
    }
    service.record(
        if result.is_err() { "error" } else { "info" },
        &format!(
            "Route {}: {}",
            route.id,
            match result {
                Err(fault) => fault.0,
                Ok(()) => "publisher disconnected",
            }
        ),
    );
    service.publish();
    result
}

async fn stop_output(
    service: &Service,
    id: &str,
    mut output: tokio::task::JoinHandle<EngineResult<()>>,
) {
    let result = match timeout(Duration::from_secs(11), &mut output).await {
        Ok(result) => result,
        Err(_) => {
            service.record(
                "error",
                &format!("Route {id}: playback task did not stop within 11 seconds"),
            );
            output.abort();
            let result = output.await;
            if result.as_ref().is_err_and(|error| error.is_cancelled()) {
                return;
            }
            result
        }
    };
    if let Err(error) = result {
        record_output_join_error(service, id, error);
    }
}

fn record_output_join_error(service: &Service, id: &str, error: tokio::task::JoinError) {
    let outcome = if error.is_panic() {
        "panicked"
    } else {
        "was cancelled"
    };
    service.record("error", &format!("Route {id}: playback task {outcome}"));
}

/// K3: the local application a publisher may use. Non-loopback peers must
/// name `{local_app}~{lan_secret}`; loopback peers may use either form.
fn admitted_app<'a>(requested: &'a str, lan_secret: &str, lan: bool) -> Option<&'a str> {
    match requested.rsplit_once('~') {
        Some((local_app, proof)) if same_lan_secret(proof, lan_secret) => Some(local_app),
        _ if lan => None,
        _ => Some(requested),
    }
}

/// Constant time in the secret content: both sides are compared as digests.
fn same_lan_secret(proof: &str, secret: &str) -> bool {
    !secret.is_empty()
        && same_publish_name(
            &Sha256::digest(proof.as_bytes()).into(),
            &Sha256::digest(secret.as_bytes()).into(),
        )
}

fn same_publish_name(left: &[u8; 32], right: &[u8; 32]) -> bool {
    left.iter()
        .zip(right)
        .fold(0u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

async fn timeout_at<F: std::future::Future>(
    deadline: Instant,
    future: F,
) -> std::result::Result<F::Output, tokio::time::error::Elapsed> {
    tokio::time::timeout_at(deadline, future).await
}

#[derive(Default)]
struct SourceClock {
    last: Option<u32>,
    epoch: u64,
}
impl SourceClock {
    fn unwrap(&mut self, raw: u32) -> EngineResult<u64> {
        if let Some(last) = self.last {
            if raw < last && last.wrapping_sub(raw) > 0x8000_0000 {
                self.epoch = self
                    .epoch
                    .checked_add(1u64 << 32)
                    .ok_or(Fault("Source timeline exhausted"))?;
            } else if raw > last && raw.wrapping_sub(last) > 0x8000_0000 {
                return Ok((self.epoch + u64::from(raw)).saturating_sub(1u64 << 32));
            } else if raw < last && last - raw > 10_000 {
                return Err(Fault("Encoder timestamp reset requires a new session"));
            }
        }
        self.last = Some(raw);
        Ok(self.epoch + u64::from(raw))
    }
}

fn append_media(
    service: &Service,
    id: &str,
    generation: u64,
    media: &Arc<Mutex<SessionMedia>>,
    clock: &mut SourceClock,
    message: &Message,
    received: u64,
) -> EngineResult<()> {
    if message.payload.len() > MAX_PACKET_BYTES {
        return Err(Fault("Media packet exceeds the bounded packet budget"));
    }
    if message.payload.is_empty() {
        return Err(Fault("Empty media message"));
    }
    let (configuration, keyframe) = classify(message)?;
    let timestamp = if configuration || matches!(message.type_id, rtmp::DATA_AMF0 | rtmp::DATA_AMF3)
    {
        media
            .lock()
            .map_err(|_| Fault("Media state unavailable"))?
            .latest_source
    } else {
        clock.unwrap(message.timestamp)?
    };
    {
        let mut shared = media.lock().map_err(|_| Fault("Media state unavailable"))?;
        if configuration || matches!(message.type_id, rtmp::DATA_AMF0 | rtmp::DATA_AMF3) {
            if message.payload.len() > MAX_CONTEXT_BYTES {
                return Err(Fault("Codec or metadata context exceeds 1 MiB"));
            }
            if configuration
                && shared
                    .configs
                    .get(&message.type_id)
                    .is_some_and(|old| old.payload != message.payload)
            {
                return Err(Fault(
                    "Midstream codec configuration changes require a new session",
                ));
            }
            shared.configs.insert(message.type_id, message.clone());
        } else if message.is_media() && !shared.configs.contains_key(&message.type_id) {
            return Err(Fault("Media arrived before its codec configuration"));
        }
        if message.is_media() && !configuration {
            shared.latest_source = shared.latest_source.max(timestamp);
            shared.received_media = true;
            shared
                .cadence
                .entry(message.type_id)
                .or_default()
                .observe(timestamp);
        }
        shared.bytes_received = received;
    }
    service
        .history
        .append(id, generation, timestamp, message, keyframe, configuration)
}

fn classify(message: &Message) -> EngineResult<(bool, bool)> {
    match message.type_id {
        rtmp::VIDEO => {
            if message.payload.len() < 5
                || message.payload[0] & 0x80 != 0
                || message.payload[0] & 0x0f != 7
            {
                return Err(Fault("Only H.264 AVC video is supported by this build"));
            }
            if message.payload[1] > 2 {
                return Err(Fault("Unsupported AVC packet type"));
            }
            Ok((
                message.payload[1] == 0,
                message.payload[0] >> 4 == 1 && message.payload[1] == 1,
            ))
        }
        rtmp::AUDIO => {
            if message.payload.len() < 2 || message.payload[0] >> 4 != 10 {
                return Err(Fault("Only AAC audio is supported by this build"));
            }
            if message.payload[1] > 1 {
                return Err(Fault("Unsupported AAC packet type"));
            }
            Ok((message.payload[1] == 0, false))
        }
        rtmp::DATA_AMF0 | rtmp::DATA_AMF3 => Ok((false, false)),
        _ => Err(Fault("Unsupported media message type")),
    }
}

fn report_progress(
    service: &Service,
    id: &str,
    generation: u64,
    media: &Arc<Mutex<SessionMedia>>,
) -> EngineResult<()> {
    let (latest, received, sent, has_media, output, output_sequence) = {
        let shared = media.lock().map_err(|_| Fault("Media state unavailable"))?;
        (
            shared.latest_source,
            shared.bytes_received,
            shared.bytes_sent,
            shared.received_media,
            shared.output_source,
            shared.output_sequence,
        )
    };
    if !has_media {
        return Ok(());
    }
    let (retention, protection) = {
        let controller = service.lock_controller();
        let retention = controller.config().preferences.buffer_ms;
        let protection = controller
            .snapshot()
            .routes
            .into_iter()
            .find(|r| r.id == id)
            .map(|r| {
                r.effective_delay_ms
                    .max(r.desired_delay_ms)
                    .max(r.actual_latency_ms)
            })
            .unwrap_or(0)
            .max(
                output
                    .map(|source| latest.saturating_sub(source))
                    .unwrap_or(0),
            );
        (retention, protection)
    };
    let (oldest, size, entries, entry_capacity) = {
        let mut history = service.history.index()?;
        // Keep the keyframe before the configured/protected window, plus one
        // second of scheduler headroom. Never prune the current output cursor
        // while a fresh live keyframe or an upstream reconnect is pending.
        let physical_window = retention.max(protection).saturating_add(1000);
        if let Some(cutoff) =
            history.seek_keyframe(id, generation, latest.saturating_sub(physical_window))
        {
            let retain_sequence =
                output_sequence.map_or(cutoff.sequence, |cursor| cursor.min(cutoff.sequence));
            history.retain_from(id, generation, retain_sequence);
        }
        // Report the actual decodable window, including history deliberately
        // protected while output is stalled. Reporting only the configured
        // duration would falsely mark a retained reconnect cursor as expired.
        let oldest = history.first_keyframe_after(id, generation, 0);
        (
            oldest.map(|p| p.timestamp_ms).unwrap_or(latest),
            history.route_bytes(id, generation),
            history.entry_count_for(id, generation) as u64,
            history.entry_capacity(),
        )
    };
    let mut controller = service.lock_controller();
    // Delay admission budgets packets against the real shared bound.
    controller.set_entry_capacity(entry_capacity);
    controller
        .progress_with_entries(
            id,
            generation,
            MediaProgress {
                latest_source_ms: latest,
                oldest_source_ms: oldest.min(latest),
                bytes_received: received,
                bytes_sent: sent,
                stored_bytes: size,
            },
            entries,
        )
        .map_err(|_| Fault("Route session was superseded"))?;
    if let Some(source) = output {
        controller
            .observed_output(id, generation, source)
            .map_err(|_| Fault("Route session was superseded"))?;
    }
    drop(controller);
    service.publish();
    Ok(())
}

async fn write<W: AsyncWrite + Unpin>(
    writer: &mut ChunkWriter<W>,
    message: &Message,
) -> EngineResult<()> {
    timeout(WRITE_TIMEOUT, writer.write_message(message))
        .await
        .map_err(|_| Fault("RTMP write timed out"))?
        .map_err(|_| Fault("RTMP write failed"))
}

async fn reply_ping<W: AsyncWrite + Unpin>(
    writer: &mut ChunkWriter<W>,
    message: &Message,
) -> EngineResult<()> {
    if message.payload.len() >= 6 && message.payload[..2] == [0, 6] {
        let value = u32::from_be_bytes(
            message.payload[2..6]
                .try_into()
                .map_err(|_| Fault("Invalid ping"))?,
        );
        write(writer, &rtmp::user_control(7, value)).await?;
    }
    Ok(())
}

trait Transport: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Transport for T {}
type Wire = Box<dyn Transport>;
type UpReader = ChunkReader<ReadHalf<Wire>>;
type UpWriter = ChunkWriter<WriteHalf<Wire>>;

struct Upstream {
    reader: UpReader,
    writer: UpWriter,
    stream_id: u32,
    ack: rtmp::AckTracker,
}

fn upstream_command(message: &Message) -> EngineResult<Option<amf0::Command>> {
    let payload = if message.type_id == rtmp::COMMAND_AMF3 {
        message
            .payload
            .strip_prefix(&[0])
            .ok_or(Fault("Unsupported upstream command encoding"))?
    } else {
        &message.payload[..]
    };
    // FFmpeg listen emits these historical advisory notifications as a single
    // AMF0 string, without an RPC transaction id. They carry no acceptance or
    // status authority; wait for the proper _result/onStatus afterwards.
    let values =
        amf0::decode(payload).map_err(|_| Fault("Unsupported upstream command encoding"))?;
    if values.len() == 1 && matches!(values[0].as_str(), Some("onFCPublish" | "onFCUnpublish")) {
        return Ok(None);
    }
    amf0::command(message)
        .map(Some)
        .map_err(|_| Fault("Unsupported upstream command encoding"))
}

fn upstream_status_fault(level: &str, code: &str) -> Option<Fault> {
    (level == "error"
        || code.ends_with("Failed")
        || code.ends_with("BadName")
        || code.ends_with("Rejected")
        || code.ends_with("Stop"))
    .then_some(Fault(UPSTREAM_REJECTED))
}

impl Upstream {
    async fn controls(&mut self, message: &Message) -> EngineResult<()> {
        match message.type_id {
            rtmp::WINDOW_ACK_SIZE => {
                if message.payload.len() != 4 {
                    return Err(Fault("Invalid upstream acknowledgement window"));
                }
                self.ack.set_window(u32::from_be_bytes(
                    message.payload[..]
                        .try_into()
                        .map_err(|_| Fault("Invalid acknowledgement window"))?,
                ));
            }
            rtmp::USER_CONTROL => reply_ping(&mut self.writer, message).await?,
            rtmp::COMMAND_AMF0 | rtmp::COMMAND_AMF3 => {
                let Some(command) = upstream_command(message)? else {
                    return Ok(());
                };
                if command.name == "onStatus" {
                    if let Some(object) = command.arguments.get(1) {
                        let level = object.get("level").and_then(Value::as_str).unwrap_or("");
                        let code = object.get("code").and_then(Value::as_str).unwrap_or("");
                        if let Some(fault) = upstream_status_fault(level, code) {
                            return Err(fault);
                        }
                    }
                }
            }
            _ => {}
        }
        if let Some(sequence) = self.ack.poll(self.reader.total_bytes_read()) {
            write(
                &mut self.writer,
                &rtmp::AckTracker::acknowledgement(sequence),
            )
            .await?;
        }
        Ok(())
    }
    async fn result(&mut self, transaction: f64) -> EngineResult<amf0::Command> {
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        loop {
            let message = timeout_at(deadline, self.reader.read_message())
                .await
                .map_err(|_| Fault("Upstream command timed out"))?
                .map_err(|_| Fault("Upstream command read failed"))?;
            self.controls(&message).await?;
            if matches!(message.type_id, rtmp::COMMAND_AMF0 | rtmp::COMMAND_AMF3) {
                let Some(command) = upstream_command(&message)? else {
                    continue;
                };
                // Only connect and createStream wait for an RPC result.
                // releaseStream and FCPublish are advisory.
                if command.transaction_id == transaction {
                    match command.name.as_str() {
                        "_result" => return Ok(command),
                        "_error" => return Err(Fault("Upstream rejected an RTMP command")),
                        _ => {}
                    }
                }
            }
        }
    }
}

fn upstream_host(url: &url::Url) -> EngineResult<String> {
    match url.host().ok_or(Fault("Missing upstream hostname"))? {
        url::Host::Domain(domain) => Ok(domain.to_owned()),
        url::Host::Ipv4(address) => Ok(address.to_string()),
        url::Host::Ipv6(address) => Ok(address.to_string()),
    }
}

async fn connect_upstream(route: &Route, key: &str) -> EngineResult<Upstream> {
    let url =
        url::Url::parse(&route.upstream_url).map_err(|_| Fault("Invalid upstream server URL"))?;
    let host = upstream_host(&url)?;
    let tls = match url.scheme() {
        "rtmp" => false,
        "rtmps" => true,
        _ => return Err(Fault("Unsupported upstream transport")),
    };
    let port = url.port().unwrap_or(if tls { 443 } else { 1935 });
    let socket = timeout(HANDSHAKE_TIMEOUT, TcpStream::connect((host.as_str(), port)))
        .await
        .map_err(|_| Fault("Upstream connection timed out"))?
        .map_err(|_| Fault("Upstream connection failed"))?;
    let _ = socket.set_nodelay(true);
    let mut wire: Wire = if tls {
        let roots =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| Fault("TLS configuration failed"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let server_name = rustls::pki_types::ServerName::try_from(host)
            .map_err(|_| Fault("Invalid TLS hostname"))?;
        let stream = timeout(
            HANDSHAKE_TIMEOUT,
            tokio_rustls::TlsConnector::from(Arc::new(config)).connect(server_name, socket),
        )
        .await
        .map_err(|_| Fault("TLS handshake timed out"))?
        .map_err(|_| Fault("TLS certificate validation or handshake failed"))?;
        Box::new(stream)
    } else {
        Box::new(socket)
    };
    timeout(HANDSHAKE_TIMEOUT, rtmp::client_handshake(&mut wire))
        .await
        .map_err(|_| Fault("Upstream handshake timed out"))?
        .map_err(|_| Fault("Upstream RTMP handshake failed"))?;
    let (read, write_half) = tokio::io::split(wire);
    let mut upstream = Upstream {
        reader: ChunkReader::new(read),
        writer: ChunkWriter::new(write_half),
        stream_id: 1,
        ack: rtmp::AckTracker::new(ACK_WINDOW),
    };
    let app = url.path().trim_matches('/');
    let connect = rtmp::command_message(
        "connect",
        1.0,
        0,
        vec![Value::object([
            ("app", Value::String(app.into())),
            (
                "tcUrl",
                Value::String(route.upstream_url.trim_end_matches('/').into()),
            ),
            (
                "flashVer",
                Value::String("FMLE/3.0 (compatible; Open-Delay)".into()),
            ),
            ("fpad", Value::Boolean(false)),
            ("capabilities", Value::Number(15.0)),
            ("audioCodecs", Value::Number(4071.0)),
            ("videoCodecs", Value::Number(252.0)),
            ("videoFunction", Value::Number(1.0)),
            ("objectEncoding", Value::Number(0.0)),
        ])],
    )
    .map_err(|_| Fault("Upstream connect encoding failed"))?;
    // Keep the initial 128-byte framing here: long connect commands must work.
    write(&mut upstream.writer, &connect).await?;
    upstream.result(1.0).await?;
    write(
        &mut upstream.writer,
        &rtmp::control(rtmp::SET_CHUNK_SIZE, 4096u32.to_be_bytes().to_vec()),
    )
    .await?;
    for (name, transaction, args) in [
        (
            "releaseStream",
            2.0,
            vec![Value::Null, Value::String(key.into())],
        ),
        (
            "FCPublish",
            3.0,
            vec![Value::Null, Value::String(key.into())],
        ),
        ("createStream", 4.0, vec![Value::Null]),
    ] {
        write(
            &mut upstream.writer,
            &rtmp::command_message(name, transaction, 0, args)
                .map_err(|_| Fault("Upstream command encoding failed"))?,
        )
        .await?;
    }
    let result = upstream.result(4.0).await?;
    let stream_id = result
        .arguments
        .get(1)
        .and_then(Value::as_number)
        .filter(|v| v.is_finite() && *v >= 1.0 && *v <= u32::MAX as f64 && v.fract() == 0.0)
        .ok_or(Fault("Invalid upstream message stream id"))? as u32;
    upstream.stream_id = stream_id;
    write(
        &mut upstream.writer,
        &rtmp::command_message(
            "publish",
            5.0,
            stream_id,
            vec![
                Value::Null,
                Value::String(key.into()),
                Value::String("live".into()),
            ],
        )
        .map_err(|_| Fault("Upstream publish encoding failed"))?,
    )
    .await?;
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    loop {
        let message = timeout_at(deadline, upstream.reader.read_message())
            .await
            .map_err(|_| Fault("Upstream publish timed out"))?
            .map_err(|_| Fault("Upstream publish read failed"))?;
        upstream.controls(&message).await?;
        if matches!(message.type_id, rtmp::COMMAND_AMF0 | rtmp::COMMAND_AMF3) {
            let Some(command) = upstream_command(&message)? else {
                continue;
            };
            if command.name == "onStatus"
                && command
                    .arguments
                    .get(1)
                    .and_then(|v| v.get("code"))
                    .and_then(Value::as_str)
                    == Some("NetStream.Publish.Start")
            {
                break;
            }
        }
    }
    Ok(upstream)
}

enum Pending {
    Initial,
    Seek {
        target: u64,
        revision: u64,
        requested_delay: u64,
    },
    Live {
        after: u64,
        revision: u64,
        started: Instant,
    },
    Reconnect {
        requested_delay: u64,
        after: u64,
        started: Instant,
    },
}
struct Playback {
    cursor: Option<u64>,
    pending: Option<Pending>,
    needs_anchor: bool,
    anchor_source: u64,
    anchor_output: u64,
    anchor_wall: Instant,
    last_output: u64,
    last_by_type: HashMap<u8, u64>,
    /// Highest presentation time (DTS + composition offset) sent for video.
    last_video_pts: Option<i64>,
    requested_delay: u64,
    last_output_source: Option<u64>,
    unapplied_revision: Option<u64>,
    restoring_delay: bool,
}
impl Playback {
    fn new() -> Self {
        Self {
            cursor: None,
            pending: Some(Pending::Initial),
            needs_anchor: true,
            anchor_source: 0,
            anchor_output: 0,
            anchor_wall: Instant::now(),
            last_output: 0,
            last_by_type: HashMap::new(),
            last_video_pts: None,
            requested_delay: 0,
            last_output_source: None,
            unapplied_revision: None,
            restoring_delay: false,
        }
    }
    fn command(&mut self, action: TimelineAction, latest: u64) -> EngineResult<()> {
        match action.kind {
            TimelineActionKind::Seek {
                target_source_ms,
                requested_delay_ms,
            } => {
                self.pending = Some(Pending::Seek {
                    target: if self.needs_anchor {
                        latest.saturating_sub(requested_delay_ms)
                    } else {
                        target_source_ms
                    },
                    revision: action.revision,
                    requested_delay: requested_delay_ms,
                });
            }
            TimelineActionKind::Live => {
                self.pending = Some(Pending::Live {
                    after: latest,
                    revision: action.revision,
                    started: Instant::now(),
                });
            }
            TimelineActionKind::Stop => {
                return Err(Fault(
                    "Delay protection can no longer be sustained; output stopped",
                ))
            }
        }
        Ok(())
    }
    /// Output DTS of the keyframe opening a new segment; every packet of the
    /// segment then keeps its source offset to it, so A/V sync is preserved.
    ///
    /// - It advances from the last video DTS by whole source frame intervals:
    ///   the output stays on the source frame grid, so a frame never lands on
    ///   its neighbour's tick in a receiver's 1/fps timebase (FFmpeg CFR
    ///   output, platform transcoders). Any other offset (e.g. one driven by
    ///   the audio clock) makes every third 30fps frame share a tick.
    /// - The old segment may stop mid-GOP after a reference frame displayed
    ///   up to the B-frame reorder depth later; the keyframe's presentation
    ///   time (`anchor + keyframe_cts`) must come at least one frame after
    ///   every presentation time already sent. A closed GOP presents nothing
    ///   before its keyframe, so the new segment cannot repeat a PTS.
    /// - Audio restarts at least one audio frame after its last output.
    fn next_anchor(&self, cadence: &HashMap<u8, TrackCadence>, keyframe_cts: i64) -> u64 {
        if self.cursor.is_none() {
            return 0;
        }
        let spacing = |kind| cadence.get(&kind).map(TrackCadence::spacing).unwrap_or(1);
        let mut floor = self.last_output.saturating_add(1);
        if let Some(last) = self.last_by_type.get(&rtmp::AUDIO) {
            floor = floor.max(last.saturating_add(spacing(rtmp::AUDIO)));
        }
        let Some(&video) = self.last_by_type.get(&rtmp::VIDEO) else {
            return floor;
        };
        if let Some(pts) = self.last_video_pts {
            // Grid values differ by ~0 or by >= one frame (+/-2 ms of
            // millisecond rounding); half a frame separates the two cases.
            let gap = spacing(rtmp::VIDEO).div_ceil(2) as i64;
            floor = floor.max(u64::try_from(pts + gap - keyframe_cts).unwrap_or(0));
        }
        let intervals = cadence
            .get(&rtmp::VIDEO)
            .map(|track| track.intervals.iter().copied().collect::<Vec<_>>())
            .filter(|intervals| !intervals.is_empty())
            .unwrap_or_else(|| vec![1]);
        let mut anchor = video;
        for step in intervals.iter().cycle() {
            anchor = anchor.saturating_add(*step);
            if anchor >= floor {
                break;
            }
        }
        anchor
    }

    fn check_resume_transition(
        &mut self,
        service: &Service,
        id: &str,
        generation: u64,
    ) -> EngineResult<bool> {
        let revision = match self.pending {
            Some(Pending::Seek { revision, .. } | Pending::Live { revision, .. }) => revision,
            _ => return Ok(false),
        };
        if service
            .lock_controller()
            .transition_is_current(id, generation, revision)
        {
            Ok(true)
        } else {
            // A newer target may still be buffering and have no queued Seek yet.
            self.pending = None;
            Ok(false)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn playback(
    service: Service,
    route: Route,
    generation: u64,
    key: String,
    media: Arc<Mutex<SessionMedia>>,
    notify: Arc<Notify>,
    mut commands: CommandReceiver,
    cancel: CancellationToken,
    restore_delay: bool,
) -> EngineResult<()> {
    let mut state = Playback::new();
    if restore_delay {
        state.restoring_delay = true;
        state.pending = None;
    }
    let mut retry = 0usize;
    loop {
        if cancel.is_cancelled() {
            return Ok(());
        }
        if state.restoring_delay {
            // Leave the destination disconnected until the controller has
            // enough decodable history or explicitly authorizes live output.
            let mut action = next_command(&mut commands);
            loop {
                if let Some(action) = action.filter(|action| action.generation == generation) {
                    let latest = media
                        .lock()
                        .map_err(|_| Fault("Media state unavailable"))?
                        .latest_source;
                    state.command(action, latest)?;
                }
                if state.check_resume_transition(&service, &route.id, generation)? {
                    break;
                }
                action = tokio::select! {
                    _ = cancel.cancelled() => return Ok(()),
                    changed = commands.changed() => {
                        if changed.is_err() {
                            return Ok(());
                        }
                        commands.borrow_and_update().clone()
                    }
                };
            }
        }
        let connection = tokio::select! {_ = cancel.cancelled()=>return Ok(()),result=connect_upstream(&route,&key)=>result};
        let mut upstream = match connection {
            Ok(upstream) => upstream,
            Err(fault) => {
                recovering(&service, &route.id, generation, fault.0);
                wait_retry(&cancel, &mut retry).await?;
                continue;
            }
        };
        let latest = media
            .lock()
            .map_err(|_| Fault("Media state unavailable"))?
            .latest_source;
        state.resume_after_connect(latest);
        let connected_at = Instant::now();
        // If a transport write is stalled, cancellation drops the whole
        // connection rather than resuming a partially written RTMP message.
        let result = tokio::select! {
            biased;
            _=cancel.cancelled()=>return Ok(()),
            result=play_connected(&service,&route,generation,&media,&notify,&mut commands,&cancel,&mut upstream,&mut state)=>result,
        };
        drop(upstream);
        if cancel.is_cancelled() {
            return Ok(());
        }
        match result {
            Ok(()) => return Ok(()),
            Err(PlaybackFailure::Terminal(fault)) => return Err(fault),
            Err(PlaybackFailure::AwaitingResume) => continue,
            Err(PlaybackFailure::Upstream(fault)) => {
                if connected_at.elapsed() >= Duration::from_secs(30) {
                    retry = 0;
                }
                recovering(&service, &route.id, generation, fault.0);
                // Previously sent source stays selected across retries. A fresh
                // keyframe is selected only at the explicitly requested delay.
                wait_retry(&cancel, &mut retry).await?;
            }
        }
    }
}

impl Playback {
    /// Rebuild the pending transition for a fresh upstream connection.
    fn resume_after_connect(&mut self, latest: u64) {
        self.needs_anchor = true;
        self.pending = Some(match self.pending.take() {
            Some(Pending::Seek {
                revision,
                requested_delay,
                ..
            }) => Pending::Seek {
                target: latest.saturating_sub(requested_delay),
                revision,
                requested_delay,
            },
            Some(Pending::Live { revision, .. }) => Pending::Live {
                after: latest,
                revision,
                started: Instant::now(),
            },
            _ if self.cursor.is_none() => Pending::Initial,
            _ => match self.unapplied_revision {
                Some(revision) if self.requested_delay > 0 => Pending::Seek {
                    target: latest.saturating_sub(self.requested_delay),
                    revision,
                    requested_delay: self.requested_delay,
                },
                Some(revision) => Pending::Live {
                    after: latest,
                    revision,
                    started: Instant::now(),
                },
                None => Pending::Reconnect {
                    requested_delay: self.requested_delay,
                    after: latest,
                    started: Instant::now(),
                },
            },
        });
    }
}

fn recovering(service: &Service, id: &str, generation: u64, detail: &'static str) {
    service.record("warning", &format!("Route {id}: {detail}; reconnecting"));
    let _ = service.lock_controller().set_error(
        id,
        generation,
        Some(format!(
            "{detail}; reconnecting with delay protection retained"
        )),
        true,
    );
    service.publish();
}
async fn wait_retry(cancel: &CancellationToken, retry: &mut usize) -> EngineResult<()> {
    let seconds = RETRY_SECONDS[(*retry).min(RETRY_SECONDS.len() - 1)];
    *retry = retry.saturating_add(1);
    tokio::select! {_=cancel.cancelled()=>Ok(()),_=tokio::time::sleep(Duration::from_secs(seconds))=>Ok(())}
}

enum PlaybackFailure {
    Terminal(Fault),
    Upstream(Fault),
    AwaitingResume,
}
impl From<Fault> for PlaybackFailure {
    fn from(fault: Fault) -> Self {
        Self::Terminal(fault)
    }
}

#[allow(clippy::too_many_arguments)]
async fn play_connected(
    service: &Service,
    route: &Route,
    generation: u64,
    media: &Arc<Mutex<SessionMedia>>,
    notify: &Arc<Notify>,
    commands: &mut CommandReceiver,
    cancel: &CancellationToken,
    upstream: &mut Upstream,
    state: &mut Playback,
) -> std::result::Result<(), PlaybackFailure> {
    let mut tick = tokio::time::interval(Duration::from_millis(5));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    const PACKETS_PER_BATCH: usize = 32;
    let mut batch_full = false;
    loop {
        let mut action = tokio::select! {
            biased;
            _=cancel.cancelled()=>return Ok(()),
            changed=commands.changed()=>{
                if changed.is_err() { return Ok(()); }
                commands.borrow_and_update().clone()
            }
            message=upstream.reader.read_message()=>{
                let message=message.map_err(|_|PlaybackFailure::Upstream(Fault(UPSTREAM_TRANSPORT_FAILED)))?;
                upstream.controls(&message).await.map_err(PlaybackFailure::Upstream)?;
                None
            }
            _=notify.notified()=>None,
            _=tick.tick()=>None,
            _=tokio::task::yield_now(), if batch_full=>None,
        };
        batch_full = false;
        for index in 1..=PACKETS_PER_BATCH {
            if cancel.is_cancelled() {
                return Ok(());
            }
            let latest = media
                .lock()
                .map_err(|_| Fault("Media state unavailable"))?
                .latest_source;
            if let Some(action) = next_command(commands)
                .or(action.take())
                .filter(|action| action.generation == generation)
            {
                state.command(action, latest)?;
            }
            if state.restoring_delay
                && !state.check_resume_transition(service, &route.id, generation)?
            {
                return Err(PlaybackFailure::AwaitingResume);
            }
            let (selected, reanchor) =
                select_packet(service, &route.id, generation, state, latest)?;
            let Some(packet) = selected else {
                break;
            };
            let transition = if reanchor {
                let pending = state
                    .pending
                    .as_ref()
                    .ok_or(Fault("Missing playback transition"))?;
                let (revision, delay) = match *pending {
                    Pending::Seek {
                        revision,
                        requested_delay,
                        ..
                    } => (Some(revision), requested_delay),
                    Pending::Live { revision, .. } => (Some(revision), 0),
                    Pending::Reconnect {
                        requested_delay, ..
                    } => (None, requested_delay),
                    Pending::Initial => (None, 0),
                };
                let keyframe = service.history.read(packet.sequence).await?;
                state.anchor_source = packet.timestamp_ms;
                state.anchor_output = state.next_anchor(
                    &media
                        .lock()
                        .map_err(|_| Fault("Media state unavailable"))?
                        .cadence,
                    composition_offset(packet.type_id, &keyframe),
                );
                state.anchor_wall = Instant::now();
                let configs = {
                    let shared = media.lock().map_err(|_| Fault("Media state unavailable"))?;
                    if !shared.configs.contains_key(&rtmp::VIDEO) {
                        return Err(Fault("Missing AVC decoder configuration").into());
                    }
                    [rtmp::DATA_AMF0, rtmp::DATA_AMF3, rtmp::AUDIO, rtmp::VIDEO]
                        .into_iter()
                        .filter_map(|kind| shared.configs.get(&kind).cloned())
                        .collect::<Vec<_>>()
                };
                for mut context in configs {
                    context.timestamp = state.anchor_output as u32;
                    context.stream_id = upstream.stream_id;
                    write(&mut upstream.writer, &context)
                        .await
                        .map_err(|_| PlaybackFailure::Upstream(Fault(UPSTREAM_TRANSPORT_FAILED)))?;
                }
                Some((keyframe, revision, delay))
            } else {
                None
            };
            let coded =
                matches!(packet.type_id, rtmp::AUDIO | rtmp::VIDEO) && !packet.configuration;
            let last = state.last_by_type.get(&packet.type_id).copied();
            let Some(timestamp) = output_timestamp(
                state.anchor_source,
                state.anchor_output,
                packet.timestamp_ms,
                coded,
                last,
            ) else {
                state.cursor = Some(packet.sequence);
                continue;
            };
            let delta = packet.timestamp_ms.saturating_sub(state.anchor_source);
            let deadline = state.anchor_wall + Duration::from_millis(delta);
            if !reanchor && deadline > Instant::now() {
                break;
            }
            let (payload, transition) = match transition {
                Some((keyframe, revision, delay)) => (keyframe, Some((revision, delay))),
                None => (service.history.read(packet.sequence).await?, None),
            };
            let message = Message {
                csid: packet.csid,
                timestamp: timestamp as u32,
                type_id: packet.type_id,
                stream_id: upstream.stream_id,
                payload: Bytes::copy_from_slice(&payload),
            };
            if state.restoring_delay
                && !state.check_resume_transition(service, &route.id, generation)?
            {
                return Err(PlaybackFailure::AwaitingResume);
            }
            write(&mut upstream.writer, &message)
                .await
                .map_err(|_| PlaybackFailure::Upstream(Fault(UPSTREAM_TRANSPORT_FAILED)))?;
            batch_full = index == PACKETS_PER_BATCH;
            state.cursor = Some(packet.sequence);
            state.last_output = state.last_output.max(timestamp);
            if !packet.configuration {
                state.last_by_type.insert(packet.type_id, timestamp);
            }
            if coded && packet.type_id == rtmp::VIDEO {
                let pts = timestamp as i64 + composition_offset(packet.type_id, &payload);
                state.last_video_pts = Some(state.last_video_pts.map_or(pts, |last| last.max(pts)));
            }
            if matches!(packet.type_id, rtmp::AUDIO | rtmp::VIDEO) && !packet.configuration {
                state.last_output_source = Some(packet.timestamp_ms);
            }
            {
                let mut shared = media.lock().map_err(|_| Fault("Media state unavailable"))?;
                shared.bytes_sent = shared
                    .bytes_sent
                    .saturating_add(message.payload.len() as u64);
                shared.output_source = state.last_output_source;
                shared.output_sequence = state.cursor;
            }
            if let Some((revision, delay)) = transition {
                state.pending = None;
                state.requested_delay = delay;
                state.unapplied_revision = revision;
                let mut controller = service.lock_controller();
                if state.needs_anchor {
                    controller
                        .set_error(&route.id, generation, None, false)
                        .map_err(|_| Fault("Route session was superseded"))?;
                    state.needs_anchor = false;
                }
                // A command accepted while the write was in flight may supersede
                // this frame; never publish the obsolete revision as applied.
                if let Some(revision) = revision {
                    if controller
                        .applied(&route.id, generation, revision, packet.timestamp_ms)
                        .is_ok()
                    {
                        state.restoring_delay = false;
                        state.unapplied_revision = None;
                    }
                }
                drop(controller);
                service.publish();
            }
        }
    }
}

/// Output DTS of a packet in the segment anchored at `anchor_source` ->
/// `anchor_output`: the source offset is kept unchanged for every track, so
/// a segment is as monotonic as its source and A/V sync is preserved.
/// `None` drops coded media older than the cut keyframe but interleaved after
/// it (RTMP has no cross-track order): it belongs to the previous segment's
/// interval, and stacking it on the anchor repeated that track's DTS.
/// Metadata and configuration keep the former clamping.
fn output_timestamp(
    anchor_source: u64,
    anchor_output: u64,
    source: u64,
    coded: bool,
    last: Option<u64>,
) -> Option<u64> {
    let last = last.unwrap_or(0);
    match source.checked_sub(anchor_source) {
        Some(delta) => Some(anchor_output.saturating_add(delta).max(last)),
        None if coded => None,
        None => Some(anchor_output.max(last)),
    }
}

/// AVC composition time offset (PTS - DTS, signed 24-bit) of a coded video
/// message; zero for anything else (Enhanced RTMP is refused at ingest).
fn composition_offset(type_id: u8, payload: &[u8]) -> i64 {
    match payload {
        [header, 1, a, b, c, ..] if type_id == rtmp::VIDEO && header & 0x0f == 7 => {
            i64::from(i32::from_be_bytes([*a, *b, *c, 0]) >> 8)
        }
        _ => 0,
    }
}

fn select_packet(
    service: &Service,
    id: &str,
    generation: u64,
    state: &Playback,
    latest: u64,
) -> EngineResult<(Option<PacketMeta>, bool)> {
    let history = service.history.index()?;
    if let Some(pending) = &state.pending {
        let selected = match pending {
            Pending::Initial => history.seek_keyframe(id, generation, latest),
            Pending::Seek {
                target,
                requested_delay,
                ..
            } => {
                if state.restoring_delay && latest < *requested_delay {
                    return Ok((None, false));
                }
                Some(history.seek_keyframe(id, generation, *target).ok_or(Fault(
                    "No retained keyframe can sustain the requested delay",
                ))?)
            }
            Pending::Live { after, started, .. } => {
                let keyframe = history.first_keyframe_after(id, generation, *after);
                if keyframe.is_none() && started.elapsed() > Duration::from_secs(15) {
                    return Err(Fault("No fresh keyframe for live return within 15 seconds"));
                }
                keyframe
            }
            Pending::Reconnect {
                requested_delay,
                after,
                started,
            } => {
                if *requested_delay == 0 {
                    let keyframe = history.first_keyframe_after(id, generation, *after);
                    if keyframe.is_none() && started.elapsed() > Duration::from_secs(15) {
                        return Err(Fault("No fresh keyframe after upstream reconnect"));
                    }
                    keyframe
                } else {
                    Some(history.seek_keyframe(id,generation,latest.saturating_sub(*requested_delay)).ok_or(Fault("Retained history cannot protect the requested delay after reconnect"))?)
                }
            }
        };
        if selected.is_some() {
            return Ok((selected, true));
        }
        // Continue the current segment while waiting for a future live keyframe.
        // Initial/reconnect sessions have no valid output context yet.
        if state.needs_anchor || !matches!(pending, Pending::Live { .. }) {
            return Ok((None, false));
        }
    }
    let Some(cursor) = state.cursor else {
        return Ok((None, false));
    };
    if let Some(oldest) = history.oldest(id, generation) {
        if cursor < oldest.sequence {
            return Err(Fault("Playback cursor expired; delay protection stopped"));
        }
    }
    Ok((history.next(id, generation, cursor), false))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shutdown_refuses_a_publisher_waiting_for_admission_without_mutating_media_state() {
        let controller = Arc::new(Mutex::new(
            open_delay_core::Controller::new(Config::initial()).unwrap(),
        ));
        let shutdown = CancellationToken::new();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let guard = controller.lock().unwrap();
        let before = serde_json::to_value(guard.snapshot()).unwrap();
        let pending = {
            let controller = controller.clone();
            let shutdown = shutdown.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                admit_route(&mut controller.lock().unwrap(), &shutdown, "twitch")
            })
        };
        barrier.wait();
        // This is the same critical section as the updater's final idle check.
        assert!(!guard
            .snapshot()
            .routes
            .iter()
            .any(|route| route.is_connected));
        shutdown.cancel();
        drop(guard);
        assert!(matches!(
            pending.join().unwrap(),
            Err(Fault("Local engine is stopping"))
        ));
        let after = serde_json::to_value(controller.lock().unwrap().snapshot()).unwrap();
        assert_eq!(after, before);
    }
    #[tokio::test]
    async fn a_different_publish_name_cannot_supersede_an_active_route() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = Config::initial();
        let route = config
            .routes
            .iter_mut()
            .find(|route| route.id == "custom")
            .unwrap();
        route.enabled = true;
        route.upstream_url = "rtmp://127.0.0.1:1/test".into();
        let mut controller = open_delay_core::Controller::new(config.clone()).unwrap();
        let generation = controller.connect("custom").unwrap();
        let (events, _) = tokio::sync::broadcast::channel(8);
        let (wake, _) = tokio::sync::watch::channel(0);
        let service = Service {
            controller: Arc::new(Mutex::new(controller)),
            history: Arc::new(
                History::new(
                    DiskHistory::new(directory.path().join("history.ring"), 1024 * 1024, 1024)
                        .unwrap(),
                )
                .unwrap(),
            ),
            token: Arc::new("local-test".into()),
            config_path: Arc::new(directory.path().join("config.json")),
            ui_dir: Arc::new(directory.path().into()),
            events,
            wake,
            shutdown: CancellationToken::new(),
            api_port: 1,
            rtmp_port: 0,
            overlay: Arc::new(Mutex::new(
                crate::overlay::OverlayControl::load(directory.path().join("overlay.json"))
                    .unwrap(),
            )),
            diagnostics: Arc::new(Mutex::new(std::collections::VecDeque::new())),
        };
        let original_cancel = CancellationToken::new();
        let (commands, _) = command_channel();
        let digest: [u8; 32] = Sha256::digest(b"original-publish-name").into();
        let registry = Arc::new(Mutex::new(HashMap::from([(
            "custom".into(),
            SessionHandle {
                generation,
                commands,
                cancel: original_cancel.clone(),
                publish_digest: digest,
            },
        )])));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server_service = service.clone();
        let sessions = registry.clone();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            publisher(socket, server_service, sessions, None).await
        });
        let mut socket = TcpStream::connect(address).await.unwrap();
        rtmp::client_handshake(&mut socket).await.unwrap();
        let (read, write_half) = socket.into_split();
        let mut reader = ChunkReader::new(read);
        let mut writer = ChunkWriter::new(write_half);
        write(
            &mut writer,
            &rtmp::command_message(
                "connect",
                1.0,
                0,
                vec![Value::object([("app", Value::String("custom".into()))])],
            )
            .unwrap(),
        )
        .await
        .unwrap();
        loop {
            let message = timeout(Duration::from_secs(2), reader.read_message())
                .await
                .unwrap()
                .unwrap();
            if message.type_id == rtmp::COMMAND_AMF0
                && amf0::command(&message).unwrap().name == "_result"
            {
                break;
            }
        }
        write(
            &mut writer,
            &rtmp::command_message("createStream", 2.0, 0, vec![Value::Null]).unwrap(),
        )
        .await
        .unwrap();
        loop {
            let message = timeout(Duration::from_secs(2), reader.read_message())
                .await
                .unwrap()
                .unwrap();
            if message.type_id == rtmp::COMMAND_AMF0
                && amf0::command(&message).unwrap().transaction_id == 2.0
            {
                break;
            }
        }
        write(
            &mut writer,
            &rtmp::command_message(
                "publish",
                0.0,
                1,
                vec![
                    Value::Null,
                    Value::String("different-publish-name".into()),
                    Value::String("live".into()),
                ],
            )
            .unwrap(),
        )
        .await
        .unwrap();
        let message = timeout(Duration::from_secs(2), reader.read_message())
            .await
            .unwrap()
            .unwrap();
        let command = amf0::command(&message).unwrap();
        assert_eq!(
            command
                .arguments
                .get(1)
                .and_then(|value| value.get("code"))
                .and_then(Value::as_str),
            Some("NetStream.Publish.BadName")
        );
        assert!(timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap()
            .is_err());
        let status = service.controller.lock().unwrap().snapshot();
        let route = status
            .routes
            .iter()
            .find(|route| route.id == "custom")
            .unwrap();
        assert_eq!(route.generation, generation);
        assert!(route.is_connected);
        assert!(!original_cancel.is_cancelled());
        assert!(same_publish_name(
            &registry.lock().unwrap()["custom"].publish_digest,
            &digest
        ));
        assert!(!same_publish_name(
            &digest,
            &Sha256::digest(b"different-publish-name").into()
        ));
    }
    #[test]
    fn segment_anchor_preserves_whole_frame_spacing_and_shared_av_clock() {
        let tick = |ms: u64| (ms * 30 + 500) / 1000;
        let mut state = Playback::new();
        state.cursor = Some(100);
        state.last_output = 8028;
        // Frame 240 of a 30fps source; audio ran 28 ms further.
        state.last_by_type.insert(rtmp::VIDEO, 8000);
        state.last_by_type.insert(rtmp::AUDIO, 8028);
        let mut video = TrackCadence::default();
        for source in [0, 33, 67, 100, 133, 167] {
            video.observe(source);
        }
        let mut audio = TrackCadence::default();
        for source in [0, 21, 43, 64, 85, 107] {
            audio.observe(source);
        }
        let cadence = HashMap::from([(rtmp::VIDEO, video), (rtmp::AUDIO, audio)]);
        let next = state.next_anchor(&cadence, 0);
        assert!(next >= state.last_by_type[&rtmp::AUDIO] + 22);
        // Whole frames past the last video frame, not audio-clock driven:
        // the former anchor 8050 sat half a frame off the grid, and a frame
        // 33 ms later then fell on the same 1/30 s tick (`392 >= 392`).
        assert_eq!(tick(8050), tick(8050 + 33));
        assert_eq!(next, 8067);
        assert_eq!(tick(next), tick(8000) + 2);
        assert_ne!(tick(next), tick(next + 33));
        assert_eq!(Playback::new().next_anchor(&cadence, 0), 0);

        // F1: the old segment stopped mid-GOP after a P-frame shown 134 ms
        // after its DTS; a keyframe with a 67 ms reorder offset must present
        // one frame after it, not at 8067 + 67 = 8134 (duplicate PTS).
        state.last_video_pts = Some(8134);
        let next = state.next_anchor(&cadence, 67);
        assert_eq!(next, 8100);
        assert_eq!(tick(next + 67), tick(8134) + 1);
    }
    #[test]
    fn segment_mapping_never_repeats_a_track_dts() {
        // Keyframe at source 1000 anchored at output 5000.
        let map = |source, coded, last| output_timestamp(1000, 5000, source, coded, last);
        assert_eq!(map(1021, true, Some(4990)), Some(5021));
        // Audio older than the keyframe but sent after it is dropped instead
        // of being stacked on the anchor (two such packets shared its DTS).
        assert_eq!(map(979, true, Some(4990)), None);
        assert_eq!(map(958, true, None), None);
        assert_eq!(map(1000, true, Some(4990)), Some(5000));
        // Metadata keeps the former clamping.
        assert_eq!(map(979, false, Some(4990)), Some(5000));
        assert_eq!(map(1001, false, Some(5003)), Some(5003));
        assert_eq!(composition_offset(rtmp::VIDEO, &[0x27, 1, 0, 0, 67]), 67);
        assert_eq!(
            composition_offset(rtmp::VIDEO, &[0x27, 1, 0xff, 0xff, 0xdf]),
            -33
        );
        assert_eq!(composition_offset(rtmp::VIDEO, &[0x17, 0, 0, 0, 67]), 0);
        assert_eq!(composition_offset(rtmp::AUDIO, &[0xaf, 1, 0, 0, 67]), 0);
    }
    #[test]
    fn timestamp_wrap_and_audio_video_interleave_preserve_source_clock() {
        let mut clock = SourceClock::default();
        assert_eq!(clock.unwrap(0xfffffff0).unwrap(), 0xfffffff0);
        assert_eq!(clock.unwrap(5).unwrap(), (1u64 << 32) + 5);
        assert_eq!(clock.unwrap(3).unwrap(), (1u64 << 32) + 3);
        assert_eq!(clock.unwrap(0xfffffff5).unwrap(), 0xfffffff5);
        assert_eq!(clock.unwrap(20).unwrap(), (1u64 << 32) + 20);
    }
    #[test]
    fn unsupported_codec_and_enhanced_headers_are_explicit_errors() {
        let message = |kind, payload: Vec<u8>| Message {
            csid: 6,
            timestamp: 0,
            type_id: kind,
            stream_id: 1,
            payload: payload.into(),
        };
        assert!(classify(&message(rtmp::VIDEO, vec![0x1c, 1, 0, 0, 0])).is_err());
        assert!(classify(&message(rtmp::VIDEO, vec![0x91, 0, 0, 0, 0])).is_err());
        assert!(classify(&message(rtmp::AUDIO, vec![0x2f, 0])).is_err());
        assert_eq!(
            classify(&message(rtmp::VIDEO, vec![0x17, 1, 0, 0, 0])).unwrap(),
            (false, true)
        );
    }
    #[test]
    fn newer_live_action_replaces_queued_seek_without_implicit_toggle() {
        let mut state = Playback::new();
        state
            .command(
                TimelineAction {
                    route_id: "r".into(),
                    generation: 1,
                    revision: 1,
                    kind: TimelineActionKind::Seek {
                        target_source_ms: 1000,
                        requested_delay_ms: 15000,
                    },
                },
                16000,
            )
            .unwrap();
        state
            .command(
                TimelineAction {
                    route_id: "r".into(),
                    generation: 1,
                    revision: 2,
                    kind: TimelineActionKind::Live,
                },
                17000,
            )
            .unwrap();
        assert!(matches!(
            state.pending,
            Some(Pending::Live {
                after: 17000,
                revision: 2,
                ..
            })
        ));
    }
    #[tokio::test]
    async fn upstream_publish_negotiates_nondefault_stream_id_and_fragmented_connect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            rtmp::server_handshake(&mut stream).await.unwrap();
            let (read, write_half) = stream.into_split();
            let mut reader = ChunkReader::new(read);
            let mut writer = ChunkWriter::new(write_half);
            let connect = reader.read_message().await.unwrap();
            assert!(connect.payload.len() > 128);
            let command = amf0::command(&connect).unwrap();
            assert_eq!(command.name, "connect");
            assert_eq!(
                command.arguments[0].get("app").and_then(Value::as_str),
                Some("test/nested")
            );
            write(
                &mut writer,
                &rtmp::connect_result(command.transaction_id).unwrap(),
            )
            .await
            .unwrap();
            loop {
                let message = reader.read_message().await.unwrap();
                if !matches!(message.type_id, rtmp::COMMAND_AMF0 | rtmp::COMMAND_AMF3) {
                    continue;
                }
                let command = amf0::command(&message).unwrap();
                if matches!(command.name.as_str(), "releaseStream" | "FCPublish") {
                    write(
                        &mut writer,
                        &rtmp::command_message(
                            "_error",
                            command.transaction_id,
                            0,
                            vec![Value::Null],
                        )
                        .unwrap(),
                    )
                    .await
                    .unwrap();
                }
                if command.name == "FCPublish" {
                    write(
                        &mut writer,
                        &Message {
                            csid: 3,
                            timestamp: 0,
                            type_id: rtmp::COMMAND_AMF0,
                            stream_id: 0,
                            payload: amf0::encode(&[Value::String("onFCPublish".into())])
                                .unwrap()
                                .into(),
                        },
                    )
                    .await
                    .unwrap();
                }
                if command.name == "createStream" {
                    write(
                        &mut writer,
                        &rtmp::create_stream_result(command.transaction_id, 7).unwrap(),
                    )
                    .await
                    .unwrap();
                }
                if command.name == "publish" {
                    assert_eq!(message.stream_id, 7);
                    assert_eq!(command.arguments[1].as_str(), Some("test-key?temporary=1"));
                    write(
                        &mut writer,
                        &rtmp::on_status(7, "NetStream.Publish.Start", "Ready").unwrap(),
                    )
                    .await
                    .unwrap();
                    break;
                }
            }
            let packet = reader.read_message().await.unwrap();
            assert_eq!(packet.stream_id, 7);
            assert_eq!(packet.payload[..], [0x17, 1, 0, 0, 0, 42]);
        });
        let route = Route {
            id: "test".into(),
            name: "Test".into(),
            platform: "custom".into(),
            local_app: "test".into(),
            upstream_url: format!("rtmp://127.0.0.1:{port}/test/nested"),
            enabled: true,
            include_in_group: true,
        };
        let mut upstream = connect_upstream(&route, "test-key?temporary=1")
            .await
            .unwrap();
        assert_eq!(upstream.stream_id, 7);
        write(
            &mut upstream.writer,
            &Message {
                csid: 6,
                timestamp: 0,
                type_id: rtmp::VIDEO,
                stream_id: upstream.stream_id,
                payload: vec![0x17, 1, 0, 0, 0, 42].into(),
            },
        )
        .await
        .unwrap();
        server.await.unwrap();
    }

    fn fault_service(directory: &Path) -> Service {
        let mut config = Config::initial();
        let route = config
            .routes
            .iter_mut()
            .find(|route| route.id == "custom")
            .unwrap();
        route.enabled = true;
        route.upstream_url = "rtmp://127.0.0.1:1/test".into();
        let (events, _) = tokio::sync::broadcast::channel(8);
        let (wake, _) = tokio::sync::watch::channel(0);
        Service {
            controller: Arc::new(Mutex::new(
                open_delay_core::Controller::new(config).unwrap(),
            )),
            history: Arc::new(
                History::new(
                    DiskHistory::new(directory.join("history.ring"), 8 * 1024 * 1024, 4096)
                        .unwrap(),
                )
                .unwrap(),
            ),
            token: Arc::new("local-test".into()),
            config_path: Arc::new(directory.join("config.json")),
            ui_dir: Arc::new(directory.into()),
            events,
            wake,
            shutdown: CancellationToken::new(),
            api_port: 1,
            rtmp_port: 0,
            overlay: Arc::new(Mutex::new(
                crate::overlay::OverlayControl::load(directory.join("overlay.json")).unwrap(),
            )),
            diagnostics: Arc::new(Mutex::new(std::collections::VecDeque::new())),
        }
    }

    fn diagnostics(service: &Service, level: &str) -> Vec<String> {
        service
            .diagnostics
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.level == level)
            .map(|entry| entry.message.clone())
            .collect()
    }

    /// Append a decodable AVC session: configuration plus one keyframe per timestamp.
    fn seed_keyframes(service: &Service, generation: u64, timestamps: &[u64]) {
        let mut history = service.history.index().unwrap();
        history
            .append(
                "custom",
                generation,
                0,
                rtmp::VIDEO,
                6,
                1,
                &[0x17, 0, 0, 0, 0, 1],
                false,
                true,
            )
            .unwrap();
        for timestamp in timestamps {
            history
                .append(
                    "custom",
                    generation,
                    *timestamp,
                    rtmp::VIDEO,
                    6,
                    1,
                    &[0x17, 1, 0, 0, 0, 2],
                    true,
                    false,
                )
                .unwrap();
        }
    }

    struct FlakyIngest {
        inner: TcpListener,
        failures: std::sync::atomic::AtomicUsize,
    }
    impl Ingest for FlakyIngest {
        async fn accept_socket(&self) -> std::io::Result<TcpStream> {
            use std::sync::atomic::Ordering;
            if self
                .failures
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return Err(std::io::Error::other("injected accept failure"));
            }
            self.inner.accept_socket().await
        }
    }

    #[tokio::test]
    async fn transient_accept_errors_do_not_stop_the_ingest() {
        let directory = tempfile::tempdir().unwrap();
        let service = fault_service(directory.path());
        let inner = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = inner.local_addr().unwrap();
        let server = tokio::spawn(serve_ingest(
            FlakyIngest {
                inner,
                failures: 3.into(),
            },
            service.clone(),
            is_loopback_peer,
        ));
        let mut socket = TcpStream::connect(address).await.unwrap();
        timeout(Duration::from_secs(3), rtmp::client_handshake(&mut socket))
            .await
            .expect("ingest must still answer after transient accept errors")
            .expect("ingest handshake");
        assert!(!server.is_finished());
        assert!(diagnostics(&service, "warning")
            .iter()
            .any(|message| message.contains("accept")));
        service.shutdown.cancel();
        timeout(Duration::from_secs(15), server)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn a_full_command_queue_is_coalesced_without_cancelling_the_session() {
        let (commands, mut receiver) = command_channel();
        let cancel = CancellationToken::new();
        let sessions: Sessions = Arc::new(Mutex::new(HashMap::from([(
            "custom".into(),
            SessionHandle {
                generation: 3,
                commands,
                cancel: cancel.clone(),
                publish_digest: [0; 32],
            },
        )])));
        let actions = (1..=100)
            .map(|revision| TimelineAction {
                route_id: "custom".into(),
                generation: 3,
                revision,
                kind: TimelineActionKind::Seek {
                    target_source_ms: revision * 10,
                    requested_delay_ms: 1000,
                },
            })
            .collect();
        dispatch_actions(&sessions, actions).unwrap();
        assert!(
            !cancel.is_cancelled(),
            "a command burst must not disconnect OBS"
        );
        let latest = next_command(&mut receiver).expect("latest action delivered");
        assert_eq!(latest.revision, 100);
        assert!(next_command(&mut receiver).is_none());
    }

    #[test]
    fn initial_output_starts_at_the_most_recent_keyframe() {
        let directory = tempfile::tempdir().unwrap();
        let service = fault_service(directory.path());
        seed_keyframes(&service, 1, &[0, 1000, 2000, 3000]);
        let (selected, reanchor) =
            select_packet(&service, "custom", 1, &Playback::new(), 3000).unwrap();
        assert!(reanchor);
        assert_eq!(selected.unwrap().timestamp_ms, 3000);
    }

    #[test]
    fn reconnect_before_first_output_restores_a_fresh_transition() {
        let mut state = Playback::new();
        state.pending = None;
        state.resume_after_connect(9000);
        assert!(matches!(state.pending, Some(Pending::Initial)));
        state.pending = Some(Pending::Seek {
            target: 1000,
            revision: 4,
            requested_delay: 5000,
        });
        state.resume_after_connect(30_000);
        assert!(matches!(
            state.pending,
            Some(Pending::Seek {
                target: 25_000,
                revision: 4,
                requested_delay: 5000
            })
        ));
    }

    struct BrokenWire;
    impl AsyncRead for BrokenWire {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Pending
        }
    }
    impl AsyncWrite for BrokenWire {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn transport_failure_while_reanchoring_keeps_the_pending_transition() {
        let directory = tempfile::tempdir().unwrap();
        let service = fault_service(directory.path());
        seed_keyframes(&service, 1, &[0, 1000]);
        let media = Arc::new(Mutex::new(SessionMedia {
            configs: HashMap::from([(
                rtmp::VIDEO,
                Message {
                    csid: 6,
                    timestamp: 0,
                    type_id: rtmp::VIDEO,
                    stream_id: 1,
                    payload: vec![0x17, 0, 0, 0, 0, 1].into(),
                },
            )]),
            latest_source: 1000,
            received_media: true,
            ..SessionMedia::default()
        }));
        let wire: Wire = Box::new(BrokenWire);
        let (read, write_half) = tokio::io::split(wire);
        let mut upstream = Upstream {
            reader: ChunkReader::new(read),
            writer: ChunkWriter::new(write_half),
            stream_id: 1,
            ack: rtmp::AckTracker::new(ACK_WINDOW),
        };
        let (_commands, mut receiver) = command_channel();
        let mut state = Playback::new();
        let route = service
            .controller
            .lock()
            .unwrap()
            .config()
            .routes
            .iter()
            .find(|route| route.id == "custom")
            .unwrap()
            .clone();
        let result = timeout(
            Duration::from_secs(2),
            play_connected(
                &service,
                &route,
                1,
                &media,
                &Arc::new(Notify::new()),
                &mut receiver,
                &CancellationToken::new(),
                &mut upstream,
                &mut state,
            ),
        )
        .await
        .unwrap();
        assert!(matches!(
            result,
            Err(PlaybackFailure::Upstream(Fault(UPSTREAM_TRANSPORT_FAILED)))
        ));
        assert!(state.cursor.is_none());
        assert!(
            state.pending.is_some(),
            "a failed first write must keep the transition for the reconnect"
        );
    }

    #[test]
    fn upstream_rejections_are_distinct_from_transport_failures() {
        let rejected = upstream_status_fault("error", "NetStream.Publish.BadName").unwrap();
        assert_eq!(rejected.0, UPSTREAM_REJECTED);
        assert_ne!(rejected.0, UPSTREAM_TRANSPORT_FAILED);
        assert!(upstream_status_fault("status", "NetStream.Publish.Start").is_none());
    }

    #[test]
    fn source_clock_clamps_pre_zero_timestamps_at_epoch_zero() {
        let mut clock = SourceClock::default();
        assert_eq!(clock.unwrap(5).unwrap(), 5);
        // A slightly negative encoder timestamp is not a pre-wrap packet.
        assert_eq!(clock.unwrap(0xffff_fff0).unwrap(), 0);
        assert_eq!(clock.unwrap(40).unwrap(), 40);
    }

    #[test]
    fn ipv6_upstream_host_is_resolved_without_brackets() {
        let url = url::Url::parse("rtmp://[::1]:1935/live").unwrap();
        assert_eq!(upstream_host(&url).unwrap(), "::1");
        let url = url::Url::parse("rtmps://live.example.com/app").unwrap();
        assert_eq!(upstream_host(&url).unwrap(), "live.example.com");
    }

    #[tokio::test]
    async fn ipv6_upstream_connects_to_a_bracketed_url() {
        let Ok(listener) = TcpListener::bind("[::1]:0").await else {
            eprintln!("IPv6 loopback unavailable; skipped");
            return;
        };
        let port = listener.local_addr().unwrap().port();
        let accepted = tokio::spawn(async move { listener.accept().await.map(|_| ()) });
        let route = Route {
            id: "test".into(),
            name: "Test".into(),
            platform: "custom".into(),
            local_app: "test".into(),
            upstream_url: format!("rtmp://[::1]:{port}/live"),
            enabled: true,
            include_in_group: true,
        };
        let _ = timeout(Duration::from_secs(3), connect_upstream(&route, "k")).await;
        timeout(Duration::from_secs(1), accepted)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn output_task_panic_is_recorded() {
        let directory = tempfile::tempdir().unwrap();
        let service = fault_service(directory.path());
        let output = tokio::spawn(async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            panic!("injected playback panic");
        });
        stop_output(&service, "custom", output).await;
        assert!(diagnostics(&service, "error")
            .iter()
            .any(|message| message.contains("custom") && message.contains("panic")));
    }

    #[test]
    fn poisoned_controller_is_recovered_and_reported() {
        let directory = tempfile::tempdir().unwrap();
        let service = fault_service(directory.path());
        let controller = service.controller.clone();
        let _ = std::thread::spawn(move || {
            let _guard = controller.lock().unwrap();
            panic!("poison controller for test");
        })
        .join();
        // S4: the poisoned controller is recovered, not skipped, and the
        // degraded state is reported.
        recovering(&service, "custom", 1, UPSTREAM_TRANSPORT_FAILED);
        assert!(diagnostics(&service, "warning")
            .iter()
            .any(|message| message.contains("custom") && message.contains("reconnecting")));
        assert!(diagnostics(&service, "error")
            .iter()
            .any(|message| message.contains("internal panic")));
        assert!(service.degraded_reason().is_some());
    }
}
