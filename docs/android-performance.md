# Android input and scroll performance

## November 6, 2026 pass

The touch path stays inside the WebView. Rust receives completed actions;
pointer movement and settling do not require synchronous Rust event handlers.

- g3-ui swipe rows measure direction, action widths and the visible starting
  transform at press time. Moves share one animation-frame paint. A fresh press
  clears the preceding swipe's click guard, and lost capture cancels instead of
  activating the action.
- g3-ui's refresher owns its visual state in its gesture script. The application's
  `refreshing` flag blocks another pull and exposes `aria-busy`; background
  fetching does not reveal the indicator or translate the content.
- Scroll memory uses layout coordinates, excluding card FLIP, page-transition
  and refresher transforms. It ignores its own scroll corrections, watches only
  card structure in the active scroller, and disables browser scroll anchoring
  so there is one owner of the position.
- A returning cached feed reserves its previous height until its anchor and
  enough content below it have mounted. Grid rearrangement animations are
  skipped while a saved card anchor is being preserved.
- Feed refreshes run outside the page's lifetime. Navigating away while a
  request is pending no longer cancels it and strands the shared busy flag.

### Evidence and repeatable checks

The Android comparison used emulator-5554, Android 15, an x86_64 debug WebView,
and three runs of one horizontal card swipe before and after the change. The
isolated fixture used production g3-ui JavaScript and CSS inside Tawny's WebView;
it did **not** measure the Rust callback or network refresh path. Computed-style
queries fell from 62 per gesture to 2 at press time, with none during movement
or release. All six swipes activated exactly once. Task timings overlapped, so
these short emulator captures do not establish an FPS or end-to-end speedup.

Local traces and results are retained in
`test-results/android-perf-2026-11-06/` (ignored by Git).

Regression commands:

```sh
# g3-ui: trusted touch input in both modes at 390 and 1440 pixels
just swipe-browser-test
just script-test

# Tawny: staged refreshes, deep returns, animated ancestors and grid motion
npx playwright test tests/ui/scroll-memory.spec.cjs tests/ui/video_grid_motion.spec.cjs
```

The staged-refresh test samples every animation frame and allows at most one
pixel of movement of the reader's anchored card. Restoration is tested both
when the anchor is missing initially and when it is present before the rest
of the viewport can fit.

Final validation passed: Tawny's `just check`, `just test` and `just lint-strict`;
g3-ui's `just pre-push`; trusted gesture/refresher browser checks in both modes;
and feed, grid-motion, navigation and refresh-lifetime browser regressions at
phone and desktop sizes. The final debug APK was installed on emulator-5554;
a real pull completed with HTTP 200 and the "Feed refreshed" toast, and tab
navigation returned to Feed without a native crash. Existing Biome warnings
remain outside this change.

### dioxus-motion comparison

The published 0.4.0 implementation drives `use_motion` from a Rust async loop,
updates reactive motion values, and uses Tokio timers on native platforms. A
style derived from those values still goes through Dioxus rendering and its
native edit transport. It does not replace the renderer's synchronous event
bridge or Android runtime lock. It also polls inactive native motion handles
at a 33 ms interval.

This is useful for Rust-driven spring, tween and value animation. It does not
remove the bridge from finger tracking. Tawny's gesture scripts, CSS settling,
and browser animation APIs keep those frames local to the WebView; keep that
division for touch gestures and scroll preservation.

Sources: [motion driver](https://docs.rs/dioxus-motion/0.4.0/src/dioxus_motion/lib.rs.html),
[reactive state updates](https://docs.rs/dioxus-motion/0.4.0/src/dioxus_motion/manager.rs.html),
[native timers](https://docs.rs/dioxus-motion/0.4.0/src/dioxus_motion/animations/platform.rs.html).

Virtualization can reduce work for a very large feed, but it does not repair
competing scroll corrections. If introduced later, its spacer heights and
item identities must preserve the same layout-based card anchor.

## November 27, 2026: the web build inside the WebView (tried, reverted)

The question: would the Android app be smoother if its UI were the **web
build** (Rust as wasm, rendering inside the page) instead of the native build
(Rust on the phone, rendering over the WebView bridge)? The idea came from the
Dioxus server ("Wasm + Native", dman-os's dioxus-native + wasm work).

### What was built

A complete hosted mode, with every Android feature working:

- **Host** (`hosted-host`): the Android app served the web build from an axum
  server on 127.0.0.1, behind a per-launch secret cookie, and loaded it into
  its own WebView. It proxied `/api/` to the chosen backend through g3-auth's
  encrypted cookie jar, so the page never held the session.
- **Guest** (`hosted`): the web client, its Android behaviour switched on.
  g3-native-plugins forwarded plugin calls to the host
  (`POST /__g3/native/<plugin>/<method>`); Tawny's own Android work (on-phone
  playback, export, device backend, library moves) went to `/__tawny/<op>`.
  Native-to-page events needed nothing: the Kotlin plugins already evaluate
  script in whatever page the WebView shows.
- About 1,000 new lines, ~210 changed in existing files, 43 cfg gates in
  Tawny, and two Dioxus fork fixes (both kept, see below).

### What it measured

Release builds, same backend and account, a fresh Android 15 emulator
(4 GB, WebView 124), 14 runs per interaction per build, alternating
hosted/native/hosted/native. `scripts/measure-android.mjs` drives real touches
with `adb shell input` and reads frame and Event Timing data over DevTools;
"result" is the first frame showing the interaction's effect.

| Interaction | Native | Hosted |
| --- | --- | --- |
| Swipe a card → "Playing next" | 77 ms (p90 112) | 15 ms (p90 16) |
| Tap ⋮ → actions sheet | 108 ms | 79 ms |
| Tap the Subscriptions tab | 113 ms | 98 ms |
| Tap a card → player | 172 ms, 28 dropped frames | 222 ms, 64 dropped frames |
| Rust handler blocking the page | ~5 ms | 40–60 ms |
| Cold start to first feed card | 1.39 s | 1.98 s |

Finger tracking and scrolling were the same in both: g3-ui's gesture scripts
already keep them in the page.

### Why it was reverted

The gain is one thing: results that go through Rust arrive 30–60 ms sooner.
Against it, Rust runs on the page's thread (heavy screens drop more frames),
startup is ~0.6 s slower, and every plugin and Android-only feature needs two
halves forever. The cheaper fix for the latency people feel is to confirm a
swipe in the page at once (g3-ui's swipe script), not to move the renderer.

### What to remember

- **A synchronous call from the page to native code is a trap.** Several
  plugin calls wait on Android's main thread; under load one took 360–520 ms.
  A deep-link check polling once a second that way froze the page half of
  every second. The same holds for any eval-and-wait bridge.
- **The native build lost UI in a long session.** On one emulator, after about
  an hour of use, the toast host was missing from the DOM: swipe actions
  updated the queue but no toast ever drew; dates also showed in UTC there.
  A fresh install drew both. See "Open native issues" below.
- **dx:** `--fullstack false` did not stop a server build for an app whose
  `dioxus` dependency enables `fullstack`, and on Windows a fat-LTO Android
  release failed to link (the NDK clang read dx's response file with GNU
  quoting and dropped every backslash). Both fixed in the fork.
- Release Android builds have WebView debugging off; measuring one needs a
  local, never-shipped change that calls `with_devtools(true)` in release.

## Open native issues

Seen on the native Android build during the November 2026 measurements.

- **Times in UTC.** The shell asks the page for the viewer's offset at start-up
  (`src/app.rs`). Cards read it from an atomic, so a card drawn before the
  answer landed kept UTC until something else redrew it, and if the answer
  never came it stayed UTC. Fixed: the offset is also a signal
  (`models::LOCAL_UTC_OFFSET`) that the card and the player's byline read, so
  they redraw when it lands, and a failed ask is retried.
- **The toast host missing after a long session.** After about an hour on one
  emulator, g3-ui's overlay host (`.g3-toast-host`) was not in the DOM at all:
  swipe actions still changed the queue, but no toast drew. Not reproduced on a
  fresh install. The likely cause is a frame whose edits were dropped part-way,
  the class the fork's `deliver mounted events without posting their reply`
  patch fixes (Android threw on a non-message and abandoned the rest of the
  frame). That patch is not committed or in this build yet; once it is, repeat
  a long session and check for `.g3-toast-host` before calling this closed.
  With the swipe's stand-in toast (g3-ui `SwipeAction { confirm }`) the result
  still shows for the three swipe actions that name one, but no other toast
  would.
