use super::*;

/// The address YouTube issued the server's last stream URLs to. A phone on the
/// same connection gets the same one, and gains nothing by resolving itself
/// (`playback_egress`).
static EGRESS: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// See [`EGRESS`].
pub fn playback_egress() -> Option<String> {
    EGRESS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn record_egress(resolved: &ResolvedPlayback) {
    let sabr = resolved.sabr.iter().map(|source| &source.url);
    let sources = resolved.sources.iter().flat_map(|source| {
        std::iter::once(&source.url).chain(source.tracks.iter().map(|track| &track.url))
    });
    let egress = sabr
        .chain(sources)
        .find_map(|url| crate::models::stream_egress(url));
    if egress.is_some() {
        *EGRESS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = egress;
    }
}

impl AppServerState {
    /// A playback session for `video_id`, resolved once and handed out again.
    ///
    /// Resolving costs several seconds, almost all of it yt-dlp, and it is paid
    /// before the first frame. Clients ask ahead - for the video queued next,
    /// and on opening a watch page before its details arrive - so by the time
    /// the player asks, the answer is usually here or already on its way. Asks
    /// for a video whose resolve is still running wait on that one rather than
    /// starting another, which also keeps the sidecar's two extraction slots
    /// free. The resolve runs as its own task, so an ask that gives up (a
    /// client moving on) does not abandon it for the next one.
    ///
    /// `fresh` is for a player whose session stopped working: it discards what
    /// is held and resolves again.
    pub async fn playback_session(
        &self,
        video_id: &str,
        prefer_sabr: bool,
        fresh: bool,
    ) -> std::result::Result<PlaybackSession, PlaybackFailure> {
        let resolve = self.shared_playback_resolve(video_id, fresh);
        let resolved = resolve.clone().await;
        if !resolved.as_ref().is_ok_and(|resolved| resolved.reusable) {
            self.forget_playback_resolve(video_id, &resolve);
        }
        let resolved = resolved?;
        record_egress(&resolved);
        self.hand_out(resolved, prefer_sabr).await
    }

    /// The session for one player: its SABR stream first, unless it asked not
    /// to, and the rest to fall back to.
    async fn hand_out(
        &self,
        resolved: ResolvedPlayback,
        prefer_sabr: bool,
    ) -> std::result::Result<PlaybackSession, PlaybackFailure> {
        let mut sources = Vec::with_capacity(resolved.sources.len() + 1);
        for source in resolved.sources {
            sources.push(self.proxy_source(source).await);
        }
        if let Some(sabr) = resolved.sabr
            && let Ok(source) = self.sabr_streams.register(
                self.media_http.clone(),
                &sabr,
                self.proxy_token(&sabr.url),
                |token| format!("{}/api/v1/playback/proxy/{token}", self.public_url),
            )
        {
            let place = if prefer_sabr { 0 } else { sources.len() };
            sources.insert(place, source);
        }
        if sources.is_empty() {
            return Err(no_stream_failure(None, 0));
        }
        Ok(PlaybackSession {
            primary: sources.remove(0),
            alternatives: sources,
            fallback_url: resolved.fallback_url,
        })
    }

    pub(crate) fn shared_playback_resolve(
        &self,
        video_id: &str,
        fresh: bool,
    ) -> SharedPlaybackResolve {
        let mut sessions = self
            .playback_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = std::time::Instant::now();
        sessions.retain(|_, cached| now.duration_since(cached.started_at) < PLAYBACK_SESSION_TTL);
        if fresh {
            sessions.remove(video_id);
        }
        if let Some(cached) = sessions.get(video_id) {
            return cached.resolve.clone();
        }
        if sessions.len() >= PLAYBACK_SESSION_LIMIT
            && let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, cached)| cached.started_at)
                .map(|(id, _)| id.clone())
        {
            sessions.remove(&oldest);
        }
        let state = self.clone();
        let id = video_id.to_string();
        let task = tokio::spawn(async move { state.resolve_playback(&id).await });
        let resolve = async move {
            task.await.unwrap_or_else(|error| {
                Err(PlaybackFailure::new(
                    PlaybackFailureOrigin::Bug,
                    "The playback resolver crashed.",
                )
                .remedy("Try again. If it keeps happening, report it with the detail below.")
                .detail(error.to_string()))
            })
        }
        .boxed()
        .shared();
        sessions.insert(
            video_id.to_string(),
            CachedPlayback {
                started_at: now,
                resolve: resolve.clone(),
            },
        );
        resolve
    }

    /// Drop a resolve that is not worth handing out again - unless it has
    /// already been replaced, in which case the replacement stays.
    pub(crate) fn forget_playback_resolve(&self, video_id: &str, resolve: &SharedPlaybackResolve) {
        let mut sessions = self
            .playback_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if sessions
            .get(video_id)
            .is_some_and(|cached| cached.resolve.ptr_eq(resolve))
        {
            sessions.remove(video_id);
        }
    }

    /// Resolve playback from scratch. The session is not yet proxied.
    ///
    /// One yt-dlp extraction, and what it has of SABR (YouTube's own
    /// protocol, docs/sabr.md) and HLS. DASH only when it has neither. Measured
    /// 2026-12-19 from a home address YouTube had flagged: a client that got
    /// past the bot check served its HLS whole, while its DASH files answered
    /// 403 from the start or part way through. HLS also needs nothing more
    /// before the first frame, where DASH needs every file's byte ranges
    /// probed (17 s for one 4K video) and its tail checked. What HLS gives up
    /// is choosing a dub (the proxy keeps the original audio) and a download
    /// exportable as one MP4. SABR gives up neither, starts with no such wait,
    /// and is what YouTube's own players use.
    pub(crate) async fn resolve_playback(
        &self,
        video_id: &str,
    ) -> std::result::Result<ResolvedPlayback, PlaybackFailure> {
        let fallback_url = embed_url(video_id);
        let started = std::time::Instant::now();
        let unavailable = |failure: Option<PlaybackFailure>, formats: usize| {
            crate::telemetry::diagnostic(crate::telemetry::Diagnostic::PlaybackUnavailable);
            no_stream_failure(failure, formats)
        };

        let Extracted { mut formats, sabr } = self
            .ytdlp_formats(video_id)
            .await
            .map_err(|failure| unavailable(Some(failure), 0))?;
        let extracted_at = started.elapsed();

        // Handed out as it is, without fetching a segment to check it first. A
        // fresh URL answers 403 for its first seconds and then plays (3 to
        // 12 s, measured 2026-12-19), so a check this early condemned sound
        // sources and extracted again, which only restarted that wait. The
        // proxy waits it out instead (`UPSTREAM_REFUSAL_WAITS_MS`).
        let hls = ytdlp_hls_source(&formats);
        if hls.is_some() || sabr.is_some() {
            crate::telemetry::diagnostic(if sabr.is_some() {
                crate::telemetry::Diagnostic::PlaybackSabr
            } else {
                crate::telemetry::Diagnostic::PlaybackHls
            });
            let total = started.elapsed();
            crate::telemetry::playback_resolved(1, extracted_at, extracted_at, total, total);
            // Held like a verified session: a live stream has nothing else,
            // and resolving one again on every ask sent each retry, tab and
            // device straight to YouTube, which soon flags the server.
            return Ok(ResolvedPlayback {
                sources: hls.into_iter().collect(),
                sabr: sabr.map(Arc::new),
                fallback_url,
                reusable: true,
            });
        }

        // Neither (`tv_samsung` answers with DASH files only): the adaptive
        // track set, its byte ranges probed from the files themselves.
        let Some(mut source) = ytdlp_playback_source(&self.http, video_id, &formats).await else {
            return Err(unavailable(None, formats.len()));
        };
        let ranged_at = started.elapsed();
        // Now and then yt-dlp hands out URLs that serve the first minute or so
        // and then answer 403 to every later range: the video starts, plays its
        // buffered head, and dies. Which extraction gets gated is luck, so one
        // more extraction usually cures it.
        let mut sound = self.adaptive_tail_is_available(&source).await;
        if !sound {
            crate::telemetry::diagnostic(crate::telemetry::Diagnostic::PlaybackTailRetry);
            formats = self
                .ytdlp_formats(video_id)
                .await
                .unwrap_or_default()
                .formats;
            if let Some(retried) = ytdlp_playback_source(&self.http, video_id, &formats).await
                && self.adaptive_tail_is_available(&retried).await
            {
                source = retried;
                sound = true;
            }
        }
        crate::telemetry::diagnostic(crate::telemetry::Diagnostic::PlaybackTracksResolved);
        let total = started.elapsed();
        crate::telemetry::playback_resolved(1, extracted_at, ranged_at, total, total);
        // A session known to be gated is still handed to this player - its head
        // plays, and the transport refreshes when it fails - but it is not kept
        // for the next ask, which would inherit the same dead URLs.
        Ok(ResolvedPlayback {
            sources: vec![source],
            sabr: None,
            fallback_url,
            reusable: sound,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dump(sabr: serde_json::Value) -> YtdlpDump {
        serde_json::from_value(serde_json::json!({
            "duration": 213.0,
            "formats": [{
                "format_id": "232",
                "protocol": "m3u8_native",
                "url": "https://manifest.googlevideo.com/api/manifest/hls_playlist/index.m3u8",
                "manifest_url": "https://manifest.googlevideo.com/api/manifest/hls_variant/index.m3u8",
            }],
            "tawny_sabr": sabr,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn sabr_leads_the_session_unless_the_viewer_turned_it_off() {
        let state = AppServerState::initialize().await.unwrap();
        let sabr = crate::sabr::tests::source("visionos", false);
        let Extracted { formats, sabr } =
            extracted_from_ytdlp_dump(dump(serde_json::json!([sabr])));
        let resolved = ResolvedPlayback {
            sources: ytdlp_hls_source(&formats).into_iter().collect(),
            sabr: sabr.map(Arc::new),
            fallback_url: "https://www.youtube-nocookie.com/embed/x".into(),
            reusable: true,
        };
        for (preferred, order) in [
            (true, [PlaybackProtocol::Sabr, PlaybackProtocol::Hls]),
            (false, [PlaybackProtocol::Hls, PlaybackProtocol::Sabr]),
        ] {
            let session = state.hand_out(resolved.clone(), preferred).await.unwrap();
            assert_eq!(session.primary.protocol, order[0]);
            assert_eq!(session.alternatives.len(), 1);
            assert_eq!(session.alternatives[0].protocol, order[1]);
            // Neither YouTube's address nor its token leaves the server.
            let sent = serde_json::to_string(&session).unwrap();
            assert!(!sent.contains("googlevideo"), "{sent}");
        }
    }

    #[test]
    fn sabr_details_that_cannot_be_read_do_not_cost_the_video() {
        for sabr in [
            serde_json::json!([]),
            serde_json::json!([{ "url": 5 }]),
            serde_json::json!([null, "what"]),
        ] {
            let extracted = extracted_from_ytdlp_dump(dump(sabr));
            assert!(extracted.sabr.is_none());
            assert!(ytdlp_hls_source(&extracted.formats).is_some());
        }
    }
}
