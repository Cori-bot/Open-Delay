//! Live diagnostics of the encoder settings seen on an ingested stream
//! (contract K5). Pure: no I/O, O(1) work per media message.
//!
//! The engine feeds a [`StreamProbe`] from `append_media` after a message
//! has been classified, then publishes [`StreamProbe::report`] for the
//! route's platform in the route status.
use open_delay_core::{RouteWarning, WarningSeverity};

/// One classified audio/video message (one entry per track).
#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub video: bool,
    pub track: u8,
    /// E-RTMP FourCC; `None` for legacy FLV (H.264 / AAC).
    pub fourcc: Option<[u8; 4]>,
    /// Coded frame (not a configuration or signal).
    pub coded: bool,
    /// Keyframe of the reference video track (the seek granularity).
    pub reference_keyframe: bool,
    /// Composition time offset (PTS - DTS) in ms.
    pub cts_ms: i64,
    /// Source timestamp in ms.
    pub source_ms: u64,
    /// Bytes this track contributes to the message.
    pub bytes: usize,
}

/// Date the platform table below was last checked against its sources.
pub const LIMITS_REVIEWED: &str = "2026-11-26";

/// Public ingest limits of one platform for a single-track RTMP(S) stream.
/// Update a row (and [`LIMITS_REVIEWED`]) when a platform changes its
/// published guidance.
#[derive(Debug)]
pub struct PlatformLimits {
    /// `Route::platform` identifier.
    pub platform: &'static str,
    /// Video codecs accepted on a single-track ingest (E-RTMP FourCC).
    pub video_codecs: &'static [[u8; 4]],
    /// Audio codecs accepted (E-RTMP FourCC).
    pub audio_codecs: &'static [[u8; 4]],
    /// Longest and shortest side of the largest accepted resolution, so a
    /// vertical 1080x1920 stream matches a 1920x1080 limit.
    pub max_long_side: u32,
    pub max_short_side: u32,
    pub max_fps: u32,
    /// Largest video bitrate the platform publishes, if any.
    pub max_video_kbps: Option<u32>,
    pub keyframe_recommended_ms: u64,
    /// Beyond this interval the platform may refuse or break the stream.
    pub keyframe_max_ms: u64,
    pub audio_sample_rates: &'static [u32],
    /// The platform asks for a zero-latency encoder tuning (no B-frames).
    pub low_latency_tuning: bool,
    /// The codec list comes from the platform's own documentation; an
    /// unofficial list only yields warnings, never errors.
    pub official_codecs: bool,
}

const AVC: [u8; 4] = *b"avc1";
const HEVC: [u8; 4] = *b"hvc1";
const AV1: [u8; 4] = *b"av01";
const AAC: [u8; 4] = *b"mp4a";
const MP3: [u8; 4] = *b".mp3";
const STANDARD_RATES: &[u32] = &[44_100, 48_000];

/// Platform ingest limits, reviewed on [`LIMITS_REVIEWED`]. "custom" (and any
/// unknown platform) has no row: only platform-independent checks apply.
pub const PLATFORM_LIMITS: [PlatformLimits; 5] = [
    // Twitch. H.264 only for a single encode: OBS rtmp-services
    // services.json ("supported video codecs": ["h264"], keyint 2,
    // x264opts scenecut=0) and
    // https://blog.twitch.tv/en/2026/06/17/introducing-dual-format-and-2k-streaming-on-twitch/
    // ("AVC is used for 1080p streams and lower", 1080p max 7.5 Mbps; 2k
    // HEVC only through Enhanced Broadcasting, i.e. multitrack). Audio
    // AAC-LC: https://support.restream.io/en/articles/73108-streaming-software-settings
    PlatformLimits {
        platform: "twitch",
        video_codecs: &[AVC],
        audio_codecs: &[AAC],
        max_long_side: 1920,
        max_short_side: 1080,
        max_fps: 60,
        max_video_kbps: Some(7_500),
        keyframe_recommended_ms: 2_000,
        keyframe_max_ms: 4_000,
        audio_sample_rates: STANDARD_RATES,
        low_latency_tuning: false,
        official_codecs: true,
    },
    // YouTube: https://support.google.com/youtube/answer/2853702 (H.264,
    // HEVC, AV1 over RTMP(S); keyframe 2 s recommended, never above 4 s;
    // up to 2160p60; AAC or MP3, 44.1/48 kHz; 2 B-frames recommended).
    // Max bitrate 51 Mbps: OBS services.json "YouTube - RTMPS".
    PlatformLimits {
        platform: "youtube",
        video_codecs: &[AVC, HEVC, AV1],
        audio_codecs: &[AAC, MP3],
        max_long_side: 3840,
        max_short_side: 2160,
        max_fps: 60,
        max_video_kbps: Some(51_000),
        keyframe_recommended_ms: 2_000,
        keyframe_max_ms: 4_000,
        audio_sample_rates: STANDARD_RATES,
        low_latency_tuning: false,
        official_codecs: true,
    },
    // Kick: https://help.kick.com/en/articles/7066931-how-to-stream-on-kick-com
    // ("only supports X264 / H.264", max 1920x1080, 60 fps, up to
    // 8,000 kbps CBR, keyframe 2 s, stereo up to 48 kHz, NVENC "Ultra Low
    // Latency" tuning).
    PlatformLimits {
        platform: "kick",
        video_codecs: &[AVC],
        audio_codecs: &[AAC],
        max_long_side: 1920,
        max_short_side: 1080,
        max_fps: 60,
        max_video_kbps: Some(8_000),
        keyframe_recommended_ms: 2_000,
        keyframe_max_ms: 4_000,
        audio_sample_rates: STANDARD_RATES,
        low_latency_tuning: true,
        official_codecs: true,
    },
    // TikTok publishes no RTMP ingest specification; values from
    // https://support.restream.io/en/articles/73108-streaming-software-settings
    // (x264, 1080p, 60 fps) and the usual 2 s keyframe. Unofficial: codec
    // findings are warnings only, no bitrate limit.
    PlatformLimits {
        platform: "tiktok",
        video_codecs: &[AVC],
        audio_codecs: &[AAC],
        max_long_side: 1920,
        max_short_side: 1080,
        max_fps: 60,
        max_video_kbps: None,
        keyframe_recommended_ms: 2_000,
        keyframe_max_ms: 4_000,
        audio_sample_rates: STANDARD_RATES,
        low_latency_tuning: false,
        official_codecs: false,
    },
    // Restream: https://support.restream.io/en/articles/73108-streaming-software-settings
    // (H.264, up to 4K, 500-15,000 kbps, keyframe 2 s, AAC-LC) and OBS
    // services.json ("supported video codecs": ["h264"], keyint 2).
    PlatformLimits {
        platform: "restream",
        video_codecs: &[AVC],
        audio_codecs: &[AAC],
        max_long_side: 3840,
        max_short_side: 2160,
        max_fps: 60,
        max_video_kbps: Some(15_000),
        keyframe_recommended_ms: 2_000,
        keyframe_max_ms: 4_000,
        audio_sample_rates: STANDARD_RATES,
        low_latency_tuning: false,
        official_codecs: true,
    },
];

/// Limits of `platform`; `None` for "custom" and unknown platforms.
pub fn limits(platform: &str) -> Option<&'static PlatformLimits> {
    PLATFORM_LIMITS.iter().find(|row| row.platform == platform)
}

/// Timestamp jitter tolerated on a keyframe interval (one 10 fps frame).
const KEYFRAME_TOLERANCE_MS: u64 = 100;
/// Without a platform recommendation, only a GOP coarse enough to make the
/// delay and its seeks noticeably coarse is mentioned.
const CUSTOM_KEYFRAME_INFO_MS: u64 = 4_000;
/// Keyframe intervals kept: a fixed GOP clears a warning after this many.
const KEYFRAME_INTERVALS: usize = 3;
/// Seconds averaged by the measured bitrate.
const BITRATE_WINDOW_S: u64 = 5;
const BITRATE_SLOTS: usize = BITRATE_WINDOW_S as usize + 1;
/// A measured rate above this multiple of the declared one is a spike.
const SPIKE_RATIO: f64 = 1.5;
/// How long a spike stays reported after it was last measured.
const SPIKE_HOLD_MS: u64 = 10_000;
/// Measured video above this multiple of a platform limit is reported
/// (CBR encoders overshoot slightly).
const MEASURED_LIMIT_RATIO: f64 = 1.1;
const MAX_CODECS: usize = 4;

/// onMetaData fields used by the probe.
#[derive(Debug, Default, Clone, Copy)]
struct Metadata {
    width: Option<f64>,
    height: Option<f64>,
    fps: Option<f64>,
    video_kbps: Option<f64>,
    audio_kbps: Option<f64>,
    sample_rate: Option<f64>,
}

#[derive(Debug, Default, Clone, Copy)]
struct Slot {
    second: Option<u64>,
    total: u64,
    video: u64,
}

/// Bounded set of the codecs seen on a media kind.
#[derive(Debug, Default)]
struct Codecs([Option<[u8; 4]>; MAX_CODECS]);
impl Codecs {
    fn insert(&mut self, fourcc: [u8; 4]) {
        if self.0.contains(&Some(fourcc)) {
            return;
        }
        if let Some(free) = self.0.iter_mut().find(|slot| slot.is_none()) {
            *free = Some(fourcc);
        }
    }
    fn iter(&self) -> impl Iterator<Item = [u8; 4]> + '_ {
        self.0.iter().flatten().copied()
    }
}

/// Live measurements of one publisher session.
#[derive(Debug, Default)]
pub struct StreamProbe {
    latest_source: u64,
    last_keyframe: Option<u64>,
    intervals: [u64; KEYFRAME_INTERVALS],
    interval_count: usize,
    b_frames: bool,
    video_codecs: Codecs,
    audio_codecs: Codecs,
    multitrack: bool,
    metadata: Metadata,
    /// The last AMF data message was unreadable, or an `onMetaData`
    /// without its object; cleared by the next readable `onMetaData`.
    metadata_unreadable: bool,
    /// A readable `onMetaData` was received this session.
    metadata_read: bool,
    slots: [Slot; BITRATE_SLOTS],
    current_second: Option<u64>,
    measured_video_kbps: Option<u64>,
    /// Highest spike, the source time it was last measured at and the
    /// declared rate it was measured against.
    spike: Option<(u64, u64, u64)>,
}

impl StreamProbe {
    /// Records one classified audio/video message track. O(1).
    pub fn observe(&mut self, sample: &Sample) {
        let fourcc = sample
            .fourcc
            .unwrap_or(if sample.video { AVC } else { AAC });
        if sample.video {
            self.video_codecs.insert(fourcc);
        } else {
            self.audio_codecs.insert(fourcc);
        }
        if !sample.coded {
            return;
        }
        self.latest_source = self.latest_source.max(sample.source_ms);
        if sample.video && sample.cts_ms != 0 {
            self.b_frames = true;
        }
        if sample.reference_keyframe {
            if let Some(previous) = self.last_keyframe {
                if let Some(interval @ 1..) = sample.source_ms.checked_sub(previous) {
                    self.intervals[self.interval_count % KEYFRAME_INTERVALS] = interval;
                    self.interval_count += 1;
                }
            }
            // A regressed timestamp never moves it back.
            self.last_keyframe = Some(
                self.last_keyframe
                    .map_or(sample.source_ms, |last| last.max(sample.source_ms)),
            );
        }
        self.measure(sample);
    }

    fn measure(&mut self, sample: &Sample) {
        let second = sample.source_ms / 1000;
        if self.current_second.is_none_or(|current| second > current) {
            self.current_second = Some(second);
            self.average(second);
            self.slots[second as usize % BITRATE_SLOTS] = Slot {
                second: Some(second),
                ..Slot::default()
            };
        }
        let slot = &mut self.slots[second as usize % BITRATE_SLOTS];
        if slot.second == Some(second) {
            let bytes = sample.bytes as u64;
            slot.total = slot.total.saturating_add(bytes);
            if sample.video {
                slot.video = slot.video.saturating_add(bytes);
            }
        }
    }

    /// Averages the complete seconds before `second` (constant work).
    fn average(&mut self, second: u64) {
        let mut total = 0u64;
        let mut video = 0u64;
        for past in second.saturating_sub(BITRATE_WINDOW_S)..second {
            let slot = &self.slots[past as usize % BITRATE_SLOTS];
            if second < BITRATE_WINDOW_S || slot.second != Some(past) {
                self.measured_video_kbps = None;
                return;
            }
            total = total.saturating_add(slot.total);
            video = video.saturating_add(slot.video);
        }
        let kbps = |bytes: u64| bytes.saturating_mul(8) / 1000 / BITRATE_WINDOW_S;
        let measured = kbps(total);
        self.measured_video_kbps = Some(kbps(video));
        let declared = self.declared_total_kbps();
        if declared > 0 && measured as f64 > declared as f64 * SPIKE_RATIO {
            // An expired spike is not carried into a new one.
            let now = second * 1000;
            let peak = self
                .spike
                .filter(|(_, at, _)| now.saturating_sub(*at) < SPIKE_HOLD_MS)
                .map_or(measured, |(peak, _, _)| peak.max(measured));
            self.spike = Some((peak, now, declared));
        }
    }

    fn declared_total_kbps(&self) -> u64 {
        let video = self.metadata.video_kbps.unwrap_or(0.0);
        let audio = self.metadata.audio_kbps.unwrap_or(0.0);
        (video + audio).round() as u64
    }

    /// Records an AMF data message; only `onMetaData` is used.
    pub fn observe_metadata(&mut self, payload: &[u8]) {
        use open_delay_rtmp::amf0::Value;
        let Ok(values) = open_delay_rtmp::amf0::decode(payload) else {
            // An undecodable side message (onCuePoint, ...) does not
            // invalidate metadata already read; an onMetaData one does.
            if !self.metadata_read || payload.windows(10).any(|w| w == b"onMetaData") {
                self.metadata_unreadable = true;
            }
            return;
        };
        let Some(position) = values
            .iter()
            .position(|value| value.as_str() == Some("onMetaData"))
        else {
            return;
        };
        let Some(object @ (Value::Object(_) | Value::EcmaArray(_))) = values.get(position + 1)
        else {
            self.metadata_unreadable = true;
            return;
        };
        self.metadata_unreadable = false;
        self.metadata_read = true;
        let number = |key: &str| {
            object
                .get(key)
                .and_then(|value| value.as_number())
                .filter(|n| n.is_finite() && *n > 0.0)
        };
        self.metadata = Metadata {
            width: number("width"),
            height: number("height"),
            fps: number("framerate").or_else(|| number("fps")),
            video_kbps: number("videodatarate"),
            audio_kbps: number("audiodatarate"),
            sample_rate: number("audiosamplerate"),
        };
    }

    /// An E-RTMP Multitrack message was received: the encoder settings were
    /// negotiated with the platform (Twitch Enhanced Broadcasting).
    pub fn observe_multitrack(&mut self) {
        self.multitrack = true;
    }

    /// Diagnostics for a destination on `platform`, most severe first.
    pub fn report(&self, platform: &str) -> Vec<RouteWarning> {
        let row = limits(platform);
        let mut out = Vec::new();
        self.keyframes(row, &mut out);
        if let Some(row) = row {
            if self.b_frames && row.low_latency_tuning {
                out.push(warning(
                    "b_frames",
                    WarningSeverity::Info,
                    "B-frames are used; this platform recommends a zero-latency tuning".into(),
                    vec![],
                ));
            }
            // Only Twitch Enhanced Broadcasting negotiates the
            // settings of a multitrack session with the platform.
            if !(self.multitrack && row.platform == "twitch") {
                self.platform_limits(row, &mut out);
            }
            if let Some(rate) = self.metadata.sample_rate {
                let rate = rate.round() as u32;
                if !row.audio_sample_rates.contains(&rate) {
                    out.push(warning(
                        "audio_sample_rate",
                        WarningSeverity::Info,
                        format!("Audio sample rate {rate} Hz; 44.1 or 48 kHz expected"),
                        vec![("sample_rate", rate.into())],
                    ));
                }
            }
        }
        if self.metadata_unreadable {
            out.push(warning(
                "metadata_unreadable",
                WarningSeverity::Info,
                "Encoder metadata (onMetaData) unreadable: bitrate diagnostics unavailable".into(),
                vec![],
            ));
        }
        if let Some((peak, at, declared)) = self.spike {
            if self.latest_source.saturating_sub(at) < SPIKE_HOLD_MS {
                out.push(warning(
                    "bitrate_spike",
                    WarningSeverity::Warning,
                    format!("Measured bitrate peaked at {peak} kbps for {declared} kbps declared"),
                    vec![
                        ("peak_kbps", peak.into()),
                        ("declared_kbps", declared.into()),
                    ],
                ));
            }
        }
        out.sort_by_key(|w| std::cmp::Reverse(w.severity));
        out
    }

    fn keyframes(&self, row: Option<&PlatformLimits>, out: &mut Vec<RouteWarning>) {
        let Some(last) = self.last_keyframe else {
            return;
        };
        let known = &self.intervals[..self.interval_count.min(KEYFRAME_INTERVALS)];
        // A missing keyframe is reported before the next one arrives.
        let pending = self.latest_source.saturating_sub(last);
        let longest = known.iter().copied().max().unwrap_or(0).max(pending);
        let (recommended, max) = row
            .map_or((CUSTOM_KEYFRAME_INFO_MS, CUSTOM_KEYFRAME_INFO_MS), |row| {
                (row.keyframe_recommended_ms, row.keyframe_max_ms)
            });
        let severity = if longest > max + KEYFRAME_TOLERANCE_MS {
            Some(if row.is_some() {
                WarningSeverity::Error
            } else {
                WarningSeverity::Info
            })
        } else if longest > recommended + KEYFRAME_TOLERANCE_MS {
            Some(WarningSeverity::Warning)
        } else {
            None
        };
        let shortest = known.iter().copied().min().unwrap_or(0);
        let irregular = row.is_some()
            && known.len() == KEYFRAME_INTERVALS
            && longest - shortest > 1000
            && longest as f64 > shortest as f64 * 1.5;
        let severity = match (severity, irregular) {
            (Some(severity), _) => severity,
            (None, true) => WarningSeverity::Info,
            (None, false) => return,
        };
        out.push(warning(
            "keyframe_interval",
            severity,
            format!(
                "Keyframe interval up to {longest} ms (recommended {recommended} ms){}",
                if irregular { ", irregular" } else { "" }
            ),
            vec![
                ("interval_ms", longest.into()),
                ("recommended_ms", recommended.into()),
                ("max_ms", max.into()),
                ("irregular", irregular.into()),
            ],
        ));
    }

    fn platform_limits(&self, row: &PlatformLimits, out: &mut Vec<RouteWarning>) {
        let codec_severity = if row.official_codecs {
            WarningSeverity::Error
        } else {
            WarningSeverity::Warning
        };
        for (track, codecs, accepted) in [
            ("video", &self.video_codecs, row.video_codecs),
            ("audio", &self.audio_codecs, row.audio_codecs),
        ] {
            for codec in codecs.iter().filter(|codec| !accepted.contains(codec)) {
                let name = String::from_utf8_lossy(&codec).into_owned();
                out.push(warning(
                    "codec_unsupported_by_platform",
                    codec_severity,
                    format!(
                        "The {track} codec {name} is not accepted by {}",
                        row.platform
                    ),
                    vec![("track", track.into()), ("codec", name.into())],
                ));
            }
        }
        let m = &self.metadata;
        if let (Some(width), Some(height)) = (m.width, m.height) {
            let (long, short) = (width.max(height), width.min(height));
            if long > f64::from(row.max_long_side) || short > f64::from(row.max_short_side) {
                let (width, height) = (width.round() as u64, height.round() as u64);
                out.push(warning(
                    "resolution_platform_limit",
                    WarningSeverity::Warning,
                    format!(
                        "Output resolution {width}x{height} exceeds {}x{}",
                        row.max_long_side, row.max_short_side
                    ),
                    vec![
                        ("width", width.into()),
                        ("height", height.into()),
                        ("max_width", row.max_long_side.into()),
                        ("max_height", row.max_short_side.into()),
                    ],
                ));
            }
        }
        if let Some(fps) = m.fps {
            if fps > f64::from(row.max_fps) + 0.5 {
                let fps = fps.round() as u64;
                out.push(warning(
                    "fps_platform_limit",
                    WarningSeverity::Warning,
                    format!("{fps} fps exceeds {} fps", row.max_fps),
                    vec![("fps", fps.into()), ("max_fps", row.max_fps.into())],
                ));
            }
        }
        if let Some(max) = row.max_video_kbps {
            // A VBR/CQP encoder may declare less than it sends.
            let over = m
                .video_kbps
                .map(|kbps| kbps.round() as u64)
                .filter(|kbps| *kbps > u64::from(max))
                .map(|kbps| (kbps, "declared"))
                .or_else(|| {
                    self.measured_video_kbps
                        .filter(|kbps| *kbps as f64 > f64::from(max) * MEASURED_LIMIT_RATIO)
                        .map(|kbps| (kbps, "measured"))
                });
            if let Some((kbps, source)) = over {
                out.push(warning(
                    "bitrate_platform_limit",
                    WarningSeverity::Warning,
                    format!("Video bitrate {kbps} kbps ({source}) exceeds {max} kbps"),
                    vec![
                        ("kbps", kbps.into()),
                        ("max_kbps", max.into()),
                        ("source", source.into()),
                    ],
                ));
            }
        }
    }
}

/// A delay above this can outlast the platform's patience after an OBS
/// reconnect (the destination stays cut for the whole delay).
pub const LONG_DELAY_MS: u64 = 120_000;
/// Share of the disk write queue above which the disk is reported as slow,
/// before the queue is full and the route stops.
pub const WRITE_QUEUE_WARN_PERCENT: u64 = 75;

/// Engine-side diagnostics that do not come from the encoder stream: a long
/// chosen delay and a history disk whose write queue is nearly full.
/// `queue` is `(queued bytes, queue limit)`.
pub fn engine_warnings(delay_ms: u64, queue: Option<(u64, u64)>) -> Vec<RouteWarning> {
    let mut out = Vec::new();
    if delay_ms > LONG_DELAY_MS {
        out.push(warning(
            "long_delay",
            WarningSeverity::Warning,
            format!(
                "Delay of {} s: after an OBS reconnection the platform may end the live before the delayed stream returns",
                delay_ms / 1000
            ),
            vec![("delay_ms", delay_ms.into())],
        ));
    }
    if let Some((queued, limit)) = queue.filter(|(_, limit)| *limit > 0) {
        let percent = queued.saturating_mul(100) / limit;
        if percent >= WRITE_QUEUE_WARN_PERCENT {
            out.push(warning(
                "history_disk_slow",
                WarningSeverity::Warning,
                format!("History disk is slow: write queue {percent}% full; the route stops when it is full"),
                vec![("percent", percent.into())],
            ));
        }
    }
    out
}

fn warning(
    code: &str,
    severity: WarningSeverity,
    detail: String,
    params: Vec<(&str, serde_json::Value)>,
) -> RouteWarning {
    RouteWarning {
        code: code.into(),
        severity,
        detail,
        params: params
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use open_delay_rtmp::amf0::{self, Value};

    #[test]
    fn engine_warnings_flag_long_delay_and_slow_disk_only_past_their_thresholds() {
        assert!(engine_warnings(120_000, Some((74, 100))).is_empty());
        assert!(engine_warnings(0, None).is_empty());
        let long = engine_warnings(300_000, None);
        assert_eq!(long.len(), 1);
        assert_eq!(long[0].code, "long_delay");
        assert_eq!(long[0].params["delay_ms"], 300_000);
        let slow = engine_warnings(0, Some((75, 100)));
        assert_eq!(slow[0].code, "history_disk_slow");
        assert_eq!(slow[0].params["percent"], 75);
        assert!(engine_warnings(0, Some((10, 0))).is_empty());
    }

    const AVC: Option<[u8; 4]> = None;

    fn video(probe: &mut StreamProbe, fourcc: Option<[u8; 4]>, at: u64, key: bool, cts: i64) {
        probe.observe(&Sample {
            video: true,
            track: 0,
            fourcc,
            coded: true,
            reference_keyframe: key,
            cts_ms: cts,
            source_ms: at,
            bytes: 1000,
        });
    }
    fn audio(probe: &mut StreamProbe, fourcc: Option<[u8; 4]>, at: u64) {
        probe.observe(&Sample {
            video: false,
            track: 0,
            fourcc,
            coded: true,
            reference_keyframe: false,
            cts_ms: 0,
            source_ms: at,
            bytes: 100,
        });
    }
    /// 30 fps video with one keyframe every `gop_ms`, for `duration` ms.
    fn stream(probe: &mut StreamProbe, start: u64, duration: u64, gop_ms: u64) {
        let mut at = start;
        while at < start + duration {
            video(probe, AVC, at, (at - start).is_multiple_of(gop_ms), 0);
            at += 100;
        }
    }
    fn codes(warnings: &[RouteWarning]) -> Vec<&str> {
        warnings.iter().map(|w| w.code.as_str()).collect()
    }
    fn find<'a>(warnings: &'a [RouteWarning], code: &str) -> &'a RouteWarning {
        warnings
            .iter()
            .find(|w| w.code == code)
            .unwrap_or_else(|| panic!("no {code} in {:?}", codes(warnings)))
    }
    fn metadata(fields: &[(&str, f64)]) -> Vec<u8> {
        amf0::encode(&[
            Value::String("@setDataFrame".into()),
            Value::String("onMetaData".into()),
            Value::EcmaArray(
                fields
                    .iter()
                    .map(|(k, v)| (k.to_string(), Value::Number(*v)))
                    .collect(),
            ),
        ])
        .unwrap()
    }

    #[test]
    fn two_second_gop_is_clean_on_every_platform() {
        let mut probe = StreamProbe::default();
        stream(&mut probe, 0, 20_000, 2000);
        for platform in ["twitch", "youtube", "kick", "tiktok", "restream", "custom"] {
            assert!(probe.report(platform).is_empty(), "{platform}");
        }
    }

    #[test]
    fn six_second_gop_is_an_error_for_platforms_and_info_for_custom() {
        let mut probe = StreamProbe::default();
        stream(&mut probe, 0, 30_000, 6000);
        let twitch = probe.report("twitch");
        let gop = find(&twitch, "keyframe_interval");
        assert_eq!(gop.severity, WarningSeverity::Error);
        assert_eq!(gop.params["interval_ms"], 6000);
        assert_eq!(gop.params["recommended_ms"], 2000);
        assert_eq!(
            find(&probe.report("custom"), "keyframe_interval").severity,
            WarningSeverity::Info
        );
    }

    #[test]
    fn three_second_gop_is_a_warning_and_clears_when_back_to_two() {
        let mut probe = StreamProbe::default();
        stream(&mut probe, 0, 15_000, 3000);
        assert_eq!(
            find(&probe.report("kick"), "keyframe_interval").severity,
            WarningSeverity::Warning
        );
        assert!(probe.report("custom").is_empty(), "3 s is fine for custom");
        stream(&mut probe, 15_000, 10_000, 2000);
        assert!(probe.report("kick").is_empty());
    }

    #[test]
    fn missing_keyframes_are_reported_before_the_next_one_arrives() {
        let mut probe = StreamProbe::default();
        stream(&mut probe, 0, 6000, 2000);
        // Encoder stops sending keyframes: 7 s of inter frames.
        for at in (6000..13_000).step_by(100) {
            video(&mut probe, AVC, at, false, 0);
        }
        let gop = probe.report("youtube");
        assert_eq!(
            find(&gop, "keyframe_interval").severity,
            WarningSeverity::Error
        );
    }

    #[test]
    fn irregular_keyframes_are_reported_as_info() {
        let mut probe = StreamProbe::default();
        let mut at = 0;
        for gap in [2000, 500, 2000, 700, 2000] {
            video(&mut probe, AVC, at, true, 0);
            at += gap;
        }
        video(&mut probe, AVC, at, true, 0);
        let gop = find(&probe.report("twitch"), "keyframe_interval").clone();
        assert_eq!(gop.severity, WarningSeverity::Info);
        assert_eq!(gop.params["irregular"], true);
    }

    #[test]
    fn b_frames_are_detected_from_composition_offsets() {
        let mut probe = StreamProbe::default();
        stream(&mut probe, 0, 4000, 2000);
        assert!(!codes(&probe.report("kick")).contains(&"b_frames"));
        video(&mut probe, AVC, 4000, false, 67);
        let kick = probe.report("kick");
        assert_eq!(find(&kick, "b_frames").severity, WarningSeverity::Info);
        // YouTube recommends 2 B-frames; Twitch's OBS defaults use them.
        assert!(!codes(&probe.report("youtube")).contains(&"b_frames"));
        assert!(!codes(&probe.report("twitch")).contains(&"b_frames"));
    }

    #[test]
    fn hevc_to_a_platform_without_hevc_ingest_is_an_error() {
        let mut probe = StreamProbe::default();
        let hevc = Some(*b"hvc1");
        for at in (0..4000).step_by(100) {
            video(&mut probe, hevc, at, at.is_multiple_of(2000), 0);
        }
        let kick = probe.report("kick");
        let codec = find(&kick, "codec_unsupported_by_platform");
        assert_eq!(codec.severity, WarningSeverity::Error);
        assert_eq!(codec.params["codec"], "hvc1");
        assert_eq!(codec.params["track"], "video");
        assert_eq!(
            find(&probe.report("twitch"), "codec_unsupported_by_platform").severity,
            WarningSeverity::Error
        );
        assert!(probe.report("youtube").is_empty());
        assert!(probe.report("custom").is_empty());
        // Twitch Enhanced Broadcasting (multitrack) carries HEVC renditions.
        probe.observe_multitrack();
        assert!(!codes(&probe.report("twitch")).contains(&"codec_unsupported_by_platform"));
    }

    #[test]
    fn opus_audio_is_refused_by_youtube_but_not_custom() {
        let mut probe = StreamProbe::default();
        stream(&mut probe, 0, 4000, 2000);
        audio(&mut probe, Some(*b"Opus"), 100);
        let youtube = probe.report("youtube");
        let codec = find(&youtube, "codec_unsupported_by_platform");
        assert_eq!(codec.params["track"], "audio");
        assert_eq!(codec.params["codec"], "Opus");
        assert!(probe.report("custom").is_empty());
        // Legacy AAC is fine everywhere.
        let mut aac = StreamProbe::default();
        audio(&mut aac, None, 0);
        assert!(aac.report("youtube").is_empty());
    }

    #[test]
    fn declared_1440p60_exceeds_twitch_single_track_limits() {
        let mut probe = StreamProbe::default();
        probe.observe_metadata(&metadata(&[
            ("width", 2560.0),
            ("height", 1440.0),
            ("framerate", 60.0),
            ("videodatarate", 6000.0),
            ("audiodatarate", 160.0),
            ("audiosamplerate", 48000.0),
        ]));
        stream(&mut probe, 0, 4000, 2000);
        let twitch = probe.report("twitch");
        let resolution = find(&twitch, "resolution_platform_limit");
        assert_eq!(resolution.severity, WarningSeverity::Warning);
        assert_eq!(resolution.params["width"], 2560);
        assert_eq!(resolution.params["height"], 1440);
        assert_eq!(resolution.params["max_height"], 1080);
        assert!(probe.report("youtube").is_empty());
        // Vertical 1080x1920 is within a 1080p limit.
        let mut vertical = StreamProbe::default();
        vertical.observe_metadata(&metadata(&[("width", 1080.0), ("height", 1920.0)]));
        assert!(vertical.report("tiktok").is_empty());
    }

    #[test]
    fn fps_and_declared_bitrate_beyond_platform_limits() {
        let mut probe = StreamProbe::default();
        probe.observe_metadata(&metadata(&[
            ("width", 1920.0),
            ("height", 1080.0),
            ("framerate", 120.0),
            ("videodatarate", 12_000.0),
        ]));
        let kick = probe.report("kick");
        assert_eq!(find(&kick, "fps_platform_limit").params["max_fps"], 60);
        let bitrate = find(&kick, "bitrate_platform_limit");
        assert_eq!(bitrate.params["kbps"], 12_000);
        assert_eq!(bitrate.params["max_kbps"], 8000);
        assert!(!codes(&probe.report("youtube")).contains(&"bitrate_platform_limit"));
    }

    #[test]
    fn unusual_audio_sample_rate_is_info() {
        let mut probe = StreamProbe::default();
        probe.observe_metadata(&metadata(&[("audiosamplerate", 96_000.0)]));
        assert_eq!(
            find(&probe.report("kick"), "audio_sample_rate").severity,
            WarningSeverity::Info
        );
        assert!(probe.report("custom").is_empty());
    }

    /// `kbps` of measured media over `seconds`, one 1 s burst per second.
    fn bitrate(probe: &mut StreamProbe, start: u64, seconds: u64, kbps: u64) {
        for second in 0..seconds {
            let at = start + second * 1000;
            for frame in 0..10 {
                probe.observe(&Sample {
                    video: true,
                    track: 0,
                    fourcc: None,
                    coded: true,
                    reference_keyframe: frame == 0 && second.is_multiple_of(2),
                    cts_ms: 0,
                    source_ms: at + frame * 100,
                    bytes: (kbps * 1000 / 8 / 10) as usize,
                });
            }
        }
    }

    #[test]
    fn measured_bitrate_spike_above_the_declared_rate() {
        let mut probe = StreamProbe::default();
        probe.observe_metadata(&metadata(&[
            ("videodatarate", 4000.0),
            ("audiodatarate", 0.0),
        ]));
        bitrate(&mut probe, 0, 10, 4000);
        assert!(probe.report("custom").is_empty());
        bitrate(&mut probe, 10_000, 6, 9000);
        let spike = probe.report("custom");
        let spike = find(&spike, "bitrate_spike");
        assert_eq!(spike.severity, WarningSeverity::Warning);
        assert_eq!(spike.params["declared_kbps"], 4000);
        assert!(spike.params["peak_kbps"].as_u64().unwrap() >= 6000);
        // Back to the declared rate: the spike is forgotten after a while.
        bitrate(&mut probe, 16_000, 20, 4000);
        assert!(probe.report("custom").is_empty());
    }

    #[test]
    fn measured_bitrate_without_metadata_is_checked_against_the_limit() {
        let mut probe = StreamProbe::default();
        bitrate(&mut probe, 0, 8, 12_000);
        let kick = probe.report("kick");
        let limit = find(&kick, "bitrate_platform_limit");
        assert_eq!(limit.params["source"], "measured");
        assert!(probe.report("youtube").is_empty());
    }

    #[test]
    fn multitrack_sessions_skip_platform_negotiated_limits() {
        let mut probe = StreamProbe::default();
        probe.observe_multitrack();
        probe.observe_metadata(&metadata(&[
            ("width", 2560.0),
            ("height", 1440.0),
            ("videodatarate", 9000.0),
        ]));
        stream(&mut probe, 0, 4000, 2000);
        assert!(probe.report("twitch").is_empty());
    }

    #[test]
    fn non_metadata_data_messages_are_ignored() {
        let mut probe = StreamProbe::default();
        probe.observe_metadata(
            &amf0::encode(&[Value::String("onCuePoint".into()), Value::Null]).unwrap(),
        );
        assert!(probe.report("twitch").is_empty());
    }

    /// Unreadable metadata is an informative warning, cleared by the
    /// next readable `onMetaData`.
    #[test]
    fn unreadable_metadata_is_reported_until_readable_metadata_arrives() {
        for payload in [
            vec![0xff, 0x00, 0x13],
            amf0::encode(&[Value::String("onMetaData".into())]).unwrap(),
            amf0::encode(&[Value::String("onMetaData".into()), Value::Number(3.0)]).unwrap(),
        ] {
            let mut probe = StreamProbe::default();
            probe.observe_metadata(&payload);
            let report = probe.report("custom");
            let warning = find(&report, "metadata_unreadable");
            assert_eq!(warning.severity, WarningSeverity::Info);
            assert!(warning.detail.contains("bitrate diagnostics unavailable"));
            probe.observe_metadata(&metadata(&[("videodatarate", 4000.0)]));
            assert!(probe.report("custom").is_empty(), "{payload:?}");
        }
    }

    /// A VBR/CQP encoder measured far above the platform limit is
    /// reported even though its declared rate is under it.
    #[test]
    fn measured_bitrate_over_the_limit_despite_a_lower_declared_rate() {
        let mut probe = StreamProbe::default();
        probe.observe_metadata(&metadata(&[("videodatarate", 4000.0)]));
        bitrate(&mut probe, 0, 8, 12_000);
        let kick = probe.report("kick");
        let limit = find(&kick, "bitrate_platform_limit");
        assert_eq!(limit.params["source"], "measured");
    }

    /// An unreadable side data message (onCuePoint with an
    /// unsupported AMF0 marker) after a valid onMetaData does not mark the
    /// metadata unreadable; an unreadable onMetaData still does.
    #[test]
    fn unreadable_side_data_keeps_valid_metadata() {
        let mut probe = StreamProbe::default();
        probe.observe_metadata(&metadata(&[("videodatarate", 4000.0)]));
        let mut cue = amf0::encode(&[Value::String("onCuePoint".into())]).unwrap();
        cue.push(0x07); // AMF0 Reference: unsupported
        probe.observe_metadata(&cue);
        assert!(probe.report("custom").is_empty());
        let mut broken = amf0::encode(&[Value::String("onMetaData".into())]).unwrap();
        broken.push(0x07);
        probe.observe_metadata(&broken);
        find(&probe.report("custom"), "metadata_unreadable");
    }

    /// A regressed keyframe timestamp does not move the last
    /// keyframe back (a false missing-keyframe interval).
    #[test]
    fn regressed_keyframe_does_not_fake_a_long_interval() {
        let mut probe = StreamProbe::default();
        stream(&mut probe, 0, 4100, 2000);
        video(&mut probe, AVC, 1000, true, 0);
        video(&mut probe, AVC, 4100, false, 0);
        assert!(
            probe.report("twitch").is_empty(),
            "{:?}",
            probe.report("twitch")
        );
    }

    /// A spike measured after the previous one expired reports
    /// its own peak, not the old maximum.
    #[test]
    fn new_spike_does_not_resurrect_an_expired_peak() {
        let mut probe = StreamProbe::default();
        probe.observe_metadata(&metadata(&[
            ("videodatarate", 4000.0),
            ("audiodatarate", 0.0),
        ]));
        bitrate(&mut probe, 0, 10, 4000);
        bitrate(&mut probe, 10_000, 6, 20_000);
        bitrate(&mut probe, 16_000, 20, 4000);
        assert!(probe.report("custom").is_empty());
        bitrate(&mut probe, 36_000, 6, 7000);
        let report = probe.report("custom");
        let peak = find(&report, "bitrate_spike").params["peak_kbps"]
            .as_u64()
            .unwrap();
        assert!(peak <= 7000, "expired peak resurrected: {peak}");
    }

    /// Only Twitch negotiates multitrack encoder settings
    /// (Enhanced Broadcasting); other platforms keep their limits.
    #[test]
    fn multitrack_exception_is_twitch_only() {
        let mut probe = StreamProbe::default();
        probe.observe_multitrack();
        probe.observe_metadata(&metadata(&[("framerate", 120.0)]));
        stream(&mut probe, 0, 4000, 2000);
        assert!(probe.report("twitch").is_empty());
        find(&probe.report("kick"), "fps_platform_limit");
    }

    #[test]
    fn every_platform_limit_row_is_dated_and_unique() {
        assert!(LIMITS_REVIEWED.len() == 10);
        let mut seen = std::collections::HashSet::new();
        for row in PLATFORM_LIMITS.iter() {
            assert!(seen.insert(row.platform));
            assert!(row.keyframe_recommended_ms < row.keyframe_max_ms);
        }
        assert!(limits("custom").is_none());
        assert!(limits("unknown-platform").is_none());
    }
}
