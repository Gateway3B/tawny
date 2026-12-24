"use strict";

// Falling asleep to a video left the screen on until morning. The shipped
// script is run whole here against a stand-in page and a clock the test moves,
// because what matters is the sequence: warn, fade, pause as the viewer would,
// and give the volume back.

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const SOURCE = fs.readFileSync(
  path.join(__dirname, "..", "assets", "tawny_sleep_timer.js"),
  "utf8",
);

const MINUTE = 60_000;

class FakeElement {
  constructor(marks = []) {
    this.marks = marks;
    this.hidden = false;
    this.textContent = "";
    this.classList = { contains: (name) => this.marks.includes(name) };
  }
  closest(selector) {
    return this.marks.includes(selector) ? this : null;
  }
}

function openPage(t, { screenOffMinutes = 0 } = {}) {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1_000_000 });

  const listeners = new Map();
  const reports = [];
  const countdown = new FakeElement();
  const notice = new FakeElement(["[data-player-sleep-notice]"]);
  notice.hidden = true;
  notice.querySelector = () => countdown;
  const stage = new FakeElement();
  stage.querySelector = (selector) => (selector === "[data-player-sleep-notice]" ? notice : null);

  const page = { stage, notice, countdown, reports, video: null, focused: true };
  const document = {
    visibilityState: "visible",
    documentElement: { dataset: {} },
    hasFocus: () => page.focused,
    getElementById: (id) =>
      ({ "tawny-player": page.stage, "tawny-player-media": page.video })[id] || null,
    addEventListener: (name, handler) => {
      listeners.set(name, [...(listeners.get(name) || []), handler]);
    },
    dispatchEvent: (event) => reports.push(event.detail),
  };
  page.document = document;
  page.fire = (name, event = {}) => {
    const full = {
      isTrusted: true,
      target: new FakeElement(),
      preventDefault() {},
      stopPropagation() {},
      ...event,
    };
    for (const handler of listeners.get(name) || []) handler(full);
  };
  page.newVideo = ({ picture = true } = {}) => {
    const video = {
      paused: true,
      ended: false,
      videoWidth: picture ? 1920 : 0,
      volume: 0.8,
      play() {
        this.paused = false;
        this.__g3PlaybackIntent = true;
        page.fire("play");
        page.fire("playing");
      },
      pause() {
        this.paused = true;
      },
    };
    page.video = video;
    return video;
  };
  // In steps no longer than a tick, as a real clock would move.
  page.wait = (ms) => {
    for (let left = ms; left > 0; left -= 100) t.mock.timers.tick(Math.min(100, left));
  };

  class CustomEvent {
    constructor(type, init) {
      this.type = type;
      this.detail = init?.detail;
    }
  }
  const window = { __tawnyScreenOffMinutes: screenOffMinutes };
  new Function("window", "document", "Element", "CustomEvent", SOURCE)(
    window,
    document,
    FakeElement,
    CustomEvent,
  );
  page.timer = window.TawnySleepTimer;
  return page;
}

test("the sleep timer warns, fades, pauses and gives the volume back", (t) => {
  const page = openPage(t);
  const video = page.newVideo();
  video.play();
  page.timer.start(10);

  page.wait(9 * MINUTE);
  assert.equal(video.paused, false);
  assert.equal(page.notice.hidden, true);

  page.wait(35_000);
  assert.equal(page.notice.hidden, false);
  assert.match(page.countdown.textContent, /^Pausing in 2\ds$/);
  assert.equal(video.volume, 0.8);

  page.wait(20_000);
  assert.ok(video.volume > 0 && video.volume < 0.4, `faded to ${video.volume}`);

  page.wait(6_000);
  assert.equal(video.paused, true);
  // False is what tells the controls it was asked for, so they do not resume.
  assert.equal(video.__g3PlaybackIntent, false);
  assert.equal(page.notice.hidden, true);
  assert.equal(video.volume, 0.8);
  assert.equal(page.reports.at(-1), null);
});

test("the sleep timer runs on with the screen off, and a touch does not end it", (t) => {
  const page = openPage(t);
  const video = page.newVideo();
  video.play();
  page.timer.start(10);
  page.document.visibilityState = "hidden";
  page.wait(5 * MINUTE);
  page.document.visibilityState = "visible";
  page.fire("pointerdown");
  page.wait(5 * MINUTE + 1_000);
  assert.equal(video.paused, true);
});

test("Keep watching ends the sleep timer", (t) => {
  const page = openPage(t);
  const video = page.newVideo();
  video.play();
  page.timer.start(5);
  page.wait(5 * MINUTE - 5_000);
  assert.ok(video.volume < 0.8);

  page.fire("pointerdown", { target: page.notice });
  assert.equal(page.notice.hidden, false, "the button is still there for the click");
  page.fire("click", { target: page.notice });
  assert.equal(page.notice.hidden, true);
  assert.equal(video.volume, 0.8);
  assert.equal(page.reports.at(-1), null);

  page.wait(10 * MINUTE);
  assert.equal(video.paused, false);
});

test("cancelling reports it and leaves the video alone", (t) => {
  const page = openPage(t);
  const video = page.newVideo();
  video.play();
  page.timer.start(5);
  assert.equal(page.reports.at(-1), 300);
  page.timer.cancel();
  assert.equal(page.reports.at(-1), null);
  page.wait(10 * MINUTE);
  assert.equal(video.paused, false);
});

test("an untouched picture is paused after the screen-off time", (t) => {
  const page = openPage(t, { screenOffMinutes: 60 });
  const video = page.newVideo();
  video.play();
  page.wait(59 * MINUTE);
  assert.equal(video.paused, false);
  page.wait(MINUTE + 2_000);
  assert.equal(video.paused, true);
  assert.equal(video.__g3PlaybackIntent, false);
});

test("any touch starts the screen-off time over, the warning included", (t) => {
  const page = openPage(t, { screenOffMinutes: 60 });
  const video = page.newVideo();
  video.play();
  page.wait(60 * MINUTE - 5_000);
  assert.equal(page.notice.hidden, false);
  page.fire("pointerdown");
  assert.equal(page.notice.hidden, true);
  assert.equal(video.volume, 0.8);
  page.wait(59 * MINUTE);
  assert.equal(video.paused, false);
});

test("a still mouse is not a touch, a moving one is", (t) => {
  const page = openPage(t, { screenOffMinutes: 30 });
  const video = page.newVideo();
  video.play();
  page.wait(20 * MINUTE);
  page.fire("pointermove", { pointerType: "mouse", movementX: 0, movementY: 0 });
  page.wait(9 * MINUTE);
  page.fire("pointermove", { pointerType: "mouse", movementX: 3, movementY: 0 });
  page.wait(5 * MINUTE);
  assert.equal(video.paused, false);
  page.fire("pointermove", { pointerType: "mouse", movementX: 0, movementY: 0 });
  page.wait(25 * MINUTE + 2_000);
  assert.equal(video.paused, true);
});

test("listening with the screen off, or without a picture, is never stopped by it", (t) => {
  const page = openPage(t, { screenOffMinutes: 30 });
  let video = page.newVideo();
  video.play();
  page.document.documentElement.dataset.g3AppBackground = "true";
  page.wait(90 * MINUTE);
  assert.equal(video.paused, false);

  delete page.document.documentElement.dataset.g3AppBackground;
  video = page.newVideo({ picture: false });
  video.play();
  page.wait(90 * MINUTE);
  assert.equal(video.paused, false);
});

test("an unfocused window does not count, unless the host says when it is in front", (t) => {
  const page = openPage(t, { screenOffMinutes: 30 });
  const video = page.newVideo();
  video.play();
  page.focused = false;
  page.wait(60 * MINUTE);
  assert.equal(video.paused, false);

  // An Android WebView is unfocused from the screen coming on to the first
  // tap, and someone who unlocks and lies back never taps.
  page.document.documentElement.dataset.g3AppBackground = "true";
  page.wait(2_000);
  delete page.document.documentElement.dataset.g3AppBackground;
  page.wait(30 * MINUTE + 2_000);
  assert.equal(video.paused, true);
});

test("autoplay does not count as someone being there", (t) => {
  const page = openPage(t, { screenOffMinutes: 30 });
  let video = page.newVideo();
  video.play();
  for (let played = 0; played < 2; played += 1) {
    page.wait(10 * MINUTE);
    video.paused = true;
    video.ended = true;
    page.wait(5_000);
    video = page.newVideo();
    video.play();
  }
  page.wait(9 * MINUTE);
  assert.equal(video.paused, false);
  page.wait(2 * MINUTE);
  assert.equal(video.paused, true);
});

test("time running out between two videos stops the next one as it starts", (t) => {
  const page = openPage(t);
  const first = page.newVideo();
  first.play();
  page.timer.start(5);
  page.wait(5 * MINUTE - 2_000);
  page.video = null;
  page.wait(5_000);

  const next = page.newVideo();
  next.play();
  assert.equal(next.paused, true);
  // Once only: pressing play afterwards is someone awake.
  next.play();
  assert.equal(next.paused, false);
});

test("a video the viewer had already paused is left ready to play", (t) => {
  const page = openPage(t);
  const video = page.newVideo();
  video.play();
  page.timer.start(5);
  video.__g3PlaybackIntent = false;
  video.pause();
  page.wait(6 * MINUTE);
  assert.equal(page.notice.hidden, true);
  video.play();
  assert.equal(video.paused, false);
});
