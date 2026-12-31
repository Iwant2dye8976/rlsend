use crate::identity::{
    DeviceIdentity, client_config, hex_encode, peer_fingerprint, server_config,
};
use crate::path_safe::{atomic_replace, ensure_no_symlink_under, sanitize_rel_path};
use crate::trust::TrustStore;
use anyhow::{Context, Result, bail};
use ring::rand::{SecureRandom, SystemRandom};
use rlsend_proto::{
    ChunkFrame, ConflictPolicy, DEFAULT_CHUNK_SIZE, Done, FileMeta, FileResume, Frame, Hello,
    Offer, OfferReply, PROTO_VERSION, ProgressSync, Role, compress_ranges, range_contains,
    read_frame, write_frame,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::fs::{self, OpenOptions};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Semaphore, mpsc, oneshot, watch};
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::{TlsAcceptor, TlsConnector};

const MAX_CHUNK_SIZE: u32 = 8 * 1024 * 1024;
const PART_SUFFIX: &str = ".rlsend.part";
const STATE_SUFFIX: &str = ".rlsend.state";

const INCOMPRESSIBLE_EXTS: &[&str] = &[
    "zip", "7z", "gz", "tgz", "txz", "tzst", "zst", "xz", "bz2", "rar", "br", "lz4", "exe",
    "msi", "dmg", "apk", "ipa", "iso", "deb", "rpm", "cab", "whl", "jar", "nupkg", "docx",
    "xlsx", "pptx", "jpg", "jpeg", "png", "webp", "gif", "avif", "heic", "mp4", "mkv", "mov",
    "webm", "avi", "mp3", "aac", "ogg", "opus", "flac", "m4a", "pdf", "woff2",
];

const STATE_FLUSH_CHUNKS: u32 = 16;
const STATE_FLUSH_INTERVAL: Duration = Duration::from_millis(500);
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(100);
const PROGRESS_SYNC_INTERVAL: Duration = Duration::from_millis(250);
const SPEED_WINDOW: Duration = Duration::from_secs(3);
const FRAME_READ_TIMEOUT: Duration = Duration::from_secs(60);
const SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(600);
const CONTROL_POLL_INTERVAL: Duration = Duration::from_secs(30);
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_CONCURRENT_CONNS: usize = 64;
const COMPRESS_RETRY_INTERVAL: u32 = 16;
const TINY_BATCH_THRESHOLD: u32 = 64 * 1024;
const TINY_BATCH_MAX: usize = 64;
const BUNDLE_FILE_MAX: u64 = 256 * 1024;
const BUNDLE_MIN_FILES: usize = 16;
const BUNDLE_TARGET_BYTES: usize = 2 * 1024 * 1024;
const BUNDLE_MAX_FILES_PER_FRAME: usize = 512;
const BUNDLE_TRACKER_ID: u32 = 0;

#[derive(Debug, Clone)]
pub struct FileProgress {
    pub rel_path: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub completed: bool,
}

#[derive(Debug, Clone)]
pub struct IncomingDecision {
    pub accept: bool,
    pub trust: bool,
}

#[derive(Debug, Clone)]
pub enum TransferDirection {
    Send,
    Receive,
}

#[derive(Debug, Clone)]
pub enum EngineEvent {
    Progress {
        direction: TransferDirection,
        peer_name: String,
        done_bytes: u64,
        total_bytes: u64,
        done_files: usize,
        total_files: usize,
        bytes_per_sec: u64,
        eta_secs: Option<u64>,
        paused: bool,
        files: Vec<FileProgress>,
    },
    TextReceived {
        peer_name: String,
        peer_fp: String,
        text: String,
    },
    Completed {
        direction: TransferDirection,
        peer_name: String,
        files: usize,
        bytes: u64,
        final_paths: Vec<PathBuf>,
    },
    Error {
        message: String,
    },
}

struct ProgressTracker {
    direction: TransferDirection,
    peer_name: String,
    started: Instant,
    paused_at: Option<Instant>,
    paused_total: Duration,
    remote_paused: bool,
    pause_rx: Option<watch::Receiver<bool>>,
    last_emit: Instant,
    samples: VecDeque<(Instant, u64)>,
    remote_sync: Option<ProgressSync>,
    order: Vec<u32>,
    files: HashMap<u32, FileProgress>,
    done_bytes: u64,
    total_bytes: u64,
    done_files: usize,
    cancelled: HashSet<u32>,
}

impl ProgressTracker {
    fn new(
        direction: TransferDirection,
        peer_name: String,
        entries: Vec<(u32, String, u64, bool)>,
        pause_rx: Option<watch::Receiver<bool>>,
    ) -> Self {
        let mut order = Vec::with_capacity(entries.len());
        let mut files = HashMap::with_capacity(entries.len());
        let mut total_bytes = 0u64;
        let mut done_bytes = 0u64;
        let mut done_files = 0usize;
        for (id, rel_path, size, completed) in entries {
            total_bytes = total_bytes.saturating_add(size);
            let done = if completed { size } else { 0 };
            done_bytes = done_bytes.saturating_add(done);
            if completed {
                done_files += 1;
            }
            order.push(id);
            files.insert(
                id,
                FileProgress {
                    rel_path,
                    done_bytes: done,
                    total_bytes: size,
                    completed,
                },
            );
        }
        let now = Instant::now();
        let mut samples = VecDeque::new();
        samples.push_back((now, done_bytes));
        Self {
            direction,
            peer_name,
            started: now,
            paused_at: None,
            paused_total: Duration::ZERO,
            remote_paused: false,
            pause_rx,
            last_emit: now - PROGRESS_EMIT_INTERVAL,
            samples,
            remote_sync: None,
            order,
            files,
            done_bytes,
            total_bytes,
            done_files,
            cancelled: HashSet::new(),
        }
    }

    fn sync_pause(&mut self, now: Instant) {
        let Some(rx) = &self.pause_rx else { return };
        let paused = *rx.borrow();
        if paused && self.paused_at.is_none() {
            self.paused_at = Some(now);
        } else if !paused
            && let Some(p) = self.paused_at.take()
        {
            self.paused_total += now.duration_since(p);
            // Reset speed window on resume so post-pause speed reflects current throughput.
            self.samples.clear();
            self.samples.push_back((now, self.done_bytes));
        }
    }

    fn active_elapsed(&mut self, now: Instant) -> Duration {
        self.sync_pause(now);
        let current_pause = self
            .paused_at
            .map_or(Duration::ZERO, |p| now.duration_since(p));
        now.duration_since(self.started)
            .saturating_sub(self.paused_total + current_pause)
    }

    fn rolling_speed(&mut self, now: Instant) -> u64 {
        let active_elapsed = self.active_elapsed(now);
        if self.paused_at.is_some() {
            return 0;
        }
        if self
            .samples
            .back()
            .is_none_or(|&(t, _)| now.duration_since(t) >= Duration::from_millis(50))
        {
            self.samples.push_back((now, self.done_bytes));
        }
        while self.samples.len() > 2
            && let Some(&(t, _)) = self.samples.front()
            && now.duration_since(t) > SPEED_WINDOW
        {
            self.samples.pop_front();
        }
        if let (Some(&(t0, b0)), Some(&(t1, b1))) = (self.samples.front(), self.samples.back()) {
            let dt = t1.duration_since(t0).as_secs_f64();
            if dt >= 0.05 && b1 >= b0 {
                return ((b1 - b0) as f64 / dt) as u64;
            }
        }
        let secs = active_elapsed.as_secs_f64().max(0.001);
        (self.done_bytes as f64 / secs) as u64
    }

    fn apply_remote_progress(&mut self, sync: ProgressSync) -> bool {
        let pause_changed = self.remote_paused != sync.paused;
        self.remote_paused = sync.paused;
        self.remote_sync = Some(sync);
        pause_changed
    }

    fn set_remote_paused(&mut self, paused: bool) -> bool {
        if self.remote_paused == paused {
            return false;
        }
        self.remote_paused = paused;
        true
    }

    fn snapshot_sync(&mut self) -> ProgressSync {
        let now = Instant::now();
        self.sync_pause(now);
        let paused = self.paused_at.is_some() || self.remote_paused;
        let bytes_per_sec = if paused { 0 } else { self.rolling_speed(now) };
        let remaining = self.total_bytes.saturating_sub(self.done_bytes);
        let eta_secs = if paused {
            None
        } else if remaining == 0 {
            Some(0)
        } else if bytes_per_sec > 0 {
            Some(remaining.div_ceil(bytes_per_sec))
        } else {
            None
        };
        ProgressSync {
            done_bytes: self.done_bytes.min(self.total_bytes),
            bytes_per_sec,
            eta_secs,
            paused,
        }
    }

    fn record_chunk(&mut self, file_id: u32, delta_bytes: u64, completed_file: bool) -> bool {
        if self.cancelled.contains(&file_id) {
            return false;
        }
        if let Some(fp) = self.files.get_mut(&file_id) {
            fp.done_bytes = fp.done_bytes.saturating_add(delta_bytes).min(fp.total_bytes);
            if (completed_file || fp.done_bytes >= fp.total_bytes) && !fp.completed {
                fp.completed = true;
                fp.done_bytes = fp.total_bytes;
                self.done_files += 1;
            }
        }
        self.done_bytes = self.done_bytes.saturating_add(delta_bytes).min(self.total_bytes);
        // Only bypass PROGRESS_EMIT_INTERVAL when the entire transfer finishes; per-file forced
        // emits cause an O(N^2) event/clone storm when sending 1000+ small files.
        let total_files = self.order.len().saturating_sub(self.cancelled.len());
        total_files > 0 && self.done_files >= total_files
    }

    fn record_cancelled(&mut self, file_id: u32) -> bool {
        if !self.cancelled.insert(file_id) {
            return false;
        }
        if let Some(fp) = self.files.get_mut(&file_id)
            && !fp.completed
        {
            self.done_bytes = self.done_bytes.saturating_sub(fp.done_bytes);
            self.total_bytes = self.total_bytes.saturating_sub(fp.total_bytes);
            return true;
        }
        false
    }

    fn maybe_emit(&mut self, tx: &mpsc::UnboundedSender<EngineEvent>, force: bool) {
        let now = Instant::now();
        if !force && now.duration_since(self.last_emit) < PROGRESS_EMIT_INTERVAL {
            return;
        }
        self.last_emit = now;
        let paused = self.paused_at.is_some() || self.remote_paused;
        let (done_bytes, bytes_per_sec, eta_secs) = if let Some(ref remote) = self.remote_sync {
            (
                remote.done_bytes.min(self.total_bytes),
                if paused { 0 } else { remote.bytes_per_sec },
                if paused { None } else { remote.eta_secs },
            )
        } else {
            let bps = if paused { 0 } else { self.rolling_speed(now) };
            let remaining = self.total_bytes.saturating_sub(self.done_bytes);
            let eta = if paused {
                None
            } else if remaining == 0 {
                Some(0)
            } else if bps > 0 {
                Some(remaining.div_ceil(bps))
            } else {
                None
            };
            (self.done_bytes, bps, eta)
        };
        let files: Vec<FileProgress> = self
            .order
            .iter()
            .filter_map(|id| self.files.get(id).cloned())
            .collect();
        let _ = tx.send(EngineEvent::Progress {
            direction: self.direction.clone(),
            peer_name: self.peer_name.clone(),
            done_bytes,
            total_bytes: self.total_bytes,
            done_files: self.done_files,
            total_files: self.order.len().saturating_sub(self.cancelled.len()),
            bytes_per_sec,
            eta_secs,
            paused,
            files,
        });
    }
}

/// Callback interface used by UIs (Flutter) to approve incoming offers without blocking Rust.
pub type ApprovalFn = Arc<
    dyn Fn(String, String, Vec<String>, u64, Option<String>) -> oneshot::Receiver<IncomingDecision>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct TransferControl {
    pause_tx: watch::Sender<bool>,
    cancel_tx: watch::Sender<bool>,
    last_local_pause: Arc<std::sync::Mutex<Option<Instant>>>,
    cancelled_files: Arc<std::sync::Mutex<HashSet<u32>>>,
    cancelled_prefixes: Arc<std::sync::Mutex<Vec<String>>>,
    excluded_paths: Arc<std::sync::Mutex<HashSet<String>>>,
    strip_exif: Arc<std::sync::atomic::AtomicBool>,
}

impl Default for TransferControl {
    fn default() -> Self {
        let (pause_tx, _) = watch::channel(false);
        let (cancel_tx, _) = watch::channel(false);
        Self {
            pause_tx,
            cancel_tx,
            last_local_pause: Arc::new(std::sync::Mutex::new(None)),
            cancelled_files: Arc::new(std::sync::Mutex::new(HashSet::new())),
            cancelled_prefixes: Arc::new(std::sync::Mutex::new(Vec::new())),
            excluded_paths: Arc::new(std::sync::Mutex::new(HashSet::new())),
            strip_exif: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

impl TransferControl {
    pub fn set_paused(&self, paused: bool) {
        *self.last_local_pause.lock().unwrap() = Some(Instant::now());
        self.pause_tx.send_replace(paused);
    }

    /// Applies a pause/resume request from the remote peer, ignoring stale frames
    /// that arrive within 500ms of a local toggle.
    fn set_remote_paused(&self, paused: bool) -> bool {
        if *self.pause_tx.borrow() == paused {
            return false;
        }
        if let Some(at) = *self.last_local_pause.lock().unwrap()
            && at.elapsed() < Duration::from_millis(500)
        {
            return false;
        }
        self.pause_tx.send_replace(paused);
        true
    }

    pub fn cancel(&self) {
        self.cancel_tx.send_replace(true);
    }

    pub fn cancel_file_id(&self, file_id: u32) {
        self.cancelled_files.lock().unwrap().insert(file_id);
    }

    /// Excludes specific file paths when scanning folders so partial selections
    /// keep their nested subfolder structure intact.
    pub fn exclude_paths(&self, paths: impl IntoIterator<Item = PathBuf>) {
        let mut set = self.excluded_paths.lock().unwrap();
        for p in paths {
            set.insert(normalize_fs_key(&p));
        }
    }

    fn excluded_snapshot(&self) -> HashSet<String> {
        self.excluded_paths.lock().unwrap().clone()
    }

    /// Enables stripping EXIF/metadata from supported image and video files before sending.
    pub fn set_strip_exif(&self, enabled: bool) {
        self.strip_exif
            .store(enabled, std::sync::atomic::Ordering::Release);
    }

    pub fn should_strip_exif(&self) -> bool {
        self.strip_exif.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Cancel a standalone file or an entire folder prefix (relative path using `/` or `\`).
    pub fn cancel_rel_prefix(&self, prefix: &str) {
        let norm = prefix.replace('\\', "/").trim_matches('/').to_string();
        if norm.is_empty() {
            return;
        }
        let mut prefixes = self.cancelled_prefixes.lock().unwrap();
        if !prefixes.contains(&norm) {
            prefixes.push(norm);
        }
    }

    pub fn is_file_cancelled(&self, file_id: u32, rel_path: &str) -> bool {
        if self.cancelled_files.lock().unwrap().contains(&file_id) {
            return true;
        }
        let norm = rel_path.replace('\\', "/");
        let prefixes = self.cancelled_prefixes.lock().unwrap();
        prefixes.iter().any(|p| {
            norm == *p
                || norm
                    .strip_prefix(p.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    }

    pub fn is_cancelled(&self) -> bool {
        *self.cancel_tx.borrow()
    }

    pub fn same_session(&self, other: &Self) -> bool {
        self.cancel_tx.same_channel(&other.cancel_tx)
    }

    async fn wait_cancelled(&self) {
        let mut cancel_rx = self.cancel_tx.subscribe();
        while !*cancel_rx.borrow() {
            if cancel_rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    async fn wait_gate(&self) -> Result<()> {
        let mut pause_rx = self.pause_tx.subscribe();
        let mut cancel_rx = self.cancel_tx.subscribe();
        loop {
            if *cancel_rx.borrow() {
                bail!("transfer cancelled");
            }
            if !*pause_rx.borrow() {
                return Ok(());
            }
            tokio::select! {
                _ = pause_rx.changed() => {}
                _ = cancel_rx.changed() => {}
            }
        }
    }
}

/// Simple shared pacer enforcing an average byte/sec cap across parallel streams.
struct RateLimiter {
    bytes_per_sec: u64,
    next_slot: Mutex<Instant>,
}

impl RateLimiter {
    fn new(bytes_per_sec: u64) -> Self {
        Self {
            bytes_per_sec: bytes_per_sec.max(1024),
            next_slot: Mutex::new(Instant::now()),
        }
    }

    async fn acquire(&self, bytes: u64) {
        let dur = Duration::from_secs_f64(bytes as f64 / self.bytes_per_sec as f64);
        let wait = {
            let mut next = self.next_slot.lock().await;
            let now = Instant::now();
            let scheduled = (*next).max(now);
            *next = scheduled + dur;
            scheduled.saturating_duration_since(now)
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

#[derive(Clone)]
pub struct SendOptions {
    pub addr: String,
    pub device_name: String,
    pub paths: Vec<PathBuf>,
    pub streams: usize,
    pub compress: bool,
    pub chunk_size: u32,
    pub conflict: ConflictPolicy,
    pub pinned_fp: Option<[u8; 32]>,
    pub max_bytes_per_sec: Option<u64>,
    pub control: Option<TransferControl>,
    pub events: Option<mpsc::UnboundedSender<EngineEvent>>,
}

#[derive(Debug, Clone, Default)]
pub struct SendStats {
    pub files: usize,
    pub bytes_raw: u64,
    pub bytes_sent: u64,
    pub skipped_chunks: usize,
    pub elapsed: Duration,
}

pub type ReceiveControlFn = Arc<dyn Fn(Option<TransferControl>) + Send + Sync>;

#[derive(Clone)]
pub struct ReceiveOptions {
    pub bind: String,
    pub device_name: String,
    pub out_dir: PathBuf,
    pub live_out_dir: Option<Arc<std::sync::RwLock<PathBuf>>>,
    pub conflict: ConflictPolicy,
    pub accept_all: bool,
    pub trust_store: Option<TrustStore>,
    pub approve: Option<ApprovalFn>,
    pub events: Option<mpsc::UnboundedSender<EngineEvent>>,
    pub on_control: Option<ReceiveControlFn>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ResumeState {
    size: u64,
    chunk_size: u32,
    completed_ranges: Vec<(u32, u32)>,
}

struct FileRecvState {
    final_path: PathBuf,
    part_path: PathBuf,
    state_path: PathBuf,
    size: u64,
    mtime_secs: i64,
    total_chunks: u32,
    overwrite: bool,
    state_written: bool,
    file: Option<Arc<std::fs::File>>,
    completed: HashSet<u32>,
    in_flight: HashSet<u32>,
    dirty_chunks: u32,
    last_persist: Instant,
    finalized: bool,
    cancelled: bool,
}

struct ActiveSession {
    peer_fp: [u8; 32],
    token: String,
    chunk_size: u32,
    out_dir: PathBuf,
    policy: ConflictPolicy,
    bundle_files_expected: u64,
    bundle_files_done: std::sync::atomic::AtomicU64,
    first_bundle_path: std::sync::Mutex<Option<PathBuf>>,
    bundle_dirs: std::sync::Mutex<(HashSet<PathBuf>, HashSet<PathBuf>)>,
    files: HashMap<u32, Arc<Mutex<FileRecvState>>>,
    progress: Option<Arc<Mutex<ProgressTracker>>>,
    events: Option<mpsc::UnboundedSender<EngineEvent>>,
    control: Option<TransferControl>,
    last_activity: std::sync::Mutex<Instant>,
}

impl ActiveSession {
    fn touch(&self) {
        *self.last_activity.lock().unwrap() = Instant::now();
    }

    fn idle_elapsed(&self) -> Duration {
        self.last_activity.lock().unwrap().elapsed()
    }
}

type SessionMap = Arc<Mutex<HashMap<String, Arc<ActiveSession>>>>;
type ActiveParts = Arc<std::sync::Mutex<HashSet<PathBuf>>>;

struct PartReservationGuard {
    active_parts: ActiveParts,
    paths: Vec<PathBuf>,
}

impl Drop for PartReservationGuard {
    fn drop(&mut self) {
        let mut set = self.active_parts.lock().unwrap();
        for p in self.paths.drain(..) {
            set.remove(&p);
        }
    }
}

async fn read_frame_with_timeout<R: tokio::io::AsyncRead + Unpin>(
    r: &mut R,
    timeout: Duration,
) -> std::io::Result<Frame> {
    match tokio::time::timeout(timeout, read_frame(r)).await {
        Ok(res) => res,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "timed out waiting for frame",
        )),
    }
}

async fn read_frame_timed<R: tokio::io::AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Frame> {
    read_frame_with_timeout(r, FRAME_READ_TIMEOUT).await
}

/// Wait for the sender's final control frame while keeping the session alive as long as
/// any worker stream is still making progress, and optionally streaming receiver progress back.
async fn wait_control_done<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: &mut S,
    session: &ActiveSession,
    send_progress: bool,
) -> std::io::Result<Frame> {
    let mut sync_tick = tokio::time::interval(PROGRESS_SYNC_INTERVAL);
    sync_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Consume the immediate first tick so we don't send an empty 0-byte frame right away.
    sync_tick.tick().await;
    let mut pause_rx = session.control.as_ref().map(|c| c.pause_tx.subscribe());
    let cancel_err = || std::io::Error::new(std::io::ErrorKind::Interrupted, "transfer cancelled");
    loop {
        let cancel_fut = async {
            match &session.control {
                Some(ctrl) => ctrl.wait_cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };
        let pause_changed_fut = async {
            match &mut pause_rx {
                Some(rx) => {
                    if rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
                None => std::future::pending::<()>().await,
            }
        };
        if send_progress && session.progress.is_some() {
            tokio::select! {
                _ = cancel_fut => return Err(cancel_err()),
                _ = pause_changed_fut => {
                    if let Some(ref tracker) = session.progress {
                        let sync = tracker.lock().await.snapshot_sync();
                        let _ = write_frame(stream, &Frame::Progress(sync)).await;
                    }
                }
                res = read_frame(stream) => {
                    match res {
                        Ok(Frame::Progress(sync)) => {
                            session.touch();
                            let changed = if let (Some(tx), Some(tracker)) =
                                (&session.events, &session.progress)
                            {
                                let mut t = tracker.lock().await;
                                let c = t.set_remote_paused(sync.paused);
                                if c {
                                    t.maybe_emit(tx, true);
                                }
                                c
                            } else {
                                true
                            };
                            if changed && let Some(ctrl) = &session.control {
                                ctrl.set_remote_paused(sync.paused);
                            }
                            continue;
                        }
                        other => return other,
                    }
                }
                _ = sync_tick.tick() => {
                    if session.idle_elapsed() >= SESSION_IDLE_TIMEOUT {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "timed out waiting for transfer activity",
                        ));
                    }
                    if let Some(ref tracker) = session.progress {
                        let sync = tracker.lock().await.snapshot_sync();
                        let _ = write_frame(stream, &Frame::Progress(sync)).await;
                    }
                }
            }
        } else {
            tokio::select! {
                _ = cancel_fut => return Err(cancel_err()),
                _ = pause_changed_fut => {
                    let paused = pause_rx.as_ref().is_some_and(|r| *r.borrow());
                    let _ = write_frame(stream, &Frame::Progress(ProgressSync {
                        done_bytes: 0,
                        bytes_per_sec: 0,
                        eta_secs: None,
                        paused,
                    })).await;
                }
                res = tokio::time::timeout(CONTROL_POLL_INTERVAL, read_frame(stream)) => {
                    match res {
                        Ok(Ok(Frame::Progress(sync))) => {
                            session.touch();
                            let changed = if let (Some(tx), Some(tracker)) =
                                (&session.events, &session.progress)
                            {
                                let mut t = tracker.lock().await;
                                let c = t.set_remote_paused(sync.paused);
                                if c {
                                    t.maybe_emit(tx, true);
                                }
                                c
                            } else {
                                true
                            };
                            if changed && let Some(ctrl) = &session.control {
                                ctrl.set_remote_paused(sync.paused);
                            }
                            continue;
                        }
                        Ok(r) => return r,
                        Err(_) if session.idle_elapsed() < SESSION_IDLE_TIMEOUT => continue,
                        Err(_) => {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::TimedOut,
                                "timed out waiting for transfer activity",
                            ));
                        }
                    }
                }
            }
        }
    }
}

/// Awaits worker tasks, aborting all of them immediately if `control.cancel()` fires so
/// underlying TLS/TCP streams and file handles are closed right away.
async fn await_workers_with_cancel(
    handles: Vec<tokio::task::JoinHandle<Result<u64>>>,
    control: Option<&TransferControl>,
    label: &str,
) -> Result<u64> {
    let mut abort_handles: Vec<tokio::task::AbortHandle> =
        handles.iter().map(|h| h.abort_handle()).collect();
    let collect = async {
        let mut total = 0u64;
        for h in handles {
            total += h.await.with_context(|| format!("{label} panicked"))??;
        }
        Ok::<u64, anyhow::Error>(total)
    };
    let res = match control {
        Some(ctrl) => {
            tokio::select! {
                _ = ctrl.wait_cancelled() => {
                    for ah in abort_handles.drain(..) {
                        ah.abort();
                    }
                    bail!("transfer cancelled");
                }
                r = collect => r,
            }
        }
        None => collect.await,
    };
    if res.is_err() {
        for ah in abort_handles {
            ah.abort();
        }
    }
    res
}

async fn atomic_replace_async(tmp: PathBuf, dest: PathBuf) -> Result<()> {
    tokio::task::spawn_blocking(move || atomic_replace(&tmp, &dest))
        .await
        .context("atomic replace task failed")?
}

fn check_no_symlink_exists(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            bail!("symlink rejected in destination path: {}", path.display());
        }
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn pick_non_colliding_path(
    dest: &Path,
    seen_final_paths: &HashSet<PathBuf>,
    active_parts: &HashSet<PathBuf>,
) -> PathBuf {
    let available = |cand: &Path| {
        !cand.exists()
            && !seen_final_paths.contains(cand)
            && !active_parts.contains(&suffix_path(cand, PART_SUFFIX))
    };
    if available(dest) {
        return dest.to_path_buf();
    }
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let stem = dest
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = dest
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for n in 1u64.. {
        let candidate = parent.join(format!("{stem} ({n}){ext}"));
        if available(&candidate) {
            return candidate;
        }
    }
    unreachable!("u64 exhausted")
}

pub fn is_incompressible(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| INCOMPRESSIBLE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn total_chunks(size: u64, chunk_size: u32) -> u32 {
    if size == 0 {
        0
    } else {
        size.div_ceil(chunk_size as u64) as u32
    }
}

fn chunk_expected_len(size: u64, chunk_size: u32, idx: u32) -> Option<u32> {
    let cs = chunk_size as u64;
    let offset = (idx as u64).checked_mul(cs)?;
    if offset >= size {
        return None;
    }
    Some((size - offset).min(cs) as u32)
}

fn random_token_hex() -> Result<String> {
    let mut buf = [0u8; 32];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| anyhow::anyhow!("CSPRNG failed"))?;
    Ok(hex_encode(&buf))
}

fn suffix_path(base: &Path, suffix: &str) -> PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn mtime_from_meta(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Iteratively collect files from explicit file or directory paths, preserving relative names.
fn normalize_fs_key(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

/// Symlinks are skipped to avoid escaping the selected root.
pub fn collect_files(inputs: &[PathBuf]) -> Result<Vec<(FileMeta, PathBuf)>> {
    collect_files_filtered(inputs, &HashSet::new())
}

/// Collects files under `inputs`, skipping any file whose normalized path is in `excluded`
/// while preserving full nested relative paths for included files inside folders.
pub fn collect_files_filtered(
    inputs: &[PathBuf],
    excluded: &HashSet<String>,
) -> Result<Vec<(FileMeta, PathBuf)>> {
    let mut out = Vec::new();
    let mut next_id = 1u32;

    for input in inputs {
        let meta = std::fs::symlink_metadata(input)
            .with_context(|| format!("stat {}", input.display()))?;
        if meta.file_type().is_symlink() {
            eprintln!("skipping symlink: {}", input.display());
            continue;
        }
        if meta.is_file() {
            if excluded.contains(&normalize_fs_key(input)) {
                continue;
            }
            let name = input
                .file_name()
                .with_context(|| format!("missing filename for {}", input.display()))?
                .to_string_lossy()
                .into_owned();
            sanitize_rel_path(&name)?;
            out.push((
                FileMeta {
                    id: next_id,
                    rel_path: name,
                    size: meta.len(),
                    mtime_secs: mtime_from_meta(&meta),
                },
                input.clone(),
            ));
            next_id = next_id.checked_add(1).context("too many files")?;
            continue;
        }
        if meta.is_dir() {
            let root_name = input
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "folder".into());
            let mut stack = vec![(input.clone(), root_name)];
            while let Some((dir, rel_dir)) = stack.pop() {
                for entry in std::fs::read_dir(&dir)
                    .with_context(|| format!("read_dir {}", dir.display()))?
                {
                    let entry = entry?;
                    let p = entry.path();
                    let em = std::fs::symlink_metadata(&p)?;
                    if em.file_type().is_symlink() {
                        eprintln!("skipping symlink: {}", p.display());
                        continue;
                    }
                    let fname = entry.file_name().to_string_lossy().into_owned();
                    let rel = format!("{rel_dir}/{fname}");
                    if em.is_dir() {
                        stack.push((p, rel));
                    } else if em.is_file() {
                        if excluded.contains(&normalize_fs_key(&p)) {
                            continue;
                        }
                        sanitize_rel_path(&rel)?;
                        out.push((
                            FileMeta {
                                id: next_id,
                                rel_path: rel,
                                size: em.len(),
                                mtime_secs: mtime_from_meta(&em),
                            },
                            p,
                        ));
                        next_id = next_id.checked_add(1).context("too many files")?;
                    }
                }
            }
        }
    }
    Ok(out)
}

async fn connect_tls(
    addr: &str,
    id: &DeviceIdentity,
    pinned_fp: Option<[u8; 32]>,
) -> Result<(tokio_rustls::client::TlsStream<TcpStream>, [u8; 32])> {
    let tcp = TcpStream::connect(addr)
        .await
        .with_context(|| format!("connect {addr}"))?;
    let _ = tcp.set_nodelay(true);
    let cfg = client_config(id, pinned_fp)?;
    let connector = TlsConnector::from(cfg);
    let sni = ServerName::try_from("rlsend.local".to_string())?;
    let tls = connector.connect(sni, tcp).await.context("TLS handshake")?;
    let fp = peer_fingerprint(tls.get_ref().1).context("server missing certificate")?;
    Ok((tls, fp))
}

pub async fn send_text(
    id: &DeviceIdentity,
    addr: &str,
    device_name: &str,
    text: &str,
    pinned_fp: Option<[u8; 32]>,
) -> Result<()> {
    let (mut stream, fp) = connect_tls(addr, id, pinned_fp).await?;
    eprintln!("connected to {} (sha256:{})", addr, hex_encode(&fp));
    write_frame(
        &mut stream,
        &Frame::Hello(Hello {
            version: PROTO_VERSION,
            device_name: device_name.to_string(),
            role: Role::Control,
            session_token: None,
        }),
    )
    .await?;
    write_frame(&mut stream, &Frame::Text(text.to_string())).await?;
    match read_frame(&mut stream).await? {
        Frame::Done(d) if d.ok => Ok(()),
        Frame::Done(d) => bail!("remote rejected text: {}", d.message.unwrap_or_default()),
        Frame::Error(e) => bail!("remote error: {e}"),
        other => bail!("unexpected reply: {other:?}"),
    }
}

pub async fn send_files(id: &DeviceIdentity, opts: SendOptions) -> Result<SendStats> {
    let started = std::time::Instant::now();
    let chunk_size = opts.chunk_size.clamp(1024, MAX_CHUNK_SIZE);
    let paths_for_scan = opts.paths.clone();
    let excluded = opts
        .control
        .as_ref()
        .map(|c| c.excluded_snapshot())
        .unwrap_or_default();
    let strip_exif = opts
        .control
        .as_ref()
        .is_some_and(|c| c.should_strip_exif());
    let mut items =
        tokio::task::spawn_blocking(move || collect_files_filtered(&paths_for_scan, &excluded))
            .await
            .context("collect_files task failed")??;
    if items.is_empty() {
        bail!("no files found to send");
    }

    struct StripTempGuard(Option<PathBuf>);
    impl Drop for StripTempGuard {
        fn drop(&mut self) {
            if let Some(dir) = self.0.take() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }
    let _strip_guard = if strip_exif {
        let nonce = random_token_hex().unwrap_or_else(|_| std::process::id().to_string());
        let tmp_dir = std::env::temp_dir().join(format!("rlsend_exif_{nonce}"));
        let td = tmp_dir.clone();
        let rewritten = tokio::task::spawn_blocking(move || -> Result<Vec<(FileMeta, PathBuf)>> {
            for (meta, path) in &mut items {
                if !crate::metadata::is_supported_media(path) {
                    continue;
                }
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("bin");
                let dst = td.join(format!("{}.{}", meta.id, ext));
                if crate::metadata::strip_metadata_if_supported(path, &dst)? {
                    if let Ok(m) = std::fs::metadata(&dst) {
                        meta.size = m.len();
                    }
                    *path = dst;
                }
            }
            Ok(items)
        })
        .await
        .context("strip metadata task failed")??;
        items = rewritten;
        StripTempGuard(Some(tmp_dir))
    } else {
        StripTempGuard(None)
    };

    let (mut ctrl, peer_fp) = connect_tls(&opts.addr, id, opts.pinned_fp).await?;
    eprintln!("connected to {} (sha256:{})", opts.addr, hex_encode(&peer_fp));

    write_frame(
        &mut ctrl,
        &Frame::Hello(Hello {
            version: PROTO_VERSION,
            device_name: opts.device_name.clone(),
            role: Role::Control,
            session_token: None,
        }),
    )
    .await?;

    // Partition small files into a streaming bundle when there are many of them so Offer JSON
    // stays tiny (even for 100k+ files) and receiver skips .rlsend.part + rename churn.
    let small_count = items.iter().filter(|(m, _)| m.size <= BUNDLE_FILE_MAX).count();
    let use_bundle_offer = small_count >= BUNDLE_MIN_FILES;
    let (large_items, bundle_items): (Vec<(FileMeta, PathBuf)>, Vec<(FileMeta, PathBuf)>) =
        if use_bundle_offer {
            items
                .into_iter()
                .partition(|(m, _)| m.size > BUNDLE_FILE_MAX)
        } else {
            (items, Vec::new())
        };
    let bundle_file_count = bundle_items.len() as u64;
    let bundle_total_bytes: u64 = bundle_items.iter().map(|(m, _)| m.size).sum();
    let total_file_count = large_items.len() + bundle_items.len();

    let metas: Vec<FileMeta> = large_items.iter().map(|(m, _)| m.clone()).collect();
    write_frame(
        &mut ctrl,
        &Frame::Offer(Offer {
            files: metas,
            chunk_size,
            conflict: opts.conflict,
            progress_sync: true,
            chunk_batch: true,
            bundle_stream: !bundle_items.is_empty(),
            bundle_files: bundle_file_count,
            bundle_bytes: bundle_total_bytes,
        }),
    )
    .await?;

    let reply = match read_frame(&mut ctrl).await? {
        Frame::OfferReply(r) => r,
        Frame::Error(e) => bail!("remote error: {e}"),
        other => bail!("unexpected reply to offer: {other:?}"),
    };
    if !reply.accepted {
        bail!(
            "transfer rejected: {}",
            reply.reason.unwrap_or_else(|| "declined".into())
        );
    }
    let use_batch = reply.chunk_batch;
    if !bundle_items.is_empty() && !reply.bundle_stream {
        bail!("receiver does not support streaming bundles (please update receiver)");
    }
    let session_token = reply
        .session_token
        .context("missing session_token in OfferReply")?;

    let resume_map: HashMap<u32, FileResume> =
        reply.resume.into_iter().map(|r| (r.id, r)).collect();

    let mut queue = VecDeque::new();
    let mut stats = SendStats {
        files: total_file_count,
        ..Default::default()
    };
    let mut tracker_entries = Vec::with_capacity(large_items.len() + usize::from(!bundle_items.is_empty()));
    let mut remaining_chunks_per_file: HashMap<u32, usize> = HashMap::new();
    let mut file_total_chunks: HashMap<u32, u32> = HashMap::with_capacity(large_items.len());
    let mut file_rel_paths: HashMap<u32, String> = HashMap::with_capacity(large_items.len());
    let mut file_raw_bytes: HashMap<u32, u64> = HashMap::with_capacity(large_items.len());

    for (meta, path) in &large_items {
        file_rel_paths.insert(meta.id, meta.rel_path.clone());
        let resume = resume_map.get(&meta.id);
        if resume.map(|r| r.skip).unwrap_or(false) {
            tracker_entries.push((meta.id, meta.rel_path.clone(), meta.size, true));
            continue;
        }
        let ranges = resume
            .map(|r| r.completed_ranges.as_slice())
            .unwrap_or(&[]);
        let n = total_chunks(meta.size, chunk_size);
        file_total_chunks.insert(meta.id, n);
        let mut file_remaining = 0usize;
        let mut queued_for_file = 0u64;
        for idx in 0..n {
            if range_contains(ranges, idx) {
                stats.skipped_chunks += 1;
                continue;
            }
            let len = chunk_expected_len(meta.size, chunk_size, idx).unwrap();
            stats.bytes_raw += len as u64;
            queued_for_file += len as u64;
            file_remaining += 1;
            queue.push_back((meta.id, path.clone(), idx, len));
        }
        file_raw_bytes.insert(meta.id, queued_for_file);
        remaining_chunks_per_file.insert(meta.id, file_remaining);
        tracker_entries.push((meta.id, meta.rel_path.clone(), meta.size, file_remaining == 0));
    }
    if !bundle_items.is_empty() {
        stats.bytes_raw += bundle_total_bytes;
        tracker_entries.push((
            BUNDLE_TRACKER_ID,
            format!("{bundle_file_count} files (bundled)"),
            bundle_total_bytes,
            false,
        ));
    }

    let mut cancelled_count = 0usize;
    let mut cancelled_raw_bytes = 0u64;
    let tracker = opts.events.as_ref().map(|tx| {
        let pause_rx = opts.control.as_ref().map(|c| c.pause_tx.subscribe());
        let mut t = ProgressTracker::new(
            TransferDirection::Send,
            opts.addr.clone(),
            tracker_entries,
            pause_rx,
        );
        t.maybe_emit(tx, true);
        Arc::new(Mutex::new(t))
    });
    let (mut ctrl_r, ctrl_w) = tokio::io::split(ctrl);
    let ctrl_w = Arc::new(Mutex::new(ctrl_w));
    let ctrl_tracker = tracker.clone();
    let ctrl_events = opts.events.clone();
    let ctrl_control = opts.control.clone();
    let ctrl_reader = tokio::spawn(async move {
        loop {
            match read_frame(&mut ctrl_r).await {
                Ok(Frame::Progress(sync)) => {
                    if ctrl_control.as_ref().is_some_and(|c| c.is_cancelled()) {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::Interrupted,
                            "transfer cancelled",
                        ));
                    }
                    let paused = sync.paused;
                    let force = if let (Some(tx), Some(tr)) = (&ctrl_events, &ctrl_tracker) {
                        let mut t = tr.lock().await;
                        let f = t.apply_remote_progress(sync);
                        t.maybe_emit(tx, f);
                        f
                    } else {
                        false
                    };
                    if force && let Some(ctrl) = &ctrl_control {
                        ctrl.set_remote_paused(paused);
                    }
                }
                other => return other,
            }
        }
    });
    let ctrl_abort = ctrl_reader.abort_handle();
    struct AbortGuard(tokio::task::AbortHandle);
    impl Drop for AbortGuard {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _ctrl_guard = AbortGuard(ctrl_abort);
    let _pause_guard = opts.control.as_ref().map(|ctrl| {
        let mut pause_rx = ctrl.pause_tx.subscribe();
        let ctrl_w = ctrl_w.clone();
        let handle = tokio::spawn(async move {
            loop {
                if pause_rx.changed().await.is_err() {
                    break;
                }
                let paused = *pause_rx.borrow();
                let mut w = ctrl_w.lock().await;
                if write_frame(
                    &mut *w,
                    &Frame::Progress(ProgressSync {
                        done_bytes: 0,
                        bytes_per_sec: 0,
                        eta_secs: None,
                        paused,
                    }),
                )
                .await
                .is_err()
                {
                    break;
                }
            }
        });
        AbortGuard(handle.abort_handle())
    });
    if !bundle_items.is_empty() {
        let bundle_groups = pack_bundle_groups(bundle_items);
        let b_worker_count = opts.streams.max(1).min(bundle_groups.len());
        let b_queue = Arc::new(Mutex::new(VecDeque::from(bundle_groups)));
        let b_remaining = Arc::new(std::sync::atomic::AtomicUsize::new(
            bundle_file_count as usize,
        ));
        let limiter = opts
            .max_bytes_per_sec
            .filter(|&v| v > 0)
            .map(|v| Arc::new(RateLimiter::new(v)));
        let mut b_handles = Vec::with_capacity(b_worker_count);
        for _ in 0..b_worker_count {
            let id = id.clone();
            let addr = opts.addr.clone();
            let dev = opts.device_name.clone();
            let token = session_token.clone();
            let b_queue = b_queue.clone();
            let b_remaining = b_remaining.clone();
            let compress = opts.compress;
            let limiter = limiter.clone();
            let control = opts.control.clone();
            let events = opts.events.clone();
            let tracker = tracker.clone();
            b_handles.push(tokio::spawn(async move {
                let (mut ws, _) = connect_tls(&addr, &id, Some(peer_fp)).await?;
                write_frame(
                    &mut ws,
                    &Frame::Hello(Hello {
                        version: PROTO_VERSION,
                        device_name: dev,
                        role: Role::Worker,
                        session_token: Some(token),
                    }),
                )
                .await?;
                let mut bytes_sent = 0u64;
                loop {
                    if let Some(ctrl) = &control {
                        ctrl.wait_gate().await?;
                    }
                    let Some(group) = b_queue.lock().await.pop_front() else {
                        break;
                    };
                    let group_count = group.len();
                    let (frame, raw_bytes_in_group) = tokio::task::spawn_blocking(move || {
                        encode_bundle_frame(group, compress)
                    })
                    .await
                    .context("bundle pack task failed")??;
                    if let Some(lim) = &limiter {
                        lim.acquire(frame.data.len() as u64).await;
                    }
                    if let Some(ctrl) = &control {
                        ctrl.wait_gate().await?;
                    }
                    bytes_sent += frame.data.len() as u64;
                    write_frame(&mut ws, &Frame::Bundle(frame)).await?;
                    let prev = b_remaining.fetch_sub(group_count, std::sync::atomic::Ordering::AcqRel);
                    let done = prev <= group_count;
                    if let (Some(tx), Some(tracker)) = (&events, &tracker) {
                        let mut t = tracker.lock().await;
                        let force = t.record_chunk(BUNDLE_TRACKER_ID, raw_bytes_in_group, done);
                        t.maybe_emit(tx, force);
                    }
                }
                write_frame(
                    &mut ws,
                    &Frame::Done(Done {
                        ok: true,
                        message: None,
                    }),
                )
                .await?;
                match read_frame(&mut ws).await? {
                    Frame::Done(d) if d.ok => Ok::<u64, anyhow::Error>(bytes_sent),
                    Frame::Done(d) => bail!("bundle worker failed: {}", d.message.unwrap_or_default()),
                    Frame::Error(e) => bail!("bundle worker error: {e}"),
                    other => bail!("unexpected bundle worker reply: {other:?}"),
                }
            }));
        }
        stats.bytes_sent +=
            await_workers_with_cancel(b_handles, opts.control.as_ref(), "bundle worker").await?;
    }

    if !queue.is_empty() {
        let worker_count = opts.streams.max(1).min(queue.len());
        let remaining_chunks = Arc::new(Mutex::new(remaining_chunks_per_file));
        let file_total_chunks = Arc::new(file_total_chunks);
        let queue = Arc::new(Mutex::new(queue));
        let file_rel_paths = Arc::new(file_rel_paths);
        let notified_cancelled = Arc::new(Mutex::new(HashSet::<u32>::new()));
        let limiter = opts
            .max_bytes_per_sec
            .filter(|&v| v > 0)
            .map(|v| Arc::new(RateLimiter::new(v)));
        let control = opts.control.clone();
        let events = opts.events.clone();
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let id = id.clone();
            let addr = opts.addr.clone();
            let dev = opts.device_name.clone();
            let token = session_token.clone();
            let queue = queue.clone();
            let file_rel_paths = file_rel_paths.clone();
            let notified_cancelled = notified_cancelled.clone();
            let compress = opts.compress;
            let limiter = limiter.clone();
            let control = control.clone();
            let events = events.clone();
            let tracker = tracker.clone();
            let remaining_chunks = remaining_chunks.clone();
            let file_total_chunks = file_total_chunks.clone();
            handles.push(tokio::spawn(async move {
                // Pin worker connections to the exact control peer certificate fingerprint.
                let (mut ws, _) = connect_tls(&addr, &id, Some(peer_fp)).await?;
                write_frame(
                    &mut ws,
                    &Frame::Hello(Hello {
                        version: PROTO_VERSION,
                        device_name: dev,
                        role: Role::Worker,
                        session_token: Some(token),
                    }),
                )
                .await?;
                let mut bytes_sent = 0u64;
                let mut open_files: HashMap<u32, Arc<std::fs::File>> = HashMap::new();
                let mut compress_backoff: HashMap<u32, u32> = HashMap::new();
                loop {
                    if let Some(ctrl) = &control {
                        ctrl.wait_gate().await?;
                    }
                    let mut batch = Vec::with_capacity(TINY_BATCH_MAX);
                    {
                        let mut q = queue.lock().await;
                        let Some(first) = q.pop_front() else {
                            break;
                        };
                        let is_tiny = first.3 <= TINY_BATCH_THRESHOLD;
                        batch.push(first);
                        if is_tiny {
                            while batch.len() < TINY_BATCH_MAX
                                && q.front().is_some_and(|j| j.3 <= TINY_BATCH_THRESHOLD)
                            {
                                batch.push(q.pop_front().unwrap());
                            }
                        }
                    }

                    // Filter out cancelled files up front before spawning blocking I/O.
                    let mut active_jobs = Vec::with_capacity(batch.len());
                    for (file_id, path, chunk_idx, raw_len) in batch {
                        let rel = file_rel_paths
                            .get(&file_id)
                            .map(|s| s.as_str())
                            .unwrap_or("");
                        if control
                            .as_ref()
                            .is_some_and(|c| c.is_file_cancelled(file_id, rel))
                        {
                            if notified_cancelled.lock().await.insert(file_id) {
                                write_frame(&mut ws, &Frame::CancelFile(file_id)).await?;
                                if let (Some(tx), Some(tracker)) = (&events, &tracker) {
                                    let mut t = tracker.lock().await;
                                    if t.record_cancelled(file_id) {
                                        t.maybe_emit(tx, true);
                                    }
                                }
                            }
                            if let Some(rem) = remaining_chunks.lock().await.get_mut(&file_id) {
                                *rem = rem.saturating_sub(1);
                            }
                            continue;
                        }
                        let skip_attempt = match compress_backoff.get_mut(&file_id) {
                            Some(rem) if *rem > 0 => {
                                *rem -= 1;
                                true
                            }
                            _ => false,
                        };
                        let try_compress = compress && !is_incompressible(&path) && !skip_attempt;
                        let cached_file = open_files.get(&file_id).cloned();
                        let offset = chunk_idx as u64 * chunk_size as u64;
                        active_jobs.push((
                            file_id,
                            path,
                            chunk_idx,
                            raw_len,
                            offset,
                            try_compress,
                            cached_file,
                        ));
                    }
                    if active_jobs.is_empty() {
                        continue;
                    }

                    // Read, hash, and optionally compress the entire batch in one blocking call
                    // to avoid Tokio's internal file buffer copy and per-file thread-pool hops.
                    let results = tokio::task::spawn_blocking(move || -> Result<Vec<_>> {
                        let mut out = Vec::with_capacity(active_jobs.len());
                        for (file_id, open_path, chunk_idx, raw_len, offset, try_compress, cached_file)
                            in active_jobs
                        {
                            let f = match cached_file {
                                Some(existing) => existing,
                                None => Arc::new(
                                    std::fs::File::open(&open_path)
                                        .with_context(|| format!("open {}", open_path.display()))?,
                                ),
                            };
                            let mut raw = vec![0u8; raw_len as usize];
                            read_exact_at(&f, &mut raw, offset)
                                .with_context(|| format!("read {}", open_path.display()))?;
                            let hash = *blake3::hash(&raw).as_bytes();
                            let (data, compressed, stop_compress) = if try_compress {
                                match zstd::bulk::compress(&raw, 1) {
                                    Ok(z) if z.len() < raw.len() * 19 / 20 => (z, true, false),
                                    _ => (raw, false, true),
                                }
                            } else {
                                (raw, false, false)
                            };
                            out.push((
                                file_id,
                                chunk_idx,
                                raw_len,
                                f,
                                hash,
                                data,
                                compressed,
                                try_compress,
                                stop_compress,
                            ));
                        }
                        Ok(out)
                    })
                    .await
                    .context("chunk read/hash/compress task failed")??;

                    let mut done_updates = Vec::with_capacity(results.len());
                    let mut out_chunks = Vec::with_capacity(if use_batch { results.len() } else { 0 });
                    for (
                        file_id,
                        chunk_idx,
                        raw_len,
                        opened_file,
                        hash,
                        data,
                        compressed,
                        try_compress,
                        stop_compress,
                    ) in results
                    {
                        // Only cache multi-chunk files so exact-chunk-size single-chunk files don't leak FDs.
                        if file_total_chunks.get(&file_id).copied().unwrap_or(0) > 1 {
                            open_files.entry(file_id).or_insert(opened_file);
                        }
                        if stop_compress {
                            compress_backoff.insert(file_id, COMPRESS_RETRY_INTERVAL - 1);
                        } else if try_compress {
                            compress_backoff.remove(&file_id);
                        }
                        if let Some(lim) = &limiter {
                            lim.acquire(data.len() as u64).await;
                        }
                        if let Some(ctrl) = &control {
                            ctrl.wait_gate().await?;
                        }
                        bytes_sent += data.len() as u64;
                        let cf = ChunkFrame {
                            file_id,
                            chunk_idx,
                            raw_len,
                            compressed,
                            hash,
                            data,
                        };
                        if use_batch {
                            out_chunks.push(cf);
                        } else {
                            write_frame(&mut ws, &Frame::Chunk(cf)).await?;
                        }
                        done_updates.push((file_id, raw_len));
                    }
                    if use_batch && !out_chunks.is_empty() {
                        if out_chunks.len() == 1 {
                            write_frame(&mut ws, &Frame::Chunk(out_chunks.pop().unwrap())).await?;
                        } else {
                            write_frame(&mut ws, &Frame::ChunkBatch(out_chunks)).await?;
                        }
                    }
                    let mut finished_flags = Vec::with_capacity(done_updates.len());
                    {
                        let mut map = remaining_chunks.lock().await;
                        for &(file_id, _) in &done_updates {
                            let file_done = if let Some(rem) = map.get_mut(&file_id) {
                                *rem = rem.saturating_sub(1);
                                *rem == 0
                            } else {
                                false
                            };
                            if file_done {
                                open_files.remove(&file_id);
                            }
                            finished_flags.push(file_done);
                        }
                    }
                    if let (Some(tx), Some(tracker)) = (&events, &tracker) {
                        let mut t = tracker.lock().await;
                        let mut force = false;
                        for (&(file_id, raw_len), file_done) in
                            done_updates.iter().zip(finished_flags.into_iter())
                        {
                            if t.record_chunk(file_id, raw_len as u64, file_done) {
                                force = true;
                            }
                        }
                        t.maybe_emit(tx, force);
                    }
                }
                // Wait for worker-level Done ack so receiver has finished verifying and finalizing.
                write_frame(
                    &mut ws,
                    &Frame::Done(Done {
                        ok: true,
                        message: None,
                    }),
                )
                .await?;
                match read_frame(&mut ws).await? {
                    Frame::Done(d) if d.ok => Ok::<u64, anyhow::Error>(bytes_sent),
                    Frame::Done(d) => bail!("worker failed: {}", d.message.unwrap_or_default()),
                    Frame::Error(e) => bail!("worker error: {e}"),
                    other => bail!("unexpected worker reply: {other:?}"),
                }
            }));
        }
        stats.bytes_sent +=
            await_workers_with_cancel(handles, opts.control.as_ref(), "worker").await?;
        let cancelled_ids = notified_cancelled.lock().await;
        cancelled_count = cancelled_ids.len();
        cancelled_raw_bytes = cancelled_ids
            .iter()
            .filter_map(|id| file_raw_bytes.get(id))
            .copied()
            .sum();
    }

    drop(_pause_guard);
    {
        let mut w = ctrl_w.lock().await;
        write_frame(
            &mut *w,
            &Frame::Done(Done {
                ok: true,
                message: None,
            }),
        )
        .await?;
    }
    match ctrl_reader.await.context("control reader panicked")?? {
        Frame::Done(d) if d.ok => {
            stats.elapsed = started.elapsed();
            if let Some(tx) = &opts.events {
                let _ = tx.send(EngineEvent::Completed {
                    direction: TransferDirection::Send,
                    peer_name: opts.addr.clone(),
                    files: stats.files.saturating_sub(cancelled_count),
                    bytes: stats.bytes_raw.saturating_sub(cancelled_raw_bytes),
                    final_paths: Vec::new(),
                });
            }
            Ok(stats)
        }
        Frame::Done(d) => bail!("receiver failed: {}", d.message.unwrap_or_default()),
        Frame::Error(e) => bail!("receiver error: {e}"),
        other => bail!("unexpected final frame: {other:?}"),
    }
}

pub async fn serve(id: DeviceIdentity, opts: ReceiveOptions) -> Result<()> {
    let listener = TcpListener::bind(&opts.bind)
        .await
        .with_context(|| format!("bind {}", opts.bind))?;
    serve_on_listener(id, opts, listener).await
}

fn resolve_out_dir(opts: &ReceiveOptions) -> PathBuf {
    opts.live_out_dir
        .as_ref()
        .map(|l| l.read().unwrap().clone())
        .unwrap_or_else(|| opts.out_dir.clone())
}

pub async fn serve_on_listener(
    id: DeviceIdentity,
    opts: ReceiveOptions,
    listener: TcpListener,
) -> Result<()> {
    let initial_out = resolve_out_dir(&opts);
    fs::create_dir_all(&initial_out)
        .await
        .with_context(|| format!("create out_dir {}", initial_out.display()))?;
    let acceptor = TlsAcceptor::from(server_config(&id)?);
    let sessions: SessionMap = Arc::new(Mutex::new(HashMap::new()));
    let active_parts: ActiveParts = Arc::new(std::sync::Mutex::new(HashSet::new()));
    let conn_limit = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNS));
    let opts = Arc::new(opts);

    eprintln!(
        "listening on {} (sha256:{})",
        listener.local_addr()?,
        hex_encode(&id.fingerprint)
    );

    loop {
        let (tcp, addr) = listener.accept().await?;
        let Ok(permit) = conn_limit.clone().try_acquire_owned() else {
            eprintln!("connection limit reached, dropping {addr}");
            continue;
        };
        let _ = tcp.set_nodelay(true);
        let acceptor = acceptor.clone();
        let sessions = sessions.clone();
        let active_parts = active_parts.clone();
        let opts = opts.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let tls = match acceptor.accept(tcp).await {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("TLS accept failed from {addr}: {e}");
                    return;
                }
            };
            if let Err(e) = handle_conn(tls, opts, sessions, active_parts).await {
                eprintln!("connection {addr} error: {e:#}");
            }
        });
    }
}

async fn handle_conn(
    mut stream: tokio_rustls::server::TlsStream<TcpStream>,
    opts: Arc<ReceiveOptions>,
    sessions: SessionMap,
    active_parts: ActiveParts,
) -> Result<()> {
    let peer_fp = peer_fingerprint(stream.get_ref().1).context("client missing certificate")?;
    let hello = match read_frame_timed(&mut stream).await? {
        Frame::Hello(h) => h,
        other => bail!("expected Hello, got {other:?}"),
    };
    if hello.version != PROTO_VERSION {
        let msg = format!("unsupported protocol version {}", hello.version);
        let _ = write_frame(&mut stream, &Frame::Error(msg.clone())).await;
        bail!(msg);
    }

    match hello.role {
        Role::Worker => {
            let token = hello.session_token.context("worker missing session_token")?;
            let token_hash = blake3::hash(token.as_bytes());
            let session = sessions
                .lock()
                .await
                .values()
                .find(|s| {
                    // blake3::Hash::eq is constant-time and length-hiding.
                    s.peer_fp == peer_fp && blake3::hash(s.token.as_bytes()) == token_hash
                })
                .cloned()
                .context("invalid or unauthorized worker session token")?;
            handle_worker(stream, session).await
        }
        Role::Control => {
            handle_control(stream, peer_fp, hello.device_name, opts, sessions, active_parts).await
        }
    }
}

async fn handle_control(
    mut stream: tokio_rustls::server::TlsStream<TcpStream>,
    peer_fp: [u8; 32],
    peer_name: String,
    opts: Arc<ReceiveOptions>,
    sessions: SessionMap,
    active_parts: ActiveParts,
) -> Result<()> {
    let fp_hex = hex_encode(&peer_fp);
    let first = read_frame_timed(&mut stream).await?;
    match first {
        Frame::Text(text) => {
            if !confirm_accept(
                &opts,
                &peer_name,
                &peer_fp,
                &fp_hex,
                Vec::new(),
                text.len() as u64,
                Some(text.clone()),
            )
            .await?
            {
                write_frame(
                    &mut stream,
                    &Frame::Done(Done {
                        ok: false,
                        message: Some("rejected".into()),
                    }),
                )
                .await?;
                return Ok(());
            }
            if let Some(tx) = &opts.events {
                let _ = tx.send(EngineEvent::TextReceived {
                    peer_name: peer_name.clone(),
                    peer_fp: fp_hex.clone(),
                    text: text.clone(),
                });
            } else {
                println!("[text from {peer_name} sha256:{}]\n{text}", &fp_hex[..12]);
            }
            write_frame(
                &mut stream,
                &Frame::Done(Done {
                    ok: true,
                    message: None,
                }),
            )
            .await?;
            Ok(())
        }
        Frame::Offer(offer) => {
            if offer.chunk_size == 0 || offer.chunk_size > MAX_CHUNK_SIZE {
                let msg = format!("invalid chunk_size {}", offer.chunk_size);
                write_frame(&mut stream, &Frame::Error(msg.clone())).await?;
                bail!(msg);
            }
            let file_names: Vec<String> = {
                let mut names: Vec<String> =
                    offer.files.iter().map(|f| f.rel_path.clone()).collect();
                if offer.bundle_files > 0 {
                    names.push(format!("{} small files (bundled)", offer.bundle_files));
                }
                names
            };
            let offer_bytes: u64 = offer
                .files
                .iter()
                .map(|f| f.size)
                .sum::<u64>()
                .saturating_add(offer.bundle_bytes);
            let offer_count = offer.files.len() + offer.bundle_files as usize;
            if !confirm_accept(
                &opts,
                &peer_name,
                &peer_fp,
                &fp_hex,
                file_names,
                offer_bytes,
                None,
            )
            .await?
            {
                write_frame(
                    &mut stream,
                    &Frame::OfferReply(OfferReply {
                        accepted: false,
                        reason: Some("rejected by user".into()),
                        session_token: None,
                        resume: Vec::new(),
                        chunk_batch: false,
                        bundle_stream: false,
                    }),
                )
                .await?;
                return Ok(());
            }

            let policy = if offer.conflict == ConflictPolicy::Ask {
                opts.conflict
            } else {
                offer.conflict
            };

            let out_dir = resolve_out_dir(&opts);
            fs::create_dir_all(&out_dir)
                .await
                .with_context(|| format!("create out_dir {}", out_dir.display()))?;
            let mut resume_out = Vec::with_capacity(offer.files.len());
            let mut file_states = HashMap::new();
            let mut recv_tracker_entries = Vec::with_capacity(offer.files.len());
            let mut seen_ids = HashSet::with_capacity(offer.files.len());
            let mut seen_final_paths = HashSet::with_capacity(offer.files.len());
            let mut verified_dirs: HashSet<PathBuf> = HashSet::new();
            let mut fresh_dirs: HashSet<PathBuf> = HashSet::new();
            let mut reserved_guard = PartReservationGuard {
                active_parts: active_parts.clone(),
                paths: Vec::new(),
            };

            for meta in offer.files {
                if !seen_ids.insert(meta.id) {
                    let msg = format!("duplicate file id {} in offer", meta.id);
                    let _ = write_frame(&mut stream, &Frame::Error(msg.clone())).await;
                    bail!(msg);
                }
                let rel = sanitize_rel_path(&meta.rel_path)
                    .with_context(|| format!("rejected unsafe path {:?}", meta.rel_path))?;
                let mut final_path = out_dir.join(&rel);
                let parent_is_fresh = if let Some(parent) = final_path.parent() {
                    if !verified_dirs.contains(parent) {
                        if let Some(rel_parent) = rel.parent()
                            && !rel_parent.as_os_str().is_empty()
                            && let Err(e) = ensure_no_symlink_under(&out_dir, rel_parent)
                        {
                            let msg = format!("{e:#}");
                            let _ = write_frame(&mut stream, &Frame::Error(msg.clone())).await;
                            bail!(msg);
                        }
                        if !parent.exists() {
                            fs::create_dir_all(parent).await?;
                            fresh_dirs.insert(parent.to_path_buf());
                        }
                        verified_dirs.insert(parent.to_path_buf());
                    }
                    fresh_dirs.contains(parent)
                } else {
                    false
                };

                let final_exists = if parent_is_fresh {
                    false
                } else {
                    match check_no_symlink_exists(&final_path) {
                        Ok(exists) => exists,
                        Err(e) => {
                            let msg = format!("{e:#}");
                            let _ = write_frame(&mut stream, &Frame::Error(msg.clone())).await;
                            bail!(msg);
                        }
                    }
                };

                let mut overwrite = false;
                let conflict_exists = final_exists
                    || seen_final_paths.contains(&final_path)
                    || active_parts
                        .lock()
                        .unwrap()
                        .contains(&suffix_path(&final_path, PART_SUFFIX));
                if conflict_exists {
                    match policy {
                        ConflictPolicy::Skip => {
                            recv_tracker_entries.push((meta.id, meta.rel_path.clone(), meta.size, true));
                            resume_out.push(FileResume {
                                id: meta.id,
                                completed_ranges: Vec::new(),
                                skip: true,
                            });
                            continue;
                        }
                        ConflictPolicy::Rename | ConflictPolicy::Ask => {
                            let guard_set = active_parts.lock().unwrap();
                            final_path =
                                pick_non_colliding_path(&final_path, &seen_final_paths, &guard_set);
                        }
                        ConflictPolicy::Overwrite => {
                            if seen_final_paths.contains(&final_path)
                                || active_parts
                                    .lock()
                                    .unwrap()
                                    .contains(&suffix_path(&final_path, PART_SUFFIX))
                            {
                                let msg = format!(
                                    "duplicate or in-flight destination path {:?}",
                                    meta.rel_path
                                );
                                let _ = write_frame(&mut stream, &Frame::Error(msg.clone())).await;
                                bail!(msg);
                            }
                            overwrite = true;
                        }
                    }
                }
                seen_final_paths.insert(final_path.clone());

                let part_path = suffix_path(&final_path, PART_SUFFIX);
                let state_path = suffix_path(&final_path, STATE_SUFFIX);
                let (part_exists, state_exists) = if parent_is_fresh {
                    (false, false)
                } else {
                    let pair = check_no_symlink_exists(&part_path).and_then(|pe| {
                        let se = check_no_symlink_exists(&state_path)?;
                        Ok((pe, se))
                    });
                    match pair {
                        Ok(v) => v,
                        Err(e) => {
                            let msg = format!("{e:#}");
                            let _ = write_frame(&mut stream, &Frame::Error(msg.clone())).await;
                            bail!(msg);
                        }
                    }
                };

                let n_chunks = total_chunks(meta.size, offer.chunk_size);
                if n_chunks == 0 {
                    let f = OpenOptions::new()
                        .create(true)
                        .write(true)
                        .truncate(true)
                        .open(&final_path)
                        .await?;
                    drop(f);
                    apply_mtime(&final_path, meta.mtime_secs);
                    recv_tracker_entries.push((meta.id, meta.rel_path.clone(), meta.size, true));
                    resume_out.push(FileResume {
                        id: meta.id,
                        completed_ranges: Vec::new(),
                        skip: true,
                    });
                    continue;
                }

                if !active_parts.lock().unwrap().insert(part_path.clone()) {
                    let msg = format!(
                        "file is currently being received by another transfer: {:?}",
                        meta.rel_path
                    );
                    let _ = write_frame(&mut stream, &Frame::Error(msg.clone())).await;
                    bail!(msg);
                }
                reserved_guard.paths.push(part_path.clone());
                let mut completed = HashSet::new();
                let mut state_written = false;
                if part_exists && state_exists {
                    state_written = true;
                    if let Ok(bytes) = fs::read(&state_path).await
                        && let Ok(st) = serde_json::from_slice::<ResumeState>(&bytes)
                        && st.size == meta.size
                        && st.chunk_size == offer.chunk_size
                    {
                        for (s, e) in st.completed_ranges {
                            for i in s..e.min(n_chunks) {
                                completed.insert(i);
                            }
                        }
                    }
                }

                let file = if n_chunks > 1 || !completed.is_empty() {
                    let part_for_open = part_path.clone();
                    let prealloc_size = completed.is_empty().then_some(meta.size);
                    let std_file = tokio::task::spawn_blocking(move || -> Result<_> {
                        let f = std::fs::OpenOptions::new()
                            .create(true)
                            .write(true)
                            .read(true)
                            .open(&part_for_open)?;
                        if let Some(size) = prealloc_size {
                            // Preallocate once so out-of-order parallel chunk writes don't trigger sparse zero-fill.
                            let _ = f.set_len(size);
                        }
                        Ok(f)
                    })
                    .await
                    .context("open part file task failed")??;
                    Some(Arc::new(std_file))
                } else {
                    // Single-chunk files open, write, and finalize lazily to avoid EMFILE on huge folders.
                    None
                };
                let ranges = compress_ranges(completed.iter().copied().collect());
                let already_done = completed.len() as u32 == n_chunks;
                let mut state = FileRecvState {
                    final_path,
                    part_path,
                    state_path,
                    size: meta.size,
                    mtime_secs: meta.mtime_secs,
                    total_chunks: n_chunks,
                    overwrite,
                    state_written,
                    file,
                    completed,
                    in_flight: HashSet::new(),
                    dirty_chunks: 0,
                    last_persist: Instant::now(),
                    finalized: false,
                    cancelled: false,
                };
                if already_done {
                    finalize_file(&mut state).await?;
                    recv_tracker_entries.push((meta.id, meta.rel_path.clone(), meta.size, true));
                    resume_out.push(FileResume {
                        id: meta.id,
                        completed_ranges: ranges,
                        skip: true,
                    });
                    continue;
                }
                recv_tracker_entries.push((meta.id, meta.rel_path.clone(), meta.size, false));
                resume_out.push(FileResume {
                    id: meta.id,
                    completed_ranges: ranges,
                    skip: false,
                });
                file_states.insert(meta.id, Arc::new(Mutex::new(state)));
            }

            if offer.bundle_files > 0 {
                recv_tracker_entries.push((
                    BUNDLE_TRACKER_ID,
                    format!("{} files (bundled)", offer.bundle_files),
                    offer.bundle_bytes,
                    false,
                ));
            }
            let recv_ctrl = opts.on_control.as_ref().map(|_| TransferControl::default());
            if let (Some(cb), Some(ctrl)) = (&opts.on_control, &recv_ctrl) {
                cb(Some(ctrl.clone()));
            }
            struct ControlGuard(Option<ReceiveControlFn>);
            impl Drop for ControlGuard {
                fn drop(&mut self) {
                    if let Some(cb) = self.0.take() {
                        cb(None);
                    }
                }
            }
            let _control_guard = ControlGuard(opts.on_control.clone());
            let progress = opts.events.as_ref().map(|tx| {
                let pause_rx = recv_ctrl.as_ref().map(|c| c.pause_tx.subscribe());
                let mut t = ProgressTracker::new(
                    TransferDirection::Receive,
                    peer_name.clone(),
                    recv_tracker_entries,
                    pause_rx,
                );
                t.maybe_emit(tx, true);
                Arc::new(Mutex::new(t))
            });

            let token = random_token_hex()?;
            let session = Arc::new(ActiveSession {
                peer_fp,
                token: token.clone(),
                chunk_size: offer.chunk_size,
                out_dir: out_dir.clone(),
                policy,
                bundle_files_expected: offer.bundle_files,
                bundle_files_done: std::sync::atomic::AtomicU64::new(0),
                first_bundle_path: std::sync::Mutex::new(None),
                bundle_dirs: std::sync::Mutex::new((verified_dirs, fresh_dirs)),
                files: file_states,
                progress,
                events: opts.events.clone(),
                control: recv_ctrl.clone(),
                last_activity: std::sync::Mutex::new(Instant::now()),
            });
            sessions.lock().await.insert(token.clone(), session.clone());

            write_frame(
                &mut stream,
                &Frame::OfferReply(OfferReply {
                    accepted: true,
                    reason: None,
                    session_token: Some(token.clone()),
                    resume: resume_out,
                    chunk_batch: offer.chunk_batch,
                    bundle_stream: offer.bundle_stream,
                }),
            )
            .await?;

            let res = match wait_control_done(&mut stream, &session, offer.progress_sync).await {
                Ok(Frame::Done(d)) if d.ok => {
                    let mut missing = 0usize;
                    let mut cancelled_count = 0usize;
                    let mut cancelled_bytes = 0u64;
                    let mut final_paths = Vec::new();
                    for f in session.files.values() {
                        let st = f.lock().await;
                        if st.cancelled {
                            cancelled_count += 1;
                            cancelled_bytes = cancelled_bytes.saturating_add(st.size);
                        } else if !st.finalized {
                            missing += 1;
                        } else {
                            final_paths.push(st.final_path.clone());
                        }
                    }
                    if final_paths.is_empty()
                        && let Some(bp) = session.first_bundle_path.lock().unwrap().clone()
                    {
                        final_paths.push(bp);
                    }
                    let bundle_done = session
                        .bundle_files_done
                        .load(std::sync::atomic::Ordering::Acquire);
                    if bundle_done < session.bundle_files_expected {
                        missing += (session.bundle_files_expected - bundle_done) as usize;
                    }
                    if missing == 0 {
                        if let Some(tx) = &opts.events {
                            let _ = tx.send(EngineEvent::Completed {
                                direction: TransferDirection::Receive,
                                peer_name: peer_name.clone(),
                                files: offer_count.saturating_sub(cancelled_count),
                                bytes: offer_bytes.saturating_sub(cancelled_bytes),
                                final_paths,
                            });
                        }
                        write_frame(
                            &mut stream,
                            &Frame::Done(Done {
                                ok: true,
                                message: None,
                            }),
                        )
                        .await
                        .map_err(Into::into)
                    } else {
                        let msg = format!("{missing} file(s) incomplete");
                        let _ = write_frame(
                            &mut stream,
                            &Frame::Done(Done {
                                ok: false,
                                message: Some(msg.clone()),
                            }),
                        )
                        .await;
                        Err(anyhow::anyhow!(msg))
                    }
                }
                Ok(other) => Err(anyhow::anyhow!("unexpected control frame: {other:?}")),
                Err(e) => Err(e.into()),
            };

            sessions.lock().await.remove(&token);
            drop(reserved_guard);
            let was_cancelled = recv_ctrl.as_ref().is_some_and(|c| c.is_cancelled());
            if let Err(ref e) = res
                && !was_cancelled
                && let Some(tx) = &opts.events
            {
                let _ = tx.send(EngineEvent::Error {
                    message: format!("Receive failed: {e:#}"),
                });
            }
            res
        }
        other => bail!("unexpected initial frame: {other:?}"),
    }
}

async fn handle_worker(
    mut stream: tokio_rustls::server::TlsStream<TcpStream>,
    session: Arc<ActiveSession>,
) -> Result<()> {
    loop {
        if let Some(ctrl) = &session.control {
            ctrl.wait_gate().await?;
        }
        let cancel_fut = async {
            match &session.control {
                Some(ctrl) => ctrl.wait_cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };
        let frame = tokio::select! {
            _ = cancel_fut => bail!("transfer cancelled"),
            res = read_frame_with_timeout(&mut stream, SESSION_IDLE_TIMEOUT) => match res {
                Ok(f) => {
                    session.touch();
                    f
                }
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(e) => return Err(e.into()),
            },
        };
        if matches!(frame, Frame::Done(_)) {
            for file_arc in session.files.values() {
                let mut st = file_arc.lock().await;
                if !st.finalized && !st.cancelled && st.dirty_chunks > 0 {
                    persist_state(&mut st, session.chunk_size).await?;
                }
            }
            write_frame(
                &mut stream,
                &Frame::Done(Done {
                    ok: true,
                    message: None,
                }),
            )
            .await?;
            return Ok(());
        }
        if let Frame::CancelFile(file_id) = frame {
            if let Some(file_arc) = session.files.get(&file_id).cloned() {
                let mut st = file_arc.lock().await;
                if !st.finalized && !st.cancelled {
                    st.cancelled = true;
                    st.file.take();
                    let _ = fs::remove_file(&st.part_path).await;
                    let _ = fs::remove_file(&st.state_path).await;
                    drop(st);
                    if let (Some(tx), Some(tracker)) = (&session.events, &session.progress) {
                        let mut t = tracker.lock().await;
                        if t.record_cancelled(file_id) {
                            t.maybe_emit(tx, true);
                        }
                    }
                }
            }
            continue;
        }
        match frame {
            Frame::Chunk(chunk) => handle_worker_chunk(chunk, &session).await?,
            Frame::ChunkBatch(chunks) => handle_worker_batch(chunks, &session).await?,
            Frame::Bundle(bundle) => handle_worker_bundle(bundle, &session).await?,
            other => bail!("expected Chunk, ChunkBatch, or Bundle on worker stream, got {other:?}"),
        }
    }
}

fn pack_bundle_groups(items: Vec<(FileMeta, PathBuf)>) -> Vec<Vec<(FileMeta, PathBuf)>> {
    let mut groups = Vec::new();
    let mut cur = Vec::new();
    let mut cur_bytes = 0usize;
    for item in items {
        let est = item.0.size as usize + item.0.rel_path.len() + 16;
        if !cur.is_empty()
            && (cur_bytes + est > BUNDLE_TARGET_BYTES || cur.len() >= BUNDLE_MAX_FILES_PER_FRAME)
        {
            groups.push(std::mem::take(&mut cur));
            cur_bytes = 0;
        }
        cur_bytes += est;
        cur.push(item);
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    groups
}

fn encode_bundle_frame(
    items: Vec<(FileMeta, PathBuf)>,
    compress: bool,
) -> Result<(rlsend_proto::BundleFrame, u64)> {
    let mut raw = Vec::new();
    raw.extend_from_slice(&(items.len() as u32).to_le_bytes());
    let mut total_file_bytes = 0u64;
    for (meta, path) in items {
        let path_bytes = meta.rel_path.as_bytes();
        raw.extend_from_slice(&(path_bytes.len() as u32).to_le_bytes());
        raw.extend_from_slice(path_bytes);
        raw.extend_from_slice(&meta.mtime_secs.to_le_bytes());
        let data_len_pos = raw.len();
        raw.extend_from_slice(&0u32.to_le_bytes());
        let data_start = raw.len();
        if meta.size > 0 {
            let f = std::fs::File::open(&path)
                .with_context(|| format!("open bundle file {}", path.display()))?;
            let len = meta.size as usize;
            raw.resize(data_start + len, 0);
            read_exact_at(&f, &mut raw[data_start..data_start + len], 0)
                .with_context(|| format!("read bundle file {}", path.display()))?;
        }
        let actual_len = (raw.len() - data_start) as u32;
        raw[data_len_pos..data_len_pos + 4].copy_from_slice(&actual_len.to_le_bytes());
        total_file_bytes += meta.size;
    }
    let raw_len = raw.len() as u32;
    let hash = *blake3::hash(&raw).as_bytes();
    let (data, compressed) = if compress {
        match zstd::bulk::compress(&raw, 1) {
            Ok(z) if z.len() < raw.len() * 19 / 20 => (z, true),
            _ => (raw, false),
        }
    } else {
        (raw, false)
    };
    Ok((
        rlsend_proto::BundleFrame {
            compressed,
            raw_len,
            hash,
            data,
        },
        total_file_bytes,
    ))
}

async fn handle_worker_bundle(
    bundle: rlsend_proto::BundleFrame,
    session: &Arc<ActiveSession>,
) -> Result<()> {
    let sess = session.clone();
    let (extracted_files, extracted_bytes) = tokio::task::spawn_blocking(move || -> Result<(u64, u64)> {
        let raw = verify_chunk_bytes(
            bundle.data,
            bundle.raw_len as usize,
            bundle.compressed,
            bundle.hash,
            BUNDLE_TRACKER_ID,
            0,
        )?;
        if raw.len() < 4 {
            bail!("truncated bundle payload");
        }
        let count = u32::from_le_bytes(raw[0..4].try_into().unwrap()) as usize;
        let mut pos = 4usize;
        let mut files_written = 0u64;
        let mut bytes_written = 0u64;
        let mut dirs = sess.bundle_dirs.lock().unwrap();
        let (ref mut verified_dirs, ref mut fresh_dirs) = *dirs;

        for _ in 0..count {
            if raw.len().saturating_sub(pos) < 4 {
                bail!("truncated bundle entry path len");
            }
            let path_len = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            if raw.len().saturating_sub(pos) < path_len + 12 {
                bail!("truncated bundle entry header");
            }
            let rel_str = std::str::from_utf8(&raw[pos..pos + path_len])
                .context("invalid utf-8 path in bundle")?;
            pos += path_len;
            let mtime = i64::from_le_bytes(raw[pos..pos + 8].try_into().unwrap());
            pos += 8;
            let data_len = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            if raw.len().saturating_sub(pos) < data_len {
                bail!("truncated bundle entry data");
            }
            let data = &raw[pos..pos + data_len];
            pos += data_len;

            let rel = sanitize_rel_path(rel_str)
                .with_context(|| format!("rejected unsafe bundle path {rel_str:?}"))?;
            let mut final_path = sess.out_dir.join(&rel);
            let parent_is_fresh = if let Some(parent) = final_path.parent() {
                if !verified_dirs.contains(parent) {
                    if let Some(rel_parent) = rel.parent()
                        && !rel_parent.as_os_str().is_empty()
                    {
                        ensure_no_symlink_under(&sess.out_dir, rel_parent)?;
                    }
                    if !parent.exists() {
                        std::fs::create_dir_all(parent)?;
                        fresh_dirs.insert(parent.to_path_buf());
                    }
                    verified_dirs.insert(parent.to_path_buf());
                }
                fresh_dirs.contains(parent)
            } else {
                false
            };

            let final_exists = if parent_is_fresh {
                false
            } else {
                check_no_symlink_exists(&final_path)?
            };
            if final_exists {
                match sess.policy {
                    ConflictPolicy::Skip => {
                        files_written += 1;
                        bytes_written += data_len as u64;
                        continue;
                    }
                    ConflictPolicy::Rename | ConflictPolicy::Ask => {
                        final_path = crate::path_safe::rename_on_conflict(&final_path);
                    }
                    ConflictPolicy::Overwrite => {}
                }
            }

            // Write directly to final_path (skip .rlsend.part + rename) after bundle BLAKE3 check.
            let f = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&final_path)?;
            if !data.is_empty() {
                std::io::Write::write_all(&mut &f, data)?;
            }
            apply_mtime_file(&f, mtime);
            let mut slot = sess.first_bundle_path.lock().unwrap();
            if slot.is_none() {
                *slot = Some(final_path);
            }
            files_written += 1;
            bytes_written += data_len as u64;
        }
        if pos != raw.len() {
            bail!("trailing bytes in bundle payload");
        }
        Ok((files_written, bytes_written))
    })
    .await
    .context("bundle extract task failed")??;

    let total_done = session
        .bundle_files_done
        .fetch_add(extracted_files, std::sync::atomic::Ordering::AcqRel)
        + extracted_files;
    let bundle_finished = total_done >= session.bundle_files_expected;
    if let (Some(tx), Some(tracker)) = (&session.events, &session.progress) {
        let mut t = tracker.lock().await;
        let force = t.record_chunk(BUNDLE_TRACKER_ID, extracted_bytes, bundle_finished);
        t.maybe_emit(tx, force);
    }
    Ok(())
}

async fn handle_worker_batch(mut chunks: Vec<ChunkFrame>, session: &Arc<ActiveSession>) -> Result<()> {
    // Sort by file_id to guarantee a single lock order across concurrent worker streams.
    chunks.sort_by_key(|c| c.file_id);

    let mut guards = Vec::with_capacity(chunks.len());
    let mut work = Vec::with_capacity(chunks.len());
    let mut fallback = Vec::new();
    for chunk in chunks {
        if chunk.raw_len > session.chunk_size {
            bail!("chunk raw_len exceeds negotiated chunk_size");
        }
        let file_arc = session
            .files
            .get(&chunk.file_id)
            .cloned()
            .context("unknown file_id in chunk batch")?;
        let st = file_arc.lock_owned().await;
        if st.total_chunks == 1 && st.file.is_none() {
            if st.finalized || st.cancelled || st.completed.contains(&chunk.chunk_idx) {
                continue;
            }
            let expected = chunk_expected_len(st.size, session.chunk_size, chunk.chunk_idx)
                .context("chunk_idx out of range")?;
            if expected != chunk.raw_len {
                bail!(
                    "unexpected chunk size for file {} chunk {}",
                    chunk.file_id,
                    chunk.chunk_idx
                );
            }
            work.push((
                chunk.file_id,
                chunk.chunk_idx,
                chunk.raw_len,
                chunk.compressed,
                chunk.hash,
                chunk.data,
                st.part_path.clone(),
                st.final_path.clone(),
                st.state_path.clone(),
                st.mtime_secs,
                st.overwrite,
                st.state_written,
            ));
            guards.push(st);
        } else {
            drop(st);
            fallback.push(chunk);
        }
    }

    if !work.is_empty() {
        let completed_meta: Vec<(u32, u32, u32)> =
            work.iter().map(|w| (w.0, w.1, w.2)).collect();
        tokio::task::spawn_blocking(move || -> Result<()> {
            for (
                file_id,
                chunk_idx,
                raw_len,
                is_compressed,
                expected_hash,
                chunk_data,
                part_path,
                final_path,
                state_path,
                mtime,
                overwrite,
                state_written,
            ) in work
            {
                let raw = verify_chunk_bytes(
                    chunk_data,
                    raw_len as usize,
                    is_compressed,
                    expected_hash,
                    file_id,
                    chunk_idx,
                )?;
                let f = std::fs::OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(&part_path)?;
                std::io::Write::write_all(&mut &f, &raw)?;
                finish_part_file(
                    f,
                    &part_path,
                    &final_path,
                    &state_path,
                    mtime,
                    overwrite,
                    state_written,
                )?;
            }
            Ok(())
        })
        .await
        .context("batch verify/write task failed")??;

        for (mut st, &(_, chunk_idx, _)) in guards.into_iter().zip(completed_meta.iter()) {
            st.completed.insert(chunk_idx);
            st.finalized = true;
        }
        if let (Some(tx), Some(tracker)) = (&session.events, &session.progress) {
            let mut t = tracker.lock().await;
            let mut force = false;
            for &(file_id, _, raw_len) in &completed_meta {
                if t.record_chunk(file_id, raw_len as u64, true) {
                    force = true;
                }
            }
            t.maybe_emit(tx, force);
        }
    }

    for chunk in fallback {
        handle_worker_chunk(chunk, session).await?;
    }
    Ok(())
}

async fn handle_worker_chunk(chunk: ChunkFrame, session: &Arc<ActiveSession>) -> Result<()> {
    {
        if chunk.raw_len > session.chunk_size {
            bail!("chunk raw_len exceeds negotiated chunk_size");
        }
        let file_arc = session
            .files
            .get(&chunk.file_id)
            .cloned()
            .context("unknown file_id in chunk")?;

        let is_single_shot = {
            let st = file_arc.lock().await;
            st.total_chunks == 1 && st.file.is_none()
        };
        let file_finalized = if is_single_shot {
            // Keep the per-file lock across write+rename so CancelFile or duplicate chunk 0 cannot race.
            let mut st = file_arc.lock().await;
            if st.finalized || st.cancelled || st.completed.contains(&chunk.chunk_idx) {
                return Ok(());
            }
            let expected = chunk_expected_len(st.size, session.chunk_size, chunk.chunk_idx)
                .context("chunk_idx out of range")?;
            if expected != chunk.raw_len {
                bail!(
                    "unexpected chunk size for file {} chunk {}",
                    chunk.file_id,
                    chunk.chunk_idx
                );
            }
            let expected_hash = chunk.hash;
            let expected_raw_len = chunk.raw_len as usize;
            let is_compressed = chunk.compressed;
            let chunk_data = chunk.data;
            let chunk_file_id = chunk.file_id;
            let chunk_idx = chunk.chunk_idx;
            let part_path = st.part_path.clone();
            let final_path = st.final_path.clone();
            let state_path = st.state_path.clone();
            let mtime = st.mtime_secs;
            let overwrite = st.overwrite;
            let state_written = st.state_written;
            tokio::task::spawn_blocking(move || -> Result<()> {
                let raw = verify_chunk_bytes(
                    chunk_data,
                    expected_raw_len,
                    is_compressed,
                    expected_hash,
                    chunk_file_id,
                    chunk_idx,
                )?;
                let f = std::fs::OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(&part_path)?;
                std::io::Write::write_all(&mut &f, &raw)?;
                finish_part_file(
                    f,
                    &part_path,
                    &final_path,
                    &state_path,
                    mtime,
                    overwrite,
                    state_written,
                )
            })
            .await
            .context("single-chunk verify/write task failed")??;
            st.completed.insert(chunk.chunk_idx);
            st.finalized = true;
            drop(st);
            true
        } else {
            let (file_handle, file_size) = {
                let mut st = file_arc.lock().await;
                if st.finalized
                    || st.cancelled
                    || st.completed.contains(&chunk.chunk_idx)
                    || !st.in_flight.insert(chunk.chunk_idx)
                {
                    return Ok(());
                }
                match st.file.clone() {
                    Some(fh) => (fh, st.size),
                    None => {
                        st.in_flight.remove(&chunk.chunk_idx);
                        bail!("part file already closed");
                    }
                }
            };
            let expected = match chunk_expected_len(file_size, session.chunk_size, chunk.chunk_idx)
            {
                Some(v) => v,
                None => {
                    file_arc.lock().await.in_flight.remove(&chunk.chunk_idx);
                    bail!("chunk_idx out of range");
                }
            };
            if expected != chunk.raw_len {
                file_arc.lock().await.in_flight.remove(&chunk.chunk_idx);
                bail!(
                    "unexpected chunk size for file {} chunk {}",
                    chunk.file_id,
                    chunk.chunk_idx
                );
            }
            let offset = chunk.chunk_idx as u64 * session.chunk_size as u64;
            let expected_hash = chunk.hash;
            let expected_raw_len = chunk.raw_len as usize;
            let is_compressed = chunk.compressed;
            let chunk_data = chunk.data;
            let chunk_file_id = chunk.file_id;
            let chunk_idx = chunk.chunk_idx;
            let write_res = tokio::task::spawn_blocking(move || -> Result<()> {
                let raw = verify_chunk_bytes(
                    chunk_data,
                    expected_raw_len,
                    is_compressed,
                    expected_hash,
                    chunk_file_id,
                    chunk_idx,
                )?;
                write_all_at(&file_handle, &raw, offset)
                    .with_context(|| format!("write file {} chunk {}", chunk_file_id, chunk_idx))?;
                Ok(())
            })
            .await
            .context("chunk verify/write task failed")?;
            let mut st = file_arc.lock().await;
            st.in_flight.remove(&chunk.chunk_idx);
            write_res?;
            if st.finalized || st.cancelled || !st.completed.insert(chunk.chunk_idx) {
                return Ok(());
            }
            st.dirty_chunks += 1;
            let finalized = if st.completed.len() as u32 == st.total_chunks && st.in_flight.is_empty()
            {
                finalize_file(&mut st).await?;
                true
            } else {
                if st.dirty_chunks >= STATE_FLUSH_CHUNKS
                    || st.last_persist.elapsed() >= STATE_FLUSH_INTERVAL
                {
                    persist_state(&mut st, session.chunk_size).await?;
                }
                false
            };
            drop(st);
            finalized
        };
        if let (Some(tx), Some(tracker)) = (&session.events, &session.progress) {
            let mut t = tracker.lock().await;
            let force = t.record_chunk(chunk.file_id, chunk.raw_len as u64, file_finalized);
            t.maybe_emit(tx, force);
        }
    }
    Ok(())
}

async fn persist_state(st: &mut FileRecvState, chunk_size: u32) -> Result<()> {
    let state = ResumeState {
        size: st.size,
        chunk_size,
        completed_ranges: compress_ranges(st.completed.iter().copied().collect()),
    };
    let tmp = suffix_path(&st.state_path, ".tmp");
    let data = serde_json::to_vec(&state)?;
    fs::write(&tmp, data).await?;
    atomic_replace_async(tmp, st.state_path.clone()).await?;
    st.state_written = true;
    st.dirty_chunks = 0;
    st.last_persist = Instant::now();
    Ok(())
}

fn verify_chunk_bytes(
    chunk_data: Vec<u8>,
    expected_raw_len: usize,
    is_compressed: bool,
    expected_hash: [u8; 32],
    chunk_file_id: u32,
    chunk_idx: u32,
) -> Result<Vec<u8>> {
    let raw = if is_compressed {
        zstd::bulk::decompress(&chunk_data, expected_raw_len)
            .context("zstd decompress failed")?
    } else {
        chunk_data
    };
    if raw.len() != expected_raw_len {
        bail!("chunk length mismatch");
    }
    if *blake3::hash(&raw).as_bytes() != expected_hash {
        bail!(
            "BLAKE3 mismatch on file {} chunk {}",
            chunk_file_id,
            chunk_idx
        );
    }
    Ok(raw)
}

fn finish_part_file(
    file: std::fs::File,
    part_path: &Path,
    final_path: &Path,
    state_path: &Path,
    mtime: i64,
    overwrite: bool,
    state_written: bool,
) -> Result<()> {
    apply_mtime_file(&file, mtime);
    drop(file);
    if overwrite {
        atomic_replace(part_path, final_path)?;
    } else {
        std::fs::rename(part_path, final_path)?;
    }
    if state_written {
        let _ = std::fs::remove_file(state_path);
    }
    Ok(())
}

async fn finalize_file(st: &mut FileRecvState) -> Result<()> {
    if let Some(f) = st.file.take() {
        let size = st.size;
        let mtime = st.mtime_secs;
        let part_path = st.part_path.clone();
        let final_path = st.final_path.clone();
        let state_path = st.state_path.clone();
        let overwrite = st.overwrite;
        let should_sync = st.total_chunks > 1;
        let state_written = st.state_written;
        tokio::task::spawn_blocking(move || -> Result<()> {
            if f.metadata().map(|m| m.len()).unwrap_or(0) != size {
                f.set_len(size)?;
            }
            if should_sync {
                f.sync_all()?;
            }
            let owned = Arc::try_unwrap(f).map_err(|_| anyhow::anyhow!("part file still in use"))?;
            finish_part_file(
                owned,
                &part_path,
                &final_path,
                &state_path,
                mtime,
                overwrite,
                state_written,
            )
        })
        .await
        .context("finalize task failed")??;
    } else {
        if st.overwrite {
            atomic_replace_async(st.part_path.clone(), st.final_path.clone()).await?;
        } else {
            fs::rename(&st.part_path, &st.final_path).await?;
        }
        let _ = fs::remove_file(&st.state_path).await;
    }
    st.finalized = true;
    Ok(())
}

fn read_exact_at(file: &std::fs::File, mut buf: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::read_at(file, buf, offset)?;
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_read(file, buf, offset)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected EOF reading chunk",
            ));
        }
        buf = &mut buf[n..];
        offset += n as u64;
    }
    Ok(())
}

fn write_all_at(file: &std::fs::File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::write_at(file, buf, offset)?;
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_write(file, buf, offset)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "failed to write chunk bytes",
            ));
        }
        buf = &buf[n..];
        offset += n as u64;
    }
    Ok(())
}

fn apply_mtime_file(file: &std::fs::File, secs: i64) {
    if secs <= 0 {
        return;
    }
    if let Some(t) = UNIX_EPOCH.checked_add(Duration::from_secs(secs as u64)) {
        let _ = file.set_modified(t);
    }
}

fn apply_mtime(path: &Path, secs: i64) {
    if secs <= 0 {
        return;
    }
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
        apply_mtime_file(&f, secs);
    }
}

async fn confirm_accept(
    opts: &ReceiveOptions,
    peer_name: &str,
    peer_fp: &[u8; 32],
    fp_hex: &str,
    files: Vec<String>,
    total_bytes: u64,
    text: Option<String>,
) -> Result<bool> {
    if opts.accept_all {
        return Ok(true);
    }
    if let Some(store) = &opts.trust_store
        && store.is_trusted(peer_fp)
    {
        return Ok(true);
    }
    if let Some(approve) = &opts.approve {
        let rx = approve(peer_name.to_string(), fp_hex.to_string(), files, total_bytes, text);
        let Ok(Ok(decision)) = tokio::time::timeout(APPROVAL_TIMEOUT, rx).await else {
            return Ok(false);
        };
        if decision.accept && decision.trust
            && let Some(store) = &opts.trust_store
        {
            let _ = store.trust(fp_hex, peer_name);
        }
        return Ok(decision.accept);
    }
    let what = if text.is_some() {
        "text snippet".to_string()
    } else {
        format!("{} file(s) ({} bytes)", files.len(), total_bytes)
    };
    let peer_name_owned = peer_name.to_string();
    let short_fp = fp_hex[..16].to_string();
    tokio::task::spawn_blocking(move || {
        eprint!("Accept {what} from {peer_name_owned} (sha256:{short_fp})? [y/N] ");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        Ok::<bool, anyhow::Error>(matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
    })
    .await
    .context("prompt task failed")?
}

// Re-export for convenience in tests and callers.
pub fn default_chunk_size() -> u32 {
    DEFAULT_CHUNK_SIZE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::generate_identity;

    #[tokio::test]
    async fn loopback_parallel_folder_and_resume() {
        let base = std::env::temp_dir().join(format!("rlsend-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("src");
        let nested = src.join("sub");
        let out = base.join("out");
        std::fs::create_dir_all(&nested).unwrap();

        let text_data = "hello rlsend! ".repeat(50_000); // ~700 KiB compressible
        let empty_path = src.join("empty.txt");
        let text_path = src.join("notes.txt");
        let bin_path = nested.join("blob.bin");
        let bin_data: Vec<u8> = (0..(150_000u32)).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
        std::fs::write(&empty_path, b"").unwrap();
        std::fs::write(&text_path, text_data.as_bytes()).unwrap();
        std::fs::write(&bin_path, &bin_data).unwrap();

        let srv_id = generate_identity("srv").unwrap();
        let cli_id = generate_identity("cli").unwrap();
        let srv_fp = srv_id.fingerprint;

        let (srv_evt_tx, mut srv_evt_rx) = mpsc::unbounded_channel();
        let (cli_evt_tx, mut cli_evt_rx) = mpsc::unbounded_channel();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let srv = tokio::spawn(serve_on_listener(
            srv_id,
            ReceiveOptions {
                bind: addr.clone(),
                device_name: "srv".into(),
                out_dir: out.clone(),
                live_out_dir: None,
                conflict: ConflictPolicy::Rename,
                accept_all: true,
                trust_store: None,
                approve: None,
                events: Some(srv_evt_tx),
                on_control: None,
            },
            listener,
        ));

        // Send folder with small chunk size so multiple parallel chunks run.
        let stats = send_files(
            &cli_id,
            SendOptions {
                addr: addr.clone(),
                device_name: "cli".into(),
                paths: vec![src.clone()],
                streams: 4,
                compress: true,
                chunk_size: 64 * 1024,
                conflict: ConflictPolicy::Rename,
                pinned_fp: Some(srv_fp),
                max_bytes_per_sec: None,
                control: None,
                events: Some(cli_evt_tx),
            },
        )
        .await
        .unwrap();

        assert_eq!(stats.files, 3);
        let mut saw_send_progress = false;
        while let Ok(ev) = cli_evt_rx.try_recv() {
            if let EngineEvent::Progress {
                direction: TransferDirection::Send,
                files,
                ..
            } = ev
            {
                assert_eq!(files.len(), 3);
                saw_send_progress = true;
            }
        }
        assert!(saw_send_progress, "expected sender progress events");

        let mut saw_recv_progress = false;
        while let Ok(ev) = srv_evt_rx.try_recv() {
            if let EngineEvent::Progress {
                direction: TransferDirection::Receive,
                files,
                ..
            } = ev
            {
                assert_eq!(files.len(), 3);
                saw_recv_progress = true;
            }
        }
        assert!(saw_recv_progress, "expected receiver progress events");
        assert!(stats.bytes_sent < stats.bytes_raw, "expected zstd savings on text");
        assert_eq!(std::fs::read(out.join("src/empty.txt")).unwrap(), b"");
        assert_eq!(std::fs::read(out.join("src/notes.txt")).unwrap(), text_data.as_bytes());
        assert_eq!(std::fs::read(out.join("src/sub/blob.bin")).unwrap(), bin_data);

        // Pre-seed a .part + .state to verify resume skips already-verified chunks.
        let resume_src = base.join("resume.bin");
        let resume_data: Vec<u8> = (0..(130_000u32)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&resume_src, &resume_data).unwrap();
        let part = suffix_path(&out.join("resume.bin"), PART_SUFFIX);
        let state = suffix_path(&out.join("resume.bin"), STATE_SUFFIX);
        std::fs::write(&part, &resume_data[..65536]).unwrap();
        std::fs::write(
            &state,
            serde_json::to_vec(&ResumeState {
                size: resume_data.len() as u64,
                chunk_size: 65536,
                completed_ranges: vec![(0, 1)],
            })
            .unwrap(),
        )
        .unwrap();

        let rstats = send_files(
            &cli_id,
            SendOptions {
                addr: addr.clone(),
                device_name: "cli".into(),
                paths: vec![resume_src],
                streams: 2,
                compress: false,
                chunk_size: 65536,
                conflict: ConflictPolicy::Rename,
                pinned_fp: Some(srv_fp),
                max_bytes_per_sec: None,
                control: None,
                events: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(rstats.skipped_chunks, 1);
        assert_eq!(std::fs::read(out.join("resume.bin")).unwrap(), resume_data);
        assert!(!part.exists());
        assert!(!state.exists());

        // Verify text snippet path.
        send_text(&cli_id, &addr, "cli", "hi lan", Some(srv_fp))
            .await
            .unwrap();

        srv.abort();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn collect_files_filtered_preserves_nested_paths() {
        let base = std::env::temp_dir().join(format!("rlsend-filter-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("album");
        let sub = root.join("day1");
        std::fs::create_dir_all(&sub).unwrap();
        let keep = sub.join("keep.jpg");
        let skip = sub.join("skip.jpg");
        std::fs::write(&keep, b"k").unwrap();
        std::fs::write(&skip, b"s").unwrap();

        let ctrl = TransferControl::default();
        ctrl.exclude_paths([skip]);
        let items = collect_files_filtered(&[root], &ctrl.excluded_snapshot()).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].0.rel_path, "album/day1/keep.jpg");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn rate_limiter_and_cancel_work() {
        let lim = RateLimiter::new(200_000);
        let t0 = Instant::now();
        lim.acquire(20_000).await;
        lim.acquire(20_000).await;
        assert!(t0.elapsed() >= Duration::from_millis(90));

        let ctrl = TransferControl::default();
        ctrl.cancel();
        assert!(ctrl.wait_gate().await.is_err());
        tokio::time::timeout(Duration::from_millis(200), ctrl.wait_cancelled())
            .await
            .expect("wait_cancelled must resolve immediately after cancel");
    }

    #[tokio::test]
    async fn cancel_rel_prefix_skips_folder_and_keeps_other_files() {
        let base = std::env::temp_dir().join(format!("rlsend-cancel-item-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("src");
        let photos = src.join("photos");
        let out = base.join("out");
        std::fs::create_dir_all(&photos).unwrap();
        std::fs::create_dir_all(&out).unwrap();

        let keep_path = src.join("keep.bin");
        let keep_data = vec![0x42u8; 1024 * 64 + 17];
        std::fs::write(&keep_path, &keep_data).unwrap();
        std::fs::write(photos.join("skip1.bin"), vec![0x11u8; 1024 * 128]).unwrap();
        std::fs::write(photos.join("skip2.bin"), vec![0x22u8; 1024 * 128]).unwrap();

        let srv_id = generate_identity("srv").unwrap();
        let cli_id = generate_identity("cli").unwrap();
        let srv_fp = srv_id.fingerprint;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let srv = tokio::spawn(serve_on_listener(
            srv_id,
            ReceiveOptions {
                bind: addr.clone(),
                device_name: "srv".into(),
                out_dir: out.clone(),
                live_out_dir: None,
                conflict: ConflictPolicy::Overwrite,
                accept_all: true,
                trust_store: None,
                approve: None,
                events: None,
                on_control: None,
            },
            listener,
        ));

        let ctrl = TransferControl::default();
        ctrl.cancel_rel_prefix("photos");

        assert!(ctrl.is_file_cancelled(1, "photos/skip1.bin"));
        assert!(!ctrl.is_file_cancelled(2, "photos2/keep.bin"));
        assert!(!ctrl.is_file_cancelled(3, "keep.bin"));

        let (tx, mut rx) = mpsc::unbounded_channel();
        send_files(
            &cli_id,
            SendOptions {
                addr: addr.clone(),
                device_name: "cli".into(),
                paths: vec![keep_path, photos],
                streams: 2,
                compress: false,
                chunk_size: 65536,
                conflict: ConflictPolicy::Overwrite,
                pinned_fp: Some(srv_fp),
                max_bytes_per_sec: None,
                control: Some(ctrl),
                events: Some(tx),
            },
        )
        .await
        .unwrap();

        let mut completed_files = None;
        while let Ok(ev) = rx.try_recv() {
            if let EngineEvent::Completed { files, .. } = ev {
                completed_files = Some(files);
            }
        }
        assert_eq!(completed_files, Some(1));
        assert_eq!(std::fs::read(out.join("keep.bin")).unwrap(), keep_data);
        assert!(!out.join("photos").join("skip1.bin").exists());
        assert!(!out.join("photos").join("skip2.bin").exists());

        srv.abort();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn apply_mtime_handles_overflow_without_panicking() {
        let path = std::env::temp_dir().join(format!("rlsend-mtime-{}.tmp", std::process::id()));
        std::fs::write(&path, b"x").unwrap();
        apply_mtime(&path, i64::MAX);
        apply_mtime(&path, -1);
        apply_mtime(&path, 0);
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn receiver_rejects_bad_hash_and_duplicate_ids_and_handles_conflicts() {
        let base = std::env::temp_dir().join(format!("rlsend-safety-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let out = base.join("out");
        std::fs::create_dir_all(&out).unwrap();

        let srv_id = generate_identity("srv").unwrap();
        let cli_id = generate_identity("cli").unwrap();
        let srv_fp = srv_id.fingerprint;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let srv = tokio::spawn(serve_on_listener(
            srv_id,
            ReceiveOptions {
                bind: addr.clone(),
                device_name: "srv".into(),
                out_dir: out.clone(),
                live_out_dir: None,
                conflict: ConflictPolicy::Overwrite,
                accept_all: true,
                trust_store: None,
                approve: None,
                events: None,
                on_control: None,
            },
            listener,
        ));

        // 1. Overwrite and Skip conflict policies.
        let src_file = base.join("conflict.txt");
        std::fs::write(&src_file, b"v1").unwrap();
        send_files(
            &cli_id,
            SendOptions {
                addr: addr.clone(),
                device_name: "cli".into(),
                paths: vec![src_file.clone()],
                streams: 1,
                compress: false,
                chunk_size: 1024,
                conflict: ConflictPolicy::Overwrite,
                pinned_fp: Some(srv_fp),
                max_bytes_per_sec: None,
                control: None,
                events: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(out.join("conflict.txt")).unwrap(), b"v1");

        std::fs::write(&src_file, b"v2-skip").unwrap();
        send_files(
            &cli_id,
            SendOptions {
                addr: addr.clone(),
                device_name: "cli".into(),
                paths: vec![src_file.clone()],
                streams: 1,
                compress: false,
                chunk_size: 1024,
                conflict: ConflictPolicy::Skip,
                pinned_fp: Some(srv_fp),
                max_bytes_per_sec: None,
                control: None,
                events: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(out.join("conflict.txt")).unwrap(), b"v1");

        std::fs::write(&src_file, b"v3-overwrite").unwrap();
        send_files(
            &cli_id,
            SendOptions {
                addr: addr.clone(),
                device_name: "cli".into(),
                paths: vec![src_file],
                streams: 1,
                compress: false,
                chunk_size: 1024,
                conflict: ConflictPolicy::Overwrite,
                pinned_fp: Some(srv_fp),
                max_bytes_per_sec: None,
                control: None,
                events: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(out.join("conflict.txt")).unwrap(), b"v3-overwrite");

        // 2. Duplicate file_id in an offer must be rejected.
        let (mut ctrl, _) = connect_tls(&addr, &cli_id, Some(srv_fp)).await.unwrap();
        write_frame(
            &mut ctrl,
            &Frame::Hello(Hello {
                version: PROTO_VERSION,
                device_name: "cli".into(),
                role: Role::Control,
                session_token: None,
            }),
        )
        .await
        .unwrap();
        write_frame(
            &mut ctrl,
            &Frame::Offer(Offer {
                files: vec![
                    FileMeta { id: 1, rel_path: "dup1.txt".into(), size: 4, mtime_secs: 0 },
                    FileMeta { id: 1, rel_path: "dup2.txt".into(), size: 4, mtime_secs: 0 },
                ],
                chunk_size: 1024,
                conflict: ConflictPolicy::Overwrite,
                progress_sync: false,
                chunk_batch: false,
                bundle_stream: false,
                bundle_files: 0,
                bundle_bytes: 0,
            }),
        )
        .await
        .unwrap();
        assert!(matches!(read_frame(&mut ctrl).await.unwrap(), Frame::Error(_)));

        // 3. Corrupted chunk BLAKE3 hash must be rejected and not create the final file.
        let (mut ctrl2, _) = connect_tls(&addr, &cli_id, Some(srv_fp)).await.unwrap();
        write_frame(
            &mut ctrl2,
            &Frame::Hello(Hello {
                version: PROTO_VERSION,
                device_name: "cli".into(),
                role: Role::Control,
                session_token: None,
            }),
        )
        .await
        .unwrap();
        write_frame(
            &mut ctrl2,
            &Frame::Offer(Offer {
                files: vec![FileMeta {
                    id: 1,
                    rel_path: "corrupt.bin".into(),
                    size: 5,
                    mtime_secs: i64::MAX,
                }],
                chunk_size: 1024,
                conflict: ConflictPolicy::Overwrite,
                progress_sync: false,
                chunk_batch: false,
                bundle_stream: false,
                bundle_files: 0,
                bundle_bytes: 0,
            }),
        )
        .await
        .unwrap();
        let Frame::OfferReply(reply) = read_frame(&mut ctrl2).await.unwrap() else {
            panic!("expected OfferReply");
        };
        assert!(reply.accepted);
        let token = reply.session_token.unwrap();
        let (mut ws, _) = connect_tls(&addr, &cli_id, Some(srv_fp)).await.unwrap();
        write_frame(
            &mut ws,
            &Frame::Hello(Hello {
                version: PROTO_VERSION,
                device_name: "cli".into(),
                role: Role::Worker,
                session_token: Some(token),
            }),
        )
        .await
        .unwrap();
        let good = b"hello";
        let mut bad_data = good.to_vec();
        bad_data[0] ^= 0xFF;
        write_frame(
            &mut ws,
            &Frame::Chunk(ChunkFrame {
                file_id: 1,
                chunk_idx: 0,
                raw_len: 5,
                compressed: false,
                hash: *blake3::hash(good).as_bytes(),
                data: bad_data,
            }),
        )
        .await
        .unwrap();
        // Server closes the worker stream on BLAKE3 failure.
        assert!(read_frame(&mut ws).await.is_err());
        assert!(!out.join("corrupt.bin").exists());

        srv.abort();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn completed_send_bytes_excludes_cancelled_files() {
        let base = std::env::temp_dir().join(format!("rlsend-cancel-bytes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("src");
        let out = base.join("out");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&out).unwrap();

        let keep = src.join("keep.bin");
        let skip = src.join("skip.bin");
        std::fs::write(&keep, vec![1u8; 2000]).unwrap();
        std::fs::write(&skip, vec![2u8; 5000]).unwrap();

        let srv_id = generate_identity("srv").unwrap();
        let cli_id = generate_identity("cli").unwrap();
        let srv_fp = srv_id.fingerprint;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let srv = tokio::spawn(serve_on_listener(
            srv_id,
            ReceiveOptions {
                bind: addr.clone(),
                device_name: "srv".into(),
                out_dir: out.clone(),
                live_out_dir: None,
                conflict: ConflictPolicy::Overwrite,
                accept_all: true,
                trust_store: None,
                approve: None,
                events: None,
                on_control: None,
            },
            listener,
        ));

        let ctrl = TransferControl::default();
        ctrl.cancel_rel_prefix("skip.bin");
        let (tx, mut rx) = mpsc::unbounded_channel();
        send_files(
            &cli_id,
            SendOptions {
                addr,
                device_name: "cli".into(),
                paths: vec![keep, skip],
                streams: 1,
                compress: false,
                chunk_size: 4096,
                conflict: ConflictPolicy::Overwrite,
                pinned_fp: Some(srv_fp),
                max_bytes_per_sec: None,
                control: Some(ctrl),
                events: Some(tx),
            },
        )
        .await
        .unwrap();

        let mut completed = None;
        while let Ok(ev) = rx.try_recv() {
            if let EngineEvent::Completed { files, bytes, .. } = ev {
                completed = Some((files, bytes));
            }
        }
        assert_eq!(completed, Some((1, 2000)));

        srv.abort();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn duplicate_chunk_and_pause_tracker() {
        let (pause_tx, pause_rx) = watch::channel(false);
        let mut tracker = ProgressTracker::new(
            TransferDirection::Send,
            "peer".into(),
            vec![(1, "a.bin".into(), 1000, false)],
            Some(pause_rx),
        );
        let t0 = tracker.started;
        pause_tx.send_replace(true);
        tracker.sync_pause(t0 + Duration::from_secs(10));
        pause_tx.send_replace(false);
        let active = tracker.active_elapsed(t0 + Duration::from_secs(20));
        assert!(active <= Duration::from_secs(11));
    }

    #[test]
    fn rolling_speed_and_remote_progress_sync() {
        let mut tracker = ProgressTracker::new(
            TransferDirection::Send,
            "peer".into(),
            vec![(1, "a.bin".into(), 10_000, false)],
            None,
        );
        let t0 = tracker.started;
        tracker.samples.clear();
        tracker.samples.push_back((t0, 0));
        tracker.done_bytes = 2_000;
        let bps = tracker.rolling_speed(t0 + Duration::from_secs(1));
        assert!((1900..=2100).contains(&bps), "expected ~2000 B/s, got {bps}");

        let (tx, mut rx) = mpsc::unbounded_channel();
        assert!(!tracker.apply_remote_progress(ProgressSync {
            done_bytes: 1_500,
            bytes_per_sec: 1_234,
            eta_secs: Some(7),
            paused: false,
        }));
        tracker.maybe_emit(&tx, true);
        let Some(EngineEvent::Progress {
            done_bytes,
            bytes_per_sec,
            eta_secs,
            paused,
            ..
        }) = rx.try_recv().ok()
        else {
            panic!("expected Progress event");
        };
        assert_eq!(done_bytes, 1_500);
        assert_eq!(bytes_per_sec, 1_234);
        assert_eq!(eta_secs, Some(7));
        assert!(!paused);

        assert!(tracker.apply_remote_progress(ProgressSync {
            done_bytes: 1_500,
            bytes_per_sec: 1_234,
            eta_secs: Some(7),
            paused: true,
        }));
        tracker.maybe_emit(&tx, true);
        let Some(EngineEvent::Progress {
            bytes_per_sec,
            eta_secs,
            paused,
            ..
        }) = rx.try_recv().ok()
        else {
            panic!("expected paused Progress event");
        };
        assert_eq!(bytes_per_sec, 0);
        assert_eq!(eta_secs, None);
        assert!(paused);
    }

    #[test]
    fn thousand_small_files_do_not_spam_progress_events() {
        let entries: Vec<_> = (1..=1000u32)
            .map(|i| (i, format!("photos/f_{i}.jpg"), 4096u64, false))
            .collect();
        let mut tracker =
            ProgressTracker::new(TransferDirection::Send, "peer".into(), entries, None);
        let (tx, mut rx) = mpsc::unbounded_channel();
        for i in 1..=1000u32 {
            let force = tracker.record_chunk(i, 4096, true);
            tracker.maybe_emit(&tx, force);
        }
        let mut emitted = 0usize;
        while rx.try_recv().is_ok() {
            emitted += 1;
        }
        assert!(
            emitted <= 3,
            "expected throttled emits for 1000 rapid files, got {emitted}"
        );
    }

    #[test]
    fn atomic_replace_preserves_dest_on_missing_tmp() {
        let dir = std::env::temp_dir().join(format!("rlsend-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("data.txt");
        let missing = dir.join("missing.tmp");
        std::fs::write(&dest, b"keep-me").unwrap();
        assert!(atomic_replace(&missing, &dest).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"keep-me");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn duplicate_single_chunk_preserves_data_and_mtime() {
        let base = std::env::temp_dir().join(format!("rlsend-dupsingle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let out = base.join("out");
        std::fs::create_dir_all(&out).unwrap();

        let srv_id = generate_identity("srv").unwrap();
        let cli_id = generate_identity("cli").unwrap();
        let srv_fp = srv_id.fingerprint;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let srv = tokio::spawn(serve_on_listener(
            srv_id,
            ReceiveOptions {
                bind: addr.clone(),
                device_name: "srv".into(),
                out_dir: out.clone(),
                live_out_dir: None,
                conflict: ConflictPolicy::Overwrite,
                accept_all: true,
                trust_store: None,
                approve: None,
                events: None,
                on_control: None,
            },
            listener,
        ));

        let payload = b"single-chunk-payload".to_vec();
        let expected_mtime = 1_700_000_000i64;
        let hash = *blake3::hash(&payload).as_bytes();

        let (mut ctrl, _) = connect_tls(&addr, &cli_id, Some(srv_fp)).await.unwrap();
        write_frame(
            &mut ctrl,
            &Frame::Hello(Hello {
                version: PROTO_VERSION,
                device_name: "cli".into(),
                role: Role::Control,
                session_token: None,
            }),
        )
        .await
        .unwrap();
        write_frame(
            &mut ctrl,
            &Frame::Offer(Offer {
                files: vec![FileMeta {
                    id: 1,
                    rel_path: "once.bin".into(),
                    size: payload.len() as u64,
                    mtime_secs: expected_mtime,
                }],
                chunk_size: 4096,
                conflict: ConflictPolicy::Overwrite,
                progress_sync: false,
                chunk_batch: false,
                bundle_stream: false,
                bundle_files: 0,
                bundle_bytes: 0,
            }),
        )
        .await
        .unwrap();
        let Frame::OfferReply(reply) = read_frame(&mut ctrl).await.unwrap() else {
            panic!("expected OfferReply");
        };
        let token = reply.session_token.unwrap();

        // Send duplicate chunk 0 concurrently across two worker streams.
        let mut workers = Vec::new();
        for _ in 0..2 {
            let cli_id = cli_id.clone();
            let addr = addr.clone();
            let token = token.clone();
            let data = payload.clone();
            workers.push(tokio::spawn(async move {
                let (mut ws, _) = connect_tls(&addr, &cli_id, Some(srv_fp)).await.unwrap();
                write_frame(
                    &mut ws,
                    &Frame::Hello(Hello {
                        version: PROTO_VERSION,
                        device_name: "cli".into(),
                        role: Role::Worker,
                        session_token: Some(token),
                    }),
                )
                .await
                .unwrap();
                write_frame(
                    &mut ws,
                    &Frame::Chunk(ChunkFrame {
                        file_id: 1,
                        chunk_idx: 0,
                        raw_len: data.len() as u32,
                        compressed: false,
                        hash,
                        data,
                    }),
                )
                .await
                .unwrap();
                write_frame(
                    &mut ws,
                    &Frame::Done(Done {
                        ok: true,
                        message: None,
                    }),
                )
                .await
                .unwrap();
                assert!(matches!(read_frame(&mut ws).await.unwrap(), Frame::Done(d) if d.ok));
            }));
        }
        for w in workers {
            w.await.unwrap();
        }
        write_frame(
            &mut ctrl,
            &Frame::Done(Done {
                ok: true,
                message: None,
            }),
        )
        .await
        .unwrap();
        assert!(matches!(read_frame(&mut ctrl).await.unwrap(), Frame::Done(d) if d.ok));

        let final_path = out.join("once.bin");
        assert_eq!(std::fs::read(&final_path).unwrap(), payload);
        let got_mtime = std::fs::metadata(&final_path)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert_eq!(got_mtime, expected_mtime);

        srv.abort();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn streaming_bundle_transfers_many_small_files_with_nested_dirs() {
        let base = std::env::temp_dir().join(format!("rlsend-bundle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("bundle_src");
        let sub = src.join("nested");
        let out = base.join("out");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&out).unwrap();

        for i in 0..32u32 {
            let dir = if i % 2 == 0 { &src } else { &sub };
            let data = if i == 0 {
                Vec::new()
            } else {
                format!("file-{i}-hello-bundle! ").repeat(10).into_bytes()
            };
            std::fs::write(dir.join(format!("item_{i:02}.txt")), data).unwrap();
        }

        let srv_id = generate_identity("srv").unwrap();
        let cli_id = generate_identity("cli").unwrap();
        let srv_fp = srv_id.fingerprint;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let srv = tokio::spawn(serve_on_listener(
            srv_id,
            ReceiveOptions {
                bind: addr.clone(),
                device_name: "srv".into(),
                out_dir: out.clone(),
                live_out_dir: None,
                conflict: ConflictPolicy::Overwrite,
                accept_all: true,
                trust_store: None,
                approve: None,
                events: None,
                on_control: None,
            },
            listener,
        ));

        let stats = send_files(
            &cli_id,
            SendOptions {
                addr,
                device_name: "cli".into(),
                paths: vec![src],
                streams: 4,
                compress: true,
                chunk_size: 4 * 1024 * 1024,
                conflict: ConflictPolicy::Overwrite,
                pinned_fp: Some(srv_fp),
                max_bytes_per_sec: None,
                control: None,
                events: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(stats.files, 32);
        assert!(stats.bytes_sent < stats.bytes_raw, "expected cross-file zstd savings");
        assert_eq!(std::fs::read(out.join("bundle_src/item_00.txt")).unwrap(), b"");
        for i in 1..32u32 {
            let p = if i % 2 == 0 {
                out.join(format!("bundle_src/item_{i:02}.txt"))
            } else {
                out.join(format!("bundle_src/nested/item_{i:02}.txt"))
            };
            let expected = format!("file-{i}-hello-bundle! ").repeat(10).into_bytes();
            assert_eq!(std::fs::read(p).unwrap(), expected);
        }

        srv.abort();
        let _ = std::fs::remove_dir_all(&base);
    }
}
