//! UMP, the framing YouTube wraps SABR responses in: parts one after another,
//! each a type, a size and that many bytes. A media segment is spread over
//! several parts, and parts are split across network chunks anywhere.

use bytes::{Buf, Bytes, BytesMut};

/// The part types this client reads. The rest are skipped.
pub mod part {
    pub const MEDIA_HEADER: u32 = 20;
    pub const MEDIA: u32 = 21;
    pub const MEDIA_END: u32 = 22;
    pub const NEXT_REQUEST_POLICY: u32 = 35;
    pub const FORMAT_INITIALIZATION_METADATA: u32 = 42;
    pub const SABR_REDIRECT: u32 = 43;
    pub const SABR_ERROR: u32 = 44;
    pub const RELOAD_PLAYER_RESPONSE: u32 = 46;
    pub const SABR_CONTEXT_UPDATE: u32 = 57;
    pub const STREAM_PROTECTION_STATUS: u32 = 58;
    pub const SABR_CONTEXT_SENDING_POLICY: u32 = 59;
}

/// The largest part accepted. Media parts are tens of kilobytes; a size past
/// this is a response that is not UMP.
const MAX_PART: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub kind: u32,
    pub data: Bytes,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Malformed;

/// Takes network chunks and gives back whole parts.
#[derive(Default)]
pub struct Decoder {
    buffer: BytesMut,
}

impl Decoder {
    pub fn push(&mut self, chunk: &[u8]) {
        self.buffer.extend_from_slice(chunk);
    }

    /// The next whole part, or `None` until more bytes arrive.
    pub fn next_part(&mut self) -> Result<Option<Part>, Malformed> {
        let Some((kind, kind_length)) = read_varint(&self.buffer) else {
            return Ok(None);
        };
        let Some((size, size_length)) = read_varint(&self.buffer[kind_length..]) else {
            return Ok(None);
        };
        let size = size as usize;
        if size > MAX_PART {
            return Err(Malformed);
        }
        let head = kind_length + size_length;
        if self.buffer.len() < head + size {
            return Ok(None);
        }
        self.buffer.advance(head);
        Ok(Some(Part {
            kind,
            data: self.buffer.split_to(size).freeze(),
        }))
    }

    /// Whether bytes of an unfinished part are left over.
    pub fn is_mid_part(&self) -> bool {
        !self.buffer.is_empty()
    }
}

/// UMP's own variable-length integer, not protobuf's: the leading ones of the
/// first byte say how many bytes follow, and the rest is little-endian.
/// Answers the value and how many bytes it took.
pub fn read_varint(bytes: &[u8]) -> Option<(u32, usize)> {
    let first = *bytes.first()?;
    let length = match first {
        0..=127 => 1,
        128..=191 => 2,
        192..=223 => 3,
        224..=239 => 4,
        _ => 5,
    };
    let rest = bytes.get(1..length)?;
    if length == 5 {
        return Some((u32::from_le_bytes(rest.try_into().ok()?), 5));
    }
    let shift = 8 - length as u32;
    let mut value = u32::from(first) & ((1 << shift) - 1);
    for (index, byte) in rest.iter().enumerate() {
        value |= u32::from(*byte) << (shift + 8 * index as u32);
    }
    Some((value, length))
}

#[cfg(test)]
pub(crate) fn write_varint(out: &mut Vec<u8>, value: u32) {
    match value {
        0..=0x7F => out.push(value as u8),
        0x80..=0x3FFF => out.extend([(value & 0x3F) as u8 | 0x80, (value >> 6) as u8]),
        0x4000..=0x1F_FFFF => out.extend([
            (value & 0x1F) as u8 | 0xC0,
            (value >> 5) as u8,
            (value >> 13) as u8,
        ]),
        0x20_0000..=0x0FFF_FFFF => out.extend([
            (value & 0x0F) as u8 | 0xE0,
            (value >> 4) as u8,
            (value >> 12) as u8,
            (value >> 20) as u8,
        ]),
        _ => {
            out.push(0xF0);
            out.extend(value.to_le_bytes());
        }
    }
}

#[cfg(test)]
pub(crate) fn write_part(out: &mut Vec<u8>, kind: u32, data: &[u8]) {
    write_varint(out, kind);
    write_varint(out, data.len() as u32);
    out.extend_from_slice(data);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_integer_width_reads_back() {
        for value in [
            0,
            1,
            127,
            128,
            16_383,
            16_384,
            2_097_151,
            2_097_152,
            268_435_455,
            268_435_456,
            u32::MAX,
        ] {
            let mut bytes = Vec::new();
            write_varint(&mut bytes, value);
            assert_eq!(read_varint(&bytes), Some((value, bytes.len())), "{value}");
            assert_eq!(read_varint(&bytes[..bytes.len() - 1]), None, "{value} cut");
        }
    }

    #[test]
    fn parts_come_out_whole_however_the_network_cut_them() {
        let mut stream = Vec::new();
        write_part(&mut stream, part::MEDIA_HEADER, b"header");
        write_part(&mut stream, part::MEDIA, &[7; 300]);
        write_part(&mut stream, part::MEDIA_END, b"");
        for step in [1, 2, 5, 128, stream.len()] {
            let mut decoder = Decoder::default();
            let mut parts = Vec::new();
            for chunk in stream.chunks(step) {
                decoder.push(chunk);
                while let Some(part) = decoder.next_part().unwrap() {
                    parts.push((part.kind, part.data.len()));
                }
            }
            assert_eq!(parts, [(20, 6), (21, 300), (22, 0)], "in steps of {step}");
            assert!(!decoder.is_mid_part());
        }
    }

    #[test]
    fn an_absurd_size_is_refused_rather_than_waited_for() {
        let mut decoder = Decoder::default();
        decoder.push(&[21, 0xF0, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(decoder.next_part(), Err(Malformed));
    }
}
