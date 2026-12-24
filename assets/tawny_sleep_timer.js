(function () {
  "use strict";

  // Two reasons to stop a video nobody is watching any more:
  //
  // - the sleep timer, which the viewer starts for this sitting and which runs
  //   on the clock, screen on or off;
  // - the screen-off timer, a setting, which counts only while a picture plays
  //   in front with nobody touching anything. A playing picture is what keeps a
  //   screen awake, so pausing it is what lets the device turn its screen off.
  //
  // Kept in the page because the page keeps running while media plays, and
  // because both end in a pause the player has to read as the viewer's.

  /// How long before the pause the player offers to carry on.
  const SLEEP_WARNING_MS = 30_000;
  /// How long the sound takes to fade, inside the warning.
  const SLEEP_FADE_MS = 10_000;
  /// The most one tick adds to the untouched time. A laptop that slept, or a
  /// throttled tab, was not an hour of someone watching.
  const SLEEP_MAX_TICK_MS = 2_000;

  /// The untouched time after one more tick. Leaving the app starts it over:
  /// coming back is a touch in itself. A pause or a stall only holds it, so the
  /// gap between two autoplayed videos does not count as someone being there.
  function nextIdle(idleMs, elapsedMs, sample) {
    if (sample.background) return 0;
    if (!sample.playing || !sample.picture) return idleMs;
    return idleMs + Math.max(0, Math.min(elapsedMs, SLEEP_MAX_TICK_MS));
  }

  /// Which timer ends first, and in how long. `null` when neither runs.
  function nextStop(deadline, now, idleMs, idleLimitMs) {
    const sleep = deadline === null ? null : { reason: "sleep", msLeft: deadline - now };
    const idle = idleLimitMs > 0 ? { reason: "idle", msLeft: idleLimitMs - idleMs } : null;
    if (!sleep || !idle) return sleep || idle;
    return idle.msLeft < sleep.msLeft ? idle : sleep;
  }

  /// The share of the volume left this close to the end. Squared, because
  /// loudness is not heard linearly and a straight line drops off at the end.
  function fadeLevel(msLeft) {
    const left = Math.max(0, Math.min(1, msLeft / SLEEP_FADE_MS));
    return left * left;
  }

  const media = () => document.getElementById("tawny-player-media");
  const stage = () => document.getElementById("tawny-player");

  /// When the sleep timer ends, in epoch milliseconds.
  let deadline = null;
  let idleMs = 0;
  let idleLimitMs = 0;
  let lastTickAt = 0;
  let ticking = null;
  /// The timer whose warning is up.
  let warnedBy = null;
  /// The element being faded, with the volume to give back.
  let faded = null;
  /// Time ran out between two videos: the next one is stopped as it starts.
  let asleep = false;
  let reported = null;
  /// Whether this host marks the page while its app is in the background. One
  /// that does is believed over the window's focus, which an Android WebView
  /// only gets back at the first tap after the screen comes on.
  let markKnown = false;

  function inBackground() {
    if (document.visibilityState !== "visible") return true;
    const marked = document.documentElement.dataset.g3AppBackground === "true";
    markKnown ||= marked;
    // On a computer an unfocused window is someone working in another one with
    // the video beside it, whose hands this page never sees.
    return marked || (!markKnown && !document.hasFocus());
  }

  function restoreVolume() {
    if (!faded) return;
    faded.video.volume = faded.volume;
    faded = null;
  }

  function fade(video, level) {
    if (!video || level >= 1) {
      restoreVolume();
      return;
    }
    if (faded?.video !== video) {
      restoreVolume();
      faded = { video, volume: video.volume };
    }
    video.volume = faded.volume * level;
  }

  function showWarning(stop) {
    const notice = stage()?.querySelector("[data-player-sleep-notice]");
    if (!notice) return;
    const seconds = stop ? Math.max(1, Math.ceil(stop.msLeft / 1000)) : 0;
    const countdown = notice.querySelector("[data-player-sleep-countdown]");
    if (stop && countdown) countdown.textContent = `Pausing in ${seconds}s`;
    if (notice.hidden === !stop) return;
    notice.hidden = !stop;
  }

  function endWarning() {
    warnedBy = null;
    restoreVolume();
    showWarning(null);
  }

  /// Tell Rust how long the sleep timer has left, in whole seconds, or `null`.
  function report() {
    const left = deadline === null ? null : Math.max(0, Math.ceil((deadline - Date.now()) / 1000));
    if (left === reported) return;
    reported = left;
    document.dispatchEvent(new CustomEvent("tawnysleeptimer", { detail: left }));
  }

  /// Pause as the viewer would, so nothing that recovers playback undoes it.
  /// False when a video is still on its way and has to be caught as it starts.
  function pausePlayer() {
    const player = stage();
    if (!player) return true;
    const frame = document.getElementById("tawny-player-frame");
    if (frame) {
      frame.contentWindow?.postMessage(
        JSON.stringify({ event: "command", func: "pauseVideo", args: [] }),
        "*",
      );
      return true;
    }
    const video = media();
    if (!video) return Boolean(player.querySelector(".player-stage-error"));
    const starting = player.classList.contains("player-starting");
    // Paused by the page itself, about to carry on.
    const recovering = video.paused && video.__g3PlaybackIntent === true;
    video.__g3PlaybackIntent = false;
    video.pause();
    return !starting && !recovering;
  }

  function stopPlayback() {
    deadline = null;
    idleMs = 0;
    asleep = !pausePlayer();
    warnedBy = null;
    showWarning(null);
    // Given back once the last of the sound has gone out, not under it.
    setTimeout(restoreVolume, 300);
  }

  function tick() {
    ticking = null;
    const now = Date.now();
    const video = media();
    const playing = Boolean(video && !video.paused && !video.ended);
    const picture = Boolean(video && video.videoWidth > 0);
    idleMs = nextIdle(idleMs, now - lastTickAt, { background: inBackground(), playing, picture });
    lastTickAt = now;

    let stop = nextStop(deadline, now, idleMs, idleLimitMs);
    if (stop && stop.msLeft <= 0) {
      stopPlayback();
      stop = null;
    } else if (stop && playing && stop.msLeft <= SLEEP_WARNING_MS) {
      warnedBy = stop.reason;
      showWarning(stop);
      fade(video, fadeLevel(stop.msLeft));
    } else if (warnedBy) {
      endWarning();
    }
    report();

    const running = media();
    if (deadline === null && (!running || running.paused)) return;
    ticking = setTimeout(tick, stop && stop.msLeft <= SLEEP_FADE_MS ? 200 : 1000);
  }

  function ensureTicking() {
    if (ticking !== null) return;
    lastTickAt = Date.now();
    ticking = setTimeout(tick, 0);
  }

  /// Someone is there. Answers the screen-off timer, never the sleep timer:
  /// touching the phone on the way to sleep is not asking it to stay on.
  function noticeActivity() {
    idleMs = 0;
    asleep = false;
    if (warnedBy === "idle") endWarning();
  }

  /// "Keep watching": ends the timer that is about to stop the video.
  function keepWatching() {
    if (warnedBy === "sleep") deadline = null;
    idleMs = 0;
    asleep = false;
    endWarning();
    report();
  }

  const onNotice = (event) =>
    event.target instanceof Element && Boolean(event.target.closest("[data-player-sleep-notice]"));

  for (const name of ["pointerdown", "keydown", "wheel"]) {
    document.addEventListener(
      name,
      (event) => {
        // A press on the button waits for its click. Answered here, the button
        // would be gone when the finger lifts and the click would reach the
        // video underneath.
        if (!event.isTrusted || onNotice(event)) return;
        noticeActivity();
      },
      { capture: true, passive: true },
    );
  }
  document.addEventListener(
    "pointermove",
    (event) => {
      // Browsers repeat a still mouse's position whenever the page moves under
      // it, which a playing video does all the time.
      if (event.pointerType !== "mouse" || onNotice(event)) return;
      if (event.movementX || event.movementY) noticeActivity();
    },
    { capture: true, passive: true },
  );
  document.addEventListener(
    "click",
    (event) => {
      if (!onNotice(event)) return;
      event.preventDefault();
      event.stopPropagation();
      keepWatching();
    },
    true,
  );
  // Media events do not bubble, but they are captured on the way down.
  document.addEventListener("play", ensureTicking, true);
  document.addEventListener(
    "playing",
    () => {
      ensureTicking();
      if (!asleep) return;
      asleep = false;
      pausePlayer();
    },
    true,
  );

  /// How long a picture may play untouched. Zero never stops it.
  function setScreenOff(minutes) {
    idleLimitMs = Number.isFinite(minutes) && minutes > 0 ? minutes * 60_000 : 0;
    if (warnedBy === "idle") endWarning();
  }

  function start(minutes) {
    if (!Number.isFinite(minutes) || minutes <= 0) return;
    deadline = Date.now() + minutes * 60_000;
    asleep = false;
    if (warnedBy) endWarning();
    report();
    ensureTicking();
  }

  function cancel() {
    deadline = null;
    if (warnedBy === "sleep") endWarning();
    report();
  }

  window.TawnySleepTimer = { start, cancel, setScreenOff };
  // Rust may have set these before this script loaded.
  setScreenOff(Number(window.__tawnyScreenOffMinutes) || 0);
})();
