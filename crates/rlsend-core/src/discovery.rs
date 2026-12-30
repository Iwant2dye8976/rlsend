use crate::identity::{hex_encode, parse_hex_32};
use anyhow::{Context, Result, bail};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::UdpSocket;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

pub const MDNS_SERVICE_TYPE: &str = "_rlsend._tcp.local.";
pub const DISCOVERY_MULTICAST_V4: Ipv4Addr = Ipv4Addr::new(239, 255, 41, 234);
pub const DISCOVERY_PORT: u16 = 41235;
const PEER_TTL_SECS: u64 = 35;
const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredPeer {
    pub fingerprint: String,
    pub name: String,
    pub ip: String,
    pub port: u16,
    pub source: String,
    pub last_seen_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingInfo {
    pub ip: String,
    pub port: u16,
    pub fingerprint: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UdpBeacon {
    app: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    name: String,
    port: u16,
    fp: String,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn local_lan_ips() -> Vec<IpAddr> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut ips: Vec<IpAddr> = ifaces
        .into_iter()
        .filter(|i| !i.is_loopback())
        .map(|i| i.ip())
        .filter(|ip| match ip {
            IpAddr::V4(v4) => !v4.is_link_local(),
            IpAddr::V6(v6) => !v6.is_unicast_link_local(),
        })
        .collect();
    // Prefer IPv4 first for simplest LAN pairing/QR readability.
    ips.sort_by_key(|ip| if ip.is_ipv4() { 0 } else { 1 });
    ips
}

fn local_ipv4_addrs() -> Vec<Ipv4Addr> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for iface in ifaces {
        if iface.is_loopback() {
            continue;
        }
        if let if_addrs::IfAddr::V4(v4) = iface.addr
            && !v4.ip.is_link_local()
            && !out.contains(&v4.ip)
        {
            out.push(v4.ip);
        }
    }
    out
}

fn subnet_broadcast_addrs() -> Vec<SocketAddr> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for iface in ifaces {
        if iface.is_loopback() {
            continue;
        }
        if let if_addrs::IfAddr::V4(v4) = iface.addr
            && !v4.ip.is_link_local()
            && let Some(bcast) = v4.broadcast
        {
            let sa = SocketAddr::V4(SocketAddrV4::new(bcast, DISCOVERY_PORT));
            if !out.contains(&sa) {
                out.push(sa);
            }
        }
    }
    out
}

pub fn encode_pairing_uri(ip: &str, port: u16, fp_hex: &str, name: &str) -> String {
    format!(
        "rlsend://pair?ip={}&port={port}&fp={}&name={}",
        pct_encode(ip),
        pct_encode(fp_hex),
        pct_encode(name)
    )
}

pub fn parse_pairing_uri(raw: &str) -> Result<PairingInfo> {
    let rest = raw
        .trim()
        .strip_prefix("rlsend://pair?")
        .context("expected rlsend://pair?... URI")?;
    let mut ip = None;
    let mut port = None;
    let mut fp = None;
    let mut name = None;
    for pair in rest.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        let val = pct_decode(v)?;
        match k {
            "ip" => ip = Some(val),
            "port" => port = Some(val.parse::<u16>().context("invalid port")?),
            "fp" => fp = Some(hex_encode(&parse_hex_32(&val)?)),
            "name" => name = Some(val),
            _ => {}
        }
    }
    Ok(PairingInfo {
        ip: ip.context("missing ip")?,
        port: port.context("missing port")?,
        fingerprint: fp.context("missing fp")?,
        name: name.unwrap_or_else(|| "rlsend-peer".into()),
    })
}

fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

fn pct_decode(s: &str) -> Result<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                bail!("truncated percent escape");
            }
            let h = std::str::from_utf8(&bytes[i + 1..i + 3])?;
            out.push(u8::from_str_radix(h, 16)?);
            i += 3;
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).context("invalid utf-8 in URI")
}

pub struct DiscoveryHandle {
    peers: Arc<Mutex<HashMap<String, DiscoveredPeer>>>,
    device_name: Arc<Mutex<String>>,
    self_fp_hex: String,
    transfer_port: u16,
    announce: bool,
    probe_notify: Arc<Notify>,
    tasks: Vec<JoinHandle<()>>,
    mdns: Option<ServiceDaemon>,
}

fn register_mdns_service(
    daemon: &ServiceDaemon,
    self_fp_hex: &str,
    device_name: &str,
    transfer_port: u16,
) {
    let ips = local_lan_ips();
    let short = &self_fp_hex[..12];
    let host = format!("rlsend-{short}.local.");
    let ip_strs: Vec<String> = ips.iter().map(|ip| ip.to_string()).collect();
    let ip_csv = ip_strs.join(",");
    let props = [("fp", self_fp_hex), ("name", device_name)];
    if let Ok(info) = ServiceInfo::new(
        MDNS_SERVICE_TYPE,
        &format!("rlsend-{short}"),
        &host,
        ip_csv.as_str(),
        transfer_port,
        &props[..],
    ) {
        let _ = daemon.register(info);
    }
}

impl DiscoveryHandle {
    pub fn start(
        device_name: String,
        self_fp: [u8; 32],
        transfer_port: u16,
        announce: bool,
    ) -> Self {
        let self_fp_hex = hex_encode(&self_fp);
        let peers = Arc::new(Mutex::new(HashMap::new()));
        let live_name = Arc::new(Mutex::new(device_name.clone()));
        let probe_notify = Arc::new(Notify::new());
        let mut tasks = Vec::new();

        // UDP multicast + broadcast fallback beacon.
        let udp_peers = peers.clone();
        let udp_probe = probe_notify.clone();
        let udp_name = live_name.clone();
        let udp_fp = self_fp_hex.clone();
        tasks.push(tokio::spawn(async move {
            if let Err(e) =
                run_udp_discovery(udp_name, udp_fp, transfer_port, announce, udp_peers, udp_probe)
                    .await
            {
                eprintln!("udp discovery stopped: {e:#}");
            }
        }));

        // mDNS/DNS-SD discovery (best effort; UDP fallback keeps working if blocked).
        let mdns = match ServiceDaemon::new() {
            Ok(daemon) => {
                if announce {
                    register_mdns_service(&daemon, &self_fp_hex, &device_name, transfer_port);
                }
                if let Ok(rx) = daemon.browse(MDNS_SERVICE_TYPE) {
                    let mdns_peers = peers.clone();
                    let self_fp_cmp = self_fp_hex.clone();
                    tasks.push(tokio::spawn(async move {
                        while let Ok(evt) = rx.recv_async().await {
                            if let ServiceEvent::ServiceResolved(info) = evt {
                                let fp = info
                                    .get_property_val_str("fp")
                                    .unwrap_or_default()
                                    .to_ascii_lowercase();
                                if fp.len() != 64 || fp == self_fp_cmp {
                                    continue;
                                }
                                let name = info
                                    .get_property_val_str("name")
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| info.get_fullname().to_string());
                                let ip = info
                                    .get_addresses()
                                    .iter()
                                    .find(|a| a.is_ipv4())
                                    .or_else(|| info.get_addresses().iter().next())
                                    .map(|a| a.to_string());
                                let Some(ip) = ip else { continue };
                                upsert_peer(
                                    &mdns_peers,
                                    DiscoveredPeer {
                                        fingerprint: fp,
                                        name,
                                        ip,
                                        port: info.get_port(),
                                        source: "mdns".into(),
                                        last_seen_unix: now_unix(),
                                    },
                                );
                            }
                        }
                    }));
                }
                Some(daemon)
            }
            Err(e) => {
                eprintln!("mdns unavailable, using UDP fallback only: {e}");
                None
            }
        };

        Self {
            peers,
            device_name: live_name,
            self_fp_hex,
            transfer_port,
            announce,
            probe_notify,
            tasks,
            mdns,
        }
    }

    /// Update the broadcast device name live for both UDP beacons and mDNS, then re-announce.
    pub fn set_device_name(&self, new_name: &str) {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return;
        }
        *self.device_name.lock().unwrap() = trimmed.to_string();
        if self.announce
            && let Some(daemon) = &self.mdns
        {
            register_mdns_service(daemon, &self.self_fp_hex, trimmed, self.transfer_port);
        }
        self.probe_now();
    }

    /// Trigger an immediate active UDP probe + announce across all interfaces.
    pub fn probe_now(&self) {
        self.probe_notify.notify_one();
    }

    pub fn peers(&self) -> Vec<DiscoveredPeer> {
        let now = now_unix();
        let mut map = self.peers.lock().unwrap();
        map.retain(|_, p| now.saturating_sub(p.last_seen_unix) <= PEER_TTL_SECS);
        let mut list: Vec<DiscoveredPeer> = map.values().cloned().collect();
        list.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.ip.cmp(&b.ip)));
        list
    }

    pub fn shutdown(self) {
        for t in self.tasks {
            t.abort();
        }
        if let Some(d) = self.mdns {
            let _ = d.shutdown();
        }
    }
}

/// Actively probe the LAN and collect responding peers up to `timeout`.
/// If `stop_at_first` is true, returns as soon as at least one peer responds.
pub async fn discover_peers(
    device_name: &str,
    self_fp: [u8; 32],
    timeout: Duration,
    stop_at_first: bool,
) -> Vec<DiscoveredPeer> {
    let handle = DiscoveryHandle::start(device_name.to_string(), self_fp, 0, false);
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let peers = handle.peers();
        if (stop_at_first && !peers.is_empty()) || tokio::time::Instant::now() >= deadline {
            handle.shutdown();
            return peers;
        }
    }
}

fn upsert_peer(map: &Arc<Mutex<HashMap<String, DiscoveredPeer>>>, peer: DiscoveredPeer) {
    map.lock().unwrap().insert(peer.fingerprint.clone(), peer);
}

fn encode_beacon(device_name: &Arc<Mutex<String>>, self_fp: &str, transfer_port: u16, kind: Option<&str>) -> Vec<u8> {
    let name = device_name.lock().unwrap().clone();
    serde_json::to_vec(&UdpBeacon {
        app: "rlsend".into(),
        kind: kind.map(str::to_string),
        name,
        port: transfer_port,
        fp: self_fp.to_string(),
    })
    .unwrap_or_default()
}

async fn run_udp_discovery(
    device_name: Arc<Mutex<String>>,
    self_fp: String,
    transfer_port: u16,
    announce: bool,
    peers: Arc<Mutex<HashMap<String, DiscoveredPeer>>>,
    probe_notify: Arc<Notify>,
) -> Result<()> {
    let sock = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT))
        .await
        .or_else(|_| {
            // Fall back to ephemeral port if another local instance already bound DISCOVERY_PORT.
            std::net::UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
                .and_then(|s| {
                    s.set_nonblocking(true)?;
                    UdpSocket::from_std(s)
                })
        })
        .context("bind UDP discovery socket")?;
    let _ = sock.set_broadcast(true);
    let _ = sock.join_multicast_v4(DISCOVERY_MULTICAST_V4, Ipv4Addr::UNSPECIFIED);

    // On Windows with multiple adapters (VPN, Hyper-V, WSL, Wi-Fi), joining with
    // UNSPECIFIED only subscribes the lowest-metric interface. Join every IPv4 LAN interface.
    let mut joined_ifaces: HashSet<Ipv4Addr> = HashSet::new();
    for ip in local_ipv4_addrs() {
        if sock.join_multicast_v4(DISCOVERY_MULTICAST_V4, ip).is_ok() {
            joined_ifaces.insert(ip);
        }
    }

    let mcast_addr = SocketAddr::V4(SocketAddrV4::new(DISCOVERY_MULTICAST_V4, DISCOVERY_PORT));
    let bcast_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, DISCOVERY_PORT));
    let mut targets = vec![mcast_addr, bcast_addr];

    let refresh_targets = |sock: &UdpSocket, targets: &mut Vec<SocketAddr>, joined: &mut HashSet<Ipv4Addr>| {
        for ip in local_ipv4_addrs() {
            if !joined.contains(&ip) && sock.join_multicast_v4(DISCOVERY_MULTICAST_V4, ip).is_ok() {
                joined.insert(ip);
            }
        }
        targets.truncate(2);
        for sb in subnet_broadcast_addrs() {
            if !targets.contains(&sb) {
                targets.push(sb);
            }
        }
    };

    // Send an immediate probe so peers answer in ~ms instead of waiting for the next tick.
    refresh_targets(&sock, &mut targets, &mut joined_ifaces);
    let probe_payload = encode_beacon(&device_name, &self_fp, transfer_port, Some("probe"));
    for target in &targets {
        let _ = sock.send_to(&probe_payload, *target).await;
    }

    let mut tick = tokio::time::interval(ANNOUNCE_INTERVAL);
    let mut buf = [0u8; 2048];
    loop {
        tokio::select! {
            _ = tick.tick() => {
                // Periodically probe too so peers reply directly even if this host bound an
                // ephemeral port or virtual adapters swallowed multicast traffic.
                refresh_targets(&sock, &mut targets, &mut joined_ifaces);
                let probe_payload = encode_beacon(&device_name, &self_fp, transfer_port, Some("probe"));
                let payload = announce.then(|| encode_beacon(&device_name, &self_fp, transfer_port, None));
                for target in &targets {
                    let _ = sock.send_to(&probe_payload, *target).await;
                    if let Some(ref p) = payload {
                        let _ = sock.send_to(p, *target).await;
                    }
                }
            }
            _ = probe_notify.notified() => {
                refresh_targets(&sock, &mut targets, &mut joined_ifaces);
                let probe_payload = encode_beacon(&device_name, &self_fp, transfer_port, Some("probe"));
                let payload = announce.then(|| encode_beacon(&device_name, &self_fp, transfer_port, None));
                for target in &targets {
                    let _ = sock.send_to(&probe_payload, *target).await;
                    if let Some(ref p) = payload {
                        let _ = sock.send_to(p, *target).await;
                    }
                }
            }
            res = sock.recv_from(&mut buf) => {
                let Ok((n, src)) = res else { continue };
                let Ok(beacon) = serde_json::from_slice::<UdpBeacon>(&buf[..n]) else { continue };
                if beacon.app != "rlsend" || beacon.fp == self_fp || parse_hex_32(&beacon.fp).is_err() {
                    continue;
                }
                if beacon.kind.as_deref() == Some("probe") {
                    if announce {
                        // Reply directly to the prober so discovery works even when multicast reply is dropped.
                        let payload = encode_beacon(&device_name, &self_fp, transfer_port, None);
                        let _ = sock.send_to(&payload, src).await;
                    }
                    continue;
                }
                if beacon.port == 0 {
                    continue;
                }
                upsert_peer(
                    &peers,
                    DiscoveredPeer {
                        fingerprint: beacon.fp.to_ascii_lowercase(),
                        name: beacon.name,
                        ip: src.ip().to_string(),
                        port: beacon.port,
                        source: "udp".into(),
                        last_seen_unix: now_unix(),
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_uri_roundtrip() {
        let fp = hex_encode(&[0xAB; 32]);
        let uri = encode_pairing_uri("192.168.1.42", 41234, &fp, "My Laptop");
        assert!(uri.starts_with("rlsend://pair?"));
        let parsed = parse_pairing_uri(&uri).unwrap();
        assert_eq!(parsed.ip, "192.168.1.42");
        assert_eq!(parsed.port, 41234);
        assert_eq!(parsed.fingerprint, fp);
        assert_eq!(parsed.name, "My Laptop");
    }

    #[test]
    fn pairing_uri_rejects_bad_input() {
        assert!(parse_pairing_uri("https://example.com").is_err());
        assert!(parse_pairing_uri("rlsend://pair?ip=1.2.3.4&port=1234&fp=short").is_err());
    }

    #[test]
    fn probe_beacon_backwards_compatible() {
        let old = r#"{"app":"rlsend","name":"phone","port":41234,"fp":"abcd"}"#;
        let parsed: UdpBeacon = serde_json::from_str(old).unwrap();
        assert_eq!(parsed.kind, None);
        assert_eq!(parsed.port, 41234);

        let probe = r#"{"app":"rlsend","kind":"probe","name":"pc","port":0,"fp":"abcd"}"#;
        let parsed: UdpBeacon = serde_json::from_str(probe).unwrap();
        assert_eq!(parsed.kind.as_deref(), Some("probe"));
    }

    #[test]
    fn local_ipv4_and_probe_notify_work() {
        let ips = local_ipv4_addrs();
        for ip in ips {
            assert!(!ip.is_loopback());
            assert!(!ip.is_link_local());
        }
        let notify = Arc::new(Notify::new());
        notify.notify_one();
    }

    #[test]
    fn encode_beacon_uses_live_device_name() {
        let name = Arc::new(Mutex::new("OldName".to_string()));
        let b1: UdpBeacon =
            serde_json::from_slice(&encode_beacon(&name, &"a".repeat(64), 41234, None)).unwrap();
        assert_eq!(b1.name, "OldName");

        *name.lock().unwrap() = "NewName".to_string();
        let b2: UdpBeacon =
            serde_json::from_slice(&encode_beacon(&name, &"a".repeat(64), 41234, None)).unwrap();
        assert_eq!(b2.name, "NewName");
    }
}
