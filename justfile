set windows-shell := ["powershell.exe", "-NoLogo", "-NoProfile", "-Command"]

# Where a development desktop app finds the device backend it loads for
# "On this device" (src/device_backend). `just backend-desktop` builds it.
export TAWNY_BACKEND_LIBRARY := justfile_directory() / "target" / "device-backend" / if os() == "windows" { "tawny_backend.dll" } else if os() == "macos" { "libtawny_backend.dylib" } else { "libtawny_backend.so" }

# SurrealDB's query engine recurses deeply, and the server tests run it on
# test threads. Windows gives a test thread far less stack than Linux, so schema
# sync overflowed there in a debug build while CI passed.
export RUST_MIN_STACK := "16777216"

default:
    @just --list

setup:
    npm install
    lefthook install

# --- Development ----------------------------------------------------------

# Dev server on http://localhost:8080. Needs the services: `just db-up`.
dev:
    dx serve

# Android emulator/device. Builds the device backend first, for "On this
# device"; without it, choosing that says this build has none.
dev-android: backend-android
    dx serve --platform android

# iOS simulator (macOS only).
dev-ios:
    dx serve --platform ios

# The desktop app, with the device backend built for "On this device".
dev-desktop: backend-desktop
    dx serve --platform desktop

# The server as a library the desktop app loads to keep a library on the
# device. See docs/device-backend.md. `--release` for a build to hand out.
backend-desktop *flags:
    node scripts/device-backend.mjs desktop {{flags}}

# The same for Android, for both ABIs (or `--abi arm64-v8a`), into the
# APK's native libraries.
backend-android *flags:
    node scripts/device-backend.mjs android {{flags}}

# Start SurrealDB and the extractor sidecars in the background. The server
# seeds a demo catalog into an empty database on its first start.
db-up:
    docker compose up -d --build

db-down:
    docker compose down

# Stop the services and delete their volumes: the library, subscriptions and
# history on this machine are gone.
[confirm("Delete all local Tawny data?")]
db-reset:
    docker compose down -v

# --- Quality --------------------------------------------------------------

format:
    cargo fmt --all
    npm run format:web

format-check:
    cargo fmt --all -- --check
    npm run format:web:check

check: check-web check-server check-mobile check-desktop

check-web:
    cargo check

check-server:
    cargo check --no-default-features --features server

check-mobile:
    cargo check --no-default-features --features mobile

check-desktop:
    cargo check --no-default-features --features desktop

lint:
    cargo clippy --all-targets --no-deps
    cargo clippy --all-targets --no-default-features --features server --no-deps
    npm run lint:web

lint-local:
    cargo clippy --all-targets --no-deps
    npm run lint:web

lint-strict:
    cargo clippy -p tawny-sabr --all-targets --no-deps -- -D warnings
    cargo clippy --all-targets --no-deps -- -D warnings
    cargo clippy --all-targets --no-default-features --features server --no-deps -- -D warnings
    cargo clippy --all-targets --no-default-features --features mobile --no-deps -- -D warnings
    cargo clippy --all-targets --no-default-features --features desktop --no-deps -- -D warnings
    npm run lint:web

# The iOS target, which no other recipe compiles (macOS with Xcode only;
# CI runs it on macos-26).
lint-ios:
    cargo clippy --target aarch64-apple-ios --no-default-features --features mobile --no-deps -- -D warnings

test-node:
    npm run test:unit

test-rust:
    cargo nextest run -p tawny-sabr
    cargo nextest run
    cargo nextest run --no-default-features --features server

test: test-node test-rust

test-local:
    npm run test:unit:js
    cargo nextest run -p tawny-sabr
    cargo nextest run

test-ui:
    npm run test:ui

spell:
    typos

security:
    cargo deny check

pre-push: format-check check-web lint-local test-local spell

quality: format-check check lint test spell

ci: quality security

# Readability rules inside RSX, checked without rewriting source.
style-check:
    node scripts/rust-style.mjs

style-report:
    node scripts/rust-style.mjs --report

style-test:
    node --test scripts/rust-style.test.mjs

# --- Releases -------------------------------------------------------------

# Build Tawny_<version>.apk, Tawny_<version>_x64-setup.exe and
# Tawny_<version>_x64-setup.zip into dir from HEAD, each with its device
# backend. Pass --android-only or --windows-only to rebuild one.
release-build version dir *flags:
    node scripts/release-build.mjs {{version}} "{{dir}}" {{flags}}

# Publish a release to Gateway3B/tawny from a folder holding
# Tawny_<version>.apk, Tawny_<version>_x64-setup.exe,
# Tawny_<version>_x64-setup.zip and the pages Tawny_<version>_page-android.zip
# and _page-windows.zip, built from HEAD (`just release-build`). Checks the
# folder first. Needs ../releases and ~/.g3-release/tawny-updater.key. Pass
# --dry-run to check without publishing. See docs/releases.md.
publish version dir notes *flags:
    node scripts/release-check.mjs {{version}} "{{dir}}"
    node ../releases/scripts/publish-local.mjs --repo Gateway3B/tawny --manifest asset --app tawny --name Tawny --version {{version}} --key "{{home_directory()}}/.g3-release/tawny-updater.key" --public-key src/updater.rs --file "android={{dir}}/Tawny_{{version}}.apk" --file "windows-x86_64-nsis={{dir}}/Tawny_{{version}}_x64-setup.zip" --attach "{{dir}}/Tawny_{{version}}_x64-setup.exe" --page "android={{dir}}/Tawny_{{version}}_page-android.zip" --page "windows={{dir}}/Tawny_{{version}}_page-windows.zip" --page-abi {{`node ../releases/scripts/page-abi.mjs .`}} --page-host-fingerprint {{`node ../releases/scripts/host-fingerprint.mjs .`}} --source "Gateway3B/tawny@{{`git rev-parse HEAD`}}" "--notes=@{{notes}}" {{flags}}

# Publish only the pages in a release folder (`just release-build` at a raised
# version) for the hosts of the current release, which install them over the
# air at their next launch. Only for a change to the page: no new host route,
# #[host] function, plugin or native library. See docs/releases.md.
publish-page version dir notes *flags:
    node ../releases/scripts/publish-local.mjs --repo Gateway3B/tawny --manifest asset --app tawny --name Tawny --version {{version}} --key "{{home_directory()}}/.g3-release/tawny-updater.key" --public-key src/updater.rs --page-only --page "android={{dir}}/Tawny_{{version}}_page-android.zip" --page "windows={{dir}}/Tawny_{{version}}_page-windows.zip" --page-abi {{`node ../releases/scripts/page-abi.mjs .`}} --page-host-fingerprint {{`node ../releases/scripts/host-fingerprint.mjs .`}} --source "Gateway3B/tawny@{{`git rev-parse HEAD`}}" "--notes=@{{notes}}" {{flags}}
