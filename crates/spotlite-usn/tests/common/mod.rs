//! Helpers para armar buffers USN sintéticos en los tests.
#![allow(dead_code)]

pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x20;

pub fn utf16le(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
}

fn align8(n: usize) -> usize {
    (n + 7) & !7
}

fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

/// Arma un `USN_RECORD_V2` completo (cabecera de 60 bytes + nombre UTF-16LE +
/// padding a múltiplo de 8 reflejado en `RecordLength`).
pub fn usn_record_v2(
    file_id: u64,
    parent_id: u64,
    usn: i64,
    timestamp: u64,
    reason: u32,
    attributes: u32,
    name: &str,
) -> Vec<u8> {
    let name_bytes = utf16le(name);
    let record_len = align8(60 + name_bytes.len());
    let mut buf = vec![0u8; record_len];
    put_u32(&mut buf, 0, record_len as u32);
    put_u16(&mut buf, 4, 2);
    put_u16(&mut buf, 6, 0);
    put_u64(&mut buf, 8, file_id);
    put_u64(&mut buf, 16, parent_id);
    put_u64(&mut buf, 24, usn as u64);
    put_u64(&mut buf, 32, timestamp);
    put_u32(&mut buf, 40, reason);
    put_u32(&mut buf, 44, 0);
    put_u32(&mut buf, 48, 0);
    put_u32(&mut buf, 52, attributes);
    put_u16(&mut buf, 56, name_bytes.len() as u16);
    put_u16(&mut buf, 58, 60);
    buf[60..60 + name_bytes.len()].copy_from_slice(&name_bytes);
    buf
}

/// Arma un `USN_RECORD_V3` (cabecera de 76 bytes, FileReferenceNumber de 128
/// bits; el id de 64 bits va en la mitad baja y la secuencia alta en 0).
pub fn usn_record_v3(
    file_id: u128,
    parent_id: u128,
    usn: i64,
    timestamp: u64,
    reason: u32,
    attributes: u32,
    name: &str,
) -> Vec<u8> {
    let name_bytes = utf16le(name);
    let record_len = align8(76 + name_bytes.len());
    let mut buf = vec![0u8; record_len];
    put_u32(&mut buf, 0, record_len as u32);
    put_u16(&mut buf, 4, 3);
    put_u16(&mut buf, 6, 0);
    buf[8..24].copy_from_slice(&file_id.to_le_bytes());
    buf[24..40].copy_from_slice(&parent_id.to_le_bytes());
    put_u64(&mut buf, 40, usn as u64);
    put_u64(&mut buf, 48, timestamp);
    put_u32(&mut buf, 56, reason);
    put_u32(&mut buf, 60, 0);
    put_u32(&mut buf, 64, 0);
    put_u32(&mut buf, 68, attributes);
    put_u16(&mut buf, 72, name_bytes.len() as u16);
    put_u16(&mut buf, 74, 76);
    buf[76..76 + name_bytes.len()].copy_from_slice(&name_bytes);
    buf
}

/// FILETIME correspondiente a 2024-01-01T00:00:00Z (1704067200 s unix).
pub const TS_2024_01_01: u64 = 133_485_408_000_000_000;
pub const UNIX_2024_01_01: u64 = 1_704_067_200;

pub fn record_at(records: &[Vec<u8>], index: usize) -> &[u8] {
    &records[index]
}

pub fn put_u32_at(buf: &mut [u8], off: usize, v: u32) {
    put_u32(buf, off, v);
}

pub fn put_u16_at(buf: &mut [u8], off: usize, v: u16) {
    put_u16(buf, off, v);
}
