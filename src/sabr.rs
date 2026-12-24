//! SABR streams as Tawny plays them: the crate's byte-range files, listed as
//! ordinary tracks and handed out under unguessable addresses.
//!
//! The player sees a DASH source like any other. Behind each track's address,
//! the server (`server::proxy`) or the phone's relay (`local_relay`) answers its
//! byte ranges from a `tawny_sabr::Stream`. See docs/sabr.md.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use tawny_sabr::{Error, Format, Source, Stream};

use crate::models::{
    PlaybackByteRange, PlaybackProtocol, PlaybackSource, PlaybackTrack, PlaybackTrackKind,
};

/// How long a stream is served past its last use, as the proxy's other
/// addresses are. YouTube's own last about six hours.
const LIFETIME: Duration = Duration::from_secs(90 * 60);

/// A player with a full buffer asks every few seconds, so one silent for this
/// long is paused or gone, and its media need not be held for it.
const IDLE: Duration = Duration::from_secs(2 * 60);

/// The source worth playing among those an extraction found: the first whose
/// files can be served.
pub fn playable(sources: Vec<Source>) -> Option<Source> {
    sources.into_iter().find(|source| {
        let has = |audio| tracks(source).any(|(_, format)| format.is_audio() == audio);
        !source.is_live && has(true) && has(false)
    })
}

/// The formats to offer, with their places in the source. Compressed-range
/// audio duplicates a normal track.
fn tracks(source: &Source) -> impl Iterator<Item = (usize, &Format)> {
    source
        .formats
        .iter()
        .enumerate()
        .filter(|(_, format)| format.is_indexed() && !format.is_drc)
}

/// `source` as the player is given it, each track at the address `address`
/// answers for its format.
fn playback_source(source: &Source, address: impl Fn(usize) -> String) -> PlaybackSource {
    let range = |range: tawny_sabr::ByteRange| PlaybackByteRange {
        start: range.start,
        end: range.end,
    };
    let mut tracks: Vec<PlaybackTrack> = tracks(source)
        .map(|(place, format)| {
            let audio = format.audio_track.as_ref().filter(|_| format.is_audio());
            PlaybackTrack {
                kind: if format.is_audio() {
                    PlaybackTrackKind::Audio
                } else {
                    PlaybackTrackKind::Video
                },
                url: address(place),
                mime_type: format.mime_type.clone(),
                bitrate: format.bitrate,
                content_length: format.content_length,
                duration_ms: format.approx_duration_ms,
                width: format.width,
                height: format.height,
                fps: format.fps,
                quality_label: format.quality_label.clone(),
                // `en.4`, `de-DE.10`: the language, then the kind of track.
                language: audio
                    .and_then(|track| track.id.split('.').next())
                    .filter(|language| !language.is_empty())
                    .map(str::to_string),
                label: audio.map(|track| track.display_name.clone()),
                is_default: format.is_audio() && audio.is_none_or(|track| track.audio_is_default),
                init_range: format.init_range.map(range),
                index_range: format.index_range.map(range),
                request_headers: Vec::new(),
            }
        })
        .collect();
    // Best first, as the manifest is expected to list them.
    tracks.sort_by_key(|track| {
        std::cmp::Reverse((
            track.height.unwrap_or_default(),
            track.bitrate.unwrap_or_default(),
        ))
    });
    PlaybackSource {
        protocol: PlaybackProtocol::Sabr,
        url: tracks
            .first()
            .map(|track| track.url.clone())
            .unwrap_or_default(),
        mime_type: None,
        po_token: None,
        expires_at: None,
        quality_label: None,
        request_headers: Vec::new(),
        tracks,
    }
}

struct Served {
    stream: Stream,
    mime_types: Vec<String>,
    used: Instant,
}

/// The streams being served, by the token in their addresses.
#[derive(Clone, Default)]
pub struct Streams(Arc<Mutex<HashMap<String, Served>>>);

/// A byte range, ready to be written as a response.
pub struct Range {
    pub bytes: bytes::Bytes,
    pub mime_type: String,
    pub start: u64,
    /// The size of the whole file.
    pub length: u64,
}

impl Streams {
    /// Starts a stream for one player, at addresses made from `token` and the
    /// format's place: `address("<token>.<place>")`.
    pub fn register(
        &self,
        http: reqwest::Client,
        source: &Source,
        token: String,
        address: impl Fn(&str) -> String,
    ) -> Result<PlaybackSource, Error> {
        let stream = Stream::new(http, source)?;
        let session = playback_source(source, |place| address(&format!("{token}.{place}")));
        self.lock().insert(
            token.clone(),
            Served {
                stream,
                mime_types: source
                    .formats
                    .iter()
                    .map(|format| {
                        let mime = format.mime_type.split(';').next().unwrap_or_default();
                        mime.to_string()
                    })
                    .collect(),
                used: Instant::now(),
            },
        );
        tokio::spawn(self.clone().tend(token));
        Ok(session)
    }

    /// Whether `token` names a stream served here.
    pub fn has(&self, token: &str) -> bool {
        token
            .split_once('.')
            .is_some_and(|(token, _)| self.lock().contains_key(token))
    }

    /// The bytes a `Range` header asks for, of the format `token` names.
    /// Without one, the whole file, which no player asks for, is refused.
    pub async fn read(&self, token: &str, range: Option<&str>) -> Result<Range, Error> {
        let (token, place) = token.split_once('.').ok_or(Error::OutOfRange)?;
        let place: usize = place.parse().map_err(|_| Error::OutOfRange)?;
        let (start, end) = range.and_then(byte_range).ok_or(Error::OutOfRange)?;
        let (stream, mime_type) = {
            let mut served = self.lock();
            let served = served.get_mut(token).ok_or(Error::Expired)?;
            served.used = Instant::now();
            let mime_type = served.mime_types.get(place).cloned();
            (served.stream.clone(), mime_type.ok_or(Error::OutOfRange)?)
        };
        let length = stream.length(place).ok_or(Error::OutOfRange)?;
        Ok(Range {
            bytes: stream.read(place, start, end).await?,
            mime_type,
            start,
            length,
        })
    }

    /// Lets a stream's media go while nobody reads it, and then the stream.
    async fn tend(self, token: String) {
        loop {
            tokio::time::sleep(IDLE / 2).await;
            let mut served = self.lock();
            let Some(one) = served.get(&token) else {
                return;
            };
            if one.used.elapsed() >= LIFETIME {
                served.remove(&token);
                return;
            }
            if one.used.elapsed() >= IDLE {
                one.stream.rest();
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Served>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The first byte, and the last if it is given, of `bytes=a-b`.
fn byte_range(value: &str) -> Option<(u64, Option<u64>)> {
    let (start, end) = value.trim().strip_prefix("bytes=")?.split_once('-')?;
    let end = match end.trim() {
        "" => None,
        end => Some(end.parse().ok()?),
    };
    Some((start.trim().parse().ok()?, end))
}

/// The status a failed range is answered with. 403 is the one Shaka does not
/// retry by itself, and the player then renews its session at once: this
/// client has already waited out what waiting cures. The rest are worth another
/// try.
pub fn status(error: &Error) -> u16 {
    match error {
        Error::OutOfRange => 416,
        Error::Expired | Error::TokenRequired | Error::Live | Error::Unreadable => 403,
        Error::Refused(400..=499) => 403,
        Error::Refused(_) | Error::Rejected(_) | Error::Stalled | Error::Unreachable => 502,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// As the yt-dlp plugin writes it: YouTube's names, numbers as strings.
    pub(crate) fn source(client: &str, live: bool) -> Source {
        let format = |itag: u32, mime: &str, height: Option<u32>, extra: serde_json::Value| {
            let mut format = serde_json::json!({
                "itag": itag, "lastModified": "1766000000000000", "mimeType": mime,
                "bitrate": itag * 1000, "height": height, "contentLength": "5000",
                "approxDurationMs": "213040",
                "initRange": { "start": "0", "end": "740" },
                "indexRange": { "start": "741", "end": "1200" },
            });
            format
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            format
        };
        let dub = |id: &str, name: &str, default: bool| {
            serde_json::json!({ "audioTrack":
                { "id": id, "displayName": name, "audioIsDefault": default } })
        };
        serde_json::from_value(serde_json::json!({
            "client": client,
            "url": "https://rr1---sn-a.googlevideo.com/videoplayback?sabr=1&ip=203.0.113.7",
            "ustreamer_config": "Y29uZmln",
            "client_info": { "name": 101, "version": "1.02" },
            "is_live": live,
            "formats": [
                format(140, "audio/mp4; codecs=\"mp4a.40.2\"", None, dub("de-DE.10", "German", false)),
                format(141, "audio/mp4; codecs=\"mp4a.40.2\"", None, dub("en.4", "English original", true)),
                format(142, "audio/mp4; codecs=\"mp4a.40.2\"", None, serde_json::json!({ "isDrc": true })),
                format(135, "video/mp4; codecs=\"avc1.4d401f\"", Some(480), serde_json::json!({})),
                format(137, "video/mp4; codecs=\"avc1.640028\"", Some(1080), serde_json::json!({})),
                // Without an index there is no serving ranges of it.
                format(18, "video/mp4", Some(360), serde_json::json!({ "indexRange": null })),
            ],
        }))
        .unwrap()
    }

    #[test]
    fn only_a_stream_that_can_be_played_is_chosen() {
        let mut silent = source("silent", false);
        silent.formats.retain(|format| !format.is_audio());
        let chosen = playable(vec![
            source("live", true),
            silent,
            source("visionos", false),
        ]);
        assert_eq!(chosen.unwrap().client, "visionos");
        assert!(playable(vec![source("live", true)]).is_none());
        assert!(playable(Vec::new()).is_none());
    }

    #[tokio::test]
    async fn the_player_is_given_ordinary_tracks() {
        let streams = Streams::default();
        let served = streams
            .register(
                reqwest::Client::new(),
                &source("visionos", false),
                "token".into(),
                |token| format!("/proxy/{token}"),
            )
            .unwrap();
        let listed: Vec<_> = served
            .tracks
            .iter()
            .map(|track| {
                (
                    track.url.as_str(),
                    track.height,
                    track.language.as_deref(),
                    track.is_default,
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                ("/proxy/token.4", Some(1080), None, false),
                ("/proxy/token.3", Some(480), None, false),
                ("/proxy/token.1", None, Some("en"), true),
                ("/proxy/token.0", None, Some("de-DE"), false),
            ]
        );
        assert_eq!(served.tracks[0].index_range.as_ref().unwrap().end, 1200);
        assert_eq!(served.tracks[0].duration_ms, Some(213_040));
        assert!(streams.has("token.4"));
        assert!(!streams.has("token"));
        assert!(!streams.has("guess.4"));
        // Nothing here reaches YouTube: no range, a bad one, no such format.
        for (token, range) in [
            ("token.4", None),
            ("token.4", Some("bytes=9000-")),
            ("token.9", Some("bytes=0-1")),
        ] {
            let error = streams.read(token, range).await.err();
            assert_eq!(error, Some(Error::OutOfRange), "{token} {range:?}");
        }
    }

    #[test]
    fn what_a_new_session_would_cure_is_a_refusal() {
        for error in [Error::Expired, Error::TokenRequired, Error::Refused(403)] {
            assert_eq!(status(&error), 403, "{error}");
        }
        for error in [Error::Stalled, Error::Unreachable, Error::Refused(503)] {
            assert_eq!(status(&error), 502, "{error}");
        }
    }
}
