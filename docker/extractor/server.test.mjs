import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { request } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  buildChannelShortsCommand,
  buildChannelUploadsCommand,
  BOT_CHECK_FALLBACK_CLIENTS,
  buildVideoCommand,
  createService,
  pluginVersion,
  runCommand,
  Slots,
} from "./server.mjs";

describe("commands", () => {
  test("the command has the token provider and a supported JS runtime", () => {
    const command = buildVideoCommand("aNXB-8Aqt88");
    assert.ok(command.includes("node"));
    // Pinning a player client is what broke extraction once already: `mweb`
    // started returning "Video unavailable" and playback fell back to gated
    // URLs that die after about a minute. Let yt-dlp choose.
    assert.ok(!command.some((value) => value.startsWith("youtube:player_client=")));
    assert.ok(command.some((value) => value.startsWith("youtubepot-bghttp:base_url=")));
  });

  test("the command rejects non-video ids", () => {
    assert.throws(() => buildVideoCommand("../../secrets"), RangeError);
  });

  test("the Shorts command is flat and bounded", () => {
    const command = buildChannelShortsCommand("UCsXVk37bltHxD1rDPwtNM8Q");
    assert.ok(command.includes("--flat-playlist"));
    assert.ok(command.includes("30"));
    assert.ok(command.at(-1).endsWith("/shorts"));
  });

  test("the Shorts command rejects non-channel ids", () => {
    assert.throws(() => buildChannelShortsCommand("veritasium"), RangeError);
  });

  test("the upload listing keeps dates and covers the complete tab", () => {
    const command = buildChannelUploadsCommand("UCsXVk37bltHxD1rDPwtNM8Q", "videos");
    assert.ok(command.includes("--flat-playlist"));
    assert.ok(command.includes("youtubetab:approximate_date"));
    assert.ok(!command.includes("--playlist-end"));
    assert.ok(command.at(-1).endsWith("/videos"));
  });

  test("the upload listing rejects unknown tabs and channel paths", () => {
    for (const [channel, tab] of [
      ["../../secret", "videos"],
      ["UCsXVk37bltHxD1rDPwtNM8Q", "../videos"],
    ]) {
      assert.throws(() => buildChannelUploadsCommand(channel, tab), RangeError);
    }
  });
});

describe("plugin version", () => {
  test("is read from the metadata pip installed, or null without it", () => {
    const root = mkdtempSync(join(tmpdir(), "tawny-extractor-"));
    try {
      assert.equal(pluginVersion([root, join(root, "missing")]), null);
      const distInfo = join(root, "yt_dlp_bgptp-0.0.2.dist-info");
      mkdirSync(distInfo);
      writeFileSync(
        join(distInfo, "METADATA"),
        "Metadata-Version: 2.4\nName: yt-dlp-bgptp\nVersion: 0.0.2\n",
      );
      assert.equal(pluginVersion([join(root, "missing"), root]), "0.0.2");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("slots", () => {
  test("a waiter takes a released slot and a late one times out", async () => {
    const slots = new Slots(1);
    assert.equal(await slots.acquire(0.05), true);
    const queued = slots.acquire(5);
    slots.release();
    assert.equal(await queued, true);
    assert.equal(await slots.acquire(0.05), false);
  });
});

describe("subprocess", () => {
  test("collects output and exit code, and kills a run past its timeout", async () => {
    const node = process.execPath;
    const done = await runCommand([node, "-e", "process.stdout.write('{}');process.exit(0)"], 10);
    assert.deepEqual([done.timedOut, done.returncode, done.stdout.toString()], [false, 0, "{}"]);
    const failed = await runCommand(
      [node, "-e", "console.error('ERROR: nope');process.exit(1)"],
      10,
    );
    assert.equal(failed.returncode, 1);
    assert.match(failed.stderr.toString(), /ERROR: nope/);
    const slow = await runCommand([node, "-e", "setTimeout(() => {}, 60000)"], 0.2);
    assert.deepEqual(slow, { timedOut: true });
    await assert.rejects(runCommand([join(tmpdir(), "no-such-yt-dlp")], 10), { code: "ENOENT" });
  });
});

function get(port, path, headers = {}) {
  return new Promise((resolve, reject) => {
    request({ host: "127.0.0.1", port, path, headers }, (response) => {
      const chunks = [];
      response.on("data", (chunk) => chunks.push(chunk));
      response.on("end", () =>
        resolve({ status: response.statusCode, body: Buffer.concat(chunks).toString("utf8") }),
      );
    })
      .on("error", reject)
      .end();
  });
}

// stderr is captured too: the service must never write there, and a stray
// Node warning or stack trace would carry a request's details.
async function withService(options, body) {
  const events = [];
  const errors = [];
  const writeError = process.stderr.write;
  process.stderr.write = (chunk, ...rest) => {
    errors.push(String(chunk));
    return writeError.call(process.stderr, chunk, ...rest);
  };
  const server = createService({ log: (code) => events.push(code), ...options });
  try {
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    await body(server.address().port);
  } finally {
    await new Promise((resolve) => server.close(resolve));
    process.stderr.write = writeError;
  }
  return { events, errors };
}

describe("bot checks", () => {
  const refused = {
    timedOut: false,
    returncode: 1,
    stdout: Buffer.alloc(0),
    stderr: Buffer.from("ERROR: [youtube] aNXB-8Aqt88: Sign in to confirm you\u2019re not a bot."),
  };
  const played = { timedOut: false, returncode: 0, stdout: Buffer.from('{"formats":[]}') };

  test("a bot check is asked again through the next client, which plays", async () => {
    const commands = [];
    const { events } = await withService(
      {
        isProviderReady: async () => true,
        run: async (command) => {
          commands.push(command);
          return commands.length === 1 ? refused : played;
        },
      },
      async (port) => {
        const response = await get(port, "/v1/videos/aNXB-8Aqt88");
        assert.equal(response.status, 200);
      },
    );
    assert.deepEqual(commands, [
      buildVideoCommand("aNXB-8Aqt88"),
      buildVideoCommand("aNXB-8Aqt88", BOT_CHECK_FALLBACK_CLIENTS[0]),
    ]);
    assert.deepEqual(events, ["bot_check_retried"]);
  });

  test("a bot check on every client is passed on to Tawny", async () => {
    let runs = 0;
    await withService(
      {
        isProviderReady: async () => true,
        run: async () => {
          runs += 1;
          return refused;
        },
      },
      async (port) => {
        const response = await get(port, "/v1/videos/aNXB-8Aqt88");
        assert.equal(response.status, 502);
        assert.match(JSON.parse(response.body).ytdlp_error, /not a bot/);
      },
    );
    assert.equal(runs, 1 + BOT_CHECK_FALLBACK_CLIENTS.length);
  });

  test("any other failure is not asked again", async () => {
    let runs = 0;
    await withService(
      {
        isProviderReady: async () => true,
        run: async () => {
          runs += 1;
          return {
            ...refused,
            stderr: Buffer.from("ERROR: [youtube] aNXB-8Aqt88: Video unavailable"),
          };
        },
      },
      async (port) => {
        assert.equal((await get(port, "/v1/videos/aNXB-8Aqt88")).status, 502);
      },
    );
    assert.equal(runs, 1);
  });

  test("a fallback names its client; the first try leaves it to yt-dlp", () => {
    const fallback = buildVideoCommand("aNXB-8Aqt88", "visionos");
    assert.ok(fallback.includes("youtube:player_client=visionos"));
    assert.ok(fallback.some((value) => value.startsWith("youtubepot-bghttp:base_url=")));
  });
});

describe("privacy of logs", () => {
  test("a failed extraction keeps private diagnostics out of logs", async () => {
    const { events, errors } = await withService(
      {
        isProviderReady: async () => true,
        run: async () => ({
          timedOut: false,
          returncode: 1,
          stdout: Buffer.alloc(0),
          stderr: Buffer.from("provider-error-canary token-canary"),
        }),
      },
      async (port) => {
        const response = await get(port, "/v1/videos/aNXB-8Aqt88?query-canary", {
          Cookie: "cookie-canary",
        });
        assert.equal(response.status, 502);
        // The private internal response still lets Tawny classify failure.
        assert.match(JSON.parse(response.body).ytdlp_error, /provider-error-canary/);
      },
    );
    assert.deepEqual(errors, []);
    assert.deepEqual(events, ["extraction_failed"]);
  });

  test("access logs do not retain unknown paths or request details", async () => {
    const { events, errors } = await withService({}, async (port) => {
      const response = await get(port, "/unknown-person-canary?token-canary", {
        Authorization: "Bearer secret-canary",
      });
      assert.equal(response.status, 404);
    });
    assert.deepEqual(events, []);
    assert.deepEqual(errors, []);
  });

  test("unexpected handler errors never print a trace or address", async () => {
    const { events, errors } = await withService(
      {
        isProviderReady: async () => true,
        run: async () => {
          throw new Error("exception-secret-canary");
        },
      },
      async (port) => {
        await assert.rejects(get(port, "/v1/videos/aNXB-8Aqt88"), { code: "ECONNRESET" });
      },
    );
    assert.deepEqual(errors, []);
    assert.deepEqual(events, ["request_failed"]);
  });

  test("bad startup configuration is reported without its value", () => {
    const result = spawnSync(
      process.execPath,
      [fileURLToPath(new URL("server.mjs", import.meta.url))],
      {
        env: { ...process.env, PORT: "private-config-canary" },
        encoding: "utf8",
      },
    );
    assert.equal(result.status, 1);
    assert.equal(result.stderr, "");
    assert.deepEqual(JSON.parse(result.stdout), {
      message: "service_event",
      code: "service_failed",
    });
    assert.equal(result.stdout, '{"message": "service_event", "code": "service_failed"}\n');
  });
});

describe("routes", () => {
  test("a busy listing slot is turned away and a timed-out run is reported", async () => {
    let finish;
    const blocked = new Promise((resolve) => {
      finish = resolve;
    });
    await withService(
      {
        run: () => blocked,
      },
      async (port) => {
        const first = get(port, "/v1/channels/UCsXVk37bltHxD1rDPwtNM8Q/shorts");
        const second = await get(port, "/v1/channels/UCsXVk37bltHxD1rDPwtNM8Q/uploads/videos");
        assert.equal(second.status, 429);
        assert.deepEqual(JSON.parse(second.body), { error: "extractor is busy" });
        finish({ timedOut: true });
        const answered = await first;
        assert.equal(answered.status, 504);
        assert.deepEqual(JSON.parse(answered.body), { error: "extraction timed out" });
      },
    );
  });

  test("ids are validated and health says what is missing", async () => {
    await withService(
      {
        isProviderReady: async () => false,
        installedPluginVersion: () => "2.0.0",
        run: async () => ({ timedOut: false, returncode: 0, stdout: Buffer.from("{}") }),
      },
      async (port) => {
        assert.equal((await get(port, "/v1/videos/short")).status, 400);
        assert.equal((await get(port, "/v1/videos/aNXB-8Aqt88")).status, 503);
        assert.equal((await get(port, "/v1/channels/veritasium/shorts")).status, 400);
        const listing = await get(port, "/v1/channels/UCsXVk37bltHxD1rDPwtNM8Q/uploads/streams");
        assert.equal(listing.status, 200);
        assert.equal(listing.body, "{}");
        const bad = await get(port, "/v1/channels/UCsXVk37bltHxD1rDPwtNM8Q/uploads/members");
        assert.deepEqual(JSON.parse(bad.body), { error: "invalid channel listing" });
        // Extra path segments match neither channel route.
        const nested = await get(port, "/v1/channels/UCsXVk37bltHxD1rDPwtNM8Q/extra/shorts");
        assert.equal(nested.status, 404);
        assert.equal((await get(port, "/v1/channels/UC/x/uploads/videos")).status, 404);
        const health = await get(port, "/health");
        assert.equal(health.status, 503);
        assert.deepEqual(JSON.parse(health.body), {
          ready: false,
          provider: false,
          plugin_version: "2.0.0",
        });
      },
    );
  });

  test("the uploads listing of the Shorts tab is not taken for the Shorts route", async () => {
    const commands = [];
    await withService(
      {
        run: async (command) => {
          commands.push(command);
          return { timedOut: false, returncode: 0, stdout: Buffer.from("{}") };
        },
      },
      async (port) => {
        const listing = await get(port, "/v1/channels/UCsXVk37bltHxD1rDPwtNM8Q/uploads/shorts");
        assert.equal(listing.status, 200);
        assert.deepEqual(
          commands[0],
          buildChannelUploadsCommand("UCsXVk37bltHxD1rDPwtNM8Q", "shorts"),
        );
      },
    );
  });
});

test("the PO-token provider and its yt-dlp plugin are pinned to one commit", () => {
  const pins = [
    "Dockerfile",
    "../../compose.yml",
    "../../.env.template",
    "../../.github/workflows/publish-staging.yml",
  ].flatMap((path) => {
    const text = readFileSync(new URL(path, import.meta.url), "utf8");
    const found = [
      ...text.matchAll(/(?:POT_PROVIDER_COMMIT(?:=|:-)|yt-dlp-bgptp\.git#)([0-9a-f]{40})/g),
    ].map((match) => match[1]);
    assert.ok(found.length > 0, `${path} names no commit`);
    return found;
  });
  assert.equal(new Set(pins).size, 1);
});

test("the phone's copy of the SABR reader is the sidecar's", () => {
  // It cannot be shared: the app's Gradle module is built from its own folder.
  const at = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
  assert.equal(
    at("../../android/localstreams/src/main/python/tawny_sabr.py"),
    at("yt_dlp_plugins/extractor/tawny_sabr.py"),
  );
});
