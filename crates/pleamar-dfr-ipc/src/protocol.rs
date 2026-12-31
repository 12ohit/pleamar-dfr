//! Binary length-prefixed framing and message codecs for `pleamar-dfrd` <-> `pleamar-dfr`.

use crate::{IpcError, Result};
use pleamar_dfr_hal::{
    DisplayGeometry, KeyAction, KeyCode, Orientation, PixelFormat, TouchEvent, TouchPhase,
    TouchbarVariant, UserConfig,
};
use std::io::{IoSlice, Read, Write};

/// Current wire protocol version.
pub const PROTOCOL_VERSION: u16 = 3;

/// Maximum single IPC message payload (8 MiB, safely above any Touch Bar frame).
pub const MAX_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;

const TAG_CLIENT_FRAME: u8 = 1;
const TAG_CLIENT_KEY: u8 = 2;
const TAG_CLIENT_BRIGHTNESS: u8 = 3;
const TAG_CLIENT_BLANKED: u8 = 4;
const TAG_CLIENT_PING: u8 = 5;
const TAG_CLIENT_APPLY_CONFIG: u8 = 6;
const TAG_CLIENT_SNAPSHOT: u8 = 7;

const TAG_DAEMON_HELLO: u8 = 101;
const TAG_DAEMON_TOUCH: u8 = 102;
const TAG_DAEMON_POWER: u8 = 103;
const TAG_DAEMON_PONG: u8 = 104;
const TAG_DAEMON_FN: u8 = 105;
const TAG_DAEMON_SNAPSHOT: u8 = 106;

/// Messages sent from the user-session renderer (`pleamar-dfr`) to `pleamar-dfrd`.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientMessage {
    SubmitFrame {
        width: u32,
        height: u32,
        format: PixelFormat,
        dirty_rect: Option<[u32; 4]>,
        pixels: Vec<u8>,
    },
    EmitKey {
        key: KeyCode,
        action: KeyAction,
    },
    SetBrightness(f32),
    SetBlanked(bool),
    ApplyConfig(UserConfig),
    Ping,
    RequestSnapshot,
}

/// Messages sent from `pleamar-dfrd` to the connected user-session client.
#[derive(Debug, Clone, PartialEq)]
pub enum DaemonMessage {
    Hello {
        version: u16,
        geometry: DisplayGeometry,
        brightness: f32,
        blanked: bool,
        variant: TouchbarVariant,
    },
    Touch(TouchEvent),
    PowerState {
        brightness: f32,
        blanked: bool,
    },
    FnState(bool),
    Pong,
    Snapshot {
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    },
}

impl ClientMessage {
    /// Encodes and writes a `SubmitFrame` directly from a borrowed pixel slice
    /// without intermediate buffer allocations or copies.
    pub fn write_frame_to(
        writer: &mut impl Write,
        width: u32,
        height: u32,
        format: PixelFormat,
        dirty_rect: Option<[u32; 4]>,
        pixels: &[u8],
    ) -> Result<()> {
        if pixels.len() > MAX_PAYLOAD_BYTES {
            return Err(IpcError::Protocol(
                "outbound frame exceeds MAX_PAYLOAD_BYTES".into(),
            ));
        }
        let mut hdr = [0u8; 35];
        let meta_len = match dirty_rect {
            Some(_) => 30usize,
            None => 14usize,
        };
        let total = 1usize + meta_len + pixels.len();
        if total > MAX_PAYLOAD_BYTES + 1 {
            return Err(IpcError::Protocol(
                "outbound frame exceeds MAX_PAYLOAD_BYTES".into(),
            ));
        }
        hdr[0..4].copy_from_slice(&(total as u32).to_le_bytes());
        hdr[4] = TAG_CLIENT_FRAME;
        hdr[5..9].copy_from_slice(&width.to_le_bytes());
        hdr[9..13].copy_from_slice(&height.to_le_bytes());
        hdr[13] = encode_pixel_format(format);
        let mut pos = 14;
        match dirty_rect {
            Some(r) => {
                hdr[pos] = 1;
                pos += 1;
                for v in r {
                    hdr[pos..pos + 4].copy_from_slice(&v.to_le_bytes());
                    pos += 4;
                }
            }
            None => {
                hdr[pos] = 0;
                pos += 1;
            }
        }
        hdr[pos..pos + 4].copy_from_slice(&(pixels.len() as u32).to_le_bytes());
        pos += 4;
        write_vectored_all(writer, &hdr[..pos], pixels)
    }

    /// Encodes and writes a framed [`ClientMessage`] to `writer`.
    pub fn write_to(&self, writer: &mut impl Write) -> Result<()> {
        let mut stack = [0u8; 64];
        let (tag, len) = match self {
            Self::SubmitFrame {
                width,
                height,
                format,
                dirty_rect,
                pixels,
            } => {
                return Self::write_frame_to(writer, *width, *height, *format, *dirty_rect, pixels);
            }
            Self::EmitKey { key, action } => {
                let (ktag, kval) = encode_key_code(*key);
                stack[0] = ktag;
                stack[1..3].copy_from_slice(&kval.to_le_bytes());
                stack[3] = encode_key_action(*action);
                (TAG_CLIENT_KEY, 4)
            }
            Self::SetBrightness(level) => {
                stack[0..4].copy_from_slice(&level.to_le_bytes());
                (TAG_CLIENT_BRIGHTNESS, 4)
            }
            Self::SetBlanked(blanked) => {
                stack[0] = u8::from(*blanked);
                (TAG_CLIENT_BLANKED, 1)
            }
            Self::ApplyConfig(cfg) => {
                let mut buf = Vec::with_capacity(48);
                encode_user_config(cfg, &mut buf);
                return write_raw_frame(writer, TAG_CLIENT_APPLY_CONFIG, &buf);
            }
            Self::Ping => (TAG_CLIENT_PING, 0),
            Self::RequestSnapshot => (TAG_CLIENT_SNAPSHOT, 0),
        };
        write_raw_frame(writer, tag, &stack[..len])
    }

    /// Reads and decodes a [`ClientMessage`] from a blocking `reader`.
    pub fn read_from(reader: &mut impl Read) -> Result<Self> {
        let (tag, payload) = read_raw_frame(reader)?;
        Self::decode(tag, &payload)
    }

    /// Decodes a [`ClientMessage`] from a raw frame tag and payload slice.
    pub fn decode(tag: u8, data: &[u8]) -> Result<Self> {
        let mut cur = Cursor::new(data);
        match tag {
            TAG_CLIENT_FRAME => {
                let width = cur.read_u32()?;
                let height = cur.read_u32()?;
                let format = decode_pixel_format(cur.read_u8()?)?;
                let has_dirty = cur.read_u8()? != 0;
                let dirty_rect = if has_dirty {
                    Some([
                        cur.read_u32()?,
                        cur.read_u32()?,
                        cur.read_u32()?,
                        cur.read_u32()?,
                    ])
                } else {
                    None
                };
                let pix_len = cur.read_u32()? as usize;
                let expected = (width as usize)
                    .checked_mul(height as usize)
                    .and_then(|n| n.checked_mul(4))
                    .ok_or_else(|| IpcError::Protocol("frame dimensions overflow".into()))?;
                if pix_len != expected {
                    return Err(IpcError::Protocol(format!(
                        "frame pixel byte length {pix_len} does not match {width}x{height}x4 ({expected})"
                    )));
                }
                let pixels = cur.read_bytes(pix_len)?.to_vec();
                cur.finish()?;
                Ok(Self::SubmitFrame {
                    width,
                    height,
                    format,
                    dirty_rect,
                    pixels,
                })
            }
            TAG_CLIENT_KEY => {
                let ktag = cur.read_u8()?;
                let kval = cur.read_u16()?;
                let action = decode_key_action(cur.read_u8()?)?;
                cur.finish()?;
                let key = decode_key_code(ktag, kval)?;
                Ok(Self::EmitKey { key, action })
            }
            TAG_CLIENT_BRIGHTNESS => {
                let level = cur.read_f32()?;
                cur.finish()?;
                if !level.is_finite() {
                    return Err(IpcError::Protocol("non-finite brightness".into()));
                }
                Ok(Self::SetBrightness(level))
            }
            TAG_CLIENT_BLANKED => {
                let blanked = cur.read_u8()? != 0;
                cur.finish()?;
                Ok(Self::SetBlanked(blanked))
            }
            TAG_CLIENT_APPLY_CONFIG => {
                let cfg = decode_user_config(&mut cur)?;
                cur.finish()?;
                Ok(Self::ApplyConfig(cfg))
            }
            TAG_CLIENT_PING => {
                cur.finish()?;
                Ok(Self::Ping)
            }
            TAG_CLIENT_SNAPSHOT => {
                cur.finish()?;
                Ok(Self::RequestSnapshot)
            }
            other => Err(IpcError::Protocol(format!("unknown client tag {other}"))),
        }
    }
}

impl DaemonMessage {
    /// Encodes and writes a framed [`DaemonMessage`] to `writer`.
    pub fn write_to(&self, writer: &mut impl Write) -> Result<()> {
        let mut stack = [0u8; 32];
        let (tag, len) = match self {
            Self::Hello {
                version,
                geometry,
                brightness,
                blanked,
                variant,
            } => {
                stack[0..2].copy_from_slice(&version.to_le_bytes());
                stack[2..6].copy_from_slice(&geometry.logical_width.to_le_bytes());
                stack[6..10].copy_from_slice(&geometry.logical_height.to_le_bytes());
                stack[10] = encode_orientation(geometry.native_orientation);
                stack[11] = encode_pixel_format(geometry.pixel_format);
                stack[12..16].copy_from_slice(&brightness.to_le_bytes());
                stack[16] = u8::from(*blanked);
                stack[17] = encode_variant(*variant);
                (TAG_DAEMON_HELLO, 18)
            }
            Self::Touch(ev) => {
                stack[0..4].copy_from_slice(&ev.slot.to_le_bytes());
                stack[4] = encode_touch_phase(ev.phase);
                stack[5..9].copy_from_slice(&ev.x.to_le_bytes());
                stack[9..13].copy_from_slice(&ev.y.to_le_bytes());
                stack[13..17].copy_from_slice(&ev.norm_x.to_le_bytes());
                stack[17..21].copy_from_slice(&ev.norm_y.to_le_bytes());
                stack[21..29].copy_from_slice(&ev.timestamp_ms.to_le_bytes());
                (TAG_DAEMON_TOUCH, 29)
            }
            Self::PowerState {
                brightness,
                blanked,
            } => {
                stack[0..4].copy_from_slice(&brightness.to_le_bytes());
                stack[4] = u8::from(*blanked);
                (TAG_DAEMON_POWER, 5)
            }
            Self::FnState(held) => {
                stack[0] = u8::from(*held);
                (TAG_DAEMON_FN, 1)
            }
            Self::Pong => (TAG_DAEMON_PONG, 0),
            Self::Snapshot {
                width,
                height,
                pixels,
            } => {
                if pixels.len() > MAX_PAYLOAD_BYTES {
                    return Err(IpcError::Protocol(
                        "outbound snapshot exceeds MAX_PAYLOAD_BYTES".into(),
                    ));
                }
                let total = 1usize
                    .checked_add(12)
                    .and_then(|n| n.checked_add(pixels.len()))
                    .filter(|&len| len <= MAX_PAYLOAD_BYTES + 1)
                    .ok_or_else(|| {
                        IpcError::Protocol("outbound frame exceeds MAX_PAYLOAD_BYTES".into())
                    })?;
                let mut hdr = [0u8; 17];
                hdr[0..4].copy_from_slice(&(total as u32).to_le_bytes());
                hdr[4] = TAG_DAEMON_SNAPSHOT;
                hdr[5..9].copy_from_slice(&width.to_le_bytes());
                hdr[9..13].copy_from_slice(&height.to_le_bytes());
                hdr[13..17].copy_from_slice(&(pixels.len() as u32).to_le_bytes());
                return write_vectored_all(writer, &hdr, pixels);
            }
        };
        write_raw_frame(writer, tag, &stack[..len])
    }

    /// Reads and decodes a [`DaemonMessage`] from `reader`.
    pub fn read_from(reader: &mut impl Read) -> Result<Self> {
        let (tag, payload) = read_raw_frame(reader)?;
        Self::decode(tag, &payload)
    }

    fn decode(tag: u8, data: &[u8]) -> Result<Self> {
        let mut cur = Cursor::new(data);
        match tag {
            TAG_DAEMON_HELLO => {
                let version = cur.read_u16()?;
                let logical_width = cur.read_u32()?;
                let logical_height = cur.read_u32()?;
                let native_orientation = decode_orientation(cur.read_u8()?)?;
                let pixel_format = decode_pixel_format(cur.read_u8()?)?;
                let brightness = cur.read_f32()?;
                let blanked = cur.read_u8()? != 0;
                let variant = decode_variant(cur.read_u8()?)?;
                cur.finish()?;
                Ok(Self::Hello {
                    version,
                    geometry: DisplayGeometry {
                        logical_width,
                        logical_height,
                        native_orientation,
                        pixel_format,
                    },
                    brightness,
                    blanked,
                    variant,
                })
            }
            TAG_DAEMON_TOUCH => {
                let ev = TouchEvent {
                    slot: cur.read_u32()?,
                    phase: decode_touch_phase(cur.read_u8()?)?,
                    x: cur.read_f32()?,
                    y: cur.read_f32()?,
                    norm_x: cur.read_f32()?,
                    norm_y: cur.read_f32()?,
                    timestamp_ms: cur.read_u64()?,
                };
                cur.finish()?;
                Ok(Self::Touch(ev))
            }
            TAG_DAEMON_POWER => {
                let brightness = cur.read_f32()?;
                let blanked = cur.read_u8()? != 0;
                cur.finish()?;
                Ok(Self::PowerState {
                    brightness,
                    blanked,
                })
            }
            TAG_DAEMON_FN => {
                let held = cur.read_u8()? != 0;
                cur.finish()?;
                Ok(Self::FnState(held))
            }
            TAG_DAEMON_PONG => {
                cur.finish()?;
                Ok(Self::Pong)
            }
            TAG_DAEMON_SNAPSHOT => {
                let width = cur.read_u32()?;
                let height = cur.read_u32()?;
                let pix_len = cur.read_u32()? as usize;
                let expected = (width as usize)
                    .checked_mul(height as usize)
                    .and_then(|n| n.checked_mul(4))
                    .ok_or_else(|| IpcError::Protocol("snapshot dimensions overflow".into()))?;
                if pix_len != expected {
                    return Err(IpcError::Protocol(format!(
                        "snapshot pixel byte length {pix_len} does not match {width}x{height}x4 ({expected})"
                    )));
                }
                let pixels = cur.read_bytes(pix_len)?.to_vec();
                cur.finish()?;
                Ok(Self::Snapshot {
                    width,
                    height,
                    pixels,
                })
            }
            other => Err(IpcError::Protocol(format!("unknown daemon tag {other}"))),
        }
    }
}

fn write_raw_frame(writer: &mut impl Write, tag: u8, payload: &[u8]) -> Result<()> {
    let total = 1usize
        .checked_add(payload.len())
        .filter(|&len| len <= MAX_PAYLOAD_BYTES + 1)
        .ok_or_else(|| IpcError::Protocol("outbound frame exceeds MAX_PAYLOAD_BYTES".into()))?;
    let mut hdr = [0u8; 5];
    hdr[0..4].copy_from_slice(&(total as u32).to_le_bytes());
    hdr[4] = tag;
    write_vectored_all(writer, &hdr, payload)
}

fn write_vectored_all(writer: &mut impl Write, mut head: &[u8], mut tail: &[u8]) -> Result<()> {
    while !head.is_empty() || !tail.is_empty() {
        let written = if head.is_empty() {
            writer.write(tail)
        } else if tail.is_empty() {
            writer.write(head)
        } else {
            writer.write_vectored(&[IoSlice::new(head), IoSlice::new(tail)])
        };
        match written {
            Ok(0) => {
                return Err(IpcError::Disconnected);
            }
            Ok(n) => {
                if n < head.len() {
                    head = &head[n..];
                } else {
                    let tail_n = n - head.len();
                    head = &[];
                    tail = &tail[tail_n..];
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    writer.flush()?;
    Ok(())
}

fn read_raw_frame(reader: &mut impl Read) -> Result<(u8, Vec<u8>)> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Err(IpcError::Disconnected);
        }
        Err(e) => return Err(e.into()),
    }
    let total = u32::from_le_bytes(len_buf) as usize;
    if total == 0 || total > MAX_PAYLOAD_BYTES + 1 {
        return Err(IpcError::Protocol(format!(
            "invalid IPC frame length {total}"
        )));
    }
    let mut buf = vec![0u8; total];
    reader.read_exact(&mut buf)?;
    let tag = buf[0];
    Ok((tag, buf[1..].to_vec()))
}

/// Incremental frame buffer for safely reading large messages (e.g. 520 KB frames)
/// from a non-blocking [`std::os::unix::net::UnixStream`].
#[derive(Debug, Default)]
pub struct FrameAccumulator {
    buf: Vec<u8>,
}

impl FrameAccumulator {
    /// Creates an empty [`FrameAccumulator`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Drains all currently available bytes from `reader` without blocking.
    ///
    /// Returns `Ok(true)` if any bytes were read, `Ok(false)` on `WouldBlock`,
    /// or `Err(IpcError::Disconnected)` on clean EOF.
    pub fn feed_nonblocking(&mut self, reader: &mut impl Read) -> Result<bool> {
        let mut read_any = false;
        let mut chunk = [0u8; 64 * 1024];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => {
                    return if read_any {
                        Ok(true)
                    } else {
                        Err(IpcError::Disconnected)
                    };
                }
                Ok(n) => {
                    read_any = true;
                    if self.buf.len() + n > MAX_PAYLOAD_BYTES + 5 {
                        return Err(IpcError::Protocol(
                            "IPC accumulator exceeded MAX_PAYLOAD_BYTES".into(),
                        ));
                    }
                    self.buf.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(read_any),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Extracts and decodes the next complete [`ClientMessage`], if available.
    pub fn pop_client_message(&mut self) -> Result<Option<ClientMessage>> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let total = u32::from_le_bytes(self.buf[0..4].try_into().unwrap()) as usize;
        if total == 0 || total > MAX_PAYLOAD_BYTES + 1 {
            return Err(IpcError::Protocol(format!(
                "invalid IPC frame length {total}"
            )));
        }
        if self.buf.len() < 4 + total {
            return Ok(None);
        }
        let tag = self.buf[4];
        let msg = ClientMessage::decode(tag, &self.buf[5..4 + total])?;
        self.buf.drain(0..4 + total);
        Ok(Some(msg))
    }
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&end| end <= self.buf.len())
            .ok_or_else(|| IpcError::Protocol("unexpected end of IPC payload".into()))?;
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn finish(&self) -> Result<()> {
        if self.pos != self.buf.len() {
            return Err(IpcError::Protocol("trailing bytes in IPC payload".into()));
        }
        Ok(())
    }

    fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.read_bytes(2)?.try_into().unwrap()))
    }

    fn read_u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.read_bytes(4)?.try_into().unwrap()))
    }

    fn read_u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.read_bytes(8)?.try_into().unwrap()))
    }

    fn read_f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.read_bytes(4)?.try_into().unwrap()))
    }
}

const fn encode_orientation(o: Orientation) -> u8 {
    match o {
        Orientation::Deg0 => 0,
        Orientation::Deg90 => 1,
        Orientation::Deg180 => 2,
        Orientation::Deg270 => 3,
    }
}

fn decode_orientation(v: u8) -> Result<Orientation> {
    match v {
        0 => Ok(Orientation::Deg0),
        1 => Ok(Orientation::Deg90),
        2 => Ok(Orientation::Deg180),
        3 => Ok(Orientation::Deg270),
        _ => Err(IpcError::Protocol(format!("invalid orientation {v}"))),
    }
}

const fn encode_pixel_format(f: PixelFormat) -> u8 {
    match f {
        PixelFormat::Rgba8888 => 0,
        PixelFormat::Bgra8888 => 1,
        PixelFormat::Xrgb8888 => 2,
        PixelFormat::Argb8888 => 3,
    }
}

fn decode_pixel_format(v: u8) -> Result<PixelFormat> {
    match v {
        0 => Ok(PixelFormat::Rgba8888),
        1 => Ok(PixelFormat::Bgra8888),
        2 => Ok(PixelFormat::Xrgb8888),
        3 => Ok(PixelFormat::Argb8888),
        _ => Err(IpcError::Protocol(format!("invalid pixel format {v}"))),
    }
}

const fn encode_touch_phase(p: TouchPhase) -> u8 {
    match p {
        TouchPhase::Down => 0,
        TouchPhase::Move => 1,
        TouchPhase::Up => 2,
        TouchPhase::Cancel => 3,
    }
}

fn decode_touch_phase(v: u8) -> Result<TouchPhase> {
    match v {
        0 => Ok(TouchPhase::Down),
        1 => Ok(TouchPhase::Move),
        2 => Ok(TouchPhase::Up),
        3 => Ok(TouchPhase::Cancel),
        _ => Err(IpcError::Protocol(format!("invalid touch phase {v}"))),
    }
}

const fn encode_key_action(a: KeyAction) -> u8 {
    match a {
        KeyAction::Press => 0,
        KeyAction::Release => 1,
        KeyAction::Tap => 2,
    }
}

fn decode_key_action(v: u8) -> Result<KeyAction> {
    match v {
        0 => Ok(KeyAction::Press),
        1 => Ok(KeyAction::Release),
        2 => Ok(KeyAction::Tap),
        _ => Err(IpcError::Protocol(format!("invalid key action {v}"))),
    }
}

const fn encode_key_code(k: KeyCode) -> (u8, u16) {
    match k {
        KeyCode::Esc => (0, 0),
        KeyCode::Function(n) => (1, n as u16),
        KeyCode::BrightnessDown => (2, 0),
        KeyCode::BrightnessUp => (3, 0),
        KeyCode::KbdIllumDown => (4, 0),
        KeyCode::KbdIllumUp => (5, 0),
        KeyCode::PreviousTrack => (6, 0),
        KeyCode::PlayPause => (7, 0),
        KeyCode::NextTrack => (8, 0),
        KeyCode::Mute => (9, 0),
        KeyCode::VolumeDown => (10, 0),
        KeyCode::VolumeUp => (11, 0),
        KeyCode::LeftCtrl => (12, 0),
        KeyCode::LeftShift => (13, 0),
        KeyCode::LeftAlt => (14, 0),
        KeyCode::LeftMeta => (15, 0),
        KeyCode::RawEvdev(code) => (16, code),
    }
}

fn decode_key_code(tag: u8, val: u16) -> Result<KeyCode> {
    match tag {
        0 => Ok(KeyCode::Esc),
        1 if (1..=24).contains(&val) => Ok(KeyCode::Function(val as u8)),
        1 => Err(IpcError::Protocol(format!(
            "invalid function key index {val}"
        ))),
        2 => Ok(KeyCode::BrightnessDown),
        3 => Ok(KeyCode::BrightnessUp),
        4 => Ok(KeyCode::KbdIllumDown),
        5 => Ok(KeyCode::KbdIllumUp),
        6 => Ok(KeyCode::PreviousTrack),
        7 => Ok(KeyCode::PlayPause),
        8 => Ok(KeyCode::NextTrack),
        9 => Ok(KeyCode::Mute),
        10 => Ok(KeyCode::VolumeDown),
        11 => Ok(KeyCode::VolumeUp),
        12 => Ok(KeyCode::LeftCtrl),
        13 => Ok(KeyCode::LeftShift),
        14 => Ok(KeyCode::LeftAlt),
        15 => Ok(KeyCode::LeftMeta),
        16 => Ok(KeyCode::RawEvdev(val)),
        _ => Err(IpcError::Protocol(format!("invalid key code tag {tag}"))),
    }
}

const fn encode_variant(v: TouchbarVariant) -> u8 {
    match v {
        TouchbarVariant::T1 => 0,
        TouchbarVariant::T2NoEsc => 1,
        TouchbarVariant::T2Esc => 2,
        TouchbarVariant::AppleSilicon => 3,
    }
}

fn decode_variant(v: u8) -> Result<TouchbarVariant> {
    match v {
        0 => Ok(TouchbarVariant::T1),
        1 => Ok(TouchbarVariant::T2NoEsc),
        2 => Ok(TouchbarVariant::T2Esc),
        3 => Ok(TouchbarVariant::AppleSilicon),
        _ => Err(IpcError::Protocol(format!("invalid touchbar variant {v}"))),
    }
}

fn encode_user_config(cfg: &UserConfig, buf: &mut Vec<u8>) {
    buf.extend_from_slice(&cfg.oled.dim_after_secs.to_le_bytes());
    buf.extend_from_slice(&cfg.oled.blank_after_secs.to_le_bytes());
    buf.extend_from_slice(&cfg.oled.fade_duration_ms.to_le_bytes());
    buf.extend_from_slice(&cfg.oled.dim_brightness.to_le_bytes());
    buf.extend_from_slice(&cfg.oled.active_brightness.to_le_bytes());
    buf.push(u8::from(cfg.oled.adaptive_brightness));
    buf.extend_from_slice(&cfg.oled.min_adaptive_brightness.to_le_bytes());
    buf.push(u8::from(cfg.oled.wake_on_keyboard));
    buf.push(u8::from(cfg.oled.wake_on_pointer));
    buf.push(u8::from(cfg.oled.suppress_wake_touch));

    buf.push(u8::from(cfg.pixel_shift.enabled));
    buf.extend_from_slice(&cfg.pixel_shift.max_shift_x_px.to_le_bytes());
    buf.extend_from_slice(&cfg.pixel_shift.max_shift_y_px.to_le_bytes());
    buf.extend_from_slice(&cfg.pixel_shift.step_interval_secs.to_le_bytes());
}

fn decode_user_config(cur: &mut Cursor<'_>) -> Result<UserConfig> {
    use pleamar_dfr_hal::{OledSettings, PixelShiftSettings};
    Ok(UserConfig {
        oled: OledSettings {
            dim_after_secs: cur.read_u64()?,
            blank_after_secs: cur.read_u64()?,
            fade_duration_ms: cur.read_u64()?,
            dim_brightness: cur.read_f32()?,
            active_brightness: cur.read_f32()?,
            adaptive_brightness: cur.read_u8()? != 0,
            min_adaptive_brightness: cur.read_f32()?,
            wake_on_keyboard: cur.read_u8()? != 0,
            wake_on_pointer: cur.read_u8()? != 0,
            suppress_wake_touch: cur.read_u8()? != 0,
        },
        pixel_shift: PixelShiftSettings {
            enabled: cur.read_u8()? != 0,
            max_shift_x_px: cur.read_u16()?,
            max_shift_y_px: cur.read_u16()?,
            step_interval_secs: cur.read_u64()?,
        },
    })
}
