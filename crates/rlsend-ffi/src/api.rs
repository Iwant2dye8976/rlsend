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
    pub progress: Option<ProgressView>,
    pub texts: Vec<TextMessageView>,
    pub last_status: Option<String>,
    pub last_error: Option<String>,
}

struct SharedState {
    settings: SettingsView,
    incoming: Vec<IncomingOfferView>,
    pending: HashMap<String, oneshot::Sender<IncomingDecision>>,
    progress: Option<ProgressView>,
    texts: Vec<TextMessageView>,
    last_status: Option<String>,
    last_error: Option<String>,
    active_control: Option<TransferControl>,
}

struct Engine {
    rt: Runtime,
    id: DeviceIdentity,
    trust: TrustStore,
    port: u16,
    live_out_dir: Arc<std::sync::RwLock<PathBuf>>,
    discovery: Mutex<Option<DiscoveryHandle>>,
    lan_ips_cache: Mutex<(std::time::Instant, Vec<String>)>,
    shared: Arc<Mutex<SharedState>>,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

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
    let st = engine.shared.lock().unwrap();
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
        progress: st.progress.clone(),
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
    let id = load_or_create_identity(&cfg_path, &device_name)?;
    let trust = TrustStore::load(&cfg_path)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("start tokio runtime")?;

    let shared = Arc::new(Mutex::new(SharedState {
        settings: SettingsView {
            device_name: device_name.clone(),
            out_dir: out_dir.clone(),
            conflict: "rename".into(),
            streams: 4,
            compress: true,
            max_kbps: 0,
        },
        incoming: Vec::new(),
        pending: HashMap::new(),
        progress: None,
        texts: Vec::new(),
        last_status: Some(format!("Listening on port {port}")),
        last_error: None,
        active_control: None,
    }));
    let next_offer = Arc::new(AtomicU64::new(1));

    let (evt_tx, mut evt_rx) = mpsc::unbounded_channel::<EngineEvent>();
    let evt_shared = shared.clone();
    rt.spawn(async move {
        while let Some(ev) = evt_rx.recv().await {
            let mut st = evt_shared.lock().unwrap();
            match ev {
                EngineEvent::IncomingOffer { .. } => {}
                EngineEvent::Progress {
                    direction,
                    peer_name,
                    done_bytes,
                    total_bytes,
                    done_files,
                    total_files,
                    bytes_per_sec,
                    eta_secs,
                    files,
                } => {
                    let paused = st.progress.as_ref().map(|p| p.paused).unwrap_or(false);
                    st.progress = Some(ProgressView {
                        direction: match direction {
                            TransferDirection::Send => "send".into(),
                            TransferDirection::Receive => "receive".into(),
                        },
                        peer_name,
                        done_bytes,
                        total_bytes,
                        done_files: done_files as u32,
                        total_files: total_files as u32,
                        bytes_per_sec,
                        eta_secs,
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
                } => {
                    let verb = match direction {
                        TransferDirection::Send => "Sent",
                        TransferDirection::Receive => "Received",
                    };
                    st.progress = None;
                    st.active_control = None;
                    st.last_status = Some(format!("{verb} {files} file(s) ({bytes} B) — {peer_name}"));
                }
                EngineEvent::Error { message } => {
                    st.progress = None;
                    st.active_control = None;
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
    let live_out_dir = Arc::new(std::sync::RwLock::new(PathBuf::from(&out_dir)));
    let srv_opts = ReceiveOptions {
        bind: format!("0.0.0.0:{port}"),
        device_name: device_name.clone(),
        out_dir: PathBuf::from(&out_dir),
        live_out_dir: Some(live_out_dir.clone()),
        conflict: ConflictPolicy::Rename,
        accept_all: false,
        trust_store: Some(srv_trust),
        approve: Some(approve),
        events: Some(srv_evt.clone()),
    };
    rt.spawn(async move {
        if let Err(e) = serve(srv_id, srv_opts).await {
            srv_shared.lock().unwrap().last_error = Some(format!("Receiver stopped: {e:#}"));
        }
    });

    let disc = {
        let _guard = rt.enter();
        DiscoveryHandle::start(device_name, id.fingerprint, port, true)
    };
    let engine = Engine {
        rt,
        id,
        trust,
        port,
        live_out_dir,
        discovery: Mutex::new(Some(disc)),
        lan_ips_cache: Mutex::new((
            std::time::Instant::now(),
            local_lan_ips().into_iter().map(|ip| ip.to_string()).collect(),
        )),
        shared,
    };
    let _ = evt_tx;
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
    *eng.live_out_dir.write().unwrap() = PathBuf::from(&out_dir);
    let mut st = eng.shared.lock().unwrap();
    st.settings = SettingsView {
        device_name,
        out_dir,
        conflict,
        streams: streams.clamp(1, 16),
        compress,
        max_kbps,
    };
    st.last_status = Some("Settings updated".into());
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
        let ctrl = TransferControl::default();
        st.active_control = Some(ctrl.clone());
        st.last_error = None;
        st.last_status = Some(format!("Sending {} item(s) to {addr}...", paths.len()));
        (st.settings.clone(), ctrl)
    };

    let (evt_tx, mut evt_rx) = mpsc::unbounded_channel();
    let shared = eng.shared.clone();
    eng.rt.spawn(async move {
        while let Some(ev) = evt_rx.recv().await {
            let mut st = shared.lock().unwrap();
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
                    files,
                } => {
                    let paused = st.progress.as_ref().map(|p| p.paused).unwrap_or(false);
                    st.progress = Some(ProgressView {
                        direction: match direction {
                            TransferDirection::Send => "send".into(),
                            TransferDirection::Receive => "receive".into(),
                        },
                        peer_name,
                        done_bytes,
                        total_bytes,
                        done_files: done_files as u32,
                        total_files: total_files as u32,
                        bytes_per_sec,
                        eta_secs,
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
                EngineEvent::Completed {
                    peer_name,
                    files,
                    bytes,
                    ..
                } => {
                    st.progress = None;
                    st.active_control = None;
                    st.last_status = Some(format!("Sent {files} file(s) ({bytes} B) to {peer_name}"));
                }
                EngineEvent::Error { message } => {
                    st.progress = None;
                    st.active_control = None;
                    st.last_error = Some(message);
                }
                _ => {}
            }
        }
    });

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
            control: Some(control),
            events: Some(evt_tx),
        };
        if let Err(e) = send_files(&id, opts).await {
            let mut st = shared_err.lock().unwrap();
            st.progress = None;
            st.active_control = None;
            st.last_error = Some(format!("Send failed: {e:#}"));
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
        if let Some(ctrl) = &st.active_control {
            ctrl.set_paused(paused);
        }
        if let Some(p) = &mut st.progress {
            p.paused = paused;
        }
    }
}

pub fn cancel_transfer() {
    if let Some(eng) = ENGINE.get() {
        let mut st = eng.shared.lock().unwrap();
        if let Some(ctrl) = st.active_control.take() {
            ctrl.cancel();
        }
        st.progress = None;
        st.last_status = Some("Transfer cancelled".into());
    }
}

pub(crate) fn cancel_item_prefix(prefix: &str) -> bool {
    if let Some(eng) = ENGINE.get() {
        let st = eng.shared.lock().unwrap();
        if let Some(ctrl) = &st.active_control {
            ctrl.cancel_rel_prefix(prefix);
            return true;
        }
    }
    false
}
