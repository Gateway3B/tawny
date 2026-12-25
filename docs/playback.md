# Playback

How a video goes from a YouTube id to a playing media element: resolved on the server, proxied, and played by Shaka in the page. The server side is `src/server/{resolve,ytdlp,proxy,segments}.rs`; the client side is `src/components/player.rs` and `assets/tawny_transport.js`.

## The model

`playback_session` orchestrates direct extraction and returns a `PlaybackSession` (see `models.rs`) over the server function boundary. Stable application models remain inside Tawny; the volatile yt-dlp executable, JavaScript runtime, and provider plugin live behind a small private HTTP sidecar.

A `PlaybackSource` carries a `protocol` of `Sabr`, `Hls`, `Dash`, `Progressive`, or `EmbedFallback`. Adaptive sources carry a `tracks` list holding at least one indexed `Video` and one indexed `Audio` representation, and normally every available quality so the client can select automatically. Each track keeps its codec, bitrate, duration, resolution, and DASH initialization/index byte ranges; range ends are inclusive. The yt-dlp sidecar obtains a video-bound token from the bgptp provider; legacy direct extraction can additionally use `rustypipe-botguard`. Playback sources and PO tokens are deliberately kept out of the persistent cache because they are short-lived and request-bound.

Resolving a session costs several seconds, nearly all of it yt-dlp, so the server holds each resolved session in memory for an hour. Concurrent asks for one video share a single resolve task. Proxy registrations are minted per hand-out, so a held session gets their full lifetime. Only sessions with a yt-dlp source are reused; the embed or gated extractor URLs are re-resolved on the next ask. Clients ask ahead: the player warms whatever is up next in the queue once the current video's session is in, and a watch page requests playback alongside its details instead of after them. A player whose session stopped working asks with `fresh=true`, which discards the held session.

Everything playback needs comes from one extraction by the Compose-managed yt-dlp service. The sidecar checks its adjacent bgptp provider before invoking yt-dlp with it, leaving the player client to yt-dlp, and also owns the fallback used to enumerate channel Shorts. When YouTube answers with its "confirm you're not a bot" check, the sidecar asks again through `visionos`, then `tv_samsung`, then `web_embedded` (`BOT_CHECK_FALLBACK_CLIENTS`), one client per run, within the same extraction limit: in December 2026 yt-dlp's own clients met that check on about half of a server's requests, and the next client almost always played. A bot check that survives every client goes back to Tawny as a retryable failure, so the player asks again a few times before showing it. Direct host execution remains a legacy fallback only when `TAWNY_YTDLP_SERVICE_URL` is absent.

The session leads with the video's SABR stream (YouTube's own protocol, [sabr.md](sabr.md)) whenever the extraction has one, then yt-dlp's HLS master playlist, and its DASH formats only when it has neither (`tv_samsung` answers with DASH files alone). DASH costs every file's byte ranges probed before the first frame (17 s for one 4K video, measured 2026-12-19); the other two need nothing more. HLS gives up choosing a dub (the proxy keeps the original audio) and exporting a download as one MP4; SABR gives up neither. The player moves to the next source when one fails to start. A viewer can put SABR last with "Stream the way YouTube does" in Settings (`prefer_sabr`).

A freshly extracted URL answers 403 for its first seconds and then plays: 3 to 12 s for every HLS URL tried on 2026-12-19, with either PO-token provider. The media proxy waits that out, retrying a refused request for about 16 s (`UPSTREAM_REFUSAL_WAITS_MS`) before passing the 403 on, and the player's `connectionTimeout` is longer than that. A download asks for HLS segments faster than a player does, and YouTube answers such a burst with 401 for 1 to 3 s (measured 2026-12-25); the proxy waits that out the same way, because Shaka takes a 401 for final and the download ended there. Before this, the player took the early 403 for a dead session and resolved a new one, whose URLs were just as fresh: a spinner that never ended. The same warm-up skewed that day's first measurements, which probed URLs the instant they were extracted and read the 403s as a gate on DASH and on `web_embedded`. The rustypipe player extraction that once ran beside yt-dlp, for byte ranges and its own manifests, failed on most videos by then and is gone. The privacy-enhanced YouTube embed is **not** an automatic fallback: when every direct source fails, the player surfaces the transport's own error with a retry action, and the embed is offered only as an explicit user choice.

The player is mounted in the shared application shell, expands above video details, and switches to a floating mini player on other routes without replacing the media element. Non-embed sources and every adaptive track are registered as short-lived same-origin proxy targets. The proxy forwards byte ranges and configured request headers, streams response bodies, bounds connect and per-chunk read time so a wedged upstream surfaces as an error instead of an indefinite stall, and rewrites HLS playlists plus DASH `BaseURL` elements so child requests stay same-origin. Expired proxy registrations are pruned as new sessions are created.

The client generates an in-memory DASH manifest for extracted representation sets and sends it to the packaged Shaka transport. Shaka handles Media Source capability negotiation, automatic bitrate selection, buffering, seeking, DASH/HLS manifests, and retry recovery. Progressive playback and native HLS are retained for platforms without Media Source support. On a fatal request, the transport records the current position, resolves fresh signed sources, and loads the renewed primary at that position before trying another protocol. The position is also retained across a final Dioxus media-element remount.

A `Sabr` source is a list of tracks like a DASH one, each at an address of Tawny's own. The server, or the phone's relay, speaks SABR to YouTube behind it and answers the player's byte ranges (`src/sabr.rs`, `crates/tawny-sabr`). Each hand-out of a held session starts a stream of its own.

## Sources and the sidecar

The pinned Shaka Player package supplies the cross-platform DASH/HLS Media Source transport. Dioxus packages its compiled browser runtime as a local app asset; playback never depends on a third-party CDN.

Playback is resolved server-side by the yt-dlp sidecar. The sidecar owns yt-dlp, its bgptp plugin, and the Node runtime used for YouTube JavaScript challenges; it requests video-bound GVS PO tokens from the adjacent provider. Raw media URLs are replaced with short-lived same-origin proxy URLs before reaching the client. The player turns the representation set into a local DASH manifest and uses its packaged adaptive engine for automatic quality selection, buffering, seeking, retry recovery, DASH, and HLS. A fatal media request snapshots the current timestamp and renews the active playback session first, then tries protocol fallbacks, without replaying from zero.

### PO-token provider setup

There is no separate host installation step. `docker compose up -d --build` starts the provider and the extractor service together, and the extractor health check verifies both the installed plugin and the provider's `/ping` endpoint. Development Tawny uses `TAWNY_YTDLP_SERVICE_URL=http://127.0.0.1:8090`; production Compose replaces that with the internal `http://extractor:8080` address. `TAWNY_YTDLP_BIN` and `TAWNY_PO_TOKEN_PROVIDER_URL` remain supported only as a legacy non-Compose fallback.

The privacy-enhanced YouTube embed is never substituted automatically. If every direct source fails, the player reports the transport's actual error and offers a retry; switching to the embed is an explicit user action.

The media element lives in the shared app shell: it is full-width on a video route and shrinks to a floating video in a corner while the user explores the rest of the app, without being unmounted. Playback speed, captions, chapter seeking, and picture-in-picture operate on that same element. Set `TAWNY_BOTGUARD_BIN` to a compatible `rustypipe-botguard` executable for PO-token-backed browser-client streams; the extractor caches session tokens while content-bound data stays ephemeral.

Tawny is not affiliated with or endorsed by YouTube. YouTube trademarks belong to their respective owners.

## Downloads

A video can be kept on the device and watched without a connection. The
watch page's Download button offers a quality (Best, 1080p, 720p, 480p,
360p, or audio only; each height means that or the closest below it), and
the Downloads page, reached from the Playlists header, lists what is kept,
what is under way and what failed. A playlist's Download all offers one
quality for every video on screen; Downloads offers Retry failed the same way,
and Remove all. A failed download is tapped to try it again, with its quality
picked afresh.

Downloads run two at a time from a queue in `src/downloads.rs`
(`AppState::download_queue`). Started all at once, a playlist shared a weak
connection between every video and most failed. Each is resolved only when its
turn comes, so the last of a long playlist does not wait on stream addresses
that expired. One that could not even be resolved is still listed as failed
(`TawnyDownloads.recordFailure`), to be retried like any other.

Nothing is built on the server. A download is the player's own adaptive
stream narrowed to one video track and one audio track, stored by Shaka's
offline storage (`shaka.offline.Storage`) in the page's IndexedDB. The
session comes from the same resolver the player uses (`resolve_streaming_session`,
so an Android phone that streams from the device downloads from it too), the
segments come through the same proxy, and `assets/tawny_downloads.js`
builds the manifest with the transport's `buildDashManifest`. The tracks are
picked the way the player would play them on that device: its preferred
codec family first, as Shaka narrows what it streams (so a phone keeps AVC,
which stops at 1080p, rather than a 4K VP9 file it would never stream),
then the highest quality at or under the one asked for, with the original
audio rather than a dub. A session that is HLS is stored from the HLS master
instead; a live stream cannot be downloaded.

Playing goes through Shaka too. `resolve_session` asks the page for a kept
copy before anything else and, when there is one, returns a session whose
only source is the `offline:` URI with Shaka's offline manifest type, so
the transport, controls and media session work unchanged and nothing asks
the server. A `fresh` resolve skips the kept copy, so a download that stops
playing falls back to streaming instead of failing the same way twice.

A download also keeps the video's SponsorBlock segments, in every category
rather than the ones turned on at the time, in the record's `appMetadata`
(`sponsor_segments` in `DownloadEntry`). The watch page shows them at once
for a kept video, filtered by the viewer's settings, so segments are skipped
offline; a server answer replaces them when there is one, since votes move
after a download. Downloads made before this have none.

The page owns the downloads because a native build's Rust handlers block
the WebView and only the page can reach Shaka's storage. `src/downloads.rs`
starts and removes them and mirrors `TawnyDownloads.list()` into
`AppState::downloads`; `DownloadsSync` refreshes it on every change and
says when one finishes or fails. Downloads are per device and per browser
origin, and are not synced. A record left incomplete by the app closing
mid-download shows as interrupted, to remove or download again. The browser
is asked for persistent storage when the first download starts, so it does
not clear them when space runs low.

### Exporting a download

A kept video can be exported as one ordinary file, for another app to open
(Keyscribe, which reads falling-note piano videos, takes it from its file
picker). Export video in the download sheet (the watch page's Downloaded
button) writes `<title>.mp4` (`.m4a` for audio only): on Android into
`Download/Tawny`, where every file picker sees it; elsewhere wherever the
browser saves downloads.

`assets/tawny_export.js` builds the file from Shaka's records in IndexedDB
(`shaka_offline_db`, stores `manifest-v5` and `segment-v5`) without decoding
anything. Each track is kept as an init segment (ftyp + moov) and fragments
(moof + mdat). The export writes one ftyp + moov declaring both tracks
(renumbered 1 and 2), then every fragment of both in time order, with only the
track id in `tfhd` and the sequence number in `mfhd` rewritten. That is
enough because YouTube's fragments address their samples from their own moof
(`default-base-is-moof`); a fragment with an absolute `base-data-offset` is
refused rather than written wrong. The result is a fragmented MP4 that ffmpeg,
browsers and mediabunny read, seeking included.

Only MP4 tracks are exported: the phone keeps AVC and AAC, which is what
Android downloads are. A desktop or browser download kept as VP9 and Opus is
WebM, and exporting one says so. A download stored from HLS is not exported
either.

A page cannot write a file on Android, and a video is too big to cross the
WebView bridge as a string. So `src/video_export.rs` opens the file in
Downloads through the Kotlin module (`VideoExportPlugin`, MediaStore with
`IS_PENDING` on Android 10 and later; the app's own Downloads folder on 8 and
9, which need no storage permission), registers its descriptor with the local
relay as an upload, and the page `PUT`s the file there in 8 MB chunks, each
with its offset; a chunk out of place is refused. Finishing closes the file
and publishes it; a failed export deletes it.

What is not offline: the watch page shows a video's details from the
client cache, so a video opened before going offline shows them and one
never opened does not. Comments, SponsorBlock segments and watch progress
need the server. The web build itself loads from the server, so a browser
with no connection to it cannot open Tawny at all; the Android, iOS and
desktop apps can.

## Live streams

A live stream has only yt-dlp's HLS master playlist, which the proxy rewrites
so every child URL comes back through it. Its variant playlists list an hour
of five-second segments (720 lines) and are fetched again every five seconds,
so the proxy gives each upstream URL one token for as long as it is in use
(`ProxyTargets` in `src/server/mod.rs`): a refresh maps back to the tokens it
already has, and a registration lives on past each use. Minting a token per
line per refresh grew the table by ~17,000 entries a minute, slowed every
refresh by ~20 ms over the last, and a fixed 90-minute lifetime cut the
playlists off mid-stream.

The session is held on the server like a verified one, and the player
resolves once per video, not whenever the playing video's fields change (its
position is written every five seconds). Re-resolving a live stream on each
of those writes sent a request to YouTube every five seconds until it flagged
the server as a bot.

YouTube's live master playlist offers two audio tracks in one language,
HE-AAC and AAC-LC, and pairs HE-AAC only with 144p and 240p. Shaka's ABR moves
only between variants that share the audio track, so the transport prefers
AAC-LC before loading the manifest. Selecting audio after loading was too
late: Shaka only offered audio compatible with the video already playing,
which could exclude the HD ladder. HLS uses timestamp-based segment placement
instead of sequence mode so clearing video for a quality change does not
shift it against buffered audio. Manual quality changes retain the current
audio stream when the requested quality supports it.
The controls measure a live stream against its seekable
window: "LIVE" at the edge, how far behind it otherwise, and a scrub bar
across the hour that can be rewound.

## Watch progress

While a video plays, its position is saved to the server about every five
seconds, and again when playback stops or the page is hidden or left, so
another device can pick up close to where this one stopped. When a video
starts, the player also reads its saved position from the server
(`get_video_progress`) and moves there if it differs by more than five seconds
from where it opened and the viewer has not moved it yet: the list it was
opened from may have been fetched on this device before the viewer stopped on
another.

Every position is kept on the device too (`src/local_progress.rs`, in local
storage), before it is sent. A send that fails, as every one does while a
downloaded video plays with no connection, says nothing: the position stays
marked as owed and goes out with the next tick that reaches the server. A
video starts from the device's own position when it has one, and the server's
copy is not adopted while the device still owes it a newer one.

## The mini player

Minimized, the player is the video alone, floating in a corner (bottom right
at first). A tap opens it: the picture is one button under the play
controls, so the tap is a click straight away, with no wait to tell it from a
double tap and no first tap spent raising controls. A tap that lands while the
minimize transition is still running is remembered and opens the player as it
ends. A drag moves the player and, on release, it settles in the corner it was
heading for, projected along the finger's velocity; the corner is kept per
device. The controls script owns the drag, at the document, and writes the
corner to `html[data-mini-corner]` so a re-render cannot move the player.

## Taps on the video

With a mouse, a click on the video plays or pauses. On a touch screen, or any
pointer that cannot hover, a tap shows the controls and the next tap hides
them; only the play button plays or pauses. Double taps on the left or right
third seek, on every device.

## Stalls

Auto quality steps down a rung when playback stalls: the element waiting for
data, a playing clock that has not moved for a second (Android's WebView
reported `readyState` 4 through a three-minute freeze on a trickled segment),
or a seek still waiting once its grace is over. A stall that two steps down
have not cleared reloads the source in place instead, once per stall, through
the transport's recovery: a phone resuming a video paused for an hour froze
with data buffered, and stepping further only cancelled each switch's
requests. Dropped frames step down only while someone can see the picture:
the Android host marks the page `html[data-g3-app-background]` from the
Activity's pause to its resume (a OnePlus left the page visible and focused on
its home screen and with the screen off), and a page dropping nine frames in
ten is taken for one nobody is watching.

It climbs back a rung after 25 seconds without trouble, keeping ten seconds of
what is buffered while the better picture loads, and never past where it
started. A climb that stalls again within a minute doubles the wait before the
next, up to five minutes. Before this, one slow segment left the rest of the
video a rung lower, though 1080p picked by hand played at once.

A quality picked by hand is kept for that video, through renewed sessions and
retries, and is never stepped down. A stall there reloads the source in place
after eight seconds.

A renewed session is loaded in a second Shaka player while the first plays out
its buffer, starting up to eight seconds ahead, and takes over when the
playhead gets there (`prepareReplacement`). With nothing buffered, paused, or
on a hidden page, it is loaded in place of the old one as before.

A buffer that was full (25 seconds) and has run down to 15 by itself is not
being refilled, so the session is renewed then, in the background, rather than
once it has frozen. YouTube goes slow on one set of links: a slow segment stays
slow however often it is asked for, and fresh links for the same video play.

A session that fails renews once; the other tracks' errors that follow are the
renewal's business, not the player's. Let through, they remounted the element
on the dead session at the last saved position, a loop a few seconds long. A
retry resumes where the element was, not at the five-second saved position.

## Sleep and screen-off timers

A playing picture keeps the screen awake, so a viewer who fell asleep found it
still on in the morning. Two timers pause the video, and the device then turns
its screen off after its own delay. Both live in `assets/tawny_sleep_timer.js`;
`components::SleepTimers` keeps the app's state in step with it.

- **Sleep timer**: started for one sitting, from the watch page or the player's
  settings, for 5 to 60 minutes. It runs on the clock, so it also ends audio
  playing with the screen off. Touching the screen does not extend it.
- **Screen-off timer**: a setting, one hour by default. It counts only while a
  picture plays in front of the viewer and starts over at any touch, key or
  mouse movement. Autoplay does not start it over. Listening with the screen
  off, audio only, and a window behind another one do not count.

For the last 30 seconds the player offers "Keep watching", and for the last ten
the sound fades. The pause sets `__g3PlaybackIntent` to false first, as an
explicit Pause does, so none of the recovery below resumes it. When time runs
out between two videos, the next one is paused as it starts.

## Podcasts as audio

With "Play podcasts as audio" on (it is off by default), a podcast opens as audio
only. It is decided when the video opens, because switching later would load it
twice, so every video already carries the answer (`Video::podcast`):

- **Its channel lists podcasts.** A channel can mark playlists as podcasts, and
  YouTube shows them on its Podcasts tab. `src/server/podcasts.rs` reads those
  lists for followed channels: within a poll (15 minutes) of a new upload, else
  daily, and weekly where there were none. A channel that is not followed is
  looked up when one of its long videos is opened, in time for the next one.
  Only what is listed counts, so the channel's other videos keep their picture.
- **It lists none.** `Video::looks_like_podcast` guesses from the title and the
  length, and rather misses a podcast than takes the picture from a video. The
  channel's name alone never decides.

Bringing the picture back is remembered for the show, or for the one video where
the guess was wrong (`AppSettings::podcast_answers`). Being taken for a podcast
is this device's and this sitting's: it is kept apart from the video's own
`audio_only`, which is the viewer's choice and is saved for every device.

## Pauses that are not the viewer's

The controls keep a playback intent. When the element pauses while the
intent is still "playing" and the page is hidden or in picture-in-picture,
that is taken as the browser or Shaka suspending playback, and it is resumed.
So every pause the viewer asks for has to record the intent first: the play
button does, the Android and iOS apps' own media sessions set it on the
element, and in a browser the player takes over the Media Session's play,
pause, stop and seek actions. Without that, a headset or lock-screen pause on
a phone browser was resumed at once.

On Android, a headset's single Play/Pause button asks the media element
whether it is paused rather than trusting the session's last reported state,
and every command's result is written back to the session. A pause that the
page never reported (the browser had already paused the element) otherwise
left the session saying "playing", and every press asked for Pause again. A
paused player also keeps its foreground service for twenty minutes (Media3's
default is ten) before letting it go: dropped at once, the app was cached and frozen in
the background, a headset press could not reach it, and a resume was refused a
new foreground start, so audio stopped with the screen off once the buffer
ran out. The session and its notification stay until the player closes.

The transport renews an expired playback session once, and a renewal that
then plays for 30 seconds earns another. A single renewal per video ran out on
long background listening, where proxy registrations expire after 90 minutes
and a network drop also spends one.

A video that was waiting for data when the page went away is paused by Chrome
once the data comes, and every `play()` after that is refused. The controls
then ask the transport to carry on as audio (`continueHidden`), which loads
the picture back when the page is visible again.

Every source reload checks whether the page is hidden, including recovery
after a failed segment or session renewal. Adaptive playback reloads with
audio alone while hidden, then restores the latest session's picture at the
current position when the page becomes visible. Applying this only to the
initial attachment let a network failure restart a hidden video track, which
Chrome could suspend again. Renewal requests retry transient connection and
server failures up to three times with backoff, retaining the old runtime
until a replacement is ready. A renewal from a video that has since been
closed or replaced cannot load or report a failure into the new player.

Native builds renew over the player's eval channel through `resolve_session`,
which uses the app's authenticated HTTP client and, on Android, its on-device
resolver when enabled. Calling the guarded renewal URL with WebView `fetch`
returned 401 because the session lives in Rust's cookie jar. That spent a full
player retry for each interruption, rather than renewing the current stream.
The channel closes when its media element is replaced or detached.

Android's playback service holds a partial CPU wake lock and a Wi-Fi lock
while playback is intended, including loading and buffering. The foreground
service keeps the process eligible to run, but does not itself keep the CPU
awake: if audio runs out during a network interruption, its own audio wake
lock can disappear before the next segment arrives. Explicit Pause releases
the playback locks immediately, independently of the twenty-minute service
grace period. Closing the player, exhausting automatic recovery, or destroying
the service releases them too. The screen remains free to turn off.

Left alone, Android would pause the video every time: the app's window is
hidden, the WebView tells Chromium its page is hidden, and Chromium pauses a
video in a hidden page at once. The media plugin prevents that by keeping the
WebView running and visible, but only while it believes a video is playing, so
every wrong "stopped" is a pause waiting for the next screen lock:

- Opening a video claims playback at once (`NativeMediaCoordinator`), which
  starts the foreground service and the media session while the app is still in
  front, before there is anything to play.
- A video that has not started yet counts as playing (`wantsPlayback`). The
  player used to report "stopped" three times during every load, and again when
  a reload replaced the player, because nothing was playing yet.
- The plugin sends one call at a time. As separate requests a "stopped" could
  land after the "playing" that followed it (4 loads in 60 on an emulator), and
  the video played on with nothing protecting it.

In the Android app the WebView keeps running while media plays, so with the
screen off or another app in front the page still reports itself visible.
Only the window losing focus says nobody is looking, and the player reads
that as the background too (`playerBackgrounded`). A pause the viewer did not
ask for is resumed there, as on a hidden page, and a background watchdog
resumes one that slipped past the pause listener and nudges a clock that has
stopped with data still buffered (a seek to the same position restarts the
decoders). Before this, such a stop waited for the screen to come back on,
when the native resume event played it again at once. Each kick is recorded in
`TawnyTransport.events` as `background-recovery`; the watchdog gives up after
five kicks that bring no progress.
