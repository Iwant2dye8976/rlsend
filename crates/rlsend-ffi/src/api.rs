use anyhow::{Context, Result, bail};
use rlsend_core::discovery::{
    DiscoveryHandle, encode_pairing_uri, local_lan_ips, parse_pairing_uri,
};
use rlsend_core::identity::{DeviceIdentity, hex_encode, load_or_create_identity, parse_hex_32};
use rlsend_core::transfer::{
    ApprovalFn, EngineEvent, IncomingDecision, ReceiveOptions, SendOptions, TransferControl,
    TransferDirection, send_files, send_text, serve,
};
use rlsend_core::trust::TrustStore;
use rlsend_proto::{ConflictPolicy, DEFAULT_CHUNK_SIZE};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, oneshot};

#[flutter_rust_bridge::frb(init)]
pub fn init_app() {
    flutter_rust_bridge::setup_default_user_utils();
}

#[derive(Debug, Clone)]
pub struct PeerView {
    pub fingerprint: String,
    pub name: String,
    pub ip: String,
    pub port: u16,
    pub source: String,
    pub trusted: bool,
}

#[derive(Debug, Clone)]
pub struct TrustedPeerView {
    pub fingerprint: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct IncomingOfferView {
    pub id: String,
    pub peer_name: String,
    pub peer_fp: String,
    pub files: Vec<String>,
    pub total_bytes: u64,
    pub text: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FileProgressView {
    pub rel_path: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub completed: bool,
}

#[derive(Debug, Clone)]
pub struct ProgressView {
    pub direction: String,
    pub peer_name: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub done_files: u32,
    pub total_files: u32,
    pub bytes_per_sec: u64,
    pub eta_secs: Option<u64>,
    pub paused: bool,
    pub files: Vec<FileProgressView>,
}

#[derive(Debug, Clone)]
pub struct TextMessageView {
    pub peer_name: String,
    pub peer_fp: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct SettingsView {
    pub device_name: String,
    pub out_dir: String,
    pub conflict: String,
    pub streams: u32,
    pub compress: bool,
    pub max_kbps: u64,
}

#[derive(Debug, Clone)]
pub struct PairTarget {
    pub ip: String,
    pub port: u16,
    pub fingerprint: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct EngineSnapshot {
    pub ready: bool,
    pub port: u16,
    pub fingerprint: String,
    pub pairing_uri: String,
    pub lan_ips: Vec<String>,
    pub settings: SettingsView,
    pub peers: Vec<PeerView>,
    pub trusted_peers: Vec<TrustedPeerView>,
    pub incoming_offers: Vec<IncomingOfferView>,
    /// Legacy single-slot progress (`send_progress` preferred over `recv_progress`).
    pub progress: Option<ProgressView>,
    pub texts: Vec<TextMessageView>,
    pub last_status: Option<String>,
    pub last_error: Option<String>,
}

struct SharedState {
    settings: SettingsView,
    incoming: Vec<IncomingOfferView>,
    pending: HashMap<String, oneshot::Sender<IncomingDecision>>,
    send_progress: Option<ProgressView>,
    recv_progress: Option<ProgressView>,
    texts: Vec<TextMessageView>,
    last_status: Option<String>,
    last_error: Option<String>,
    send_control: Option<TransferControl>,
    recv_control: Option<TransferControl>,
    next_excludes: Vec<PathBuf>,
    strip_exif: bool,
    recv_completed_seq: u64,
    last_received_path: Option<String>,
}

struct Engine {
    rt: Runtime,
    id: DeviceIdentity,
    trust: TrustStore,
    port: u16,
    settings_path: PathBuf,
    live_out_dir: Arc<std::sync::RwLock<PathBuf>>,
    evt_tx: mpsc::UnboundedSender<EngineEvent>,
    discovery: Mutex<Option<DiscoveryHandle>>,
    lan_ips_cache: Mutex<(std::time::Instant, Vec<String>)>,
    shared: Arc<Mutex<SharedState>>,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

fn normalize_conflict(s: &str) -> &'static str {
    match s.trim().to_ascii_lowercase().as_str() {
        "overwrite" => "overwrite",
        "skip" => "skip",
        "ask" => "ask",
        _ => "rename",
    }
}

fn load_settings(path: &std::path::Path, default_name: &str, default_out_dir: &str) -> SettingsView {
    let mut s = SettingsView {
        device_name: default_name.to_string(),
        out_dir: default_out_dir.to_string(),
        conflict: "rename".into(),
        streams: 4,
        compress: true,
        max_kbps: 0,
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return s;
    };
    for line in raw.trim_start_matches('\u{feff}').lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let val = v.trim();
        match k.trim() {
            "device_name" if !val.is_empty() => s.device_name = val.to_string(),
            "out_dir" if !val.is_empty() => s.out_dir = val.to_string(),
            "conflict" => s.conflict = normalize_conflict(val).into(),
            "streams" => {
                if let Ok(n) = val.parse::<u32>() {
                    s.streams = n.clamp(1, 16);
                }
            }
            "compress" => {
                if let Ok(b) = val.parse::<bool>() {
                    s.compress = b;
                }
            }
            "max_kbps" => {
                if let Ok(n) = val.parse::<u64>() {
                    s.max_kbps = n;
                }
            }
            _ => {}
        }
    }
    s
}

fn save_settings(path: &std::path::Path, s: &SettingsView) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).context("create settings directory")?;
    }
    let body = format!(
        "device_name={}\nout_dir={}\nconflict={}\nstreams={}\ncompress={}\nmax_kbps={}\n",
        s.device_name.replace(['\r', '\n'], " "),
        s.out_dir.replace(['\r', '\n'], " "),
        normalize_conflict(&s.conflict),
        s.streams.clamp(1, 16),
        s.compress,
        s.max_kbps
    );
    let tmp = path.with_extension("conf.tmp");
    std::fs::write(&tmp, body).with_context(|| format!("write {}", tmp.display()))?;
    rlsend_core::path_safe::atomic_replace(&tmp, path)
        .with_context(|| format!("replace {}", path.display()))?;
    Ok(())
}

fn parse_conflict(s: &str) -> ConflictPolicy {
    match s.to_ascii_lowercase().as_str() {
        "overwrite" => ConflictPolicy::Overwrite,
        "skip" => ConflictPolicy::Skip,
        "ask" => ConflictPolicy::Ask,
        _ => ConflictPolicy::Rename,
    }
}

fn empty_snapshot() -> EngineSnapshot {
    EngineSnapshot {
        ready: false,
        port: 0,
        fingerprint: String::new(),
        pairing_uri: String::new(),
        lan_ips: Vec::new(),
        settings: SettingsView {
            device_name: "rlsend".into(),
            out_dir: String::new(),
            conflict: "rename".into(),
            streams: 4,
            compress: true,
            max_kbps: 0,
        },
        peers: Vec::new(),
        trusted_peers: Vec::new(),
        incoming_offers: Vec::new(),
        progress: None,
        texts: Vec::new(),
        last_status: None,
        last_error: None,
    }
}

fn cached_lan_ips(engine: &Engine) -> Vec<String> {
    let mut cache = engine.lan_ips_cache.lock().unwrap();
    if cache.0.elapsed() >= std::time::Duration::from_secs(2) || cache.1.is_empty() {
        cache.1 = local_lan_ips().into_iter().map(|ip| ip.to_string()).collect();
        cache.0 = std::time::Instant::now();
    }
    cache.1.clone()
}

fn build_snapshot(engine: &Engine) -> EngineSnapshot {
    let lan_ips = cached_lan_ips(engine);
    let fp_hex = hex_encode(&engine.id.fingerprint);
    let mut st = engine.shared.lock().unwrap();
    // Prune offers whose receiver task timed out or disconnected before the user responded.
    let closed_ids: Vec<String> = st
        .pending
        .iter()
        .filter(|(_, tx)| tx.is_closed())
        .map(|(id, _)| id.clone())
        .collect();
    if !closed_ids.is_empty() {
        for id in &closed_ids {
            st.pending.remove(id);
        }
        st.incoming.retain(|o| !closed_ids.contains(&o.id));
    }
    let pairing_uri = encode_pairing_uri(
        lan_ips.first().map(|s| s.as_str()).unwrap_or("127.0.0.1"),
        engine.port,
        &fp_hex,
        &st.settings.device_name,
    );
    let trusted_list = engine.trust.list();
    let peers = engine
        .discovery
        .lock()
        .unwrap()
        .as_ref()
        .map(|d| {
            d.peers()
                .into_iter()
                .map(|p| {
                    let trusted = trusted_list.iter().any(|t| t.fingerprint == p.fingerprint);
                    PeerView {
                        fingerprint: p.fingerprint,
                        name: p.name,
                        ip: p.ip,
                        port: p.port,
                        source: p.source,
                        trusted,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let trusted_peers = trusted_list
        .into_iter()
        .map(|t| TrustedPeerView {
            fingerprint: t.fingerprint,
            name: t.name,
        })
        .collect();
    EngineSnapshot {
        ready: true,
        port: engine.port,
        fingerprint: fp_hex,
        pairing_uri,
        lan_ips,
        settings: st.settings.clone(),
        peers,
        trusted_peers,
        incoming_offers: st.incoming.clone(),
        progress: st
            .send_progress
            .clone()
            .or_else(|| st.recv_progress.clone()),
        texts: st.texts.clone(),
        last_status: st.last_status.clone(),
        last_error: st.last_error.clone(),
    }
}

pub fn init_engine(
    config_dir: String,
    device_name: String,
    out_dir: String,
    port: u16,
) -> Result<EngineSnapshot> {
    if let Some(existing) = ENGINE.get() {
        return Ok(build_snapshot(existing));
    }

    let cfg_path = PathBuf::from(&config_dir);
    let settings_path = cfg_path.join("settings.conf");
    let initial_settings = load_settings(&settings_path, &device_name, &out_dir);
    let id = load_or_create_identity(&cfg_path, &initial_settings.device_name)?;
    let trust = TrustStore::load(&cfg_path)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("start tokio runtime")?;

    let shared = Arc::new(Mutex::new(SharedState {
        settings: initial_settings.clone(),
        incoming: Vec::new(),
        pending: HashMap::new(),
        send_progress: None,
        recv_progress: None,
        texts: Vec::new(),
        last_status: Some(format!("Listening on port {port}")),
        last_error: None,
        send_control: None,
        recv_control: None,
        next_excludes: Vec::new(),
        strip_exif: false,
        recv_completed_seq: 0,
        last_received_path: None,
    }));
    let next_offer = Arc::new(AtomicU64::new(1));

    let (evt_tx, mut evt_rx) = mpsc::unbounded_channel::<EngineEvent>();
    let evt_shared = shared.clone();
    rt.spawn(async move {
        while let Some(ev) = evt_rx.recv().await {
            let mut st = evt_shared.lock().unwrap();
            match ev {
                EngineEvent::Progress {
                    direction,
                    peer_name,
                    done_bytes,
                    total_bytes,
                    done_files,
                    total_files,
                    bytes_per_sec,
                    eta_secs,
                    paused,
                    files,
                } => {
                    if matches!(direction, TransferDirection::Send) && st.send_control.is_none() {
                        continue;
                    }
                    let slot = match direction {
                        TransferDirection::Send => &mut st.send_progress,
                        TransferDirection::Receive => &mut st.recv_progress,
                    };
                    *slot = Some(ProgressView {
                        direction: match direction {
                            TransferDirection::Send => "send".into(),
                            TransferDirection::Receive => "receive".into(),
                        },
                        peer_name,
                        done_bytes,
                        total_bytes,
                        done_files: done_files as u32,
                        total_files: total_files as u32,
                        bytes_per_sec: if paused { 0 } else { bytes_per_sec },
                        eta_secs: if paused { None } else { eta_secs },
                        paused,
                        files: files
                            .into_iter()
                            .map(|f| FileProgressView {
                                rel_path: f.rel_path,
                                done_bytes: f.done_bytes,
                                total_bytes: f.total_bytes,
                                completed: f.completed,
                            })
                            .collect(),
                    });
                }
                EngineEvent::TextReceived {
                    peer_name,
                    peer_fp,
                    text,
                } => {
                    st.texts.insert(
                        0,
                        TextMessageView {
                            peer_name: peer_name.clone(),
                            peer_fp,
                            text,
                        },
                    );
                    st.texts.truncate(50);
                    st.last_status = Some(format!("Received text from {peer_name}"));
                }
                EngineEvent::Completed {
                    direction,
                    peer_name,
                    files,
                    bytes,
                    final_paths,
                } => {
                    let verb = match direction {
                        TransferDirection::Send => "Sent",
                        TransferDirection::Receive => "Received",
                    };
                    match direction {
                        TransferDirection::Send => {
                            st.send_progress = None;
                            st.send_control = None;
                        }
                        TransferDirection::Receive => {
                            st.recv_progress = None;
                            st.recv_control = None;
                            st.recv_completed_seq = st.recv_completed_seq.wrapping_add(1);
                            st.last_received_path = final_paths
                                .first()
                                .map(|p| p.to_string_lossy().into_owned());
                        }
                    }
                    st.last_status = Some(format!("{verb} {files} file(s) ({bytes} B) — {peer_name}"));
                }
                EngineEvent::Error { message } => {
                    st.recv_progress = None;
                    st.recv_control = None;
                    st.last_error = Some(message);
                }
            }
        }
    });

    let app_shared = shared.clone();
    let app_counter = next_offer.clone();
    let approve: ApprovalFn = Arc::new(move |peer_name, peer_fp, files, total_bytes, text| {
        let (tx, rx) = oneshot::channel();
        let offer_id = app_counter.fetch_add(1, Ordering::Relaxed).to_string();
        let mut st = app_shared.lock().unwrap();
        st.incoming.push(IncomingOfferView {
            id: offer_id.clone(),
            peer_name,
            peer_fp,
            files,
            total_bytes,
            text,
        });
        st.pending.insert(offer_id, tx);
        rx
    });

    let srv_id = id.clone();
    let srv_trust = trust.clone();
    let srv_shared = shared.clone();
    let srv_evt = evt_tx.clone();
    let live_out_dir = Arc::new(std::sync::RwLock::new(PathBuf::from(&initial_settings.out_dir)));
    let srv_ctrl_shared = shared.clone();
    let on_control = Arc::new(move |ctrl: Option<TransferControl>| {
        let mut st = srv_ctrl_shared.lock().unwrap();
        match ctrl {
            Some(c) => st.recv_control = Some(c),
            None => st.recv_control = None,
        }
    });
    let srv_opts = ReceiveOptions {
        bind: format!("0.0.0.0:{port}"),
        device_name: initial_settings.device_name.clone(),
        out_dir: PathBuf::from(&initial_settings.out_dir),
        live_out_dir: Some(live_out_dir.clone()),
        conflict: parse_conflict(&initial_settings.conflict),
        accept_all: false,
        trust_store: Some(srv_trust),
        approve: Some(approve),
        events: Some(srv_evt.clone()),
        on_control: Some(on_control),
    };
    rt.spawn(async move {
        if let Err(e) = serve(srv_id, srv_opts).await {
            srv_shared.lock().unwrap().last_error = Some(format!("Receiver stopped: {e:#}"));
        }
    });

    let disc = {
        let _guard = rt.enter();
        DiscoveryHandle::start(initial_settings.device_name.clone(), id.fingerprint, port, true)
    };
    let engine = Engine {
        rt,
        id,
        trust,
        port,
        settings_path,
        live_out_dir,
        evt_tx,
        discovery: Mutex::new(Some(disc)),
        lan_ips_cache: Mutex::new((
            std::time::Instant::now(),
            local_lan_ips().into_iter().map(|ip| ip.to_string()).collect(),
        )),
        shared,
    };
    let _ = ENGINE.set(engine);
    Ok(build_snapshot(ENGINE.get().unwrap()))
}

pub fn get_snapshot() -> EngineSnapshot {
    ENGINE.get().map(build_snapshot).unwrap_or_else(empty_snapshot)
}

pub fn update_settings(
    device_name: String,
    out_dir: String,
    conflict: String,
    streams: u32,
    compress: bool,
    max_kbps: u64,
) -> Result<()> {
    let eng = ENGINE.get().context("engine not initialized")?;
    let mut st = eng.shared.lock().unwrap();
    let clean_name = device_name.trim();
    let clean_out = out_dir.trim();
    let new_settings = SettingsView {
        device_name: if clean_name.is_empty() {
            st.settings.device_name.clone()
        } else {
            clean_name.to_string()
        },
        out_dir: if clean_out.is_empty() {
            st.settings.out_dir.clone()
        } else {
            clean_out.to_string()
        },
        conflict: normalize_conflict(&conflict).into(),
        streams: streams.clamp(1, 16),
        compress,
        max_kbps,
    };
    save_settings(&eng.settings_path, &new_settings)?;
    *eng.live_out_dir.write().unwrap() = PathBuf::from(&new_settings.out_dir);
    let updated_name = new_settings.device_name.clone();
    st.settings = new_settings;
    st.last_status = Some("Settings updated".into());
    drop(st);
    if let Some(disc) = eng.discovery.lock().unwrap().as_ref() {
        disc.set_device_name(&updated_name);
    }
    Ok(())
}

pub fn trust_peer(fp_hex: String, name: String) -> Result<()> {
    let eng = ENGINE.get().context("engine not initialized")?;
    eng.trust.trust(&fp_hex, &name)?;
    Ok(())
}

pub fn untrust_peer(fp_hex: String) -> Result<()> {
    let eng = ENGINE.get().context("engine not initialized")?;
    eng.trust.untrust(&fp_hex)?;
    Ok(())
}

pub fn respond_offer(offer_id: String, accept: bool, trust: bool) -> Result<()> {
    let eng = ENGINE.get().context("engine not initialized")?;
    let mut st = eng.shared.lock().unwrap();
    st.incoming.retain(|o| o.id != offer_id);
    if let Some(tx) = st.pending.remove(&offer_id) {
        let _ = tx.send(IncomingDecision { accept, trust });
    }
    Ok(())
}

pub fn parse_pair_code(uri: String) -> Result<PairTarget> {
    let info = parse_pairing_uri(&uri)?;
    Ok(PairTarget {
        ip: info.ip,
        port: info.port,
        fingerprint: info.fingerprint,
        name: info.name,
    })
}

fn resolve_target(target: &str, pin_fp: Option<String>) -> Result<(String, Option<[u8; 32]>)> {
    if target.starts_with("rlsend://") {
        let info = parse_pairing_uri(target)?;
        let fp = parse_hex_32(&info.fingerprint)?;
        return Ok((format!("{}:{}", info.ip, info.port), Some(fp)));
    }
    let fp = pin_fp
        .filter(|s| !s.trim().is_empty())
        .map(|s| parse_hex_32(&s))
        .transpose()?;
    Ok((target.trim().to_string(), fp))
}

pub fn send_paths(target: String, paths: Vec<String>, pin_fp: Option<String>) -> Result<()> {
    let eng = ENGINE.get().context("engine not initialized")?;
    if paths.is_empty() {
        bail!("no paths selected");
    }
    let (addr, pinned_fp) = resolve_target(&target, pin_fp)?;
    let (settings, control) = {
        let mut st = eng.shared.lock().unwrap();
        if st.send_control.is_some() {
            bail!("a send transfer is already in progress");
        }
        let ctrl = TransferControl::default();
        let excludes = std::mem::take(&mut st.next_excludes);
        if !excludes.is_empty() {
            ctrl.exclude_paths(excludes);
        }
        ctrl.set_strip_exif(st.strip_exif);
        st.send_control = Some(ctrl.clone());
        st.last_error = None;
        st.last_status = Some(format!("Sending {} item(s) to {addr}...", paths.len()));
        (st.settings.clone(), ctrl)
    };

    let evt_tx = eng.evt_tx.clone();
    let id = eng.id.clone();
    let shared_err = eng.shared.clone();
    let path_bufs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    eng.rt.spawn(async move {
        let opts = SendOptions {
            addr,
            device_name: settings.device_name,
            paths: path_bufs,
            streams: settings.streams as usize,
            compress: settings.compress,
            chunk_size: DEFAULT_CHUNK_SIZE,
            conflict: parse_conflict(&settings.conflict),
            pinned_fp,
            max_bytes_per_sec: (settings.max_kbps > 0).then(|| settings.max_kbps * 1024),
            control: Some(control.clone()),
            events: Some(evt_tx),
        };
        if let Err(e) = send_files(&id, opts).await {
            let mut st = shared_err.lock().unwrap();
            if st
                .send_control
                .as_ref()
                .is_some_and(|cur| cur.same_session(&control))
            {
                st.send_progress = None;
                st.send_control = None;
            }
            if !control.is_cancelled() {
                st.last_error = Some(format!("Send failed: {e:#}"));
            }
        }
    });
    Ok(())
}

pub fn send_text_message(target: String, text: String, pin_fp: Option<String>) -> Result<()> {
    let eng = ENGINE.get().context("engine not initialized")?;
    let (addr, pinned_fp) = resolve_target(&target, pin_fp)?;
    let dev = eng.shared.lock().unwrap().settings.device_name.clone();
    let id = eng.id.clone();
    let shared = eng.shared.clone();
    eng.rt.spawn(async move {
        match send_text(&id, &addr, &dev, &text, pinned_fp).await {
            Ok(()) => {
                shared.lock().unwrap().last_status = Some(format!("Sent text to {addr}"));
            }
            Err(e) => {
                shared.lock().unwrap().last_error = Some(format!("Text send failed: {e:#}"));
            }
        }
    });
    Ok(())
}

pub fn set_paused(paused: bool) {
    if let Some(eng) = ENGINE.get() {
        let mut st = eng.shared.lock().unwrap();
        if st.send_progress.is_some() {
            if let Some(ctrl) = &st.send_control {
                ctrl.set_paused(paused);
            }
            if let Some(p) = &mut st.send_progress {
                p.paused = paused;
                if paused {
                    p.bytes_per_sec = 0;
                    p.eta_secs = None;
                }
            }
        }
        if st.recv_progress.is_some() {
            if let Some(ctrl) = &st.recv_control {
                ctrl.set_paused(paused);
            }
            if let Some(p) = &mut st.recv_progress {
                p.paused = paused;
                if paused {
                    p.bytes_per_sec = 0;
                    p.eta_secs = None;
                }
            }
        }
    }
}

pub fn cancel_transfer() {
    if let Some(eng) = ENGINE.get() {
        let mut st = eng.shared.lock().unwrap();
        if st.send_progress.is_some() || st.send_control.is_some() {
            if let Some(ctrl) = st.send_control.take() {
                ctrl.cancel();
            }
            st.send_progress = None;
        }
        if st.recv_progress.is_some() || st.recv_control.is_some() {
            if let Some(ctrl) = st.recv_control.take() {
                ctrl.cancel();
            }
            st.recv_progress = None;
        }
        st.last_status = Some("Transfer cancelled".into());
    }
}

pub(crate) fn set_direction_paused(is_send: bool, paused: bool) -> bool {
    if let Some(eng) = ENGINE.get() {
        let mut guard = eng.shared.lock().unwrap();
        let st = &mut *guard;
        let (ctrl, prog) = if is_send {
            (&st.send_control, &mut st.send_progress)
        } else {
            (&st.recv_control, &mut st.recv_progress)
        };
        if let Some(c) = ctrl {
            c.set_paused(paused);
        }
        if let Some(p) = prog {
            p.paused = paused;
            if paused {
                p.bytes_per_sec = 0;
                p.eta_secs = None;
            }
            return true;
        }
        return ctrl.is_some();
    }
    false
}

pub(crate) fn cancel_direction(is_send: bool) -> bool {
    if let Some(eng) = ENGINE.get() {
        let mut st = eng.shared.lock().unwrap();
        let cancelled = if is_send {
            st.send_progress = None;
            if let Some(c) = st.send_control.take() {
                c.cancel();
                true
            } else {
                false
            }
        } else {
            st.recv_progress = None;
            if let Some(c) = st.recv_control.take() {
                c.cancel();
                true
            } else {
                false
            }
        };
        if cancelled {
            st.last_status = Some(if is_send {
                "Send cancelled".into()
            } else {
                "Receive cancelled".into()
            });
        }
        return cancelled;
    }
    false
}

fn json_escape(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn serialize_progress_json(p: &ProgressView) -> String {
    let mut s = String::with_capacity(256 + p.files.len() * 80);
    s.push_str("{\"direction\":");
    json_escape(&p.direction, &mut s);
    s.push_str(",\"peerName\":");
    json_escape(&p.peer_name, &mut s);
    s.push_str(&format!(
        ",\"doneBytes\":{},\"totalBytes\":{},\"doneFiles\":{},\"totalFiles\":{},\"bytesPerSec\":{},\"etaSecs\":",
        p.done_bytes, p.total_bytes, p.done_files, p.total_files, p.bytes_per_sec
    ));
    match p.eta_secs {
        Some(v) => s.push_str(&v.to_string()),
        None => s.push_str("null"),
    }
    s.push_str(&format!(",\"paused\":{},\"files\":[", p.paused));
    for (i, f) in p.files.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str("{\"relPath\":");
        json_escape(&f.rel_path, &mut s);
        s.push_str(&format!(
            ",\"doneBytes\":{},\"totalBytes\":{},\"completed\":{}}}",
            f.done_bytes, f.total_bytes, f.completed
        ));
    }
    s.push_str("]}");
    s
}

pub(crate) fn get_direction_progress_json(is_send: bool) -> Option<String> {
    let eng = ENGINE.get()?;
    let st = eng.shared.lock().unwrap();
    let prog = if is_send {
        st.send_progress.as_ref()
    } else {
        st.recv_progress.as_ref()
    }?;
    Some(serialize_progress_json(prog))
}

pub(crate) fn set_next_excludes(paths: Vec<PathBuf>) -> bool {
    if let Some(eng) = ENGINE.get() {
        eng.shared.lock().unwrap().next_excludes = paths;
        return true;
    }
    false
}

pub(crate) fn set_strip_exif(enabled: bool) -> bool {
    if let Some(eng) = ENGINE.get() {
        eng.shared.lock().unwrap().strip_exif = enabled;
        return true;
    }
    false
}

pub(crate) fn get_strip_exif() -> bool {
    ENGINE
        .get()
        .map(|eng| eng.shared.lock().unwrap().strip_exif)
        .unwrap_or(false)
}

pub(crate) fn recv_completed_seq() -> u64 {
    ENGINE
        .get()
        .map(|eng| eng.shared.lock().unwrap().recv_completed_seq)
        .unwrap_or(0)
}

pub(crate) fn last_received_path() -> Option<String> {
    ENGINE
        .get()?
        .shared
        .lock()
        .unwrap()
        .last_received_path
        .clone()
}

pub(crate) fn cancel_item_prefix(prefix: &str) -> bool {
    if let Some(eng) = ENGINE.get() {
        let st = eng.shared.lock().unwrap();
        if let Some(ctrl) = &st.send_control {
            ctrl.cancel_rel_prefix(prefix);
            return true;
        }
    }
    false
}

pub(crate) fn refresh_discovery() -> bool {
    if let Some(eng) = ENGINE.get()
        && let Some(disc) = eng.discovery.lock().unwrap().as_ref()
    {
        disc.probe_now();
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_json_serializes_fields_and_escapes() {
        let p = ProgressView {
            direction: "receive".into(),
            peer_name: "Bob \"PC\"\\1".into(),
            done_bytes: 512,
            total_bytes: 1024,
            done_files: 1,
            total_files: 2,
            bytes_per_sec: 256,
            eta_secs: Some(2),
            paused: true,
            files: vec![FileProgressView {
                rel_path: "dir/file\n1.txt".into(),
                done_bytes: 512,
                total_bytes: 1024,
                completed: false,
            }],
        };
        let json = serialize_progress_json(&p);
        assert!(json.contains("\"direction\":\"receive\""));
        assert!(json.contains("\"peerName\":\"Bob \\\"PC\\\"\\\\1\""));
        assert!(json.contains("\"relPath\":\"dir/file\\n1.txt\""));
        assert!(json.contains("\"paused\":true"));
        assert!(json.contains("\"etaSecs\":2"));
    }

    #[test]
    fn settings_round_trip_and_defaults() {
        let path = std::env::temp_dir().join(format!(
            "rlsend_settings_test_{}.conf",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        let d = load_settings(&path, "def-host", "/def/out");
        assert_eq!(d.device_name, "def-host");
        assert_eq!(d.out_dir, "/def/out");
        assert_eq!(d.conflict, "rename");
        assert_eq!(d.streams, 4);
        assert!(d.compress);
        assert_eq!(d.max_kbps, 0);

        let saved = SettingsView {
            device_name: "laptop".into(),
            out_dir: "C:\\Downloads\\rlsend".into(),
            conflict: "overwrite".into(),
            streams: 8,
            compress: false,
            max_kbps: 2048,
        };
        save_settings(&path, &saved).unwrap();

        let loaded = load_settings(&path, "def-host", "/def/out");
        assert_eq!(loaded.device_name, "laptop");
        assert_eq!(loaded.out_dir, "C:\\Downloads\\rlsend");
        assert_eq!(loaded.conflict, "overwrite");
        assert_eq!(loaded.streams, 8);
        assert!(!loaded.compress);
        assert_eq!(loaded.max_kbps, 2048);

        // Handles UTF-8 BOM, invalid conflict value, and out-of-range streams safely.
        std::fs::write(
            &path,
            "\u{feff}device_name=phone\nout_dir=/tmp/a=b\nconflict=bogus\nstreams=99\ncompress=true\nmax_kbps=512\n",
        )
        .unwrap();
        let recovered = load_settings(&path, "def-host", "/def/out");
        assert_eq!(recovered.device_name, "phone");
        assert_eq!(recovered.out_dir, "/tmp/a=b");
        assert_eq!(recovered.conflict, "rename");
        assert_eq!(recovered.streams, 16);
        assert!(recovered.compress);
        assert_eq!(recovered.max_kbps, 512);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("conf.tmp"));
    }
}
