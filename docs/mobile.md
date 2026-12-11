# Android, iOS and desktop

The native apps are the same Rust code built with the `mobile` or `desktop`
feature: Dioxus renders into a system webview, and the app talks to the server
over HTTP. The player's media element runs in that webview, with the same
Shaka transport as the web.

```bash
just dev-android          # emulator or a connected phone
just dev-ios              # simulator (macOS only)
just dev-desktop
```

## The backend address

A native build has no page origin, so the server it talks to is compiled in
(`SERVER_URL`) and can be changed in Settings. A release build made without
`SERVER_URL` (the usual sideload, one build for any server) offers no
address: the first launch's setup screen starts empty instead of suggesting
`localhost`, which on a phone is the phone. Debug builds fall back to the
local development server. `src/server_url.rs` reads the
choice before `dioxus::launch`, because the first render already calls server
functions. Saving a new one repoints the server functions at once and reloads
the app, which still holds the previous backend's session and library; a
packaged build keeps that state across a reload and has to be reopened. The
player's transport fetches from
the webview directly, so it is told the chosen backend too
(`playback_server_url` in `player.rs`).

On the web the default is the page's own origin, since a Tawny server serves
its own client. The address fields on the setup screen and in Settings are
filled in on the client: the saved address is in client storage, and a server
render of it would write the server's fallback (`localhost`) into the field,
which hydration then kept.

## Android

For the Android emulator, run the normal Dioxus command:

```bash
dx serve --android
```

The Android client and development media proxy default to
`http://127.0.0.1:8080`, which matches Dioxus's generated network-security
policy and the emulator's `adb reverse` mapping. Playback URLs, captions, and
session refreshes are all rebased to that API origin inside the Android
WebView. The media proxy also supplies the CORS, private-network, resource, and
range headers needed by Shaka.

Do not substitute `localhost`: Android's policy entries match literal
hostnames, and only `127.0.0.1` is permitted for cleartext development
traffic. Set `SERVER_URL` and `TAWNY_PUBLIC_URL` explicitly when the client and
server use a different reachable HTTPS address, such as a physical device
connecting to a home-lab server.

## iOS and plain http

App Transport Security refuses cleartext HTTP unless the Info.plist allows
it. `[ios.plist]` in `Dioxus.toml` sets `NSAppTransportSecurity` →
`NSAllowsLocalNetworking`, so a server on the local network
(`http://192.168.1.10:8080`, `http://tawny.local:8080`, `http://nas:8080`)
works. A server reached over the internet must use HTTPS. Tawny is
sideloaded, so this exception never goes through App Review.

## Sessions

Native builds initialize the cookie runtime before launch
(`g3_auth::init()`), so the session cookie stays outside application state. See
[authentication.md](authentication.md).

## Builds

Windows embeds `assets/icon/icon.ico` in the executable and installer. Regenerate
its sizes from the shared SVG with `node scripts/windows-icon.mjs` after changing
the artwork. The desktop crop enlarges the owl by removing the mobile adaptive
icon's safe-zone padding. A bundle containing only the SVG falls back to
Dioxus's icon on Windows.

Desktop player fullscreen also expands the native window to the monitor's
bounds. Exiting fullscreen or removing the player restores the previous window.

**Build Mobile** (`.github/workflows/build-mobile.yml`) produces the Android
and iOS artifacts; see [deployment.md](deployment.md#native-mobile-artifacts).

Release builds use the `android-release` and `ios-release` profiles in
`Cargo.toml` (opt-level 3, fat LTO). Each run sets the Android `versionCode`
and the Apple bundle version to the workflow's run number
(`DX_ANDROID_VERSION_CODE`, `DX_BUNDLE_VERSION`), since every store upload
needs a higher build number than the last.

Before a first store submission:

- **Icons.** iOS uses `[ios] icon`, the opaque 1024x1024
  `assets/icon/icon-1024.png` (the App Store rejects transparency); Android
  generates its launcher icons from `[bundle] icon`, the SVG master. Render
  both again from the master after changing it.
- **Privacy manifest.** dx copies `ios/PrivacyInfo.xcprivacy` into the app.
  Declare any new "required reason" API there before uploading (ITMS-91053).
- **SDK levels.** `target_sdk` is 36, which Play has required since
  31 August 2026; check Play's current rule before uploading. The minimums
  are iOS 17.5 and Android 8.0 (`min_sdk` 26): g3-ui's theme colours use CSS
  `light-dark()`, which WKWebView has from 17.5 and Chromium from 123.
- **On a device:** rotate and toggle dark mode (Android recreates the
  activity), leave the app in the background for several minutes and resume,
  and select text in a release build.

## Hosted mode (experimental)

The hosted build runs the web build inside the WebView, served by a native
host in the app. The design is the Dioxus fork's `G3-WASM-WEBVIEW.md`; the
numbers are in [android-performance.md](android-performance.md). It needs the
fork's `dx`.

```bash
# On a device or emulator, with the page hot-reloading:
TAWNY_HOSTED_DEFAULT=on SERVER_URL=http://127.0.0.1:8085 \
  dx serve --android --hosted --device emulator-5554
# An installable build with the page bundled:
TAWNY_HOSTED_DEFAULT=on dx build --android --hosted --release

# iOS simulator (macOS), the same two ways:
TAWNY_HOSTED_DEFAULT=on SERVER_URL=http://127.0.0.1:8085 \
  dx serve --ios --hosted
TAWNY_HOSTED_DEFAULT=on dx build --ios --hosted --release
# An iPhone loads the page from this Mac over the local network:
TAWNY_HOSTED_DEFAULT=on SERVER_URL=http://<this Mac's address>:8085 \
  dx serve --ios --hosted --device <name> --addr 0.0.0.0
```

- Under `dx serve`, RSX edits hot-reload on the device and a Rust edit
  rebuilds and reloads the page. Code behind `hosted-host` (`src/host.rs`) is
  built once: restart `dx serve` after changing it.
- `TAWNY_HOSTED_DEFAULT=on` makes hosted the default; otherwise it is the
  per-device setting "Run in the WebView". `SERVER_URL` is the backend, which
  the device must reach (`adb reverse tcp:8085 tcp:8085` for one on this
  machine).
- Pass `--device` when more than one device is attached.
- On iOS the simulator shares this Mac's network, so `127.0.0.1` reaches a
  backend here. An iPhone needs the devserver on the network (`--addr
  0.0.0.0`; dx refuses otherwise) and a backend it can reach. iOS has no
  on-phone resolving and no export into Downloads, as in the native iOS
  build, so Settings does not offer the first and export saves the file the
  way the browser does.
