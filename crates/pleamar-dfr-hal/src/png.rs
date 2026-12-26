//! Minimal pure-Rust PNG encoder (8-bit RGBA, stored DEFLATE blocks)
//! used by the desktop preview simulator with zero external dependencies.

use crate::{HalError, Result};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const MAX_DEFLATE_BLOCK: usize = 65_535;
static PNG_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Encodes an RGBA8888 buffer (`width * height * 4` bytes) into PNG bytes in memory.
pub fn encode_rgba_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| HalError::InvalidValue("PNG dimensions overflow usize".into()))?;
    if rgba.len() != expected {
        return Err(HalError::InvalidBufferSize {
            expected,
            actual: rgba.len(),
        });
    }
    if width == 0 || height == 0 {
        return Err(HalError::InvalidValue(
            "PNG width and height must be non-zero".into(),
        ));
    }

    // Build raw filtered scanlines (filter byte 0 = None per row).
    let row_bytes = width as usize * 4;
    let raw_len = (height as usize)
        .checked_mul(1 + row_bytes)
        .ok_or_else(|| HalError::InvalidValue("PNG scanline buffer overflows usize".into()))?;
    let mut raw = Vec::with_capacity(raw_len);
    for row in rgba.chunks_exact(row_bytes) {
        raw.push(0);
        raw.extend_from_slice(row);
    }

    let idat = zlib_stored(&raw);
    let mut out = Vec::with_capacity(PNG_SIGNATURE.len() + 25 + idat.len() + 12 + 12);
    out.extend_from_slice(&PNG_SIGNATURE);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type: RGBA
    ihdr[10] = 0; // compression
    ihdr[11] = 0; // filter
    ihdr[12] = 0; // interlace
    write_chunk(&mut out, *b"IHDR", &ihdr);
    write_chunk(&mut out, *b"IDAT", &idat);
    write_chunk(&mut out, *b"IEND", &[]);
    Ok(out)
}

/// Encodes and atomically writes an RGBA8888 framebuffer to a PNG file at `path`.
pub fn write_rgba_png(path: &Path, rgba: &[u8], width: u32, height: u32) -> Result<()> {
    let bytes = encode_rgba_png(rgba, width, height)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("snapshot.png");
    let pid = std::process::id();
    let (tmp_path, mut file) = loop {
        let seq = PNG_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.tmp.{pid}.{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => break (candidate, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    };
    if let Err(err) = file.write_all(&bytes).and_then(|()| file.flush()) {
        drop(file);
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    drop(file);
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

fn write_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let crc = crc32_type_and_data(chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn zlib_stored(raw: &[u8]) -> Vec<u8> {
    let block_count = raw.len().div_ceil(MAX_DEFLATE_BLOCK).max(1);
    let mut out = Vec::with_capacity(2 + raw.len() + block_count * 5 + 4);
    // Zlib header: CMF=0x78 (deflate, 32K window), FLG=0x01 (FCHECK makes 0x7801 % 31 == 0).
    out.push(0x78);
    out.push(0x01);

    if raw.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    } else {
        let mut offset = 0;
        while offset < raw.len() {
            let end = (offset + MAX_DEFLATE_BLOCK).min(raw.len());
            let is_final = u8::from(end == raw.len());
            let block = &raw[offset..end];
            let len = block.len() as u16;
            let nlen = !len;
            out.push(is_final);
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&nlen.to_le_bytes());
            out.extend_from_slice(block);
            offset = end;
        }
    }

    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

fn crc32_type_and_data(chunk_type: [u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in chunk_type.into_iter().chain(data.iter().copied()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &byte in data {
        s1 = (s1 + u32::from(byte)) % MOD_ADLER;
        s2 = (s2 + s1) % MOD_ADLER;
    }
    (s2 << 16) | s1
}
