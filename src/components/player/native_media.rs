//! The player on Dioxus Native, where no script runs.
//!
//! On the web and in the web views, Shaka attaches the session and
//! `tawny_player_controls.js` drives the controls. Dioxus Native runs neither,
//! so there the `<video>` gets a plain MP4 as its `src` and these controls
//! call the element through Dioxus Native's `MediaHandle`. Everything here is
//! inert in the other builds: no handle is ever stored, so the state never
//! changes and the markup it feeds renders exactly as before.

use dioxus::prelude::*;

use crate::models::{
    PlaybackProtocol, PlaybackSession, PlaybackSource, PlaybackTrack, PlaybackTrackKind,
};

/// How often a playing position is saved, as the page script does.
#[cfg(feature = "native")]
const REPORT_EVERY_SECONDS: f64 = 5.0;
/// How long the controls stay up after a tap while the video plays.
#[cfg(feature = "native")]
const HIDE_AFTER_MS: u64 = 3000;

/// What the controls show.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct NativePlayback {
    pub playing: bool,
    pub muted: bool,
    pub position: f64,
    pub duration: Option<f64>,
    pub controls_hidden: bool,
}

impl NativePlayback {
    /// Played share of the video, 0 to 1
    pub fn ratio(&self) -> f64 {
        match self.duration {
            Some(duration) if duration > 0.0 => (self.position / duration).clamp(0.0, 1.0),
            _ => 0.0,
        }
    }
}

/// The player's element and what it last reported, shared by the player and
/// its controls.
#[derive(Clone, Copy)]
pub(crate) struct NativeMedia {
    pub state: Signal<NativePlayback>,
    #[cfg(feature = "native")]
    handle: Signal<Option<dioxus_native::MediaHandle>>,
    /// Where to start, applied once the element knows its length
    #[cfg(feature = "native")]
    pending_seek: Signal<Option<f64>>,
    last_report: Signal<f64>,
    hide_generation: Signal<u64>,
}

impl NativeMedia {
    pub fn new() -> Self {
        Self {
            state: Signal::new(NativePlayback::default()),
            #[cfg(feature = "native")]
            handle: Signal::new(None),
            #[cfg(feature = "native")]
            pending_seek: Signal::new(None),
            last_report: Signal::new(0.0),
            hide_generation: Signal::new(0),
        }
    }

    /// Whether this build plays through these controls
    pub const fn active() -> bool {
        cfg!(feature = "native")
    }

    /// Take the mounted `<video>`. Returns false where there is no native
    /// handle, so the caller attaches the page script's transport instead.
    #[cfg_attr(
        not(feature = "native"),
        expect(
            unused_variables,
            unused_mut,
            reason = "only Dioxus Native has a handle"
        )
    )]
    pub fn mount(mut self, mounted: &MountedData, resume_seconds: u64) -> bool {
        #[cfg(feature = "native")]
        if let Some(handle) = dioxus_native::MediaHandle::from_mounted(mounted) {
            self.handle.set(Some(handle));
            self.pending_seek
                .set((resume_seconds > 0).then_some(resume_seconds as f64));
            self.last_report.set(resume_seconds as f64);
            self.state.set(NativePlayback::default());
            return true;
        }
        false
    }

    #[cfg(feature = "native")]
    fn with(&self, work: impl FnOnce(&dioxus_native::MediaHandle)) {
        if let Some(handle) = self.handle.peek().as_ref() {
            work(handle);
        }
    }

    /// Read the element after one of its events. Returns the whole seconds to
    /// save when the position is due to be reported.
    #[cfg_attr(
        not(feature = "native"),
        expect(unused_mut, reason = "only Dioxus Native has a handle to read")
    )]
    pub fn refresh(mut self) -> Option<u64> {
        #[cfg(feature = "native")]
        {
            let media = (*self.handle.peek()).clone()?;
            let state = media.state()?;
            if state.ready
                && let Some(seconds) = self.pending_seek.take()
            {
                media.seek(seconds);
            }
            let next = NativePlayback {
                playing: !state.paused && !state.ended,
                muted: state.muted,
                position: state.current_time,
                duration: state.duration,
                controls_hidden: self.state.peek().controls_hidden,
            };
            if *self.state.peek() != next {
                self.state.set(next);
            }
            let last = *self.last_report.peek();
            if next.playing && (next.position - last).abs() >= REPORT_EVERY_SECONDS {
                self.last_report.set(next.position);
                return Some(next.position.max(0.0) as u64);
            }
        }
        None
    }

    /// The position now, to save when playback stops or the page goes
    pub fn position_now(mut self) -> Option<u64> {
        self.state.peek().duration?;
        let position = self.state.peek().position;
        self.last_report.set(position);
        Some(position.max(0.0) as u64)
    }

    pub fn toggle(self) {
        #[cfg(feature = "native")]
        self.with(|media| {
            if media
                .state()
                .is_some_and(|state| state.paused || state.ended)
            {
                media.play();
            } else {
                media.pause();
            }
        });
        let _ = self.refresh();
        self.show_controls();
    }

    pub fn toggle_muted(self) {
        #[cfg(feature = "native")]
        self.with(|media| {
            let muted = media.state().is_some_and(|state| state.muted);
            media.set_volume(1.0, !muted);
        });
        let _ = self.refresh();
    }

    #[cfg_attr(
        not(feature = "native"),
        expect(unused_variables, reason = "only Dioxus Native has a handle to seek")
    )]
    pub fn seek(self, seconds: f64) {
        #[cfg(feature = "native")]
        self.with(|media| media.seek(seconds.max(0.0)));
        let _ = self.refresh();
        self.show_controls();
    }

    /// Seek to a share (0 to 1) of the video
    pub fn seek_ratio(self, ratio: f64) {
        // Copied out: `seek` writes the state this would still be borrowing
        let duration = self.state.peek().duration;
        if let Some(duration) = duration {
            self.seek(duration * ratio.clamp(0.0, 1.0));
        }
    }

    /// A tap on the picture: show the controls, or hide them if they are up
    pub fn tap(mut self) {
        if !Self::active() {
            return;
        }
        if self.state.peek().controls_hidden {
            self.show_controls();
        } else {
            self.state.write().controls_hidden = true;
        }
    }

    /// Bring the controls up, and take them down again after a while if the
    /// video is playing, as the page script does.
    pub fn show_controls(mut self) {
        if !Self::active() {
            return;
        }
        if self.state.peek().controls_hidden {
            self.state.write().controls_hidden = false;
        }
        let generation = *self.hide_generation.peek() + 1;
        self.hide_generation.set(generation);
        spawn(async move {
            #[cfg(feature = "native")]
            tokio::time::sleep(std::time::Duration::from_millis(HIDE_AFTER_MS)).await;
            let mut state = self.state;
            if *self.hide_generation.peek() == generation && state.peek().playing {
                state.write().controls_hidden = true;
            }
        });
    }

    /// Forget the element once the player closes. Blitz stops an element's
    /// playback when it leaves the document, so there is nothing to pause.
    pub fn unmount(self) {
        #[cfg(feature = "native")]
        {
            let mut handle = self.handle;
            if handle.peek().is_some() {
                handle.set(None);
            }
        }
    }
}

/// The source Dioxus Native can play: adaptive H.264 and AAC tracks (played
/// through a DASH manifest, see [`native_src`]), else a progressive MP4 with
/// H.264 pictures. HLS, VP9 and AV1 are not decoded there. `None` in the other
/// builds.
pub(crate) fn playable_source(session: &PlaybackSession) -> Option<PlaybackSource> {
    if !NativeMedia::active() {
        return None;
    }
    let sources = || std::iter::once(&session.primary).chain(&session.alternatives);
    sources()
        .find(|source| {
            source.request_headers.is_empty()
                && source.tracks.iter().any(|track| dash_ready(track, "mp4a"))
        })
        .or_else(|| {
            sources().find(|source| {
                source.protocol == PlaybackProtocol::Progressive
                    && source.request_headers.is_empty()
                    && source
                        .mime_type
                        .as_deref()
                        .is_some_and(|mime| mime.contains("mp4") && mime.contains("avc1"))
            })
        })
        .cloned()
}

/// A track Blitz can stream: an MP4 of `codec` with its index's place known
fn dash_ready(track: &PlaybackTrack, codec: &str) -> bool {
    track.request_headers.is_empty()
        && track.index_range.is_some()
        && track.mime_type.contains("mp4")
        && track.mime_type.contains(codec)
}

/// What the `<video>` is given: the progressive file, or for adaptive
/// tracks a DASH manifest of the H.264 and AAC ones as a `data:` URL, from
/// which Blitz picks what the device can show. Audio only leaves the pictures
/// out; the sound is the preferred language's, else the default track's.
pub(crate) fn native_src(source: &PlaybackSource, audio_only: bool, language: &str) -> String {
    if source.tracks.is_empty() {
        return source.url.clone();
    }
    let sound: Vec<&PlaybackTrack> = source
        .tracks
        .iter()
        .filter(|track| track.kind == PlaybackTrackKind::Audio && dash_ready(track, "mp4a"))
        .collect();
    let speaks = |wanted: &str| {
        let wanted = wanted.to_ascii_lowercase();
        move |track: &&PlaybackTrack| {
            track
                .language
                .as_deref()
                .is_some_and(|language| language.to_ascii_lowercase().starts_with(&wanted))
        }
    };
    let chosen_language = (!language.is_empty() && sound.iter().any(speaks(language)))
        .then(|| language.to_string())
        .or_else(|| {
            sound
                .iter()
                .find(|track| track.is_default)
                .and_then(|track| track.language.clone())
        });
    let sound = sound.iter().filter(|track| match &chosen_language {
        Some(language) => speaks(language)(track),
        None => true,
    });
    let pictures = source.tracks.iter().filter(|track| {
        !audio_only && track.kind == PlaybackTrackKind::Video && dash_ready(track, "avc1")
    });
    let duration_ms = source
        .tracks
        .iter()
        .filter_map(|track| track.duration_ms)
        .max()
        .unwrap_or(0);
    let mut mpd = format!(
        "<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\"          profiles=\"urn:mpeg:dash:profile:isoff-on-demand:2011\"          mediaPresentationDuration=\"PT{}.{:03}S\"><Period>",
        duration_ms / 1000,
        duration_ms % 1000
    );
    for (kind, tracks) in [
        ("video", pictures.collect::<Vec<_>>()),
        ("audio", sound.copied().collect::<Vec<_>>()),
    ] {
        if tracks.is_empty() {
            continue;
        }
        mpd.push_str(&format!("<AdaptationSet contentType=\"{kind}\">"));
        for track in tracks {
            push_representation(&mut mpd, track);
        }
        mpd.push_str("</AdaptationSet>");
    }
    mpd.push_str("</Period></MPD>");
    format!("data:application/dash+xml,{}", percent_encode(&mpd))
}

fn push_representation(mpd: &mut String, track: &PlaybackTrack) {
    let (mime, codecs) = match track.mime_type.split_once(';') {
        Some((mime, rest)) => (
            mime.trim(),
            rest.trim()
                .trim_start_matches("codecs=")
                .trim_matches('"')
                .to_string(),
        ),
        None => (track.mime_type.trim(), String::new()),
    };
    mpd.push_str(&format!(
        "<Representation mimeType=\"{}\" codecs=\"{}\" bandwidth=\"{}\"",
        xml_escape(mime),
        xml_escape(&codecs),
        track.bitrate.unwrap_or(0)
    ));
    if let (Some(width), Some(height)) = (track.width, track.height) {
        mpd.push_str(&format!(" width=\"{width}\" height=\"{height}\""));
    }
    if let Some(fps) = track.fps {
        mpd.push_str(&format!(" frameRate=\"{fps}\""));
    }
    mpd.push_str(&format!("><BaseURL>{}</BaseURL>", xml_escape(&track.url)));
    if let Some(index) = &track.index_range {
        mpd.push_str(&format!(
            "<SegmentBase indexRange=\"{}-{}\">",
            index.start, index.end
        ));
        if let Some(init) = &track.init_range {
            mpd.push_str(&format!(
                "<Initialization range=\"{}-{}\"/>",
                init.start, init.end
            ));
        }
        mpd.push_str("</SegmentBase>");
    }
    mpd.push_str("</Representation>");
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Everything but letters, digits and `-._~` percent-encoded, for a `data:` URL
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3 / 2);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `1:02:03`, or `2:03` under an hour
pub(crate) fn time_label(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    let (hours, minutes, seconds) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(protocol: PlaybackProtocol, mime: &str) -> PlaybackSource {
        PlaybackSource {
            protocol,
            url: format!("https://example.invalid/{mime}"),
            mime_type: Some(mime.to_string()),
            po_token: None,
            expires_at: None,
            quality_label: None,
            request_headers: Vec::new(),
            tracks: Vec::new(),
        }
    }

    fn track(kind: PlaybackTrackKind, mime: &str, language: Option<&str>) -> PlaybackTrack {
        let video = kind == PlaybackTrackKind::Video;
        PlaybackTrack {
            kind,
            url: format!("https://example.invalid/{}?a=1&b=2", mime.len()),
            mime_type: mime.to_string(),
            bitrate: Some(128_000),
            content_length: None,
            duration_ms: Some(635_500),
            width: video.then_some(854),
            height: video.then_some(480),
            fps: video.then_some(30),
            quality_label: None,
            language: language.map(str::to_string),
            label: None,
            is_default: language == Some("en"),
            init_range: Some(crate::models::PlaybackByteRange { start: 0, end: 740 }),
            index_range: Some(crate::models::PlaybackByteRange {
                start: 741,
                end: 2248,
            }),
            request_headers: Vec::new(),
        }
    }

    fn adaptive() -> PlaybackSource {
        PlaybackSource {
            tracks: vec![
                track(
                    PlaybackTrackKind::Video,
                    "video/mp4; codecs=\"avc1.4D401F\"",
                    None,
                ),
                track(PlaybackTrackKind::Video, "video/webm; codecs=\"vp9\"", None),
                track(
                    PlaybackTrackKind::Audio,
                    "audio/mp4; codecs=\"mp4a.40.2\"",
                    Some("en"),
                ),
                track(
                    PlaybackTrackKind::Audio,
                    "audio/mp4; codecs=\"mp4a.40.2\"",
                    Some("fr"),
                ),
                track(
                    PlaybackTrackKind::Audio,
                    "audio/webm; codecs=\"opus\"",
                    Some("en"),
                ),
            ],
            ..source(PlaybackProtocol::Dash, "application/dash+xml")
        }
    }

    #[test]
    fn picks_a_source_only_on_native() {
        let session = PlaybackSession {
            primary: source(PlaybackProtocol::Hls, "application/x-mpegurl"),
            alternatives: vec![
                source(PlaybackProtocol::Progressive, "video/webm; codecs=\"vp9\""),
                source(
                    PlaybackProtocol::Progressive,
                    "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"",
                ),
                adaptive(),
            ],
            fallback_url: String::new(),
        };
        let picked = playable_source(&session);
        if NativeMedia::active() {
            // Adaptive tracks first: they reach above 360p
            assert_eq!(picked.unwrap().protocol, PlaybackProtocol::Dash);
        } else {
            assert!(picked.is_none());
        }
    }

    fn manifest(src: &str) -> String {
        let encoded = src.strip_prefix("data:application/dash+xml,").unwrap();
        let bytes: Vec<u8> = {
            let mut out = Vec::new();
            let mut bytes = encoded.bytes();
            while let Some(byte) = bytes.next() {
                if byte == b'%' {
                    let hex: String = [bytes.next().unwrap(), bytes.next().unwrap()]
                        .iter()
                        .map(|byte| char::from(*byte))
                        .collect();
                    out.push(u8::from_str_radix(&hex, 16).unwrap());
                } else {
                    out.push(byte);
                }
            }
            out
        };
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn adaptive_tracks_become_a_manifest_in_the_chosen_language() {
        let mpd = manifest(&native_src(&adaptive(), false, "fr"));
        assert!(
            mpd.contains("mediaPresentationDuration=\"PT635.500S\""),
            "{mpd}"
        );
        assert_eq!(mpd.matches("<Representation").count(), 2, "{mpd}");
        assert!(mpd.contains("codecs=\"avc1.4D401F\""));
        assert!(mpd.contains("width=\"854\" height=\"480\" frameRate=\"30\""));
        assert!(
            mpd.contains("<SegmentBase indexRange=\"741-2248\"><Initialization range=\"0-740\"/>")
        );
        assert!(mpd.contains("?a=1&amp;b=2</BaseURL>"));

        // No preference held by any track: the default one; audio only: no pictures
        let mpd = manifest(&native_src(&adaptive(), true, "de"));
        assert_eq!(mpd.matches("<Representation").count(), 1, "{mpd}");
        assert!(mpd.contains("mp4a.40.2") && !mpd.contains("avc1"));
        assert!(!mpd.contains("contentType=\"video\""));

        let progressive = source(PlaybackProtocol::Progressive, "video/mp4; codecs=\"avc1\"");
        assert_eq!(native_src(&progressive, false, ""), progressive.url);
    }

    #[test]
    fn labels_and_ratio() {
        assert_eq!(time_label(65.4), "1:05");
        assert_eq!(time_label(3723.0), "1:02:03");
        let playback = NativePlayback {
            position: 30.0,
            duration: Some(120.0),
            ..Default::default()
        };
        assert_eq!(playback.ratio(), 0.25);
        assert_eq!(NativePlayback::default().ratio(), 0.0);
    }
}
