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
    /// The options menu (speed, audio only) is up
    pub options_open: bool,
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
    /// The picture heights the session's H.264 tracks come in, tallest first
    pub heights: Signal<Vec<u32>>,
    /// The height chosen in the menu; `None` lets Blitz pick
    pub quality: Signal<Option<u32>>,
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
            heights: Signal::new(Vec::new()),
            quality: Signal::new(None),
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
            let next = NativePlayback {
                playing: !state.paused && !state.ended,
                muted: state.muted,
                position: state.current_time,
                duration: state.duration,
                controls_hidden: self.state.peek().controls_hidden,
                options_open: self.state.peek().options_open,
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

    /// A source finished loading: go where it should start (a resumed
    /// video, or the position a quality change left), then read it
    #[cfg_attr(
        not(feature = "native"),
        expect(unused_mut, reason = "only Dioxus Native has a seek to make")
    )]
    pub fn loaded(mut self) -> Option<u64> {
        #[cfg(feature = "native")]
        if let Some(seconds) = self.pending_seek.take() {
            self.with(|media| media.seek(seconds));
        }
        self.refresh()
    }

    /// Show the pictures at `height` (`None`: Blitz picks), carrying on from
    /// here: the new manifest is a new source, which starts at its beginning
    pub fn choose_quality(mut self, height: Option<u32>) {
        if *self.quality.peek() == height {
            return;
        }
        #[cfg(feature = "native")]
        {
            let position = self.state.peek().position;
            self.pending_seek.set(Some(position));
        }
        self.quality.set(height);
        self.toggle_options();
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

    /// `playbackRate`; Blitz keeps the sound's pitch
    pub fn set_rate(self, rate: f64) {
        #[cfg(feature = "native")]
        self.with(|media| media.set_rate(rate));
        #[cfg(not(feature = "native"))]
        let _ = rate;
    }

    /// Open or close the options menu
    pub fn toggle_options(mut self) {
        if !Self::active() {
            return;
        }
        let open = !self.state.peek().options_open;
        self.state.write().options_open = open;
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
            // Not while the options menu is up: it lives in the controls
            let idle = state.peek().playing && !state.peek().options_open;
            if *self.hide_generation.peek() == generation && idle {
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

/// The heights `source`'s streamable H.264 tracks come in, tallest first
pub(crate) fn picture_heights(source: &PlaybackSource) -> Vec<u32> {
    let mut heights: Vec<u32> = source
        .tracks
        .iter()
        .filter(|track| track.kind == PlaybackTrackKind::Video && dash_ready(track, "avc1"))
        .filter_map(|track| track.height)
        .collect();
    heights.sort_unstable_by(|a, b| b.cmp(a));
    heights.dedup();
    heights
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
pub(crate) fn native_src(
    source: &PlaybackSource,
    audio_only: bool,
    language: &str,
    height: Option<u32>,
) -> String {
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
    let pictures: Vec<&PlaybackTrack> = source
        .tracks
        .iter()
        .filter(|track| {
            !audio_only && track.kind == PlaybackTrackKind::Video && dash_ready(track, "avc1")
        })
        .collect();
    // A chosen height this video lacks leaves the choice to Blitz
    let at_height: Vec<&PlaybackTrack> = pictures
        .iter()
        .copied()
        .filter(|track| height.is_some() && track.height == height)
        .collect();
    let pictures = if at_height.is_empty() {
        pictures
    } else {
        at_height
    };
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
        ("video", pictures),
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

/// One caption: when it shows, and its lines without markup
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cue {
    start: f64,
    end: f64,
    text: String,
}

/// The cues of a WebVTT file, in file order. Styling, regions, notes and
/// cue settings are dropped; tags (`<c>`, `<i>`, YouTube's per-word
/// `<00:00:01.500>`) are stripped and entities decoded. A rolling automatic
/// track repeats each cue's last line as the next one's first; only the new
/// line is kept, so the overlay does not jump between one line and two.
pub(crate) fn parse_vtt(text: &str) -> Vec<Cue> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut cues: Vec<Cue> = Vec::new();
    for block in text.split("\n\n") {
        let mut lines = block.lines().skip_while(|line| !line.contains("-->"));
        let Some(timing) = lines.next() else { continue };
        let mut times = timing.split("-->");
        let (Some(start), Some(end)) = (
            times.next().and_then(vtt_time),
            times
                .next()
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(vtt_time),
        ) else {
            continue;
        };
        let mut shown: Vec<String> = lines
            .map(strip_tags)
            .map(|line| line.trim().to_string())
            .filter(|line| !line.is_empty())
            .collect();
        if let Some(previous) = cues.last()
            && shown.len() > 1
            && previous.text.lines().last() == shown.first().map(String::as_str)
        {
            shown.remove(0);
        }
        if shown.is_empty() {
            continue;
        }
        cues.push(Cue {
            start,
            end,
            text: shown.join("\n"),
        });
    }
    cues
}

/// `hh:mm:ss.ttt` or `mm:ss.ttt`, in seconds
fn vtt_time(value: &str) -> Option<f64> {
    let mut seconds = 0.0;
    for part in value.trim().split(':') {
        seconds = seconds * 60.0 + part.trim().parse::<f64>().ok()?;
    }
    Some(seconds)
}

fn strip_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_tag = false;
    for character in line.chars() {
        match character {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(character),
            _ => {}
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", "\u{a0}")
        .replace("&amp;", "&")
}

/// The cue showing at `seconds`, the latest to start when cues overlap
pub(crate) fn cue_at(cues: &[Cue], seconds: f64) -> Option<&str> {
    cues.iter()
        .filter(|cue| cue.start <= seconds && seconds < cue.end)
        .max_by(|a, b| a.start.total_cmp(&b.start))
        .map(|cue| cue.text.as_str())
}

/// The chosen caption track over the picture, where no browser draws the
/// `<track>`'s cues (Dioxus Native). Renders nothing in the other builds.
#[component]
pub(crate) fn NativeCaptions() -> Element {
    let app_state = use_context::<crate::state::AppState>();
    let native_media = use_context::<NativeMedia>();
    let url = use_memo(move || {
        if !NativeMedia::active() || !(app_state.captions_enabled)() {
            return None;
        }
        let selected = (app_state.selected_caption)()?;
        (app_state.active_captions)()
            .get(selected)
            .map(|track| track.url.clone())
    });
    let cues = use_resource(move || async move {
        let Some(url) = url() else {
            return Vec::new();
        };
        fetch_text(&url)
            .await
            .map(|text| parse_vtt(&text))
            .unwrap_or_default()
    });
    let position = native_media.state.read().position;
    let cues = cues.read();
    let Some(text) = cues.as_ref().and_then(|cues| cue_at(cues, position)) else {
        return rsx! {};
    };

    rsx! {
        div { class: "player-native-captions", aria_live: "polite",
            for line in text.lines() {
                span { "{line}" }
            }
        }
    }
}

#[cfg(feature = "native")]
async fn fetch_text(url: &str) -> Option<String> {
    reqwest::get(url)
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .text()
        .await
        .ok()
}

#[cfg(not(feature = "native"))]
async fn fetch_text(_url: &str) -> Option<String> {
    None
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
        let mpd = manifest(&native_src(&adaptive(), false, "fr", None));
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
        let mpd = manifest(&native_src(&adaptive(), true, "de", None));
        assert_eq!(mpd.matches("<Representation").count(), 1, "{mpd}");
        assert!(mpd.contains("mp4a.40.2") && !mpd.contains("avc1"));
        assert!(!mpd.contains("contentType=\"video\""));

        let progressive = source(PlaybackProtocol::Progressive, "video/mp4; codecs=\"avc1\"");
        assert_eq!(native_src(&progressive, false, "", None), progressive.url);
    }

    #[test]
    fn webvtt_cues_without_markup_or_rolling_repeats() {
        let vtt = "WEBVTT\nKind: captions\n\nNOTE ignored\n\n00:00:01.000 --> 00:00:03.500 align:start position:0%\nHello <c>there</c> &amp; you\n\n1\n00:00:03.500 --> 00:00:05.000\nHello there & you\nnext<00:00:04.000><c> line</c>\n\n01:00:00.000 --> 01:00:01.000\n<i>late</i>\n";
        let cues = parse_vtt(vtt);
        assert_eq!(cues.len(), 3, "{cues:?}");
        assert_eq!(cue_at(&cues, 2.0), Some("Hello there & you"));
        assert_eq!(cue_at(&cues, 4.0), Some("next line"));
        assert_eq!(cue_at(&cues, 3600.5), Some("late"));
        assert_eq!(cue_at(&cues, 6.0), None);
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
