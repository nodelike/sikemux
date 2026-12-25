//! How messages are framed. Every frame is a 4-byte big-endian length, then
//! one kind byte, then the payload. The length counts the kind byte and the
//! payload. Control frames carry JSON; terminal bytes travel raw in their own
//! frame kinds.

use std::borrow::Cow;
use std::io::{self, Read, Write};

use crate::pty::shell_protocol::ShellMetadataSnapshot;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use serde::{Deserialize, Serialize};

use super::{RequestId, SessionId, StreamId, MAX_FRAME_BYTES};

pub const COMPRESSION_DEFLATE: &str = "deflate";
/// Frames shorter than this travel uncompressed; deflate overhead is not worth it.
pub const COMPRESS_THRESHOLD: usize = 1536;
const COMPRESSED_BIT: u8 = 0x80;

/// Wire frame compression negotiated in `Hello` / `HelloAck`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameCompression {
    #[default]
    None,
    Deflate,
}

impl FrameCompression {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            COMPRESSION_DEFLATE => Some(Self::Deflate),
            _ => None,
        }
    }

    pub fn as_str(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Deflate => Some(COMPRESSION_DEFLATE),
        }
    }

    pub fn offered() -> Vec<String> {
        vec![COMPRESSION_DEFLATE.into()]
    }

    pub fn negotiate(offered: &[String]) -> Self {
        if offered.iter().any(|name| name == COMPRESSION_DEFLATE) {
            Self::Deflate
        } else {
            Self::None
        }
    }
}

/// Compresses an encoded frame when `compression` is active and the compressed
/// form is strictly smaller than the original frame.
pub fn compress_frame(compression: FrameCompression, frame: &[u8]) -> Cow<'_, [u8]> {
    if compression == FrameCompression::None {
        return Cow::Borrowed(frame);
    }
    let Some((&kind, payload)) = frame.get(4..).and_then(<[u8]>::split_first) else {
        return Cow::Borrowed(frame);
    };
    if (kind & COMPRESSED_BIT) != 0 || payload.len() < COMPRESS_THRESHOLD {
        return Cow::Borrowed(frame);
    }
    let mut out = Vec::with_capacity(5 + payload.len() / 2);
    out.extend_from_slice(&[0u8; 4]);
    out.push(kind | COMPRESSED_BIT);
    let mut encoder = DeflateEncoder::new(out, flate2::Compression::fast());
    if encoder.write_all(payload).is_err() {
        return Cow::Borrowed(frame);
    }
    let Ok(mut out) = encoder.finish() else {
        return Cow::Borrowed(frame);
    };
    if out.len() >= frame.len() {
        return Cow::Borrowed(frame);
    }
    let length = (out.len() - 4) as u32;
    if let Some(header) = out.get_mut(..4) {
        header.copy_from_slice(&length.to_be_bytes());
    }
    Cow::Owned(out)
}

fn decompress_payload(
    compression: FrameCompression,
    payload: &[u8],
    max_payload: usize,
) -> io::Result<Vec<u8>> {
    match compression {
        FrameCompression::None => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "compressed frame received without negotiated compression",
        )),
        FrameCompression::Deflate => {
            let mut decoder = DeflateDecoder::new(payload).take((max_payload + 1) as u64);
            let mut out = Vec::with_capacity(payload.len().saturating_mul(3).min(max_payload));
            decoder.read_to_end(&mut out)?;
            if out.len() > max_payload {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "decompressed frame exceeds maximum size",
                ));
            }
            Ok(out)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameKind {
    Control = 0,
    /// Core to client, a terminal's cells changing: stream id (u32 BE), then
    /// a frame as `sikemux-grid` lays it out.
    Grid = 1,
    /// Core to client, answering an attach: request id (u64 BE), session id
    /// (u64 BE), stream id (u32 BE), header length (u32 BE), [`AttachHeader`]
    /// JSON, then the first frame of the stream, holding the whole screen.
    Snapshot = 2,
    /// Client to core, a write: request id (u64 BE), session id (u64 BE), then
    /// the bytes for the terminal. Answered like any other request.
    Input = 3,
    /// Core to client, answering [`Request::TerminalLines`]: request id
    /// (u64 BE), then the lines as `sikemux-grid` lays them out.
    Lines = 4,
    /// A request every core answers, whatever protocol version it speaks:
    /// sent instead of a hello, and answered once.
    Frozen = 0x46,
}

impl FrameKind {
    fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Control),
            1 => Some(Self::Grid),
            2 => Some(Self::Snapshot),
            3 => Some(Self::Input),
            4 => Some(Self::Lines),
            0x46 => Some(Self::Frozen),
            _ => None,
        }
    }
}

pub fn encode_frozen<T: Serialize>(message: &T) -> serde_json::Result<Vec<u8>> {
    encode_json_frame(FrameKind::Frozen, &[], message, &[])
}

#[derive(Debug)]
pub struct Frame {
    pub kind: FrameKind,
    pub payload: Vec<u8>,
}

const _: () = {
    assert!(std::mem::size_of::<FrameKind>() <= 1);
    assert!(std::mem::size_of::<FrameCompression>() <= 1);
};

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<Frame>() <= 32);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachHeader {
    pub shell: Option<ShellMetadataSnapshot>,
    /// The session's `Exited` event was sent before this snapshot, so the
    /// client will not hear of the exit again.
    pub exited: bool,
}

pub fn encode_frame(kind: FrameKind, parts: &[&[u8]]) -> Vec<u8> {
    let payload_len: usize = parts.iter().map(|part| part.len()).sum();
    let mut frame = Vec::with_capacity(5 + payload_len);
    frame.extend_from_slice(&((payload_len + 1) as u32).to_be_bytes());
    frame.push(kind as u8);
    for part in parts {
        frame.extend_from_slice(part);
    }
    frame
}

fn encode_json_frame<T: Serialize>(
    kind: FrameKind,
    prefix: &[u8],
    message: &T,
    suffix: &[u8],
) -> serde_json::Result<Vec<u8>> {
    let mut frame = Vec::with_capacity(5 + prefix.len() + suffix.len() + 64);
    frame.extend_from_slice(&[0u8; 4]);
    frame.push(kind as u8);
    frame.extend_from_slice(prefix);
    serde_json::to_writer(&mut frame, message)?;
    frame.extend_from_slice(suffix);
    let length = (frame.len() - 4) as u32;
    if let Some(header) = frame.get_mut(..4) {
        header.copy_from_slice(&length.to_be_bytes());
    }
    Ok(frame)
}

pub fn encode_control<T: Serialize>(message: &T) -> serde_json::Result<Vec<u8>> {
    encode_json_frame(FrameKind::Control, &[], message, &[])
}

/// How [`encode_device_view`] opens and closes a device view's control frame. Clients and the
/// core build on this one layout, so a view costs neither side a decoded tree.
const DEVICE_VIEW_OPENS: &[u8] = br#"{"type":"event","event":{"kind":"deviceView","view":"#;
const DEVICE_VIEW_CLOSES: &[u8] = b"}}";

/// A control frame holding [`super::Event::DeviceView`], from the view's own type.
pub fn encode_device_view<T: Serialize>(view: &T) -> serde_json::Result<Vec<u8>> {
    encode_json_frame(
        FrameKind::Control,
        DEVICE_VIEW_OPENS,
        view,
        DEVICE_VIEW_CLOSES,
    )
}

/// The view a control frame from [`encode_device_view`] holds, as the core's JSON.
pub fn device_view_json(payload: &[u8]) -> Option<&str> {
    let view = payload
        .strip_prefix(DEVICE_VIEW_OPENS)?
        .strip_suffix(DEVICE_VIEW_CLOSES)?;
    std::str::from_utf8(view).ok()
}

pub fn encode_grid(stream: StreamId, frame: &[u8]) -> Vec<u8> {
    encode_frame(FrameKind::Grid, &[&stream.to_be_bytes(), frame])
}

pub fn encode_input(request_id: RequestId, id: SessionId, bytes: &[u8]) -> Vec<u8> {
    encode_frame(
        FrameKind::Input,
        &[&request_id.to_be_bytes(), &id.to_be_bytes(), bytes],
    )
}

pub fn encode_snapshot(
    request_id: RequestId,
    id: SessionId,
    stream: StreamId,
    header: &AttachHeader,
    frame: &[u8],
) -> serde_json::Result<Vec<u8>> {
    let header = serde_json::to_vec(header)?;
    Ok(encode_frame(
        FrameKind::Snapshot,
        &[
            &request_id.to_be_bytes(),
            &id.to_be_bytes(),
            &stream.to_be_bytes(),
            &(header.len() as u32).to_be_bytes(),
            &header,
            frame,
        ],
    ))
}

pub fn encode_lines(request_id: RequestId, lines: &[u8]) -> Vec<u8> {
    encode_frame(FrameKind::Lines, &[&request_id.to_be_bytes(), lines])
}

fn split_u64(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let (head, rest) = bytes.split_first_chunk::<8>()?;
    Some((u64::from_be_bytes(*head), rest))
}

fn split_u32(bytes: &[u8]) -> Option<(u32, &[u8])> {
    let (head, rest) = bytes.split_first_chunk::<4>()?;
    Some((u32::from_be_bytes(*head), rest))
}

pub fn decode_grid(payload: &[u8]) -> Option<(StreamId, &[u8])> {
    split_u32(payload)
}

pub fn decode_input(payload: &[u8]) -> Option<(RequestId, SessionId, &[u8])> {
    let (request_id, rest) = split_u64(payload)?;
    let (id, bytes) = split_u64(rest)?;
    Some((request_id, id, bytes))
}

/// The parts of an attach's answer.
pub struct Snapshot<'a> {
    pub request_id: RequestId,
    pub id: SessionId,
    pub stream: StreamId,
    pub header: AttachHeader,
    pub frame: &'a [u8],
}

pub fn decode_snapshot(payload: &[u8]) -> Option<Snapshot<'_>> {
    let (request_id, rest) = split_u64(payload)?;
    let (id, rest) = split_u64(rest)?;
    let (stream, rest) = split_u32(rest)?;
    let (header_len, rest) = split_u32(rest)?;
    let header_len = header_len as usize;
    if header_len > rest.len() {
        return None;
    }
    let (header, frame) = rest.split_at(header_len);
    let header = serde_json::from_slice(header).ok()?;
    Some(Snapshot {
        request_id,
        id,
        stream,
        header,
        frame,
    })
}

pub fn decode_lines(payload: &[u8]) -> Option<(RequestId, &[u8])> {
    split_u64(payload)
}

/// Whether a frame from [`encode_frame`] is small enough for the other side
/// to read.
pub fn fits(frame: &[u8]) -> bool {
    frame.len() <= MAX_FRAME_BYTES + 5
}

fn frame_length(header: [u8; 4], max_payload: usize) -> io::Result<usize> {
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > max_payload + 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {length} is out of range"),
        ));
    }
    Ok(length)
}

/// A frame is read in chunks that double from this size, so a peer that
/// declares a long frame without sending it never gets room made for it.
const FIRST_CHUNK_BYTES: usize = 64 * 1024;

/// Grows `body` toward `length` and answers with the new room to read into.
fn next_chunk(body: &mut Vec<u8>, length: usize) -> Option<&mut [u8]> {
    let start = body.len();
    if start >= length {
        return None;
    }
    let end = (start * 2).max(FIRST_CHUNK_BYTES).min(length);
    body.resize(end, 0);
    body.get_mut(start..)
}

fn parse_kind(byte: u8) -> io::Result<FrameKind> {
    FrameKind::from_byte(byte)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unknown frame kind"))
}

pub fn read_frame_sync<R: Read>(reader: &mut R) -> io::Result<Option<Frame>> {
    let mut header = [0u8; 4];
    match reader.read_exact(&mut header) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = frame_length(header, MAX_FRAME_BYTES)?;
    let mut kind_byte = [0u8; 1];
    reader.read_exact(&mut kind_byte)?;
    let kind = parse_kind(kind_byte[0])?;
    let payload_len = length - 1;
    let mut payload = Vec::new();
    while let Some(chunk) = next_chunk(&mut payload, payload_len) {
        reader.read_exact(chunk)?;
    }
    Ok(Some(Frame { kind, payload }))
}

pub async fn read_frame<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
) -> io::Result<Option<Frame>> {
    read_frame_within_with(reader, MAX_FRAME_BYTES, FrameCompression::None).await
}

pub async fn read_frame_with<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    compression: FrameCompression,
) -> io::Result<Option<Frame>> {
    read_frame_within_with(reader, MAX_FRAME_BYTES, compression).await
}

/// Refuses a frame longer than `max_payload` before reading it.
pub async fn read_frame_within<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    max_payload: usize,
) -> io::Result<Option<Frame>> {
    read_frame_within_with(reader, max_payload, FrameCompression::None).await
}

/// Like [`read_frame_within`], accepting frames compressed with `compression`.
pub async fn read_frame_within_with<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    max_payload: usize,
    compression: FrameCompression,
) -> io::Result<Option<Frame>> {
    use tokio::io::AsyncReadExt;
    let mut header = [0u8; 4];
    match reader.read_exact(&mut header).await {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = frame_length(header, max_payload)?;
    let mut kind_byte = [0u8; 1];
    reader.read_exact(&mut kind_byte).await?;
    let compressed = (kind_byte[0] & COMPRESSED_BIT) != 0;
    let kind = parse_kind(kind_byte[0] & !COMPRESSED_BIT)?;
    let payload_len = length - 1;
    let mut payload = Vec::new();
    while let Some(chunk) = next_chunk(&mut payload, payload_len) {
        reader.read_exact(chunk).await?;
    }
    let payload = if compressed {
        decompress_payload(compression, &payload, max_payload)?
    } else {
        payload
    };
    Ok(Some(Frame { kind, payload }))
}
