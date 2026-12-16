// Builds the release files for `just publish` (docs/releases.md), all hosted
// (the web build in the WebView beside a native host), with each platform's
// page zipped beside them for over-the-air page updates:
//
//   node scripts/release-build.mjs <version> <folder> [--android-only | --windows-only | --macos-only]
//
// On Windows it builds Android and Windows; on a Mac, macOS (Apple silicon),
// whose files are then copied into the Windows folder that `just publish`
// runs on (docs/releases.md). `--android-only` and the others build one.
//
// Each app is built after its device backend, which the bundle packages:
// Gradle takes Android's from the localstreams module's jniLibs, dx's NSIS
// installer takes Windows's from target/device-backend (Dioxus.toml,
// `[bundle] resources`), and the macOS app takes its own from there too
// (`[bundle.macos] frameworks`). Bundling without it still succeeds, and "On
// this device" then fails on every install, so the folder is checked at the end.
import { spawnSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
} from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { cargoTargetDir } from "./cargo-target.mjs";
import { apkProblems, macosProblems, releaseProblems, zipEntries } from "./release-check.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const args = process.argv.slice(2);
const [version, folderArgument] = args.filter((arg) => !arg.startsWith("--"));
const only = ["android", "windows", "macos"].filter((platform) =>
  args.includes(`--${platform}-only`),
);

if (!version || !folderArgument || only.length > 1) {
  console.error(
    "Usage: node scripts/release-build.mjs <version> <folder> [--android-only | --windows-only | --macos-only]",
  );
  process.exit(1);
}
// What this machine builds by default: Windows cannot be built on a Mac, and
// the macOS app only on one.
const defaults = process.platform === "darwin" ? ["macos"] : ["android", "windows"];
const platforms = new Set(only.length > 0 ? only : defaults);
if (platforms.has("macos") && (process.platform !== "darwin" || process.arch !== "arm64")) {
  console.error("The macOS app is built on a Mac with Apple silicon.");
  process.exit(1);
}
const folder = resolve(folderArgument);

// The app reports the crate's version and offers updates against it, so a
// folder named for another version would publish a build that misnames itself.
const crateVersion = /^version\s*=\s*"([^"]+)"/m.exec(
  readFileSync(join(root, "Cargo.toml"), "utf8"),
)?.[1];
if (crateVersion !== version) {
  console.error(`Cargo.toml says ${crateVersion}, not ${version}. Raise it first.`);
  process.exit(1);
}

function run(command, commandArgs) {
  console.log(`\n> ${command} ${commandArgs.join(" ")}`);
  const result = spawnSync(command, commandArgs, {
    cwd: root,
    stdio: "inherit",
    // No shell: node and dx are executables, and a shell splits a path with
    // spaces in it, such as node's own C:\Program Files\nodejs\node.exe.
  });
  if (result.status !== 0) {
    process.exit(result.status ?? 1);
  }
}

/** Every file under `dir` whose name passes `test`. */
function find(dir, test) {
  if (!existsSync(dir)) {
    return [];
  }
  return readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile() && test(entry.name))
    .map((entry) => join(entry.parentPath, entry.name));
}

function one(dir, test, what) {
  const found = find(dir, test);
  if (found.length !== 1) {
    console.error(`Expected one ${what} under ${dir}, found ${found.length}.`);
    process.exit(1);
  }
  return found[0];
}

/** Where Cargo, and dx under it, put their output. */
const targetDir = cargoTargetDir(root);

/**
 * dx's folder for this crate: `dx/tawny` under the crate's own target
 * directory, `dx/tawny-<hash>` under a shared one (with the crate's folder
 * inside it), whichever the last build wrote to.
 */
function dxDir() {
  const base = join(targetDir, "dx");
  const candidates = [join(base, "tawny")];
  if (existsSync(base)) {
    for (const name of readdirSync(base)) {
      if (name.startsWith("tawny-")) {
        candidates.push(join(base, name, "tawny"));
      }
    }
  }
  const built = candidates
    .filter((dir) => existsSync(join(dir, "release")))
    .sort((a, b) => statSync(join(b, "release")).mtimeMs - statSync(join(a, "release")).mtimeMs);
  return built[0] ?? candidates[0];
}

/**
 * Empties dx's folder for the hosted page before a build. dx adds each
 * build's hashed files beside the last ones and never removes any, and the
 * bundle and the over-the-air zip take the folder whole: after a day's
 * builds, eight copies of the wasm went into both.
 */
function freshPage() {
  rmSync(join(dxDir(), "release", "web-hosted"), { recursive: true, force: true });
}

/**
 * The page the last hosted build bundled, zipped as the over-the-air page for
 * `target`'s hosts (`just publish` lists it under `pages`). Each platform
 * builds the page with its own features, so it is zipped right after its build.
 */
function zipPage(target) {
  run(process.execPath, [
    join(root, "..", "releases", "scripts", "page-archive.mjs"),
    join(dxDir(), "release", "web-hosted", "public"),
    join(folder, `Tawny_${version}_page-${target}.zip`),
  ]);
}

const bundles = join(root, "target", "release-bundles");
mkdirSync(folder, { recursive: true });

if (platforms.has("android")) {
  const out = join(bundles, "android");
  rmSync(out, { recursive: true, force: true });
  // dx reuses its Gradle project between builds, and Gradle then patches the
  // APK in place: a build after the libraries changed came out 35 MB larger,
  // holes where the old ones were, and carried every earlier build's scripts
  // beside the current ones. A release starts it afresh; Rust's own build
  // cache is elsewhere, so this costs only the Gradle run.
  rmSync(join(dxDir(), "release", "android"), {
    recursive: true,
    force: true,
  });
  // Phones only: the APK carries no x86_64 app either.
  freshPage();
  run(process.execPath, [
    "scripts/device-backend.mjs",
    "android",
    "--release",
    "--abi",
    "arm64-v8a",
  ]);
  run("dx", [
    "bundle",
    "--android",
    "--release",
    "--hosted",
    "--no-default-features",
    "--fullstack",
    "false",
    "--package-types",
    "apk",
    "--target",
    "aarch64-linux-android",
    "--out-dir",
    out,
  ]);
  const apk = join(folder, `Tawny_${version}.apk`);
  copyFileSync(
    one(out, (name) => name.endsWith(".apk"), "APK"),
    apk,
  );
  const problems = apkProblems(zipEntries(readFileSync(apk)));
  if (problems.length > 0) {
    console.error(`${apk}: ${problems.join("; ")}`);
    process.exit(1);
  }
  zipPage("android");
}

if (platforms.has("windows")) {
  const out = join(bundles, "windows");
  rmSync(out, { recursive: true, force: true });
  freshPage();
  run(process.execPath, ["scripts/device-backend.mjs", "desktop", "--release"]);
  run("dx", [
    "bundle",
    "--desktop",
    "--release",
    "--hosted",
    "--no-default-features",
    "--fullstack",
    "false",
    "--package-types",
    "nsis",
    "--package-types",
    "updater",
    "--out-dir",
    out,
  ]);
  // The installer cannot be listed without unpacking NSIS, but dx leaves the
  // script it compiled, with a `File` line per installed file, under its own
  // bundle folder rather than --out-dir.
  const nsis = join(dxDir(), "bundle", "windows", "nsis", "Tawny.nsi");
  if (!existsSync(nsis) || !/\\tawny_backend\.dll"/.test(readFileSync(nsis, "utf8"))) {
    console.error(
      `The installer was packed without tawny_backend.dll (${nsis} does not install it). ` +
        "Check `[bundle] resources` in Dioxus.toml.",
    );
    process.exit(1);
  }
  copyFileSync(
    one(out, (name) => name.endsWith("-setup.exe"), "installer"),
    join(folder, `Tawny_${version}_x64-setup.exe`),
  );
  copyFileSync(
    one(out, (name) => name.endsWith("-setup.zip"), "updater archive"),
    join(folder, `Tawny_${version}_x64-setup.zip`),
  );
  zipPage("windows");
}

if (platforms.has("macos")) {
  const out = join(bundles, "macos");
  rmSync(out, { recursive: true, force: true });
  freshPage();
  run(process.execPath, ["scripts/device-backend.mjs", "desktop", "--release"]);
  // dx makes all three (the fork's `dx/src/bundler`): the app, sealed ad hoc
  // with the backend in Contents/Frameworks and the icon drawn from the SVG;
  // the disk image for first installs; and the updater's file, the bundle
  // tarred whole, which g3-native-plugins swaps for the running one. An ad hoc
  // signature is new with every build, which the Keychain would hold against
  // an update: the session lives in a file instead (`g3-auth/session-file`).
  run("dx", [
    "bundle",
    "--macos",
    "--release",
    "--hosted",
    "--no-default-features",
    "--fullstack",
    "false",
    "--package-types",
    "macos",
    "--package-types",
    "dmg",
    "--package-types",
    "updater",
    "--out-dir",
    out,
  ]);
  // A dx from before 247b1fb22 leaves the bundle unsealed, which Gatekeeper
  // calls damaged; refuse that rather than publish it.
  run("codesign", ["--verify", "--deep", "--strict", join(out, "Tawny.app")]);
  for (const name of [`Tawny_${version}_aarch64.dmg`, `Tawny_${version}_aarch64.app.tar.gz`]) {
    copyFileSync(
      one(out, (file) => file === name, name),
      join(folder, name),
    );
  }
  zipPage("darwin");
  const problems = macosProblems(version, folder);
  if (problems.length > 0) {
    for (const problem of problems) {
      console.error(`- ${problem}`);
    }
    process.exit(1);
  }
}

if (platforms.has("android") && platforms.has("windows")) {
  const problems = releaseProblems(version, folder);
  if (problems.length > 0) {
    for (const problem of problems) {
      console.error(`- ${problem}`);
    }
    process.exit(1);
  }
}
console.log(`\nTawny ${version} release files are in ${folder}.`);
