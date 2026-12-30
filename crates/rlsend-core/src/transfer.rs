use crate::identity::{
    DeviceIdentity, client_config, hex_encode, peer_fingerprint, server_config,
};
use crate::path_safe::{atomic_replace, ensure_no_symlink_under, sanitize_rel_path};
use crate::trust::TrustStore;
use anyhow::{Context, Result, bail};
use ring::rand::{SecureRandom, SystemRandom};
use rlsend_proto::{
    ChunkFrame, ConflictPolicy, DEFAULT_CHUNK_SIZE, Done, FileMeta, FileResume, Frame, Hello,
    Offer, OfferReply, PROTO_VERSION, Role, compress_ranges, range_contains, read_frame,
    write_frame,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::fs::{self, File, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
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
const FRAME_READ_TIMEOUT: Duration = Duration::from_secs(60);
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_CONCURRENT_CONNS: usize = 64;
const COMPRESS_RETRY_INTERVAL: u32 = 16;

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
    pause_rx: Option<watch::Receiver<bool>>,
    last_emit: Instant,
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
        Self {
            direction,
            peer_name,
            started: now,
            paused_at: None,
            paused_total: Duration::ZERO,
            pause_rx,
            last_emit: now - PROGRESS_EMIT_INTERVAL,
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

    fn record_chunk(&mut self, file_id: u32, delta_bytes: u64, completed_file: bool) -> bool {
        if self.cancelled.contains(&file_id) {
            return false;
        }
        let mut just_completed = false;
        if let Some(fp) = self.files.get_mut(&file_id) {
            fp.done_bytes = fp.done_bytes.saturating_add(delta_bytes).min(fp.total_bytes);
            if (completed_file || fp.done_bytes >= fp.total_bytes) && !fp.completed {
                fp.completed = true;
                fp.done_bytes = fp.total_bytes;
                self.done_files += 1;
                just_completed = true;
            }
        }
        self.done_bytes = self.done_bytes.saturating_add(delta_bytes).min(self.total_bytes);
        just_completed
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
        let secs = self.active_elapsed(now).as_secs_f64().max(0.001);
        let bytes_per_sec = (self.done_bytes as f64 / secs) as u64;
        let remaining = self.total_bytes.saturating_sub(self.done_bytes);
        let eta_secs = if remaining == 0 {
            Some(0)
        } else if bytes_per_sec > 0 {
            Some(remaining.div_ceil(bytes_per_sec))
        } else {
            None
        };
        let files: Vec<FileProgress> = self
            .order
            .iter()
            .filter_map(|id| self.files.get(id).cloned())
            .collect();
        let _ = tx.send(EngineEvent::Progress {
            direction: self.direction.clone(),
            peer_name: self.peer_name.clone(),
            done_bytes: self.done_bytes,
            total_bytes: self.total_bytes,
            done_files: self.done_files,
            total_files: self.order.len().saturating_sub(self.cancelled.len()),
            bytes_per_sec,
            eta_secs,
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
    cancelled_files: Arc<std::sync::Mutex<HashSet<u32>>>,
    cancelled_prefixes: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Default for TransferControl {
    fn default() -> Self {
        let (pause_tx, _) = watch::channel(false);
        let (cancel_tx, _) = watch::channel(false);
        Self {
            pause_tx,
            cancel_tx,
            cancelled_files: Arc::new(std::sync::Mutex::new(HashSet::new())),
            cancelled_prefixes: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }
}

impl TransferControl {
    pub fn set_paused(&self, paused: bool) {
        self.pause_tx.send_replace(paused);
    }

    pub fn cancel(&self) {
        self.cancel_tx.send_replace(true);
    }

    pub fn cancel_file_id(&self, file_id: u32) {
        self.cancelled_files.lock().unwrap().insert(file_id);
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
    file: Option<File>,
    completed: HashSet<u32>,
    dirty_chunks: u32,
    last_persist: Instant,
    finalized: bool,
    cancelled: bool,
}

struct ActiveSession {
    peer_fp: [u8; 32],
    token: String,
    chunk_size: u32,
    files: HashMap<u32, Arc<Mutex<FileRecvState>>>,
    progress: Option<Arc<Mutex<ProgressTracker>>>,
    events: Option<mpsc::UnboundedSender<EngineEvent>>,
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

async fn read_frame_timed<R: tokio::io::AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Frame> {
    match tokio::time::timeout(FRAME_READ_TIMEOUT, read_frame(r)).await {
        Ok(res) => res,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "timed out waiting for frame",
        )),
    }
}

async fn atomic_replace_async(tmp: PathBuf, dest: PathBuf) -> Result<()> {
    tokio::task::spawn_blocking(move || atomic_replace(&tmp, &dest))
        .await
        .context("atomic replace task failed")?
}

fn check_no_symlink_file(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            bail!("symlink rejected in destination path: {}", path.display());
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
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

fn mtime_secs(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Iteratively collect files from explicit file or directory paths, preserving relative names.
/// Symlinks are skipped to avoid escaping the selected root.
pub fn collect_files(inputs: &[PathBuf]) -> Result<Vec<(FileMeta, PathBuf)>> {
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
                    mtime_secs: mtime_secs(input),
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
                        sanitize_rel_path(&rel)?;
                        out.push((
                            FileMeta {
                                id: next_id,
                                rel_path: rel,
                                size: em.len(),
                                mtime_secs: mtime_secs(&p),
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
    let items = collect_files(&opts.paths)?;
    if items.is_empty() {
        bail!("no files found to send");
    }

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

    let metas: Vec<FileMeta> = items.iter().map(|(m, _)| m.clone()).collect();
    write_frame(
        &mut ctrl,
        &Frame::Offer(Offer {
            files: metas,
            chunk_size,
            conflict: opts.conflict,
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
    let session_token = reply
        .session_token
        .context("missing session_token in OfferReply")?;

    let resume_map: HashMap<u32, FileResume> =
        reply.resume.into_iter().map(|r| (r.id, r)).collect();

    let mut queue = VecDeque::new();
    let mut stats = SendStats {
        files: items.len(),
        ..Default::default()
    };
    let mut tracker_entries = Vec::with_capacity(items.len());
    let mut remaining_chunks_per_file: HashMap<u32, usize> = HashMap::new();
    let mut file_rel_paths: HashMap<u32, String> = HashMap::with_capacity(items.len());
    let mut file_raw_bytes: HashMap<u32, u64> = HashMap::with_capacity(items.len());

    for (meta, path) in &items {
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

    let mut cancelled_count = 0usize;
    let mut cancelled_raw_bytes = 0u64;
    if !queue.is_empty() {
        let worker_count = opts.streams.max(1).min(queue.len());
        let pause_rx = opts.control.as_ref().map(|c| c.pause_tx.subscribe());
        let tracker = opts.events.as_ref().map(|tx| {
            let mut t = ProgressTracker::new(
                TransferDirection::Send,
                opts.addr.clone(),
                tracker_entries,
                pause_rx,
            );
            t.maybe_emit(tx, true);
            Arc::new(Mutex::new(t))
        });
        let remaining_chunks = Arc::new(Mutex::new(remaining_chunks_per_file));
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
                let mut open_files: HashMap<u32, File> = HashMap::new();
                let mut compress_backoff: HashMap<u32, u32> = HashMap::new();
                loop {
                    if let Some(ctrl) = &control {
                        ctrl.wait_gate().await?;
                    }
                    let job = queue.lock().await.pop_front();
                    let Some((file_id, path, chunk_idx, raw_len)) = job else {
                        break;
                    };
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
                    let f = match open_files.get_mut(&file_id) {
                        Some(existing) => existing,
                        None => {
                            let mut opened = File::open(&path)
                                .await
                                .with_context(|| format!("open {}", path.display()))?;
                            opened.set_max_buf_size(chunk_size as usize);
                            open_files.entry(file_id).or_insert(opened)
                        }
                    };
                    f.seek(SeekFrom::Start(chunk_idx as u64 * chunk_size as u64))
                        .await?;
                    let mut raw = vec![0u8; raw_len as usize];
                    f.read_exact(&mut raw).await?;
                    let skip_attempt = match compress_backoff.get_mut(&file_id) {
                        Some(rem) if *rem > 0 => {
                            *rem -= 1;
                            true
                        }
                        _ => false,
                    };
                    let try_compress = compress && !is_incompressible(&path) && !skip_attempt;
                    // Offload CPU-heavy hashing and compression so Tokio async workers stay free for discovery & UI.
                    let (hash, data, compressed, stop_compress) =
                        tokio::task::spawn_blocking(move || {
                            let hash = *blake3::hash(&raw).as_bytes();
                            if try_compress {
                                match zstd::bulk::compress(&raw, 1) {
                                    Ok(z) if z.len() < raw.len() * 19 / 20 => {
                                        (hash, z, true, false)
                                    }
                                    _ => (hash, raw, false, true),
                                }
                            } else {
                                (hash, raw, false, false)
                            }
                        })
                        .await
                        .context("chunk hash/compress task failed")?;
                    if stop_compress {
                        // Back off for several chunks on incompressible data, then retry for mixed files.
                        compress_backoff.insert(file_id, COMPRESS_RETRY_INTERVAL - 1);
                    } else if try_compress {
                        compress_backoff.remove(&file_id);
                    }
                    if let Some(lim) = &limiter {
                        lim.acquire(data.len() as u64).await;
                    }
                    bytes_sent += data.len() as u64;
                    write_frame(
                        &mut ws,
                        &Frame::Chunk(ChunkFrame {
                            file_id,
                            chunk_idx,
                            raw_len,
                            compressed,
                            hash,
                            data,
                        }),
                    )
                    .await?;
                    let file_done = {
                        let mut map = remaining_chunks.lock().await;
                        if let Some(rem) = map.get_mut(&file_id) {
                            *rem = rem.saturating_sub(1);
                            *rem == 0
                        } else {
                            false
                        }
                    };
                    if let (Some(tx), Some(tracker)) = (&events, &tracker) {
                        let mut t = tracker.lock().await;
                        let force = t.record_chunk(file_id, raw_len as u64, file_done);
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
        for h in handles {
            stats.bytes_sent += h.await.context("worker panicked")??;
        }
        let cancelled_ids = notified_cancelled.lock().await;
        cancelled_count = cancelled_ids.len();
        cancelled_raw_bytes = cancelled_ids
            .iter()
            .filter_map(|id| file_raw_bytes.get(id))
            .copied()
            .sum();
    }

    write_frame(
        &mut ctrl,
        &Frame::Done(Done {
            ok: true,
            message: None,
        }),
    )
    .await?;
    match read_frame(&mut ctrl).await? {
        Frame::Done(d) if d.ok => {
            stats.elapsed = started.elapsed();
            if let Some(tx) = &opts.events {
                let _ = tx.send(EngineEvent::Completed {
                    direction: TransferDirection::Send,
                    peer_name: opts.addr.clone(),
                    files: stats.files.saturating_sub(cancelled_count),
                    bytes: stats.bytes_raw.saturating_sub(cancelled_raw_bytes),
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
            let file_names: Vec<String> = offer.files.iter().map(|f| f.rel_path.clone()).collect();
            let offer_bytes: u64 = offer.files.iter().map(|f| f.size).sum();
            let offer_count = offer.files.len();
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
                if let Err(e) = ensure_no_symlink_under(&out_dir, &rel) {
                    let msg = format!("{e:#}");
                    let _ = write_frame(&mut stream, &Frame::Error(msg.clone())).await;
                    bail!(msg);
                }
                let mut final_path = out_dir.join(&rel);
                if let Some(parent) = final_path.parent() {
                    fs::create_dir_all(parent).await?;
                }

                let mut overwrite = false;
                let conflict_exists = final_path.exists()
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
                if let Err(e) = check_no_symlink_file(&part_path)
                    .and_then(|_| check_no_symlink_file(&state_path))
                {
                    let msg = format!("{e:#}");
                    let _ = write_frame(&mut stream, &Frame::Error(msg.clone())).await;
                    bail!(msg);
                }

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
                if part_path.exists() && state_path.exists() {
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

                let mut file = OpenOptions::new()
                    .create(true)
                    .write(true)
                    .read(true)
                    .open(&part_path)
                    .await?;
                file.set_max_buf_size(offer.chunk_size as usize);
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
                    file: Some(file),
                    completed,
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

            let progress = opts.events.as_ref().map(|tx| {
                let mut t = ProgressTracker::new(
                    TransferDirection::Receive,
                    peer_name.clone(),
                    recv_tracker_entries,
                    None,
                );
                t.maybe_emit(tx, true);
                Arc::new(Mutex::new(t))
            });

            let token = random_token_hex()?;
            let session = Arc::new(ActiveSession {
                peer_fp,
                token: token.clone(),
                chunk_size: offer.chunk_size,
                files: file_states,
                progress,
                events: opts.events.clone(),
            });
            sessions.lock().await.insert(token.clone(), session.clone());

            write_frame(
                &mut stream,
                &Frame::OfferReply(OfferReply {
                    accepted: true,
                    reason: None,
                    session_token: Some(token.clone()),
                    resume: resume_out,
                }),
            )
            .await?;

            let res = match read_frame_timed(&mut stream).await {
                Ok(Frame::Done(d)) if d.ok => {
                    let mut missing = 0usize;
                    let mut cancelled_count = 0usize;
                    let mut cancelled_bytes = 0u64;
                    for f in session.files.values() {
                        let st = f.lock().await;
                        if st.cancelled {
                            cancelled_count += 1;
                            cancelled_bytes = cancelled_bytes.saturating_add(st.size);
                        } else if !st.finalized {
                            missing += 1;
                        }
                    }
                    if missing == 0 {
                        if let Some(tx) = &opts.events {
                            let _ = tx.send(EngineEvent::Completed {
                                direction: TransferDirection::Receive,
                                peer_name: peer_name.clone(),
                                files: offer_count.saturating_sub(cancelled_count),
                                bytes: offer_bytes.saturating_sub(cancelled_bytes),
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
            if let Err(ref e) = res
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
        let frame = match read_frame_timed(&mut stream).await {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e.into()),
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
        let Frame::Chunk(chunk) = frame else {
            bail!("expected Chunk on worker stream, got {frame:?}");
        };
        if chunk.raw_len > session.chunk_size {
            bail!("chunk raw_len exceeds negotiated chunk_size");
        }
        let file_arc = session
            .files
            .get(&chunk.file_id)
            .cloned()
            .context("unknown file_id in chunk")?;

        let expected_hash = chunk.hash;
        let expected_raw_len = chunk.raw_len as usize;
        let is_compressed = chunk.compressed;
        let chunk_data = chunk.data;
        let chunk_file_id = chunk.file_id;
        let chunk_idx = chunk.chunk_idx;
        let raw = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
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
        })
        .await
        .context("chunk verify task failed")??;

        let mut st = file_arc.lock().await;
        if st.finalized || st.cancelled {
            continue;
        }
        let expected = chunk_expected_len(st.size, session.chunk_size, chunk.chunk_idx)
            .context("chunk_idx out of range")?;
        if expected != chunk.raw_len {
            bail!("unexpected chunk size for file {} chunk {}", chunk.file_id, chunk.chunk_idx);
        }
        if st.completed.contains(&chunk.chunk_idx) {
            continue;
        }
        let offset = chunk.chunk_idx as u64 * session.chunk_size as u64;
        let f = st.file.as_mut().context("part file already closed")?;
        f.seek(SeekFrom::Start(offset)).await?;
        f.write_all(&raw).await?;
        st.completed.insert(chunk.chunk_idx);
        st.dirty_chunks += 1;

        let file_finalized = if st.completed.len() as u32 == st.total_chunks {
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
        if let (Some(tx), Some(tracker)) = (&session.events, &session.progress) {
            let mut t = tracker.lock().await;
            let force = t.record_chunk(chunk.file_id, chunk.raw_len as u64, file_finalized);
            t.maybe_emit(tx, force);
        }
    }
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
    st.dirty_chunks = 0;
    st.last_persist = Instant::now();
    Ok(())
}

async fn finalize_file(st: &mut FileRecvState) -> Result<()> {
    if let Some(mut f) = st.file.take() {
        f.set_len(st.size).await?;
        f.flush().await?;
        f.sync_all().await?;
    }
    if st.overwrite {
        atomic_replace_async(st.part_path.clone(), st.final_path.clone()).await?;
    } else {
        fs::rename(&st.part_path, &st.final_path).await?;
    }
    let _ = fs::remove_file(&st.state_path).await;
    apply_mtime(&st.final_path, st.mtime_secs);
    st.finalized = true;
    Ok(())
}

fn apply_mtime(path: &Path, secs: i64) {
    if secs <= 0 {
        return;
    }
    let Some(t) = UNIX_EPOCH.checked_add(Duration::from_secs(secs as u64)) else {
        return;
    };
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = f.set_modified(t);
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
}
