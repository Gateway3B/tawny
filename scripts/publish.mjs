// Publishes a release folder to Gateway3B/tawny with the releases
// repository's publish-local.mjs (docs/releases.md):
//
//   node scripts/publish.mjs <version> <folder> <notes.md> [--page-only] [--dry-run]
//
// A full release carries the Android APK, the Windows installer and update
// zip, and each platform's page. The macOS files (`just release-build` on a
// Mac, copied into the folder) go in when they are there: the app's update
// archive as `darwin-aarch64-app`, the disk image for first installs, and
// the darwin page. Once a release has listed macOS, publish-local refuses one
// that drops it, so a later release needs them too.
//
// `--page-only` publishes the pages alone, for the hosts of the current
// release. Needs ../releases and ~/.g3-release/tawny-updater.key.
import { spawnSync } from "node:child_process";
import { homedir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { hasMacos, macosFiles, releaseProblems } from "./release-check.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const args = process.argv.slice(2);
const [version, folderArgument, notes] = args.filter((arg) => !arg.startsWith("--"));
const pageOnly = args.includes("--page-only");
const passed = args.filter((arg) => arg.startsWith("--") && arg !== "--page-only");

if (!version || !folderArgument || !notes) {
  console.error(
    "Usage: node scripts/publish.mjs <version> <folder> <notes.md> [--page-only] [--dry-run]",
  );
  process.exit(1);
}
const folder = resolve(folderArgument);
const releases = join(root, "..", "releases", "scripts");
const file = (name) => join(folder, `Tawny_${version}${name}`);

/** A command's output, or the end of this script when it fails. */
function output(command, commandArgs) {
  const result = spawnSync(command, commandArgs, { cwd: root, encoding: "utf8" });
  if (result.status !== 0) {
    console.error(`${command} ${commandArgs.join(" ")} failed:\n${result.stderr}`);
    process.exit(result.status ?? 1);
  }
  return result.stdout.trim();
}

const macos = hasMacos(version, folder);
if (!pageOnly) {
  const problems = releaseProblems(version, folder);
  if (problems.length > 0) {
    console.error(`Not publishing Tawny ${version}:`);
    for (const problem of problems) {
      console.error(`- ${problem}`);
    }
    process.exit(1);
  }
}

const publishArgs = [
  join(releases, "publish-local.mjs"),
  "--repo",
  "Gateway3B/tawny",
  "--manifest",
  "asset",
  "--app",
  "tawny",
  "--name",
  "Tawny",
  "--version",
  version,
  "--key",
  join(homedir(), ".g3-release", "tawny-updater.key"),
  "--public-key",
  "src/updater.rs",
];
if (pageOnly) {
  publishArgs.push("--page-only");
} else {
  publishArgs.push(
    "--file",
    `android=${file(".apk")}`,
    "--file",
    `windows-x86_64-nsis=${file("_x64-setup.zip")}`,
    "--attach",
    file("_x64-setup.exe"),
  );
  if (macos) {
    const { archive, dmg } = macosFiles(version, folder);
    publishArgs.push("--file", `darwin-aarch64-app=${archive}`, "--attach", dmg);
  }
}
publishArgs.push(
  "--page",
  `android=${file("_page-android.zip")}`,
  "--page",
  `windows=${file("_page-windows.zip")}`,
);
if (macos) {
  publishArgs.push("--page", `darwin=${macosFiles(version, folder).page}`);
}
publishArgs.push(
  "--page-abi",
  output(process.execPath, [join(releases, "page-abi.mjs"), "."]),
  "--page-host-fingerprint",
  output(process.execPath, [join(releases, "host-fingerprint.mjs"), "."]),
  "--source",
  `Gateway3B/tawny@${output("git", ["rev-parse", "HEAD"])}`,
  `--notes=@${resolve(notes)}`,
  ...passed,
);

console.log(
  `Publishing Tawny ${version}${pageOnly ? " (pages)" : ""}: Android, Windows${macos ? ", macOS" : ""}`,
);
const result = spawnSync(process.execPath, publishArgs, { cwd: root, stdio: "inherit" });
process.exit(result.status ?? 1);
