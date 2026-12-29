# rlsend — Design Spec (v1)

Cross-platform LAN transfer app for files, folders, compressed archives, and text/clipboard snippets.

## Architecture

- **Targets:** Windows, macOS, Linux, Android, iOS.
- **Stack:** Rust core library + Flutter UI via `flutter_rust_bridge`.
- **Scope (v1):** App-to-app only. HTTP web drop fallback deferred (keep transport pluggable).
- **Monorepo layout:**
  - `crates/rlsend-proto` — wire framing, protocol version, message types, constants.
  - `crates/rlsend-core` — TLS identity/trust store, discovery, parallel TCP transport, BLAKE3 chunking & resume engine, optional `zstd`, path sanitization, rate limiter.
  - `crates/rlsend-cli` — headless CLI for testing & LAN throughput benchmarking.
  - `app/` — Flutter cross-platform UI (added after core/CLI is proven).

## Protocol & Performance

- **Transport:** Parallel framed TCP + TLS 1.3 (`rustls` with `ring`). One control stream + configurable worker streams (default `4`).
- **Frame format:** `[len: u32 LE][tag: u8][payload: len bytes]`, hard cap `MAX_FRAME_LEN = 16 MiB`.
  - Control messages (`Hello`, `Offer`, `OfferReply`, `Text`, `Done`, `Error`): JSON.
  - Bulk data (`Chunk`): raw binary header (`file_id`, `chunk_idx`, `raw_len`, `flags`, `blake3[32]`) + chunk bytes (no JSON overhead).
- **Folders & compressed files:**
  - Preserve directory trees natively as relative paths.
  - Smart batching for tiny files (planned after baseline benchmark).
  - Skip compression for already-compressed extensions (`.zip`, `.7z`, `.gz`, `.zst`, `.xz`, `.bz2`, `.rar`, `.jpg`, `.png`, `.webp`, `.mp4`, `.mkv`, `.mp3`, `.flac`, etc.).
  - Optional fast `zstd` (level 1) on compressible chunks; falls back to raw if compressed bytes aren't smaller.
- **Bandwidth control:** Optional manual rate limit and max parallel streams setting.

## Integrity, Resume & Filesystem Safety

- **Chunk verification:** BLAKE3 hash per chunk (default chunk size `4 MiB`), verified on receive before marking chunk complete.
- **Resumable transfers:** Partial files written as `<dest>.rlsend.part` with sidecar state `<dest>.rlsend.state` recording completed chunk ranges and expected size/chunk size. Atomic rename on completion. Supports pause/resume/cancel.
- **Conflict policy:** `ask` / `rename` / `skip` / `overwrite`.
- **Trust-boundary safety (non-negotiable):**
  - Reject absolute paths, `..`, drive prefixes, NUL bytes, Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`), and trailing dots/spaces.
  - Reject symlinks (do not follow outside root).
  - Worker TLS connections must match the control peer's cert fingerprint and present the receiver's CSPRNG 32-byte `session_token` (constant-time check).

## Discovery & Security

- **Discovery:** mDNS/DNS-SD + UDP multicast/broadcast fallback, plus manual IP and QR/short pairing code for restricted/isolated LANs.
- **Identity:** Persistent per-device Ed25519 self-signed TLS certificate (`rcgen` + `rustls`), identified by SHA-256 fingerprint.
- **Trust model:** Accept/Reject prompt for new peers, with optional **Trust device** (pin cert fingerprint + auto-accept future transfers).

## v1 UX Features

- Files, folders, archives, and text/clipboard snippet sending.
- Drag-and-drop (desktop) + OS Share sheet (mobile).
- Desktop system tray / run in background.
- Manual bandwidth cap and parallel stream count settings.
- *Out of scope for v1:* Transfer history log, HTTP web drop.

## Milestones

1. **M1 (current):** Cargo workspace (`rlsend-proto`, `rlsend-core`, `rlsend-cli`) with TLS 1.3 parallel chunk transfer, BLAKE3 verification, `.part` resume, optional `zstd`, conflict policy, path sanitization, text send, and unit/loopback tests.
2. **M2:** Discovery (mDNS + UDP fallback), persistent trust store, rate limiter, tiny-file batching, LAN throughput benchmarks.
3. **M3:** `flutter_rust_bridge` bindings + Flutter UI (`app/`) with drag-and-drop, share sheet, tray, QR pairing, pause/resume controls.
