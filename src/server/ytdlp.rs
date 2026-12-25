use super::*;

/// Innertube clients to try, in order, for player extraction.
///
/// Pinned rather than using rustypipe's `player()` default, because that
/// default is environment-dependent: it puts `Desktop` first whenever a
/// `rustypipe-botguard` binary happens to be on PATH. Every client except iOS
/// needs signature deobfuscation, which rustypipe 0.11.4 can no longer do
/// against the current player JS, so a `Desktop` attempt fails outright and
/// never falls through to the client that works. Installing an unrelated tool
/// should not be able to break playback.
pub(crate) const PLAYER_CLIENTS: &[ClientType] = &[ClientType::Ios, ClientType::Tv];

/// Locate a `yt-dlp` binary, honouring `TAWNY_YTDLP_BIN` first.
pub(crate) fn locate_ytdlp() -> Option<std::path::PathBuf> {
    if let Ok(configured) = std::env::var("TAWNY_YTDLP_BIN")
        && !configured.trim().is_empty()
    {
        let path = std::path::PathBuf::from(configured.trim());
        if path.exists() {
            return Some(path);
        }
        crate::telemetry::diagnostic(crate::telemetry::Diagnostic::ExtractorBinaryUnavailable);
        return None;
    }
    // Fall back to PATH. `--version` is the cheapest way to confirm it runs.
    let name = if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    };
    std::iter::once(std::path::PathBuf::from(name))
        .chain(install_dirs().into_iter().map(|dir| dir.join(name)))
        .find(|binary| {
            ytdlp_command(binary)
                .as_std_mut()
                .arg("--version")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        })
}

/// Where Homebrew, MacPorts and pip put a command on a Mac. The Finder starts
/// an app with a `PATH` that has none of them.
fn install_dirs() -> Vec<std::path::PathBuf> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"]
        .into_iter()
        .map(std::path::PathBuf::from)
        .chain(
            std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".local/bin")),
        )
        .collect()
}

/// Runs `yt-dlp` with its own folder and [`install_dirs`] on the `PATH`, for the
/// JavaScript runtime it looks for there. Without one the `visionos` client
/// still answers, but `tv_samsung` has no video at all, which leaves little to
/// fall back to at a bot check.
fn ytdlp_command(binary: &std::path::Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(binary);
    let own = binary.parent().filter(|dir| dir.is_absolute());
    let added = own
        .map(std::path::Path::to_path_buf)
        .into_iter()
        .chain(install_dirs())
        .collect::<Vec<_>>();
    if !added.is_empty() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        if let Ok(path) = std::env::join_paths(std::env::split_paths(&path).chain(added)) {
            command.env("PATH", path);
        }
    }
    command
}

/// No `yt-dlp` to ask: the server's owner sets one up, and on a computer that
/// keeps its own library the viewer installs it.
fn no_extractor(on_this_computer: bool) -> PlaybackFailure {
    if !on_this_computer {
        return PlaybackFailure::new(
            PlaybackFailureOrigin::Setup,
            "The server has no extractor configured.",
        )
        .remedy("Set TAWNY_YTDLP_SERVICE_URL (or TAWNY_YTDLP_BIN) and restart the server.");
    }
    let install = if cfg!(target_os = "macos") {
        "Install it (with Homebrew: brew install yt-dlp), then start Tawny again."
    } else if cfg!(windows) {
        "Install it (winget install yt-dlp), then start Tawny again."
    } else {
        "Install it, then start Tawny again."
    };
    PlaybackFailure::new(
        PlaybackFailureOrigin::Setup,
        "This computer needs yt-dlp to load videos.",
    )
    .remedy(install)
}

pub(crate) fn configured_ytdlp_po_provider_url() -> Option<String> {
    configured_http_url("TAWNY_PO_TOKEN_PROVIDER_URL")
}

pub(crate) fn configured_ytdlp_service_url() -> Option<String> {
    configured_http_url("TAWNY_YTDLP_SERVICE_URL")
}

pub(crate) fn configured_http_url(variable: &str) -> Option<String> {
    let configured = server_setting(variable)?;
    let configured = configured.trim().trim_end_matches('/');
    if configured.is_empty() {
        return None;
    }
    let valid = reqwest::Url::parse(configured)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some());
    if !valid {
        crate::telemetry::diagnostic(crate::telemetry::Diagnostic::ExtractorConfigurationInvalid);
        return None;
    }
    Some(configured.to_string())
}

pub(crate) fn ytdlp_service_video_url(service_url: &str, video_id: &str) -> Option<reqwest::Url> {
    let mut url = reqwest::Url::parse(service_url).ok()?;
    url.path_segments_mut()
        .ok()?
        .extend(["v1", "videos", video_id]);
    Some(url)
}

pub(crate) fn ytdlp_service_channel_shorts_url(
    service_url: &str,
    channel_id: &str,
) -> Option<reqwest::Url> {
    let mut url = reqwest::Url::parse(service_url).ok()?;
    url.path_segments_mut()
        .ok()?
        .extend(["v1", "channels", channel_id, "shorts"]);
    Some(url)
}

/// Clients that hand out stream URLs without a PO token, in the order they
/// are asked. The phone asks the first two the same way
/// (`android/localstreams`).
///
/// yt-dlp 2026.12.12 dropped `android_sdkless`; naming it now only gets
/// "Skipping unsupported client" and a run of yt-dlp's defaults, which this
/// list then repeated. Measured 2026-12-17 from a home address with that
/// yt-dlp: `visionos` and `tv_samsung` each met the bot check on about half of
/// a run of Shorts, but rarely on the same video, and the URLs of both served
/// whole 4K files (62 and 69 MB) with no 403. `web_embedded` answers with
/// SABR that needs a PO token and with HLS, so it is last.
///
/// One run each, not one run for all: asked together, yt-dlp keeps one copy
/// of an itag the clients share, and gives up on the whole run when the first
/// client meets the bot check.
const TOKENLESS_PLAYER_CLIENTS: [&str; 3] = ["visionos", "tv_samsung", "web_embedded"];

/// The yt-dlp runs to try for one video, each a set of extra arguments, until
/// one answers.
///
/// With a PO-token provider, a run through it first, then the clients that
/// need no token: YouTube answers a good share of single runs with its bot
/// check, and the next client usually plays (the extractor sidecar does the
/// same, `BOT_CHECK_FALLBACK_CLIENTS`). With none (a server whose
/// provider container is down, or a desktop app's own backend, which has
/// none), one run per client that needs no token. Node and Bun are enabled for
/// YouTube's JavaScript challenges, whichever the machine has; yt-dlp prefers
/// Deno, its default, which Homebrew installs with it.
pub(crate) fn ytdlp_client_attempts(provider_url: Option<&str>) -> Vec<Vec<String>> {
    let tokenless = TOKENLESS_PLAYER_CLIENTS.iter().map(|client| {
        vec![
            "--extractor-args".into(),
            format!("youtube:player_client={client}"),
            "--js-runtimes".into(),
            "node".into(),
            "--js-runtimes".into(),
            "bun".into(),
        ]
    });
    let Some(provider_url) = provider_url else {
        return tokenless.collect();
    };
    std::iter::once(vec![
        "--extractor-args".into(),
        format!("youtubepot-bghttp:base_url={provider_url}"),
        "--extractor-args".into(),
        "youtube:player_client=mweb".into(),
    ])
    .chain(tokenless)
    .collect()
}

/// A stream URL yt-dlp extracted, keyed by itag.
#[derive(Debug, Deserialize)]
pub(crate) struct YtdlpFormat {
    pub(crate) format_id: String,
    pub(crate) url: Option<String>,
    #[serde(default)]
    pub(crate) filesize: Option<u64>,
    #[serde(default)]
    pub(crate) filesize_approx: Option<u64>,
    #[serde(default)]
    pub(crate) ext: Option<String>,
    #[serde(default)]
    pub(crate) container: Option<String>,
    #[serde(default)]
    pub(crate) vcodec: Option<String>,
    #[serde(default)]
    pub(crate) acodec: Option<String>,
    #[serde(default)]
    pub(crate) width: Option<u32>,
    #[serde(default)]
    pub(crate) height: Option<u32>,
    #[serde(default)]
    pub(crate) fps: Option<f64>,
    #[serde(default)]
    pub(crate) tbr: Option<f64>,
    #[serde(default)]
    pub(crate) format_note: Option<String>,
    #[serde(default)]
    pub(crate) language: Option<String>,
    /// yt-dlp's 10 for the track YouTube marks `audioIsDefault`: a dubbed
    /// upload's original audio. The others are -1, or -10 when descriptive.
    #[serde(default)]
    pub(crate) language_preference: Option<i32>,
    #[serde(default)]
    pub(crate) has_drm: Option<bool>,
    #[serde(default)]
    pub(crate) protocol: Option<String>,
    /// The master playlist an HLS format belongs to. Every m3u8 format of one
    /// extraction shares it.
    #[serde(default)]
    pub(crate) manifest_url: Option<String>,
    /// Filled in from the dump's top-level duration, which is where yt-dlp
    /// reports it: the per-format entries carry none, and a DASH manifest
    /// without one presents as a zero-length video.
    #[serde(skip)]
    pub(crate) duration_ms: Option<u64>,
}

impl YtdlpFormat {
    /// The itag, which is the format id up to any `-drc` style suffix.
    fn itag(&self) -> Option<u32> {
        self.format_id.split('-').next()?.parse().ok()
    }

    fn codec(value: &Option<String>) -> Option<&str> {
        value
            .as_deref()
            .filter(|codec| !codec.is_empty() && *codec != "none")
    }

    fn video_codec(&self) -> Option<&str> {
        Self::codec(&self.vcodec)
    }

    fn audio_codec(&self) -> Option<&str> {
        Self::codec(&self.acodec)
    }

    fn is_original_audio(&self) -> bool {
        self.language_preference
            .is_some_and(|preference| preference >= 10)
    }

    /// Adaptive formats carry exactly one of the two streams.
    fn adaptive_kind(&self) -> Option<PlaybackTrackKind> {
        match (self.video_codec(), self.audio_codec()) {
            (Some(_), None) => Some(PlaybackTrackKind::Video),
            (None, Some(_)) => Some(PlaybackTrackKind::Audio),
            _ => None,
        }
    }

    /// A DASH-ready container, as opposed to the muxed progressive formats and
    /// the m3u8 entries that only appear on live streams.
    fn is_dash(&self) -> bool {
        self.container
            .as_deref()
            .is_some_and(|container| container.ends_with("_dash"))
    }

    /// `video/mp4; codecs="avc1.4d400c"`, assembled the way a DASH manifest
    /// wants it. WebM and MP4 are the only containers YouTube serves adaptive.
    fn mime_type(&self, kind: PlaybackTrackKind) -> Option<String> {
        let subtype = match self.ext.as_deref() {
            Some("mp4") | Some("m4a") => "mp4",
            Some("webm") => "webm",
            _ => return None,
        };
        let top = match kind {
            PlaybackTrackKind::Video => "video",
            PlaybackTrackKind::Audio => "audio",
        };
        let codec = self.video_codec().or_else(|| self.audio_codec())?;
        Some(format!("{top}/{subtype}; codecs=\"{codec}\""))
    }

    fn content_length(&self) -> Option<u64> {
        self.filesize.or(self.filesize_approx)
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct YtdlpDump {
    #[serde(default)]
    pub(crate) formats: Vec<YtdlpFormat>,
    #[serde(default)]
    pub(crate) duration: Option<f64>,
    /// What Tawny's own yt-dlp plugin adds (docker/extractor/yt_dlp_plugins).
    /// Kept as it came: details that cannot be read cost SABR, not the video.
    #[serde(default)]
    pub(crate) tawny_sabr: Vec<serde_json::Value>,
}

/// What one yt-dlp run found.
#[derive(Default)]
pub(crate) struct Extracted {
    pub(crate) formats: Vec<YtdlpFormat>,
    pub(crate) sabr: Option<tawny_sabr::Source>,
}

pub(crate) fn extracted_from_ytdlp_dump(mut dump: YtdlpDump) -> Extracted {
    let sabr = std::mem::take(&mut dump.tawny_sabr)
        .into_iter()
        .filter_map(|source| serde_json::from_value(source).ok())
        .collect();
    Extracted {
        sabr: crate::sabr::playable(sabr),
        formats: formats_from_ytdlp_dump(dump),
    }
}

pub(crate) fn formats_from_ytdlp_dump(mut dump: YtdlpDump) -> Vec<YtdlpFormat> {
    let duration_ms = dump
        .duration
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .map(|seconds| (seconds * 1000.0).round() as u64);
    for format in &mut dump.formats {
        format.duration_ms = duration_ms;
    }
    dump.formats
}

#[derive(Debug, Deserialize)]
pub(crate) struct YtdlpFlatEntry {
    #[serde(default)]
    pub(crate) id: String,
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) duration: Option<f64>,
    #[serde(default)]
    pub(crate) view_count: Option<i64>,
    #[serde(default)]
    pub(crate) timestamp: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct YtdlpFlatPlaylist {
    #[serde(default)]
    pub(crate) entries: Vec<YtdlpFlatEntry>,
}

/// A channel tab's uploads, from yt-dlp's flat listing.
///
/// A channel tab lists uploads with relative times, and yt-dlp's
/// `approximate_date` turns those into timestamps. Written as a calendar date,
/// "2 years ago" became today's date two years back and looked exact: it
/// outranked a real date, displayed a day the video was not posted, and sorted
/// among exact timestamps by that guess. Kept approximate, it reads as how long
/// ago, and a finer date from RSS or the watch page wins.
pub(crate) fn ytdlp_flat_playlist_videos(
    dump: YtdlpFlatPlaylist,
    channel_id: &str,
    channel_name: &str,
) -> Vec<Video> {
    dump.entries
        .into_iter()
        .filter(|entry| !entry.id.is_empty())
        .map(|entry| Video {
            thumbnail_url: format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", entry.id),
            id: entry.id,
            title: entry.title.unwrap_or_default(),
            channel_id: channel_id.to_string(),
            channel_name: channel_name.to_string(),
            published_at: entry
                .timestamp
                .map(Video::approximate_published_at)
                .unwrap_or_default(),
            duration_seconds: entry.duration.unwrap_or(0.0) as u64,
            view_count: entry
                .view_count
                .map(|count| compact_count(count, " views"))
                .unwrap_or_default(),
            progress_seconds: 0,
            watched: false,
            is_live: false,
            is_short: true,
            audio_only: false,
            channel_avatar_url: None,
            podcast: Default::default(),
        })
        .collect()
}

impl AppServerState {
    pub(crate) async fn ytdlp_channel_uploads(
        &self,
        channel_id: &str,
        channel_name: &str,
        tab: ChannelMediaTab,
    ) -> Result<Vec<Video>> {
        let kind = match tab {
            ChannelMediaTab::Videos => "videos",
            ChannelMediaTab::Shorts => "shorts",
            ChannelMediaTab::Live => "streams",
        };
        let dump = if let Some(service_url) = &self.ytdlp_service_url {
            let mut url = reqwest::Url::parse(service_url)?;
            url.path_segments_mut()
                .map_err(|_| anyhow!("invalid extractor URL"))?
                .extend(["v1", "channels", channel_id, "uploads", kind]);
            self.ytdlp_http
                .get(url)
                .send()
                .await?
                .error_for_status()?
                .json::<YtdlpFlatPlaylist>()
                .await?
        } else {
            let binary = self
                .ytdlp_bin
                .as_ref()
                .ok_or_else(|| anyhow!("channel extractor is unavailable"))?;
            let output = tokio::time::timeout(
                Duration::from_secs(40),
                ytdlp_command(binary)
                    .args([
                        "--flat-playlist",
                        "-J",
                        "--no-warnings",
                        "--socket-timeout",
                        "15",
                        "--extractor-args",
                        "youtubetab:approximate_date",
                        &format!("https://www.youtube.com/channel/{channel_id}/{kind}"),
                    ])
                    .stdin(std::process::Stdio::null())
                    .output(),
            )
            .await??;
            if !output.status.success() {
                return Err(anyhow!("channel listing failed"));
            }
            serde_json::from_slice(&output.stdout)?
        };
        let mut videos = ytdlp_flat_playlist_videos(dump, channel_id, channel_name);
        for video in &mut videos {
            video.is_short = tab == ChannelMediaTab::Shorts;
            video.is_live = false;
        }
        Ok(videos)
    }

    pub(crate) async fn adaptive_tail_is_available(&self, source: &PlaybackSource) -> bool {
        if source.tracks.is_empty() || source.protocol != PlaybackProtocol::Dash {
            return true;
        }
        let video = source
            .tracks
            .iter()
            .filter(|track| track.kind == PlaybackTrackKind::Video)
            .max_by_key(|track| {
                (
                    track.height.unwrap_or_default(),
                    track.bitrate.unwrap_or_default(),
                )
            });
        let audio = source
            .tracks
            .iter()
            .filter(|track| track.kind == PlaybackTrackKind::Audio)
            .max_by_key(|track| track.bitrate.unwrap_or_default());

        // Both ends at once: this sits in front of the first frame.
        let probes = [video, audio]
            .into_iter()
            .flatten()
            .map(|track| async move {
                let Some(length) = track.content_length.filter(|length| *length > 0) else {
                    return true;
                };
                let start = length.saturating_sub(2_048);
                let mut request = self
                    .media_http
                    .get(&track.url)
                    .header(
                        reqwest::header::RANGE,
                        format!("bytes={start}-{}", length - 1),
                    )
                    .header(reqwest::header::ACCEPT_ENCODING, "identity");
                for configured in source
                    .request_headers
                    .iter()
                    .chain(track.request_headers.iter())
                {
                    if let (Ok(name), Ok(value)) = (
                        reqwest::header::HeaderName::from_bytes(configured.name.as_bytes()),
                        reqwest::header::HeaderValue::from_str(&configured.value),
                    ) {
                        request = request.header(name, value);
                    }
                }
                let response = tokio::time::timeout(Duration::from_secs(4), request.send()).await;
                matches!(response, Ok(Ok(response)) if response.status().is_success())
            });
        futures_util::future::join_all(probes)
            .await
            .into_iter()
            .all(|available| available)
    }

    /// A channel's Shorts, listed by yt-dlp.
    ///
    /// rustypipe 0.11.4 cannot read the Shorts tab at all: verified 2026-08-13
    /// against two channels that publish Shorts, both returned zero items on
    /// the first page *and* zero after following the continuation token. yt-dlp
    /// parses the same tab correctly, and it is already a dependency for
    /// playback URLs, so it fills the gap rather than leaving the tab empty.
    pub(crate) async fn ytdlp_channel_shorts(
        &self,
        channel_id: &str,
        channel_name: &str,
    ) -> Vec<Video> {
        if let Some(service_url) = self.ytdlp_service_url.as_deref() {
            let Some(url) = ytdlp_service_channel_shorts_url(service_url, channel_id) else {
                return Vec::new();
            };
            let dump = match self.ytdlp_http.get(url).send().await {
                Ok(response) if response.status().is_success() => response
                    .json::<YtdlpFlatPlaylist>()
                    .await
                    .map_err(anyhow::Error::from),
                Ok(response) => Err(anyhow!(
                    "yt-dlp service returned {} for channel Shorts",
                    response.status()
                )),
                Err(error) => Err(error.into()),
            };
            return match dump {
                Ok(dump) => ytdlp_flat_playlist_videos(dump, channel_id, channel_name),
                Err(_) => {
                    crate::telemetry::diagnostic(
                        crate::telemetry::Diagnostic::ExtractorShortsFailed,
                    );
                    Vec::new()
                }
            };
        }
        let Some(binary) = self.ytdlp_bin.as_ref() else {
            return Vec::new();
        };
        let output = ytdlp_command(binary)
            .args([
                "--flat-playlist",
                "-J",
                "--playlist-end",
                "30",
                "--no-warnings",
                "--socket-timeout",
                "15",
                &format!("https://www.youtube.com/channel/{channel_id}/shorts"),
            ])
            .stdin(std::process::Stdio::null())
            .output();
        let output = match tokio::time::timeout(Duration::from_secs(40), output).await {
            Ok(Ok(output)) if output.status.success() => output,
            _ => {
                crate::telemetry::diagnostic(crate::telemetry::Diagnostic::ExtractorShortsFailed);
                return Vec::new();
            }
        };
        let Ok(dump) = serde_json::from_slice::<YtdlpFlatPlaylist>(&output.stdout) else {
            return Vec::new();
        };
        ytdlp_flat_playlist_videos(dump, channel_id, channel_name)
    }

    /// Stream URLs from yt-dlp, keyed by itag.
    ///
    /// YouTube increasingly gates every client behind a video-bound GVS PO
    /// token. When `TAWNY_PO_TOKEN_PROVIDER_URL` is configured, yt-dlp uses its
    /// bgptp HTTP provider with the mweb client so those URLs remain valid for
    /// the full media object. Without a provider we keep yt-dlp's own default
    /// client selection as a best-effort fallback.
    /// Every format yt-dlp can see, which is the whole basis of playback now.
    pub(crate) async fn ytdlp_service_formats(
        &self,
        service_url: &str,
        video_id: &str,
    ) -> std::result::Result<Extracted, PlaybackFailure> {
        let url = ytdlp_service_video_url(service_url, video_id).ok_or_else(|| {
            PlaybackFailure::new(
                PlaybackFailureOrigin::Setup,
                "The extractor service URL is not a valid URL.",
            )
            .remedy("Fix TAWNY_YTDLP_SERVICE_URL in the server's environment and restart it.")
            .detail(service_url)
        })?;
        let response = self.ytdlp_http.get(url).send().await.map_err(|error| {
            PlaybackFailure::new(
                PlaybackFailureOrigin::Setup,
                "Tawny could not reach its extractor service.",
            )
            .remedy(
                "Start the extractor container (docker compose up -d extractor) and check that \
                 TAWNY_YTDLP_SERVICE_URL points at it.",
            )
            .detail(format!("{service_url}: {error}"))
        })?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(|error| {
            PlaybackFailure::new(
                PlaybackFailureOrigin::Setup,
                "The extractor service's answer was cut off.",
            )
            .remedy("Try again. If it keeps happening, check the extractor container's log.")
            .detail(error.to_string())
        })?;
        if !status.is_success() {
            return Err(extractor_status_failure(status, &bytes));
        }
        serde_json::from_slice::<YtdlpDump>(&bytes)
            .map(extracted_from_ytdlp_dump)
            .map_err(|error| {
                PlaybackFailure::new(
                    PlaybackFailureOrigin::Bug,
                    "Tawny could not understand yt-dlp's answer.",
                )
                .remedy(
                    "Report it with the detail below. A yt-dlp upgrade that changed its output \
                     is the usual cause.",
                )
                .detail(error.to_string())
            })
    }

    /// Every format yt-dlp found, or why there are none. The reason is shown
    /// to the viewer, so it names the cause rather than the symptom.
    pub(crate) async fn ytdlp_formats(
        &self,
        video_id: &str,
    ) -> std::result::Result<Extracted, PlaybackFailure> {
        let formats = self.run_ytdlp(video_id).await;
        if formats.is_err() {
            crate::telemetry::diagnostic(crate::telemetry::Diagnostic::ExtractorFormatsFailed);
        }
        formats
    }

    pub(crate) async fn run_ytdlp(
        &self,
        video_id: &str,
    ) -> std::result::Result<Extracted, PlaybackFailure> {
        if let Some(service_url) = self.ytdlp_service_url.as_deref() {
            return self.ytdlp_service_formats(service_url, video_id).await;
        }
        let Some(binary) = self.ytdlp_bin.as_ref() else {
            // An Android phone finds its streams itself and has no yt-dlp.
            let on_this_computer = on_device().is_some() && !cfg!(target_os = "android");
            return Err(no_extractor(on_this_computer));
        };
        let po_provider_url = self.reachable_ytdlp_po_provider_url().await;
        let mut failure = None;
        let mut answer = None;
        for attempt in ytdlp_client_attempts(po_provider_url) {
            let mut command = ytdlp_command(binary);
            command.args([
                "-J",
                "--no-warnings",
                "--no-playlist",
                "--socket-timeout",
                "15",
            ]);
            command.args(attempt);
            command.arg(format!("https://www.youtube.com/watch?v={video_id}"));
            let output = command.stdin(std::process::Stdio::null()).output();
            match tokio::time::timeout(Duration::from_secs(30), output).await {
                Ok(Ok(output)) if output.status.success() => {
                    answer = Some(output);
                    break;
                }
                Ok(Ok(output)) => {
                    failure = Some(classify_ytdlp_error(&String::from_utf8_lossy(
                        &output.stderr,
                    )));
                }
                Ok(Err(error)) => {
                    return Err(PlaybackFailure::new(
                        PlaybackFailureOrigin::Setup,
                        "The server could not run yt-dlp.",
                    )
                    .remedy("Check that TAWNY_YTDLP_BIN points at a working yt-dlp.")
                    .detail(error.to_string()));
                }
                Err(_) => failure = Some(extraction_timed_out()),
            }
        }
        let Some(output) = answer else {
            return Err(failure.unwrap_or_else(extraction_timed_out));
        };
        serde_json::from_slice::<YtdlpDump>(&output.stdout)
            .map(extracted_from_ytdlp_dump)
            .map_err(|error| {
                PlaybackFailure::new(
                    PlaybackFailureOrigin::Bug,
                    "Tawny could not understand yt-dlp's answer.",
                )
                .remedy(
                    "Report it with the detail below. A yt-dlp upgrade that changed its output \
                     is the usual cause.",
                )
                .detail(error.to_string())
            })
    }
}

/// What the viewer is told when no ungated stream could be found.
pub(crate) fn no_stream_failure(
    ytdlp_failure: Option<PlaybackFailure>,
    ytdlp_format_count: usize,
) -> PlaybackFailure {
    match ytdlp_failure {
        Some(failure) => failure,
        None if ytdlp_format_count == 0 => PlaybackFailure::new(
            PlaybackFailureOrigin::Unknown,
            "yt-dlp read the video but found no streams in it.",
        )
        .remedy(
            "This happens with DRM-protected videos such as rented films, which Tawny cannot \
             play. Otherwise report it with the video link.",
        ),
        None => PlaybackFailure::new(
            PlaybackFailureOrigin::Bug,
            format!(
                "yt-dlp found {ytdlp_format_count} streams, but Tawny could not build a playable \
                 source from any of them."
            ),
        )
        .remedy("Report it with the video link; the server log has the per-stream detail."),
    }
}

pub(crate) fn extraction_timed_out() -> PlaybackFailure {
    PlaybackFailure::new(
        PlaybackFailureOrigin::Setup,
        "Extracting the video took too long and was stopped.",
    )
    .remedy(
        "Try again. If it keeps timing out, the server is slow to reach YouTube or the extractor \
         is overloaded.",
    )
    .retryable()
}

/// The extractor sidecar's non-success answers. Each status is one it sends
/// deliberately (see `docker/extractor/server.mjs`), and only 502 means yt-dlp
/// itself failed - with yt-dlp's own error in the body.
pub(crate) fn extractor_status_failure(
    status: reqwest::StatusCode,
    body: &[u8],
) -> PlaybackFailure {
    #[derive(Deserialize, Default)]
    struct ExtractorError {
        #[serde(default)]
        error: String,
        #[serde(default)]
        ytdlp_error: Option<String>,
    }
    let answer = serde_json::from_slice::<ExtractorError>(body).unwrap_or_default();
    let said = if answer.error.is_empty() {
        format!("extractor answered {status}")
    } else {
        format!("extractor answered {status}: {}", answer.error)
    };
    match status.as_u16() {
        502 => match answer.ytdlp_error {
            Some(error) => classify_ytdlp_error(&error),
            // An extractor older than the one that passes yt-dlp's error on.
            None => PlaybackFailure::new(
                PlaybackFailureOrigin::Unknown,
                "yt-dlp failed, but the extractor did not say why.",
            )
            .remedy(
                "The extractor container is out of date: rebuild it (docker compose up -d --build \
                 extractor) so it reports yt-dlp's error. Its log has the reason meanwhile.",
            )
            .detail(said),
        },
        503 => PlaybackFailure::new(
            PlaybackFailureOrigin::Setup,
            "The PO-token provider the extractor depends on is not running.",
        )
        .remedy("Start the pot-provider container and check its log.")
        .retryable()
        .detail(said),
        429 => PlaybackFailure::new(
            PlaybackFailureOrigin::Setup,
            "The extractor is busy with other videos.",
        )
        .remedy(
            "Try again in a moment. If it happens often, raise YTDLP_CONCURRENCY for the \
             extractor.",
        )
        .retryable()
        .detail(said),
        504 => extraction_timed_out().detail(said),
        400 => PlaybackFailure::new(
            PlaybackFailureOrigin::Bug,
            "The extractor rejected the video ID Tawny sent it.",
        )
        .remedy(
            "If you typed or pasted this link, check the video ID. Otherwise report it with the \
             link.",
        )
        .detail(said),
        _ => PlaybackFailure::new(
            PlaybackFailureOrigin::Unknown,
            "The extractor service answered with an unexpected error.",
        )
        .remedy("Check the extractor container's log.")
        .detail(said),
    }
}

/// The last `ERROR:` line of yt-dlp's stderr, without the `[youtube] <id>:`
/// prefix that only repeats what the viewer already knows.
pub(crate) fn ytdlp_error_line(stderr: &str) -> &str {
    let line = stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with("ERROR:"))
        .or_else(|| {
            stderr
                .lines()
                .rev()
                .map(str::trim)
                .find(|line| !line.is_empty())
        })
        .unwrap_or("");
    let line = line.strip_prefix("ERROR:").unwrap_or(line).trim_start();
    match line
        .strip_prefix('[')
        .and_then(|rest| rest.split_once("] "))
    {
        Some((_, rest)) => match rest.split_once(": ") {
            Some((id, message)) if !id.contains(' ') => message,
            _ => rest,
        },
        None => line,
    }
}

/// Sort yt-dlp's error into whose problem it is.
///
/// The phrases are YouTube's own playability reasons, which yt-dlp passes on
/// verbatim, plus yt-dlp's own wording when it cannot parse YouTube's page.
/// Anything unmatched stays `Unknown` rather than guessed at: calling a
/// Tawny bug "YouTube's fault" would hide it.
pub(crate) fn classify_ytdlp_error(stderr: &str) -> PlaybackFailure {
    use PlaybackFailureOrigin::{Setup, Unknown, Youtube};
    let reason = ytdlp_error_line(stderr);
    let lower = reason.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    let failure = if has(&[
        "not made this video available in your country",
        "in your country",
        "geo restrict",
    ]) {
        PlaybackFailure::new(
            Youtube,
            "YouTube blocks this video in the server's country.",
        )
        .remedy(
            "Nothing in Tawny can fix this. It would only play through a server (or proxy) \
                 in a country where the uploader allows it.",
        )
    } else if has(&["not a bot"]) {
        // Retried by the player: most of these are one request YouTube
        // refused (a PO token it did not take), and asking again a moment
        // later plays. A real block still shows after the player's retries.
        PlaybackFailure::new(
            Youtube,
            "YouTube has flagged the server as a bot and is refusing to serve it.",
        )
        .remedy(
            "Check that the pot-provider container is healthy, then wait: these blocks usually \
             lift within hours. If it persists, the server's IP address is blocked and \
             extraction has to go through another one.",
        )
        .retryable()
    } else if has(&["private video"]) {
        PlaybackFailure::new(Youtube, "This video is private.").remedy(
            "Only accounts the uploader invited can watch it; Tawny has no YouTube account.",
        )
    } else if has(&[
        "confirm your age",
        "age-restricted",
        "inappropriate for some users",
    ]) {
        PlaybackFailure::new(
            Youtube,
            "YouTube only shows this video to signed-in adults.",
        )
        .remedy("Tawny does not sign in to YouTube, so it cannot play age-restricted videos.")
    } else if has(&["members-only", "members only", "join this channel"]) {
        PlaybackFailure::new(
            Youtube,
            "This video is only for the channel's paying members.",
        )
    } else if has(&[
        "premieres in",
        "live event will begin",
        "premiere will begin",
        "is upcoming",
    ]) {
        PlaybackFailure::new(Youtube, "This video has not started yet.")
            .remedy("Try again once the premiere or live stream begins.")
    } else if has(&["removed by the uploader"]) {
        PlaybackFailure::new(Youtube, "The uploader has removed this video.")
    } else if has(&["account associated with this video has been terminated"]) {
        PlaybackFailure::new(
            Youtube,
            "YouTube terminated the account that uploaded this video.",
        )
    } else if has(&["violating youtube", "copyright", "terms of service"]) {
        PlaybackFailure::new(Youtube, "YouTube has taken this video down.")
    } else if has(&["http error 429", "too many requests"]) {
        PlaybackFailure::new(Youtube, "YouTube is rate-limiting the server.").remedy(
            "Wait a few minutes and try again. Lowering YTDLP_CONCURRENCY makes it less likely.",
        )
        .retryable()
    } else if has(&["video unavailable", "not available", "no longer available"]) {
        // YouTube's catch-all. The watch page shows the same "Video
        // unavailable" to a browser on the server's network, so this is
        // YouTube's decision, not an extraction mistake - but it gives no
        // reason, and a regional or rights block is the usual one.
        PlaybackFailure::new(
            Youtube,
            "YouTube says this video is unavailable and gives no reason.",
        )
        .remedy(
            "It is usually blocked in the server's region or for rights reasons. Nothing in \
                 Tawny can fix that; it may still play on YouTube from somewhere else.",
        )
    } else if has(&[
        "unable to extract",
        "signature",
        "nsig",
        "n challenge",
        "latest version",
        "please report this issue",
    ]) {
        PlaybackFailure::new(
            Setup,
            "yt-dlp could not read YouTube's page; YouTube has probably changed it.",
        )
        .remedy(
            "Update yt-dlp: raise YTDLP_VERSION to the latest release and rebuild the \
                 extractor (docker compose up -d --build extractor).",
        )
    } else if has(&[
        "timed out",
        "unable to download",
        "connection",
        "name resolution",
        "network is unreachable",
    ]) {
        PlaybackFailure::new(Setup, "The server could not reach YouTube.")
            .remedy("Check the server's internet connection, then try again.")
            .retryable()
    } else {
        PlaybackFailure::new(
            Unknown,
            "yt-dlp failed with an error Tawny does not recognise.",
        )
        .remedy("Try again. If it keeps failing, report it with the detail below.")
    };
    failure.detail(reason)
}

/// Build the adaptive source from yt-dlp's DASH formats, for an extraction
/// with no HLS. The byte ranges yt-dlp does not report are derived from the
/// containers directly.
pub(crate) async fn ytdlp_playback_source(
    client: &reqwest::Client,
    video_id: &str,
    formats: &[YtdlpFormat],
) -> Option<PlaybackSource> {
    let candidates = formats
        .iter()
        .filter(|format| !format.has_drm.unwrap_or(false))
        .filter(|format| format.is_dash())
        .filter_map(|format| {
            let url = format.url.as_deref().filter(|url| !url.is_empty())?;
            let kind = format.adaptive_kind()?;
            Some((format, format.itag()?, kind, url))
        })
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return None;
    }

    // A few at a time, not all at once. Every format lives on the same
    // googlevideo host, which speaks HTTP/1.1 only, so each probe in flight is
    // its own connection - and opening two dozen at once gets connection
    // attempts dropped, each one waiting out SYN retries (1s, 3s, 7s) before
    // it gets through or times out. Measured 2026-09-24: all 25 at once took
    // 10s every time; four at a time over reused connections took 0.1-0.5s.
    //
    // Boxed so the stream's type does not carry the closure: unboxed, it is
    // not general enough to cross the `tokio::spawn` the resolve runs in.

    use futures_util::StreamExt;
    let probes = candidates
        .iter()
        .map(|(format, itag, _, url)| {
            // Without an exact size the file cannot be told apart from its
            // siblings, so it is probed every time rather than cached.
            let key = format.filesize.map(|size| SegmentRangeKey {
                video_id: video_id.to_string(),
                itag: *itag,
                language: format.language.clone(),
                size,
            });
            probe_segment_ranges(client, key, url).boxed()
        })
        .collect::<Vec<_>>();
    let ranges = futures_util::stream::iter(probes)
        .buffered(SEGMENT_PROBE_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;

    let mut tracks = candidates
        .into_iter()
        .zip(ranges)
        .filter_map(|((format, _, kind, url), ranges)| {
            let ranges = ranges?;
            let mime_type = format.mime_type(kind.clone())?;
            let original_audio = kind == PlaybackTrackKind::Audio && format.is_original_audio();
            Some(PlaybackTrack {
                kind,
                url: url.to_string(),
                mime_type,
                bitrate: format.tbr.map(|rate| (rate * 1000.0).round() as u64),
                content_length: format.content_length(),
                duration_ms: format.duration_ms,
                width: format.width,
                height: format.height,
                fps: format.fps.map(|fps| fps.round() as u32),
                quality_label: format.format_note.clone(),
                language: format.language.clone(),
                label: None,
                // Becomes the manifest's main audio role, which is how Shaka
                // finds the original when the viewer's language is not on
                // offer. Unmarked, it took the first dub listed.
                is_default: original_audio,
                init_range: Some(PlaybackByteRange {
                    start: 0,
                    end: ranges.init_end,
                }),
                index_range: Some(PlaybackByteRange {
                    start: ranges.index_start,
                    end: ranges.index_end,
                }),
                request_headers: Vec::new(),
            })
        })
        .collect::<Vec<_>>();
    if tracks.is_empty() {
        return None;
    }
    // Highest quality first, so the manifest lists them the way the ABR manager
    // expects to read them.
    tracks.sort_by_key(|track| {
        std::cmp::Reverse((
            track.height.unwrap_or_default(),
            track.bitrate.unwrap_or_default(),
        ))
    });
    if let Some(first) = tracks.first_mut() {
        first.is_default = true;
    }

    Some(PlaybackSource {
        protocol: PlaybackProtocol::Dash,
        url: String::new(),
        mime_type: None,
        tracks,
        expires_at: None,
        po_token: None,
        quality_label: None,
        request_headers: Vec::new(),
    })
}

/// The HLS master playlist yt-dlp found, the source played whenever there is
/// one (see `resolve_playback`). Its segments are not gated the way DASH
/// files are: a 1080p variant of a 40-minute video was fetched at its middle
/// and end with no 403 on 2026-09-24.
pub(crate) fn ytdlp_hls_source(formats: &[YtdlpFormat]) -> Option<PlaybackSource> {
    let manifest = formats
        .iter()
        .filter(|format| {
            format
                .protocol
                .as_deref()
                .is_some_and(|protocol| protocol.starts_with("m3u8"))
        })
        .find_map(|format| format.manifest_url.as_deref().filter(|url| !url.is_empty()))?;
    Some(PlaybackSource {
        protocol: PlaybackProtocol::Hls,
        url: manifest.to_string(),
        mime_type: Some("application/vnd.apple.mpegurl".into()),
        po_token: None,
        expires_at: None,
        quality_label: Some("Adaptive HLS".into()),
        request_headers: Vec::new(),
        tracks: Vec::new(),
    })
}

#[cfg(test)]
mod retry_tests {
    use super::*;

    #[test]
    fn busy_and_rate_limited_failures_are_retried_by_the_player() {
        let busy = extractor_status_failure(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            br#"{"error":"extractor is busy"}"#,
        );
        assert!(busy.retryable);
        assert!(extraction_timed_out().retryable);
        assert!(classify_ytdlp_error("ERROR: HTTP Error 429: Too Many Requests").retryable);
    }

    #[test]
    fn a_bot_check_is_retried_by_the_player() {
        let flagged = classify_ytdlp_error(
            "ERROR: [youtube] abcdefghijk: Sign in to confirm you\u{2019}re not a bot.",
        );
        assert!(flagged.summary.contains("bot"));
        assert!(flagged.retryable);
    }

    #[test]
    fn a_video_youtube_will_never_serve_is_not_retried() {
        assert!(!classify_ytdlp_error("ERROR: [youtube] abc: Video unavailable").retryable);
        assert!(!classify_ytdlp_error("ERROR: Sign in to confirm your age").retryable);
    }
}

#[cfg(test)]
mod original_audio_tests {
    use super::YtdlpFormat;

    fn format(language_preference: Option<i32>) -> YtdlpFormat {
        let mut json = serde_json::json!({ "format_id": "140-1", "acodec": "mp4a.40.2" });
        if let Some(preference) = language_preference {
            json["language_preference"] = preference.into();
        }
        serde_json::from_value(json).expect("a yt-dlp format")
    }

    #[test]
    fn only_the_track_youtube_marks_default_is_the_original() {
        assert!(format(Some(10)).is_original_audio());
        assert!(!format(Some(-1)).is_original_audio());
        assert!(!format(Some(-10)).is_original_audio());
        assert!(!format(None).is_original_audio());
    }
}
