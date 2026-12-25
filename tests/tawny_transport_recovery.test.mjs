import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const transportScript = readFileSync(
  new URL("../assets/tawny_transport.js", import.meta.url),
  "utf8",
);

class Events {
  listeners = new Map();

  addEventListener(name, handler, options) {
    const listeners = this.listeners.get(name) || [];
    listeners.push({ handler, once: options?.once, capture: options === true || options?.capture });
    this.listeners.set(name, listeners);
  }

  removeEventListener(name, handler) {
    this.listeners.set(
      name,
      (this.listeners.get(name) || []).filter((listener) => listener.handler !== handler),
    );
  }

  // Capture listeners first, as Chromium runs them at the target, and
  // `stopImmediatePropagation` honoured: the transport relies on both to keep
  // errors it is handling from the player's own `onerror`.
  dispatchEvent(event) {
    let stopped = false;
    const stop = event.stopImmediatePropagation;
    event.stopImmediatePropagation = () => {
      stopped = true;
      stop?.call(event);
    };
    const listeners = [...(this.listeners.get(event.type) || [])].sort(
      (left, right) => Number(Boolean(right.capture)) - Number(Boolean(left.capture)),
    );
    for (const listener of listeners) {
      if (stopped) break;
      if (listener.once) this.removeEventListener(event.type, listener.handler);
      listener.handler(event);
    }
  }
}

function session(label = "original") {
  return {
    primary: {
      protocol: "Dash",
      tracks: ["Video", "Audio"].map((kind) => ({
        kind,
        url: `https://media.example/${label}/${kind}`,
        mime_type:
          kind === "Video" ? 'video/mp4; codecs="avc1.64002a"' : 'audio/mp4; codecs="mp4a.40.2"',
        bitrate: 128_000,
        duration_ms: 6_000_000,
        init_range: { start: 0, end: 10 },
        index_range: { start: 11, end: 20 },
      })),
    },
    alternatives: [],
  };
}

function harness(fetch, userAgent = "") {
  const document = Object.assign(new Events(), { visibilityState: "visible" });
  const video = Object.assign(new Events(), {
    currentTime: 120,
    duration: 6000,
    paused: true,
    autoplay: true,
    isConnected: true,
    play() {
      this.paused = false;
      return Promise.resolve();
    },
    pause() {
      this.paused = true;
    },
  });
  const players = [];
  // A clock the tests move, and the intervals the transport starts, so a
  // test can run its stall check at a moment of its choosing.
  const clock = { now: 1_000_000 };
  const intervals = [];
  class FakeDate extends Date {
    static now() {
      return clock.now;
    }
  }
  // Lets a test act while a Shaka load is still in flight.
  const hooks = { load: null };
  const manifests = new Map();
  const delays = [];
  // What the harness answers with; `onDelay`, set by a test, runs whenever
  // the transport waits.
  const handle = { onDelay: null };
  class Player extends Events {
    static isBrowserSupported = () => true;
    constructor() {
      super();
      players.push(this);
    }
    configuration = {};
    variants = [];
    selections = [];
    configure(config) {
      Object.assign(this.configuration, config);
    }
    getNetworkingEngine = () => ({ registerRequestFilter() {}, registerResponseFilter() {} });
    attach = async () => {};
    load = async (uri, start) => {
      this.configurationAtLoad = structuredClone(this.configuration);
      this.manifest = manifests.has(uri) ? await manifests.get(uri).text() : uri;
      await hooks.load?.();
      video.currentTime = start;
    };
    getVariantTracks = () => this.variants;
    selectVariantTrack = (...args) => this.selections.push(args);
    retryStreaming = () => true;
    destroy = async () => {
      this.destroyed = true;
      video.paused = true;
    };
  }
  const window = {
    navigator: { userAgent },
    shaka: {
      Player,
      polyfill: { installAll() {} },
      util: { Error: { Severity: { CRITICAL: 2 }, Category: { NETWORK: 1 } } },
    },
  };
  vm.runInNewContext(transportScript, {
    window,
    document,
    fetch,
    Blob,
    AbortSignal,
    AbortController,
    URL: {
      createObjectURL(blob) {
        const uri = `blob:${manifests.size}`;
        manifests.set(uri, blob);
        return uri;
      },
      revokeObjectURL() {},
    },
    Event: class {
      constructor(type) {
        this.type = type;
      }
      stopImmediatePropagation() {}
    },
    CustomEvent: class {
      constructor(type, { detail } = {}) {
        this.type = type;
        this.detail = detail;
      }
    },
    clearTimeout() {},
    setInterval(callback) {
      intervals.push(callback);
      return intervals.length;
    },
    clearInterval() {},
    Date: FakeDate,
    HTMLMediaElement: { HAVE_METADATA: 1, HAVE_CURRENT_DATA: 2, HAVE_FUTURE_DATA: 3 },
    setTimeout(resolve, delay) {
      delays.push(delay);
      handle.onDelay?.();
      resolve();
    },
  });
  const transport = window.TawnyTransport;
  const fail = () => video.dispatchEvent({ type: "error", stopImmediatePropagation() {} });
  const visible = () => {
    document.visibilityState = "visible";
    document.dispatchEvent({ type: "visibilitychange" });
  };
  const settle = async (turns = 20) => {
    for (let i = 0; i < turns; i++) await new Promise(setImmediate);
  };
  return Object.assign(handle, {
    window,
    document,
    video,
    players,
    hooks,
    delays,
    transport,
    fail,
    visible,
    settle,
    clock,
    intervals,
  });
}

test("live HLS prefers the HD audio ladder before loading on every platform", async () => {
  for (const userAgent of ["Chrome", "Android", "iPhone"]) {
    const h = harness(undefined, userAgent);
    await h.transport.attach(
      h.video,
      {
        primary: {
          protocol: "Hls",
          url: "https://media.example/live.m3u8",
          mime_type: "application/vnd.apple.mpegurl",
        },
      },
      { preferredAudioLanguage: "es" },
    );
    const config = h.players[0].configurationAtLoad;
    assert.deepEqual(Array.from(config.preferredAudioCodecs), ["mp4a.40.2", "mp4a", "opus"]);
    assert.equal(config.preferredAudioLanguage, "es");
    assert.equal(config.manifest.hls.sequenceMode, false);
    assert.equal(config.abr.enabled, true);
    await h.transport.detach(h.video);
  }
});

test("on-demand playback keeps its platform codec preferences", async () => {
  for (const [userAgent, expected] of [
    ["Chrome", ["opus", "mp4a"]],
    ["Android", ["mp4a", "opus"]],
  ]) {
    const h = harness(undefined, userAgent);
    await h.transport.attach(h.video, session());
    assert.deepEqual(Array.from(h.players[0].configurationAtLoad.preferredAudioCodecs), expected);
    await h.transport.detach(h.video);
  }
});

test("an audio language is selected only when it changes what plays", async () => {
  const h = harness();
  await h.transport.attach(h.video, session());
  const player = h.players[0];
  const languages = [];
  player.selectAudioLanguage = (language) => languages.push(language);
  // YouTube's HLS: one undetermined track. Asking it for English again and
  // again emptied the buffers on each pass and stalled the first frame.
  player.variants = [{ id: 1, height: 1080, audioId: 1, language: "und", active: true }];
  assert.equal(h.transport.setAudioTrack(h.video, "en"), false);
  assert.equal(h.transport.setAudioTrack(h.video, "und"), true);
  assert.deepEqual(languages, []);
  // A dubbed DASH session: the playing language is a no-op, another one switches.
  player.variants = [
    { id: 2, height: 1080, audioId: 2, language: "en-US", active: true },
    { id: 3, height: 1080, audioId: 3, language: "es" },
  ];
  assert.equal(h.transport.setAudioTrack(h.video, "en"), true);
  assert.deepEqual(languages, []);
  assert.equal(h.transport.setAudioTrack(h.video, "es"), true);
  assert.deepEqual(languages, ["es"]);
  await h.transport.detach(h.video);
});

test("quality switching retains audio identity and language before considering bitrate", async () => {
  const h = harness();
  await h.transport.attach(h.video, session());
  const player = h.players[0];
  const active = { id: 1, height: 240, audioId: 9, language: "en", active: true };
  const preferred = { id: 2, height: 1080, audioId: 9, language: "en", bandwidth: 3_000_000 };
  player.variants = [
    active,
    preferred,
    { id: 3, height: 1080, audioId: 10, language: "en", bandwidth: 4_000_000 },
    { id: 4, height: 1080, audioId: 11, language: "es", bandwidth: 5_000_000 },
    {
      id: 5,
      height: 1080,
      audioId: 9,
      language: "en",
      bandwidth: 6_000_000,
      allowedByKeySystem: false,
    },
  ];
  assert.equal(h.transport.setQuality(h.video, 1080), true);
  assert.equal(player.selections[0][0], preferred);
  assert.equal(player.selections[0][1], true);
  assert.equal(player.configuration.abr.enabled, false);
  assert.equal(h.transport.qualityState(h.video).selectedHeight, 1080);
  assert.equal(h.transport.setQuality(h.video, 2160), false);
  assert.equal(player.selections.length, 1);
  // Auto is the player's own pick, not Shaka's ABR: the best picture up to
  // the screen's, here 1080p, keeping the audio that was playing.
  assert.equal(h.transport.setQuality(h.video, null), true);
  assert.equal(player.configuration.abr.enabled, false);
  assert.equal(player.selections.at(-1)[0], preferred);
  assert.equal(h.transport.qualityState(h.video).auto, true);

  // The low-only HE-AAC track still has a path to HD when no variant there
  // carries its audio id, while retaining the selected language.
  active.audioId = 3;
  assert.equal(h.transport.setQuality(h.video, 1080), true);
  assert.equal(player.selections.at(-1)[0].id, 3);
  await h.transport.detach(h.video);
});

test("a failed stream renews as audio while hidden and restores the latest session at its position", async () => {
  let requests = 0;
  const h = harness(async () => ({ ok: true, json: async () => session(`renewed-${++requests}`) }));
  await h.transport.attach(h.video, session(), { videoId: "video", refreshUrl: "/renew" });
  assert.match(h.players[0].manifest, /contentType="video"/);

  h.document.visibilityState = "hidden";
  h.video.currentTime = 175;
  h.fail();
  await h.settle();
  assert.equal(h.players.length, 2);
  assert.doesNotMatch(h.players[1].manifest, /contentType="video"/);
  assert.match(h.players[1].manifest, /renewed-1\/Audio/);
  assert.equal(h.video.currentTime, 175);

  h.video.currentTime = 210;
  h.video.dispatchEvent({ type: "timeupdate" });
  h.fail();
  await h.settle();
  assert.equal(h.document.listeners.get("visibilitychange").length, 1);
  assert.doesNotMatch(h.players[2].manifest, /contentType="video"/);
  h.video.currentTime = 225;
  h.visible();
  await h.settle();
  assert.match(h.players[3].manifest, /contentType="video"/);
  assert.match(h.players[3].manifest, /renewed-2\/Video/);
  assert.equal(h.video.currentTime, 225);
  assert.equal(h.document.listeners.get("visibilitychange").length, 0);
  await h.transport.detach(h.video);
});

test("playback refused on a hidden page carries on as audio and gets its picture back", async () => {
  const h = harness();
  await h.transport.attach(h.video, session(), { videoId: "video" });
  assert.equal(h.transport.continueHidden(h.video), false, "a visible page is left alone");
  // Stalled when the screen went off, then paused by Chrome once data came.
  h.document.visibilityState = "hidden";
  h.video.currentTime = 123;
  h.video.pause();
  assert.equal(h.transport.continueHidden(h.video), true);
  await h.settle();
  assert.equal(h.players.length, 2);
  assert.doesNotMatch(h.players[1].manifest, /contentType="video"/);
  assert.equal(h.video.currentTime, 123);
  assert.equal(h.video.paused, false);
  assert.equal(h.transport.continueHidden(h.video), false, "audio already plays hidden");
  h.video.currentTime = 180;
  h.visible();
  await h.settle();
  assert.match(h.players[2].manifest, /contentType="video"/);
  assert.equal(h.video.currentTime, 180);
  await h.transport.detach(h.video);
});

test("renewal retries a connection failure and a temporary server error without dropping the runtime", async () => {
  let requests = 0;
  let h;
  h = harness(async () => {
    assert.equal(h.players[0].destroyed, undefined);
    requests++;
    if (requests === 1) throw new TypeError("Failed to fetch");
    if (requests === 2) return { ok: false, status: 503 };
    h.video.currentTime = 135;
    return { ok: true, json: async () => session("reconnected") };
  });
  await h.transport.attach(h.video, session(), { refreshUrl: "/renew" });
  h.fail();
  await h.settle();
  assert.equal(requests, 3);
  assert.deepEqual(h.delays, [1000, 2000]);
  assert.match(h.players[1].manifest, /reconnected/);
  assert.equal(h.video.currentTime, 135);
  await h.transport.detach(h.video);
});

test("permanent renewal errors fail once and temporary failures have a bounded retry budget", async () => {
  for (const status of [401, 404, 503]) {
    let requests = 0;
    let exhausted = 0;
    const h = harness(async () => {
      requests++;
      return { ok: false, status };
    });
    h.video.addEventListener("tawnytransportexhausted", () => exhausted++);
    await h.transport.attach(h.video, session(), { refreshUrl: "/renew" });
    h.fail();
    await h.settle();
    assert.equal(requests, status === 503 ? 3 : 1);
    assert.equal(exhausted, 1);
    await h.transport.detach(h.video);
  }
});

test("an interrupted renewal response body is retried", async () => {
  let requests = 0;
  const h = harness(async () => ({
    ok: true,
    status: 200,
    json: async () => {
      if (++requests === 1) throw new TypeError("Connection closed while reading response");
      return session("complete");
    },
  }));
  await h.transport.attach(h.video, session(), { refreshUrl: "/renew" });
  h.fail();
  await h.settle();
  assert.equal(requests, 2);
  assert.match(h.players[1].manifest, /complete/);
  await h.transport.detach(h.video);
});

test("native renewal uses the authenticated resolver channel and disposes it with the player", async () => {
  const h = harness(() => assert.fail("Native renewal must not fetch from the WebView"));
  const messages = [];
  let answers = 0;
  const refreshSession = h.transport.nativeSessionRefresher(
    h.video,
    (message) => messages.push(message),
    async () => {
      if (++answers === 1) return { error: "Connection interrupted", retryable: true };
      return { session: session("authenticated") };
    },
  );
  await h.transport.attach(h.video, session(), { refreshSession });
  const generation = h.video.__tawnyGeneration;
  h.fail();
  await h.settle();
  assert.deepEqual(messages, ["refresh", "refresh"]);
  assert.equal(h.video.__tawnyGeneration, generation);
  assert.match(h.players[1].manifest, /authenticated/);
  await h.transport.detach(h.video);
  await refreshSession.closed;
  assert.deepEqual(messages, ["refresh", "refresh", "detached"]);
  assert.equal(h.video.__tawnyDisposeRefreshBridge, null);
  await assert.rejects(refreshSession(), /Playback changed/);
});

test("replacing a native refresh channel disposes the old one and permanent resolver errors are not retried", async () => {
  const h = harness();
  const messages = [];
  h.transport.nativeSessionRefresher(
    h.video,
    (message) => messages.push(`old:${message}`),
    async () => ({}),
  );
  const refreshSession = h.transport.nativeSessionRefresher(
    h.video,
    (message) => messages.push(`new:${message}`),
    async () => ({ error: "Video unavailable", retryable: false }),
  );
  let exhausted = 0;
  h.video.addEventListener("tawnytransportexhausted", () => exhausted++);
  await h.transport.attach(h.video, session(), { refreshSession });
  h.fail();
  await h.settle();
  assert.deepEqual(messages, ["old:detached", "new:refresh"]);
  assert.equal(exhausted, 1);
  await h.transport.detach(h.video);
  assert.deepEqual(messages, ["old:detached", "new:refresh", "new:detached"]);
});

test("detaching during native renewal keeps the reply channel alive until its stale answer is consumed", async () => {
  const h = harness();
  let answer;
  const messages = [];
  const refresh = h.transport.nativeSessionRefresher(
    h.video,
    (message) => messages.push(message),
    () =>
      new Promise((resolve) => {
        answer = resolve;
      }),
  );
  let closed = false;
  refresh.closed.then(() => {
    closed = true;
  });
  const pending = refresh();
  await h.transport.detach(h.video);
  await h.settle();
  assert.equal(closed, false);
  assert.deepEqual(messages, ["refresh", "detached"]);
  answer({ session: session("stale") });
  await assert.rejects(pending, /Playback changed/);
  await refresh.closed;
  assert.equal(closed, true);
});

test("a renewal finishing after detach cannot load or report errors for the old video", async () => {
  for (const succeeds of [true, false]) {
    let finish;
    let exhausted = 0;
    let requests = 0;
    const h = harness(() => {
      requests++;
      return new Promise((resolve, reject) => {
        finish = succeeds ? resolve : reject;
      });
    });
    h.video.addEventListener("tawnytransportexhausted", () => exhausted++);
    await h.transport.attach(h.video, session(), { refreshUrl: "/renew" });
    h.document.visibilityState = "hidden";
    h.fail();
    await h.transport.detach(h.video);
    finish(succeeds ? { ok: true, json: async () => session("stale") } : new TypeError("Offline"));
    await h.settle();
    assert.equal(h.players.length, 1);
    assert.equal(requests, 1);
    assert.equal(exhausted, 0);
  }
});

test("hidden attachment cleans up restoration on detach and respects explicit audio-only playback", async () => {
  for (const audioOnly of [false, true]) {
    const h = harness();
    h.document.visibilityState = "hidden";
    await h.transport.attach(h.video, session(), { audioOnly });
    assert.doesNotMatch(h.players[0].manifest, /contentType="video"/);
    await h.transport.detach(h.video);
    h.visible();
    await h.settle();
    assert.equal(h.players.length, 1);
    assert.equal(h.document.listeners.get("visibilitychange")?.length || 0, 0);
  }
});

test("a player closed while its stream loads never starts playing", async () => {
  const h = harness();
  const withFallback = session();
  withFallback.alternatives = [session("fallback").primary];
  h.hooks.load = () => {
    h.video.isConnected = false;
  };
  await assert.rejects(h.transport.attach(h.video, withFallback), /Playback changed/);
  assert.equal(h.video.paused, true);
  assert.equal(h.players.length, 1, "the fallback source is not tried for a closed player");
  assert.equal(h.players[0].destroyed, true);
});

test("a stream that fails while paused renews without starting to play", async () => {
  const h = harness(async () => ({ ok: true, json: async () => session("renewed") }));
  await h.transport.attach(h.video, session(), { refreshUrl: "/renew" });
  h.video.pause();
  // Another device's position moved the paused player; the expired stream
  // fails on that seek.
  h.video.currentTime = 300;
  h.fail();
  await h.settle();
  assert.equal(h.players.length, 2);
  assert.match(h.players[1].manifest, /renewed/);
  assert.equal(h.video.currentTime, 300);
  assert.equal(h.video.paused, true);
  assert.equal(h.video.autoplay, false, "autoplay would start the new source by itself");
  await h.transport.detach(h.video);
});

test("a second track failing while the session renews is not the player's error", async () => {
  // A dead session refuses audio and video a few milliseconds apart. The
  // second refusal reached the player's own `onerror`, which remounted the
  // element on the dead session at the last saved position: a loop.
  let answer;
  let requests = 0;
  const h = harness(() => {
    requests++;
    return new Promise((resolve) => {
      answer = resolve;
    });
  });
  await h.transport.attach(h.video, session(), { refreshUrl: "/renew" });
  let playerErrors = 0;
  h.video.addEventListener("error", () => playerErrors++);
  h.fail();
  h.fail();
  await h.settle();
  assert.equal(requests, 1);
  assert.equal(playerErrors, 0);
  answer({ ok: true, json: async () => session("renewed") });
  await h.settle();
  assert.equal(h.players.length, 2);
  assert.match(h.players[1].manifest, /renewed/);
  assert.equal(playerErrors, 0);
  await h.transport.detach(h.video);
});

test("a renewal that fails reaches the player once", async () => {
  let playerErrors = 0;
  const h = harness(async () => ({ ok: false, status: 404 }));
  await h.transport.attach(h.video, session(), { refreshUrl: "/renew" });
  h.video.addEventListener("error", () => playerErrors++);
  h.fail();
  h.fail();
  await h.settle();
  assert.equal(playerErrors, 1);
  await h.transport.detach(h.video);
});

test("a stream that fails while playing renews and carries on playing", async () => {
  const h = harness(async () => ({ ok: true, json: async () => session("renewed") }));
  await h.transport.attach(h.video, session(), { refreshUrl: "/renew" });
  assert.equal(h.video.paused, false);
  h.fail();
  await h.settle();
  assert.equal(h.players.length, 2);
  assert.equal(h.video.paused, false);
  await h.transport.detach(h.video);
});

test("an attach asked to start paused loads without playing", async () => {
  const h = harness();
  await h.transport.attach(h.video, session(), { startPaused: true });
  assert.equal(h.players.length, 1);
  assert.equal(h.video.paused, true);
});

test("a stream that fails after seeking back recovers where the viewer went, not where it resumed", async () => {
  const h = harness(async () => ({ ok: true, json: async () => session("renewed") }));
  await h.transport.attach(h.video, session(), {
    videoId: "video",
    refreshUrl: "/renew",
    startTime: 600,
  });
  assert.equal(h.video.currentTime, 600);
  // Back to an earlier part: outside the buffer, which is where an expired or
  // flaky stream fails.
  h.video.currentTime = 120;
  h.video.dispatchEvent({ type: "timeupdate" });
  h.fail();
  await h.settle();
  assert.equal(h.players.length, 2);
  assert.equal(h.video.currentTime, 120);

  // And again from the renewed stream.
  h.video.currentTime = 30;
  h.fail();
  await h.settle();
  assert.equal(h.video.currentTime, 30);
  await h.transport.detach(h.video);
});

test("a renewed stream keeps the audio language that was playing", async () => {
  const h = harness(async () => ({ ok: true, json: async () => session("renewed") }));
  await h.transport.attach(h.video, session(), {
    videoId: "video",
    refreshUrl: "/renew",
    preferredAudioLanguage: "en",
  });
  // No English on offer, so the stream's own choice was playing: the original
  // Spanish. A renewal that asked for English again could land on any dub.
  h.players[0].variants = [
    { id: 1, language: "es", active: true },
    { id: 2, language: "de", active: false },
  ];
  h.fail();
  await h.settle();
  assert.equal(h.players.length, 2);
  assert.equal(h.players[1].configurationAtLoad.preferredAudioLanguage, "es");
  await h.transport.detach(h.video);
});

test("a renewed stream keeps the speed chosen since the video opened", async () => {
  const h = harness(async () => ({ ok: true, json: async () => session("renewed") }));
  await h.transport.attach(h.video, session(), {
    videoId: "video",
    refreshUrl: "/renew",
    playbackRate: 1,
  });
  // As the controls set it. Shaka holds the rate at zero while it buffers,
  // which is when a stream usually fails.
  h.video.defaultPlaybackRate = 1.25;
  h.video.playbackRate = 0;
  h.fail();
  await h.settle();
  assert.equal(h.players.length, 2);
  assert.equal(h.video.playbackRate, 1.25);
  assert.equal(h.video.defaultPlaybackRate, 1.25);
  await h.transport.detach(h.video);
});

test("a new video plays at its own speed, not the last video's", async () => {
  const h = harness();
  await h.transport.attach(h.video, session(), { videoId: "first", playbackRate: 1 });
  h.video.defaultPlaybackRate = 2;
  await h.transport.attach(h.video, session("second"), { videoId: "second", playbackRate: 1.5 });
  assert.equal(h.video.playbackRate, 1.5);
  await h.transport.detach(h.video);
});

test("a new video starts from the settings' language, not the last video's", async () => {
  const h = harness();
  await h.transport.attach(h.video, session(), {
    videoId: "first",
    preferredAudioLanguage: "en",
  });
  h.players[0].variants = [{ id: 1, language: "es", active: true }];
  await h.transport.attach(h.video, session("second"), {
    videoId: "second",
    preferredAudioLanguage: "en",
  });
  assert.equal(h.players.at(-1).configurationAtLoad.preferredAudioLanguage, "en");
  await h.transport.detach(h.video);
});

test("auto quality starts at the best picture up to the screen's, not where ABR guessed", async () => {
  const h = harness();
  h.hooks.load = () => {
    h.players.at(-1).variants = [
      {
        id: 1,
        width: 640,
        height: 360,
        audioId: 1,
        language: "en",
        bandwidth: 500_000,
        active: true,
      },
      { id: 2, width: 1920, height: 1080, audioId: 1, language: "en", bandwidth: 4_000_000 },
      { id: 3, width: 3840, height: 2160, audioId: 1, language: "en", bandwidth: 16_000_000 },
    ];
  };
  await h.transport.attach(h.video, session(), { videoId: "video" });
  const player = h.players[0];
  assert.equal(player.selections[0][0].id, 2);
  // Not clearing the buffer: right after a load with a start time, that left
  // HLS stuck at 0 with nothing buffered.
  assert.equal(player.selections[0][1], false);
  assert.equal(player.configuration.abr.enabled, false);
  const state = h.transport.qualityState(h.video);
  assert.equal(state.auto, true);
  await h.transport.detach(h.video);
});

test("auto quality's heights: start under the ceiling, step down one rung at a time", () => {
  const { transport } = harness();
  const heights = [2160, 1440, 1080, 720, 480];
  assert.equal(transport.startingHeight(heights, 1080), 1080);
  assert.equal(transport.startingHeight([2160, 1440], 1080), 1440);
  assert.equal(transport.startingHeight([], 1080), null);
  assert.equal(transport.lowerHeight(heights, 1080), 720);
  assert.equal(transport.lowerHeight(heights, 480), null);
  // A phone's 1080-wide screen, a 1440p monitor, and a small window all start
  // at 1080p or better; nothing starts past 4K.
  assert.equal(transport.autoCeiling({ width: 412, height: 915 }, 2.625), 1082);
  assert.equal(transport.autoCeiling({ width: 2560, height: 1440 }, 1), 1440);
  assert.equal(transport.autoCeiling({ width: 800, height: 600 }, 1), 1080);
  assert.equal(transport.autoCeiling({ width: 3840, height: 2160 }, 2), 2160);
});

test("auto quality steps down a rung when playback stalls, and not during the first load", async () => {
  const h = harness();
  const variants = [
    { id: 1, width: 1920, height: 1080, audioId: 1, language: "en", bandwidth: 4_000_000 },
    { id: 2, width: 1280, height: 720, audioId: 1, language: "en", bandwidth: 2_000_000 },
  ];
  h.hooks.load = () => {
    h.players.at(-1).variants = variants;
  };
  await h.transport.attach(h.video, session(), { videoId: "video" });
  const player = h.players[0];
  assert.equal(player.selections.at(-1)[0].id, 1);
  const tick = () => {
    for (const check of h.intervals) check();
  };
  // Stuck, but still within the first load's grace: left alone.
  h.video.paused = false;
  h.video.seeking = false;
  h.video.readyState = 1;
  h.clock.now += 2_000;
  tick();
  h.clock.now += 2_000;
  tick();
  assert.equal(player.selections.length, 1);
  // Past it, and stuck long enough: down to 720p, clearing the buffer.
  h.clock.now += 3_000;
  tick();
  h.clock.now += 2_000;
  tick();
  assert.equal(player.selections.length, 2);
  assert.equal(player.selections[1][0].id, 2);
  assert.equal(player.selections[1][1], true);
  assert.ok(h.transport.events.some((event) => event.phase === "quality-down" && event.to === 720));
  // A choice by hand is never second-guessed.
  h.transport.setQuality(h.video, 1080);
  h.clock.now += 20_000;
  tick();
  h.clock.now += 5_000;
  tick();
  assert.equal(player.selections.at(-1)[0].id, 1);
  await h.transport.detach(h.video);
});

test("auto quality steps down when the clock stops, even at readyState 4", async () => {
  // Android's WebView reported HAVE_ENOUGH_DATA through a three-minute freeze
  // on a segment YouTube trickled through.
  const h = harness();
  h.hooks.load = () => {
    h.players.at(-1).variants = [
      { id: 1, width: 1920, height: 1080, audioId: 1, language: "en", bandwidth: 4_000_000 },
      { id: 2, width: 1280, height: 720, audioId: 1, language: "en", bandwidth: 2_000_000 },
      { id: 3, width: 854, height: 480, audioId: 1, language: "en", bandwidth: 1_000_000 },
    ];
  };
  await h.transport.attach(h.video, session(), { videoId: "video" });
  const player = h.players[0];
  const tick = (ms, advance) => {
    for (let i = 0; i < ms / 500; i++) {
      h.clock.now += 500;
      h.video.currentTime += advance;
      for (const check of h.intervals) check();
    }
  };
  h.video.paused = false;
  h.video.seeking = false;
  h.video.readyState = 4;
  tick(10_000, 0.5);
  assert.equal(player.selections.length, 1, "a moving clock is left alone");
  tick(3_000, 0);
  assert.equal(player.selections.length, 2);
  assert.equal(player.selections[1][0].id, 2);
  // A seek that never gets its data steps down too, once its grace is over.
  h.video.seeking = true;
  h.video.readyState = 1;
  h.video.dispatchEvent({ type: "seeking" });
  tick(2_000, 0);
  assert.equal(player.selections.length, 2, "a seek gets its grace");
  tick(4_000, 0);
  assert.equal(player.selections.length, 3);
  await h.transport.detach(h.video);
});

test("a stall that outlasts two step-downs reloads the source where it stands", async () => {
  // A phone resuming a video paused for an hour froze with data buffered and
  // slid from 1080p to 144p, each switch cancelling the last one's requests.
  const h = harness(async () => ({ ok: true, json: async () => session("renewed") }));
  h.hooks.load = () => {
    h.players.at(-1).variants = [1080, 720, 480, 360].map((height, index) => ({
      id: index + 1,
      width: Math.round((height * 16) / 9),
      height,
      audioId: 1,
      language: "en",
      bandwidth: height * 4000,
    }));
  };
  await h.transport.attach(h.video, session(), { videoId: "video", refreshUrl: "/renew" });
  const player = h.players[0];
  h.video.paused = false;
  h.video.seeking = false;
  h.video.readyState = 4;
  h.video.currentTime = 1161;
  const tick = (ms) => {
    for (let i = 0; i < ms / 500; i++) {
      h.clock.now += 500;
      for (const check of h.intervals) check();
    }
  };
  tick(20_000);
  await h.settle();
  assert.equal(player.selections.length, 3, "two rungs down, no further");
  assert.ok(h.transport.events.some((event) => event.phase === "stall-reload"));
  assert.equal(h.players.length, 2);
  assert.match(h.players[1].manifest, /renewed/);
  assert.equal(h.video.currentTime, 1161);
  await h.transport.detach(h.video);
});

test("auto quality steps down when the decoder drops frames, though nothing stalls", async () => {
  const h = harness();
  h.hooks.load = () => {
    h.players.at(-1).variants = [
      { id: 1, width: 1920, height: 1080, audioId: 1, language: "en", bandwidth: 4_000_000 },
      { id: 2, width: 1280, height: 720, audioId: 1, language: "en", bandwidth: 2_000_000 },
    ];
  };
  const quality = { totalVideoFrames: 0, droppedVideoFrames: 0 };
  h.video.getVideoPlaybackQuality = () => ({ ...quality });
  await h.transport.attach(h.video, session(), { videoId: "video" });
  const player = h.players[0];
  const selected = player.selections.length;
  h.video.paused = false;
  h.video.seeking = false;
  h.video.readyState = 4;
  // 60 frames a second, one in twenty dropped: a decoder that keeps up.
  const play = (seconds, dropShare) => {
    for (let i = 0; i < seconds * 2; i++) {
      h.clock.now += 500;
      h.video.currentTime += 0.5;
      quality.totalVideoFrames += 30;
      quality.droppedVideoFrames += Math.round(30 * dropShare);
      for (const check of h.intervals) check();
    }
  };
  play(7, 0);
  play(6, 0.05);
  assert.equal(player.selections.length, selected);
  // A page in the background drops frames that say nothing about the decoder.
  h.document.visibilityState = "hidden";
  play(6, 0.5);
  assert.equal(player.selections.length, selected);
  h.document.visibilityState = "visible";
  // Nor does the Android app with the screen off or another app in front:
  // the page stays visible there, and only the window's focus says so.
  h.document.documentElement = { dataset: { androidApp: "true" } };
  h.document.hasFocus = () => false;
  play(6, 0.9);
  assert.equal(player.selections.length, selected);
  h.document.hasFocus = () => true;
  // And a OnePlus says neither: there, a page dropping every frame is one
  // nobody can see.
  play(6, 1);
  assert.equal(player.selections.length, selected);
  // Unless the host marks the Activity as in the background, which it does.
  h.document.documentElement.dataset.g3AppBackground = "true";
  play(6, 0.5);
  assert.equal(player.selections.length, selected);
  delete h.document.documentElement.dataset.g3AppBackground;
  // One in three dropped: down a rung, clearing what is buffered ahead.
  play(5, 0.34);
  assert.equal(player.selections.length, selected + 1);
  assert.equal(player.selections.at(-1)[0].id, 2);
  assert.equal(player.selections.at(-1)[1], true);
  assert.ok(h.transport.events.some((event) => event.phase === "frames-dropped"));
  await h.transport.detach(h.video);
});

const LADDER = [1080, 720, 480, 360].map((height, index) => ({
  id: index + 1,
  width: Math.round((height * 16) / 9),
  height,
  audioId: 1,
  language: "en",
  bandwidth: height * 4000,
}));

/// A player on `LADDER` with a full buffer, and a clock to play or freeze it.
async function playing(options = {}) {
  const h = harness(async () => ({ ok: true, json: async () => session("renewed") }));
  h.hooks.load = () => {
    h.players.at(-1).variants = LADDER;
  };
  h.video.buffered = { length: 1, start: () => 0, end: () => h.video.currentTime + 30 };
  await h.transport.attach(h.video, session(), {
    videoId: "video",
    refreshUrl: "/renew",
    ...options,
  });
  h.video.paused = false;
  h.video.seeking = false;
  h.video.readyState = 4;
  const run = (seconds, advance) => {
    for (let i = 0; i < seconds * 2; i++) {
      h.clock.now += 500;
      h.video.currentTime += advance ? 0.5 : 0;
      for (const check of h.intervals) check();
    }
  };
  return Object.assign(h, {
    play: (seconds) => run(seconds, true),
    freeze: (seconds) => run(seconds, false),
  });
}

test("auto quality climbs back once playback has been smooth again", async () => {
  const h = await playing();
  const selected = () => h.players[0].selections.at(-1);
  h.play(20);
  h.freeze(3);
  assert.equal(selected()[0].height, 720);
  h.play(20);
  assert.equal(selected()[0].height, 720, "not at once");
  h.play(10);
  assert.equal(selected()[0].height, 1080);
  // What is already buffered keeps playing while the better picture loads.
  assert.deepEqual([...selected().slice(1)], [true, 10]);
  assert.equal(h.transport.events.at(-1).phase, "quality-up");
  const climbed = h.players[0].selections.length;
  h.play(120);
  assert.equal(h.players[0].selections.length, climbed, "never past the screen's own height");
  await h.transport.detach(h.video);
});

test("a climb that stalls again waits longer before the next", async () => {
  const h = await playing();
  const height = () => h.players[0].selections.at(-1)[0].height;
  h.play(20);
  h.freeze(3);
  h.play(30);
  assert.equal(height(), 1080);
  h.freeze(3);
  assert.equal(height(), 720);
  h.play(30);
  assert.equal(height(), 720);
  h.play(25);
  assert.equal(height(), 1080);
  await h.transport.detach(h.video);
});

test("auto quality does not climb on a thin buffer or behind a dark screen", async () => {
  const h = await playing();
  const height = () => h.players[0].selections.at(-1)[0].height;
  h.play(20);
  h.freeze(3);
  h.video.buffered.end = () => h.video.currentTime + 5;
  h.play(60);
  assert.equal(height(), 720);
  h.document.visibilityState = "hidden";
  h.video.buffered.end = () => h.video.currentTime + 30;
  h.play(60);
  assert.equal(height(), 720);
  h.document.visibilityState = "visible";
  h.play(1);
  assert.equal(height(), 1080);
  await h.transport.detach(h.video);
});

test("a quality picked by hand survives a renewed session, and auto takes it back", async () => {
  const h = await playing();
  h.transport.setQuality(h.video, 480);
  h.fail();
  await h.settle();
  assert.equal(h.players.length, 2);
  assert.equal(h.transport.qualityState(h.video).selectedHeight, 480);
  assert.equal(h.players[1].selections.at(-1)[0].height, 480);
  h.transport.setQuality(h.video, null);
  h.fail();
  await h.settle();
  assert.equal(h.transport.qualityState(h.video).auto, true);
  await h.transport.detach(h.video);
});

test("a stall at a quality picked by hand reloads there rather than stepping down", async () => {
  const h = await playing();
  h.transport.setQuality(h.video, 1080);
  const selected = h.players[0].selections.length;
  h.play(10);
  h.freeze(5);
  assert.equal(h.players.length, 1);
  h.freeze(6);
  await h.settle();
  assert.equal(h.players[0].selections.length, selected);
  assert.equal(h.players.length, 2);
  assert.equal(h.transport.qualityState(h.video).selectedHeight, 1080);
  await h.transport.detach(h.video);
});

/// Shaka's preloading, on the harness's players.
function preloading(h, { fails = false } = {}) {
  const loads = [];
  h.window.shaka.Player.prototype.preload = async function (uri, start) {
    const manager = {
      start,
      waitForFinish: () => (fails ? Promise.reject(new Error("refused")) : Promise.resolve()),
    };
    this.load = async (loaded, at) => {
      loads.push({ loaded, at, wasAt: h.video.currentTime });
      this.variants = LADDER;
    };
    return manager;
  };
  return loads;
}

test("a renewed session loads while the old one plays out its buffer", async () => {
  const h = await playing();
  const loads = preloading(h);
  h.onDelay = () => {
    if (!h.players[0].destroyed) h.video.currentTime += 0.05;
  };
  h.video.currentTime = 100;
  h.fail();
  await h.settle(400);
  assert.equal(loads.length, 1);
  // Loaded eight seconds ahead, and taken up when the playhead got there.
  assert.equal(loads[0].loaded.start, 108);
  assert.ok(Math.abs(loads[0].wasAt - 108) < 0.2, String(loads[0].wasAt));
  assert.equal(h.players[0].destroyed, true);
  assert.ok(h.transport.events.some((event) => event.phase === "handing-over"));
  await h.transport.detach(h.video);
});

test("a replacement that cannot be preloaded, or a clock already stopped, loads plainly", async () => {
  for (const [fails, moves] of [
    [true, true],
    [false, false],
  ]) {
    const h = await playing();
    const loads = preloading(h, { fails });
    h.onDelay = () => {
      if (moves && !h.players[0].destroyed) h.video.currentTime += 0.05;
    };
    h.video.currentTime = 100;
    h.fail();
    await h.settle(400);
    assert.equal(h.transport.events.at(-1).phase, "playing", `fails: ${fails}`);
    assert.equal(h.players[0].destroyed, true);
    // A stopped clock still takes the loaded stream, at once.
    assert.equal(loads.length, fails ? 0 : 1);
    assert.ok(h.video.currentTime < 101, String(h.video.currentTime));
    await h.transport.detach(h.video);
  }
});

test("a refusal from a SABR track renews the session without retrying it first", async () => {
  for (const [protocol, retried] of [
    ["Sabr", 0],
    ["Dash", 1],
  ]) {
    const h = harness(async () => ({ ok: true, json: async () => session("renewed") }));
    const first = session();
    first.primary.protocol = protocol;
    await h.transport.attach(h.video, first, { videoId: "video", refreshUrl: "/renew" });
    h.players[0].dispatchEvent({
      type: "error",
      detail: { severity: 2, category: 1, code: 1001, data: ["https://media.example/a", 403] },
    });
    await h.settle();
    const phases = h.transport.events.map((event) => event.phase);
    assert.equal(phases.filter((phase) => phase === "retrying-stream").length, retried, protocol);
    assert.equal(h.players.length, retried ? 1 : 2, protocol);
    await h.transport.detach(h.video);
  }
});

test("a full buffer that runs dry renews the session before anything stalls", async () => {
  const h = await playing();
  let ahead = 38;
  h.video.buffered.end = () => h.video.currentTime + ahead;
  const drain = (to) => {
    for (; ahead > to; ahead -= 1) h.play(1);
  };
  h.play(10);
  drain(16);
  assert.equal(h.players.length, 1, "a normal dip");
  drain(13);
  await h.settle(60);
  assert.equal(h.players.length, 2);
  assert.match(h.players[1].manifest, /renewed/);
  const phases = h.transport.events.map((event) => event.phase);
  assert.ok(phases.includes("running-low"));
  assert.ok(!phases.includes("quality-down"));
  await h.transport.detach(h.video);
});

test("a buffer that is low for a reason of its own is left alone", async () => {
  for (const reason of ["never full", "seek", "quality", "the end", "paused"]) {
    const h = await playing();
    let ahead = reason === "never full" ? 14 : 38;
    h.video.buffered.end = () => h.video.currentTime + ahead;
    h.play(10);
    if (reason === "seek") h.video.dispatchEvent({ type: "seeking" });
    if (reason === "quality") h.transport.setQuality(h.video, 720);
    if (reason === "the end") h.video.duration = h.video.currentTime + 12;
    if (reason === "paused") h.video.paused = true;
    ahead = 12;
    if (reason === "paused") h.freeze(8);
    else h.play(8);
    await h.settle();
    assert.equal(h.players.length, 1, reason);
    await h.transport.detach(h.video);
  }
});
