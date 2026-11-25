//! Characterization and performance tests for `DiskHistory`.
//!
//! `reference` is a verbatim snapshot of the linear-scan implementation that
//! shipped before the audit (2026-11). The differential test replays random
//! operation sequences against both and requires identical observable results.
use open_delay_core::{DiskHistory, EntryLimitPolicy, EvictionStats, HistoryError, PacketMeta};
use std::sync::Arc;
use std::time::Instant;

#[allow(dead_code, clippy::all)]
mod reference {

    use std::{
        collections::{BTreeMap, HashMap, VecDeque},
        fs::{File, OpenOptions},
        io::{Read, Seek, SeekFrom, Write},
        path::{Path, PathBuf},
        sync::Arc,
    };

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
    }

    #[derive(Debug, Clone)]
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

        pub offset: u64,
    }
    #[derive(Debug, Clone)]
    pub struct StoredPacket {
        pub meta: PacketMeta,
        pub payload: Arc<[u8]>,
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
        entries: VecDeque<PacketMeta>,
        max_entries: usize,
        regions: BTreeMap<u64, (u64, usize)>,
        cache: HashMap<u64, Arc<[u8]>>,
        cache_order: VecDeque<u64>,
        cache_capacity: usize,
        cache_bytes: usize,
    }
    impl DiskHistory {
        pub fn set_max_entries(&mut self, n: usize) {
            self.max_entries = n;
        }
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
                entries: VecDeque::new(),
                max_entries: 200_000,
                regions: BTreeMap::new(),
                cache: HashMap::new(),
                cache_order: VecDeque::new(),
                cache_capacity,
                cache_bytes: 0,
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
            if payload.is_empty() || payload.len() as u64 > self.capacity {
                return Err(HistoryError::PacketTooLarge);
            }
            let sequence = self
                .sequence
                .checked_add(1)
                .ok_or(HistoryError::SequenceExhausted)?;
            if self.cursor + payload.len() as u64 > self.capacity {
                self.cursor = 0;
            }
            let end = self.cursor + payload.len() as u64;
            // Removal can leave holes, so find every overwritten region rather than assuming
            // the first chronological entry overlaps. Drop through the newest overlap.
            let mut overwritten = self
                .regions
                .range(self.cursor..end)
                .map(|(_, entry)| entry.0)
                .max();
            if let Some((offset, (sequence, size))) = self.regions.range(..self.cursor).next_back()
            {
                if offset + *size as u64 > self.cursor {
                    overwritten = Some(overwritten.map_or(*sequence, |last| last.max(*sequence)));
                }
            }
            while self
                .entries
                .front()
                .is_some_and(|p| overwritten.is_some_and(|last| p.sequence <= last))
                || self.entries.len() >= self.max_entries
            {
                self.evict_front();
            }
            let file = self
                .file
                .as_mut()
                .ok_or_else(|| std::io::Error::other("History is closed"))?;
            file.seek(SeekFrom::Start(self.cursor))?;
            file.write_all(payload)?;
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
                size: payload.len(),
                offset: self.cursor,
            };
            self.cursor = end;
            self.sequence = sequence;
            self.used_bytes += payload.len() as u64;
            self.regions.insert(meta.offset, (sequence, meta.size));
            self.entries.push_back(meta.clone());
            self.insert_cache(sequence, Arc::from(payload));
            Ok(meta)
        }
        pub fn read(&mut self, sequence: u64) -> Result<StoredPacket, HistoryError> {
            let meta = self
                .entries
                .iter()
                .find(|p| p.sequence == sequence)
                .ok_or(HistoryError::Expired)?
                .clone();
            if let Some(payload) = self.cache.get(&sequence) {
                return Ok(StoredPacket {
                    meta,
                    payload: payload.clone(),
                });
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
        pub fn seek_keyframe(
            &self,
            route_id: &str,
            generation: u64,
            target_ms: u64,
        ) -> Option<PacketMeta> {
            self.entries
                .iter()
                .rev()
                .find(|p| {
                    p.route_id == route_id
                        && p.generation == generation
                        && p.keyframe
                        && !p.configuration
                        && p.timestamp_ms <= target_ms
                })
                .cloned()
        }
        pub fn first_keyframe_after(
            &self,
            route_id: &str,
            generation: u64,
            target_ms: u64,
        ) -> Option<PacketMeta> {
            self.entries
                .iter()
                .find(|p| {
                    p.route_id == route_id
                        && p.generation == generation
                        && p.keyframe
                        && !p.configuration
                        && p.timestamp_ms >= target_ms
                })
                .cloned()
        }
        pub fn next(
            &self,
            route_id: &str,
            generation: u64,
            after_sequence: u64,
        ) -> Option<PacketMeta> {
            self.entries
                .iter()
                .find(|p| {
                    p.route_id == route_id
                        && p.generation == generation
                        && p.sequence > after_sequence
                })
                .cloned()
        }
        pub fn oldest(&self, route_id: &str, generation: u64) -> Option<PacketMeta> {
            self.entries
                .iter()
                .find(|p| p.route_id == route_id && p.generation == generation)
                .cloned()
        }
        pub fn latest(&self, route_id: &str, generation: u64) -> Option<PacketMeta> {
            self.entries
                .iter()
                .rev()
                .find(|p| p.route_id == route_id && p.generation == generation)
                .cloned()
        }
        pub fn configurations(
            &self,
            route_id: &str,
            generation: u64,
            before_sequence: u64,
        ) -> Vec<PacketMeta> {
            let mut found = HashMap::new();
            for p in self.entries.iter().rev().filter(|p| {
                p.route_id == route_id
                    && p.generation == generation
                    && p.sequence <= before_sequence
                    && p.configuration
            }) {
                found.entry(p.type_id).or_insert_with(|| p.clone());
            }
            let mut packets: Vec<_> = found.into_values().collect();
            packets.sort_by_key(|p| p.sequence);
            packets
        }
        pub fn route_bytes(&self, route_id: &str, generation: u64) -> u64 {
            self.entries
                .iter()
                .filter(|p| p.route_id == route_id && p.generation == generation)
                .map(|p| p.size as u64)
                .sum()
        }
        pub fn remove_route(&mut self, route_id: &str, generation: u64) {
            let remove: Vec<_> = self
                .entries
                .iter()
                .filter(|p| p.route_id == route_id && p.generation == generation)
                .map(|p| p.sequence)
                .collect();
            for sequence in remove {
                if let Some(p) = self.cache.remove(&sequence) {
                    self.cache_bytes -= p.len();
                }
            }
            self.entries
                .retain(|p| p.route_id != route_id || p.generation != generation);
            let survivors: std::collections::HashSet<_> =
                self.entries.iter().map(|p| p.sequence).collect();
            self.regions.retain(|_, (seq, _)| survivors.contains(seq));
            self.cache_order.retain(|seq| self.cache.contains_key(seq));
            self.used_bytes = self.entries.iter().map(|p| p.size as u64).sum();
        }
        /// Release an expired prefix of one session without touching another route
        /// or the retained boundary packet. Codec contexts are pinned by the session.
        pub fn retain_from(
            &mut self,
            route_id: &str,
            generation: u64,
            first_sequence: u64,
        ) -> usize {
            if self
                .oldest(route_id, generation)
                .is_none_or(|p| p.sequence >= first_sequence)
            {
                return 0;
            }
            let before = self.entries.len();
            let mut removed = Vec::new();
            self.entries.retain(|packet| {
                let remove = packet.route_id == route_id
                    && packet.generation == generation
                    && packet.sequence < first_sequence;
                if remove {
                    removed.push((packet.sequence, packet.offset, packet.size));
                }
                !remove
            });
            for (sequence, offset, size) in removed {
                self.used_bytes -= size as u64;
                self.regions.remove(&offset);
                if let Some(payload) = self.cache.remove(&sequence) {
                    self.cache_bytes -= payload.len();
                }
            }
            self.cache_order
                .retain(|sequence| self.cache.contains_key(sequence));
            before - self.entries.len()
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
        fn evict_front(&mut self) {
            if let Some(p) = self.entries.pop_front() {
                self.regions.remove(&p.offset);
                self.used_bytes -= p.size as u64;
                if let Some(bytes) = self.cache.remove(&p.sequence) {
                    self.cache_bytes -= bytes.len();
                }
            }
            while self
                .cache_order
                .front()
                .is_some_and(|seq| !self.cache.contains_key(seq))
            {
                self.cache_order.pop_front();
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
                        {}
                    }
                }
            }
        }
    }
}

/// Small deterministic PRNG so the replay is reproducible without extra crates.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

const ROUTES: [&str; 3] = ["a", "b", "c"];

fn same(new: &PacketMeta, old: &reference::PacketMeta) -> bool {
    new.sequence == old.sequence
        && new.route_id == old.route_id
        && new.generation == old.generation
        && new.timestamp_ms == old.timestamp_ms
        && new.type_id == old.type_id
        && new.csid == old.csid
        && new.stream_id == old.stream_id
        && new.keyframe == old.keyframe
        && new.configuration == old.configuration
        && new.size == old.size
}
fn same_opt(new: Option<PacketMeta>, old: Option<reference::PacketMeta>, what: &str) {
    match (&new, &old) {
        (None, None) => {}
        (Some(n), Some(o)) if same(n, o) => {}
        _ => panic!("{what}: new={new:?} old={old:?}"),
    }
}

fn replay(seed: u64, capacity: u64, cache: usize, max_entries: Option<usize>, steps: usize) {
    let directory = tempfile::tempdir().unwrap();
    let mut new = DiskHistory::new(directory.path().join("new"), capacity, cache).unwrap();
    let mut old =
        reference::DiskHistory::new(directory.path().join("old"), capacity, cache).unwrap();
    if let Some(limit) = max_entries {
        new.set_entry_capacity(limit).unwrap();
        new.set_entry_limit_policy(EntryLimitPolicy::EvictOldest);
        old.set_max_entries(limit);
    }
    let mut rng = Lcg(seed);
    let mut clock = [[0u64; 2]; 3];
    let mut top = 0u64;
    for step in 0..steps {
        let r = rng.below(ROUTES.len() as u64) as usize;
        let route = ROUTES[r];
        let generation = rng.below(2);
        match rng.below(100) {
            0..=54 => {
                // Mostly monotonic timestamps with occasional regressions.
                let ts = &mut clock[r][generation as usize];
                if rng.below(20) == 0 {
                    *ts = ts.saturating_sub(rng.below(200));
                } else {
                    *ts += rng.below(60);
                }
                let span = if rng.below(10) == 0 { capacity } else { 48 };
                let size = 1 + rng.below(span) as usize;
                let payload: Vec<u8> = (0..size).map(|i| (i as u64 + step as u64) as u8).collect();
                let type_id = [8u8, 9, 18][rng.below(3) as usize];
                let keyframe = rng.below(4) == 0;
                let configuration = rng.below(12) == 0;
                let a = new.append(
                    route,
                    generation,
                    *ts,
                    type_id,
                    6,
                    1,
                    &payload,
                    keyframe,
                    configuration,
                );
                let b = old.append(
                    route,
                    generation,
                    *ts,
                    type_id,
                    6,
                    1,
                    &payload,
                    keyframe,
                    configuration,
                );
                match (a, b) {
                    (Ok(a), Ok(b)) => {
                        assert!(same(&a, &b), "append {step}");
                        top = a.sequence;
                    }
                    (
                        Err(HistoryError::PacketTooLarge),
                        Err(reference::HistoryError::PacketTooLarge),
                    ) => {}
                    (a, b) => panic!("append {step}: {a:?} vs {b:?}"),
                }
            }
            55..=69 => {
                let seq = rng.below(top + 2);
                match (new.read(seq), old.read(seq)) {
                    (Ok(a), Ok(b)) => {
                        assert!(same(&a.meta, &b.meta), "read meta {step}");
                        assert_eq!(&*a.payload, &*b.payload, "read payload {step}");
                    }
                    (Err(HistoryError::Expired), Err(reference::HistoryError::Expired)) => {}
                    (a, b) => panic!(
                        "read {step}: {:?} vs {:?}",
                        a.map(|p| p.meta),
                        b.map(|p| p.meta)
                    ),
                }
            }
            70..=77 => {
                let seq = rng.below(top + 2);
                assert_eq!(
                    new.retain_from(route, generation, seq),
                    old.retain_from(route, generation, seq),
                    "retain_from {step}"
                );
            }
            78 => {
                new.remove_route(route, generation);
                old.remove_route(route, generation);
            }
            _ => {}
        }
        for route in ROUTES {
            for generation in 0..2 {
                let seq = rng.below(top + 2);
                let target = rng.below(clock[0][0].max(clock[1][1]) + 100);
                same_opt(
                    new.next(route, generation, seq),
                    old.next(route, generation, seq),
                    "next",
                );
                same_opt(
                    new.oldest(route, generation),
                    old.oldest(route, generation),
                    "oldest",
                );
                same_opt(
                    new.latest(route, generation),
                    old.latest(route, generation),
                    "latest",
                );
                same_opt(
                    new.seek_keyframe(route, generation, target),
                    old.seek_keyframe(route, generation, target),
                    "seek_keyframe",
                );
                same_opt(
                    new.first_keyframe_after(route, generation, target),
                    old.first_keyframe_after(route, generation, target),
                    "first_keyframe_after",
                );
                let a = new.configurations(route, generation, seq);
                let b = old.configurations(route, generation, seq);
                assert_eq!(a.len(), b.len(), "configurations {step}");
                assert!(
                    a.iter().zip(&b).all(|(a, b)| same(a, b)),
                    "configurations {step}"
                );
                assert_eq!(
                    new.route_bytes(route, generation),
                    old.route_bytes(route, generation),
                    "route_bytes {step}"
                );
            }
        }
        assert_eq!(new.used_bytes(), old.used_bytes(), "used_bytes {step}");
        assert_eq!(new.cache_bytes(), old.cache_bytes(), "cache_bytes {step}");
        assert_eq!(
            new.packet_count(),
            old.packet_count(),
            "packet_count {step}"
        );
    }
}

#[test]
fn differential_replay_matches_linear_reference() {
    for seed in 1..=12 {
        replay(seed, 2048, 256, None, 1500);
    }
}

#[test]
fn differential_replay_with_entry_limit_and_tight_ring() {
    for seed in 100..=110 {
        replay(seed, 512, 64, Some(17), 1500);
        replay(seed, 4096, 1024, Some(40), 1500);
    }
}

fn mean_micros(samples: usize, mut f: impl FnMut(usize)) -> f64 {
    let start = Instant::now();
    for i in 0..samples {
        f(i);
    }
    start.elapsed().as_secs_f64() * 1e6 / samples as f64
}

/// R5: 200 000 entries over 4 routes. Measures and logs; thresholds are
/// generous (they catch O(n) scans, not micro-regressions) to avoid flakiness.
#[test]
fn indexed_lookups_stay_fast_at_entry_capacity() {
    let directory = tempfile::tempdir().unwrap();
    let mut h = DiskHistory::new(directory.path().join("ring"), 64 * 1024 * 1024, 0).unwrap();
    let routes = ["r0", "r1", "r2", "r3"];
    let payload = [7u8; 64];
    let mut sequences: Vec<Vec<u64>> = vec![Vec::new(); routes.len()];
    for i in 0..200_000u64 {
        let r = (i % 4) as usize;
        let keyframe = i % 240 < 4;
        let meta = h
            .append(routes[r], 1, i / 4 * 20, 9, 6, 1, &payload, keyframe, false)
            .unwrap();
        sequences[r].push(meta.sequence);
    }
    assert_eq!(h.packet_count(), 200_000);
    let samples = 2_000;
    let mut rng = Lcg(42);
    let next_us = mean_micros(samples, |i| {
        let r = i % 4;
        let at = sequences[r][rng.below(sequences[r].len() as u64 - 1) as usize];
        assert!(h.next(routes[r], 1, at).is_some());
    });
    let seek_us = mean_micros(samples, |i| {
        let r = i % 4;
        let target = 1_000 + rng.below(50_000 * 20);
        assert!(h.seek_keyframe(routes[r], 1, target).is_some());
        h.first_keyframe_after(routes[r], 1, target);
    });
    let bytes_us = mean_micros(samples, |i| {
        assert_eq!(h.route_bytes(routes[i % 4], 1), 50_000 * 64);
    });
    let read_us = mean_micros(samples, |i| {
        let r = i % 4;
        let seq = sequences[r][rng.below(sequences[r].len() as u64) as usize];
        assert_eq!(h.read(seq).unwrap().payload.len(), 64);
    });
    let retain_us = mean_micros(200, |i| {
        let r = i % 4;
        let first = sequences[r][i / 4 + 1];
        h.retain_from(routes[r], 1, first);
    });
    eprintln!(
        "history perf (200k entries, 4 routes, {}): next={next_us:.2}us seek+first={seek_us:.2}us \
         route_bytes={bytes_us:.2}us read(disk)={read_us:.2}us retain_from={retain_us:.2}us",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    let scale = if cfg!(debug_assertions) { 10.0 } else { 1.0 };
    assert!(next_us < 5.0 * scale, "next too slow: {next_us:.2}us");
    assert!(seek_us < 10.0 * scale, "seek too slow: {seek_us:.2}us");
    assert!(
        bytes_us < 2.0 * scale,
        "route_bytes too slow: {bytes_us:.2}us"
    );
    // Uncached reads include one positional disk read; keep a loose bound.
    assert!(read_us < 100.0 * scale, "read too slow: {read_us:.2}us");
    assert!(
        retain_us < 50.0 * scale,
        "retain_from too slow: {retain_us:.2}us"
    );
}

fn put(h: &mut DiskHistory, route: &str, generation: u64, time: u64) -> PacketMeta {
    h.append(route, generation, time, 9, 6, 1, b"xxxx", true, false)
        .unwrap()
}

#[test]
fn entry_capacity_is_exposed_and_configurable() {
    let directory = tempfile::tempdir().unwrap();
    let mut h = DiskHistory::new(directory.path().join("ring"), 1024, 0).unwrap();
    assert_eq!(h.entry_capacity(), 200_000);
    assert_eq!(h.entry_capacity(), open_delay_core::DEFAULT_ENTRY_CAPACITY);
    assert!(matches!(
        h.set_entry_capacity(0),
        Err(HistoryError::InvalidCapacity)
    ));
    h.set_entry_capacity(3).unwrap();
    assert_eq!(h.entry_capacity(), 3);
    put(&mut h, "a", 1, 0);
    put(&mut h, "b", 1, 0);
    put(&mut h, "a", 1, 10);
    assert_eq!(h.entry_count_for("a", 1), 2);
    assert_eq!(h.entry_count_for("b", 1), 1);
    assert_eq!(h.entry_count_for("a", 2), 0);
}

#[test]
fn entry_limit_eviction_is_reported_per_route() {
    let directory = tempfile::tempdir().unwrap();
    let mut h = DiskHistory::new(directory.path().join("ring"), 1024, 0).unwrap();
    h.set_entry_capacity(2).unwrap();
    h.set_entry_limit_policy(EntryLimitPolicy::EvictOldest);
    let first = put(&mut h, "a", 1, 0);
    put(&mut h, "b", 1, 0);
    assert_eq!(h.evictions_for("a", 1), EvictionStats::default());
    put(&mut h, "b", 1, 10);
    // "a" lost a packet it still retained: detectable, not silent.
    assert_eq!(
        h.evictions_for("a", 1),
        EvictionStats {
            entry_limit: 1,
            overwritten: 0
        }
    );
    assert_eq!(h.evictions_for("b", 1), EvictionStats::default());
    assert!(matches!(h.read(first.sequence), Err(HistoryError::Expired)));
    // Survives the route becoming empty, cleared by remove_route.
    assert_eq!(h.entry_count_for("a", 1), 0);
    assert_eq!(h.evictions_for("a", 1).entry_limit, 1);
    h.remove_route("a", 1);
    assert_eq!(h.evictions_for("a", 1), EvictionStats::default());
    // Deliberate releases are not evictions.
    h.retain_from("b", 1, u64::MAX);
    assert_eq!(h.evictions_for("b", 1), EvictionStats::default());
}

#[test]
fn ring_overwrite_eviction_is_reported_per_route() {
    let directory = tempfile::tempdir().unwrap();
    let mut h = DiskHistory::new(directory.path().join("ring"), 8, 0).unwrap();
    h.set_entry_capacity(2).unwrap();
    put(&mut h, "a", 1, 0);
    put(&mut h, "b", 1, 0);
    put(&mut h, "b", 1, 10);
    assert_eq!(h.evictions_for("a", 1).overwritten, 1);
    assert_eq!(h.evictions_for("b", 1).overwritten, 0);
}

#[test]
fn default_entry_limit_refuses_append_without_evicting() {
    let directory = tempfile::tempdir().unwrap();
    let mut h = DiskHistory::new(directory.path().join("ring"), 1024, 0).unwrap();
    h.set_entry_capacity(2).unwrap();
    let a = put(&mut h, "a", 1, 0);
    put(&mut h, "a", 1, 10);
    assert!(matches!(
        h.append("a", 1, 20, 9, 6, 1, b"x", true, false),
        Err(HistoryError::EntryLimit)
    ));
    assert_eq!(h.packet_count(), 2);
    assert_eq!(&*h.read(a.sequence).unwrap().payload, b"xxxx");
    assert_eq!(h.evictions_for("a", 1), EvictionStats::default());
    // Releasing room makes appends succeed again.
    h.retain_from("a", 1, a.sequence + 1);
    put(&mut h, "a", 1, 20);
}

/// R4: reads through an independent handle, validated under a short lock.
#[test]
fn reader_reads_outside_the_index_and_commit_detects_expiry() {
    let directory = tempfile::tempdir().unwrap();
    let mut h = DiskHistory::new(directory.path().join("ring"), 12, 0).unwrap();
    let reader = h.reader().unwrap();
    let a = put(&mut h, "a", 1, 0);
    let (meta, cached) = h.lookup(a.sequence).unwrap();
    assert!(cached.is_none());
    let bytes = reader.clone().read(&meta).unwrap();
    assert_eq!(&*bytes, b"xxxx");
    assert_eq!(&*h.commit_read(&meta, bytes).unwrap().payload, b"xxxx");
    // Overwritten between lookup and commit: the stale read is refused.
    let b = put(&mut h, "a", 1, 10);
    let (meta_b, _) = h.lookup(b.sequence).unwrap();
    let stale = reader.read(&meta_b).unwrap();
    put(&mut h, "a", 1, 20);
    put(&mut h, "a", 1, 30); // wraps over a
    put(&mut h, "a", 1, 40); // then over b
    assert!(!h.is_live(b.sequence));
    assert!(matches!(
        h.commit_read(&meta_b, stale),
        Err(HistoryError::Expired)
    ));
    assert!(matches!(h.lookup(b.sequence), Err(HistoryError::Expired)));
}

/// R4: index first (short lock), write with a separate handle, finish.
#[test]
fn writer_split_append_is_readable_before_and_after_the_write() {
    let directory = tempfile::tempdir().unwrap();
    let mut h = DiskHistory::new(directory.path().join("ring"), 64, 0).unwrap();
    let writer = h.writer().unwrap();
    let reader = h.reader().unwrap();
    let pending = h
        .begin_append("a", 1, 5, 9, 6, 1, Arc::from(&b"payload"[..]), true, false)
        .unwrap();
    // Not on disk yet, but served from memory.
    let (_, in_memory) = h.lookup(pending.meta.sequence).unwrap();
    assert_eq!(&*in_memory.unwrap(), b"payload");
    assert_eq!(&*h.read(pending.meta.sequence).unwrap().payload, b"payload");
    assert_eq!(h.next("a", 1, 0).unwrap().sequence, pending.meta.sequence);
    writer.write(&pending).unwrap();
    h.finish_append(&pending);
    let (meta, cached) = h.lookup(pending.meta.sequence).unwrap();
    assert!(cached.is_none());
    assert_eq!(&*reader.read(&meta).unwrap(), b"payload");
    assert_eq!(&*h.read(meta.sequence).unwrap().payload, b"payload");
}
