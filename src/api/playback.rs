use super::*;

#[get(
    "/api/v1/playback/{video_id}?prefer_sabr&fresh",
    state: dioxus::fullstack::extract::State<crate::server::AppServerState>
)]
pub async fn resolve_playback(
    video_id: String,
    prefer_sabr: bool,
    fresh: bool,
) -> Result<PlaybackSession, PlaybackFailure> {
    // A typed error, so the player learns whose problem it is and what fixes
    // it rather than a flattened message.
    state.playback_session(&video_id, prefer_sabr, fresh).await
}

/// The address YouTube issues this server's stream URLs to, once it has
/// resolved one. A phone that would get the same one asks the server instead
/// of resolving itself: from one address YouTube sees one client either way,
/// and the phone's DASH is what a flagged address gets refused part way.
#[get("/api/v1/playback-egress")]
pub async fn playback_egress() -> Result<Option<String>> {
    Ok(crate::server::resolve::playback_egress())
}

/// What the typed server function error needs. Failures the resolver never
/// saw - the request not arriving, or not decoding - are classified here.
impl From<ServerFnError> for PlaybackFailure {
    fn from(error: ServerFnError) -> Self {
        match &error {
            // An app's own host, and a proxy in front of a server, answer 502
            // to 504 for a server they cannot reach. A 502 of Tawny's own
            // carries its typed failure in `details`.
            ServerFnError::Request(_)
            | ServerFnError::StreamError(_)
            | ServerFnError::ServerError {
                code: 502..=504,
                details: None,
                ..
            } => PlaybackFailure::new(
                PlaybackFailureOrigin::Setup,
                "The Tawny server could not be reached.",
            )
            .remedy("Check your connection and that the server is running, then try again.")
            .retryable(),
            ServerFnError::ServerError { .. } => PlaybackFailure::new(
                PlaybackFailureOrigin::Unknown,
                "The server could not start playback.",
            )
            .remedy("Check the server log for the cause."),
            _ => PlaybackFailure::new(
                PlaybackFailureOrigin::Bug,
                "The app and the server disagreed about the playback request.",
            )
            .remedy(
                "Reload the app, since it may be older than the server. If it persists, report \
                 it with the detail below.",
            ),
        }
        .detail(error.to_string())
    }
}

impl dioxus::fullstack::AsStatusCode for PlaybackFailure {
    fn as_status_code(&self) -> dioxus::fullstack::StatusCode {
        use dioxus::fullstack::StatusCode;
        match self.origin {
            // The upstream refused or a dependency is down: a gateway failure.
            PlaybackFailureOrigin::Youtube | PlaybackFailureOrigin::Setup => {
                StatusCode::BAD_GATEWAY
            }
            PlaybackFailureOrigin::Bug | PlaybackFailureOrigin::Unknown => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }
    }
}

/// SponsorBlock segments for one video.
///
/// The categories come from the client because they are the viewer's settings,
/// and asking for the ones they ignore would fetch data only to discard it.
/// Authenticated like the rest of the library surface: this instance is not an
/// open SponsorBlock proxy.
#[get(
    "/api/v1/videos/{video_id}/sponsor?categories",
    state: dioxus::fullstack::extract::State<crate::server::AppServerState>,
    _owner: crate::auth::Owner
)]
pub async fn get_sponsor_segments(
    video_id: String,
    categories: String,
) -> Result<Vec<SponsorSegment>> {
    let categories = categories
        .split(',')
        .filter(|name| !name.is_empty())
        .filter_map(crate::models::SponsorCategory::from_api_name)
        .collect::<Vec<_>>();
    Ok(state
        .sponsor_segments(&video_id, &categories)
        .await
        .map_err(server_error)?)
}

#[cfg(test)]
mod failure_tests {
    use super::*;

    fn answered(code: u16) -> PlaybackFailure {
        PlaybackFailure::from(ServerFnError::ServerError {
            message: "The server could not be reached.".into(),
            code,
            details: None,
        })
    }

    #[test]
    fn a_gateway_that_finds_no_server_is_a_missing_server() {
        for code in [502, 503, 504] {
            let failure = answered(code);
            assert_eq!(failure.origin, PlaybackFailureOrigin::Setup);
            assert!(failure.retryable);
        }
        assert_eq!(answered(500).origin, PlaybackFailureOrigin::Unknown);
    }
}

// ---------------------------------------------------------------------------
// The viewer
//
// One account's own state, and the videos each screen shows. Reads are
// screen-sized; nothing here returns the catalog. Writes are "set to": a
// device showing stale state sends what it saw, and a toggle would undo
// another device's change.
//
// Complex arguments go over POST, since a GET query string cannot carry a
// struct; these reads are per-viewer and never cached anywhere but the
// device, so nothing is lost.
// ---------------------------------------------------------------------------
