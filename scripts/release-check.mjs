// Checks a release folder before it is published (docs/releases.md):
//
//   node scripts/release-check.mjs <version> <folder>
//
// The files must be there under their release names, and the APK must carry
// the device backend for every ABI it carries the app for. Without it, "Use
// Tawny on this device" answers that this build has none, which is how 0.1.7
// shipped: the release steps built the APK without the library, and nothing
// failed. The Windows installer is NSIS-compressed and cannot be listed here;
// `scripts/release-build.mjs` checks the NSIS script dx compiled it from. The
// macOS files are built on a Mac and copied in: optional, but complete when
// there, with the backend inside the app the updater installs.
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { gunzipSync } from "node:zlib";

/** The names of the entries in a zip file (an APK is one). */
export function zipEntries(buffer) {
  // The end-of-central-directory record is in the last 22 bytes plus a
  // comment of at most 64 KiB; search backwards for its signature.
  const floor = Math.max(0, buffer.length - 22 - 0xffff);
  let end = -1;
  for (let at = buffer.length - 22; at >= floor; at--) {
    if (buffer.readUInt32LE(at) === 0x06054b50) {
      end = at;
      break;
    }
  }
  if (end < 0) {
    throw new Error("not a zip file");
  }
  const count = buffer.readUInt16LE(end + 10);
  let at = buffer.readUInt32LE(end + 16);
  const names = [];
  for (let index = 0; index < count; index++) {
    if (buffer.readUInt32LE(at) !== 0x02014b50) {
      throw new Error("damaged zip central directory");
    }
    const nameLength = buffer.readUInt16LE(at + 28);
    const extraLength = buffer.readUInt16LE(at + 30);
    const commentLength = buffer.readUInt16LE(at + 32);
    names.push(buffer.toString("utf8", at + 46, at + 46 + nameLength));
    at += 46 + nameLength + extraLength + commentLength;
  }
  return names;
}

/**
 * The paths in a gzipped tar file (the macOS updater archive), directories
 * with their trailing slash as tar writes them. Long names come in a pax or
 * GNU header before their entry, or split across the ustar prefix.
 */
export function tarGzEntries(buffer) {
  const tar = gunzipSync(buffer);
  const names = [];
  let longName;
  let at = 0;
  while (at + 512 <= tar.length) {
    const header = tar.subarray(at, at + 512);
    if (header.every((byte) => byte === 0)) {
      break;
    }
    const field = (start, length) =>
      header.toString("utf8", start, start + length).replace(/\0.*$/s, "");
    const size = Number.parseInt(field(124, 12).trim() || "0", 8);
    const type = String.fromCharCode(header[156] || 48);
    const body = tar.subarray(at + 512, at + 512 + size);
    if (type === "x") {
      longName = /(?:^|\n)\d+ path=([^\n]*)\n/.exec(body.toString("utf8"))?.[1] ?? longName;
    } else if (type === "L") {
      longName = body.toString("utf8").replace(/\0.*$/s, "");
    } else if (type !== "g") {
      const prefix = header.toString("utf8", 257, 263).startsWith("ustar") ? field(345, 155) : "";
      names.push(longName ?? (prefix ? `${prefix}/${field(0, 100)}` : field(0, 100)));
      longName = undefined;
    }
    at += 512 + Math.ceil(size / 512) * 512;
  }
  return names;
}

/** What is wrong with the macOS updater archive's entries, if anything. */
export function macosArchiveProblems(entries) {
  const has = (path) => entries.some((name) => name.replace(/^\.\//, "") === path);
  const problems = [];
  if (!has("Tawny.app/Contents/MacOS/tawny")) {
    problems.push("it has no Tawny.app/Contents/MacOS/tawny: not the Tawny app");
  }
  if (!has("Tawny.app/Contents/Resources/assets/www/index.html")) {
    problems.push("it has no page in Tawny.app: not a hosted build (`dx bundle --hosted`)");
  }
  if (!has("Tawny.app/Contents/Frameworks/libtawny_backend.dylib")) {
    problems.push(
      'it has no Tawny.app/Contents/Frameworks/libtawny_backend.dylib: "On this device" ' +
        "would not work. Build it with `just backend-desktop --release` before `dx bundle`.",
    );
  }
  if (!entries.some((name) => /^(\.\/)?Tawny\.app\/Contents\/Resources\/[^/]+\.icns$/.test(name))) {
    problems.push("Tawny.app has no icon: a dx from before the fork drew it from the SVG");
  }
  if (!has("Tawny.app/Contents/_CodeSignature/CodeResources")) {
    problems.push("Tawny.app is not sealed: sign it (`codesign --force --deep --sign -`)");
  }
  const stray = entries.filter((name) => /(^|\/)\._/.test(name));
  if (stray.length > 0) {
    problems.push(`it carries AppleDouble files (${stray[0]}): tar it with COPYFILE_DISABLE=1`);
  }
  return problems;
}

/** The macOS files of a release, built on a Mac. */
export function macosFiles(version, folder) {
  return {
    archive: join(folder, `Tawny_${version}_aarch64.app.tar.gz`),
    dmg: join(folder, `Tawny_${version}_aarch64.dmg`),
    page: join(folder, `Tawny_${version}_page-darwin.zip`),
  };
}

/** Whether the folder has any of the macOS files. */
export function hasMacos(version, folder) {
  return Object.values(macosFiles(version, folder)).some((path) => existsSync(path));
}

/** Every problem with the macOS files; empty when they are all there and sound. */
export function macosProblems(version, folder) {
  const files = macosFiles(version, folder);
  const problems = Object.values(files)
    .filter((path) => !existsSync(path))
    .map((path) => `${path} is missing`);
  if (existsSync(files.archive)) {
    let entries;
    try {
      entries = tarGzEntries(readFileSync(files.archive));
    } catch (error) {
      problems.push(`${files.archive}: ${error.message}`);
    }
    for (const problem of entries ? macosArchiveProblems(entries) : []) {
      problems.push(`${files.archive}: ${problem}`);
    }
  }
  return problems;
}

/** What is wrong with an APK's native libraries, if anything. */
export function apkProblems(entries) {
  const abis = entries.map((name) => /^lib\/([^/]+)\/libmain\.so$/.exec(name)?.[1]).filter(Boolean);
  if (abis.length === 0) {
    return ["it has no lib/<abi>/libmain.so: not a Tawny APK"];
  }
  // Every release is hosted: the page rides in the APK.
  const page = entries.includes("assets/www/index.html")
    ? []
    : ["it has no assets/www/index.html: not a hosted build (`dx bundle --hosted`)"];
  return page.concat(
    abis
      .filter((abi) => !entries.includes(`lib/${abi}/libtawny_backend.so`))
      .map(
        (abi) =>
          `it has no lib/${abi}/libtawny_backend.so: "On this device" would not work. ` +
          `Build it with \`just backend-android --release --abi ${abi}\` before \`dx bundle\`.`,
      ),
  );
}

/** Every problem with the release folder; empty when it can be published. */
export function releaseProblems(version, folder) {
  const problems = [];
  const files = {
    apk: join(folder, `Tawny_${version}.apk`),
    installer: join(folder, `Tawny_${version}_x64-setup.exe`),
    updater: join(folder, `Tawny_${version}_x64-setup.zip`),
    androidPage: join(folder, `Tawny_${version}_page-android.zip`),
    windowsPage: join(folder, `Tawny_${version}_page-windows.zip`),
  };
  for (const path of Object.values(files)) {
    if (!existsSync(path)) {
      problems.push(`${path} is missing`);
    }
  }
  if (existsSync(files.apk)) {
    let entries;
    try {
      entries = zipEntries(readFileSync(files.apk));
    } catch (error) {
      problems.push(`${files.apk}: ${error.message}`);
    }
    for (const problem of entries ? apkProblems(entries) : []) {
      problems.push(`${files.apk}: ${problem}`);
    }
  }
  if (hasMacos(version, folder)) {
    problems.push(...macosProblems(version, folder));
  }
  return problems;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [version, folder] = process.argv.slice(2);
  if (!version || !folder) {
    console.error("Usage: node scripts/release-check.mjs <version> <folder>");
    process.exit(1);
  }
  const problems = releaseProblems(version, folder);
  if (problems.length > 0) {
    console.error(`Not publishing Tawny ${version}:`);
    for (const problem of problems) {
      console.error(`- ${problem}`);
    }
    process.exit(1);
  }
  console.log(`Tawny ${version}: the release files are there and the APK has the device backend.`);
}
