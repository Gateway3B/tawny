import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { apkProblems, pageProblems, releaseProblems, zipEntries } from "./release-check.mjs";

const WWW = "assets/www/index.html";
const WASM = "assets/www/assets/tawny_bg-dxh1.wasm";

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
    apkProblems(["lib/arm64-v8a/libmain.so", "lib/arm64-v8a/libtawny_backend.so", WWW, WASM]),
    [],
  );
  assert.match(
    apkProblems(["lib/arm64-v8a/libmain.so", "lib/arm64-v8a/libtawny_backend.so"])[0],
    /hosted/,
  );
  const problems = apkProblems([
    WWW,
    WASM,
    "lib/arm64-v8a/libmain.so",
    "lib/arm64-v8a/libtawny_backend.so",
    "lib/x86_64/libmain.so",
  ]);
  assert.equal(problems.length, 1);
  assert.match(problems[0], /lib\/x86_64\/libtawny_backend\.so/);
  // 0.1.7's APK: Chaquopy's libraries and the app, no backend.
  assert.equal(
    apkProblems(["lib/arm64-v8a/libmain.so", "lib/arm64-v8a/libpython3.13.so", WWW, WASM]).length,
    1,
  );
});

test("a release holds one page, not every earlier build's", () => {
  const app = ["lib/arm64-v8a/libmain.so", "lib/arm64-v8a/libtawny_backend.so", WWW];
  assert.match(apkProblems([...app, WASM, "assets/www/assets/tawny_bg-dxh2.wasm"])[0], /2 wasm/);
  assert.match(apkProblems(app)[0], /0 wasm/);
  // A library's own wasm outside the page is not the page's business.
  assert.deepEqual(apkProblems([...app, WASM, "assets/other.wasm"]), []);
  assert.deepEqual(pageProblems(["index.html", "assets/tawny_bg-dxh1.wasm"]), []);
  // The brotli copy beside it is the same page.
  assert.deepEqual(pageProblems(["assets/a.wasm", "assets/a.wasm.br"]), []);
});

test("a release folder needs all five files, a complete APK and one page each", () => {
  const folder = mkdtempSync(join(tmpdir(), "tawny-release-"));
  try {
    assert.equal(releaseProblems("1.2.3", folder).length, 5);
    writeFileSync(join(folder, "Tawny_1.2.3_x64-setup.exe"), "");
    writeFileSync(join(folder, "Tawny_1.2.3_x64-setup.zip"), "");
    const page = ["index.html", "assets/tawny_bg-dxh1.wasm"];
    writeFileSync(join(folder, "Tawny_1.2.3_page-android.zip"), zip(page));
    writeFileSync(join(folder, "Tawny_1.2.3_page-windows.zip"), zip(page));
    writeFileSync(join(folder, "Tawny_1.2.3.apk"), zip(["lib/arm64-v8a/libmain.so", WWW, WASM]));
    const problems = releaseProblems("1.2.3", folder);
    assert.equal(problems.length, 1);
    assert.match(problems[0], /libtawny_backend\.so/);
    writeFileSync(
      join(folder, "Tawny_1.2.3.apk"),
      zip(["lib/arm64-v8a/libmain.so", "lib/arm64-v8a/libtawny_backend.so", WWW, WASM]),
    );
    assert.deepEqual(releaseProblems("1.2.3", folder), []);
    writeFileSync(
      join(folder, "Tawny_1.2.3_page-windows.zip"),
      zip([...page, "assets/tawny_bg-dxh2.wasm"]),
    );
    assert.match(releaseProblems("1.2.3", folder)[0], /page-windows\.zip: it holds 2 wasm/);
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});
