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

## December 10, 2026: wasm in the WebView again, on real devices

The November numbers came from an x86 emulator on a fast PC. The question came
back with the Blitz work parked: on real hardware, does running the web
build's wasm inside the WebView beat the native build's bridge? This pass did
not rebuild hosted mode. It measured the release web build, served from the
PC, against the native build on the same server, on a slow tablet and a fast
phone.

### Setup

- **Devices:**
  - Galaxy Tab A 10.1 (SM-T510, 2019): Android 11, 32-bit (armeabi-v7a),
    60 Hz.
  - OnePlus CPH2583 (a 2024 flagship): Android 16, arm64, 120 Hz.
  - Both on WebView 158.
- **Native:** the release Android build (`--release`, thin LTO,
  `opt-level = 3`), `SERVER_URL=http://127.0.0.1:8085`, id
  `net.gateway3.tawnymeasure`.
- **Wasm:** a minimal Dioxus mobile shell (`net.gateway3.tawnywasm`) whose
  WebView loads `http://127.0.0.1:8085/`: the release web build and its server
  on the PC, reached over `adb reverse`. On the Tab A it was measured twice,
  with the shipped `wasm-release` profile (`opt-level = "z"`, 3.3 MB wasm)
  and again at `opt-level = 3` (6.3 MB). The phone ran only the `opt-level = 3`
  build.
- Both builds used the same account and feed. Both were release builds, with
  WebView debugging turned on by a local, never-committed fork change.
- Runs alternated between builds in rounds of 7. Each wasm build had 14 runs
  per interaction. Native had 21 on the Tab A and 14 on the phone.
- The Tab A runs used `scripts/measure-android.mjs --offset-y 36
  --settle-scale 2`, and the phone runs used `--hz 120`.

### What it measured

Medians; "result" is from the finger lifting to the first frame showing the
effect. "Longest handler" is the longest pointer event handler on the page's
thread (for native, the synchronous call into Rust; for wasm, Rust itself).

**Galaxy Tab A (slow, 32-bit):**

| Interaction | Native | Wasm (`z`) | Wasm (`3`) |
| --- | --- | --- | --- |
| Swipe a card → Play next: result | 364 ms (p90 597) | 15 ms | 14 ms |
| — longest handler, longest frame | 100 ms, 233 ms | 581 ms, 749 ms | 537 ms, 699 ms |
| Tap ⋮ → actions sheet | 390 ms | 398 ms | 393 ms |
| — longest handler, longest frame | 15 ms, 148 ms | 312 ms, 333 ms | 307 ms, 333 ms |
| Tap a card → player | 542 ms | 929 ms | 908 ms |
| — longest handler, longest frame | 21 ms, 217 ms | 352 ms, 899 ms | 348 ms, 880 ms |
| Tap the Subscriptions tab | 506 ms | 558 ms | 554 ms |
| — longest handler, longest frame | 15 ms, 383 ms | 337 ms, 532 ms | 335 ms, 534 ms |
| Fling the feed: dropped frames | 30 | 14 | 15 |
| Cold start to first feed card | 2.55 s | 3.4 s | 3.55 s |

**OnePlus (fast, 120 Hz):**

| Interaction | Native | Wasm (`3`) |
| --- | --- | --- |
| Swipe a card → Play next: result | 90 ms (p90 116) | 7 ms |
| — longest handler, longest frame | 25 ms, 42 ms | 52 ms, 58 ms |
| Tap ⋮ → actions sheet | 140 ms (p90 174) | 98 ms (p90 118) |
| — longest handler, longest frame | 10 ms, 34 ms | 51 ms, 38 ms |
| Tap a card → player | 186 ms, 56 dropped | 140 ms, 28 dropped |
| — longest handler, longest frame | 13 ms, 116 ms | 42 ms, 117 ms |
| Tap the Subscriptions tab | 118 ms (p90 143) | 92 ms (p90 99) |
| — longest handler, longest frame | 8 ms, 92 ms | 47 ms, 69 ms |
| Fling the feed: dropped frames | 15 | 14 |
| Cold start to first feed card | 0.97 s | 1.18 s |

Raw runs: `test-results/android-perf/taba-*.json` and `phone-*.json` (not
committed).

### Reading it

- **On the phone, wasm is faster at everything.** Results that go through
  Rust land 25–45 ms sooner, opening the player drops half the frames, and
  the swipe confirms at once. Rust's handlers run 40–50 ms on the page's
  thread there, short enough that skipping the bridge wins.
- **On the Tab A, wasm is not faster at anything that runs Rust.** The sheet
  and the tab land at the same time as native, and the player is 0.4 s later.
  The same handlers take 300–580 ms on that CPU, and the page freezes for
  that long. In the native build the page waits on IPC with its compositor
  free.
- **The swipe's quick result is the page's own confirmation**, drawn before
  the handler runs. On the Tab A the page then freezes for ~0.7 s. In the
  native build the first sign of the swipe arrived 90 ms after release on the
  phone and 364 ms on the Tab A. Why its in-page confirmation waits there is
  worth checking, since nothing about it needs Rust.
- **Compiling for speed did not help** on the Tab A (5–10%), so the handler
  cost is not raw CPU in Rust. Most likely it is the work every DOM edit does
  crossing from wasm into JavaScript.
- **Scrolling.** On the Tab A, wasm dropped half as many frames during a fling
  (14 vs 30). On the phone the two builds were even. Neither build runs Rust
  during a fling, so on the Tab A this points at the native build's edit
  traffic over its WebSocket competing with the scroll.
- **Cold start is slower in wasm**: 0.2 s on the phone, 0.9 s on the Tab A.
  Part of that is loading over USB from the PC. A wasm served from the device
  would close some of the gap, but not all, since it still compiles 3–6 MB.
- November's emulator showed wasm 30–60 ms ahead. The phone agrees; the Tab A
  is the exception.

### Recommendation

The wasm-in-the-WebView prototype is worth building, behind a feature flag,
with the native build kept as the default until it is proven:

- On a current phone it is faster everywhere, and it would let the page-side
  workarounds for bridge latency go.
- On a slow 32-bit device it is worse, because Rust's work freezes the page.
  Keep the Tab A as the floor the prototype has to pass.
- The prototype also needs to show where the handler time goes on the Tab A.
  If it is DOM edits crossing into JavaScript, batching them is the fix.
- Independent of the prototype, take the cheap wins in the native build:
  confirm gestures in g3-ui's scripts at once, without a round trip, and look
  at the dropped frames while flinging the feed on the Tab A.

### Notes for the next run

- **Options:**
  - `--offset-y` is the status bar's height in device pixels when the app
    does not draw edge to edge: 36 on the Tab A, 0 on the phone. Without it,
    touches land on the element above.
  - `--settle-scale` lengthens the waits on a slow device.
  - `--hz` sets how long a frame is when counting dropped ones (120 on the
    phone).
- **Back key:** in the measuring build the Back key closed sheets but neither
  left the Queue page nor shrank the full-screen player. The script uses the
  page's own Back buttons instead. Not checked in a normal build.
- **Which app is in front:** bring the app under test to the front first
  (`am start -n <package>/dev.dioxus.main.MainActivity`), since touches go
  to whatever is in front.
- **Before a run:** check that the feed's filter is on All. A stray tap at the
  top of the phone's screen lands on the filter tabs.

## December 10, 2026: the hosted prototype, on the phone emulator

The first working hosted build: the design in the Dioxus fork's
`G3-WASM-WEBVIEW.md` (phase 1), built with `dx build --android --hosted`.
The Tab A is no longer a gate; development and these numbers are on the
`Hosted_Perf_API_35` emulator (x86_64, 1080×2400, 60 Hz). An emulator runs on
the PC's CPU, so read these as hosted against native on the same machine, not
as phone speed. The pass/fail numbers come from the OnePlus.

### Setup

- **Hosted:** `net.gateway3.tawnyhosted`. The release web build (opt-level z)
  served from the APK by the host on `127.0.0.1:44921`, every other request
  proxied to the backend through the native cookie jar.
- **Native:** `net.gateway3.tawnymeasure`, the same commit's release mobile
  build.
- **Both:** `SERVER_URL=http://127.0.0.1:8085` (the release server, over
  `adb reverse`), `DIOXUS_WEBVIEW_DEVTOOLS=1` for the scripts, the same
  account and feed (identical first cards).
- Two alternating rounds of 7 runs each of `measure-android.mjs --hz 60`, then
  two rounds of 5 cold starts each.

### What works

- The page loads from the host, signs in through the proxy (POST bodies and
  the session cookie), keeps the session across a cold start, and plays video
  with Shaka with its segments going through the host.
- Not yet: the native plugins (back button, media session, safe area, deep
  links, updater), phone-side resolving, export, the library move and the
  device backend. Back leaves the app.

### What it measured

Medians of 14 runs; time from release to the result, in ms.

| Interaction | Native | Hosted |
| --- | --- | --- |
| Swipe a card (Play next) | 98 | 15 |
| Actions sheet | 131 | 108 |
| Open the player | 240 ms, 29 dropped | 322 ms, 53 dropped |
| Subscriptions tab | 128 | 126 |
| Fling the feed, dropped frames | 8 | 0 |
| Cold start to the first card (two rounds) | 1.22 / 1.40 s | 1.58 / 1.65 s |

Rust's longest handler per interaction ran 64–136 ms in the page (hosted),
against under 30 ms on the native side's page, which runs no Rust.

### Reading it

- The shape matches the phone's: touches that only need the page are much
  faster hosted (the swipe, the fling), and the sheet and tab are no slower.
- Opening the player is slower hosted here, where the phone had it faster.
  The emulator's software video path and the proxy both sit in that number;
  check on the phone before reading anything into it.
- Cold start is 0.25–0.35 s slower, over the design's 150 ms target. The page
  compiles 3.3 MB of wasm on each launch unless the WebView's code cache keeps
  it; whether it does is the first thing to check.

### Notes for the next run

- dx keeps every old wasm in the web build's `public/assets`, and the hosted
  build bundles all of them (the APK was 119 MB). Clean `public/` before a
  hosted release build until dx does.
- The x86_64 NDK wrapper needed the same fix as the arm64 one
  (`--rsp-quoting=windows`, the `.orig` beside it).

### Cold start: where the time goes (first pass)

Measured with the page's own timeline (navigation, resources, the first
card's largest-contentful-paint) against the device clock at launch, and a
DevTools trace and CPU profile of a cold page load (a measuring build holds
the first page with `DIOXUS_HOSTED_HOLD_ENTER_MS` so DevTools can attach to
the fresh renderer first).

- **Before the page: the same in both builds.** About 0.5 s from the process
  starting to Rust's `main` (Android loading the 20 MB `libmain.so`), 25–40 ms
  of Rust setup, then the WebView starting; the page's clock starts about
  1.05 s after launch either way. Nothing hosted-specific to win there.
- **In the page: the whole difference.** Hosted, the wasm has to load and run
  the app's first work (session check, cache reads, the first render) on the
  page's main thread. Native, that work runs in Rust while the WebView is still
  starting, so its page only has to draw. On a quiet emulator the first card
  painted about 200 ms later hosted (about 640 against 440 ms into the page).
- **Compiling the wasm is not it:** 6 ms for 3.3 MB (V8 compiles each
  function when it first runs). Neither is IndexedDB itself: its store opens in
  20 ms. Its answers wait behind the page's main thread.

Fixed in this pass:

- **The host answers the launch with the page itself**, not a redirect to it:
  25–75 ms. The page moves its address to `/` before the app reads it.
- **The wasm downloads with the page** (a preload), not after the loader
  script has run: it starts about 45 ms sooner.
- **IndexedDB's store opens at once**, in parallel with the wasm.
- **g3-cache kept restarting every read on a cold start**: confirming the
  owner the store already held started a new generation, discarding the reads
  already restoring, and the screens waited for the store to be checked again.
  It now keeps them (both builds).
- **Tawny fetched the first screen twice**: after the session check it
  invalidated every read, even for the account the device already knew. Now
  only for a different account or a new guest (both builds).

Not settled: the end-to-end number. This emulator slowed down over the
session (the native build alone went from 1.5 to 3.4 s to the first card), so
its cold starts no longer compare. The next numbers come from the phone. What
is left is the page's own startup work; the next lever is to have the host
answer the first screen's cached reads (from the native cache it already has)
instead of the page's IndexedDB.

## December 11, 2026: the hosted prototype on the OnePlus

The phone settles what the emulator could not. arm64 release builds of the
same commits (fork `adee2a609`, g3-cache `b85b26a`, Tawny `b66e38f`):
`net.gateway3.tawnyhosted` (`dx build --android --hosted`) and
`net.gateway3.tawnymeasure` (the native build), the release server on 8085
over `adb reverse`, the same account and feed (identical first cards, filter
on All). Builds alternated in every round.

| | Native | Hosted |
| --- | --- | --- |
| Launch to the first card painted (median of 15, page clock) | 826 ms | 928 ms |
| Cold start, polled as on December 10 (two rounds of 5) | 928 / 909 ms | 972 / 990 ms |
| Swipe a card (Play next) | 90 | 7 |
| Actions sheet | 141 | 93 |
| Open the player | 182 ms, 29 dropped | 136 ms, 28 dropped |
| Subscriptions tab | 134 ms, 25 dropped | 95 ms, 20 dropped |
| Fling the feed, dropped frames at 120 Hz | 15 | 15 |

Interactions are medians of 14, release to result in ms.

- **Phase 1's gates pass.** The phone keeps its lead: hosted is faster at
  every interaction, with the same or fewer dropped frames. Cold start is
  within 150 ms of native (+44 to +102 ms; it was about +210 ms on December
  10). Video plays through the host: 1080p, 24.7 s of playback in 25 s, no
  stalls, 40 s buffered ahead.
- **The page starts sooner hosted** (572 against 610 ms after launch); the
  remaining gap is the page's own startup work in wasm (364 against 152 ms
  from the page's start to the first card).
- **Opening the player** was slower hosted only on the emulator; on the phone
  it is 46 ms faster.

## December 11, 2026: plugins in the hosted build (phase 2)

The hosted page now reaches the native plugins through the host
(g3-native-plugins' `hosted-page` / `hosted-host`, g3-route-transitions'
`hosted`). Checked on the phone emulator:

- **Back:** goes back from a page or sheet, and leaves the app at the first
  page, as in the native build. Before, it left the app from anywhere.
- **Dark mode:** follows the system. Before, the page drew light on a phone in
  dark mode, because the WebView reports the app's light theme.
- **Media session:** playing a video publishes the system media session
  ("PLAYING", with the title) and its notification.
- **Links:** a YouTube link sent to the running app opens the video.
- **External links:** open in the system browser.
- Dark mode was also confirmed on the OnePlus; its Back test waits for the
  phone to be unlocked.

Not yet hosted: picture-in-picture, orientation and the system bars in the
full-screen player use the same media calls but were not exercised; the
updater, export, on-phone resolving, the library move and the device backend
are phase 3.

## December 11, 2026: Tawny's own native features in the hosted build (phase 3)

The hosted page reaches what only the app can do through routes on its
host (`src/host.rs`, `/__tawny/...`), as async calls it awaits
(`src/hosted_page.rs`). Checked on the phone emulator:

- **Stream from this phone:** the host resolves with the app's yt-dlp (about
  3 s) and the page plays through the local relay.
- **Export:** the host opens the file in `Download/Tawny`, the page writes it
  to the relay as before, and finishing publishes it.
- **Server address and "On this device":** the choice is kept in the host,
  which points its proxy at it (and starts the device backend for "On this
  device"). A reconnect waits until the host has switched. Moving the library
  to the device and back works.
- **App updates:** the host checks GitHub and runs download and install; the
  page shows the native card's words.
- **Run in the WebView (experimental):** a per-device setting in both builds'
  Settings, from the next launch. Off by default; a test build can start on
  (`TAWNY_HOSTED_DEFAULT=on`).

Seen while testing, not hosted-specific: a server on `127.0.0.1` shares its
session cookie with the device backend (cookies ignore ports), so moving to
the device and back signs the server's account out. Only a test setup puts
both on `127.0.0.1`.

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
