//! Where each segment of a file sits and when it plays, read from the file's
//! own index: an MP4's `sidx` box or a WebM's cues.
//!
//! SABR numbers a format's segments from one, in the order this index lists
//! them, and its first ("init") segment is everything up to the index's end.
//! With both, a player's byte range is a segment number and a time.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub offset: u64,
    pub size: u64,
    pub start_ms: u64,
    pub duration_ms: u64,
}

impl Segment {
    pub fn end(&self) -> u64 {
        self.offset + self.size
    }

    pub fn end_ms(&self) -> u64 {
        self.start_ms + self.duration_ms
    }
}

/// The segments listed in `head`, the start of a file `length` bytes and
/// `duration_ms` long. `None` when there is no index to read.
pub fn parse(head: &[u8], length: u64, duration_ms: u64) -> Option<Vec<Segment>> {
    let segments = if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        cues(head, length, duration_ms)
    } else {
        sidx(head)
    }?;
    (!segments.is_empty()).then_some(segments)
}

fn number(bytes: &[u8], at: usize, width: usize) -> Option<u64> {
    let bytes = bytes.get(at..at.checked_add(width)?)?;
    Some(
        bytes
            .iter()
            .fold(0, |value, byte| value << 8 | u64::from(*byte)),
    )
}

fn sidx(head: &[u8]) -> Option<Vec<Segment>> {
    let mut at = 0;
    let (start, size) = loop {
        let size = number(head, at, 4)? as usize;
        if head.get(at + 4..at + 8)? == b"sidx" {
            break (at, size);
        }
        // Every box before the index is small and says its size.
        if size < 8 {
            return None;
        }
        at = at.checked_add(size)?;
    };
    // Whole, or not at all: a cut index would lose segments silently.
    head.get(start..start.checked_add(size)?)?;
    let timescale = number(head, start + 16, 4)?;
    if timescale == 0 {
        return None;
    }
    let wide = *head.get(start + 8)? != 0;
    let width = if wide { 8 } else { 4 };
    let mut ticks = number(head, start + 20, width)?;
    let first_offset = number(head, start + 20 + width, width)?;
    let count_at = start + 20 + 2 * width + 2;
    let count = number(head, count_at, 2)? as usize;
    let mut offset = (start + size) as u64 + first_offset;
    let mut segments = Vec::with_capacity(count);
    for index in 0..count {
        let entry = count_at + 2 + index * 12;
        let reference = number(head, entry, 4)?;
        // A reference to another index rather than to media: YouTube's files
        // have one flat index.
        if reference >> 31 != 0 {
            return None;
        }
        let length = number(head, entry + 4, 4)?;
        // Both ends rounded from ticks, so segments meet exactly.
        let start_ms = ticks * 1000 / timescale;
        ticks += length;
        segments.push(Segment {
            offset,
            size: reference,
            start_ms,
            duration_ms: ticks * 1000 / timescale - start_ms,
        });
        offset += reference;
    }
    Some(segments)
}

/// An EBML element: its id, where its data starts, and how long that is
/// (`None` for the "unknown" size a stream may use).
fn element(bytes: &[u8], at: usize) -> Option<(u64, usize, Option<usize>)> {
    let first = *bytes.get(at)?;
    let id_length = first.leading_zeros() as usize + 1;
    if id_length > 4 {
        return None;
    }
    let id = number(bytes, at, id_length)?;
    let size_at = at + id_length;
    let first = *bytes.get(size_at)?;
    let size_length = first.leading_zeros() as usize + 1;
    if size_length > 8 {
        return None;
    }
    let bits = 7 * size_length as u32;
    let size = number(bytes, size_at, size_length)? & ((1 << bits) - 1);
    let unknown = size == (1 << bits) - 1;
    Some((
        id,
        size_at + size_length,
        (!unknown).then_some(size as usize),
    ))
}

/// The elements directly inside `bytes[from..to]`.
fn children(bytes: &[u8], from: usize, to: usize) -> impl Iterator<Item = (u64, usize, usize)> {
    let mut at = from;
    std::iter::from_fn(move || {
        if at >= to {
            return None;
        }
        let (id, data, size) = element(bytes, at)?;
        let end = size.map_or(to, |size| data.saturating_add(size));
        at = end;
        Some((id, data, end))
    })
}

fn cues(head: &[u8], length: u64, duration_ms: u64) -> Option<Vec<Segment>> {
    const SEGMENT: u64 = 0x1853_8067;
    const INFO: u64 = 0x1549_A966;
    const TIMECODE_SCALE: u64 = 0x2A_D7B1;
    const CUES: u64 = 0x1C53_BB6B;
    const CUE_POINT: u64 = 0xBB;
    const CUE_TIME: u64 = 0xB3;
    const CUE_TRACK_POSITIONS: u64 = 0xB7;
    const CUE_CLUSTER_POSITION: u64 = 0xF1;

    let (_, segment, _) = children(head, 0, head.len()).find(|(id, _, _)| *id == SEGMENT)?;
    let mut nanoseconds = 1_000_000;
    let mut points = Vec::new();
    for (id, data, declared) in children(head, segment, head.len()) {
        let end = declared.min(head.len());
        if id == INFO {
            for (id, data, end) in children(head, data, end) {
                if id == TIMECODE_SCALE {
                    nanoseconds = number(head, data, end.checked_sub(data)?)?;
                }
            }
        } else if id == CUES {
            head.get(data..declared)?;
            for (id, data, end) in children(head, data, end) {
                if id != CUE_POINT {
                    continue;
                }
                let (mut time, mut position) = (None, None);
                for (id, data, end) in children(head, data, end) {
                    if id == CUE_TIME {
                        time = number(head, data, end.checked_sub(data)?);
                    } else if id == CUE_TRACK_POSITIONS {
                        position = children(head, data, end)
                            .find(|(id, _, _)| *id == CUE_CLUSTER_POSITION)
                            .and_then(|(_, data, end)| number(head, data, end.checked_sub(data)?));
                    }
                }
                points.push((time?, segment as u64 + position?));
            }
        }
    }
    let at_ms = |time: u64| time * nanoseconds / 1_000_000;
    let mut segments = Vec::with_capacity(points.len());
    for (index, (time, offset)) in points.iter().enumerate() {
        let (next_ms, next_offset) = points
            .get(index + 1)
            .map_or((duration_ms, length), |(time, offset)| {
                (at_ms(*time), *offset)
            });
        segments.push(Segment {
            offset: *offset,
            size: next_offset.checked_sub(*offset)?,
            start_ms: at_ms(*time),
            duration_ms: next_ms.saturating_sub(at_ms(*time)),
        });
    }
    Some(segments)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The start of an MP4 file whose segments have these sizes and lengths.
    pub(crate) fn mp4_head(timescale: u32, segments: &[(u32, u32)]) -> Vec<u8> {
        let mut head = Vec::new();
        head.extend(16_u32.to_be_bytes());
        head.extend(b"ftypdash\0\0\0\0");
        head.extend((32 + 12 * segments.len() as u32).to_be_bytes());
        head.extend(b"sidx");
        head.extend([0; 4]);
        head.extend(1_u32.to_be_bytes());
        head.extend(timescale.to_be_bytes());
        head.extend([0; 8]);
        head.extend([0; 2]);
        head.extend((segments.len() as u16).to_be_bytes());
        for (size, duration) in segments {
            head.extend(size.to_be_bytes());
            head.extend(duration.to_be_bytes());
            head.extend([0x90, 0, 0, 0]);
        }
        head
    }

    fn ebml(id: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.push(0x40 | (data.len() >> 8) as u8);
        out.push(data.len() as u8);
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn an_mp4_index_gives_offsets_and_times_without_gaps() {
        let head = mp4_head(90_000, &[(1000, 480_480), (2000, 480_480), (500, 90_000)]);
        let segments = parse(&head, 0, 0).unwrap();
        let base = head.len() as u64;
        assert_eq!(segments.len(), 3);
        assert_eq!((segments[0].offset, segments[0].size), (base, 1000));
        assert_eq!(
            (segments[2].offset, segments[2].end()),
            (base + 3000, base + 3500)
        );
        for pair in segments.windows(2) {
            assert_eq!(pair[0].end_ms(), pair[1].start_ms);
        }
        assert_eq!(segments[2].end_ms(), 11_677);
    }

    #[test]
    fn a_webm_index_is_read_from_its_cues() {
        let cue = |time: u8, position: u16| {
            let track = [ebml(&[0xF7], &[1]), ebml(&[0xF1], &position.to_be_bytes())].concat();
            ebml(
                &[0xBB],
                &[ebml(&[0xB3], &[time]), ebml(&[0xB7], &track)].concat(),
            )
        };
        let info = ebml(
            &[0x15, 0x49, 0xA9, 0x66],
            &ebml(&[0x2A, 0xD7, 0xB1], &1_000_000_u32.to_be_bytes()),
        );
        let cues = ebml(
            &[0x1C, 0x53, 0xBB, 0x6B],
            &[cue(0, 400), cue(50, 900)].concat(),
        );
        let mut head = ebml(&[0x1A, 0x45, 0xDF, 0xA3], &[0; 4]);
        // The segment runs to the file's end, past what is held here.
        head.extend([
            0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        ]);
        let base = head.len() as u64;
        head.extend(info);
        head.extend(cues);
        let segments = parse(&head, base + 1000, 80).unwrap();
        assert_eq!(
            segments,
            [
                Segment {
                    offset: base + 400,
                    size: 500,
                    start_ms: 0,
                    duration_ms: 50
                },
                Segment {
                    offset: base + 900,
                    size: 100,
                    start_ms: 50,
                    duration_ms: 30
                },
            ]
        );
    }

    #[test]
    fn a_cut_or_unknown_file_has_no_index() {
        let head = mp4_head(1000, &[(1, 1), (1, 1)]);
        for length in 0..head.len() {
            assert_eq!(parse(&head[..length], 0, 0), None, "cut at {length}");
        }
        assert_eq!(parse(b"not a media file at all", 0, 0), None);
        // An index that points at another index rather than at media.
        let mut nested = mp4_head(1000, &[(1, 1)]);
        let entry = nested.len() - 12;
        nested[entry] |= 0x80;
        assert_eq!(parse(&nested, 0, 0), None);
    }
}
