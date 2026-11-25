use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

/// Default bound on retained packet metadata entries (all routes together).
pub const DEFAULT_ENTRY_CAPACITY: usize = 200_000;

#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    #[error("Storage I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("Media packet is larger than the history budget")]
    PacketTooLarge,
    #[error("Media packet has expired from the ring")]
    Expired,
    #[error("History capacity must be nonzero")]
    InvalidCapacity,
    #[error("Media sequence counter exhausted")]
    SequenceExhausted,
    /// Only returned under [`EntryLimitPolicy::Reject`].
    #[error("History packet entry limit reached")]
    EntryLimit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PacketMeta {
    pub sequence: u64,
    pub route_id: String,
    pub generation: u64,
    pub timestamp_ms: u64,
    pub type_id: u8,
    pub csid: u32,
    pub stream_id: u32,
    pub keyframe: bool,
    pub configuration: bool,
    pub size: usize,
    #[serde(skip)]
    offset: u64,
}
#[derive(Debug, Clone)]
pub struct StoredPacket {
    pub meta: PacketMeta,
    pub payload: Arc<[u8]>,
}

/// Retained packet metadata and its payload when already available in memory.
pub type HistoryLookup = (PacketMeta, Option<Arc<[u8]>>);

/// What happens when an append would exceed [`DiskHistory::entry_capacity`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EntryLimitPolicy {
    /// Drop the globally oldest entry (historical behaviour). Counted in
    /// [`EvictionStats::entry_limit`] for the owning route.
    EvictOldest,
    /// Refuse the append with [`HistoryError::EntryLimit`] if natural ring
    /// overwrites cannot make enough room. A refusal leaves the ring unchanged.
    #[default]
    Reject,
}

/// Entries of one route/generation dropped while still retained (not released
/// through `retain_from`/`remove_route`). A growth after the playback cursor
/// is created means the cursor will expire.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EvictionStats {
    /// Dropped because the global entry count reached `entry_capacity`.
    pub entry_limit: u64,
    /// Dropped because the ring file wrapped over their bytes.
    pub overwritten: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Eviction {
    EntryLimit,
    Overwritten,
}

/// Per route/generation index. Every container is in ascending sequence order;
/// entries only ever leave a route as a prefix (global front eviction or
/// `retain_from`) or all at once (`remove_route`).
struct RouteIndex {
    sequences: VecDeque<u64>,
    /// Non-configuration keyframes: (sequence, timestamp_ms).
    keyframes: VecDeque<(u64, u64)>,
    /// True while keyframe timestamps are non-decreasing (binary search allowed).
    keyframes_ordered: bool,
    configurations: HashMap<u8, VecDeque<u64>>,
    bytes: u64,
    evictions: EvictionStats,
}
impl Default for RouteIndex {
    fn default() -> Self {
        Self {
            sequences: VecDeque::new(),
            keyframes: VecDeque::new(),
            keyframes_ordered: true,
            configurations: HashMap::new(),
            bytes: 0,
            evictions: EvictionStats::default(),
        }
    }
}
impl RouteIndex {
    fn push(&mut self, meta: &PacketMeta) {
        self.sequences.push_back(meta.sequence);
        self.bytes += meta.size as u64;
        if meta.configuration {
            self.configurations
                .entry(meta.type_id)
                .or_default()
                .push_back(meta.sequence);
        } else if meta.keyframe {
            if self
                .keyframes
                .back()
                .is_some_and(|(_, ts)| *ts > meta.timestamp_ms)
            {
                self.keyframes_ordered = false;
            }
            self.keyframes.push_back((meta.sequence, meta.timestamp_ms));
        }
    }
    /// Remove `meta`, which must be this route's oldest entry.
    fn pop_front(&mut self, meta: &PacketMeta) {
        debug_assert_eq!(self.sequences.front(), Some(&meta.sequence));
        self.sequences.pop_front();
        self.bytes -= meta.size as u64;
        if meta.configuration {
            if let Some(list) = self.configurations.get_mut(&meta.type_id) {
                list.pop_front();
                if list.is_empty() {
                    self.configurations.remove(&meta.type_id);
                }
            }
        } else if meta.keyframe {
            self.keyframes.pop_front();
            if self.keyframes.is_empty() {
                self.keyframes_ordered = true;
            }
        }
    }
}

/// Payload accepted by [`DiskHistory::begin_append`] but not yet on disk.
/// Hand it to a single FIFO [`HistoryWriter`], then call [`DiskHistory::finish_append`].
#[derive(Debug, Clone)]
pub struct PendingWrite {
    pub meta: PacketMeta,
    payload: Arc<[u8]>,
}
impl PendingWrite {
    pub fn payload(&self) -> &Arc<[u8]> {
        &self.payload
    }
}

/// Independent read handle on the ring file. Cloneable; does not touch the index.
/// Bytes it returns are only valid if [`DiskHistory::commit_read`] (or
/// [`DiskHistory::is_live`]) confirms the packet is still retained afterwards.
#[derive(Clone)]
pub struct HistoryReader {
    file: Arc<File>,
}
impl HistoryReader {
    pub fn read(&self, meta: &PacketMeta) -> Result<Arc<[u8]>, HistoryError> {
        let mut bytes = vec![0; meta.size];
        read_exact_at(&self.file, &mut bytes, meta.offset)?;
        Ok(bytes.into())
    }
}

/// Independent write handle on the ring file. Writes must be applied by one
/// owner in `begin_append` order so a newer packet always lands after an older
/// overlapping one.
pub struct HistoryWriter {
    file: File,
}
impl HistoryWriter {
    pub fn write(&self, pending: &PendingWrite) -> Result<(), HistoryError> {
        write_all_at(&self.file, &pending.payload, pending.meta.offset)?;
        Ok(())
    }
}

/// One global ring shared by all routes. Metadata count and cached bytes are separately bounded.
/// The file is ephemeral: packet offsets are never persisted as recoverable session state.
pub struct DiskHistory {
    file: Option<File>,
    path: PathBuf,
    capacity: u64,
    cursor: u64,
    sequence: u64,
    used_bytes: u64,
    /// Live entries keyed by (globally increasing) sequence.
    entries: BTreeMap<u64, PacketMeta>,
    routes: HashMap<String, HashMap<u64, RouteIndex>>,
    max_entries: usize,
    entry_limit_policy: EntryLimitPolicy,
    regions: BTreeMap<u64, (u64, usize)>,
    cache: HashMap<u64, Arc<[u8]>>,
    /// Insertion order of cached sequences; may hold stale (released) sequences,
    /// which are skipped lazily and compacted when they dominate.
    cache_order: VecDeque<u64>,
    cache_capacity: usize,
    cache_bytes: usize,
    /// Payloads indexed by `begin_append` and not yet confirmed on disk.
    pending: HashMap<u64, Arc<[u8]>>,
}
impl DiskHistory {
    pub fn new(
        path: impl AsRef<Path>,
        capacity: u64,
        cache_capacity: usize,
    ) -> Result<Self, HistoryError> {
        if capacity == 0 {
            return Err(HistoryError::InvalidCapacity);
        }
        if let Some(parent) = path.as_ref().parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.set_len(capacity)?;
        Ok(Self {
            file: Some(file),
            path: path.as_ref().to_owned(),
            capacity,
            cursor: 0,
            sequence: 0,
            used_bytes: 0,
            entries: BTreeMap::new(),
            routes: HashMap::new(),
            max_entries: DEFAULT_ENTRY_CAPACITY,
            entry_limit_policy: EntryLimitPolicy::default(),
            regions: BTreeMap::new(),
            cache: HashMap::new(),
            cache_order: VecDeque::new(),
            cache_capacity,
            cache_bytes: 0,
            pending: HashMap::new(),
        })
    }
    #[allow(clippy::too_many_arguments)]
    pub fn append(
        &mut self,
        route_id: &str,
        generation: u64,
        timestamp_ms: u64,
        type_id: u8,
        csid: u32,
        stream_id: u32,
        payload: &[u8],
        keyframe: bool,
        configuration: bool,
    ) -> Result<PacketMeta, HistoryError> {
        let (sequence, offset) = self.reserve(payload.len())?;
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| std::io::Error::other("History is closed"))?;
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(payload)?;
        let meta = self.index(
            sequence,
            offset,
            route_id,
            generation,
            timestamp_ms,
            type_id,
            csid,
            stream_id,
            payload.len(),
            keyframe,
            configuration,
        );
        self.insert_cache(sequence, Arc::from(payload));
        Ok(meta)
    }
    /// Index a packet without file I/O. The payload stays readable from memory
    /// until [`Self::finish_append`]. Reserve room in the writer queue before
    /// calling this method and use one FIFO writer for every append to this ring.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_append(
        &mut self,
        route_id: &str,
        generation: u64,
        timestamp_ms: u64,
        type_id: u8,
        csid: u32,
        stream_id: u32,
        payload: Arc<[u8]>,
        keyframe: bool,
        configuration: bool,
    ) -> Result<PendingWrite, HistoryError> {
        let (sequence, offset) = self.reserve(payload.len())?;
        let meta = self.index(
            sequence,
            offset,
            route_id,
            generation,
            timestamp_ms,
            type_id,
            csid,
            stream_id,
            payload.len(),
            keyframe,
            configuration,
        );
        self.pending.insert(sequence, payload.clone());
        self.insert_cache(sequence, payload.clone());
        Ok(PendingWrite { meta, payload })
    }
    /// Release the in-memory pending payload after a successful file write.
    /// If the write fails, retry it before later writes or stop using the ring.
    pub fn finish_append(&mut self, pending: &PendingWrite) {
        self.pending.remove(&pending.meta.sequence);
    }
    pub fn read(&mut self, sequence: u64) -> Result<StoredPacket, HistoryError> {
        let (meta, cached) = self.lookup(sequence)?;
        if let Some(payload) = cached {
            return Ok(StoredPacket { meta, payload });
        }
        let mut bytes = vec![0; meta.size];
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| std::io::Error::other("History is closed"))?;
        file.seek(SeekFrom::Start(meta.offset))?;
        file.read_exact(&mut bytes)?;
        let payload: Arc<[u8]> = bytes.into();
        self.insert_cache(sequence, payload.clone());
        Ok(StoredPacket { meta, payload })
    }
    /// Metadata plus the in-memory payload when one is available (cache or a
    /// pending write). No file I/O; meant to be called under a short lock.
    pub fn lookup(&self, sequence: u64) -> Result<HistoryLookup, HistoryError> {
        let meta = self
            .entries
            .get(&sequence)
            .ok_or(HistoryError::Expired)?
            .clone();
        let payload = self
            .cache
            .get(&sequence)
            .or_else(|| self.pending.get(&sequence))
            .cloned();
        Ok((meta, payload))
    }
    pub fn is_live(&self, sequence: u64) -> bool {
        self.entries.contains_key(&sequence)
    }
    /// Validate bytes read through a [`HistoryReader`] outside the lock: fails
    /// with `Expired` if the packet was released or overwritten meanwhile.
    /// On success the payload is cached exactly like [`Self::read`] would.
    pub fn commit_read(
        &mut self,
        meta: &PacketMeta,
        payload: Arc<[u8]>,
    ) -> Result<StoredPacket, HistoryError> {
        let (meta, cached) = self.lookup(meta.sequence)?;
        if let Some(payload) = cached {
            return Ok(StoredPacket { meta, payload });
        }
        self.insert_cache(meta.sequence, payload.clone());
        Ok(StoredPacket { meta, payload })
    }
    /// Open an independent read handle on the ring file.
    pub fn reader(&self) -> Result<HistoryReader, HistoryError> {
        let file = OpenOptions::new().read(true).open(&self.path)?;
        Ok(HistoryReader {
            file: Arc::new(file),
        })
    }
    /// Open an independent write handle on the ring file (one per history).
    pub fn writer(&self) -> Result<HistoryWriter, HistoryError> {
        let file = OpenOptions::new().write(true).open(&self.path)?;
        Ok(HistoryWriter { file })
    }
    pub fn seek_keyframe(
        &self,
        route_id: &str,
        generation: u64,
        target_ms: u64,
    ) -> Option<PacketMeta> {
        let index = self.route(route_id, generation)?;
        let keyframes = &index.keyframes;
        let found = if index.keyframes_ordered {
            let end = keyframes.partition_point(|(_, ts)| *ts <= target_ms);
            end.checked_sub(1).map(|i| keyframes[i].0)
        } else {
            keyframes
                .iter()
                .rev()
                .find(|(_, ts)| *ts <= target_ms)
                .map(|(seq, _)| *seq)
        };
        found.map(|seq| self.entries[&seq].clone())
    }
    pub fn first_keyframe_after(
        &self,
        route_id: &str,
        generation: u64,
        target_ms: u64,
    ) -> Option<PacketMeta> {
        let index = self.route(route_id, generation)?;
        let keyframes = &index.keyframes;
        let found = if index.keyframes_ordered {
            let start = keyframes.partition_point(|(_, ts)| *ts < target_ms);
            keyframes.get(start).map(|(seq, _)| *seq)
        } else {
            keyframes
                .iter()
                .find(|(_, ts)| *ts >= target_ms)
                .map(|(seq, _)| *seq)
        };
        found.map(|seq| self.entries[&seq].clone())
    }
    pub fn next(&self, route_id: &str, generation: u64, after_sequence: u64) -> Option<PacketMeta> {
        let sequences = &self.route(route_id, generation)?.sequences;
        let at = sequences.partition_point(|seq| *seq <= after_sequence);
        sequences.get(at).map(|seq| self.entries[seq].clone())
    }
    pub fn oldest(&self, route_id: &str, generation: u64) -> Option<PacketMeta> {
        let seq = self.route(route_id, generation)?.sequences.front()?;
        Some(self.entries[seq].clone())
    }
    pub fn latest(&self, route_id: &str, generation: u64) -> Option<PacketMeta> {
        let seq = self.route(route_id, generation)?.sequences.back()?;
        Some(self.entries[seq].clone())
    }
    pub fn configurations(
        &self,
        route_id: &str,
        generation: u64,
        before_sequence: u64,
    ) -> Vec<PacketMeta> {
        let Some(index) = self.route(route_id, generation) else {
            return Vec::new();
        };
        let mut packets: Vec<_> = index
            .configurations
            .values()
            .filter_map(|list| {
                let end = list.partition_point(|seq| *seq <= before_sequence);
                end.checked_sub(1).map(|i| self.entries[&list[i]].clone())
            })
            .collect();
        packets.sort_by_key(|p| p.sequence);
        packets
    }
    pub fn route_bytes(&self, route_id: &str, generation: u64) -> u64 {
        self.route(route_id, generation).map_or(0, |r| r.bytes)
    }
    /// Retained packets of one route/generation.
    pub fn entry_count_for(&self, route_id: &str, generation: u64) -> usize {
        self.route(route_id, generation)
            .map_or(0, |r| r.sequences.len())
    }
    /// Entries of this route/generation evicted while still retained. Kept
    /// until `remove_route`, even after the route has no entries left.
    pub fn evictions_for(&self, route_id: &str, generation: u64) -> EvictionStats {
        self.route(route_id, generation)
            .map_or_else(EvictionStats::default, |r| r.evictions)
    }
    /// Maximum number of retained packet entries across all routes.
    pub fn entry_capacity(&self) -> usize {
        self.max_entries
    }
    /// Takes effect on the next append according to the entry limit policy.
    pub fn set_entry_capacity(&mut self, entries: usize) -> Result<(), HistoryError> {
        if entries == 0 {
            return Err(HistoryError::InvalidCapacity);
        }
        self.max_entries = entries;
        Ok(())
    }
    pub fn entry_limit_policy(&self) -> EntryLimitPolicy {
        self.entry_limit_policy
    }
    pub fn set_entry_limit_policy(&mut self, policy: EntryLimitPolicy) {
        self.entry_limit_policy = policy;
    }
    pub fn remove_route(&mut self, route_id: &str, generation: u64) {
        let Some(index) = self
            .routes
            .get_mut(route_id)
            .and_then(|by_generation| by_generation.remove(&generation))
        else {
            return;
        };
        if self.routes.get(route_id).is_some_and(HashMap::is_empty) {
            self.routes.remove(route_id);
        }
        for sequence in index.sequences {
            if let Some(meta) = self.entries.remove(&sequence) {
                self.release(&meta);
            }
        }
        self.compact_cache_order();
    }
    /// Release an expired prefix of one session without touching another route
    /// or the retained boundary packet. Codec contexts are pinned by the session.
    pub fn retain_from(&mut self, route_id: &str, generation: u64, first_sequence: u64) -> usize {
        let Some(index) = self
            .routes
            .get_mut(route_id)
            .and_then(|by_generation| by_generation.get_mut(&generation))
        else {
            return 0;
        };
        let mut removed = 0;
        while let Some(&sequence) = index.sequences.front() {
            if sequence >= first_sequence {
                break;
            }
            let meta = self
                .entries
                .remove(&sequence)
                .expect("route index matches entries");
            index.pop_front(&meta);
            Self::release_parts(
                &meta,
                &mut self.used_bytes,
                &mut self.regions,
                &mut self.cache,
                &mut self.cache_bytes,
                &mut self.pending,
            );
            removed += 1;
        }
        if removed > 0 {
            self.compact_cache_order();
        }
        removed
    }
    pub fn capacity(&self) -> u64 {
        self.capacity
    }
    pub fn used_bytes(&self) -> u64 {
        self.used_bytes
    }
    pub fn cache_bytes(&self) -> usize {
        self.cache_bytes
    }
    pub fn packet_count(&self) -> usize {
        self.entries.len()
    }
    pub fn flush(&mut self) -> Result<(), HistoryError> {
        if let Some(file) = self.file.as_mut() {
            file.flush()?;
        }
        Ok(())
    }
    pub fn close(mut self) -> Result<(), HistoryError> {
        if let Some(file) = self.file.take() {
            file.sync_all()?;
            drop(file);
        }
        std::fs::remove_file(&self.path)?;
        self.path.clear();
        Ok(())
    }
    fn route(&self, route_id: &str, generation: u64) -> Option<&RouteIndex> {
        self.routes.get(route_id)?.get(&generation)
    }
    /// Choose the next ring offset and evict whatever it overwrites (and, under
    /// `EvictOldest`, whatever exceeds the entry limit).
    fn reserve(&mut self, len: usize) -> Result<(u64, u64), HistoryError> {
        if len == 0 || len as u64 > self.capacity {
            return Err(HistoryError::PacketTooLarge);
        }
        let sequence = self
            .sequence
            .checked_add(1)
            .ok_or(HistoryError::SequenceExhausted)?;
        let start = if len as u64 > self.capacity - self.cursor {
            0
        } else {
            self.cursor
        };
        let end = start + len as u64;
        // Removal can leave holes, so find every overwritten region rather than assuming
        // the first chronological entry overlaps. Drop through the newest overlap.
        let mut overwritten = self
            .regions
            .range(start..end)
            .map(|(_, entry)| entry.0)
            .max();
        if let Some((offset, (sequence, size))) = self.regions.range(..start).next_back() {
            if offset + *size as u64 > start {
                overwritten = Some(overwritten.map_or(*sequence, |last| last.max(*sequence)));
            }
        }
        if self.entry_limit_policy == EntryLimitPolicy::Reject
            && self.entries.len() >= self.max_entries
        {
            let needed = self.entries.len() - self.max_entries + 1;
            if overwritten
                .is_none_or(|last| self.entries.range(..=last).take(needed).count() < needed)
            {
                return Err(HistoryError::EntryLimit);
            }
        }
        while let Some(&front) = self.entries.keys().next() {
            if overwritten.is_some_and(|last| front <= last) {
                self.evict_front(Eviction::Overwritten);
            } else if self.entries.len() >= self.max_entries {
                self.evict_front(Eviction::EntryLimit);
            } else {
                break;
            }
        }
        Ok((sequence, start))
    }
    #[allow(clippy::too_many_arguments)]
    fn index(
        &mut self,
        sequence: u64,
        offset: u64,
        route_id: &str,
        generation: u64,
        timestamp_ms: u64,
        type_id: u8,
        csid: u32,
        stream_id: u32,
        size: usize,
        keyframe: bool,
        configuration: bool,
    ) -> PacketMeta {
        let meta = PacketMeta {
            sequence,
            route_id: route_id.into(),
            generation,
            timestamp_ms,
            type_id,
            csid,
            stream_id,
            keyframe,
            configuration,
            size,
            offset,
        };
        self.cursor = offset + size as u64;
        self.sequence = sequence;
        self.used_bytes += size as u64;
        self.regions.insert(offset, (sequence, size));
        let by_generation = match self.routes.get_mut(route_id) {
            Some(by_generation) => by_generation,
            None => self.routes.entry(route_id.to_owned()).or_default(),
        };
        by_generation.entry(generation).or_default().push(&meta);
        self.entries.insert(sequence, meta.clone());
        meta
    }
    fn evict_front(&mut self, reason: Eviction) {
        if let Some((_, p)) = self.entries.pop_first() {
            if let Some(index) = self
                .routes
                .get_mut(p.route_id.as_str())
                .and_then(|by_generation| by_generation.get_mut(&p.generation))
            {
                index.pop_front(&p);
                match reason {
                    Eviction::EntryLimit => index.evictions.entry_limit += 1,
                    Eviction::Overwritten => index.evictions.overwritten += 1,
                }
            }
            self.release(&p);
        }
        while self
            .cache_order
            .front()
            .is_some_and(|seq| !self.cache.contains_key(seq))
        {
            self.cache_order.pop_front();
        }
    }
    /// Drop storage bookkeeping for an entry already removed from `entries`.
    fn release(&mut self, meta: &PacketMeta) {
        Self::release_parts(
            meta,
            &mut self.used_bytes,
            &mut self.regions,
            &mut self.cache,
            &mut self.cache_bytes,
            &mut self.pending,
        );
    }
    fn release_parts(
        meta: &PacketMeta,
        used_bytes: &mut u64,
        regions: &mut BTreeMap<u64, (u64, usize)>,
        cache: &mut HashMap<u64, Arc<[u8]>>,
        cache_bytes: &mut usize,
        pending: &mut HashMap<u64, Arc<[u8]>>,
    ) {
        *used_bytes -= meta.size as u64;
        regions.remove(&meta.offset);
        if let Some(bytes) = cache.remove(&meta.sequence) {
            *cache_bytes -= bytes.len();
        }
        pending.remove(&meta.sequence);
    }
    /// Stale sequences are harmless (skipped on eviction) but must not grow
    /// without bound; compact once they outnumber live ones. Amortized O(1).
    fn compact_cache_order(&mut self) {
        if self.cache_order.len() > 2 * self.cache.len() + 64 {
            let cache = &self.cache;
            self.cache_order.retain(|seq| cache.contains_key(seq));
        }
    }
    fn insert_cache(&mut self, sequence: u64, payload: Arc<[u8]>) {
        if payload.len() > self.cache_capacity {
            return;
        }
        while self.cache_bytes + payload.len() > self.cache_capacity {
            if let Some(seq) = self.cache_order.pop_front() {
                if let Some(bytes) = self.cache.remove(&seq) {
                    self.cache_bytes -= bytes.len();
                }
            } else {
                break;
            }
        }
        self.cache_bytes += payload.len();
        self.cache.insert(sequence, payload);
        self.cache_order.push_back(sequence);
    }
}
impl Drop for DiskHistory {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.path.as_os_str().is_empty() {
            if let Err(error) = std::fs::remove_file(&self.path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("Open-Delay history cleanup failed: {error}");
                }
            }
        }
    }
}

#[cfg(unix)]
fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}
#[cfg(unix)]
fn write_all_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, buf, offset)
}
#[cfg(windows)]
fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match file.seek_read(buf, offset) {
            Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
#[cfg(windows)]
fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match file.seek_write(buf, offset) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                buf = &buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duration_retention_preserves_boundary_other_routes_and_generations() {
        let directory = tempfile::tempdir().unwrap();
        let mut h = DiskHistory::new(directory.path().join("ring"), 128, 128).unwrap();
        let expired = put(&mut h, "a", 0, b"old");
        let other = put(&mut h, "b", 0, b"other");
        let boundary = put(&mut h, "a", 1000, b"boundary");
        let future = put(&mut h, "a", 2000, b"future");
        let generation = h
            .append("a", 2, 0, 9, 6, 1, b"generation2", true, false)
            .unwrap();
        assert_eq!(h.retain_from("a", 1, boundary.sequence), 1);
        assert!(matches!(
            h.read(expired.sequence),
            Err(HistoryError::Expired)
        ));
        for (packet, payload) in [
            (other, b"other".as_slice()),
            (boundary, b"boundary".as_slice()),
            (future, b"future".as_slice()),
            (generation, b"generation2".as_slice()),
        ] {
            assert_eq!(&*h.read(packet.sequence).unwrap().payload, payload);
        }
        assert_eq!(h.used_bytes(), 5 + 8 + 6 + 11);
        assert_eq!(h.cache_bytes(), 30);
        assert_eq!(h.retain_from("a", 1, 1), 0);
    }
    fn put(h: &mut DiskHistory, route: &str, time: u64, payload: &[u8]) -> PacketMeta {
        h.append(route, 1, time, 9, 6, 1, payload, true, false)
            .unwrap()
    }
    #[test]
    fn wrap_expires_old_packets_without_corrupting_survivors() {
        let directory = tempfile::tempdir().unwrap();
        let mut h = DiskHistory::new(directory.path().join("ring"), 12, 4).unwrap();
        let a = put(&mut h, "a", 0, b"aaaa");
        let b = put(&mut h, "b", 1, b"bbbb");
        let c = put(&mut h, "a", 2, b"cccc");
        let d = put(&mut h, "a", 3, b"dddddd");
        assert!(matches!(h.read(a.sequence), Err(HistoryError::Expired)));
        assert!(matches!(h.read(b.sequence), Err(HistoryError::Expired)));
        assert_eq!(&*h.read(c.sequence).unwrap().payload, b"cccc");
        assert_eq!(&*h.read(d.sequence).unwrap().payload, b"dddddd");
        assert!(h.used_bytes() <= 12);
        assert!(h.cache_bytes() <= 4);
    }
    #[test]
    fn global_budget_is_shared_and_seek_is_route_scoped() {
        let directory = tempfile::tempdir().unwrap();
        let mut h = DiskHistory::new(directory.path().join("ring"), 16, 8).unwrap();
        let a = put(&mut h, "a", 10, b"aaaa");
        put(&mut h, "b", 20, b"bbbb");
        let c = put(&mut h, "a", 30, b"cccc");
        assert_eq!(h.seek_keyframe("a", 1, 25).unwrap().sequence, a.sequence);
        assert_eq!(h.next("a", 1, a.sequence).unwrap().sequence, c.sequence);
        assert!(h.seek_keyframe("a", 2, 100).is_none());
        assert_eq!(h.route_bytes("a", 1), 8);
        assert!(matches!(
            put_too_large(&mut h),
            Err(HistoryError::PacketTooLarge)
        ));
    }
    #[test]
    fn removed_routes_do_not_leave_overwritten_readable_packets() {
        let directory = tempfile::tempdir().unwrap();
        let mut h = DiskHistory::new(directory.path().join("ring"), 24, 0).unwrap();
        put(&mut h, "remove", 0, b"aaaaaaaa");
        let survivor = put(&mut h, "stay", 10, b"bbbbbbbb");
        put(&mut h, "stay", 20, b"cccccccc");
        h.remove_route("remove", 1);
        let fresh = put(&mut h, "stay", 30, b"dddddddddddd");
        assert!(matches!(
            h.read(survivor.sequence),
            Err(HistoryError::Expired)
        ));
        assert_eq!(&*h.read(fresh.sequence).unwrap().payload, b"dddddddddddd");
    }
    #[test]
    fn dropping_store_removes_only_its_owned_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ring");
        {
            let _h = DiskHistory::new(&path, 16, 0).unwrap();
            assert!(path.exists());
        }
        assert!(!path.exists());
        std::fs::write(&path, b"owned-by-someone-else").unwrap();
        assert!(DiskHistory::new(&path, 16, 0).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"owned-by-someone-else");
    }
    fn put_too_large(h: &mut DiskHistory) -> Result<PacketMeta, HistoryError> {
        h.append("a", 1, 0, 9, 6, 1, &[0; 17], true, false)
    }
}
