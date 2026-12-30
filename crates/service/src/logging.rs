// Persistent rotated file logging, secret redaction, panic markers, and support reports.
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, Once, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const LOG_FILE_NAME: &str = "open-delay.log";
pub const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_ROTATED_FILES: usize = 3;
pub const MAX_QUEUE_ENTRIES: usize = 256;
pub const MAX_QUEUE_BYTES: usize = 2 * 1024 * 1024;
pub const RESERVED_HIGH_PRIORITY_ENTRIES: usize = 64;

const MAX_LOG_MESSAGE_CHARS: usize = 512;
const REDACTED: &str = "[REDACTED]";
const REPORT_LOG_TAIL_BYTES: usize = 16 * 1024;
const URL_SCHEMES: [&str; 4] = ["rtmps://", "rtmp://", "https://", "http://"];
const URL_TRAILING_PUNCT: [char; 6] = [',', ';', ')', ']', '"', '\''];

// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

pub fn utc_timestamp_iso(now: SystemTime) -> String {
    let total_secs = match now.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs() as i64,
        Err(error) => -(error.duration().as_secs() as i64),
    };
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400) as u64;
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

pub fn utc_now_iso() -> String {
    utc_timestamp_iso(SystemTime::now())
}

fn replace_extra_secrets(input: &str, extra_secrets: &[&str]) -> String {
    let mut secrets: Vec<&str> = extra_secrets
        .iter()
        .copied()
        .filter(|secret| !secret.is_empty())
        .collect();
    if secrets.is_empty() {
        return input.to_owned();
    }
    // Replace longest secrets first so a shorter secret never splits a longer one.
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    let mut out = input.to_owned();
    for secret in secrets {
        if out.contains(secret) {
            out = out.replace(secret, REDACTED);
        }
    }
    out
}

fn find_earliest_scheme(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    URL_SCHEMES
        .iter()
        .filter_map(|scheme| lower.find(scheme))
        .min()
}

fn redact_path_segment(segment: &str) -> String {
    if let Some((prefix, tail)) = segment.split_once('~') {
        if tail.len() >= 16 {
            return format!("{prefix}~{REDACTED}");
        }
    }
    if open_delay_core::looks_like_stream_key(segment) {
        return REDACTED.to_owned();
    }
    segment.to_owned()
}

fn redact_parsed_url(url: &url::Url) -> String {
    let mut out = String::new();
    out.push_str(url.scheme());
    out.push_str("://");
    let has_username = !url.username().is_empty();
    let has_password = url.password().is_some();
    if has_username || has_password {
        if has_username {
            out.push_str(REDACTED);
        }
        if has_password {
            out.push(':');
            out.push_str(REDACTED);
        }
        out.push('@');
    }
    if let Some(host) = url.host_str() {
        out.push_str(host);
    }
    if let Some(port) = url.port() {
        out.push(':');
        out.push_str(&port.to_string());
    }
    let path = url.path();
    if !path.is_empty() {
        let mut first = true;
        for segment in path.split('/') {
            if !first {
                out.push('/');
            }
            first = false;
            if !segment.is_empty() {
                out.push_str(&redact_path_segment(segment));
            }
        }
    }
    if url.query().is_some() {
        out.push('?');
        out.push_str(REDACTED);
    }
    // Fragment is intentionally dropped.
    out
}

fn redact_malformed_url(candidate: &str) -> String {
    let Some(scheme_end) = candidate.find("://") else {
        return redact_plain_run(candidate);
    };
    let scheme = &candidate[..scheme_end];
    let rest = &candidate[scheme_end + 3..];
    let (before_frag, _) = rest.split_once('#').unwrap_or((rest, ""));
    let (before_query, had_query) = match before_frag.split_once('?') {
        Some((head, _)) => (head, true),
        None => (before_frag, false),
    };
    let (authority, path_part) = match before_query.split_once('/') {
        Some((auth, path)) => (auth, Some(path)),
        None => (before_query, None),
    };
    let mut out = format!("{scheme}://");
    if let Some((creds, host)) = authority.rsplit_once('@') {
        if creds.contains(':') {
            out.push_str(REDACTED);
            out.push(':');
            out.push_str(REDACTED);
        } else if !creds.is_empty() {
            out.push_str(REDACTED);
        }
        out.push('@');
        out.push_str(host);
    } else {
        out.push_str(authority);
    }
    if let Some(path) = path_part {
        out.push('/');
        let mut first = true;
        for segment in path.split('/') {
            if !first {
                out.push('/');
            }
            first = false;
            if !segment.is_empty() {
                out.push_str(&redact_path_segment(segment));
            }
        }
    }
    if had_query {
        out.push('?');
        out.push_str(REDACTED);
    }
    out
}

fn is_plain_separator(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | '='
        )
}

fn redact_isolated_token(token: &str) -> String {
    let trimmed = token.trim_end_matches('.');
    let trailing_dots = &token[trimmed.len()..];
    let replaced = if let Some((prefix, tail)) = trimmed.split_once('~') {
        if open_delay_core::is_valid_lan_secret(tail) {
            format!("{prefix}~{REDACTED}")
        } else if open_delay_core::looks_like_stream_key(trimmed) {
            REDACTED.to_owned()
        } else {
            trimmed.to_owned()
        }
    } else if open_delay_core::looks_like_stream_key(trimmed) {
        REDACTED.to_owned()
    } else {
        trimmed.to_owned()
    };
    format!("{replaced}{trailing_dots}")
}

fn redact_plain_run(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut token_start: Option<usize> = None;
    for (idx, ch) in text.char_indices() {
        if is_plain_separator(ch) {
            if let Some(start) = token_start.take() {
                out.push_str(&redact_isolated_token(&text[start..idx]));
            }
            out.push(ch);
        } else if token_start.is_none() {
            token_start = Some(idx);
        }
    }
    if let Some(start) = token_start {
        out.push_str(&redact_isolated_token(&text[start..]));
    }
    out
}

fn redact_chunk(chunk: &str) -> String {
    if let Some(scheme_at) = find_earliest_scheme(chunk) {
        let prefix = &chunk[..scheme_at];
        let rest = &chunk[scheme_at..];
        let candidate_end = rest
            .char_indices()
            .rev()
            .take_while(|(_, ch)| URL_TRAILING_PUNCT.contains(ch))
            .last()
            .map_or(rest.len(), |(idx, _)| idx);
        let candidate = &rest[..candidate_end];
        let suffix = &rest[candidate_end..];
        let mut out = String::with_capacity(chunk.len());
        if !prefix.is_empty() {
            out.push_str(&redact_plain_run(prefix));
        }
        match url::Url::parse(candidate) {
            Ok(url) => out.push_str(&redact_parsed_url(&url)),
            Err(_) => out.push_str(&redact_malformed_url(candidate)),
        }
        out.push_str(suffix);
        out
    } else {
        redact_plain_run(chunk)
    }
}

pub fn redact_text(input: &str, extra_secrets: &[&str]) -> String {
    let masked = replace_extra_secrets(input, extra_secrets);
    let mut out = String::with_capacity(masked.len());
    let mut chunk_start: Option<usize> = None;
    for (idx, ch) in masked.char_indices() {
        if ch.is_whitespace() {
            if let Some(start) = chunk_start.take() {
                out.push_str(&redact_chunk(&masked[start..idx]));
            }
            out.push(ch);
        } else if chunk_start.is_none() {
            chunk_start = Some(idx);
        }
    }
    if let Some(start) = chunk_start {
        out.push_str(&redact_chunk(&masked[start..]));
    }
    out
}

pub fn sanitize_log_line(input: &str, extra_secrets: &[&str]) -> String {
    redact_text(input, extra_secrets)
        .chars()
        .map(|ch| {
            if ch == '\r' || ch == '\n' || ch.is_control() {
                ' '
            } else {
                ch
            }
        })
        .take(MAX_LOG_MESSAGE_CHARS)
        .collect()
}

fn is_high_priority(level: &str) -> bool {
    matches!(
        level.to_ascii_lowercase().as_str(),
        "warning" | "warn" | "error" | "panic"
    )
}

#[derive(Default)]
struct QueueState {
    entries: VecDeque<String>,
    queued_bytes: usize,
    dropped_low: u64,
    dropped_high: u64,
    closed: bool,
    finished: bool,
}

struct WriterInner {
    queue: Mutex<QueueState>,
    notify: Condvar,
    done: Condvar,
}

// Asynchronous bounded file logger with Windows-safe size rotation.
// Its internal mutexes are strictly leaf locks and never acquire controller locks.
pub struct FileLogger {
    logs_dir: Option<PathBuf>,
    secrets: Mutex<Vec<String>>,
    inner: Arc<WriterInner>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl FileLogger {
    pub fn disabled() -> Self {
        Self {
            logs_dir: None,
            secrets: Mutex::new(Vec::new()),
            inner: Arc::new(WriterInner {
                queue: Mutex::new(QueueState {
                    closed: true,
                    finished: true,
                    ..QueueState::default()
                }),
                notify: Condvar::new(),
                done: Condvar::new(),
            }),
            worker: Mutex::new(None),
        }
    }

    pub fn open(logs_dir: PathBuf) -> Self {
        Self::open_with_limits(logs_dir, MAX_LOG_FILE_BYTES, MAX_ROTATED_FILES)
    }

    pub fn open_with_limits(logs_dir: PathBuf, max_file_bytes: u64, max_rotated: usize) -> Self {
        let inner = Arc::new(WriterInner {
            queue: Mutex::new(QueueState::default()),
            notify: Condvar::new(),
            done: Condvar::new(),
        });
        let worker_inner = inner.clone();
        let worker_dir = logs_dir.clone();
        let handle = std::thread::Builder::new()
            .name("open-delay-log-writer".into())
            .spawn(move || {
                writer_loop(
                    &worker_dir,
                    max_file_bytes.max(1),
                    max_rotated,
                    &worker_inner,
                );
            });
        let worker = match handle {
            Ok(handle) => Some(handle),
            Err(error) => {
                eprintln!("Cannot start log writer thread: {error}");
                let mut state = inner.queue.lock().unwrap_or_else(PoisonError::into_inner);
                state.finished = true;
                None
            }
        };
        Self {
            logs_dir: Some(logs_dir),
            secrets: Mutex::new(Vec::new()),
            inner,
            worker: Mutex::new(worker),
        }
    }

    pub fn set_secrets(&self, secrets: Vec<String>) {
        let mut guard = self.secrets.lock().unwrap_or_else(PoisonError::into_inner);
        guard.clear();
        for secret in secrets {
            if !secret.is_empty() {
                guard.push(secret);
            }
        }
    }

    pub fn redact(&self, message: &str) -> String {
        let secrets = self
            .secrets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        sanitize_log_line(message, &refs)
    }

    pub fn enqueue(&self, at: &str, level: &str, redacted_message: &str) {
        if self.logs_dir.is_none() {
            return;
        }
        let clean_level: String = level
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .take(12)
            .collect();
        let clean_at: String = at
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .take(32)
            .collect();
        let clean_msg: String = redacted_message
            .chars()
            .map(|ch| {
                if ch == '\r' || ch == '\n' || ch.is_control() {
                    ' '
                } else {
                    ch
                }
            })
            .take(MAX_LOG_MESSAGE_CHARS)
            .collect();
        let line = format!("{clean_at} [{clean_level}] {clean_msg}\n");
        let high = is_high_priority(&clean_level);
        let low_limit = MAX_QUEUE_ENTRIES.saturating_sub(RESERVED_HIGH_PRIORITY_ENTRIES);
        let mut state = self
            .inner
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.closed {
            return;
        }
        let next_bytes = state.queued_bytes.saturating_add(line.len());
        let entry_limit = if high { MAX_QUEUE_ENTRIES } else { low_limit };
        if state.entries.len() >= entry_limit || next_bytes > MAX_QUEUE_BYTES {
            if high {
                state.dropped_high = state.dropped_high.saturating_add(1);
            } else {
                state.dropped_low = state.dropped_low.saturating_add(1);
            }
            return;
        }
        state.queued_bytes = next_bytes;
        state.entries.push_back(line);
        self.inner.notify.notify_one();
    }

    pub fn flush_and_close(&self, timeout: Duration) {
        if self.logs_dir.is_none() {
            return;
        }
        let deadline = std::time::Instant::now() + timeout;
        let finished = {
            let mut state = self
                .inner
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            self.inner.notify.notify_all();
            while !state.finished {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let (next_state, wait_result) = self
                    .inner
                    .done
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(PoisonError::into_inner);
                state = next_state;
                if wait_result.timed_out() && !state.finished {
                    break;
                }
            }
            state.finished
        };
        if finished {
            let handle = self
                .worker
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(handle) = handle {
                let _ = handle.join();
            }
        }
    }

    pub fn read_recent_tail(&self, max_bytes: usize) -> Vec<String> {
        let Some(logs_dir) = &self.logs_dir else {
            return Vec::new();
        };
        if max_bytes == 0 {
            return Vec::new();
        }
        let path = logs_dir.join(LOG_FILE_NAME);
        let Ok(mut file) = File::open(&path) else {
            return Vec::new();
        };
        let Ok(metadata) = file.metadata() else {
            return Vec::new();
        };
        let len = metadata.len();
        let start = len.saturating_sub(max_bytes as u64);
        if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
            return Vec::new();
        }
        let mut buf = Vec::new();
        if file.read_to_end(&mut buf).is_err() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&buf);
        let body = if start > 0 {
            text.split_once('\n').map_or("", |(_, rest)| rest)
        } else {
            &text
        };
        body.lines()
            .filter(|line| !line.trim().is_empty())
            .map(str::to_owned)
            .collect()
    }
}

fn rotated_path(logs_dir: &Path, index: usize) -> PathBuf {
    logs_dir.join(format!("{LOG_FILE_NAME}.{index}"))
}

fn rotate_files(logs_dir: &Path, max_rotated: usize) -> std::io::Result<()> {
    let active = logs_dir.join(LOG_FILE_NAME);
    if max_rotated == 0 {
        match fs::remove_file(&active) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    let oldest = rotated_path(logs_dir, max_rotated);
    if let Err(error) = fs::remove_file(&oldest) {
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(error);
        }
    }
    for index in (1..max_rotated).rev() {
        let from = rotated_path(logs_dir, index);
        let to = rotated_path(logs_dir, index + 1);
        if let Err(error) = fs::rename(&from, &to) {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error);
            }
        }
    }
    let first = rotated_path(logs_dir, 1);
    if let Err(error) = fs::rename(&active, &first) {
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(error);
        }
    }
    Ok(())
}

fn open_append(logs_dir: &Path) -> std::io::Result<(File, u64)> {
    fs::create_dir_all(logs_dir)?;
    let path = logs_dir.join(LOG_FILE_NAME);
    let file = OpenOptions::new().create(true).append(true).open(&path)?;
    let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    Ok((file, size))
}

fn writer_loop(logs_dir: &Path, max_file_bytes: u64, max_rotated: usize, inner: &WriterInner) {
    let mut file: Option<File> = None;
    let mut current_size: u64 = 0;
    let mut reported_io_error = false;
    let mut batch: Vec<String> = Vec::new();

    loop {
        let (dropped, should_exit) = {
            let mut state = inner.queue.lock().unwrap_or_else(PoisonError::into_inner);
            while state.entries.is_empty()
                && state.dropped_low == 0
                && state.dropped_high == 0
                && !state.closed
            {
                state = inner
                    .notify
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            batch.extend(state.entries.drain(..));
            state.queued_bytes = 0;
            let dropped = state.dropped_low.saturating_add(state.dropped_high);
            state.dropped_low = 0;
            state.dropped_high = 0;
            let should_exit = state.closed && state.entries.is_empty();
            (dropped, should_exit)
        };

        if dropped > 0 {
            batch.push(format!(
                "{} [warning] Log queue saturated: {dropped} entries dropped\n",
                utc_now_iso()
            ));
        }

        if !batch.is_empty() {
            for line in batch.drain(..) {
                if file.is_none() {
                    match open_append(logs_dir) {
                        Ok((opened, size)) => {
                            file = Some(opened);
                            current_size = size;
                        }
                        Err(error) => {
                            if !reported_io_error {
                                eprintln!("Cannot open log file: {error}");
                                reported_io_error = true;
                            }
                            continue;
                        }
                    }
                }
                let line_len = line.len() as u64;
                if current_size > 0 && current_size.saturating_add(line_len) > max_file_bytes {
                    // Windows requires closing the active handle before remove/rename.
                    drop(file.take());
                    current_size = 0;
                    if let Err(error) = rotate_files(logs_dir, max_rotated) {
                        if !reported_io_error {
                            eprintln!("Cannot rotate log file: {error}");
                            reported_io_error = true;
                        }
                    }
                    match open_append(logs_dir) {
                        Ok((opened, size)) => {
                            file = Some(opened);
                            current_size = size;
                        }
                        Err(error) => {
                            if !reported_io_error {
                                eprintln!("Cannot reopen log file after rotation: {error}");
                                reported_io_error = true;
                            }
                            continue;
                        }
                    }
                }
                if let Some(active) = file.as_mut() {
                    match active.write_all(line.as_bytes()) {
                        Ok(()) => {
                            current_size = current_size.saturating_add(line_len);
                        }
                        Err(error) => {
                            if !reported_io_error {
                                eprintln!("Cannot write to log file: {error}");
                                reported_io_error = true;
                            }
                            drop(file.take());
                            current_size = 0;
                        }
                    }
                }
            }
            if let Some(active) = file.as_mut() {
                let _ = active.flush();
            }
        }

        if should_exit {
            drop(file.take());
            let mut state = inner.queue.lock().unwrap_or_else(PoisonError::into_inner);
            state.finished = true;
            inner.done.notify_all();
            break;
        }
    }
}

fn sanitize_marker_field(value: &str, max_chars: usize) -> String {
    let cleaned = redact_text(value, &[]);
    cleaned
        .chars()
        .map(|ch| {
            if ch.is_control() || ch.is_whitespace() {
                '_'
            } else {
                ch
            }
        })
        .take(max_chars)
        .collect()
}

// Writes a minimal crash marker without capturing any panic payload or taking FileLogger locks.
pub fn append_panic_marker(
    logs_dir: &Path,
    location: Option<(&str, u32)>,
    thread_name: Option<&str>,
) {
    let thread = sanitize_marker_field(thread_name.unwrap_or("unnamed"), 64);
    let at = match location {
        Some((file, line)) => format!("{}:{line}", sanitize_marker_field(file, 160)),
        None => "unknown".to_owned(),
    };
    let line = format!("{} [panic] thread={thread} at={at}\n", utc_now_iso());
    let _ = fs::create_dir_all(logs_dir);
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs_dir.join(LOG_FILE_NAME))
    {
        let _ = file.write_all(line.as_bytes());
        let _ = file.flush();
    }
}

static PANIC_HOOK_ONCE: Once = Once::new();

pub fn install_panic_hook(logs_dir: PathBuf) {
    PANIC_HOOK_ONCE.call_once(move || {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let location = info.location().map(|loc| (loc.file(), loc.line()));
            let current = std::thread::current();
            append_panic_marker(&logs_dir, location, current.name());
            previous(info);
        }));
    });
}

// Builds a plain-text redacted diagnostic report for bug reports and support.
pub fn build_support_report(service: &crate::Service) -> (String, String) {
    let generated_at = utc_now_iso();
    let (status, lan_secret, configured_routes, public_prefs) = {
        let controller = service.lock_controller();
        let config = controller.config();
        (
            controller.snapshot(),
            config.preferences.lan_secret.clone(),
            config.routes.clone(),
            crate::public_preferences(&config.preferences),
        )
    };
    let extra_secrets = [service.token.as_str(), lan_secret.as_str()];
    let mut out = String::with_capacity(4096);
    out.push_str("Open-Delay Support Report\n");
    out.push_str(&format!("Generated: {generated_at}\n"));
    out.push_str(&format!("Version: {}\n", env!("CARGO_PKG_VERSION")));
    out.push_str(&format!(
        "OS/Arch: {}/{}\n",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    out.push_str(&format!(
        "Desktop attached: {}\n",
        service.desktop.attached()
    ));
    out.push_str(&format!("LAN bound: {}\n", service.lan.bound));
    out.push_str(&format!(
        "Secrets persistent: {}\n",
        service.secrets.is_persistent()
    ));
    out.push_str(&format!(
        "Degraded: {}\n",
        service.degraded_reason().unwrap_or("none")
    ));
    out.push_str(&format!(
        "Ports: api={} rtmp={}\n",
        service.api_port, service.rtmp_port
    ));

    out.push_str("\n[Metrics]\n");
    match service.metrics.process() {
        Some(proc_usage) => {
            let cpu = proc_usage
                .cpu_percent
                .map_or_else(|| "n/a".to_owned(), |value| format!("{value:.2}%"));
            let window = proc_usage
                .cpu_window_ms
                .map_or_else(|| "n/a".to_owned(), |value| format!("{value}ms"));
            out.push_str(&format!(
                "Process: cpu={cpu} window={window} cores={} working_set_bytes={}\n",
                proc_usage.logical_cores, proc_usage.working_set_bytes
            ));
        }
        None => out.push_str("Process: unavailable\n"),
    }
    match service.history.usage() {
        Some(usage) => out.push_str(&format!(
            "History: used_bytes={} capacity_bytes={} write_queue_bytes={} write_queue_limit_bytes={}\n",
            usage.used_bytes,
            usage.capacity_bytes,
            usage.write_queue_bytes,
            usage.write_queue_limit_bytes
        )),
        None => out.push_str("History: unavailable\n"),
    }

    out.push_str("\n[Preferences]\n");
    out.push_str(&serde_json::to_string(&public_prefs).unwrap_or_else(|_| "{}".to_owned()));
    out.push('\n');

    out.push_str("\n[Routes]\n");
    for route in &configured_routes {
        let live = status.routes.iter().find(|item| item.id == route.id);
        let safe_url = redact_text(&route.upstream_url, &extra_secrets);
        out.push_str(&format!(
            "- id={} name={} platform={} enabled={} group={} local_app={} upstream={}",
            route.id,
            route.name,
            route.platform,
            route.enabled,
            route.include_in_group,
            route.local_app,
            safe_url
        ));
        if let Some(live) = live {
            let safe_error = live
                .error
                .as_deref()
                .map(|err| redact_text(err, &extra_secrets))
                .unwrap_or_else(|| "none".to_owned());
            let warning_codes: Vec<&str> = live
                .warnings
                .iter()
                .map(|warning| warning.code.as_str())
                .collect();
            out.push_str(&format!(
                " | connected={} state={} mode={} desired_ms={} effective_ms={} rx_bytes={} tx_bytes={} recovery={} degraded={} error={} warnings=[{}]",
                live.is_connected,
                live.state,
                live.effective_mode,
                live.desired_delay_ms,
                live.effective_delay_ms,
                live.bytes_received,
                live.bytes_sent,
                live.recovery,
                live.buffer.degraded,
                safe_error,
                warning_codes.join(",")
            ));
        }
        out.push('\n');
    }

    out.push_str("\n[Stream Summary]\n");
    let summary_snapshot = service.summary.snapshot();
    out.push_str(
        &serde_json::to_string(&summary_snapshot)
            .unwrap_or_else(|_| r#"{"active":null,"last":null}"#.to_owned()),
    );
    out.push('\n');

    out.push_str("\n[Diagnostics]\n");
    let diagnostics = service
        .diagnostics
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    for entry in &diagnostics {
        out.push_str(&format!(
            "{} [{}] {}\n",
            entry.at, entry.level, entry.message
        ));
    }

    let tail = service.logger.read_recent_tail(REPORT_LOG_TAIL_BYTES);
    if !tail.is_empty() {
        out.push_str("\n[Log File Tail]\n");
        for line in tail {
            out.push_str(&line);
            out.push('\n');
        }
    }

    // Final safety net guarantees dynamic secrets never leave in the report.
    let redacted = redact_text(&out, &extra_secrets);
    (generated_at, redacted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_timestamp_iso_formats_known_dates() {
        assert_eq!(utc_timestamp_iso(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        let leap = UNIX_EPOCH + Duration::from_secs(951_827_696);
        assert_eq!(utc_timestamp_iso(leap), "2000-02-29T12:34:56Z");
        let recent = UNIX_EPOCH + Duration::from_secs(1_798_633_175);
        assert_eq!(utc_timestamp_iso(recent), "2026-12-30T12:19:35Z");
    }

    #[test]
    fn redacts_urls_keys_secrets_and_preserves_readable_paths() {
        let token = "tok-9999-secret-value";
        let lan_secret = "0123456789abcdef0123456789abcdef";
        let sample = format!(
            "creds=rtmp://alice:hunter2@ingest.example.com:1935/app/live_123456789_AbCdEfGhIjKlMnOpQrStUv?bandwidthtest=true#frag, \
             yt=rtmps://a.rtmps.youtube.com:443/live2/x7k2-9mfp-3d1q-ab4c-8hz0; \
             kick=(sk_us-west-2_a1B2c3D4e5F6g7H8) \
             lan=rtmp://192.168.1.4:1935/twitch~{lan_secret} \
             bare_lan=twitch~{lan_secret} \
             safe=rtmp://example.com/ingest-prod-region-eu-west-1 \
             tok={token} \
             twitch_default=rtmps://ingest.global-contribute.live-video.net/app"
        );
        let redacted = redact_text(&sample, &[token, lan_secret]);
        for forbidden in [
            "alice",
            "hunter2",
            "live_123456789_AbCdEfGhIjKlMnOpQrStUv",
            "bandwidthtest",
            "#frag",
            "x7k2-9mfp-3d1q-ab4c-8hz0",
            "sk_us-west-2_a1B2c3D4e5F6g7H8",
            lan_secret,
            token,
        ] {
            assert!(
                !redacted.contains(forbidden),
                "leaked {forbidden} in: {redacted}"
            );
        }
        assert!(redacted.contains(
            "rtmp://[REDACTED]:[REDACTED]@ingest.example.com:1935/app/[REDACTED]?[REDACTED],"
        ));
        assert!(redacted.contains("rtmps://a.rtmps.youtube.com:443/live2/[REDACTED];"));
        assert!(redacted.contains("([REDACTED])"));
        assert!(redacted.contains("twitch~[REDACTED]"));
        assert!(redacted.contains("rtmp://example.com/ingest-prod-region-eu-west-1"));
        assert!(redacted.contains("rtmps://ingest.global-contribute.live-video.net/app"));
    }

    #[test]
    fn redacts_control_chars_and_url_with_extra_secret_in_credentials() {
        let secret = "my_secret_pw";
        let input = "line1\nline2\r\turl=rtmp://user:my_secret_pw@host.test/live/live_123456789_AbCdEfGhIjKlMnOp?k=v";
        let clean = sanitize_log_line(input, &[secret]);
        assert!(!clean.contains('\n'));
        assert!(!clean.contains('\r'));
        assert!(!clean.contains('\t'));
        assert!(!clean.contains(secret));
        assert!(!clean.contains("user:"));
        assert!(!clean.contains("live_123456789_AbCdEfGhIjKlMnOp"));
        assert!(clean.contains("?[REDACTED]"));
    }

    #[test]
    fn rotates_strictly_up_to_three_files_without_dot_four() {
        let dir = tempfile::tempdir().unwrap();
        let logger = FileLogger::open_with_limits(dir.path().to_path_buf(), 220, 3);
        for index in 0..40 {
            logger.enqueue(
                "2026-12-30T12:00:00Z",
                "info",
                &format!("message-{index:02}-abcdefghijklmnopqrstuvwxyz0123456789"),
            );
        }
        logger.flush_and_close(Duration::from_secs(5));
        assert!(dir.path().join("open-delay.log").exists());
        assert!(dir.path().join("open-delay.log.1").exists());
        assert!(dir.path().join("open-delay.log.2").exists());
        assert!(dir.path().join("open-delay.log.3").exists());
        assert!(!dir.path().join("open-delay.log.4").exists());
        let tail = logger.read_recent_tail(4096);
        assert!(tail.iter().any(|line| line.contains("message-39")));
    }

    #[test]
    fn reserves_queue_quota_for_warnings_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let inner = Arc::new(WriterInner {
            queue: Mutex::new(QueueState::default()),
            notify: Condvar::new(),
            done: Condvar::new(),
        });
        let logger = FileLogger {
            logs_dir: Some(dir.path().to_path_buf()),
            secrets: Mutex::new(Vec::new()),
            inner: inner.clone(),
            worker: Mutex::new(None),
        };
        let low_limit = MAX_QUEUE_ENTRIES - RESERVED_HIGH_PRIORITY_ENTRIES;
        for index in 0..(MAX_QUEUE_ENTRIES + 20) {
            logger.enqueue("2026-12-30T12:00:00Z", "info", &format!("info-{index}"));
        }
        {
            let state = inner.queue.lock().unwrap();
            assert_eq!(state.entries.len(), low_limit);
            assert_eq!(
                state.dropped_low,
                (MAX_QUEUE_ENTRIES + 20 - low_limit) as u64
            );
        }
        for index in 0..RESERVED_HIGH_PRIORITY_ENTRIES {
            let level = if index % 2 == 0 { "warning" } else { "error" };
            logger.enqueue("2026-12-30T12:00:00Z", level, &format!("high-{index}"));
        }
        {
            let state = inner.queue.lock().unwrap();
            assert_eq!(state.entries.len(), MAX_QUEUE_ENTRIES);
            assert_eq!(state.dropped_high, 0);
        }
        logger.enqueue("2026-12-30T12:00:00Z", "error", "overflow");
        {
            let state = inner.queue.lock().unwrap();
            assert_eq!(state.dropped_high, 1);
        }
    }

    #[test]
    fn panic_marker_writes_location_without_payload() {
        let dir = tempfile::tempdir().unwrap();
        append_panic_marker(
            dir.path(),
            Some(("crates/service/src/engine.rs", 42)),
            Some("worker\nmain"),
        );
        let content = fs::read_to_string(dir.path().join(LOG_FILE_NAME)).unwrap();
        assert!(content.contains("[panic]"));
        assert!(content.contains("thread=worker_main"));
        assert!(content.contains("at=crates/service/src/engine.rs:42"));
        assert_eq!(content.lines().count(), 1);
    }
}
