(function () {
  "use strict";

  const runtimes = new WeakMap();
  const resumePositions = new Map();
  // The quality the viewer picked by hand, by video. It outlives the runtime:
  // a renewed session or a remounted element used to go back to auto quality,
  // mid-video and without a word.
  const chosenHeights = new Map();
  const transportEvents = [];
  let nextGeneration = 1;

  function recordTransportEvent(event) {
    const entry = { at: Date.now(), ...event };
    transportEvents.push(entry);
    if (transportEvents.length > 100) transportEvents.shift();
    window.__tawnyTransportDebug = entry;
    return entry;
  }

  // Shaka packs the useful part of a network failure into `data`: the URI it
  // asked for, then the HTTP status. A bare code like 1002 says only "bad HTTP
  // status", which cannot distinguish a gated stream from a host the device
  // cannot reach — the difference that matters once the app runs on a handset
  // and the server is somewhere else.
  function describeShakaError(detail) {
    if (!detail) return null;
    const data = Array.isArray(detail.data) ? detail.data : [];
    const uri = data.find((value) => typeof value === "string" && value.includes("/"));
    const status = data.find((value) => Number.isInteger(value) && value >= 100 && value < 600);
    return {
      code: detail.code,
      category: detail.category,
      httpStatus: status ?? null,
      uri: uri ?? null,
    };
  }

  function playbackPosition(video) {
    const position = Number(video.currentTime);
    return Number.isFinite(position) && position > 0 ? position : 0;
  }

  function rememberedPosition(video, options) {
    const requested = Number(options.startTime);
    if (Number.isFinite(requested) && requested > 0) return requested;
    const current = playbackPosition(video);
    if (current > 0) return current;
    return options.videoId ? resumePositions.get(options.videoId) || 0 : 0;
  }

  function rememberPosition(video, options) {
    if (!options.videoId) return;
    const position = playbackPosition(video);
    // Within the last few seconds the video is over; remembering that spot
    // would reopen it at the end, and straight on to the next video.
    const duration = Number(video.duration);
    if (Number.isFinite(duration) && duration > 0 && position + 15 >= duration) {
      resumePositions.delete(options.videoId);
    } else if (position > 0) {
      resumePositions.set(options.videoId, position);
    }
  }

  function emit(video, name, detail) {
    video.dispatchEvent(new CustomEvent(name, { detail }));
  }

  function sourceLabel(source) {
    return {
      protocol: source.protocol,
      quality: source.quality_label || "Auto",
    };
  }

  function playbackServerBase(options) {
    const configured = String(options?.serverUrl || "").replace(/\/+$/, "");
    const location = window.location;
    const assetHosted =
      location &&
      (location.hostname === "dioxus.index.html" ||
        !["http:", "https:"].includes(location.protocol));
    if (assetHosted && configured) return configured;
    if (location && ["http:", "https:"].includes(location.protocol)) {
      return location.origin;
    }
    return configured;
  }

  function normalizePlaybackUrl(value, options) {
    if (!value) return value;
    const base = playbackServerBase(options);
    if (!base) return value;
    try {
      const parsed = new URL(value, base);
      if (!parsed.pathname.startsWith("/api/v1/playback/proxy/")) return value;
      return new URL(`${parsed.pathname}${parsed.search}`, `${base}/`).href;
    } catch (_) {
      return value;
    }
  }

  function normalizePlaybackSource(source, options) {
    if (!source) return source;
    return {
      ...source,
      url: normalizePlaybackUrl(source.url, options),
      tracks: (source.tracks || []).map((track) => ({
        ...track,
        url: normalizePlaybackUrl(track.url, options),
      })),
    };
  }

  function normalizePlaybackSession(session, options) {
    return {
      ...session,
      primary: normalizePlaybackSource(session.primary, options),
      alternatives: (session.alternatives || []).map((source) =>
        normalizePlaybackSource(source, options),
      ),
    };
  }

  function splitMime(value) {
    const mime = value || "application/octet-stream";
    const match = mime.match(/^\s*([^;]+)(?:;\s*codecs=["']?([^"']+)["']?)?/i);
    return {
      mime: match ? match[1].trim() : mime,
      codecs: match && match[2] ? match[2].trim() : "",
    };
  }

  function xml(value) {
    return String(value)
      .replaceAll("&", "&amp;")
      .replaceAll('"', "&quot;")
      .replaceAll("<", "&lt;")
      .replaceAll(">", "&gt;");
  }

  function attribute(name, value) {
    return value === null || value === undefined || value === "" ? "" : ` ${name}="${xml(value)}"`;
  }

  function representation(track, id) {
    const type = splitMime(track.mime_type);
    const init = track.init_range;
    const index = track.index_range;
    if (!init || !index) return "";
    return [
      `<Representation id="${id}" bandwidth="${track.bitrate || 1}"`,
      attribute("mimeType", type.mime),
      attribute("codecs", type.codecs),
      attribute("width", track.width),
      attribute("height", track.height),
      attribute("frameRate", track.fps),
      ">",
      `<BaseURL>${xml(track.url)}</BaseURL>`,
      `<SegmentBase indexRange="${index.start}-${index.end}" indexRangeExact="true">`,
      `<Initialization range="${init.start}-${init.end}"/>`,
      "</SegmentBase>",
      "</Representation>",
    ].join("");
  }

  function codecFamily(track) {
    const type = splitMime(track.mime_type);
    return (type.codecs.split(",", 1)[0] || "unknown").trim().toLowerCase().split(".", 1)[0];
  }

  function adaptationKey(track) {
    const type = splitMime(track.mime_type);
    return `${type.mime.toLowerCase()}|${codecFamily(track)}`;
  }

  function audioAdaptationKey(track) {
    const type = splitMime(track.mime_type);
    // AAC-LC (mp4a.40.2) and HE-AAC (mp4a.40.5) share a family name but not a
    // decoder configuration. Advertising them as interchangeable lets ABR
    // bounce between the two, rebuilding Android's audio decoder and producing
    // the exact pops/glitches heard at segment boundaries.
    return `${type.mime.toLowerCase()}|${type.codecs.toLowerCase()}`;
  }

  function groupTracks(tracks, keyForTrack) {
    const groups = new Map();
    for (const track of tracks) {
      const key = keyForTrack(track);
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key).push(track);
    }
    return Array.from(groups.values());
  }

  function compatibleAudioTracks(tracks) {
    const identity = (track) => `${track.language || "und"}|${track.label || ""}`;
    const aacLc = new Set(
      tracks
        .filter((track) => splitMime(track.mime_type).codecs.toLowerCase() === "mp4a.40.2")
        .map(identity),
    );
    // Do not create Shaka variants for HE-AAC when the same language has an
    // AAC-LC stream. Shaka may move between AdaptationSets while recovering a
    // request, so grouping alone cannot prevent Android from alternating the
    // incompatible decoder profiles.
    return tracks.filter((track) => {
      const codec = splitMime(track.mime_type).codecs.toLowerCase();
      return codec !== "mp4a.40.5" || !aacLc.has(identity(track));
    });
  }

  // `audioOnly` drops the video AdaptationSets entirely rather than just hiding
  // the picture, so an audio-only session actually stops fetching video segments.
  function generatedDash(source, audioOnly) {
    const tracks = source.tracks || [];
    const videos = audioOnly ? [] : tracks.filter((track) => track.kind === "Video");
    const audios = compatibleAudioTracks(tracks.filter((track) => track.kind === "Audio"));
    if (!audios.length || (!audioOnly && !videos.length)) {
      throw new Error(
        audioOnly
          ? "Audio-only playback needs an audio track"
          : "Adaptive playback needs both video and audio tracks",
      );
    }

    const durationMs = tracks.reduce(
      (duration, track) => Math.max(duration, track.duration_ms || 0),
      0,
    );
    const duration = Math.max(0.001, durationMs / 1000);
    // A DASH AdaptationSet promises that all of its representations can be
    // switched seamlessly. YouTube returns AVC, AV1, and VP9 tracks together,
    // often in both MP4 and WebM containers. Mixing those into one set makes
    // the ABR manager rebuild SourceBuffers whenever it reevaluates quality.
    const videoXml = groupTracks(videos, adaptationKey)
      .map((group, groupIndex) => {
        const reps = group
          .map((track, index) => representation(track, `v${groupIndex}-${index}`))
          .join("");
        return [
          `<AdaptationSet id="v${groupIndex}" contentType="video" segmentAlignment="true">`,
          reps,
          "</AdaptationSet>",
        ].join("");
      })
      .join("");

    const audioGroups = groupTracks(audios, (track) => {
      const identity = `${track.language || "und"}|${track.label || ""}`;
      return `${identity}|${audioAdaptationKey(track)}`;
    });
    const audioXml = audioGroups
      .map((group, groupIndex) => {
        const language = group[0].language || "und";
        const isDefault = group.some((track) => track.is_default);
        const reps = group
          .map((track, index) => representation(track, `a${groupIndex}-${index}`))
          .join("");
        return [
          `<AdaptationSet id="a${groupIndex}" contentType="audio" segmentAlignment="true"`,
          attribute("lang", language === "und" ? null : language),
          ">",
          isDefault ? '<Role schemeIdUri="urn:mpeg:dash:role:2011" value="main"/>' : "",
          reps,
          "</AdaptationSet>",
        ].join("");
      })
      .join("");

    return [
      '<?xml version="1.0" encoding="UTF-8"?>',
      '<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static"',
      ' profiles="urn:mpeg:dash:profile:isoff-on-demand:2011,urn:webm:dash:profile:webm-on-demand:2012"',
      ` minBufferTime="PT1.5S" mediaPresentationDuration="PT${duration}S">`,
      '<Period id="0" start="PT0S">',
      videoXml,
      audioXml,
      "</Period></MPD>",
    ].join("");
  }

  function transportKind(source) {
    const mime = (source.mime_type || "").toLowerCase();
    if ((source.tracks || []).length) return "generated-dash";
    if (source.protocol === "Dash" || mime.includes("dash+xml")) return "dash";
    if (source.protocol === "Hls" || mime.includes("mpegurl")) return "hls";
    if (source.protocol === "Progressive") return "progressive";
    return "unsupported";
  }

  async function destroyRuntime(video) {
    const runtime = runtimes.get(video);
    if (!runtime) return;
    rememberPosition(video, runtime.options || {});
    runtimes.delete(video);
    runtime.cancelled = true;
    runtime.stallWatch?.abort();
    if (runtime.errorHandler) {
      video.removeEventListener("error", runtime.errorHandler, true);
    }
    if (runtime.positionHandler) {
      video.removeEventListener("timeupdate", runtime.positionHandler);
    }
    if (runtime.endedHandler) {
      video.removeEventListener("ended", runtime.endedHandler);
    }
    if (runtime.player) {
      try {
        await runtime.player.destroy();
      } catch (_) {}
    }
    if (runtime.objectUrl) URL.revokeObjectURL(runtime.objectUrl);
    if (!runtime.player) {
      video.pause();
      video.removeAttribute("src");
      video.load();
    }
  }

  function configureShaka(player, preferredAudioLanguage, kind) {
    const retry = {
      maxAttempts: 4,
      baseDelay: 500,
      backoffFactor: 2,
      fuzzFactor: 0.35,
      // No cap on the whole request. A 4K segment is ~8 MB, so a 15 s cap
      // aborted any download under ~4.3 Mbit/s even while bytes were still
      // arriving, then retried the same segment from zero. Wedged requests are
      // caught by the stall and connection timeouts instead.
      timeout: 0,
      stallTimeout: 5000,
      // Past the server proxy's own patience with a refused request (about
      // 16 s, `UPSTREAM_REFUSAL_WAITS_MS`): a fresh YouTube URL answers 403
      // for its first seconds, and the proxy waits that out before answering.
      // Cut off sooner, the player gave up on a request about to succeed.
      connectionTimeout: 20000,
    };
    const applePlatform = /Macintosh|iPhone|iPad|iPod/i.test(
      (window.navigator && window.navigator.userAgent) || "",
    );
    const androidPlatform = /Android/i.test((window.navigator && window.navigator.userAgent) || "");
    player.configure({
      manifest: {
        retryParameters: retry,
        // Sequence mode concatenates segments at the end of each buffer.
        // A manual quality switch trims video while audio can stay buffered;
        // use media timestamps so the replacement picture stays on its clock.
        hls: { sequenceMode: false },
      },
      // Shaka filters the manifest to one codec family before ABR starts.
      // Quality may still change, but the underlying decoder/container does not.
      preferredVideoCodecs: applePlatform
        ? ["avc1", "hvc1", "hev1", "vp09", "av01"]
        : androidPlatform
          ? ["avc1", "vp09", "av01", "hvc1", "hev1"]
          : ["vp09", "av01", "avc1", "hvc1", "hev1"],
      // AVC/AAC is the most consistently hardware-decoded pair across
      // Android System WebView versions, so prefer it there before the more
      // device-dependent WebM and AV1 representations.
      // YouTube's live HE-AAC ladder stops at 240p. Select AAC-LC before
      // Shaka filters variants and starts buffering, avoiding a codec change
      // just to reach HD. A broad mp4a preference also matches HE-AAC.
      preferredAudioCodecs:
        kind === "hls"
          ? ["mp4a.40.2", "mp4a", "opus"]
          : applePlatform || androidPlatform
            ? ["mp4a", "opus"]
            : ["opus", "mp4a"],
      // Dubbed uploads ship a dozen or more audio languages and the manifest
      // order is not a preference - without this Shaka simply takes the first
      // one, which is how an English video ended up playing in Italian. Shaka
      // falls back to the first track when the viewer speaks none of them, so
      // this can only improve the guess. The chip stays the way to override it.
      preferredAudioLanguage: preferredAudioLanguage || "en",
      streaming: {
        retryParameters: retry,
        bufferingGoal: 40,
        rebufferingGoal: 2,
        bufferBehind: 30,
        safeSeekOffset: 1,
        stallEnabled: true,
        stallThreshold: 2,
        // Let Chromium's media pipeline hold its audio clock during a stall.
        // Shaka's usual 100 ms seek-forward recovery creates an audible pop
        // each time a constrained Android decoder briefly falls behind.
        stallSkip: 0,
      },
      abr: {
        enabled: true,
        defaultBandwidthEstimate: 2_500_000,
        switchInterval: 4,
      },
    });
  }

  function waitForMetadata(video) {
    if (video.readyState >= HTMLMediaElement.HAVE_METADATA) return Promise.resolve();
    return new Promise((resolve, reject) => {
      const done = () => {
        cleanup();
        resolve();
      };
      const failed = () => {
        cleanup();
        reject(new Error("The media element rejected the stream"));
      };
      const cleanup = () => {
        video.removeEventListener("loadedmetadata", done);
        video.removeEventListener("error", failed);
      };
      video.addEventListener("loadedmetadata", done, { once: true });
      video.addEventListener("error", failed, { once: true });
    });
  }

  async function loadNative(video, source, runtime, startTime) {
    const mime = source.mime_type || "";
    if (source.protocol === "Hls" && !video.canPlayType(mime)) {
      throw new Error("Native HLS is unavailable");
    }
    video.src = source.url;
    await waitForMetadata(video);
    if (runtime.cancelled) throw new Error("Playback changed");
    if (startTime > 0 && Number.isFinite(video.duration)) {
      video.currentTime = Math.min(startTime, Math.max(0, video.duration - 0.25));
    }
  }

  function audioLanguageOf(options) {
    return String(options?.preferredAudioLanguage || "en").trim() || "en";
  }

  /// What Shaka is to load for a source: its own manifest, or the one written
  /// here for a set of tracks.
  function manifestOf(source, kind, audioOnly) {
    if (kind !== "generated-dash") {
      return { uri: source.url, mime: source.mime_type || undefined, objectUrl: null };
    }
    const manifest = generatedDash(source, audioOnly);
    const objectUrl = URL.createObjectURL(new Blob([manifest], { type: "application/dash+xml" }));
    return { uri: objectUrl, mime: "application/dash+xml", objectUrl };
  }

  async function loadShaka(video, source, runtime, kind, startTime, options) {
    if (!window.shaka || !window.shaka.Player.isBrowserSupported()) {
      throw new Error("Media Source playback is unavailable");
    }
    const prepared = options?.prepared;
    const player = prepared?.player || new window.shaka.Player();
    runtime.player = player;
    const audioOnly = Boolean(options?.audioOnly);
    if (!prepared) configureShaka(player, audioLanguageOf(options), kind);
    const pendingRanges = new Map();
    const networking = player.getNetworkingEngine();
    networking.registerRequestFilter((_requestType, request) => {
      const range = request.headers?.Range || request.headers?.range;
      const uri = request.uris?.[0];
      if (!range || !uri) return;
      const queue = pendingRanges.get(uri) || [];
      queue.push(range);
      pendingRanges.set(uri, queue);
    });
    networking.registerResponseFilter((_requestType, response) => {
      const uri = response.originalUri || response.uri;
      const queue = uri && pendingRanges.get(uri);
      const contentRange = response.headers?.["content-range"] || null;
      const served = /^bytes (\d+)-(\d+)\//.exec(contentRange || "");
      const servedRange = served ? `bytes=${served[1]}-${served[2]}` : null;
      // Initialization, index, and media requests for one representation share
      // a URI and run concurrently. Pair by the server's Content-Range rather
      // than completion order, which is intentionally nondeterministic.
      const matchingIndex = servedRange && queue ? queue.indexOf(servedRange) : -1;
      const range = matchingIndex >= 0 ? queue.splice(matchingIndex, 1)[0] : queue?.shift();
      if (!range) return;
      if (!queue.length) pendingRanges.delete(uri);
      const match = /^bytes=(\d+)-(\d+)$/.exec(range);
      const received = response.data?.byteLength;
      if (!match || !Number.isFinite(received)) return;
      const start = Number(match[1]);
      const end = Number(match[2]);
      const expected = end - start + 1;
      if (received !== expected) {
        let path = uri;
        try {
          path = new URL(uri).pathname;
        } catch (_) {}
        console.warn(
          "Tawny range mismatch",
          JSON.stringify({
            path,
            start,
            end,
            expected,
            received,
            status: response.status ?? null,
            contentRange,
            contentLength: response.headers?.["content-length"] || null,
          }),
        );
      }
    });
    await player.attach(video);

    if (prepared) {
      runtime.objectUrl = prepared.objectUrl;
      await player.load(prepared.manager, startTime > 0 ? startTime : null);
    } else {
      const { uri, mime, objectUrl } = manifestOf(source, kind, audioOnly);
      runtime.objectUrl = objectUrl;
      await player.load(uri, startTime > 0 ? startTime : null, mime);
    }
    if (runtime.cancelled) throw new Error("Playback changed");
    if (!audioOnly) startQuality(video, runtime, options);
    player.addEventListener("variantchanged", () => {
      if (!runtime.cancelled) emit(video, "tawnyqualitychange", qualityState(video));
    });
    player.addEventListener("error", (event) => {
      const severity = event.detail && event.detail.severity;
      const critical = window.shaka.util.Error.Severity.CRITICAL;
      if (!runtime.cancelled && severity === critical) {
        runtime.lastError = {
          category: event.detail.category,
          code: event.detail.code,
          data: event.detail.data,
          severity,
        };
        const described = describeShakaError(event.detail);
        recordTransportEvent({
          phase: "shaka-error",
          ...described,
          position: playbackPosition(video),
        });
        const networkCategory = window.shaka.util.Error.Category.NETWORK;
        const isNetworkError = event.detail.category === networkCategory;
        const at = playbackPosition(video);
        // Behind a SABR track, refusals have been waited out already, so one
        // that gets here is about the session.
        const sessionOver = source.protocol === "Sabr" && described.httpStatus === 403;
        if (isNetworkError && !sessionOver && runtime.inPlaceRetries < 3) {
          runtime.inPlaceRetries += 1;
          const retrying = player.retryStreaming(0.25);
          recordTransportEvent({
            phase: "retrying-stream",
            position: at,
            attempt: runtime.inPlaceRetries,
            retrying,
            error: runtime.lastError,
          });
          if (retrying) return;
        }
        video.dispatchEvent(new Event("error"));
      }
    });
  }

  async function loadOne(video, source, runtime, options) {
    const kind = transportKind(source);
    const startTime = rememberedPosition(video, options);
    if (kind === "progressive") return loadNative(video, source, runtime, startTime);
    if (kind === "hls" && (!window.shaka || !window.shaka.Player.isBrowserSupported())) {
      return loadNative(video, source, runtime, startTime);
    }
    if (kind === "dash" || kind === "hls" || kind === "generated-dash") {
      return loadShaka(video, source, runtime, kind, startTime, options);
    }
    throw new Error(`Unsupported playback protocol: ${source.protocol}`);
  }

  function canRefresh(options) {
    return (options.refreshSession || options.refreshUrl) && (options.refreshAttempts || 0) < 1;
  }

  // Native sessions live in Rust's cookie jar, outside the WebView. Keep its
  // authenticated resolver on the eval channel for this media element's life.
  function nativeSessionRefresher(video, send, receive) {
    video.__tawnyDisposeRefreshBridge?.();
    let disposed = false;
    let pending = 0;
    let finish;
    const closed = new Promise((resolve) => {
      finish = resolve;
    });
    const dispose = () => {
      if (disposed) return;
      disposed = true;
      video.removeEventListener("tawnytransportdetach", dispose);
      if (video.__tawnyDisposeRefreshBridge === dispose) video.__tawnyDisposeRefreshBridge = null;
      send("detached");
      if (pending === 0) finish();
    };
    video.addEventListener("tawnytransportdetach", dispose, { once: true });
    video.__tawnyDisposeRefreshBridge = dispose;
    const refresh = async () => {
      if (disposed) throw new Error("Playback changed");
      pending += 1;
      try {
        send("refresh");
        const answer = await receive();
        if (disposed) throw new Error("Playback changed");
        if (answer.error) {
          const error = new Error(answer.error);
          error.retryable = answer.retryable;
          throw error;
        }
        return answer.session;
      } finally {
        pending -= 1;
        // Rust may still be resolving when the player closes. Keep its reply
        // channel alive until that answer is consumed, then release the eval.
        if (disposed && pending === 0) finish();
      }
    };
    refresh.closed = closed;
    return refresh;
  }

  // How far a renewed session has to play before it may be renewed again.
  // One renewal per video ran out on long background listening: the proxy's
  // registrations expire after 90 minutes, and a network drop with the screen
  // off spends the renewal too, so the next failure had nothing left and
  // playback stopped. A renewal that plays on has worked, and earns another;
  // one that fails at once does not, so a broken video cannot loop.
  const REFRESH_EARNED_AFTER_SECONDS = 30;

  function restoresRefresh(options, startPosition, position) {
    return (
      (options.refreshAttempts || 0) > 0 && position >= startPosition + REFRESH_EARNED_AFTER_SECONDS
    );
  }

  async function refreshPlaybackSession(video, options, generation, position) {
    recordTransportEvent({
      phase: "refreshing-session",
      position,
    });
    // A connection handoff can break both the segment and the renewal request.
    // Keep the current runtime until a replacement arrives, and give transient
    // failures time to clear instead of immediately exhausting playback.
    let refreshedSession;
    for (let attempt = 0; attempt < 3; attempt += 1) {
      if (video.__tawnyGeneration !== generation) throw new Error("Playback changed");
      let response;
      try {
        if (options.refreshSession) {
          refreshedSession = await options.refreshSession();
          break;
        }
        response = await fetch(options.refreshUrl, {
          cache: "no-store",
          signal: AbortSignal.timeout(45_000),
        });
        if (response.ok) {
          refreshedSession = await response.json();
          break;
        }
      } catch (error) {
        if (attempt === 2 || error.retryable === false) throw error;
        response = null;
      }
      if (response && ![408, 429].includes(response.status) && response.status < 500) {
        throw new Error(`Playback refresh failed with HTTP ${response.status}`);
      }
      if (attempt === 2) {
        throw new Error(`Playback refresh failed with HTTP ${response.status}`);
      }
      if (video.__tawnyGeneration !== generation) throw new Error("Playback changed");
      recordTransportEvent({ phase: "retrying-session", attempt: attempt + 1, position });
      await new Promise((resolve) => setTimeout(resolve, 1000 * 2 ** attempt));
    }
    const prepared = await prepareReplacement(video, refreshedSession, options, generation);
    const resumeTime = prepared
      ? playbackPosition(video)
      : Math.max(position, playbackPosition(video));
    return loadSources(
      video,
      refreshedSession,
      {
        ...options,
        startTime: resumeTime,
        refreshAttempts: (options.refreshAttempts || 0) + 1,
        prepared,
      },
      generation,
      0,
    );
  }

  /// How far ahead of the playhead a replacement stream starts, which is the
  /// time it has to load unseen, and the least worth doing it for.
  const HANDOVER_LEAD_SECONDS = 8;
  const HANDOVER_MIN_SECONDS = 2;
  const HANDOVER_POLL_MS = 50;
  const HANDOVER_LOAD_POLLS = 400;
  /// A clock still for this many polls has stopped: there is nothing left to
  /// wait for.
  const HANDOVER_STILL_POLLS = 10;

  function bufferedAhead(video) {
    const at = video.currentTime;
    const ranges = video.buffered;
    for (let index = 0; index < (ranges?.length || 0); index += 1) {
      if (ranges.start(index) <= at + 0.25 && at < ranges.end(index)) return ranges.end(index) - at;
    }
    return 0;
  }

  /// Loads a renewed session in a second player while the first one plays out
  /// what it has buffered, and answers once the playhead reaches where the
  /// second one starts. A failed stream usually leaves thirty seconds buffered;
  /// tearing the player down at once threw that away and showed a spinner for
  /// however long the new stream took. Null when there is nothing to play
  /// meanwhile, and the replacement is loaded the plain way.
  async function prepareReplacement(video, session, options, generation) {
    const lead = Math.min(bufferedAhead(video) - 0.5, HANDOVER_LEAD_SECONDS);
    const source = normalizePlaybackSource(session?.primary, options);
    const kind = source ? transportKind(source) : "unsupported";
    if (
      video.paused ||
      lead < HANDOVER_MIN_SECONDS ||
      startsHidden(options) ||
      !["dash", "hls", "generated-dash"].includes(kind) ||
      typeof window.shaka?.Player?.prototype?.preload !== "function"
    ) {
      return null;
    }
    const from = video.currentTime;
    const at = from + lead;
    const player = new window.shaka.Player();
    let objectUrl = null;
    const giveUp = async () => {
      if (objectUrl) URL.revokeObjectURL(objectUrl);
      await player.destroy().catch(() => {});
      return null;
    };
    try {
      configureShaka(player, audioLanguageOf(options), kind);
      // The first segment is fetched before a quality can be chosen, so aim
      // Shaka's own first choice at the one that is playing.
      const height =
        chosenHeights.get(options.videoId) ||
        steppedAutoHeight(video, options.videoId) ||
        autoCeiling();
      player.configure({
        abr: { defaultBandwidthEstimate: 1_000_000_000, restrictions: { maxHeight: height } },
      });
      const manifest = manifestOf(source, kind, Boolean(options.audioOnly));
      objectUrl = manifest.objectUrl;
      const manager = await player.preload(manifest.uri, at, manifest.mime);
      if (!manager) return giveUp();
      let loaded = false;
      let failed = false;
      manager.waitForFinish().then(
        () => {
          loaded = true;
        },
        () => {
          failed = true;
        },
      );
      let last = video.currentTime;
      let still = 0;
      for (let poll = 0; poll < HANDOVER_LOAD_POLLS && !failed; poll += 1) {
        if (playbackChanged(video, generation)) break;
        const now = video.currentTime;
        still = now === last ? still + 1 : 0;
        last = now;
        const over = still >= HANDOVER_STILL_POLLS || video.paused || now >= at - 0.05;
        // A seek away: what was loaded is for somewhere else.
        if (now < from - 1 || now > at + 1) return giveUp();
        if (over && loaded) {
          recordTransportEvent({ phase: "handing-over", position: now });
          return { player, manager, objectUrl };
        }
        // Out of buffer with nothing ready is where the plain way starts.
        if (still >= HANDOVER_STILL_POLLS) return giveUp();
        await new Promise((resolve) => setTimeout(resolve, HANDOVER_POLL_MS));
      }
    } catch (_) {
      // Any trouble here only costs the head start.
    }
    return giveUp();
  }

  // Closing the player removes its element, and that can happen while a
  // source is still loading. A removed element still plays in Chromium once
  // play() is called on it, so the video carried on with no player left to
  // stop it. Gone from the page counts as replaced.
  function playbackChanged(video, generation) {
    return video.__tawnyGeneration !== generation || !video.isConnected;
  }

  async function loadSources(video, session, { prepared, ...options }, generation, startIndex) {
    if (playbackChanged(video, generation)) {
      prepared?.player.destroy().catch(() => {});
      throw new Error("Playback changed");
    }
    session = normalizePlaybackSession(session, options);
    cancelRestoreWhenVisible(video);
    const hiddenStart = startsHidden(options);
    if (hiddenStart) restoreVideoWhenVisible(video, session, options, generation);
    const sources = [session.primary, ...(session.alternatives || [])].filter(
      (source) => source && source.protocol !== "EmbedFallback",
    );
    let lastError = new Error("No in-app playback source was available");
    const resumeTime = rememberedPosition(video, options);
    // A reload within one video - a renewed session, the next source after a
    // failure - builds a new Shaka player, and that one only knew the
    // settings' language. When the viewer's language was not on offer, or they
    // had picked another, the reload chose again from scratch and could land
    // on any dub, mid-video, with no switcher if the new source had one track.
    const playing = playingAudioLanguage(video, options.videoId);
    // Likewise the picture auto quality stepped down to: a reload is often
    // the stall's own doing, and starting back at the top would repeat it.
    const steppedTo = steppedAutoHeight(video, options.videoId);
    // And the speed chosen since: the options hold the one it was opened with.
    const speed = chosenSpeed(video, options.videoId);
    const recoveryOptions = {
      ...options,
      startTime: resumeTime,
      ...(playing ? { preferredAudioLanguage: playing } : {}),
      ...(steppedTo ? { autoHeight: steppedTo } : {}),
      ...(speed ? { playbackRate: speed } : {}),
    };
    // The element is rendered with `autoplay`, which starts it on its own as
    // soon as a new source has enough data, play() or not.
    if (options.startPaused) video.autoplay = false;

    for (let index = startIndex; index < sources.length; index += 1) {
      if (playbackChanged(video, generation)) throw new Error("Playback changed");
      await destroyRuntime(video);
      if (playbackChanged(video, generation)) throw new Error("Playback changed");
      const source = sources[index];
      recordTransportEvent({
        phase: "loading",
        index,
        protocol: source.protocol,
        quality: source.quality_label || null,
      });
      const runtime = {
        cancelled: false,
        player: null,
        objectUrl: null,
        errorHandler: null,
        positionHandler: null,
        endedHandler: null,
        lastError: null,
        inPlaceRetries: 0,
        lastProgressPosition: resumeTime,
        options: recoveryOptions,
        session,
        audioOnly: Boolean(options.audioOnly || hiddenStart),
      };
      runtimes.set(video, runtime);
      runtime.errorHandler = (event) => event.stopImmediatePropagation();
      video.addEventListener("error", runtime.errorHandler, {
        once: true,
        capture: true,
      });
      try {
        await loadOne(video, source, runtime, {
          ...recoveryOptions,
          audioOnly: Boolean(options.audioOnly || hiddenStart),
          prepared: index === startIndex ? prepared : null,
        });
        video.removeEventListener("error", runtime.errorHandler, true);
        if (playbackChanged(video, generation)) {
          await destroyRuntime(video);
          throw new Error("Playback changed");
        }
        video.playbackRate = recoveryOptions.playbackRate || 1;
        video.defaultPlaybackRate = recoveryOptions.playbackRate || 1;
        runtime.speedApplied = true;
        emit(video, "tawnytransportchange", sourceLabel(source));
        recordTransportEvent({
          phase: "playing",
          index,
          protocol: source.protocol,
          quality: source.quality_label || null,
        });
        runtime.positionHandler = () => {
          rememberPosition(video, recoveryOptions);
          const position = playbackPosition(video);
          if (position >= runtime.lastProgressPosition + 8) {
            runtime.lastProgressPosition = position;
            runtime.inPlaceRetries = 0;
          }
          if (restoresRefresh(recoveryOptions, resumeTime, position)) {
            recoveryOptions.refreshAttempts = 0;
          }
        };
        runtime.endedHandler = () => {
          if (recoveryOptions.videoId) resumePositions.delete(recoveryOptions.videoId);
        };
        video.addEventListener("timeupdate", runtime.positionHandler);
        video.addEventListener("ended", runtime.endedHandler, { once: true });
        if (options.startPaused) {
          video.pause();
        } else {
          video.play().catch((error) => {
            // Refused rather than interrupted: the controls stop waiting for
            // a start that is not coming and offer Play instead.
            if (error?.name === "NotAllowedError") emit(video, "tawnyautoplayblocked");
          });
        }

        runtime.errorHandler = (event) => {
          event.stopImmediatePropagation();
          if (runtime.cancelled || video.__tawnyGeneration !== generation) return;
          // The old runtime stays loaded while a renewal is fetched, and its
          // other tracks keep failing: a dead session refuses audio and video
          // alike, a few milliseconds apart. Each of those is this recovery's
          // business. Let through, the second reached the player's own error
          // handler, which remounted the element on the dead session at the
          // last saved position and cut the renewal off: playback looped back
          // a few seconds, again and again.
          if (runtime.recovering) return;
          runtime.recovering = true;
          // Where the element is, whenever it has a place: the position this
          // source was loaded at is only for a failure before it got one.
          // Taking the later of the two pulled a viewer who had gone back to
          // an earlier part - the seek most likely to fail, outside the
          // buffer - forward to where the video had resumed.
          const position = playbackPosition(video) || rememberedPosition(video, recoveryOptions);
          rememberPosition(video, recoveryOptions);
          recordTransportEvent({
            phase: "recovering",
            index,
            protocol: source.protocol,
            position,
            error: runtime.lastError,
          });
          // A paused player stays paused through recovery. Another device
          // saving its position moves a paused player here to match (the
          // library sync's catch-up), and a stream that expired while it sat
          // paused fails on that seek: recovering used to play it, so a
          // computer left idle started the video the phone was watching.
          const nextOptions = {
            ...recoveryOptions,
            startTime: position,
            startPaused: video.paused,
          };
          const recovery = canRefresh(nextOptions)
            ? refreshPlaybackSession(video, nextOptions, generation, position)
            : loadSources(video, session, nextOptions, generation, index + 1);
          recovery.catch((error) => {
            if (video.__tawnyGeneration !== generation) return;
            // A renewal that failed before loading anything left this
            // runtime's handler in place; this error is for the player.
            video.removeEventListener("error", runtime.errorHandler, true);
            emit(video, "tawnytransporterror", { message: String(error) });
            video.dispatchEvent(new CustomEvent("tawnytransportexhausted"));
            video.dispatchEvent(new Event("error"));
          });
        };
        // Not `once`: it stays to absorb the errors that follow the first,
        // until the replacement runtime removes it.
        video.addEventListener("error", runtime.errorHandler, { capture: true });
        return sourceLabel(source);
      } catch (error) {
        lastError = error;
        recordTransportEvent({
          phase: "source-failed",
          index,
          protocol: source.protocol,
          error: String(error),
        });
        await destroyRuntime(video);
      }
    }
    if (canRefresh(options) && video.__tawnyGeneration === generation) {
      const { playbackRate } = recoveryOptions;
      return refreshPlaybackSession(video, { ...options, playbackRate }, generation, resumeTime);
    }
    throw lastError;
  }

  // A video that starts while the page is hidden - the screen locked while it
  // loaded, or autoplay moving on in the background - is paused by Chrome on
  // Android, which only lets a video play hidden if it was already playing
  // when the page went away. Resuming it gets paused again, and what comes out
  // is audio stuttering until the screen is back on. Audio alone is always
  // allowed to play hidden, so that is what starts, and the picture is loaded
  // back in at the same place once there is a screen to show it on.
  function startsHidden(options) {
    return document.visibilityState === "hidden" && !options.audioOnly;
  }

  function cancelRestoreWhenVisible(video) {
    video.__tawnyCancelRestore?.();
    video.__tawnyCancelRestore = null;
  }

  function restoreVideoWhenVisible(video, session, options, generation) {
    // A listener that only removes itself once the page is visible would hold
    // this video and its session for as long as the page stayed hidden, and
    // forever if the generation moved on first. Whoever replaces or detaches
    // this generation takes it down instead.
    cancelRestoreWhenVisible(video);
    const onVisible = () => {
      if (document.visibilityState !== "visible") return;
      cancelRestoreWhenVisible(video);
      if (video.__tawnyGeneration !== generation || !video.isConnected) return;
      const resume = !video.paused;
      recordTransportEvent({ phase: "restoring-video", position: playbackPosition(video) });
      loadSources(
        video,
        session,
        {
          ...options,
          audioOnly: false,
          startTime: playbackPosition(video),
          startPaused: !resume,
        },
        generation,
        0,
      ).catch((error) => {
        emit(video, "tawnytransporterror", { message: String(error) });
        video.dispatchEvent(new Event("error"));
      });
    };
    document.addEventListener("visibilitychange", onVisible);
    video.__tawnyCancelRestore = () => document.removeEventListener("visibilitychange", onVisible);
  }

  async function attach(video, session, options) {
    if (!video) throw new Error("Player element is missing");
    const generation = nextGeneration++;
    video.__tawnyGeneration = generation;
    cancelRestoreWhenVisible(video);
    const attachOptions = options || {};
    attachOptions.startTime = rememberedPosition(video, attachOptions);
    recordTransportEvent({
      phase: "attaching",
      generation,
      position: attachOptions.startTime,
    });
    return loadSources(video, session, attachOptions, generation, 0);
  }

  // Chrome on Android lets a hidden page's video carry on only if it was
  // playing when the page went away. One that was waiting for data then (a
  // segment YouTube trickled through) is paused once the data arrives, and
  // every play() after that is refused: audio that stopped for good with the
  // screen off. Audio alone may always play hidden, so the video is reloaded
  // that way where it stopped, and its picture comes back with the screen
  // (`restoreVideoWhenVisible`).
  function continueHidden(video) {
    const runtime = runtimes.get(video);
    if (!runtime?.session || runtime.audioOnly || runtime.cancelled) return false;
    if (document.visibilityState !== "hidden" || !video.isConnected) return false;
    recordTransportEvent({ phase: "continuing-hidden", position: playbackPosition(video) });
    loadSources(
      video,
      runtime.session,
      { ...runtime.options, startTime: playbackPosition(video), startPaused: false },
      video.__tawnyGeneration,
      0,
    ).catch((error) => {
      emit(video, "tawnytransporterror", { message: String(error) });
      video.dispatchEvent(new Event("error"));
    });
    return true;
  }

  async function detach(video) {
    if (!video) return;
    video.__tawnyGeneration = nextGeneration++;
    video.__tawnyDisposeRefreshBridge?.();
    cancelRestoreWhenVisible(video);
    await destroyRuntime(video);
  }

  function qualityState(video) {
    const runtime = runtimes.get(video);
    if (!runtime?.player || typeof runtime.player.getVariantTracks !== "function") {
      return null;
    }
    const variants = runtime.player
      .getVariantTracks()
      .filter(
        (track) =>
          track.height &&
          track.allowedByApplication !== false &&
          track.allowedByKeySystem !== false,
      );
    const active = variants.find((track) => track.active);
    const resolution = (track) =>
      track.width && track.height ? Math.min(track.width, track.height) : track.height;
    const heights = Array.from(new Set(variants.map(resolution))).sort(
      (left, right) => right - left,
    );
    return {
      auto: runtime.manualQuality == null,
      selectedHeight: runtime.manualQuality,
      activeHeight: active ? resolution(active) : null,
      heights,
      // What ABR believes the connection carries, in bits per second.
      estimatedBandwidth: Math.round(runtime.player.getStats?.().estimatedBandwidth || 0),
    };
  }

  // Some uploads carry dubbed audio in several languages, and YouTube picks
  // one for you - not always the original, and not always one you speak. Shaka
  // already models these as separate audio languages on the variants; this just
  // reads them out and lets the player pick.
  /// The language the player is on now, if it is still playing `videoId`.
  function playingAudioLanguage(video, videoId) {
    const runtime = runtimes.get(video);
    if (!videoId || !runtime?.player || runtime.options?.videoId !== videoId) return null;
    if (typeof runtime.player.getVariantTracks !== "function") return null;
    const language = runtime.player.getVariantTracks().find((track) => track.active)?.language;
    return language && language !== "und" ? language : null;
  }

  /// The speed this video plays at, once its own has been applied. Read from
  /// the default: Shaka holds the rate itself at zero while it buffers.
  function chosenSpeed(video, videoId) {
    const runtime = runtimes.get(video);
    if (!videoId || !runtime?.speedApplied || runtime.options?.videoId !== videoId) return null;
    const speed = Number(video.defaultPlaybackRate);
    return Number.isFinite(speed) && speed > 0 ? speed : null;
  }

  function audioTrackState(video) {
    const runtime = runtimes.get(video);
    if (!runtime?.player || typeof runtime.player.getVariantTracks !== "function") {
      return null;
    }
    const variants = runtime.player
      .getVariantTracks()
      .filter(
        (track) => track.allowedByApplication !== false && track.allowedByKeySystem !== false,
      );
    const active = variants.find((track) => track.active);
    const seen = new Map();
    for (const track of variants) {
      const language = track.language || "und";
      if (seen.has(language)) continue;
      seen.set(language, {
        language,
        label: track.label || languageLabel(language),
        roles: track.audioRoles || [],
      });
    }
    return {
      active: active ? active.language || "und" : null,
      tracks: Array.from(seen.values()),
    };
  }

  // `Intl.DisplayNames` knows the endonyms; the raw tag is a poor label but a
  // truthful fallback when it does not recognise one.
  const languageNames = (() => {
    try {
      return new Intl.DisplayNames(undefined, { type: "language" });
    } catch (_) {
      return null;
    }
  })();

  function languageLabel(language) {
    if (!language || language === "und") return "Default";
    try {
      return languageNames?.of(language) || language;
    } catch (_) {
      return language;
    }
  }

  function setAudioTrack(video, language) {
    const runtime = runtimes.get(video);
    if (!runtime?.player || typeof runtime.player.selectAudioLanguage !== "function") {
      return false;
    }
    // Selecting a language clears what is buffered, so only a real change
    // goes through. YouTube's HLS has one audio track, undetermined (`und`),
    // and the viewer's preferred language was applied to it again and again
    // as a video started: each pass emptied both buffers, and a few in a row
    // left the player stalled on its first frame (measured 2026-12-19).
    const primary = (value) =>
      String(value || "")
        .toLowerCase()
        .split(/[-_]/)[0];
    const state = audioTrackState(video);
    const wanted = primary(language);
    if (state?.active && primary(state.active) === wanted) return true;
    if (!state?.tracks.some((track) => primary(track.language) === wanted)) return false;
    runtime.wasFull = false;
    runtime.player.selectAudioLanguage(language);
    // Choosing a language picks a variant again; keep the picture as it was.
    const height = runtime.manualQuality ?? runtime.autoHeight;
    const variant = height ? pickVariant(runtime, height) : null;
    if (variant) runtime.player.selectVariantTrack(variant, false);
    emit(video, "tawnyaudiotrackchange", audioTrackState(video));
    // Selecting a language rebuilds the variant list, so the quality chip has
    // to be told as well or it keeps advertising the old one.
    emit(video, "tawnyqualitychange", qualityState(video));
    return true;
  }

  function setQuality(video, height) {
    const runtime = runtimes.get(video);
    if (!runtime?.player) return false;
    const requested = Number(height);
    const videoId = runtime.options?.videoId;
    if (height === null || !Number.isFinite(requested)) {
      if (videoId) chosenHeights.delete(videoId);
      runtime.manualQuality = null;
      startAutoQuality(video, runtime);
      emit(video, "tawnyqualitychange", qualityState(video));
      return true;
    }
    const selected = pickVariant(runtime, requested);
    if (!selected) return false;
    if (videoId) chosenHeights.set(videoId, requested);
    runtime.manualQuality = requested;
    runtime.player.configure({ abr: { enabled: false } });
    runtime.wasFull = false;
    runtime.player.selectVariantTrack(selected, true, 2);
    emit(video, "tawnyqualitychange", qualityState(video));
    return true;
  }

  const pictureHeight = (track) =>
    track.width && track.height ? Math.min(track.width, track.height) : track.height;

  /// The variant to play at `height`, or null when there is none.
  function pickVariant(runtime, height) {
    const variants = runtime.player
      .getVariantTracks()
      .filter(
        (track) =>
          pictureHeight(track) === height &&
          track.allowedByApplication !== false &&
          track.allowedByKeySystem !== false,
      );
    if (!variants.length) return null;
    const active = runtime.player.getVariantTracks().find((track) => track.active);
    const sameLanguage = active
      ? variants.filter((track) => track.language === active.language)
      : variants;
    const languageCandidates = sameLanguage.length ? sameLanguage : variants;
    // Keep the current audio stream when that quality supports it. Picking
    // solely by bitrate can also switch audio formats or commentary tracks.
    const sameAudio = active
      ? languageCandidates.filter((track) => track.audioId === active.audioId)
      : [];
    const candidates = sameAudio.length ? sameAudio : languageCandidates;
    return candidates.sort((left, right) => right.bandwidth - left.bandwidth)[0];
  }

  // Shaka's ABR judges the connection by how fast segments arrive, and
  // googlevideo paces a stream at a little over its own bitrate. So a video
  // that started low measured just enough for where it was and never climbed,
  // while 1080p chosen by hand played fine. Auto quality is therefore ours for
  // a video on demand: the best picture up to the screen's, at least 1080p,
  // stepping down a rung only when playback actually stalls or the decoder
  // drops pictures, and back up once it has played on without trouble. Live
  // streams keep Shaka's ABR, whose short segments and edge it is built for.
  const AUTO_MIN_CEILING = 1080;
  const AUTO_MAX_CEILING = 2160;
  /// How long a first picture may take to load before a wait counts as a
  /// stall, and how long after a seek or a switch.
  const STALL_START_GRACE_MS = 6000;
  const STALL_GRACE_MS = 3000;
  const STALL_POLL_MS = 500;
  /// A single stall this long steps down; so do two shorter ones this close.
  const STALL_STEP_MS = 1500;
  const STALL_REPEAT_WINDOW_MS = 30000;
  /// A playing clock that has not moved for this long is stalled, whatever
  /// the element's readyState says.
  const CLOCK_STOPPED_MS = 1000;
  /// Rungs a stall may step down before the source is reloaded instead.
  const STUCK_STEPS_BEFORE_RELOAD = 2;
  /// A quality picked by hand is never stepped down, so there a stall only
  /// has the reload, and is given longer to clear by itself.
  const CHOSEN_STALL_RELOAD_MS = 8000;
  /// Playing this long without a stall climbs a rung back. YouTube slows single
  /// segments, not whole videos: one slow segment used to leave the rest of
  /// the video a rung lower, though 1080p picked by hand played at once.
  const CLIMB_AFTER_MS = 25_000;
  /// A climb that stalls again within this long came too soon, and the next
  /// waits twice as long, up to the limit.
  const CLIMB_PROBATION_MS = 60_000;
  const CLIMB_LIMIT_MS = 5 * 60_000;
  /// Buffer needed to climb, and how much of it is kept playing at the old
  /// quality while the new one loads, so the change is not a stall itself.
  const CLIMB_BUFFER_SECONDS = 15;
  const CLIMB_KEEP_SECONDS = 10;
  /// A buffer that was this full and has run down to this little is not being
  /// refilled: YouTube has gone slow on this set of links. The same segment
  /// stays slow however often it is asked for, and fresh links play (measured
  /// 2026-12-21), so the session is renewed while there is still enough left
  /// to play meanwhile, instead of once it has frozen.
  const FULL_BUFFER_SECONDS = 25;
  const LOW_BUFFER_SECONDS = 15;
  // How long to wait before climbing, by video: a reload must not forget that
  // the last climbs failed.
  const climbWaits = new Map();
  /// A decoder that cannot keep up never stalls: the media pipeline keeps the
  /// audio clock and drops or delays pictures instead, so the picture lags
  /// the sound. Over this window, dropping at least this share of frames
  /// (of at least this many) steps down too.
  const DROP_WINDOW_MS = 4000;
  const DROP_SHARE = 0.1;
  const DROP_MIN_FRAMES = 60;
  /// A share of frames dropped that only a picture nobody sees reaches.
  const UNSEEN_DROP_SHARE = 0.9;

  /// Whether nobody can see the picture. The Android app keeps its WebView
  /// running while media plays, so the page stays "visible" with the screen
  /// off or another app in front, and the compositor drops nearly every
  /// frame. Read as a decoder falling behind, that stepped auto quality down
  /// to the bottom rung within seconds of the screen going off, clearing the
  /// buffer at each step. The window losing focus is what still says so.
  function pictureUnseen(doc) {
    if (doc.visibilityState !== "visible") return true;
    // Set by the Android host from the Activity's pause to its resume: the
    // one signal a OnePlus gives, where focus and visibility never change.
    if (doc.documentElement?.dataset?.g3AppBackground === "true") return true;
    const androidApp = doc.documentElement?.dataset?.androidApp === "true";
    return androidApp && typeof doc.hasFocus === "function" && !doc.hasFocus();
  }

  /// The tallest picture auto quality starts at: the screen's own, in device
  /// pixels, between 1080p and 4K.
  function autoCeiling(screenInfo = window.screen, ratio = window.devicePixelRatio) {
    const short = Math.min(screenInfo?.width || 0, screenInfo?.height || 0) * (ratio || 1);
    return Math.max(AUTO_MIN_CEILING, Math.min(AUTO_MAX_CEILING, Math.round(short)));
  }

  /// The height to start at: the tallest at or under `ceiling`, or the
  /// shortest when every picture is taller.
  function startingHeight(heights, ceiling) {
    const sorted = [...heights].sort((left, right) => right - left);
    return sorted.find((height) => height <= ceiling) ?? sorted.at(-1) ?? null;
  }

  /// The next height down from `current`, or null at the bottom.
  function lowerHeight(heights, current) {
    return (
      [...heights].sort((left, right) => right - left).find((height) => height < current) ?? null
    );
  }

  /// The next height up from `current`, never past `limit`, or null at the top.
  function higherHeight(heights, current, limit) {
    return (
      [...heights]
        .sort((left, right) => left - right)
        .find((height) => height > current && height <= limit) ?? null
    );
  }

  function availableHeights(runtime) {
    return Array.from(
      new Set(
        runtime.player
          .getVariantTracks()
          .filter(
            (track) =>
              track.height &&
              track.allowedByApplication !== false &&
              track.allowedByKeySystem !== false,
          )
          .map(pictureHeight),
      ),
    );
  }

  /// The height auto quality stepped down to for this video, to carry into a
  /// reload. Null when it never stepped down.
  function steppedAutoHeight(video, videoId) {
    const runtime = runtimes.get(video);
    if (!videoId || !runtime?.stepped || runtime.options?.videoId !== videoId) return null;
    return runtime.manualQuality == null ? runtime.autoHeight : null;
  }

  /// The quality a newly loaded source starts at: the viewer's own pick for
  /// this video, or auto.
  function startQuality(video, runtime, options) {
    const chosen = chosenHeights.get(options?.videoId);
    // The new source may offer other heights than the one it was picked on.
    const height = chosen ? startingHeight(availableHeights(runtime), chosen) : null;
    const variant = height ? pickVariant(runtime, height) : null;
    if (!variant) return startAutoQuality(video, runtime, options?.autoHeight);
    runtime.manualQuality = height;
    runtime.player.configure({ abr: { enabled: false } });
    if (!variant.active) runtime.player.selectVariantTrack(variant, false);
    if (!runtime.player.isLive?.()) watchStalls(video, runtime);
  }

  function startAutoQuality(video, runtime, carried) {
    const player = runtime.player;
    if (typeof player.isLive === "function" && player.isLive()) {
      runtime.autoHeight = null;
      player.configure({ abr: { enabled: true } });
      return;
    }
    const heights = availableHeights(runtime);
    const height =
      carried && heights.includes(carried) ? carried : startingHeight(heights, autoCeiling());
    const variant = height ? pickVariant(runtime, height) : null;
    if (!variant) {
      player.configure({ abr: { enabled: true } });
      return;
    }
    runtime.autoHeight = height;
    runtime.stepped = Boolean(carried && carried === height);
    player.configure({ abr: { enabled: false } });
    // Never clear the buffer here. Right after `load` with a start time, an
    // HLS stream has not made its first seek yet, and clearing then left the
    // playhead at 0 with nothing buffered: a spinner until the viewer seeked.
    // Nothing worth keeping is buffered yet anyway.
    if (!variant.active) player.selectVariantTrack(variant, false);
    watchStalls(video, runtime);
  }

  function stepDown(video, runtime) {
    if (runtime.cancelled || runtime.manualQuality != null || !runtime.autoHeight) return false;
    const next = lowerHeight(availableHeights(runtime), runtime.autoHeight);
    const variant = next ? pickVariant(runtime, next) : null;
    if (!variant) return false;
    recordTransportEvent({ phase: "quality-down", from: runtime.autoHeight, to: next });
    runtime.autoHeight = next;
    runtime.stepped = true;
    // Clear what is buffered ahead: it is the picture that could not keep up.
    runtime.player.selectVariantTrack(variant, true, 0);
    emit(video, "tawnyqualitychange", qualityState(video));
    return true;
  }

  function stepUp(video, runtime) {
    const heights = availableHeights(runtime);
    const top = startingHeight(heights, autoCeiling());
    const next = higherHeight(heights, runtime.autoHeight, top);
    const variant = next ? pickVariant(runtime, next) : null;
    if (!variant) return false;
    recordTransportEvent({ phase: "quality-up", from: runtime.autoHeight, to: next });
    runtime.autoHeight = next;
    runtime.stepped = next < top;
    runtime.player.selectVariantTrack(variant, true, CLIMB_KEEP_SECONDS);
    emit(video, "tawnyqualitychange", qualityState(video));
    return true;
  }

  // Polled rather than driven by `waiting`: a stall that begins during the
  // grace (the first picture still loading) fires no second event once the
  // grace is over, and would have been waited out forever.
  function watchStalls(video, runtime) {
    if (runtime.stallWatch) return;
    const watch = new AbortController();
    runtime.stallWatch = watch;
    const signal = watch.signal;
    let quietUntil = Date.now() + STALL_START_GRACE_MS;
    let stalledSince = 0;
    const recent = [];
    // `getVideoPlaybackQuality` counts since the element loaded; differences
    // between samples give the share dropped lately.
    const frames = [];
    // Where the clock last moved. Android's WebView can report
    // HAVE_ENOUGH_DATA while playback stands still: a segment that YouTube
    // trickled through at a tenth of its bitrate froze a phone for three
    // minutes at readyState 4, and a check on readyState alone never saw it.
    let lastTime = video.currentTime;
    let movedAt = Date.now();
    // Steps down taken in one stall without the clock moving since, and
    // whether that stall has had its reload. A phone resuming a video paused
    // for an hour froze with data buffered and stepped from 1080p to 144p, a
    // rung every five seconds, each switch cancelling the requests the last
    // had made; only reloading the source got it playing again.
    let stuckSteps = 0;
    let reloaded = false;
    // Time played since the last trouble, and when the last climb was.
    let smoothFor = 0;
    let checkedAt = Date.now();
    let climbedAt = 0;
    const watchedId = runtime.options?.videoId || "";
    const lower = () => {
      const now = Date.now();
      smoothFor = 0;
      if (climbedAt && now - climbedAt < CLIMB_PROBATION_MS) {
        const waited = climbWaits.get(watchedId) || CLIMB_AFTER_MS;
        climbWaits.set(watchedId, Math.min(waited * 2, CLIMB_LIMIT_MS));
      }
      climbedAt = 0;
      return stepDown(video, runtime);
    };
    // Whether the buffer ran down by itself: not after a seek, nor after a
    // change of track that emptied it on purpose.
    const runningLow = (now) => {
      const ahead = bufferedAhead(video);
      if (ahead >= FULL_BUFFER_SECONDS) runtime.wasFull = true;
      return (
        runtime.wasFull &&
        ahead < LOW_BUFFER_SECONDS &&
        now >= quietUntil &&
        !video.paused &&
        !video.seeking &&
        document.visibilityState === "visible" &&
        // The end of the video empties it too.
        video.duration - video.currentTime > ahead + 2 &&
        canRefresh(runtime.options || {})
      );
    };
    const reloadInPlace = () => {
      stalledSince = 0;
      if (reloaded) return;
      reloaded = true;
      recordTransportEvent({
        phase: "stall-reload",
        position: playbackPosition(video),
        height: runtime.autoHeight,
      });
      // The transport's own recovery: a renewed session, loaded where the
      // clock stands.
      video.dispatchEvent(new Event("error"));
    };
    const settle = () => {
      quietUntil = Date.now() + STALL_GRACE_MS;
      runtime.wasFull = false;
      stalledSince = 0;
      frames.length = 0;
      movedAt = Date.now();
    };
    video.addEventListener("seeking", settle, { signal });
    const check = () => {
      const chosen = runtime.manualQuality != null;
      if (runtime.cancelled || (!chosen && !runtime.autoHeight)) return;
      const now = Date.now();
      const elapsed = now - checkedAt;
      checkedAt = now;
      if (!video.paused && video.currentTime > lastTime + 0.2) {
        stuckSteps = 0;
        reloaded = false;
      }
      if (video.currentTime !== lastTime || video.paused) {
        lastTime = video.currentTime;
        movedAt = now;
      }
      // A seek still waiting for its data once the seek's grace is over is
      // as stuck as any stall: resuming a video at 2:03 on a slow connection
      // sat "seeking" for two minutes, and was never stepped down.
      const stuck =
        !video.paused &&
        !video.ended &&
        (video.readyState < HTMLMediaElement.HAVE_FUTURE_DATA ||
          now - movedAt >= CLOCK_STOPPED_MS) &&
        now >= quietUntil;
      if (!stuck && !runtime.recovering && runningLow(now)) {
        runtime.wasFull = false;
        recordTransportEvent({
          phase: "running-low",
          position: playbackPosition(video),
          height: runtime.manualQuality ?? runtime.autoHeight,
        });
        video.dispatchEvent(new Event("error"));
        return;
      }
      if (chosen) {
        stalledSince = stuck ? stalledSince || now : 0;
        if (stuck && now - stalledSince >= CHOSEN_STALL_RELOAD_MS) reloadInPlace();
        return;
      }
      if (!stuck && droppingFrames(now)) {
        recent.length = 0;
        if (lower()) settle();
        return;
      }
      // Behind a dark screen a better picture is only more data.
      const watched = !video.paused && !pictureUnseen(document);
      if (stuck) smoothFor = 0;
      else if (watched) smoothFor += elapsed;
      if (
        watched &&
        smoothFor >= (climbWaits.get(watchedId) || CLIMB_AFTER_MS) &&
        now >= quietUntil &&
        bufferedAhead(video) >= CLIMB_BUFFER_SECONDS
      ) {
        smoothFor = 0;
        if (stepUp(video, runtime)) {
          climbedAt = now;
          settle();
          return;
        }
      }
      if (stuck) {
        stalledSince ||= now;
        if (now - stalledSince < STALL_STEP_MS) return;
      } else {
        // A stall that ended: two of them close together also step down.
        if (stalledSince) {
          while (recent.length && now - recent[0] > STALL_REPEAT_WINDOW_MS) recent.shift();
          recent.push(now);
          stalledSince = 0;
        }
        if (recent.length < 2) return;
      }
      recent.length = 0;
      if (stuck) {
        if (stuckSteps < STUCK_STEPS_BEFORE_RELOAD && lower()) {
          stuckSteps += 1;
          settle();
        } else {
          reloadInPlace();
        }
        return;
      }
      if (lower()) settle();
      else stalledSince = 0;
    };
    // Only while the picture is playing where someone can see it, and outside
    // a load's, seek's or switch's grace: a hidden page and a buffer being
    // replaced both drop frames that say nothing about the decoder.
    const droppingFrames = (now) => {
      const playing =
        !video.paused &&
        !video.ended &&
        !video.seeking &&
        now >= quietUntil &&
        !pictureUnseen(document) &&
        typeof video.getVideoPlaybackQuality === "function";
      if (!playing) {
        frames.length = 0;
        return false;
      }
      const quality = video.getVideoPlaybackQuality();
      frames.push({
        at: now,
        total: quality.totalVideoFrames || 0,
        dropped: quality.droppedVideoFrames || 0,
      });
      while (frames.length && now - frames[0].at > DROP_WINDOW_MS) frames.shift();
      const first = frames[0];
      const last = frames.at(-1);
      const total = last.total - first.total;
      const dropped = last.dropped - first.dropped;
      if (now - first.at < DROP_WINDOW_MS - STALL_POLL_MS || total < DROP_MIN_FRAMES) return false;
      if (dropped / total < DROP_SHARE) return false;
      // Nearly every frame dropped is no picture on screen at all, not a
      // decoder falling behind. A OnePlus with the screen off or on its home
      // screen keeps the page visible and focused, so nothing above sees
      // that, and it dropped 96 frames of 96: each screen-off stepped a rung
      // down and emptied the buffer, a stop and start every time.
      if (dropped / total >= UNSEEN_DROP_SHARE) return false;
      // At the bottom rung there is nowhere to go, and logging every poll
      // there pushed everything else out of the event log.
      if (lowerHeight(availableHeights(runtime), runtime.autoHeight) == null) return false;
      recordTransportEvent({ phase: "frames-dropped", height: runtime.autoHeight, dropped, total });
      return true;
    };
    const timer = setInterval(check, STALL_POLL_MS);
    signal.addEventListener("abort", () => clearInterval(timer), { once: true });
  }

  if (window.shaka) window.shaka.polyfill.installAll();
  window.TawnyTransport = {
    attach,
    detach,
    continueHidden,
    rememberedPosition(videoId) {
      return resumePositions.get(videoId) || 0;
    },
    buildDashManifest: generatedDash,
    events: transportEvents,
    // For the player controls, so their recoveries land in the same log.
    record: recordTransportEvent,
    normalizePlaybackSession,
    normalizePlaybackUrl,
    nativeSessionRefresher,
    playbackServerBase,
    qualityState,
    autoCeiling,
    startingHeight,
    lowerHeight,
    restoresRefresh,
    audioTrackState,
    setAudioTrack,
    setQuality,
    transportKind,
  };
})();
