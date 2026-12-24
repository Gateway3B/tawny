//! Resolving playback on the phone, so video comes straight from YouTube
//! instead of through the home server.
//!
//! The server resolves with its yt-dlp sidecar, and the stream URLs it gets
//! belong to its own address, so every byte has to come back through it: far
//! from home, that round trip is the slow part. Here yt-dlp runs in the app
//! (`android/localstreams`: an embedded Python, with YouTube's challenges solved
//! in Android's V8 sandbox), the URLs belong to the phone, and the local relay
//! (`local_relay`) hands them to the player. See docs/on-device-playback.md.
//!
//! Any failure falls back to the server (`playback_resolver`), so this can only
//! add the seconds a failed attempt took, never lose playback.

use std::{
    collections::HashMap,
    net::{IpAddr, UdpSocket},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use futures_util::future::{BoxFuture, FutureExt, Shared};
use serde::Deserialize;

use crate::{
    android_plugin::Plugin,
    local_relay,
    models::{PlaybackSession, PlaybackSource},
};

const PLUGIN_CLASS: &str = "net.gateway3.tawny.localstreams.LocalStreamsPlugin";

/// A first resolve also starts Python and the JavaScript sandbox. Past this
/// the server is asked instead.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(45);

/// How long a resolved session is reused, as the server holds its own. The
/// URLs last about six hours.
const SESSION_LIFETIME: Duration = Duration::from_secs(60 * 60);

static SESSIONS: OnceLock<Mutex<HashMap<String, (Instant, PlaybackSession)>>> = OnceLock::new();

type Resolving = Shared<BoxFuture<'static, Result<PlaybackSession, String>>>;

/// Resolves under way, by video. Opening a video asks twice at once, the
/// watch page warming the session and the player wanting it, and each ran
/// yt-dlp: two extractions per video against YouTube's bot checks, where the
/// server has always shared one.
static RESOLVING: OnceLock<Mutex<HashMap<String, Resolving>>> = OnceLock::new();

/// The address YouTube issued this phone's last stream URLs to.
static EGRESS: Mutex<Option<Egress>> = Mutex::new(None);

struct Egress {
    seen: Instant,
    /// The phone's own address on the network it was seen from.
    network: IpAddr,
    address: String,
}

/// How long the phone's address is trusted while its network stays the same.
/// Only a resolve on the phone learns it, and while it matches the server's
/// there are none: at ten minutes, one video in every ten minutes at home was
/// resolved here again just to find out.
const EGRESS_LIFETIME: Duration = Duration::from_secs(12 * 60 * 60);

/// The address this phone has on the network its traffic leaves by. Leaving
/// home, or turning a VPN on, changes it. Connecting a UDP socket only picks
/// the route: nothing is sent.
fn network() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// Where this phone's streams come from, as YouTube sees it, while known.
pub fn egress() -> Option<String> {
    let network = network()?;
    EGRESS
        .lock()
        .ok()?
        .as_ref()
        .filter(|egress| egress.network == network && egress.seen.elapsed() < EGRESS_LIFETIME)
        .map(|egress| egress.address.clone())
}

/// A session for `video_id` resolved on this phone. `fresh` skips the one held
/// from earlier, for a player whose session stopped working.
pub async fn resolve(video_id: &str, fresh: bool) -> Result<PlaybackSession, String> {
    let sessions = SESSIONS.get_or_init(Default::default);
    if !fresh
        && let Some((resolved, session)) = sessions
            .lock()
            .ok()
            .and_then(|held| held.get(video_id).cloned())
        && resolved.elapsed() < SESSION_LIFETIME
    {
        return Ok(session);
    }

    // Joined even when `fresh`: a resolve still under way cannot be the
    // session that stopped working, and its URLs are as new as another's.
    let resolving = RESOLVING.get_or_init(Default::default);
    let (shared, started) = {
        let mut under_way = resolving
            .lock()
            .map_err(|_| "The device resolver is unavailable".to_string())?;
        match under_way.get(video_id) {
            Some(shared) => (shared.clone(), false),
            None => {
                let id = video_id.to_string();
                let shared = async move { resolve_now(&id).await }.boxed().shared();
                under_way.insert(video_id.to_string(), shared.clone());
                (shared, true)
            }
        }
    };
    let result = shared.await;
    if started && let Ok(mut under_way) = resolving.lock() {
        under_way.remove(video_id);
    }
    result
}

/// Runs yt-dlp for `video_id` and holds what it found.
async fn resolve_now(video_id: &str) -> Result<PlaybackSession, String> {
    let sessions = SESSIONS.get_or_init(Default::default);
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let id = video_id.to_string();
    // yt-dlp blocks for seconds; it gets a thread of its own, never the UI's.
    std::thread::Builder::new()
        .name("tawny-local-resolve".into())
        .spawn(move || {
            let _ = sender.send(call_plugin(&id));
        })
        .map_err(|error| format!("Could not start resolving: {error}"))?;
    let answer = tokio::time::timeout(RESOLVE_TIMEOUT, receiver)
        .await
        .map_err(|_| "Resolving on this device took too long".to_string())?
        .map_err(|_| "Resolving on this device stopped".to_string())??;

    let Resolved { source, sabr } = match serde_json::from_str::<Answer>(&answer)
        .map_err(|error| format!("The device resolver answered something unreadable: {error}"))?
    {
        Answer::Source(resolved) => resolved,
        Answer::Error(error) => return Err(error),
    };
    if let Some(address) = source
        .tracks
        .iter()
        .find_map(|track| crate::models::stream_egress(&track.url))
        && let Some(network) = network()
        && let Ok(mut egress) = EGRESS.lock()
    {
        *egress = Some(Egress {
            seen: Instant::now(),
            network,
            address,
        });
    }
    let session = through_relay(video_id, source, serde_json::from_value(sabr).ok())?;
    if let Ok(mut held) = sessions.lock() {
        held.retain(|_, (resolved, _)| resolved.elapsed() < SESSION_LIFETIME);
        held.insert(video_id.to_string(), (Instant::now(), session.clone()));
    }
    Ok(session)
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Answer {
    Source(Resolved),
    Error(String),
}

#[derive(Deserialize)]
struct Resolved {
    #[serde(flatten)]
    source: PlaybackSource,
    /// The video's SABR stream. Kept as it came: details that cannot be read
    /// cost SABR, not the video.
    #[serde(default)]
    sabr: serde_json::Value,
}

/// Point every track at the local relay, which fetches it with the headers it
/// was resolved with. The player then sees an ordinary header-less source.
/// The relay's SABR stream comes first when the video has one, and the plain
/// tracks are what is left if it fails.
fn through_relay(
    video_id: &str,
    mut source: PlaybackSource,
    sabr: Option<tawny_sabr::Source>,
) -> Result<PlaybackSession, String> {
    let relay = local_relay::relay()?;
    let sabr = sabr
        .and_then(|sabr| crate::sabr::playable(vec![sabr]))
        .and_then(|sabr| relay.register_sabr(&sabr).ok());
    for track in &mut source.tracks {
        let headers = std::mem::take(&mut track.request_headers);
        track.url = relay.register(std::mem::take(&mut track.url), headers);
    }
    if let Some(first) = source.tracks.first() {
        source.url = first.url.clone();
    }
    source.request_headers.clear();
    let (primary, alternatives) = match sabr {
        Some(sabr) => (sabr, vec![source]),
        None => (source, Vec::new()),
    };
    Ok(PlaybackSession {
        primary,
        alternatives,
        fallback_url: format!(
            "https://www.youtube-nocookie.com/embed/{video_id}?enablejsapi=1&autoplay=1&playsinline=1"
        ),
    })
}

static PLUGIN: OnceLock<Result<Plugin, String>> = OnceLock::new();

fn call_plugin(video_id: &str) -> Result<String, String> {
    PLUGIN
        .get_or_init(|| Plugin::construct(PLUGIN_CLASS, "device resolver"))
        .as_ref()
        .map_err(Clone::clone)?
        .call("resolveFromRust", &[video_id])
}
