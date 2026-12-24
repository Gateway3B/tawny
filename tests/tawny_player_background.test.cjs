"use strict";

// With the screen off in the Android app, the WebView keeps running and the
// page stays "visible", so playback that paused or stuck there was only
// recovered once the screen came back on. The decisions are pure functions in
// the controls IIFE, lifted out of the shipped source as the timeline test does.

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const SOURCE = fs.readFileSync(
  path.join(__dirname, "..", "assets", "tawny_player_controls.js"),
  "utf8",
);

function lift(name) {
  const at = SOURCE.indexOf(`function ${name}(`);
  assert.notEqual(at, -1, `${name} is gone from tawny_player_controls.js`);
  let depth = 0;
  let index = SOURCE.indexOf("{", at);
  for (; index < SOURCE.length; index++) {
    if (SOURCE[index] === "{") depth++;
    else if (SOURCE[index] === "}") {
      depth--;
      if (depth === 0) break;
    }
  }
  return SOURCE.slice(at, index + 1);
}

function liftConstants(prefix) {
  const lines = SOURCE.split("\n").filter((line) =>
    new RegExp(`^\\s*const ${prefix}\\w* = `).test(line),
  );
  assert.ok(lines.length > 0, `no ${prefix} constants`);
  return lines.join("\n");
}

const { playerBackgrounded, backgroundRecovery } = new Function(
  `${liftConstants("BACKGROUND_")}\n${lift("playerBackgrounded")}\n${lift("backgroundRecovery")}\n` +
    "return { playerBackgrounded, backgroundRecovery };",
)();

const androidDocument = ({ visible = true, focused = true, app = true } = {}) => ({
  visibilityState: visible ? "visible" : "hidden",
  documentElement: { dataset: app ? { androidApp: "true" } : {} },
  hasFocus: () => focused,
});

test("a hidden page is backgrounded everywhere", () => {
  assert.equal(playerBackgrounded(androidDocument({ visible: false, app: false })), true);
});

test("the Android app with its window unfocused is backgrounded though still visible", () => {
  assert.equal(playerBackgrounded(androidDocument({ focused: false })), true);
  assert.equal(playerBackgrounded(androidDocument({ focused: true })), false);
});

test("the host's background mark wins where focus never changes", () => {
  // A OnePlus on its home screen, or with the screen off, kept the page
  // visible and focused.
  const onePlus = androidDocument({ focused: true });
  onePlus.documentElement.dataset.g3AppBackground = "true";
  assert.equal(playerBackgrounded(onePlus), true);
});

test("a browser tab that only lost focus is not backgrounded", () => {
  assert.equal(playerBackgrounded(androidDocument({ focused: false, app: false })), false);
});

const sample = (overrides = {}) => ({
  unfocusedVisible: true,
  intent: true,
  ended: false,
  busy: false,
  kicks: 0,
  hasMetadata: true,
  paused: false,
  seeking: false,
  stalledFor: 0,
  bufferedAhead: 0,
  ...overrides,
});

test("an unasked-for pause with the screen off is resumed after a moment", () => {
  assert.equal(backgroundRecovery(sample({ paused: true, stalledFor: 1 })), null);
  assert.equal(backgroundRecovery(sample({ paused: true, stalledFor: 2 })), "play");
});

test("a clock stopped with data buffered is nudged, one waiting for the network is not", () => {
  assert.equal(backgroundRecovery(sample({ stalledFor: 6, bufferedAhead: 10 })), "nudge");
  assert.equal(backgroundRecovery(sample({ stalledFor: 6, bufferedAhead: 1 })), null);
  assert.equal(backgroundRecovery(sample({ stalledFor: 3, bufferedAhead: 10 })), null);
  assert.equal(
    backgroundRecovery(sample({ stalledFor: 6, bufferedAhead: 10, seeking: true })),
    null,
  );
});

test("nothing is done for a viewer's pause, in the foreground, or once kicks run out", () => {
  const stuck = { paused: true, stalledFor: 10 };
  assert.equal(backgroundRecovery(sample({ ...stuck, intent: false })), null);
  assert.equal(backgroundRecovery(sample({ ...stuck, unfocusedVisible: false })), null);
  assert.equal(backgroundRecovery(sample({ ...stuck, ended: true })), null);
  assert.equal(backgroundRecovery(sample({ ...stuck, busy: true })), null);
  assert.equal(backgroundRecovery(sample({ ...stuck, hasMetadata: false })), null);
  assert.equal(backgroundRecovery(sample({ ...stuck, kicks: 5 })), null);
});

test("in the Android app a pause nobody asked for is resumed even where it looks like the foreground", () => {
  // A OnePlus leaves the page visible and focused with the screen off, and a
  // host older than the background mark says nothing about it either.
  const unmarked = { unfocusedVisible: false, androidApp: true };
  assert.equal(backgroundRecovery(sample({ ...unmarked, paused: true, stalledFor: 2 })), "play");
  assert.equal(
    backgroundRecovery(sample({ ...unmarked, paused: true, stalledFor: 9, intent: false })),
    null,
  );
  // A stopped clock there is the transport's to deal with.
  assert.equal(backgroundRecovery(sample({ ...unmarked, stalledFor: 6, bufferedAhead: 10 })), null);
});

// The phone keeps a video going in the background only while it believes one
// is playing, which it learns from two hidden buttons the player clicks. So
// this runs the shipped player against a stand-in page and watches those.

class Node extends EventTarget {
  constructor() {
    super();
    this.dataset = {};
    this.style = { setProperty() {}, removeProperty() {} };
    this.classList = { add() {}, remove() {}, toggle() {}, contains: () => false };
    this.hidden = true;
  }
  querySelector() {
    return null;
  }
  querySelectorAll() {
    return [];
  }
  closest() {
    return null;
  }
  setAttribute() {}
  contains() {
    return false;
  }
}

function openPlayer(t, { startPaused = false } = {}) {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  const signals = [];
  const root = new Node();
  const controls = new Node();
  const bridges = {
    "[data-player-native-playback-start]": { click: () => signals.push("playing") },
    "[data-player-native-playback-stop]": { click: () => signals.push("stopped") },
  };
  root.querySelector = (selector) =>
    selector === ".tawny-player-controls" ? controls : (bridges[selector] ?? null);

  const video = new Node();
  Object.assign(video, {
    autoplay: !startPaused,
    paused: true,
    ended: false,
    currentTime: 0,
    duration: Number.NaN,
    playbackRate: 1,
    volume: 1,
    readyState: 0,
    buffered: { length: 0 },
    textTracks: [],
    closest: () => root,
    fire: (...names) => {
      for (const name of names) video.dispatchEvent(new Event(name));
    },
    play: async () => {
      video.paused = false;
      video.fire("play");
    },
    pause: () => {
      if (video.paused) return;
      video.paused = true;
      video.fire("pause");
    },
  });

  const document = new Node();
  Object.assign(document, androidDocument(), { body: new Node() });
  const window = new Node();
  const page = {
    window,
    document,
    navigator: {},
    HTMLMediaElement: { HAVE_METADATA: 1 },
    HTMLInputElement: class {},
    Element: Node,
    MutationObserver: class {
      observe() {}
    },
    requestAnimationFrame: () => 0,
    cancelAnimationFrame() {},
  };
  new Function(...Object.keys(page), SOURCE)(...Object.values(page));
  window.TawnyPlayerControls.attach(video);
  t.after(() => window.TawnyPlayerControls.detach(video));
  return { video, signals };
}

/// What the element goes through before a video starts, in Chromium's order.
const load = (video) => video.fire("loadstart", "ratechange", "durationchange", "ratechange");

test("a video that is still loading is never reported to the phone as stopped", async (t) => {
  const { video, signals } = openPlayer(t);
  load(video);
  assert.ok(!signals.includes("stopped"), `reported ${signals}`);
  await video.play();
  video.fire("durationchange", "ratechange", "playing");
  assert.ok(!signals.includes("stopped"), `reported ${signals}`);
  assert.equal(signals.at(-1), "playing");
});

test("a video reopened paused is not reported as playing", (t) => {
  const { video, signals } = openPlayer(t, { startPaused: true });
  load(video);
  assert.ok(!signals.includes("playing"), `reported ${signals}`);
});

test("Pause on the lock screen before the picture moves is reported, and stays", async (t) => {
  const { video, signals } = openPlayer(t);
  load(video);
  await video.play();
  // As the phone's own controls do it: the intent on the element, then pause.
  video.__g3PlaybackIntent = false;
  video.pause();
  assert.equal(signals.at(-1), "stopped");
  video.fire("durationchange", "seeked");
  assert.equal(signals.at(-1), "stopped");
});
