//! The state one SABR session carries between requests, with no I/O: what each
//! format has cached, the request that asks for more, and what each part of
//! the answer changes.
//!
//! The server keeps no player state of its own. Every request says where the
//! player is, which formats it wants and which segments it already holds, and
//! the server answers with the segments that come next.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

use base64::{Engine, alphabet, engine::general_purpose::GeneralPurposeConfig};
use bytes::{Bytes, BytesMut};
use prost::Message;

use crate::{
    Error,
    index::{self, Segment},
    proto,
    source::Source,
    ump::{self, Part, part},
};

/// Media held for a session. A minute of 4K is about 150 MB, and the player
/// keeps its own buffer, so this only has to cover what one answer brings
/// plus a short seek back.
const CACHE_LIMIT: usize = 96 * 1024 * 1024;

/// Phone and headset clients, whose requests must say what they can decode.
/// Sent by a web client, the same field makes the server ignore the formats
/// asked for.
const CAPABILITY_CLIENTS: [i32; 5] = [3, 5, 28, 92, 101];

/// YouTube writes base64 with and without padding, in the URL alphabet.
const BASE64: base64::engine::GeneralPurpose = base64::engine::GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
);

fn decode(text: &str) -> Option<Vec<u8>> {
    BASE64.decode(text.replace('+', "-").replace('/', "_")).ok()
}

/// What to ask for next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ask {
    pub at_ms: u64,
    pub audio: Option<usize>,
    /// `None` streams audio alone.
    pub video: Option<usize>,
}

impl Ask {
    pub fn includes(&self, format: usize) -> bool {
        self.audio == Some(format) || self.video == Some(format)
    }
}

/// What a byte range is still waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Missing {
    /// The file's head, with the index that says where everything else is.
    Head,
    /// The segment playing from this time.
    Media { start_ms: u64 },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Handled {
    Nothing,
    /// A segment not held before is now whole.
    Segment,
    /// Go on at the new address.
    Redirected,
}

struct Format {
    id: proto::FormatId,
    is_audio: bool,
    length: u64,
    duration_ms: u64,
    index_end: u64,
    head: Option<Bytes>,
    segments: Arc<Vec<Segment>>,
    /// Held media, by position in `segments`.
    media: BTreeMap<usize, Bytes>,
}

struct Partial {
    format: usize,
    /// `None` for the head.
    segment: Option<usize>,
    expected: Option<usize>,
    data: BytesMut,
}

pub(crate) struct Session {
    pub url: String,
    config: Vec<u8>,
    token: Option<Vec<u8>>,
    client: proto::ClientInfo,
    capabilities: Option<proto::MediaCapabilities>,
    cookie: Option<Vec<u8>>,
    /// How long the server last asked to be left alone.
    pub backoff_ms: u64,
    contexts: BTreeMap<i32, Vec<u8>>,
    sending: BTreeSet<i32>,
    formats: Vec<Format>,
    partial: HashMap<u32, Partial>,
    requests: u64,
    held: usize,
    /// Where the player last asked for media. The cache is kept around it.
    pub head_ms: u64,
}

impl Session {
    pub fn new(source: &Source) -> Result<Self, Error> {
        if source.is_live {
            return Err(Error::Live);
        }
        let config = decode(&source.ustreamer_config).ok_or(Error::Unreadable)?;
        let token = match &source.po_token {
            Some(token) => Some(decode(token).ok_or(Error::Unreadable)?),
            None => None,
        };
        let info = &source.client_info;
        let capabilities =
            CAPABILITY_CLIENTS
                .contains(&info.name)
                .then(|| proto::MediaCapabilities {
                    hdr_mode_bitmask: Some(0),
                    video_format_capabilities: (0..=10)
                        .map(|codec| proto::VideoFormatCapability {
                            video_codec: Some(codec),
                            efficient: Some(true),
                            is_10_bit_supported: Some(true),
                        })
                        .collect(),
                });
        Ok(Self {
            url: source.url.clone(),
            config,
            token,
            client: proto::ClientInfo {
                device_make: info.device_make.clone(),
                device_model: info.device_model.clone(),
                client_name: Some(info.name),
                client_version: info.version.clone(),
                os_name: info.os_name.clone(),
                os_version: info.os_version.clone(),
            },
            capabilities,
            cookie: None,
            backoff_ms: 0,
            contexts: BTreeMap::new(),
            sending: BTreeSet::new(),
            formats: source
                .formats
                .iter()
                .map(|format| Format {
                    id: proto::FormatId {
                        itag: Some(format.itag),
                        last_modified: format.last_modified,
                        xtags: format.xtags.clone(),
                    },
                    is_audio: format.is_audio(),
                    length: format.content_length.unwrap_or_default(),
                    duration_ms: format.approx_duration_ms.unwrap_or_default(),
                    index_end: format.index_range.map_or(0, |range| range.end),
                    head: None,
                    segments: Arc::default(),
                    media: BTreeMap::new(),
                })
                .collect(),
            partial: HashMap::new(),
            requests: 0,
            held: 0,
            head_ms: 0,
        })
    }

    pub fn is_audio(&self, format: usize) -> bool {
        self.formats[format].is_audio
    }

    pub fn has_head(&self, format: usize) -> bool {
        self.formats[format].head.is_some()
    }

    /// When the media at byte `start` plays. `None` for the file's head, and
    /// before the index is known.
    pub fn time_of(&self, format: usize, start: u64) -> Option<u64> {
        let segments = &self.formats[format].segments;
        let segment = segments.get(segments.partition_point(|segment| segment.end() <= start))?;
        (segment.offset <= start).then_some(segment.start_ms)
    }

    /// When a format's last segment ends, zero before the index is known.
    pub fn end_ms(&self, format: usize) -> u64 {
        let last = self.formats[format].segments.last();
        last.map_or(0, Segment::end_ms)
    }

    pub fn length(&self, format: usize) -> Option<u64> {
        self.formats.get(format).map(|format| format.length)
    }

    /// The bytes `start..=end` of a format's file, when all are held.
    pub fn read(&self, format: usize, start: u64, end: u64) -> Result<Bytes, Missing> {
        let file = &self.formats[format];
        let Some(head) = &file.head else {
            return Err(Missing::Head);
        };
        let mut pieces = Vec::new();
        let mut at = start;
        while at <= end {
            let (bytes, offset) = if at < head.len() as u64 {
                (head, 0)
            } else {
                let position = file
                    .segments
                    .partition_point(|segment| segment.end() <= at)
                    .min(file.segments.len().saturating_sub(1));
                let Some(segment) = file.segments.get(position) else {
                    return Err(Missing::Head);
                };
                let Some(bytes) = file.media.get(&position) else {
                    return Err(Missing::Media {
                        start_ms: segment.start_ms,
                    });
                };
                (bytes, segment.offset)
            };
            let from = at.saturating_sub(offset) as usize;
            let to = ((end - offset + 1) as usize).min(bytes.len());
            // Bytes the index does not account for: past the last segment.
            if from >= to {
                break;
            }
            pieces.push(bytes.slice(from..to));
            at = offset + to as u64;
        }
        if pieces.len() == 1 {
            return Ok(pieces.remove(0));
        }
        Ok(pieces.concat().into())
    }

    /// How far a format is held without a gap from `from_ms`.
    pub fn held_until(&self, format: usize, from_ms: u64) -> u64 {
        let file = &self.formats[format];
        let mut until = from_ms;
        for (position, segment) in file.segments.iter().enumerate() {
            if segment.end_ms() <= until {
                continue;
            }
            if segment.start_ms > until || !file.media.contains_key(&position) {
                break;
            }
            until = segment.end_ms();
        }
        until
    }

    /// The body of the next request, and its number.
    pub fn request(&mut self, ask: &Ask) -> (Vec<u8>, u64) {
        self.requests += 1;
        self.partial.clear();
        let chosen = [ask.audio, ask.video];
        let id = |format: Option<usize>| {
            format
                .map(|format| self.formats[format].id.clone())
                .into_iter()
                .collect::<Vec<_>>()
        };
        let request = proto::VideoPlaybackAbrRequest {
            client_abr_state: Some(proto::ClientAbrState {
                player_time_ms: Some(ask.at_ms as i64),
                media_capabilities: self.capabilities.clone(),
                enabled_track_types_bitfield: Some(i32::from(ask.video.is_none())),
                // Without these two a DRC or voice-boost format is refused.
                drc_enabled: Some(true),
                enable_voice_boost: Some(true),
            }),
            // Only formats whose head is held. Named before that, a format
            // is never sent its head again.
            initialized_format_ids: chosen
                .into_iter()
                .flatten()
                .filter(|format| self.formats[*format].head.is_some())
                .map(|format| self.formats[format].id.clone())
                .collect(),
            buffered_ranges: chosen
                .into_iter()
                .flatten()
                .flat_map(|format| self.formats[format].buffered())
                .collect(),
            video_playback_ustreamer_config: Some(self.config.clone()),
            preferred_audio_format_ids: id(ask.audio),
            preferred_video_format_ids: id(ask.video),
            streamer_context: Some(proto::StreamerContext {
                client_info: Some(self.client.clone()),
                po_token: self.token.clone(),
                playback_cookie: self.cookie.clone(),
                sabr_contexts: self
                    .contexts
                    .iter()
                    .filter(|(kind, _)| self.sending.contains(kind))
                    .map(|(kind, value)| proto::SabrContext {
                        kind: Some(*kind),
                        value: Some(value.clone()),
                    })
                    .collect(),
                unsent_sabr_contexts: self
                    .sending
                    .iter()
                    .filter(|kind| !self.contexts.contains_key(kind))
                    .copied()
                    .collect(),
            }),
        };
        (request.encode_to_vec(), self.requests)
    }

    pub fn handle(&mut self, part: Part) -> Result<Handled, Error> {
        match part.kind {
            part::MEDIA_HEADER => self.media_header(&message(&part)?)?,
            part::MEDIA => {
                let (header, read) = ump::read_varint(&part.data).ok_or(Error::Unreadable)?;
                if let Some(partial) = self.partial.get_mut(&header) {
                    partial.data.extend_from_slice(&part.data[read..]);
                }
            }
            part::MEDIA_END => {
                let (header, _) = ump::read_varint(&part.data).ok_or(Error::Unreadable)?;
                if let Some(partial) = self.partial.remove(&header) {
                    return self.finish(partial);
                }
            }
            part::NEXT_REQUEST_POLICY => {
                let policy: proto::NextRequestPolicy = message(&part)?;
                self.backoff_ms = policy.backoff_time_ms.unwrap_or(0).max(0) as u64;
                if policy.playback_cookie.is_some() {
                    self.cookie = policy.playback_cookie;
                }
            }
            part::SABR_REDIRECT => {
                let redirect: proto::SabrRedirect = message(&part)?;
                let url = redirect.redirect_url.ok_or(Error::Unreadable)?;
                self.url = url;
                return Ok(Handled::Redirected);
            }
            part::SABR_ERROR => {
                let error: proto::SabrError = message(&part)?;
                return Err(Error::Rejected(error.kind.unwrap_or_default()));
            }
            part::RELOAD_PLAYER_RESPONSE => return Err(Error::Expired),
            part::STREAM_PROTECTION_STATUS => {
                let status: proto::StreamProtectionStatus = message(&part)?;
                if status.status == Some(3) {
                    return Err(Error::TokenRequired);
                }
            }
            part::SABR_CONTEXT_UPDATE => {
                let update: proto::SabrContextUpdate = message(&part)?;
                let (Some(kind), Some(value)) = (update.kind, update.value) else {
                    return Ok(Handled::Nothing);
                };
                if update.write_policy == Some(2) && self.contexts.contains_key(&kind) {
                    return Ok(Handled::Nothing);
                }
                self.contexts.insert(kind, value);
                if update.send_by_default == Some(true) {
                    self.sending.insert(kind);
                }
            }
            part::SABR_CONTEXT_SENDING_POLICY => {
                let policy: proto::SabrContextSendingPolicy = message(&part)?;
                self.sending.extend(policy.start);
                for kind in policy.stop {
                    self.sending.remove(&kind);
                }
                for kind in policy.discard {
                    self.contexts.remove(&kind);
                }
            }
            _ => {}
        }
        Ok(Handled::Nothing)
    }

    fn media_header(&mut self, header: &proto::MediaHeader) -> Result<(), Error> {
        // Never seen used. Read as media it would be noise.
        if header.compression.unwrap_or(0) > 1 {
            return Err(Error::Unreadable);
        }
        let Some(format) = header
            .format_id
            .as_ref()
            .and_then(|id| self.formats.iter().position(|format| same(&format.id, id)))
        else {
            return Ok(());
        };
        let segment = if header.is_init_segment == Some(true) {
            None
        } else {
            // Numbered from one.
            let number = header.sequence_number.ok_or(Error::Unreadable)?;
            Some(usize::try_from(number - 1).map_err(|_| Error::Unreadable)?)
        };
        self.partial.insert(
            header.header_id.unwrap_or(0),
            Partial {
                format,
                segment,
                expected: header.content_length.map(|length| length as usize),
                data: BytesMut::with_capacity(header.content_length.unwrap_or(0).max(0) as usize),
            },
        );
        Ok(())
    }

    fn finish(&mut self, partial: Partial) -> Result<Handled, Error> {
        // Cut short. Dropped, it is simply asked for again.
        if partial
            .expected
            .is_some_and(|expected| expected != partial.data.len())
        {
            return Ok(Handled::Nothing);
        }
        let file = &mut self.formats[partial.format];
        let data = partial.data.freeze();
        let Some(position) = partial.segment else {
            if file.head.is_some() {
                return Ok(Handled::Nothing);
            }
            // The head has to reach the end of the index: the player asks
            // for exactly that, and the times below come from it.
            if (data.len() as u64) <= file.index_end {
                return Err(Error::Unreadable);
            }
            let segments = index::parse(&data, file.length, file.duration_ms);
            file.segments = Arc::new(segments.ok_or(Error::Unreadable)?);
            file.head = Some(data);
            return Ok(Handled::Segment);
        };
        // Without the index there is no telling which bytes these are.
        let Some(segment) = file.segments.get(position) else {
            return Ok(Handled::Nothing);
        };
        if data.len() as u64 != segment.size {
            return Err(Error::Unreadable);
        }
        self.held += data.len();
        if let Some(replaced) = file.media.insert(position, data) {
            self.held -= replaced.len();
            return Ok(Handled::Nothing);
        }
        self.trim();
        Ok(Handled::Segment)
    }

    /// Drops the media furthest from where the player is until the rest fits.
    fn trim(&mut self) {
        while self.held > CACHE_LIMIT {
            let head_ms = self.head_ms;
            let Some((format, position)) = self
                .formats
                .iter()
                .enumerate()
                .flat_map(|(format, file)| {
                    file.media
                        .keys()
                        .map(move |position| (format, *position, file.segments[*position]))
                })
                .max_by_key(|(_, _, segment)| segment.start_ms.abs_diff(head_ms))
                .map(|(format, position, _)| (format, position))
            else {
                return;
            };
            if let Some(dropped) = self.formats[format].media.remove(&position) {
                self.held -= dropped.len();
            }
        }
    }

    /// Lets go of all media, keeping heads. For a session nobody is reading.
    pub fn clear(&mut self) {
        for format in &mut self.formats {
            format.media.clear();
        }
        self.held = 0;
    }
}

impl Format {
    /// What is held, as the runs without gaps the server is told of.
    fn buffered(&self) -> Vec<proto::BufferedRange> {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for position in self.media.keys().copied() {
            match runs.last_mut() {
                Some((_, last)) if *last + 1 == position => *last = position,
                _ => runs.push((position, position)),
            }
        }
        runs.into_iter()
            .map(|(first, last)| {
                let start = self.segments[first].start_ms as i64;
                let duration = self.segments[last].end_ms() as i64 - start;
                proto::BufferedRange {
                    format_id: Some(self.id.clone()),
                    start_time_ms: Some(start),
                    duration_ms: Some(duration),
                    start_segment_index: Some(first as i32 + 1),
                    end_segment_index: Some(last as i32 + 1),
                    time_range: Some(proto::TimeRange {
                        start_ticks: Some(start),
                        duration_ticks: Some(duration),
                        timescale: Some(1000),
                    }),
                }
            })
            .collect()
    }
}

fn message<M: Message + Default>(part: &Part) -> Result<M, Error> {
    M::decode(part.data.clone()).map_err(|_| Error::Unreadable)
}

/// Dubs of one video share an itag, and only `xtags` tells them apart.
fn same(ours: &proto::FormatId, theirs: &proto::FormatId) -> bool {
    ours.itag == theirs.itag
        && ours.xtags.as_deref().unwrap_or_default() == theirs.xtags.as_deref().unwrap_or_default()
        && (ours.last_modified.is_none()
            || theirs.last_modified.is_none()
            || ours.last_modified == theirs.last_modified)
}
