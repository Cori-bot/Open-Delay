//! Independent RTMP ingest, upstream publication and disk-backed playback.
//! Raw connect/publish values and upstream errors are deliberately never logged.
use crate::{Error, Service};
use bytes::Bytes;
use open_delay_core::{
    Config, DiskHistory, HistoryError, HistoryReader, HistoryWriter, MediaProgress, MirrorStatus,
    MirrorTarget, PacketMeta, PendingWrite, Route, TimelineAction, TimelineActionKind,
};
use open_delay_rtmp::{
    self as rtmp,
    amf0::{self, Value},
    ChunkReader, ChunkWriter, Message,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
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
    sync::{oneshot, watch, Notify, Semaphore},
    task::JoinSet,
    time::{timeout, Instant},
};
use tokio_util::sync::CancellationToken;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const PUBLISHER_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CONTEXT_BYTES: usize = 1024 * 1024;
/// Retained versions of one context; older ones are pruned with the
/// history they belong to.
const MAX_CONTEXT_VERSIONS: usize = 32;
/// Context bytes retained per session, all tracks and versions.
const MAX_RETAINED_CONTEXT_BYTES: usize = 8 * 1024 * 1024;
/// Distinct trackIds per message type and session (OBS: up to 5
/// video renditions for Twitch Enhanced Broadcasting, up to 6 audio mixes).
const MAX_TRACKS_PER_TYPE: usize = 16;
const TOO_MANY_TRACKS: &str =
    "Too many media tracks: at most 16 audio and 16 video tracks per route";
const CONTEXT_BUDGET_EXCEEDED: &str =
    "Codec context budget exceeded: at most 8 MiB of codec configuration and metadata per route";
const MAX_PACKET_BYTES: usize = 8 * 1024 * 1024;
const PACKET_BUDGET_EXCEEDED: &str = "Media packet exceeds the bounded packet budget";
const ACK_WINDOW: u32 = 5_000_000;
/// Concurrent publisher connections per peer class (handshake included).
const LOOPBACK_PUBLISHERS: usize = 32;
const LAN_PUBLISHERS: usize = 8;
/// Connections one LAN address may hold before admission or while
/// publishing (OBS uses one per route).
const LAN_CONNECTIONS_PER_ADDRESS: usize = 2;
/// A LAN peer must finish handshake, connect and publish within this.
const LAN_SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// Loopback peers keep the longer setup window after the handshake.
const LOOPBACK_SETUP_TIMEOUT: Duration = Duration::from_secs(30);
const RETRY_SECONDS: [u64; 6] = [1, 2, 4, 8, 15, 30];
const UPSTREAM_TRANSPORT_FAILED: &str = "Upstream transport failed";
const UPSTREAM_REJECTED: &str = "Upstream publication was rejected or stopped";
/// Already logged by `record_lan_refusal`, with the per-address grouping.
const LAN_SECRET_REFUSED: &str = "LAN publisher refused: invalid LAN secret";
const UNKNOWN_LOCAL_APP: &str = "Unknown local application";

/// `message` is a fixed text, except for the few faults naming an offending
/// value (an unsupported FourCC); built with [`Fault()`] or [`Fault::owned`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fault {
    message: std::borrow::Cow<'static, str>,
}
/// Constructor kept in call form: every static fault reads `Fault("...")`.
#[allow(non_snake_case)]
const fn Fault(message: &'static str) -> Fault {
    Fault {
        message: std::borrow::Cow::Borrowed(message),
    }
}
impl Fault {
    fn owned(message: String) -> Self {
        Self {
            message: std::borrow::Cow::Owned(message),
        }
    }
}
impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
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
/// Hidden test seam: runs on the blocking pool before each history disk
/// read (e.g. to hold the read of a re-anchor keyframe).
#[doc(hidden)]
pub type ReadHook = Arc<dyn Fn(&PacketMeta) + Send + Sync>;

/// Hidden test seam: runs on the publisher task for each ingested media
/// message (route id, message), e.g. to inject a panic in one publisher.
#[doc(hidden)]
pub type MediaHook = fn(&str, &Message);
static MEDIA_HOOK: std::sync::OnceLock<MediaHook> = std::sync::OnceLock::new();
/// Installs the process-wide media hook once; later calls are ignored.
#[doc(hidden)]
pub fn set_media_hook(hook: MediaHook) {
    let _ = MEDIA_HOOK.set(hook);
}

/// Where the history reports failures nobody waits for (writer thread,
/// ring removal): `(level, message)`, normally `Service::record`.
pub type Reporter = Arc<dyn Fn(&str, &str) + Send + Sync>;
type SharedReporter = Arc<std::sync::OnceLock<Reporter>>;
fn report(reporter: &SharedReporter, level: &str, message: &str) {
    eprintln!("{message}");
    if let Some(reporter) = reporter.get() {
        reporter(level, message);
    }
}
/// The io cause of a history failure (kind and message, never a path).
fn history_cause(error: &HistoryError) -> String {
    match error {
        HistoryError::Io(error) => format!("{:?}: {error}", error.kind()),
        other => other.to_string(),
    }
}

/// Shared media history. The index lock only guards metadata: payloads are
/// written by one dedicated thread fed by a bounded queue (in ring order) and
/// read through a separate handle on the blocking pool, so a slow disk never
/// holds the lock or a runtime worker shared by every route.
pub struct History {
    queue: mpsc::Sender<PendingWrite>,
    queued_bytes: Arc<AtomicUsize>,
    queue_limit: usize,
    failed: Arc<AtomicBool>,
    /// Io cause of the first failed disk write.
    failure: Arc<Mutex<Option<String>>>,
    reporter: SharedReporter,
    reader: HistoryReader,
    index: Arc<Mutex<DiskHistory>>,
    read_hook: Option<ReadHook>,
    /// Joined on drop so the ring file is removed before the process exits.
    worker: Option<std::thread::JoinHandle<()>>,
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
        let failure = Arc::new(Mutex::new(None));
        let reporter: SharedReporter = Arc::default();
        let (queue, pending) = mpsc::channel();
        let worker = HistoryWorker {
            writer,
            hook,
            index: index.clone(),
            queued_bytes: queued_bytes.clone(),
            failed: failed.clone(),
            failure: failure.clone(),
            reporter: reporter.clone(),
        };
        let worker = std::thread::Builder::new()
            .name("open-delay-history-writer".into())
            .spawn(move || worker.run(pending))?;
        Ok(Self {
            queue,
            queued_bytes,
            queue_limit: queue_bytes,
            failed,
            failure,
            reporter,
            reader,
            index,
            read_hook: None,
            worker: Some(worker),
        })
    }
    #[doc(hidden)]
    pub fn set_read_hook(&mut self, hook: ReadHook) {
        self.read_hook = Some(hook);
    }
    /// Failures of the writer thread and of the shutdown are reported
    /// here as well as on stderr. The first reporter set is kept.
    pub fn set_reporter(&self, reporter: Reporter) {
        let _ = self.reporter.set(reporter);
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
    ) -> EngineResult<u64> {
        if self.failed.load(Ordering::SeqCst) {
            let cause = self
                .failure
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            return Err(match cause {
                Some(cause) => Fault::owned(format!("{HISTORY_WRITE_FAILED} ({cause})")),
                None => Fault(HISTORY_WRITE_FAILED),
            });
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
        let sequence = pending.meta.sequence;
        self.queue.send(pending).map_err(|_| {
            self.failed.store(true, Ordering::SeqCst);
            // The reservation is released like any refusal.
            release(Fault(HISTORY_WRITE_FAILED))
        })?;
        Ok(sequence)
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
        let hook = self.read_hook.clone();
        let bytes = tokio::task::spawn_blocking(move || {
            if let Some(hook) = hook {
                hook(&target);
            }
            reader.read(&target)
        })
        .await
        .map_err(|_| Fault("History read was interrupted"))?
        .map_err(|error| {
            Fault::owned(format!(
                "History disk read failed ({})",
                history_cause(&error)
            ))
        })?;
        // Bytes read while the packet was being overwritten are refused here.
        Ok(self
            .index()?
            .commit_read(&meta, bytes)
            .map_err(|_| Fault(MEDIA_EXPIRED))?
            .payload)
    }
    /// Disk ring use and payload bytes waiting for the writer (C-8). `None`
    /// once a panic poisoned the index: no value is made up.
    pub fn usage(&self) -> Option<crate::metrics::HistoryUsage> {
        let index = self.index.lock().ok()?;
        Some(crate::metrics::HistoryUsage {
            used_bytes: index.used_bytes(),
            capacity_bytes: index.capacity(),
            write_queue_bytes: self.queued_bytes.load(Ordering::SeqCst) as u64,
            write_queue_limit_bytes: self.queue_limit as u64,
        })
    }
}

impl History {
    /// Closes the write queue and waits for the writer thread, which
    /// releases its share of the index, so the ring file is removed when this
    /// returns. Blocking: call it off the runtime workers (`spawn_blocking`).
    #[doc(hidden)]
    pub fn close(mut self) {
        self.finish(true);
    }
    fn finish(&mut self, wait: bool) {
        drop(std::mem::replace(&mut self.queue, mpsc::channel().0));
        let Some(worker) = self.worker.take() else {
            return;
        };
        // Never wait for the disk on a runtime thread. The writer drains
        // its queue, then drops the last share of the index, which removes
        // the ring file; `RunningService::stop` waits for it with `close`.
        if (wait || tokio::runtime::Handle::try_current().is_err()) && worker.join().is_err() {
            report(
                &self.reporter,
                "error",
                "History writer thread panicked; media written after the panic may be missing",
            );
        }
    }
}

impl Drop for History {
    fn drop(&mut self) {
        self.finish(false);
    }
}

struct HistoryWorker {
    writer: HistoryWriter,
    hook: Option<WriteHook>,
    index: Arc<Mutex<DiskHistory>>,
    queued_bytes: Arc<AtomicUsize>,
    failed: Arc<AtomicBool>,
    failure: Arc<Mutex<Option<String>>>,
    reporter: SharedReporter,
}
impl HistoryWorker {
    /// Ends when the `History` (the only sender) is dropped.
    fn run(self, pending: mpsc::Receiver<PendingWrite>) {
        let mut poison_reported = false;
        for write in pending {
            if let Some(hook) = &self.hook {
                hook(&write.meta);
            }
            match self.writer.write(&write) {
                Ok(()) => {
                    // A poisoned index already stops every route explicitly.
                    if let Ok(mut index) = self.index.lock() {
                        index.finish_append(&write);
                    } else if !poison_reported {
                        poison_reported = true;
                        report(
                            &self.reporter,
                            "error",
                            "History index unavailable after an internal panic; written media is no longer indexed",
                        );
                    }
                }
                Err(error) => {
                    // The payload stays in memory (still readable); new media is
                    // refused with an explicit error instead of being lost.
                    let mut failure = self
                        .failure
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if failure.is_none() {
                        let cause = history_cause(&error);
                        report(
                            &self.reporter,
                            "error",
                            &format!("{HISTORY_WRITE_FAILED} ({cause})"),
                        );
                        *failure = Some(cause);
                    }
                    drop(failure);
                    self.failed.store(true, Ordering::SeqCst);
                }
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
    serve_ingest(listener, service, classify_peer).await
}

/// How the ingest treats a peer before any byte is read from it.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerClass {
    /// OBS on this machine: its own pool, no LAN secret.
    Loopback,
    /// A private-network peer: LAN secret, per-address cap, short setup.
    Lan,
    /// Any other address (public interface, VPN, CGNAT): refused at once.
    Public,
}

/// Test seam: `classify` decides how each peer is treated, so LAN admission
/// is testable on a machine without a LAN address.
#[doc(hidden)]
pub async fn serve_with_peer_classifier(
    listener: TcpListener,
    service: Service,
    classify: fn(std::net::IpAddr) -> PeerClass,
) {
    serve_ingest(listener, service, classify).await
}

/// Loopback, then private IPv4 (RFC 1918) and IPv4 link-local
/// (169.254/16, a direct cable without DHCP). CGNAT (100.64/10) is shared
/// address space of an ISP or of a mesh VPN (Tailscale), not a local
/// network: refused. IPv6 is refused too: the listener binds IPv4 only.
#[doc(hidden)]
pub fn classify_peer(ip: std::net::IpAddr) -> PeerClass {
    let ip = ip.to_canonical();
    if ip.is_loopback() {
        return PeerClass::Loopback;
    }
    match ip {
        std::net::IpAddr::V4(v4) if v4.is_private() || v4.is_link_local() => PeerClass::Lan,
        _ => PeerClass::Public,
    }
}

type AddressCounts = Arc<Mutex<HashMap<std::net::IpAddr, usize>>>;

/// One of the `LAN_CONNECTIONS_PER_ADDRESS` places of a LAN address
/// before admission, released once the peer publishes or the task ends.
struct AddressSlot {
    counts: AddressCounts,
    ip: std::net::IpAddr,
}
impl AddressSlot {
    fn take(counts: &AddressCounts, ip: std::net::IpAddr) -> Option<Self> {
        let mut map = counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = map.entry(ip).or_insert(0);
        if *count >= LAN_CONNECTIONS_PER_ADDRESS {
            return None;
        }
        *count += 1;
        Some(Self {
            counts: counts.clone(),
            ip,
        })
    }
}
impl Drop for AddressSlot {
    fn drop(&mut self) {
        let mut map = self
            .counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = map.get_mut(&self.ip) {
            *count -= 1;
            if *count == 0 {
                map.remove(&self.ip);
            }
        }
    }
}

pub(crate) async fn serve_ingest<L: Ingest>(
    listener: L,
    service: Service,
    classify: fn(std::net::IpAddr) -> PeerClass,
) {
    let sessions: Sessions = Arc::new(Mutex::new(HashMap::new()));
    // Separate pools, so idle LAN sockets never take a place of local OBS.
    let loopback_permits = Arc::new(Semaphore::new(LOOPBACK_PUBLISHERS));
    let lan_permits = Arc::new(Semaphore::new(LAN_PUBLISHERS));
    let per_address = Arc::new(Mutex::new(HashMap::new()));
    let mut tasks = JoinSet::new();
    let mut dispatcher = tokio::time::interval(Duration::from_millis(20));
    dispatcher.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_accept_warning: Option<Instant> = None;
    // Per pool (loopback, LAN), start of the logging window and the
    // refusals left out of it.
    let mut pool_full: [Option<(Instant, u32)>; 2] = [None, None];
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
                let ip=peer.ip();
                let class=classify(ip);
                if class==PeerClass::Public {
                    // Closed before any byte is read.
                    drop(socket);
                    service.record_lan_refusal(ip,crate::LanRefusal::NotPrivate);
                    continue;
                }
                let lan_peer=(class==PeerClass::Lan).then_some(ip);
                let address_slot=match lan_peer {
                    Some(ip)=>match AddressSlot::take(&per_address,ip) {
                        Some(slot)=>Some(slot),
                        None=>{
                            drop(socket);
                            service.record_lan_refusal(ip,crate::LanRefusal::TooManyConnections);
                            continue;
                        }
                    },
                    None=>None,
                };
                let pool=if lan_peer.is_some() {&lan_permits} else {&loopback_permits};
                let Ok(permit)=pool.clone().try_acquire_owned() else {
                    drop(socket);
                    note_pool_full(&service,&mut pool_full[usize::from(lan_peer.is_some())],lan_peer.is_some());
                    continue;
                };
                let child=service.clone();let registry=sessions.clone();
                tasks.spawn(async move {
                    let _permit=permit;
                    let mut admitted=false;
                    // Failures after admission are logged by the
                    // publisher cleanup; those before it are logged here.
                    if let Err(fault)=publisher(socket,child.clone(),registry,lan_peer,address_slot,&mut admitted).await {
                        if !admitted && fault.message!=LAN_SECRET_REFUSED {
                            child.record_publisher_failure(ip,&fault.message);
                        }
                    }
                });
            }
            _=dispatcher.tick()=>{
                // A poisoned controller is recovered (and reported as degraded)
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
            joined=tasks.join_next(), if !tasks.is_empty()=>{
                // The route of a panicked publisher is already released
                // by its cleanup guard; the panic itself is never silent.
                if let Some(Err(error))=joined {
                    if error.is_panic() {
                        service.record("error","RTMP publisher task panicked; its route was released");
                    }
                }
            }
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

/// A refused connection of a full publisher pool, logged at most once
/// per `LAN_REFUSAL_WINDOW` and pool; the next entry counts those left out.
fn note_pool_full(service: &Service, window: &mut Option<(Instant, u32)>, lan: bool) {
    if let Some((start, left_out)) = window {
        if start.elapsed() < crate::LAN_REFUSAL_WINDOW {
            *left_out = left_out.saturating_add(1);
            return;
        }
    }
    let left_out = window.map_or(0, |(_, left_out)| left_out);
    *window = Some((Instant::now(), 0));
    let mut message = format!(
        "Publisher refused: too many simultaneous connections ({})",
        if lan { "LAN" } else { "loopback" }
    );
    if left_out > 0 {
        message.push_str(&format!(" ({left_out} more were not logged)"));
    }
    service.record("warning", &message);
}

/// A media track: RTMP message type and E-RTMP trackId (0 for legacy and
/// single-track messages: the spec's default track).
type TrackKey = (u8, u8);
/// A retained context: track and what it configures.
type ContextKey = (u8, u8, Slot);

/// What a retained context message configures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Slot {
    /// AMF data (onMetaData).
    Data,
    /// Decoder configuration: AVC/AAC sequence header, E-RTMP SequenceStart.
    Decoder,
    /// E-RTMP audio MultichannelConfig.
    Multichannel,
    /// E-RTMP video Metadata (HDR colorInfo).
    Metadata,
}

#[derive(Default)]
struct SessionMedia {
    /// Every retained context per (type, track, slot) with the history
    /// sequence it was ingested at, oldest first. A re-anchor replays the
    /// one valid at the resumption keyframe, never a later one.
    contexts: HashMap<ContextKey, VecDeque<(u64, Message)>>,
    /// Payload bytes held by `contexts` (each entry counted).
    context_bytes: usize,
    /// Every (type, trackId) seen this session.
    tracks: std::collections::HashSet<TrackKey>,
    /// Video track whose keyframes anchor seeks: the lowest trackId with a
    /// decoder configuration, i.e. the default track 0 whenever present.
    reference_video: Option<u8>,
    /// An E-RTMP Multitrack message was received (capsEx Multitrack).
    multitrack: bool,
    /// FourCCs of received coded media, including self-describing
    /// audio codecs sent without a SequenceStart (known FourCCs only).
    coded_fourccs: Vec<[u8; 4]>,
    latest_source: u64,
    bytes_received: u64,
    bytes_sent: u64,
    output_source: Option<u64>,
    received_media: bool,
    publisher_closed: bool,
    cadence: HashMap<TrackKey, TrackCadence>,
    output_sequence: Option<u64>,
    /// Live encoder diagnostics (contract K5).
    probe: crate::diagnostics::StreamProbe,
}
impl SessionMedia {
    /// Contexts valid at history `sequence` (per key, the latest ingested
    /// before it), in source order; one Multitrack message configuring
    /// several tracks appears once.
    fn contexts_at(&self, sequence: u64) -> Vec<(u64, Message)> {
        let mut chosen: Vec<(u64, Message)> = self
            .contexts
            .values()
            .filter_map(|list| list.iter().rev().find(|(at, _)| *at < sequence).cloned())
            .collect();
        chosen.sort_by_key(|(at, _)| *at);
        chosen.dedup_by_key(|(at, _)| *at);
        chosen
    }
    /// Forgets contexts superseded before `oldest`, the first retained
    /// history sequence: no re-anchor can select them any more.
    fn prune_contexts(&mut self, oldest: u64) {
        for list in self.contexts.values_mut() {
            while list.len() > 1 && list[1].0 <= oldest {
                if let Some((_, gone)) = list.pop_front() {
                    self.context_bytes -= gone.payload.len();
                }
            }
        }
    }
    /// Bytes `retain_context` would add for this message (versions evicted
    /// at `MAX_CONTEXT_VERSIONS` are not deducted: an upper bound).
    fn context_growth(&self, message: &Message, header: &MediaHeader) -> usize {
        header
            .tracks
            .iter()
            .filter(|track| {
                self.contexts
                    .get(&(message.type_id, track.id, header.slot))
                    .and_then(VecDeque::back)
                    .is_none_or(|(_, last)| last.payload != message.payload)
            })
            .map(|_| message.payload.len())
            .sum()
    }
    /// Keeps a new context version beside the previous ones with its
    /// history position. SEC10: the payload is copied into its own buffer,
    /// so a retained context never keeps alive the larger buffer it was
    /// sliced from (an Aggregate, or a grown chunk assembly buffer).
    fn retain_context(&mut self, sequence: u64, message: &Message, header: &MediaHeader) {
        let mut owned: Option<Message> = None;
        for track in &header.tracks {
            let list = self
                .contexts
                .entry((message.type_id, track.id, header.slot))
                .or_default();
            if list
                .back()
                .is_some_and(|(_, last)| last.payload == message.payload)
            {
                continue;
            }
            let retained = owned
                .get_or_insert_with(|| Message {
                    payload: Bytes::copy_from_slice(&message.payload),
                    ..message.clone()
                })
                .clone();
            self.context_bytes += retained.payload.len();
            list.push_back((sequence, retained));
            // Bounded even if a publisher changes its configuration
            // faster than the history window expires.
            if list.len() > MAX_CONTEXT_VERSIONS {
                if let Some((_, gone)) = list.pop_front() {
                    self.context_bytes -= gone.payload.len();
                }
            }
        }
    }
    /// Registers the tracks of a message; a new track beyond
    /// `MAX_TRACKS_PER_TYPE` for its message type is refused.
    fn admit_tracks(&mut self, type_id: u8, tracks: &[TrackInfo]) -> EngineResult<()> {
        for track in tracks {
            let key = (type_id, track.id);
            if self.tracks.contains(&key) {
                continue;
            }
            if self.tracks.iter().filter(|(t, _)| *t == type_id).count() >= MAX_TRACKS_PER_TYPE {
                return Err(Fault(TOO_MANY_TRACKS));
            }
            self.tracks.insert(key);
        }
        Ok(())
    }
    /// A decoder configuration of `track` precedes history `sequence`.
    fn configured_before(&self, track: TrackKey, sequence: u64) -> bool {
        self.contexts
            .get(&(track.0, track.1, Slot::Decoder))
            .is_some_and(|list| list.iter().any(|(at, _)| *at < sequence))
    }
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
    address_slot: Option<AddressSlot>,
    admitted: &mut bool,
) -> EngineResult<()> {
    let _ = socket.set_nodelay(true);
    // A LAN peer gets one short window for handshake, connect and publish.
    let lan_deadline = lan_peer.map(|_| Instant::now() + LAN_SETUP_TIMEOUT);
    let handshake_deadline = lan_deadline.unwrap_or_else(|| Instant::now() + HANDSHAKE_TIMEOUT);
    tokio::select! {
        _=service.shutdown.cancelled()=>return Ok(()),
        result=timeout_at(handshake_deadline,rtmp::server_handshake(&mut socket))=>{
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
    let mut app_bandwidth_test = false;
    let mut bandwidth_test = false;
    let mut published = None;
    let mut stream_created = false;
    let mut enhanced = EnhancedCaps::default();
    // Set once a LAN peer is admitted; cancelled when its secret is regenerated.
    let mut revoked: Option<CancellationToken> = None;
    // A client must connect and publish within a bounded setup window.
    let setup_deadline = lan_deadline.unwrap_or_else(|| Instant::now() + LOOPBACK_SETUP_TIMEOUT);
    while published.is_none() {
        let message = tokio::select! {
            _=service.shutdown.cancelled()=>return Ok(()),
            _=lan_revoked(revoked.as_ref())=>return Err(Fault(LAN_SECRET_REGENERATED)),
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
                app_bandwidth_test = url::form_urlencoded::parse(
                    app.split_once('?')
                        .map_or("", |(_, query)| query)
                        .as_bytes(),
                )
                .any(|(key, value)| key == "bandwidthtest" && value == "true");
                let requested = app.split('?').next().unwrap_or(app).trim_matches('/');
                let authorized = {
                    let controller = service.lock_controller();
                    let config = controller.config();
                    // Read at every connect: a regenerated secret applies at once.
                    let authorized = admitted_app(
                        requested,
                        &config.preferences.lan_secret,
                        lan_peer.is_some(),
                    )
                    .map(|local_app| {
                        config
                            .routes
                            .iter()
                            .find(|r| r.local_app == local_app)
                            .cloned()
                    });
                    // Registered under the lock that read the secret.
                    if authorized.is_some() && lan_peer.is_some() {
                        revoked = Some(service.lan.admission(&config.preferences.lan_secret));
                    }
                    authorized
                };
                let Some(chosen) = authorized else {
                    // Rate-limited per address; never logs the requested application.
                    if let Some(ip) = lan_peer {
                        service.record_lan_refusal(ip, crate::LanRefusal::Secret);
                    }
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
                    return Err(Fault(LAN_SECRET_REFUSED));
                };
                // The journal names a known route, never the path sent.
                let refusal = match &chosen {
                    None => Some(Fault(UNKNOWN_LOCAL_APP)),
                    Some(route) if !route.enabled => Some(Fault::owned(format!(
                        "Local route is disabled: {}",
                        route.name
                    ))),
                    Some(_) => None,
                };
                if let Some(refusal) = refusal {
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
                    return Err(refusal);
                }
                let Some(chosen) = chosen else {
                    return Err(Fault(UNKNOWN_LOCAL_APP));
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
                // Remembered here: this connect precedes publish, hence the
                // destination connect that relays the announced codecs.
                enhanced = EnhancedCaps::from_connect(command.arguments.first());
                let fields = if enhanced.is_enhanced() {
                    enhanced_server_fields()
                } else {
                    Vec::new()
                };
                write(
                    &mut writer,
                    &rtmp::connect_result_with(command.transaction_id, fields)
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
                bandwidth_test = url::form_urlencoded::parse(
                    key.split_once('?')
                        .map_or("", |(_, query)| query)
                        .as_bytes(),
                )
                .any(|(name, value)| name == "bandwidthtest" && value == "true");
                if app_bandwidth_test && !bandwidth_test {
                    write(
                        &mut writer,
                        &rtmp::on_status(
                            message.stream_id,
                            "NetStream.Publish.BadName",
                            "Bandwidth test must be present in the publish name",
                        )
                        .map_err(|_| Fault("Command encoding failed"))?,
                    )
                    .await?;
                    return Err(Fault("Ambiguous bandwidth-test indicator"));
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
        // A secret regenerated since the handshake
        // check refuses this publisher before it reaches the route.
        if revoked
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(Fault(LAN_SECRET_REGENERATED));
        }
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
    service
        .lock_controller()
        .set_bandwidth_test(&route.id, generation, bandwidth_test)
        .map_err(|_| Fault("Route admission failed"))?;
    *admitted = true;
    // An admitted LAN publisher no longer counts against its address
    // (a refused one does until its refusal is written).
    drop(address_slot);
    let cleanup = PublisherCleanup {
        service: service.clone(),
        sessions: sessions.clone(),
        route_id: route.id.clone(),
        generation,
        cancel: cancel.clone(),
        armed: true,
    };
    service.record("info", &format!("Route {}: publisher admitted", route.id));
    let media = Arc::new(Mutex::new(SessionMedia::default()));
    let notify = Arc::new(Notify::new());
    let mut output = tokio::spawn(playback(
        service.clone(),
        route.clone(),
        generation,
        key.clone(),
        media.clone(),
        notify.clone(),
        commands_rx,
        cancel.clone(),
        restore_delay,
        enhanced,
        bandwidth_test,
    ));
    service.publish();
    let mut output_joined = false;
    let mut graceful_stop = false;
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
                _=lan_revoked(revoked.as_ref())=>return Err(Fault(LAN_SECRET_REGENERATED)),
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
                            let stream_end = match command.name.as_str() {
                                "deleteStream" => message.stream_id == 0
                                    && command.arguments.first().and_then(amf0::Value::as_number)
                                        == Some(stream_id as f64),
                                "closeStream" => message.stream_id == stream_id
                                    && command.arguments.is_empty(),
                                _ => false,
                            };
                            let unpublish = command.name == "FCUnpublish"
                                && message.stream_id == 0
                                && command.arguments.get(1).and_then(amf0::Value::as_str)
                                    == Some(key.as_str());
                            if unpublish || stream_end {
                                graceful_stop = true;
                                return Ok(());
                            }
                        }
                        rtmp::AUDIO|rtmp::VIDEO|rtmp::DATA_AMF0|rtmp::DATA_AMF3|rtmp::AGGREGATE=>{
                            if message.stream_id!=stream_id{return Err(Fault("Multiple message streams per route are unsupported"));}
                            for part in media_messages(message)? {
                                if let Some(hook) = MEDIA_HOOK.get() {
                                    hook(&route.id, &part);
                                }
                                append_media(&service,&route.id,generation,&media,&mut clock,&part,received)?;
                            }
                            notify.notify_one();
                        }
                        _=>{}
                    }
                }
            }
        }
    }.await;
    media
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .publisher_closed = true;
    // Notify before cancellation so a final complete message can be observed;
    // termination intentionally does not drain an obsolete delayed session.
    notify.notify_waiters();
    let drain_timeout = if graceful_stop && result.is_ok() {
        let final_source_ms = media
            .lock()
            .map_err(|_| Fault("Media state unavailable"))?
            .latest_source;
        service
            .lock_controller()
            .begin_drain(&route.id, generation, final_source_ms)
            .ok()
            .flatten()
    } else {
        None
    };
    if let Some(timeout_ms) = drain_timeout {
        service.publish();
        if !output_joined {
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            let mut progress = tokio::time::interval_at(
                Instant::now() + Duration::from_millis(250),
                Duration::from_millis(250),
            );
            progress.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let joined = tokio::time::timeout_at(deadline, async {
                loop {
                    tokio::select! {
                        biased;
                        result = &mut output => break result,
                        _ = progress.tick() => service.publish(),
                    }
                }
            })
            .await;
            match joined {
                Ok(Ok(Ok(()))) => output_joined = true,
                Ok(Ok(Err(fault))) => {
                    service.record(
                        "warning",
                        &format!("Route {}: drain stopped: {}", route.id, fault.message),
                    );
                    output_joined = true;
                }
                Ok(Err(error)) => {
                    record_output_join_error(&service, &route.id, error);
                    output_joined = true;
                }
                Err(_) => service.record(
                    "warning",
                    &format!("Route {}: drain reached its time limit", route.id),
                ),
            }
        }
    } else {
        cancel.cancel();
    }
    if !output_joined {
        cancel.cancel();
        stop_output(&service, &route.id, output).await;
    }
    cleanup.finish(&result);
    result
}

const PUBLISHER_PANICKED: &str = "Publisher task panicked; the route was released, reconnect OBS";

/// The end of an admitted publisher session (registry, controller,
/// history, journal). It runs on every exit; if the task panics it runs from
/// `Drop` during unwinding, with an explicit route error.
struct PublisherCleanup {
    service: Service,
    sessions: Sessions,
    route_id: String,
    generation: u64,
    cancel: CancellationToken,
    armed: bool,
}
impl PublisherCleanup {
    fn finish(mut self, result: &EngineResult<()>) {
        self.armed = false;
        self.release(result);
    }
    fn release(&self, result: &EngineResult<()>) {
        let (service, id, generation) = (&self.service, self.route_id.as_str(), self.generation);
        if let Ok(mut registry) = self.sessions.lock() {
            if registry.get(id).is_some_and(|s| s.generation == generation) {
                registry.remove(id);
            }
        } else {
            service.record(
                "error",
                &format!("Route {id}: session registry unavailable during publisher cleanup"),
            );
        }
        {
            let mut controller = service.lock_controller();
            match result {
                Err(fault) => {
                    let _ = controller.disconnect_with_error(
                        id,
                        generation,
                        fault.message.clone().into_owned(),
                    );
                }
                Ok(()) => {
                    let _ = controller.disconnect(id, generation);
                }
            }
        }
        if let Ok(mut history) = service.history.index() {
            history.remove_route(id, generation);
        } else {
            service.record(
                "error",
                &format!("Route {id}: history unavailable during publisher cleanup"),
            );
        }
        service.record(
            if result.is_err() { "error" } else { "info" },
            &format!(
                "Route {id}: {}",
                match result {
                    Err(fault) => &fault.message,
                    Ok(()) => "publisher disconnected",
                }
            ),
        );
        service.publish();
    }
}
impl Drop for PublisherCleanup {
    fn drop(&mut self) {
        if self.armed {
            self.armed = false;
            self.cancel.cancel();
            self.release(&Err(Fault(PUBLISHER_PANICKED)));
        }
    }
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

/// Ends a LAN session whose secret was regenerated; the K1 delay intent
/// of its route is kept for a reconnection with the new LAN address.
const LAN_SECRET_REGENERATED: &str = "LAN secret regenerated; reconnect with the new URL";

/// Resolves when the LAN admission token is cancelled; never for loopback.
async fn lan_revoked(token: Option<&CancellationToken>) {
    match token {
        Some(token) => token.cancelled().await,
        None => std::future::pending().await,
    }
}

/// The local application a publisher may use. Non-loopback peers must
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

/// Constant-time equality of two SHA-256 digests (publish names, LAN
/// secret, API token).
pub(crate) fn same_publish_name(left: &[u8; 32], right: &[u8; 32]) -> bool {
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
        return Err(Fault(PACKET_BUDGET_EXCEEDED));
    }
    if message.payload.is_empty() {
        return Err(Fault("Empty media message"));
    }
    let header = parse_media(message.type_id, &message.payload)?;
    let coded = matches!(header.class, MediaClass::Coded { .. });
    let timestamp = if coded {
        clock.unwrap(message.timestamp)?
    } else {
        media
            .lock()
            .map_err(|_| Fault("Media state unavailable"))?
            .latest_source
    };
    let keyframe = {
        let mut shared = media.lock().map_err(|_| Fault("Media state unavailable"))?;
        shared.admit_tracks(message.type_id, &header.tracks)?;
        shared.multitrack |= header.multitrack;
        if header.multitrack {
            shared.probe.observe_multitrack();
        }
        match header.class {
            MediaClass::Config | MediaClass::Context => {
                if message.payload.len() > MAX_CONTEXT_BYTES {
                    return Err(Fault("Codec or metadata context exceeds 1 MiB"));
                }
                // Checked before the history append: a refused context
                // leaves no trace.
                if shared
                    .context_bytes
                    .saturating_add(shared.context_growth(message, &header))
                    > MAX_RETAINED_CONTEXT_BYTES
                {
                    return Err(Fault(CONTEXT_BUDGET_EXCEEDED));
                }
                if message.type_id == rtmp::VIDEO && header.slot == Slot::Decoder {
                    if let Some(lowest) = header.tracks.iter().map(|track| track.id).min() {
                        shared.reference_video =
                            Some(shared.reference_video.map_or(lowest, |r| r.min(lowest)));
                    }
                }
            }
            MediaClass::Coded { .. } => {
                if header.tracks.iter().any(|track| {
                    needs_decoder_config(message.type_id, track.fourcc)
                        && !shared.contexts.contains_key(&(
                            message.type_id,
                            track.id,
                            Slot::Decoder,
                        ))
                }) {
                    return Err(Fault("Media arrived before its codec configuration"));
                }
            }
            MediaClass::Signal => {}
        }
        if coded {
            shared.latest_source = shared.latest_source.max(timestamp);
            shared.received_media = true;
            for fourcc in header.tracks.iter().filter_map(|track| track.fourcc) {
                if !shared.coded_fourccs.contains(&fourcc) {
                    shared.coded_fourccs.push(fourcc);
                }
            }
            for track in &header.tracks {
                shared
                    .cadence
                    .entry((message.type_id, track.id))
                    .or_default()
                    .observe(timestamp);
            }
        }
        shared.bytes_received = received;
        // Seek and anchor keyframes are those of the reference video track;
        // one message holds a single FrameType for all of its tracks.
        let keyframe = message.type_id == rtmp::VIDEO
            && header.class == MediaClass::Coded { keyframe: true }
            && shared
                .reference_video
                .is_some_and(|reference| header.tracks.iter().any(|t| t.id == reference));
        observe_probe(&mut shared, &header, message, timestamp, keyframe);
        keyframe
    };
    // History "configuration": an audio/video message that is not coded media.
    // It is replayed in order but is never a keyframe nor a timing reference.
    // AMF data keeps its former flag (the playback already treats it as
    // non-coded through its message type).
    let configuration = message.is_media() && !coded;
    let sequence =
        service
            .history
            .append(id, generation, timestamp, message, keyframe, configuration)?;
    if matches!(header.class, MediaClass::Config | MediaClass::Context) {
        // A new configuration is kept beside the previous one with its
        // history position; it takes effect in source order (the encoder
        // sends it right before the keyframe that uses it).
        media
            .lock()
            .map_err(|_| Fault("Media state unavailable"))?
            .retain_context(sequence, message, &header);
    }
    Ok(())
}

/// Feeds the K5 stream probe with one classified message (O(1) per track).
fn observe_probe(
    shared: &mut SessionMedia,
    header: &MediaHeader,
    message: &Message,
    source_ms: u64,
    reference_keyframe: bool,
) {
    let coded = matches!(header.class, MediaClass::Coded { .. });
    if message.type_id == rtmp::DATA_AMF0 && header.slot == Slot::Data {
        shared.probe.observe_metadata(&message.payload);
        return;
    }
    let decoder_config = header.class == MediaClass::Config && header.slot == Slot::Decoder;
    if !(coded || decoder_config) {
        return;
    }
    let reference = shared.reference_video;
    let bytes = message.payload.len() / header.tracks.len().max(1);
    for track in &header.tracks {
        shared.probe.observe(&crate::diagnostics::Sample {
            video: message.type_id == rtmp::VIDEO,
            track: track.id,
            fourcc: track.fourcc,
            coded,
            reference_keyframe: reference_keyframe && reference == Some(track.id),
            cts_ms: track.cts,
            source_ms,
            bytes,
        });
    }
}

/// Coded media of this codec needs a prior SequenceStart. Opus, MP3, AC-3
/// and E-AC-3 are self-describing in E-RTMP (their SequenceStart, if any,
/// is optional); every video codec, AAC and FLAC need one.
fn needs_decoder_config(type_id: u8, fourcc: Option<[u8; 4]>) -> bool {
    match fourcc {
        Some(fourcc) if type_id == rtmp::AUDIO => matches!(&fourcc, b"mp4a" | b"fLaC"),
        _ => true,
    }
}

/// Media messages of an ingested message: the FLV-tagged sub-messages of
/// an Aggregate (type 22), otherwise the message itself. SEC10: the packet
/// budget bounds the Aggregate itself, before it is split.
fn media_messages(message: Message) -> EngineResult<Vec<Message>> {
    if message.type_id == rtmp::AGGREGATE {
        if message.payload.len() > MAX_PACKET_BYTES {
            return Err(Fault(PACKET_BUDGET_EXCEEDED));
        }
        rtmp::split_aggregate(&message).map_err(|error| match error {
            // The sub-message cap is named, not reported as malformed.
            rtmp::Error::Limit(_) => {
                Fault("RTMP aggregate message carries more than 1024 sub-messages")
            }
            _ => Fault("Malformed RTMP aggregate message"),
        })
    } else {
        Ok(vec![message])
    }
}

/// How an ingested message is retained and timed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MediaClass {
    /// Decoder configuration (SequenceStart, MultichannelConfig): retained
    /// with its history position, replayed at every re-anchor.
    Config,
    /// Replaceable context (onMetaData, E-RTMP video Metadata/colorInfo):
    /// retained and replayed at every re-anchor.
    Context,
    /// Forwarded in order, neither retained nor timing the session
    /// (E-RTMP SequenceEnd and command frames).
    Signal,
    /// Coded audio/video on the source clock.
    Coded { keyframe: bool },
}

/// Video FourCCs forwarded untouched in Enhanced RTMP (E-RTMP v1/v2).
const ENHANCED_VIDEO_FOURCCS: [[u8; 4]; 4] = [*b"avc1", *b"hvc1", *b"av01", *b"vp09"];
/// Audio FourCCs forwarded untouched in Enhanced RTMP v2.
const ENHANCED_AUDIO_FOURCCS: [[u8; 4]; 6] =
    [*b"mp4a", *b"Opus", *b"fLaC", *b"ac-3", *b"ec-3", *b".mp3"];
/// E-RTMP FourCcInfoMask.CanForward.
const FOURCC_CAN_FORWARD: f64 = 4.0;
/// E-RTMP CapsExMask.Multitrack.
const CAPS_EX_MULTITRACK: u32 = 0x02;
/// E-RTMP CapsExMask bits this engine honours: Multitrack (forwarded
/// intact), ModEx parsing and the sub-millisecond TimestampNanoOffset
/// (forwarded untouched). Reconnect (0x01) is never stated: the engine
/// does not act on a destination's `NetConnection.Connect.ReconnectRequest`.
const CAPS_EX_FORWARDED: u32 = CAPS_EX_MULTITRACK | 0x04 | 0x08;

/// E-RTMP VideoPacketType.
mod video_packet {
    pub const SEQUENCE_START: u8 = 0;
    pub const CODED_FRAMES: u8 = 1;
    pub const SEQUENCE_END: u8 = 2;
    pub const CODED_FRAMES_X: u8 = 3;
    pub const METADATA: u8 = 4;
    pub const MPEG2TS_SEQUENCE_START: u8 = 5;
    pub const MULTITRACK: u8 = 6;
}
/// E-RTMP AudioPacketType.
mod audio_packet {
    pub const SEQUENCE_START: u8 = 0;
    pub const CODED_FRAMES: u8 = 1;
    pub const SEQUENCE_END: u8 = 2;
    pub const MULTICHANNEL_CONFIG: u8 = 4;
    pub const MULTITRACK: u8 = 5;
}
/// VideoPacketType / AudioPacketType ModEx.
const PACKET_MOD_EX: u8 = 7;
/// E-RTMP AvMultitrackType.
mod multitrack {
    pub const ONE_TRACK: u8 = 0;
    pub const MANY_TRACKS_MANY_CODECS: u8 = 2;
}
const VIDEO_FRAME_KEY: u8 = 1;
const VIDEO_FRAME_COMMAND: u8 = 5;

/// One track of a media message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TrackInfo {
    /// E-RTMP trackId; 0 for legacy and single-track messages.
    id: u8,
    /// `None` for legacy FLV AVC/AAC and AMF data.
    fourcc: Option<[u8; 4]>,
    /// Composition time offset (PTS - DTS) in ms. Only coded frames of
    /// AVC/HEVC carry one; every other packet implies zero.
    cts: i64,
}

/// Parsed audio/video/data message header. The class (packet type) and the
/// video FrameType are shared by every track of a Multitrack message.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MediaHeader {
    class: MediaClass,
    /// What a Config/Context message configures.
    slot: Slot,
    multitrack: bool,
    /// Tracks in payload order; empty for an E-RTMP video command frame.
    tracks: Vec<TrackInfo>,
}
impl MediaHeader {
    fn single(class: MediaClass, slot: Slot, fourcc: Option<[u8; 4]>, cts: i64) -> Self {
        Self {
            class,
            slot,
            multitrack: false,
            tracks: vec![TrackInfo { id: 0, fourcc, cts }],
        }
    }
}

fn printable_fourcc(fourcc: &[u8; 4]) -> String {
    if fourcc
        .iter()
        .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
    {
        String::from_utf8_lossy(fourcc).into_owned()
    } else {
        format!("0x{:08x}", u32::from_be_bytes(*fourcc))
    }
}

/// Parses an E-RTMP v2 ExVideoTagHeader (`video`) or ExAudioTagHeader
/// (Veovera enhanced-rtmp v2): ModEx, then Multitrack (OneTrack, ManyTracks
/// with a UI24 size per track, ManyTracksManyCodecs with a FourCC per
/// track) or a single track (trackId 0).
fn parse_ex(payload: &[u8], video: bool) -> EngineResult<MediaHeader> {
    let truncated = || {
        Fault(if video {
            "Truncated Enhanced RTMP video header"
        } else {
            "Truncated Enhanced RTMP audio header"
        })
    };
    let media = if video { "video" } else { "audio" };
    let byte = |at: usize| payload.get(at).copied().ok_or_else(truncated);
    let first = byte(0)?;
    let frame_type = (first >> 4) & 0x07;
    let mut packet_type = first & 0x0f;
    let mut position = 1usize;
    // ModEx: size-prefixed extension data, then the real packet type. The
    // only defined extension (TimestampOffsetNano) is sub-millisecond: it is
    // forwarded as is and never changes the millisecond RTMP timeline.
    while packet_type == PACKET_MOD_EX {
        let mut size = usize::from(byte(position)?) + 1;
        position += 1;
        if size == 256 {
            size = usize::from(u16::from_be_bytes([byte(position)?, byte(position + 1)?])) + 1;
            position += 2;
        }
        position += size;
        packet_type = byte(position)? & 0x0f;
        position += 1;
    }
    if video && packet_type != video_packet::METADATA && frame_type == VIDEO_FRAME_COMMAND {
        return Ok(MediaHeader {
            class: MediaClass::Signal,
            slot: Slot::Decoder,
            multitrack: false,
            tracks: Vec::new(),
        });
    }
    let multitrack_packet = if video {
        video_packet::MULTITRACK
    } else {
        audio_packet::MULTITRACK
    };
    let layout = if packet_type == multitrack_packet {
        let byte = byte(position)?;
        position += 1;
        packet_type = byte & 0x0f;
        let layout = byte >> 4;
        if layout > multitrack::MANY_TRACKS_MANY_CODECS {
            return Err(Fault::owned(format!(
                "Unknown Enhanced RTMP {media} multitrack type {layout}"
            )));
        }
        if packet_type == multitrack_packet || packet_type == PACKET_MOD_EX {
            return Err(Fault("Invalid nested Enhanced RTMP multitrack packet"));
        }
        Some(layout)
    } else {
        None
    };
    let (class, slot) = if video {
        match packet_type {
            video_packet::SEQUENCE_START => (MediaClass::Config, Slot::Decoder),
            video_packet::CODED_FRAMES | video_packet::CODED_FRAMES_X => (
                MediaClass::Coded {
                    keyframe: frame_type == VIDEO_FRAME_KEY,
                },
                Slot::Decoder,
            ),
            video_packet::SEQUENCE_END => (MediaClass::Signal, Slot::Decoder),
            video_packet::METADATA => (MediaClass::Context, Slot::Metadata),
            video_packet::MPEG2TS_SEQUENCE_START => {
                return Err(Fault(
                    "Enhanced RTMP MPEG2-TS sequence start is not supported by this build",
                ))
            }
            _ => return Err(Fault("Unknown Enhanced RTMP video packet type")),
        }
    } else {
        match packet_type {
            audio_packet::SEQUENCE_START => (MediaClass::Config, Slot::Decoder),
            audio_packet::CODED_FRAMES => (MediaClass::Coded { keyframe: false }, Slot::Decoder),
            audio_packet::SEQUENCE_END => (MediaClass::Signal, Slot::Decoder),
            audio_packet::MULTICHANNEL_CONFIG => (MediaClass::Config, Slot::Multichannel),
            _ => return Err(Fault("Unknown Enhanced RTMP audio packet type")),
        }
    };
    let read_fourcc = |position: &mut usize| -> EngineResult<[u8; 4]> {
        let at = *position;
        let fourcc = [byte(at)?, byte(at + 1)?, byte(at + 2)?, byte(at + 3)?];
        *position += 4;
        let (known, names): (&[[u8; 4]], _) = if video {
            (&ENHANCED_VIDEO_FOURCCS, "avc1, hvc1, av01, vp09")
        } else {
            (
                &ENHANCED_AUDIO_FOURCCS,
                "mp4a, Opus, fLaC, ac-3, ec-3, .mp3",
            )
        };
        if !known.contains(&fourcc) {
            return Err(Fault::owned(format!(
                "Unsupported Enhanced RTMP {media} codec '{}' (supported: {names})",
                printable_fourcc(&fourcc)
            )));
        }
        Ok(fourcc)
    };
    let cts_at = |fourcc: &[u8; 4], at: usize, end: usize| -> EngineResult<i64> {
        if !(video
            && packet_type == video_packet::CODED_FRAMES
            && matches!(fourcc, b"avc1" | b"hvc1"))
        {
            return Ok(0);
        }
        if at + 3 > end {
            return Err(truncated());
        }
        let [a, b, c] = [byte(at)?, byte(at + 1)?, byte(at + 2)?];
        Ok(i64::from(i32::from_be_bytes([a, b, c, 0]) >> 8))
    };
    let mut tracks = Vec::new();
    match layout {
        None => {
            let fourcc = read_fourcc(&mut position)?;
            let cts = cts_at(&fourcc, position, payload.len())?;
            tracks.push(TrackInfo {
                id: 0,
                fourcc: Some(fourcc),
                cts,
            });
        }
        Some(layout) => {
            let shared = if layout == multitrack::MANY_TRACKS_MANY_CODECS {
                None
            } else {
                Some(read_fourcc(&mut position)?)
            };
            loop {
                let fourcc = match shared {
                    Some(fourcc) => fourcc,
                    None => read_fourcc(&mut position)?,
                };
                let id = byte(position)?;
                position += 1;
                // Bounded before any per-track work or allocation.
                if tracks.iter().any(|track: &TrackInfo| track.id == id) {
                    return Err(Fault::owned(format!(
                        "Enhanced RTMP {media} multitrack message repeats track {id}"
                    )));
                }
                if tracks.len() >= MAX_TRACKS_PER_TYPE {
                    return Err(Fault::owned(format!(
                        "Enhanced RTMP {media} multitrack message carries more than {MAX_TRACKS_PER_TYPE} tracks"
                    )));
                }
                // sizeOfTrack counts the bytes after itself: the track body.
                let end = if layout == multitrack::ONE_TRACK {
                    payload.len()
                } else {
                    let size = u32::from_be_bytes([
                        0,
                        byte(position)?,
                        byte(position + 1)?,
                        byte(position + 2)?,
                    ]) as usize;
                    position += 3;
                    position
                        .checked_add(size)
                        .filter(|end| *end <= payload.len())
                        .ok_or_else(truncated)?
                };
                let cts = cts_at(&fourcc, position, end)?;
                tracks.push(TrackInfo {
                    id,
                    fourcc: Some(fourcc),
                    cts,
                });
                position = end;
                if layout == multitrack::ONE_TRACK || position >= payload.len() {
                    break;
                }
            }
        }
    }
    Ok(MediaHeader {
        class,
        slot,
        multitrack: layout.is_some(),
        tracks,
    })
}

/// Header of an ingested audio, video or AMF data message.
fn parse_media(type_id: u8, payload: &[u8]) -> EngineResult<MediaHeader> {
    match type_id {
        rtmp::VIDEO if payload.first().is_some_and(|b| b & 0x80 != 0) => parse_ex(payload, true),
        rtmp::VIDEO => {
            if payload.len() < 5 || payload[0] & 0x0f != 7 {
                return Err(Fault(
                    "Only H.264 AVC or Enhanced RTMP (hvc1, av01, vp09, avc1) video is supported by this build",
                ));
            }
            let class = match payload[1] {
                0 => MediaClass::Config,
                1 => MediaClass::Coded {
                    keyframe: payload[0] >> 4 == 1,
                },
                // End of sequence, like E-RTMP SequenceEnd.
                2 => MediaClass::Signal,
                _ => return Err(Fault("Unsupported AVC packet type")),
            };
            let cts = if payload[1] == 1 {
                i64::from(i32::from_be_bytes([payload[2], payload[3], payload[4], 0]) >> 8)
            } else {
                0
            };
            Ok(MediaHeader::single(class, Slot::Decoder, None, cts))
        }
        rtmp::AUDIO if payload.first().is_some_and(|b| b >> 4 == 9) => parse_ex(payload, false),
        rtmp::AUDIO => {
            if payload.len() < 2 || payload[0] >> 4 != 10 {
                return Err(Fault(
                    "Only AAC or Enhanced RTMP (mp4a, Opus, fLaC, ac-3, ec-3, .mp3) audio is supported by this build",
                ));
            }
            let class = match payload[1] {
                0 => MediaClass::Config,
                1 => MediaClass::Coded { keyframe: false },
                _ => return Err(Fault("Unsupported AAC packet type")),
            };
            Ok(MediaHeader::single(class, Slot::Decoder, None, 0))
        }
        rtmp::DATA_AMF0 | rtmp::DATA_AMF3 => Ok(MediaHeader::single(
            MediaClass::Context,
            Slot::Data,
            None,
            0,
        )),
        _ => Err(Fault("Unsupported media message type")),
    }
}

#[cfg(test)]
fn classify(message: &Message) -> EngineResult<MediaClass> {
    Ok(parse_media(message.type_id, &message.payload)?.class)
}

/// Composition offset of the first track of a coded video message.
#[cfg(test)]
fn composition_offset(type_id: u8, payload: &[u8]) -> i64 {
    parse_media(type_id, payload)
        .ok()
        .and_then(|header| header.tracks.first().map(|track| track.cts))
        .unwrap_or(0)
}

/// Enhanced RTMP codec announcement for the destination `connect`.
///
/// It comes from the publisher's own `connect` (`fourCcList`, v2
/// `videoFourCcInfoMap`/`audioFourCcInfoMap`, `capsEx`), which always
/// precedes `publish` and therefore the destination connection; codecs a
/// publisher did not declare are deduced from its received sequence starts,
/// and capsEx Multitrack from a received Multitrack message (see
/// `playback`). OBS itself declares nothing in its connect.
#[derive(Debug, Clone, Default, PartialEq)]
struct EnhancedCaps {
    /// Supported video FourCCs with their FourCcInfoMask flags.
    video: Vec<([u8; 4], f64)>,
    /// Supported audio FourCCs with their FourCcInfoMask flags.
    audio: Vec<([u8; 4], f64)>,
    /// Relay the v2 info maps (the publisher sent one).
    info_map: bool,
    /// Publisher `capsEx` restricted to [`CAPS_EX_FORWARDED`].
    caps_ex: u32,
}
impl EnhancedCaps {
    fn from_connect(object: Option<&Value>) -> Self {
        let mut caps = Self::default();
        let Some(object) = object else {
            return caps;
        };
        let names: Vec<&str> = match object.get("fourCcList") {
            Some(Value::StrictArray(list)) => list.iter().filter_map(Value::as_str).collect(),
            Some(Value::EcmaArray(fields)) => fields
                .iter()
                .filter_map(|(_, value)| value.as_str())
                .collect(),
            _ => Vec::new(),
        };
        for name in names {
            caps.declare(name, FOURCC_CAN_FORWARD, true, true);
        }
        for (map, video) in [("videoFourCcInfoMap", true), ("audioFourCcInfoMap", false)] {
            if let Some(Value::Object(fields) | Value::EcmaArray(fields)) = object.get(map) {
                caps.info_map = true;
                for (name, flags) in fields {
                    if let Some(flags) = flags.as_number().filter(|f| f.is_finite()) {
                        caps.declare(name, flags, video, !video);
                    }
                }
            }
        }
        if let Some(value) = object.get("capsEx").and_then(Value::as_number) {
            if value.is_finite() && value >= 0.0 && value <= f64::from(u32::MAX) {
                caps.caps_ex = value as u32 & CAPS_EX_FORWARDED;
            }
        }
        caps
    }
    /// `"*"` (any codec) stands for every forwarded FourCC of the kinds.
    fn declare(&mut self, name: &str, flags: f64, video: bool, audio: bool) {
        let mut kinds = ENHANCED_VIDEO_FOURCCS
            .into_iter()
            .filter(|_| video)
            .chain(ENHANCED_AUDIO_FOURCCS.into_iter().filter(|_| audio));
        if name == "*" {
            for fourcc in kinds {
                self.add(fourcc, flags);
            }
        } else if let Ok(fourcc) = <[u8; 4]>::try_from(name.as_bytes()) {
            if kinds.any(|kind| kind == fourcc) {
                self.add(fourcc, flags);
            }
        }
    }
    fn add(&mut self, fourcc: [u8; 4], flags: f64) {
        let info_map = self.info_map;
        let list = if ENHANCED_AUDIO_FOURCCS.contains(&fourcc) {
            &mut self.audio
        } else {
            &mut self.video
        };
        match list.iter_mut().find(|(known, _)| *known == fourcc) {
            Some((_, known)) if info_map => *known = flags,
            Some(_) => {}
            None => list.push((fourcc, flags)),
        }
    }
    /// A FourCC the media needs, without overriding the flags
    /// the publisher declared for it.
    fn require(&mut self, fourcc: [u8; 4]) {
        if !self.announces(&fourcc) {
            self.add(fourcc, FOURCC_CAN_FORWARD);
        }
    }
    fn announces(&self, fourcc: &[u8; 4]) -> bool {
        self.video
            .iter()
            .chain(&self.audio)
            .any(|(known, _)| known == fourcc)
    }
    fn is_enhanced(&self) -> bool {
        !self.video.is_empty() || !self.audio.is_empty()
    }
    /// Adds what the received media requires: the FourCC of every retained
    /// context (all tracks) and capsEx Multitrack. Returns how many retained
    /// contexts could not be parsed (their codecs are not announced).
    fn observe(&mut self, media: &SessionMedia) -> usize {
        let mut contexts: Vec<&(u64, Message)> = media.contexts.values().flatten().collect();
        contexts.sort_by_key(|(at, _)| *at);
        let mut unreadable = 0;
        for (_, message) in contexts {
            match parse_media(message.type_id, &message.payload) {
                Ok(header) => {
                    for fourcc in header.tracks.iter().filter_map(|track| track.fourcc) {
                        self.require(fourcc);
                    }
                }
                Err(_) => unreadable += 1,
            }
        }
        for fourcc in &media.coded_fourccs {
            self.require(*fourcc);
        }
        if media.multitrack {
            self.caps_ex |= CAPS_EX_MULTITRACK;
        }
        unreadable
    }
    /// Fields added to the destination `connect` command object.
    fn connect_fields(&self) -> Vec<(String, Value)> {
        if !self.is_enhanced() {
            return Vec::new();
        }
        let name = |fourcc: &[u8; 4]| String::from_utf8_lossy(fourcc).into_owned();
        let mut fields = vec![(
            "fourCcList".to_owned(),
            Value::StrictArray(
                self.video
                    .iter()
                    .chain(&self.audio)
                    .map(|(fourcc, _)| Value::String(name(fourcc)))
                    .collect(),
            ),
        )];
        for (map, list) in [
            ("videoFourCcInfoMap", &self.video),
            ("audioFourCcInfoMap", &self.audio),
        ] {
            if self.info_map && !list.is_empty() {
                fields.push((
                    map.to_owned(),
                    Value::Object(
                        list.iter()
                            .map(|(fourcc, flags)| (name(fourcc), Value::Number(*flags)))
                            .collect(),
                    ),
                ));
            }
        }
        if self.caps_ex != 0 {
            fields.push(("capsEx".to_owned(), Value::Number(f64::from(self.caps_ex))));
        }
        fields
    }
}

/// What this ingest states in its `connect` result to an Enhanced publisher.
fn enhanced_server_fields() -> Vec<(String, Value)> {
    let map = |fourccs: &[[u8; 4]]| {
        Value::Object(
            fourccs
                .iter()
                .map(|fourcc| {
                    (
                        String::from_utf8_lossy(fourcc).into_owned(),
                        Value::Number(FOURCC_CAN_FORWARD),
                    )
                })
                .collect(),
        )
    };
    vec![
        (
            "videoFourCcInfoMap".to_owned(),
            map(&ENHANCED_VIDEO_FOURCCS),
        ),
        (
            "audioFourCcInfoMap".to_owned(),
            map(&ENHANCED_AUDIO_FOURCCS),
        ),
        (
            "capsEx".to_owned(),
            Value::Number(f64::from(CAPS_EX_FORWARDED)),
        ),
    ]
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
    let desired_delay;
    let (retention, protection, platform) = {
        let controller = service.lock_controller();
        let retention = controller.config().preferences.buffer_ms;
        let platform = controller
            .config()
            .routes
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.platform.clone())
            .unwrap_or_default();
        let route_status = controller
            .snapshot()
            .routes
            .into_iter()
            .find(|r| r.id == id);
        desired_delay = route_status.as_ref().map_or(0, |r| r.desired_delay_ms);
        let protection = route_status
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
        (retention, protection, platform)
    };
    let (oldest, size, entries, entry_capacity, first_sequence) = {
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
            history.oldest(id, generation).map(|p| p.sequence),
        )
    };
    let warnings = {
        let mut shared = media.lock().map_err(|_| Fault("Media state unavailable"))?;
        if let Some(first) = first_sequence {
            shared.prune_contexts(first);
        }
        let mut warnings = shared.probe.report(&platform);
        warnings.extend(crate::diagnostics::engine_warnings(
            desired_delay,
            service
                .history
                .usage()
                .map(|usage| (usage.write_queue_bytes, usage.write_queue_limit_bytes)),
        ));
        warnings.sort_by_key(|w| std::cmp::Reverse(w.severity));
        warnings
    };
    let mut controller = service.lock_controller();
    // The output position is sampled again under the controller lock.
    // The playback publishes it before `applied` (which needs this lock), so
    // the observation never predates an applied transition: a sample taken
    // above, before a Seek, would report the old live edge after it.
    let (latest, output) = {
        let shared = media.lock().map_err(|_| Fault("Media state unavailable"))?;
        (shared.latest_source.max(latest), shared.output_source)
    };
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
    // Bumps the status sequence only when the diagnostics change.
    controller
        .set_warnings(id, generation, warnings)
        .map_err(|_| Fault("Route session was superseded"))?;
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

/// A mirror queue is bounded by bytes rather than message count. Each queued
/// message owns one permit until its write finishes or it is discarded.
const MIRROR_QUEUE_BYTES: usize = 16 * 1024 * 1024;
const MIRROR_WRITE_TIMEOUT: Duration = Duration::from_secs(12);
struct MirrorPacket {
    epoch: u64,
    message: Arc<Message>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}
enum MirrorCommand {
    Media(MirrorPacket),
    Finish(oneshot::Sender<()>),
}
struct MirrorOutput {
    sender: tokio::sync::mpsc::Sender<MirrorCommand>,
    budget: Arc<Semaphore>,
    epoch: Arc<std::sync::atomic::AtomicU64>,
    epoch_changed: watch::Sender<u64>,
}
impl MirrorOutput {
    fn reset(&self) {
        let next = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        self.epoch_changed.send_replace(next);
    }
    fn send(&self, message: Arc<Message>) {
        let Ok(units) = u32::try_from(message.payload.len().max(1)) else {
            self.reset();
            return;
        };
        let Ok(permit) = self.budget.clone().try_acquire_many_owned(units) else {
            self.reset();
            return;
        };
        let packet = MirrorPacket {
            epoch: self.epoch.load(Ordering::SeqCst),
            message,
            _permit: permit,
        };
        if self.sender.try_send(MirrorCommand::Media(packet)).is_err() {
            // Advance the epoch so a slow mirror cannot later replay its old
            // queue. The worker waits for the next keyframe to resume.
            self.reset();
        }
    }
}

struct MirrorFanout {
    outputs: Vec<MirrorOutput>,
}
impl MirrorFanout {
    async fn start(
        service: &Service,
        route: &Route,
        generation: u64,
        enhanced: &EnhancedCaps,
        cancel: &CancellationToken,
    ) -> Self {
        let mut outputs = Vec::new();
        for mirror in &route.mirrors {
            if !mirror.enabled {
                set_mirror_status(service, route, generation, mirror, "disabled", false);
                continue;
            }
            let key_service = service.clone();
            let route_id = route.id.clone();
            let target = mirror.clone();
            let key =
                tokio::task::spawn_blocking(move || key_service.mirror_key(&route_id, &target))
                    .await
                    .ok()
                    .flatten();
            let Some(key) = key else {
                set_mirror_status(service, route, generation, mirror, "missing_key", false);
                continue;
            };
            set_mirror_status(service, route, generation, mirror, "connecting", true);
            let (sender, receiver) = tokio::sync::mpsc::channel(256);
            let budget = Arc::new(Semaphore::new(MIRROR_QUEUE_BYTES));
            let epoch = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let (epoch_changed, epoch_receiver) = watch::channel(0);
            let output = MirrorOutput {
                sender,
                budget,
                epoch: epoch.clone(),
                epoch_changed,
            };
            tokio::spawn(mirror_worker(
                service.clone(),
                route.id.clone(),
                generation,
                mirror.clone(),
                key,
                enhanced.clone(),
                receiver,
                epoch,
                epoch_receiver,
                cancel.child_token(),
            ));
            outputs.push(output);
        }
        Self { outputs }
    }
    fn reset(&self) {
        for output in &self.outputs {
            output.reset();
        }
    }
    fn send(&self, message: Message) {
        let shared = Arc::new(message);
        for output in &self.outputs {
            output.send(shared.clone());
        }
    }

    /// Drain queued packets after a naturally completed primary output.
    async fn finish(&self) {
        for output in &self.outputs {
            let (done, completed) = oneshot::channel();
            if timeout(
                MIRROR_WRITE_TIMEOUT,
                output.sender.send(MirrorCommand::Finish(done)),
            )
            .await
            .is_ok()
            {
                let _ = timeout(MIRROR_WRITE_TIMEOUT, completed).await;
            }
        }
    }
}

fn set_mirror_status(
    service: &Service,
    route: &Route,
    generation: u64,
    mirror: &MirrorTarget,
    state: &str,
    key_set: bool,
) {
    service.lock_controller().set_mirror_status(
        &route.id,
        generation,
        MirrorStatus {
            id: mirror.id.clone(),
            state: state.into(),
            key_set,
        },
    );
    service.publish();
}

#[allow(clippy::too_many_arguments)]
async fn mirror_worker(
    service: Service,
    route_id: String,
    generation: u64,
    mirror: MirrorTarget,
    key: impl std::ops::Deref<Target = String> + Send + 'static,
    enhanced: EnhancedCaps,
    mut receiver: tokio::sync::mpsc::Receiver<MirrorCommand>,
    epoch: Arc<std::sync::atomic::AtomicU64>,
    mut epoch_changed: watch::Receiver<u64>,
    cancel: CancellationToken,
) {
    let route = Route {
        id: route_id.clone(),
        name: mirror.name.clone(),
        platform: mirror.platform.clone(),
        local_app: String::new(),
        upstream_url: mirror.upstream_url.clone(),
        enabled: true,
        include_in_group: false,
        mirrors: Vec::new(),
    };
    let mut retry = 0usize;
    let mut contexts = Vec::<Arc<Message>>::new();
    let mut keyframe: Option<Arc<Message>> = None;
    let mut connected = false;
    let mut upstream: Option<Upstream> = None;
    let mut next_attempt: Option<Instant> = None;
    'worker: loop {
        if cancel.is_cancelled() {
            // Dropping the transport interrupts a stalled write immediately;
            // mirrors must never hold route shutdown open for their timeout.
            drop(upstream.take());
            set_mirror_status(
                &service,
                &Route {
                    id: route_id,
                    ..route
                },
                generation,
                &mirror,
                "error",
                true,
            );
            return;
        }
        let packet = tokio::select! {
            _ = cancel.cancelled() => continue,
            changed = epoch_changed.changed() => {
                if changed.is_err() { return; }
                connected = false;
                drop(upstream.take());
                keyframe = None;
                contexts.clear();
                continue;
            },
            packet = receiver.recv() => match packet { Some(packet) => packet, None => return },
        };
        let packet = match packet {
            MirrorCommand::Media(packet) => packet,
            MirrorCommand::Finish(done) => {
                if let Some(ref mut current) = upstream {
                    close_upstream(current, key.as_str()).await;
                }
                let _ = done.send(());
                set_mirror_status(
                    &service,
                    &Route {
                        id: route_id.clone(),
                        ..route.clone()
                    },
                    generation,
                    &mirror,
                    "disconnected",
                    true,
                );
                return;
            }
        };
        let current_epoch = epoch.load(Ordering::SeqCst);
        if packet.epoch != current_epoch {
            connected = false;
            upstream = None;
            keyframe = None;
            contexts.clear();
            continue;
        }
        // `send` tags every packet with the current epoch. The watch change
        // that announced that same epoch can still be pending if `select!`
        // chose `receiver.recv()` first. Consume it before accepting the
        // packet, or the next loop could clear this epoch's codec contexts
        // after its config was queued but before its keyframe was handled.
        epoch_changed.borrow_and_update();
        if packet.epoch != epoch.load(Ordering::SeqCst) {
            connected = false;
            upstream = None;
            keyframe = None;
            contexts.clear();
            continue;
        }
        let header = parse_media(packet.message.type_id, &packet.message.payload).ok();
        if header
            .as_ref()
            .is_some_and(|header| matches!(header.class, MediaClass::Config | MediaClass::Context))
        {
            if contexts.len() < 64 {
                contexts.push(packet.message.clone());
            }
            continue;
        }
        let is_keyframe = header
            .as_ref()
            .is_some_and(|header| header.class == MediaClass::Coded { keyframe: true });
        if !connected {
            if is_keyframe {
                keyframe = Some(packet.message.clone());
            }
            let Some(anchor) = keyframe.clone() else {
                continue;
            };
            if let Some(deadline) = next_attempt {
                tokio::select! {
                    _ = cancel.cancelled() => continue,
                    _ = tokio::time::sleep_until(deadline) => {}
                }
            }
            if let Some(ref mut current) = upstream {
                close_upstream(current, key.as_str()).await;
            }
            set_mirror_status(
                &service,
                &Route {
                    id: route_id.clone(),
                    ..route.clone()
                },
                generation,
                &mirror,
                "connecting",
                true,
            );
            let connection = tokio::select! {
                _ = cancel.cancelled() => return,
                changed = epoch_changed.changed() => {
                    if changed.is_err() { return; }
                    connected = false;
                    drop(upstream.take());
                    keyframe = None;
                    contexts.clear();
                    continue;
                },
                result = connect_upstream(&route, key.as_str(), &enhanced) => result,
            };
            match connection {
                Ok(mut current) => {
                    if epoch.load(Ordering::SeqCst) != packet.epoch || cancel.is_cancelled() {
                        close_upstream(&mut current, key.as_str()).await;
                        connected = false;
                        keyframe = None;
                        contexts.clear();
                        continue;
                    }
                    let mut okay = true;
                    for context in contexts.iter().chain(std::iter::once(&anchor)) {
                        if epoch.load(Ordering::SeqCst) != packet.epoch || cancel.is_cancelled() {
                            okay = false;
                            break;
                        }
                        let mut message = (**context).clone();
                        message.stream_id = current.stream_id;
                        let written = tokio::select! {
                            _ = cancel.cancelled() => return,
                            changed = epoch_changed.changed() => {
                                if changed.is_err() { return; }
                                connected = false;
                                keyframe = None;
                                contexts.clear();
                                continue 'worker;
                            },
                            result = mirror_write(&mut current.writer, &message) => result,
                        };
                        if written.is_err() {
                            okay = false;
                            break;
                        }
                    }
                    if okay {
                        if epoch.load(Ordering::SeqCst) != packet.epoch || cancel.is_cancelled() {
                            close_upstream(&mut current, key.as_str()).await;
                            connected = false;
                            keyframe = None;
                            contexts.clear();
                            continue;
                        }
                        set_mirror_status(
                            &service,
                            &Route {
                                id: route_id.clone(),
                                ..route.clone()
                            },
                            generation,
                            &mirror,
                            "connected",
                            true,
                        );
                        upstream = Some(current);
                        connected = true;
                        retry = 0;
                        next_attempt = None;
                    } else {
                        set_mirror_status(
                            &service,
                            &Route {
                                id: route_id.clone(),
                                ..route.clone()
                            },
                            generation,
                            &mirror,
                            "retrying",
                            true,
                        );
                        connected = false;
                    }
                }
                Err(_) => {
                    set_mirror_status(
                        &service,
                        &Route {
                            id: route_id.clone(),
                            ..route.clone()
                        },
                        generation,
                        &mirror,
                        "retrying",
                        true,
                    );
                    keyframe = None;
                    let delay = RETRY_SECONDS[retry];
                    retry = (retry + 1).min(RETRY_SECONDS.len() - 1);
                    next_attempt = Some(Instant::now() + Duration::from_secs(delay));
                }
            }
            continue;
        }
        if let Some(current) = upstream.as_mut() {
            let mut message = (*packet.message).clone();
            message.stream_id = current.stream_id;
            let result = tokio::select! {
                _ = cancel.cancelled() => return,
                changed = epoch_changed.changed() => {
                    if changed.is_err() { return; }
                    drop(upstream.take());
                    connected = false;
                    keyframe = None;
                    contexts.clear();
                    continue 'worker;
                },
                result = mirror_write(&mut current.writer, &message) => result,
            };
            if epoch.load(Ordering::SeqCst) != packet.epoch || cancel.is_cancelled() {
                // A reset may race an in-flight write. Retire that transport
                // before accepting any packets from the new timeline.
                upstream = None;
                connected = false;
                keyframe = None;
                contexts.clear();
                continue;
            }
            if result.is_err() {
                upstream = None;
                connected = false;
                keyframe = None;
                epoch.fetch_add(1, Ordering::SeqCst);
                let delay = RETRY_SECONDS[retry];
                retry = (retry + 1).min(RETRY_SECONDS.len() - 1);
                next_attempt = Some(Instant::now() + Duration::from_secs(delay));
                set_mirror_status(
                    &service,
                    &Route {
                        id: route_id.clone(),
                        ..route.clone()
                    },
                    generation,
                    &mirror,
                    "retrying",
                    true,
                );
            }
        }
    }
}

async fn mirror_write<W: AsyncWrite + Unpin>(
    writer: &mut ChunkWriter<W>,
    message: &Message,
) -> EngineResult<()> {
    timeout(MIRROR_WRITE_TIMEOUT, writer.write_message(message))
        .await
        .map_err(|_| Fault("Mirror write timed out"))?
        .map_err(|_| Fault("Mirror transport failed"))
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
    /// Enhanced RTMP codecs announced in this connection's `connect`.
    announced: EnhancedCaps,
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

async fn connect_upstream(
    route: &Route,
    key: &str,
    enhanced: &EnhancedCaps,
) -> EngineResult<Upstream> {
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
        announced: enhanced.clone(),
    };
    let app = url.path().trim_matches('/');
    let Value::Object(mut properties) = Value::object([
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
    ]) else {
        // `Value::object` always builds an object; never panic here.
        return Err(Fault("Upstream connect encoding failed"));
    };
    // E-RTMP: without the announced FourCCs platforms refuse HEVC/AV1/VP9.
    properties.extend(enhanced.connect_fields());
    let connect = rtmp::command_message("connect", 1.0, 0, vec![Value::Object(properties)])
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

/// Best-effort clean end of a publication, as OBS does: `FCUnpublish` then
/// `deleteStream`. Neither waits for an answer; bounded so a stalled platform
/// never delays the stop.
async fn close_upstream(upstream: &mut Upstream, key: &str) {
    const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
    let stream_id = f64::from(upstream.stream_id);
    let _ = timeout(CLOSE_TIMEOUT, async {
        for (name, transaction, arguments) in [
            (
                "FCUnpublish",
                6.0,
                vec![Value::Null, Value::String(key.into())],
            ),
            (
                "deleteStream",
                7.0,
                vec![Value::Null, Value::Number(stream_id)],
            ),
        ] {
            let message = rtmp::command_message(name, transaction, 0, arguments).ok()?;
            upstream.writer.write_message(&message).await.ok()?;
        }
        Some(())
    })
    .await;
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
        /// K6 panic: nothing of the current (delayed) segment is sent while
        /// the live keyframe is awaited.
        freeze: bool,
    },
    /// K6 dump: resume on the first keyframe at or after `target` (source
    /// ms); the output is frozen until it exists.
    Dump {
        target: u64,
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
    /// Last output DTS per (type, track).
    last_by_track: HashMap<TrackKey, u64>,
    /// Highest presentation time (DTS + composition offset) sent per video
    /// track.
    last_video_pts: HashMap<u8, i64>,
    /// Video tracks restarted by the last re-anchor that have not sent a
    /// keyframe yet: their inter frames are not forwarded.
    awaiting_keyframe: HashSet<u8>,
    requested_delay: u64,
    last_output_source: Option<u64>,
    restoring_delay: bool,
    drain_target: Option<u64>,
    drain_deadline: Option<Instant>,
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
            last_by_track: HashMap::new(),
            last_video_pts: HashMap::new(),
            awaiting_keyframe: HashSet::new(),
            requested_delay: 0,
            last_output_source: None,
            restoring_delay: false,
            drain_target: None,
            drain_deadline: None,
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
            TimelineActionKind::Live | TimelineActionKind::Panic => {
                self.pending = Some(Pending::Live {
                    after: latest,
                    revision: action.revision,
                    started: Instant::now(),
                    freeze: matches!(action.kind, TimelineActionKind::Panic),
                });
            }
            TimelineActionKind::Drain {
                final_source_ms,
                timeout_ms,
            } => {
                self.drain_target = Some(final_source_ms);
                self.drain_deadline = Some(Instant::now() + Duration::from_millis(timeout_ms));
                self.pending = self.cursor.is_none().then_some(Pending::Initial);
            }
            TimelineActionKind::CancelDrain => return Err(Fault("Drain cancelled")),
            TimelineActionKind::Dump { skip_ms, delay_ms } => {
                // The cut starts at the output position: the source time of
                // the last coded packet sent.
                let position = self
                    .last_output_source
                    .unwrap_or_else(|| latest.saturating_sub(delay_ms));
                self.pending = Some(Pending::Dump {
                    target: position.saturating_add(skip_ms),
                    revision: action.revision,
                    started: Instant::now(),
                });
            }
            TimelineActionKind::Stop => return Err(Fault(STOP_FAULT)),
        }
        Ok(())
    }
    /// Output DTS of the keyframe opening a new segment; every packet of the
    /// segment then keeps its source offset to it, so A/V sync is preserved.
    ///
    /// - It advances from the last DTS of the `reference` video track by
    ///   whole source frame intervals: the output stays on the source frame
    ///   grid, so a frame never lands on its neighbour's tick in a receiver's
    ///   1/fps timebase (FFmpeg CFR output, platform transcoders). Any other
    ///   offset (e.g. one driven by the audio clock) makes every third 30fps
    ///   frame share a tick.
    /// - The old segment may stop mid-GOP after a reference frame displayed
    ///   up to the B-frame reorder depth later; per video track, the
    ///   keyframe's presentation time (`anchor + keyframe_cts`) must come at
    ///   least one frame after every presentation time already sent. A
    ///   closed GOP presents nothing before its keyframe, so the new segment
    ///   cannot repeat a PTS. A track absent from the anchor message
    ///   restarts on a later keyframe (CTS taken as 0).
    /// - Every audio track restarts at least one audio frame after its last
    ///   output, every other video track after its last DTS.
    fn next_anchor(
        &self,
        cadence: &HashMap<TrackKey, TrackCadence>,
        reference: u8,
        keyframe_cts: &[(u8, i64)],
    ) -> u64 {
        if self.cursor.is_none() {
            return 0;
        }
        let spacing = |key: TrackKey| cadence.get(&key).map(TrackCadence::spacing).unwrap_or(1);
        let mut floor = self.last_output.saturating_add(1);
        for (&key, &last) in &self.last_by_track {
            match key.0 {
                rtmp::AUDIO => floor = floor.max(last.saturating_add(spacing(key))),
                rtmp::VIDEO if key.1 != reference => floor = floor.max(last.saturating_add(1)),
                _ => {}
            }
        }
        for (&track, &pts) in &self.last_video_pts {
            // Grid values differ by ~0 or by >= one frame (+/-2 ms of
            // millisecond rounding); half a frame separates the two cases.
            let gap = spacing((rtmp::VIDEO, track)).div_ceil(2) as i64;
            let cts = keyframe_cts
                .iter()
                .find(|(id, _)| *id == track)
                .map_or(0, |(_, cts)| *cts);
            // Saturating near the i64 bounds.
            let presented = pts.saturating_add(gap).saturating_sub(cts);
            floor = floor.max(u64::try_from(presented).unwrap_or(0));
        }
        let Some(&video) = self.last_by_track.get(&(rtmp::VIDEO, reference)) else {
            return floor;
        };
        let intervals = cadence
            .get(&(rtmp::VIDEO, reference))
            .map(|track| track.intervals.iter().copied().collect::<Vec<_>>())
            .filter(|intervals| !intervals.is_empty())
            .unwrap_or_else(|| vec![1]);
        // Whole interval cycles that stay below the floor are skipped
        // at once; at most one more cycle is then walked (at least one step).
        let cycle = intervals.iter().sum::<u64>().max(1);
        let skipped = floor.saturating_sub(video).saturating_sub(1) / cycle;
        let mut anchor = video.saturating_add(skipped.saturating_mul(cycle));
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
        Ok(self.queued_transition_current(service, id, generation) == Some(true))
    }

    /// `None` without a queued command transition, otherwise whether it
    /// still matches the controller's latest revision. A superseded
    /// one is dropped, never executed; a newer target may still be
    /// buffering and have no queued Seek yet.
    fn queued_transition_current(
        &mut self,
        service: &Service,
        id: &str,
        generation: u64,
    ) -> Option<bool> {
        let revision = match self.pending {
            Some(
                Pending::Seek { revision, .. }
                | Pending::Live { revision, .. }
                | Pending::Dump { revision, .. },
            ) => revision,
            _ => return None,
        };
        let current = service
            .lock_controller()
            .transition_is_current(id, generation, revision);
        if !current {
            self.pending = None;
        }
        Some(current)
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
    enhanced: EnhancedCaps,
    bandwidth_test: bool,
) -> EngineResult<()> {
    let mirrors = if bandwidth_test {
        MirrorFanout {
            outputs: Vec::new(),
        }
    } else {
        MirrorFanout::start(&service, &route, generation, &enhanced, &cancel).await
    };
    let mut state = Playback::new();
    if restore_delay {
        state.restoring_delay = true;
        state.pending = None;
    }
    let mut retry = 0usize;
    // An unreadable retained header is reported once per session.
    let mut caps_warned = false;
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
        // The first destination connect waits for the first coded frame: an
        // encoder sends the sequence starts of all its tracks before it, so
        // that connect already announces every codec (OBS declares none).
        while state.cursor.is_none()
            && !media
                .lock()
                .map_err(|_| Fault("Media state unavailable"))?
                .received_media
        {
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                _ = notify.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
        }
        // A publisher that did not declare its Enhanced codecs is covered by
        // its received sequence starts (every track); if one arrives only
        // after this connect, forwarding it reconnects to announce it.
        let mut caps = enhanced.clone();
        let unreadable =
            caps.observe(&*media.lock().map_err(|_| Fault("Media state unavailable"))?);
        if unreadable > 0 && !caps_warned {
            caps_warned = true;
            service.record(
                "warning",
                &format!(
                    "Route {}: {unreadable} codec header(s) unreadable; their Enhanced RTMP codecs are not announced to the destination",
                    route.id
                ),
            );
        }
        // Never contact the destination for a stopped session.
        if stop_queued(&commands, generation) {
            return Err(Fault(STOP_FAULT));
        }
        let connection = tokio::select! {_ = cancel.cancelled()=>return Ok(()),result=connect_upstream(&route,&key,&caps)=>result};
        let mut upstream = match connection {
            Ok(upstream) => upstream,
            Err(fault) => {
                if state.drain_target.is_some() {
                    return Err(fault);
                }
                recovering(&service, &route.id, generation, &fault.message);
                wait_retry(&cancel, &mut retry, &mut commands, generation).await?;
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
            _=cancel.cancelled()=>None,
            result=play_connected(&service,&route,generation,&media,&notify,&mut commands,&cancel,&mut upstream,&mut state,&mirrors)=>Some(result),
        };
        // A voluntary end (stop, disable, quit) says goodbye to the platform;
        // an upstream or protection failure just drops the connection.
        if matches!(result, None | Some(Ok(()))) {
            close_upstream(&mut upstream, &key).await;
        }
        drop(upstream);
        if matches!(&result, Some(Ok(()))) {
            mirrors.finish().await;
        }
        let Some(result) = result else {
            return Ok(());
        };
        if cancel.is_cancelled() {
            return Ok(());
        }
        match result {
            Ok(()) => return Ok(()),
            Err(PlaybackFailure::Terminal(fault)) => return Err(fault),
            Err(PlaybackFailure::AwaitingResume) => continue,
            Err(PlaybackFailure::Upstream(fault)) => {
                if state.drain_target.is_some() {
                    return Err(fault);
                }
                if connected_at.elapsed() >= Duration::from_secs(30) {
                    retry = 0;
                }
                recovering(&service, &route.id, generation, &fault.message);
                // Previously sent source stays selected across retries. A fresh
                // keyframe is selected only at the explicitly requested delay.
                wait_retry(&cancel, &mut retry, &mut commands, generation).await?;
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
            Some(Pending::Live {
                revision, freeze, ..
            }) => Pending::Live {
                after: latest,
                revision,
                started: Instant::now(),
                freeze,
            },
            Some(Pending::Dump {
                target, revision, ..
            }) => Pending::Dump {
                target,
                revision,
                started: Instant::now(),
            },
            _ => self.resume_current(latest),
        });
    }
    /// The transition that restarts the output at its current delay after a
    /// re-anchor (a live start when nothing was sent yet).
    fn resume_current(&self, latest: u64) -> Pending {
        if self.cursor.is_none() {
            Pending::Initial
        } else {
            Pending::Reconnect {
                requested_delay: self.requested_delay,
                after: latest,
                started: Instant::now(),
            }
        }
    }
}

fn recovering(service: &Service, id: &str, generation: u64, detail: &str) {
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
const STOP_FAULT: &str = "Delay protection can no longer be sustained; output stopped";

/// A terminal stop queued for this session.
fn stop_queued(commands: &CommandReceiver, generation: u64) -> bool {
    commands.borrow().as_ref().is_some_and(|action| {
        action.generation == generation && matches!(action.kind, TimelineActionKind::Stop)
    })
}

/// Waits before the next destination attempt. A stop queued
/// meanwhile ends the session at once; any other command stays unread for
/// the playback.
async fn wait_retry(
    cancel: &CancellationToken,
    retry: &mut usize,
    commands: &mut CommandReceiver,
    generation: u64,
) -> EngineResult<()> {
    let seconds = RETRY_SECONDS[(*retry).min(RETRY_SECONDS.len() - 1)];
    *retry = retry.saturating_add(1);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    // A command seen here is marked unread again only
    // on return, so a later stop still wakes this wait.
    let mut unseen = false;
    loop {
        if stop_queued(commands, generation) {
            return Err(Fault(STOP_FAULT));
        }
        let closed = tokio::select! {
            _ = cancel.cancelled() => true,
            _ = tokio::time::sleep_until(deadline) => true,
            changed = commands.changed() => {
                unseen |= changed.is_ok();
                changed.is_err()
            }
        };
        if closed {
            if unseen {
                // Unread until the playback handles it.
                commands.mark_changed();
            }
            return Ok(());
        }
    }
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
    mirrors: &MirrorFanout,
) -> std::result::Result<(), PlaybackFailure> {
    let mut tick = tokio::time::interval(Duration::from_millis(5));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    const PACKETS_PER_BATCH: usize = 32;
    let mut batch_full = false;
    loop {
        if state
            .drain_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(Fault("Drain reached its time limit").into());
        }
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
                let invalidates_mirror_queue = matches!(
                    action.kind,
                    TimelineActionKind::Panic
                        | TimelineActionKind::Dump { .. }
                        | TimelineActionKind::Seek { .. }
                        | TimelineActionKind::Live
                        | TimelineActionKind::CancelDrain
                );
                state.command(action, latest)?;
                if invalidates_mirror_queue {
                    mirrors.reset();
                }
            }
            // A transition superseded while it waited (for its
            // keyframe, a reconnect) is dropped: the output keeps its
            // current delay until the newer command acts.
            let current = state.queued_transition_current(service, &route.id, generation);
            if state.restoring_delay && current != Some(true) {
                return Err(PlaybackFailure::AwaitingResume);
            }
            if current == Some(false) && state.needs_anchor {
                state.pending = Some(state.resume_current(latest));
            }
            let (selected, reanchor) =
                select_packet(service, &route.id, generation, state, latest)?;
            let Some(packet) = selected else {
                if state.drain_target.is_some_and(|target| {
                    state.last_output_source.is_some_and(|sent| sent >= target)
                }) {
                    return Ok(());
                }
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
                    Pending::Dump { revision, .. } => {
                        (Some(revision), latest.saturating_sub(packet.timestamp_ms))
                    }
                    Pending::Reconnect {
                        requested_delay, ..
                    } => (None, requested_delay),
                    Pending::Initial => (None, 0),
                };
                let keyframe = service.history.read(packet.sequence).await?;
                // Superseded during the read, before any
                // configuration is sent: abandoned as before the selection,
                // without reconnecting the destination.
                if state.queued_transition_current(service, &route.id, generation) == Some(false) {
                    if state.restoring_delay {
                        return Err(PlaybackFailure::AwaitingResume);
                    }
                    if state.needs_anchor {
                        state.pending = Some(state.resume_current(latest));
                    }
                    continue;
                }
                let header = parse_media(packet.type_id, &keyframe)?;
                let cts: Vec<(u8, i64)> = header
                    .tracks
                    .iter()
                    .map(|track| (track.id, track.cts))
                    .collect();
                let (contexts, restarted) = {
                    let shared = media.lock().map_err(|_| Fault("Media state unavailable"))?;
                    let reference = shared.reference_video.unwrap_or(0);
                    // The tracks of the anchor message itself; the
                    // reference track may have changed since it was indexed.
                    if header.tracks.iter().any(|track| {
                        !shared.configured_before((rtmp::VIDEO, track.id), packet.sequence)
                    }) {
                        return Err(Fault("Missing video decoder configuration").into());
                    }
                    state.anchor_output = state.next_anchor(&shared.cadence, reference, &cts);
                    // Every video track configured so far restarts on its
                    // own keyframe; those in the anchor message already do.
                    let restarted: HashSet<u8> = shared
                        .contexts
                        .keys()
                        .filter(|(kind, _, slot)| *kind == rtmp::VIDEO && *slot == Slot::Decoder)
                        .map(|(_, track, _)| *track)
                        .filter(|track| !cts.iter().any(|(id, _)| id == track))
                        .collect();
                    // The configurations valid at this keyframe, for
                    // every track, not the latest ones received.
                    (shared.contexts_at(packet.sequence), restarted)
                };
                for (_, context) in &contexts {
                    ensure_announced(&upstream.announced, context)?;
                }
                state.anchor_source = packet.timestamp_ms;
                state.anchor_wall = Instant::now();
                state.awaiting_keyframe = restarted;
                mirrors.reset();
                for (_, mut context) in contexts {
                    context.timestamp = state.anchor_output as u32;
                    context.stream_id = upstream.stream_id;
                    write(&mut upstream.writer, &context)
                        .await
                        .map_err(|_| PlaybackFailure::Upstream(Fault(UPSTREAM_TRANSPORT_FAILED)))?;
                    mirrors.send(context);
                }
                Some((keyframe, revision, delay))
            } else {
                None
            };
            let coded =
                matches!(packet.type_id, rtmp::AUDIO | rtmp::VIDEO) && !packet.configuration;
            // Coded media older than the cut keyframe but interleaved after
            // it belongs to the previous segment (see `output_timestamp`).
            if coded && packet.timestamp_ms < state.anchor_source {
                state.cursor = Some(packet.sequence);
                continue;
            }
            let delta = packet.timestamp_ms.saturating_sub(state.anchor_source);
            let deadline = state.anchor_wall + Duration::from_millis(delta);
            if !reanchor && deadline > Instant::now() {
                break;
            }
            let (payload, transition) = match transition {
                Some((keyframe, revision, delay)) => (keyframe, Some((revision, delay))),
                None => (service.history.read(packet.sequence).await?, None),
            };
            let header = parse_media(packet.type_id, &payload)?;
            if coded && packet.type_id == rtmp::VIDEO {
                if header.class == (MediaClass::Coded { keyframe: true }) {
                    for track in &header.tracks {
                        state.awaiting_keyframe.remove(&track.id);
                    }
                } else if !header.tracks.is_empty()
                    && header
                        .tracks
                        .iter()
                        .all(|track| state.awaiting_keyframe.contains(&track.id))
                {
                    // An inter frame of a track whose keyframe preceded the
                    // anchor in arrival order: undecodable until its next
                    // keyframe. A message also carrying a restarted track
                    // cannot be split and is forwarded.
                    state.cursor = Some(packet.sequence);
                    continue;
                }
            }
            if matches!(header.class, MediaClass::Config | MediaClass::Coded { .. }) {
                // A codec first configured midstream (a new track) is
                // announced by reconnecting; the re-anchor replays it. So is a codec first seen in coded media.
                ensure_header_announced(&upstream.announced, &header)?;
            }
            // A Multitrack message holding several tracks has one timestamp:
            // it must follow the last output of each of them.
            let last = header
                .tracks
                .iter()
                .filter_map(|track| state.last_by_track.get(&(packet.type_id, track.id)))
                .copied()
                .max();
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
            let message = Message {
                csid: packet.csid,
                timestamp: timestamp as u32,
                type_id: packet.type_id,
                stream_id: upstream.stream_id,
                payload: Bytes::copy_from_slice(&payload),
            };
            if state.restoring_delay || transition.is_some() {
                let current = state.queued_transition_current(service, &route.id, generation);
                if state.restoring_delay && current != Some(true) {
                    return Err(PlaybackFailure::AwaitingResume);
                }
                if current == Some(false) {
                    // Superseded after its configurations were sent:
                    // re-anchor at the current delay rather than execute it.
                    return Err(PlaybackFailure::Upstream(Fault(TRANSITION_SUPERSEDED)));
                }
            }
            write(&mut upstream.writer, &message)
                .await
                .map_err(|_| PlaybackFailure::Upstream(Fault(UPSTREAM_TRANSPORT_FAILED)))?;
            mirrors.send(message.clone());
            batch_full = index == PACKETS_PER_BATCH;
            state.cursor = Some(packet.sequence);
            state.last_output = state.last_output.max(timestamp);
            if !packet.configuration {
                for track in &header.tracks {
                    state
                        .last_by_track
                        .insert((packet.type_id, track.id), timestamp);
                }
            }
            if coded && packet.type_id == rtmp::VIDEO {
                for track in &header.tracks {
                    let pts = presentation(timestamp, track.cts);
                    let last = state.last_video_pts.entry(track.id).or_insert(pts);
                    *last = (*last).max(pts);
                }
            }
            if matches!(packet.type_id, rtmp::AUDIO | rtmp::VIDEO) && !packet.configuration {
                state.last_output_source = Some(packet.timestamp_ms);
            }
            if state
                .drain_target
                .is_some_and(|target| packet.timestamp_ms >= target && !packet.configuration)
            {
                return Ok(());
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
                        .applied_at(&route.id, generation, revision, packet.timestamp_ms, latest)
                        .is_ok()
                    {
                        state.restoring_delay = false;
                    }
                }
                drop(controller);
                service.publish();
            }
        }
    }
}

const TRANSITION_SUPERSEDED: &str =
    "Delay command superseded while the output was re-anchoring; re-anchoring at the current delay";
const UNANNOUNCED_CODEC: &str =
    "Destination connected before the Enhanced RTMP codec was known; reconnecting to announce it";

/// Every FourCC of `header`, and capsEx Multitrack for a Multitrack message
/// was announced in the destination `connect`;
/// otherwise the connection is replaced by one that announces it.
fn ensure_header_announced(
    announced: &EnhancedCaps,
    header: &MediaHeader,
) -> std::result::Result<(), PlaybackFailure> {
    if (header.multitrack && announced.caps_ex & CAPS_EX_MULTITRACK == 0)
        || header
            .tracks
            .iter()
            .filter_map(|track| track.fourcc)
            .any(|fourcc| !announced.announces(&fourcc))
    {
        return Err(PlaybackFailure::Upstream(Fault(UNANNOUNCED_CODEC)));
    }
    Ok(())
}
fn ensure_announced(
    announced: &EnhancedCaps,
    message: &Message,
) -> std::result::Result<(), PlaybackFailure> {
    match parse_media(message.type_id, &message.payload) {
        Ok(header) => ensure_header_announced(announced, &header),
        Err(fault) => Err(fault.into()),
    }
}

/// Output DTS of a packet in the segment anchored at `anchor_source` ->
/// `anchor_output`: the source offset is kept unchanged for every track, so
/// a segment is as monotonic as its source and A/V sync is preserved.
/// `None` drops coded media older than the cut keyframe but interleaved after
/// it (RTMP has no cross-track order): it belongs to the previous segment's
/// interval, and stacking it on the anchor repeated that track's DTS.
/// Coded media of a track follows its previous output strictly (a
/// repeated or regressive source timestamp moves 1 ms after it).
/// Metadata and configuration keep the former clamping.
fn output_timestamp(
    anchor_source: u64,
    anchor_output: u64,
    source: u64,
    coded: bool,
    last: Option<u64>,
) -> Option<u64> {
    let floor = match last {
        Some(last) if coded => last.saturating_add(1),
        Some(last) => last,
        None => 0,
    };
    match source.checked_sub(anchor_source) {
        Some(delta) => Some(anchor_output.saturating_add(delta).max(floor)),
        None if coded => None,
        None => Some(anchor_output.max(floor)),
    }
}

/// Presentation time of a frame output at `timestamp` with composition
/// offset `cts`.
fn presentation(timestamp: u64, cts: i64) -> i64 {
    // Saturating near the i64 bounds.
    i64::try_from(timestamp)
        .unwrap_or(i64::MAX)
        .saturating_add(cts)
}

/// Delay left after a dump at least (its keyframe is awaited, frozen).
const DUMP_MIN_REMAINING_MS: u64 = 1000;

/// How long a panic or dump may freeze the output waiting for a
/// keyframe: twice the measured keyframe interval, between 2 and 10 s
/// (10 s when no interval is known yet).
fn freeze_bound(history: &DiskHistory, id: &str, generation: u64, latest: u64) -> Duration {
    let interval = history
        .seek_keyframe(id, generation, latest)
        .and_then(|last| {
            let before = last.timestamp_ms.checked_sub(1)?;
            let previous = history.seek_keyframe(id, generation, before)?;
            Some(last.timestamp_ms - previous.timestamp_ms)
        });
    Duration::from_millis(interval.map_or(10_000, |i| i.saturating_mul(2).clamp(2_000, 10_000)))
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
            Pending::Live {
                after,
                started,
                freeze: false,
                ..
            } => {
                let keyframe = history.first_keyframe_after(id, generation, *after);
                if keyframe.is_none() && started.elapsed() > Duration::from_secs(15) {
                    return Err(Fault("No fresh keyframe for live return within 15 seconds"));
                }
                keyframe
            }
            Pending::Live {
                after,
                started,
                freeze: true,
                ..
            } => {
                let keyframe = history.first_keyframe_after(id, generation, *after);
                let bound = freeze_bound(&history, id, generation, latest);
                if keyframe.is_none() && started.elapsed() > bound {
                    return Err(Fault::owned(format!(
                        "Panic: no live keyframe within {} s; output stopped",
                        bound.as_secs()
                    )));
                }
                keyframe
            }
            Pending::Dump {
                target, started, ..
            } => {
                // A keyframe before the target would resend cut content: the
                // cut is rounded up to the next keyframe, which must leave at
                // least `DUMP_MIN_REMAINING_MS` of delay (never a silent live
                // return). Until then the output is frozen.
                let keyframe = history
                    .first_keyframe_after(id, generation, *target)
                    .filter(|k| k.timestamp_ms.saturating_add(DUMP_MIN_REMAINING_MS) <= latest);
                let bound = freeze_bound(&history, id, generation, latest)
                    + Duration::from_millis(DUMP_MIN_REMAINING_MS);
                if keyframe.is_none() && started.elapsed() > bound {
                    return Err(Fault::owned(format!(
                        "Dump: no keyframe to resume the delayed output within {} s; output stopped",
                        bound.as_secs()
                    )));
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
        // Continue the current segment while waiting for a future live keyframe
        // (never after a panic or a dump: that is the frozen content).
        // Initial/reconnect sessions have no valid output context yet.
        if state.needs_anchor || !matches!(pending, Pending::Live { freeze: false, .. }) {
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
    fn mirror_epoch_makes_queued_packets_stale_on_timeline_reset() {
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let (epoch_changed, _) = watch::channel(0);
        let output = MirrorOutput {
            sender,
            budget: Arc::new(Semaphore::new(MIRROR_QUEUE_BYTES)),
            epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            epoch_changed,
        };
        output.send(Arc::new(Message {
            csid: 6,
            timestamp: 0,
            type_id: rtmp::VIDEO,
            stream_id: 1,
            payload: Bytes::from_static(&[0x17, 1, 0, 0, 0, 42]),
        }));
        output.reset();
        let MirrorCommand::Media(queued) = receiver.try_recv().unwrap() else {
            panic!("expected queued mirror media");
        };
        assert_eq!(queued.epoch, 0);
        assert_eq!(output.epoch.load(Ordering::SeqCst), 1);
    }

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
        assert_eq!(
            pending.join().unwrap().unwrap_err(),
            Fault("Local engine is stopping")
        );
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
            lan: Default::default(),
            twitch: Default::default(),
            metrics: Default::default(),
            desktop: Default::default(),
            secrets: Arc::new(open_delay_core::MemorySecretStore::default()),
            mirror_session_keys: Arc::default(),
            persist_lan_secret_in_config: true,
            logger: Arc::new(crate::logging::FileLogger::disabled()),
            summary: Arc::new(crate::summary::StreamTracker::in_memory()),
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
            publisher(socket, server_service, sessions, None, None, &mut false).await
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
        state.last_by_track.insert((rtmp::VIDEO, 0), 8000);
        state.last_by_track.insert((rtmp::AUDIO, 0), 8028);
        let mut video = TrackCadence::default();
        for source in [0, 33, 67, 100, 133, 167] {
            video.observe(source);
        }
        let mut audio = TrackCadence::default();
        for source in [0, 21, 43, 64, 85, 107] {
            audio.observe(source);
        }
        let cadence = HashMap::from([((rtmp::VIDEO, 0), video), ((rtmp::AUDIO, 0), audio)]);
        let next = state.next_anchor(&cadence, 0, &[(0, 0)]);
        assert!(next >= state.last_by_track[&(rtmp::AUDIO, 0)] + 22);
        // Whole frames past the last video frame, not audio-clock driven:
        // the former anchor 8050 sat half a frame off the grid, and a frame
        // 33 ms later then fell on the same 1/30 s tick (`392 >= 392`).
        assert_eq!(tick(8050), tick(8050 + 33));
        assert_eq!(next, 8067);
        assert_eq!(tick(next), tick(8000) + 2);
        assert_ne!(tick(next), tick(next + 33));
        assert_eq!(Playback::new().next_anchor(&cadence, 0, &[(0, 0)]), 0);

        // The old segment stopped mid-GOP after a P-frame shown 134 ms
        // after its DTS; a keyframe with a 67 ms reorder offset must present
        // one frame after it, not at 8067 + 67 = 8134 (duplicate PTS).
        state.last_video_pts.insert(0, 8134);
        let next = state.next_anchor(&cadence, 0, &[(0, 67)]);
        assert_eq!(next, 8100);
        assert_eq!(tick(next + 67), tick(8134) + 1);
    }
    /// A stop queued while the destination is retried ends the
    /// wait at once instead of after the back-off (up to 30 s).
    #[tokio::test]
    async fn stop_during_upstream_retry_back_off_is_immediate() {
        let (sender, mut receiver) = command_channel();
        let cancel = CancellationToken::new();
        let mut retry = RETRY_SECONDS.len();
        let started = Instant::now();
        let stop = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            sender.send_replace(Some(TimelineAction {
                route_id: "custom".into(),
                generation: 3,
                revision: 9,
                kind: TimelineActionKind::Stop,
            }));
            sender
        });
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            wait_retry(&cancel, &mut retry, &mut receiver, 3),
        )
        .await
        .expect("the back-off ignored the stop");
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(stop.await.unwrap());
    }
    /// A stop queued after another command in the same
    /// back-off still ends the wait at once; the other command alone stays
    /// unread for the playback.
    #[tokio::test]
    async fn stop_after_another_command_during_back_off_is_immediate() {
        let (sender, mut receiver) = command_channel();
        let cancel = CancellationToken::new();
        let action = |revision, kind| {
            Some(TimelineAction {
                route_id: "custom".into(),
                generation: 3,
                revision,
                kind,
            })
        };
        let mut retry = RETRY_SECONDS.len();
        let started = Instant::now();
        let commands = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            sender.send_replace(action(8, TimelineActionKind::Live));
            tokio::time::sleep(Duration::from_millis(200)).await;
            sender.send_replace(action(9, TimelineActionKind::Stop));
            sender
        });
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            wait_retry(&cancel, &mut retry, &mut receiver, 3),
        )
        .await
        .expect("the back-off ignored a stop that followed another command");
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(commands.await.unwrap());

        // A non-stop command alone is left unread for the playback.
        let (sender, mut receiver) = command_channel();
        let mut retry = 0;
        sender.send_replace(action(10, TimelineActionKind::Live));
        wait_retry(&cancel, &mut retry, &mut receiver, 3)
            .await
            .unwrap();
        assert!(receiver.has_changed().unwrap());
    }
    /// An AVC end of sequence is a signal, not coded media (no
    /// clock check: encoders send it at timestamp 0).
    #[test]
    fn avc_end_of_sequence_is_a_signal() {
        let eos = media_message(rtmp::VIDEO, &[0x17, 2, 0, 0, 0]);
        assert_eq!(classify(&eos).unwrap(), MediaClass::Signal);
    }
    /// The received media never overrides the capability
    /// flags the publisher declared for a FourCC in its info map.
    #[test]
    fn observed_media_keeps_declared_fourcc_flags() {
        let declared = Value::object([(
            "videoFourCcInfoMap",
            Value::object([("hvc1", Value::Number(1.0))]),
        )]);
        let mut caps = EnhancedCaps::from_connect(Some(&declared));
        let media = SessionMedia {
            coded_fourccs: vec![*b"hvc1"],
            ..SessionMedia::default()
        };
        caps.observe(&media);
        assert_eq!(caps.video, vec![(*b"hvc1", 1.0)]);
    }
    /// A ManyTracks message repeating a trackId (e.g. millions of
    /// empty `(0, size 0)` entries) or listing more tracks than a type may
    /// have is refused while parsing, before any per-track allocation.
    #[test]
    fn repeated_or_excess_multitrack_entries_are_refused() {
        // Video Multitrack (packet 6), ManyTracks (1) of CodedFramesX (3).
        let many = |ids: &[u8]| {
            let mut payload = vec![0x80 | 1 << 4 | 6, 1 << 4 | 3, b'h', b'v', b'c', b'1'];
            for id in ids {
                payload.extend_from_slice(&[*id, 0, 0, 0]);
            }
            payload
        };
        let ok = parse_ex(&many(&[0, 1]), true).unwrap();
        assert_eq!(ok.tracks.len(), 2);
        let repeated = parse_ex(&many(&[0; 100_000]), true).unwrap_err();
        assert!(repeated.message.contains("repeats track"), "{repeated}");
        let ids: Vec<u8> = (0..=MAX_TRACKS_PER_TYPE as u8).collect();
        let excess = parse_ex(&many(&ids), true).unwrap_err();
        assert!(excess.message.contains("tracks"), "{excess}");
    }
    /// Presentation times near the i64 bounds saturate instead of
    /// overflowing (a panic in debug builds).
    #[test]
    fn extreme_presentation_times_saturate() {
        let mut state = Playback::new();
        state.cursor = Some(1);
        state.last_video_pts.insert(0, i64::MAX - 1);
        let next = state.next_anchor(&HashMap::new(), 0, &[(0, -8_388_608)]);
        assert_eq!(next, i64::MAX as u64);
        assert_eq!(presentation(u64::MAX, 8_388_607), i64::MAX);
        assert_eq!(presentation(1000, -67), 933);
    }
    /// An anchor far past the reference video's last DTS (a long
    /// video stall, an extreme composition offset) is found without walking
    /// every frame interval in between.
    #[test]
    fn distant_anchor_is_found_in_bounded_steps() {
        let mut state = Playback::new();
        state.cursor = Some(1);
        state.last_by_track.insert((rtmp::VIDEO, 0), 1000);
        state.last_output = 1000 + 50_000_000_000;
        let mut video = TrackCadence::default();
        for source in [0, 33, 67, 100] {
            video.observe(source);
        }
        let cadence = HashMap::from([((rtmp::VIDEO, 0), video)]);
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(state.next_anchor(&cadence, 0, &[(0, 0)]));
        });
        let next = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("next_anchor did not finish within 2 s");
        // Whole 33/34/33 ms cycles, then the first step reaching the floor.
        assert_eq!(next, 1000 + 50_000_000_033);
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
    /// E-RTMP ExVideoTagHeader: IsExHeader | FrameType << 4 | PacketType,
    /// then the FourCC; SI24 CTS only for CodedFrames of avc1/hvc1.
    fn ex_video(frame: u8, packet: u8, fourcc: &[u8; 4], body: &[u8]) -> Message {
        let mut payload = vec![0x80 | frame << 4 | packet];
        payload.extend_from_slice(fourcc);
        payload.extend_from_slice(body);
        Message {
            csid: 6,
            timestamp: 0,
            type_id: rtmp::VIDEO,
            stream_id: 1,
            payload: payload.into(),
        }
    }
    const KEY: MediaClass = MediaClass::Coded { keyframe: true };
    const INTER: MediaClass = MediaClass::Coded { keyframe: false };
    #[test]
    fn enhanced_hevc_header_carries_configuration_keyframes_and_cts() {
        assert_eq!(
            classify(&ex_video(1, 0, b"hvc1", &[1, 2, 3])).unwrap(),
            MediaClass::Config
        );
        let coded = ex_video(1, 1, b"hvc1", &[0, 0, 67, 9]);
        assert_eq!(classify(&coded).unwrap(), KEY);
        assert_eq!(composition_offset(rtmp::VIDEO, &coded.payload), 67);
        let negative = ex_video(2, 1, b"hvc1", &[0xff, 0xff, 0xdf, 9]);
        assert_eq!(classify(&negative).unwrap(), INTER);
        assert_eq!(composition_offset(rtmp::VIDEO, &negative.payload), -33);
        // CodedFramesX: no SI24 on the wire, CTS implied zero; the first
        // body byte must not be read as an offset.
        let x = ex_video(2, 3, b"hvc1", &[0, 0, 67]);
        assert_eq!(classify(&x).unwrap(), INTER);
        assert_eq!(composition_offset(rtmp::VIDEO, &x.payload), 0);
        assert_eq!(
            classify(&ex_video(1, 3, b"hvc1", &[9])).unwrap(),
            KEY,
            "keyframe = FrameType 1"
        );
        // SequenceEnd is forwarded but is neither context nor media.
        assert_eq!(
            classify(&ex_video(1, 2, b"hvc1", &[])).unwrap(),
            MediaClass::Signal
        );
        // Metadata (HDR colorInfo) is replaceable context; FrameType ignored.
        assert_eq!(
            classify(&ex_video(5, 4, b"hvc1", &[2, 0, 9])).unwrap(),
            MediaClass::Context
        );
        // Enhanced AVC carries a CTS too.
        let avc = ex_video(2, 1, b"avc1", &[0, 0, 33, 1]);
        assert_eq!(classify(&avc).unwrap(), INTER);
        assert_eq!(composition_offset(rtmp::VIDEO, &avc.payload), 33);
    }
    #[test]
    fn enhanced_av1_and_vp9_have_no_composition_offset() {
        assert_eq!(
            classify(&ex_video(1, 0, b"av01", &[0x81, 0, 0])).unwrap(),
            MediaClass::Config
        );
        // AV1 CodedFrames has no SI24: the OBUs start right after the FourCC.
        let av1 = ex_video(1, 1, b"av01", &[0x12, 0, 0x0a]);
        assert_eq!(classify(&av1).unwrap(), KEY);
        assert_eq!(composition_offset(rtmp::VIDEO, &av1.payload), 0);
        assert_eq!(classify(&ex_video(2, 1, b"av01", &[0x32])).unwrap(), INTER);
        let vp9 = ex_video(1, 1, b"vp09", &[0x82, 0x49, 0x83]);
        assert_eq!(classify(&vp9).unwrap(), KEY);
        assert_eq!(composition_offset(rtmp::VIDEO, &vp9.payload), 0);
        // 0x97 = ExHeader keyframe ModEx: never read as legacy AVC (codec 7).
        assert_eq!(composition_offset(rtmp::VIDEO, &[0x97, 1, 0, 0, 67]), 0);
    }
    #[test]
    fn enhanced_modex_is_parsed_through_to_the_real_packet() {
        // ModEx TimestampOffsetNano (3 bytes), then CodedFrames hvc1 + CTS.
        let payload = [
            0x97, 2, 0x00, 0x01, 0x02, 0x01, b'h', b'v', b'c', b'1', 0, 0, 67, 9,
        ];
        let message = Message {
            payload: Bytes::copy_from_slice(&payload),
            ..ex_video(1, 1, b"hvc1", &[])
        };
        assert_eq!(classify(&message).unwrap(), KEY);
        assert_eq!(composition_offset(rtmp::VIDEO, &payload), 67);
        let truncated = Message {
            payload: Bytes::copy_from_slice(&payload[..4]),
            ..message
        };
        assert!(classify(&truncated).is_err());
    }
    #[test]
    fn unknown_fourcc_and_out_of_scope_enhanced_features_are_explicit_errors() {
        let unknown = classify(&ex_video(1, 0, b"vvc1", &[1])).unwrap_err();
        assert!(unknown.message.contains("'vvc1'"), "{unknown}");
        let binary = classify(&ex_video(1, 0, &[0, 1, 2, 3], &[1])).unwrap_err();
        assert!(binary.message.contains("0x00010203"), "{binary}");
        // Multitrack (packet type 6) with a reserved AvMultitrackType (3).
        let multitrack = Message {
            payload: Bytes::from_static(&[0x96, 0x31, b'h', b'v', b'c', b'1', 0, 0, 0, 0]),
            ..ex_video(1, 1, b"hvc1", &[])
        };
        let error = classify(&multitrack).unwrap_err();
        assert!(error.message.contains("multitrack type"), "{error}");
        assert!(classify(&ex_video(1, 5, b"av01", &[1])).is_err());
        assert!(classify(&ex_video(1, 9, b"hvc1", &[1])).is_err());
        let audio = Message {
            type_id: rtmp::AUDIO,
            payload: Bytes::from_static(&[0x90, b'v', b'o', b'r', b'b']),
            ..ex_video(1, 1, b"hvc1", &[])
        };
        let error = classify(&audio).unwrap_err();
        assert!(error.message.contains("audio codec 'vorb'"), "{error}");
    }
    #[test]
    fn publisher_codec_announcement_is_relayed_to_the_destination_connect() {
        let obs = Value::object([
            ("app", Value::String("live".into())),
            (
                "fourCcList",
                Value::StrictArray(vec![
                    Value::String("hvc1".into()),
                    Value::String("Opus".into()),
                    Value::String("vvc1".into()),
                ]),
            ),
            ("capsEx", Value::Number(15.0)),
        ]);
        let mut caps = EnhancedCaps::from_connect(Some(&obs));
        assert!(caps.announces(b"hvc1") && !caps.announces(b"av01"));
        assert!(caps.announces(b"Opus"));
        // Multitrack, ModEx and nano offsets are relayed; Reconnect is not:
        // this engine never acts on a destination's ReconnectRequest.
        assert_eq!(caps.caps_ex, 0x0e);
        caps.add(*b"av01", FOURCC_CAN_FORWARD);
        let fields = caps.connect_fields();
        assert_eq!(
            fields[0],
            (
                "fourCcList".to_owned(),
                Value::StrictArray(vec![
                    Value::String("hvc1".into()),
                    Value::String("av01".into()),
                    Value::String("Opus".into())
                ])
            )
        );
        assert!(fields.iter().all(|(name, _)| name != "videoFourCcInfoMap"));
        let v2 = Value::object([(
            "videoFourCcInfoMap",
            Value::object([("*", Value::Number(4.0)), ("hvc1", Value::Number(3.0))]),
        )]);
        let caps = EnhancedCaps::from_connect(Some(&v2));
        assert!(ENHANCED_VIDEO_FOURCCS.iter().all(|f| caps.announces(f)));
        let map = caps
            .connect_fields()
            .into_iter()
            .find(|(name, _)| name == "videoFourCcInfoMap")
            .unwrap()
            .1;
        assert_eq!(map.get("hvc1"), Some(&Value::Number(3.0)));
        assert_eq!(map.get("av01"), Some(&Value::Number(4.0)));
        // A legacy H.264 publisher keeps the former connect untouched.
        let legacy = EnhancedCaps::from_connect(Some(&Value::object([(
            "app",
            Value::String("live".into()),
        )])));
        assert!(legacy.connect_fields().is_empty());
    }
    #[test]
    fn hevc_reanchor_keeps_presentation_after_everything_already_sent() {
        // Same guarantee as AVC, the CTS now read from an ExHeader.
        let mut state = Playback::new();
        state.cursor = Some(100);
        state.last_output = 8000;
        state.last_by_track.insert((rtmp::VIDEO, 0), 8000);
        state.last_video_pts.insert(0, 8134);
        let mut video = TrackCadence::default();
        for source in [0, 33, 67, 100, 133, 167] {
            video.observe(source);
        }
        let cadence = HashMap::from([((rtmp::VIDEO, 0), video)]);
        let keyframe = ex_video(1, 1, b"hvc1", &[0, 0, 67]);
        let cts = [(0, composition_offset(rtmp::VIDEO, &keyframe.payload))];
        let next = state.next_anchor(&cadence, 0, &cts);
        assert_eq!(next, 8100);
        // AV1 (no CTS): one whole frame after the last presentation time.
        let keyframe = ex_video(1, 1, b"av01", &[0x12]);
        state.last_video_pts.insert(0, 8000);
        let cts = [(0, composition_offset(rtmp::VIDEO, &keyframe.payload))];
        let next = state.next_anchor(&cadence, 0, &cts);
        assert_eq!(next, 8033);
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
            KEY
        );
        assert_eq!(
            classify(&message(rtmp::VIDEO, vec![0x17, 0, 0, 0, 0])).unwrap(),
            MediaClass::Config
        );
        assert_eq!(
            classify(&message(rtmp::AUDIO, vec![0xaf, 1, 0])).unwrap(),
            INTER
        );
    }
    fn media_message(type_id: u8, payload: &[u8]) -> Message {
        Message {
            csid: if type_id == rtmp::VIDEO { 6 } else { 4 },
            timestamp: 0,
            type_id,
            stream_id: 1,
            payload: Bytes::copy_from_slice(payload),
        }
    }
    fn header(type_id: u8, payload: &[u8]) -> MediaHeader {
        parse_media(type_id, payload).unwrap()
    }
    fn track(id: u8, fourcc: &[u8; 4], cts: i64) -> TrackInfo {
        TrackInfo {
            id,
            fourcc: Some(*fourcc),
            cts,
        }
    }
    #[test]
    fn enhanced_audio_opus_aac_ac3_are_passthrough_tracks() {
        // ExAudioTagHeader: SoundFormat 9 << 4 | AudioPacketType, FourCC.
        let ex = |packet: u8, fourcc: &[u8; 4], body: &[u8]| {
            let mut payload = vec![0x90 | packet];
            payload.extend_from_slice(fourcc);
            payload.extend_from_slice(body);
            media_message(rtmp::AUDIO, &payload)
        };
        for fourcc in ENHANCED_AUDIO_FOURCCS {
            let start = ex(0, &fourcc, &[1, 2]);
            assert_eq!(classify(&start).unwrap(), MediaClass::Config, "{fourcc:?}");
            let coded = ex(1, &fourcc, &[9, 9]);
            assert_eq!(classify(&coded).unwrap(), INTER, "{fourcc:?}");
            let parsed = header(rtmp::AUDIO, &coded.payload);
            assert_eq!(parsed.tracks, vec![track(0, &fourcc, 0)]);
            assert!(!parsed.multitrack);
            assert_eq!(
                classify(&ex(2, &fourcc, &[])).unwrap(),
                MediaClass::Signal,
                "SequenceEnd"
            );
        }
        // Named cases of the audit: Opus, AAC (mp4a), AC-3.
        assert_eq!(
            classify(&ex(0, b"Opus", b"OpusHead")).unwrap(),
            MediaClass::Config
        );
        assert_eq!(classify(&ex(1, b"mp4a", &[0x21])).unwrap(), INTER);
        assert_eq!(classify(&ex(1, b"ac-3", &[0x0b, 0x77])).unwrap(), INTER);
        // MultichannelConfig: retained context of its own (Native order,
        // 2 channels, FL|FR flags), replayed beside the SequenceStart.
        let channels = header(rtmp::AUDIO, &ex(4, b"Opus", &[1, 2, 0, 0, 0, 3]).payload);
        assert_eq!(
            (channels.class, channels.slot),
            (MediaClass::Config, Slot::Multichannel)
        );
        // ModEx (3 bytes of TimestampOffsetNano), then CodedFrames Opus.
        let modex = media_message(
            rtmp::AUDIO,
            &[0x97, 2, 0, 1, 2, 0x01, b'O', b'p', b'u', b's', 9],
        );
        assert_eq!(classify(&modex).unwrap(), INTER);
        let unknown = classify(&ex(1, b"vorb", &[1])).unwrap_err();
        assert!(unknown.message.contains("'vorb'"), "{unknown}");
        assert!(
            classify(&ex(3, b"Opus", &[1])).is_err(),
            "reserved packet type"
        );
        assert!(classify(&media_message(rtmp::AUDIO, &[0x90, b'O'])).is_err());
        // Legacy MP3 stays refused, legacy AAC is unchanged (track 0).
        assert!(classify(&media_message(rtmp::AUDIO, &[0x2f, 1])).is_err());
        let aac = header(rtmp::AUDIO, &[0xaf, 1, 0x21]);
        assert_eq!(aac.class, INTER);
        assert_eq!(
            aac.tracks,
            vec![TrackInfo {
                id: 0,
                fourcc: None,
                cts: 0
            }]
        );
    }
    #[test]
    fn multitrack_video_and_audio_list_every_track() {
        // OneTrack (OBS track 1): hvc1 CodedFrames, trackId 1, CTS 67.
        let one = header(
            rtmp::VIDEO,
            &[0x96, 0x01, b'h', b'v', b'c', b'1', 1, 0, 0, 67, 9],
        );
        assert_eq!(one.class, KEY);
        assert!(one.multitrack);
        assert_eq!(one.tracks, vec![track(1, b"hvc1", 67)]);
        // ManyTracks, shared avc1, inter frame: each track sized (UI24).
        let many = header(
            rtmp::VIDEO,
            &[
                0xa6, 0x11, b'a', b'v', b'c', b'1', 0, 0, 0, 4, 0, 0, 33, 7, 2, 0, 0, 4, 0, 0, 0, 8,
            ],
        );
        assert_eq!(many.class, INTER);
        assert_eq!(
            many.tracks,
            vec![track(0, b"avc1", 33), track(2, b"avc1", 0)]
        );
        // ManyTracksManyCodecs SequenceStart: a FourCC per track.
        let mixed = header(
            rtmp::VIDEO,
            &[
                0x96, 0x20, b'h', b'v', b'c', b'1', 0, 0, 0, 2, 1, 2, b'a', b'v', b'0', b'1', 1, 0,
                0, 1, 3,
            ],
        );
        assert_eq!(mixed.class, MediaClass::Config);
        assert_eq!(
            mixed.tracks,
            vec![track(0, b"hvc1", 0), track(1, b"av01", 0)]
        );
        // Audio: OneTrack (ffmpeg/OBS track 1), ManyTracks, ManyTracksManyCodecs.
        let one = header(rtmp::AUDIO, &[0x95, 0x01, b'O', b'p', b'u', b's', 1, 9]);
        assert_eq!(
            (one.class, one.tracks.clone()),
            (INTER, vec![track(1, b"Opus", 0)])
        );
        let many = header(
            rtmp::AUDIO,
            &[
                0x95, 0x11, b'a', b'c', b'-', b'3', 0, 0, 0, 1, 7, 1, 0, 0, 1, 8,
            ],
        );
        assert_eq!(
            many.tracks,
            vec![track(0, b"ac-3", 0), track(1, b"ac-3", 0)]
        );
        let mixed = header(
            rtmp::AUDIO,
            &[
                0x95, 0x20, b'O', b'p', b'u', b's', 0, 0, 0, 1, 7, b'm', b'p', b'4', b'a', 1, 0, 0,
                2, 0x12, 0x10,
            ],
        );
        assert_eq!(mixed.class, MediaClass::Config);
        assert_eq!(
            mixed.tracks,
            vec![track(0, b"Opus", 0), track(1, b"mp4a", 0)]
        );
        // Malformed: track size beyond the payload, nested multitrack, no
        // track at all, reserved AvMultitrackType, unknown per-track codec.
        for (kind, payload) in [
            (
                rtmp::VIDEO,
                &[0x96, 0x11, b'a', b'v', b'c', b'1', 0, 0, 0, 9, 1][..],
            ),
            (rtmp::VIDEO, &[0x96, 0x06, b'a', b'v', b'c', b'1', 0][..]),
            (rtmp::VIDEO, &[0x96, 0x11, b'a', b'v', b'c', b'1'][..]),
            (rtmp::AUDIO, &[0x95, 0x35, b'O', b'p', b'u', b's', 0][..]),
            (
                rtmp::AUDIO,
                &[0x95, 0x21, b'x', b'x', b'x', b'x', 0, 0, 0, 1, 7][..],
            ),
        ] {
            assert!(parse_media(kind, payload).is_err(), "{payload:?} accepted");
        }
    }
    #[test]
    fn multitrack_reanchor_clears_every_track() {
        let mut state = Playback::new();
        state.cursor = Some(1);
        state.last_output = 8030;
        state.last_by_track.insert((rtmp::VIDEO, 0), 8000);
        state.last_by_track.insert((rtmp::VIDEO, 1), 8000);
        state.last_by_track.insert((rtmp::AUDIO, 0), 7990);
        state.last_by_track.insert((rtmp::AUDIO, 1), 8030);
        let mut video = TrackCadence::default();
        let mut audio = TrackCadence::default();
        for (v, a) in [0, 33, 67, 100, 133, 167]
            .into_iter()
            .zip([0, 21, 43, 64, 85, 107])
        {
            video.observe(v);
            audio.observe(a);
        }
        let mut second = TrackCadence::default();
        for source in [0, 33, 67] {
            second.observe(source);
        }
        let cadence = HashMap::from([
            ((rtmp::VIDEO, 0), video),
            ((rtmp::VIDEO, 1), second),
            ((rtmp::AUDIO, 1), audio),
        ]);
        // Audio track 1 ended last (8030 + 22): next grid frame of track 0.
        assert_eq!(state.next_anchor(&cadence, 0, &[(0, 0), (1, 0)]), 8067);
        // Video track 1 presented up to 8150: its keyframe must come later.
        state.last_video_pts.insert(1, 8150);
        assert_eq!(state.next_anchor(&cadence, 0, &[(0, 0), (1, 0)]), 8167);
        // Reference track 1 (no track 0): the grid follows track 1.
        let mut solo = Playback::new();
        solo.cursor = Some(1);
        solo.last_output = 4000;
        solo.last_by_track.insert((rtmp::VIDEO, 1), 4000);
        assert_eq!(solo.next_anchor(&cadence, 1, &[(1, 0)]), 4033);
    }
    #[test]
    fn aggregate_messages_are_unpacked_or_refused() {
        let tag = |type_id: u8, ts: u32, body: &[u8]| {
            let size = body.len() as u32;
            let mut tag = vec![type_id];
            tag.extend_from_slice(&size.to_be_bytes()[1..]);
            tag.extend_from_slice(&ts.to_be_bytes()[1..]);
            tag.extend_from_slice(&[0, 0, 0, 0]);
            tag.extend_from_slice(body);
            tag.extend_from_slice(&(11 + size).to_be_bytes());
            tag
        };
        let mut payload = tag(rtmp::VIDEO, 700, &[0x17, 1, 0, 0, 0, 1]);
        payload.extend(tag(rtmp::AUDIO, 720, &[0xaf, 1, 2]));
        let aggregate = Message {
            timestamp: 100,
            type_id: rtmp::AGGREGATE,
            ..media_message(rtmp::VIDEO, &payload)
        };
        let parts = media_messages(aggregate.clone()).unwrap();
        assert_eq!(
            parts
                .iter()
                .map(|part| (part.type_id, part.timestamp))
                .collect::<Vec<_>>(),
            vec![(rtmp::VIDEO, 100), (rtmp::AUDIO, 120)]
        );
        let malformed = Message {
            payload: aggregate.payload.slice(..payload.len() - 1),
            ..aggregate
        };
        let error = media_messages(malformed).unwrap_err();
        assert!(
            error.message.contains("Malformed RTMP aggregate"),
            "{error}"
        );
        let plain = media_message(rtmp::AUDIO, &[0xaf, 1, 2]);
        assert_eq!(media_messages(plain.clone()).unwrap(), vec![plain]);
    }
    #[test]
    fn midstream_configuration_change_is_kept_with_its_history_position() {
        let directory = tempfile::tempdir().unwrap();
        let service = fault_service(directory.path());
        let media = Arc::new(Mutex::new(SessionMedia::default()));
        let mut clock = SourceClock::default();
        let config = |tag: u8| media_message(rtmp::VIDEO, &[0x17, 0, 0, 0, 0, 1, tag]);
        let keyframe = |timestamp: u32| Message {
            timestamp,
            ..media_message(rtmp::VIDEO, &[0x17, 1, 0, 0, 0, 9])
        };
        for message in [config(0xa), keyframe(0), config(0xb), keyframe(1000)] {
            append_media(&service, "custom", 1, &media, &mut clock, &message, 0)
                .expect("a new configuration is accepted midstream");
        }
        let (first, second) = {
            let history = service.history.index().unwrap();
            (
                history.seek_keyframe("custom", 1, 0).unwrap().sequence,
                history.seek_keyframe("custom", 1, 1000).unwrap().sequence,
            )
        };
        let shared = media.lock().unwrap();
        let at = |sequence| {
            shared
                .contexts_at(sequence)
                .into_iter()
                .map(|(_, message)| message.payload[6])
                .collect::<Vec<_>>()
        };
        assert_eq!(at(first), vec![0xa], "replay before the change");
        assert_eq!(at(second), vec![0xb], "replay after the change");
        drop(shared);
        // Superseded configurations are forgotten once their history is gone.
        media.lock().unwrap().prune_contexts(second);
        assert_eq!(
            media.lock().unwrap().contexts[&(rtmp::VIDEO, 0, Slot::Decoder)].len(),
            1
        );
    }
    /// One FLV tag of an Aggregate payload.
    fn flv_tag(type_id: u8, timestamp: u32, body: &[u8]) -> Vec<u8> {
        let size = body.len() as u32;
        let mut tag = vec![type_id];
        tag.extend_from_slice(&size.to_be_bytes()[1..]);
        tag.extend_from_slice(&timestamp.to_be_bytes()[1..]);
        tag.extend_from_slice(&[0, 0, 0, 0]);
        tag.extend_from_slice(body);
        tag.extend_from_slice(&(11 + size).to_be_bytes());
        tag
    }
    /// A context split out of a 4 MiB Aggregate keeps only its own
    /// bytes alive, never the whole Aggregate buffer.
    #[test]
    fn context_from_an_aggregate_owns_only_its_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let service = fault_service(directory.path());
        let media = Arc::new(Mutex::new(SessionMedia::default()));
        let mut clock = SourceClock::default();
        let mut payload = flv_tag(rtmp::VIDEO, 0, &[0x17, 0, 0, 0, 0, 1, 0x64]);
        let mut frame = vec![0x17, 1, 0, 0, 0];
        frame.resize(4 * 1024 * 1024, 0);
        payload.extend(flv_tag(rtmp::VIDEO, 0, &frame));
        let aggregate = Message {
            type_id: rtmp::AGGREGATE,
            ..media_message(rtmp::VIDEO, &payload)
        };
        let source = aggregate.payload.as_ptr_range();
        let parts = media_messages(aggregate).unwrap();
        append_media(&service, "custom", 1, &media, &mut clock, &parts[0], 0).unwrap();
        drop(parts);
        let shared = media.lock().unwrap();
        let retained = &shared.contexts[&(rtmp::VIDEO, 0, Slot::Decoder)][0]
            .1
            .payload;
        assert_eq!(retained.len(), 7);
        assert!(
            !source.contains(&retained.as_ptr()),
            "the retained context still points into the Aggregate buffer"
        );
        assert_eq!(shared.context_bytes, 7);
    }
    /// The packet budget bounds an Aggregate before it is split.
    #[test]
    fn aggregate_over_the_packet_budget_is_refused_before_splitting() {
        let mut frame = vec![0x27, 1, 0, 0, 0];
        frame.resize(MAX_PACKET_BYTES, 0);
        let aggregate = Message {
            type_id: rtmp::AGGREGATE,
            ..media_message(rtmp::VIDEO, &flv_tag(rtmp::VIDEO, 0, &frame))
        };
        let error = media_messages(aggregate).unwrap_err();
        assert!(error.message.contains("packet budget"), "{error}");
    }
    /// An aggregate over the sub-message cap is an explicit fault.
    #[test]
    fn aggregate_over_the_sub_message_cap_is_an_explicit_fault() {
        let tag = flv_tag(rtmp::AUDIO, 0, &[0xaf, 1]);
        let payload: Vec<u8> = tag
            .iter()
            .copied()
            .cycle()
            .take(tag.len() * (rtmp::MAX_AGGREGATE_PARTS + 1))
            .collect();
        let aggregate = Message {
            type_id: rtmp::AGGREGATE,
            ..media_message(rtmp::AUDIO, &payload)
        };
        let error = media_messages(aggregate).unwrap_err();
        assert!(error.message.contains("1024 sub-messages"), "{error}");
    }
    /// A publisher cannot open an unbounded number of tracks.
    #[test]
    fn too_many_tracks_of_one_type_is_a_fault() {
        let directory = tempfile::tempdir().unwrap();
        let service = fault_service(directory.path());
        let media = Arc::new(Mutex::new(SessionMedia::default()));
        let mut clock = SourceClock::default();
        let config = |track: u8| {
            media_message(
                rtmp::VIDEO,
                &[0x96, 0x00, b'h', b'v', b'c', b'1', track, 0xc1, track],
            )
        };
        for track in 0..MAX_TRACKS_PER_TYPE as u8 {
            append_media(&service, "custom", 1, &media, &mut clock, &config(track), 0)
                .expect("OBS multitrack stays within the track budget");
        }
        // Audio has its own budget.
        append_media(
            &service,
            "custom",
            1,
            &media,
            &mut clock,
            &media_message(rtmp::AUDIO, &[0xaf, 0, 0x12, 0x10]),
            0,
        )
        .unwrap();
        let error = append_media(
            &service,
            "custom",
            1,
            &media,
            &mut clock,
            &config(MAX_TRACKS_PER_TYPE as u8),
            0,
        )
        .unwrap_err();
        assert!(error.message.contains("Too many media tracks"), "{error}");
    }
    /// Retained context bytes are bounded per session.
    #[test]
    fn retained_context_byte_budget_is_a_fault() {
        let directory = tempfile::tempdir().unwrap();
        let service = fault_service(directory.path());
        let media = Arc::new(Mutex::new(SessionMedia::default()));
        let mut clock = SourceClock::default();
        let config = |version: u8| {
            let mut payload = vec![0x17, 0, 0, 0, 0, 1, version];
            payload.resize(MAX_CONTEXT_BYTES, version);
            media_message(rtmp::VIDEO, &payload)
        };
        let fits = MAX_RETAINED_CONTEXT_BYTES / MAX_CONTEXT_BYTES;
        for version in 0..fits as u8 {
            append_media(
                &service,
                "custom",
                1,
                &media,
                &mut clock,
                &config(version),
                0,
            )
            .expect("within the retained context budget");
        }
        // An identical resend is not retained again.
        append_media(
            &service,
            "custom",
            1,
            &media,
            &mut clock,
            &config(fits as u8 - 1),
            0,
        )
        .expect("an identical resend costs nothing");
        let error =
            append_media(&service, "custom", 1, &media, &mut clock, &config(0xee), 0).unwrap_err();
        assert!(
            error.message.contains("Codec context budget exceeded"),
            "{error}"
        );
        assert_eq!(
            media.lock().unwrap().context_bytes,
            fits * MAX_CONTEXT_BYTES,
            "a refused context leaves no trace"
        );
        // Pruned versions release their budget.
        let mut shared = media.lock().unwrap();
        shared.prune_contexts(u64::MAX);
        assert_eq!(shared.context_bytes, MAX_CONTEXT_BYTES);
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
            mirrors: Vec::new(),
        };
        let mut upstream =
            connect_upstream(&route, "test-key?temporary=1", &EnhancedCaps::default())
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
            lan: Default::default(),
            twitch: Default::default(),
            metrics: Default::default(),
            desktop: Default::default(),
            secrets: Arc::new(open_delay_core::MemorySecretStore::default()),
            mirror_session_keys: Arc::default(),
            persist_lan_secret_in_config: true,
            logger: Arc::new(crate::logging::FileLogger::disabled()),
            summary: Arc::new(crate::summary::StreamTracker::in_memory()),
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

    /// Only loopback and private IPv4 (RFC 1918, link-local) peers
    /// reach the LAN admission; CGNAT, public and IPv6 peers are refused.
    #[test]
    fn peers_are_classified_loopback_private_or_public() {
        let class = |text: &str| classify_peer(text.parse().unwrap());
        for loopback in ["127.0.0.1", "127.0.0.2", "::1", "::ffff:127.0.0.1"] {
            assert_eq!(class(loopback), PeerClass::Loopback, "{loopback}");
        }
        for lan in [
            "10.0.0.5",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.20",
            "169.254.10.1",
            "::ffff:192.168.1.20",
        ] {
            assert_eq!(class(lan), PeerClass::Lan, "{lan}");
        }
        for public in [
            "8.8.8.8",
            "172.32.0.1",
            "100.64.0.1",
            "100.127.255.254",
            "192.0.2.1",
            "0.0.0.0",
            "255.255.255.255",
            "2001:db8::1",
            "fe80::1",
            "fd00::1",
        ] {
            assert_eq!(class(public), PeerClass::Public, "{public}");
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
            classify_peer,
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
            // Sequence 1: the configuration seeded by `seed_keyframes`.
            contexts: HashMap::from([(
                (rtmp::VIDEO, 0, Slot::Decoder),
                VecDeque::from([(
                    1,
                    Message {
                        csid: 6,
                        timestamp: 0,
                        type_id: rtmp::VIDEO,
                        stream_id: 1,
                        payload: vec![0x17, 0, 0, 0, 0, 1].into(),
                    },
                )]),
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
            announced: EnhancedCaps::default(),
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
                &MirrorFanout {
                    outputs: Vec::new(),
                },
            ),
        )
        .await
        .unwrap();
        assert!(matches!(
            result,
            Err(PlaybackFailure::Upstream(fault)) if fault == Fault(UPSTREAM_TRANSPORT_FAILED)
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
        assert_eq!(rejected.message, UPSTREAM_REJECTED);
        assert_ne!(rejected.message, UPSTREAM_TRANSPORT_FAILED);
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
            mirrors: Vec::new(),
        };
        let _ = timeout(
            Duration::from_secs(3),
            connect_upstream(&route, "k", &EnhancedCaps::default()),
        )
        .await;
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
        // The poisoned controller is recovered, not skipped, and the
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

    #[test]
    fn segment_mapping_keeps_each_track_dts_strictly_increasing() {
        let map = |source, coded, last| output_timestamp(1000, 5000, source, coded, last);
        // Two coded packets of one track with the same source timestamp.
        assert_eq!(map(1021, true, Some(5021)), Some(5022));
        // Then a regressive source timestamp on that track.
        assert_eq!(map(1010, true, Some(5022)), Some(5023));
        // First packet of the track in the segment: the plain mapping.
        assert_eq!(map(1000, true, None), Some(5000));
        // Configuration and metadata may share the previous DTS.
        assert_eq!(map(1001, false, Some(5003)), Some(5003));
    }

    /// The last `History` dropped on a runtime thread does not wait for
    /// the disk writer; the ring is still removed once the writer is done.
    #[test]
    fn dropping_history_on_a_runtime_thread_does_not_wait_for_the_disk() {
        let directory = tempfile::tempdir().unwrap();
        let ring = directory.path().join("rr7.ring");
        let hook: WriteHook = Box::new(|_| std::thread::sleep(Duration::from_millis(1500)));
        let history = History::with_writer(
            DiskHistory::new(&ring, 1024 * 1024, 4096).unwrap(),
            1024 * 1024,
            Some(hook),
        )
        .unwrap();
        history
            .append(
                "custom",
                1,
                0,
                &media_message(rtmp::VIDEO, &[0x17, 0, 0, 0, 0, 1]),
                false,
                true,
            )
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let elapsed = runtime.block_on(async move {
            let started = std::time::Instant::now();
            drop(history);
            started.elapsed()
        });
        assert!(
            elapsed < Duration::from_millis(500),
            "drop blocked the runtime thread for {elapsed:?}"
        );
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while ring.exists() {
            assert!(std::time::Instant::now() < end, "ring never removed");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A panic of the writer thread is reported when the history closes.
    #[test]
    fn writer_thread_panic_is_reported() {
        let directory = tempfile::tempdir().unwrap();
        let hook: WriteHook = Box::new(|_| panic!("injected writer panic"));
        let history = History::with_writer(
            DiskHistory::new(directory.path().join("sf3.ring"), 1024 * 1024, 4096).unwrap(),
            1024 * 1024,
            Some(hook),
        )
        .unwrap();
        let logged = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = logged.clone();
        history.set_reporter(Arc::new(move |level, message| {
            sink.lock().unwrap().push(format!("{level}: {message}"));
        }));
        history
            .append(
                "custom",
                1,
                0,
                &media_message(rtmp::VIDEO, &[0x17, 0, 0, 0, 0, 1]),
                false,
                true,
            )
            .unwrap();
        history.close();
        let logged = logged.lock().unwrap().clone();
        assert!(
            logged
                .iter()
                .any(|m| m.starts_with("error") && m.contains("writer thread panicked")),
            "{logged:?}"
        );
    }

    /// The io cause (kind and message) of a history failure is kept.
    #[test]
    fn history_failures_keep_their_io_cause() {
        let error = HistoryError::Io(std::io::Error::new(
            std::io::ErrorKind::StorageFull,
            "disk full",
        ));
        assert_eq!(history_cause(&error), "StorageFull: disk full");
    }

    /// A retained header that no longer parses is counted, not skipped
    /// silently, when the destination capabilities are negotiated.
    #[test]
    fn unreadable_retained_header_is_counted_in_caps_negotiation() {
        let mut media = SessionMedia::default();
        media.contexts.insert(
            (rtmp::VIDEO, 0, Slot::Decoder),
            VecDeque::from([(1, media_message(rtmp::VIDEO, &[0x12, 0]))]),
        );
        let mut caps = EnhancedCaps::default();
        assert_eq!(caps.observe(&media), 1);
    }
}
