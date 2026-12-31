use serde::{Deserialize, Serialize};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const PROTO_VERSION: u16 = 1;
pub const DEFAULT_PORT: u16 = 41234;
pub const DEFAULT_CHUNK_SIZE: u32 = 4 * 1024 * 1024;
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;
pub const CHUNK_HEADER_LEN: usize = 4 + 4 + 4 + 1 + 32;
pub const FLAG_ZSTD: u8 = 1;

const TAG_HELLO: u8 = 1;
const TAG_OFFER: u8 = 2;
const TAG_OFFER_REPLY: u8 = 3;
const TAG_CHUNK: u8 = 4;
const TAG_TEXT: u8 = 5;
const TAG_DONE: u8 = 6;
const TAG_ERROR: u8 = 7;
const TAG_CANCEL_FILE: u8 = 8;
const TAG_PROGRESS: u8 = 9;
const TAG_CHUNK_BATCH: u8 = 10;
const TAG_BUNDLE: u8 = 11;
pub const BUNDLE_HEADER_LEN: usize = 1 + 4 + 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictPolicy {
    Ask,
    #[default]
    Rename,
    Skip,
    Overwrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Control,
    Worker,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub version: u16,
    pub device_name: String,
    pub role: Role,
    pub session_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMeta {
    pub id: u32,
    pub rel_path: String,
    pub size: u64,
    pub mtime_secs: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub files: Vec<FileMeta>,
    pub chunk_size: u32,
    pub conflict: ConflictPolicy,
    #[serde(default)]
    pub progress_sync: bool,
    #[serde(default)]
    pub chunk_batch: bool,
    #[serde(default)]
    pub bundle_stream: bool,
    #[serde(default)]
    pub bundle_files: u64,
    #[serde(default)]
    pub bundle_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressSync {
    pub done_bytes: u64,
    pub bytes_per_sec: u64,
    pub eta_secs: Option<u64>,
    #[serde(default)]
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileResume {
    pub id: u32,
    /// Half-open chunk index intervals `[start, end)` already verified on disk.
    pub completed_ranges: Vec<(u32, u32)>,
    pub skip: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferReply {
    pub accepted: bool,
    pub reason: Option<String>,
    pub session_token: Option<String>,
    pub resume: Vec<FileResume>,
    #[serde(default)]
    pub chunk_batch: bool,
    #[serde(default)]
    pub bundle_stream: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleFrame {
    pub compressed: bool,
    pub raw_len: u32,
    pub hash: [u8; 32],
    /// Raw or zstd-compressed serialized bundle payload.
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkFrame {
    pub file_id: u32,
    pub chunk_idx: u32,
    pub raw_len: u32,
    pub compressed: bool,
    pub hash: [u8; 32],
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {
    pub ok: bool,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Hello(Hello),
    Offer(Offer),
    OfferReply(OfferReply),
    Chunk(ChunkFrame),
    Text(String),
    Done(Done),
    Error(String),
    CancelFile(u32),
    Progress(ProgressSync),
    ChunkBatch(Vec<ChunkFrame>),
    Bundle(BundleFrame),
}

pub async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, frame: &Frame) -> io::Result<()> {
    let (tag, payload) = match frame {
        Frame::Hello(v) => (TAG_HELLO, encode_json(v)?),
        Frame::Offer(v) => (TAG_OFFER, encode_json(v)?),
        Frame::OfferReply(v) => (TAG_OFFER_REPLY, encode_json(v)?),
        Frame::Text(v) => (TAG_TEXT, encode_json(v)?),
        Frame::Done(v) => (TAG_DONE, encode_json(v)?),
        Frame::Error(v) => (TAG_ERROR, encode_json(v)?),
        Frame::CancelFile(v) => (TAG_CANCEL_FILE, encode_json(v)?),
        Frame::Progress(v) => (TAG_PROGRESS, encode_json(v)?),
        Frame::Chunk(c) => {
            let len = CHUNK_HEADER_LEN
                .checked_add(c.data.len())
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "chunk too large"))?;
            if len > MAX_FRAME_LEN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("frame length {len} exceeds limit {MAX_FRAME_LEN}"),
                ));
            }
            let mut hdr = [0u8; 5 + CHUNK_HEADER_LEN];
            hdr[..4].copy_from_slice(&(len as u32).to_le_bytes());
            hdr[4] = TAG_CHUNK;
            hdr[5..9].copy_from_slice(&c.file_id.to_le_bytes());
            hdr[9..13].copy_from_slice(&c.chunk_idx.to_le_bytes());
            hdr[13..17].copy_from_slice(&c.raw_len.to_le_bytes());
            hdr[17] = if c.compressed { FLAG_ZSTD } else { 0 };
            hdr[18..50].copy_from_slice(&c.hash);
            w.write_all(&hdr).await?;
            w.write_all(&c.data).await?;
            return Ok(());
        }
        Frame::ChunkBatch(chunks) => {
            let mut len = 4usize;
            for c in chunks {
                len = len
                    .checked_add(CHUNK_HEADER_LEN + 4)
                    .and_then(|v| v.checked_add(c.data.len()))
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "batch too large"))?;
            }
            if len > MAX_FRAME_LEN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("batch length {len} exceeds limit {MAX_FRAME_LEN}"),
                ));
            }
            let mut buf = Vec::with_capacity(5 + len);
            buf.extend_from_slice(&(len as u32).to_le_bytes());
            buf.push(TAG_CHUNK_BATCH);
            buf.extend_from_slice(&(chunks.len() as u32).to_le_bytes());
            for c in chunks {
                buf.extend_from_slice(&c.file_id.to_le_bytes());
                buf.extend_from_slice(&c.chunk_idx.to_le_bytes());
                buf.extend_from_slice(&c.raw_len.to_le_bytes());
                buf.push(if c.compressed { FLAG_ZSTD } else { 0 });
                buf.extend_from_slice(&c.hash);
                buf.extend_from_slice(&(c.data.len() as u32).to_le_bytes());
                buf.extend_from_slice(&c.data);
            }
            w.write_all(&buf).await?;
            return Ok(());
        }
        Frame::Bundle(b) => {
            let len = BUNDLE_HEADER_LEN
                .checked_add(b.data.len())
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bundle too large"))?;
            if len > MAX_FRAME_LEN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("bundle frame length {len} exceeds limit {MAX_FRAME_LEN}"),
                ));
            }
            let mut hdr = [0u8; 5 + BUNDLE_HEADER_LEN];
            hdr[..4].copy_from_slice(&(len as u32).to_le_bytes());
            hdr[4] = TAG_BUNDLE;
            hdr[5] = if b.compressed { FLAG_ZSTD } else { 0 };
            hdr[6..10].copy_from_slice(&b.raw_len.to_le_bytes());
            hdr[10..42].copy_from_slice(&b.hash);
            w.write_all(&hdr).await?;
            w.write_all(&b.data).await?;
            return Ok(());
        }
    };
    if payload.len() > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("frame length {} exceeds limit {MAX_FRAME_LEN}", payload.len()),
        ));
    }
    let mut hdr = [0u8; 5];
    hdr[..4].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    hdr[4] = tag;
    w.write_all(&hdr).await?;
    w.write_all(&payload).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Frame> {
    let mut hdr = [0u8; 5];
    r.read_exact(&mut hdr).await?;
    let len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
    let tag = hdr[4];
    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {len} exceeds limit {MAX_FRAME_LEN}"),
        ));
    }
    if tag == TAG_CHUNK {
        if len < CHUNK_HEADER_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated chunk header",
            ));
        }
        let mut chdr = [0u8; CHUNK_HEADER_LEN];
        r.read_exact(&mut chdr).await?;
        let mut data = vec![0u8; len - CHUNK_HEADER_LEN];
        r.read_exact(&mut data).await?;
        let file_id = u32::from_le_bytes(chdr[0..4].try_into().unwrap());
        let chunk_idx = u32::from_le_bytes(chdr[4..8].try_into().unwrap());
        let raw_len = u32::from_le_bytes(chdr[8..12].try_into().unwrap());
        let flags = chdr[12];
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&chdr[13..45]);
        return Ok(Frame::Chunk(ChunkFrame {
            file_id,
            chunk_idx,
            raw_len,
            compressed: (flags & FLAG_ZSTD) != 0,
            hash,
            data,
        }));
    }
    if tag == TAG_BUNDLE {
        if len < BUNDLE_HEADER_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated bundle header",
            ));
        }
        let mut bhdr = [0u8; BUNDLE_HEADER_LEN];
        r.read_exact(&mut bhdr).await?;
        let mut data = vec![0u8; len - BUNDLE_HEADER_LEN];
        r.read_exact(&mut data).await?;
        let flags = bhdr[0];
        let raw_len = u32::from_le_bytes(bhdr[1..5].try_into().unwrap());
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&bhdr[5..37]);
        return Ok(Frame::Bundle(BundleFrame {
            compressed: (flags & FLAG_ZSTD) != 0,
            raw_len,
            hash,
            data,
        }));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    match tag {
        TAG_HELLO => Ok(Frame::Hello(decode_json(&buf)?)),
        TAG_OFFER => Ok(Frame::Offer(decode_json(&buf)?)),
        TAG_OFFER_REPLY => Ok(Frame::OfferReply(decode_json(&buf)?)),
        TAG_TEXT => Ok(Frame::Text(decode_json(&buf)?)),
        TAG_DONE => Ok(Frame::Done(decode_json(&buf)?)),
        TAG_ERROR => Ok(Frame::Error(decode_json(&buf)?)),
        TAG_CANCEL_FILE => Ok(Frame::CancelFile(decode_json(&buf)?)),
        TAG_PROGRESS => Ok(Frame::Progress(decode_json(&buf)?)),
        TAG_CHUNK_BATCH => {
            if buf.len() < 4 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "truncated chunk batch count",
                ));
            }
            let count = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
            let mut pos = 4usize;
            let mut chunks = Vec::with_capacity(count.min(buf.len() / (CHUNK_HEADER_LEN + 4)));
            for _ in 0..count {
                if buf.len().saturating_sub(pos) < CHUNK_HEADER_LEN + 4 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "truncated chunk batch header",
                    ));
                }
                let file_id = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap());
                let chunk_idx = u32::from_le_bytes(buf[pos + 4..pos + 8].try_into().unwrap());
                let raw_len = u32::from_le_bytes(buf[pos + 8..pos + 12].try_into().unwrap());
                let flags = buf[pos + 12];
                let mut hash = [0u8; 32];
                hash.copy_from_slice(&buf[pos + 13..pos + 45]);
                let data_len = u32::from_le_bytes(buf[pos + 45..pos + 49].try_into().unwrap()) as usize;
                pos += CHUNK_HEADER_LEN + 4;
                if buf.len().saturating_sub(pos) < data_len {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "truncated chunk batch payload",
                    ));
                }
                let data = buf[pos..pos + data_len].to_vec();
                pos += data_len;
                chunks.push(ChunkFrame {
                    file_id,
                    chunk_idx,
                    raw_len,
                    compressed: (flags & FLAG_ZSTD) != 0,
                    hash,
                    data,
                });
            }
            if pos != buf.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "trailing bytes in chunk batch",
                ));
            }
            Ok(Frame::ChunkBatch(chunks))
        }
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown frame tag {other}"),
        )),
    }
}

fn encode_json<T: Serialize>(v: &T) -> io::Result<Vec<u8>> {
    serde_json::to_vec(v).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
}

fn decode_json<T: for<'de> Deserialize<'de>>(buf: &[u8]) -> io::Result<T> {
    serde_json::from_slice(buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Collapse a list of chunk indices into sorted, non-overlapping half-open `[start, end)` ranges.
pub fn compress_ranges(mut indices: Vec<u32>) -> Vec<(u32, u32)> {
    if indices.is_empty() {
        return Vec::new();
    }
    indices.sort_unstable();
    indices.dedup();
    let mut out = Vec::new();
    let mut start = indices[0];
    let mut end = start.saturating_add(1);
    for idx in indices.into_iter().skip(1) {
        if idx == end {
            end = end.saturating_add(1);
        } else {
            out.push((start, end));
            start = idx;
            end = idx.saturating_add(1);
        }
    }
    out.push((start, end));
    out
}

pub fn range_contains(ranges: &[(u32, u32)], idx: u32) -> bool {
    ranges.iter().any(|&(s, e)| idx >= s && idx < e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_roundtrip_and_limits() {
        let frames = vec![
            Frame::Hello(Hello {
                version: PROTO_VERSION,
                device_name: "desk".into(),
                role: Role::Control,
                session_token: None,
            }),
            Frame::Chunk(ChunkFrame {
                file_id: 7,
                chunk_idx: 2,
                raw_len: 5,
                compressed: true,
                hash: [0xAB; 32],
                data: b"hello".to_vec(),
            }),
            Frame::Text("clip".into()),
            Frame::CancelFile(42),
            Frame::Progress(ProgressSync {
                done_bytes: 4096,
                bytes_per_sec: 1024,
                eta_secs: Some(3),
                paused: true,
            }),
            Frame::ChunkBatch(vec![
                ChunkFrame {
                    file_id: 1,
                    chunk_idx: 0,
                    raw_len: 3,
                    compressed: false,
                    hash: [0x11; 32],
                    data: b"abc".to_vec(),
                },
                ChunkFrame {
                    file_id: 2,
                    chunk_idx: 0,
                    raw_len: 2,
                    compressed: true,
                    hash: [0x22; 32],
                    data: b"xy".to_vec(),
                },
            ]),
            Frame::Bundle(BundleFrame {
                compressed: true,
                raw_len: 12,
                hash: [0x33; 32],
                data: b"packed".to_vec(),
            }),
        ];

        let mut wire = Vec::new();
        for f in &frames {
            write_frame(&mut wire, f).await.unwrap();
        }
        let mut cursor = io::Cursor::new(wire);
        for expected in frames {
            assert_eq!(read_frame(&mut cursor).await.unwrap(), expected);
        }

        // Reject oversized frame header before allocating.
        let mut bad = Vec::new();
        bad.extend_from_slice(&((MAX_FRAME_LEN as u32) + 1).to_le_bytes());
        bad.push(TAG_TEXT);
        let err = read_frame(&mut io::Cursor::new(bad)).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // Reject truncated chunk header.
        let mut trunc = Vec::new();
        trunc.extend_from_slice(&10u32.to_le_bytes());
        trunc.push(TAG_CHUNK);
        trunc.extend_from_slice(&[0u8; 10]);
        let err = read_frame(&mut io::Cursor::new(trunc)).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn ranges_compress_and_match() {
        let r = compress_ranges(vec![5, 2, 0, 1, 2, 6, 9]);
        assert_eq!(r, vec![(0, 3), (5, 7), (9, 10)]);
        assert!(range_contains(&r, 1));
        assert!(!range_contains(&r, 3));
        assert!(range_contains(&r, 9));
    }
}
