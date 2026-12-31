use anyhow::{Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use rlsend_core::discovery::{
    DiscoveryHandle, discover_peers, encode_pairing_uri, local_lan_ips, parse_pairing_uri,
};
use rlsend_core::identity::{hex_encode, load_or_create_identity, parse_hex_32};
use rlsend_core::transfer::{ReceiveOptions, SendOptions, send_files, send_text, serve};
use rlsend_core::trust::TrustStore;
use rlsend_proto::{ConflictPolicy, DEFAULT_CHUNK_SIZE, DEFAULT_PORT};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "rlsend", about = "Fast cross-platform LAN file transfer")]
struct Cli {
    #[arg(long, default_value = ".rlsend")]
    config_dir: PathBuf,
    #[arg(long, default_value = "rlsend-cli")]
    name: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
enum ConflictArg {
    Ask,
    Rename,
    Skip,
    Overwrite,
}

impl From<ConflictArg> for ConflictPolicy {
    fn from(v: ConflictArg) -> Self {
        match v {
            ConflictArg::Ask => Self::Ask,
            ConflictArg::Rename => Self::Rename,
            ConflictArg::Skip => Self::Skip,
            ConflictArg::Overwrite => Self::Overwrite,
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Print this device's Ed25519 certificate SHA-256 fingerprint.
    Whoami,
    /// Print a pairing URI suitable for QR codes or restricted networks.
    PairUri {
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
    },
    /// Discover rlsend peers on the LAN via mDNS + UDP multicast/broadcast.
    Discover {
        #[arg(long, default_value_t = 4)]
        seconds: u64,
    },
    /// Manage trusted peer fingerprints (auto-accept on receive).
    Trust {
        #[command(subcommand)]
        action: TrustCmd,
    },
    /// Listen for incoming files, folders, or text snippets.
    Receive {
        #[arg(long, default_value_t = format!("0.0.0.0:{DEFAULT_PORT}"))]
        bind: String,
        #[arg(long, default_value = "received")]
        out: PathBuf,
        #[arg(long, value_enum, default_value_t = ConflictArg::Rename)]
        conflict: ConflictArg,
        #[arg(long)]
        accept_all: bool,
    },
    /// Send one or more files/folders. Target can be omitted (auto-detect), `auto`, a device name, `host:port`, or a pairing URI.
    Send {
        #[arg(required = true)]
        args: Vec<String>,
        #[arg(long, default_value_t = 4)]
        streams: usize,
        #[arg(long)]
        compress: bool,
        #[arg(long, default_value_t = DEFAULT_CHUNK_SIZE)]
        chunk_size: u32,
        #[arg(long, value_enum, default_value_t = ConflictArg::Rename)]
        conflict: ConflictArg,
        #[arg(long)]
        pin: Option<String>,
        #[arg(long)]
        max_kbps: Option<u64>,
        #[arg(long, default_value_t = 5)]
        discover_timeout: u64,
    },
    /// Send a text snippet to a receiver (`auto`, device name, host:port, or rlsend://pair?... URI).
    Text {
        target: String,
        message: String,
        #[arg(long)]
        pin: Option<String>,
        #[arg(long, default_value_t = 5)]
        discover_timeout: u64,
    },
}

#[derive(Subcommand)]
enum TrustCmd {
    List,
    Add { fp: String, name: String },
    Remove { fp: String },
}

async fn resolve_target(
    target: &str,
    pin: Option<&str>,
    device_name: &str,
    self_fp: [u8; 32],
    timeout_secs: u64,
) -> Result<(String, Option<[u8; 32]>)> {
    if target.starts_with("rlsend://") {
        let info = parse_pairing_uri(target)?;
        let fp = parse_hex_32(&info.fingerprint)?;
        return Ok((format!("{}:{}", info.ip, info.port), Some(fp)));
    }
    // Explicit host:port (or [ipv6]:port) skips discovery.
    if target.contains(':') {
        let pinned_fp = pin.map(parse_hex_32).transpose()?;
        return Ok((target.to_string(), pinned_fp));
    }

    let is_auto = target.eq_ignore_ascii_case("auto");
    let timeout = Duration::from_secs(timeout_secs.max(1));
    let peers = discover_peers(device_name, self_fp, timeout, is_auto).await;
    if peers.is_empty() {
        bail!("no rlsend devices detected on LAN (is the receiver app open?)");
    }

    let chosen = if is_auto {
        if peers.len() == 1 {
            &peers[0]
        } else {
            let list = peers
                .iter()
                .map(|p| format!("  {}  {}:{}  [{}]", p.name, p.ip, p.port, p.source))
                .collect::<Vec<_>>()
                .join("\n");
            bail!("multiple devices detected; specify a device name or ip:port:\n{list}");
        }
    } else {
        let target_lower = target.to_ascii_lowercase();
        peers
            .iter()
            .find(|p| p.name.to_ascii_lowercase() == target_lower || p.ip == target)
            .ok_or_else(|| {
                let names = peers
                    .iter()
                    .map(|p| format!("{} ({}:{})", p.name, p.ip, p.port))
                    .collect::<Vec<_>>()
                    .join(", ");
                anyhow::anyhow!("device {target:?} not found; detected: {names}")
            })?
    };

    eprintln!(
        "auto-detected {} at {}:{} [{}]",
        chosen.name, chosen.ip, chosen.port, chosen.source
    );
    let fp = pin
        .map(parse_hex_32)
        .transpose()?
        .or_else(|| parse_hex_32(&chosen.fingerprint).ok());
    Ok((format!("{}:{}", chosen.ip, chosen.port), fp))
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let id = load_or_create_identity(&cli.config_dir, &cli.name)?;
    let trust = TrustStore::load(&cli.config_dir)?;

    match cli.command {
        Command::Whoami => {
            println!("sha256:{}", hex_encode(&id.fingerprint));
        }
        Command::PairUri { port } => {
            let ip = local_lan_ips()
                .into_iter()
                .next()
                .map(|a| a.to_string())
                .unwrap_or_else(|| "127.0.0.1".into());
            println!(
                "{}",
                encode_pairing_uri(&ip, port, &hex_encode(&id.fingerprint), &cli.name)
            );
        }
        Command::Discover { seconds } => {
            let peers = discover_peers(&cli.name, id.fingerprint, Duration::from_secs(seconds.max(1)), false).await;
            if peers.is_empty() {
                println!("no peers found");
            } else {
                for p in peers {
                    println!(
                        "{}\t{}:{}\t[{}]\tsha256:{}",
                        p.name,
                        p.ip,
                        p.port,
                        p.source,
                        &p.fingerprint[..16]
                    );
                }
            }
        }
        Command::Trust { action } => match action {
            TrustCmd::List => {
                for p in trust.list() {
                    println!("{}\tsha256:{}", p.name, p.fingerprint);
                }
            }
            TrustCmd::Add { fp, name } => {
                let p = trust.trust(&fp, &name)?;
                println!("trusted {}\tsha256:{}", p.name, p.fingerprint);
            }
            TrustCmd::Remove { fp } => {
                if trust.untrust(&fp)? {
                    println!("removed");
                } else {
                    println!("not found");
                }
            }
        },
        Command::Receive {
            bind,
            out,
            conflict,
            accept_all,
        } => {
            let port = bind
                .rsplit(':')
                .next()
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(DEFAULT_PORT);
            let _disc = DiscoveryHandle::start(cli.name.clone(), id.fingerprint, port, true);
            serve(
                id,
                ReceiveOptions {
                    bind,
                    device_name: cli.name,
                    out_dir: out,
                    live_out_dir: None,
                    conflict: conflict.into(),
                    accept_all,
                    trust_store: Some(trust),
                    approve: None,
                    events: None,
                    on_control: None,
                },
            )
            .await?;
        }
        Command::Send {
            args,
            streams,
            compress,
            chunk_size,
            conflict,
            pin,
            max_kbps,
            discover_timeout,
        } => {
            // If the first positional arg exists on disk (or only 1 arg was passed), auto-detect the receiver.
            let first = &args[0];
            let first_is_target = !PathBuf::from(first).exists()
                && (first.eq_ignore_ascii_case("auto")
                    || first.starts_with("rlsend://")
                    || first.contains(':')
                    || args.len() > 1);
            let (target, paths): (&str, Vec<PathBuf>) = if first_is_target {
                if args.len() < 2 {
                    bail!("missing file/folder path(s) to send");
                }
                (first.as_str(), args[1..].iter().map(PathBuf::from).collect())
            } else {
                ("auto", args.iter().map(PathBuf::from).collect())
            };
            let (addr, pinned_fp) = resolve_target(
                target,
                pin.as_deref(),
                &cli.name,
                id.fingerprint,
                discover_timeout,
            )
            .await?;
            let stats = send_files(
                &id,
                SendOptions {
                    addr,
                    device_name: cli.name,
                    paths,
                    streams,
                    compress,
                    chunk_size,
                    conflict: conflict.into(),
                    pinned_fp,
                    max_bytes_per_sec: max_kbps.map(|k| k.saturating_mul(1024)),
                    control: None,
                    events: None,
                },
            )
            .await?;
            let secs = stats.elapsed.as_secs_f64().max(0.0001);
            let mbps = (stats.bytes_raw as f64 / (1024.0 * 1024.0)) / secs;
            println!(
                "sent {} file(s): {} raw bytes ({} on wire, {} resumed chunk(s)) in {:.2}s ({:.1} MiB/s)",
                stats.files, stats.bytes_raw, stats.bytes_sent, stats.skipped_chunks, secs, mbps
            );
        }
        Command::Text {
            target,
            message,
            pin,
            discover_timeout,
        } => {
            let (addr, pinned_fp) = resolve_target(
                &target,
                pin.as_deref(),
                &cli.name,
                id.fingerprint,
                discover_timeout,
            )
            .await?;
            send_text(&id, &addr, &cli.name, &message, pinned_fp).await?;
            println!("text sent");
        }
    }
    Ok(())
}
