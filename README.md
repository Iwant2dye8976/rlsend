# rlsend

Cross-platform LAN transfer tool for files, folders, compressed archives, and text/clipboard snippets. Built with a Rust core engine, a headless CLI, and a Flutter UI connected via `flutter_rust_bridge`.

- **Version:** `0.3.38`
- **License:** MIT
- **Rust edition:** 2024 (workspace resolver `3`)

## Features

- **Parallel TLS 1.3 transport:** Framed TCP over TLS 1.3 (`rustls` + `ring`) using one control stream and configurable worker streams (default `4`, UI slider `1`–`16`).
- **Chunk verification & resume:** Per-chunk BLAKE3 integrity checks (default chunk size `4 MiB`, max `8 MiB`). Partial transfers are written to `<dest>.rlsend.part` with sidecar state `<dest>.rlsend.state`, then atomically renamed on completion. Supports pause/resume, full cancel, and per-item/prefix cancel.
- **Throughput optimizations:**
  - Optional fast `zstd` compression, automatically skipping already-compressed formats (`.zip`, `.7z`, `.gz`, `.zst`, `.jpg`, `.png`, `.webp`, `.mp4`, `.mkv`, `.mp3`, `.flac`, `.pdf`, etc.).
  - Tiny-file chunk batching (`ChunkBatch` frames for chunks ≤ `64 KiB`, up to `64` chunks per batch).
  - Streaming bundles (`Bundle` frames for sets of `16+` files ≤ `256 KiB`, targeting `2 MiB` payloads, up to `512` files per frame).
  - Optional manual bandwidth limit (KB/s).
  - Live progress sync (`Progress` frames with bytes transferred, speed, ETA, and pause state).
- **Discovery & pairing:** Automatic LAN discovery via mDNS/DNS-SD (`_rlsend._tcp.local.`) and UDP multicast (`239.255.41.234:41235`) / subnet broadcast fallback, plus direct `host:port` connections and `rlsend://pair?ip=...&port=...&fp=...&name=...` pairing URIs with QR codes in the app.
- **Security & trust model:** Persistent per-device Ed25519 self-signed TLS certificate (`cert.der` / `key.der`, `0600` on Unix) identified by SHA-256 fingerprint. Worker streams must match the control peer's certificate fingerprint and present the receiver's CSPRNG session token. Accepted peers can be saved to `trusted_peers.json` for auto-accept.
- **Filesystem safety:** Rejects absolute paths, `..`, `.`, empty segments, `:`, NUL/control characters, Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`), trailing dots/spaces, and symlinks beneath the destination root. Conflict policies: `rename` (default), `skip`, `overwrite`, and `ask`.
- **Optional metadata stripping (app / core API):** Losslessly strips metadata from temporary copies before sending without modifying originals — removes JPEG `APP1`/`APP13`/`COM`, PNG `eXIf`/`tEXt`/`iTXt`/`zTXt`/`tIME`, WebP `EXIF`/`XMP ` (clearing `VP8X` flags), and neutralizes MP4/MOV/M4V `moov` `udta`/`meta` boxes as `free` while preserving file length and chunk offsets. Defaults to off.
- **Flutter client (`app/`):** Send, Receive, and Settings tabs; desktop drag-and-drop (`desktop_drop`); selective folder sending (expand folders to exclude individual files); QR code pairing card; incoming offer approval with optional **Trust device**; text/clipboard snippets; receive-complete dialog with **Open** / **Show in folder**; Android public `Download/rlsend` storage prompt ("All files access").

> **Scope note:** HTTP web-drop fallback is deferred / out of scope for v1 (see [docs/design.md](docs/design.md)).

## Repository Layout

| Path | Description |
| --- | --- |
| `crates/rlsend-proto` | Wire protocol (`PROTO_VERSION = 1`), frame encoder/decoder, constants (`DEFAULT_PORT = 41234`, `DEFAULT_CHUNK_SIZE = 4 MiB`, `MAX_FRAME_LEN = 16 MiB`), and resume range compression. |
| `crates/rlsend-core` | TLS identity, trust store, mDNS/UDP discovery & pairing URIs, parallel chunk/bundle transfer engine, metadata stripping, path sanitization, and atomic file replacement. |
| `crates/rlsend-cli` | Headless `rlsend` CLI for transfers, discovery, pairing, trust management, and benchmarking. |
| `crates/rlsend-ffi` | `flutter_rust_bridge` (`=2.14.0-beta.2`) bindings and async in-process engine (`cdylib`, `staticlib`, `rlib`). |
| `app/` | Flutter cross-platform client (`rlsend_app`). |
| `scripts/build-android.ps1` | PowerShell script to cross-compile `rlsend-ffi` with `cargo-ndk` and build the Android APK. |
| `docs/design.md` | Initial v1 design specification. |

## Prerequisites

- **Rust toolchain** (edition 2024 / Cargo resolver 3) for the workspace crates and CLI.
- **Flutter SDK** (Dart `^3.11.5`) for building or running `app/`.
- **Android builds (optional):** `cargo-ndk` (`cargo install cargo-ndk`), Android SDK + NDK, and Java/JDK.

## Quick Start (CLI)

Build the CLI or run it directly with Cargo:

```powershell
cargo build --release -p rlsend-cli
```

Start a receiver:

```powershell
cargo run -p rlsend-cli -- receive --out received
```

Send files or folders (auto-detects a single receiver on the LAN, or accepts `auto`, a device name, `host:port`, or an `rlsend://pair?...` URI):

```powershell
cargo run -p rlsend-cli -- send path/to/file.bin path/to/folder
cargo run -p rlsend-cli -- send 192.168.1.42:41234 path/to/file.bin --streams 8 --compress
```

Send a text snippet:

```powershell
cargo run -p rlsend-cli -- text auto "hello from rlsend"
```

### CLI Commands

Global options: `--config-dir <PATH>` (default `.rlsend`), `--name <NAME>` (default `rlsend-cli`).

| Command | Description |
| --- | --- |
| `whoami` | Print this device's Ed25519 certificate SHA-256 fingerprint. |
| `pair-uri [--port 41234]` | Print an `rlsend://pair?...` URI using the first detected LAN IP. |
| `discover [--seconds 4]` | Discover `rlsend` peers on the LAN via mDNS and UDP multicast/broadcast. |
| `trust list` | List trusted peer fingerprints. |
| `trust add <FP> <NAME>` | Trust a peer SHA-256 fingerprint for auto-accept on receive. |
| `trust remove <FP>` | Remove a peer fingerprint from the trust store. |
| `receive [--bind 0.0.0.0:41234] [--out received] [--conflict rename] [--accept-all]` | Listen for incoming files, folders, or text snippets. |
| `send <TARGET?> <PATHS...> [--streams 4] [--compress] [--chunk-size 4194304] [--conflict rename] [--pin <FP>] [--max-kbps <N>] [--discover-timeout 5]` | Send one or more files or folders. If the first argument exists on disk (or only one argument is given), target defaults to `auto`. |
| `text <TARGET> <MESSAGE> [--pin <FP>] [--discover-timeout 5]` | Send a text snippet to `auto`, a device name, `host:port`, or a pairing URI. |

`--conflict` accepts `ask`, `rename` (default), `skip`, or `overwrite`.

## Building the Flutter App

### Windows

Build the Rust FFI DLL first (`app/windows/CMakeLists.txt` automatically bundles `target/release/rlsend_ffi.dll`):

```powershell
cargo build -p rlsend-ffi --release
Push-Location app
flutter build windows --release
Pop-Location
```

### Android

Use [scripts/build-android.ps1](scripts/build-android.ps1), which builds `librlsend_ffi.so` into `app/android/app/src/main/jniLibs/<abi>/` and invokes `flutter build apk`:

```powershell
.\scripts\build-android.ps1 -Release -Abi arm64-v8a
```

Supported flags:
- `-Release`: build a release APK (defaults to debug).
- `-Abi`: `arm64-v8a` (default), `armeabi-v7a`, or `x86_64`.
- `-SdkRoot <PATH>`: Android SDK path (defaults to `$env:ANDROID_HOME`, or `D:\android-sdk` if unset).

The script also loads optional machine-local variables (`CARGO_BIN`, `JAVA_HOME`, `ANDROID_HOME`) from a gitignored `.env` file in the repository root.

> **Note:** `app/android/app/build.gradle.kts` currently signs `release` builds with debug keys.

### FFI Bindings

`flutter_rust_bridge` codegen is configured in [app/flutter_rust_bridge.yaml](app/flutter_rust_bridge.yaml) (`rust_input: crate::api`, `rust_root: ../crates/rlsend-ffi/`, `dart_output: lib/src/rust`).

## Protocol Overview

All streams use length-prefixed binary frames:

```
[len: u32 LE][tag: u8][payload: len bytes]
```

Hard cap: `MAX_FRAME_LEN = 16 MiB`.

- **JSON control frames:** `Hello` (`1`), `Offer` (`2`), `OfferReply` (`3`), `Text` (`5`), `Done` (`6`), `Error` (`7`), `CancelFile` (`8`), `Progress` (`9`).
- **Binary bulk frames:** `Chunk` (`4`), `ChunkBatch` (`10`), `Bundle` (`11`) — include raw headers (`file_id`, `chunk_idx`, `raw_len`, flags including `FLAG_ZSTD`, and 32-byte BLAKE3 hash) without JSON overhead.

## Configuration & Ports

- **Transfer port:** TCP `41234` (configurable via `--bind` / `--port`).
- **Discovery:** mDNS `_rlsend._tcp.local.` and UDP `239.255.41.234:41235` multicast/broadcast fallback.
- **Stored files** (in `--config-dir`, default `.rlsend/` for CLI):
  - `cert.der`, `key.der`: persistent Ed25519 TLS identity.
  - `trusted_peers.json`: trusted peer SHA-256 fingerprints.
  - `settings.conf`: persisted app settings (name, output dir, conflict policy, streams, compression, bandwidth limit).

## Testing & Development

Run the Rust workspace test suite:

```powershell
cargo test --workspace
```

Run Flutter tests:

```powershell
Push-Location app
flutter test
Pop-Location
```

See [AGENTS.md](AGENTS.md) for repository working conventions (testing, `target/` size limit, versioning, and commit prefix rules) and [docs/design.md](docs/design.md) for the v1 design spec.

## License

MIT — see `Cargo.toml`.
