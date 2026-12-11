//! Where the player gets a video's playback session: the phone itself when it
//! can (Android, with the setting on), otherwise the server.

use crate::{
    api::resolve_playback,
    models::{PlaybackFailure, PlaybackSession},
};

/// A playback session for `video_id`: the copy kept on this device when
/// there is one (see `downloads`), otherwise streamed.
///
/// `fresh` skips the kept copy as well: it is asked for when a session
/// stopped working, and a download that will not play should fall back to
/// streaming rather than fail the same way again.
pub async fn resolve_session(
    video_id: String,
    prefer_sabr: bool,
    fresh: bool,
    from_device: bool,
) -> Result<PlaybackSession, PlaybackFailure> {
    if !fresh && let Some(session) = crate::downloads::offline_session(&video_id).await {
        return Ok(session);
    }
    resolve_streaming_session(video_id, prefer_sabr, fresh, from_device).await
}

/// A session streamed from YouTube. With `from_device`, an Android phone
/// resolves it itself first (`local_streams`), so video comes straight from
/// YouTube; any failure there asks the server as before.
pub async fn resolve_streaming_session(
    video_id: String,
    prefer_sabr: bool,
    fresh: bool,
    from_device: bool,
) -> Result<PlaybackSession, PlaybackFailure> {
    #[cfg(target_os = "android")]
    if from_device {
        match crate::local_streams::resolve(&video_id, fresh).await {
            Ok(session) => return Ok(session),
            Err(error) => dioxus::logger::tracing::warn!(
                "Resolving {video_id} on this device failed, asking the server: {error}"
            ),
        }
    }

    // A hosted page asks its host, which resolves on the phone the same way.
    #[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
    if from_device {
        let request = serde_json::json!({ "video_id": video_id, "fresh": fresh });
        match crate::hosted_page::call::<PlaybackSession>("/__tawny/resolve", &request).await {
            Ok(session) => return Ok(session),
            Err(error) => dioxus::logger::tracing::warn!(
                "Resolving {video_id} on this device failed, asking the server: {error}"
            ),
        }
    }

    #[cfg(not(any(
        target_os = "android",
        all(feature = "hosted-page", target_arch = "wasm32")
    )))]
    let _ = from_device;
    resolve_playback(video_id, prefer_sabr, fresh).await
}

/// Whether this build can resolve playback on the device at all, which is
/// what decides whether Settings offers it. A constant per build, so server
/// and client render alike; a hosted page, which no server renders, asks
/// whether its host is Android's.
pub fn device_resolve_available() -> bool {
    #[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
    return crate::hosted_page::host_is_android();
    #[cfg(not(all(feature = "hosted-page", target_arch = "wasm32")))]
    cfg!(target_os = "android")
}
