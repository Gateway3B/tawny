import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { gzipSync } from "node:zlib";

import {
  apkProblems,
  macosArchiveProblems,
  macosProblems,
  releaseProblems,
  tarGzEntries,
  zipEntries,
} from "./release-check.mjs";

const WWW = "assets/www/index.html";

/** A zip of empty, stored files: enough for the central directory. */
function zip(names, comment = "") {
  const locals = [];
  const centrals = [];
  let offset = 0;
  for (const name of names) {
    const nameBytes = Buffer.from(name, "utf8");
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(nameBytes.length, 26);
    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(nameBytes.length, 28);
    central.writeUInt32LE(offset, 42);
    locals.push(local, nameBytes);
    centrals.push(central, nameBytes);
    offset += local.length + nameBytes.length;
  }
  const directory = Buffer.concat(centrals);
  const commentBytes = Buffer.from(comment, "utf8");
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(names.length, 8);
  end.writeUInt16LE(names.length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  end.writeUInt16LE(commentBytes.length, 20);
  return Buffer.concat([...locals, directory, end, commentBytes]);
}

test("reads entry names, past a trailing comment", () => {
  const names = ["AndroidManifest.xml", "lib/arm64-v8a/libmain.so"];
  assert.deepEqual(zipEntries(zip(names, "signed")), names);
});

test("refuses what is not a zip", () => {
  assert.throws(() => zipEntries(Buffer.alloc(100)), /not a zip/);
});

test("an APK needs the backend beside the app for each ABI", () => {
  assert.deepEqual(
    apkProblems(["lib/arm64-v8a/libmain.so", "lib/arm64-v8a/libtawny_backend.so", WWW]),
    [],
  );
  assert.match(
    apkProblems(["lib/arm64-v8a/libmain.so", "lib/arm64-v8a/libtawny_backend.so"])[0],
    /hosted/,
  );
  const problems = apkProblems([
    WWW,
    "lib/arm64-v8a/libmain.so",
    "lib/arm64-v8a/libtawny_backend.so",
    "lib/x86_64/libmain.so",
  ]);
  assert.equal(problems.length, 1);
  assert.match(problems[0], /lib\/x86_64\/libtawny_backend\.so/);
  // 0.1.7's APK: Chaquopy's libraries and the app, no backend.
  assert.equal(
    apkProblems(["lib/arm64-v8a/libmain.so", "lib/arm64-v8a/libpython3.13.so", WWW]).length,
    1,
  );
});

test("a release folder needs all five files and a complete APK", () => {
  const folder = mkdtempSync(join(tmpdir(), "tawny-release-"));
  try {
    assert.equal(releaseProblems("1.2.3", folder).length, 5);
    writeFileSync(join(folder, "Tawny_1.2.3_x64-setup.exe"), "");
    writeFileSync(join(folder, "Tawny_1.2.3_x64-setup.zip"), "");
    writeFileSync(join(folder, "Tawny_1.2.3_page-android.zip"), "");
    writeFileSync(join(folder, "Tawny_1.2.3_page-windows.zip"), "");
    writeFileSync(join(folder, "Tawny_1.2.3.apk"), zip(["lib/arm64-v8a/libmain.so", WWW]));
    const problems = releaseProblems("1.2.3", folder);
    assert.equal(problems.length, 1);
    assert.match(problems[0], /libtawny_backend\.so/);
    writeFileSync(
      join(folder, "Tawny_1.2.3.apk"),
      zip(["lib/arm64-v8a/libmain.so", "lib/arm64-v8a/libtawny_backend.so", WWW]),
    );
    assert.deepEqual(releaseProblems("1.2.3", folder), []);
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});

/** One 512-byte tar header for an empty entry, with its checksum. */
function tarHeader(name, type = "0", size = 0) {
  const header = Buffer.alloc(512);
  header.write(name.slice(0, 100), 0, "utf8");
  header.write("0000644\0", 100);
  header.write(`${size.toString(8).padStart(11, "0")}\0`, 124);
  header.write(type, 156);
  header.write("ustar\0", 257);
  header.write("00", 263);
  header.fill(" ", 148, 156);
  let sum = 0;
  for (const byte of header) sum += byte;
  header.write(`${sum.toString(8).padStart(6, "0")}\0 `, 148);
  return header;
}

/** A gzipped tar of empty files, the long ones behind a pax header. */
function tarGz(names) {
  const blocks = [];
  for (const name of names) {
    if (name.length > 100) {
      const record = `path=${name}\n`;
      let line = `${record.length + 3} ${record}`;
      line = `${record.length + String(line.length).length + 1} ${record}`;
      const body = Buffer.alloc(Math.ceil(line.length / 512) * 512);
      body.write(line);
      blocks.push(tarHeader("PaxHeader", "x", line.length), body);
    }
    blocks.push(tarHeader(name));
  }
  blocks.push(Buffer.alloc(1024));
  return gzipSync(Buffer.concat(blocks));
}

const APP = [
  "Tawny.app/",
  "Tawny.app/Contents/MacOS/tawny",
  "Tawny.app/Contents/Resources/assets/www/index.html",
  "Tawny.app/Contents/Frameworks/libtawny_backend.dylib",
  "Tawny.app/Contents/Resources/Tawny.icns",
  "Tawny.app/Contents/_CodeSignature/CodeResources",
];

test("reads a gzipped tar's names, long ones from pax headers", () => {
  const long = `Tawny.app/Contents/Resources/assets/www/assets/${"x".repeat(90)}.wasm`;
  assert.deepEqual(tarGzEntries(tarGz(["Tawny.app/", long])), ["Tawny.app/", long]);
});

test("the macOS update needs the app, its page, its backend and a seal", () => {
  assert.deepEqual(macosArchiveProblems(APP), []);
  const noBackend = macosArchiveProblems(APP.filter((name) => !name.includes("Frameworks")));
  assert.equal(noBackend.length, 1);
  assert.match(noBackend[0], /libtawny_backend\.dylib/);
  assert.match(macosArchiveProblems(APP.filter((name) => !name.includes("_Code")))[0], /sealed/);
  assert.match(macosArchiveProblems(APP.filter((name) => !name.endsWith(".icns")))[0], /icon/);
  assert.match(macosArchiveProblems([...APP, "Tawny.app/Contents/._Info.plist"])[0], /AppleDouble/);
});

test("macOS files are optional in a release folder, but complete when there", () => {
  const folder = mkdtempSync(join(tmpdir(), "tawny-release-"));
  try {
    writeFileSync(join(folder, "Tawny_1.2.3_x64-setup.exe"), "");
    writeFileSync(join(folder, "Tawny_1.2.3_x64-setup.zip"), "");
    writeFileSync(join(folder, "Tawny_1.2.3_page-android.zip"), "");
    writeFileSync(join(folder, "Tawny_1.2.3_page-windows.zip"), "");
    writeFileSync(
      join(folder, "Tawny_1.2.3.apk"),
      zip(["lib/arm64-v8a/libmain.so", "lib/arm64-v8a/libtawny_backend.so", WWW]),
    );
    assert.deepEqual(releaseProblems("1.2.3", folder), []);
    writeFileSync(join(folder, "Tawny_1.2.3_aarch64.dmg"), "");
    assert.equal(releaseProblems("1.2.3", folder).length, 2);
    writeFileSync(join(folder, "Tawny_1.2.3_page-darwin.zip"), "");
    writeFileSync(
      join(folder, "Tawny_1.2.3_aarch64.app.tar.gz"),
      tarGz(APP.filter((name) => !name.includes("Frameworks"))),
    );
    const problems = releaseProblems("1.2.3", folder);
    assert.equal(problems.length, 1);
    assert.match(problems[0], /libtawny_backend\.dylib/);
    writeFileSync(join(folder, "Tawny_1.2.3_aarch64.app.tar.gz"), tarGz(APP));
    assert.deepEqual(releaseProblems("1.2.3", folder), []);
    assert.deepEqual(macosProblems("1.2.3", folder), []);
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});
