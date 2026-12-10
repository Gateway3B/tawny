// Times Tawny's touch interactions on an Android emulator or phone, for
// comparing builds or checking a change (docs/android-performance.md).
//
//   node scripts/measure-android.mjs <label> [--runs 5] [--record] [--serial emulator-5554]
//     [--package net.gateway3.tawny] [--offset-y 36] [--settle-scale 3] [--hz 120]
//
// --offset-y is where the page starts on the screen, in device pixels: 0 when
// the app draws edge to edge, the status bar's height when it does not (36 on
// the Galaxy Tab A). Touches are aimed from the page's own coordinates, so a
// wrong offset lands them on the wrong element. --settle-scale lengthens the
// wait after each touch, for a slow device whose result would otherwise land
// after the run has ended and read as null. --hz is the display's refresh
// rate, which sets how long a frame is when counting dropped ones.
//
// The app must be running and showing the feed, with WebView debugging on
// (a debug build; release builds turn WebView debugging off).
// Touches are real: `adb shell input` goes through Android's input pipeline,
// exactly as a finger would. What happened is read from the page over the
// DevTools protocol, with nothing added to the app:
//
// - every animation frame's time, from a requestAnimationFrame loop, so
//   dropped frames and the longest gap show up;
// - the Event Timing API's account of each pointer event and click: how long
//   it waited, ran (a native build's handlers block on Rust here), and took
//   to paint;
// - when the interaction's result first appeared, by a check run every frame
//   (a toast, a sheet, the next page).
//
// Results go to test-results/android-perf/<label>.json; --record also keeps a
// screen recording of each run.
import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const args = process.argv.slice(2);
const label = args[0];
if (!label || label.startsWith("--")) {
  console.error(
    "usage: node scripts/measure-android.mjs <label> [--runs N] [--record] [--serial S] [--package P] [--offset-y PX] [--settle-scale K] [--hz N] [--only name]",
  );
  process.exit(2);
}
const option = (name, fallback) => (args.includes(name) ? args[args.indexOf(name) + 1] : fallback);
const runs = Number(option("--runs", "5"));
const record = args.includes("--record");
const serial = option("--serial", null);
const only = option("--only", null);
const pkg = option("--package", "net.gateway3.tawny");
const offsetY = Number(option("--offset-y", "0"));
const settleScale = Number(option("--settle-scale", "1"));
const vsyncMs = 1000 / Number(option("--hz", "60"));
const out = join(root, "test-results", "android-perf");
mkdirSync(out, { recursive: true });

const adbArgs = serial ? ["-s", serial] : [];
const adb = (...rest) => execFileSync("adb", [...adbArgs, ...rest], { encoding: "utf8" }).trim();
// `input tap x y` and `input swipe x1 y1 x2 y2 ms`, moved down to where the
// page is on the screen.
const input = (verb, ...rest) =>
  adb(
    "shell",
    "input",
    verb,
    ...rest.map((v, i) => String(i % 2 === 1 && i < 4 ? Number(v) + offsetY : v)),
  );
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// --- DevTools ----------------------------------------------------------------

async function connect() {
  const pid = adb("shell", "pidof", pkg).split(/\s+/)[0];
  if (!pid) throw new Error(`${pkg} is not running`);
  const sockets = adb("shell", "cat", "/proc/net/unix");
  const socket = sockets.match(new RegExp(`@(webview_devtools_remote_${pid})\\b`))?.[1];
  if (!socket) throw new Error(`No WebView DevTools socket for pid ${pid}: is debugging on?`);
  adb("forward", "tcp:9333", `localabstract:${socket}`);
  const pages = await (await fetch("http://127.0.0.1:9333/json")).json();
  // The app page, served by the Dioxus webview.
  const page = pages.find((p) => p.type === "page" && !p.url.startsWith("about:"));
  if (!page) throw new Error(`No page: ${JSON.stringify(pages)}`);
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    ws.onopen = resolve;
    ws.onerror = reject;
  });
  let id = 0;
  const pending = new Map();
  ws.onmessage = (message) => {
    const data = JSON.parse(message.data);
    if (data.id && pending.has(data.id)) {
      pending.get(data.id)(data);
      pending.delete(data.id);
    }
  };
  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const messageId = ++id;
      pending.set(messageId, (data) =>
        data.error ? reject(new Error(data.error.message)) : resolve(data.result),
      );
      ws.send(JSON.stringify({ id: messageId, method, params }));
    });
  const evaluate = async (expression) => {
    const result = await send("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (result.exceptionDetails)
      throw new Error(result.exceptionDetails.exception?.description ?? "evaluate failed");
    return result.result.value;
  };
  return { url: page.url, evaluate, close: () => ws.close() };
}

// Installed once per page; `arm` starts a run, `collect` ends it.
const INSTRUMENT = `(() => {
  if (window.__measure) return true;
  const m = (window.__measure = { frames: [], events: [], loaf: [], pointer: [], result: null, predicate: null, running: false });
  const tick = (t) => {
    if (m.running) {
      m.frames.push(t);
      if (m.predicate && m.result === null) {
        try { if (m.predicate()) m.result = t; } catch (_) {}
      }
    }
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
  new PerformanceObserver((list) => {
    if (!m.running) return;
    for (const e of list.getEntries()) {
      m.events.push({ name: e.name, start: e.startTime, wait: e.processingStart - e.startTime,
        run: e.processingEnd - e.processingStart, duration: e.duration });
    }
  }).observe({ type: "event", durationThreshold: 16, buffered: false });
  try {
    new PerformanceObserver((list) => {
      if (!m.running) return;
      for (const e of list.getEntries()) m.loaf.push({ start: e.startTime, duration: e.duration, blocking: e.blockingDuration });
    }).observe({ type: "long-animation-frame", buffered: false });
  } catch (_) {}
  for (const type of ["pointerdown", "pointerup", "pointercancel"]) {
    addEventListener(type, (e) => { if (m.running) m.pointer.push({ type, t: e.timeStamp }); }, { capture: true, passive: true });
  }
  return true;
})()`;

const arm = (predicate) => `(() => {
  const m = window.__measure;
  Object.assign(m, { frames: [], events: [], loaf: [], pointer: [], result: null, running: true, predicate: ${predicate} });
  return true;
})()`;

const COLLECT = `(() => {
  const m = window.__measure;
  m.running = false;
  return { frames: m.frames, events: m.events, loaf: m.loaf, pointer: m.pointer, result: m.result,
    dpr: devicePixelRatio, ua: navigator.userAgent };
})()`;

// --- Scenarios ---------------------------------------------------------------

// Where a selector's element is on the screen, in device pixels.
const locate = (selector, index = 0) => `(() => {
  const el = document.querySelectorAll(${JSON.stringify(selector)})[${index}];
  if (!el) return null;
  el.scrollIntoView({ block: "center" });
  const r = el.getBoundingClientRect();
  return { x: r.left, y: r.top, w: r.width, h: r.height, dpr: devicePixelRatio };
})()`;

// The first of a selector's elements that has a box on screen, or null.
const locateShown = (selector) => `(() => {
  const el = [...document.querySelectorAll(${JSON.stringify(selector)})].find((e) => e.getBoundingClientRect().height > 0);
  if (!el) return null;
  const r = el.getBoundingClientRect();
  return { x: r.left, y: r.top, w: r.width, h: r.height, dpr: devicePixelRatio };
})()`;

const visible = (selector) => `() => {
  const el = document.querySelector(${JSON.stringify(selector)});
  if (!el) return false;
  const r = el.getBoundingClientRect();
  return r.height > 0 && r.bottom > 0 && r.top < innerHeight && getComputedStyle(el).visibility !== "hidden";
}`;

const toastCount = `document.querySelectorAll('[role=status][class*="g3-toast"], [role=alert][class*="g3-toast"]').length`;
// The header's queue button names the count ("Queue, 3 videos"): Rust state,
// rendered, so it shows when a swipe's action has gone through Rust and back.
const queueLabel = `(document.querySelector('button[aria-label^="Queue"]')?.getAttribute("aria-label") ?? "")`;

const center = (box) => [
  Math.round((box.x + box.w / 2) * box.dpr),
  Math.round((box.y + box.h / 2) * box.dpr),
];
const tap = (box) => input("tap", ...center(box));

// Closes the player if a session left one open (both builds restore the last
// video at launch), so every build starts from the same feed.
async function closePlayer(page) {
  for (let attempt = 0; attempt < 3; attempt++) {
    const close = await page.evaluate(`(() => {
      const button = [...document.querySelectorAll('button[aria-label="Close player"]')].find((b) => b.getBoundingClientRect().height > 0);
      if (!button) return null;
      const r = button.getBoundingClientRect();
      return { x: r.left, y: r.top, w: r.width, h: r.height, dpr: devicePixelRatio };
    })()`);
    if (!close) {
      // A full-screen player first goes back to its mini player.
      const expanded = await page.evaluate(
        `!!document.querySelector(".persistent-player.expanded")`,
      );
      if (!expanded) return;
      // Its own Back button: a build without the back-button plugin ignores
      // the Back key.
      const back = await page.evaluate(
        locateShown('.persistent-player.expanded button[aria-label="Back"]'),
      );
      if (back) tap(back);
      else adb("shell", "input", "keyevent", "KEYCODE_BACK");
      await sleep(1200);
      continue;
    }
    tap(close);
    await sleep(1200);
  }
}

// Empties the queue through the app, so every swipe adds a video and the
// count moves. Both builds use the same account on the same server.
async function clearQueue(page) {
  const open = await page.evaluate(locate('button[aria-label^="Queue"]'));
  if (!open) return;
  tap(open);
  await sleep(1500);
  const clear = await page.evaluate(`(() => {
    const button = [...document.querySelectorAll("button")].find((b) => b.textContent.trim() === "Clear");
    if (!button) return null;
    const r = button.getBoundingClientRect();
    return { x: r.left, y: r.top, w: r.width, h: r.height, dpr: devicePixelRatio };
  })()`);
  if (clear) {
    tap(clear);
    await sleep(800);
  }
  // Back to the feed with the page's own Back button, or the Feed tab where a
  // wide layout shows one: a build without the back-button plugin ignores the
  // Back key on a page.
  const back =
    (await page.evaluate(locateShown('button[aria-label="Back"]'))) ??
    (await page.evaluate(locateShown('button[aria-label="Feed"]')));
  if (back) tap(back);
  else adb("shell", "input", "keyevent", "KEYCODE_BACK");
  await sleep(1500);
}

const SCENARIOS = [
  {
    name: "swipe-right-play-next",
    what: "Swipe a feed card right past its threshold: Play next goes through Rust, and the queue count changes",
    async prepare(page) {
      await clearQueue(page);
    },
    // A different card each run, so each one adds to the queue.
    setup: (page, run) => page.evaluate(locate(".video-card-swipe", 2 + run)),
    predicate: () =>
      `(() => { const label = ${queueLabel}, toasts = ${toastCount}; return () => ${queueLabel} !== label || ${toastCount} > toasts; })()`,
    gesture: (box) => {
      const y = Math.round((box.y + box.h / 2) * box.dpr);
      return [
        "swipe",
        Math.round((box.x + box.w * 0.08) * box.dpr),
        y,
        Math.round((box.x + box.w * 0.98) * box.dpr),
        y,
        400,
      ];
    },
    settle: 1500,
    // Whether the toast that confirms the action was ever drawn.
    probe: `document.querySelectorAll('[class*="g3-toast"]').length`,
  },
  {
    name: "actions-sheet",
    what: "Tap a card's menu button: Rust opens the Video actions sheet",
    setup: (page) => page.evaluate(locate('button[aria-label="Video actions"]', 1)),
    predicate: () =>
      visible('dialog[aria-label="Video actions"], [role=dialog][aria-label="Video actions"]'),
    gesture: (box) => ["tap", ...center(box)],
    settle: 1200,
    async after() {
      adb("shell", "input", "keyevent", "KEYCODE_BACK");
      await sleep(1200);
    },
  },
  {
    name: "open-player",
    what: "Tap a card: the route changes and the player page rises",
    // The thumbnail, not the channel avatar beside the title.
    setup: (page, run) =>
      page.evaluate(`(() => {
      const thumbs = [...document.querySelectorAll(".video-card-swipe img")].filter((i) => i.getBoundingClientRect().height > 100);
      const el = thumbs[1 + (${run} % 3)];
      if (!el) return null;
      el.scrollIntoView({ block: "center" });
      const r = el.getBoundingClientRect();
      return { x: r.left, y: r.top, w: r.width, h: r.height, dpr: devicePixelRatio };
    })()`),
    // The native build routes in memory, so the page's own location does not
    // move; the expanded player is what both builds show.
    predicate: () => visible(".persistent-player.expanded"),
    gesture: (box) => ["tap", ...center(box)],
    settle: 1800,
    async after(page) {
      // Back to the feed, with no player, so the next run starts the same way.
      await closePlayer(page);
      await sleep(500);
    },
  },
  {
    name: "tab-to-subscriptions",
    what: "Tap the Subscriptions tab: the page transition to it",
    setup: (page) => page.evaluate(locate('button[aria-label="Subscriptions"]')),
    predicate: () =>
      `() => !!document.querySelector('button[aria-label="Subscriptions"][aria-current="page"]')`,
    gesture: (box) => ["tap", ...center(box)],
    settle: 1200,
    async after(page) {
      const feed = await page.evaluate(locate('button[aria-label="Feed"]'));
      if (feed) tap(feed);
      await sleep(1500);
    },
  },
  {
    name: "scroll-feed",
    what: "Fling the feed up: scrolling frames",
    async setup(page) {
      await page.evaluate(`(document.scrollingElement || document.body).scrollTop = 0`);
      return page.evaluate(`({ w: innerWidth, h: innerHeight, dpr: devicePixelRatio })`);
    },
    predicate: () => `() => false`,
    gesture: (box) => {
      const x = Math.round((box.w / 2) * box.dpr);
      return [
        "swipe",
        x,
        Math.round(box.h * 0.8 * box.dpr),
        x,
        Math.round(box.h * 0.25 * box.dpr),
        180,
      ];
    },
    settle: 1500,
  },
];

// --- Analysis ----------------------------------------------------------------

function summarize(raw) {
  const down = raw.pointer.find((p) => p.type === "pointerdown")?.t ?? raw.frames[0];
  const up = [...raw.pointer]
    .reverse()
    .find((p) => p.type === "pointerup" || p.type === "pointercancel")?.t;
  const frames = raw.frames.filter((t) => t >= down - 34);
  const gaps = frames.slice(1).map((t, i) => t - frames[i]);
  const sorted = [...gaps].sort((a, b) => a - b);
  const pct = (p) =>
    sorted.length
      ? sorted[Math.min(sorted.length - 1, Math.floor((p / 100) * sorted.length))]
      : null;
  // A frame is dropped for every whole vsync (16.7 ms at 60 Hz) a gap skips.
  const dropped = gaps.reduce((sum, gap) => sum + Math.max(0, Math.round(gap / vsyncMs) - 1), 0);
  const pointerEvents = raw.events.filter((e) => /^pointer|^click|^touch/.test(e.name));
  return {
    releaseToResultMs: up != null && raw.result != null ? round(raw.result - up) : null,
    downToResultMs: raw.result != null ? round(raw.result - down) : null,
    frames: gaps.length,
    droppedFrames: dropped,
    p50FrameMs: round(pct(50)),
    p95FrameMs: round(pct(95)),
    maxFrameMs: round(sorted.at(-1) ?? null),
    slowEvents: pointerEvents.map((e) => ({
      name: e.name,
      waitMs: round(e.wait),
      runMs: round(e.run),
      durationMs: round(e.duration),
    })),
    maxEventRunMs: round(Math.max(0, ...pointerEvents.map((e) => e.run))),
    longFrames: raw.loaf.length,
    longFrameBlockingMs: round(raw.loaf.reduce((sum, e) => sum + (e.blocking ?? 0), 0)),
  };
}

const round = (value) =>
  value == null || !Number.isFinite(value) ? null : Math.round(value * 10) / 10;

function median(values) {
  const v = values.filter((x) => x != null).sort((a, b) => a - b);
  return v.length ? v[Math.floor(v.length / 2)] : null;
}

// --- Run ---------------------------------------------------------------------

function startRecording(name) {
  const remote = `/sdcard/measure-${name}.mp4`;
  const child = spawn("adb", [
    ...adbArgs,
    "shell",
    "screenrecord",
    "--bit-rate",
    "8000000",
    "--time-limit",
    "8",
    remote,
  ]);
  return {
    remote,
    stop: async () => {
      child.kill("SIGINT");
      await sleep(1200);
    },
  };
}

const page = await connect();
// A first launch compiles the guest's wasm: wait until the feed is up.
for (let waited = 0; waited < 90_000; waited += 1000) {
  const cards = await page
    .evaluate(`document.querySelectorAll(".video-card-swipe").length`)
    .catch(() => 0);
  if (cards >= 6) break;
  await sleep(1000);
}
await sleep(3000);
await page.evaluate(INSTRUMENT);
await closePlayer(page);
console.log(`Measuring ${label} at ${page.url}`);
const report = { label, url: page.url, when: new Date().toISOString(), runs, scenarios: {} };

for (const scenario of SCENARIOS) {
  if (only && scenario.name !== only) continue;
  const results = [];
  if (scenario.prepare) await scenario.prepare(page);
  for (let run = 0; run < runs; run++) {
    const box = await scenario.setup(page, run);
    if (!box) {
      console.warn(`${scenario.name}: nothing to touch`);
      break;
    }
    await sleep(700);
    const recording = record && run === 0 ? startRecording(`${label}-${scenario.name}`) : null;
    if (recording) await sleep(800);
    await page.evaluate(arm(scenario.predicate()));
    const [verb, ...rest] = scenario.gesture(box);
    input(verb, ...rest);
    await sleep(scenario.settle * settleScale);
    const raw = await page.evaluate(COLLECT);
    if (recording) {
      await recording.stop();
      adb("pull", recording.remote, join(out, `${label}-${scenario.name}.mp4`));
    }
    const summary = summarize(raw);
    if (scenario.probe) summary.probe = await page.evaluate(scenario.probe);
    results.push(summary);
    console.log(
      `${scenario.name} #${run + 1}: result ${summary.releaseToResultMs} ms after release, ` +
        `${summary.droppedFrames} dropped, max frame ${summary.maxFrameMs} ms, longest handler ${summary.maxEventRunMs} ms`,
    );
    if (scenario.after) await scenario.after(page);
    await sleep(500);
  }
  const keys = [
    "releaseToResultMs",
    "downToResultMs",
    "droppedFrames",
    "p95FrameMs",
    "maxFrameMs",
    "maxEventRunMs",
    "longFrameBlockingMs",
  ];
  report.scenarios[scenario.name] = {
    what: scenario.what,
    median: Object.fromEntries(keys.map((key) => [key, median(results.map((r) => r[key]))])),
    runs: results,
  };
}

writeFileSync(join(out, `${label}.json`), JSON.stringify(report, null, 2));
console.log(`Wrote ${join(out, `${label}.json`)}`);
page.close();
